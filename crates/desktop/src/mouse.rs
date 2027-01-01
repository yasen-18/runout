//! Sees what the mouse does and can keep a press or a turn of the wheel from Windows.
//!
//! Explorer's windows lie over ours and get all clicks on the desktop, so this is the only way to
//! know of them. Windows waits for the answer before it moves the pointer. That is why watching has
//! a thread of its own, happens only while it is asked for, and must decide at once.

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    AccessibleObjectFromPoint, HWINEVENTHOOK, ROLE_SYSTEM_CHECKBUTTON, ROLE_SYSTEM_LINK,
    ROLE_SYSTEM_LISTITEM, ROLE_SYSTEM_PUSHBUTTON, ROLE_SYSTEM_TEXT, SetWinEventHook,
    UnhookWinEvent,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, EVENT_SYSTEM_DESKTOPSWITCH, GA_ROOT, GUI_INMENUMODE, GUI_POPUPMENUMODE,
    GUI_SYSTEMMENUMODE, GUITHREADINFO, GW_HWNDNEXT, GWL_EXSTYLE, GetAncestor, GetCursorPos,
    GetGUIThreadInfo, GetMessageW, GetSystemMetrics, GetWindow, GetWindowLongPtrW, HC_ACTION,
    HHOOK, IsWindowVisible, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    SM_SWAPBUTTON, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL, WINEVENT_OUTOFCONTEXT,
    WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WindowFromPoint,
};

use crate::coverage::stands_for_desktop;
use crate::geometry::Rect;
use crate::log::log;
use crate::tree::{PROGMAN, WORKER};
use crate::watch::facts;
use crate::win;

/// What the wheel reports for one notch.
const NOTCH: f32 = 120.0;
/// Starts or ends watching, by whether the number with it is 1 or 0.
const WM_WATCH: u32 = WM_APP;
/// Asks to be told once more where the pointer is.
const WM_AGAIN: u32 = WM_APP + 1;
/// For how long a window under the pointer is not judged again. Looking at all windows below it
/// takes too long for every movement.
const JUDGED_FOR: Duration = Duration::from_millis(250);
/// Marks a click of our own, which `feel` is not asked about.
const OURS: usize = 0x52_75_6E_6F;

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
    /// 0 once it has ended, as Windows may then give the number to another thread.
    thread_id: Arc<AtomicU32>,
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
            thread_id: Arc::new(AtomicU32::new(thread_id)),
            thread: Some(thread),
        })
    }

    /// Call it again now and then while watching, also with the same answer. That is cheap, and is
    /// how a hook is noticed that Windows has dropped.
    pub fn watch(&self, on: bool) {
        post(&self.thread_id, WM_WATCH, usize::from(on));
    }

    /// Reports the pointer where it is as if it had just moved there, if it is being watched. For
    /// when something else has changed. Works on any thread and does not wait.
    pub fn again(&self) -> impl Fn() + Send + 'static {
        let thread_id = self.thread_id.clone();
        move || post(&thread_id, WM_AGAIN, 0)
    }
}

fn post(thread_id: &AtomicU32, message: u32, number: usize) {
    let id = thread_id.load(Ordering::SeqCst);
    // SAFETY: carries a number only. No thread has the id 0.
    let _ = unsafe { PostThreadMessageW(id, message, WPARAM(number), LPARAM(0)) };
}

