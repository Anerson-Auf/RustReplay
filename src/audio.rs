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
    _stream: Option<Stream>,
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
        _stream: Some(stream),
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

impl Input {
    fn process(pid: u32, include: bool, failure: Sender<Result<()>>) -> Result<Self> {
        anyhow::ensure!(
            pid != 0,
            tr("Audio source unavailable", "Источник звука недоступен")
        );
        let queue = Arc::new(Mutex::new(VecDeque::with_capacity(CAPACITY)));
        let weak = Arc::downgrade(&queue);
        let (ready, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = (|| -> Result<()> {
                use wasapi::*;
                initialize_mta().ok()?;
                let format = WaveFormat::new(32, 32, SampleType::Float, 48000, 2, None);
                let mut client = AudioClient::new_application_loopback_client(pid, include)?;
                client.initialize_client(
                    &format,
                    Direction::Capture,
                    StreamMode::EventsShared {
                        autoconvert: true,
                        buffer_duration_hns: 0,
                    },
                    None,
                )?;
                let event = client.set_get_eventhandle()?;
                let input = client.get_audiocaptureclient()?;
                client.start_stream()?;
                ready.send(Ok(()))?;
                let mut data = vec![0u8; CAPACITY * 8];
                while weak.strong_count() > 0 {
                    if event.wait_for_event(100).is_err() {
                        continue;
                    }
                    while input.get_next_packet_size()?.unwrap_or(0) > 0 {
                        let Some(queue) = weak.upgrade() else {
                            break;
                        };
                        let (n, _) = input.read_from_device(&mut data)?;
                        if n == 0 {
                            break;
                        }
                        let mut q = queue.lock().unwrap();
                        for frame in data[..n as usize * 8].as_chunks::<8>().0 {
                            if q.len() == CAPACITY {
                                q.pop_front();
                            }
                            q.push_back([
                                f32::from_le_bytes(frame[..4].try_into()?),
                                f32::from_le_bytes(frame[4..].try_into()?),
                            ]);
                        }
                    }
                }
                client.stop_stream()?;
                Ok(())
            })();
            if let Err(e) = result {
                let message = tr_format!("App audio failed. {e}", "Нет звука приложения. {e}");
                let _ = ready.send(Err(anyhow::anyhow!(message.clone())));
                let _ = failure.send(Err(anyhow::anyhow!(message)));
            }
        });
        rx.recv_timeout(Duration::from_secs(5))??;
        Ok(Self {
            queue,
            _stream: None,
        })
    }
}

pub struct Audio(Vec<Input>, Settings);

impl Audio {
    pub fn prepare(s: Settings, failure: Sender<Result<()>>) -> Result<Self> {
        let mut inputs = vec![];
        if s.sound {
            let playback = if s.game_audio {
                Input::process(s.game_pid, true, failure.clone())
            } else if s.exclude_pid != 0 || s.discord {
                anyhow::ensure!(
                    s.exclude_pid == 0 || !s.discord || s.exclude_pid == s.discord_pid,
                    tr(
                        "Use game audio to isolate Discord and another app",
                        "Для изоляции Discord и другого приложения выберите звук игры"
                    )
                );
                Input::process(s.exclude_pid.max(s.discord_pid), false, failure.clone())
            } else {
                Input::new(false, failure.clone())
            };
            inputs.push(playback.context(tr(
                "Check playback source",
                "Проверьте источник воспроизведения",
            ))?);
        }
        if s.discord {
            inputs.push(Input::process(s.discord_pid, true, failure.clone()).context("Discord")?);
        }
        if s.mic {
            inputs.push(Input::new(true, failure).context(tr(
                "Check your microphone and Windows microphone permissions",
                "Проверьте микрофон и доступ к нему в Windows",
            ))?);
        }
        Ok(Self(inputs, s))
    }

