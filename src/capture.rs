use crate::locale::tr;
use crate::{
    audio::Audio,
    buffer::{Buffer, Clip},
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
    pub fn drift(&self) -> Option<i64> {
        self.rings
            .iter()
            .filter_map(|r| r.upgrade()?.try_lock().ok()?.drift())
            .max_by_key(|d| d.unsigned_abs())
    }
    pub fn stats(&self) -> Option<(f32, usize)> {
        let mut stats = (f32::MAX, 0);
        for ring in &self.rings {
            let (time, len) = ring.upgrade()?.try_lock().ok()?.stats();
            stats = (stats.0.min(time), stats.1 + len);
        }
        Some(stats)
    }
    pub fn save(
        &self,
        dir: PathBuf,
        seconds: u32,
        done: impl FnOnce(Result<String>) + Send + 'static,
    ) {
        let rings: Option<Vec<_>> = self.rings.iter().map(|r| r.upgrade()).collect();
        thread::spawn(move || {
            done(
                rings
                    .context(tr("Capture has already stopped", "Захват уже завершён"))
                    .and_then(|r| save_batch(&r, &dir, seconds)),
            )
        });
    }
}

fn save_batch(rings: &[Ring], dir: &Path, seconds: u32) -> Result<String> {
    let name = timestamp();
    let clips: Vec<Clip> = rings
        .iter()
        .map(|r| r.lock().unwrap().snapshot(seconds))
        .collect::<Result<_>>()?;
    config::check_space(dir, clips.iter().map(Clip::bytes).sum())?;
    let duration = clips.iter().map(|c| c.1).fold(f32::MAX, f32::min);
    if clips.len() == 1 {
        save(clips.into_iter().next().unwrap(), dir, &name)?;
        return Ok(tr_format!(
            "{name}.mp4 · {duration:.1} s",
            "{name}.mp4 · {duration:.1} с"
        ));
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
    Ok(tr_format!(
        "2 clips · {name} · {duration:.1} s",
        "2 клипа · {name} · {duration:.1} с"
    ))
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
        &format!("{source}[v]{}", Audio::filters(s)),
        "-map",
        "[v]",
    ]);
    if s.audio() {
        Audio::map(cmd, s);
    }
    cmd.args(["-c:v", &s.codec.encoder(s.encoder)]);
    if s.encoder == Encoder::Intel {
        cmd.args(["-preset", "veryfast", "-async_depth", "2"]);
    } else if s.encoder == Encoder::Amd {
        cmd.args([
            "-usage",
            "lowlatency",
            "-quality",
            "speed",
            "-rc",
            "vbr_peak",
        ]);
    } else {
        cmd.args([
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
    ]);
    if s.adaptive {
        cmd.args([
            "-fps_mode",
            "vfr",
            "-force_key_frames",
            "expr:if(isnan(prev_forced_t),1,gte(t,prev_forced_t+1))",
        ]);
    } else {
        cmd.args(["-fps_mode", "cfr", "-r", &s.fps.to_string()]);
    }
    cmd.args([
        "-video_track_timescale",
        "90000",
        "-movflags",
        "+delay_moov+default_base_moof+frag_keyframe+skip_trailer",
        "-frag_duration",
        "100000",
        "-flush_packets",
        "1",
        "-f",
        "mp4",
        "pipe:1",
    ]);
}

