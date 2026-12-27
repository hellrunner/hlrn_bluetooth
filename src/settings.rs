//! The user's choices, kept in settings.json, and the "start with Windows" entry.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use winreg::{RegKey, enums::HKEY_CURRENT_USER};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "hlrn_bluetooth";

pub const LOW_LEVELS: [u8; 4] = [0, 10, 20, 30];
pub const HEIGHTS: [u8; 4] = [100, 75, 50, 25];

/// The corner of the screen the window sticks to.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    /// Left top point of a window of this size. `area` is left, top, right, bottom of the screen without the taskbar.
    pub fn place(self, area: [i32; 4], size: [i32; 2], gap: i32) -> [i32; 2] {
        let [left, top, right, bottom] = area;
        let x = if matches!(self, Corner::TopLeft | Corner::BottomLeft) { left + gap } else { right - size[0] - gap };
        let y = if matches!(self, Corner::TopLeft | Corner::TopRight) { top + gap } else { bottom - size[1] - gap };
        // On a tiny screen the title with its buttons matters most.
        [x.max(left), y.max(top)]
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Percent, 30..=100.
    pub opacity: u8,
    pub texture: bool,
    pub corner: Corner,
    /// Distance from the edges of the screen, 0..=100.
    pub gap: u8,
    /// Window height in percent of the full one, one of HEIGHTS.
    pub height: u8,
    /// Switch PlayStation pads to full reports to learn their battery.
    pub wake_pad: bool,
    /// Notify at this battery level, one of LOW_LEVELS; 0: never.
    pub low_at: u8,
    /// Addresses in the order the user has put the devices; empty: connected first, then by name.
    pub order: Vec<u64>,
    /// The user's own names, by address.
    pub names: BTreeMap<u64, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { opacity: 75, texture: true, corner: Corner::BottomRight, gap: 12, height: 75, wake_pad: false, low_at: 20, order: vec![], names: BTreeMap::new() }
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
        s.gap = s.gap.min(100);
        if !LOW_LEVELS.contains(&s.low_at) {
            s.low_at = Self::default().low_at;
        }
        if !HEIGHTS.contains(&s.height) {
            s.height = Self::default().height;
        }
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
    fn corners() {
        let place = |c: Corner, size| c.place([0, 40, 1000, 900], size, 12);
        assert_eq!(place(Corner::BottomRight, [400, 540]), [588, 348]);
        assert_eq!(place(Corner::BottomLeft, [400, 540]), [12, 348]);
        assert_eq!(place(Corner::TopRight, [400, 540]), [588, 52]);
        assert_eq!(place(Corner::TopLeft, [400, 540]), [12, 52]);
        assert_eq!(place(Corner::BottomRight, [2000, 2000]), [0, 40]);
    }

    #[test]
    fn load_and_save() {
        let dir = std::env::temp_dir().join(format!("hlrn-bluetooth-{}", std::process::id()));
        assert_eq!(Settings::load(&dir), Settings::default());
        let s = Settings { opacity: 55, texture: false, corner: Corner::TopLeft, gap: 0, height: 25, wake_pad: true, low_at: 0, order: vec![3, 1], names: [(3, "Мой".to_string())].into() };
        s.save(&dir);
        assert_eq!(Settings::load(&dir), s);
        std::fs::write(dir.join("settings.json"), r#"{"opacity": 3, "height": 7}"#).unwrap();
        let s = Settings::load(&dir);
        assert_eq!((s.opacity, s.height), (30, 75));
        std::fs::write(dir.join("settings.json"), "junk").unwrap();
        assert_eq!(Settings::load(&dir), Settings::default());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
