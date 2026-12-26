use anyhow::{Context, Result, bail};
use cpal::{
    SampleFormat, Stream,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    collections::VecDeque,
    io::Write,
    process::{ChildStdin, Command},
    sync::{Arc, Mutex, mpsc::Sender},
    thread,
    time::{Duration, Instant},
};

pub struct Audio {
    stream: Stream,
    queue: Arc<Mutex<VecDeque<u8>>>,
    rate: usize,
    stride: usize,
}

impl Audio {
    pub fn prepare(cmd: &mut Command, failure: Sender<Result<()>>) -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .context("Нет устройства воспроизведения")?;
        let config = device.default_output_config()?;
        let format = match config.sample_format() {
            SampleFormat::F32 => "f32le",
            SampleFormat::I16 => "s16le",
            SampleFormat::I32 => "s32le",
            _ => bail!("Выберите стандартный формат звука Windows"),
        };
        let rate = config.sample_rate() as usize;
        let stride = config.sample_format().sample_size() * usize::from(config.channels());
        cmd.args([
            "-probesize",
            "32",
            "-analyzeduration",
            "0",
            "-f",
            format,
            "-ar",
            &rate.to_string(),
            "-ac",
            &config.channels().to_string(),
            "-i",
            "pipe:0",
        ]);
        let cap = rate / 5 * stride;
        let queue = Arc::new(Mutex::new(VecDeque::<u8>::with_capacity(cap)));
        let audio = queue.clone();
        let stream = device.build_input_stream_raw(
            config.config(),
            config.sample_format(),
            move |samples, _| {
                let mut q = audio.lock().unwrap();
                let bytes = samples.bytes();
                if bytes.len() <= cap {
                    let drop_count = (q.len() + bytes.len()).saturating_sub(cap);
                    q.drain(..drop_count);
                    q.extend(bytes);
                }
            },
            move |error| {
                if error.kind() == cpal::ErrorKind::Xrun {
                    return;
                }
                let _ = failure.send(Err(anyhow::anyhow!(
                    "Ошибка звука. Проверьте устройство и перезапустите захват. {error}"
                )));
            },
            Some(Duration::from_secs(3)),
        )?;
        stream.play()?;
        Ok(Self {
            stream,
            queue,
            rate,
            stride,
        })
    }

    pub fn feed(self, mut pipe: ChildStdin) {
        thread::spawn(move || {
            let _stream = self.stream;
            let start = Instant::now();
            let mut sent = 0;
            let mut data = Vec::new();
            // WASAPI can stop delivering packets while the endpoint is silent.
            loop {
                thread::sleep(Duration::from_millis(20));
                let due = (start.elapsed().as_nanos() * self.rate as u128 / 1_000_000_000) as usize;
                let frames = (due - sent).min(self.rate / 5);
                sent += frames;
                data.clear();
                {
                    let mut q = self.queue.lock().unwrap();
                    let take = q.len().min(frames * self.stride);
                    data.extend(q.drain(..take));
                }
                data.resize(frames * self.stride, 0);
                if pipe.write_all(&data).is_err() {
                    break;
                }
            }
        });
    }
}
