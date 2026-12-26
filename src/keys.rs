use crate::{
    locale::tr,
    window::{PANEL, SAVE, TOGGLE},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use windows_sys::{
    Win32::{Foundation::HWND, System::Registry::*, UI::Input::KeyboardAndMouse::*},
    core::w,
};

pub const COMMANDS: [usize; 6] = [PANEL, SAVE, TOGGLE, 91, 92, 93];
pub const DURATIONS: [u32; 3] = [15, 60, 300];
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
pub struct Binding(pub u32, pub u32);

#[derive(Serialize, Deserialize, Clone)]
pub struct Bindings(pub [Binding; 6]);
impl Default for Bindings {
    fn default() -> Self {
        Self([
            Binding(MOD_ALT, 90),
            Binding(MOD_ALT, 121),
            Binding(MOD_ALT | MOD_SHIFT, 121),
            Binding(MOD_ALT, 118),
            Binding(MOD_ALT, 119),
            Binding(MOD_ALT, 120),
        ])
    }
}
impl Binding {
    pub fn label(self) -> String {
        let mut parts = Vec::new();
        if self.0 & MOD_CONTROL != 0 {
            parts.push("Ctrl");
        }
        if self.0 & MOD_ALT != 0 {
            parts.push("Alt");
        }
        if self.0 & MOD_SHIFT != 0 {
            parts.push("Shift");
        }
        let key = match self.1 {
            112..=135 => format!("F{}", self.1 - 111),
            48..=57 | 65..=90 => (self.1 as u8 as char).to_string(),
            _ => return tr("Unbound", "Не назначено").into(),
        };
        parts.push(&key);
        parts.join(" + ")
    }
    pub fn current(key: u32) -> Option<Self> {
        if !matches!(key,48..=57|65..=90|112..=135) {
            return None;
        }
        let mut mods = 0;
        for (vk, m) in [
            (VK_CONTROL, MOD_CONTROL),
            (VK_MENU, MOD_ALT),
            (VK_SHIFT, MOD_SHIFT),
        ] {
            if unsafe { GetKeyState(vk as i32) } < 0 {
                mods |= m;
            }
        }
        Some(Self(mods, key))
    }
    pub fn register(self, hwnd: HWND, index: usize) -> bool {
        if self.1 == 0 {
            return false;
        }
        unsafe { RegisterHotKey(hwnd, COMMANDS[index] as i32, self.0 | MOD_NOREPEAT, self.1) != 0 }
    }
}
impl Bindings {
    pub fn install(&self, hwnd: HWND) -> [bool; 6] {
        std::array::from_fn(|i| self.0[i].register(hwnd, i))
    }
    pub fn replace(&mut self, hwnd: HWND, index: usize, key: Binding) -> Result<bool> {
        ensure!(
            key.1 == 0 || key.0 != 0 || key.1 >= 112,
            tr("Add Alt, Ctrl or Shift", "Добавьте Alt, Ctrl или Shift")
        );
        let old = self.0[index];
        unsafe {
            UnregisterHotKey(hwnd, COMMANDS[index] as i32);
        }
        if key.1 != 0 && !key.register(hwnd, index) {
            old.register(hwnd, index);
            anyhow::bail!(tr("Shortcut already in use", "Сочетание занято"));
        }
        self.0[index] = key;
        Ok(key.1 != 0)
    }
}

fn run_key() -> windows_sys::core::PCWSTR {
    if cfg!(debug_assertions) && std::env::var_os("RUST_REPLAY_UI_TEST").is_some() {
        return w!("Software\\RustReplay.Debug.2\\TestRun");
    }
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run")
}

fn startup_command() -> Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let exe = std::env::current_exe()?;
    Ok(std::iter::once(b'"' as u16)
        .chain(exe.as_os_str().encode_wide())
        .chain([b'"' as u16, 0])
        .collect())
}

pub fn startup_enabled() -> bool {
    let Ok(expected) = startup_command() else {
        return false;
    };
    let mut value = vec![0u16; expected.len()];
    let mut bytes = (value.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            run_key(),
            w!("Rust Replay"),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    status == 0 && value == expected
}

pub fn startup(enabled: bool) -> Result<()> {
    let value = startup_command()?;
    let status = unsafe {
        if enabled {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                run_key(),
                w!("Rust Replay"),
                REG_SZ,
                value.as_ptr().cast(),
                (value.len() * 2) as u32,
            )
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, run_key(), w!("Rust Replay"))
        }
    };
    ensure!(
        status == 0 || (!enabled && status == 2),
        "{}",
        std::io::Error::from_raw_os_error(status as i32)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn startup_quotes_the_executable_without_recording_arguments() {
        let command = super::startup_command().unwrap();
        assert_eq!(command.last(), Some(&0));
        assert_eq!(
            String::from_utf16(&command[..command.len() - 1]).unwrap(),
            format!("\"{}\"", std::env::current_exe().unwrap().display())
        );
    }
}
