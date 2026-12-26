use crate::{config, locale::tr};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

#[derive(Debug)]
pub struct Missing;
impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr(
            "Open settings to install FFmpeg 9.1",
            "Откройте настройки для установки FFmpeg 9.1",
        ))
    }
}
impl std::error::Error for Missing {}

pub fn check(needs_graphics: bool) -> Result<()> {
    let Ok(exe) = config::executable("ffmpeg.exe") else {
        return Err(Missing.into());
    };
    if needs_graphics {
        let out = Command::new(exe)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-hide_banner", "-h", "filter=gfxcapture"])
            .output()?;
        if !String::from_utf8_lossy(&out.stdout).contains("hwnd ") {
            return Err(Missing.into());
        }
    }
    Ok(())
}

pub fn install() -> Result<()> {
    const URL: &str =
        "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-full_build.zip";
    const HASH: &str = "f9a83be8f97b8989a223a15e4af234accd0842bacf7c126af5a3aae759785e48";
    let home = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?)
        .join("Rust Replay/tools");
    let system =
        PathBuf::from(std::env::var_os("SystemRoot").context("SystemRoot")?).join("System32");
    fs::create_dir_all(&home)?;
    config::check_space(&home, 1_000_000_000)?;
    let dir = tempfile::tempdir_in(&home)?;
    let zip = dir.path().join("tools.zip");
    let result = Command::new(system.join("curl.exe"))
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-q",
            "--proto",
            "=https",
            "-fsSL",
            "--max-time",
            "600",
            "--max-filesize",
            "264268459",
            "--output",
        ])
        .arg(&zip)
        .arg(URL)
        .status()?;
    ensure!(
        result.success(),
        tr("FFmpeg download failed", "Не удалось загрузить FFmpeg")
    );
    let mut sha = Sha256::new();
    std::io::copy(&mut File::open(&zip)?, &mut sha)?;
    ensure!(
        format!("{:x}", sha.finalize()) == HASH,
        tr("FFmpeg checksum mismatch", "Ошибка проверки FFmpeg")
    );
    let result = Command::new(system.join("tar.exe"))
        .creation_flags(CREATE_NO_WINDOW)
        .current_dir(dir.path())
        .args([
            "-xf",
            "tools.zip",
            "ffmpeg-9.1-full_build/bin/ffmpeg.exe",
            "ffmpeg-9.1-full_build/bin/ffprobe.exe",
        ])
        .status()?;
    ensure!(
        result.success(),
        tr("Could not unpack FFmpeg", "Не удалось распаковать FFmpeg")
    );
    for file in ["ffprobe.exe", "ffmpeg.exe"] {
        fs::rename(
            dir.path().join("ffmpeg-9.1-full_build/bin").join(file),
            home.join(file),
        )?;
    }
    check(true)
}
