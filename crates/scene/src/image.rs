//! Reading and writing pictures with the Windows imaging component.

use std::marker::PhantomData;
use std::path::Path;

use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    GUID_WICPixelFormat32bppPBGRA, GUID_WICPixelFormat32bppRGBA, IWICFormatConverter,
    IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapEncoderNoCache,
    WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
    WICRect,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage, IStream,
};
use windows::core::{GUID, HSTRING};

use crate::Error;
use crate::state::Picture;

/// Pictures from other programs and the web may claim any size; unpacking takes time and memory.
const MOST_PIXELS: u64 = 64_000_000;

pub(crate) fn factory() -> Result<IWICImagingFactory, Error> {
    // SAFETY: no preconditions. Keeps COM usable on threads that never initialised it, without
    // changing how the caller's own thread is set up. Deliberately never undone.
    unsafe { CoIncrementMTAUsage() }?;
    // SAFETY: COM is available, see above; the class and interface match.
    Ok(unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }?)
}

/// A picture file in memory, unpacked a few rows at a time.
pub struct Rows<'a> {
    source: IWICFormatConverter,
    pub width: u32,
    pub height: u32,
    /// The decoder reads from here for as long as it lives.
    _file: PhantomData<&'a [u8]>,
}

impl<'a> Rows<'a> {
    pub fn open(file: &'a [u8]) -> Result<Self, Error> {
        Self::open_as(file, &GUID_WICPixelFormat32bppRGBA)
    }

    fn open_as(file: &'a [u8], format: &GUID) -> Result<Self, Error> {
        let factory = factory()?;
        // SAFETY: plain COM calls on live objects; the output variables are valid. `file` is only
        // read, and stays borrowed until the decoder is gone.
        unsafe {
            let stream = factory.CreateStream()?;
            stream.InitializeFromMemory(file)?;
            let decoder = factory.CreateDecoderFromStream(
                &stream,
                std::ptr::null(),
                WICDecodeMetadataCacheOnDemand,
            )?;
            let source = factory.CreateFormatConverter()?;
            source.Initialize(
                &decoder.GetFrame(0)?,
                format,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            let (mut width, mut height) = (0, 0);
            source.GetSize(&mut width, &mut height)?;
            Ok(Self {
                source,
                width,
                height,
                _file: PhantomData,
            })
        }
    }

    /// Fills `rows` with straight (not premultiplied) RGBA from row `y` on. Fast only when read
    /// from top to bottom.
    pub fn read(&self, y: u32, rows: &mut [u8]) -> Result<(), Error> {
        let stride = self.width.checked_mul(4).ok_or("picture too wide")?;
        let count = rows.len() / stride as usize;
        if !rows.len().is_multiple_of(stride as usize) || y as usize + count > self.height as usize
        {
            return Err("asked for rows outside the picture".into());
        }
        let part = WICRect {
            X: 0,
            Y: y as i32,
            Width: self.width as i32,
            Height: count as i32,
        };
        // SAFETY: the rectangle lies inside the picture and the buffer holds exactly its rows.
        unsafe { self.source.CopyPixels(&part, stride, rows) }?;
        Ok(())
    }
}

/// Size and straight (not premultiplied) RGBA, top row first.
pub fn load(path: &Path) -> Result<(u32, u32, Vec<u8>), Error> {
    let named = |error: Error| format!("{}: {error}", path.display());
    let file = std::fs::read(path).map_err(|error| named(error.into()))?;
    let rows = Rows::open(&file).map_err(named)?;
    let mut pixels = vec![0; rows.width as usize * rows.height as usize * 4];
    rows.read(0, &mut pixels).map_err(named)?;
    Ok((rows.width, rows.height, pixels))
}

/// Unpacks a cover in any format Windows knows, shrunk so that no side is longer than `longest`.
/// See-through parts become white paper.
pub fn decode(file: &[u8], longest: u32) -> Result<Picture, Error> {
    unpack(file, longest)?.on_paper()
}

/// The same for a file from Spotify's own app. That hands over the cover on a larger ground, with
/// its own name below; only the cover is kept. Any other picture stays whole.
pub fn decode_branded(file: &[u8], longest: u32) -> Result<Picture, Error> {
    let whole = unpack(file, longest)?;
    match whole.cover_on_ground() {
        Some(part) => whole.cut(part).on_paper(),
        None => whole.on_paper(),
    }
}

/// Premultiplied, blue first.
struct Unpacked {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

fn unpack(file: &[u8], longest: u32) -> Result<Unpacked, Error> {
    // The scaler gives blue first whatever it is fed, so ask for that order everywhere.
    let rows = Rows::open_as(file, &GUID_WICPixelFormat32bppPBGRA)?;
    let (width, height) = (rows.width, rows.height);
    if u64::from(width) * u64::from(height) > MOST_PIXELS {
        return Err(format!("{width}x{height} is too large").into());
    }
    let (width, height) = shrunk((width, height), longest);
    let mut pixels = vec![0; width as usize * height as usize * 4];
    if (width, height) == (rows.width, rows.height) {
        rows.read(0, &mut pixels)?;
    } else {
        // SAFETY: plain COM calls on live objects. The buffer holds the whole scaled picture, and
        // `rows` keeps the file in memory until after the copy.
        unsafe {
            let scaler = factory()?.CreateBitmapScaler()?;
            scaler.Initialize(&rows.source, width, height, WICBitmapInterpolationModeFant)?;
            scaler.CopyPixels(std::ptr::null(), width * 4, &mut pixels)?;
        }
    }
    Ok(Unpacked {
        width: width as usize,
        height: height as usize,
        pixels,
    })
}

impl Unpacked {
    fn on_paper(mut self) -> Result<Picture, Error> {
        for pixel in self.pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            let paper = 255 - pixel[3];
            for value in pixel {
                *value = value.saturating_add(paper);
            }
        }
        Picture::new(self.width as u32, self.height as u32, self.pixels)
            .ok_or_else(|| "an empty picture".into())
    }

