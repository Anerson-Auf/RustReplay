use crate::config::Settings;
use crate::locale::tr;
use anyhow::{Context, Result, bail};
use cpal::{
    Device, FromSample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    collections::VecDeque,
    io::Write,
    process::{ChildStdin, Command},
    sync::{
        Arc, Mutex,
        mpsc::{self, Sender},
    },
    thread,
    time::{Duration, Instant},
};

const RATE: usize = 48_000;
const CAPACITY: usize = RATE / 5;
type Frame = [f32; 2];
type Queue = Arc<Mutex<VecDeque<Frame>>>;

#[derive(Default)]
struct Resampler {
    prior: Option<Frame>,
    position: usize,
}

impl Resampler {
    fn push(&mut self, frame: Frame, rate: usize, out: &mut VecDeque<Frame>) {
        let Some(prev) = self.prior.replace(frame) else {
            return;
        };
        while self.position < RATE {
            let frac = self.position as f32 / RATE as f32;
            let sample = std::array::from_fn(|i| prev[i] + (frame[i] - prev[i]) * frac);
            if out.len() == CAPACITY {
                out.pop_front();
            }
            out.push_back(sample);
            self.position += rate;
        }
        self.position -= RATE;
    }
}

struct Input {
    _stream: Stream,
    queue: Queue,
}

fn open<T: SizedSample>(
    device: Device,
    config: StreamConfig,
    failure: Sender<Result<()>>,
) -> Result<Input>
where
    f32: FromSample<T>,
{
    let queue = Arc::new(Mutex::new(VecDeque::with_capacity(CAPACITY)));
    let audio = queue.clone();
    let channels = usize::from(config.channels);
    let rate = config.sample_rate as usize;
    let mut resampler = Resampler::default();
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _| {
            let mut q = audio.lock().unwrap();
            for frame in data.chunks_exact(channels) {
                let left = frame[0].to_sample::<f32>();
                let right = frame.get(1).map_or(left, |x| (*x).to_sample::<f32>());
                resampler.push([left, right], rate, &mut q);
            }
        },
        move |error| {
            if error.kind() != cpal::ErrorKind::Xrun {
                let _ = failure.send(Err(anyhow::anyhow!(tr_format!(
                    "Check the audio device. {error}",
                    "Проверьте устройство звука. {error}"
                ))));
            }
        },
        Some(Duration::from_secs(3)),
    )?;
    stream.play()?;
    Ok(Input {
        _stream: stream,
        queue,
    })
}

impl Input {
    fn new(mic: bool, failure: Sender<Result<()>>) -> Result<Self> {
        let host = cpal::default_host();
        let (device, config) = if mic {
            let device = host
                .default_input_device()
                .context(tr("No microphone found", "Микрофон не найден"))?;
            let config = device.default_input_config()?;
            (device, config)
        } else {
            let device = host.default_output_device().context(tr(
                "No playback device found",
                "Нет устройства воспроизведения",
            ))?;
            let config = device.default_output_config()?;
            (device, config)
        };
        match config.sample_format() {
            SampleFormat::F32 => open::<f32>(device, config.config(), failure),
            SampleFormat::I16 => open::<i16>(device, config.config(), failure),
            SampleFormat::I32 => open::<i32>(device, config.config(), failure),
            _ => bail!(tr(
                "Select a standard Windows audio format",
                "Выберите стандартный формат звука Windows"
            )),
        }
    }
}

fn mix(queue: &mut VecDeque<Frame>, target: &mut [Frame], gain: f32) {
    let n = target.len().min(queue.len());
    for (out, frame) in target.iter_mut().zip(queue.drain(..n)) {
        for i in 0..2 {
            out[i] += frame[i] * gain;
        }
    }
}

pub struct Audio(Vec<Input>);

impl Audio {
    pub fn prepare(s: Settings, failure: Sender<Result<()>>) -> Result<Self> {
        let mut inputs = vec![];
        if s.sound {
            inputs.push(Input::new(false, failure.clone()).context(tr(
                "Check your playback device",
                "Проверьте устройство воспроизведения",
            ))?);
        }
        if s.mic {
            inputs.push(Input::new(true, failure).context(tr(
                "Check your microphone and Windows microphone permissions",
                "Проверьте микрофон и доступ к нему в Windows",
            ))?);
        }
        Ok(Self(inputs))
    }

    pub fn configure(cmd: &mut Command) {
        cmd.args([
            "-probesize",
            "32",
            "-analyzeduration",
            "0",
            "-f",
            "s16le",
            "-ar",
            "48000",
            "-ac",
            "2",
            "-i",
            "pipe:0",
        ]);
    }

    pub fn feed(
        self,
        pipes: Vec<ChildStdin>,
        failure: Sender<Result<()>>,
    ) -> thread::JoinHandle<()> {
        let sinks: Vec<_> = pipes
            .into_iter()
            .map(|mut pipe| {
                let (tx, rx) = mpsc::sync_channel::<Arc<[u8]>>(50);
                thread::spawn(move || {
                    for block in rx {
                        if pipe.write_all(&block).is_err() {
                            break;
                        }
                    }
                });
                tx
            })
            .collect();
        thread::spawn(move || {
            let gain = if self.0.len() > 1 { 0.7 } else { 1. };
            let mut frames = Vec::with_capacity(2_400);
            let mut data = Vec::with_capacity(9_600);
            let start = Instant::now();
            let mut sent = 0;
            // Keep a common clock even when WASAPI stops delivering silent packets.
            loop {
                thread::sleep(Duration::from_millis(20));
                let due = (start.elapsed().as_nanos() * RATE as u128 / 1_000_000_000) as usize;
                let count = (due - sent).min(CAPACITY);
                sent += count;
                frames.clear();
                frames.resize(count, [0.; 2]);
                for input in &self.0 {
                    mix(&mut input.queue.lock().unwrap(), &mut frames, gain)
                }
                data.clear();
                for &sample in frames.iter().flatten() {
                    data.extend_from_slice(&((sample * 32767.) as i16).to_le_bytes());
                }
                let block: Arc<[u8]> = Arc::from(&data[..]);
                for sink in &sinks {
                    if sink.try_send(block.clone()).is_err() {
                        let _ = failure.send(Err(anyhow::anyhow!(tr(
                            "Audio is falling behind. Lower the frame rate.",
                            "Кодировщик не принимает звук. Снизьте FPS."
                        ))));
                        return;
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mono_and_stereo_share_a_clock() {
        let mut mic = Resampler::default();
        let mut queue = VecDeque::new();
        for _ in 0..=441 {
            mic.push([0.25; 2], 44_100, &mut queue);
        }
        assert_eq!(queue.len(), 480);
        let mut target = vec![[0.; 2]; 500];
        mix(&mut queue, &mut target, 0.7);
        let mut system = VecDeque::from(vec![[0.25, -0.25]; 500]);
        mix(&mut system, &mut target, 0.7);
        assert_eq!(target[479], [0.35, 0.]);
        assert_eq!(target[480], [0.175, -0.175]);
    }
}
