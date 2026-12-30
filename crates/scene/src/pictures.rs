//! Reads a room's big pictures, one row after the other, and scales them to a part of the screen.
//! Formats: docs/tasks/2-art.md and docs/tasks/6-stack.md.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use glam::DVec2;

use crate::Error;
use crate::geometry::{Area, Fit};
use crate::image::Rows;
use crate::motion::RECENT;
use crate::resample::{Axis, resample};
use crate::rgb9e5;

const HEADER: u64 = 20;
const LARGEST_SIDE: u32 = 16384;
/// The shader has room for this many.
pub const MOST_LAYERS: usize = 8;
/// Keeps shares of light defined where there is none.
const HARDLY_ANY_LIGHT: f32 = 1e-6;

/// room.bin, masks.png and cutout.png of one folder.
pub struct Pictures {
    pub folder: PathBuf,
    pub size: (u32, u32),
    pub lights: usize,
    /// Screen pixels per source pixel.
    pub scale: f64,
    /// Source pixel at the screen's top left corner.
    pub origin: DVec2,
}

/// How bright each source pixel is with all lights on.
pub struct Brightness(Vec<f32>);

/// masks.png as it is in the file.
pub struct Masks(Vec<u8>);

impl Pictures {
    /// `corner` is where the files begin in the room's whole picture.
    pub fn new(folder: PathBuf, size: (u32, u32), lights: usize, fit: &Fit, corner: DVec2) -> Self {
        Self {
            folder,
            size,
            lights,
            scale: fit.scale,
            origin: fit.origin - corner,
        }
    }