    fn row(&self, y: usize) -> &[[u8; 4]] {
        &self.pixels.as_chunks::<4>().0[y * self.width..][..self.width]
    }

    /// Left, top, width and height.
    fn cover_on_ground(&self) -> Option<[usize; 4]> {
        let is_clear = |pixel: &[u8; 4]| pixel[3] < 128;
        if !is_clear(self.row(self.height.checked_sub(1)?).first()?) {
            return self.cover_on_painted_ground();
        }
        let is_bare = |y: &usize| self.row(*y).iter().all(is_clear);
        let top = (0..self.height).find(|y| !is_bare(y))?;
        let bottom = (top..self.height).find(is_bare)?;
        let (mut left, mut right) = (self.width, 0);
        for y in top..bottom {
            left = left.min(self.row(y).iter().position(|p| !is_clear(p))?);
            right = right.max(self.row(y).iter().rposition(|p| !is_clear(p))? + 1);
        }
        let size = [right - left, bottom - top];
        let is_square = size[0].abs_diff(size[1]) * 20 <= size[0];
        (is_square && size[0] * 2 >= self.width).then_some([left, top, size[0], size[1]])
    }

    /// Where nothing is clear, a cover cannot be told from a ground of its colour. So this only
    /// knows the one size that Spotify uses, and looks whether everything around is plain.
    fn cover_on_painted_ground(&self) -> Option<[usize; 4]> {
        const WHOLE: usize = 300;
        const COVER: [usize; 4] = [33, 0, 234, 234];
        /// Lossy files do not keep a plain ground quite plain, least of all beside the cover.
        const CLOSE: u8 = 10;
        const EDGE: usize = 3;
        if (self.width, self.height) != (WHOLE, WHOLE) {
            return None;
        }
        let ground = self.row(WHOLE - 1)[0];
        let is_ground = |pixel: &[u8; 4]| {
            let mut pairs = pixel.iter().zip(&ground);
            pairs.all(|(a, b)| a.abs_diff(*b) <= CLOSE)
        };
        let [left, _, width, height] = COVER;
        let sides = |y: usize| {
            let row = self.row(y);
            let beside = row[..left - EDGE].iter();
            beside.chain(&row[left + width + EDGE..]).all(is_ground)
        };
        let has_name = (height + EDGE..WHOLE).any(|y| !self.row(y).iter().all(is_ground));
        let has_gap = self.row(height + EDGE).iter().all(is_ground);
        ((0..WHOLE).all(sides) && has_gap && has_name).then_some(COVER)
    }

