//! The icon next to the clock, and the thread that opens the settings window.
//!
//! It has a thread of its own: an open menu holds up its thread until it is closed.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;
use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use runout_desktop::win;
use runout_scene::SceneKind;
use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{LIM_SMALL, LoadIconMetric};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETFOCUS,
    NIM_SETVERSION, NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONDATAW_0,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, CREATESTRUCTW, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW,
    GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW, GetWindowThreadProcessId, HICON,
    KillTimer, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetMenuDefaultItem, SetTimer,
    SetWindowLongPtrW, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP,
    WM_CLOSE, WM_CONTEXTMENU, WM_NCCREATE, WM_NCDESTROY, WM_NULL, WM_TIMER, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, Result, w};

use crate::board::{Board, WM_COME_FORWARD};
use crate::log;
use crate::settings::Scene;
use crate::window::{self, Opening};

const WM_ICON: u32 = WM_APP + 1;
/// From the keyboard; `windows` lacks it. NIN_SELECT with the lowest bit set.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
const ICON_ID: u32 = 1;

/// A busy task bar refuses the icon without announcing itself later, so ask again, for a minute.
const ICON_TIMER: usize = 1;
const ICON_PAUSE_MS: u32 = 2_000;
const ICON_TRIES: u32 = 30;

/// What the second copy sends to the first.
const OPEN: PCWSTR = w!("Runout.OpenSettings");

/// An open file dialog cannot be closed from here, so it gets only this long.
const CLOSING_LIMIT: Duration = Duration::from_secs(2);

const MENU_OPEN: usize = 1;
const MENU_SETTINGS: usize = 2;
const MENU_QUIT: usize = 3;
const MENU_LYRICS: usize = 4;
const MENU_SCENES: [(usize, Scene, &str); 4] = [
    (10, Scene::ByTime, "By time of day"),
    (11, Scene::Always(SceneKind::Day), "Daylight"),
    (12, Scene::Always(SceneKind::Evening), "Evening"),
    (13, Scene::Always(SceneKind::Turntable), "Turntable"),
];

pub struct Tray {
    /// A window's handle, which other threads may only post to.
    window: isize,
    thread: Option<JoinHandle<()>>,
}

struct State {
    board: Arc<Board>,
    quit: Box<dyn Fn()>,
    icon: HICON,
    taskbar_created: u32,
    open: u32,
    settings: RefCell<Option<JoinHandle<()>>>,
    menu_is_open: Cell<bool>,
    /// How often to ask for the icon again.
    icon_tries: Cell<u32>,
}

impl Tray {
    /// `name` lets a second copy find this one. `quit` runs when the user asks for it.
    pub fn start(
        name: &str,
        board: Arc<Board>,
        quit: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let (created, ready) = mpsc::channel();
        let class = HSTRING::from(name);
        let thread = std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || {
                let state = State::new(board, Box::new(quit));
                match create(&class, &state) {
                    Ok(window) => {
                        let _ = created.send(Ok(window.0 as isize));
                        state.add_icon(window);
                        listen();
                        state.close_settings();
                    }
                    Err(error) => {
                        let _ = created.send(Err(error));
                    }
                }
            })?;
        let window = ready
            .recv()
            .map_err(|_| std::io::Error::other("the tray thread ended"))??;
        Ok(Self {
            window,
            thread: Some(thread),
        })
    }

    pub fn open_settings(&self) {
        post(HWND(self.window as *mut c_void), open_message());
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        post(HWND(self.window as *mut c_void), WM_CLOSE);
        if let Some(thread) = self.thread.take() {
            // Longer than the thread itself waits for the settings window.
            let _ = wait_for(thread, CLOSING_LIMIT + Duration::from_secs(1));
        }
    }
}

/// Asks the copy that is running to show its settings. False if there is none to ask, which is
/// also so for a moment while it starts.
pub fn open_settings_of(name: &str) -> bool {
    // SAFETY: plain calls with valid strings and out-parameters.
    unsafe {
        let Ok(window) = FindWindowW(&HSTRING::from(name), None) else {
            return false;
        };
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        // The user has just started this copy, so it may hand the front on.
        let _ = AllowSetForegroundWindow(process);
        PostMessageW(Some(window), open_message(), WPARAM(0), LPARAM(0)).is_ok()
    }
}

fn open_message() -> u32 {
    // SAFETY: a static string. The same text gives the same number in every program.
    unsafe { RegisterWindowMessageW(OPEN) }
}