fn ingest(input: impl Read, ring: &Mutex<Buffer>) -> Result<()> {
    crate::mp4::read(input, |info, data| ring.lock().unwrap().push(info, data))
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
    let mut filter = if s.hwnd != 0 || s.height != 0 {
        let target = if s.hwnd != 0 {
            format!("hwnd={}", s.hwnd)
        } else {
            format!("monitor_idx={output}")
        };
        let dimensions = if s.height > 0 {
            format!(":width={}:height={}", s.height * 16 / 9, s.height)
        } else {
            ":width=-2:height=-2".into()
        };
        format!(
            "gfxcapture={target}:max_framerate={}:capture_cursor={}:resize_mode=scale_aspect{dimensions}",
            s.fps,
            u8::from(s.cursor)
        )
    } else {
        format!(
            "ddagrab=output_idx={output}:framerate={}:draw_mouse={}:dup_frames={}",
            s.fps,
            u8::from(s.cursor),
            u8::from(!s.adaptive)
        )
    };
    if matches!(s.encoder, Encoder::Amd | Encoder::Intel) {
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
        Audio::configure(&mut cmd, s);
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
            "mp4",
            "-i",
            "pipe:0",
            "-map",
            "0:v:0",
            "-map",
            "0:a?",
            "-c",
            "copy",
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
    fn game_uses_only_the_selected_window() {
        let s = Settings {
            hwnd: 8765,
            height: 720,
            encoder: Encoder::Nvidia,
            ..Default::default()
        };
        let filter = source(0, s);
        assert!(filter.contains("gfxcapture=hwnd=8765:"));
        assert!(!filter.contains("hwdownload") && !filter.contains("monitor_idx"));
    }

    #[test]
    #[ignore = "requires FFmpeg and NVIDIA NVENC"]
    fn separate_tracks() -> Result<()> {
        let s = Settings {
            sound: true,
            mic: true,
            discord: true,
            game_audio: true,
            split: true,
            noise: true,
            ..Default::default()
        };
        let mut cmd = ffmpeg()?;
        cmd.args([
            "-f",
            "lavfi",
            "-i",
            "aevalsrc=0.1*sin(440*2*PI*t)|0|0.1*sin(880*2*PI*t)|0|0.1*sin(1760*2*PI*t)|0:s=48000",
            "-t",
            "3.45",
        ]);
        encode(&mut cmd, s, "testsrc2=size=320x180:rate=30");
        let out = cmd.output()?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let ring = Mutex::new(Buffer::new(2, 8_000_000, None));
        ingest(&out.stdout[..], &ring)?;
        let dir = tempfile::tempdir()?;
        let path = save(
            ring.into_inner().unwrap().snapshot(2)?,
            dir.path(),
            "tracks",
        )?;
        let probe = Command::new(config::executable("ffprobe.exe")?)
            .args([
                "-v",
                "error",
                "-select_streams",
                "a",
                "-show_entries",
                "stream=duration:stream_tags=handler_name",
                "-of",
                "json",
            ])
            .arg(&path)
            .output()?;
        let data: serde_json::Value = serde_json::from_slice(&probe.stdout)?;
        println!("{data}");
        for (i, name) in ["Mix", "Game", "Discord", "Microphone"].iter().enumerate() {
            assert_eq!(data["streams"][i]["tags"]["handler_name"], *name);
        }
        Ok(())
    }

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
        use crate::config::Codec;
        for (sound, codec) in [
            (true, Codec::H264),
            (false, Codec::Hevc),
            (true, Codec::Av1),
        ] {
            let s = Settings {
                sound,
                codec,
                adaptive: codec == Codec::Hevc,
                ..Settings::default()
            };
            let mut cmd = ffmpeg()?;
            if sound {
                cmd.args(["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"]);
            }
            cmd.args(["-t", "5.75"]);
            encode(&mut cmd, s, "testsrc2=size=640x360:rate=30");
            if codec == Codec::Av1 {
                let args: Vec<_> = cmd.get_args().map(|s| s.to_owned()).collect();
                let start = args.iter().position(|a| a == "-c:v").unwrap();
                let end = args.iter().position(|a| a == "-b:v").unwrap();
                cmd = ffmpeg()?;
                cmd.args(&args[..start])
                    .args([
                        "-c:v",
                        "libaom-av1",
                        "-cpu-used",
                        "8",
                        "-usage",
                        "realtime",
                        "-threads:v",
                        "2",
                        "-lag-in-frames",
                        "0",
                    ])
                    .args(&args[end..]);
            }
            let out = cmd.output()?;
            ensure!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let ring = Mutex::new(Buffer::new(2, 32_000_000, None));
            ingest(&out.stdout[..], &ring)?;
            let ring = ring.into_inner().unwrap();
            println!("stats {:?} drift {:?}", ring.stats(), ring.drift());
            assert!((2.6..2.85).contains(&ring.stats().0));
            let dir = tempfile::tempdir()?;
            let path = save(ring.snapshot(2)?, dir.path(), "roundtrip")?;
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
            assert_eq!(
                streams[0]["codec_name"],
                match codec {
                    Codec::H264 => "h264",
                    Codec::Hevc => "hevc",
                    Codec::Av1 => "av1",
                }
            );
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
