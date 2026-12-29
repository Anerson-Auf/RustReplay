use crate::{
    config::{self, Encoder, FPS, LENGTHS, RATES, Settings},
    update::VERSION,
};
use crate::{
    controls::{self, LAST, NAV, ROW},
    locale::tr,
};
use anyhow::{Result, ensure};
use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{
                BPBF_COMPATIBLEBITMAP, BeginBufferedPaint, BufferedPaintInit, BufferedPaintUnInit,
                DRAWITEMSTRUCT, EndBufferedPaint, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED,
                WM_MOUSELEAVE,
            },
            HiDpi::*,
            Input::KeyboardAndMouse::*,
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

pub const WAKE: u32 = WM_APP + 1;
pub const SCRUB: u32 = WM_APP + 4;
pub const PAUSE_PREVIEW: u32 = WM_APP + 5;
pub const TRACK: usize = ROW + 7;
pub const ACTION: u32 = WM_APP + 2;
const TRAY: u32 = WM_APP + 3;
pub const TOGGLE: usize = 1;
pub const SAVE: usize = 2;
pub const FOLDER: usize = 3;
pub const UPDATE: usize = 4;
pub const OUTPUT: usize = 5;
pub const SOUND: usize = 6;
pub const CURSOR: usize = 7;
pub const SHOW: usize = 8;
pub const EXIT: usize = 9;
pub const MIC: usize = 30;
pub const CHIME: usize = 31;
pub const PICK: usize = 32;
pub const ENCODER: usize = 33;
pub const HIDE: usize = 34;
pub const RAM: usize = 35;
pub const DISK: usize = 36;
pub const PANEL: usize = 37;
pub const BOTH: usize = 24;
pub const LENGTH: usize = 40;
pub const RATE: usize = 50;
pub const FRAMES: usize = 60;
pub const GPU: usize = 70;
pub const LANGUAGE: usize = 38;
pub const STARTUP: usize = 39;
pub const LANG_OPT: usize = 80;

#[derive(Default, Clone)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    Downloading,
    Offer(String),
    Installed,
}
const CLASS: *const u16 = if cfg!(debug_assertions) {
    w!("RustReplay.Debug.2")
} else {
    w!("RustReplay.Native.1")
};
const WIDTH: i32 = 484;
const HEIGHT: i32 = 634;

const BG: u32 = 0x101115;
const CARD: u32 = 0x1b1d23;
const TEXT: u32 = 0xf5f5f7;
const MUTED: u32 = 0xadb1bd;
const ORANGE: u32 = 0xff794a;

#[derive(Default, Clone)]
pub struct View {
    pub s: Settings,
    pub detected: Encoder,
    pub folder: Option<std::path::PathBuf>,
    pub free: Option<u64>,
    pub stopping: bool,
    pub picking: bool,
    pub shortcut: String,
    pub startup: bool,
    pub page: usize,
    pub options: config::Options,
    pub binding: Option<usize>,
    pub registered: [bool; 6],
    pub entry: Option<(usize, String)>,
    pub gallery: crate::library::Gallery,
    pub active: bool,
    pub restarting: bool,
    pub saving: bool,
    pub seconds: f32,
    pub bytes: usize,
    pub drift: Option<i64>,
    pub notice: String,
    pub update: UpdateState,
    pub locked: bool,
    pub tools_busy: bool,
    pub save_key: bool,
}

thread_local! {
    static VIEW:RefCell<View>=RefCell::default();
    static DPI:Cell<i32>=const{Cell::new(96)};
    static HOVER:Cell<usize>=const{Cell::new(0)};
    static PREVIOUS:Cell<HWND>=const{Cell::new(null_mut())};
    static TASKBAR:Cell<u32>=const{Cell::new(0)};
}

fn px(value: i32) -> i32 {
    (value * DPI.get() + 48) / 96
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
fn rgb(c: u32) -> u32 {
    c.swap_bytes() >> 8
}
fn icon() -> HICON {
    unsafe { LoadIconW(GetModuleHandleW(null()), 1usize as _) }
}
fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: px(x),
        top: px(y),
        right: px(x + w),
        bottom: px(y + h),
    }
}

fn buffered(dc: HDC, area: &RECT, draw: impl FnOnce(Canvas)) {
    unsafe {
        let mut mem = null_mut();
        let buffer = BeginBufferedPaint(dc, area, BPBF_COMPATIBLEBITMAP, null(), &mut mem);
        if buffer == 0 {
            draw(Canvas(dc));
        } else {
            draw(Canvas(mem));
            EndBufferedPaint(buffer, 1);
        }
    }
}

struct Canvas(HDC);
impl Canvas {
    fn fill(&self, r: RECT, color: u32, border: u32, radius: i32) {
        unsafe {
            let dc = self.0;
            let pen = SelectObject(dc, GetStockObject(DC_PEN));
            let brush = SelectObject(dc, GetStockObject(DC_BRUSH));
            SetDCPenColor(dc, rgb(border));
            SetDCBrushColor(dc, rgb(color));
            RoundRect(
                dc,
                r.left,
                r.top,
                r.right,
                r.bottom,
                px(radius * 2),
                px(radius * 2),
            );
            SelectObject(dc, pen);
            SelectObject(dc, brush);
        }
    }