    /// Calls `write` with each layer, already scaled to `area` of the screen. Unpacks one at a time,
    /// so that only as many are in memory as the caller keeps. Setting `stop` ends it early with an
    /// error.
    pub fn read_lights(
        &self,
        area: &Area,
        stop: &AtomicBool,
        mut write: impl FnMut(u32, Vec<u32>),
    ) -> Result<Brightness, Error> {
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
        if count as usize != self.lights || !(1..=MOST_LAYERS).contains(&self.lights) {
            return Err(format!("room.bin has {count} layers, not {}", self.lights).into());
        }

        let (columns, rows) = self.axes(area);
        let width = size.0 as usize;
        let mut brightness = vec![0.0; width * size.1 as usize];
        let mut bytes = vec![0; width * 4];
        left -= HEADER;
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
            let mut output = Vec::with_capacity(area.width as usize * area.height as usize);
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
                    let sums = &mut brightness[y * width..][..width];
                    let values = bytes.as_chunks().0;
                    for ((pixel, sum), value) in row.iter_mut().zip(sums).zip(values) {
                        *pixel = rgb9e5::decode(u32::from_le_bytes(*value));
                        *sum += pixel.iter().sum::<f32>();
                    }
                },
                |_, row| output.extend(row.iter().map(|pixel| rgb9e5::encode(*pixel))),
            );
            if let Some(error) = failure {
                return Err(format!("layer {layer} in room.bin: {error}").into());
            }
            write(layer, output);
        }
        Ok(Brightness(brightness))
    }

    pub fn read_masks(&self) -> Result<Masks, Error> {
        Ok(Masks(self.load("masks.png")?))
    }

    /// RGBA for `area` of the screen. Red: how much of the pixel's light comes from the cover on the
    /// stand. Green and blue: how much of the pixel is label and picture. Alpha is 0.
    pub fn areas(&self, masks: &Masks, brightness: &Brightness, area: &Area) -> Vec<u8> {
        let width = self.size.0 as usize;
        let source = masks.0.as_chunks::<4>().0;
        let mut output = Vec::with_capacity(area.width as usize * area.height as usize * 4);
        let (columns, rows) = self.axes(area);
        resample::<4>(
            &columns,
            &rows,
            width,
            |y, row| {
                for (x, pixel) in row.iter_mut().enumerate() {
                    let at = y * width + x;
                    let [cover, label, picture, _] = source[at];
                    let light = brightness.0[at] + HARDLY_ANY_LIGHT;
                    let share = match cover {
                        0 => 0.0,
                        255 => 1.0,
                        _ => {
                            let coverage = f32::from(cover) / 255.0;
                            let is_behind = |at: usize| source[at][0] == 0;
                            share_of_light(&brightness.0, width, (x, y), coverage, is_behind)
                        }
                    };
                    *pixel = [share * light, light, f32::from(label), f32::from(picture)];
                }
            },
            |_, row| {
                output.extend(row.iter().flat_map(|[cover, light, label, picture]| {
                    let cover = cover / light * 255.0;
                    [cover, *label, *picture, 0.0].map(|value| value.round() as u8)
                }));
            },
        );
        output
    }

    /// The covers of the stack in `area` of the screen, as `pack_sleeves` packs them.
    pub fn sleeves(&self, masks: &Masks, brightness: &Brightness, area: &Area) -> Vec<u8> {
        let width = self.size.0 as usize;
        let source = masks.0.as_chunks::<4>().0;
        let mut output = Vec::with_capacity(area.width as usize * area.height as usize * 4);
        let (columns, rows) = self.axes(area);
        // Each sleeve's light, then all light. Weighing by light and filtering exactly as the light
        // itself is what leaves no paper showing where a sleeve meets something else.
        resample::<{ RECENT + 1 }>(
            &columns,
            &rows,
            width,
            |y, row| {
                for (x, pixel) in row.iter_mut().enumerate() {
                    let light = brightness.0[y * width + x] + HARDLY_ANY_LIGHT;
                    let shares = sleeves_of(source, &brightness.0, width, (x, y));
                    pixel[..RECENT].copy_from_slice(&shares.map(|share| share * light));
                    pixel[RECENT] = light;
                }
            },
            |_, row| output.extend(row.iter().flat_map(pack_sleeves)),
        );
        output
    }

    /// For the room without its background, RGBA for `area` of the screen. Red: how much of the pixel
    /// is one of the things. Green: how dark their shadow is. All 0 beyond the room's picture.
    pub fn read_cutout(&self, area: &Area) -> Result<Vec<u8>, Error> {
        let (width, height) = self.size;
        let pixels = self.load("cutout.png")?;
        let source = pixels.as_chunks::<4>().0;
        let (columns, rows) = self.axes(area);
        let inside = |at: u32, origin: f64, length: u32| {
            let at = origin + (f64::from(at) + 0.5) / self.scale;
            (0.0..f64::from(length)).contains(&at)
        };
        let mut output = Vec::with_capacity(area.width as usize * area.height as usize * 4);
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
                let row_inside = inside(area.y + y as u32, self.origin.y, height);
                output.extend((area.x..).zip(row).flat_map(|(x, pixel)| {
                    if row_inside && inside(x, self.origin.x, width) {
                        [pixel[0].round() as u8, pixel[1].round() as u8, 0, 0]
                    } else {
                        [0; 4]
                    }
                }));
            },
        );
        Ok(output)
    }

    fn load(&self, name: &str) -> Result<Vec<u8>, Error> {
        let (width, height, pixels) = crate::image::load(&self.folder.join(name))?;
        if (width, height) != self.size {
            return Err(format!("{name} does not match scene.json").into());
        }
        Ok(pixels)
    }

    fn axes(&self, area: &Area) -> (Axis, Axis) {
        let axis = |source: u32, start: u32, length: u32, origin: f64| {
            let origin = origin + f64::from(start) / self.scale;
            Axis::new(source as usize, length as usize, origin, self.scale, 1.0)
        };
        (
            axis(self.size.0, area.x, area.width, self.origin.x),
            axis(self.size.1, area.y, area.height, self.origin.y),
        )
    }
}

/// A sleeve's number and how much of the pixel it fills, from the alpha of masks.png.
fn sleeve(alpha: u8) -> Option<(usize, f32)> {
    let steps = usize::from(alpha.checked_sub(1)?);
    let index = steps / 40;
    (index < RECENT).then(|| (index, (steps % 40 + 1) as f32 / 40.0))
}

