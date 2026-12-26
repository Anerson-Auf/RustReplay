#![windows_subsystem = "windows"]

mod audio;
mod buffer;
mod capture;
mod config;
mod update;
mod window;

use anyhow::Result;
use std::{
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
    Failed(u64, String),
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
    generation: u64,
    offer: Option<update::Update>,
    installing: bool,
    toggle_key: bool,
}

impl App {
    fn check(&mut self, manual: bool) {
        self.view.locked = true;
        self.view.update = "Проверка…".into();
        let d = self.dispatch.clone();
        thread::spawn(move || d.send(Event::Checked(manual, update::check())));
    }

    fn action(&mut self, id: usize) -> Result<()> {
        match id {
            EXIT => {
                if self.view.saving || self.installing {
                    self.window.show();
                    self.view.notice = "Дождитесь завершения операции".into();
                } else {
                    self.capture.take();
                    unsafe {
                        DestroyWindow(self.window.0);
                    }
                }
            }
            SHOW => self.window.show(),
            FOLDER => {
                Command::new("explorer.exe")
                    .arg(config::videos()?)
                    .spawn()?;
            }
            UPDATE if !self.view.locked => {
                if let Some(update) = self.offer.take() {
                    self.installing = true;
                    self.view.locked = true;
                    self.view.update = "Установка…".into();
                    let d = self.dispatch.clone();
                    thread::spawn(move || d.send(Event::Installed(update.install())));
                } else {
                    self.check(true)
                }
            }
            TOGGLE => {
                self.generation += 1;
                self.view.seconds = 0.;
                self.view.bytes = 0;
                if self.capture.take().is_some() {
                    self.view.active = false;
                    self.view.notice = "Буфер очищен".into();
                    self.window.notify("Повтор выключен");
                } else {
                    let d = self.dispatch.clone();
                    let generation = self.generation;
                    self.capture = Some(capture::start(self.view.s, move |msg| {
                        d.send(Event::Failed(generation, msg))
                    })?);
                    self.view.active = true;
                    self.view.notice = "Закройте окно, чтобы свернуть в трей".into();
                    self.window.notify("Захват экрана включён");
                }
            }
            SAVE if !self.view.saving => {
                let Some(session) = &self.capture else {
                    self.message("Сначала включите повтор");
                    return Ok(());
                };
                let clip = match session.buffer.lock().unwrap().snapshot() {
                    Ok(clip) => clip,
                    Err(_) => {
                        self.view.notice = "Буфер заполняется. Повторите через секунду".into();
                        self.window.notify(&self.view.notice);
                        return Ok(());
                    }
                };
                self.view.saving = true;
                self.view.notice = "Записываю MP4…".into();
                let d = self.dispatch.clone();
                thread::spawn(move || {
                    let result = config::videos()
                        .and_then(|dir| capture::save(clip, &dir))
                        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned());
                    d.send(Event::Saved(result));
                });
            }
            _ if !self.view.active => {
                let s = &mut self.view.s;
                match id {
                    SOUND => s.sound = !s.sound,
                    CURSOR => s.cursor = !s.cursor,
                    10..=13 => s.seconds = LENGTHS[id - 10],
                    14..=15 => s.fps = 30 * (id as u32 - 13),
                    16..=19 => s.mbps = RATES[id - 16],
                    20..=23 => s.output = id as u32 - 20,
                    _ => return Ok(()),
                }
                s.store()?;
                self.view.notice = self.hint();
            }
            _ => {}
        }
        Ok(())
    }

    fn hint(&self) -> String {
        if !self.view.save_key {
            "Alt + F10 занято. Используйте кнопку или трей".into()
        } else if !self.toggle_key {
            "Alt + Shift + F10 занято. Включайте кнопкой".into()
        } else {
            "Alt + Shift + F10   ·   включить или остановить".into()
        }
    }
    fn message(&mut self, msg: &str) {
        self.view.notice = msg.into();
        self.window.notify(msg);
    }
    fn event(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Failed(generation, msg) if self.generation == generation => {
                self.capture.take();
                self.view.active = false;
                self.view.seconds = 0.;
                self.view.bytes = 0;
                anyhow::bail!("{msg}")
            }
            Event::Failed(..) => {}
            Event::Saved(result) => {
                self.view.saving = false;
                self.message(&format!("Сохранено   ·   {}", result?));
            }
            Event::Checked(manual, result) => {
                self.view.locked = false;
                self.view.update.clear();
                match result {
                    Ok(Some(update)) => {
                        self.view.update = format!("Обновить до {}", update.version);
                        self.offer = Some(update);
                    }
                    Ok(None) if manual => self.message("Установлена последняя версия"),
                    Err(e) if manual => return Err(e),
                    _ => {}
                }
            }
            Event::Installed(result) => {
                self.installing = false;
                self.view.locked = false;
                self.view.update.clear();
                result?;
                self.view.locked = true;
                self.view.update = "Обновлено · перезапустите".into();
                self.message("Новая версия при следующем запуске");
            }
        }
        Ok(())
    }
    fn report(&mut self, result: Result<()>) {
        if let Err(e) = result {
            self.message(&e.to_string());
            self.window.render(&self.view, false);
            if self.window.visible() {
                self.window.error(&format!("{e:#}"));
            }
        }
    }

    fn refresh(&mut self) {
        if let Some(session) = &self.capture {
            (self.view.seconds, self.view.bytes) = session.buffer.lock().unwrap().stats();
            self.window.render(&self.view, true);
        }
    }
}

fn run() -> Result<()> {
    let Some(window) = Window::create()? else {
        return Ok(());
    };
    let hwnd = window.0;
    let (tx, rx) = mpsc::channel();
    let mut app = App {
        window,
        dispatch: Dispatch {
            hwnd: hwnd as usize,
            tx,
        },
        view: View {
            s: config::Settings::load(),
            save_key: unsafe {
                RegisterHotKey(hwnd, SAVE as i32, MOD_ALT | MOD_NOREPEAT, VK_F10.into()) != 0
            },
            ..Default::default()
        },
        capture: None,
        generation: 0,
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
    app.window.show();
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
