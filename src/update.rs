use crate::config::executable;
use crate::locale::tr;
use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const REPO: &str = "repos/Anerson-Auf/RustReplay";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
    digest: Option<String>,
    size: u64,
}

pub struct Update {
    pub version: Version,
    id: u64,
    size: u64,
    digest: String,
}

fn request(path: &str, binary: bool, file: &File) -> Result<()> {
    let mut child = Command::new(executable("gh.exe")?)
        .args(["api", "--hostname", "github.com", &format!("{REPO}/{path}")])
        .args([
            "-H",
            if binary {
                "Accept: application/octet-stream"
            } else {
                "Accept: application/vnd.github+json"
            },
        ])
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success(),
                tr(
                    "Check your connection and sign in with gh auth login",
                    "Проверьте сеть и доступ через gh auth login"
                )
            );
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(60) || file.metadata()?.len() > 32 * 1024 * 1024 {
            let _ = child.kill();
            let _ = child.wait();
            bail!(tr(
                "Download interrupted. Try again later",
                "Загрузка прервана. Попробуйте позже"
            ))
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn select(release: Release) -> Result<Option<Update>> {
    let version = Version::parse(
        release
            .tag_name
            .strip_prefix('v')
            .context(tr("Invalid release tag", "Неверный тег"))?,
    )?;
    if version <= Version::parse(VERSION)? || !version.pre.is_empty() || !version.build.is_empty() {
        return Ok(None);
    }
    let asset = release
        .assets
        .into_iter()
        .find(|a| a.name == format!("RustReplay-{version}-windows-x64.exe"))
        .context(tr(
            "No Windows x64 update available",
            "Нет обновления для Windows x64",
        ))?;
    let digest = asset.digest.context(tr(
        "Missing GitHub checksum",
        "Нет контрольной суммы GitHub",
    ))?;
    ensure!(
        (1..=32 * 1024 * 1024).contains(&asset.size)
            && digest.starts_with("sha256:")
            && digest.len() == 71,
        tr("Invalid update metadata", "Некорректные данные обновления")
    );
    Ok(Some(Update {
        version,
        id: asset.id,
        size: asset.size,
        digest,
    }))
}

pub fn check() -> Result<Option<Update>> {
    let mut file = tempfile::tempfile()?;
    request("releases/latest", false, &file)?;
    file.rewind()?;
    select(serde_json::from_reader(file)?)
}

impl Update {
    fn verify(&self, data: &[u8]) -> Result<()> {
        ensure!(
            data.starts_with(b"MZ")
                && data.len() as u64 == self.size
                && format!("sha256:{:x}", Sha256::digest(data)) == self.digest,
            tr("The update file is damaged", "Файл обновления повреждён")
        );
        Ok(())
    }
    pub fn install(self) -> Result<()> {
        let mut file = tempfile::Builder::new().suffix(".exe").tempfile()?;
        request(
            &format!("releases/assets/{}", self.id),
            true,
            file.as_file(),
        )?;
        file.rewind()?;
        let mut data = vec![];
        file.read_to_end(&mut data)?;
        self.verify(&data)?;
        self_replace::self_replace(file.path())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_newer_stable_matching_assets() {
        for tag in [
            "v0.0.1",
            "v99.0.0-rc.2",
            concat!("v", env!("CARGO_PKG_VERSION")),
        ] {
            assert!(
                select(Release {
                    tag_name: tag.into(),
                    assets: vec![]
                })
                .unwrap()
                .is_none()
            );
        }
        let release = |name: &str| Release {
            tag_name: "v99.0.0".into(),
            assets: vec![Asset {
                id: 1,
                name: name.into(),
                digest: Some(format!("sha256:{:x}", Sha256::digest(b"MZabc"))),
                size: 5,
            }],
        };
        assert!(select(release("installer.exe")).is_err());
        let next = select(release("RustReplay-99.0.0-windows-x64.exe"))
            .unwrap()
            .unwrap();
        assert!(next.verify(b"MZabc").is_ok());
        assert!(next.verify(b"MZabd").is_err());
    }
}
