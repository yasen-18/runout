//! Reading and writing pictures with the Windows imaging component.

use std::path::Path;

use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    GUID_WICPixelFormat32bppRGBA, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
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

/// Size and straight (not premultiplied) RGBA, top row first.
pub fn load(path: &Path) -> Result<(u32, u32, Vec<u8>), Error> {
    let factory = factory()?;
    let name = HSTRING::from(path);
    // SAFETY: `name` outlives the call; the optional vendor is not given.
    let decoder = unsafe {
        factory.CreateDecoderFromFilename(&name, None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
    }
    .map_err(|error| format!("{}: {error}", path.display()))?;
    // SAFETY: plain COM calls on live objects; the output variables are valid.
    let (converter, width, height) = unsafe {
        let frame = decoder.GetFrame(0)?;
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppRGBA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let (mut width, mut height) = (0, 0);
        converter.GetSize(&mut width, &mut height)?;
        (converter, width, height)
    };
    let row = width.checked_mul(4).ok_or("picture too wide")?;
    let mut pixels = vec![0; row as usize * height as usize];
    // SAFETY: the buffer holds `height` rows of `row` bytes; no rectangle means the whole picture.
    unsafe { converter.CopyPixels(std::ptr::null(), row, &mut pixels) }?;
    Ok((width, height, pixels))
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
