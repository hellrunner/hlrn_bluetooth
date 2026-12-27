//! What a device is and what to tell the user about it. No Windows calls here.
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Kind {
    Gamepad,
    Headphones,
    Speaker,
    Tv,
    Keyboard,
    Mouse,
    Phone,
    Computer,
    Watch,
    Other,
}

impl Kind {
    /// `class` is the Bluetooth class of device, `appearance` its Bluetooth LE counterpart.
    pub fn guess(name: &str, class: u32, appearance: u16) -> Self {
        let n = name.to_lowercase();
        if ["dualsense", "dualshock", "wireless controller", "xbox", "gamepad", "8bitdo", "joy-con", "pro controller"].iter().any(|k| n.contains(k)) {
            return Kind::Gamepad;
        }
        let minor = (class >> 2) & 0x3F;
        match (class >> 8) & 0x1F {
            1 => return Kind::Computer,
            2 => return Kind::Phone,
            4 => {
                return match minor {
                    5 | 7 | 8 | 10 => Kind::Speaker,
                    9 | 11..=16 | 18 => Kind::Tv,
                    _ => Kind::Headphones,
                };
            }
            5 => {
                return match (minor & 0xF, minor >> 4) {
                    (1 | 2, _) => Kind::Gamepad,
                    (_, 1 | 3) => Kind::Keyboard,
                    (_, 2) => Kind::Mouse,
                    _ => Kind::Other,
                };
            }
            7 => return Kind::Watch,
            _ => {}
        }
        match (appearance >> 6, appearance & 0x3F) {
            (1, _) => Kind::Phone,
            (2, _) => Kind::Computer,
            (3, _) => Kind::Watch,
            (15, 1) => Kind::Keyboard,
            (15, 2) => Kind::Mouse,
            (15, 3 | 4) => Kind::Gamepad,
            (0x21, _) => Kind::Speaker,
            (0x25, _) => Kind::Headphones,
            _ => Kind::Other,
        }
    }

    pub fn is_input(self) -> bool {
        matches!(self, Kind::Gamepad | Kind::Keyboard | Kind::Mouse)
    }

    pub fn is_audio(self) -> bool {
        matches!(self, Kind::Headphones | Kind::Speaker | Kind::Tv)
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Gamepad => "геймпад",
            Kind::Headphones => "наушники",
            Kind::Speaker => "колонка",
            Kind::Tv => "телевизор",
            Kind::Keyboard => "клавиатура",
            Kind::Mouse => "мышь",
            Kind::Phone => "телефон",
            Kind::Computer => "компьютер",
            Kind::Watch => "часы",
            Kind::Other => "устройство",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Device {
    /// Windows' name for the pairing endpoint.
    pub id: String,
    pub addr: u64,
    pub le: bool,
    pub name: String,
    /// What the user sees: their own name for it or a shortened one.
    pub title: String,
    pub kind: Kind,
    pub paired: bool,
    pub connected: bool,
    /// Percent, when Windows knows it.
    pub battery: Option<u8>,
    /// Gamepads, keyboards and mice: Windows really created the input device.
    pub input_ready: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Health {
    Working,
    /// Connected, but Windows has no input device for it: the trap this program exists for.
    Useless,
    Away,
}

impl Device {
    pub fn health(&self) -> Health {
        match (self.connected, self.kind.is_input() && !self.input_ready) {
            (false, _) => Health::Away,
            (true, true) => Health::Useless,
            (true, false) => Health::Working,
        }
    }

    fn name_has(&self, words: &[&str]) -> bool {
        let n = self.name.to_lowercase();
        words.iter().any(|w| n.contains(w))
    }

    fn sony(&self) -> bool {
        self.name_has(&["dualsense", "dualshock"]) || self.name.eq_ignore_ascii_case("wireless controller")
    }

    /// How to wake a device that is already paired.
    pub fn wake_hint(&self) -> &'static str {
        match self.kind {
            Kind::Gamepad if self.sony() => "Нажми кнопку PS. Кабель USB отключи.",
            Kind::Gamepad => "Включи геймпад его главной кнопкой.",
            Kind::Keyboard => "Нажми любую клавишу на клавиатуре.",
            Kind::Mouse => "Подвигай мышь.",
            _ => "Включи устройство и держи его рядом.",
        }
    }

    /// How to make a device visible for a new pairing.
    pub fn pair_hint(&self) -> &'static str {
        match self.kind {
            Kind::Gamepad if self.name_has(&["dualsense"]) => "Отключи кабель USB. Зажми Create (слева от тачпада) и PS, пока подсветка не замигает часто.",
            Kind::Gamepad if self.sony() => "Отключи кабель USB. Зажми Share и PS, пока подсветка не замигает часто.",
            Kind::Gamepad if self.name_has(&["xbox"]) => "Включи геймпад и держи кнопку сопряжения сверху, пока логотип не замигает часто.",
            Kind::Headphones | Kind::Speaker => "Выключи устройство и держи кнопку питания или Bluetooth около 7 секунд, пока индикатор не замигает.",
            Kind::Gamepad => "Включи геймпад и держи кнопку сопряжения, пока индикатор не замигает часто.",
            Kind::Keyboard | Kind::Mouse => "Держи кнопку Bluetooth или номера канала около 3 секунд, пока индикатор не замигает.",
            Kind::Phone | Kind::Computer | Kind::Tv => "Открой на нём настройки Bluetooth и не закрывай, пока идёт подключение.",
            _ => "Включи на устройстве режим сопряжения, обычно это долгое нажатие кнопки Bluetooth.",
        }
    }
}

/// The remote address: the part of a pairing endpoint id after the last dash.
pub fn addr_from_id(id: &str) -> Option<u64> {
    parse_addr(id.rsplit_once('-')?.1)
}

pub fn parse_addr(text: &str) -> Option<u64> {
    let hex: String = text.chars().filter(|c| *c != ':').collect();
    (hex.len() == 12).then(|| u64::from_str_radix(&hex, 16).ok()).flatten()
}

/// The same address the way Windows writes it into device paths.
pub fn addr_hex(addr: u64) -> String {
    format!("{addr:012X}")
}

pub fn addr_text(addr: u64) -> String {
    (0..6).rev().map(|i| format!("{:02X}", addr >> (i * 8) & 0xFF)).collect::<Vec<_>>().join(":")
}

/// Working devices first, then by name. A device with two radios is listed once.
pub fn tidy(mut list: Vec<Device>) -> Vec<Device> {
    list.sort_by_key(|d| (d.addr, !d.connected, d.le));
    list.dedup_by_key(|d| d.addr);
    list.sort_by_key(|d| (!d.connected, d.name.to_lowercase(), d.addr));
    list
}

/// Drops the words that only take up room.
pub fn short_name(name: &str) -> &str {
    let cut = name.strip_suffix("Wireless Controller").map(str::trim_end).filter(|s| !s.is_empty());
    cut.unwrap_or(name)
}

/// Puts devices the way the user did; unknown ones stay after them in their own order.
pub fn arrange(list: &mut [Device], order: &[u64]) {
    list.sort_by_key(|d| order.iter().position(|a| *a == d.addr).unwrap_or(usize::MAX));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, addr: u64, le: bool, connected: bool) -> Device {
        Device { id: String::new(), addr, le, name: name.into(), title: String::new(), kind: Kind::guess(name, 0, 0), paired: true, connected, battery: None, input_ready: false }
    }

