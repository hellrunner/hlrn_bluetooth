//! The user's choices, kept in settings.json, and the "start with Windows" entry.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use winreg::{RegKey, enums::HKEY_CURRENT_USER};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "hlrn_bluetooth";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Percent, 30..=100.
    pub opacity: u8,
    pub texture: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { opacity: 90, texture: true }
    }
}

/// A `data` folder next to the exe makes the program portable.
pub fn data_dir() -> Option<PathBuf> {
    let near = std::env::current_exe().ok()?.parent()?.join("data");
    if near.is_dir() { Some(near) } else { Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"HLRN\bluetooth")) }
}

impl Settings {
    pub fn load(dir: &Path) -> Self {
        let mut s: Self = std::fs::read(dir.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        s.opacity = s.opacity.clamp(30, 100);
        s
    }

    pub fn save(&self, dir: &Path) {
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(dir.join("settings.json"), b);
        }
    }
}

fn command() -> Option<String> {
    Some(format!("\"{}\" --hidden", std::env::current_exe().ok()?.display()))
}

/// Does Windows start this very copy?
pub fn autostart() -> bool {
    let now: Option<String> = RegKey::predef(HKEY_CURRENT_USER).open_subkey(RUN).and_then(|k| k.get_value(NAME)).ok();
    now.is_some() && now == command()
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    let (k, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN).map_err(|e| e.to_string())?;
    if on {
        return k.set_value(NAME, &command().ok_or("Не найден файл программы")?).map_err(|e| e.to_string());
    }
    match k.delete_value(NAME) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_and_save() {
        let dir = std::env::temp_dir().join(format!("hlrn-bluetooth-{}", std::process::id()));
        assert_eq!(Settings::load(&dir), Settings::default());
        let s = Settings { opacity: 55, texture: false };
        s.save(&dir);
        assert_eq!(Settings::load(&dir), s);
        std::fs::write(dir.join("settings.json"), r#"{"opacity": 3}"#).unwrap();
        assert_eq!(Settings::load(&dir).opacity, 30);
        std::fs::write(dir.join("settings.json"), "junk").unwrap();
        assert_eq!(Settings::load(&dir), Settings::default());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
