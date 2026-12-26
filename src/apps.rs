use crate::{config::Settings, locale::tr};
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use windows_sys::Win32::{
    Foundation::*,
    System::{Diagnostics::ToolHelp::*, Threading::*},
    UI::WindowsAndMessaging::*,
};

#[derive(Clone)]
pub struct Target {
    pub path: PathBuf,
    pub window: usize,
    pub pid: u32,
}

fn path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buf = [0u16; 2048];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut n);
        CloseHandle(handle);
        (ok != 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])))
    }
}

pub fn target(hwnd: HWND) -> Option<Target> {
    unsafe {
        if IsWindowVisible(hwnd) == 0 || GetWindowTextLengthW(hwnd) == 0 || hwnd == GetShellWindow()
        {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == std::process::id() {
            return None;
        }
        Some(Target {
            path: path(pid)?,
            window: hwnd as usize,
            pid,
        })
    }
}
pub fn list() -> Vec<Target> {
    unsafe extern "system" fn collect(hwnd: HWND, data: isize) -> i32 {
        if let Some(t) = target(hwnd) {
            unsafe {
                (&mut *(data as *mut Vec<Target>)).push(t);
            }
        }
        1
    }
    let mut list = Vec::<Target>::new();
    unsafe {
        EnumWindows(Some(collect), (&mut list as *mut Vec<Target>) as isize);
    }
    list
}

pub fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn discord() -> Option<u32> {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snapshot, &mut entry);
        let mut matches = Vec::new();
        while ok != 0 {
            let end = entry
                .szExeFile
                .iter()
                .position(|&n| n == 0)
                .unwrap_or(entry.szExeFile.len());
            if ["Discord.exe", "DiscordCanary.exe", "DiscordPTB.exe"]
                .iter()
                .any(|e| String::from_utf16_lossy(&entry.szExeFile[..end]).eq_ignore_ascii_case(e))
            {
                matches.push((entry.th32ProcessID, entry.th32ParentProcessID));
            }
            ok = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        matches
            .iter()
            .find(|(_, parent)| !matches.iter().any(|(pid, _)| pid == parent))
            .map(|(pid, _)| *pid)
    }
}

pub fn resolve(s: &mut Settings, game: Option<&Path>, exclude: Option<&Path>) -> Result<()> {
    if let Some(game) = game {
        let target = list().into_iter().find(|t| t.path == game).context(tr(
            "Open the selected game first",
            "Сначала откройте выбранную игру",
        ))?;
        s.hwnd = target.window;
        s.game_pid = target.pid;
        s.both = false;
    }
    if s.discord {
        s.discord_pid =
            discord().context(tr("Start Discord first", "Сначала запустите Discord"))?;
    }
    if s.sound
        && !s.game_audio
        && let Some(exclude) = exclude
    {
        s.exclude_pid = list()
            .into_iter()
            .find(|t| t.path == exclude)
            .context(tr(
                "Excluded app unavailable. Check audio settings.",
                "Нет исключённого приложения. Проверьте настройки звука.",
            ))?
            .pid;
    }
    ensure!(
        !s.sound || !s.game_audio || s.game_pid != 0,
        tr("Select a game in Video", "Выберите игру на вкладке Видео")
    );
    Ok(())
}

pub fn same_window(s: Settings) -> bool {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(s.hwnd as HWND, &mut pid);
    }
    pid != 0 && pid == s.game_pid
}

pub fn audio_available(s: Settings) -> bool {
    [s.exclude_pid, s.discord_pid]
        .into_iter()
        .filter(|pid| *pid != 0)
        .all(|pid| unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return false;
            }
            let mut code = 0;
            let running = GetExitCodeProcess(process, &mut code) != 0 && code == 259;
            CloseHandle(process);
            running
        })
}