fn post(window: HWND, message: u32) {
    // SAFETY: carries no pointers, and fails harmlessly if the window is gone.
    let _ = unsafe { PostMessageW(Some(window), message, WPARAM(0), LPARAM(0)) };
}

/// Answers this thread's messages meanwhile. False if the thread is still running at the end.
fn wait_for(thread: JoinHandle<()>, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    while !thread.is_finished() {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        win::pump(
            Some(HANDLE(thread.as_raw_handle())),
            left.as_millis() as u32,
        );
    }
    // A panic has already been logged.
    let _ = thread.join();
    true
}

fn module() -> Result<HINSTANCE> {
    // SAFETY: `None` asks for this executable, which stays loaded.
    Ok(unsafe { GetModuleHandleW(None) }?.into())
}

/// `state` has to outlive the window, so the thread keeps it until `listen` has returned.
fn create(class: &HSTRING, state: &State) -> Result<HWND> {
    static REGISTERED: OnceLock<Result<()>> = OnceLock::new();
    // SAFETY: the names are valid, and the procedure lives as long as the program. The window is an
    // ordinary hidden one, because message-only windows are not told of a new task bar.
    unsafe {
        REGISTERED
            .get_or_init(|| {
                let description = WNDCLASSW {
                    lpfnWndProc: Some(procedure),
                    hInstance: module()?,
                    lpszClassName: PCWSTR(class.as_ptr()),
                    ..Default::default()
                };
                if RegisterClassW(&description) == 0 {
                    return Err(windows::core::Error::from_thread());
                }
                Ok(())
            })
            .clone()?;
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!("Runout"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module()?),
            Some(std::ptr::from_ref(state).cast::<c_void>()),
        )
    }
}

fn listen() {
    let mut message = MSG::default();
    // SAFETY: `message` is filled before it is used. An error counts as the end.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
        }
    }
}

impl State {
    fn new(board: Arc<Board>, quit: Box<dyn Fn()>) -> Self {
        // SAFETY: the names are static strings; without its own icon the entry stays blank.
        let (icon, taskbar_created) = unsafe {
            (
                LoadIconMetric(module().ok(), window::ICON, LIM_SMALL).unwrap_or_default(),
                RegisterWindowMessageW(w!("TaskbarCreated")),
            )
        };
        Self {
            board,
            quit,
            icon,
            taskbar_created,
            open: open_message(),
            settings: RefCell::default(),
            menu_is_open: Cell::new(false),
            icon_tries: Cell::new(ICON_TRIES),
        }
    }

    fn add_icon(&self, window: HWND) {
        let mut icon = entry(window);
        icon.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        icon.uCallbackMessage = WM_ICON;
        icon.hIcon = self.icon;
        for (to, from) in icon.szTip.iter_mut().zip("Runout".encode_utf16()) {
            *to = from;
        }
        // SAFETY: the structure is filled in and outlives the calls; the timer belongs to our window
        // and ends with it.
        unsafe {
            let _ = KillTimer(Some(window), ICON_TIMER);
            // An earlier try may have worked although Windows reported that it took too long. Then
            // adding fails for good, and changing the entry shows that it is there.
            let is_there = Shell_NotifyIconW(NIM_ADD, &icon).as_bool()
                || Shell_NotifyIconW(NIM_MODIFY, &icon).as_bool();
            let left = self.icon_tries.get();
            if is_there {
                let _ = Shell_NotifyIconW(NIM_SETVERSION, &icon);
                if left < ICON_TRIES {
                    log::write("the task bar took the icon after all");
                }
                self.icon_tries.set(ICON_TRIES);
            } else if left > 0 {
                if left == ICON_TRIES {
                    log::write("the task bar did not take the icon, trying again");
                }
                self.icon_tries.set(left - 1);
                SetTimer(Some(window), ICON_TIMER, ICON_PAUSE_MS, None);
            } else {
                log::write("the task bar never took the icon");
            }
        }
    }

    fn open_settings(&self) {
        let mut settings = self.settings.borrow_mut();
        if settings
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
        {
            // Before the window exists this does nothing, and then it is about to appear anyway.
            self.board.tell_window(WM_COME_FORWARD);
            return;
        }
        let board = self.board.clone();
        let thread = std::thread::Builder::new()
            .name("settings".into())
            .spawn(move || window::run(board, Opening::default()));
        *settings = thread
            .inspect_err(|error| log::write(&format!("settings window: {error}")))
            .ok();
    }

    fn close_settings(&self) {
        let Some(thread) = self.settings.borrow_mut().take() else {
            return;
        };
        self.board.tell_window(WM_CLOSE);
        if !wait_for(thread, CLOSING_LIMIT) {
            log::write("the settings window is still open");
        }
    }

