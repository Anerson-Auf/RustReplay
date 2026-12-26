use crate::locale::tr;
use crate::{
    audio::Audio,
    buffer::{Buffer, Clip, PACKET},
    config::{self, Encoder, Settings},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    io::{BufRead, BufReader, Read},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Sender},
    },
    thread,
};
use windows_sys::Win32::System::{SystemInformation::GetLocalTime, Threading::CREATE_NO_WINDOW};

type Ring = Arc<Mutex<Buffer>>;
pub struct Session {
    rings: Vec<std::sync::Weak<Mutex<Buffer>>>,
    stop: Sender<Result<()>>,
}

impl Session {
    pub fn stop(&self) {
        let _ = self.stop.send(Ok(()));
    }
    pub fn stats(&self) -> Option<(f32, usize)> {
        let mut stats = (f32::MAX, 0);
        for ring in &self.rings {
            let (time, len) = ring.upgrade()?.try_lock().ok()?.stats();
            stats = (stats.0.min(time), stats.1 + len);
        }
        Some(stats)
    }
    pub fn save(&self, dir: PathBuf, done: impl FnOnce(Result<String>) + Send + 'static) {
        let rings: Option<Vec<_>> = self.rings.iter().map(|r| r.upgrade()).collect();
        thread::spawn(move || {
            done(
                rings
                    .context(tr("Capture has already stopped", "Захват уже завершён"))
                    .and_then(|r| save_batch(&r, &dir)),
            )
        });
    }
}

fn save_batch(rings: &[Ring], dir: &Path) -> Result<String> {
    let name = timestamp();
    let clips: Vec<Clip> = rings
        .iter()
        .map(|r| r.lock().unwrap().snapshot())
        .collect::<Result<_>>()?;
    config::check_space(dir, clips.iter().map(Clip::bytes).sum())?;
    if clips.len() == 1 {
        save(clips.into_iter().next().unwrap(), dir, &name)?;
        return Ok(format!("{name}.mp4"));
    }
    for (i, clip) in clips.into_iter().enumerate() {
        save(clip, dir, &format!("{name} - {}", i + 1)).with_context(|| {
            if i == 0 {
                tr(
                    "Could not save the first display",
                    "Не удалось сохранить первый экран",
                )
            } else {
                tr(
                    "First clip saved. Could not save the second clip",
                    "Первый клип сохранён. Второй сохранить не удалось",
                )
            }
        })?;
    }
    Ok(tr_format!("2 clips · {name}", "2 клипа · {name}"))
}

fn ffmpeg() -> Result<Command> {
    let mut cmd = Command::new(config::executable("ffmpeg.exe")?);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error"]);
    Ok(cmd)
}

