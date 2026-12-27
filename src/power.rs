//! Asks devices for their battery level directly, in the way each family understands.
//! Formats: PlayStation - Linux hid-playstation; Fast Pair - Google's public specification;
//! AirPods - reverse engineered by OpenPods and LibrePods, Apple does not document it.
use crate::model::{Device, Kind};
use crate::sys::{self, Res, Tree, err};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Devices::Bluetooth::Advertisement::*;
use windows::Devices::Bluetooth::GenericAttributeProfile::{GattCharacteristicUuids, GattServiceUuids};
use windows::Devices::Bluetooth::Rfcomm::RfcommServiceId;
use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothDevice, BluetoothLEDevice};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::DataReader;
use windows::core::GUID;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    /// For earbuds: the emptier of the two.
    pub percent: u8,
    pub charging: bool,
    /// Left, right and case, when they are known separately.
    pub parts: Vec<(&'static str, u8)>,
}

/// How to ask this device; None: only Windows itself may know.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Way {
    PlayStation,
    /// Product number, the same one the earbuds broadcast.
    Apple(u16),
    FastPair,
    /// The standard battery service of Bluetooth LE: new Xbox pads, mice, keyboards.
    LeService,
}

impl Way {
    pub fn of(d: &Device, tree: &Tree) -> Option<Self> {
        let ids = tree.vendor_product(d.addr);
        match ids {
            _ if d.le => Some(Way::LeService),
            Some((0x054C, p)) if PLAYSTATION.contains(&p) => Some(Way::PlayStation),
            Some((0x004C, p)) => Some(Way::Apple(p)),
            _ if matches!(d.kind, Kind::Headphones | Kind::Speaker) => Some(Way::FastPair),
            _ => None,
        }
    }

    /// Radio work disturbs sound a little, so it is rare.
    pub fn pause(self) -> Duration {
        Duration::from_secs(match self {
            Way::PlayStation => 30,
            Way::Apple(_) | Way::LeService => 60,
            Way::FastPair => 300,
        })
    }

    /// `wake_pad`: may switch a PlayStation pad to its full reports.
    pub fn read(self, d: &Device, wake_pad: bool) -> Res<Reading> {
        match self {
            Way::PlayStation => playstation(d.addr, wake_pad),
            Way::Apple(product) => apple(product),
            Way::FastPair => fast_pair(d.addr),
            Way::LeService => le_service(d.addr),
        }
    }
}

// ---------- PlayStation ----------

/// DualShock 4 (two versions), DualSense, DualSense Edge.
const PLAYSTATION: [u16; 4] = [0x05C4, 0x09CC, 0x0CE6, 0x0DF2];

/// One input report, over cable (`usb`) or Bluetooth. None: a short report without the battery.
pub fn parse_playstation(product: u16, usb: bool, r: &[u8]) -> Option<Reading> {
    let dualsense = product >= 0x0CE6;
    let at = match (dualsense, usb, *r.first()?) {
        (true, true, 0x01) => 53,
        (true, false, 0x31) => 54,
        (false, true, 0x01) => 30,
        (false, false, 0x11..=0x19) => 32,
        _ => return None,
    };
    let b = *r.get(at)?;
    let percent = ((b & 0xF) * 10 + 5).min(100);
    if dualsense {
        match b >> 4 {
            0 => Some(Reading { percent, ..Default::default() }),
            1 => Some(Reading { percent, charging: true, ..Default::default() }),
            2 => Some(Reading { percent: 100, ..Default::default() }),
            _ => None, // temperature or voltage trouble: the number means nothing
        }
    } else {
        Some(Reading { percent, charging: b & 0x10 != 0 && b & 0xF < 11, ..Default::default() })
    }
}

