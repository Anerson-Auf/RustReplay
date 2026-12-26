use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{env, ffi::OsString, fs, os::windows::ffi::OsStringExt, path::PathBuf, ptr::null_mut};
use windows_sys::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_Videos, SHGetKnownFolderPath},
};

#[derive(Clone, Copy, PartialEq, Debug, Deserialize, Serialize)]
pub struct Settings {
    pub seconds: u32,
    pub fps: u32,
    pub mbps: u32,
    pub output: u32,
    pub sound: bool,
    pub cursor: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            seconds: 30,
            fps: 30,
            mbps: 8,
            output: 0,
            sound: true,
            cursor: true,
        }
    }
}

impl Settings {
    fn file() -> Result<PathBuf> {
        Ok(
            PathBuf::from(env::var_os("LOCALAPPDATA").context("Нет LOCALAPPDATA")?)
                .join("Rust Replay/settings.json"),
        )
    }
    pub fn load() -> Self {
        Self::file()
            .ok()
            .and_then(|path| fs::read(path).ok())
            .and_then(|data| serde_json::from_slice::<Self>(&data).ok())
            .filter(|s| {
                [15, 30, 60, 120].contains(&s.seconds)
                    && [30, 60].contains(&s.fps)
                    && [4, 8, 12, 16].contains(&s.mbps)
                    && s.output < 4
            })
            .unwrap_or_default()
    }
    pub fn store(&self) -> Result<()> {
        let path = Self::file()?;
        fs::create_dir_all(path.parent().unwrap())?;
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        serde_json::to_writer(&mut file, self)?;
        file.persist(path)?;
        Ok(())
    }
}

pub fn videos() -> Result<PathBuf> {
    unsafe {
        let mut raw = null_mut();
        ensure!(
            SHGetKnownFolderPath(&FOLDERID_Videos, 0, null_mut(), &mut raw) >= 0,
            "Не найдена папка «Видео»"
        );
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1
        }
        let path = PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(raw, len)))
            .join("Rust Replay");
        CoTaskMemFree(raw.cast());
        fs::create_dir_all(&path)?;
        Ok(path)
    }
}

pub fn executable(name: &str) -> Result<PathBuf> {
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .map(|p| p.join(name))
        .find(|p| p.is_file())
        .with_context(|| format!("Установите {name} и перезапустите Rust Replay"))
}
