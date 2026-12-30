//! Window changes and open menus, reported by Windows instead of being polled for.

use std::cell::{Cell, RefCell};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY, EVENT_OBJECT_LOCATIONCHANGE,
    EVENT_OBJECT_REORDER, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MENUPOPUPEND, EVENT_SYSTEM_MENUPOPUPSTART, EVENT_SYSTEM_MINIMIZEEND,
    EVENT_SYSTEM_MINIMIZESTART, GA_ROOT, GetAncestor, GetDesktopWindow, IsWindowVisible,
    OBJID_WINDOW, WINEVENT_OUTOFCONTEXT,
};
use windows::core::{Error, Result};

const RANGES: [(u32, u32); 6] = [
    (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
    (EVENT_SYSTEM_MENUPOPUPSTART, EVENT_SYSTEM_MENUPOPUPEND),
    (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
    // Destroy, show, hide and reorder have neighbouring numbers.
    (EVENT_OBJECT_DESTROY, EVENT_OBJECT_REORDER),
    (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
    (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
];

// The hook takes no user pointer. Out-of-context events arrive on the thread that installed it, so
// thread-local state is enough.
thread_local! {
    static CHANGED: Cell<bool> = const { Cell::new(false) };
    // Several at once while a submenu is open.
    static MENUS: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
    static RECEIVED: Cell<u64> = const { Cell::new(0) };
}

/// Installed hooks. They work only while this thread handles messages, and are removed on drop.
pub struct WindowEvents {
    hooks: Vec<HWINEVENTHOOK>,
}

impl WindowEvents {
    pub fn install() -> Result<Self> {
        let mut events = Self {
            hooks: Vec::with_capacity(RANGES.len()),
        };
        for (first, last) in RANGES {
            // SAFETY: `on_event` has the required signature and lives as long as the program.
            let hook = unsafe {
                SetWinEventHook(
                    first,
                    last,
                    None,
                    Some(on_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            if hook.is_invalid() {
                return Err(Error::from_thread());
            }
            events.hooks.push(hook);
        }
        Ok(events)
    }

    /// True once after any number of window changes.
    pub fn take_changed(&self) -> bool {
        CHANGED.replace(false)
    }

    pub fn menu_is_open(&self) -> bool {
        MENUS.with_borrow_mut(|menus| {
            // An end event can go missing if the menu's owner dies, which must not stop the snow for good.
            // SAFETY: any handle value is allowed, including one that no longer exists.
            menus.retain(|menu| unsafe { IsWindowVisible(*menu) }.as_bool());
            !menus.is_empty()
        })
    }

    pub fn received(&self) -> u64 {
        RECEIVED.get()
    }
}

impl Drop for WindowEvents {
    fn drop(&mut self) {
        for hook in self.hooks.drain(..) {
            // SAFETY: the hook came from SetWinEventHook on this thread and is removed once.
            let _ = unsafe { UnhookWinEvent(hook) };
        }
    }
}

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    RECEIVED.set(RECEIVED.get() + 1);
    match event {
        EVENT_SYSTEM_MENUPOPUPSTART => MENUS.with_borrow_mut(|menus| menus.push(window)),
        EVENT_SYSTEM_MENUPOPUPEND => {
            MENUS.with_borrow_mut(|menus| menus.retain(|menu| *menu != window))
        }
        _ => {}
    }
    if concerns_top_level_window(event, window, object, child) {
        CHANGED.set(true);
    }
}

fn concerns_top_level_window(event: u32, window: HWND, object: i32, child: i32) -> bool {
    if window.is_invalid() {
        // Mostly the mouse pointer, which reports every movement.
        return false;
    }
    if event == EVENT_OBJECT_REORDER {
        // SAFETY: takes no arguments and cannot fail.
        return window == unsafe { GetDesktopWindow() };
    }
    if object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return false;
    }
    // A destroyed window no longer has an ancestor to compare with.
    // SAFETY: any handle value is allowed, including one that no longer exists.
    event == EVENT_OBJECT_DESTROY || window == unsafe { GetAncestor(window, GA_ROOT) }
}
