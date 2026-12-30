//! The window that carries the snow: one per monitor, above everything, never clickable or focusable.

use crate::draw::DrawList;
use crate::gpu::{FORMAT, Renderer, create_instance};
use crate::windows_scan::Monitor;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
use std::error::Error;
use std::num::NonZeroIsize;
use windows::Win32::Foundation::{COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HTTRANSPARENT, LWA_ALPHA, MA_NOACTIVATE,
    RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SetLayeredWindowAttributes, SetPropW, ShowWindow,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSEXW, WNDPROC, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

/// A window that is destroyed when dropped, including during a panic.
pub struct OwnedWindow(HWND);

impl OwnedWindow {
    pub fn handle(&self) -> HWND {
        self.0
    }

    /// Takes over a window created on this thread.
    pub fn new(handle: HWND) -> Self {
        Self(handle)
    }
}

impl Drop for OwnedWindow {
    fn drop(&mut self) {
        // SAFETY: this type owns the window, and lives on the thread that created it.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

pub fn module() -> windows::core::Result<HINSTANCE> {
    // SAFETY: no name means this program, which is always loaded.
    Ok(unsafe { GetModuleHandleW(None) }?.into())
}

/// Registering the same name twice fails harmlessly; creating the window then uses the first one.
pub fn register_class(name: PCWSTR, procedure: WNDPROC) -> windows::core::Result<()> {
    let class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: procedure,
        hInstance: module()?,
        lpszClassName: name,
        ..Default::default()
    };
    // SAFETY: the structure is filled in and the name is a static string.
    unsafe { RegisterClassExW(&class) };
    Ok(())
}

pub struct Overlay {
    // Fields drop in order: the surface must go before the window it draws to.
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
    window: OwnedWindow,
    shown: bool,
}

impl Overlay {
    /// Starts hidden.
    pub fn new(monitor: &Monitor) -> Result<Self, Box<dyn Error>> {
        let window = create_window(monitor)?;
        let instance = create_instance();
        let id = NonZeroIsize::new(window.handle().0 as isize).ok_or("no window handle")?;
        // SAFETY: the window outlives the surface, because `Overlay` drops the surface first.
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(RawDisplayHandle::Windows(WindowsDisplayHandle::new())),
                raw_window_handle: RawWindowHandle::Win32(Win32WindowHandle::new(id)),
            })
        }?;
        let (width, height) = (monitor.rect.width() as u32, monitor.rect.height() as u32);
        let (renderer, adapter) = Renderer::new(&instance, Some(&surface), width, height)?;
        let mut config = surface
            .get_default_config(&adapter, width, height)
            .ok_or("the graphics adapter cannot draw to this window")?;
        config.format = FORMAT;
        config.present_mode = wgpu::PresentMode::Fifo;
        config.alpha_mode = wgpu::CompositeAlphaMode::PreMultiplied;
        surface.configure(&renderer.device, &config);
        Ok(Self {
            surface,
            config,
            renderer,
            window,
            shown: false,
        })
    }

    pub fn handle(&self) -> HWND {
        self.window.handle()
    }

    pub fn adapter_name(&self) -> &str {
        &self.renderer.adapter_name
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    pub fn set_shown(&mut self, shown: bool) {
        if self.shown != shown {
            let command = if shown { SW_SHOWNOACTIVATE } else { SW_HIDE };
            // SAFETY: the window is alive and belongs to this thread.
            let _ = unsafe { ShowWindow(self.handle(), command) };
            self.shown = shown;
        }
    }

    /// Waits until the display can take another frame. `None` means skip this one.
    pub fn next_frame(&self) -> Result<Option<wgpu::SurfaceTexture>, Box<dyn Error>> {
        use wgpu::CurrentSurfaceTexture as Current;
        match self.surface.get_current_texture() {
            Current::Success(texture) | Current::Suboptimal(texture) => Ok(Some(texture)),
            Current::Timeout | Current::Occluded => Ok(None),
            Current::Outdated => {
                self.surface.configure(&self.renderer.device, &self.config);
                Ok(None)
            }
            Current::Lost => Err("the drawing surface was lost".into()),
            Current::Validation => Err("the drawing surface was rejected".into()),
        }
    }

    pub fn present(&mut self, frame: wgpu::SurfaceTexture, list: &DrawList) {
        self.renderer.upload(list);
        let view = frame.texture.create_view(&Default::default());
        let mut encoder = self
            .renderer
            .device
            .create_command_encoder(&Default::default());
        self.renderer.draw(&mut encoder, &view, list);
        self.renderer.queue.submit([encoder.finish()]);
        // Presenting while the GPU still draws makes Windows queue the frame at about twice the processor cost.
        // The scene takes well under a frame, so waiting here is cheap. A lost device shows up on the next frame.
        let _ = self
            .renderer
            .device
            .poll(wgpu::PollType::wait_indefinitely());
        self.renderer.queue.present(frame);
    }

    /// The same drawing as an image, for checking without looking at the screen.
    pub fn read_back(&mut self, list: &DrawList) -> Result<Vec<u8>, Box<dyn Error>> {
        self.renderer
            .read_back(list, self.config.width, self.config.height)
    }
}

fn create_window(monitor: &Monitor) -> windows::core::Result<OwnedWindow> {
    const CLASS: PCWSTR = w!("RunoutSnowOverlay");
    register_class(CLASS, Some(overlay_procedure))?;
    // Layered plus transparent is what lets clicks through to other programs' windows.
    let ex_style = WS_EX_LAYERED
        | WS_EX_TRANSPARENT
        | WS_EX_NOACTIVATE
        | WS_EX_TOOLWINDOW
        | WS_EX_TOPMOST
        | WS_EX_NOREDIRECTIONBITMAP;
    let rect = monitor.rect;
    // SAFETY: the class is registered, its name and the title are static strings, and no pointer is passed on.
    let window = OwnedWindow::new(unsafe {
        CreateWindowExW(
            ex_style,
            CLASS,
            w!("Runout snow"),
            WS_POPUP,
            rect.left,
            rect.top,
            rect.width(),
            rect.height(),
            None,
            None,
            Some(module()?),
            None,
        )
    }?);
    // SAFETY: the window is alive and belongs to this thread; the property holds a plain number.
    unsafe {
        SetLayeredWindowAttributes(window.handle(), COLORREF(0), 255, LWA_ALPHA)?;
        // Without this mark the shell may treat a monitor-sized window as a full-screen app and drop the
        // taskbar behind other windows.
        SetPropW(
            window.handle(),
            w!("NonRudeHWND"),
            Some(HANDLE(std::ptr::without_provenance_mut(1))),
        )?;
    }
    Ok(window)
}

unsafe extern "system" fn overlay_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // SAFETY: passes on exactly what Windows delivered.
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}
