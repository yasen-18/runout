//! Title and artist, drawn once per change with DirectWrite.

use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory,
    ID2D1Factory,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_READING_DIRECTION_RIGHT_TO_LEFT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapCacheOnLoad,
};
use windows::core::w;
use windows_numerics::Vector2;

use crate::Error;
use crate::motion::Words;

/// Blurring thin letters leaves little of them, so the edge is made this much stronger.
const EDGE_STRENGTH: f32 = 4.5;

/// Sizes in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub width: u32,
    pub height: u32,
    pub title: f32,
    pub artist: f32,
    /// How solid the letters are: title and artist.
    pub strength: (f32, f32),
    /// Free space on every side for the soft dark edge that makes text readable on any wallpaper.
    /// 0 draws no such edge.
    pub margin: u32,
}

impl Style {
    /// Sized from the screen, so it reads the same at any resolution.
    pub fn for_screen(size: (u32, u32)) -> Self {
        let title = (size.1 as f32 * 0.0185).max(12.0);
        let artist = (size.1 as f32 * 0.0150).max(10.0);
        let width = (size.1 as f32 * 0.62).min(size.0 as f32 * 0.8) as u32;
        Self {
            width: width.max(1),
            height: (title_height(title) + title_height(artist)).ceil() as u32,
            title,
            artist,
            strength: (0.82, 0.56),
            margin: 0,
        }
    }

    /// The same sizes, for text over a wallpaper nobody knows.
    pub fn over_wallpaper(size: (u32, u32)) -> Self {
        let room = Self::for_screen(size);
        let margin = (room.title * 0.8).ceil() as u32;
        Self {
            width: room.width + 2 * margin,
            height: room.height + 2 * margin,
            strength: (1.0, 0.9),
            margin,
            ..room
        }
    }
}

/// Tall enough for scripts with marks above and below.
fn title_height(font: f32) -> f32 {
    font * 1.55
}

/// Draws words. Making one takes longer than drawing the text, so keep it.
pub struct Writer {
    imaging: IWICImagingFactory,
    writer: IDWriteFactory,
    drawing: ID2D1Factory,
}

// SAFETY: none of the three belongs to a thread. DirectWrite's shared factory and the imaging factory
// may be used from any thread, and the "single-threaded" Direct2D factory only asks not to be used by
// two at once. `Writer` is not `Sync`, so one thread at a time has it.
unsafe impl Send for Writer {}

impl Writer {
    pub fn new() -> Result<Self, Error> {
        let imaging = crate::image::factory()?;
        // SAFETY: no preconditions beyond COM being available, which `imaging` shows.
        let (writer, drawing) = unsafe {
            (
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
            )
        };
        Ok(Self {
            imaging,
            writer,
            drawing,
        })
    }

    /// How much of each pixel is text, one byte each, top row first.
    pub fn rasterise(&self, words: &Words, style: &Style) -> Result<Vec<u8>, Error> {
        let (width, height) = (style.width, style.height);
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        let title = tidy(&words.title);
        let artist = tidy(&words.artist);
        if !(title.is_empty() && artist.is_empty()) {
            let margin = style.margin as f32;
            let split = title_height(style.title);
            // SAFETY: plain COM calls on live objects that all stay on this thread; every structure
            // passed by reference outlives its call.
            unsafe {
                let bitmap = self.imaging.CreateBitmap(
                    width,
                    height,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapCacheOnLoad,
                )?;
                let target = self.drawing.CreateWicBitmapRenderTarget(
                    &bitmap,
                    &D2D1_RENDER_TARGET_PROPERTIES {
                        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        ..Default::default()
                    },
                )?;
                target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                target.BeginDraw();
                target.Clear(None);
                for (text, font, weight, strength, top) in [
                    (
                        &title,
                        style.title,
                        DWRITE_FONT_WEIGHT_SEMI_BOLD,
                        style.strength.0,
                        margin,
                    ),
                    (
                        &artist,
                        style.artist,
                        DWRITE_FONT_WEIGHT_NORMAL,
                        style.strength.1,
                        margin + split,
                    ),
                ] {
                    if text.is_empty() {
                        continue;
                    }
                    let layout = line(
                        &self.writer,
                        text,
                        font,
                        weight,
                        width as f32 - 2.0 * margin,
                    )?;
                    let colour = D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: strength,
                    };
                    let brush = target.CreateSolidColorBrush(&colour, None)?;
                    let origin = Vector2 { X: margin, Y: top };
                    target.DrawTextLayout(origin, &layout, &brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
                }
                target.EndDraw(None, None)?;
                bitmap.CopyPixels(std::ptr::null(), width * 4, &mut pixels)?;
            }
        }
        Ok(pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[3])
            .collect())
    }
}

/// Text and the soft edge around it, two bytes a pixel.
pub fn with_edge(text: &[u8], style: &Style) -> Vec<u8> {
    let width = style.width as usize;
    // Three passes of a plain average come close to a true blur.
    let reach = (style.margin / 5).max(1) as usize;
    let mut edge: Vec<f32> = text.iter().map(|value| f32::from(*value)).collect();
    for _ in 0..3 {
        edge = blurred(&edge, width, reach);
    }
    text.iter()
        .zip(edge)
        .flat_map(|(text, edge)| [*text, (edge * EDGE_STRENGTH).min(255.0) as u8])
        .collect()
}

