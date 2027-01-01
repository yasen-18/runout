//! Sees what the mouse does and can keep a press or a turn of the wheel from Windows.
//!
//! Explorer's windows lie over ours and get all clicks on the desktop, so this is the only way to
//! know of them. Windows waits for the answer before it moves the pointer. That is why watching has
//! a thread of its own, happens only while it is asked for, and must decide at once.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::thread::JoinHandle;

use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{AccessibleObjectFromPoint, ROLE_SYSTEM_LISTITEM};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GA_ROOT, GUI_INMENUMODE, GUI_POPUPMENUMODE, GUI_SYSTEMMENUMODE, GUITHREADINFO,
    GetAncestor, GetGUIThreadInfo, GetMessageW, HC_ACTION, HHOOK, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE,
    PeekMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL, WM_APP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WindowFromPoint,
};

use crate::log::log;
use crate::tree::{PROGMAN, WORKER};
use crate::win;

/// What the wheel reports for one notch.
const NOTCH: f32 = 120.0;
/// Starts or ends watching, by whether the number with it is 1 or 0.
const WM_WATCH: u32 = WM_APP;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Move,
    /// The left button.
    Press,
    Release,
    /// In notches, positive away from the user.
    Wheel(f32),
    /// Nothing more will be seen for now, not even the end of a press.
    Gone,
}

/// The place is in pixels of the virtual screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    pub kind: Kind,
    pub x: i32,
    pub y: i32,
}

type Feel = dyn FnMut(Event) -> bool + Send;

pub struct Mouse {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Mouse {
    /// Does nothing until `watch` is called. `feel` says whether to keep an event from Windows,
    /// which makes no sense for movements. All of Windows waits for it.
    pub fn start(feel: impl FnMut(Event) -> bool + Send + 'static) -> std::io::Result<Self> {
        let (sender, ready) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("mouse".into())
            .spawn(move || {
                let mut message = MSG::default();
                // SAFETY: peeking makes this thread's queue; the other calls have no pointers.
                let thread_id = unsafe {
                    let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
                    GetCurrentThreadId()
                };
                FEEL.set(Some(Box::new(feel)));
                let _ = sender.send(thread_id);
                listen();
            })?;
        let thread_id = ready
            .recv()
            .map_err(|_| std::io::Error::other("the mouse thread ended"))?;
        Ok(Self {
            thread_id,
            thread: Some(thread),
        })
    }

    /// Cheap to call again with the same answer.
    pub fn watch(&self, on: bool) {
        self.post(WM_WATCH, usize::from(on));
    }

    fn post(&self, message: u32, number: usize) {
        // SAFETY: carries a number only. The thread runs until `drop`, so the id is still its own.
        let _ = unsafe { PostThreadMessageW(self.thread_id, message, WPARAM(number), LPARAM(0)) };
    }
}

impl Drop for Mouse {
    fn drop(&mut self) {
        self.post(WM_QUIT, 0);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

thread_local! {
    /// A hook's procedure gets no pointer of ours.
    static FEEL: RefCell<Option<Box<Feel>>> = const { RefCell::new(None) };
}

struct Hook(HHOOK);

impl Hook {
    fn install() -> windows::core::Result<Self> {
        // SAFETY: the procedure lives as long as the program, and runs on this thread, which handles
        // messages for as long as the hook exists.
        unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(procedure), None, 0) }.map(Self)
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: made by this thread and removed once.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
        feel(Event {
            kind: Kind::Gone,
            x: 0,
            y: 0,
        });
    }
}

fn listen() {
    let mut hook = None;
    let mut message = MSG::default();
    // SAFETY: a valid out-parameter; 0 means WM_QUIT and -1 an error.
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        if message.message != WM_WATCH || !message.hwnd.is_invalid() {
            continue;
        }
        match (message.wParam.0 == 1, &hook) {
            (true, None) => match Hook::install() {
                Ok(new) => hook = Some(new),
                Err(error) => log!("cannot watch the mouse: {error}"),
            },
            (false, Some(_)) => hook = None,
            _ => {}
        }
    }
}

