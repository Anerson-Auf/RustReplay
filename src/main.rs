#![windows_subsystem = "windows"]
#[macro_use]
mod locale;
use crate::locale::tr;

mod apps;
mod audio;
mod buffer;
mod capture;
mod config;
mod controls;
mod directory;
mod editor;
mod keys;
mod library;
mod mp4;
mod preview;
mod sounds;
mod tools;
mod update;
mod window;

use anyhow::Result;
use config::{Encoder, FPS, LENGTHS, Preferences, RATES};
use sounds::Cue;
use std::{
    path::PathBuf,
    process::Command,
    ptr::null_mut,
    sync::mpsc::{self, Sender},
    thread,
};
use window::*;
use windows_sys::{
    Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    core::w,
};

enum Event {
    Ready,
    Stopped(Result<Option<String>>),
    Clips(PathBuf, bool, Result<Vec<PathBuf>>),
    Loaded(u64, Result<editor::Media>),
    Frame(u64),
    Tile(u64, usize, Vec<u8>),
    Ended(u64, u64, Result<()>),
    Trimmed(bool, Result<editor::Export>),
    Picked(Result<Option<PathBuf>>),
    Space(PathBuf, Option<u64>),
    Saved(Result<String>),
    Checked(bool, Result<Option<update::Update>>),
    Installed(Result<()>),
    Tools(Result<()>),
}

#[derive(Clone)]
struct Dispatch {
    hwnd: usize,
    tx: Sender<Event>,
}
impl Dispatch {
    fn send(&self, event: Event) {
        if self.tx.send(event).is_ok() {
            unsafe {
                PostMessageW(self.hwnd as _, WAKE, 0, 0);
            }
        }
    }
}

struct App {
    window: Window,
    dispatch: Dispatch,
    view: View,
    capture: Option<capture::Session>,
    sounds: sounds::Player,
    replay_ready: bool,
    viewer: Option<preview::Viewer>,
    exiting: bool,
    offer: Option<update::Update>,
    installing: bool,
    needs_tools: bool,
    retries: u8,

    sleeping: bool,
    last_game: Option<u32>,
    started: std::time::Instant,
}

fn retry_replay(retries: u8, uptime_secs: u64, manual: bool, continuous: bool) -> bool {
    !manual && !continuous && retries < 3 && (uptime_secs >= 2 || retries > 0)
}

#[test]
fn retry_only_running_replay_up_to_three_times() {
    assert!(!retry_replay(0, 1, false, false));
    assert!(!retry_replay(0, 10, true, false));
    assert!(!retry_replay(0, 10, false, true));
    assert!(retry_replay(0, 2, false, false));
    assert!(retry_replay(1, 0, false, false));
    assert!(retry_replay(2, 0, false, false));
    assert!(!retry_replay(3, 10, false, false));
}

#[test]
fn recording_completion_does_not_unlock_an_unfinished_trim() -> Result<()> {
    let mut app = App {
        window: Window(null_mut()),
        dispatch: Dispatch {
            hwnd: 0,
            tx: mpsc::channel().0,
        },
        view: View {
            s: config::Settings {
                continuous: true,
                chime: false,
                ..Default::default()
            },
            page: 4,
            saving: true,
            active: true,
            stopping: true,
            ..Default::default()
        },
        capture: None,
        sounds: Default::default(),
        replay_ready: false,
        viewer: None,
        exiting: false,
        offer: None,
        installing: false,
        needs_tools: false,
        retries: 0,
        sleeping: false,
        last_game: None,
        started: std::time::Instant::now(),
    };
    app.view.gallery.range = editor::Range::full(2000);
    app.view.gallery.range.adjust(editor::Handle::In, 500);
    for restarting in [false, true] {
        app.view.restarting = restarting;
        app.event(Event::Stopped(Ok(Some("Replay test.mp4".into()))))?;
        assert!(app.view.saving);
        assert!(!controls::enabled(&app.view, 8));
    }
    let failed = Event::Trimmed(false, Err(anyhow::anyhow!("trim failed")));
    assert!(app.event(failed).is_err());
    assert!(!app.view.saving);
    assert!(controls::enabled(&app.view, 8));
    Ok(())
}