fn playstation(addr: u64, wake: bool) -> Res<Reading> {
    let mut why = "геймпад не найден среди устройств ввода";
    for p in sys::hid_paths() {
        let low = p.to_lowercase();
        let Some(product) = PLAYSTATION.into_iter().find(|p| low.contains("054c") && low.contains(&format!("pid&{p:04x}")) || low.contains(&format!("vid_054c&pid_{p:04x}"))) else { continue };
        let usb = low.contains("vid_054c");
        // The address tells one pad from another. hlrn_ps5_gamepad keeps the real pad to itself and shows a wired twin with the same address.
        if !usb && !sys::hid_belongs(&p, addr) {
            continue;
        }
        let Some(h) = sys::Hid::open(&p) else {
            why = "геймпад занят другой программой";
            continue;
        };
        let dualsense = product >= 0x0CE6;
        if usb && h.feature(if dualsense { 0x09 } else { 0x12 }).is_none_or(|f| f.len() < 7 || f[1..7].iter().rev().fold(0u64, |a, b| a << 8 | *b as u64) != addr) {
            continue;
        }
        if wake && !usb {
            // Reading the calibration switches the pad to full reports until it disconnects.
            h.feature(if dualsense { 0x05 } else { 0x02 });
        }
        why = "геймпад шлёт короткие отчёты без заряда";
        for _ in 0..8 {
            let Some(r) = h.read(Duration::from_millis(400)) else { break };
            if let Some(x) = parse_playstation(product, usb, &r) {
                return Ok(x);
            }
        }
    }
    Err(why.into())
}

// ---------- AirPods and Beats ----------

const APPLE: u16 = 0x004C;
/// Models with one battery.
const APPLE_SINGLE: [u16; 8] = [0x200A, 0x201F, 0x2003, 0x2005, 0x2006, 0x2009, 0x200C, 0x2010];

/// What earbuds broadcast to everyone around. Returns the product number and the levels.
pub fn parse_apple(b: &[u8]) -> Option<(u16, Reading)> {
    if b.len() != 27 || b[..3] != [0x07, 0x19, 0x01] {
        return None;
    }
    let product = u16::from_le_bytes([b[3], b[4]]);
    // Tens of percent; 15: this part is not there.
    let level = |n: u8| (n <= 10).then_some(n * 10);
    let (low, high) = (level(b[6] & 0xF), level(b[6] >> 4));
    let flags = b[7] >> 4;
    if APPLE_SINGLE.contains(&product) {
        return Some((product, Reading { percent: low?, charging: flags & 1 != 0, parts: vec![] }));
    }
    let straight = b[5] & 0x20 != 0;
    let (left, right) = if straight { (low, high) } else { (high, low) };
    let mut parts = vec![];
    for (name, l) in [("Левый", left), ("Правый", right), ("Кейс", level(b[7] & 0xF))] {
        parts.extend(l.map(|l| (name, l)));
    }
    let percent = [left, right].into_iter().flatten().min()?;
    Some((product, Reading { percent, charging: flags & 3 != 0, parts }))
}

/// Calls `each` with the signal strength and the data of every Apple broadcast nearby.
fn listen(secs: u64, each: impl Fn(i16, &[u8]) + Send + Sync + 'static) -> Res<()> {
    let w = BluetoothLEAdvertisementWatcher::new().map_err(err)?;
    w.Received(&TypedEventHandler::<BluetoothLEAdvertisementWatcher, BluetoothLEAdvertisementReceivedEventArgs>::new(move |_, e| {
        let Some(e) = e.as_ref() else { return Ok(()) };
        let list = e.Advertisement()?.GetManufacturerDataByCompanyId(APPLE)?;
        for i in 0..list.Size()? {
            let data = list.GetAt(i)?.Data()?;
            let mut bytes = vec![0; data.Length()? as usize];
            DataReader::FromBuffer(&data)?.ReadBytes(&mut bytes)?;
            each(e.RawSignalStrengthInDBm()?, &bytes);
        }
        Ok(())
    }))
    .map_err(err)?;
    w.Start().map_err(err)?;
    std::thread::sleep(Duration::from_secs(secs));
    w.Stop().map_err(err)
}