    fn label(&self, mut r: RECT, label: &str, size: i32, color: u32, weight: i32, align: u32) {
        unsafe {
            let font = CreateFontW(
                -px(size),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET.into(),
                0,
                0,
                CLEARTYPE_QUALITY.into(),
                0,
                w!("Segoe UI"),
            );
            let prev = SelectObject(self.0, font);
            SetBkMode(self.0, TRANSPARENT as i32);
            SetTextColor(self.0, rgb(color));
            DrawTextW(
                self.0,
                wide(label).as_ptr(),
                -1,
                &mut r,
                align
                    | DT_VCENTER
                    | DT_SINGLELINE
                    | if align & DT_PATH_ELLIPSIS == 0 {
                        DT_END_ELLIPSIS
                    } else {
                        0
                    }
                    | DT_NOPREFIX,
            );
            SelectObject(self.0, prev);
            DeleteObject(font);
        }
    }
    fn image(&self, r: RECT, width: i32, height: i32, data: &[u8]) {
        if data.len() != (width * height * 4) as usize {
            return;
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        unsafe {
            StretchDIBits(
                self.0,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                0,
                0,
                width,
                height,
                data.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
    }
    fn editor(&self, v: &View) {
        let g = &v.gallery;
        let range = g.range;
        self.fill(rect(18, 100, 448, 210), 0x08090c, 0x2a2d34, 10);
        if let Some(frame) = &g.preview {
            self.image(
                rect(58, 102, 368, 206),
                crate::preview::WIDTH,
                crate::preview::HEIGHT,
                frame,
            );
        } else {
            let status = if g.loading {
                tr("Opening clip…", "Открываю клип…")
            } else if g.file.is_some() {
                tr("Preview", "Предпросмотр")
            } else {
                tr("No clips in this folder", "В этой папке пока нет клипов")
            };
            self.label(rect(25, 185, 434, 40), status, 16, MUTED, 500, DT_CENTER);
        }
        let time = crate::editor::time;
        self.label(
            rect(19, 314, 178, 38),
            &format!("{}  /  {}", time(range.head), time(range.duration)),
            13,
            MUTED,
            500,
            DT_LEFT,
        );
        self.label(
            rect(18, 420, 120, 31),
            &time(range.start),
            14,
            TEXT,
            600,
            DT_LEFT,
        );
        self.label(
            rect(134, 420, 216, 31),
            &tr_format!("Selected   {}", "Выделено   {}", time(range.length())),
            14,
            ORANGE,
            600,
            DT_CENTER,
        );
        self.label(
            rect(346, 420, 120, 31),
            &time(range.end),
            14,
            TEXT,
            600,
            DT_RIGHT,
        );
    }
    fn track(&self, g: &crate::library::Gallery, r: RECT, focus: bool) {
        self.fill(r, BG, if focus { MUTED } else { BG }, 6);
        self.fill(rect(12, 10, 424, 44), CARD, CARD, 0);
        if g.media.is_none() {
            return;
        }
        let range = g.range;
        let left = range.x(range.start);
        let right = range.x(range.end);
        let pos = range.x(range.head);
        for (i, tile) in g.tiles.iter().enumerate() {
            let x = 12 + i as i32 * 53;
            let area = rect(x, 10, 53, 44);
            if let Some(data) = tile {
                self.image(area, 64, 36, data);
                if x < left || x + 53 > right {
                    let mut dim = [0u8; 64 * 36 * 4];
                    for (dst, src) in dim.iter_mut().zip(data.iter()) {
                        *dst = *src / 4;
                    }
                    unsafe {
                        let prev = SaveDC(self.0);
                        ExcludeClipRect(self.0, px(left), 0, px(right), r.bottom);
                        self.image(area, 64, 36, &dim);
                        RestoreDC(self.0, prev);
                    }
                }
            }
            if i > 0 {
                self.fill(rect(x, 10, 1, 44), BG, BG, 0);
            }
        }
        let span = (right - left).max(1);
        self.fill(rect(left, 7, span, 3), ORANGE, ORANGE, 0);
        self.fill(rect(left, 54, span, 3), ORANGE, ORANGE, 0);
        for (x, handle) in [
            (left - 10, crate::editor::Handle::In),
            (right, crate::editor::Handle::Out),
        ] {
            let color = if range.drag == Some(handle) {
                TEXT
            } else {
                ORANGE
            };
            self.fill(rect(x, 7, 10, 50), color, color, 3);
            self.fill(rect(x + 4, 23, 2, 18), BG, BG, 1);
        }
        self.fill(rect(pos - 1, 4, 2, 56), TEXT, TEXT, 0);
        self.fill(rect(pos - 4, 2, 8, 6), TEXT, TEXT, 2);
    }
    fn main(&self, v: &View) {
        self.fill(rect(0, 0, WIDTH, HEIGHT), BG, 0x353841, 0);
        unsafe {
            DrawIconEx(
                self.0,
                px(17),
                px(12),
                icon(),
                px(32),
                px(32),
                0,
                null_mut(),
                DI_NORMAL,
            );
        }
        self.label(rect(57, 9, 130, 36), "Rust Replay", 20, TEXT, 650, DT_LEFT);
        let s = v.s;
        self.label(rect(20, 546, 444, 34), &v.notice, 13, MUTED, 400, DT_LEFT);
        if v.page == 4 {
            self.editor(v);
            return;
        }
        self.fill(rect(18, 486, 448, 1), 0x31343c, 0x31343c, 0);
        if v.page != 0 {
            for i in 0..10 {
                if v.page == 3 && i == 7 {
                    self.label(
                        rect(21, 356, 180, 34),
                        controls::label(3, 7),
                        13,
                        MUTED,
                        600,
                        DT_LEFT,
                    );
                    self.fill(rect(214, 373, 252, 1), 0x31343c, 0x31343c, 0);
                    continue;
                }
                self.label(
                    rect(21, 62 + i as i32 * 42, 190, 34),
                    controls::label(v.page, i),
                    14,
                    TEXT,
                    500,
                    DT_LEFT,
                );
            }
            return;
        }
        let (title, dot) = if v.stopping {
            (tr("Stopping…", "Останавливаем…"), ORANGE)
        } else if v.restarting {
            (tr("Reconnecting…", "Перезапуск…"), ORANGE)
        } else if !v.active {
            (
                if s.continuous {
                    tr("Ready to record", "Готов к записи")
                } else {
                    tr("Replay off", "Повтор выключен")
                },
                0x969da9,
            )
        } else if v.bytes == 0 {
            (tr("Starting…", "Запуск захвата…"), ORANGE)
        } else {
            (tr("Recording", "Идёт запись"), ORANGE)
        };
        self.fill(rect(18, 55, 448, 91), CARD, 0x2a2d34, 12);
        self.fill(rect(34, 75, 9, 9), dot, dot, 5);
        self.label(rect(52, 63, 224, 31), title, 18, TEXT, 600, DT_LEFT);
        let time = |secs: u32| format!("{}:{:02}", secs / 60, secs % 60);
        let elapsed = time((v.seconds as u32).min(s.seconds));
        self.label(
            rect(279, 63, 171, 31),
            &if s.continuous {
                time(v.seconds as u32)
            } else {
                format!("{elapsed} / {}", time(s.seconds))
            },
            17,
            TEXT,
            600,
            DT_RIGHT,
        );
        let clip = if s.both { "2 MP4" } else { "MP4" };
        let estimate = tr_format!(
            "Buffer ≈ {}    ·    {clip} ≈ {}",
            "Буфер ≈ {}    ·    {clip} ≈ {}",
            config::size(s.buffer_bytes()),
            config::size(s.clip_bytes())
        );
        let current = tr_format!(
            "{} buffered    ·    {clip} now ≈ {}",
            "{} в буфере    ·    {clip} сейчас ≈ {}",
            config::size(v.bytes as u64),
            config::size(v.bytes as u64 * 100 / 105)
        );
        let current = if let Some(ms) = v.drift.filter(|ms| ms.unsigned_abs() > 120) {
            tr_format!(
                "{} buffered   ·   A/V offset {ms:+} ms",
                "{} в буфере   ·   Смещение A/V {ms:+} мс",
                config::size(v.bytes as u64)
            )
        } else {
            current
        };
        self.label(
            rect(34, 94, 416, 24),
            &if s.continuous {
                tr_format!(
                    "Continuous · {} written",
                    "Непрерывная запись · {}",
                    config::size(v.bytes as u64)
                )
            } else if v.active {
                current
            } else {
                estimate
            },
            14,
            MUTED,
            400,
            DT_LEFT,
        );
        self.fill(rect(34, 126, 416, 5), 0x363944, 0x363944, 2);
        let width = (v.seconds / s.seconds as f32 * 416.).min(416.) as i32;
        if width > 1 {
            self.fill(rect(34, 126, width, 5), ORANGE, ORANGE, 2);
        }
        for (i, name) in [
            tr("Length", "Длина"),
            tr("FPS", "Кадры/с"),
            tr("Mbps", "Мбит/с"),
            tr("Buffer", "Буфер"),
        ]
        .iter()
        .enumerate()
        {
            self.label(
                rect(20, 198 + 39 * i as i32, 90, 31),
                name,
                14,
                TEXT,
                500,
                DT_LEFT,
            );
        }
        let cost = if s.continuous {
            tr_format!(
                "Disk ≈ {}/h",
                "Диск ≈ {}/ч",
                config::size(s.clip_bytes() * 3600 / s.seconds as u64)
            )
        } else if s.disk {
            tr_format!(
                "RAM ≈ {}  ·  Disk ≈ {}  ·  Writes ≈ {}/h",
                "RAM ≈ {}  ·  Диск ≈ {}  ·  Запись ≈ {}/ч",
                config::size(s.ram_bytes()),
                config::size(s.disk_bytes()),
                config::size(s.buffer_bytes() * 3600 / (s.seconds as u64 + 1))
            )
        } else {
            tr_format!(
                "RAM ≈ {}  ·  Disk on save ≈ {}",
                "RAM ≈ {}  ·  Диск при сохранении ≈ {}",
                config::size(s.ram_bytes()),
                config::size(s.disk_bytes())
            )
        };
        self.label(rect(20, 351, 443, 25), &cost, 13, MUTED, 400, DT_LEFT);
        let (space, color) = match (v.folder.as_ref(), v.free) {
            (None, _) => (
                tr("Choose where to save clips", "Укажите папку для сохранения").to_string(),
                ORANGE,
            ),
            (_, None) => (
                tr("Could not check disk space", "Не удалось проверить диск").to_string(),
                ORANGE,
            ),
            (_, Some(free))
                if free
                    < if v.active {
                        s.clip_bytes()
                    } else {
                        s.disk_bytes()
                    } =>
            {
                (
                    tr_format!(
                        "Low disk space · {} free",
                        "Мало места · свободно {}",
                        config::size(free)
                    ),
                    ORANGE,
                )
            }
            (_, Some(free)) => (
                tr_format!("{} free", "Свободно {}", config::size(free)),
                MUTED,
            ),
        };
        let detail = if v.shortcut.is_empty() || color == ORANGE {
            space
        } else {
            format!("{space}   ·   {}", v.shortcut)
        };
        self.label(rect(20, 453, 250, 30), &detail, 13, color, 400, DT_LEFT);
    }

    fn startup(&self, hwnd: HWND) {
        unsafe {
            let checked = SendMessageW(hwnd, BM_GETCHECK, 0, 0) != 0;
            let focused = GetFocus() == hwnd;
            let hot = HOVER.get() == STARTUP;
            let pressed = SendMessageW(hwnd, BM_GETSTATE, 0, 0) as u32 & BST_PUSHED != 0;
            let bg = if pressed {
                0x46312a
            } else if hot {
                0x24272f
            } else {
                BG
            };
            self.fill(rect(0, 0, 190, 30), BG, BG, 0);
            self.fill(rect(0, 0, 190, 30), bg, if focused { TEXT } else { bg }, 6);
            let mark = if checked { ORANGE } else { bg };
            self.fill(
                rect(8, 7, 16, 16),
                mark,
                if checked || hot { ORANGE } else { MUTED },
                4,
            );
            if checked {
                self.label(rect(8, 5, 16, 19), "✓", 14, BG, 750, DT_CENTER);
            }
            self.label(
                rect(31, 0, 157, 30),
                startup_label(),
                14,
                TEXT,
                500,
                DT_LEFT,
            );
        }
    }

    fn button(&self, b: &DRAWITEMSTRUCT, v: &View) {
        let id = b.CtlID as usize;
        let r = b.rcItem;
        if v.page == 4 && id == TRACK {
            self.track(&v.gallery, r, b.itemState & ODS_FOCUS != 0);
            return;
        }
        let hover = HOVER.get() == id;
        let pressed = b.itemState & ODS_SELECTED != 0;
        let disabled = b.itemState & ODS_DISABLED != 0;
        let selected = match id {
            100..=104 => v.page == id - NAV,
            ROW..=LAST => {
                v.binding == Some(id - ROW) || v.entry.as_ref().is_some_and(|(i, _)| *i == id - ROW)
            }
            40..=45 => v.s.seconds == LENGTHS[id - LENGTH],
            50..=53 => v.s.mbps == RATES[id - RATE],
            60..=63 => v.s.fps == FPS[id - FRAMES],
            RAM => !v.s.disk,
            DISK => v.s.disk,
            MIC => v.s.mic,
            CHIME => v.s.chime,
            SOUND => v.s.sound,
            CURSOR => v.s.cursor,
            _ => false,
        };
        let primary = (v.page == 4 && id == ROW + 8)
            || (id == TOGGLE && !v.active)
            || (id == SAVE && v.active);
        let (mut bg, mut fg, mut border) = if primary && !disabled {
            (ORANGE, 0x1b100d, ORANGE)
        } else if matches!(id, UPDATE | LANGUAGE | FOLDER | HIDE) {
            (
                BG,
                if id == FOLDER || matches!(v.update, UpdateState::Offer(_)) {
                    ORANGE
                } else {
                    MUTED
                },
                BG,
            )
        } else if v.page == 4 && id == ROW + 6 && !disabled {
            (0x291e21, 0xffada2, 0x71403b)
        } else if selected {
            (0x34221e, 0xff9a73, 0x79402b)
        } else {
            (0x202229, TEXT, 0x30323c)
        };
        if disabled {
            fg = if selected { 0xdba48e } else { 0x90929e };
        } else if pressed {
            bg = if primary { 0xe96234 } else { 0x46312a };
        } else if hover {
            bg = if primary { 0xff946b } else { 0x32353e };
            border = ORANGE;
        }
        if b.itemState & ODS_FOCUS != 0 {
            border = TEXT;
        }
        self.fill(r, BG, BG, 0);
        self.fill(r, bg, border, 8);
        if selected && matches!(id, 40..=45) {
            self.fill(rect(23, 28, 10, 2), fg, fg, 1);
        } else if selected && matches!(id, 50..=63 | RAM | DISK) {
            self.fill(rect(6, 14, 4, 4), fg, fg, 2);
        }
        let mut area = r;
        if id == PICK {
            area.left += px(10);
            area.right -= px(10);
        }
        self.label(
            area,
            &caption(id, v),
            if matches!(id, UPDATE | LANGUAGE | FOLDER | HIDE | PICK | 40..=45) {
                13
            } else {
                14
            },
            fg,
            if selected || id <= SAVE { 600 } else { 500 },
            if id == PICK {
                DT_LEFT | DT_PATH_ELLIPSIS
            } else {
                DT_CENTER
            },
        );
    }
}

fn startup_label() -> &'static str {
    tr("Start with Windows", "Запускать с Windows")
}
fn caption(id: usize, v: &View) -> String {
    let flag = |name: &str, on: bool| format!("{}  {name}", if on { "✓" } else { "−" });
    match id {
        100..=104 => controls::page(id - NAV).into(),
        ROW..=LAST => controls::value(v, id - ROW),
        TOGGLE if v.restarting => tr("Cancel restart", "Отменить перезапуск").into(),
        TOGGLE if v.s.continuous && !v.stopping => if v.active {
            tr("Finish recording", "Завершить запись")
        } else {
            tr("Start recording", "Начать запись")
        }
        .into(),
        TOGGLE => if v.stopping {
            tr("Stopping…", "Остановка…")
        } else if v.active {
            tr("Stop replay", "Отключить повтор")
        } else {
            tr("Start replay", "Включить повтор")
        }
        .into(),
        SAVE => if v.saving {
            tr("Saving…", "Сохранение…")
        } else if v.save_key {
            return tr_format!(
                "Save   {}",
                "Сохранить   {}",
                v.options.bindings.0[1].label()
            );
        } else {
            tr("Save clip", "Сохранить клип")
        }
        .into(),
        UPDATE => match &v.update {
            UpdateState::Idle => tr_format!("v{VERSION}  ·  Updates", "v{VERSION}  ·  Обновления"),
            UpdateState::Checking => tr("Checking…", "Проверка…").into(),
            UpdateState::Downloading => tr("Installing…", "Установка…").into(),
            UpdateState::Offer(version) => {
                tr_format!("Update to {version}", "Обновить до {version}")
            }
            UpdateState::Installed => tr("Restart to update", "Перезапустите").into(),
        },
        LANGUAGE => {
            if v.s.language == crate::locale::Language::System {
                tr("Auto · EN ▾", "Авто · RU ▾").into()
            } else {
                format!("{}  ▾", v.s.language.name())
            }
        }
        FOLDER => tr("Open", "Открыть").into(),
        PICK => v.folder.as_ref().map_or_else(
            || tr("Choose folder…", "Выбрать папку…").into(),
            |p| tr_format!("Change   ·   {}", "Изменить   ·   {}", p.display()),
        ),
        HIDE => "Esc".into(),
        STARTUP => startup_label().into(),
        CHIME => flag(tr("Chime", "Сигнал"), v.s.chime),
        SOUND => flag(
            if v.s.game_audio {
                tr("Game", "Игра")
            } else {
                tr("System", "Система")
            },
            v.s.sound,
        ),
        MIC => flag(tr("Mic", "Микрофон"), v.s.mic),
        CURSOR => flag(tr("Cursor", "Курсор"), v.s.cursor),
        RAM => "RAM".into(),
        DISK => tr("Disk", "Диск").into(),
        OUTPUT if v.options.game.is_some() => crate::apps::name(v.options.game.as_ref().unwrap()),
        OUTPUT => {
            if v.s.both {
                tr("Both displays   ▾", "Оба экрана   ▾").into()
            } else {
                tr_format!("Display {}   ▾", "Экран {}   ▾", v.s.output + 1)
            }
        }
        ENCODER => {
            if v.s.encoder == Encoder::Auto {
                tr_format!(
                    "{} · Auto / {}  ▾",
                    "{} · Авто / {}  ▾",
                    v.s.codec.label(),
                    v.detected.label()
                )
            } else {
                format!("{} · {}   ▾", v.s.codec.label(), v.s.encoder.label())
            }
        }
        40..=45 => [
            tr("15 s", "15 с"),
            tr("30 s", "30 с"),
            tr("1 min", "1 мин"),
            tr("2 min", "2 мин"),
            tr("5 min", "5 мин"),
            tr("10 min", "10 мин"),
        ][id - LENGTH]
            .into(),
        50..=53 => RATES[id - RATE].to_string(),
        60..=63 => FPS[id - FRAMES].to_string(),
        _ => String::new(),
    }
}
fn button_rect(id: usize) -> RECT {
    if (ROW..=LAST).contains(&id) && VIEW.with_borrow(|v| v.page == 4) {
        return match id - ROW {
            0 => rect(95, 58, 294, 34),
            1 => rect(18, 58, 71, 34),
            2 => rect(198, 316, 183, 34),
            3 => rect(395, 58, 71, 34),
            4 => rect(387, 316, 79, 34),
            5 => rect(18, 505, 218, 33),
            6 => rect(244, 458, 222, 39),
            7 => rect(18, 355, 448, 64),
            8 => rect(18, 458, 218, 39),
            9 => rect(244, 505, 222, 33),
            _ => unreachable!(),
        };
    }
    let row = |i: usize, y| rect(114 + i as i32 * 89, y, 85, 31);
    match id {
        100..=104 => rect(18 + (id - NAV) as i32 * 91, 585, 84, 33),
        ROW..=LAST => rect(214, 62 + (id - ROW) as i32 * 42, 252, 34),
        TOGGLE => rect(18, 501, 204, 39),
        SAVE => rect(231, 501, 235, 39),
        STARTUP => rect(276, 453, 190, 30),
        FOLDER => rect(384, 418, 82, 32),
        PICK => rect(18, 418, 360, 32),
        UPDATE => rect(177, 11, 153, 32),
        LANGUAGE => rect(331, 11, 91, 32),
        HIDE => rect(425, 11, 41, 32),
        OUTPUT => rect(18, 157, 221, 31),
        ENCODER => rect(245, 157, 221, 31),
        SOUND => rect(18, 379, 105, 31),
        MIC => rect(129, 379, 122, 31),
        CURSOR => rect(257, 379, 102, 31),
        CHIME => rect(365, 379, 101, 31),
        RAM => rect(114, 315, 174, 31),
        DISK => rect(292, 315, 174, 31),
        40..=45 => rect(114 + (id - LENGTH) as i32 * 59, 198, 56, 31),
        50..=53 => row(id - RATE, 276),
        60..=63 => row(id - FRAMES, 237),
        _ => unreachable!(),
    }
}
const BUTTONS: [usize; 45] = [
    100, 101, 102, 103, 104, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, TOGGLE, SAVE,
    OUTPUT, ENCODER, 40, 41, 42, 43, 44, 45, 60, 61, 62, 63, 50, 51, 52, 53, RAM, DISK, SOUND, MIC,
    CURSOR, CHIME, PICK, FOLDER, STARTUP, UPDATE, LANGUAGE, HIDE,
];

unsafe extern "system" fn button_proc(
    hwnd: HWND,
    msg: u32,
    wp: usize,
    lp: isize,
    id: usize,
    _: usize,
) -> isize {
    unsafe {
        if id == STARTUP {
            match msg {
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let dc = BeginPaint(hwnd, &mut ps);
                    buffered(dc, &ps.rcPaint, |c| c.startup(hwnd));
                    EndPaint(hwnd, &ps);
                    return 0;
                }
                WM_PRINTCLIENT => {
                    Canvas(wp as HDC).startup(hwnd);
                    return 0;
                }
                WM_ERASEBKGND => return 1,
                WM_SETFOCUS | WM_KILLFOCUS | BM_SETCHECK | BM_SETSTATE | WM_SETTEXT => {
                    let result = DefSubclassProc(hwnd, msg, wp, lp);
                    InvalidateRect(hwnd, null(), 0);
                    return result;
                }
                _ => {}
            }
        }
        if id == TRACK && VIEW.with_borrow(|v| v.page == 4) {
            match msg {
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_MOUSEMOVE | WM_LBUTTONUP => {
                    let down = matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK);
                    if down {
                        SetFocus(hwnd);
                        SetCapture(hwnd);
                    }
                    if down || GetCapture() == hwnd {
                        let x = (lp as i16 as i32 * 96 + DPI.get() / 2) / DPI.get();
                        PostMessageW(
                            GetParent(hwnd),
                            SCRUB,
                            if down { WM_LBUTTONDOWN } else { msg } as usize,
                            x as isize,
                        );
                        if msg == WM_LBUTTONUP {
                            ReleaseCapture();
                        }
                    }
                    return 0;
                }
                WM_CAPTURECHANGED => {
                    PostMessageW(GetParent(hwnd), SCRUB, WM_CAPTURECHANGED as usize, 0);
                    return 0;
                }
                WM_SETCURSOR => {
                    let mut pt = POINT::default();
                    GetCursorPos(&mut pt);
                    ScreenToClient(hwnd, &mut pt);
                    let handle = VIEW.with_borrow(|v| v.gallery.range.hit(pt.x * 96 / DPI.get()));
                    SetCursor(LoadCursorW(
                        null_mut(),
                        if handle == crate::editor::Handle::Head {
                            IDC_HAND
                        } else {
                            IDC_SIZEWE
                        },
                    ));
                    return 1;
                }
                _ => {}
            }
        }
        if msg == WM_MOUSEMOVE && HOVER.get() != id {
            HOVER.set(id);
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut track);
            InvalidateRect(hwnd, null(), 0);
        } else if msg == WM_MOUSELEAVE {
            if HOVER.get() == id {
                HOVER.set(0);
            }
            InvalidateRect(hwnd, null(), 0);
        } else if msg == WM_SETCURSOR {
            SetCursor(LoadCursorW(null_mut(), IDC_HAND));
            return 1;
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

fn popup(hwnd: HWND, id: usize) {
    unsafe {
        let v = VIEW.with_borrow(Clone::clone);
        let menu = CreatePopupMenu();
        let mut point = POINT::default();
        if id != 0 {
            let mut r = RECT::default();
            GetWindowRect(GetDlgItem(hwnd, id as i32), &mut r);
            point.x = r.left;
            point.y = r.bottom;
            if id == LANGUAGE {
                for (i, lang) in crate::locale::OPTIONS.into_iter().enumerate() {
                    AppendMenuW(
                        menu,
                        if lang == v.s.language { MF_CHECKED } else { 0 },
                        LANG_OPT + i,
                        wide(lang.name()).as_ptr(),
                    );
                }
            } else if id == ENCODER {
                for (i, e) in [Encoder::Auto, Encoder::Nvidia, Encoder::Amd, Encoder::Intel]
                    .into_iter()
                    .enumerate()
                {
                    AppendMenuW(
                        menu,
                        if e == v.s.encoder { MF_CHECKED } else { 0 },
                        GPU + i,
                        wide(e.label()).as_ptr(),
                    );
                }
            } else {
                let count = GetSystemMetrics(SM_CMONITORS).clamp(1, 4) as u32;
                for i in 0..count {
                    AppendMenuW(
                        menu,
                        if !v.s.both && i == v.s.output {
                            MF_CHECKED
                        } else {
                            0
                        },
                        20 + i as usize,
                        wide(&tr_format!("Display {}", "Экран {}", i + 1)).as_ptr(),
                    );
                }
                if count >= 2 {
                    AppendMenuW(
                        menu,
                        if v.s.both { MF_CHECKED } else { 0 },
                        BOTH,
                        if crate::locale::russian() {
                            w!("Экраны 1 и 2 · два MP4")
                        } else {
                            w!("Displays 1 and 2 · two MP4s")
                        },
                    );
                }
            }
        } else {
            GetCursorPos(&mut point);
            AppendMenuW(
                menu,
                0,
                SHOW,
                wide(&tr_format!("Settings   {}", "Настройки   {}", v.shortcut)).as_ptr(),
            );
            AppendMenuW(menu, 0, TOGGLE, wide(&caption(TOGGLE, &v)).as_ptr());
            AppendMenuW(
                menu,
                if v.active && !v.s.continuous && !v.saving {
                    0
                } else {
                    MF_GRAYED
                },
                SAVE,
                wide(&caption(SAVE, &v)).as_ptr(),
            );
            AppendMenuW(
                menu,
                0,
                FOLDER,
                if crate::locale::russian() {
                    w!("Открыть папку")
                } else {
                    w!("Open folder")
                },
            );
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(
                menu,
                0,
                EXIT,
                if crate::locale::russian() {
                    w!("Выйти")
                } else {
                    w!("Quit")
                },
            );
        }
        SetForegroundWindow(hwnd);
        let result = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(menu);
        PostMessageW(hwnd, WM_NULL, 0, 0);
        if result != 0 {
            PostMessageW(hwnd, ACTION, result as usize, 0);
        }
    }
}

fn tray(hwnd: HWND, op: u32, info: Option<&str>) -> bool {
    unsafe {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            dwInfoFlags: NIIF_NOSOUND,
            uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
            uCallbackMessage: TRAY,
            hIcon: icon(),
            ..Default::default()
        };
        let tip = VIEW.with_borrow(|v| {
            format!(
                "{} · {}",
                if v.active {
                    tr("Rust Replay · Recording", "Rust Replay · Запись")
                } else {
                    "Rust Replay"
                },
                v.shortcut
            )
        });
        for (d, c) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
            *d = c
        }
        if let Some(text) = info {
            data.uFlags |= NIF_INFO;
            for (d, c) in data
                .szInfoTitle
                .iter_mut()
                .zip("Rust Replay".encode_utf16())
            {
                *d = c
            }
            for (d, c) in data.szInfo.iter_mut().take(255).zip(text.encode_utf16()) {
                *d = c
            }
        }
        Shell_NotifyIconW(op, &data) != 0
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                VIEW.with_borrow(|v| {
                    if v.page == 4 {
                        buffered(dc, &ps.rcPaint, |canvas| canvas.main(v))
                    } else {
                        Canvas(dc).main(v)
                    }
                });
                EndPaint(hwnd, &ps);
            }
            WM_ERASEBKGND => return 1,
            WM_DRAWITEM => {
                let b = &*(lp as *const DRAWITEMSTRUCT);
                VIEW.with_borrow(|v| {
                    if v.page == 4 && b.CtlID as usize == TRACK {
                        buffered(b.hDC, &b.rcItem, |canvas| canvas.button(b, v))
                    } else {
                        Canvas(b.hDC).button(b, v)
                    }
                });
                return 1;
            }
            WM_COMMAND | WM_HOTKEY => {
                let id = wp & 0xffff;
                if id == LANGUAGE
                    || matches!(id, OUTPUT | ENCODER) && !VIEW.with_borrow(|v| v.active)
                {
                    popup(hwnd, id)
                } else {
                    PostMessageW(hwnd, ACTION, id, 0);
                }
            }
            WM_DISPLAYCHANGE => {
                PostMessageW(hwnd, ACTION, controls::RESET, 0);
            }
            WM_POWERBROADCAST if wp == 4 || wp == 18 => {
                PostMessageW(
                    hwnd,
                    ACTION,
                    if wp == 4 {
                        controls::RESET
                    } else {
                        controls::RESUME
                    },
                    wp as isize,
                );
                return 1;
            }
            WM_CLOSE => {
                PostMessageW(hwnd, ACTION, HIDE, 0);
            }
            WM_ACTIVATEAPP if wp == 0 && !VIEW.with_borrow(|v| v.picking) => {
                if IsWindowVisible(hwnd) != 0 {
                    ShowWindow(hwnd, SW_HIDE);
                    PostMessageW(hwnd, PAUSE_PREVIEW, 0, 0);
                    PREVIOUS.set(null_mut());
                }
            }
            TRAY => match lp as u32 {
                WM_LBUTTONUP => {
                    PostMessageW(hwnd, ACTION, SHOW, 0);
                }
                WM_RBUTTONUP => popup(hwnd, 0),
                _ => {}
            },
            WM_DESTROY => {
                BufferedPaintUnInit();
                tray(hwnd, NIM_DELETE, None);
                PostQuitMessage(0);
            }
            n if n != 0 && n == TASKBAR.get() => {
                tray(hwnd, NIM_ADD, None);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    }
}

