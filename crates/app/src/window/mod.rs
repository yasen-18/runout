//! The settings window.
//!
//! Its parts are ordinary Windows buttons and a slider, so the keyboard and screen readers work as
//! everywhere. Only their looks are our own. The window has a thread of its own, because the main
//! thread shares its input queue with Explorer. Closing the window ends the thread and frees
//! everything it used.

mod draw;
mod layout;
mod photo;
pub mod picture;
mod readers;
mod sliders;
#[cfg(test)]
mod tests;

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use runout_scene::SceneKind;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, EndPaint, GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromPoint, MonitorFromWindow, PAINTSTRUCT, RDW_ALLCHILDREN, RDW_INVALIDATE,
    RedrawWindow,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    BST_CHECKED, BST_UNCHECKED, CDDS_PREERASE, CDDS_PREPAINT, CDIS_FOCUS, CDIS_HOT, CDIS_SELECTED,
    CDRF_SKIPDEFAULT, ICC_BAR_CLASSES, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX,
    InitCommonControlsEx, LIM_LARGE, LIM_SMALL, LoadIconMetric, NM_CUSTOMDRAW, NMCUSTOMDRAW, NMHDR,
    SetScrollInfo, SetWindowTheme, TBM_GETCHANNELRECT, TBM_GETTHUMBRECT, TBM_SETLINESIZE,
    TBM_SETPAGESIZE, TBM_SETPOS, TBM_SETRANGE, TBS_NOTICKS, TRACKBAR_CLASSW, WC_BUTTONW,
    WC_STATICW,
};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_CLICK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_AUTORADIOBUTTON, BS_PUSHBUTTON,
    CREATESTRUCTW, CS_GLOBALCLASS, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GWLP_USERDATA, GetClassInfoW, GetClientRect, GetCursorPos, GetMessageW,
    GetScrollInfo, GetWindowLongPtrW, HICON, HMENU, ICON_BIG, ICON_SMALL, IDC_ARROW, IDCANCEL,
    IDOK, IsChild, IsDialogMessageW, IsIconic, LoadCursorW, MINMAXINFO, MSG, PostQuitMessage,
    RegisterClassW, SB_BOTTOM, SB_LINEDOWN, SB_LINEUP, SB_PAGEDOWN, SB_PAGEUP, SB_THUMBTRACK,
    SB_TOP, SB_VERT, SCROLLINFO, SIF_PAGE, SIF_POS, SIF_RANGE, SIF_TRACKPOS, SW_RESTORE, SW_SHOW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, UISF_HIDEFOCUS, WA_INACTIVE,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_DPICHANGED,
    WM_GETMINMAXINFO, WM_GETOBJECT, WM_HSCROLL, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY,
    WM_NOTIFY, WM_PAINT, WM_QUERYUISTATE, WM_SETFOCUS, WM_SETICON, WM_USER, WM_VSCROLL, WNDCLASSW,
    WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CONTROLPARENT, WS_EX_NOACTIVATE, WS_GROUP,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{HSTRING, PCWSTR, Result, w};

use crate::board::{Board, WM_CHANGED, WM_COME_FORWARD};
use crate::log;
use crate::settings::Scene;
use draw::{GROUND, Look, Painter, Shown};
use layout::{Action, Area, Control, HEIGHT, Kind, WIDTH};
use readers::Readers;
use sliders::Scale;

const CLASS: PCWSTR = w!("RunoutSettings");
/// Windows' own buttons under another name. Programs that restyle Windows look for "Button" and
/// paint over it, whatever the window wants.
const BUTTON: PCWSTR = w!("RunoutButton");
const STYLE: WINDOW_STYLE = WINDOW_STYLE(
    WS_OVERLAPPED.0
        | WS_CAPTION.0
        | WS_SYSMENU.0
        | WS_MINIMIZEBOX.0
        | WS_CLIPCHILDREN.0
        | WS_VSCROLL.0,
);
/// Missing in the `windows` crate.
const TBM_GETPOS: u32 = WM_USER;
/// Lower numbers mean OK, Cancel and the like to Windows.
const FIRST_ID: usize = 100;
/// The icon's number in the program file, given by the build script.
pub const ICON: PCWSTR = PCWSTR(std::ptr::without_provenance(1));

