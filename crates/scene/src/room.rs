//! The room's files, written by `art/build.py`. Formats: assets/FORMATS.md.

use std::path::{Path, PathBuf};

use glam::DVec2;
use windows::Data::Json::{JsonArray, JsonObject, JsonValueType};
use windows::core::h;

use crate::Error;
use crate::geometry::{Area, Fit, Quad};
use crate::motion::RECENT;
use crate::pictures::Pictures;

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
    /// The top of the volume knob.
    pub knob: Option<Quad>,
    /// The part of the picture, as `stack_area`, for which knob.bin holds the light on the knob's mark.
    pub knob_area: Option<[u32; 4]>,
    /// Outlines of things that can be clicked or turned, by name.
    pub touch: Vec<(String, Vec<DVec2>)>,
    /// Left, top, width and height of the part, in pixels of the room's picture, that has pictures of
    /// its own for fewer records in the stack.
    pub stack_area: Option<[u32; 4]>,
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
        if room.knob_area.is_some() && !folder.join("knob.bin").is_file() {
            crate::log::write(&format!("{}: no knob.bin, so no mark", folder.display()));
            room.knob_area = None;
        }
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
            knob: quad("knob")?,
            knob_area: area(&json, "knob_area", size)?,
            touch: outlines(&json)?,
            stack_area: area(&json, "stack_area", size)?,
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

    /// The part of the screen that changes with the stack.
    pub fn stack_on_screen(&self, fit: &Fit, screen: (u32, u32)) -> Option<Area> {
        let Some(area) = self.stack_area else {
            let corners = self.recent.iter().flatten().flatten();
            return Area::around(corners.map(|corner| fit.place(*corner)), 2.0, screen);
        };
        Area::inside(area, fit, screen)
    }

    /// The room's own big pictures, for a screen it lies on like this.
    pub fn pictures(&self, fit: &Fit) -> Pictures {
        let folder = self.folder.clone();
        Pictures::new(folder, self.size, self.lights.len(), fit, DVec2::ZERO)
    }

    /// The light on the knob's mark, and the part of the screen it is for.
    pub fn knob_pictures(&self, fit: &Fit, screen: (u32, u32)) -> Option<(Pictures, Area)> {
        let part = self.knob_area?;
        let [x, y, width, height] = part;
        let corner = DVec2::new(f64::from(x), f64::from(y));
        let lights = self.lights.len();
        let pictures = Pictures::new(self.folder.clone(), (width, height), lights, fit, corner);
        Some((
            pictures.with_light("knob.bin"),
            Area::inside(part, fit, screen)?,
        ))
    }

    /// The same for the part around the stack while only `count` records lie there. `None` if the
    /// room has no such pictures.
    pub fn stack_pictures(&self, fit: &Fit, count: usize) -> Option<Pictures> {
        let [x, y, width, height] = self.stack_area?;
        let folder = self.folder.join("stack").join(count.to_string());
        let corner = DVec2::new(f64::from(x), f64::from(y));
        let lights = self.lights.len();
        Some(Pictures::new(folder, (width, height), lights, fit, corner))
    }
}

fn outlines(json: &JsonObject) -> Result<Vec<(String, Vec<DVec2>)>, Error> {
    if !json.HasKey(h!("touch"))? {
        return Ok(Vec::new());
    }
    let named = json.GetNamedObject(h!("touch"))?;
    let mut outlines = Vec::new();
    for entry in named.First()? {
        let points = entry.Value()?.GetArray()?;
        let points = (0..points.Size()?).map(|i| point(&points.GetArrayAt(i)?));
        outlines.push((
            entry.Key()?.to_string(),
            points.collect::<Result<_, Error>>()?,
        ));
    }
    Ok(outlines)
}

/// A part of the picture, in whole pixels.
fn area(json: &JsonObject, name: &str, size: DVec2) -> Result<Option<[u32; 4]>, Error> {
    if !json.HasKey(&name.into())? {
        return Ok(None);
    }
    let values = json.GetNamedArray(&name.into())?;
    let mut area = [0; 4];
    for (i, value) in area.iter_mut().enumerate() {
        let number = values.GetNumberAt(i as u32)?;
        *value = number as u32;
        if f64::from(*value) != number {
            return Err(format!("{name} is not in whole pixels").into());
        }
    }
    let [x, y, width, height] = area.map(f64::from);
    if width < 1.0 || height < 1.0 || x + width > size.x || y + height > size.y {
        return Err(format!("{name} lies outside the picture").into());
    }
    Ok(Some(area))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic;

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
    fn the_area_of_the_stack_has_to_fit() {
        let area = |area: &str| {
            let text = format!(
                r#"{{"size":[8,6],"layers":["key"],"exposure":0,"quads":{{}},"stack_area":{area}}}"#
            );
            Room::parse(&text).map(|room| room.stack_area)
        };
        assert_eq!(area("[2,1,6,5]").expect("fits"), Some([2, 1, 6, 5]));
        for wrong in [
            "[2,1,7,5]",
            "[-1,0,3,3]",
            "[0,0,0,3]",
            "[0.5,0,3,3]",
            "[0,0,3]",
            "3",
        ] {
            assert!(area(wrong).is_err(), "{wrong}");
        }
    }
}
