use crate::locale::tr;
use crate::{
    audio::Audio,
    buffer::{Buffer, Clip},
    config::{self, Encoder, Settings},
    library::Reservation,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    io::{self, Read},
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
    quota: u64,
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
        let quota = self.quota;
        let rings: Option<Vec<_>> = self.rings.iter().map(|r| r.upgrade()).collect();
        thread::spawn(move || {
            done(
                rings
                    .context(tr("Capture has already stopped", "Захват уже завершён"))
                    .and_then(|r| save_batch(&r, &dir, seconds, quota)),
            )
        });
    }
}

fn save_batch(rings: &[Ring], dir: &Path, seconds: u32, quota: u64) -> Result<String> {
    let name = timestamp();
    let clips = match rings {
        [ring] => vec![ring.lock().unwrap().snapshot(seconds)?],
        [left, right] => {
            let left = left.lock().unwrap();
            let right = right.lock().unwrap();
            left.snapshot_pair(&right, seconds)?.into()
        }
        _ => bail!(tr("Invalid display count", "Неверное количество экранов")),
    };
    let bytes = clips.iter().map(Clip::bytes).sum::<u64>() + 128 * 1024;
    config::check_space(dir, bytes + 16 * 1024 * 1024)?;
    let budget = Reservation::new(dir, quota)?;
    budget.check(bytes)?;
    let duration = clips.iter().map(|c| c.1).fold(f32::MAX, f32::min);
    if clips.len() == 1 {
        save(clips.into_iter().next().unwrap(), dir, &name, quota)?;
        return Ok(tr_format!(
            "{name}.mp4, {duration:.1} s",
            "{name}.mp4, {duration:.1} с"
        ));
    }
    for (i, clip) in clips.into_iter().enumerate() {
        save(clip, dir, &format!("{name} - {}", i + 1), quota).with_context(|| {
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
        "2 clips, {name}, {duration:.1} s",
        "2 клипа, {name}, {duration:.1} с"
    ))
}

pub fn ffmpeg() -> Result<Command> {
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
        // In low-latency mode AMF can ignore -g without explicit IDR requests.
        cmd.args([
            "-forced_idr",
            "1",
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
        if s.encoder == Encoder::Amd {
            cmd.args(["-force_key_frames", "expr:gte(t,n_forced)"]);
        }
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

fn ingest(input: impl Read, ring: &Mutex<Buffer>, ready: impl Fn() -> bool) -> Result<()> {
    let mut notified = false;
    crate::mp4::read(input, |info, data| {
        let mut buffer = ring.lock().unwrap();
        buffer.push(info, data)?;
        if !notified
            && buffer.recording.is_none()
            && buffer.stats().0 >= crate::buffer::MIN_REPLAY_SECONDS
        {
            drop(buffer);
            notified = ready();
        }
        Ok(())
    })
}

fn when_all_ready(rings: Vec<Ring>, ready: impl FnOnce()) -> impl Fn() -> bool + Clone {
    let pending = Arc::new(Mutex::new(Some(ready)));
    move || {
        let mut pending = pending.lock().unwrap();
        if pending.is_none() {
            return true;
        }
        if let [left, right] = rings.as_slice() {
            let left = left.lock().unwrap();
            let right = right.lock().unwrap();
            if left.shared_window(&right).is_err() {
                return false;
            }
        }
        let notify = pending.take().unwrap();
        drop(pending);
        notify();
        true
    }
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
    ready: impl Fn() -> bool + Send + 'static,
) -> Result<Process> {
    let mut cmd = ffmpeg()?;
    if s.audio() {
        cmd.stdin(Stdio::piped());
        Audio::configure(&mut cmd, s);
    } else {
        cmd.stdin(Stdio::null());
    }
    encode(&mut cmd, s, &source(output, s));
    spawn_process(cmd, output, s, ring, signal, ready)
}

fn encoder_name(output: u32, encoder: Encoder) -> String {
    tr_format!(
        "Display {}, {}",
        "Экран {}, {}",
        output + 1,
        encoder.label()
    )
}

fn diagnostic(mut stderr: impl Read) -> Option<String> {
    // Keep draining even for a long message or non-UTF-8 driver output.
    let mut bytes = vec![];
    let _ = stderr.by_ref().take(4096).read_to_end(&mut bytes);
    let _ = io::copy(&mut stderr, &mut io::sink());
    String::from_utf8_lossy(&bytes)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

fn spawn_process(
    mut cmd: Command,
    output: u32,
    s: Settings,
    ring: Ring,
    signal: Sender<Result<()>>,
    ready: impl Fn() -> bool + Send + 'static,
) -> Result<Process> {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let errors = thread::spawn(move || {
        diagnostic(stderr).map(|reason| {
            if s.both {
                tr_format!("Display {}. {reason}", "Экран {}. {reason}", output + 1)
            } else {
                reason
            }
        })
    });
    let reader = thread::spawn(move || {
        let result = ingest(stdout, &ring, ready).and_then(|_| {
            bail!(tr(
                "Capture stopped. Check your driver and encoder",
                "Захват прерван. Проверьте драйвер и кодировщик"
            ))
        });
        let _ = signal.send(result.with_context(|| encoder_name(output, s.encoder)));
    });
    Ok(Process {
        child,
        reader: Some(reader),
        errors: Some(errors),
    })
}

fn finish(mut processes: Vec<Process>, result: Result<()>) -> Result<()> {
    for p in &mut processes {
        let _ = p.child.kill();
    }
    if let Err(error) = &result {
        let mut details = Vec::new();
        for p in &mut processes {
            if let Some(reason) = p.errors.take().and_then(|h| h.join().ok()).flatten() {
                details.push(reason);
            }
        }
        if !details.is_empty() {
            bail!("{error:#}\n{}", details.join("\n"));
        }
    }
    result
}

fn run(
    s: Settings,
    dir: &Path,
    rings: Vec<Ring>,
    signal: Sender<Result<()>>,
    rx: mpsc::Receiver<Result<()>>,
    mut launch: impl FnMut(u32, Settings, Ring, Sender<Result<()>>) -> Result<Process>,
) -> Result<()> {
    if let Ok(result) = rx.try_recv() {
        return result;
    }
    crate::tools::check(s.hwnd != 0 || s.height != 0)?;
    if s.continuous {
        config::check_space(dir, 64 * 1024 * 1024)?;
        let name = timestamp();
        for (i, ring) in rings.iter().enumerate() {
            let name = if rings.len() > 1 {
                format!("{name} - {}", i + 1)
            } else {
                name.clone()
            };
            ring.lock().unwrap().recording = Some(crate::library::Recording::new(
                dir,
                &name,
                Reservation::new(dir, s.quota)?,
            )?);
        }
    } else {
        config::check_space(dir, s.disk_bytes())?;
        Reservation::new(dir, s.quota)?.check(1)?;
    }
    if s.disk && !s.continuous {
        tempfile::tempfile_in(dir).context(tr(
            "Could not create the buffer in the selected folder",
            "Не удалось создать буфер в выбранной папке",
        ))?;
    }
    if let Ok(result) = rx.try_recv() {
        return result;
    }
    let audio = s
        .audio()
        .then(|| Audio::prepare(s, signal.clone()))
        .transpose()?;
    let mut processes = Vec::new();
    for (output, ring) in s.screens().into_iter().zip(rings) {
        if let Ok(result) = rx.try_recv() {
            return finish(processes, result);
        }
        if s.hwnd != 0 {
            ensure!(
                crate::apps::same_window(s),
                tr("Game closed", "Игра закрыта")
            );
        }
        match launch(output, s, ring, signal.clone()) {
            Ok(process) => processes.push(process),
            Err(error) => {
                return finish(
                    processes,
                    Err(error.context(encoder_name(output, s.encoder))),
                );
            }
        }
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
    let result = loop {
        match rx.recv_timeout(std::time::Duration::from_secs(1)) {
            Ok(result) => break result,
            Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
            Err(_) if s.hwnd != 0 && !crate::apps::same_window(s) => break Ok(()),
            Err(_) if !crate::apps::audio_available(s) => {
                break Err(anyhow::anyhow!(tr(
                    "Audio source closed. Check Audio settings.",
                    "Источник звука закрылся. Проверьте вкладку Звук."
                )));
            }
            Err(_) => {}
        }
    };
    let result = finish(processes, result);
    if let Some(mixer) = mixer {
        let _ = mixer.join();
    }
    result
}

pub fn start(
    s: Settings,
    dir: PathBuf,
    ready: impl FnOnce() + Send + 'static,
    done: impl FnOnce(Result<Option<String>>) + Send + 'static,
) -> Session {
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
        quota: s.quota,
        rings: rings.iter().map(Arc::downgrade).collect(),
        stop: stop.clone(),
    };
    thread::spawn(move || {
        let ready = when_all_ready(rings.clone(), ready);
        let result = run(
            s,
            &dir,
            rings.clone(),
            stop,
            rx,
            |output, settings, ring, signal| {
                start_process(output, settings, ring, signal, ready.clone())
            },
        );
        let mut saved = vec![];
        if s.continuous {
            for ring in rings {
                let mut buffer = ring.lock().unwrap();
                let (seconds, _) = buffer.stats();
                if let Some(rec) = buffer.recording.take()
                    && seconds > 0.
                {
                    saved.push(rec.finish().map(|name| {
                        tr_format!("{name} · {seconds:.1} s", "{name} · {seconds:.1} с")
                    }));
                }
            }
        }
        done((|| {
            let names = saved.into_iter().collect::<Result<Vec<_>>>()?;
            if !names.is_empty() {
                let name = names.join(", ");
                result.with_context(|| {
                    tr_format!("Recording kept · {name}", "Запись сохранена · {name}")
                })?;
                Ok(Some(name))
            } else {
                result?;
                Ok(None)
            }
        })())
    });
    session
}

pub fn timestamp() -> String {
    let mut t = Default::default();
    unsafe { GetLocalTime(&mut t) };
    format!(
        "Replay {:04}-{:02}-{:02} {:02}-{:02}-{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

fn save(clip: Clip, dir: &Path, name: &str, quota: u64) -> Result<PathBuf> {
    let path = dir.join(format!("{name}.mp4"));
    let tmp = tempfile::Builder::new().suffix(".part").tempfile_in(dir)?;
    let mut child = ffmpeg()?
        .args([
            "-xerror",
            "-abort_on",
            "empty_output_stream",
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
    let mut budget = Reservation::new(dir, quota)?;
    budget.reserve(tmp.as_file().metadata()?.len())?;
    tmp.persist_noclobber(&path)?;
    budget.commit(0);
    Ok(path)
}

#[cfg(test)]
mod roundtrip;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readiness_waits_for_both_displays() -> Result<()> {
        let rings = [(); 2].map(|_| Arc::new(Mutex::new(Buffer::new(15, 4096, None))));
        let push = |index: usize, start, end| {
            let mut ring = rings[index].lock().unwrap();
            if start == 0 {
                ring.push(None, b"init")?;
            }
            ring.push(
                Some(crate::mp4::Fragment {
                    key: start == 0,
                    start: Some(start),
                    end: Some(end),
                    ..Default::default()
                }),
                b"video",
            )
        };
        let (tx, rx) = mpsc::channel();
        let ready = when_all_ready(rings.to_vec(), move || tx.send(()).unwrap());
        // With 100 ms fragments, 25 FPS crosses 500 ms at 600 ms, from 480 ms.
        push(0, 0, 43_200)?;
        push(0, 43_200, 54_000)?;
        assert!(!ready());
        assert!(rx.try_recv().is_err());
        push(1, 0, 45_000)?;
        assert!(!ready());
        let snapshot = || {
            rings[0]
                .lock()
                .unwrap()
                .snapshot_pair(&rings[1].lock().unwrap(), 15)
        };
        assert!(snapshot().is_err());
        assert!(rx.try_recv().is_err(), "announced an unsavable pair");
        push(1, 45_000, 54_000)?;
        assert!(ready.clone()());
        snapshot()?;
        assert_eq!(rx.try_recv(), Ok(()));
        assert!(ready());
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn drift_uses_the_largest_signed_offset_across_displays() -> Result<()> {
        let mut rings = vec![];
        for audio in [
            [Some(92_700), None, None, None],
            [Some(72_000), Some(90_000), None, None],
        ] {
            let mut ring = Buffer::new(15, 4096, None);
            ring.push(
                Some(crate::mp4::Fragment {
                    key: true,
                    start: Some(0),
                    end: Some(90_000),
                    audio,
                }),
                b"fragment",
            )?;
            rings.push(Arc::new(Mutex::new(ring)));
        }
        let session = Session {
            quota: 0,
            stop: mpsc::channel().0,
            rings: rings.iter().map(Arc::downgrade).collect(),
        };
        assert_eq!(session.drift(), Some(-200));
        rings.pop();
        assert_eq!(session.drift(), Some(30));
        Ok(())
    }

    #[test]
    #[ignore = "requires an interactive desktop, gfxcapture and NVENC"]
    fn own_window_record_and_trim() -> Result<()> {
        use crate::library;
        use std::{
            ptr::null_mut,
            time::{Duration, Instant},
        };
        use windows_sys::{Win32::UI::WindowsAndMessaging::*, core::w};
        crate::tools::check(true)?;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("Rust Replay test"),
                WS_POPUP | WS_VISIBLE,
                30,
                30,
                384,
                216,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        ensure!(!hwnd.is_null(), "no test window");
        for continuous in [false, true] {
            let s = Settings {
                sound: false,
                continuous,
                encoder: Encoder::Nvidia,
                adaptive: true,
                game_pid: std::process::id(),
                hwnd: hwnd as usize,
                height: 720,
                cursor: false,
                ..Default::default()
            };
            let dir = tempfile::tempdir()?;
            let (tx, rx) = mpsc::channel();
            let start_time = Instant::now();
            let (ready, started) = mpsc::channel();
            let capture = start(
                s,
                dir.path().to_owned(),
                move || ready.send(()).unwrap(),
                move |out| {
                    let _ = tx.send(out);
                },
            );
            let mut stats = (0., 0);
            while start_time.elapsed() < Duration::from_secs(7) && stats.0 < 2.8 {
                let t = start_time.elapsed().as_millis();
                let text: Vec<u16> = format!("Rust Replay  ·  {t}")
                    .encode_utf16()
                    .chain([0])
                    .collect();
                unsafe {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    SetWindowTextW(hwnd, text.as_ptr());
                    windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd, std::ptr::null(), 1);
                }
                std::thread::sleep(Duration::from_millis(32));
                if let Ok(out) = rx.try_recv() {
                    anyhow::bail!("unexpected stop {:?}", out);
                }
                if let Some(value) = capture.stats() {
                    stats = value;
                }
            }
            assert_eq!(started.try_iter().count(), 1);
            println!("continuous={continuous} stats={stats:?}");
            if !continuous {
                let (done, saved) = mpsc::channel();
                capture.save(dir.path().into(), 1, move |result| {
                    let _ = done.send(result);
                });
                let _name = saved.recv_timeout(Duration::from_secs(5))??;
                let path = library::clips(dir.path())?.remove(0);
                assert_eq!(
                    crate::preview::still(&path, 0)?.len(),
                    (crate::preview::WIDTH * crate::preview::HEIGHT * 4) as usize
                );
            }
            capture.stop();
            let name = rx.recv_timeout(Duration::from_secs(4))??;
            assert_eq!(name.is_some(), continuous);
            assert!(stats.0 > 2.5);
            if continuous {
                let path = library::clips(dir.path())?.remove(0);
                assert_eq!(
                    crate::preview::still(&path, 0)?.len(),
                    (crate::preview::WIDTH * crate::preview::HEIGHT * 4) as usize
                );
                let media = crate::editor::probe(&path)?;
                let trimmed = crate::editor::trim(
                    &path,
                    media,
                    crate::editor::Range {
                        start: 1000,
                        end: 2000,
                        ..crate::editor::Range::full(media.duration)
                    },
                    1,
                    false,
                )?;
                assert!(trimmed.path.is_file() && path.is_file());
                assert_eq!(library::clips(dir.path())?.len(), 2);
            }
        }
        unsafe {
            DestroyWindow(hwnd);
        }
        Ok(())
    }

    #[test]
    fn queued_stop_skips_capture_setup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for continuous in [false, true] {
            let s = Settings {
                continuous,
                sound: false,
                ..Default::default()
            };
            let (tx, rx) = mpsc::channel();
            tx.send(Ok(()))?;
            run(
                s,
                &dir.path().join("unavailable"),
                vec![Arc::new(Mutex::new(Buffer::new(15, 4096, None)))],
                tx,
                rx,
                |_, _, _, _| panic!("started an encoder after cancellation"),
            )?;
        }
        assert_eq!(dir.path().read_dir()?.count(), 0);
        Ok(())
    }

    #[test]
    fn library_limit_preserves_the_last_complete_fragment() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut file =
            crate::library::Recording::new(dir.path(), "Replay test", Reservation::with_limit(6))?;
        file.append(b"hello")?;
        assert!(file.append(b"world").is_err());
        let name = file.finish()?;
        assert_eq!(std::fs::read(dir.path().join(name))?, b"hello");
        assert_eq!(crate::library::budget(dir.path(), 1)?, 999_999_995);
        Ok(())
    }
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
        ingest(&out.stdout[..], &ring, || true)?;
        let dir = tempfile::tempdir()?;
        let path = save(
            ring.into_inner().unwrap().snapshot(2)?,
            dir.path(),
            "tracks",
            0,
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
        let flags: Vec<_> = cmd.get_args().collect();
        assert!(flags.windows(2).any(|p| p == ["-forced_idr", "1"]));
        assert!(
            flags
                .windows(2)
                .any(|p| p == ["-force_key_frames", "expr:gte(t,n_forced)"])
        );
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
            ingest(&out.stdout[..], &ring, || true)?;
            let ring = ring.into_inner().unwrap();
            println!("stats {:?} drift {:?}", ring.stats(), ring.drift());
            assert!((2.6..2.85).contains(&ring.stats().0));
            let dir = tempfile::tempdir()?;
            let path = save(ring.snapshot(2)?, dir.path(), "roundtrip", 0)?;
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
