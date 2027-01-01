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
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        let paper = 255 - pixel[3];
        for value in pixel {
            *value = value.saturating_add(paper);
        }
    }
    Picture::new(width, height, pixels).ok_or_else(|| "an empty picture".into())
}

impl Picture {
    /// Only the cover, if this is one on a larger plain ground with more below it. That is how
    /// Spotify hands covers to Windows: the ground is clear and its own name stands underneath.
    pub fn without_ground(self) -> Self {
        match self.cover_on_ground() {
            Some(part) => self.cut(part),
            None => self,
        }
    }

    /// Left, top, width and height.
    fn cover_on_ground(&self) -> Option<[usize; 4]> {
        /// Lossy files do not keep a plain ground quite plain.
        const CLOSE: u8 = 10;
        let (width, height) = self.size();
        let (width, height) = (width as usize, height as usize);
        let pixels = self.pixels().as_chunks::<4>().0;
        let ground = pixels[(height - 1) * width];
        let is_ground = |pixel: &[u8; 4]| {
            let mut pairs = pixel.iter().zip(&ground);
            pairs.all(|(a, b)| a.abs_diff(*b) <= CLOSE)
        };
        let row = |y: usize| &pixels[y * width..][..width];
        let is_plain = |y: &usize| row(*y).iter().all(is_ground);

        let top = (0..height).find(|y| !is_plain(y))?;
        let bottom = (top..height).find(is_plain)?;
        let (mut left, mut right) = (width, 0);
        for y in top..bottom {
            left = left.min(row(y).iter().position(|p| !is_ground(p))?);
            right = right.max(row(y).iter().rposition(|p| !is_ground(p))? + 1);
        }
        let size = [right - left, bottom - top];
        let is_square = size[0].abs_diff(size[1]) * 20 <= size[0];
        (is_square && size[0] * 2 >= width).then_some([left, top, size[0], size[1]])
    }

    fn cut(&self, [left, top, width, height]: [usize; 4]) -> Self {
        let stride = self.size().0 as usize * 4;
        let rows = self.pixels().chunks_exact(stride).skip(top).take(height);
        let pixels = rows.flat_map(|row| &row[left * 4..][..width * 4]);
        let pixels = pixels.copied().collect();
        Self::new(width as u32, height as u32, pixels).expect("it lies inside")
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
        save_png(&path, size, &pixels).expect("written");
        let file = std::fs::read(&path).expect("read back");
        std::fs::remove_file(&path).expect("removed");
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

    /// 300 x 300 with a cover of 234 at (33, 0), and below it something like a name.
    fn framed(ground: [u8; 4], cover: impl Fn(usize, usize) -> [u8; 4]) -> Picture {
        let pixel = |i: usize| {
            let (x, y) = (i % 300, i / 300);
            match (x, y) {
                (33..267, 0..234) => cover(x - 33, y),
                (100..200, 255..280) if x % 7 < 4 => [30, 215, 96, 255],
                _ => ground,
            }
        };
        let pixels = (0..300 * 300).flat_map(pixel).collect();
        Picture::new(300, 300, pixels).expect("a picture")
    }

    #[test]
    fn a_cover_is_taken_off_its_ground() {
        let colourful = |x: usize, y: usize| [x as u8, y as u8, 90, 255];
        for ground in [[255; 4], [0, 0, 0, 255]] {
            let cover = framed(ground, colourful).without_ground();
            assert_eq!(cover.size(), (234, 234));
            assert_eq!(cover.pixels()[..4], [0, 0, 90, 255]);
            assert_eq!(cover.pixels()[234 * 234 * 4 - 4..], [233, 233, 90, 255]);
        }
    }

    #[test]
    fn a_cover_that_fills_its_picture_stays_whole() {
        let size = |picture: Picture| picture.without_ground().size();
        let plain = |w: u32, h: u32| {
            Picture::new(w, h, [9, 9, 9, 255].repeat((w * h) as usize)).expect("a picture")
        };
        assert_eq!(size(plain(300, 300)), (300, 300));
        assert_eq!(size(plain(1, 1)), (1, 1));
        let full = (0..300 * 300).flat_map(|i| [(i % 300) as u8, (i / 300) as u8, 7, 255]);
        let full = Picture::new(300, 300, full.collect()).expect("a picture");
        assert_eq!(size(full), (300, 300));
        // A white cover with a black band: what would be left is no cover.
        let band = framed(
            [255; 4],
            |_, y| if y < 40 { [0, 0, 0, 255] } else { [255; 4] },
        );
        assert_eq!(size(band), (300, 300));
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
