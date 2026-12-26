use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

static RUSSIAN: AtomicBool = AtomicBool::new(false);

#[derive(Default, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    #[default]
    System,
    English,
    Russian,
}
pub const OPTIONS: [Language; 3] = [Language::System, Language::English, Language::Russian];

impl Language {
    fn is_russian(self, windows_id: u16) -> bool {
        match self {
            Self::System => windows_id & 0x3ff == 0x19,
            Self::Russian => true,
            Self::English => false,
        }
    }
    pub fn apply(self) {
        RUSSIAN.store(
            self.is_russian(unsafe { GetUserDefaultUILanguage() }),
            Ordering::Relaxed,
        );
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::System => tr("System default", "Как в Windows"),
            Self::English => "English",
            Self::Russian => "Русский",
        }
    }
}

pub fn russian() -> bool {
    RUSSIAN.load(Ordering::Relaxed)
}
pub fn tr(en: &'static str, ru: &'static str) -> &'static str {
    if russian() { ru } else { en }
}

macro_rules! tr_format {
    ($en:literal,$ru:literal $(,$arg:expr)* $(,)?)=>{
        if $crate::locale::russian(){format!($ru $(,$arg)*)}else{format!($en $(,$arg)*)}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_language_and_explicit_overrides() {
        assert!(Language::System.is_russian(0x0419));
        assert!(!Language::System.is_russian(0x0409));
        assert!(!Language::System.is_russian(0x0407));
        assert!(!Language::English.is_russian(0x0419));
        assert!(Language::Russian.is_russian(0x0409));
    }
}
