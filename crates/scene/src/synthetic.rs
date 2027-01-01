//! A tiny made-up room in the real file formats, for tests.

use std::path::{Path, PathBuf};

use crate::image::save_png;
use crate::rgb9e5;

pub const SIZE: (u32, u32) = (160, 96);
pub const LIGHTS: [&str; 5] = ["left", "lamp", "right", "strip", "ceiling"];
pub const EXPOSURE: f64 = 0.55;
const TONE_SIZE: u32 = 48;
const TONE_RANGE: (f32, f32) = (-12.0, 5.0);

/// Areas as left, top, right, bottom in 0..1, all upright rectangles.
pub const COVER: [f64; 4] = [0.05, 0.2, 0.35, 0.7];
pub const LABEL: [f64; 4] = [0.4, 0.4, 0.6, 0.7];
pub const PICTURE: [f64; 4] = [0.4, -0.2, 0.6, 0.2];
/// Its area is exactly this, so the mark has light of its own.
pub const KNOB: [f64; 4] = [0.4, 0.75, 0.5, 0.95];
pub const LAMP: [f64; 4] = [0.8, 0.2, 0.9, 0.4];
pub const KNOB_AREA: [u32; 4] = [64, 72, 16, 20];
pub fn recent(index: usize) -> [f64; 4] {
    let shift = index as f64 * 0.02;
    [0.7 + shift, 0.5 + shift, 0.85 + shift, 0.75 + shift]
}

/// The part of the picture that `add_stack` makes pictures of: left, top, width, height.
pub const STACK_AREA: [u32; 4] = [108, 44, 48, 40];

/// An `assets` folder in which only the evening's wide view exists, until `add` copies it.
pub struct Folder {
    assets: PathBuf,
    room: PathBuf,
}

impl Folder {
    pub fn assets(&self) -> &Path {
        &self.assets
    }

    /// Makes the same room available for another view, then lets the caller change its files.
    pub fn add(&self, look: &crate::Look) -> PathBuf {
        let room = self.assets.join(look.folder());
        std::fs::create_dir_all(&room).expect("test folder");
        for file in std::fs::read_dir(&self.room).expect("room") {
            let file = file.expect("file").path();
            let name = file.file_name().expect("name");
            if file.is_dir() {
                continue;
            }
            std::fs::copy(&file, room.join(name)).expect("copied");
        }
        room
    }

    pub fn path(&self) -> &Path {
        &self.room
    }

    /// Pictures for fewer records in the stack.
    pub fn add_stack(&self) {
        let path = self.room.join("scene.json");
        let text = std::fs::read_to_string(&path).expect("scene.json");
        let text = text.replacen('{', &format!("{{\"stack_area\":{STACK_AREA:?},"), 1);
        std::fs::write(&path, text).expect("scene.json");
        for count in 0..5 {
            let folder = self.room.join("stack").join(count.to_string());
            std::fs::create_dir_all(&folder).expect("test folder");
            write_pictures(&folder, STACK_AREA, count);
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.assets);
    }
}

/// Where a record is missing there is only the darker desk.
pub fn light(layer: usize, x: u32, y: u32, count: usize) -> [f32; 3] {
    let missing = mask(x, y, count)[3] == 0 && mask(x, y, 5)[3] > 0;
    let (u, v) = (x as f32 / SIZE.0 as f32, y as f32 / SIZE.1 as f32);
    let shape = [1.0 - u, u * v, u, 0.3, 1.0 - v][layer];
    [0.20, 0.12, 0.06]
        .map(|tint| tint * shape + 0.002)
        .map(|value| if missing { value * 0.2 } else { value })
}

fn holds(area: [f64; 4], x: u32, y: u32) -> bool {
    let u = (f64::from(x) + 0.5) / f64::from(SIZE.0);
    let v = (f64::from(y) + 0.5) / f64::from(SIZE.1);
    area[0] <= u && u < area[2] && area[1] <= v && v < area[3]
}

fn in_label(x: u32, y: u32) -> bool {
    let u = (f64::from(x) + 0.5) / f64::from(SIZE.0);
    let v = (f64::from(y) + 0.5) / f64::from(SIZE.1);
    let across = (u - LABEL[0]) / (LABEL[2] - LABEL[0]) * 2.0 - 1.0;
    let down = (v - LABEL[1]) / (LABEL[3] - LABEL[1]) * 2.0 - 1.0;
    across * across + down * down < 1.0
}

/// As in masks.png, with `count` records in the stack.
pub fn mask(x: u32, y: u32, count: usize) -> [u8; 4] {
    let top = (0..count).rev().find(|i| holds(recent(*i), x, y));
    let full = |inside: bool| if inside { 255 } else { 0 };
    [
        full(holds(COVER, x, y)),
        full(in_label(x, y)),
        full(holds(PICTURE, x, y)),
        top.map_or(0, |i| 40 * (i as u8 + 1)),
    ]
}

/// As in cutout.png: the cover, the label and the stack stay, with a shadow under label and stack.
pub fn cutout(x: u32, y: u32, count: usize) -> [u8; 4] {
    let [cover, label, _, stack] = mask(x, y, count);
    let stays = cover > 0 || label > 0 || stack > 0;
    let below = holds([LABEL[0], LABEL[3], LABEL[2], LABEL[3] + 0.1], x, y)
        || (count > 0 && holds([0.72, 0.84, 0.93, 0.87], x, y));
    [
        if stays { 255 } else { 0 },
        if below { 128 } else { 0 },
        0,
        255,
    ]
}