impl App {
    fn check(&mut self, manual: bool) {
        self.view.locked = true;
        self.view.update = UpdateState::Checking;
        let d = self.dispatch.clone();
        thread::spawn(move || d.send(Event::Checked(manual, update::check())));
    }

    fn space(&self) {
        if let Some(path) = self.view.folder.clone() {
            let d = self.dispatch.clone();
            thread::spawn(move || {
                let free = config::space(&path).ok();
                d.send(Event::Space(path, free))
            });
        }
    }

    fn store(&self) -> Result<()> {
        Preferences {
            settings: self.view.s,
            directory: self.view.folder.clone(),
            options: self.view.options.clone(),
        }
        .store()
    }
    fn pick(&mut self) {
        if self.view.active || self.view.picking || self.view.restarting {
            return;
        }
        self.view.picking = true;
        self.window.render(&self.view, false);
        let d = self.dispatch.clone();
        thread::spawn(move || d.send(Event::Picked(directory::choose(d.hwnd))));
    }
    fn shortcuts(&mut self) {
        let v = &mut self.view;
        v.shortcut = if v.registered[0] {
            v.options.bindings.0[0].label()
        } else {
            String::new()
        };
        v.save_key = v.registered[1];
    }
    fn cue(&mut self, cue: Cue) {
        if self.view.s.chime && self.view.options.alerts.allows(cue) {
            self.sounds.enqueue(cue);
        }
    }

    fn start(&mut self) -> Result<()> {
        let Some(dir) = self.view.folder.clone() else {
            self.window.show();
            self.message(tr(
                "Choose a folder, then start replay",
                "Выберите папку и включите повтор",
            ));
            self.pick();
            return Ok(());
        };
        let mut s = self.view.s;
        s.encoder = s.encoder.resolve();
        let o = &self.view.options;
        s.quota = o.quota;
        apps::resolve(&mut s, o.game.as_deref(), o.exclude.as_deref())?;
        if o.game.is_none() {
            let count = unsafe { GetSystemMetrics(SM_CMONITORS) } as u32;
            anyhow::ensure!(
                s.screens().into_iter().all(|i| i < count),
                tr("Waiting for display", "Ожидание монитора")
            );
        }
        let d = self.dispatch.clone();
        let ready = d.clone();
        self.capture = Some(capture::start(
            s,
            dir,
            move || ready.send(Event::Ready),
            move |result| d.send(Event::Stopped(result)),
        ));
        if s.game_pid != 0 {
            self.last_game = Some(s.game_pid);
        }
        self.view.active = true;
        self.started = std::time::Instant::now();
        self.view.notice = tr(
            "Esc   ·   hide settings and keep recording",
            "Esc   ·   скрыть настройки и продолжить запись",
        )
        .into();
        self.window.notify(tr("Starting capture", "Запуск записи"));
        Ok(())
    }

    fn recover(&mut self) {
        if self.exiting
            || self.view.stopping
            || self.view.picking
            || self.sleeping
            || self.installing
        {
            return;
        }
        if self.capture.is_some() {
            if self.started.elapsed().as_secs() > 30 {
                self.retries = 0;
            }
            return;
        }
        if self.view.restarting {
            if self.view.options.game.is_none() {
                let count = unsafe { GetSystemMetrics(SM_CMONITORS) } as u32;
                if self.view.s.screens().into_iter().any(|i| i >= count) {
                    return;
                }
            }
            self.view.restarting = false;
            if let Err(e) = self.start() {
                self.message(&format!("{e:#}"));
            }
        } else if self.view.options.automatic
            && !self.view.options.profiles.is_empty()
            && self.view.folder.is_some()
            && let Some(game) = apps::target(unsafe { GetForegroundWindow() })
            && Some(game.pid) != self.last_game
            && let Some(profile) = self.view.options.profiles.get(&game.path).copied()
        {
            self.view.entry = None;
            self.view.binding = None;
            self.last_game = Some(game.pid);
            self.view.options.game = Some(game.path);
            self.view.s = config::Settings {
                language: self.view.s.language,
                chime: self.view.s.chime,
                ..profile
            };
            self.retries = 0;
            if let Err(e) = self.start() {
                self.message(&format!("{e:#}"));
            }
        }
    }

