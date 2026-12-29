use super::*;
use crate::{library, mp4};
use serde_json::Value;
use std::fs;

fn render(encoder: Encoder, width: u32, split: bool) -> Result<Vec<u8>> {
    render_pattern(encoder, width, split, None)
}

fn render_pattern(
    encoder: Encoder,
    width: u32,
    split: bool,
    frame_gap: Option<u32>,
) -> Result<Vec<u8>> {
    let s = Settings {
        encoder,
        adaptive: frame_gap.is_some(),
        both: true,
        game_audio: split,
        discord: split,
        mic: split,
        split,
        ..Default::default()
    };
    let mut cmd = ffmpeg()?;
    let audio = if split {
        "aevalsrc=0.1*sin(440*2*PI*t)|0|0.1*sin(880*2*PI*t)|0|0.1*sin(1760*2*PI*t)|0:s=48000"
    } else {
        "sine=frequency=997:sample_rate=48000, aformat=channel_layouts=stereo"
    };
    cmd.args(["-f", "lavfi", "-i", audio, "-t", "5.75"]);
    let mut pattern = format!("testsrc2=size={width}x180:rate=30");
    if let Some(gap) = frame_gap {
        pattern.push_str(&format!(",setpts='PTS+{gap}*gte(N,30)'"));
    }
    if encoder == Encoder::Amd {
        pattern.push_str(",format=bgra,format=nv12");
    }
    encode(&mut cmd, s, &pattern);
    let out = cmd.output()?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(out.stdout)
}

fn ring_at(data: &[u8], tenths: u64, disk: Option<&Path>) -> Result<Ring> {
    let mut ring = Buffer::new(2, 16_000_000, disk.map(Path::to_owned));
    let mut done = false;
    mp4::read(data, |info, bytes| {
        if info
            .as_ref()
            .and_then(|f| f.end)
            .is_some_and(|end| end > tenths * 9_000)
        {
            done = true;
        }
        if !done {
            ring.push(info, bytes)?;
        }
        Ok(())
    })?;
    Ok(Arc::new(Mutex::new(ring)))
}

fn probe(path: &Path) -> Result<Value> {
    let out = Command::new(config::executable("ffprobe.exe")?)
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name,width,nb_frames,duration,start_time,sample_rate,channels:stream_tags=handler_name",
            "-of",
            "json",
        ])
        .arg(path)
        .output()?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let data: Value = serde_json::from_slice(&out.stdout)?;
    println!("{data}");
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
    Ok(data["streams"].clone())
}

fn pair(encoder: Encoder) -> Result<()> {
    let left = thread::spawn(move || render(encoder, 320, true));
    let right = render(encoder, 384, true);
    let (a, b) = (left.join().unwrap()?, right?);
    for disk in [false, true] {
        let dir = tempfile::tempdir()?;
        let storage = disk.then_some(dir.path());
        let rings = [ring_at(&a, 52, storage)?, ring_at(&b, 49, storage)?];
        save_batch(&rings, dir.path(), 2, 0)?;
        drop(rings);
        let mut files = library::clips(dir.path())?;
        files.sort();
        assert_eq!(files.len(), 2);
        let base = files[0]
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .strip_suffix(" - 1.mp4")
            .unwrap();
        assert_eq!(files[1], dir.path().join(format!("{base} - 2.mp4")));
        let streams = [probe(&files[0])?, probe(&files[1])?];
        for (tracks, width) in streams.iter().zip([320, 384]) {
            assert_eq!(tracks[0]["width"], width);
            assert_eq!(tracks[0]["codec_name"], "h264");
            assert_eq!(tracks[0]["nb_frames"], "57");
            assert_eq!(tracks.as_array().unwrap().len(), 5);
            for (i, label) in ["Mix", "Game", "Discord", "Microphone"].iter().enumerate() {
                let audio = &tracks[i + 1];
                assert_eq!(audio["codec_name"], "aac");
                assert_eq!(audio["sample_rate"], "48000");
                assert_eq!(audio["channels"], 2);
                assert_eq!(audio["tags"]["handler_name"], *label);
                for key in ["duration", "start_time"] {
                    let v: f64 = tracks[0][key].as_str().unwrap().parse()?;
                    let a: f64 = audio[key].as_str().unwrap().parse()?;
                    assert!((v - a).abs() <= 0.045);
                }
            }
        }
        let audio_packets = |file: &Path| -> Result<Vec<u8>> {
            let out = ffmpeg()?
                .arg("-i")
                .arg(file)
                .args(["-map", "0:a", "-c", "copy", "-f", "framecrc", "pipe:1"])
                .output()?;
            ensure!(out.status.success() && !out.stdout.is_empty());
            Ok(out.stdout)
        };
        ensure!(
            audio_packets(&files[0])? == audio_packets(&files[1])?,
            "AAC packets differ"
        );
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
    }
    Ok(())
}

#[test]
#[ignore = "requires FFmpeg, FFprobe and two NVENC sessions"]
fn nvenc_pair() -> Result<()> {
    pair(Encoder::Nvidia)
}

