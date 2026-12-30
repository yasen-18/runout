//! Reads the visible top-level windows of the desktop. Read-only, and run only after a window event.

use crate::geometry::Rect;
use crate::layout::WindowInfo;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetForegroundWindow,
    GetLayeredWindowAttributes, GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindowVisible,
    IsZoomed, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, WS_CAPTION, WS_EX_LAYERED,
    WS_EX_TRANSPARENT, WS_THICKFRAME,
};
use windows::core::{BOOL, Result};

/// Narrower windows are widgets rather than something snow would lie on.
const NARROWEST_LEDGE: i32 = 40;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    pub rect: Rect,
    /// 1.0 at 96 DPI.
    pub scale: f32,
}

pub fn primary_monitor() -> Result<Monitor> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut dpi_x, mut dpi_y) = (96, 96);
    // SAFETY: the out pointers are live locals and `cbSize` is set as required.
    unsafe {
        let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        GetMonitorInfoW(monitor, &mut info).ok()?;
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y)?;
    }
    Ok(Monitor {
        rect: to_rect(&info.rcMonitor),
        scale: dpi_x as f32 / 96.0,
    })
}

/// Buffers kept between scans.
#[derive(Default)]
pub struct Scanner {
    handles: Vec<HWND>,
    /// Front to back.
    pub windows: Vec<WindowInfo>,
    /// The active window fills the whole monitor without being an ordinary maximised one, which does the same
    /// when the taskbar hides itself.
    pub full_screen: bool,
}

impl Scanner {
    /// `skip` is the overlay itself.
    pub fn scan(&mut self, monitor: &Monitor, skip: HWND) -> Result<()> {
        self.handles.clear();
        self.windows.clear();
        self.full_screen = false;
        let list = LPARAM(&raw mut self.handles as isize);
        // SAFETY: the callback receives `list` only during this call, while `handles` is borrowed here.
        unsafe { EnumWindows(Some(collect), list) }?;

        // SAFETY: takes no arguments and cannot fail.
        let active = unsafe { GetForegroundWindow() };
        for &handle in &self.handles {
            if handle == skip {
                continue;
            }
            let Some(info) = inspect(handle, monitor.scale) else {
                continue;
            };
            if info.rect.intersect(&monitor.rect).is_empty() {
                continue;
            }
            if handle == active && info.rect.encloses(&monitor.rect) {
                self.full_screen = !is_maximised(handle);
            }
            self.windows.push(info);
        }
        Ok(())
    }
}

unsafe extern "system" fn collect(window: HWND, list: LPARAM) -> BOOL {
    // SAFETY: `scan` passes a pointer to its own vector, which nothing else uses during the call.
    let handles = unsafe { &mut *(list.0 as *mut Vec<HWND>) };
    handles.push(window);
    true.into()
}

/// Cheapest checks first, since most top-level windows are invisible helpers.
fn inspect(window: HWND, scale: f32) -> Option<WindowInfo> {
    // SAFETY: these only read, and accept a window that has just been closed.
    let (visible, minimised, style, ex_style) = unsafe {
        (
            IsWindowVisible(window).as_bool(),
            IsIconic(window).as_bool(),
            GetWindowLongPtrW(window, GWL_STYLE) as u32,
            GetWindowLongPtrW(window, GWL_EXSTYLE) as u32,
        )
    };
    if !visible || minimised || is_click_through(ex_style) || is_cloaked(window) {
        return None;
    }
    if ex_style & WS_EX_LAYERED.0 != 0 && is_fully_transparent(window) {
        return None;
    }
    let rect = frame(window).filter(|rect| !rect.is_empty())?;
    let kind = window_kind(&class_name(window), style);
    if kind == Kind::Desktop {
        return None;
    }
    let rounded = kind == Kind::Framed && !is_maximised(window);
    Some(WindowInfo {
        id: window.0 as isize,
        rect,
        holds_snow: kind != Kind::Popup && rect.width() >= NARROWEST_LEDGE,
        corner: if rounded { (6.0 * scale) as i32 } else { 0 },
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Desktop,
    Taskbar,
    Framed,
    Popup,
}

fn window_kind(class: &str, style: u32) -> Kind {
    let has = |flag: u32| style & flag == flag;
    match class {
        "Progman" | "WorkerW" => Kind::Desktop,
        "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" => Kind::Taskbar,
        _ if has(WS_CAPTION.0) || has(WS_THICKFRAME.0) => Kind::Framed,
        _ => Kind::Popup,
    }
}

fn is_click_through(ex_style: u32) -> bool {
    let both = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
    ex_style & both == both
}

fn is_maximised(window: HWND) -> bool {
    // SAFETY: only reads, and accepts a window that has just been closed.
    unsafe { IsZoomed(window) }.as_bool()
}

fn is_cloaked(window: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: the pointer and size describe a live local of the documented type.
    let read = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    };
    read.is_ok() && cloaked != 0
}

fn is_fully_transparent(window: HWND) -> bool {
    let mut alpha = 255u8;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    // SAFETY: the out pointers are live locals.
    let read =
        unsafe { GetLayeredWindowAttributes(window, None, Some(&mut alpha), Some(&mut flags)) };
    read.is_ok() && flags.contains(LWA_ALPHA) && alpha == 0
}

/// The visible frame, without the invisible resize border.
fn frame(window: HWND) -> Option<Rect> {
    let mut rect = RECT::default();
    // SAFETY: the pointer and size describe a live local of the documented type.
    let extended = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        )
    };
    if extended.is_err() {
        // SAFETY: the out pointer is a live local.
        unsafe { GetWindowRect(window, &mut rect) }.ok()?;
    }
    Some(to_rect(&rect))
}

fn class_name(window: HWND) -> String {
    let mut buffer = [0u16; 64];
    // SAFETY: the buffer is a live local and its length travels with the slice.
    let length = unsafe { GetClassNameW(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

fn to_rect(rect: &RECT) -> Rect {
    Rect::new(rect.left, rect.top, rect.right, rect.bottom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{WS_OVERLAPPEDWINDOW, WS_POPUP};

    #[test]
    fn window_kinds_come_from_class_and_frame() {
        assert_eq!(window_kind("Progman", 0), Kind::Desktop);
        assert_eq!(window_kind("Shell_TrayWnd", WS_POPUP.0), Kind::Taskbar);
        assert_eq!(window_kind("Editor", WS_OVERLAPPEDWINDOW.0), Kind::Framed);
        assert_eq!(window_kind("#32768", WS_POPUP.0), Kind::Popup);
    }

    #[test]
    fn click_through_needs_both_styles() {
        assert!(is_click_through(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0));
        assert!(!is_click_through(WS_EX_LAYERED.0));
        assert!(!is_click_through(WS_EX_TRANSPARENT.0));
    }

    #[test]
    fn a_real_scan_finds_the_monitor_and_skips_the_desktop() {
        let monitor = primary_monitor().unwrap();
        assert!(monitor.rect.width() > 0 && monitor.scale >= 1.0);
        let mut scanner = Scanner::default();
        scanner.scan(&monitor, HWND::default()).unwrap();
        for window in &scanner.windows {
            assert!(!window.rect.is_empty());
        }
    }
}
