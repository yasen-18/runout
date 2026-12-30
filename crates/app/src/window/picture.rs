//! A picture of the settings window with invented music, for looking at it without disturbing
//! anyone. The window is real but beside all screens.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use runout_desktop::win;
use runout_scene::Picture;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, PW_RENDERFULLCONTENT, SW_SHOWNOACTIVATE, ShowWindow,
};

use super::{Opening, Window};
use crate::board::{Board, Playing};

type Error = Box<dyn std::error::Error + Send + Sync>;

/// Long enough for Windows to compose the first picture.
const SETTLE: Duration = Duration::from_millis(600);

pub fn take(board: Arc<Board>, dpi: u32, file: &Path) -> Result<(), Error> {
    board.set_playing(invented());
    let opening = Opening {
        out_of_sight: true,
        dpi: Some(dpi),
    };
    let window = Window::open(board, opening)?;
    let handle = window.handle.get();
    // SAFETY: our own window.
    let _ = unsafe { ShowWindow(handle, SW_SHOWNOACTIVATE) };
    let end = Instant::now() + SETTLE;
    while Instant::now() < end {
        win::pump(None, 50);
    }
    let (size, pixels) = capture(handle)?;
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    runout_scene::image::save_png(file, size, &pixels)
}

pub(super) fn invented() -> Playing {
    const SIDE: u32 = 480;
    let pixels = (0..SIDE * SIDE).flat_map(|i| {
        let (x, y) = ((i % SIDE) as f32, (i / SIDE) as f32);
        let height = y / SIDE as f32;
        let is_moon = (x - 320.0).hypot(y - 150.0) < 62.0;
        let is_hill = y > 330.0 + 40.0 * (x / 70.0).sin();
        let [r, g, b] = match (is_moon, is_hill) {
            (_, true) => [38.0, 52.0, 60.0],
            (true, _) => [250.0, 226.0, 178.0],
            _ => [96.0 + 130.0 * height, 74.0 + 60.0 * height, 110.0],
        };
        [r as u8, g as u8, b as u8, 255]
    });
    Playing {
        source: Some("Spotifast".into()),
        title: "Paper Lanterns".into(),
        artist: "The Night Porters".into(),
        cover: Picture::new(SIDE, SIDE, pixels.collect()).map(Arc::new),
        photo_failed: false,
    }
}

/// The window with its title bar, blue first, top row first.
fn capture(window: HWND) -> Result<((u32, u32), Vec<u8>), Error> {
    // SAFETY: every handle is made here and given back; the pixel buffer has the size that the
    // header describes.
    unsafe {
        let mut place = RECT::default();
        GetWindowRect(window, &mut place)?;
        let (width, height) = (place.right - place.left, place.bottom - place.top);
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let old = SelectObject(memory, bitmap.into());
        let printed = PrintWindow(window, memory, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT));
        SelectObject(memory, old);
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative for the top row first.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        let rows = GetDIBits(
            memory,
            bitmap,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut header,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        if !printed.as_bool() || rows != height {
            return Err("Windows did not give a picture of the window".into());
        }
        // Without the invisible edges by which other windows are resized.
        let mut seen = RECT::default();
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut seen).cast(),
            size_of::<RECT>() as u32,
        )?;
        let row = width as usize * 4;
        let columns = (seen.left - place.left) as usize * 4..(seen.right - place.left) as usize * 4;
        let visible = pixels
            .chunks_exact(row)
            .take((seen.bottom - place.top) as usize)
            .skip((seen.top - place.top) as usize);
        let mut cut: Vec<u8> = visible
            .flat_map(|row| &row[columns.clone()])
            .copied()
            .collect();
        for pixel in cut.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        let size = (seen.right - seen.left, seen.bottom - seen.top);
        Ok(((size.0 as u32, size.1 as u32), cut))
    }
}