    fn offer_tools(&mut self) {
        if self.installing {
            return;
        }
        self.needs_tools = false;
        if self.window.confirm(tr("Install FFmpeg 9.1 for Rust Replay? Downloads 264 MB from Gyan on GitHub and checks SHA-256. System PATH stays unchanged.","Установить FFmpeg 9.1 для Rust Replay? Загрузка 264 МБ из GitHub Gyan с проверкой SHA-256. Системный PATH останется прежним.")){
            self.installing=true;
            self.view.tools_busy=true;
            self.view.notice=tr("Downloading FFmpeg 9.1…","Загружаю FFmpeg 9.1…").into();
            let d=self.dispatch.clone();
            thread::spawn(move||d.send(Event::Tools(tools::install())));
        }
    }
    fn stop(&mut self) {
        if let Some(session) = &self.capture {
            self.view.stopping = true;
            self.view.notice = tr("Clearing buffer…", "Освобождаю буфер…").into();
            session.stop();
        }
    }
    fn action(&mut self, id: usize) -> Result<()> {
        if !(controls::NAV..=controls::LAST).contains(&id) {
            self.view.binding = None;
            self.view.entry = None;
        }
        match id {
            EXIT => {
                if self.view.picking {
                    return Ok(());
                }
                if self.view.saving || self.installing {
                    self.window.show();
                    self.view.notice = tr(
                        "Wait for the current operation to finish",
                        "Дождитесь завершения операции",
                    )
                    .into();
                } else if self.capture.is_some() {
                    self.exiting = true;
                    self.stop();
                    self.window.hide();
                } else {
                    unsafe {
                        DestroyWindow(self.window.0);
                    }
                }
            }
            SHOW | PANEL if !self.view.picking => {
                if id == PANEL && self.window.visible() {
                    self.window.hide();
                } else {
                    self.view.startup = keys::startup_enabled();
                    self.window.show();
                    self.space();
                    if self.needs_tools {
                        self.offer_tools();
                    }
                }
            }
            HIDE if !self.view.picking => self.window.hide(),
            PICK => self.pick(),
            FOLDER => {
                if let Some(dir) = &self.view.folder {
                    anyhow::ensure!(
                        dir.is_dir(),
                        tr(
                            "Folder unavailable. Choose a different folder.",
                            "Папка недоступна. Выберите другую."
                        )
                    );
                    Command::new("explorer.exe").arg(dir).spawn()?;
                } else {
                    self.window.show();
                    self.pick();
                }
            }
            80..=82 => {
                self.view.s.language = locale::OPTIONS[id - LANG_OPT];
                self.view.s.language.apply();
                self.view.notice = if self.view.page == 4 {
                    controls::trim_hint()
                } else {
                    self.hint()
                };
                self.store()?;
            }
            STARTUP => {
                keys::startup(!self.view.startup)?;
                self.view.startup = keys::startup_enabled();
                self.view.notice = if self.view.startup {
                    tr(
                        "Rust Replay will start in the tray when you sign in",
                        "При входе в Windows Rust Replay запустится в трее",
                    )
                } else {
                    tr("Start with Windows is off", "Автозапуск с Windows выключен")
                }
                .into();
            }
            CHIME => {
                self.view.s.chime = !self.view.s.chime;
                self.store()?;
            }
            UPDATE if !self.view.locked && !self.installing => {
                if let Some(update) = self.offer.take() {
                    self.installing = true;
                    self.view.locked = true;
                    self.view.update = UpdateState::Downloading;
                    let d = self.dispatch.clone();
                    thread::spawn(move || d.send(Event::Installed(update.install())));
                } else {
                    self.check(true)
                }
            }
            controls::NAV..=controls::LAST if !self.view.picking => return self.edit(id),
            controls::RESET => {
                if self.capture.is_some() && !self.view.stopping {
                    self.view.restarting = true;
                    self.stop();
                }
            }
            controls::RESUME => self.sleeping = false,
            TOGGLE if !self.view.stopping && !self.view.picking && !self.installing => {
                self.retries = 0;
                if self.view.restarting {
                    self.view.restarting = false;
                    self.view.notice = self.hint();
                } else if self.capture.is_some() {
                    self.stop();
                } else {
                    self.start()?;
                }
            }
            SAVE | 91..=93
                if !self.view.saving && !self.view.stopping && !self.view.s.continuous =>
            {
                let Some(session) = &self.capture else {
                    self.message(tr("Start replay first", "Сначала включите повтор"));
                    return Ok(());
                };
                if session
                    .stats()
                    .is_some_and(|(secs, _)| secs < buffer::MIN_REPLAY_SECONDS)
                {
                    self.message(tr(
                        "Waiting for the first keyframe",
                        "Подождите первый ключевой кадр",
                    ));
                    return Ok(());
                }
                self.view.saving = true;
                self.view.notice = tr("Saving replay…", "Сохраняю повтор…").into();
                let d = self.dispatch.clone();
                session.save(
                    self.view.folder.clone().unwrap(),
                    if id == SAVE {
                        self.view.s.seconds
                    } else {
                        keys::DURATIONS[id - 91]
                    },
                    move |out| d.send(Event::Saved(out)),
                );
            }
            _ if !self.view.active && !self.view.picking && !self.view.restarting => {
                let s = &mut self.view.s;
                match id {
                    SOUND => s.sound = !s.sound,
                    MIC => s.mic = !s.mic,
                    CURSOR => s.cursor = !s.cursor,
                    RAM | DISK => s.disk = id == DISK,
                    40..=45 => s.seconds = LENGTHS[id - LENGTH],
                    50..=53 => s.mbps = RATES[id - RATE],
                    60..=63 => s.fps = FPS[id - FRAMES],
                    70..=73 => {
                        s.encoder =
                            [Encoder::Auto, Encoder::Nvidia, Encoder::Amd, Encoder::Intel][id - GPU]
                    }
                    20..=23 => {
                        self.view.options.game = None;
                        s.game_audio = false;
                        s.output = id as u32 - 20;
                        s.both = false;
                    }
                    BOTH => {
                        self.view.options.game = None;
                        s.game_audio = false;
                        s.both = true;
                    }
                    _ => return Ok(()),
                }
                self.store()?;
                self.view.notice = self.hint();
            }
            _ => {}
        }
        Ok(())
    }