    #[test]
    fn kinds() {
        assert_eq!(Kind::guess("X", 0x2508, 0), Kind::Gamepad);
        assert_eq!(Kind::guess("MDR-1ABT", 0x240404, 0), Kind::Headphones);
        assert_eq!(Kind::guess("43\" Crystal UHD", 0xC043C, 0), Kind::Tv);
        assert_eq!(Kind::guess("K", 0x2540, 0), Kind::Keyboard);
        assert_eq!(Kind::guess("M", 0x2580, 0), Kind::Mouse);
        assert_eq!(Kind::guess("M", 0, 962), Kind::Mouse);
        assert_eq!(Kind::guess("DualSense Wireless Controller", 0, 0), Kind::Gamepad);
        assert_eq!(Kind::guess("?", 0, 0), Kind::Other);
    }

    #[test]
    fn addresses() {
        let id = "Bluetooth#Bluetooth00:11:22:33:44:55-a0:b1:c2:d3:e4:f5";
        assert_eq!(addr_from_id(id), Some(0xA0B1C2D3E4F5));
        assert_eq!(addr_hex(0x0B1C2D3E4F5), "00B1C2D3E4F5");
        assert_eq!(addr_text(0xA0B1C2D3E4F5), "A0:B1:C2:D3:E4:F5");
        assert_eq!(addr_from_id("nonsense"), None);
        assert_eq!(addr_from_id("a-b"), None);
    }

    #[test]
    fn connected_without_input_is_not_working() {
        let mut d = dev("DualSense", 1, false, true);
        assert_eq!(d.health(), Health::Useless);
        d.input_ready = true;
        assert_eq!(d.health(), Health::Working);
        d.connected = false;
        assert_eq!(d.health(), Health::Away);
        assert_eq!(dev("MDR", 1, false, true).health(), Health::Working);
    }

    #[test]
    fn short_names() {
        assert_eq!(short_name("DualSense Wireless Controller"), "DualSense");
        assert_eq!(short_name("Xbox Wireless Controller"), "Xbox");
        assert_eq!(short_name("Wireless Controller"), "Wireless Controller");
        assert_eq!(short_name("MDR-1ABT"), "MDR-1ABT");
    }

    #[test]
    fn own_order() {
        let mut l = tidy(vec![dev("a", 1, false, false), dev("b", 2, false, true), dev("c", 3, false, false), dev("d", 4, false, false)]);
        arrange(&mut l, &[]);
        assert_eq!(l.iter().map(|d| d.addr).collect::<Vec<_>>(), [2, 1, 3, 4]);
        arrange(&mut l, &[3, 9, 1]);
        assert_eq!(l.iter().map(|d| d.addr).collect::<Vec<_>>(), [3, 1, 2, 4]);
    }

    #[test]
    fn list_order_and_twins() {
        let l = tidy(vec![dev("b", 1, false, false), dev("a", 2, false, false), dev("z", 3, true, true), dev("z", 3, false, false)]);
        assert_eq!(l.iter().map(|d| (d.name.as_str(), d.le)).collect::<Vec<_>>(), [("z", true), ("a", false), ("b", false)]);
    }
}