pub struct Window(pub HWND);
thread_local! {
    static TOAST_TEXT:RefCell<String>=const{RefCell::new(String::new())};
}
const TOAST_CLASS: *const u16 = w!("RustReplay.Notification");
unsafe extern "system" fn toast_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let c = Canvas(BeginPaint(hwnd, &mut ps));
                c.fill(rect(0, 0, 382, 76), CARD, 0x353841, 0);
                c.fill(rect(0, 0, 4, 76), ORANGE, ORANGE, 0);
                c.label(
                    rect(18, 9, 346, 26),
                    tr("✓  Clip saved", "✓  Клип сохранён"),
                    16,
                    TEXT,
                    600,
                    DT_LEFT,
                );
                TOAST_TEXT.with_borrow(|text| {
                    c.label(rect(18, 35, 346, 30), text, 14, MUTED, 400, DT_LEFT)
                });
                EndPaint(hwnd, &ps);
            }
            WM_NCHITTEST => return HTTRANSPARENT as isize,
            WM_TIMER => {
                DestroyWindow(hwnd);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    }
}
impl Window {
    pub fn saved(&self, text: &str, corner: u8) {
        #[cfg(test)]
        if self.0.is_null() {
            return;
        }
        if self.visible() {
            return;
        }
        unsafe {
            let module = GetModuleHandleW(null());
            let class = WNDCLASSW {
                lpfnWndProc: Some(toast_proc),
                hInstance: module,
                lpszClassName: TOAST_CLASS,
                ..Default::default()
            };
            RegisterClassW(&class);
            let mut cursor = POINT::default();
            GetCursorPos(&mut cursor);
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(
                MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            );
            let r = monitor.rcWork;
            let x = if corner & 1 == 0 {
                r.right - px(398)
            } else {
                r.left + px(16)
            };
            let y = if corner & 2 == 0 {
                r.top + px(16)
            } else {
                r.bottom - px(92)
            };
            TOAST_TEXT.replace(text.to_owned());
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW,
                TOAST_CLASS,
                w!("Rust Replay"),
                WS_POPUP,
                x,
                y,
                px(382),
                px(76),
                null_mut(),
                null_mut(),
                module,
                null(),
            );
            if hwnd.is_null() {
                self.notify(text);
                return;
            }
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&DWMWCP_ROUND as *const i32).cast(),
                4,
            );
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetTimer(hwnd, 1, 2850, None);
        }
    }
}