/// A simple stand-in for the tone curve, with some mixing between channels.
fn tone(colour: [f32; 3]) -> [f32; 3] {
    let grey = colour.iter().sum::<f32>() / 3.0;
    colour.map(|value| {
        let value = value * 0.8 + grey * 0.2;
        (value / (value + 0.4)).powf(1.0 / 2.2)
    })
}

pub fn tone_file() -> Vec<u8> {
    let mut bytes = b"RTONE1\0\0".to_vec();
    bytes.extend(TONE_SIZE.to_le_bytes());
    bytes.extend(TONE_RANGE.0.to_le_bytes());
    bytes.extend(TONE_RANGE.1.to_le_bytes());
    let value = |i: u32| {
        let share = i as f32 / (TONE_SIZE - 1) as f32;
        (TONE_RANGE.0 + (TONE_RANGE.1 - TONE_RANGE.0) * share).exp2()
    };
    for b in 0..TONE_SIZE {
        for g in 0..TONE_SIZE {
            for r in 0..TONE_SIZE {
                let colour = tone([value(r), value(g), value(b)]);
                bytes.extend(colour.map(|value| (value * 255.0).round() as u8));
                bytes.push(255);
            }
        }
    }
    bytes
}

fn corners([left, top, right, bottom]: [f64; 4]) -> String {
    format!("[[{left},{top}],[{right},{top}],[{right},{bottom}],[{left},{bottom}]]")
}

/// room.bin, masks.png and cutout.png for a part of the picture with `count` records in the stack.
fn write_pictures(folder: &Path, [left, top, width, height]: [u32; 4], count: usize) {
    let mut room = b"RNOUT2\0\0".to_vec();
    for value in [width, height, LIGHTS.len() as u32] {
        room.extend(value.to_le_bytes());
    }
    let save = |name: &str, pixel: &dyn Fn(u32, u32) -> [u8; 4]| {
        let mut pixels = Vec::new();
        for y in top..top + height {
            for x in left..left + width {
                let [r, g, b, a] = pixel(x, y);
                pixels.extend([b, g, r, a]);
            }
        }
        let path = folder.join(name);
        save_png(&path, (width, height), &pixels).expect(name);
        path
    };
    save("masks.png", &|x, y| mask(x, y, count));
    save("cutout.png", &|x, y| cutout(x, y, count));
    for layer in 0..LIGHTS.len() {
        // The PNG's red, green, blue and alpha are the value's bytes in this order.
        let path = save("layer.png", &|x, y| {
            rgb9e5::encode(light(layer, x, y, count)).to_le_bytes()
        });
        let png = std::fs::read(&path).expect("layer");
        room.extend((png.len() as u32).to_le_bytes());
        room.extend(png);
    }
    std::fs::write(folder.join("room.bin"), room).expect("room.bin");
}

/// The light on the knob's mark: the same everywhere, and much brighter than anything else.
pub const MARK_LIGHT: [f32; 3] = [0.1, 0.1, 0.1];

fn write_knob(folder: &Path) {
    let [_, _, width, height] = KNOB_AREA;
    let mut file = b"RNOUT2\0\0".to_vec();
    for value in [width, height, LIGHTS.len() as u32] {
        file.extend(value.to_le_bytes());
    }
    let pixels = rgb9e5::encode(MARK_LIGHT).to_le_bytes();
    let [r, g, b, a] = pixels;
    let path = folder.join("layer.png");
    let pixels = [b, g, r, a].repeat((width * height) as usize);
    save_png(&path, (width, height), &pixels).expect("knob");
    let png = std::fs::read(&path).expect("knob");
    for _ in LIGHTS {
        file.extend((png.len() as u32).to_le_bytes());
        file.extend(&png);
    }
    std::fs::write(folder.join("knob.bin"), file).expect("knob.bin");
}

/// Writes the room to a new folder that disappears with the returned value.
pub fn folder(name: &str) -> Folder {
    let path = std::env::temp_dir().join(format!("runout-scene-{}-{name}", std::process::id()));
    let folder = Folder {
        room: path.join(crate::Look::default().folder()),
        assets: path,
    };
    std::fs::create_dir_all(&folder.room).expect("test folder");
    let write = |name: &str, bytes: &[u8]| {
        std::fs::write(folder.room.join(name), bytes).expect("test file");
    };

    write("tone.bin", &tone_file());
    write_pictures(&folder.room, [0, 0, SIZE.0, SIZE.1], 5);
    write_knob(&folder.room);

    let mut quads = vec![
        format!("\"cover\":{}", corners(COVER)),
        format!("\"label\":{}", corners(LABEL)),
        format!("\"picture\":{}", corners(PICTURE)),
        format!("\"knob\":{}", corners(KNOB)),
    ];
    quads.extend((0..5).map(|i| format!("\"recent{i}\":{}", corners(recent(i)))));
    let json = format!(
        "{{\"size\":[{},{}],\"layers\":[\"{}\"],\"exposure\":{EXPOSURE},\"quads\":{{{}}},\
         \"knob_area\":{KNOB_AREA:?},\"touch\":{{\"knob\":{},\"record\":{},\"lamp\":{}}},\"bulb\":{{\"centre\":[0.85,0.3],\"radius\":0.04}}}}",
        SIZE.0,
        SIZE.1,
        LIGHTS.join("\",\""),
        quads.join(","),
        corners(KNOB),
        corners(LABEL),
        corners(LAMP)
    );
    write("scene.json", json.as_bytes());
    folder
}
