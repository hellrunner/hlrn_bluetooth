//! Remembers the last battery level of each device, because Windows knows it only while the device is connected.
use crate::model::Device;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Level {
    pub percent: u8,
    /// Seconds since 1970, when it was last seen.
    pub at: u64,
}

#[derive(Default)]
pub struct Charge {
    levels: HashMap<u64, Level>,
    /// None: nothing is written (demo and tests).
    file: Option<PathBuf>,
}

/// Decides when a low battery is worth a notification: once at the limit and once more at 10%.
#[derive(Default)]
pub struct Alarm {
    /// The level each device has already been reported at.
    told: HashMap<u64, u8>,
}

impl Alarm {
    /// `limit` 0 turns it off.
    pub fn check(&mut self, addr: u64, percent: u8, charging: bool, limit: u8) -> bool {
        // Levels come in steps and may jump back and forth, hence the margin.
        if charging || percent > limit.saturating_add(10) {
            self.told.remove(&addr);
        }
        if limit == 0 || charging || percent > limit {
            return false;
        }
        let stage = if percent <= 10 { 10 } else { limit };
        if self.told.get(&addr).is_some_and(|t| *t <= stage) {
            return false;
        }
        self.told.insert(addr, stage);
        true
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Charge {
    pub fn load(dir: &Path) -> Self {
        let file = dir.join("battery.json");
        let levels = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { levels, file: Some(file) }
    }

    pub fn last(&self, addr: u64) -> Option<Level> {
        self.levels.get(&addr).copied()
    }

    pub fn note(&mut self, devices: &[Device], now: u64) {
        let mut changed = false;
        for d in devices {
            let Some(percent) = d.battery else { continue };
            let old = self.last(d.addr);
            // The time alone is saved once a minute, to spare the disk.
            if old.is_none_or(|o| o.percent != percent || now.abs_diff(o.at) >= 60) {
                self.levels.insert(d.addr, Level { percent, at: now });
                changed = true;
            }
        }
        if changed {
            self.save();
        }
    }

    pub fn forget(&mut self, addr: u64) {
        if self.levels.remove(&addr).is_some() {
            self.save();
        }
    }

    fn save(&self) {
        if let Some(file) = &self.file
            && let Ok(b) = serde_json::to_vec_pretty(&self.levels)
        {
            let _ = file.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(file, b);
        }
    }
}

pub fn ago(secs: u64) -> String {
    match secs {
        0..120 => "только что".into(),
        120..3600 => format!("{} мин назад", secs / 60),
        3600..86400 => format!("{} ч назад", secs / 3600),
        _ => format!("{} дн назад", secs / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Kind;

    fn dev(battery: Option<u8>) -> Device {
        Device { id: String::new(), addr: 7, le: false, name: "x".into(), title: String::new(), kind: Kind::Headphones, paired: true, connected: battery.is_some(), battery, input_ready: false }
    }

    #[test]
    fn survives_disconnect_and_restart() {
        let dir = std::env::temp_dir().join(format!("hlrn-bluetooth-charge-{}", std::process::id()));
        let mut c = Charge::load(&dir);
        assert_eq!(c.last(7), None);
        c.note(&[dev(Some(70))], 1000);
        c.note(&[dev(None)], 2000);
        assert_eq!(Charge::load(&dir).last(7), Some(Level { percent: 70, at: 1000 }));
        c.note(&[dev(Some(60))], 2001);
        assert_eq!(Charge::load(&dir).last(7), Some(Level { percent: 60, at: 2001 }));
        c.forget(7);
        assert_eq!(Charge::load(&dir).last(7), None);
        std::fs::write(dir.join("battery.json"), "junk").unwrap();
        assert_eq!(Charge::load(&dir).last(7), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn alarm_rings_twice() {
        let mut a = Alarm::default();
        let mut ring = |p| a.check(1, p, false, 20);
        assert_eq!([50, 25, 20, 15, 25, 15, 10, 5, 15, 5].map(&mut ring), [false, false, true, false, false, false, true, false, false, false]);
        assert_eq!([90, 20].map(&mut ring), [false, true]);
        assert!(a.check(2, 5, false, 20));
    }

    #[test]
    fn alarm_is_silent_when_charging_or_off() {
        let mut a = Alarm::default();
        assert!(!a.check(1, 5, true, 20) && !a.check(1, 5, false, 0) && !a.check(1, 15, false, 10));
        assert!(a.check(1, 5, false, 20));
        assert!(!a.check(1, 5, true, 20));
        assert!(a.check(1, 5, false, 20));
    }

    #[test]
    fn words() {
        assert_eq!([ago(5), ago(300), ago(7200), ago(200_000)], ["только что", "5 мин назад", "2 ч назад", "2 дн назад"]);
    }
}
