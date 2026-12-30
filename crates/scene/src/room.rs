//! The room's files, written by `art/build.py`. Formats: docs/tasks/2-art.md.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use glam::DVec2;
use windows::Data::Json::{JsonArray, JsonObject};
use windows::core::h;

use crate::Error;
use crate::geometry::{Fit, Quad};
use crate::image::Rows;
use crate::motion::RECENT;
use crate::resample::{Axis, resample};
use crate::rgb9e5;

const ROOM_HEADER: u64 = 20;
const LARGEST_SIDE: u32 = 16384;
/// The shader has room for this many.
pub const MOST_LAYERS: usize = 8;

pub struct Tone {
    pub size: u32,
    /// log2 of the darkest and brightest value in the table.
    pub range: (f32, f32),
    /// RGBA8, red fastest.
    pub table: Vec<u8>,
}

/// Everything except the big pictures, which are read once a screen size is known.
pub struct Room {
    folder: PathBuf,
    pub size: (u32, u32),
    pub lights: Vec<String>,
    pub cover: Quad,
    pub label: Quad,
    pub picture: Quad,
    pub recent: [Quad; RECENT],
    pub bulb: DVec2,
    /// Share of the room's height.
    pub bulb_radius: f64,
    /// In stops, applied before the tone curve.
    pub exposure: f64,
    pub tone: Tone,
}

impl Room {
    pub fn open(folder: &Path) -> Result<Self, Error> {
        let path = folder.join("scene.json");
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let mut room = Self::parse(&text).map_err(|error| format!("scene.json: {error}"))?;
        room.folder = folder.to_path_buf();
        let path = folder.join("tone.bin");
        let bytes = std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        room.tone = parse_tone(&bytes)?;
        Ok(room)
    }

    /// Everything in scene.json; the folder and tone table are still empty.
    fn parse(text: &str) -> Result<Self, Error> {
        let json = JsonObject::Parse(&text.into())?;
        let size = point(&json.GetNamedArray(h!("size"))?)?;
        let names = json.GetNamedArray(h!("layers"))?;
        let lights = (0..names.Size()?)
            .map(|i| Ok(names.GetStringAt(i)?.to_string()))
            .collect::<Result<Vec<_>, Error>>()?;
        let quads = json.GetNamedObject(h!("quads"))?;
        let quad = |name: &str| -> Result<Quad, Error> {
            let corners = quads.GetNamedArray(&name.into())?;
            let mut quad = [DVec2::ZERO; 4];
            for (i, corner) in quad.iter_mut().enumerate() {
                *corner = point(&corners.GetArrayAt(i as u32)?)?;
            }
            Ok(quad)
        };
        let mut recent = [[DVec2::ZERO; 4]; RECENT];
        for (i, corners) in recent.iter_mut().enumerate() {
            *corners = quad(&format!("recent{i}"))?;
        }
        let bulb = json.GetNamedObject(h!("bulb"))?;
        Ok(Self {
            folder: PathBuf::new(),
            size: (size.x as u32, size.y as u32),
            lights,
            cover: quad("cover")?,
            label: quad("label")?,
            picture: quad("picture")?,
            recent,
            bulb: point(&bulb.GetNamedArray(h!("centre"))?)?,
            bulb_radius: bulb.GetNamedNumber(h!("radius"))?,
            exposure: json.GetNamedNumber(h!("exposure"))?,
            tone: Tone {
                size: 0,
                range: (0.0, 0.0),
                table: Vec::new(),
            },
        })
    }

