//! Classic Windows calls: what the newer Bluetooth API can not tell or do.
use crate::model::addr_hex;
use std::collections::HashMap;
use std::ffi::c_void;
use windows::Win32::Devices::Bluetooth::*;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Devices::Properties::DEVPROPTYPE;
use windows::Win32::Foundation::{CloseHandle, DEVPROPKEY, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::*;
use windows::Win32::Networking::WinSock::*;
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile};
use windows::Win32::System::Com::*;
use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW, SW_SHOWNORMAL};
use windows::core::{GUID, HSTRING, PCWSTR, w};

pub type Res<T> = Result<T, String>;

pub fn err(e: windows::core::Error) -> String {
    let text = e.message();
    if text.is_empty() { format!("код {:08X}", e.code().0) } else { format!("{} (код {:08X})", text.trim(), e.code().0) }
}

/// Every thread that talks to Windows Bluetooth or audio needs this once.
pub fn init_thread() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

pub fn show_error(text: &str) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("hlrn_bluetooth"), MB_ICONERROR);
    }
}

pub fn open(target: &str) {
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(target), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

// ---------- Classic Bluetooth ----------

/// Address -> is it connected right now, for every classic device Windows remembers.
pub fn classic_links() -> HashMap<u64, bool> {
    let mut out = HashMap::new();
    let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
        fReturnAuthenticated: true.into(),
        fReturnRemembered: true.into(),
        fReturnConnected: true.into(),
        ..Default::default()
    };
    let mut d = BLUETOOTH_DEVICE_INFO { dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32, ..Default::default() };
    unsafe {
        let Ok(find) = BluetoothFindFirstDevice(&params, &mut d) else { return out };
        loop {
            out.insert(d.Address.Anonymous.ullLong, d.fConnected.as_bool());
            if BluetoothFindNextDevice(find, &mut d).is_err() {
                break;
            }
        }
        let _ = BluetoothFindDeviceClose(find);
    }
    out
}

/// Drops the link of a classic device. The pairing stays.
pub fn drop_link(addr: u64) -> Res<()> {
    const IOCTL_BTH_DISCONNECT_DEVICE: u32 = 0x41000C;
    let params = BLUETOOTH_FIND_RADIO_PARAMS { dwSize: size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32 };
    let mut radio = HANDLE::default();
    unsafe {
        let find = BluetoothFindFirstRadio(&params, &mut radio).map_err(|_| "Bluetooth-адаптер не найден".to_string())?;
        let mut result;
        loop {
            let mut got = 0;
            result = DeviceIoControl(radio, IOCTL_BTH_DISCONNECT_DEVICE, Some(&addr as *const u64 as *const c_void), 8, None, 0, Some(&mut got), None);
            let _ = CloseHandle(radio);
            if result.is_ok() || BluetoothFindNextRadio(find, &mut radio).is_err() {
                break;
            }
        }
        let _ = BluetoothFindRadioClose(find);
        result.map_err(err)
    }
}

/// The old way to forget a device, for when the new one refuses.
pub fn remove_classic(addr: u64) -> Res<()> {
    let a = BLUETOOTH_ADDRESS { Anonymous: BLUETOOTH_ADDRESS_0 { ullLong: addr } };
    match unsafe { BluetoothRemoveDevice(&a) } {
        0 | 1168 => Ok(()), // 1168: already gone
        e => Err(format!("Windows не удалила устройство (код {e})")),
    }
}

// ---------- Device tree ----------

fn present(enumerator: &str) -> Vec<String> {
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let filter = HSTRING::from(enumerator);
    let mut len = 0;
    unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut len, &filter, flags) != CR_SUCCESS || len == 0 {
            return vec![];
        }
        let mut buf = vec![0u16; len as usize + 256];
        if CM_Get_Device_ID_ListW(&filter, &mut buf, flags) != CR_SUCCESS {
            return vec![];
        }
        buf.split(|c| *c == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf16_lossy(s).to_uppercase()).collect()
    }
}

fn locate(id: &str) -> Option<u32> {
    let mut node = 0;
    (unsafe { CM_Locate_DevNodeW(&mut node, &HSTRING::from(id), CM_LOCATE_DEVNODE_NORMAL) } == CR_SUCCESS).then_some(node)
}

fn parent_id(id: &str) -> Option<String> {
    let mut parent = 0;
    let mut buf = [0u16; 512];
    unsafe {
        if CM_Get_Parent(&mut parent, locate(id)?, 0) != CR_SUCCESS || CM_Get_Device_IDW(parent, &mut buf, 0) != CR_SUCCESS {
            return None;
        }
    }
    let end = buf.iter().position(|c| *c == 0)?;
    Some(String::from_utf16_lossy(&buf[..end]).to_uppercase())
}