/// Pixels up to `reach` away from one, itself included.
fn around(
    (x, y): (usize, usize),
    (width, height): (usize, usize),
    reach: usize,
) -> impl Iterator<Item = usize> {
    let columns = x.saturating_sub(reach)..(x + reach + 1).min(width);
    let rows = y.saturating_sub(reach)..(y + reach + 1).min(height);
    rows.flat_map(move |row| columns.clone().map(move |column| row * width + column))
}

/// How much of a source pixel's light comes from each sleeve.
fn sleeves_of(
    masks: &[[u8; 4]],
    brightness: &[f32],
    width: usize,
    place: (usize, usize),
) -> [f32; RECENT] {
    let mut shares = [0.0; RECENT];
    let Some((index, coverage)) = sleeve(masks[place.1 * width + place.0][3]) else {
        return shares;
    };
    shares[index] = coverage;
    if coverage == 1.0 {
        return shares;
    }
    // The rest of the pixel belongs to what most pixels next to it show, besides this sleeve: another
    // one, or the desk, which counts last here.
    let mut nearby = [0; RECENT + 1];
    for at in around(place, (width, masks.len() / width), 1) {
        match sleeve(masks[at][3]) {
            Some((other, share)) if other != index && share >= 0.5 => nearby[other] += 1,
            None => nearby[RECENT] += 1,
            _ => {}
        }
    }
    let most = (0..RECENT).fold(
        RECENT,
        |most, i| {
            if nearby[i] > nearby[most] { i } else { most }
        },
    );
    if most == RECENT {
        let is_behind = |at: usize| masks[at][3] == 0;
        shares[index] = share_of_light(brightness, width, place, coverage, is_behind);
    } else {
        shares[most] = 1.0 - coverage;
    }
    shares
}

/// Where a cover fills only part of a source pixel: how much of the light there comes from the cover.
/// What lies behind it is taken to be as bright as right next to the cover.
fn share_of_light(
    brightness: &[f32],
    width: usize,
    (x, y): (usize, usize),
    coverage: f32,
    is_behind: impl Fn(usize) -> bool,
) -> f32 {
    let (mut behind, mut count) = (0.0, 0.0);
    for at in around((x, y), (width, brightness.len() / width), 2) {
        if is_behind(at) {
            behind += brightness[at];
            count += 1.0;
        }
    }
    let light = brightness[y * width + x];
    if count == 0.0 || light <= 0.0 {
        return coverage;
    }
    // Files whose edge pixels hold only one side's light would come out too low where it is brighter
    // behind the cover, and leave a rim of paper.
    (1.0 - (1.0 - coverage) * behind / count / light).max(coverage)
}

