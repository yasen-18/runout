//! Writes a readback as a 32-bit BMP, which needs no image crate.

use std::io::{self, Write};
use std::path::Path;

/// `pixels` is top-down BGRA.
pub fn write(path: &Path, width: u32, height: u32, pixels: &[u8]) -> io::Result<()> {
    const HEADERS: u32 = 54;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut file = io::BufWriter::new(std::fs::File::create(path)?);
    file.write_all(b"BM")?;
    file.write_all(&(HEADERS + pixels.len() as u32).to_le_bytes())?;
    file.write_all(&[0; 4])?;
    file.write_all(&HEADERS.to_le_bytes())?;
    file.write_all(&40u32.to_le_bytes())?;
    file.write_all(&(width as i32).to_le_bytes())?;
    // A negative height marks the rows as top-down.
    file.write_all(&(-(height as i32)).to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?;
    file.write_all(&32u16.to_le_bytes())?;
    file.write_all(&[0; 24])?;
    file.write_all(pixels)?;
    file.flush()
}
