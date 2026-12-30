//! Reading and writing pictures with the Windows imaging component.

use std::marker::PhantomData;
use std::path::Path;

use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    GUID_WICPixelFormat32bppRGBA, IWICFormatConverter, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand, WICRect,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage, IStream,
};
use windows::core::HSTRING;

use crate::Error;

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
                &GUID_WICPixelFormat32bppRGBA,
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