    fn hint(&self) -> String {
        if self.view.registered[..3].contains(&false) {
            tr(
                "Check shortcuts in Controls",
                "Проверьте сочетания на вкладке Клавиши",
            )
            .into()
        } else if !self.view.s.disk && config::low_memory(self.view.s.buffer_bytes()) {
            tr(
                "Low memory. Choose a shorter replay or use disk",
                "Мало свободной RAM. Сократите клип или выберите диск",
            )
            .into()
        } else if self.view.s.fps >= 120 {
            tr(
                "High frame rates increase GPU load",
                "Высокий FPS увеличит нагрузку на GPU",
            )
            .into()
        } else {
            tr_format!(
                "{}   ·   start or stop",
                "{}   ·   пуск или остановка",
                self.view.options.bindings.0[2].label()
            )
        }
    }
    fn message(&mut self, msg: &str) {
        self.view.notice = msg.into();
        self.window.notify(msg);
    }
    fn saved(&mut self, name: &str) -> Result<()> {
        self.cue(Cue::Saved);
        self.view.notice = tr_format!("Saved, {name}", "Сохранено, {name}");
        self.window.saved(name, self.view.options.corner);
        if self.view.page == 4
            && !self.view.saving
            && !self.view.gallery.range.changed()
            && !self.view.gallery.playing
        {
            self.browse(false)?;
        }
        Ok(())
    }

