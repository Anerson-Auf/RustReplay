use crate::{config, locale::tr};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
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

// Concurrent exports and both recording streams must count bytes still in .part files.
type Balance = Mutex<i128>;
pub struct Reservation {
    balance: Arc<Balance>,
    held: u64,
}

impl Reservation {
    pub fn new(dir: &Path, quota: u64) -> Result<Self> {
        if quota == 0 {
            return Ok(Self::with_limit(u64::MAX));
        }
        // Once the last writer closes, the next operation scans the folder again.
        static ACTIVE: Mutex<Vec<(PathBuf, u64, Weak<Balance>)>> = Mutex::new(Vec::new());
        let mut active = ACTIVE.lock().unwrap();
        active.retain(|(_, _, balance)| balance.strong_count() > 0);
        for (path, limit, weak) in active.iter() {
            if path == dir
                && *limit == quota
                && let Some(balance) = weak.upgrade()
            {
                return Ok(Self { balance, held: 0 });
            }
        }
        let mut available = i128::from(quota) * 1_000_000_000;
        for clip in clips(dir)? {
            available -= i128::from(clip.metadata()?.len());
        }
        let balance = Arc::new(Mutex::new(available));
        active.push((dir.to_owned(), quota, Arc::downgrade(&balance)));
        Ok(Self { balance, held: 0 })
    }

    pub fn with_limit(bytes: u64) -> Self {
        Self {
            balance: Arc::new(Mutex::new(bytes.into())),
            held: 0,
        }
    }

    fn remaining(&self) -> u64 {
        (*self.balance.lock().unwrap()).clamp(0, u64::MAX.into()) as u64
    }

    pub fn check(&self, bytes: u64) -> Result<()> {
        ensure!(bytes <= self.remaining(), limit_message());
        Ok(())
    }

    pub fn reserve(&mut self, bytes: u64) -> Result<()> {
        let mut available = self.balance.lock().unwrap();
        ensure!(
            bytes == 0 || i128::from(bytes) <= *available,
            limit_message()
        );
        *available -= i128::from(bytes);
        self.held += bytes;
        Ok(())
    }

    fn refund(&mut self, bytes: u64) {
        self.held -= bytes;
        *self.balance.lock().unwrap() += i128::from(bytes);
    }

    pub fn commit(&mut self, freed: u64) {
        self.held = 0;
        if freed > 0 {
            *self.balance.lock().unwrap() += i128::from(freed);
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.refund(self.held);
    }
}

fn limit_message() -> &'static str {
    tr(
        "Library limit reached. Move clips or raise the limit.",
        "Лимит библиотеки. Перенесите клипы или увеличьте лимит.",
    )
}

#[cfg(test)]
pub fn budget(dir: &Path, quota: u64) -> Result<u64> {
    Ok(Reservation::new(dir, quota)?.remaining())
}

#[test]
fn pending_recording_and_saved_clips_share_the_folder_limit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let dir = dir.path();
    let mut recording = Recording::new(dir, "Replay recording", Reservation::new(dir, 1)?)?;
    recording.append(b"video")?;
    assert!(clips(dir)?.is_empty());
    assert_eq!(budget(dir, 1)?, 999_999_995);
    let mut other = Recording::new(dir, "Replay second", Reservation::new(dir, 1)?)?;
    other.append(b"audio")?;
    let mut export = Reservation::new(dir, 1)?;
    assert!(export.reserve(999_999_991).is_err());
    export.reserve(999_999_990)?;
    assert!(recording.append(b"more").is_err());
    drop(export);
    drop(other);
    assert_eq!(budget(dir, 1)?, 999_999_995);
    let mut copy = Reservation::new(dir, 1)?;
    copy.reserve(4)?;
    fs::write(dir.join("Replay copy.mp4"), b"copy")?;
    copy.commit(0);
    drop(copy);
    let observer = Reservation::new(dir, 1)?;
    recording.finish()?;
    assert_eq!(observer.remaining(), 999_999_991);
    drop(observer);
    assert_eq!(budget(dir, 1)?, 999_999_991);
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
    reservation: Reservation,
    check_at: u64,
    pub len: u64,
}
impl Recording {
    pub fn new(dir: &Path, name: &str, reservation: Reservation) -> Result<Self> {
        reservation.check(1)?;
        Ok(Self {
            file: tempfile::Builder::new().suffix(".part").tempfile_in(dir)?,
            path: dir.join(format!("{name}.mp4")),
            reservation,
            check_at: 0,
            len: 0,
        })
    }
    pub fn append(&mut self, bytes: &[u8]) -> Result<()> {
        let n = bytes.len() as u64;
        if self.len >= self.check_at {
            config::check_space(self.path.parent().unwrap(), 64 * 1024 * 1024 + n)?;
            self.check_at = self.len + 4 * 1024 * 1024;
        }
        self.reservation.reserve(n)?;
        if let Err(e) = self.file.write_all(bytes) {
            self.reservation.refund(n);
            self.file.as_file().set_len(self.len)?;
            return Err(e.into());
        }
        self.len += n;
        Ok(())
    }
    pub fn finish(mut self) -> Result<String> {
        let name = self.path.file_name().unwrap().to_string_lossy().to_string();
        self.file.persist_noclobber(self.path).context(tr(
            "Could not finalize recording",
            "Не удалось завершить запись",
        ))?;
        self.reservation.commit(0);
        Ok(name)
    }
}
use crate::{
    Event,
    editor::{Handle, Media, Range},
    preview::{self, Viewer},
};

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
