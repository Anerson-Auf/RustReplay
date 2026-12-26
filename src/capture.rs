use crate::{
    audio::Audio,
    buffer::{Buffer, Clip, PACKET},
    config::{self, Settings},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    io::{BufRead, BufReader, Read},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Sender},
    },
    thread,
};
use windows_sys::Win32::System::{SystemInformation::GetLocalTime, Threading::CREATE_NO_WINDOW};

pub struct Session {
    pub buffer: Arc<Mutex<Buffer>>,
    stop: Sender<Result<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.stop.send(Ok(()));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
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
    if s.sound {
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
    cmd.args([
        "-c:v",
        "h264_nvenc",
        "-preset",
        "p2",
        "-tune",
        "ll",
        "-rc",
        "vbr",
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
        "-rc-lookahead",
        "0",
        "-zerolatency",
        "1",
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
    ensure!(offset == 0, "Поток оборвался");
    Ok(())
}

pub fn start(s: Settings, failed: impl FnOnce(String) + Send + 'static) -> Result<Session> {
    let mut cmd = ffmpeg()?;
    let (stop, rx) = mpsc::channel();
    let audio =
        if s.sound {
            cmd.stdin(Stdio::piped());
            Some(Audio::prepare(&mut cmd, stop.clone()).context(
                "Выключите системный звук в настройках захвата или проверьте устройство",
            )?)
        } else {
            cmd.stdin(Stdio::null());
            None
        };
    let source = format!(
        "ddagrab=output_idx={}:framerate={}:draw_mouse={}",
        s.output,
        s.fps,
        u8::from(s.cursor)
    );
    encode(&mut cmd, s, &source);
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    if let Some(audio) = audio {
        audio.feed(child.stdin.take().unwrap())
    }
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let buffer = Arc::new(Mutex::new(Buffer::new(s.seconds)));
    let ring = buffer.clone();
    let signal = stop.clone();
    thread::spawn(move || {
        let result = ingest(stdout, &ring)
            .and_then(|_| bail!("Захват прерван. Проверьте экран и драйвер NVIDIA"));
        let _ = signal.send(result);
    });
    let worker = thread::spawn(move || {
        let errors = thread::spawn(move || {
            let mut first = None;
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if first.is_none() {
                    first = Some(line);
                }
            }
            first
        });
        let result = rx.recv();
        let _ = child.kill();
        let _ = child.wait();
        let error = errors.join().ok().flatten();
        if let Ok(Err(reason)) = result {
            failed(match error {
                Some(text) => format!("{reason}\n{text}"),
                None => reason.to_string(),
            });
        }
    });
    Ok(Session {
        buffer,
        stop,
        worker: Some(worker),
    })
}

pub fn save(clip: Clip, dir: &Path) -> Result<PathBuf> {
    let mut t = Default::default();
    unsafe { GetLocalTime(&mut t) };
    let name = format!(
        "Replay {:04}-{:02}-{:02} {:02}-{:02}-{:02}.{:03}.mp4",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    );
    let path = dir.join(name);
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
        "Не удалось сохранить MP4. {}",
        String::from_utf8_lossy(&out.stderr)
    );
    written?;
    tmp.persist_noclobber(&path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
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
            let ring = Mutex::new(Buffer::new(2));
            ingest(&out.stdout[..], &ring)?;
            let ring = ring.into_inner().unwrap();
            assert!((2.6..2.8).contains(&ring.stats().0));
            let dir = tempfile::tempdir()?;
            let path = save(ring.snapshot()?, dir.path())?;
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
