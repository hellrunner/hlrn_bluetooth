//! The newer Windows Bluetooth API: listing, searching, pairing, the radio switch.
use crate::model::{Device, Kind, addr_from_id, tidy};
use crate::sys::{self, Res, err};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothDevice, BluetoothLEDevice};
use windows::Devices::Enumeration::*;
use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};
use windows::Foundation::{IPropertyValue, TypedEventHandler};
use windows::core::{HSTRING, IInspectable, Interface};
use windows_collections::{IIterable, IMapView};

const CONNECTED: &str = "System.Devices.Aep.IsConnected";
const PAIRED: &str = "System.Devices.Aep.IsPaired";
const COD_MAJOR: &str = "System.Devices.Aep.Bluetooth.Cod.Major";
const COD_MINOR: &str = "System.Devices.Aep.Bluetooth.Cod.Minor";
const APPEARANCE: &str = "System.Devices.Aep.Bluetooth.Le.Appearance";

fn wanted() -> IIterable<HSTRING> {
    [CONNECTED, PAIRED, COD_MAJOR, COD_MINOR, APPEARANCE].map(HSTRING::from).to_vec().into()
}

type Props = IMapView<HSTRING, IInspectable>;

fn prop(p: &Props, key: &str) -> Option<IPropertyValue> {
    p.Lookup(&HSTRING::from(key)).ok()?.cast().ok()
}

fn flag(p: &Props, key: &str) -> bool {
    prop(p, key).and_then(|v| v.GetBoolean().ok()).unwrap_or(false)
}

fn number(p: &Props, key: &str) -> u16 {
    prop(p, key).and_then(|v| v.GetUInt16().ok()).unwrap_or(0)
}

fn device(info: &DeviceInformation, le: bool) -> Option<Device> {
    let id = info.Id().ok()?.to_string_lossy();
    let addr = addr_from_id(&id)?;
    let name = info.Name().map(|n| n.to_string_lossy()).unwrap_or_default();
    let p = info.Properties().ok()?;
    let class = (number(&p, COD_MAJOR) as u32) << 8 | (number(&p, COD_MINOR) as u32) << 2;
    let kind = Kind::guess(&name, class, number(&p, APPEARANCE));
    Some(Device { id, addr, le, name, title: String::new(), kind, paired: flag(&p, PAIRED), connected: flag(&p, CONNECTED), battery: None, input_ready: false })
}

fn selector(le: bool, paired: bool) -> windows::core::Result<HSTRING> {
    if le { BluetoothLEDevice::GetDeviceSelectorFromPairingState(paired) } else { BluetoothDevice::GetDeviceSelectorFromPairingState(paired) }
}

/// All paired devices with their real state. Does not search the air, so it is cheap.
pub fn paired() -> Res<Vec<Device>> {
    let mut out = vec![];
    for le in [false, true] {
        let list = DeviceInformation::FindAllAsyncAqsFilterAndAdditionalProperties(&selector(le, true).map_err(err)?, &wanted()).and_then(|o| o.join()).map_err(err)?;
        for i in 0..list.Size().map_err(err)? {
            out.extend(list.GetAt(i).ok().and_then(|d| device(&d, le)));
        }
    }
    let (links, tree) = (sys::classic_links(), sys::Tree::read());
    for d in &mut out {
        d.paired = true;
        if let (false, Some(on)) = (d.le, links.get(&d.addr)) {
            d.connected = *on;
        }
        if d.connected {
            d.battery = tree.battery(d.addr);
            d.input_ready = tree.input_ready(d.addr);
        }
        if d.name.is_empty() {
            d.name = crate::model::addr_text(d.addr);
        }
    }
    Ok(tidy(out))
}

/// Searches the air until `stop` says so, reporting each device as it is seen.
pub fn search(stop: impl Fn() -> bool, found: impl Fn(Device) + Send + Sync + 'static) -> Res<()> {
    let found = Arc::new(found);
    while !stop() {
        let mut watchers = vec![];
        for le in [false, true] {
            let w = DeviceInformation::CreateWatcherAqsFilterAndAdditionalProperties(&selector(le, false).map_err(err)?, &wanted()).map_err(err)?;
            let done = Arc::new(AtomicBool::new(false));
            let (f, d) = (found.clone(), done.clone());
            w.Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(move |_, info| {
                if let Some(dev) = info.as_ref().and_then(|i| device(i, le)) {
                    f(dev);
                }
                Ok(())
            }))
            .map_err(err)?;
            // Without these two handlers Windows stops at the first batch.
            w.Updated(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(|_, _| Ok(()))).map_err(err)?;
            w.Removed(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(|_, _| Ok(()))).map_err(err)?;
            w.EnumerationCompleted(&TypedEventHandler::<DeviceWatcher, IInspectable>::new(move |_, _| {
                d.store(true, Ordering::Relaxed);
                Ok(())
            }))
            .map_err(err)?;
            w.Start().map_err(err)?;
            watchers.push((w, done));
        }
        let start = Instant::now();
        while !stop() && start.elapsed() < Duration::from_secs(40) && !watchers.iter().all(|(_, d)| d.load(Ordering::Relaxed)) {
            std::thread::sleep(Duration::from_millis(100));
        }
        for (w, _) in &watchers {
            let _ = w.Stop();
        }
        // A radio that is off completes at once: do not spin.
        std::thread::sleep(Duration::from_millis(400));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Type this code on the device.
    ShowPin(String),
    /// Is the same code shown on the device?
    SamePin(String),
    /// The device wants its own code, often 0000.
    EnterPin,
}

