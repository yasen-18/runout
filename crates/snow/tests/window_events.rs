//! Real window events, using only invisible windows this test creates.

use runout_snow::events::WindowEvents;
use runout_snow::layer::handle_messages;
use runout_snow::overlay::{OwnedWindow, module};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::UI::Accessibility::NotifyWinEvent;
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, CreateWindowExW, EVENT_SYSTEM_MENUPOPUPEND, EVENT_SYSTEM_MENUPOPUPSTART,
    LWA_ALPHA, OBJID_CLIENT, SW_HIDE, SW_SHOWNOACTIVATE, SetLayeredWindowAttributes, ShowWindow,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

/// Shown as far as Windows is concerned, but fully transparent and click-through.
fn invisible_window() -> OwnedWindow {
    // SAFETY: uses a system class and static strings, and the window belongs to this thread.
    unsafe {
        let window = OwnedWindow::new(
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("Runout event test"),
                WS_POPUP,
                0,
                0,
                16,
                16,
                None,
                None,
                Some(module().unwrap()),
                None,
            )
            .unwrap(),
        );
        SetLayeredWindowAttributes(window.handle(), COLORREF(0), 0, LWA_ALPHA).unwrap();
        let _ = ShowWindow(window.handle(), SW_SHOWNOACTIVATE);
        window
    }
}

fn announce(event: u32, window: HWND) {
    // SAFETY: only announces an event for a window this test owns.
    unsafe { NotifyWinEvent(event, window, OBJID_CLIENT.0, CHILDID_SELF as i32) };
}

fn becomes_true(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        handle_messages();
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

#[test]
fn changes_and_menus_are_noticed() {
    let events = WindowEvents::install().unwrap();
    let menu = invisible_window();
    let submenu = invisible_window();
    assert!(becomes_true(|| events.take_changed()), "showing a window");

    assert!(!events.menu_is_open());
    announce(EVENT_SYSTEM_MENUPOPUPSTART, menu.handle());
    assert!(becomes_true(|| events.menu_is_open()));
    announce(EVENT_SYSTEM_MENUPOPUPSTART, submenu.handle());
    announce(EVENT_SYSTEM_MENUPOPUPEND, submenu.handle());
    let seen = events.received();
    assert!(becomes_true(|| events.received() >= seen + 2));
    assert!(events.menu_is_open(), "the parent menu is still open");
    announce(EVENT_SYSTEM_MENUPOPUPEND, menu.handle());
    assert!(becomes_true(|| !events.menu_is_open()));

    // A menu that vanishes without an end event must not pause the snow for good.
    announce(EVENT_SYSTEM_MENUPOPUPSTART, menu.handle());
    assert!(becomes_true(|| events.menu_is_open()));
    // SAFETY: the window belongs to this thread.
    let _ = unsafe { ShowWindow(menu.handle(), SW_HIDE) };
    assert!(!events.menu_is_open());
}