/// The two sleeves that give a pixel most of its light. Red: the first one's number plus 8 times the
/// second one's. Green and blue: their shares. Takes every sleeve's light and then all light.
fn pack_sleeves(lights: &[f32; RECENT + 1]) -> [u8; 4] {
    let (sleeves, all) = lights.split_at(RECENT);
    let largest = |other: usize| {
        (0..RECENT)
            .filter(|i| *i != other)
            .fold(usize::from(other == 0), |most, i| {
                if sleeves[i] > sleeves[most] { i } else { most }
            })
    };
    let first = largest(RECENT);
    let second = largest(first);
    // Where three meet, the third one's share goes to the other two, never to bare paper.
    let share = (sleeves.iter().sum::<f32>() / all[0]).min(1.0) * 255.0;
    let pair = sleeves[first] + sleeves[second];
    if pair <= 0.0 {
        return [0; 4];
    }
    let of_second = (share * sleeves[second] / pair).round();
    [
        (first + 8 * second) as u8,
        (share.round() - of_second) as u8,
        of_second as u8,
        0,
    ]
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
    use crate::room::Room;
    use crate::synthetic;

    static NEVER: AtomicBool = AtomicBool::new(false);

    fn unscaled() -> Fit {
        Fit::cover(synthetic::SIZE, synthetic::SIZE)
    }

    fn pictures(folder: &synthetic::Folder, fit: &Fit) -> Pictures {
        Room::open(folder.path())
            .expect("synthetic room")
            .pictures(fit)
    }

    fn whole() -> Area {
        Area::full(synthetic::SIZE)
    }

    #[test]
    fn a_pixel_keeps_its_two_largest_sleeves() {
        assert_eq!(pack_sleeves(&[0.0, 0.0, 0.0, 0.0, 0.0, 1.0]), [0; 4]);
        assert_eq!(
            pack_sleeves(&[2.0, 0.0, 0.0, 0.0, 0.0, 2.0])[1..3],
            [255, 0]
        );
        assert_eq!(
            pack_sleeves(&[0.0, 0.0, 0.0, 0.0, 3.0, 3.0])[..3],
            [4, 255, 0]
        );
        assert_eq!(
            pack_sleeves(&[0.0, 0.2, 0.8, 0.0, 0.0, 1.0])[..3],
            [2 + 8, 204, 51]
        );
        // Half desk, and three sleeves that share the rest.
        let [pair, first, second, _] = pack_sleeves(&[0.0, 0.1, 0.0, 0.8, 0.1, 2.0]);
        assert_eq!(pair, 3 + 8);
        assert_eq!(first + second, 128);
    }

    #[test]
    fn layers_and_masks_come_back_unchanged_at_their_own_size() {
        let folder = synthetic::folder("same-size");
        let pictures = pictures(&folder, &unscaled());
        let mut layers = Vec::new();
        let brightness = pictures
            .read_lights(&whole(), &NEVER, |_, pixels| layers.push(pixels))
            .expect("layers");
        let place = |at: usize| (at as u32 % synthetic::SIZE.0, at as u32 / synthetic::SIZE.0);
        for (i, layer) in layers.iter().enumerate() {
            for (at, value) in layer.iter().enumerate() {
                let (x, y) = place(at);
                assert_eq!(*value, rgb9e5::encode(synthetic::light(i, x, y, 5)));
            }
        }
        let masks = pictures.read_masks().expect("masks");
        let areas = pictures.areas(&masks, &brightness, &whole());
        let sleeves = pictures.sleeves(&masks, &brightness, &whole());
        let pairs = areas.as_chunks().0.iter().zip(sleeves.as_chunks::<4>().0);
        for (at, (areas, sleeves)) in pairs.enumerate() {
            let (x, y) = place(at);
            let [cover, label, picture, stack] = synthetic::mask(x, y, 5);
            assert_eq!(*areas, [cover, label, picture, 0]);
            match stack {
                0 => assert_eq!(*sleeves, [0; 4]),
                _ => {
                    assert_eq!(sleeves[0] & 7, stack / 40 - 1);
                    assert_eq!(sleeves[1..3], [255, 0]);
                }
            }
        }
    }

    #[test]
    fn a_part_of_the_screen_is_the_same_as_in_the_whole() {
        let folder = synthetic::folder("part");
        let screen = (211, 130);
        let pictures = pictures(&folder, &Fit::cover(synthetic::SIZE, screen));
        let part = Area {
            x: 120,
            y: 41,
            width: 66,
            height: 70,
        };
        let read = |area: &Area| {
            let mut first = Vec::new();
            let brightness = pictures
                .read_lights(area, &NEVER, |layer, pixels| {
                    if layer == 0 {
                        first = pixels;
                    }
                })
                .expect("layers");
            let masks = pictures.read_masks().expect("masks");
            // Rows that no screen pixel needs have no brightness, so take it from the whole.
            (first, brightness, masks)
        };
        let (all, brightness, masks) = read(&Area::full(screen));
        let (some, ..) = read(&part);
        let all_sleeves = pictures.sleeves(&masks, &brightness, &Area::full(screen));
        let some_sleeves = pictures.sleeves(&masks, &brightness, &part);
        for y in 0..part.height {
            for x in 0..part.width {
                let here = (y * part.width + x) as usize;
                let there = ((y + part.y) * screen.0 + x + part.x) as usize;
                assert_eq!(some[here], all[there]);
                let pixel = |of: &[u8], at: usize| of.as_chunks::<4>().0[at];
                assert_eq!(pixel(&some_sleeves, here), pixel(&all_sleeves, there));
            }
        }
    }

    #[test]
    fn the_edge_of_a_cover_counts_by_light() {
        let share = |brightness: &[f32]| {
            share_of_light(brightness, brightness.len(), (1, 0), 0.5, |at| at == 0)
        };
        // Half of the middle pixel is a cover ten times as bright as what is behind it.
        assert!((share(&[1.0, 5.5, 10.0]) - 10.0 / 11.0).abs() < 1e-3);
        // The pixel holds only the cover's light, and it is brighter behind it.
        assert_eq!(share(&[9.0, 1.0, 1.0]), 0.5);
        // The pixel holds only the light from behind.
        assert_eq!(share(&[1.0, 1.0, 10.0]), 0.5);
        let nothing_behind = share_of_light(&[5.5, 10.0], 2, (0, 0), 0.5, |_| false);
        assert_eq!(nothing_behind, 0.5);
    }

    #[test]
    fn the_rest_of_an_edge_goes_to_its_neighbour() {
        assert_eq!(sleeve(0), None);
        assert_eq!(sleeve(1), Some((0, 0.025)));
        assert_eq!([40, 200].map(sleeve), [Some((0, 1.0)), Some((4, 1.0))]);
        assert_eq!(sleeve(41), Some((1, 0.025)));
        assert_eq!(sleeve(201), None);

        let shares = |alphas: [u8; 3]| {
            let masks = alphas.map(|alpha| [0, 0, 0, alpha]);
            sleeves_of(&masks, &[1.0; 3], 3, (1, 0))
        };
        // Three quarters of the second sleeve, on the first one and on the desk.
        assert_eq!(shares([40, 70, 80]), [0.25, 0.75, 0.0, 0.0, 0.0]);
        assert_eq!(shares([0, 70, 80]), [0.0, 0.75, 0.0, 0.0, 0.0]);
        // Only its edge on the desk.
        assert_eq!(shares([0, 50, 80]), [0.0, 0.25, 0.0, 0.0, 0.0]);
        assert_eq!(shares([120, 80, 120]), [0.0, 1.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_cutout_ends_where_the_picture_does() {
        let folder = synthetic::folder("cutout");
        let (width, height) = synthetic::SIZE;
        let same = pictures(&folder, &unscaled())
            .read_cutout(&whole())
            .expect("cutout");
        for (at, pixel) in same.as_chunks::<4>().0.iter().enumerate() {
            let at = at as u32;
            assert_eq!(
                pixel[..2],
                synthetic::cutout(at % width, at / width, 5)[..2]
            );
        }
        let half = Fit::standing(synthetic::SIZE, synthetic::SIZE, 0.5);
        let half = pictures(&folder, &half);
        let small = half.read_cutout(&whole()).expect("cutout");
        for (at, pixel) in small.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (at as u32 % width, at as u32 / width);
            let inside = (width / 4..width * 3 / 4).contains(&x) && y >= height / 2;
            assert!(inside || *pixel == [0; 4], "{x} {y}");
        }
        assert!(small.contains(&255));
        std::fs::remove_file(folder.path().join("cutout.png")).expect("removed");
        assert!(half.read_cutout(&whole()).is_err());
    }

    #[test]
    fn a_short_or_mismatched_room_is_refused() {
        let folder = synthetic::folder("short");
        let path = folder.path().join("room.bin");
        let bytes = std::fs::read(&path).expect("room.bin");
        std::fs::write(&path, &bytes[..bytes.len() - 5]).expect("write");
        let pictures = pictures(&folder, &unscaled());
        assert!(pictures.read_lights(&whole(), &NEVER, |_, _| {}).is_err());
        assert!(Room::open(&folder.path().join("nowhere")).is_err());
    }
}