    /// Calls `write` with each layer, already scaled to the screen, one at a time so that only
    /// one is ever in memory.
    pub fn read_layers(
        &self,
        screen: (u32, u32),
        mut write: impl FnMut(u32, &[u32]),
    ) -> Result<(), Error> {
        let path = self.folder.join("room.bin");
        let file = File::open(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let mut left = file.metadata()?.len();
        let mut file = BufReader::new(file);
        let mut magic = [0; 8];
        read_exact(&mut file, &mut magic)?;
        let size = (read_u32(&mut file)?, read_u32(&mut file)?);
        let count = read_u32(&mut file)?;
        if &magic != b"RNOUT2\0\0" || size != self.size {
            return Err("room.bin does not match scene.json".into());
        }
        if !(1..=LARGEST_SIDE).contains(&size.0) || !(1..=LARGEST_SIDE).contains(&size.1) {
            return Err(format!("room.bin has an impossible size: {}x{}", size.0, size.1).into());
        }
        if count as usize != self.lights.len() || !(1..=MOST_LAYERS).contains(&self.lights.len()) {
            return Err(format!("room.bin has {count} layers, not {}", self.lights.len()).into());
        }

        let (columns, rows) = self.axes(screen, 1.0);
        let width = size.0 as usize;
        let mut bytes = vec![0; width * 4];
        left -= ROOM_HEADER;
        for layer in 0..count {
            let length = u64::from(read_u32(&mut file)?);
            left = left
                .checked_sub(length + 4)
                .ok_or("room.bin is too short")?;
            let mut packed = vec![0; length as usize];
            read_exact(&mut file, &mut packed)?;
            let picture = Rows::open(&packed)?;
            if (picture.width, picture.height) != size {
                return Err(format!("layer {layer} in room.bin has another size").into());
            }
            let mut failure = None;
            let mut output = Vec::with_capacity(screen.0 as usize * screen.1 as usize);
            resample::<3>(
                &columns,
                &rows,
                width,
                |y, row| {
                    if let Err(error) = picture.read(y as u32, &mut bytes) {
                        failure.get_or_insert(error);
                    }
                    for (pixel, value) in row.iter_mut().zip(bytes.as_chunks().0) {
                        *pixel = rgb9e5::decode(u32::from_le_bytes(*value));
                    }
                },
                |_, row| output.extend(row.iter().map(|pixel| rgb9e5::encode(*pixel))),
            );
            if let Some(error) = failure {
                return Err(format!("layer {layer} in room.bin: {error}").into());
            }
            write(layer, &output);
        }
        Ok(())
    }

    /// RGBA masks at screen size. Red, green, blue: how much of the pixel is cover, label and
    /// picture. Alpha: see `pack_recent`.
    pub fn read_masks(&self, screen: (u32, u32)) -> Result<Vec<u8>, Error> {
        let (width, height, pixels) = crate::image::load(&self.folder.join("masks.png"))?;
        if (width, height) != self.size {
            return Err("masks.png does not match scene.json".into());
        }
        // The recent covers have hard edges in the file, so they get a slightly wider filter.
        let (columns, rows) = self.axes(screen, 1.4);
        let (sharp_columns, sharp_rows) = self.axes(screen, 1.0);
        let source = pixels.as_chunks::<4>().0;
        let source_row = |y: usize| &source[y * width as usize..][..width as usize];
        let mut output = vec![0; screen.0 as usize * screen.1 as usize * 4];
        let output_row = screen.0 as usize * 4;
        resample::<3>(
            &sharp_columns,
            &sharp_rows,
            width as usize,
            |y, row| {
                for (pixel, [r, g, b, _]) in row.iter_mut().zip(source_row(y)) {
                    *pixel = [*r, *g, *b].map(f32::from);
                }
            },
            |y, row| {
                let output = output[y * output_row..][..output_row]
                    .as_chunks_mut::<4>()
                    .0;
                for (output, pixel) in output.iter_mut().zip(row) {
                    for (output, value) in output.iter_mut().zip(pixel) {
                        *output = value.round() as u8;
                    }
                }
            },
        );
        resample::<RECENT>(
            &columns,
            &rows,
            width as usize,
            |y, row| {
                for (pixel, [.., index]) in row.iter_mut().zip(source_row(y)) {
                    *pixel = [0.0; RECENT];
                    if let Some(share) = (usize::from(*index) / 40)
                        .checked_sub(1)
                        .and_then(|index| pixel.get_mut(index))
                    {
                        *share = 1.0;
                    }
                }
            },
            |y, row| {
                let output = output[y * output_row..][..output_row]
                    .as_chunks_mut::<4>()
                    .0;
                for (output, shares) in output.iter_mut().zip(row) {
                    output[3] = pack_recent(shares);
                }
            },
        );
        Ok(output)
    }

    fn axes(&self, screen: (u32, u32), softness: f64) -> (Axis, Axis) {
        let fit = Fit::cover(self.size, screen);
        let axis = |source: u32, output: u32, origin| {
            Axis::new(
                source as usize,
                output as usize,
                origin,
                fit.scale,
                softness,
            )
        };
        (
            axis(self.size.0, screen.0, fit.origin.x),
            axis(self.size.1, screen.1, fit.origin.y),
        )
    }
}

/// One byte for the sleeve that fills most of a pixel and how much of the pixel is covered by any
/// of them: 0 is none, else 1 + 40 * index + (40 steps of coverage - 1).
fn pack_recent(shares: &[f32; RECENT]) -> u8 {
    let mut most = 0;
    for (i, share) in shares.iter().enumerate() {
        if *share > shares[most] {
            most = i;
        }
    }
    let steps = (shares.iter().sum::<f32>() * 40.0).round().min(40.0) as u8;
    if steps == 0 {
        0
    } else {
        most as u8 * 40 + steps
    }
}

fn point(array: &JsonArray) -> Result<DVec2, Error> {
    let point = DVec2::new(array.GetNumberAt(0)?, array.GetNumberAt(1)?);
    if !point.is_finite() {
        return Err("a number is not finite".into());
    }
    Ok(point)
}

fn parse_tone(bytes: &[u8]) -> Result<Tone, Error> {
    let (header, table) = bytes.split_at_checked(20).ok_or("tone.bin is too short")?;
    let word = |at: usize| [0, 1, 2, 3].map(|i| header[at + i]);
    let size = u32::from_le_bytes(word(8));
    let range = (f32::from_le_bytes(word(12)), f32::from_le_bytes(word(16)));
    if &header[..8] != b"RTONE1\0\0"
        || !(2..=256).contains(&size)
        || table.len() != size.pow(3) as usize * 4
        || !(range.0.is_finite() && range.1.is_finite() && range.0 < range.1)
    {
        return Err("tone.bin is damaged".into());
    }
    Ok(Tone {
        size,
        range,
        table: table.to_vec(),
    })
}

fn read_exact(file: &mut impl Read, buffer: &mut [u8]) -> Result<(), Error> {
    file.read_exact(buffer)
        .map_err(|error| format!("room.bin: {error}").into())
}

fn read_u32(file: &mut impl Read) -> Result<u32, Error> {
    let mut bytes = [0; 4];
    read_exact(file, &mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic;

    #[test]
    fn recent_covers_keep_their_index_and_edge() {
        assert_eq!(pack_recent(&[0.0; 5]), 0);
        assert_eq!(pack_recent(&[1.0, 0.0, 0.0, 0.0, 0.0]), 40);
        assert_eq!(pack_recent(&[0.0, 0.0, 0.0, 0.0, 1.0]), 200);
        assert_eq!(pack_recent(&[0.0, 0.0, 0.5, 0.0, 0.0]), 100);
        assert_eq!(pack_recent(&[0.0, 0.3, 0.7, 0.0, 0.0]), 120);
    }

    #[test]
    fn a_damaged_tone_table_is_refused() {
        let good = synthetic::tone_file();
        assert!(parse_tone(&good).is_ok());
        assert!(parse_tone(&good[..good.len() - 1]).is_err());
        assert!(parse_tone(&good[..10]).is_err());
        let mut wrong = good;
        wrong[0] = b'X';
        assert!(parse_tone(&wrong).is_err());
    }

    #[test]
    fn layers_and_masks_come_back_unchanged_at_their_own_size() {
        let folder = synthetic::folder("same-size");
        let room = Room::open(folder.path()).expect("synthetic room");
        assert_eq!(room.lights, synthetic::LIGHTS);
        let mut layers = Vec::new();
        room.read_layers(synthetic::SIZE, |_, pixels| layers.push(pixels.to_vec()))
            .expect("layers");
        for (i, layer) in layers.iter().enumerate() {
            for (at, value) in layer.iter().enumerate() {
                let (x, y) = (at as u32 % synthetic::SIZE.0, at as u32 / synthetic::SIZE.0);
                assert_eq!(*value, rgb9e5::encode(synthetic::light(i, x, y)));
            }
        }
        let masks = room.read_masks(synthetic::SIZE).expect("masks");
        for (at, pixel) in masks.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (at as u32 % synthetic::SIZE.0, at as u32 / synthetic::SIZE.0);
            assert_eq!(pixel[..3], synthetic::mask(x, y)[..3]);
        }
    }

    #[test]
    fn a_short_or_mismatched_room_is_refused() {
        let folder = synthetic::folder("short");
        let path = folder.path().join("room.bin");
        let bytes = std::fs::read(&path).expect("room.bin");
        std::fs::write(&path, &bytes[..bytes.len() - 5]).expect("write");
        let room = Room::open(folder.path()).expect("synthetic room");
        assert!(room.read_layers(synthetic::SIZE, |_, _| {}).is_err());
        assert!(Room::open(&folder.path().join("nowhere")).is_err());
    }
}