    fn show_menu(&self, window: HWND) {
        // A second click arrives while the menu handles messages.
        if self.menu_is_open.replace(true) {
            return;
        }
        match self.ask(window) {
            Ok(choice) => self.choose(choice),
            Err(error) => log::write(&format!("menu: {error}")),
        }
        self.menu_is_open.set(false);
    }

    /// The number of the chosen entry, 0 for none.
    fn ask(&self, window: HWND) -> Result<usize> {
        let settings = self.board.store.get();
        // SAFETY: our own menu and window; the texts are copied by each call.
        unsafe {
            let menu = CreatePopupMenu()?;
            let fill = || -> Result<()> {
                let add = |flags, id, text: &str| {
                    AppendMenuW(menu, MF_STRING | flags, id, &HSTRING::from(text))
                };
                let tick = |on| if on { MF_CHECKED } else { MF_STRING };
                let line = || AppendMenuW(menu, MF_SEPARATOR, 0, None);
                add(MF_STRING, MENU_OPEN, "Open Runout")?;
                SetMenuDefaultItem(menu, MENU_OPEN as u32, 0)?;
                line()?;
                for (id, scene, name) in MENU_SCENES {
                    add(tick(scene == settings.scene), id, name)?;
                }
                line()?;
                add(tick(settings.lyrics.on), MENU_LYRICS, "Lyrics")?;
                line()?;
                add(MF_STRING, MENU_SETTINGS, "Settings")?;
                add(MF_STRING, MENU_QUIT, "Quit")
            };
            let filled = fill();
            let mut mouse = POINT::default();
            let _ = GetCursorPos(&mut mouse);
            // Otherwise the menu would stay open when the user clicks elsewhere.
            let _ = SetForegroundWindow(window);
            let choice = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                mouse.x,
                mouse.y,
                None,
                window,
                None,
            );
            post(window, WM_NULL);
            let _ = Shell_NotifyIconW(NIM_SETFOCUS, &entry(window));
            let _ = DestroyMenu(menu);
            filled.map(|()| choice.0 as usize)
        }
    }

    fn choose(&self, choice: usize) {
        match choice {
            MENU_OPEN | MENU_SETTINGS => self.open_settings(),
            MENU_QUIT => (self.quit)(),
            MENU_LYRICS => {
                self.board
                    .store
                    .change(|settings| settings.lyrics.on ^= true);
            }
            _ => {
                if let Some((_, scene, _)) = MENU_SCENES.iter().find(|(id, ..)| *id == choice) {
                    self.board.store.change(|settings| settings.scene = *scene);
                }
            }
        }
    }

    /// `false` leaves the message to Windows.
    fn handle_message(&self, window: HWND, message: u32, lparam: LPARAM) -> bool {
        match message {
            WM_ICON => match lparam.0 as u32 & 0xFFFF {
                NIN_SELECT | NIN_KEYSELECT => self.open_settings(),
                WM_CONTEXTMENU => self.show_menu(window),
                _ => {}
            },
            WM_CLOSE => {
                // SAFETY: our own entry and window, on its own thread.
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &entry(window));
                    let _ = DestroyWindow(window);
                }
            }
            WM_TIMER => self.add_icon(window),
            _ if message == self.open => self.open_settings(),
            _ if message == self.taskbar_created => {
                self.icon_tries.set(ICON_TRIES);
                self.add_icon(window);
            }
            _ => return false,
        }
        true
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // SAFETY: made by `LoadIconMetric`, and the entry that showed it is gone.
        let _ = unsafe { DestroyIcon(self.icon) };
    }
}

/// What tells Windows which entry is meant.
fn entry(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: ICON_ID,
        Anonymous: NOTIFYICONDATAW_0 {
            uVersion: NOTIFYICON_VERSION_4,
        },
        ..Default::default()
    }
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        // SAFETY: for this message `lparam` points at a CREATESTRUCTW that holds our pointer.
        unsafe {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
        }
    }
    if message == WM_NCDESTROY {
        // SAFETY: no preconditions; ends `listen`.
        unsafe { PostQuitMessage(0) };
    }
    // SAFETY: null before WM_NCCREATE, otherwise the thread's `State`, which outlives the window.
    // What changes in it is in cells, so nested calls are fine.
    let state = unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const State).as_ref() };
    if state.is_some_and(|state| state.handle_message(window, message, lparam)) {
        return LRESULT(0);
    }
    // SAFETY: forwards the original arguments.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}
