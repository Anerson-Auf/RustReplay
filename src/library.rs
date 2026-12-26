use crate::{config, locale::tr};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub fn clips(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut list = vec![];
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("Replay ") && n.ends_with(".mp4"))
            && entry.file_type()?.is_file()
        {
            list.push(path);
        }
    }
    list.sort_unstable_by(|a, b| b.cmp(a));
    Ok(list)
}

pub fn budget(dir: &Path, quota: u64) -> Result<u64> {
    if quota == 0 {
        return Ok(u64::MAX);
    }
    let mut available = quota.saturating_mul(1_000_000_000);
    for clip in clips(dir)? {
        available = available.saturating_sub(clip.metadata()?.len());
    }
    Ok(available)
}

pub fn check(bytes: u64, limit: u64) -> Result<()> {
    ensure!(
        bytes <= limit,
        tr(
            "Library limit reached. Move clips or raise the limit.",
            "Лимит библиотеки. Перенесите клипы или увеличьте лимит."
        )
    );
    Ok(())
}

pub struct Recording {
    file: tempfile::NamedTempFile,
    path: PathBuf,
    remaining: u64,
    check_at: u64,
    pub len: u64,
}
impl Recording {
    pub fn new(dir: &Path, name: &str, remaining: u64) -> Result<Self> {
        check(1, remaining)?;
        Ok(Self {
            file: tempfile::Builder::new().suffix(".part").tempfile_in(dir)?,
            path: dir.join(format!("{name}.mp4")),
            remaining,
            check_at: 0,
            len: 0,
        })
    }
    pub fn append(&mut self, bytes: &[u8]) -> Result<()> {
        let n = bytes.len() as u64;
        check(n, self.remaining)?;
        if self.len >= self.check_at {
            config::check_space(self.path.parent().unwrap(), 64 * 1024 * 1024 + n)?;
            self.check_at = self.len + 4 * 1024 * 1024;
        }
        if let Err(e) = self.file.write_all(bytes) {
            self.file.as_file().set_len(self.len)?;
            return Err(e.into());
        }
        self.remaining -= n;
        self.len += n;
        Ok(())
    }
    pub fn finish(self) -> Result<String> {
        let name = self.path.file_name().unwrap().to_string_lossy().to_string();
        self.file.persist_noclobber(self.path).context(tr(
            "Could not finalize recording",
            "Не удалось завершить запись",
        ))?;
        Ok(name)
    }
}
#[derive(Clone, Default)]
pub struct Gallery {
    pub items: std::sync::Arc<Vec<PathBuf>>,
    pub index: usize,
    pub file: Option<PathBuf>,
    pub preview: Option<std::sync::Arc<Vec<u8>>>,
    pub start: u32,
    pub end: u32,
}

pub fn preview(path: &Path, start: u32) -> Result<Vec<u8>> {
    let out=crate::capture::ffmpeg()?.args(["-threads","1","-ss",&start.to_string(),"-i"]).arg(path)
        .args(["-an","-frames:v","1","-filter_threads","1","-vf","scale=336:188:force_original_aspect_ratio=decrease,pad=336:188:(ow-iw)/2:(oh-ih)/2,format=bgra","-f","rawvideo","pipe:1"]).output()?;
    ensure!(
        out.status.success() && out.stdout.len() == 336 * 188 * 4,
        tr("Preview unavailable", "Предпросмотр недоступен")
    );
    Ok(out.stdout)
}

pub fn trim(source: &Path, start: u32, end: u32, quota: u64) -> Result<String> {
    ensure!(
        end == 0 || end > start,
        tr("End must follow start", "Конец должен быть позже начала")
    );
    let dir = source.parent().context("MP4")?;
    let len = source.metadata()?.len();
    // Stream copy can seek back to the last keyframe even when start is past EOF.
    if start > 0 {
        preview(source, start).context(tr(
            "No video at the selected start time",
            "В выбранной точке начала нет видео",
        ))?;
    }
    config::check_space(dir, len + 16 * 1024 * 1024)?;
    check(len, budget(dir, quota)?)?;
    let file = tempfile::Builder::new().suffix(".part").tempfile_in(dir)?;
    let mut cmd = crate::capture::ffmpeg()?;
    cmd.args([
        "-xerror",
        "-abort_on",
        "empty_output_stream",
        "-y",
        "-ss",
        &start.to_string(),
        "-i",
    ])
    .arg(source);
    if end > 0 {
        cmd.args(["-t", &(end - start).to_string()]);
    }
    let out = cmd
        .args([
            "-map",
            "0:v:0",
            "-map",
            "0:a?",
            "-c",
            "copy",
            "-avoid_negative_ts",
            "make_zero",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ])
        .arg(file.path())
        .output()?;
    ensure!(
        out.status.success() && file.as_file().metadata()?.len() > 1024,
        tr(
            "Check the clip and trim range",
            "Проверьте клип и границы обрезки"
        )
    );
    check(file.as_file().metadata()?.len(), budget(dir, quota)?)?;
    let name = format!("{} - Trim.mp4", crate::capture::timestamp());
    file.persist_noclobber(dir.join(&name))?;
    Ok(name)
}

impl crate::App {
    pub fn select_clip(&mut self, delta: isize) {
        let g = &mut self.view.gallery;
        let index = g.index.saturating_add_signed(delta);
        if index >= g.items.len() {
            return;
        }
        g.index = index;
        g.file = g.items.get(index).cloned();
        g.preview = None;
        g.start = 0;
        g.end = 0;
        self.preview();
    }
    pub fn browse(&mut self, choose: bool) -> Result<()> {
        if let Some(dir) = self.view.folder.clone() {
            let d = self.dispatch.clone();
            std::thread::spawn(move || {
                d.send(crate::Event::Clips(dir.clone(), choose, clips(&dir)))
            });
        }
        Ok(())
    }
    pub fn preview(&self) {
        if let Some(path) = self.view.gallery.file.clone() {
            let d = self.dispatch.clone();
            let start = self.view.gallery.start;
            std::thread::spawn(move || {
                let result = preview(&path, start);
                d.send(crate::Event::Preview(path, start, result))
            });
        }
    }
    pub fn trim(&mut self) -> Result<()> {
        let g = &self.view.gallery;
        let Some(file) = g.file.clone() else {
            return Ok(());
        };
        let (start, end, quota) = (g.start, g.end, self.view.options.quota);
        self.view.saving = true;
        self.view.notice = tr("Trimming…", "Обрезка…").into();
        let d = self.dispatch.clone();
        std::thread::spawn(move || d.send(crate::Event::Saved(trim(&file, start, end, quota))));
        Ok(())
    }
}
