//! Reads Explorer's desktop windows into the plain description used by `tree`.

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GW_CHILD, GW_HWNDNEXT, GWL_EXSTYLE, GWL_STYLE, GetTopWindow, GetWindow,
    GetWindowLongPtrW, IsWindowVisible, SMTO_ABORTIFHUNG, SendMessageTimeoutW,
};
use windows::core::w;

use crate::tree::{Desktop, Node, PROGMAN, WORKER, WindowId};
use crate::win;

/// Undocumented request that makes Explorer put the wallpaper in its own `WorkerW`.
const SPAWN_WORKER: u32 = 0x052C;

/// Explorer's windows can change while we walk them, so a walk must not be able to loop forever.
const MAX_SIBLINGS: usize = 4096;

pub fn hwnd(id: WindowId) -> HWND {
    HWND(id.0 as *mut _)
}

pub fn id(window: HWND) -> WindowId {
    WindowId(window.0 as isize)
}

pub fn read_desktop() -> Desktop {
    // SAFETY: no arguments to get wrong; `None` asks for the top of the desktop's children.
    let first = unsafe { GetTopWindow(None) }.ok();
    let windows = siblings_from(first)
        .into_iter()
        .filter_map(|window| {
            let class = win::class_name(window);
            (class == PROGMAN || class == WORKER).then(|| read_node(window, class))
        })
        .collect();
    Desktop {
        build: win::windows_build(),
        windows,
    }
}

/// Direct children of a window with their classes, topmost first.
pub fn children(parent: WindowId) -> Vec<(WindowId, String)> {
    // SAFETY: a stale handle returns an error.
    let first = unsafe { GetWindow(hwnd(parent), GW_CHILD) }.ok();
    siblings_from(first)
        .into_iter()
        .map(|child| (id(child), win::class_name(child)))
        .collect()
}

fn siblings_from(first: Option<HWND>) -> Vec<HWND> {
    std::iter::successors(first, |window| {
        // SAFETY: a handle that has since been destroyed returns an error, ending the walk.
        unsafe { GetWindow(*window, GW_HWNDNEXT) }.ok()
    })
    .take(MAX_SIBLINGS)
    .collect()
}

fn read_node(window: HWND, class: String) -> Node {
    // SAFETY: plain queries; a stale handle yields zero or an error.
    let (style, ex_style, visible, first_child) = unsafe {
        (
            GetWindowLongPtrW(window, GWL_STYLE) as u32,
            GetWindowLongPtrW(window, GWL_EXSTYLE) as u32,
            IsWindowVisible(window).as_bool(),
            GetWindow(window, GW_CHILD).ok(),
        )
    };
    Node {
        id: id(window),
        class,
        style,
        ex_style,
        visible,
        rect: win::window_rect(window),
        children: siblings_from(first_child)
            .into_iter()
            .map(|child| read_node(child, win::class_name(child)))
            .collect(),
    }
}

/// Asks Explorer for the separate wallpaper layer. Harmless if it already exists.
pub fn request_worker() -> windows::core::Result<()> {
    // SAFETY: the timeout and abort-if-hung flag keep a stuck Explorer from blocking us, and
    // the message carries no pointers.
    unsafe {
        let progman = FindWindowW(w!("Progman"), None)?;
        let sent = SendMessageTimeoutW(
            progman,
            SPAWN_WORKER,
            WPARAM(0xD),
            LPARAM(1),
            SMTO_ABORTIFHUNG,
            1000,
            None,
        );
        if sent.0 == 0 {
            return Err(windows::core::Error::from_thread());
        }
    }
    Ok(())
}
