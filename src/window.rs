use crate::locale::tr;
use crate::{
    config::{self, Encoder, FPS, LENGTHS, RATES, Settings},
    update::VERSION,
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
            Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED, WM_MOUSELEAVE},
            HiDpi::*,
            Input::KeyboardAndMouse::*,
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

pub const WAKE: u32 = WM_APP + 1;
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
const CLASS: *const u16 = w!("RustReplay.Native.1");
const WIDTH: i32 = 484;
const HEIGHT: i32 = 594;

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
    pub shortcut: &'static str,
    pub active: bool,
    pub saving: bool,
    pub seconds: f32,
    pub bytes: usize,
    pub drift: Option<i64>,
    pub notice: String,
    pub update: UpdateState,
    pub locked: bool,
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
        let (title, dot) = if v.stopping {
            (tr("Stopping…", "Останавливаем…"), ORANGE)
        } else if !v.active {
            (tr("Replay off", "Повтор выключен"), 0x969da9)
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
            &format!("{elapsed} / {}", time(s.seconds)),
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
            if v.active { &current } else { &estimate },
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
        let cost = if s.disk {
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
        self.label(rect(20, 452, 285, 23), &space, 13, color, 400, DT_LEFT);
        self.label(
            rect(305, 452, 159, 23),
            v.shortcut,
            13,
            MUTED,
            400,
            DT_RIGHT,
        );
        self.fill(rect(18, 486, 448, 1), 0x31343c, 0x31343c, 0);
        self.label(rect(20, 546, 444, 34), &v.notice, 13, MUTED, 400, DT_LEFT);
    }

    fn button(&self, b: &DRAWITEMSTRUCT, v: &View) {
        let id = b.CtlID as usize;
        let r = b.rcItem;
        let hover = HOVER.get() == id;
        let pressed = b.itemState & ODS_SELECTED != 0;
        let disabled = b.itemState & ODS_DISABLED != 0;
        let selected = match id {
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
        let primary = (id == TOGGLE && !v.active) || (id == SAVE && v.active);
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

fn caption(id: usize, v: &View) -> String {
    let flag = |name: &str, on: bool| format!("{}  {name}", if on { "✓" } else { "−" });
    match id {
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
            tr("Save clip   Alt + F10", "Сохранить   Alt + F10")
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
        CHIME => flag(tr("Chime", "Сигнал"), v.s.chime),
        SOUND => flag(tr("System", "Система"), v.s.sound),
        MIC => flag(tr("Mic", "Микрофон"), v.s.mic),
        CURSOR => flag(tr("Cursor", "Курсор"), v.s.cursor),
        RAM => "RAM".into(),
        DISK => tr("Disk", "Диск").into(),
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
    let row = |i: usize, y| rect(114 + i as i32 * 89, y, 85, 31);
    match id {
        TOGGLE => rect(18, 501, 204, 39),
        SAVE => rect(231, 501, 235, 39),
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
const BUTTONS: [usize; 29] = [
    TOGGLE, SAVE, OUTPUT, ENCODER, 40, 41, 42, 43, 44, 45, 60, 61, 62, 63, 50, 51, 52, 53, RAM,
    DISK, SOUND, MIC, CURSOR, CHIME, PICK, FOLDER, UPDATE, LANGUAGE, HIDE,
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
                if v.active && !v.saving { 0 } else { MF_GRAYED },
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
                VIEW.with_borrow(|v| Canvas(dc).main(v));
                EndPaint(hwnd, &ps);
            }
            WM_ERASEBKGND => return 1,
            WM_DRAWITEM => {
                let b = &*(lp as *const DRAWITEMSTRUCT);
                VIEW.with_borrow(|v| Canvas(b.hDC).button(b, v));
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
            WM_CLOSE => {
                PostMessageW(hwnd, ACTION, HIDE, 0);
            }
            WM_ACTIVATEAPP if wp == 0 && !VIEW.with_borrow(|v| v.picking) => {
                if IsWindowVisible(hwnd) != 0 {
                    ShowWindow(hwnd, SW_HIDE);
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

impl Window {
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
                    WS_VISIBLE | WS_CHILD | WS_TABSTOP | BS_OWNERDRAW as u32,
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
                (r.right - px(WIDTH + 16)).max(r.left),
                r.top + (r.bottom - r.top - px(HEIGHT)).clamp(0, px(16)),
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
                    let enabled = match id {
                        SAVE => v.active && !v.saving && !v.stopping,
                        UPDATE => !v.locked,
                        TOGGLE => !v.stopping,
                        FOLDER => v.folder.is_some(),
                        HIDE | CHIME | LANGUAGE => true,
                        _ => !v.active && !v.picking,
                    };
                    EnableWindow(child, enabled.into());
                    let label = caption(id, v);
                    if old.s == v.s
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