impl Drop for Mouse {
    fn drop(&mut self) {
        post(&self.thread_id, WM_QUIT, 0);
        self.thread_id.store(0, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

thread_local! {
    /// A hook's procedure gets no pointer of ours.
    static FEEL: RefCell<Option<Box<Feel>>> = const { RefCell::new(None) };
    /// How often Windows has called the procedure.
    static CALLS: Cell<u32> = const { Cell::new(0) };
    /// The window last judged by `is_laid_over_desktop`, when that was, and the outcome.
    static JUDGED: Cell<Option<(HWND, Instant, bool)>> = const { Cell::new(None) };
}

struct Hook {
    mouse: HHOOK,
    /// For the switch to the desktop of password prompts and the like. What happens there is not
    /// reported, not even that the button was let go.
    desktops: HWINEVENTHOOK,
    pulse: Pulse,
}

impl Hook {
    fn install() -> windows::core::Result<Self> {
        // SAFETY: the procedures live as long as the program, and run on this thread, which handles
        // messages for as long as the hooks exist.
        unsafe {
            let switch = EVENT_SYSTEM_DESKTOPSWITCH;
            let out = WINEVENT_OUTOFCONTEXT;
            Ok(Self {
                mouse: SetWindowsHookExW(WH_MOUSE_LL, Some(procedure), None, 0)?,
                desktops: SetWinEventHook(switch, switch, None, Some(desktop_switched), 0, 0, out),
                pulse: Pulse::default(),
            })
        }
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: made by this thread and removed once.
        unsafe {
            let _ = UnhookWindowsHookEx(self.mouse);
            let _ = UnhookWinEvent(self.desktops);
        }
        feel(GONE);
    }
}

const GONE: Event = Event {
    kind: Kind::Gone,
    x: 0,
    y: 0,
};

/// Windows drops a hook that answers too late, and does not tell.
#[derive(Default)]
struct Pulse {
    last: Option<(u32, (i32, i32))>,
    /// Whether the hook has ever been called.
    was_alive: bool,
    silent: u32,
}

impl Pulse {
    /// Whether the pointer has moved twice since the looks before without the hook being called.
    /// Once can be a program that puts the pointer somewhere.
    ///
    /// Windows does not call hooks either while a program with administrator rights is used. They
    /// look dropped then, and so would each new one, so one that was never called is left alone.
    fn has_stopped(&mut self, calls: u32, pointer: (i32, i32)) -> bool {
        let last = self.last.replace((calls, pointer));
        self.was_alive |= last.is_some_and(|(then, _)| then != calls);
        let is_silent = last.is_some_and(|(then, there)| then == calls && there != pointer);
        self.silent = if is_silent { self.silent + 1 } else { 0 };
        self.was_alive && self.silent >= 2
    }
}

fn pointer() -> Option<(i32, i32)> {
    let mut at = POINT::default();
    // SAFETY: a valid out-parameter. Fails while another desktop is shown.
    unsafe { GetCursorPos(&mut at) }.ok()?;
    Some((at.x, at.y))
}

fn install() -> Option<Hook> {
    Hook::install()
        .inspect_err(|error| log!("cannot watch the mouse: {error}"))
        .ok()
}

fn listen() {
    let mut hook: Option<Hook> = None;
    let mut message = MSG::default();
    // SAFETY: a valid out-parameter; 0 means WM_QUIT and -1 an error.
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        if !message.hwnd.is_invalid() {
            continue;
        }
        match (message.message, message.wParam.0 == 1, &mut hook) {
            (WM_WATCH, true, None) => {
                hook = install();
                look_again();
            }
            (WM_WATCH, true, Some(present)) => {
                let stopped = |at| present.pulse.has_stopped(CALLS.get(), at);
                if pointer().is_some_and(stopped) {
                    log!("Windows has dropped the mouse hook, making a new one");
                    drop(hook.take());
                    hook = install();
                }
                // What lies under a resting pointer changes too.
                look_again();
            }
            (WM_WATCH, false, Some(_)) => hook = None,
            (WM_AGAIN, _, Some(_)) => look_again(),
            _ => {}
        }
    }
}

fn look_again() {
    if let Some((x, y)) = pointer() {
        let kind = Kind::Move;
        feel(Event { kind, x, y });
    }
}

unsafe extern "system" fn desktop_switched(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    feel(GONE);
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
    CALLS.set(CALLS.get().wrapping_add(1));
    if code == HC_ACTION as i32 {
        // SAFETY: for this code `data` points at the structure during the call.
        let info = unsafe { &*(data.0 as *const MSLLHOOKSTRUCT) };
        let kind = match message.0 as u32 {
            _ if info.dwExtraInfo == OURS => None,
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

/// Gives Windows a click in place of one that was kept from it, unless the pointer is more than `most`
/// pixels away from there by now.
pub fn click(at: (i32, i32), most: i32) {
    let is_near = |(x, y): (i32, i32)| (x - at.0).abs().max((y - at.1).abs()) <= most;
    if !pointer().is_some_and(is_near) {
        return;
    }
    // Windows swaps the buttons of a left-handed mouse only after this.
    // SAFETY: no preconditions.
    let is_swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    let buttons = if is_swapped {
        [MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP]
    } else {
        [MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP]
    };
    let input = |flags: MOUSE_EVENT_FLAGS| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                dwExtraInfo: OURS,
                ..Default::default()
            },
        },
    };
    // SAFETY: complete structures of the size given.
    let sent = unsafe { SendInput(&buttons.map(input), size_of::<INPUT>() as i32) };
    if sent != 2 {
        log!("Windows did not take a click back");
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ground {
    /// No icon can be here.
    Bare,
    /// The icons are shown, so there may be one. `is_icon` tells.
    WithIcons,
}

/// What the desktop is like at this place. `None` if a real window lies over it, or if a menu is open and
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
    if menu {
        return None;
    }
    let class = win::class_name(root);
    if class != PROGMAN && class != WORKER {
        // It may show icons of its own.
        let known = JUDGED.get();
        let known =
            known.filter(|(window, when, _)| *window == root && when.elapsed() < JUDGED_FOR);
        let is_desktop = known.map_or_else(|| is_laid_over_desktop(root, x, y), |known| known.2);
        if known.is_none() {
            JUDGED.set(Some((root, Instant::now(), is_desktop)));
        }
        return is_desktop.then_some(Ground::WithIcons);
    }
    ground_of(&win::class_name(window))
}

/// By the class of the window of the desktop that is hit.
fn ground_of(class: &str) -> Option<Ground> {
    match class {
        // Windows hides this list while the user has icons switched off.
        "SysListView32" => Some(Ground::WithIcons),
        "SHELLDLL_DefView" | PROGMAN | WORKER => Some(Ground::Bare),
        // The name of an icon that is being changed, or something that another program put there.
        _ => None,
    }
}

fn is_laid_over_desktop(window: HWND, x: i32, y: i32) -> bool {
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `monitor` has its size filled in. A stale handle gives zero.
    let style = unsafe {
        let here = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(here, &mut monitor);
        GetWindowLongPtrW(window, GWL_EXSTYLE) as u32
    };
    // Nearly every window ends here.
    if !can_be_a_desktop(style) {
        return false;
    }
    let place = Rect::new(x, y, x + 1, y + 1);
    // SAFETY: plain queries; a stale handle ends the walk.
    let next = |window: &HWND| unsafe { GetWindow(*window, GW_HWNDNEXT) }.ok();
    let below = std::iter::successors(next(&window), next)
        // SAFETY: as above.
        .filter(|window| unsafe { IsWindowVisible(*window) }.as_bool())
        .map(facts)
        .filter(|facts| facts.frame.contains(&place));
    let always_on_top = style & WS_EX_TOPMOST.0 != 0;
    stands_for_desktop(
        &facts(window),
        always_on_top,
        monitor.rcMonitor.into(),
        below,
    )
}

/// Something that Windows lists among the open programs is no desktop, even if it is see-through and
/// fills the screen.
fn can_be_a_desktop(ex_style: u32) -> bool {
    let unlisted = WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
    ex_style & WS_EX_LAYERED.0 != 0 && ex_style & unlisted != 0
}

/// Whether the desktop has an icon at this place, or something else to click on, as a desktop of
/// another program may have. Asks Explorer or that program, which can take long, and needs COM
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
        Ok(role) => [
            ROLE_SYSTEM_LISTITEM,
            ROLE_SYSTEM_PUSHBUTTON,
            ROLE_SYSTEM_CHECKBUTTON,
            ROLE_SYSTEM_LINK,
            ROLE_SYSTEM_TEXT,
        ]
        .iter()
        .any(|known| *known as i32 == role),
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_dropped_hook_is_noticed() {
        let mut pulse = Pulse::default();
        assert!(!pulse.has_stopped(5, (0, 0)));
        // Resting, moving and being put somewhere by a program are all fine.
        assert!(!pulse.has_stopped(5, (0, 0)));
        assert!(!pulse.has_stopped(9, (4, 0)));
        assert!(!pulse.has_stopped(9, (100, 0)));
        assert!(!pulse.has_stopped(9, (100, 0)));
        assert!(!pulse.has_stopped(9, (101, 0)));
        assert!(pulse.has_stopped(9, (102, 0)));
    }

    #[test]
    fn a_hook_that_was_never_called_is_not_replaced() {
        let mut pulse = Pulse::default();
        for x in 0..9 {
            assert!(!pulse.has_stopped(5, (x, 0)));
        }
        assert!(!pulse.has_stopped(6, (9, 0)));
        assert!(!pulse.has_stopped(6, (10, 0)));
        assert!(pulse.has_stopped(6, (11, 0)));
    }

    #[test]
    fn open_programs_are_no_desktop() {
        let (layered, tool) = (WS_EX_LAYERED.0, WS_EX_TOOLWINDOW.0);
        assert!(can_be_a_desktop(layered | tool));
        assert!(can_be_a_desktop(layered | WS_EX_NOACTIVATE.0));
        assert!(!can_be_a_desktop(layered));
        assert!(!can_be_a_desktop(tool));
    }

    #[test]
    fn only_the_desktop_itself_is_ground() {
        assert_eq!(ground_of("SysListView32"), Some(Ground::WithIcons));
        for class in ["SHELLDLL_DefView", "Progman", "WorkerW"] {
            assert_eq!(ground_of(class), Some(Ground::Bare));
        }
        for class in ["Edit", "SomeWidget", ""] {
            assert_eq!(ground_of(class), None);
        }
    }

    #[test]
    fn asking_about_the_desktop_is_quick() {
        let begun = Instant::now();
        for i in 0..200 {
            let _ = desktop_at(i * 7, i * 5);
        }
        let each = begun.elapsed() / 200;
        println!("{each:?} each");
        assert!(each < Duration::from_millis(1), "{each:?}");
    }
}
