//! Small safe wrappers over Win32 calls shared by the other modules.

use std::ffi::c_void;
use std::mem::size_of;

use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, RECT, WAIT_OBJECT_0};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClassNameW, GetWindowRect, MSG, MsgWaitForMultipleObjects, PM_REMOVE,
    PeekMessageW, QS_ALLINPUT,
};
use windows::core::BOOL;

use crate::geometry::Rect;

impl From<RECT> for Rect {
    fn from(r: RECT) -> Self {
        Rect::new(r.left, r.top, r.right, r.bottom)
    }
}

/// Must run before any window exists, or coordinates are silently scaled.
pub fn use_physical_pixels() -> windows::core::Result<()> {
    // SAFETY: takes a constant and touches only process-wide state.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
}

pub fn windows_build() -> u32 {
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a valid, correctly sized out-parameter.
    let status = unsafe { RtlGetVersion(&mut info) };
    if status.is_ok() {
        info.dwBuildNumber
    } else {
        0
    }
}

pub fn class_name(window: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: the slice carries its own length; a stale handle just returns 0.
    let length = unsafe { GetClassNameW(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

pub fn window_rect(window: HWND) -> Rect {
    let mut rect = RECT::default();
    // SAFETY: `rect` is a valid out-parameter; a stale handle returns an error.
    match unsafe { GetWindowRect(window, &mut rect) } {
        Ok(()) => rect.into(),
        Err(_) => Rect::default(),
    }
}

/// Screen rectangles of all active monitors.
pub fn monitors() -> Vec<Rect> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        out: LPARAM,
    ) -> BOOL {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `info` is sized correctly, and `out` is the Vec passed below, which outlives
        // the enumeration.
        unsafe {
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                (*(out.0 as *mut Vec<Rect>)).push(info.rcMonitor.into());
            }
        }
        true.into()
    }

    let mut found: Vec<Rect> = Vec::new();
    let out = LPARAM(&mut found as *mut Vec<Rect> as *mut c_void as isize);
    // SAFETY: the callback runs only during this call, while `found` is alive.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(collect), out) };
    found
}

/// Handles every message already queued for this thread, without waiting.
pub fn drain_messages() {
    let mut message = MSG::default();
    // SAFETY: `message` is a valid out-parameter and is only dispatched after being filled.
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&message);
        }
    }
}

/// Waits up to `milliseconds` for a message or for `handle`, then handles queued messages.
/// Returns true once `handle` is signalled.
pub fn pump(handle: Option<HANDLE>, milliseconds: u32) -> bool {
    let handles: Vec<HANDLE> = handle.into_iter().collect();
    // SAFETY: the caller keeps `handle` open for the duration of the call.
    let result =
        unsafe { MsgWaitForMultipleObjects(Some(&handles), false, milliseconds, QS_ALLINPUT) };
    drain_messages();
    !handles.is_empty() && result == WAIT_OBJECT_0
}