/// How far one notch of the wheel or an arrow of the scroll bar goes.
const SCROLL_STEP: f32 = 40.0;

/// How to open the window.
#[derive(Clone, Copy, Debug, Default)]
pub struct Opening {
    /// For tests: beside all screens and without taking the keyboard.
    pub out_of_sight: bool,
    /// For tests: instead of the screen's own.
    pub dpi: Option<u32>,
}

struct Window {
    handle: Cell<HWND>,
    board: Arc<Board>,
    opening: Opening,
    controls: Vec<Control>,
    /// In the order of `controls`.
    handles: RefCell<Vec<HWND>>,
    shown: RefCell<Shown>,
    painter: RefCell<Option<Painter>>,
    dpi: Cell<u32>,
    /// In layout units.
    scroll: Cell<f32>,
    /// Which control had the keyboard when the window lost it.
    last_focus: Cell<HWND>,
    readers: OnceCell<Readers>,
    /// A file dialog is open. It needs this window until it is closed.
    choosing: Cell<bool>,
}

/// Shows the window and returns when it is closed.
pub fn run(board: Arc<Board>, opening: Opening) {
    // SAFETY: undone below if it succeeded. The file dialog needs this kind of COM.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if let Err(error) = show(&board, opening) {
        log::write(&format!("settings window: {error}"));
    }
    board.set_window(None);
    if com.is_ok() {
        // SAFETY: everything that used COM went with the window.
        unsafe { CoUninitialize() };
    }
}

fn show(board: &Arc<Board>, opening: Opening) -> Result<()> {
    let window = Window::open(board.clone(), opening)?;
    let handle = window.handle.get();
    board.set_window(Some(handle));
    // What changed before the board knew the window.
    window.refresh();
    if opening.out_of_sight {
        // SAFETY: our own window.
        let _ = unsafe { ShowWindow(handle, SW_SHOWNOACTIVATE) };
    } else {
        window.come_forward();
    }
    window.listen();
    Ok(())
}

fn module() -> Result<HINSTANCE> {
    // SAFETY: `None` asks for this executable, which stays loaded.
    Ok(unsafe { GetModuleHandleW(None) }?.into())
}

fn register() -> Result<()> {
    static DONE: OnceLock<Result<()>> = OnceLock::new();
    DONE.get_or_init(|| {
        let parts = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_BAR_CLASSES,
        };
        // SAFETY: the structures are filled in and outlive the calls; the class's brush and
        // procedure live as long as the program.
        unsafe {
            let _ = InitCommonControlsEx(&parts);
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: module()?,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: CreateSolidBrush(colorref(GROUND)),
                lpszClassName: CLASS,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(windows::core::Error::from_thread());
            }
            let mut button = WNDCLASSW::default();
            GetClassInfoW(None, WC_BUTTONW, &mut button)?;
            // Without CS_GLOBALCLASS, as nobody else needs it.
            button.style &= !CS_GLOBALCLASS;
            button.hInstance = module()?;
            button.lpszClassName = BUTTON;
            if RegisterClassW(&button) == 0 {
                return Err(windows::core::Error::from_thread());
            }
        }
        Ok(())
    })
    .clone()
}

/// Windows wants blue first.
fn colorref(colour: draw::Colour) -> COLORREF {
    COLORREF(colour.0.swap_bytes() >> 8)
}

fn send(window: HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    // SAFETY: only used with messages that carry numbers or a pointer valid during the call.
    unsafe { SendMessageW(window, message, Some(WPARAM(wparam)), Some(LPARAM(lparam))) }.0
}

fn work_area(monitor: HMONITOR) -> RECT {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is sized correctly. If the monitor is gone the area stays empty.
    let _ = unsafe { GetMonitorInfoW(monitor, &mut info) };
    info.rcWork
}