#[test]
#[ignore = "requires FFmpeg, FFprobe and NVENC"]
fn adaptive_keyframe_one_frame_late_does_not_add_a_second() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fast = render_pattern(Encoder::Nvidia, 320, false, Some(0))?;
    let slow = render_pattern(Encoder::Nvidia, 384, false, Some(1))?;
    let rings = [ring_at(&fast, 52, None)?, ring_at(&slow, 50, None)?];
    save_batch(&rings, dir.path(), 2, 0)?;
    let files = library::clips(dir.path())?;
    assert_eq!(files.len(), 2);
    for file in files {
        let tracks = probe(&file)?;
        assert_eq!(tracks[0]["nb_frames"], "57");
        let seconds = tracks[1]["duration"].as_str().unwrap().parse::<f64>()?;
        assert!((seconds - 1.9).abs() < 0.045);
    }
    Ok(())
}

#[test]
#[ignore = "requires FFmpeg, FFprobe and two AMF sessions"]
fn amf_pair() -> Result<()> {
    pair(Encoder::Amd)
}

#[test]
#[ignore = "requires FFmpeg, FFprobe and AMD AMF"]
fn amf_rolls_every_second() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = render(Encoder::Amd, 320, false)?;
    let ring = ring_at(&data, 52, None)?;
    let clip = ring.lock().unwrap().snapshot(2)?;
    assert!((clip.1 - 2.2).abs() < 0.01, "duration {}", clip.1);
    let observer = Reservation::new(dir.path(), 1)?;
    let path = save(clip, dir.path(), "Replay test", 1)?;
    let streams = probe(&path)?;
    assert_eq!(streams[0]["nb_frames"], "66");
    let original = fs::read(&path)?;
    let clip = ring.lock().unwrap().snapshot(2)?;
    assert!(save(clip, dir.path(), "Replay test", 1).is_err());
    observer.check(1_000_000_000 - original.len() as u64)?;
    assert!(
        observer
            .check(1_000_000_001 - original.len() as u64)
            .is_err()
    );
    assert_eq!(original, fs::read(path)?);
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

#[test]
#[ignore = "requires FFmpeg, FFprobe and NVENC"]
fn interrupted_recording_preserves_complete_fragments_and_trim_source() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = render(Encoder::Nvidia, 320, true)?;
    let mut buffer = Buffer::new(15, 1, None);
    buffer.recording = Some(library::Recording::new(
        dir.path(),
        "Replay continuous",
        Reservation::new(dir.path(), 1)?,
    )?);
    let ring = Mutex::new(buffer);
    assert!(ingest(&data[..data.len() - 10], &ring, || true).is_err());
    let mut buffer = ring.into_inner().unwrap();
    let name = buffer.recording.take().unwrap().finish()?;
    let file = dir.path().join(name);
    let original = fs::read(&file)?;
    assert!(data.starts_with(&original) && original.len() < data.len() - 10);
    assert_eq!(probe(&file)?.as_array().unwrap().len(), 5);
    let media = crate::editor::probe(&file)?;
    let cut = |start, end| {
        crate::editor::trim(
            &file,
            media,
            crate::editor::Range {
                start,
                end,
                ..crate::editor::Range::full(media.duration)
            },
            0,
            false,
        )
    };
    assert!(cut(3000, 2000).is_err());
    let copy = cut(1000, 3000)?;
    let tracks = probe(&copy.path)?;
    assert_eq!(tracks.as_array().unwrap().len(), 5);
    assert_eq!(fs::read(&file)?, original);
    assert!(cut(20_000, media.duration).is_err());
    assert_eq!(fs::read_dir(dir.path())?.count(), 2);
    Ok(())
}

#[test]
#[ignore = "requires FFmpeg"]
fn early_encoder_exit_keeps_diagnostic_and_stops_launch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let s = Settings {
        sound: false,
        mic: false,
        both: true,
        encoder: Encoder::Nvidia,
        ..Default::default()
    };
    let rings = s
        .screens()
        .iter()
        .map(|_| Arc::new(Mutex::new(Buffer::new(2, 1_000_000, None))))
        .collect();
    let (tx, rx) = mpsc::channel();
    let result = run(
        s,
        dir.path(),
        rings,
        tx,
        rx,
        |output, settings, ring, signal| {
            assert_eq!(output, 0);
            let mut cmd = ffmpeg()?;
            cmd.args([
                "-f",
                "lavfi",
                "-i",
                "color=s=160x96:d=0.1",
                "-c:v",
                "replay_missing_encoder",
                "-f",
                "mp4",
                "pipe:1",
            ]);
            let mut p = spawn_process(cmd, output, settings, ring, signal, || {
                panic!("unexpected readiness")
            })?;
            // Force the first encoder to fail before the second launch check.
            p.reader.take().unwrap().join().unwrap();
            Ok(p)
        },
    );
    let error = format!("{:#}", result.unwrap_err());
    assert!(
        error.contains("Display 1") && error.contains("NVENC"),
        "{error}"
    );
    assert!(error.contains("replay_missing_encoder"), "{error}");
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    Ok(())
}