fn apple(product: u16) -> Res<Reading> {
    let best = Arc::new(Mutex::new(None::<(i16, Reading)>));
    let b = best.clone();
    listen(6, move |signal, data| {
        // The address in the broadcast is random, so: the same model, close by, the strongest one.
        let Some((p, r)) = parse_apple(data) else { return };
        let mut b = b.lock().unwrap_or_else(|p| p.into_inner());
        if p == product && signal > -70 && b.as_ref().is_none_or(|(s, _)| signal >= *s) {
            *b = Some((signal, r));
        }
    })?;
    let r = best.lock().unwrap_or_else(|p| p.into_inner()).take();
    r.map(|(_, r)| r).ok_or("наушники Apple молчат: открой кейс или надень их".into())
}

// ---------- Google Fast Pair ----------

const FAST_PAIR: GUID = GUID::from_u128(0xdf21fe2c_2515_4fdb_8886_f12c4d67927c);

/// Finds the battery message in what has come so far.
pub fn parse_fast_pair(mut b: &[u8]) -> Option<Reading> {
    while b.len() >= 4 {
        let len = u16::from_be_bytes([b[2], b[3]]) as usize;
        let body = b.get(4..4 + len)?;
        if b[..2] == [3, 3] {
            let level = |i: usize| body.get(i).filter(|v| **v & 0x7F <= 100).map(|v| (v & 0x7F, v & 0x80 != 0));
            if len == 1 {
                return level(0).map(|(percent, charging)| Reading { percent, charging, parts: vec![] });
            }
            let buds: Vec<_> = [level(0), level(1)].into_iter().flatten().collect();
            let parts = ["Левый", "Правый", "Кейс"].into_iter().enumerate().filter_map(|(i, n)| level(i).map(|l| (n, l.0))).collect();
            return Some(Reading { percent: buds.iter().map(|b| b.0).min()?, charging: buds.iter().any(|b| b.1), parts });
        }
        b = &b[4 + len..];
    }
    None
}

fn fast_pair(addr: u64) -> Res<Reading> {
    // What Windows learned while pairing: no need to bother a device that can not do it.
    let known = BluetoothDevice::FromBluetoothAddressAsync(addr)
        .and_then(|o| o.join())
        .and_then(|d| d.GetRfcommServicesForIdWithCacheModeAsync(&RfcommServiceId::FromUuid(FAST_PAIR)?, BluetoothCacheMode::Cached))
        .and_then(|o| o.join())
        .and_then(|r| r.Services()?.Size())
        .map_err(err)?;
    if known == 0 {
        return Err("наушники не поддерживают Fast Pair".into());
    }
    let s = sys::Rfcomm::connect(addr, FAST_PAIR)?;
    let (mut all, end) = (vec![], Instant::now() + Duration::from_secs(8));
    while Instant::now() < end && all.len() < 4096 {
        let Some(part) = s.read() else { break };
        all.extend(part);
        if let Some(r) = parse_fast_pair(&all) {
            return Ok(r);
        }
    }
    Err("наушники не прислали заряд".into())
}

// ---------- Bluetooth LE ----------