impl Window {
    /// The window keeps a pointer to the result, which therefore stays in its box.
    fn open(board: Arc<Board>, opening: Opening) -> Result<Box<Self>> {
        register()?;
        let shown = Shown {
            settings: board.store.get(),
            playing: board.playing(),
            startup_possible: board.startup.is_possible(),
            startup_on: board.startup.is_on(),
        };
        let window = Box::new(Self {
            handle: Cell::default(),
            board,
            opening,
            controls: layout::controls(),
            handles: RefCell::default(),
            shown: RefCell::new(shown),
            painter: RefCell::default(),
            dpi: Cell::new(96),
            scroll: Cell::new(0.0),
            last_focus: Cell::default(),
            readers: OnceCell::new(),
            choosing: Cell::new(false),
        });

        let mut mouse = POINT::default();
        // SAFETY: plain calls with valid out-parameters. `window` is boxed, so its address stays
        // valid until `Drop` has destroyed the window.
        let handle = unsafe {
            let _ = GetCursorPos(&mut mouse);
            let monitor = MonitorFromPoint(mouse, MONITOR_DEFAULTTONEAREST);
            let (mut dpi, mut dpi_y) = (96, 96);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
            window.dpi.set(opening.dpi.unwrap_or(dpi));
            let place = window.place_on(monitor);
            let hidden_style = if opening.out_of_sight {
                // Also keeps it out of the task bar.
                WS_EX_NOACTIVATE
            } else {
                WINDOW_EX_STYLE(0)
            };
            CreateWindowExW(
                WS_EX_CONTROLPARENT | hidden_style,
                CLASS,
                w!("Runout"),
                STYLE,
                place.left,
                place.top,
                place.right - place.left,
                place.bottom - place.top,
                None,
                None,
                Some(module()?),
                Some((&raw const *window).cast::<c_void>()),
            )
        }?;
        window.dress(handle);
        window.add_controls(handle)?;
        window.arrange();
        Ok(window)
    }

    fn scale(&self) -> f32 {
        self.dpi.get() as f32 / 96.0
    }

    /// The outer size that shows everything, or as much of it as fits, in the middle.
    fn place_on(&self, monitor: HMONITOR) -> RECT {
        let work = work_area(monitor);
        let (width, height) = self.outer_size(&work);
        let (left, top) = if self.opening.out_of_sight {
            (-30_000, -30_000)
        } else {
            (
                work.left + (work.right - work.left - width) / 2,
                work.top + (work.bottom - work.top - height) / 2,
            )
        };
        RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }

    fn outer_size(&self, work: &RECT) -> (i32, i32) {
        let scale = self.scale();
        let mut outer = RECT {
            right: (WIDTH * scale).round() as i32,
            bottom: (HEIGHT * scale).round() as i32,
            ..Default::default()
        };
        // Without the scroll bar, which this call would not count anyway.
        // SAFETY: `outer` is a valid in/out-parameter.
        let _ = unsafe {
            AdjustWindowRectExForDpi(&mut outer, STYLE, false, WINDOW_EX_STYLE(0), self.dpi.get())
        };
        let (width, height) = (outer.right - outer.left, outer.bottom - outer.top);
        let most = work.bottom - work.top;
        if height <= most {
            return (width, height);
        }
        // SAFETY: no preconditions.
        let bar = unsafe {
            windows::Win32::UI::HiDpi::GetSystemMetricsForDpi(
                windows::Win32::UI::WindowsAndMessaging::SM_CXVSCROLL,
                self.dpi.get(),
            )
        };
        (width + bar, most)
    }

    fn dress(&self, handle: HWND) {
        let dark = 1i32;
        let ground = colorref(GROUND);
        // Failing leaves a light title bar or no icon, which is no reason to stop.
        // SAFETY: each attribute is a 32-bit value; the icons are kept by the window until the end.
        unsafe {
            let _ = DwmSetWindowAttribute(
                handle,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                4,
            );
            let _ =
                DwmSetWindowAttribute(handle, DWMWA_CAPTION_COLOR, (&raw const ground).cast(), 4);
            // Gives the scroll bar its dark form.
            let _ = SetWindowTheme(handle, w!("DarkMode_Explorer"), None);
            for (kind, size) in [(ICON_SMALL, LIM_SMALL), (ICON_BIG, LIM_LARGE)] {
                if let Ok(icon) = LoadIconMetric(module().ok(), ICON, size) {
                    let old = send(handle, WM_SETICON, kind as usize, icon.0 as isize);
                    destroy_icon(HICON(old as *mut c_void));
                }
            }
        }
    }

