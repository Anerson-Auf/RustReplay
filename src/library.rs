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
        if entry
            .file_name()
            .as_encoded_bytes()
            .get(..b"Replay ".len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"Replay "))
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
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

#[test]
fn library_and_quota_match_windows_clip_names() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for name in [
        "Replay Clip.mp4",
        "Replay Copy.Mp4",
        "Replay Test.MP4",
        "replay 01.mp4",
        "Replay unfinished.part",
        "Other.mp4",
        "Replay.mp4",
    ] {
        fs::write(dir.path().join(name), b"test")?;
    }
    fs::create_dir(dir.path().join("Replay folder.mp4"))?;
    let files = clips(dir.path())?;
    assert_eq!(files.len(), 4);
    assert!(files.iter().all(|p| p.is_file()));
    assert_eq!(budget(dir.path(), 1)?, 1_000_000_000 - 16);
    assert_eq!(budget(dir.path(), 0)?, u64::MAX);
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
use crate::{
    Event,
    editor::{Handle, Media, Range},
    preview::{self, Viewer},
};
use std::sync::Arc;

#[derive(Clone, Default)]
pub struct Gallery {
    pub items: Arc<Vec<PathBuf>>,
    pub index: usize,
    pub file: Option<PathBuf>,
    pub preview: Option<Arc<Vec<u8>>>,
    pub tiles: [Option<Arc<Vec<u8>>>; preview::TILES],
    pub media: Option<Media>,
    pub range: Range,
    pub playing: bool,
    pub loading: bool,
}

impl crate::App {
    pub fn select_index(
        &mut self,
        items: Arc<Vec<PathBuf>>,
        index: usize,
        loaded: Option<(Media, Vec<u8>)>,
    ) {
        let file = items.get(index).cloned();
        self.view.gallery = Gallery {
            items,
            index,
            file: file.clone(),
            loading: file.is_some(),
            ..Default::default()
        };
        let g = &mut self.view.gallery;
        if let Some((media, frame)) = loaded {
            g.range = Range::full(media.duration);
            g.media = Some(media);
            g.loading = false;
            g.preview = Some(Arc::new(frame));
        }
        self.viewer = file.map(|path| Viewer::open(path, self.dispatch.clone(), g.media));
    }

    pub fn select_clip(&mut self, delta: isize) {
        let g = &self.view.gallery;
        let index = g.index.saturating_add_signed(delta);
        if index < g.items.len() {
            self.select_index(g.items.clone(), index, None);
        }
    }

    pub fn browse(&mut self, choose: bool) -> Result<()> {
        if let Some(dir) = self.view.folder.clone() {
            let d = self.dispatch.clone();
            std::thread::spawn(move || d.send(Event::Clips(dir.clone(), choose, clips(&dir))));
        }
        Ok(())
    }

    pub fn pause_preview(&mut self) {
        if self.view.gallery.playing {
            self.view.gallery.playing = false;
            if let Some(viewer) = &self.viewer {
                viewer.cancel();
            }
        }
    }

    pub fn play_selection(&mut self) {
        if self.view.gallery.playing {
            self.pause_preview();
            return;
        }
        let g = &mut self.view.gallery;
        if let Some(viewer) = &self.viewer
            && g.media.is_some()
        {
            if g.range.head >= g.range.end {
                g.range.head = g.range.start;
            }
            g.playing = true;
            viewer.request(g.range.head, Some(g.range.end));
        }
    }

    pub fn show_frame(&self, at: u64) {
        if let Some(viewer) = &self.viewer {
            viewer.request(at, None);
        }
    }

    pub fn scrub(&mut self, msg: usize, x: i32) {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        if self.view.page != 4 || self.view.saving || self.view.gallery.media.is_none() {
            return;
        }
        self.pause_preview();
        let r = &mut self.view.gallery.range;
        match msg as u32 {
            WM_LBUTTONDOWN => {
                r.grab(x);
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                r.drag = None;
                return;
            }
            WM_MOUSEMOVE if r.drag.is_some() => {}
            _ => return,
        }
        r.drag_to(x);
        let at = if r.head == r.end {
            r.end.saturating_sub(40).max(r.start)
        } else {
            r.head
        };
        self.show_frame(at);
    }

    pub fn transport(&mut self, key: u32) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
        if self.view.saving || self.view.gallery.media.is_none() {
            return;
        }
        if key == VK_SPACE as u32 {
            self.play_selection();
            return;
        }
        self.pause_preview();
        let r = &mut self.view.gallery.range;
        match key as u16 {
            VK_HOME => r.head = r.start,
            VK_END => r.head = r.end,
            VK_I => r.adjust(Handle::In, r.head),
            VK_O => r.adjust(Handle::Out, r.head),
            VK_LEFT | VK_RIGHT => {
                let step = if key == VK_LEFT as u32 { -50 } else { 50 };
                let (handle, value) = if unsafe { GetKeyState(VK_SHIFT.into()) } < 0 {
                    (Handle::In, r.start)
                } else if unsafe { GetKeyState(VK_CONTROL.into()) } < 0 {
                    (Handle::Out, r.end)
                } else {
                    (Handle::Head, r.head)
                };
                r.adjust(handle, value.saturating_add_signed(step));
            }
            _ => return,
        }
        let at = if r.head == r.end {
            r.end.saturating_sub(40).max(r.start)
        } else {
            r.head
        };
        self.show_frame(at);
    }

    pub fn trim(&mut self, replace: bool) -> Result<()> {
        self.pause_preview();
        let g = &self.view.gallery;
        let (Some(file), Some(media)) = (g.file.clone(), g.media) else {
            return Ok(());
        };
        let range = g.range;
        if !range.changed() {
            return Ok(());
        }
        if replace
            && !self.window.confirm(&tr_format!(
                "Replace {} with the selected {}? This cannot be undone.",
                "Заменить {} выделенным фрагментом {}? Отменить замену нельзя.",
                crate::apps::name(&file),
                crate::editor::time(range.length())
            ))
        {
            return Ok(());
        }
        let quota = self.view.options.quota;
        self.view.saving = true;
        self.view.notice = tr("Saving selection…", "Сохранение фрагмента…").into();
        let d = self.dispatch.clone();
        std::thread::spawn(move || {
            d.send(Event::Trimmed(
                replace,
                crate::editor::trim(&file, media, range, quota, replace),
            ))
        });
        Ok(())
    }
}