/// Averages over `2 * reach + 1` pixels in both directions. Beyond the picture is nothing.
fn blurred(pixels: &[f32], width: usize, reach: usize) -> Vec<f32> {
    let height = pixels.len() / width;
    let share = 1.0 / (2 * reach + 1) as f32;
    let line = |at: usize, length: usize, value: &dyn Fn(usize) -> f32| {
        let near = at.saturating_sub(reach)..(at + reach + 1).min(length);
        near.map(value).sum::<f32>() * share
    };
    let across: Vec<f32> = (0..pixels.len())
        .map(|i| line(i % width, width, &|x| pixels[i - i % width + x]))
        .collect();
    (0..pixels.len())
        .map(|i| line(i / width, height, &|y| across[y * width + i % width]))
        .collect()
}

/// One line, centred, ending in an ellipsis if it does not fit.
fn line(
    writer: &IDWriteFactory,
    text: &str,
    font: f32,
    weight: DWRITE_FONT_WEIGHT,
    width: f32,
) -> Result<IDWriteTextLayout, Error> {
    let text_units: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: plain COM calls on live objects; strings and structures outlive the calls.
    unsafe {
        // Scripts missing from this font come from the system's fallback fonts. Before Windows 11
        // the whole font falls back.
        let format = writer.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            font,
            w!(""),
        )?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        if reads_right_to_left(text) {
            format.SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT)?;
        }
        let ellipsis = writer.CreateEllipsisTrimmingSign(&format)?;
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            ..Default::default()
        };
        format.SetTrimming(&trimming, &ellipsis)?;
        Ok(writer.CreateTextLayout(&text_units, &format, width, title_height(font))?)
    }
}

/// One line without control characters, short enough to lay out quickly.
fn tidy(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .take(300)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Decided by the first letter, as in the Unicode rules for plain text.
fn reads_right_to_left(text: &str) -> bool {
    text.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| {
            matches!(u32::from(c),
                0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(title: &str, artist: &str) -> (Style, Vec<u8>) {
        let style = Style::for_screen((1920, 1200));
        let words = Words {
            title: title.into(),
            artist: artist.into(),
        };
        (
            style,
            Writer::new()
                .and_then(|writer| writer.rasterise(&words, &style))
                .expect("text"),
        )
    }

    /// First and last column with text.
    fn extent(style: &Style, pixels: &[u8]) -> Option<(usize, usize)> {
        let width = style.width as usize;
        let used = |x: &usize| {
            pixels
                .iter()
                .skip(*x)
                .step_by(width)
                .any(|value| *value > 40)
        };
        Some(((0..width).find(used)?, (0..width).rev().find(used)?))
    }

    #[test]
    fn direction_follows_the_first_letter() {
        assert!(reads_right_to_left("שלום"));
        assert!(reads_right_to_left("12. مرحبا world"));
        assert!(!reads_right_to_left("Hello שלום"));
        assert!(!reads_right_to_left("Здравей"));
        assert!(!reads_right_to_left("42"));
    }

    #[test]
    fn titles_become_one_line() {
        assert_eq!(tidy("  one\r\ntwo\t"), "one  two");
        assert_eq!(tidy(&"x".repeat(5000)).len(), 300);
    }

    #[test]
    fn short_text_is_centred_and_nothing_draws_nothing() {
        let (style, pixels) = draw("Tea", "");
        let (left, right) = extent(&style, &pixels).expect("some text");
        assert!((left + right).abs_diff(style.width as usize) < 8);
        let (style, pixels) = draw(" ", "");
        assert_eq!(extent(&style, &pixels), None);
        assert_eq!(pixels.len(), (style.width * style.height) as usize);
    }

    #[test]
    fn the_dark_edge_surrounds_the_text_and_fades_out_in_time() {
        let style = Style::over_wallpaper((1920, 1200));
        let words = Words {
            title: "wide words ".repeat(40),
            artist: "Somebody".into(),
        };
        let writer = Writer::new().expect("writer");
        let text = writer.rasterise(&words, &style).expect("text");
        let both = with_edge(&text, &style);
        assert_eq!(both.len(), text.len() * 2);
        let width = style.width as usize;
        let strongest = |at: &dyn Fn(usize, usize) -> bool| {
            let pixels = both.as_chunks::<2>().0.iter().enumerate();
            let there = pixels.filter(|(i, _)| at(i % width, i / width));
            there.map(|(_, pixel)| pixel[1]).max()
        };
        let last = (width - 1, style.height as usize - 1);
        let rim = strongest(&|x, y| x == 0 || y == 0 || x == last.0 || y == last.1);
        assert!(rim < Some(12), "cut off at the rim: {rim:?}");
        let solid = both
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|pixel| pixel[0] > 200);
        assert!(solid.clone().count() > 100);
        let weakest = solid.map(|pixel| pixel[1]).min();
        assert!(weakest > Some(90), "{weakest:?}");
    }

    #[test]
    fn long_text_is_cut_with_an_ellipsis_in_both_directions() {
        for word in ["window ", "חלון "] {
            let (style, long) = draw(&word.repeat(60), "");
            let (left, right) = extent(&style, &long).expect("some text");
            assert!(right - left > style.width as usize * 9 / 10);
            // The dots sit at the end of the line: right for left-to-right text, left otherwise.
            // Dots leave the upper half of the line empty.
            let line = title_height(style.title) as usize;
            let width = style.width as usize;
            let columns = if word.is_ascii() {
                right - 6..right
            } else {
                left..left + 6
            };
            let above = (0..line / 2).any(|y| columns.clone().any(|x| long[y * width + x] > 40));
            assert!(!above, "no dots at the end of {word:?}");
        }
    }

    #[test]
    fn other_scripts_find_a_font() {
        for title in ["Вечерна стая", "夜の部屋", "غرفة المساء", "저녁 방"]
        {
            let (style, pixels) = draw(title, "");
            assert!(extent(&style, &pixels).is_some(), "{title}");
        }
    }
}