    fn cut(&self, [left, top, width, height]: [usize; 4]) -> Self {
        let rows = (top..top + height).flat_map(|y| &self.row(y)[left..][..width]);
        Self {
            width,
            height,
            pixels: rows.flatten().copied().collect(),
        }
    }
}

fn shrunk((width, height): (u32, u32), longest: u32) -> (u32, u32) {
    let side = width.max(height);
    if side <= longest {
        return (width, height);
    }
    let shrink = |length: u32| {
        let scaled = u64::from(length) * u64::from(longest) / u64::from(side);
        (scaled as u32).max(1)
    };
    (shrink(width), shrink(height))
}

/// Writes display-encoded BGRA rows, top first.
pub fn save_png(path: &Path, size: (u32, u32), bgra: &[u8]) -> Result<(), Error> {
    let row = size.0.checked_mul(4).ok_or("picture too wide")?;
    if bgra.len() as u64 != u64::from(row) * u64::from(size.1) {
        return Err("picture size and data do not match".into());
    }
    let factory = factory()?;
    let name = HSTRING::from(path);
    // SAFETY: plain COM calls on live objects; `name`, `format` and the output variables outlive
    // them, and the data was checked to be `size.1` rows of `row` bytes.
    unsafe {
        let stream = factory.CreateStream()?;
        stream.InitializeFromFilename(&name, GENERIC_WRITE.0)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(
            &windows::core::Interface::cast::<IStream>(&stream)?,
            WICBitmapEncoderNoCache,
        )?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or("no PNG frame")?;
        frame.Initialize(None)?;
        frame.SetSize(size.0, size.1)?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format)?;
        if format != GUID_WICPixelFormat32bppBGRA {
            return Err("PNG writer refused the pixel format".into());
        }
        frame.WritePixels(size.1, row, bgra)?;
        frame.Commit()?;
        encoder.Commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PNG file with one colour, given as BGRA.
    fn png(name: &str, size: (u32, u32), colour: [u8; 4]) -> Vec<u8> {
        let path = std::env::temp_dir().join(format!("runout-{}-{name}.png", std::process::id()));
        let pixels = colour.repeat(size.0 as usize * size.1 as usize);
        file_of(&path, size, &pixels)
    }

    fn file_of(path: &Path, size: (u32, u32), bgra: &[u8]) -> Vec<u8> {
        save_png(path, size, bgra).expect("written");
        let file = std::fs::read(path).expect("read back");
        std::fs::remove_file(path).expect("removed");
        file
    }

    #[test]
    fn small_covers_keep_their_size_and_colour_order() {
        let cover = decode(&png("small", (3, 2), [10, 20, 30, 255]), 1024).expect("a picture");
        assert_eq!(cover.size(), (3, 2));
        assert_eq!(cover.pixels()[..4], [30, 20, 10, 255]);
    }

    #[test]
    fn large_covers_shrink_and_keep_their_shape() {
        let cover = decode(&png("large", (200, 100), [10, 20, 30, 255]), 64).expect("a picture");
        assert_eq!(cover.size(), (64, 32));
        assert_eq!(cover.pixels()[..4], [30, 20, 10, 255]);
        assert_eq!(shrunk((5000, 1), 1024), (1024, 1));
    }

    #[test]
    fn clear_parts_become_white() {
        let clear = decode(&png("clear", (2, 2), [0, 0, 0, 0]), 1024).expect("a picture");
        assert_eq!(clear.pixels(), [255; 16]);
        let half = decode(&png("half", (1, 1), [0, 0, 0, 128]), 1024).expect("a picture");
        assert_eq!(half.pixels(), [127, 127, 127, 255]);
    }

    const CLEAR: [u8; 4] = [0; 4];
    const WHITE: [u8; 4] = [255; 4];

    /// Takes the cover off a picture of this size, given as BGRA.
    fn branded(name: &str, side: usize, pixel: impl Fn(usize, usize) -> [u8; 4]) -> Picture {
        let path = std::env::temp_dir().join(format!("runout-{}-{name}.png", std::process::id()));
        let pixels: Vec<u8> = (0..side * side)
            .flat_map(|i| pixel(i % side, i / side))
            .collect();
        let file = file_of(&path, (side as u32, side as u32), &pixels);
        decode_branded(&file, 1024).expect("a picture")
    }

    /// 300 x 300 with a cover of 234 at (33, 0), and below it something like a name.
    fn framed(name: &str, ground: [u8; 4], cover: impl Fn(usize, usize) -> [u8; 4]) -> Picture {
        branded(name, 300, |x, y| match (x, y) {
            (33..267, 0..234) => cover(x - 33, y),
            (100..200, 255..280) if x % 7 < 4 => [96, 215, 30, 255],
            _ => ground,
        })
    }

    #[test]
    fn a_cover_is_taken_off_its_ground() {
        for (name, ground) in [
            ("clear", CLEAR),
            ("white", WHITE),
            ("black", [0, 0, 0, 255]),
        ] {
            let colourful = |x: usize, y: usize| [90, y as u8, x as u8, 255];
            let cover = framed(&format!("ground-{name}"), ground, colourful);
            assert_eq!(cover.size(), (234, 234), "{name}");
            assert_eq!(cover.pixels()[..4], [0, 0, 90, 255]);
            assert_eq!(cover.pixels()[234 * 234 * 4 - 4..], [233, 233, 90, 255]);
        }
    }

    #[test]
    fn white_covers_are_taken_off_whole() {
        for (name, ground) in [("clear", CLEAR), ("white", WHITE)] {
            let band = |_, y| if y < 40 { [0, 0, 0, 255] } else { WHITE };
            let border = |x: usize, y: usize| match (x, y) {
                (30..204, 30..204) => [7, 8, 9, 255],
                _ => WHITE,
            };
            let band = framed(&format!("band-{name}"), ground, band);
            assert_eq!(band.size(), (234, 234), "{name}");
            let border = framed(&format!("border-{name}"), ground, border);
            assert_eq!(border.size(), (234, 234), "{name}");
            assert_eq!(border.pixels()[..4], WHITE);
        }
    }

    #[test]
    fn a_cover_that_fills_its_picture_stays_whole() {
        let plain = branded("plain", 300, |_, _| [9, 9, 9, 255]);
        assert_eq!(plain.size(), (300, 300));
        assert_eq!(branded("dot", 1, |_, _| WHITE).size(), (1, 1));
        assert_eq!(branded("nothing", 4, |_, _| CLEAR).size(), (4, 4));
        let full = branded("full", 300, |x, y| [7, y as u8, x as u8, 255]);
        assert_eq!(full.size(), (300, 300));
        // Its plain border belongs to it, as there is no name below.
        let border = branded("own-border", 300, |x, y| match (x, y) {
            (40..260, 40..260) => [1, 2, 3, 255],
            _ => WHITE,
        });
        assert_eq!(border.size(), (300, 300));
    }

    #[test]
    fn other_files_and_huge_sizes_are_refused() {
        assert!(decode(b"", 1024).is_err());
        assert!(decode(b"<html>not a picture</html>", 1024).is_err());
        let mut huge = png("huge", (64, 64), [1, 2, 3, 255]);

        // A header that claims 20,000 x 20,000 pixels, with a matching checksum.
        huge[16..20].copy_from_slice(&20_000u32.to_be_bytes());
        huge[20..24].copy_from_slice(&20_000u32.to_be_bytes());
        let sum = crc32(&huge[12..29]);
        huge[29..33].copy_from_slice(&sum.to_be_bytes());
        let error = decode(&huge, 1024).expect_err("too large").to_string();
        assert!(error.contains("too large"), "{error}");
    }

    fn crc32(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(!0, |sum, byte| {
            (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
                (sum >> 1) ^ (0xEDB8_8320 * (sum & 1))
            })
        })
    }
}