    fn event(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Clips(dir, choose, clips) => {
                if self.view.page != 4 || self.view.folder.as_ref() != Some(&dir) {
                    return Ok(());
                }
                let paths = clips?;
                let index = if !choose || paths.is_empty() {
                    0
                } else if let Some(i) = self.window.choose(
                    controls::ROW,
                    &paths.iter().map(|p| apps::name(p)).collect::<Vec<_>>(),
                ) {
                    i
                } else {
                    return Ok(());
                };
                self.select_index(std::sync::Arc::new(paths), index, None);
            }
            Event::Loaded(key, result) => {
                if self.viewer.as_ref().is_some_and(|p| p.key == key) {
                    let g = &mut self.view.gallery;
                    g.loading = false;
                    match result {
                        Ok(media) => {
                            g.range = editor::Range::full(media.duration);
                            g.media = Some(media);
                        }
                        Err(e) => self.view.notice = e.to_string(),
                    }
                }
            }
            Event::Tile(key, i, data) => {
                if self.viewer.as_ref().is_some_and(|p| p.key == key) {
                    self.view.gallery.tiles[i] = Some(std::sync::Arc::new(data));
                }
            }
            Event::Frame(key) => {
                if let Some(player) = &self.viewer
                    && player.key == key
                    && let Some(frame) = player.take()
                {
                    let g = &mut self.view.gallery;
                    if g.playing {
                        g.range.head = frame.at;
                    }
                    g.preview = Some(frame.data);
                }
            }
            Event::Ended(key, seq, result) => {
                if self
                    .viewer
                    .as_ref()
                    .is_some_and(|p| p.key == key && p.current(seq))
                {
                    let g = &mut self.view.gallery;
                    g.playing = false;
                    g.range.head = g.range.end;
                    if let Err(e) = result {
                        self.view.notice = e.to_string();
                    }
                }
            }
            Event::Trimmed(replace, result) => {
                self.view.saving = false;
                self.space();
                let editor::Export {
                    path,
                    media,
                    first_frame,
                } = result?;
                self.cue(Cue::Saved);
                let name = apps::name(&path);
                self.view.notice = if replace {
                    tr_format!("Original replaced · {name}", "Оригинал заменён · {name}")
                } else {
                    tr_format!("Copy saved · {name}", "Копия сохранена · {name}")
                };
                self.window.saved(&name, self.view.options.corner);
                if self.view.page == 4 && path.parent() == self.view.folder.as_deref() {
                    let mut paths = self.view.gallery.items.as_ref().clone();
                    let index = paths.iter().position(|p| *p == path).unwrap_or_else(|| {
                        paths.insert(0, path);
                        0
                    });
                    self.select_index(
                        std::sync::Arc::new(paths),
                        index,
                        Some((media, first_frame)),
                    );
                }
            }
            Event::Ready => {
                if !self.view.s.continuous && !self.view.stopping {
                    self.replay_ready = true;
                    self.cue(Cue::Started);
                }
            }
            Event::Stopped(result) => {
                if std::mem::take(&mut self.replay_ready) {
                    self.cue(Cue::Stopped);
                }
                self.capture.take();
                let manual = self.view.stopping;
                self.view.active = false;
                self.view.stopping = false;
                self.view.seconds = 0.;
                self.view.bytes = 0;
                self.view.drift = None;
                self.space();
                if result.as_ref().is_err_and(|e| e.is::<tools::Missing>()) && !self.exiting {
                    self.needs_tools = true;
                    self.view.restarting = false;
                    self.message(&tools::Missing.to_string());
                    if self.window.visible() {
                        self.offer_tools();
                    }
                    return Ok(());
                }
                if self.exiting {
                    unsafe {
                        PostMessageW(self.window.0, ACTION, EXIT, 0);
                    }
                } else if result.is_err()
                    && retry_replay(
                        self.retries,
                        self.started.elapsed().as_secs(),
                        manual,
                        self.view.s.continuous,
                    )
                {
                    self.retries += 1;
                    self.view.restarting = true;
                }
                if self.view.restarting {
                    if let Ok(Some(name)) = &result {
                        self.saved(name)?;
                    }
                    self.view.notice = tr(
                        "Waiting to restart · press Stop to cancel",
                        "Ожидание перезапуска · Стоп отменяет",
                    )
                    .into();
                } else {
                    match result? {
                        Some(name) => self.saved(&name)?,
                        None => self.message(tr("Capture stopped", "Запись остановлена")),
                    }
                }
            }
            Event::Picked(result) => {
                self.view.picking = false;
                self.window.show();
                if let Some(path) = result? {
                    self.viewer = None;
                    self.view.gallery = Default::default();
                    self.view.folder = Some(path);
                    self.view.free = None;
                    self.store()?;
                    self.space();
                    self.view.notice = self.hint();
                }
            }
            Event::Space(path, free) => {
                if self.view.folder.as_ref() == Some(&path) {
                    self.view.free = free;
                }
            }
            Event::Saved(result) => {
                self.view.saving = false;
                self.space();
                self.saved(&result?)?;
            }
            Event::Checked(manual, result) => {
                self.view.locked = false;
                self.view.update = UpdateState::Idle;
                match result {
                    Ok(Some(update)) => {
                        self.view.update = UpdateState::Offer(update.version.to_string());
                        self.offer = Some(update);
                    }
                    Ok(None) if manual => {
                        self.message(tr("You’re up to date", "Установлена последняя версия"))
                    }
                    Err(e) if manual => return Err(e),
                    _ => {}
                }
            }
            Event::Tools(result) => {
                self.installing = false;
                self.view.tools_busy = false;
                result?;
                self.message(tr(
                    "FFmpeg ready. Start capture when you’re ready.",
                    "FFmpeg установлен. Можно начать запись.",
                ));
            }
            Event::Installed(result) => {
                self.installing = false;
                self.view.locked = false;
                self.view.update = UpdateState::Idle;
                result?;
                self.view.locked = true;
                self.view.update = UpdateState::Installed;
                self.message(tr(
                    "Update ready. Restart Rust Replay to use it",
                    "Новая версия при следующем запуске",
                ));
            }
        }
        Ok(())
    }
    fn report(&mut self, result: Result<()>) {
        if let Err(e) = result {
            self.message(&format!("{e:#}"));
            self.window.render(&self.view, false);
            if self.window.visible() {
                self.window.error(&format!("{e:#}"));
            }
        }
    }

    fn refresh(&mut self) {
        if let Some(stats) = self.capture.as_ref().and_then(capture::Session::stats) {
            (self.view.seconds, self.view.bytes) = stats;
            self.view.drift = self.capture.as_ref().and_then(capture::Session::drift);
            self.window.render(&self.view, true);
        }
    }
}

