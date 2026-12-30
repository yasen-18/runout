//! Watches other programs' windows and reports which monitors are fully covered.
//!
//! Runs on its own thread, because window events arrive as messages and must not slow down the
//! thread that shares input handling with Explorer.

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWINDOWATTRIBUTE, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{GetWindowRgnBox, RGN_ERROR};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, DispatchMessageW, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_HIDE,
    EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED,
    EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, EnumWindows,
    GA_ROOT, GWL_EXSTYLE, GetAncestor, GetLayeredWindowAttributes, GetMessageW, GetWindowLongPtrW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, KillTimer,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, LWA_COLORKEY, MSG, OBJID_WINDOW, PM_NOREMOVE,
    PeekMessageW, PostThreadMessageW, SetTimer, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    WM_QUIT, WM_TIMER, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};
use windows::core::BOOL;

use crate::coverage::{WindowFacts, is_covered};
use crate::geometry::Rect;
use crate::render::Error;
use crate::tree::{PROGMAN, WORKER};
use crate::win;

/// Dragging a window raises hundreds of events a second; one check per interval is plenty.
const COALESCE_MS: u32 = 100;

/// The kinds of event that can change what covers the desktop. Each range costs one hook, so
/// unrelated events between them are never delivered.
const EVENT_RANGES: [(u32, u32); 5] = [
    (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
    (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
    (EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE),
    (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
    (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
];

#[derive(Default)]
pub struct Counters {
    pub events: AtomicU64,
    pub checks: AtomicU64,
    pub check_nanos: AtomicU64,
}

pub struct Watcher {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    pub counters: Arc<Counters>,
}

impl Watcher {
    /// Calls `on_change` with one flag per monitor, once at the start and then on every change.
    /// `only_process` limits the check to one process's windows; the self-test uses it.
    pub fn start(
        monitors: Vec<Rect>,
        only_process: Option<u32>,
        on_change: impl FnMut(&[bool]) + Send + 'static,
    ) -> Result<Self, Error> {
        let counters = Arc::new(Counters::default());
        let thread_counters = counters.clone();
        let (ready, started) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("coverage".into())
            .spawn(move || watch(&monitors, only_process, on_change, &thread_counters, &ready))?;
        let thread_id = started.recv_timeout(Duration::from_secs(5))??;
        Ok(Self {
            thread_id,
            thread: Some(thread),
            counters,
        })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // SAFETY: posts a message without pointers; the thread made its queue before reporting
        // ready, so the message cannot be lost.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            eprintln!("coverage thread panicked");
        }
    }
}

thread_local! {
    /// The pending re-check timer of this thread, or 0. WinEvent callbacks carry no user data.
    static TIMER: Cell<usize> = const { Cell::new(0) };
    static EVENTS: Cell<u64> = const { Cell::new(0) };
}

struct Hooks(Vec<HWINEVENTHOOK>);

impl Hooks {
    fn install() -> windows::core::Result<Self> {
        let mut hooks = Self(Vec::new());
        for (first, last) in EVENT_RANGES {
            // SAFETY: an out-of-context hook runs `on_event` on this thread while it pumps
            // messages; `Drop` removes it on this same thread.
            let hook = unsafe {
                SetWinEventHook(
                    first,
                    last,
                    None,
                    Some(on_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if hook.is_invalid() {
                return Err(windows::core::Error::from_thread());
            }
            hooks.0.push(hook);
        }
        Ok(hooks)
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        for hook in &self.0 {
            // SAFETY: each hook was installed by this thread and is removed once.
            let _ = unsafe { UnhookWinEvent(*hook) };
        }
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
    // Mouse pointer and caret movement also arrive here, as other object ids.
    if object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return;
    }
    // SAFETY: a plain query; it returns null for a window that is already gone.
    let root = unsafe { GetAncestor(window, GA_ROOT) };
    if !root.is_invalid() && root != window {
        return;
    }
    EVENTS.set(EVENTS.get() + 1);
    // Not restarting a running timer guarantees a check even during a constant stream of events.
    if TIMER.get() == 0 {
        // SAFETY: a timer without a window or callback just posts WM_TIMER to this thread.
        TIMER.set(unsafe { SetTimer(None, 0, COALESCE_MS, None) });
    }
}

fn watch(
    monitors: &[Rect],
    only_process: Option<u32>,
    mut on_change: impl FnMut(&[bool]),
    counters: &Counters,
    ready: &mpsc::Sender<Result<u32, Error>>,
) {
    let mut message = MSG::default();
    // SAFETY: peeking creates this thread's message queue; `message` is a valid out-parameter.
    let _ = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE) };
    let _hooks = match Hooks::install() {
        Ok(hooks) => hooks,
        Err(error) => {
            let _ = ready.send(Err(error.into()));
            return;
        }
    };
    // SAFETY: no arguments.
    let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));

    let check = || {
        let start = std::time::Instant::now();
        let windows = read_windows(only_process);
        let covered: Vec<bool> = monitors
            .iter()
            .map(|monitor| is_covered(*monitor, &windows))
            .collect();
        counters
            .check_nanos
            .fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
        counters.checks.fetch_add(1, Ordering::Relaxed);
        covered
    };

    let mut last = check();
    on_change(&last);
    // SAFETY: `message` is a valid out-parameter; 0 means WM_QUIT and -1 an error.
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        if message.message == WM_TIMER && message.hwnd.is_invalid() {
            let timer = TIMER.replace(0);
            // SAFETY: stops the timer this thread started.
            let _ = unsafe { KillTimer(None, timer) };
            counters.events.store(EVENTS.get(), Ordering::Relaxed);
            let now = check();
            if now != last {
                on_change(&now);
                last = now;
            }
        } else {
            // SAFETY: `message` was filled in by GetMessageW.
            unsafe { DispatchMessageW(&message) };
        }
    }
}

fn read_windows(only_process: Option<u32>) -> Vec<WindowFacts> {
    unsafe extern "system" fn collect(window: HWND, out: LPARAM) -> BOOL {
        // SAFETY: `out` is the Vec passed below, which outlives the enumeration.
        unsafe { (*(out.0 as *mut Vec<HWND>)).push(window) };
        true.into()
    }
    let mut handles: Vec<HWND> = Vec::with_capacity(512);
    let out = LPARAM(&mut handles as *mut Vec<HWND> as *mut c_void as isize);
    // SAFETY: the callback runs only during this call, while `handles` is alive.
    let _ = unsafe { EnumWindows(Some(collect), out) };

    handles
        .into_iter()
        // Most top-level windows are hidden; skipping them early keeps the check cheap.
        // SAFETY: a plain query on a possibly stale handle.
        .filter(|window| unsafe { IsWindowVisible(*window) }.as_bool())
        .filter(|window| only_process.is_none_or(|wanted| process_of(*window) == wanted))
        .map(facts)
        .collect()
}

fn process_of(window: HWND) -> u32 {
    let mut process = 0;
    // SAFETY: `process` is a valid out-parameter; it stays 0 for a stale handle.
    unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
    process
}

fn facts(window: HWND) -> WindowFacts {
    // SAFETY: plain queries; stale handles give zero.
    let (ex_style, minimised, own_process) = unsafe {
        (
            GetWindowLongPtrW(window, GWL_EXSTYLE) as u32,
            IsIconic(window).as_bool(),
            GetCurrentProcessId(),
        )
    };
    let class = win::class_name(window);
    WindowFacts {
        visible: true,
        minimised,
        cloaked: dwm_attribute::<u32>(window, DWMWA_CLOAKED).unwrap_or(0) != 0,
        click_through: ex_style & WS_EX_TRANSPARENT.0 != 0,
        see_through: is_see_through(window, ex_style),
        ours: process_of(window) == own_process,
        desktop: class == PROGMAN || class == WORKER,
        // GetWindowRect includes the invisible resize border, which would hide real gaps.
        frame: dwm_attribute::<RECT>(window, DWMWA_EXTENDED_FRAME_BOUNDS)
            .map_or_else(|| win::window_rect(window), Rect::from),
    }
}

fn is_see_through(window: HWND, ex_style: u32) -> bool {
    let mut shape = RECT::default();
    // SAFETY: `shape` is a valid out-parameter; RGN_ERROR means the window has no custom shape.
    if unsafe { GetWindowRgnBox(window, &mut shape) } != RGN_ERROR {
        return true;
    }
    if ex_style & WS_EX_LAYERED.0 == 0 {
        return false;
    }
    let mut alpha = 255u8;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
    // SAFETY: both out-parameters are valid. The call fails for windows drawn with per-pixel
    // alpha, whose contents we cannot know, so those count as see-through.
    match unsafe { GetLayeredWindowAttributes(window, None, Some(&mut alpha), Some(&mut flags)) } {
        Ok(()) => flags.contains(LWA_COLORKEY) || (flags.contains(LWA_ALPHA) && alpha < 255),
        Err(_) => true,
    }
}

fn dwm_attribute<T: Default>(window: HWND, attribute: DWMWINDOWATTRIBUTE) -> Option<T> {
    let mut value = T::default();
    // SAFETY: the pointer and size describe `value`; callers pick the type the attribute uses.
    unsafe {
        DwmGetWindowAttribute(
            window,
            attribute,
            (&raw mut value).cast(),
            size_of::<T>() as u32,
        )
    }
    .ok()
    .map(|()| value)
}