    fn add_controls(&self, parent: HWND) -> Result<()> {
        let mut handles = Vec::with_capacity(self.controls.len());
        for (i, control) in self.controls.iter().enumerate() {
            let (class, own_style) = match control.kind {
                Kind::Radio | Kind::Card => (BUTTON, BS_AUTORADIOBUTTON as u32),
                Kind::Switch => (BUTTON, BS_AUTOCHECKBOX as u32),
                Kind::Button => (BUTTON, BS_PUSHBUTTON as u32),
                Kind::Slider => (TRACKBAR_CLASSW, TBS_NOTICKS),
            };
            let mut style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(own_style);
            if control.starts_group {
                style |= WS_GROUP;
            }
            if control.kind == Kind::Slider {
                // Screen readers name a slider after the label in front of it, seen or not.
                // SAFETY: a child of our own window; the strings outlive the call.
                unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        WC_STATICW,
                        &HSTRING::from(control.name),
                        WS_CHILD,
                        0,
                        0,
                        0,
                        0,
                        Some(parent),
                        None,
                        Some(module()?),
                        None,
                    )
                }?;
            }
            // SAFETY: a child of our own window; the strings outlive the call.
            let handle = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    &HSTRING::from(control.name),
                    style,
                    0,
                    0,
                    0,
                    0,
                    Some(parent),
                    Some(HMENU((FIRST_ID + i) as *mut c_void)),
                    Some(module()?),
                    None,
                )
            }?;
            if let Some(scale) = Scale::of(control.action) {
                send(handle, TBM_SETRANGE, 0, (scale.steps() as isize) << 16);
                send(handle, TBM_SETLINESIZE, 0, scale.step as isize);
                send(handle, TBM_SETPAGESIZE, 0, 2 * scale.step as isize);
            }
            handles.push(handle);
        }
        let sliders: Vec<_> = self
            .controls
            .iter()
            .zip(&handles)
            .filter(|(control, _)| control.kind == Kind::Slider)
            .map(|(control, handle)| (*handle, control.action))
            .collect();
        self.readers
            .get_or_init(|| Readers::new(parent, &sliders, &self.board.store));
        self.handles.replace(handles);
        self.show_choices();
        Ok(())
    }

    fn client(&self) -> RECT {
        let mut client = RECT::default();
        // SAFETY: a valid out-parameter.
        let _ = unsafe { GetClientRect(self.handle.get(), &mut client) };
        client
    }

    /// The height of the visible part in layout units.
    fn visible(&self) -> f32 {
        let client = self.client();
        (client.bottom - client.top) as f32 / self.scale()
    }

    /// Puts the scroll bar and every control where they belong.
    fn arrange(&self) {
        let window = self.handle.get();
        let scale = self.scale();
        let visible = self.visible();
        let scroll = self.scroll.get().clamp(0.0, layout::most_scroll(visible));
        self.scroll.set(scroll);
        let bar = SCROLLINFO {
            cbSize: size_of::<SCROLLINFO>() as u32,
            fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
            nMin: 0,
            nMax: (HEIGHT * scale).round() as i32 - 1,
            nPage: (visible * scale).round() as u32,
            nPos: (scroll * scale).round() as i32,
            nTrackPos: 0,
        };
        // SAFETY: our own windows and a filled in structure.
        unsafe {
            // Hides the bar if everything fits.
            SetScrollInfo(window, SB_VERT, &bar, true);
            for (control, handle) in self.controls.iter().zip(&*self.handles.borrow()) {
                let place = self.pixels(&control.area);
                let _ = SetWindowPos(
                    *handle,
                    None,
                    place.left,
                    place.top,
                    place.right - place.left,
                    place.bottom - place.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        self.redraw();
    }

    /// Where an area is in the window at the moment.
    fn pixels(&self, area: &Area) -> RECT {
        let scale = self.scale();
        let scroll = (self.scroll.get() * scale).round() as i32;
        RECT {
            left: (area.x * scale).round() as i32,
            top: (area.y * scale).round() as i32 - scroll,
            right: (area.right() * scale).round() as i32,
            bottom: (area.bottom() * scale).round() as i32 - scroll,
        }
    }

    fn redraw(&self) {
        // SAFETY: our own window.
        let _ = unsafe {
            RedrawWindow(
                Some(self.handle.get()),
                None,
                None,
                RDW_INVALIDATE | RDW_ALLCHILDREN,
            )
        };
    }

    fn scroll_to(&self, scroll: f32) {
        let scroll = scroll.clamp(0.0, layout::most_scroll(self.visible()));
        if scroll != self.scroll.get() {
            self.scroll.set(scroll);
            self.arrange();
        }
    }

    /// Takes in what has changed elsewhere.
    fn refresh(&self) {
        let shown = Shown {
            settings: self.board.store.get(),
            playing: self.board.playing(),
            startup_possible: self.board.startup.is_possible(),
            startup_on: self.board.startup.is_on(),
        };
        if *self.shown.borrow() != shown {
            self.shown.replace(shown);
            self.show_choices();
            self.redraw();
        }
    }

    /// Makes the controls agree with the settings.
    fn show_choices(&self) {
        // The messages below come back to this window, so nothing may be borrowed meanwhile.
        let shown = self.shown.borrow().clone();
        let handles = self.handles.borrow().clone();
        for (control, handle) in self.controls.iter().zip(handles) {
            match control.kind {
                Kind::Radio | Kind::Card | Kind::Switch => {
                    let is_on = shown.is_on(control.action);
                    let check = if is_on { BST_CHECKED } else { BST_UNCHECKED };
                    send(handle, BM_SETCHECK, check.0 as usize, 0);
                }
                Kind::Slider => {
                    let value = sliders::value(&shown.settings, control.action);
                    let step = Scale::of(control.action).map_or(0, |scale| scale.step_for(value));
                    // Before it moves, as moving makes screen readers ask. If the user moved it,
                    // they get their answer only after this.
                    if let Some(readers) = self.readers.get() {
                        readers.tell(handle, &sliders::text(&shown.settings, control.action));
                    }
                    if send(handle, TBM_GETPOS, 0, 0) != step as isize {
                        send(handle, TBM_SETPOS, 1, step as isize);
                    }
                }
                Kind::Button => {}
            }
            // SAFETY: our own control.
            let _ = unsafe { EnableWindow(handle, shown.is_usable(control.action)) };
        }
    }

    fn control(&self, handle: HWND) -> Option<&Control> {
        let i = self.handles.borrow().iter().position(|h| *h == handle)?;
        self.controls.get(i)
    }

    fn act(&self, control: &Control, handle: HWND) {
        let store = &self.board.store;
        match control.action {
            Action::Player(player) => store.change(|settings| settings.player = player),
            Action::Scene(scene) => store.change(|settings| settings.scene = scene),
            Action::Framing(framing) => store.change(|settings| settings.framing = framing),
            Action::HideBackground => store.change(|settings| settings.background ^= true),
            Action::ShowText => store.change(|settings| settings.show_text ^= true),
            Action::HideCover => {
                store.change(|settings| settings.hide_cover_while_paused ^= true);
            }
            Action::Controls => store.change(|settings| settings.controls ^= true),
            Action::Lyrics => store.change(|settings| settings.lyrics.on ^= true),
            Action::LyricsColour(ink) => store.change(|settings| settings.lyrics.ink = ink),
            Action::LyricsNeighbours => {
                store.change(|settings| settings.lyrics.neighbours ^= true);
            }
            Action::Size
            | Action::LyricsSize
            | Action::LyricsTransparency
            | Action::LyricsAcross
            | Action::LyricsDown
            | Action::LyricsTilt
            | Action::LyricsDelay => {
                let step = send(handle, TBM_GETPOS, 0, 0) as i32;
                store.change(|settings| sliders::set(settings, control.action, step));
            }
            Action::ChoosePhoto => self.choose_photo(),
            Action::ClearPhoto => {
                // This button is about to be switched off, and would keep the keyboard.
                self.focus_on(Action::ChoosePhoto);
                store.change(|settings| settings.photo = None);
            }
            Action::Startup => {
                let startup = &self.board.startup;
                if let Err(error) = startup.set(!startup.is_on()) {
                    log::write(&format!("start with Windows: {error}"));
                }
            }
        }
        // A radio button that was on already, or a failure, must not leave a wrong tick.
        self.refresh();
        self.show_choices();
    }

    fn choose_photo(&self) {
        self.choosing.set(true);
        let chosen = photo::choose(self.handle.get());
        self.choosing.set(false);
        match chosen {
            Ok(Some(photo)) => self
                .board
                .store
                .change(|settings| settings.photo = Some(photo)),
            Ok(None) => {}
            Err(error) => log::write(&format!("file dialog: {error}")),
        }
    }

    fn focus_on(&self, action: Action) {
        let wanted = self.controls.iter().position(|c| c.action == action);
        let handle = wanted.and_then(|i| self.handles.borrow().get(i).copied());
        if let Some(handle) = handle {
            // SAFETY: our own control.
            let _ = unsafe { SetFocus(Some(handle)) };
        }
    }

    fn come_forward(&self) {
        let handle = self.handle.get();
        // SAFETY: our own window. Windows may refuse the front, and then flashes the task bar.
        unsafe {
            let how = if IsIconic(handle).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            let _ = ShowWindow(handle, how);
            let _ = SetForegroundWindow(handle);
        }
    }

    /// Handles messages until the window is closed.
    fn listen(&self) {
        let mut message = MSG::default();
        // SAFETY: a valid out-parameter. An error counts as the end.
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            self.pass_on(&message);
        }
    }

    fn pass_on(&self, message: &MSG) {
        // SAFETY: `message` came from the queue.
        let (before, after) = unsafe {
            let before = GetFocus();
            // This is what makes tab, arrow keys, space, Enter and Escape work.
            if !IsDialogMessageW(self.handle.get(), message).as_bool() {
                let _ = TranslateMessage(message);
                DispatchMessageW(message);
            }
            (before, GetFocus())
        };
        if after != before {
            self.reveal(after);
        }
    }

    fn reveal(&self, handle: HWND) {
        if let Some(control) = self.control(handle) {
            let to = layout::reveal(&control.area, self.scroll.get(), self.visible());
            self.scroll_to(to);
        }
    }

    /// Runs `paint` with the painter, making one first if needed.
    fn paint_with(&self, paint: impl FnOnce(&mut Painter, &Shown) -> Result<()>) {
        let mut painter = self.painter.borrow_mut();
        let result = match &mut *painter {
            Some(painter) => paint(painter, &self.shown.borrow()),
            None => Painter::new(self.scale())
                .and_then(|new| paint(painter.insert(new), &self.shown.borrow())),
        };
        if let Err(error) = result {
            log::write(&format!("settings window, drawing: {error}"));
            // The next time starts afresh.
            *painter = None;
        }
    }

    fn paint(&self) {
        let mut paint = PAINTSTRUCT::default();
        // SAFETY: called for WM_PAINT, and always ended.
        let dc = unsafe { BeginPaint(self.handle.get(), &mut paint) };
        let origin = (
            0.0,
            (self.scroll.get() * self.scale()).round() / self.scale(),
        );
        let client = self.client();
        if client.bottom > 0 {
            self.paint_with(|painter, shown| painter.window(dc, &client, origin, shown));
        }
        // SAFETY: see above.
        let _ = unsafe { EndPaint(self.handle.get(), &paint) };
    }

    fn paint_control(&self, draw: &NMCUSTOMDRAW) -> bool {
        let handle = draw.hdr.hwndFrom;
        let Some(control) = self.control(handle) else {
            return false;
        };
        let state = draw.uItemState;
        let hides_focus = send(handle, WM_QUERYUISTATE, 0, 0) as u32 & UISF_HIDEFOCUS != 0;
        let is_slider = control.kind == Kind::Slider;
        // SAFETY: no preconditions.
        let has_focus = unsafe { GetFocus() } == handle || state.0 & CDIS_FOCUS.0 != 0;
        let look = Look {
            hovered: state.0 & CDIS_HOT.0 != 0,
            pressed: state.0 & CDIS_SELECTED.0 != 0,
            focused: has_focus && !hides_focus,
            track: if is_slider {
                self.track(handle)
            } else {
                (0.0, 0.0)
            },
        };
        let mut whole = RECT::default();
        // SAFETY: a valid out-parameter. The given area can be a part of the control only.
        let _ = unsafe { GetClientRect(handle, &mut whole) };
        let cards = match control.action {
            Action::Scene(Scene::ByTime) => {
                vec![self.card(SceneKind::Day), self.card(SceneKind::Evening)]
            }
            Action::Scene(Scene::Always(scene)) => vec![self.card(scene)],
            _ => Vec::new(),
        };
        self.paint_with(|painter, shown| {
            painter.control(draw.hdc, &whole, control, look, shown, &cards)
        });
        true
    }

    /// Between which places the middle of the slider's knob moves, in layout units.
    fn track(&self, slider: HWND) -> (f32, f32) {
        let (mut channel, mut knob) = (RECT::default(), RECT::default());
        send(slider, TBM_GETCHANNELRECT, 0, &raw mut channel as isize);
        send(slider, TBM_GETTHUMBRECT, 0, &raw mut knob as isize);
        let half = (knob.right - knob.left) as f32 / 2.0;
        let scale = self.scale();
        (
            (channel.left as f32 + half) / scale,
            (channel.right as f32 - half) / scale,
        )
    }

    /// The picture of a scene in the view the user has chosen.
    fn card(&self, scene: SceneKind) -> PathBuf {
        let framing = self.shown.borrow().settings.framing;
        let look = |framing| runout_scene::Look {
            scene,
            framing,
            ..Default::default()
        };
        let file = |framing| {
            let folder = self.board.assets.join(look(framing).folder());
            folder.join("thumb.png")
        };
        let wanted = file(framing);
        if wanted.is_file() {
            wanted
        } else {
            file(Default::default())
        }
    }

    fn scrolled(&self, request: u32) {
        let visible = self.visible();
        let now = self.scroll.get();
        let to = match windows::Win32::UI::WindowsAndMessaging::SCROLLBAR_COMMAND(request as i32) {
            SB_LINEUP => now - SCROLL_STEP,
            SB_LINEDOWN => now + SCROLL_STEP,
            SB_PAGEUP => now - visible * 0.9,
            SB_PAGEDOWN => now + visible * 0.9,
            SB_TOP => 0.0,
            SB_BOTTOM => HEIGHT,
            SB_THUMBTRACK => {
                let mut bar = SCROLLINFO {
                    cbSize: size_of::<SCROLLINFO>() as u32,
                    fMask: SIF_TRACKPOS,
                    ..Default::default()
                };
                // SAFETY: a filled in structure.
                if unsafe { GetScrollInfo(self.handle.get(), SB_VERT, &mut bar) }.is_err() {
                    return;
                }
                bar.nTrackPos as f32 / self.scale()
            }
            _ => return,
        };
        self.scroll_to(to);
    }

    fn dpi_changed(&self, suggested: &RECT) {
        if self.opening.dpi.is_some() {
            return;
        }
        let window = self.handle.get();
        // SAFETY: our own window.
        unsafe {
            self.dpi.set(GetDpiForWindow(window));
            // It holds pictures of the old size.
            self.painter.replace(None);
            let work = work_area(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST));
            let (width, height) = self.outer_size(&work);
            let _ = SetWindowPos(
                window,
                None,
                suggested.left,
                suggested.top.min(work.bottom - height).max(work.top),
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.arrange();
    }

    /// `None` leaves the message to Windows.
    fn handle_message(&self, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        let low = (wparam.0 & 0xFFFF) as u32;
        let high = (wparam.0 >> 16 & 0xFFFF) as u32;
        match message {
            WM_PAINT => self.paint(),
            WM_NOTIFY => {
                // SAFETY: every notification starts with an NMHDR, and this one is an NMCUSTOMDRAW.
                let draw = unsafe {
                    let header = &*(lparam.0 as *const NMHDR);
                    (header.code == NM_CUSTOMDRAW).then(|| &*(lparam.0 as *const NMCUSTOMDRAW))
                }?;
                let is_drawn = match draw.dwDrawStage {
                    // Buttons ask before erasing, and then not again if told to do nothing more.
                    // The slider asks only before painting.
                    CDDS_PREERASE | CDDS_PREPAINT => self.paint_control(draw),
                    _ => false,
                };
                return is_drawn.then_some(LRESULT(CDRF_SKIPDEFAULT as isize));
            }
            WM_COMMAND if low == IDCANCEL.0 as u32 => self.close(),
            WM_COMMAND if low == IDOK.0 as u32 => {
                // Enter does what space does.
                // SAFETY: no preconditions.
                let focus = unsafe { GetFocus() };
                if self.control(focus).is_some_and(|c| c.kind != Kind::Slider) {
                    send(focus, BM_CLICK, 0, 0);
                }
            }
            WM_COMMAND if high == BN_CLICKED => {
                let handle = HWND(lparam.0 as *mut c_void);
                let control = self.control(handle)?;
                self.act(control, handle);
            }
            WM_HSCROLL => {
                let handle = HWND(lparam.0 as *mut c_void);
                let control = self.control(handle)?;
                self.act(control, handle);
            }
            WM_VSCROLL => self.scrolled(low),
            WM_MOUSEWHEEL => {
                let notches = f32::from(high as u16 as i16) / 120.0;
                self.scroll_to(self.scroll.get() - notches * SCROLL_STEP);
            }
            WM_ACTIVATE => {
                // SAFETY: no preconditions.
                let focus = unsafe { GetFocus() };
                if low == WA_INACTIVE && self.control(focus).is_some() {
                    self.last_focus.set(focus);
                }
                if low != WA_INACTIVE {
                    // The user may have been to the Task Manager to change this.
                    self.refresh();
                }
                return None;
            }
            WM_SETFOCUS => {
                let window = self.handle.get();
                let last = self.last_focus.get();
                // SAFETY: a stale handle is not a child, and then the first control gets it.
                unsafe {
                    if IsChild(window, last).as_bool() {
                        let _ = SetFocus(Some(last));
                    } else {
                        let scene = self.shown.borrow().settings.scene;
                        self.focus_on(Action::Scene(scene));
                    }
                }
            }
            WM_GETMINMAXINFO => {
                // Windows would otherwise limit the height to the screen's, which the tests exceed.
                if self.opening.out_of_sight {
                    // SAFETY: for this message `lparam` points at a MINMAXINFO.
                    let limits = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
                    limits.ptMaxTrackSize = POINT { x: 8000, y: 8000 };
                }
            }
            WM_DPICHANGED => {
                // SAFETY: for this message `lparam` points at a RECT.
                self.dpi_changed(unsafe { &*(lparam.0 as *const RECT) });
            }
            WM_CHANGED => self.refresh(),
            WM_COME_FORWARD => self.come_forward(),
            WM_CLOSE => self.close(),
            WM_GETOBJECT => return self.readers.get()?.answer(wparam, lparam),
            WM_DESTROY => {
                if let Some(readers) = self.readers.get() {
                    readers.leave();
                }
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

    fn close(&self) {
        if !self.choosing.get() {
            // SAFETY: our own window, on its own thread.
            let _ = unsafe { DestroyWindow(self.handle.get()) };
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let handle = self.handle.get();
        if !handle.is_invalid() {
            // Opening failed half-way.
            // SAFETY: our own window, on its own thread, before the memory it points at is freed.
            let _ = unsafe { DestroyWindow(handle) };
        }
    }
}

fn destroy_icon(icon: HICON) {
    if !icon.is_invalid() {
        // SAFETY: only given icons made by `LoadIconMetric`, which nobody uses any more.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyIcon(icon) };
    }
}

unsafe extern "system" fn procedure(
    handle: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        // SAFETY: for this message `lparam` points at a CREATESTRUCTW that holds our pointer.
        unsafe {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(handle, GWLP_USERDATA, create.lpCreateParams as isize);
        }
    }
    // SAFETY: null before WM_NCCREATE, otherwise the box from `Window::open`, which outlives the
    // window. All that changes in it is in cells, so nested calls are fine.
    let window = unsafe { (GetWindowLongPtrW(handle, GWLP_USERDATA) as *const Window).as_ref() };
    if let Some(window) = window {
        if message == WM_NCCREATE {
            window.handle.set(handle);
        }
        if message == WM_NCDESTROY {
            for kind in [ICON_SMALL, ICON_BIG] {
                destroy_icon(HICON(
                    send(handle, WM_SETICON, kind as usize, 0) as *mut c_void
                ));
            }
            window.handle.set(HWND::default());
            // SAFETY: no preconditions; ends `listen`.
            unsafe { PostQuitMessage(0) };
        } else if let Some(result) = window.handle_message(message, wparam, lparam) {
            return result;
        }
    }
    // SAFETY: forwards the original arguments.
    unsafe { DefWindowProcW(handle, message, wparam, lparam) }
}
