//! Windows owned by the UI thread: one wallpaper child per monitor, and a hidden listener.
//!
//! A child of Explorer's window shares input handling with Explorer, so the window procedures
//! here only record what happened. They never draw, wait or do I/O.

use std::cell::Cell;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::sync::{Arc, OnceLock};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetWindowLongPtrW, HTTRANSPARENT, HWND_TOP, KillTimer, LWA_ALPHA, MA_NOACTIVATE, PostMessageW,
    RegisterClassW, RegisterWindowMessageW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos, WINDOW_EX_STYLE, WM_APP,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DPICHANGED_BEFOREPARENT, WM_ERASEBKGND, WM_MOUSEACTIVATE,
    WM_NCCREATE, WM_NCDESTROY, WM_NCHITTEST, WM_TIMER, WNDCLASSW, WNDPROC, WS_CHILD,
    WS_CLIPSIBLINGS, WS_DISABLED, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, Result, w};

use crate::control::Control;
use crate::explore;
use crate::geometry::Rect;
use crate::render::SurfaceMode;
use crate::tree::{AttachPlan, WindowId};

pub const CHILD_CLASS: PCWSTR = w!("RunoutWallpaper");
const LISTENER_CLASS: PCWSTR = w!("RunoutListener");

const WM_CHILD_LOST: u32 = WM_APP + 1;
const WM_CHILD_DPI: u32 = WM_APP + 2;
const WM_RENDERER_FAILED: u32 = WM_APP + 3;
const WM_WATCHER_FAILED: u32 = WM_APP + 4;
const WM_ORDER_CHANGED: u32 = WM_APP + 5;

const REBUILD_TIMER: usize = 1;
const ORDER_TIMER: usize = 2;

/// Explorer moves several windows at once; look when it has finished.
const ORDER_SETTLE_MS: u32 = 200;

pub const EXPLORER_RESTARTED: &str = "Explorer restarted";
pub const WATCHER_FAILED: &str = "coverage watcher stopped";

/// Display changes arrive in bursts, and Explorer needs a moment after a restart.
const SETTLE_MS: u32 = 300;

fn module() -> Result<HINSTANCE> {
    // SAFETY: `None` asks for this executable, which stays loaded.
    Ok(unsafe { GetModuleHandleW(None) }?.into())
}

fn register(class: PCWSTR, procedure: WNDPROC) -> Result<()> {
    let description = WNDCLASSW {
        lpfnWndProc: procedure,
        hInstance: module()?,
        lpszClassName: class,
        ..Default::default()
    };
    // SAFETY: the name is a static string and the procedure lives as long as the program.
    if unsafe { RegisterClassW(&description) } == 0 {
        return Err(windows::core::Error::from_thread());
    }
    Ok(())
}

fn register_classes() -> Result<()> {
    static DONE: OnceLock<Result<()>> = OnceLock::new();
    DONE.get_or_init(|| {
        register(CHILD_CLASS, Some(child_procedure))?;
        register(LISTENER_CLASS, Some(listener_procedure))
    })
    .clone()
}

/// Stores the pointer passed to CreateWindowExW where the window procedure can find it.
unsafe fn remember_pointer(window: HWND, lparam: LPARAM) {
    // SAFETY: for WM_NCCREATE, `lparam` points at a CREATESTRUCTW valid during the message.
    unsafe {
        let create = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
    }
}

/// Hidden top-level window. Broadcasts only reach top-level windows, not children of Explorer.
pub struct Listener {
    window: HWND,
    state: Box<ListenerState>,
    _ui_thread_only: PhantomData<*const ()>,
}

struct ListenerState {
    taskbar_created: u32,
    waiting: Cell<Option<&'static str>>,
    due: Cell<Option<&'static str>>,
    order_due: Cell<bool>,
}