fn le_service(addr: u64) -> Res<Reading> {
    let read = || -> windows::core::Result<Option<u8>> {
        let d = BluetoothLEDevice::FromBluetoothAddressAsync(addr)?.join()?;
        let services = d.GetGattServicesForUuidAsync(GattServiceUuids::Battery()?)?.join()?.Services()?;
        for i in 0..services.Size()? {
            let list = services.GetAt(i)?.GetCharacteristicsForUuidAsync(GattCharacteristicUuids::BatteryLevel()?)?.join()?.Characteristics()?;
            for i in 0..list.Size()? {
                let Ok(v) = list.GetAt(i)?.ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)?.join()?.Value() else { continue };
                if v.Length()? >= 1 {
                    return Ok(Some(DataReader::FromBuffer(&v)?.ReadByte()?));
                }
            }
        }
        Ok(None)
    };
    match read().map_err(err)? {
        Some(p) if p <= 100 => Ok(Reading { percent: p, ..Default::default() }),
        _ => Err("устройство не сообщает заряд".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playstation_reports() {
        let report = |id: u8, at: usize, b: u8| {
            let mut r = vec![0u8; 78];
            (r[0], r[at]) = (id, b);
            r
        };
        let read = |p, usb, r: &[u8]| parse_playstation(p, usb, r).map(|r| (r.percent, r.charging));
        assert_eq!(read(0x0CE6, false, &report(0x31, 54, 0x07)), Some((75, false)));
        assert_eq!(read(0x0CE6, true, &report(0x01, 53, 0x13)), Some((35, true)));
        assert_eq!(read(0x0DF2, false, &report(0x31, 54, 0x2A)), Some((100, false)));
        assert_eq!(read(0x0CE6, false, &report(0x31, 54, 0xF1)), None);
        assert_eq!(read(0x0CE6, false, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(read(0x09CC, false, &report(0x11, 32, 0x05)), Some((55, false)));
        assert_eq!(read(0x05C4, true, &report(0x01, 30, 0x1B)), Some((100, false)));
        assert_eq!(read(0x05C4, false, &[0x11, 0]), None);
    }

    fn pods(product: u16, status: u8, buds: u8, case: u8) -> Vec<u8> {
        let mut b = vec![0u8; 27];
        b[..3].copy_from_slice(&[0x07, 0x19, 0x01]);
        b[3..5].copy_from_slice(&product.to_le_bytes());
        (b[5], b[6], b[7]) = (status, buds, case);
        b
    }

    #[test]
    fn airpods_broadcast() {
        let (p, r) = parse_apple(&pods(0x2014, 0x20, 0x97, 0x45)).unwrap();
        assert_eq!((p, r), (0x2014, Reading { percent: 70, charging: false, parts: vec![("Левый", 70), ("Правый", 90), ("Кейс", 50)] }));
        let r = parse_apple(&pods(0x2014, 0x00, 0x9F, 0x1F)).unwrap().1;
        assert_eq!(r, Reading { percent: 90, charging: true, parts: vec![("Левый", 90)] });
        assert_eq!(parse_apple(&pods(0x200A, 0, 0x08, 0x0F)).unwrap().1, Reading { percent: 80, ..Default::default() });
        assert_eq!(parse_apple(&pods(0x2014, 0, 0xFF, 0x05)), None);
        assert_eq!(parse_apple(&[0x10, 0x05, 1, 2]), None);
    }

    #[test]
    fn fast_pair_stream() {
        // The model first, then the battery: 87, 65, case unknown, as in Google's example.
        let all = [3, 1, 0, 3, 0xAA, 0xBB, 0xCC, 3, 3, 0, 3, 0x57, 0x41, 0x7F];
        assert_eq!(parse_fast_pair(&all), Some(Reading { percent: 65, charging: false, parts: vec![("Левый", 87), ("Правый", 65)] }));
        for cut in 0..all.len() {
            assert_eq!(parse_fast_pair(&all[..cut]), None);
        }
        assert_eq!(parse_fast_pair(&[3, 3, 0, 1, 0xD0]), Some(Reading { percent: 80, charging: true, parts: vec![] }));
        assert_eq!(parse_fast_pair(&[3, 3, 0, 3, 0x7F, 0x7F, 0x50]), None);
    }

    /// Only listens: `hlrn_bluetooth-*.exe --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_apple_radio() {
        sys::init_thread();
        let n = Arc::new(Mutex::new((0, 0)));
        let m = n.clone();
        listen(8, move |_, b| {
            let mut m = m.lock().unwrap();
            m.0 += 1;
            m.1 += parse_apple(b).is_some() as i32;
        })
        .unwrap();
        println!("broadcasts from Apple devices, of them earbuds: {:?}", *n.lock().unwrap());
    }
}
