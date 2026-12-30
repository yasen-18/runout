//! Notices when Explorer adds, removes or reorders the windows around ours.
//!
//! Explorer can create its opaque wallpaper window long after we attached, and nothing else
//! tells us. The hook covers only the thread that owns the parent window, so it is quiet.

use std::cell::Cell;
use std::marker::PhantomData;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_CREATE, EVENT_OBJECT_REORDER, GA_PARENT, GetAncestor,
    GetWindowThreadProcessId, OBJID_WINDOW, WINEVENT_OUTOFCONTEXT,
};

use crate::explore;
use crate::host::ListenerHandle;
use crate::tree::WindowId;

thread_local! {
    /// The watched parent and who to tell. WinEvent callbacks carry no user data.
    static WATCHED: Cell<Option<(isize, ListenerHandle)>> = const { Cell::new(None) };
}

/// Lives on the UI thread, one at a time.
pub struct OrderWatch {
    hook: HWINEVENTHOOK,
    _ui_thread_only: PhantomData<*const ()>,
}

impl OrderWatch {
    pub fn start(parent: WindowId, listener: ListenerHandle) -> windows::core::Result<Self> {
        let mut process = 0;
        // SAFETY: `process` is a valid out-parameter; a stale handle gives thread 0.
        let thread = unsafe { GetWindowThreadProcessId(explore::hwnd(parent), Some(&mut process)) };
        if thread == 0 {
            // Zero would mean every thread on the desktop.
            return Err(windows::core::Error::from_thread());
        }
        // SAFETY: an out-of-context hook runs `on_event` on this thread while it pumps
        // messages; `Drop` removes it on this same thread.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_CREATE,
                EVENT_OBJECT_REORDER,
                None,
                Some(on_event),
                process,
                thread,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.is_invalid() {
            return Err(windows::core::Error::from_thread());
        }
        WATCHED.set(Some((parent.0, listener)));
        Ok(Self {
            hook,
            _ui_thread_only: PhantomData,
        })
    }
}

impl Drop for OrderWatch {
    fn drop(&mut self) {
        WATCHED.set(None);
        // SAFETY: installed by this thread and removed once.
        let _ = unsafe { UnhookWinEvent(self.hook) };
    }
}

unsafe extern "system" fn on_event(
    _: HWINEVENTHOOK,
    _: u32,
    window: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return;
    }
    let Some((parent, listener)) = WATCHED.get() else {
        return;
    };
    // SAFETY: a plain query; it returns null for a window that is already gone.
    let above = unsafe { GetAncestor(window, GA_PARENT) };
    if window.0 as isize == parent || above.0 as isize == parent {
        listener.order_changed();
    }
}
