//! The icon near the clock. Lives on its own thread with a hidden window.
use crate::engine::{Engine, Order};
use crate::model::Health;
use crate::popup::Popup;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

const CLASS: PCWSTR = w!("hlrn_bluetooth_tray");
const FROM_ICON: u32 = WM_APP + 1;
/// Sent by a second copy of the program.
const SHOW: u32 = WM_APP + 2;
const OPEN: usize = 1;
const EXIT: usize = 2;
const FIRST_DEVICE: usize = 100;

struct Tray {
    engine: Arc<Engine>,
    popup: Arc<Popup>,
}

static TRAY: OnceLock<Tray> = OnceLock::new();
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static WAS_OPEN: AtomicBool = AtomicBool::new(false);
static ADDED: AtomicBool = AtomicBool::new(false);
static RECREATED: OnceLock<u32> = OnceLock::new();

/// Another copy is running: ask it to show its window.
pub fn show_running_copy() -> bool {
    unsafe {
        match FindWindowW(CLASS, PCWSTR::null()) {
            Ok(w) => {
                // Without this the other copy may not come to the front.
                let mut pid = 0;
                GetWindowThreadProcessId(w, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                PostMessageW(Some(w), SHOW, WPARAM(0), LPARAM(0)).is_ok()
            }
            Err(_) => false,
        }
    }
}

pub fn start(engine: Arc<Engine>, popup: Arc<Popup>) {
    if TRAY.set(Tray { engine, popup }).is_err() {
        return;
    }
    std::thread::spawn(|| unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        let _ = RECREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        let class = WNDCLASSW { lpfnWndProc: Some(on_message), hInstance: module.into(), lpszClassName: CLASS, ..Default::default() };
        RegisterClassW(&class);
        // A normal hidden window: message-only ones do not hear that the taskbar was restarted.
        let Ok(window) = CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, w!("hlrn_bluetooth tray"), WINDOW_STYLE(0), 0, 0, 0, 0, None, None, Some(module.into()), None) else { return };
        WINDOW.store(window.0 as isize, Relaxed);
        put(NIM_ADD);
        SetTimer(Some(window), 1, 2000, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    });
}

/// False when there is no icon: then the window must not hide.
pub fn is_there() -> bool {
    ADDED.load(Relaxed)
}

pub fn remove() {
    if ADDED.swap(false, Relaxed) {
        put(NIM_DELETE);
    }
}

/// A Windows notification from this icon. "Do not disturb" still works; NIIF_RESPECT_QUIET_TIME
/// must not be set: with it Windows 11 files the notification away without showing it.
fn notify(title: &str, text: &str) {
    let mut n = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: HWND(WINDOW.load(Relaxed) as *mut _),
        uID: 1,
        uFlags: NIF_INFO,
        dwInfoFlags: NIIF_WARNING,
        ..Default::default()
    };
    // The last slots stay zero.
    for (to, c) in n.szInfoTitle.iter_mut().take(63).zip(title.encode_utf16()) {
        *to = c;
    }
    for (to, c) in n.szInfo.iter_mut().take(255).zip(text.encode_utf16()) {
        *to = c;
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &n);
    }
}

fn tip() -> String {
    let Some(t) = TRAY.get() else { return String::new() };
    let s = t.engine.state();
    if s.radio == Some(false) {
        return "Bluetooth выключен".into();
    }
    let on: Vec<_> = s.devices.iter().filter(|d| d.connected).map(|d| d.battery.map_or(d.title.clone(), |b| format!("{} {b}%", d.title))).collect();
    if on.is_empty() { "Bluetooth: ничего не подключено".into() } else { on.join("\n") }
}

fn put(what: NOTIFY_ICON_MESSAGE) {
    unsafe {
        let mut n = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: HWND(WINDOW.load(Relaxed) as *mut _),
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: FROM_ICON,
            ..Default::default()
        };
        if what != NIM_DELETE {
            // The icon is loaded once and kept for the life of the program.
            static ICON: AtomicIsize = AtomicIsize::new(0);
            if ICON.load(Relaxed) == 0
                && let Ok(m) = GetModuleHandleW(None)
                && let Ok(i) = LoadImageW(Some(m.into()), PCWSTR(1 as *const u16), IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR)
            {
                ICON.store(i.0 as isize, Relaxed);
            }
            n.hIcon = HICON(ICON.load(Relaxed) as *mut _);
            // The last slot stays zero.
            for (to, c) in n.szTip.iter_mut().take(127).zip(tip().encode_utf16()) {
                *to = c;
            }
        }
        let ok = Shell_NotifyIconW(what, &n).as_bool();
        if what == NIM_ADD {
            ADDED.store(ok, Relaxed);
        }
    }
}

unsafe extern "system" fn on_message(window: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(t) = TRAY.get() else { return unsafe { DefWindowProcW(window, msg, w, l) } };
    match msg {
        FROM_ICON => match l.0 as u32 {
            // The press itself takes the focus and hides the window, so what to do is decided here, not on release.
            WM_LBUTTONDOWN => WAS_OPEN.store(t.popup.open_a_moment_ago(), Relaxed),
            WM_LBUTTONUP if WAS_OPEN.swap(false, Relaxed) => t.popup.hide(),
            WM_LBUTTONUP => t.popup.show(),
            WM_RBUTTONUP => menu(window, t),
            NIN_BALLOONUSERCLICK => t.popup.show(),
            _ => {}
        },
        SHOW => t.popup.show(),
        // At logon the taskbar may be late, so the icon is added again until it is there.
        WM_TIMER => {
            put(if is_there() { NIM_MODIFY } else { NIM_ADD });
            // One at a time: Windows drops the previous one otherwise. Without the icon they wait.
            let next = if is_there() { let mut s = t.engine.state(); (!s.notices.is_empty()).then(|| s.notices.remove(0)) } else { None };
            if let Some((title, text)) = next {
                notify(&title, &text);
            }
        }
        m if Some(&m) == RECREATED.get() => put(NIM_ADD),
        _ => return unsafe { DefWindowProcW(window, msg, w, l) },
    }
    LRESULT(0)
}

fn menu(window: HWND, t: &Tray) {
    let devices = t.engine.state().devices.clone();
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        for (i, d) in devices.iter().enumerate() {
            let check = if d.health() == Health::Working { MF_CHECKED } else { MF_UNCHECKED };
            // LE devices can not be dropped by command.
            let gray = if d.connected && d.le { MF_GRAYED } else { MF_ENABLED };
            let _ = AppendMenuW(m, MF_STRING | check | gray, FIRST_DEVICE + i, &HSTRING::from(d.title.replace('&', "&&")));
        }
        if !devices.is_empty() {
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
        }
        let _ = AppendMenuW(m, MF_STRING, OPEN, w!("Открыть"));
        let _ = AppendMenuW(m, MF_STRING, EXIT, w!("Выход"));
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        // Otherwise the menu does not close on a click elsewhere.
        let _ = SetForegroundWindow(window);
        let picked = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, p.x, p.y, None, window, None).0 as usize;
        let _ = DestroyMenu(m);
        match picked {
            0 => {}
            OPEN => t.popup.show(),
            EXIT => {
                remove();
                std::process::exit(0);
            }
            n => {
                if let Some(d) = devices.get(n - FIRST_DEVICE) {
                    t.engine.order(d, if d.connected { Order::Disconnect } else { Order::Connect });
                    // The hint what to press and the result are in the window.
                    if !d.connected {
                        t.popup.show();
                    }
                }
            }
        }
    }
}