fn encode(cmd: &mut Command, s: Settings, source: &str) {
    let rate = format!("{}M", s.mbps);
    cmd.args([
        "-filter_complex_threads",
        "1",
        "-filter_complex",
        &format!("{source}[v]"),
        "-map",
        "[v]",
    ]);
    if s.audio() {
        cmd.args([
            "-map",
            "0:a",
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
    if s.encoder == Encoder::Amd {
        cmd.args([
            "-c:v",
            "h264_amf",
            "-usage",
            "lowlatency",
            "-quality",
            "speed",
            "-rc",
            "vbr_peak",
        ]);
    } else {
        cmd.args([
            "-c:v",
            "h264_nvenc",
            "-preset",
            "p2",
            "-tune",
            "ll",
            "-rc",
            "vbr",
            "-rc-lookahead",
            "0",
            "-zerolatency",
            "1",
        ]);
    }
    cmd.args([
        "-b:v",
        &rate,
        "-maxrate",
        &rate,
        "-bufsize",
        &rate,
        "-bf",
        "0",
        "-g",
        &s.fps.to_string(),
        "-fps_mode",
        "cfr",
        "-r",
        &s.fps.to_string(),
        "-mpegts_start_pid",
        "256",
        "-mpegts_pmt_start_pid",
        "4096",
        "-muxdelay",
        "0",
        "-flush_packets",
        "1",
        "-f",
        "mpegts",
        "pipe:1",
    ]);
}

fn ingest(mut input: impl Read, ring: &Mutex<Buffer>) -> Result<()> {
    let mut data = [0u8; PACKET * 256];
    let mut offset = 0;
    loop {
        let n = input.read(&mut data[offset..])?;
        if n == 0 {
            break;
        }
        let end = offset + n;
        offset = end % PACKET;
        ring.lock().unwrap().push(&data[..end - offset])?;
        data.copy_within(end - offset..end, 0);
    }
    ensure!(offset == 0, tr("Stream interrupted", "Поток оборвался"));
    Ok(())
}

struct Process {
    child: Child,
    reader: Option<thread::JoinHandle<()>>,
    errors: Option<thread::JoinHandle<Option<String>>>,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(errors) = self.errors.take() {
            let _ = errors.join();
        }
    }
}

fn source(output: u32, s: Settings) -> String {
    let mut filter = format!(
        "ddagrab=output_idx={output}:framerate={}:draw_mouse={}",
        s.fps,
        u8::from(s.cursor)
    );
    if s.encoder == Encoder::Amd {
        // FFmpeg 7 AMF does not accept the BGRA surface produced by ddagrab.
        filter.push_str(",hwdownload,format=bgra,format=nv12");
    }
    filter
}

fn start_process(
    output: u32,
    s: Settings,
    ring: Ring,
    signal: Sender<Result<()>>,
) -> Result<Process> {
    let mut cmd = ffmpeg()?;
    if s.audio() {
        cmd.stdin(Stdio::piped());
        Audio::configure(&mut cmd);
    } else {
        cmd.stdin(Stdio::null());
    }
    encode(&mut cmd, s, &source(output, s));
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let errors = thread::spawn(move || {
        let mut lines = BufReader::new(stderr).lines().map_while(Result::ok);
        let first = lines.next();
        for _ in lines {}
        first
    });
    let reader = thread::spawn(move || {
        let result = ingest(stdout, &ring).and_then(|_| {
            bail!(tr(
                "Capture stopped. Check your driver and encoder",
                "Захват прерван. Проверьте драйвер и кодировщик"
            ))
        });
        let _ = signal.send(result.with_context(|| {
            tr_format!(
                "Display {} · {}",
                "Экран {} · {}",
                output + 1,
                s.encoder.label()
            )
        }));
    });
    Ok(Process {
        child,
        reader: Some(reader),
        errors: Some(errors),
    })
}

fn run(
    s: Settings,
    dir: &Path,
    rings: Vec<Ring>,
    signal: Sender<Result<()>>,
    rx: mpsc::Receiver<Result<()>>,
) -> Result<()> {
    config::check_space(dir, s.disk_bytes())?;
    if s.disk {
        tempfile::tempfile_in(dir).context(tr(
            "Could not create the buffer in the selected folder",
            "Не удалось создать буфер в выбранной папке",
        ))?;
    }
    let audio = s
        .audio()
        .then(|| Audio::prepare(s, signal.clone()))
        .transpose()?;
    let mut processes = Vec::new();
    for (output, ring) in s.screens().into_iter().zip(rings) {
        if let Ok(result) = rx.try_recv() {
            return result;
        }
        processes.push(start_process(output, s, ring, signal.clone())?);
    }
    let mixer = audio.map(|audio| {
        audio.feed(
            processes
                .iter_mut()
                .map(|p| p.child.stdin.take().unwrap())
                .collect(),
            signal,
        )
    });
    let result = rx.recv()?;
    for p in &mut processes {
        let _ = p.child.kill();
    }
    let mut reason = None;
    for p in &mut processes {
        if let Some(errors) = p.errors.take() {
            let detail = errors.join().ok().flatten();
            reason = reason.or(detail);
        }
    }
    drop(processes);
    if let Some(mixer) = mixer {
        let _ = mixer.join();
    }
    if let (Err(error), Some(reason)) = (&result, reason) {
        bail!("{error:#}\n{reason}")
    }
    result
}

pub fn start(s: Settings, dir: PathBuf, done: impl FnOnce(Result<()>) + Send + 'static) -> Session {
    let (stop, rx) = mpsc::channel();
    let rings: Vec<_> = s
        .screens()
        .iter()
        .map(|_| {
            Arc::new(Mutex::new(Buffer::new(
                s.seconds,
                s.stream_limit(),
                s.disk.then(|| dir.clone()),
            )))
        })
        .collect();
    let session = Session {
        rings: rings.iter().map(Arc::downgrade).collect(),
        stop: stop.clone(),
    };
    thread::spawn(move || done(run(s, &dir, rings, stop, rx)));
    session
}

fn timestamp() -> String {
    let mut t = Default::default();
    unsafe { GetLocalTime(&mut t) };
    format!(
        "Replay {:04}-{:02}-{:02} {:02}-{:02}-{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

fn save(clip: Clip, dir: &Path, name: &str) -> Result<PathBuf> {
    let path = dir.join(format!("{name}.mp4"));
    let tmp = tempfile::Builder::new().suffix(".part").tempfile_in(dir)?;
    let mut child = ffmpeg()?
        .args([
            "-y",
            "-f",
            "mpegts",
            "-i",
            "pipe:0",
            "-map",
            "0:v:0",
            "-map",
            "0:a?",
            "-c",
            "copy",
            "-bsf:a",
            "aac_adtstoasc",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ])
        .arg(tmp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let writer = thread::spawn(move || clip.write(&mut input));
    let out = child.wait_with_output()?;
    let written = writer.join().unwrap();
    ensure!(
        out.status.success(),
        tr_format!(
            "Could not save MP4. {}",
            "Не удалось сохранить MP4. {}",
            String::from_utf8_lossy(&out.stderr)
        )
    );
    written?;
    tmp.persist_noclobber(&path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn amd_uses_its_own_encoder_and_nv12() {
        let s = Settings {
            encoder: Encoder::Amd,
            fps: 240,
            both: true,
            ..Default::default()
        };
        let mut cmd = Command::new("ffmpeg");
        encode(&mut cmd, s, &source(s.screens()[1], s));
        let args = format!("{cmd:?}");
        assert!(args.contains("output_idx=1:framerate=240"));
        assert!(
            args.contains("h264_amf") && args.contains("format=nv12") && !args.contains("nvenc")
        );
    }
    #[test]
    #[ignore = "requires FFmpeg and NVIDIA NVENC"]
    fn nvenc_round_trip() -> Result<()> {
        for sound in [true, false] {
            let s = Settings {
                sound,
                ..Settings::default()
            };
            let mut cmd = ffmpeg()?;
            if sound {
                cmd.args(["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"]);
            }
            cmd.args(["-t", "5.75"]);
            encode(&mut cmd, s, "testsrc2=size=640x360:rate=30");
            let out = cmd.output()?;
            ensure!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let ring = Mutex::new(Buffer::new(2, 32_000_000, None));
            ingest(&out.stdout[..], &ring)?;
            let ring = ring.into_inner().unwrap();
            assert!((2.6..2.8).contains(&ring.stats().0));
            let dir = tempfile::tempdir()?;
            let path = save(ring.snapshot()?, dir.path(), "roundtrip")?;
            let probe = Command::new(config::executable("ffprobe.exe")?)
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "stream=codec_name,duration",
                    "-of",
                    "json",
                ])
                .arg(&path)
                .output()?;
            let data: serde_json::Value = serde_json::from_slice(&probe.stdout)?;
            println!("{data}");
            let streams = data["streams"].as_array().unwrap();
            assert_eq!(streams.len(), 1 + usize::from(sound));
            assert_eq!(streams[0]["codec_name"], "h264");
            if sound {
                assert_eq!(streams[1]["codec_name"], "aac");
            }
            for stream in streams {
                assert!(
                    (2.5..2.85).contains(&stream["duration"].as_str().unwrap().parse::<f32>()?)
                );
            }
            let check = ffmpeg()?
                .args(["-xerror", "-threads", "1", "-i"])
                .arg(path)
                .args(["-f", "null", "-"])
                .output()?;
            ensure!(
                check.status.success(),
                "{}",
                String::from_utf8_lossy(&check.stderr)
            );
        }
        Ok(())
    }
}