fn battery(id: &str) -> Option<u8> {
    let key = DEVPROPKEY { fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5), pid: 2 };
    let (mut kind, mut value, mut len) = (DEVPROPTYPE::default(), 0u8, 1u32);
    let r = unsafe { CM_Get_DevNode_PropertyW(locate(id)?, &key, &mut kind, Some(&mut value), &mut len, 0) };
    (r == CR_SUCCESS && len == 1 && value <= 100).then_some(value)
}

/// From an id like `..._VID&0002054C_PID&0CE6\...`: the vendor is the last four digits.
fn vendor_product(id: &str) -> Option<(u16, u16)> {
    let hex = |s: &str| u16::from_str_radix(s, 16).ok();
    let (_, v) = id.split_once("_VID&")?;
    let (_, p) = id.split_once("_PID&")?;
    Some((hex(v.get(4..8)?)?, hex(p.get(..4)?)?))
}

/// One look at the device tree, enough for all devices.
pub struct Tree {
    /// Bluetooth nodes that own a live input device.
    inputs: Vec<String>,
    nodes: Vec<String>,
}

impl Tree {
    pub fn read() -> Self {
        // Bluetooth HID ids start with the HID service: 1124 for classic, 1812 for LE.
        let inputs = present("HID").iter().filter(|i| i.contains("{00001124-") || i.contains("{00001812-")).filter_map(|i| parent_id(i)).collect();
        let nodes = ["BTHENUM", "BTHLE", "BTHLEDEVICE", "BTHHFENUM"].iter().flat_map(|e| present(e)).collect();
        Self { inputs, nodes }
    }

    pub fn input_ready(&self, addr: u64) -> bool {
        let a = addr_hex(addr);
        self.inputs.iter().any(|i| i.contains(&a))
    }

    /// Who made it and which model: Windows writes both into the ids of classic devices.
    pub fn vendor_product(&self, addr: u64) -> Option<(u16, u16)> {
        let a = addr_hex(addr);
        self.nodes.iter().filter(|n| n.contains(&a)).find_map(|n| vendor_product(n))
    }

    pub fn battery(&self, addr: u64) -> Option<u8> {
        let a = addr_hex(addr);
        self.nodes.iter().filter(|n| n.contains(&a)).find_map(|n| battery(n))
    }
}

// ---------- Input devices ----------

