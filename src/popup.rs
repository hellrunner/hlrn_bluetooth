//! Shows the window in its corner of the screen and hides it. Used by the window itself and by the tray thread.
use crate::engine::Engine;
use crate::settings::{Corner, Settings};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct Popup {
    /// 0 in tests and demo: then nothing moves.
    window: isize,
    engine: Arc<Engine>,
    place: Mutex<(Corner, u8)>,
    /// In points, not pixels.
    height: AtomicU32,
    hidden_at: Mutex<Option<Instant>>,
}

impl Popup {
    pub fn new(window: isize, engine: Arc<Engine>, s: &Settings, height: f32) -> Self {
        Self { window, engine, place: Mutex::new((s.corner, s.gap)), height: AtomicU32::new(height as u32), hidden_at: Mutex::default() }
    }

    fn handle(&self) -> HWND {
        HWND(self.window as *mut _)
    }

    /// New corner or distance: the window moves at once.
    pub fn stick(&self, s: &Settings) {
        *self.place.lock().unwrap_or_else(|p| p.into_inner()) = (s.corner, s.gap);
        self.arrange();
    }

    /// The window grows or shrinks away from its corner.
    pub fn set_height(&self, height: f32) {
        if self.height.swap(height as u32, Relaxed) != height as u32 {
            self.arrange();
        }
    }

    fn arrange(&self) {
        if self.window == 0 {
            return;
        }
        let (corner, gap) = *self.place.lock().unwrap_or_else(|p| p.into_inner());
        let h = self.handle();
        let (mut area, mut r) = (RECT::default(), RECT::default());
        unsafe {
            let known = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut area as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_ok();
            if known && GetWindowRect(h, &mut r).is_ok() {
                let dpi = GetDpiForWindow(h).max(96) as i32;
                let gap = gap as i32 * dpi / 96;
                let size = [r.right - r.left, (self.height.load(Relaxed) as i32 * dpi / 96).min(area.bottom - area.top)];
                let [x, y] = corner.place([area.left, area.top, area.right, area.bottom], size, gap);
                let _ = SetWindowPos(h, None, x, y, size[0], size[1], SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }

    pub fn show(&self) {
        if self.window == 0 {
            return;
        }
        let h = self.handle();
        self.engine.visible.store(true, Relaxed);
        unsafe {
            // A tool window has no taskbar button. It must be set while the window is hidden.
            let style = GetWindowLongPtrW(h, GWL_EXSTYLE);
            let wanted = (style | WS_EX_TOOLWINDOW.0 as isize) & !(WS_EX_APPWINDOW.0 as isize);
            if style != wanted {
                let _ = ShowWindow(h, SW_HIDE);
                SetWindowLongPtrW(h, GWL_EXSTYLE, wanted);
            }
            self.arrange();
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetForegroundWindow(h);
        }
        self.engine.wake();
        self.engine.repaint();
    }

    // Not through egui: it does not know that the tray shows the window by itself, and would skip the call.
    pub fn hide(&self) {
        if self.window == 0 {
            return;
        }
        if self.engine.visible.swap(false, Relaxed) {
            *self.hidden_at.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
        }
        unsafe {
            let _ = ShowWindow(self.handle(), SW_HIDE);
        }
        // The search for new devices stops with the window.
        self.engine.repaint();
    }

    pub fn open_a_moment_ago(&self) -> bool {
        self.engine.visible.load(Relaxed) || self.hidden_at.lock().is_ok_and(|t| t.is_some_and(|t| t.elapsed() < Duration::from_millis(300)))
    }

    /// Is another program in front?
    pub fn left(&self) -> bool {
        self.window != 0 && unsafe { GetForegroundWindow() } != self.handle()
    }
}
