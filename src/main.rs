#![windows_subsystem = "windows"]
#[macro_use]
mod locale;
use crate::locale::tr;

mod audio;
mod buffer;
mod capture;
mod config;
mod directory;
mod mp4;
mod update;
mod window;

use anyhow::Result;
use config::{Encoder, FPS, LENGTHS, Preferences, RATES};
use std::{
    path::PathBuf,
    process::Command,
    ptr::null_mut,
    sync::mpsc::{self, Sender},
    thread,
};
use window::*;
use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_SYSTEM};
use windows_sys::{
    Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    core::w,
};

enum Event {
    Stopped(Result<()>),
    Picked(Result<Option<PathBuf>>),
    Space(PathBuf, Option<u64>),
    Saved(Result<String>),
    Checked(bool, Result<Option<update::Update>>),
    Installed(Result<()>),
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
    exiting: bool,
    offer: Option<update::Update>,
    installing: bool,
    toggle_key: bool,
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
        }
        .store()
    }
    fn pick(&mut self) {
        if self.view.active || self.view.picking {
            return;
        }
        self.view.picking = true;
        self.window.render(&self.view, false);
        let d = self.dispatch.clone();
        thread::spawn(move || d.send(Event::Picked(directory::choose(d.hwnd))));
    }
    fn stop(&mut self) {
        if let Some(session) = &self.capture {
            self.view.stopping = true;
            self.view.notice = tr("Clearing buffer…", "Освобождаю буфер…").into();
            session.stop();
        }
    }
    fn action(&mut self, id: usize) -> Result<()> {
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
                    self.window.show();
                    self.space();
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
                self.view.notice = self.hint();
                self.store()?;
            }
            CHIME => {
                self.view.s.chime = !self.view.s.chime;
                self.store()?;
            }
            UPDATE if !self.view.locked => {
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
            TOGGLE if !self.view.stopping && !self.view.picking => {
                if self.capture.is_some() {
                    self.stop();
                } else if let Some(dir) = self.view.folder.clone() {
                    let d = self.dispatch.clone();
                    let mut s = self.view.s;
                    s.encoder = s.encoder.resolve();
                    self.capture = Some(capture::start(s, dir, move |result| {
                        d.send(Event::Stopped(result))
                    }));
                    self.view.active = true;
                    self.view.notice = tr(
                        "Esc   ·   hide settings and keep recording",
                        "Esc   ·   скрыть настройки и продолжить запись",
                    )
                    .into();
                    self.window.notify(tr("Starting replay", "Запуск записи"));
                } else {
                    self.window.show();
                    self.message(tr(
                        "Choose a folder, then start replay",
                        "Выберите папку и включите повтор",
                    ));
                    self.pick();
                }
            }
            SAVE if !self.view.saving && !self.view.stopping => {
                let Some(session) = &self.capture else {
                    self.message(tr("Start replay first", "Сначала включите повтор"));
                    return Ok(());
                };
                if session.stats().is_some_and(|(secs, _)| secs < 0.5) {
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
                    self.view.s.seconds,
                    move |out| d.send(Event::Saved(out)),
                );
            }
            _ if !self.view.active && !self.view.picking => {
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
                        s.output = id as u32 - 20;
                        s.both = false;
                    }
                    BOTH => s.both = true,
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
        if self.view.shortcut.is_empty() {
            tr(
                "Both shortcuts are busy. Open settings from the tray",
                "Обе клавиши панели заняты. Откройте настройки через трей",
            )
            .into()
        } else if !self.view.save_key {
            tr(
                "Alt + F10 is busy. Use Save clip or the tray",
                "Alt + F10 занято. Используйте кнопку или трей",
            )
            .into()
        } else if !self.toggle_key {
            tr(
                "Alt + Shift + F10 is busy. Use Start replay",
                "Alt + Shift + F10 занято. Включайте кнопкой",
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
            tr(
                "Alt + Shift + F10   ·   start or stop replay",
                "Alt + Shift + F10   ·   включить или остановить",
            )
            .into()
        }
    }
    fn message(&mut self, msg: &str) {
        self.view.notice = msg.into();
        self.window.notify(msg);
    }
    fn event(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Stopped(result) => {
                self.capture.take();
                self.view.active = false;
                self.view.stopping = false;
                self.view.seconds = 0.;
                self.view.bytes = 0;
                if self.exiting {
                    unsafe {
                        PostMessageW(self.window.0, ACTION, EXIT, 0);
                    }
                    return Ok(());
                }
                self.space();
                result?;
                self.message(tr(
                    "Replay stopped. Buffer cleared",
                    "Повтор выключен. Буфер очищен",
                ));
            }
            Event::Picked(result) => {
                self.view.picking = false;
                self.window.show();
                if let Some(path) = result? {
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
                let name = result?;
                if self.view.s.chime {
                    unsafe {
                        PlaySoundW(
                            w!("SystemAsterisk"),
                            null_mut(),
                            SND_ALIAS | SND_ASYNC | SND_SYSTEM,
                        );
                    }
                }
                self.message(&tr_format!("Saved   ·   {name}", "Сохранено   ·   {name}"));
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
    let prefs = Preferences::load();
    prefs.settings.language.apply();
    let Some(window) = Window::create()? else {
        return Ok(());
    };
    let hwnd = window.0;
    let (tx, rx) = mpsc::channel();

    let shortcut = unsafe {
        if RegisterHotKey(hwnd, PANEL as i32, MOD_ALT | MOD_NOREPEAT, 0x5a) != 0 {
            "Alt + Z"
        } else if RegisterHotKey(hwnd, PANEL as i32, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, 0x5a) != 0
        {
            "Alt + Shift + Z"
        } else {
            ""
        }
    };
    let mut app = App {
        window,
        dispatch: Dispatch {
            hwnd: hwnd as usize,
            tx,
        },
        view: View {
            s: prefs.settings,
            folder: prefs.directory,
            shortcut,
            detected: Encoder::Auto.resolve(),
            save_key: unsafe {
                RegisterHotKey(hwnd, SAVE as i32, MOD_ALT | MOD_NOREPEAT, VK_F10.into()) != 0
            },
            ..Default::default()
        },
        capture: None,
        exiting: false,
        offer: None,
        installing: false,
        toggle_key: unsafe {
            RegisterHotKey(
                hwnd,
                TOGGLE as i32,
                MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                VK_F10.into(),
            ) != 0
        },
    };
    app.view.notice = app.hint();
    if !cfg!(debug_assertions) && config::executable("gh.exe").is_ok() {
        app.check(false);
    }
    app.window.render(&app.view, false);
    if app.view.folder.is_none() || shortcut != "Alt + Z" {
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
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            let mut dirty = true;
            match msg.message {
                WAKE => {
                    while let Ok(event) = rx.try_recv() {
                        let result = app.event(event);
                        app.report(result);
                    }
                }
                ACTION => {
                    let result = app.action(msg.wParam);
                    app.report(result);
                    if IsWindow(hwnd) == 0 {
                        break;
                    }
                }
                WM_TIMER if msg.hwnd == hwnd => {
                    app.refresh();
                    dirty = false;
                }
                WM_KEYDOWN if msg.wParam == VK_ESCAPE as usize => {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
                WM_KEYDOWN if msg.wParam == VK_RETURN as usize => {
                    let focus = GetFocus();
                    let id = if focus == hwnd || focus.is_null() {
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
            if dirty {
                app.window.render(&app.view, false);
            }
            let visible = app.view.active && app.window.visible();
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
