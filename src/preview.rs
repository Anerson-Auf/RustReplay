use crate::{
    Dispatch, Event,
    capture::ffmpeg,
    editor::{self, Media},
    locale::tr,
};
use anyhow::{Context, Result, ensure};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::{
    collections::VecDeque,
    io::Read,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW};

pub const WIDTH: i32 = 368;
pub const HEIGHT: i32 = 206;
const BYTES: usize = (WIDTH * HEIGHT * 4) as usize;
pub const TILES: usize = 8;
const FPS: u64 = 24;

fn decoder(path: &Path, ms: u64, fast: bool) -> Result<Command> {
    let mut cmd = ffmpeg()?;
    cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
        .args([
            "-threads",
            "1",
            "-filter_threads",
            "1",
            "-ss",
            &editor::seconds(ms),
        ]);
    if fast {
        cmd.arg("-noaccurate_seek");
    }
    cmd.arg("-i").arg(path);
    Ok(cmd)
}

fn filter() -> String {
    format!(
        "scale={WIDTH}:{HEIGHT}:force_original_aspect_ratio=decrease:flags=fast_bilinear,pad={WIDTH}:{HEIGHT}:(ow-iw)/2:(oh-ih)/2,format=bgra"
    )
}

fn single(path: &Path, ms: u64, tile: bool) -> Result<Vec<u8>> {
    let vf = if tile {
        "scale=64:36:flags=fast_bilinear,format=bgra".into()
    } else {
        filter()
    };
    let out = decoder(path, ms, tile)?
        .args([
            "-an",
            "-frames:v",
            "1",
            "-threads:v",
            "1",
            "-vf",
            &vf,
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .output()?;
    ensure!(
        out.status.success() && out.stdout.len() == if tile { 64 * 36 * 4 } else { BYTES },
        tr("Preview unavailable", "Предпросмотр недоступен")
    );
    Ok(out.stdout)
}
pub fn still(path: &Path, ms: u64) -> Result<Vec<u8>> {
    single(path, ms, false).or_else(|e| {
        if ms > 0 {
            single(path, ms.saturating_sub(100), false)
        } else {
            Err(e)
        }
    })
}

pub struct Frame {
    pub at: u64,
    pub data: Arc<Vec<u8>>,
    seq: u64,
}

#[derive(Clone, Copy)]
struct Request {
    seq: u64,
    start: u64,
    until: Option<u64>,
}

struct Worker {
    key: u64,
    path: PathBuf,
    dispatch: Dispatch,
    latest: Arc<AtomicU64>,
    frame: Arc<Mutex<Option<Frame>>>,
}

pub struct Viewer {
    pub key: u64,
    latest: Arc<AtomicU64>,
    frame: Arc<Mutex<Option<Frame>>>,
    tx: mpsc::Sender<Request>,
}
impl Viewer {
    pub fn open(path: PathBuf, dispatch: Dispatch, loaded: Option<Media>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let key = NEXT.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        let latest = Arc::new(AtomicU64::new(0));
        let frame = Arc::new(Mutex::new(None));
        let worker = Worker {
            key,
            path,
            dispatch,
            latest: latest.clone(),
            frame: frame.clone(),
        };
        thread::spawn(move || worker.run(rx, loaded));
        Self {
            key,
            latest,
            tx,
            frame,
        }
    }

    pub fn request(&self, start: u64, until: Option<u64>) {
        let seq = self.latest.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.tx.send(Request { seq, start, until });
    }
    pub fn current(&self, seq: u64) -> bool {
        self.latest.load(Ordering::Relaxed) == seq
    }
    pub fn cancel(&self) {
        self.latest.fetch_add(1, Ordering::Relaxed);
    }
    pub fn take(&self) -> Option<Frame> {
        self.frame
            .lock()
            .unwrap()
            .take()
            .filter(|f| self.current(f.seq))
    }
}
impl Drop for Viewer {
    fn drop(&mut self) {
        self.latest.store(u64::MAX, Ordering::Relaxed);
    }
}

impl Worker {
    fn current(&self, seq: u64) -> bool {
        self.latest.load(Ordering::Relaxed) == seq
    }
    fn frame(&self, seq: u64, at: u64, data: Vec<u8>) {
        if self.current(seq)
            && self
                .frame
                .lock()
                .unwrap()
                .replace(Frame {
                    seq,
                    at,
                    data: Arc::new(data),
                })
                .is_none()
        {
            self.dispatch.send(Event::Frame(self.key));
        }
    }
    fn run(self, rx: mpsc::Receiver<Request>, loaded: Option<Media>) {
        let key = self.key;
        let media = if let Some(media) = loaded {
            media
        } else {
            let media = match editor::probe(&self.path) {
                Ok(m) => m,
                Err(e) => {
                    self.dispatch.send(Event::Loaded(key, Err(e)));
                    return;
                }
            };
            if self.current(u64::MAX) {
                return;
            }
            self.dispatch.send(Event::Loaded(key, Ok(media)));
            if let Ok(data) = still(&self.path, 0) {
                self.frame(0, 0, data);
            }
            media
        };
        let mut tile = 0;
        loop {
            let next = if tile < TILES {
                match rx.try_recv() {
                    Ok(request) => request,
                    Err(mpsc::TryRecvError::Disconnected) => break,
                    Err(mpsc::TryRecvError::Empty) => {
                        let at = media.duration * (2 * tile as u64 + 1) / (2 * TILES as u64);
                        if let Ok(data) = single(&self.path, at, true) {
                            self.dispatch.send(Event::Tile(key, tile, data));
                        }
                        tile += 1;
                        continue;
                    }
                }
            } else if let Ok(r) = rx.recv() {
                r
            } else {
                break;
            };
            let r = rx.try_iter().last().unwrap_or(next);
            if !self.current(r.seq) {
                continue;
            }
            if let Some(end) = r.until {
                let result = self.play(media, r, end);
                if self.current(r.seq) {
                    self.dispatch.send(Event::Ended(key, r.seq, result));
                }
            } else {
                let at = r.start.min(media.duration.saturating_sub(1));
                if let Ok(data) = still(&self.path, at) {
                    self.frame(r.seq, r.start, data);
                }
            }
        }
    }
    fn play(&self, media: Media, r: Request, end: u64) -> Result<()> {
        let sound = if media.audio > 0 {
            Output::open().ok()
        } else {
            None
        };
        let mut cmd = decoder(&self.path, r.start, false)?;
        let duration = editor::seconds(end - r.start);
        cmd.args([
            "-loglevel",
            "quiet",
            "-map",
            "0:v:0",
            "-t",
            &duration,
            "-vf",
            &format!("fps={FPS},{}", filter()),
            "-an",
            "-threads:v",
            "1",
            "-f",
            "rawvideo",
            "pipe:1",
        ]);
        if let Some(output) = &sound {
            cmd.args([
                "-map",
                "0:a:0",
                "-t",
                &duration,
                "-vn",
                "-ac",
                "2",
                "-ar",
                &output.rate.to_string(),
                "-c:a",
                "pcm_f32le",
                "-f",
                "f32le",
                "pipe:2",
            ]);
            cmd.stderr(Stdio::piped());
        } else {
            cmd.stderr(Stdio::null());
        }
        let mut child = cmd.stdout(Stdio::piped()).spawn()?;
        let mut stream = child.stdout.take().unwrap();
        let audio = sound.as_ref().map(|s| s.feed(child.stderr.take().unwrap()));
        let mut tick = 0;
        let mut start = Instant::now();
        while self.current(r.seq) {
            let mut buf = vec![0; BYTES];
            if stream.read_exact(&mut buf).is_err() {
                break;
            }
            if tick == 0 {
                start = Instant::now();
                if let Some(output) = &sound {
                    let _ = output.stream.play();
                }
            }
            let delay = Duration::from_millis(tick * 1000 / FPS);
            if let Some(wait) = delay.checked_sub(start.elapsed()) {
                thread::sleep(wait);
            }
            if start.elapsed() < delay + Duration::from_millis(100) || tick % 4 == 0 {
                self.frame(r.seq, (r.start + tick * 1000 / FPS).min(end), buf);
            }
            tick += 1;
        }
        let _ = child.kill();
        let _ = child.wait();
        if let Some(audio) = audio {
            let _ = audio.join();
        }
        while self.current(r.seq)
            && tick > 0
            && start.elapsed()
                < Duration::from_millis(end - r.start)
                    .min(Duration::from_millis(tick * 1000 / FPS + 50))
        {
            thread::sleep(Duration::from_millis(10));
        }
        ensure!(
            tick > 0,
            tr(
                "Cannot play this selection",
                "Не удалось воспроизвести выделение"
            )
        );
        Ok(())
    }
}

struct Output {
    rate: u32,
    stream: cpal::Stream,
    queue: Arc<Mutex<VecDeque<f32>>>,
}

impl Output {
    fn open() -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .context("No playback device")?;
        let config = device.default_output_config()?.config();
        let channels = config.channels as usize;
        let rate = config.sample_rate;
        let queue = Arc::new(Mutex::new(VecDeque::<f32>::with_capacity(
            rate as usize * 4,
        )));
        let samples = queue.clone();
        let stream = device.build_output_stream(
            config,
            move |out: &mut [f32], _| {
                out.fill(0.);
                let Ok(mut q) = samples.try_lock() else {
                    return;
                };
                for frame in out.chunks_exact_mut(channels) {
                    let Some(l) = q.pop_front() else {
                        break;
                    };
                    let r = q.pop_front().unwrap_or(l);
                    frame[0] = l;
                    if channels > 1 {
                        frame[1] = r;
                    }
                }
            },
            |_| {},
            Some(Duration::from_secs(2)),
        )?;
        Ok(Self {
            stream,
            rate,
            queue,
        })
    }
    fn feed(&self, mut audio: std::process::ChildStderr) -> thread::JoinHandle<()> {
        let q = self.queue.clone();
        let limit = self.rate as usize * 4;
        thread::spawn(move || {
            let mut buf = [0; 8192];
            let mut carry = 0;
            while let Ok(n) = audio.read(&mut buf[carry..]) {
                if n == 0 {
                    break;
                }
                let end = carry + n;
                let mut queue = q.lock().unwrap();
                for &chunk in buf[..end].as_chunks::<4>().0 {
                    if queue.len() < limit {
                        let sample = f32::from_le_bytes(chunk);
                        queue.push_back(if sample.is_finite() {
                            sample.clamp(-1., 1.)
                        } else {
                            0.
                        });
                    }
                }
                carry = end % 4;
                buf.copy_within(end - carry..end, 0);
            }
        })
    }
}
