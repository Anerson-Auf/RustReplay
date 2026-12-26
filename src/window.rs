use crate::{config::Settings, update::VERSION};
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
pub const LENGTHS: [u32; 4] = [15, 30, 60, 120];
pub const RATES: [u32; 4] = [4, 8, 12, 16];
const CLASS: *const u16 = w!("RustReplay.Native.1");
const WIDTH: i32 = 548;
const HEIGHT: i32 = 490;

const BG: u32 = 0x101115;
const CARD: u32 = 0x1b1d23;
const TEXT: u32 = 0xf5f5f7;
const MUTED: u32 = 0xadb1bd;
const ORANGE: u32 = 0xff794a;

#[derive(Default, Clone)]
pub struct View {
    pub s: Settings,
    pub active: bool,
    pub saving: bool,
    pub seconds: f32,
    pub bytes: usize,
    pub notice: String,
    pub update: String,
    pub locked: bool,
    pub save_key: bool,
}

thread_local! {
    static VIEW:RefCell<View>=RefCell::default();
    static DPI:Cell<i32>=const{Cell::new(96)};
    static HOVER:Cell<usize>=const{Cell::new(0)};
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
                align | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            SelectObject(self.0, prev);
            DeleteObject(font);
        }
    }
    fn main(&self, v: &View) {
        self.fill(rect(0, 0, WIDTH, HEIGHT), BG, BG, 0);
        unsafe {
            DrawIconEx(
                self.0,
                px(22),
                px(15),
                icon(),
                px(36),
                px(36),
                0,
                null_mut(),
                DI_NORMAL,
            );
        }
        self.label(rect(68, 12, 190, 40), "Rust Replay", 22, TEXT, 650, DT_LEFT);
        self.fill(rect(24, 66, 500, 108), CARD, 0x2b2d36, 14);
        let (title, dot) = if !v.active {
            ("Повтор выключен", 0x818695)
        } else if v.bytes == 0 {
            ("Запуск захвата…", ORANGE)
        } else {
            ("Идёт запись", ORANGE)
        };
        self.fill(rect(44, 91, 10, 10), dot, dot, 5);
        self.label(rect(64, 78, 240, 34), title, 19, TEXT, 600, DT_LEFT);
        let secs = v.seconds.min(v.s.seconds as f32) as u32;
        self.label(
            rect(308, 78, 196, 34),
            &format!("{secs} / {} с", v.s.seconds),
            18,
            TEXT,
            600,
            DT_RIGHT,
        );
        self.label(
            rect(44, 111, 290, 26),
            &format!("Экран {}   ·   H.264   ·   NVIDIA NVENC", v.s.output + 1),
            14,
            MUTED,
            400,
            DT_LEFT,
        );
        let memory = if v.active {
            format!("{:.1} МиБ в буфере", v.bytes as f32 / 1048576.)
        } else {
            format!(
                "≈ {} МБ при {} Мбит/с",
                v.s.seconds * v.s.mbps / 8,
                v.s.mbps
            )
        };
        self.label(rect(324, 111, 180, 26), &memory, 13, MUTED, 400, DT_RIGHT);
        self.fill(rect(44, 148, 460, 6), 0x363944, 0x363944, 3);
        let width = (v.seconds / v.s.seconds as f32 * 460.).min(460.) as i32;
        if width > 1 {
            self.fill(rect(44, 148, width, 6), ORANGE, ORANGE, 3);
        }
        for (i, name) in ["Длина клипа", "Частота кадров", "Битрейт, Мбит/с"]
            .iter()
            .enumerate()
        {
            self.label(
                rect(26, 193 + 46 * i as i32, 152, 34),
                name,
                15,
                TEXT,
                500,
                DT_LEFT,
            );
        }
        self.fill(rect(24, 384, 500, 1), 0x292b33, 0x292b33, 0);
        self.label(rect(26, 448, 365, 28), &v.notice, 13, MUTED, 400, DT_LEFT);
    }

    fn button(&self, b: &DRAWITEMSTRUCT, v: &View) {
        let id = b.CtlID as usize;
        let r = b.rcItem;
        let hover = HOVER.get() == id;
        let pressed = b.itemState & ODS_SELECTED != 0;
        let disabled = b.itemState & ODS_DISABLED != 0;
        let selected = match id {
            10..=13 => v.s.seconds == LENGTHS[id - 10],
            14..=15 => v.s.fps == 30 * (id as u32 - 13),
            16..=19 => v.s.mbps == RATES[id - 16],
            SOUND => v.s.sound,
            CURSOR => v.s.cursor,
            _ => false,
        };
        let primary = (id == TOGGLE && !v.active) || (id == SAVE && v.active);
        let (mut bg, mut fg, mut border) = if primary && !disabled {
            (ORANGE, 0x1b100d, ORANGE)
        } else if id == UPDATE || id == FOLDER {
            (
                BG,
                if id == FOLDER || v.update.starts_with("Обновить") {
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
        if selected && id >= 10 {
            self.fill(rect(8, 15, 5, 5), fg, fg, 3);
        }
        self.label(
            r,
            &caption(id, v),
            if id == UPDATE || id == FOLDER { 13 } else { 15 },
            fg,
            if selected || id <= SAVE { 600 } else { 500 },
            DT_CENTER,
        );
    }
}

fn caption(id: usize, v: &View) -> String {
    match id {
        TOGGLE => if v.active {
            "Остановить"
        } else {
            "Включить повтор"
        }
        .into(),
        SAVE => if v.saving {
            "Сохранение…"
        } else if v.save_key {
            "Сохранить   Alt + F10"
        } else {
            "Сохранить клип"
        }
        .into(),
        UPDATE => {
            if v.update.is_empty() {
                format!("v{VERSION}   ·   Обновления")
            } else {
                v.update.clone()
            }
        }
        FOLDER => "Открыть папку".into(),
        SOUND => if v.s.sound {
            "Звук включён"
        } else {
            "Без звука"
        }
        .into(),
        CURSOR => if v.s.cursor {
            "С курсором"
        } else {
            "Без курсора"
        }
        .into(),
        OUTPUT => format!("Экран {}   ▾", v.s.output + 1),
        10..=13 => ["15 с", "30 с", "1 мин", "2 мин"][id - 10].into(),
        14..=15 => format!("{} FPS", (id - 13) * 30),
        16..=19 => RATES[id - 16].to_string(),
        _ => String::new(),
    }
}

fn button_rect(id: usize) -> RECT {
    match id {
        TOGGLE => rect(24, 400, 210, 39),
        SAVE => rect(244, 400, 280, 39),
        FOLDER => rect(394, 448, 130, 27),
        UPDATE => rect(286, 16, 238, 32),
        OUTPUT..=CURSOR => rect(24 + (id as i32 - 5) * 169, 335, 162, 34),
        10..=13 => rect(178 + (id as i32 - 10) * 88, 193, 82, 34),
        14..=15 => rect(178 + (id as i32 - 14) * 176, 239, 170, 34),
        16..=19 => rect(178 + (id as i32 - 16) * 88, 285, 82, 34),
        _ => unreachable!(),
    }
}

const BUTTONS: [usize; 17] = [
    TOGGLE, SAVE, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, OUTPUT, SOUND, CURSOR, FOLDER, UPDATE,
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

fn popup(hwnd: HWND, monitor: bool) {
    unsafe {
        let v = VIEW.with_borrow(Clone::clone);
        let menu = CreatePopupMenu();
        let mut point = POINT::default();
        if monitor {
            let mut r = RECT::default();
            GetWindowRect(GetDlgItem(hwnd, OUTPUT as i32), &mut r);
            point.x = r.left;
            point.y = r.bottom;
            for i in 0..GetSystemMetrics(SM_CMONITORS).clamp(1, 4) as u32 {
                AppendMenuW(
                    menu,
                    if i == v.s.output { MF_CHECKED } else { 0 },
                    20 + i as usize,
                    wide(&format!("Экран {}", i + 1)).as_ptr(),
                );
            }
        } else {
            GetCursorPos(&mut point);
            AppendMenuW(menu, 0, SHOW, w!("Открыть Rust Replay"));
            AppendMenuW(menu, 0, TOGGLE, wide(&caption(TOGGLE, &v)).as_ptr());
            AppendMenuW(
                menu,
                if v.active && !v.saving { 0 } else { MF_GRAYED },
                SAVE,
                wide(&caption(SAVE, &v)).as_ptr(),
            );
            AppendMenuW(menu, 0, FOLDER, w!("Открыть папку"));
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, 0, EXIT, w!("Выйти"));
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
            uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
            uCallbackMessage: TRAY,
            hIcon: icon(),
            ..Default::default()
        };
        let tip = VIEW.with_borrow(|v| {
            if v.active {
                "Rust Replay · Идёт запись"
            } else {
                "Rust Replay · Выключен"
            }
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
                if id == OUTPUT {
                    popup(hwnd, true)
                } else {
                    PostMessageW(hwnd, ACTION, id, 0);
                }
            }
            WM_CLOSE => {
                if VIEW.with_borrow(|v| v.active || v.saving) {
                    if tray(hwnd, NIM_MODIFY, Some("Rust Replay работает в трее")) {
                        ShowWindow(hwnd, SW_HIDE);
                    }
                } else {
                    PostMessageW(hwnd, ACTION, EXIT, 0);
                }
            }
            TRAY => match lp as u32 {
                WM_LBUTTONUP => {
                    PostMessageW(hwnd, ACTION, SHOW, 0);
                }
                WM_RBUTTONUP => popup(hwnd, false),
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
                Window(existing).show();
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
                "Не удалось зарегистрировать окно"
            );
            let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
            let mut r = rect(0, 0, WIDTH, HEIGHT);
            AdjustWindowRect(&mut r, style, 0);
            let width = r.right - r.left;
            let height = r.bottom - r.top;
            let hwnd = CreateWindowExW(
                0,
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
            ensure!(!hwnd.is_null(), "Не удалось создать окно");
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
                ensure!(!child.is_null(), "Не удалось создать кнопку");
                SetWindowSubclass(child, Some(button_proc), id, 0);
            }
            tray(hwnd, NIM_ADD, None);
            Ok(Some(Self(hwnd)))
        }
    }
    pub fn show(&self) {
        unsafe {
            ShowWindow(self.0, SW_RESTORE);
            SetForegroundWindow(self.0);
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
                InvalidateRect(self.0, &rect(24, 66, 500, 108), 0);
            } else {
                if old.active != v.active {
                    tray(self.0, NIM_MODIFY, None);
                }
                for id in BUTTONS {
                    let child = GetDlgItem(self.0, id as i32);
                    let enabled = match id {
                        SAVE => v.active && !v.saving,
                        UPDATE => !v.locked,
                        TOGGLE | FOLDER => true,
                        _ => !v.active,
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