    pub fn configure(cmd: &mut Command, s: Settings) {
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
            &(s.sources().count() * 2).to_string(),
            "-i",
            "pipe:0",
        ]);
    }

    pub fn filters(s: Settings) -> String {
        let n = s.sources().count();
        let mut graph = String::new();
        for (i, id) in s.sources().enumerate() {
            let l = 2 * i;
            let r = l + 1;
            graph.push_str(&format!(";[0:a]pan=stereo|c0=c{l}|c1=c{r}"));
            if id == 2 && s.noise {
                graph.push_str(",afftdn=nr=12:nf=-40:tn=1");
            }
            if s.tracks() > 1 {
                graph.push_str(&format!(",asplit=2[solo{i}]"));
            }
            graph.push_str(&format!("[a{i}]"));
        }
        if n > 1 {
            graph.push(';');
            for i in 0..n {
                graph.push_str(&format!("[a{i}]"));
            }
            graph.push_str(&format!(
                "amix=inputs={n}:normalize=0,volume={}[mix]",
                1. / (n as f32).sqrt()
            ));
        }
        graph
    }

    pub fn map(cmd: &mut Command, s: Settings) {
        cmd.args([
            "-map",
            if s.sources().count() == 1 {
                "[a0]"
            } else {
                "[mix]"
            },
        ]);
        if s.tracks() > 1 {
            cmd.args(["-metadata:s:a:0", "handler_name=Mix"]);
            for (i, id) in s.sources().enumerate() {
                let name = [
                    if s.game_audio { "Game" } else { "System" },
                    "Discord",
                    "Microphone",
                ][id];
                cmd.args([
                    "-map",
                    &format!("[solo{i}]"),
                    &format!("-metadata:s:a:{}", i + 1),
                    &format!("handler_name={name}"),
                ]);
            }
        }
        cmd.args([
            "-c:a",
            "aac",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-b:a",
            "160k",
            "-threads:a",
            "1",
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
            let s = self.1;
            let ids: Vec<_> = s.sources().collect();
            let mut tracks = vec![Vec::<Frame>::with_capacity(2400); ids.len()];
            let mut data = Vec::with_capacity(9_600);
            // Inputs start separately, before the encoders and the shared audio clock.
            for input in &self.0 {
                input.queue.lock().unwrap().clear();
            }
            let start = Instant::now();
            let mut sent = 0;
            // Keep a common clock even when WASAPI stops delivering silent packets.
            loop {
                thread::sleep(Duration::from_millis(20));
                let due = (start.elapsed().as_nanos() * RATE as u128 / 1_000_000_000) as usize;
                let count = (due - sent).min(CAPACITY);
                sent += count;
                let talk = !s.ptt
                    || unsafe {
                        windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(
                            s.talk_key as i32,
                        ) < 0
                    };
                for ((input, &id), frames) in self.0.iter().zip(&ids).zip(&mut tracks) {
                    frames.clear();
                    frames.resize(count, [0.; 2]);
                    let gain = if id == 2 && !talk {
                        0.
                    } else {
                        s.levels[id] as f32 / 100.
                    };
                    mix(&mut input.queue.lock().unwrap(), frames, gain);
                }
                data.clear();
                for i in 0..count {
                    for frames in &tracks {
                        for sample in frames[i] {
                            data.extend_from_slice(&((sample * 32767.) as i16).to_le_bytes());
                        }
                    }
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
    #[ignore = "requires FFmpeg"]
    fn synthetic_startup_queue() -> Result<()> {
        use std::process::Stdio;
        let s = Settings::default();
        let input = Input {
            _stream: None,
            queue: Arc::new(Mutex::new(VecDeque::from(vec![[0.8; 2]; CAPACITY]))),
        };
        let mut cmd = crate::capture::ffmpeg()?;
        Audio::configure(&mut cmd, s);
        let mut child = cmd
            .args(["-t", "0.02", "-f", "s16le", "pipe:1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (failure, _rx) = mpsc::channel();
        let mixer = Audio(vec![input], s).feed(vec![child.stdin.take().unwrap()], failure);
        let out = child.wait_with_output()?;
        mixer.join().unwrap();
        assert!(out.status.success() && !out.stdout.is_empty());
        assert!(out.stdout.iter().all(|&b| b == 0));
        Ok(())
    }

    #[test]
    #[ignore = "requires Windows process loopback"]
    fn loopback_isolated_to_the_silent_test_process() -> Result<()> {
        let (tx, rx) = mpsc::channel();
        let input = Input::process(std::process::id(), true, tx)?;
        thread::sleep(Duration::from_millis(150));
        if let Ok(result) = rx.try_recv() {
            result?;
        }
        assert!(
            input
                .queue
                .lock()
                .unwrap()
                .iter()
                .flatten()
                .all(|v| v.abs() < 0.0001)
        );
        Ok(())
    }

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
