use crate::locale::tr;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

#[derive(Default, Serialize, Deserialize)]
pub struct Preferences {
    #[serde(flatten)]
    pub settings: Settings,
    pub directory: Option<PathBuf>,
    #[serde(default)]
    pub options: Options,
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Options {
    pub game: Option<PathBuf>,
    pub exclude: Option<PathBuf>,
    pub profiles: std::collections::BTreeMap<PathBuf, Settings>,
    pub automatic: bool,
    pub alerts: crate::sounds::Filter,
    pub corner: u8,
    pub quota: u64,
    pub bindings: crate::keys::Bindings,
}

pub const LENGTHS: [u32; 6] = [15, 30, 60, 120, 300, 600];
pub const RATES: [u32; 4] = [4, 8, 12, 16];
pub const FPS: [u32; 4] = [30, 60, 120, 240];

#[derive(Clone, Copy, Debug, PartialEq, Default, Deserialize, Serialize)]
pub enum Encoder {
    #[default]
    Auto,
    Nvidia,
    Amd,
    Intel,
}

#[derive(Clone, Copy, PartialEq, Debug, Default, Deserialize, Serialize)]
pub enum Codec {
    #[default]
    H264,
    Hevc,
    Av1,
}

impl Codec {
    pub fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
        }
    }
    pub fn encoder(self, gpu: Encoder) -> String {
        let prefix = match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Av1 => "av1",
        };
        let suffix = match gpu {
            Encoder::Amd => "amf",
            Encoder::Intel => "qsv",
            _ => "nvenc",
        };
        format!("{prefix}_{suffix}")
    }
}

impl Encoder {
    pub fn resolve(self) -> Self {
        if self != Self::Auto {
            return self;
        }
        use windows_sys::Win32::Graphics::Gdi::*;
        let mut d = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        for i in 0..32 {
            if unsafe { EnumDisplayDevicesW(std::ptr::null(), i, &mut d, 0) } == 0 {
                break;
            }
            if d.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0 {
                let id = String::from_utf16_lossy(&d.DeviceID);
                let label = String::from_utf16_lossy(&d.DeviceString);
                if id.contains("VEN_8086") || label.contains("Intel") {
                    return Self::Intel;
                }
                if id.contains("VEN_1002") || label.contains("AMD") || label.contains("Radeon") {
                    return Self::Amd;
                }
                break;
            }
        }
        Self::Nvidia
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => tr("Auto", "Авто"),
            Self::Nvidia => "NVENC",
            Self::Amd => "AMF",
            Self::Intel => "QSV",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub language: crate::locale::Language,
    pub disk: bool,
    pub both: bool,
    pub mic: bool,
    pub chime: bool,
    pub game_audio: bool,
    pub discord: bool,
    pub split: bool,
    pub noise: bool,
    pub ptt: bool,
    pub talk_key: u32,
    pub levels: [u16; 3],
    #[serde(skip)]
    pub game_pid: u32,
    #[serde(skip)]
    pub discord_pid: u32,
    #[serde(skip)]
    pub exclude_pid: u32,
    pub encoder: Encoder,
    pub codec: Codec,
    pub adaptive: bool,
    pub continuous: bool,
    #[serde(skip)]
    pub quota: u64,
    pub height: u32,
    #[serde(skip)]
    pub hwnd: usize,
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
            language: Default::default(),
            codec: Codec::H264,
            adaptive: false,
            continuous: false,
            quota: 0,
            height: 0,
            hwnd: 0,
            seconds: 30,
            disk: false,
            both: false,
            mic: false,
            chime: true,
            game_audio: false,
            discord: false,
            split: false,
            noise: false,
            ptt: false,
            talk_key: 0x56,
            levels: [100; 3],
            game_pid: 0,
            discord_pid: 0,
            exclude_pid: 0,
            encoder: Encoder::Auto,
            fps: 30,
            mbps: 8,
            output: 0,
            sound: true,
            cursor: true,
        }
    }
}

impl Settings {
    fn valid(self) -> bool {
        LENGTHS.contains(&self.seconds)
            && (1..=240).contains(&self.fps)
            && (1..=150).contains(&self.mbps)
            && [0, 720, 1080, 1440, 2160].contains(&self.height)
            && self.levels.iter().all(|l| *l <= 200)
            && (1..=254).contains(&self.talk_key)
            && self.output < 4
    }
    pub fn audio(self) -> bool {
        self.sound || self.mic || self.discord
    }
    pub fn sources(self) -> impl Iterator<Item = usize> {
        [self.sound, self.discord, self.mic]
            .into_iter()
            .enumerate()
            .filter_map(|(i, on)| on.then_some(i))
    }
    pub fn tracks(self) -> u64 {
        let n = self.sources().count() as u64;
        if self.split && n > 1 {
            1 + n
        } else {
            u64::from(self.audio())
        }
    }
    pub fn screens(self) -> Vec<u32> {
        if self.both {
            vec![0, 1]
        } else {
            vec![self.output]
        }
    }
    pub fn clip_bytes(self) -> u64 {
        let bps = self.mbps as u64 * 1_000_000 + self.tracks() * 160_000;
        bps * self.seconds as u64 / 8 * if self.both { 2 } else { 1 }
    }
    pub fn buffer_bytes(self) -> u64 {
        let streams = if self.both { 2 } else { 1 };
        let overhead = (u64::from(self.fps) * 100 + 10_000) * streams;
        (self.clip_bytes() * 105 / 100 + overhead * self.seconds as u64) * (self.seconds as u64 + 1)
            / self.seconds as u64
    }
    pub fn stream_limit(self) -> usize {
        let per = self.buffer_bytes() / if self.both { 2 } else { 1 };
        (per * 115 / 100 + 4 * 1024 * 1024) as usize
    }