impl Listener {
    pub fn new() -> Result<Self> {
        register_classes()?;
        let state = Box::new(ListenerState {
            // SAFETY: a static string.
            taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
            waiting: Cell::new(None),
            due: Cell::new(None),
            order_due: Cell::new(false),
        });
        // SAFETY: `state` is boxed, so its address stays valid until `Drop` destroys the window.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                LISTENER_CLASS,
                w!("Runout"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(module()?),
                Some((&raw const *state).cast::<c_void>()),
            )
        }?;
        Ok(Self {
            window,
            state,
            _ui_thread_only: PhantomData,
        })
    }

    pub fn handle(&self) -> ListenerHandle {
        ListenerHandle(self.window.0 as isize)
    }

    /// Why the wallpaper windows must be rebuilt, once things have settled.
    pub fn take_due(&self) -> Option<&'static str> {
        self.state.due.take()
    }

    pub fn schedule(&self, reason: &'static str, delay_ms: u32) {
        schedule(self.window, &self.state, reason, delay_ms);
    }

    /// Drops rebuild requests made so far, because a rebuild is about to answer them all.
    pub fn forget_requests(&self) {
        // SAFETY: stops our own timer; it is fine if none is running.
        let _ = unsafe { KillTimer(Some(self.window), REBUILD_TIMER) };
        self.state.waiting.set(None);
        self.state.due.set(None);
    }

    /// True once after the windows around ours may have changed places.
    pub fn take_order_due(&self) -> bool {
        self.state.order_due.take()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: created by this thread and destroyed once, before `state` is freed.
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

fn schedule(window: HWND, state: &ListenerState, reason: &'static str, delay_ms: u32) {
    state.waiting.set(Some(reason));
    // SAFETY: restarting a timer of our own window; it only posts WM_TIMER.
    unsafe { SetTimer(Some(window), REBUILD_TIMER, delay_ms, None) };
}

/// Lets other threads notify the listener. Posting to a closed window fails harmlessly.
#[derive(Clone, Copy)]
pub struct ListenerHandle(isize);

impl ListenerHandle {
    fn post(self, message: u32) {
        // SAFETY: the message carries no pointers.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(self.0 as *mut c_void)),
                message,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }

    pub fn renderer_failed(self) {
        self.post(WM_RENDERER_FAILED);
    }

    pub fn watcher_failed(self) {
        self.post(WM_WATCHER_FAILED);
    }

    pub fn order_changed(self) {
        self.post(WM_ORDER_CHANGED);
    }

    /// Test hook: what Windows sends when a monitor changes, sent only to our own window.
    pub fn pretend_display_change(self) {
        self.post(WM_DISPLAYCHANGE);
    }
}

unsafe extern "system" fn listener_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        // SAFETY: called for WM_NCCREATE with its own arguments.
        unsafe { remember_pointer(window, lparam) };
    }
    // SAFETY: null before WM_NCCREATE, otherwise the box owned by `Listener`, which outlives
    // the window. All fields are `Cell`s, so re-entrant calls are fine.
    let state =
        unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const ListenerState).as_ref() };
    if let Some(state) = state {
        let reason = match message {
            WM_DISPLAYCHANGE => Some("display change"),
            WM_DPICHANGED | WM_CHILD_DPI => Some("DPI change"),
            WM_CHILD_LOST => Some("wallpaper window destroyed"),
            WM_RENDERER_FAILED => Some("renderer stopped"),
            WM_WATCHER_FAILED => Some(WATCHER_FAILED),
            _ if message == state.taskbar_created => Some(EXPLORER_RESTARTED),
            _ => None,
        };
        if let Some(reason) = reason {
            schedule(window, state, reason, SETTLE_MS);
        }
        if message == WM_TIMER && wparam.0 == REBUILD_TIMER {
            // SAFETY: stops our own timer.
            let _ = unsafe { KillTimer(Some(window), REBUILD_TIMER) };
            state.due.set(state.waiting.take());
        }
        if message == WM_ORDER_CHANGED {
            // SAFETY: restarting a timer of our own window; it only posts WM_TIMER.
            unsafe { SetTimer(Some(window), ORDER_TIMER, ORDER_SETTLE_MS, None) };
        }
        if message == WM_TIMER && wparam.0 == ORDER_TIMER {
            // SAFETY: stops our own timer.
            let _ = unsafe { KillTimer(Some(window), ORDER_TIMER) };
            state.order_due.set(true);
        }
    }
    // SAFETY: forwards the original arguments.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

struct ChildState {
    control: Arc<Control>,
    listener: ListenerHandle,
}

/// One wallpaper window. Explorer can destroy it at any time, so the handle may go stale.
pub struct Child {
    window: HWND,
    control: Arc<Control>,
    _ui_thread_only: PhantomData<*const ()>,
}

