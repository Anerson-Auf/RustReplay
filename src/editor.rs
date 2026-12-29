use crate::{capture::ffmpeg, config, library, locale::tr};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};
use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    In,
    Out,
    Head,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub duration: u64,
    pub start: u64,
    pub end: u64,
    pub head: u64,
    pub drag: Option<Handle>,
    pub anchor: (i32, u64),
}

pub fn time(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}.{:02}", s / 60, s % 60, ms % 1000 / 10)
}

pub fn seconds(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

impl Range {
    pub fn full(duration: u64) -> Self {
        Self {
            duration,
            end: duration,
            ..Default::default()
        }
    }
    pub fn changed(self) -> bool {
        self.start > 0 || self.end < self.duration
    }
    pub fn length(self) -> u64 {
        self.end - self.start
    }
    pub fn x(self, ms: u64) -> i32 {
        (ms as f64 / self.duration.max(1) as f64 * 424.).round() as i32 + 12
    }
    pub fn hit(self, x: i32) -> Handle {
        let a = self.x(self.start);
        let b = self.x(self.end);
        if x <= a + 6 && x >= a - 12 && x <= (a + b) / 2 {
            Handle::In
        } else if x >= b - 6 && x <= b + 12 {
            Handle::Out
        } else {
            Handle::Head
        }
    }
    pub fn grab(&mut self, x: i32) {
        let handle = self.hit(x);
        let at = match handle {
            Handle::In => self.start,
            Handle::Out => self.end,
            Handle::Head => self.time_at(x),
        };
        self.drag = Some(handle);
        self.anchor = (x, at);
    }
    fn time_at(self, x: i32) -> u64 {
        ((x - 12).clamp(0, 424) as f64 / 424. * self.duration as f64).round() as u64
    }
    pub fn drag_to(&mut self, x: i32) {
        if let Some(handle) = self.drag {
            let (origin, at) = self.anchor;
            let t = if handle == Handle::Head {
                self.time_at(x)
            } else {
                let delta = ((x - origin) as f64 * self.duration as f64 / 424.).round() as i64;
                at.saturating_add_signed(delta)
            };
            self.adjust(handle, t);
        }
    }
    pub fn adjust(&mut self, handle: Handle, t: u64) {
        let min = 100.min(self.duration);
        self.head = match handle {
            Handle::In => {
                self.start = t.min(self.end - min);
                self.start
            }
            Handle::Out => {
                self.end = t.clamp(self.start + min, self.duration);
                self.end
            }
            Handle::Head => t.clamp(self.start, self.end),
        };
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Stamp(u64, SystemTime);
impl Stamp {
    fn read(path: &Path) -> Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        ensure!(meta.is_file(), tr("Clip unavailable", "Клип недоступен"));
        Ok(Self(meta.len(), meta.modified()?))
    }
    fn check(&self, path: &Path) -> Result<()> {
        ensure!(
            *self == Self::read(path)?,
            tr(
                "The file changed. Reopen the clip.",
                "Файл изменился. Откройте клип заново."
            )
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Media {
    pub duration: u64,
    pub audio: usize,
    pub stamp: Stamp,
}

pub fn probe(path: &Path) -> Result<Media> {
    let stamp = Stamp::read(path)?;
    let result = Command::new(config::executable("ffprobe.exe")?)
        .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,duration:format=duration",
            "-of",
            "json",
        ])
        .arg(path)
        .output()?;
    let error = tr(
        "Cannot read clip duration",
        "Не удалось определить длину клипа",
    );
    ensure!(result.status.success(), error);
    let json: serde_json::Value = serde_json::from_slice(&result.stdout)?;
    let streams = json["streams"].as_array().context(error)?;
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video")
        .context(error)?;
    let length = video["duration"]
        .as_str()
        .or_else(|| json["format"]["duration"].as_str())
        .context(error)?
        .parse::<f64>()?;
    ensure!(length.is_finite() && length > 0. && length < 1e10, error);
    let duration = (length * 1000.).round() as u64;
    let audio = streams
        .iter()
        .filter(|s| s["codec_type"] == "audio")
        .count();
    Ok(Media {
        duration,
        audio,
        stamp,
    })
}

pub struct Export {
    pub path: PathBuf,
    pub media: Media,
    pub first_frame: Vec<u8>,
}
pub fn trim(
    source: &Path,
    media: Media,
    range: Range,
    quota: u64,
    replace: bool,
) -> Result<Export> {
    ensure!(
        range.duration == media.duration
            && range.changed()
            && range.end <= range.duration
            && range.start < range.end,
        tr("Select part of the clip", "Выделите часть клипа")
    );
    media.stamp.check(source)?;
    if range.start > 0 {
        crate::preview::still(source, range.start).context(tr(
            "No video at the selected start time",
            "В выбранной точке начала нет видео",
        ))?;
    }
    let dir = source.parent().context("MP4")?;
    let estimate = (media.stamp.0 as f64 * (range.length() + 1000).min(range.duration) as f64
        / range.duration as f64) as u64;
    config::check_space(dir, estimate + 16 * 1024 * 1024)?;
    let temp = tempfile::Builder::new().suffix(".part").tempfile_in(dir)?;
    let out = ffmpeg()?
        .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
        .args([
            "-xerror",
            "-abort_on",
            "empty_output_stream",
            "-y",
            "-ss",
            &seconds(range.start),
            "-i",
        ])
        .arg(source)
        .args([
            "-t",
            &seconds(range.length()),
            "-map",
            "0:v:0",
            "-map",
            "0:a?",
            "-c",
            "copy",
            "-use_editlist",
            "1",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ])
        .arg(temp.path())
        .output()?;
    ensure!(
        out.status.success(),
        tr_format!(
            "Trim failed. {}",
            "Ошибка обрезки. {}",
            String::from_utf8_lossy(&out.stderr)
        )
    );
    let output = probe(temp.path())?;
    ensure!(
        output.audio == media.audio && output.duration.abs_diff(range.length()) <= 100,
        tr(
            "The exported range or audio did not match. Original kept.",
            "Длина или звук не совпали с выбором. Оригинал сохранён."
        )
    );
    let first_frame = crate::preview::still(temp.path(), 0)?;
    let replaced = if replace { media.stamp.0 } else { 0 };
    let mut budget = library::Reservation::new(dir, quota)?;
    budget.reserve(output.stamp.0.saturating_sub(replaced))?;
    temp.as_file().sync_all()?;
    let path = if replace {
        media.stamp.check(source)?;
        temp.persist(source).context(tr(
            "Close the player and retry. Original kept.",
            "Закройте плеер и повторите. Оригинал сохранён.",
        ))?;
        source.to_owned()
    } else {
        let dest = dir.join(format!("{} - Trim.mp4", crate::capture::timestamp()));
        temp.persist_noclobber(&dest)?;
        dest
    };
    budget.commit(replaced.saturating_sub(output.stamp.0));
    Ok(Export {
        path,
        media: output,
        first_frame,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drag_preserves_grip_and_limits_both_edges() {
        let mut r = Range::full(600_000);
        r.adjust(Handle::In, 153_432);
        let x = r.x(r.start) - 8;
        r.grab(x);
        r.drag_to(x);
        assert_eq!(r.start, 153_432);
        r.drag_to(999);
        assert_eq!(r.length(), 100);
        r.drag_to(-80);
        assert_eq!(r.start, 0);
        r.grab(443);
        r.drag_to(-999);
        assert_eq!(r.end, 100);
        r.drag_to(450);
        assert_eq!(r.end, 600_000);
        r.grab(224);
        r.drag_to(224);
        assert_eq!(r.head, 300_000);
        assert!(!r.changed());
    }

    #[test]
    fn very_short_clips_do_not_invert() {
        let mut r = Range::full(54);
        r.adjust(Handle::In, 10_000);
        r.adjust(Handle::Out, 0);
        assert_eq!(r.length(), 54);
        assert_eq!(time(81_259), "01:21.25");
    }

    #[test]
    #[ignore = "requires FFmpeg, FFprobe and libx264"]
    fn copy_then_replace_between_keyframes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("Replay Sample.mp4");
        let out = ffmpeg()?
            .args([
                "-filter_threads",
                "1",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=30",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=48000:cl=stereo",
                "-t",
                "6",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "1:a",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "60",
                "-threads:v",
                "2",
                "-c:a",
                "aac",
                "-threads:a",
                "1",
            ])
            .arg(&source)
            .output()?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let media = probe(&source)?;
        let range = Range {
            start: 1430,
            end: 3880,
            ..Range::full(media.duration)
        };
        let before = fs::read(&source)?;
        let mut pending = library::Reservation::new(dir.path(), 1)?;
        pending.reserve(1_000_000_000 - media.stamp.0)?;
        assert!(trim(&source, media, range, 1, false).is_err());
        assert_eq!(dir.path().read_dir()?.count(), 1);
        drop(pending);
        let observer = library::Reservation::new(dir.path(), 1)?;
        let copy = trim(&source, media, range, 1, false)?.path;
        assert_ne!(copy, source);
        assert_eq!(before, fs::read(&source)?);
        let data = probe(&copy)?;
        assert_eq!(data.audio, 2);
        assert!(data.duration.abs_diff(range.length()) <= 40);
        let first = crate::preview::still(&source, range.start)?;
        assert!(first == crate::preview::still(&copy, 0)?);
        let lock =
            std::os::windows::fs::OpenOptionsExt::share_mode(fs::OpenOptions::new().read(true), 1)
                .open(&source)?;
        assert!(trim(&source, media, range, 1, true).is_err());
        assert_eq!(before, fs::read(&source)?);
        drop(lock);
        let exported = trim(&source, media, range, 1, true)?;
        let remaining = 1_000_000_000 - data.stamp.0 - exported.media.stamp.0;
        observer.check(remaining)?;
        assert!(observer.check(remaining + 1).is_err());
        exported.media.stamp.check(&source)?;
        let path = exported.path;
        assert_eq!(source, path);
        assert_eq!(probe(&source)?.duration, data.duration);
        assert!(first == crate::preview::still(&source, 0)?);
        assert!(trim(&source, media, range, 1, true).is_err());
        assert_eq!(dir.path().read_dir()?.count(), 2);
        Ok(())
    }
}