fn feel(event: Event) -> bool {
    FEEL.with(|feel| {
        // Windows may call again from inside a call that waits for messages.
        let Ok(mut feel) = feel.try_borrow_mut() else {
            return false;
        };
        let Some(feel) = feel.as_mut() else {
            return false;
        };
        // A panic must not end the program in the middle of Windows' call.
        catch_unwind(AssertUnwindSafe(|| feel(event))).unwrap_or(false)
    })
}

unsafe extern "system" fn procedure(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for this code `data` points at the structure during the call.
        let info = unsafe { &*(data.0 as *const MSLLHOOKSTRUCT) };
        let kind = match message.0 as u32 {
            WM_MOUSEMOVE => Some(Kind::Move),
            WM_LBUTTONDOWN => Some(Kind::Press),
            WM_LBUTTONUP => Some(Kind::Release),
            // The upper half is a signed number.
            WM_MOUSEWHEEL => Some(Kind::Wheel(
                f32::from((info.mouseData >> 16) as i16) / NOTCH,
            )),
            _ => None,
        };
        let (x, y) = (info.pt.x, info.pt.y);
        if kind.is_some_and(|kind| feel(Event { kind, x, y })) {
            return LRESULT(1);
        }
    }
    // SAFETY: passes the original arguments on.
    unsafe { CallNextHookEx(None, code, message, data) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ground {
    /// No icon can be here.
    Bare,
    /// The icons are shown, so there may be one. `is_icon` tells.
    WithIcons,
}

/// What the desktop is like at this place. `None` if a window lies over it, or if a menu is open and
/// a click would only close that. Asks nobody, so it is quick.
pub fn desktop_at(x: i32, y: i32) -> Option<Ground> {
    let mut input = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `input` has its size filled in. Handles that are gone give no class.
    let (window, root, menu) = unsafe {
        let window = WindowFromPoint(POINT { x, y });
        let asked = GetGUIThreadInfo(0, &mut input).is_ok();
        let menus = GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE;
        let menu = asked && (input.flags & menus).0 != 0;
        (window, GetAncestor(window, GA_ROOT), menu)
    };
    let root = win::class_name(root);
    if menu || (root != PROGMAN && root != WORKER) {
        return None;
    }
    // Windows hides this list while the user has icons switched off.
    Some(if win::class_name(window) == "SysListView32" {
        Ground::WithIcons
    } else {
        Ground::Bare
    })
}

/// Whether the desktop has an icon at this place. Asks Explorer, which can take long, and needs COM
/// on the calling thread. Without an answer it says yes, as opening an icon matters more.
pub fn is_icon(x: i32, y: i32) -> bool {
    let (mut object, mut child) = (None, VARIANT::default());
    // SAFETY: valid out-parameters; the object is used only on this thread.
    let role = unsafe {
        AccessibleObjectFromPoint(POINT { x, y }, &mut object, &mut child)
            .and_then(|()| object.ok_or_else(windows::core::Error::empty))
            .and_then(|object| object.get_accRole(&child))
    };
    match role.and_then(|role| i32::try_from(&role)) {
        Ok(role) => role == ROLE_SYSTEM_LISTITEM as i32,
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn it_ends_when_dropped_and_says_when_it_stops_looking() {
        let (sender, seen) = mpsc::channel();
        let mouse = Mouse::start(move |event| {
            let _ = sender.send(event.kind);
            false
        })
        .expect("started");
        mouse.watch(false);
        mouse.watch(true);
        mouse.watch(true);
        mouse.watch(false);
        let wait = Duration::from_secs(5);
        // Whoever uses the PC may move the mouse meanwhile.
        let gone = || loop {
            if seen.recv_timeout(wait).expect("an end") == Kind::Gone {
                break;
            }
        };
        gone();
        mouse.watch(true);
        let begun = Instant::now();
        drop(mouse);
        assert!(begun.elapsed() < Duration::from_secs(1));
        gone();
    }

    #[test]
    fn asking_about_the_desktop_is_quick() {
        let begun = Instant::now();
        for i in 0..200 {
            let _ = desktop_at(i * 7, i * 5);
        }
        let each = begun.elapsed() / 200;
        assert!(each < Duration::from_millis(1), "{each:?}");
    }
}
