//! The room's files, written by `art/build.py`. Formats: docs/tasks/2-art.md.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use glam::DVec2;
use windows::Data::Json::{JsonArray, JsonObject, JsonValueType};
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

pub struct Bulb {
    pub centre: DVec2,
    /// Share of the room's height.
    pub radius: f64,
}

/// Everything except the big pictures, which are read once a screen size is known.
pub struct Room {
    folder: PathBuf,
    pub size: (u32, u32),
    pub lights: Vec<String>,
    // A scene leaves out what it does not have.
    pub cover: Option<Quad>,
    pub label: Option<Quad>,
    pub picture: Option<Quad>,
    pub recent: [Option<Quad>; RECENT],
    pub bulb: Option<Bulb>,
    /// Extra light on the cover on the stand: red, green, blue.
    pub stand_light: Option<[f32; 3]>,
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
        let quad = |name: &str| -> Result<Option<Quad>, Error> {
            if !quads.HasKey(&name.into())? {
                return Ok(None);
            }
            let corners = quads.GetNamedArray(&name.into())?;
            let mut quad = [DVec2::ZERO; 4];
            for (i, corner) in quad.iter_mut().enumerate() {
                *corner = point(&corners.GetArrayAt(i as u32)?)?;
            }
            Ok(Some(quad))
        };
        let mut recent = [None; RECENT];
        for (i, corners) in recent.iter_mut().enumerate() {
            *corners = quad(&format!("recent{i}"))?;
        }
        let bulb = if json.HasKey(h!("bulb"))? {
            let bulb = json.GetNamedObject(h!("bulb"))?;
            Some(Bulb {
                centre: point(&bulb.GetNamedArray(h!("centre"))?)?,
                radius: bulb.GetNamedNumber(h!("radius"))?,
            })
        } else {
            None
        };
        Ok(Self {
            folder: PathBuf::new(),
            size: (size.x as u32, size.y as u32),
            lights,
            cover: quad("cover")?,
            label: quad("label")?,
            picture: quad("picture")?,
            recent,
            bulb,
            stand_light: stand_light(&json)?,
            exposure: json.GetNamedNumber(h!("exposure"))?,
            tone: Tone {
                size: 0,
                range: (0.0, 0.0),
                table: Vec::new(),
            },
        })
    }

    /// Calls `write` with each layer, already scaled to the screen. Unpacks one at a time, so that
    /// only as many are in memory as the caller keeps. Setting `stop` ends it early with an error.
    pub fn read_layers(
        &self,
        fit: &Fit,
        screen: (u32, u32),
        stop: &AtomicBool,
        mut write: impl FnMut(u32, Vec<u32>),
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

        let (columns, rows) = self.axes(fit, screen, 1.0);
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
                    if failure.is_some() {
                        return;
                    }
                    if stop.load(Ordering::Relaxed) {
                        failure = Some("no longer wanted".into());
                    } else if let Err(error) = picture.read(y as u32, &mut bytes) {
                        failure = Some(error);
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
            write(layer, output);
        }
        Ok(())
    }

    /// RGBA masks at screen size. Red, green, blue: how much of the pixel is cover, label and
    /// picture. Alpha: see `pack_recent`.
    pub fn read_masks(&self, fit: &Fit, screen: (u32, u32)) -> Result<Vec<u8>, Error> {
        let (width, height, pixels) = crate::image::load(&self.folder.join("masks.png"))?;
        if (width, height) != self.size {
            return Err("masks.png does not match scene.json".into());
        }
        // The recent covers have hard edges in the file, so they get a slightly wider filter.
        let (columns, rows) = self.axes(fit, screen, 1.4);
        let (sharp_columns, sharp_rows) = self.axes(fit, screen, 1.0);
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

    /// For the room without its background, RGBA at screen size. Red: how much of the pixel is one of
    /// the things. Green: how dark their shadow is. All 0 beyond the room's picture.
    pub fn read_cutout(&self, fit: &Fit, screen: (u32, u32)) -> Result<Vec<u8>, Error> {
        let (width, height, pixels) = crate::image::load(&self.folder.join("cutout.png"))?;
        if (width, height) != self.size {
            return Err("cutout.png does not match scene.json".into());
        }
        let source = pixels.as_chunks::<4>().0;
        let (columns, rows) = self.axes(fit, screen, 1.0);
        let inside = |at: usize, origin: f64, length: u32| {
            let at = origin + (at as f64 + 0.5) / fit.scale;
            (0.0..f64::from(length)).contains(&at)
        };
        let mut output = Vec::with_capacity(screen.0 as usize * screen.1 as usize * 4);
        resample::<2>(
            &columns,
            &rows,
            width as usize,
            |y, row| {
                let source = &source[y * width as usize..][..width as usize];
                for (pixel, [things, shadow, ..]) in row.iter_mut().zip(source) {
                    *pixel = [*things, *shadow].map(f32::from);
                }
            },
            |y, row| {
                let row_inside = inside(y, fit.origin.y, height);
                output.extend(row.iter().enumerate().flat_map(|(x, pixel)| {
                    if row_inside && inside(x, fit.origin.x, width) {
                        [pixel[0].round() as u8, pixel[1].round() as u8, 0, 0]
                    } else {
                        [0; 4]
                    }
                }));
            },
        );
        Ok(output)
    }

    fn axes(&self, fit: &Fit, screen: (u32, u32), softness: f64) -> (Axis, Axis) {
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

/// One number for all colours, or one each.
fn stand_light(json: &JsonObject) -> Result<Option<[f32; 3]>, Error> {
    let name = h!("stand_light");
    if !json.HasKey(name)? {
        return Ok(None);
    }
    let light = if json.GetNamedValue(name)?.ValueType()? == JsonValueType::Array {
        let values = json.GetNamedArray(name)?;
        [
            values.GetNumberAt(0)?,
            values.GetNumberAt(1)?,
            values.GetNumberAt(2)?,
        ]
    } else {
        [json.GetNamedNumber(name)?; 3]
    };
    Ok(Some(light.map(|value| value as f32)))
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

    fn unscaled() -> Fit {
        Fit::cover(synthetic::SIZE, synthetic::SIZE)
    }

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
        room.read_layers(
            &unscaled(),
            synthetic::SIZE,
            &AtomicBool::new(false),
            |_, pixels| {
                layers.push(pixels);
            },
        )
        .expect("layers");
        for (i, layer) in layers.iter().enumerate() {
            for (at, value) in layer.iter().enumerate() {
                let (x, y) = (at as u32 % synthetic::SIZE.0, at as u32 / synthetic::SIZE.0);
                assert_eq!(*value, rgb9e5::encode(synthetic::light(i, x, y)));
            }
        }
        let masks = room
            .read_masks(&unscaled(), synthetic::SIZE)
            .expect("masks");
        for (at, pixel) in masks.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (at as u32 % synthetic::SIZE.0, at as u32 / synthetic::SIZE.0);
            assert_eq!(pixel[..3], synthetic::mask(x, y)[..3]);
        }
    }

    #[test]
    fn a_room_with_only_a_record_is_enough() {
        let text = r#"{"size":[8,8],"layers":["key"],"exposure":0,"stand_light":2,
            "quads":{"label":[[0,0],[1,0],[1,1],[0,1]]}}"#;
        let room = Room::parse(text).expect("a room");
        assert!(room.label.is_some() && room.cover.is_none() && room.picture.is_none());
        assert!(room.bulb.is_none() && room.recent.iter().all(Option::is_none));
        assert_eq!(room.stand_light, Some([2.0; 3]));
        let text = text.replace("\"stand_light\":2", "\"stand_light\":[1,2.5,3]");
        let room = Room::parse(&text).expect("a room");
        assert_eq!(room.stand_light, Some([1.0, 2.5, 3.0]));
        assert!(Room::parse(&text.replace("[1,2.5,3]", "[1]")).is_err());
    }

    #[test]
    fn a_cutout_ends_where_the_picture_does() {
        let folder = synthetic::folder("cutout");
        let room = Room::open(folder.path()).expect("synthetic room");
        let (width, height) = synthetic::SIZE;
        let same = room
            .read_cutout(&unscaled(), synthetic::SIZE)
            .expect("cutout");
        for (at, pixel) in same.as_chunks::<4>().0.iter().enumerate() {
            let at = at as u32;
            assert_eq!(pixel[..2], synthetic::cutout(at % width, at / width)[..2]);
        }
        let half = Fit::standing(synthetic::SIZE, synthetic::SIZE, 0.5);
        let small = room.read_cutout(&half, synthetic::SIZE).expect("cutout");
        for (at, pixel) in small.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (at as u32 % width, at as u32 / width);
            let inside = (width / 4..width * 3 / 4).contains(&x) && y >= height / 2;
            assert!(inside || *pixel == [0; 4], "{x} {y}");
        }
        assert!(small.contains(&255));
        std::fs::remove_file(folder.path().join("cutout.png")).expect("removed");
        assert!(room.read_cutout(&half, synthetic::SIZE).is_err());
    }

    #[test]
    fn a_short_or_mismatched_room_is_refused() {
        let folder = synthetic::folder("short");
        let path = folder.path().join("room.bin");
        let bytes = std::fs::read(&path).expect("room.bin");
        std::fs::write(&path, &bytes[..bytes.len() - 5]).expect("write");
        let room = Room::open(folder.path()).expect("synthetic room");
        assert!(
            room.read_layers(
                &unscaled(),
                synthetic::SIZE,
                &AtomicBool::new(false),
                |_, _| {}
            )
            .is_err()
        );
        assert!(Room::open(&folder.path().join("nowhere")).is_err());
    }
}