    pub fn disk_bytes(self) -> u64 {
        self.clip_bytes() + if self.disk { self.buffer_bytes() } else { 0 }
    }
    pub fn ram_bytes(self) -> u64 {
        if self.disk {
            self.buffer_bytes() * 2 / (self.seconds as u64 + 1)
        } else {
            self.buffer_bytes()
        }
    }
}
impl Preferences {
    fn file() -> Result<PathBuf> {
        Ok(PathBuf::from(
            env::var_os("LOCALAPPDATA")
                .context(tr("LOCALAPPDATA is missing", "Нет LOCALAPPDATA"))?,
        )
        .join("Rust Replay/settings.json"))
    }
    pub fn load() -> Self {
        Self::file()
            .ok()
            .and_then(|path| fs::read(path).ok())
            .and_then(|data| serde_json::from_slice::<Self>(&data).ok())
            .filter(|prefs| {
                let s = prefs.settings;
                s.valid()
                    && prefs
                        .options
                        .profiles
                        .values()
                        .all(|profile| profile.valid())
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

pub fn low_memory(bytes: u64) -> bool {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut status) != 0 && bytes > status.ullAvailPhys / 2 }
}

pub fn space(path: &Path) -> Result<u64> {
    ensure!(
        path.is_absolute() && path.is_dir(),
        tr(
            "Folder unavailable. Choose a different folder.",
            "Папка недоступна. Выберите другую."
        )
    );
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    ensure!(
        unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, null_mut(), null_mut()) } != 0,
        tr(
            "Could not check free disk space",
            "Не удалось проверить место на диске"
        )
    );
    Ok(free)
}

pub fn check_space(path: &Path, bytes: u64) -> Result<()> {
    let free = space(path)?;
    ensure!(
        free >= bytes,
        tr_format!(
            "Not enough space. {} available, about {} required.",
            "Недостаточно места. Доступно {}, нужно около {}.",
            size(free),
            size(bytes)
        )
    );
    Ok(())
}

pub fn executable(name: &str) -> Result<PathBuf> {
    if matches!(name, "ffmpeg.exe" | "ffprobe.exe")
        && let Some(local) = env::var_os("LOCALAPPDATA")
    {
        let path = PathBuf::from(local).join("Rust Replay/tools").join(name);
        if path.is_absolute() && path.is_file() {
            return Ok(path);
        }
    }
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .map(|p| p.join(name))
        .find(|p| p.is_file())
        .with_context(|| {
            tr_format!(
                "Install {name} and restart Rust Replay",
                "Установите {name} и перезапустите Rust Replay"
            )
        })
}

pub fn size(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        tr_format!("{:.2} GB", "{:.2} ГБ", bytes as f64 / 1e9)
    } else {
        tr_format!("{:.0} MB", "{:.0} МБ", bytes as f64 / 1e6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_omits_transient_handles() -> Result<()> {
        let profile = Settings {
            fps: 144,
            mbps: 38,
            game_pid: 1,
            hwnd: 546,
            discord: true,
            mic: true,
            split: true,
            ..Default::default()
        };
        let mut prefs = Preferences::default();
        let game = PathBuf::from(r"D:\Games\Example.exe");
        prefs.options.profiles.insert(game.clone(), profile);
        let prefs: Preferences = serde_json::from_slice(&serde_json::to_vec(&prefs)?)?;
        let loaded = prefs.options.profiles[&game];
        assert!(loaded.valid());
        assert_eq!((loaded.game_pid, loaded.hwnd), (0, 0));
        assert_eq!((loaded.fps, loaded.mbps, loaded.tracks()), (144, 38, 4));
        Ok(())
    }

    #[test]
    fn legacy_settings_keep_microphone_off() {
        let prefs: Preferences = serde_json::from_str(
            r#"{"seconds":30,"fps":60,"mbps":16,"output":0,"sound":true,"cursor":true}"#,
        )
        .unwrap();
        let s = prefs.settings;
        assert!(prefs.directory.is_none());
        assert_eq!(s.fps, 60);
        assert!(s.sound && !s.mic && !s.both && s.chime);
    }
    #[test]
    fn muted_settings_and_alert_filter_survive_reload() {
        let mut prefs: Preferences =
            serde_json::from_str(r#"{"chime":false,"options":{}}"#).unwrap();
        assert!(!prefs.settings.chime);
        assert!(prefs.options.alerts == crate::sounds::Filter::All);
        prefs.options.alerts = crate::sounds::Filter::Saves;
        let prefs: Preferences =
            serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert!(!prefs.settings.chime);
        assert!(prefs.options.alerts == crate::sounds::Filter::Saves);
    }

    #[test]
    fn estimates_account_for_two_streams_and_muxing() {
        let a = Settings {
            seconds: 600,
            mbps: 16,
            fps: 240,
            ..Default::default()
        };
        let b = Settings { both: true, ..a };
        assert_eq!(a.clip_bytes(), 1_212_000_000);
        assert_eq!(b.buffer_bytes(), 2 * a.buffer_bytes());
        assert_eq!(a.stream_limit(), b.stream_limit());
        assert!(a.stream_limit() as u64 > a.buffer_bytes() && a.buffer_bytes() > a.clip_bytes());
    }
}