impl Window {
    pub fn play(&self, path: &std::path::Path) -> Result<()> {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        ensure!(
            unsafe {
                ShellExecuteW(
                    self.0,
                    w!("open"),
                    wide.as_ptr(),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                )
            } as usize
                > 32,
            tr("Unable to open player", "Не удалось открыть плеер")
        );
        Ok(())
    }
    pub fn confirm(&self, message: &str) -> bool {
        unsafe {
            MessageBoxW(
                self.0,
                wide(message).as_ptr(),
                w!("Rust Replay"),
                MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2,
            ) == IDOK
        }
    }
    pub fn choose(&self, id: usize, items: &[String]) -> Option<usize> {
        unsafe {
            let menu = CreatePopupMenu();
            let mut r = RECT::default();
            GetWindowRect(GetDlgItem(self.0, id as i32), &mut r);
            for (i, item) in items.iter().enumerate() {
                AppendMenuW(menu, 0, i + 1, wide(&item.replace('&', "&&")).as_ptr());
            }
            let index = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                r.left,
                r.bottom,
                0,
                self.0,
                null(),
            );
            DestroyMenu(menu);
            (index as usize).checked_sub(1)
        }
    }
    pub fn create() -> Result<Option<Self>> {
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
            DPI.set(GetDpiForSystem() as i32);
            TASKBAR.set(RegisterWindowMessageW(w!("TaskbarCreated")));
            let existing = FindWindowW(CLASS, null());
            if !existing.is_null() {
                PostMessageW(existing, ACTION, SHOW, 0);
                return Ok(None);
            }
            let module = GetModuleHandleW(null());
            let class = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: module,
                hIcon: icon(),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: CLASS,
                ..Default::default()
            };
            ensure!(
                RegisterClassW(&class) != 0,
                tr(
                    "Could not register the settings panel",
                    "Не удалось зарегистрировать окно"
                )
            );
            let style = WS_POPUP | WS_CLIPCHILDREN;
            let mut r = rect(0, 0, WIDTH, HEIGHT);
            AdjustWindowRect(&mut r, style, 0);
            let width = r.right - r.left;
            let height = r.bottom - r.top;
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                CLASS,
                w!("Rust Replay"),
                style,
                (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
                (GetSystemMetrics(SM_CYSCREEN) - height) / 2,
                width,
                height,
                null_mut(),
                null_mut(),
                module,
                null(),
            );
            ensure!(
                !hwnd.is_null(),
                tr(
                    "Could not create the settings panel",
                    "Не удалось создать окно"
                )
            );
            BufferedPaintInit();
            if !cfg!(debug_assertions) || std::env::var_os("RUST_REPLAY_UI_TEST").is_none() {
                SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&DWMWCP_ROUND as *const i32).cast(),
                4,
            );
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                (&1i32 as *const i32).cast(),
                4,
            );
            for id in BUTTONS {
                let b = button_rect(id);
                let child = CreateWindowExW(
                    0,
                    w!("BUTTON"),
                    null(),
                    WS_VISIBLE
                        | WS_CHILD
                        | WS_TABSTOP
                        | if id == STARTUP {
                            BS_CHECKBOX as u32
                        } else {
                            BS_OWNERDRAW as u32
                        },
                    b.left,
                    b.top,
                    b.right - b.left,
                    b.bottom - b.top,
                    hwnd,
                    id as _,
                    module,
                    null(),
                );
                ensure!(
                    !child.is_null(),
                    tr("Could not create a button", "Не удалось создать кнопку")
                );
                SetWindowSubclass(child, Some(button_proc), id, 0);
            }
            if !tray(hwnd, NIM_ADD, None) {
                ShowWindow(hwnd, SW_SHOW);
            }
            Ok(Some(Self(hwnd)))
        }
    }
    pub fn show(&self) {
        unsafe {
            let mut cursor = POINT::default();
            GetCursorPos(&mut cursor);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(
                MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST),
                &mut info,
            );
            let r = info.rcWork;
            let dpi = (GetDpiForSystem() as i32)
                .min((r.right - r.left) * 96 / (WIDTH + 32))
                .min((r.bottom - r.top) * 96 / (HEIGHT + 32))
                .max(1);
            if DPI.replace(dpi) != dpi {
                for id in BUTTONS {
                    let b = button_rect(id);
                    MoveWindow(
                        GetDlgItem(self.0, id as i32),
                        b.left,
                        b.top,
                        b.right - b.left,
                        b.bottom - b.top,
                        1,
                    );
                }
            }
            let previous = GetForegroundWindow();
            if previous != self.0 && !previous.is_null() {
                PREVIOUS.set(previous);
            }
            SetWindowPos(
                self.0,
                HWND_TOPMOST,
                if VIEW.with_borrow(|v| v.options.corner & 1 == 1) {
                    r.left + px(16)
                } else {
                    (r.right - px(WIDTH + 16)).max(r.left)
                },
                if VIEW.with_borrow(|v| v.options.corner & 2 == 2) {
                    r.bottom - px(HEIGHT + 16)
                } else {
                    r.top + (r.bottom - r.top - px(HEIGHT)).clamp(0, px(16))
                },
                px(WIDTH),
                px(HEIGHT),
                SWP_SHOWWINDOW,
            );
            SetForegroundWindow(self.0);
            SetFocus(GetDlgItem(self.0, TOGGLE as i32));
            SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
        }
    }
    pub fn hide(&self) {
        unsafe {
            let previous = PREVIOUS.replace(null_mut());
            ShowWindow(self.0, SW_HIDE);
            if IsWindow(previous) != 0 {
                SetForegroundWindow(previous);
            }
        }
    }
    pub fn notify(&self, msg: &str) {
        if !self.visible() {
            tray(self.0, NIM_MODIFY, Some(msg));
        }
    }
    pub fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.0) != 0 && IsIconic(self.0) == 0 }
    }
    pub fn render(&self, v: &View, stats_only: bool) {
        if stats_only && v.page == 4 {
            let range_changed = VIEW.with_borrow_mut(|current| {
                let changed = current.gallery.range.start != v.gallery.range.start
                    || current.gallery.range.end != v.gallery.range.end;
                current.gallery = v.gallery.clone();
                changed
            });
            unsafe {
                InvalidateRect(self.0, &rect(18, 100, 448, 252), 0);
                InvalidateRect(GetDlgItem(self.0, TRACK as i32), null(), 0);
                if range_changed {
                    InvalidateRect(self.0, &rect(18, 420, 448, 31), 0);
                }
            }
            return;
        }
        let old = VIEW.replace(v.clone());
        unsafe {
            if stats_only {
                InvalidateRect(self.0, &rect(18, 55, 448, 91), 0);
            } else {
                if old.active != v.active
                    || old.shortcut != v.shortcut
                    || old.s.language != v.s.language
                {
                    tray(self.0, NIM_MODIFY, None);
                }
                for id in BUTTONS {
                    let child = GetDlgItem(self.0, id as i32);
                    let visible = match id {
                        100..=104 | HIDE | UPDATE | LANGUAGE => true,
                        TOGGLE | SAVE => v.page != 4,
                        ROW..=LAST => v.page != 0 && !(v.page == 3 && id == ROW + 7),
                        _ => v.page == 0,
                    };
                    if (GetWindowLongW(child, GWL_STYLE) as u32 & WS_VISIBLE != 0) != visible {
                        ShowWindow(child, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
                    }
                    if old.page != v.page && (ROW..=LAST).contains(&id) {
                        let r = button_rect(id);
                        MoveWindow(child, r.left, r.top, r.right - r.left, r.bottom - r.top, 1);
                    }
                    if !visible {
                        continue;
                    }
                    let enabled = match id {
                        100..=104 => true,
                        ROW..=LAST => !v.restarting && controls::enabled(v, id - ROW),
                        SAVE => v.active && !v.s.continuous && !v.saving && !v.stopping,
                        UPDATE => !v.locked && !v.tools_busy,
                        TOGGLE => !v.stopping && !v.tools_busy,
                        FOLDER => v.folder.is_some(),
                        HIDE | CHIME | LANGUAGE | STARTUP => true,
                        RAM | DISK | 40..=45 if v.s.continuous => false,
                        _ => !v.active && !v.picking && !v.restarting,
                    };
                    EnableWindow(child, enabled.into());
                    if id == STARTUP && (old.startup != v.startup || old.page != v.page) {
                        SendMessageW(child, BM_SETCHECK, v.startup as usize, 0);
                    }
                    let label = caption(id, v);
                    if id == TRACK && v.page == 4 {
                        InvalidateRect(child, null(), 0);
                    }
                    if old.page == v.page
                        && old.s == v.s
                        && label == caption(id, &old)
                        && GetWindowTextLengthW(child) > 0
                        && old.active == v.active
                    {
                        continue;
                    }
                    SetWindowTextW(child, wide(&label).as_ptr());
                    InvalidateRect(child, null(), 0);
                }
                InvalidateRect(self.0, null(), 0);
            }
        }
    }
    pub fn error(&self, msg: &str) {
        unsafe {
            MessageBoxW(
                self.0,
                wide(msg).as_ptr(),
                w!("Rust Replay"),
                MB_OK | MB_ICONWARNING,
            );
        }
    }
}
