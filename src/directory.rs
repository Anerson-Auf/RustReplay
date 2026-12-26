use crate::locale::tr;
use anyhow::{Result, ensure};
use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, ptr::null_mut};
use windows_sys::{
    Win32::{
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        UI::Shell::{
            BIF_EDITBOX, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW,
            SHGetPathFromIDListEx,
        },
    },
    core::w,
};
pub fn choose(owner: usize) -> Result<Option<PathBuf>> {
    unsafe {
        ensure!(
            CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32) >= 0,
            tr(
                "Could not open the folder picker",
                "Не удалось открыть выбор папки"
            )
        );
        let mut label = [0u16; 260];
        let picker = BROWSEINFOW {
            hwndOwner: owner as _,
            pszDisplayName: label.as_mut_ptr(),
            lpszTitle: if crate::locale::russian() {
                w!("Выберите папку для клипов Rust Replay")
            } else {
                w!("Choose a folder for Rust Replay clips")
            },
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_EDITBOX | BIF_NEWDIALOGSTYLE,
            ..Default::default()
        };
        let pidl = SHBrowseForFolderW(&picker);
        if pidl.is_null() {
            CoUninitialize();
            return Ok(None);
        }
        let mut path = vec![0u16; 32768];
        let valid = SHGetPathFromIDListEx(pidl, path.as_mut_ptr(), path.len() as u32, 0);
        CoTaskMemFree(pidl.cast());
        CoUninitialize();
        ensure!(
            valid != 0,
            tr(
                "Choose a folder on an available drive",
                "Выберите папку на доступном диске"
            )
        );
        let len = path.iter().position(|c| *c == 0).unwrap_or(path.len());
        Ok(Some(OsString::from_wide(&path[..len]).into()))
    }
}