pub fn hid_paths() -> Vec<String> {
    unsafe {
        let guid = HidD_GetHidGuid();
        let mut len = 0;
        if CM_Get_Device_Interface_List_SizeW(&mut len, &guid, PCWSTR::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS {
            return vec![];
        }
        let mut buf = vec![0u16; len as usize + 256];
        if CM_Get_Device_Interface_ListW(&guid, PCWSTR::null(), &mut buf, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS {
            return vec![];
        }
        buf.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
    }
}

/// Is this input device the Bluetooth device with this address?
pub fn hid_belongs(path: &str, addr: u64) -> bool {
    // \\?\hid#A#B#{interface} is the device HID\A\B
    let id: Vec<&str> = path.trim_start_matches(r"\\?\").split('#').take(3).collect();
    parent_id(&id.join("\\")).is_some_and(|p| p.contains(&addr_hex(addr)))
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub struct Hid {
    file: Handle,
    input: usize,
    feature: usize,
}

impl Hid {
    /// Shares the device with everyone, so games do not notice.
    pub fn open(path: &str) -> Option<Self> {
        unsafe {
            let rights = GENERIC_READ.0 | GENERIC_WRITE.0;
            let file = Handle(CreateFileW(&HSTRING::from(path), rights, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None).ok()?);
            let mut data = PHIDP_PREPARSED_DATA::default();
            if HidD_GetPreparsedData(file.0, &mut data) == 0 {
                return None;
            }
            let mut caps = HIDP_CAPS::default();
            let ok = HidP_GetCaps(data, &mut caps) == HIDP_STATUS_SUCCESS;
            let _ = HidD_FreePreparsedData(data);
            ok.then_some(Self { file, input: caps.InputReportByteLength as usize, feature: caps.FeatureReportByteLength as usize })
        }
    }

    pub fn feature(&self, id: u8) -> Option<Vec<u8>> {
        let mut b = vec![0u8; self.feature.max(64)];
        b[0] = id;
        unsafe { HidD_GetFeature(self.file.0, b.as_mut_ptr() as *mut c_void, b.len() as u32) != 0 }.then_some(b)
    }

    pub fn read(&self, wait: std::time::Duration) -> Option<Vec<u8>> {
        let mut b = vec![0u8; self.input.max(1)];
        unsafe {
            let event = Handle(CreateEventW(None, true, false, None).ok()?);
            let mut o = OVERLAPPED { hEvent: event.0, ..Default::default() };
            // Err is the normal "pending" here; a real failure shows up below.
            let _ = ReadFile(self.file.0, Some(&mut b), None, Some(&mut o));
            if WaitForSingleObject(event.0, wait.as_millis() as u32) != WAIT_OBJECT_0 {
                let _ = CancelIoEx(self.file.0, Some(&o));
            }
            // Waits until Windows lets go of the buffer, also after a cancel.
            let mut n = 0;
            GetOverlappedResult(self.file.0, &o, &mut n, true).ok()?;
            b.truncate(n as usize);
        }
        Some(b)
    }
}

// ---------- Serial link over Bluetooth ----------

pub struct Rfcomm(SOCKET);

impl Drop for Rfcomm {
    fn drop(&mut self) {
        unsafe {
            closesocket(self.0);
        }
    }
}

impl Rfcomm {
    pub fn connect(addr: u64, service: GUID) -> Res<Self> {
        unsafe {
            let mut data = WSADATA::default();
            // Counted by Windows; the program keeps it until it exits.
            if WSAStartup(0x0202, &mut data) != 0 {
                return Err("Windows не дала открыть соединение".into());
            }
            let s = Self(socket(AF_BTH as i32, SOCK_STREAM, BTHPROTO_RFCOMM as i32).map_err(err)?);
            let limit = 3000u32.to_ne_bytes();
            setsockopt(s.0, SOL_SOCKET, SO_RCVTIMEO, Some(&limit));
            let to = SOCKADDR_BTH { addressFamily: AF_BTH, btAddr: addr, serviceClassId: service, port: 0 };
            if connect(s.0, &to as *const _ as *const SOCKADDR, size_of::<SOCKADDR_BTH>() as i32) != 0 {
                return Err(format!("наушники не ответили (код {})", WSAGetLastError().0));
            }
            Ok(s)
        }
    }

    /// None: closed or silent for three seconds.
    pub fn read(&self) -> Option<Vec<u8>> {
        let mut b = vec![0u8; 512];
        let n = unsafe { recv(self.0, &mut b, SEND_RECV_FLAGS(0)) };
        b.truncate(usize::try_from(n).ok().filter(|n| *n > 0)?);
        Some(b)
    }
}

// ---------- Audio ----------

/// The driver controls of every sound output and input that belongs to this device.
fn audio_controls(addr: u64) -> Res<Vec<IKsControl>> {
    let a = addr_hex(addr);
    let mut out = vec![];
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(err)?;
        let list = all.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0)).map_err(err)?;
        for i in 0..list.GetCount().map_err(err)? {
            let one = || -> windows::core::Result<Option<IKsControl>> {
                let topology: IDeviceTopology = list.Item(i)?.Activate(CLSCTX_ALL, None)?;
                let id = topology.GetConnector(0)?.GetDeviceIdConnectedTo()?;
                let path = id.to_string().unwrap_or_default();
                let device = all.GetDevice(PCWSTR(id.0));
                CoTaskMemFree(Some(id.0 as *const c_void));
                if !path.to_uppercase().contains(&a) {
                    return Ok(None);
                }
                device?.Activate(CLSCTX_ALL, None).map(Some)
            };
            out.extend(one().ok().flatten());
        }
    }
    Ok(out)
}

/// Asks the audio driver to connect or drop a Bluetooth headset, as the Windows sound menu does.
/// Returns how many sound outputs and inputs of this device took the request.
pub fn audio_link(addr: u64, connect: bool) -> Res<usize> {
    let property = KSIDENTIFIER {
        Anonymous: KSIDENTIFIER_0 {
            Anonymous: KSIDENTIFIER_0_0 { Set: KSPROPSETID_BtAudio, Id: if connect { 0 } else { 1 }, Flags: KSPROPERTY_TYPE_GET },
        },
    };
    let took = |c: &IKsControl| {
        let mut got = 0;
        unsafe { c.KsProperty(&property, size_of::<KSIDENTIFIER>() as u32, std::ptr::null_mut(), 0, &mut got).is_ok() }
    };
    Ok(audio_controls(addr)?.iter().filter(|c| took(c)).count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_from_id() {
        assert_eq!(vendor_product(r"BTHENUM\{00001124-0000}_VID&0002054C_PID&0CE6\7&0&A0B1C2D3E4F5_C0"), Some((0x054C, 0x0CE6)));
        assert_eq!(vendor_product(r"BTHENUM\{0000110B-0000}_VID&0001004C_PID&2014\7&0&A0B1C2D3E4F5_C0"), Some((0x004C, 0x2014)));
        assert_eq!(vendor_product(r"BTHENUM\{0000110B-0000}_LOCALMFG&000A\7&0"), None);
    }

    /// Reads this computer, changes nothing: `build.ps1 test -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_look() {
        init_thread();
        let tree = Tree::read();
        for (addr, on) in classic_links() {
            println!("connected {on}, input {}, battery {:?}, audio controls {:?}", tree.input_ready(addr), tree.battery(addr), audio_controls(addr).map(|c| c.len()));
        }
    }
}