/// `ask` returns the code (or anything, for a plain yes) or None to refuse.
pub fn pair(id: &str, ask: impl Fn(Ask) -> Option<String> + Send + Sync + 'static) -> Res<()> {
    let info = DeviceInformation::CreateFromIdAsync(&HSTRING::from(id)).and_then(|o| o.join()).map_err(err)?;
    let custom = info.Pairing().and_then(|p| p.Custom()).map_err(err)?;
    let token = custom
        .PairingRequested(&TypedEventHandler::<DeviceInformationCustomPairing, DevicePairingRequestedEventArgs>::new(move |_, args| {
            let Some(args) = args.as_ref() else { return Ok(()) };
            let pin = || args.Pin().map(|p| p.to_string_lossy()).unwrap_or_default();
            // Windows waits for the deferral, so the answer may take its time.
            let wait = args.GetDeferral()?;
            let r = match args.PairingKind()? {
                DevicePairingKinds::ConfirmOnly => args.Accept(),
                DevicePairingKinds::DisplayPin => {
                    ask(Ask::ShowPin(pin()));
                    args.Accept()
                }
                DevicePairingKinds::ConfirmPinMatch if ask(Ask::SamePin(pin())).is_some() => args.Accept(),
                DevicePairingKinds::ProvidePin => match ask(Ask::EnterPin) {
                    Some(p) => args.AcceptWithPin(&HSTRING::from(p)),
                    None => Ok(()),
                },
                _ => Ok(()),
            };
            wait.Complete()?;
            r
        }))
        .map_err(err)?;
    let kinds = DevicePairingKinds(1 | 2 | 4 | 8);
    let result = custom.PairAsync(kinds).and_then(|o| o.join()).and_then(|r| r.Status());
    let _ = custom.RemovePairingRequested(token);
    use DevicePairingResultStatus as S;
    match result.map_err(err)? {
        S::Paired | S::AlreadyPaired => Ok(()),
        S::NotReadyToPair => Err("Устройство не в режиме сопряжения.".into()),
        S::ConnectionRejected | S::PairingCanceled | S::RejectedByHandler => Err("Подключение отклонено.".into()),
        S::TooManyConnections => Err("У устройства уже слишком много подключений.".into()),
        S::AuthenticationTimeout => Err("Устройство не ответило вовремя.".into()),
        S::AuthenticationFailure | S::InvalidCeremonyData => Err("Код не подошёл.".into()),
        S::AccessDenied => Err("Windows запретила сопряжение.".into()),
        S::OperationAlreadyInProgress => Err("Это устройство уже подключается.".into()),
        s => Err(format!("Windows не смогла подключить устройство (код {}).", s.0)),
    }
}

pub fn forget(d: &Device) -> Res<()> {
    let modern = DeviceInformation::CreateFromIdAsync(&HSTRING::from(d.id.as_str()))
        .and_then(|o| o.join())
        .and_then(|i| i.Pairing())
        .and_then(|p| p.UnpairAsync())
        .and_then(|o| o.join())
        .and_then(|r| r.Status());
    match modern {
        Ok(DeviceUnpairingResultStatus::Unpaired | DeviceUnpairingResultStatus::AlreadyUnpaired) => Ok(()),
        _ if !d.le => sys::remove_classic(d.addr),
        Ok(s) => Err(format!("Windows не удалила устройство (код {}).", s.0)),
        Err(e) => Err(err(e)),
    }
}

/// Makes Windows call the device by asking for its fresh list of services.
pub fn call(d: &Device) -> Res<()> {
    if d.le {
        let dev = BluetoothLEDevice::FromBluetoothAddressAsync(d.addr).and_then(|o| o.join()).map_err(err)?;
        dev.GetGattServicesWithCacheModeAsync(BluetoothCacheMode::Uncached).and_then(|o| o.join()).map_err(err)?;
    } else {
        let dev = BluetoothDevice::FromBluetoothAddressAsync(d.addr).and_then(|o| o.join()).map_err(err)?;
        dev.GetRfcommServicesWithCacheModeAsync(BluetoothCacheMode::Uncached).and_then(|o| o.join()).map_err(err)?;
    }
    Ok(())
}

fn radio() -> Option<Radio> {
    let list = Radio::GetRadiosAsync().ok()?.join().ok()?;
    (0..list.Size().ok()?).filter_map(|i| list.GetAt(i).ok()).find(|r| r.Kind() == Ok(RadioKind::Bluetooth))
}

/// None: there is no Bluetooth adapter.
pub fn radio_on() -> Option<bool> {
    Some(radio()?.State().ok()? == RadioState::On)
}

pub fn set_radio(on: bool) -> Res<()> {
    let r = radio().ok_or("Bluetooth-адаптер не найден")?;
    match r.SetStateAsync(if on { RadioState::On } else { RadioState::Off }).and_then(|o| o.join()).map_err(err)? {
        RadioAccessStatus::Allowed => Ok(()),
        _ => Err("Windows не разрешила переключить Bluetooth.".into()),
    }
}