fn run() -> Result<()> {
    let mut prefs = Preferences::load();
    prefs.settings.language.apply();
    let Some(window) = Window::create()? else {
        return Ok(());
    };
    let hwnd = window.0;
    let (tx, rx) = mpsc::channel();

    let mut registered = prefs.options.bindings.install(hwnd);
    if !registered[0] && prefs.options.bindings.0[0] == keys::Bindings::default().0[0] {
        let fallback = keys::Binding(MOD_ALT | MOD_SHIFT, 90);
        if fallback.register(hwnd, 0) {
            registered[0] = true;
            prefs.options.bindings.0[0] = fallback;
        }
    }
    let mut app = App {
        window,
        dispatch: Dispatch {
            hwnd: hwnd as usize,
            tx,
        },
        view: View {
            s: prefs.settings,
            startup: keys::startup_enabled(),
            folder: prefs.directory,
            registered,
            options: prefs.options,
            detected: Encoder::Auto.resolve(),
            ..Default::default()
        },
        capture: None,
        sounds: sounds::Player::default(),
        replay_ready: false,
        viewer: None,
        exiting: false,
        offer: None,
        installing: false,
        needs_tools: false,
        retries: 0,

        sleeping: false,
        last_game: None,
        started: std::time::Instant::now(),
    };
    app.shortcuts();
    let shortcut = app.view.shortcut.clone();
    app.view.notice = app.hint();
    if !cfg!(debug_assertions) && config::executable("gh.exe").is_ok() {
        app.check(false);
    }
    app.window.render(&app.view, false);
    if app.view.folder.is_none() || !registered[0] || shortcut == "Alt + Shift + Z" {
        let next = if app.view.folder.is_none() {
            tr(
                " · choose a folder for your clips",
                " · выберите папку для клипов",
            )
        } else {
            ""
        };
        app.window.notify(&tr_format!(
            "Settings in tray · {shortcut}{next}",
            "Настройки в трее · {shortcut}{next}"
        ));
    }
    unsafe {
        let mut msg = MSG::default();
        let mut ticking = false;
        let mut watching = app.view.options.automatic;
        if watching {
            SetTimer(hwnd, 2, 2000, None);
        }
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            let mut dirty = true;
            match msg.message {
                WAKE => {
                    dirty = false;
                    let mut frame = false;
                    while let Ok(event) = rx.try_recv() {
                        if matches!(event, Event::Frame(_) | Event::Tile(..)) {
                            frame = true;
                        } else {
                            dirty = true;
                        }
                        let result = app.event(event);
                        app.report(result);
                    }
                    if !dirty && frame && app.view.page == 4 {
                        app.window.render(&app.view, true);
                    }
                }
                SCRUB => {
                    let changed = app.view.gallery.range.changed();
                    let playing = app.view.gallery.playing;
                    app.scrub(msg.wParam, msg.lParam as i32);
                    if app.view.page == 4
                        && msg.wParam == WM_MOUSEMOVE as usize
                        && !playing
                        && changed == app.view.gallery.range.changed()
                    {
                        app.window.render(&app.view, true);
                        dirty = false;
                    }
                }
                PAUSE_PREVIEW => app.pause_preview(),
                ACTION => {
                    if msg.wParam == controls::RESET && msg.lParam == 4 {
                        app.sleeping = true;
                    }
                    let result = app.action(msg.wParam);
                    app.report(result);
                    if IsWindow(hwnd) == 0 {
                        break;
                    }
                }
                WM_TIMER if msg.hwnd == hwnd && msg.wParam == 2 => {
                    let previous = (app.view.active, app.view.restarting);
                    app.recover();
                    dirty = previous != (app.view.active, app.view.restarting);
                }
                WM_KEYDOWN | WM_SYSKEYDOWN
                    if app.view.entry.is_some() || app.view.binding.is_some() =>
                {
                    let result = app.input(msg.wParam as u32);
                    app.report(result);
                }
                WM_TIMER if msg.hwnd == hwnd => {
                    app.refresh();
                    dirty = false;
                }
                WM_KEYDOWN
                    if app.view.page == 4
                        && matches!(
                            msg.wParam as u16,
                            VK_LEFT | VK_RIGHT | VK_HOME | VK_END | VK_I | VK_O | VK_SPACE
                        ) =>
                {
                    if msg.wParam as u16 != VK_SPACE || (msg.lParam & (1 << 30)) == 0 {
                        app.transport(msg.wParam as u32);
                    }
                }
                WM_KEYDOWN if msg.wParam == VK_ESCAPE as usize => {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
                WM_KEYDOWN if msg.wParam == VK_RETURN as usize => {
                    let focus = GetFocus();
                    let id = if app.view.page == 4
                        && (focus == hwnd || focus.is_null() || GetDlgCtrlID(focus) == TRACK as i32)
                    {
                        controls::ROW + 2
                    } else if focus == hwnd || focus.is_null() {
                        TOGGLE
                    } else {
                        GetDlgCtrlID(focus) as usize
                    };
                    PostMessageW(hwnd, WM_COMMAND, id, 0);
                }
                _ => {
                    if IsDialogMessageW(hwnd, &msg) == 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    dirty = false;
                }
            }
            if app.view.gallery.playing && !app.window.visible() {
                app.pause_preview();
                dirty = true;
            }
            if dirty {
                app.window.render(&app.view, false);
            }
            let watch = app.view.restarting
                || (!app.view.active && app.view.options.automatic)
                || (app.view.active && app.retries > 0);
            if watching != watch {
                if watch {
                    SetTimer(hwnd, 2, 2000, None);
                } else {
                    KillTimer(hwnd, 2);
                }
                watching = watch;
            }
            let visible = app.view.page == 0 && app.view.active && app.window.visible();
            if ticking != visible {
                if visible {
                    SetTimer(hwnd, 1, 500, None);
                    app.refresh();
                } else {
                    KillTimer(hwnd, 1);
                }
                ticking = visible;
            }
        }
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        let text: Vec<_> = e.to_string().encode_utf16().chain([0]).collect();
        unsafe {
            MessageBoxW(
                null_mut(),
                text.as_ptr(),
                w!("Rust Replay"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}