impl Child {
    pub fn new(
        plan: &AttachPlan,
        monitor: Rect,
        mode: SurfaceMode,
        control: Arc<Control>,
        listener: ListenerHandle,
    ) -> Result<Self> {
        register_classes()?;
        let parent = explore::hwnd(plan.parent);
        let mut origin = POINT::default();
        // SAFETY: `origin` is a valid in/out-parameter.
        if !unsafe { ClientToScreen(parent, &mut origin) }.as_bool() {
            return Err(windows::core::Error::from_thread());
        }
        let place = monitor.relative_to((origin.x, origin.y));

        let state = Box::into_raw(Box::new(ChildState {
            control: control.clone(),
            listener,
        }));
        // Disabled windows are skipped when Windows looks for the window under the mouse. That
        // also works across processes, which the HTTRANSPARENT reply does not.
        // SAFETY: WM_NCDESTROY frees `state`; the error branch covers a window never created.
        let created = unsafe {
            CreateWindowExW(
                extended_style(mode),
                CHILD_CLASS,
                w!("Runout wallpaper"),
                WS_CHILD | WS_DISABLED | WS_CLIPSIBLINGS,
                place.left,
                place.top,
                place.width(),
                place.height(),
                Some(parent),
                None,
                Some(module()?),
                Some(state.cast::<c_void>()),
            )
        };
        // A failed creation may or may not have reached WM_NCDESTROY, so freeing `state` here
        // could free it twice. Leaking a few bytes on that rare path is the safe choice.
        let child = Self {
            window: created?,
            control,
            _ui_thread_only: PhantomData,
        };
        if mode == SurfaceMode::Layered {
            // SAFETY: our own window; a layered window stays invisible until this is called.
            unsafe { SetLayeredWindowAttributes(child.window, COLORREF(0), 255, LWA_ALPHA) }?;
        }
        let above = plan.insert_after.map_or(HWND_TOP, explore::hwnd);
        // SAFETY: our own window; `above` is a sibling, and a stale handle returns an error.
        unsafe {
            SetWindowPos(
                child.window,
                Some(above),
                place.left,
                place.top,
                place.width(),
                place.height(),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        }?;
        Ok(child)
    }

    pub fn id(&self) -> WindowId {
        explore::id(self.window)
    }

    /// Moves the window directly below `sibling`, or to the top.
    pub fn place_below(&self, sibling: Option<WindowId>) -> Result<()> {
        // SAFETY: our own window; a stale handle on either side returns an error.
        unsafe {
            SetWindowPos(
                self.window,
                Some(sibling.map_or(HWND_TOP, explore::hwnd)),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        }
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        // After Explorer destroyed the window its handle value may have been reused.
        if !self.control.window_lost() {
            // SAFETY: created by this thread and still alive.
            let _ = unsafe { DestroyWindow(self.window) };
        }
    }
}

fn extended_style(mode: SurfaceMode) -> WINDOW_EX_STYLE {
    let common = WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
    match mode {
        SurfaceMode::Opaque => common,
        // Without this Windows adds an opaque bitmap behind the composition visual.
        SurfaceMode::Visual => common | WS_EX_NOREDIRECTIONBITMAP,
        SurfaceMode::Layered => common | WS_EX_LAYERED,
    }
}

unsafe extern "system" fn child_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        // SAFETY: called for WM_NCCREATE with its own arguments.
        WM_NCCREATE => unsafe { remember_pointer(window, lparam) },
        WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        // The renderer fills every pixel; erasing first would flicker.
        WM_ERASEBKGND => return LRESULT(1),
        WM_DPICHANGED_BEFOREPARENT => {
            // SAFETY: null or the live box set at WM_NCCREATE.
            let state =
                unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const ChildState).as_ref() };
            if let Some(state) = state {
                state.listener.post(WM_CHILD_DPI);
            }
        }
        WM_NCDESTROY => {
            // SAFETY: clears the pointer, so the box made in `Child::new` is freed only once.
            let state = unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, 0) as *mut ChildState };
            if !state.is_null() {
                // SAFETY: `state` came from Box::into_raw and nothing else owns it.
                let state = unsafe { Box::from_raw(state) };
                if state.control.mark_window_lost() {
                    state.listener.post(WM_CHILD_LOST);
                }
            }
        }
        _ => {}
    }
    // SAFETY: forwards the original arguments.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}
