use std::sync::Arc;
use std::time::Duration;

use glam::DVec2;

use super::covers::PAPER;
use super::*;
use crate::geometry::{Area, Fit};
use crate::offscreen::Offscreen;
use crate::rgb9e5;
use crate::room::Room;
use crate::state::{Framing, LyricsStyle, Picture, SceneKind, State, Verse};
use crate::synthetic;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

fn solid(colour: [u8; 4]) -> Arc<Picture> {
    Arc::new(Picture::new(8, 8, colour.repeat(64)).expect("picture"))
}

/// Red top left, green top right, blue bottom right, black bottom left.
fn quarters() -> Arc<Picture> {
    let pixels = (0..64 * 64).flat_map(|i| match (i % 64 < 32, i / 64 < 32) {
        (true, true) => RED,
        (false, true) => GREEN,
        (false, false) => BLUE,
        (true, false) => BLACK,
    });
    Arc::new(Picture::new(64, 64, pixels.collect()).expect("picture"))
}

struct Stage {
    room: Room,
    screen: Offscreen,
    scene: RoomScene,
    handle: Handle,
    start: Instant,
    folder: synthetic::Folder,
}

impl Stage {
    fn new(name: &str, size: (u32, u32), state: State) -> Self {
        Self::in_folder(synthetic::folder(name), size, state)
    }

    /// With pictures for every number of records in the stack.
    fn with_stack(name: &str, size: (u32, u32), state: State) -> Self {
        let folder = synthetic::folder(name);
        folder.add_stack();
        Self::in_folder(folder, size, state)
    }

    fn in_folder(folder: synthetic::Folder, size: (u32, u32), state: State) -> Self {
        let handle = Handle::default();
        handle.set(state);
        let screen = Offscreen::new(size).expect("GPU");
        let mut scene = RoomScene::new(folder.assets().to_path_buf(), handle.clone());
        scene.prepare(&screen.target()).expect("prepare");
        Self {
            room: Room::open(folder.path()).expect("room"),
            screen,
            scene,
            handle,
            start: Instant::now(),
            folder,
        }
    }

    fn draw(&mut self, seconds: f64) -> Next {
        let now = self.start + Duration::from_secs_f64(seconds);
        let next = self
            .scene
            .draw(&self.screen.target(), &self.screen.view(), now)
            .expect("draw");
        self.screen.finish().expect("no GPU errors");
        next
    }

    fn look(&self, change: impl FnOnce(&mut Look)) {
        self.handle.update(|state| change(&mut state.look));
    }

    /// Draws 60 frames a second from `seconds` on until the wished look is on screen. The loader
    /// works in real time, so this waits for it. Returns the time after the last frame.
    fn settle(&mut self, mut seconds: f64) -> f64 {
        for _ in 0..2000 {
            self.draw(seconds);
            seconds += 1.0 / 60.0;
            if self.scene.shown().is_some_and(|(_, busy)| !busy) {
                return seconds;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("the change never ended");
    }

    /// Draws 60 frames a second until nothing changes any more. Returns the time after the last one.
    fn rest(&mut self, mut seconds: f64) -> f64 {
        for _ in 0..2000 {
            let next = self.draw(seconds);
            seconds += 1.0 / 60.0;
            let gpu = self.scene.stage.as_ref().expect("prepared");
            assert!(gpu.shown.stack.in_memory().len() <= 2);
            if next == Next::WhenWoken {
                return seconds;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("it never came to rest");
    }

    fn stack(&self, recent: &[Arc<Picture>]) {
        self.handle.update(|state| state.recent = recent.to_vec());
    }

    /// Draws until the new room starts to fade in. Returns the time of the first such frame.
    fn until_fading(&mut self, mut seconds: f64) -> f64 {
        for _ in 0..2000 {
            self.draw(seconds);
            let stage = self.scene.stage.as_ref().expect("prepared");
            if matches!(stage.change, Change::Fading(..)) {
                return seconds;
            }
            seconds += 1.0 / 60.0;
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("the new room never came");
    }

    fn shown(&self) -> &Look {
        self.scene.shown().expect("prepared").0
    }

    /// Red, green, blue at a point given in 0..1 of an area.
    fn pixel(&self, area: [f64; 4], u: f64, v: f64) -> [u8; 3] {
        let (width, height) = synthetic::SIZE;
        let x = ((area[0] + (area[2] - area[0]) * u) * f64::from(width)) as usize;
        let y = ((area[1] + (area[3] - area[1]) * v) * f64::from(height)) as usize;
        let at = (y * width as usize + x) * 4;
        let picture = self.screen.read().expect("read back");
        [picture[at + 2], picture[at + 1], picture[at]]
    }

    /// Which quarter of `quarters` shows at a point.
    fn quarter(&self, area: [f64; 4], u: f64, v: f64) -> char {
        let [r, g, b] = self.pixel(area, u, v).map(i32::from);
        if r > g + 20 && r > b + 20 {
            'r'
        } else if g > r + 20 && g > b + 20 {
            'g'
        } else if b > r + 20 && b > g + 20 {
            'b'
        } else {
            'k'
        }
    }

    fn quarters_of(&self, area: [f64; 4]) -> String {
        [(0.3, 0.3), (0.7, 0.3), (0.7, 0.7), (0.3, 0.7)]
            .map(|(u, v)| self.quarter(area, u, v))
            .iter()
            .collect()
    }
}

fn linear(value: u8) -> f32 {
    let value = f32::from(value) / 255.0;
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// The tone table looked up with linear filtering in three directions.
fn tone(room: &Room, colour: [f32; 3]) -> [f32; 3] {
    let tone = &room.tone;
    let last = (tone.size - 1) as f32;
    let place = colour.map(|value| {
        let stops = (value * (room.exposure as f32).exp2()).max(1e-10).log2();
        ((stops - tone.range.0) / (tone.range.1 - tone.range.0)).clamp(0.0, 1.0) * last
    });
    let mut sum = [0.0; 3];
    for corner in 0..8u32 {
        let mut share = 1.0;
        let mut at = 0;
        for axis in (0..3).rev() {
            let low = place[axis].floor().min(last - 1.0);
            let high = corner >> axis & 1;
            let part = place[axis] - low;
            share *= if high == 1 { part } else { 1.0 - part };
            at = at * tone.size as usize + low as usize + high as usize;
        }
        for (channel, sum) in sum.iter_mut().enumerate() {
            *sum += share * f32::from(tone.table[at * 4 + channel]) / 255.0;
        }
    }
    sum
}

#[test]
fn the_picture_matches_a_slow_reference() {
    let recent = [[20, 160, 90, 255], [120, 130, 240, 255]];
    let mut stage = Stage::new("reference", synthetic::SIZE, reference_state(&recent));
    // Without pictures for fewer records the lower places stay paper.
    let places = [PAPER, PAPER, PAPER, recent[1], recent[0]];
    matches_reference(&mut stage, &places);
}

#[test]
fn every_number_of_records_matches_a_slow_reference() {
    for count in 0..=6 {
        let recent = &RECORDS[..count];
        let name = format!("reference-{count}");
        let mut stage = Stage::with_stack(&name, synthetic::SIZE, reference_state(recent));
        let mut places = recent[..count.min(5)].to_vec();
        places.reverse();
        matches_reference(&mut stage, &places);
    }
}

const RECORDS: [[u8; 4]; 6] = [
    [20, 160, 90, 255],
    [120, 130, 240, 255],
    [200, 40, 160, 255],
    [30, 30, 40, 255],
    [220, 210, 60, 255],
    [255, 255, 255, 255],
];
const REFERENCE_COVER: [u8; 4] = [200, 90, 30, 255];

fn reference_state(recent: &[[u8; 4]]) -> State {
    State {
        cover: Some(solid(REFERENCE_COVER)),
        recent: recent.iter().copied().map(solid).collect(),
        ..State::default()
    }
}

/// `places` are the colours of the records in the stack, the lowest first.
fn matches_reference(stage: &mut Stage, places: &[[u8; 4]]) {
    let gpu = stage.scene.stage.as_mut().expect("prepared");
    gpu.shown.use_paper_for_the_picture(&gpu.kit);
    stage.draw(0.0);
    let picture = stage.screen.read().expect("read back");

    let ink = |colour: [u8; 4]| [0, 1, 2].map(|i| linear(colour[i]) * 0.97 + 0.012);
    let bulb = stage.room.bulb.as_ref().expect("a bulb");
    let (bulb, radius) = (
        bulb.centre * DVec2::new(160.0, 96.0),
        bulb.radius as f32 * 96.0,
    );
    let mut worst = 0.0f32;
    for (i, pixel) in picture.as_chunks::<4>().0.iter().enumerate() {
        let (x, y) = (i as u32 % 160, i as u32 / 160);
        let mask = synthetic::mask(x, y, places.len());
        let mut light = [0.0; 3];
        for layer in 0..5 {
            let part = rgb9e5::decode(rgb9e5::encode(synthetic::light(layer, x, y, places.len())));
            light = [0, 1, 2].map(|c| light[c] + part[c]);
        }
        let mut print = |colour: [f32; 3], share: f32| {
            light = [0, 1, 2].map(|c| light[c] * (1.0 + (colour[c] - 1.0) * share));
        };
        // `usual_stand_light` in loader.rs.
        let lit = [2.4, 2.7, 3.1];
        print(
            [0, 1, 2].map(|c| ink(REFERENCE_COVER)[c] * lit[c]),
            f32::from(mask[0]) / 255.0,
        );
        print(ink(REFERENCE_COVER), f32::from(mask[1]) / 255.0);
        print(ink(PAPER), f32::from(mask[2]) / 255.0);
        if mask[3] > 0 {
            print(ink(places[usize::from(mask[3] / 40 - 1)]), 1.0);
        }
        if let Some(share) = on_the_mark(x, y) {
            if (0.01..0.99).contains(&share) {
                continue;
            }
            if share > 0.5 {
                // Packed like all light, and once in each of the five layers.
                light = rgb9e5::decode(rgb9e5::encode(synthetic::MARK_LIGHT)).map(|v| v * 5.0);
            }
        }
        let away = (DVec2::new(f64::from(x) + 0.5, f64::from(y) + 0.5) - bulb).as_vec2() / radius;
        let d = away.length_squared();
        let glow = 0.35 * (-d / 1.8).exp() + 0.085 * (-d / 10.0).exp() + 0.018 * (-d / 70.0).exp();
        let light = [0, 1, 2].map(|c| light[c] + glow * [1.0, 0.42, 0.13][c]);
        let wanted = tone(&stage.room, light);
        for c in 0..3 {
            worst = worst.max((wanted[c] * 255.0 - f32::from(pixel[2 - c])).abs());
        }
        assert_eq!(pixel[3], 255);
    }
    // Rounding and dither make up one step; the rest is the precision of the GPU's filtering.
    assert!(worst < 2.0, "off by {worst} display steps");
}

/// How much of a pixel the mark of the knob fills while it points up, as the shader works it out.
fn on_the_mark(x: u32, y: u32) -> Option<f64> {
    let [left, top, right, bottom] = synthetic::KNOB;
    let (width, height) = ((right - left) * 160.0, (bottom - top) * 96.0);
    let across = (f64::from(x) + 0.5 - left * 160.0) / width * 2.0 - 1.0;
    let down = (f64::from(y) + 0.5 - top * 96.0) / height * 2.0 - 1.0;
    let inside = (0.085 - across.abs()).min(down + 0.86).min(-0.22 - down);
    let pixel = 2.0 / width.min(height);
    (across.hypot(down) < 1.2).then(|| (inside / pixel + 0.5).clamp(0.0, 1.0))
}

#[test]
fn the_mark_of_the_knob_follows_the_volume() {
    let screen = (synthetic::SIZE.0 * 8, synthetic::SIZE.1 * 8);
    let state = State {
        volume: 0.0,
        ..State::default()
    };
    let mut stage = Stage::new("knob", screen, state);
    // Brightness at some angle on the knob, clockwise from the top, where the mark would be.
    let brightness = |stage: &Stage, degrees: f64| {
        let picture = stage.screen.read().expect("read back");
        let [left, top, right, bottom] = synthetic::KNOB;
        let (sin, cos) = degrees.to_radians().sin_cos();
        let u = (left + right) / 2.0 + (right - left) / 2.0 * 0.55 * sin;
        let v = (top + bottom) / 2.0 - (bottom - top) / 2.0 * 0.55 * cos;
        let (x, y) = (u * f64::from(screen.0), v * f64::from(screen.1));
        let at = (y as usize * screen.0 as usize + x as usize) * 4;
        u32::from(picture[at]) + u32::from(picture[at + 1]) + u32::from(picture[at + 2])
    };
    let angles = [-135.0, 0.0, 67.5, 135.0];
    let mut seconds = 0.0;
    for (volume, marked) in [(0.0, -135.0), (0.5, 0.0), (0.75, 67.5), (1.0, 135.0)] {
        stage.handle.update(|state| state.volume = volume);
        seconds = stage.rest(seconds);
        let on = brightness(&stage, marked);
        for other in angles.into_iter().filter(|angle| *angle != marked) {
            let off = brightness(&stage, other);
            assert!(
                on > off + 60,
                "{volume}: {on} at {marked}, {off} at {other}"
            );
        }
    }
    // The pointer lights it up, and only it.
    let before = stage.screen.read().expect("read back");
    let dark = brightness(&stage, 0.0);
    stage.handle.update(|state| state.knob_lit = true);
    stage.rest(seconds);
    assert!(brightness(&stage, 0.0) > dark);
    let after = stage.screen.read().expect("read back");
    let changed = before.iter().zip(&after).filter(|(a, b)| a != b).count() / 4;
    assert!(changed < 128 * 154, "{changed} pixels changed");
}

#[test]
fn the_lamp_can_be_switched_off_and_on() {
    let mut stage = Stage::new("lamp", synthetic::SIZE, State::default());
    let mut sum = |on: bool, seconds: f64| {
        stage.handle.update(|state| state.lamp_on = on);
        let seconds = stage.rest(seconds);
        let picture = stage.screen.read().expect("read back");
        (picture.iter().map(|v| u64::from(*v)).sum::<u64>(), seconds)
    };
    let (lit, seconds) = sum(true, 0.0);
    let (dark, seconds) = sum(false, seconds + 1.0);
    let (again, _) = sum(true, seconds + 1.0);
    assert!(dark < lit);
    assert_eq!(lit, again);
}

#[test]
fn a_room_without_a_lamp_to_click_comes_lit() {
    let state = State {
        lamp_on: false,
        ..State::default()
    };
    let mut stage = Stage::new("lamp-gone", synthetic::SIZE, state.clone());
    let hide_lamp = |folder: &synthetic::Folder| {
        let path = folder.add(&day()).join("scene.json");
        let text = std::fs::read_to_string(&path).expect("scene.json");
        std::fs::write(&path, text.replace("\"lamp\":", "\"none\":")).expect("scene.json");
    };
    hide_lamp(&stage.folder);
    let seconds = stage.rest(0.0);
    let dark = stage.screen.read().expect("read back");
    stage.look(|look| *look = day());
    // Nobody wakes it after this.
    stage.rest(seconds);
    assert_eq!(*stage.shown(), day());
    let after = stage.screen.read().expect("read back");
    assert!(after != dark);

    let mut lit = Stage::new("lamp-there", synthetic::SIZE, State::default());
    hide_lamp(&lit.folder);
    lit.look(|look| *look = day());
    lit.scene.prepare(&lit.screen.target()).expect("day");
    lit.rest(0.0);
    assert!(after == lit.screen.read().expect("read back"));
}

#[test]
fn a_scene_says_what_can_be_touched_for_as_long_as_it_lives() {
    use crate::touch::{Screens, Thing};
    use runout_desktop::geometry::Rect;
    let folder = synthetic::folder("touchable");
    let screen = Offscreen::new(synthetic::SIZE).expect("GPU");
    let screens = Screens::default();
    let scene = RoomScene::new(folder.assets().to_path_buf(), Handle::default());
    // A monitor to the left of the main one.
    let mut scene = scene.touchable(&screens, Rect::new(-160, 0, 0, 96));
    assert!(screens.find(-88, 80).is_none());
    scene.prepare(&screen.target()).expect("prepare");
    let drawn = scene.draw(&screen.target(), &screen.view(), Instant::now());
    drawn.expect("draw");
    let (map, (x, y)) = screens.find(-88, 80).expect("a monitor");
    assert_eq!(map.at(x, y, 0), Some(Thing::Knob));
    drop(scene);
    assert!(screens.find(-88, 80).is_none());
}

#[test]
fn cover_and_label_are_upright_at_rest() {
    let state = State {
        cover: Some(quarters()),
        recent: vec![quarters()],
        ..State::default()
    };
    let mut stage = Stage::new("upright", synthetic::SIZE, state);
    stage.draw(0.0);
    assert_eq!(stage.quarters_of(synthetic::COVER), "rgbk");
    assert_eq!(stage.quarters_of(synthetic::LABEL), "rgbk");
    assert_eq!(stage.quarters_of(synthetic::recent(4)), "rgbk");
}

#[test]
fn the_label_turns_clockwise_and_the_cover_does_not() {
    let state = State {
        spinning: true,
        cover: Some(quarters()),
        ..State::default()
    };
    let mut stage = Stage::new("clockwise", synthetic::SIZE, state);
    let mut frame = 0;
    let mut turned = 0.0;
    while turned < 90.0 {
        assert_eq!(stage.draw(f64::from(frame) / 60.0), Next::Vsync);
        frame += 1;
        turned = stage
            .scene
            .motion
            .as_ref()
            .expect("motion")
            .turn
            .angle()
            .to_degrees();
    }
    assert!(turned < 95.0);
    // A quarter turn to the right moves the top left to the top right.
    assert_eq!(stage.quarters_of(synthetic::LABEL), "krgb");
    assert_eq!(stage.quarters_of(synthetic::COVER), "rgbk");
}

#[test]
fn a_track_change_crossfades_then_leaves_exactly_the_new_picture() {
    let (old, new) = (solid([230, 40, 30, 255]), solid([20, 60, 220, 255]));
    let mut state = State {
        cover: Some(old.clone()),
        title: "Before".into(),
        ..State::default()
    };
    let mut stage = Stage::new("change", synthetic::SIZE, state.clone());
    assert_eq!(stage.draw(0.0), Next::WhenWoken);
    let before = stage.pixel(synthetic::COVER, 0.5, 0.5);

    state.cover = Some(new);
    state.recent = vec![old];
    state.title = "After".into();
    stage.handle.set(state.clone());
    assert_eq!(stage.draw(1.0), Next::Vsync);
    assert_eq!(stage.pixel(synthetic::COVER, 0.5, 0.5), before);
    assert_eq!(stage.draw(1.165), Next::Vsync);
    let half = [synthetic::COVER, synthetic::LABEL].map(|area| stage.pixel(area, 0.5, 0.5));
    assert_eq!(stage.draw(1.34), Next::Vsync);
    let after = [synthetic::COVER, synthetic::LABEL].map(|area| stage.pixel(area, 0.5, 0.5));
    assert!(
        after[0][0] < half[0][0] && half[0][0] < before[0],
        "{before:?} {half:?} {after:?}"
    );
    assert!(half[1][0] > after[1][0] && half[1][2] < after[1][2]);
    assert_eq!(stage.draw(1.5), Next::Vsync);
    assert_eq!(stage.draw(1.7), Next::WhenWoken);

    // Only parts were redrawn on the way, so compare with a scene that starts out this way.
    let mut fresh = Stage::new("change-fresh", synthetic::SIZE, state);
    fresh.draw(0.0);
    assert!(stage.screen.read().expect("read") == fresh.screen.read().expect("read"));
}

#[test]
fn without_a_cover_the_paper_is_plain_and_warm() {
    let mut stage = Stage::new("paper", synthetic::SIZE, State::default());
    assert_eq!(stage.draw(0.0), Next::WhenWoken);
    let [r, g, b] = stage.pixel(synthetic::COVER, 0.5, 0.5);
    assert!(r > g && g > b && r > 60, "{r} {g} {b}");
}

#[test]
fn it_fits_other_screens_and_can_be_prepared_again() {
    let state = State {
        cover: Some(quarters()),
        title: "A title".into(),
        ..State::default()
    };
    for size in [(240, 100), (100, 150), (321, 200)] {
        let mut stage = Stage::new(&format!("size-{}", size.0), size, state.clone());
        stage.draw(0.0);
        let first = stage.screen.read().expect("read");
        stage.scene.prepare(&stage.screen.target()).expect("again");
        stage.draw(0.1);
        assert!(first == stage.screen.read().expect("read"));
    }
}

#[test]
fn drawing_before_preparing_is_an_error_not_a_crash() {
    let screen = Offscreen::new((32, 32)).expect("GPU");
    let mut scene = RoomScene::new(PathBuf::from("nowhere"), Handle::default());
    assert!(
        scene
            .draw(&screen.target(), &screen.view(), Instant::now())
            .is_err()
    );
    assert!(scene.prepare(&screen.target()).is_err());
}

fn day() -> Look {
    Look {
        scene: SceneKind::Day,
        ..Look::default()
    }
}

/// The made-up room as the day, with other lights and brighter.
fn add_day(folder: &synthetic::Folder) {
    let path = folder.add(&day()).join("scene.json");
    let text = std::fs::read_to_string(&path).expect("scene.json");
    let text = text
        .replace("\"left\"", "\"sun_a\"")
        .replace("\"right\"", "\"sun_b\"")
        .replace("\"exposure\":0.55", "\"exposure\":2");
    std::fs::write(&path, text).expect("scene.json");
}

#[test]
fn another_scene_fades_in_and_then_looks_as_if_it_had_always_been_there() {
    let state = State {
        cover: Some(quarters()),
        recent: vec![solid([20, 160, 90, 255])],
        title: "A title".into(),
        ..State::default()
    };
    let mut stage = Stage::new("scene-change", synthetic::SIZE, state.clone());
    add_day(&stage.folder);
    assert_eq!(stage.draw(0.0), Next::WhenWoken);
    let wall = [0.0, 0.0, 1.0, 1.0];
    let before = stage.pixel(wall, 0.02, 0.05);

    stage.look(|look| *look = day());
    let start = stage.until_fading(1.0);
    assert_eq!(stage.pixel(wall, 0.02, 0.05), before, "nothing jumps");
    assert_eq!(stage.draw(start + 0.25), Next::Vsync);
    let half = stage.pixel(wall, 0.02, 0.05);
    assert_eq!(stage.draw(start + 0.51), Next::WhenWoken);
    assert_eq!(*stage.shown(), day());
    let after = stage.pixel(wall, 0.02, 0.05);
    assert!(
        before[0] < half[0] && half[0] < after[0],
        "{before:?} {half:?} {after:?}"
    );

    let mut fresh = Stage::new("scene-fresh", synthetic::SIZE, state);
    add_day(&fresh.folder);
    fresh.look(|look| *look = day());
    fresh.scene.prepare(&fresh.screen.target()).expect("day");
    fresh.draw(0.0);
    assert!(stage.screen.read().expect("read") == fresh.screen.read().expect("read"));
}

#[test]
fn a_song_can_change_while_the_room_does() {
    let mut state = State {
        cover: Some(solid([230, 40, 30, 255])),
        spinning: true,
        ..State::default()
    };
    let mut stage = Stage::new("both-change", synthetic::SIZE, state.clone());
    add_day(&stage.folder);
    stage.draw(0.0);
    stage.look(|look| *look = day());
    let start = stage.until_fading(0.1);
    state.look = day();
    state.cover = Some(solid([20, 60, 220, 255]));
    state.spinning = false;
    stage.handle.set(state);
    for frame in 1..=120 {
        stage.draw(start + f64::from(frame) / 60.0);
    }
    for area in [synthetic::COVER, synthetic::LABEL] {
        let [red, _, blue] = stage.pixel(area, 0.5, 0.5);
        assert!(blue > red);
    }
}

#[test]
fn quick_changes_end_at_the_last_wish() {
    let mut stage = Stage::new("quick", synthetic::SIZE, State::default());
    add_day(&stage.folder);
    stage.draw(0.0);
    let mut time = 0.1;
    for i in 0..12 {
        stage.look(|look| {
            look.scene = [SceneKind::Day, SceneKind::Evening][i % 2];
            look.background = i % 3 != 0;
            look.size = 0.5 + i as f32 / 20.0;
        });
        for _ in 0..i {
            stage.draw(time);
            time += 1.0 / 60.0;
        }
    }
    let wish = stage.handle.get().look.simplified();
    let time = stage.settle(time);
    assert_eq!(*stage.shown(), wish);
    // Back before anything was drawn: no change at all.
    stage.look(|look| look.scene = SceneKind::Day);
    stage.look(|look| *look = wish.clone());
    assert_eq!(stage.draw(time), Next::WhenWoken);
}

#[test]
fn the_size_follows_while_the_slider_still_moves() {
    let look = Look {
        background: false,
        ..Look::default()
    };
    let state = State {
        look,
        ..State::default()
    };
    let mut stage = Stage::new("slider", synthetic::SIZE, state);
    stage.draw(0.0);
    let mut time = 0.1;
    let mut seen = Vec::new();
    // A step in every frame, for five seconds and as long as three rooms need to load, which a busy PC
    // does slowly. No size comes twice, because going back to the one on show ends the loading.
    let patience = Instant::now() + Duration::from_secs(60);
    for i in 0.. {
        let size = 0.5 + (f64::from(i) * 0.618_034).fract() as f32;
        stage.look(|look| look.size = size);
        stage.draw(time);
        time += 1.0 / 60.0;
        let shown = stage.shown().size;
        if seen.last() != Some(&shown) {
            seen.push(shown);
        }
        if seen.len() > 3 && i > 300 || Instant::now() > patience {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(seen.len() > 3, "{seen:?}");
    stage.look(|look| look.size = 0.8);
    stage.settle(time);
    assert_eq!(stage.shown().size, 0.8);
}

#[test]
fn a_size_taken_back_before_it_shows_changes_nothing() {
    let look = Look {
        background: false,
        ..Look::default()
    };
    let state = State {
        look,
        ..State::default()
    };
    let mut stage = Stage::new("slider-back", synthetic::SIZE, state);
    stage.draw(0.0);
    stage.look(|look| look.size = 0.8);
    stage.draw(0.1);
    stage.look(|look| look.size = 1.0);
    let mut time = 0.2;
    for _ in 0..2000 {
        stage.draw(time);
        time += 1.0 / 60.0;
        assert_eq!(stage.shown().size, 1.0);
        let stage = stage.scene.stage.as_ref().expect("prepared");
        assert!(!matches!(
            stage.change,
            Change::Ready(_) | Change::Fading(..)
        ));
        if matches!(stage.change, Change::None) {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("the change never ended");
}

/// Dropping a loader waits for its thread, and the record would stand still meanwhile.
#[test]
fn a_room_no_longer_wanted_does_not_wait_for_its_stack() {
    let state = State {
        recent: RECORDS[..2].iter().map(|colour| solid(*colour)).collect(),
        ..State::default()
    };
    let mut stage = Stage::with_stack("stack-given-up", synthetic::SIZE, state);
    let mut time = stage.rest(0.0);
    stage.look(|look| look.background = false);
    let mut given_up = false;
    for _ in 0..2000 {
        stage.draw(time);
        time += 1.0 / 60.0;
        let change = &stage.scene.stage.as_ref().expect("prepared").change;
        if let Change::Ready(room) = change
            && !room.stack.has(2)
            && !given_up
        {
            stage.look(|look| look.background = true);
            stage.draw(time);
            let change = &stage.scene.stage.as_ref().expect("prepared").change;
            assert!(matches!(change, Change::Stopping(_)));
            given_up = true;
        }
        std::thread::sleep(Duration::from_millis(1));
        if given_up {
            break;
        }
    }
    assert!(given_up, "the stack was there at once");
    stage.settle(time);
    assert!(stage.shown().background);
}

#[test]
fn a_room_that_cannot_load_leaves_the_old_one() {
    let mut stage = Stage::new("broken", synthetic::SIZE, State::default());
    stage.draw(0.0);
    let before = stage.screen.read().expect("read");
    stage.look(|look| *look = day());
    let time = stage.settle(1.0);
    assert_eq!(*stage.shown(), Look::default());
    assert!(before == stage.screen.read().expect("read"));
    assert_eq!(stage.draw(time), Next::WhenWoken, "no second try");

    // A room that breaks off in the middle is no different.
    add_day(&stage.folder);
    let path = stage.folder.assets().join("day/wide/room.bin");
    let bytes = std::fs::read(&path).expect("room.bin");
    std::fs::write(&path, &bytes[..bytes.len() - 9]).expect("room.bin");
    stage.look(|look| *look = Look::default());
    stage.draw(time);
    stage.look(|look| *look = day());
    let time = stage.settle(time + 1.0);
    assert_eq!(*stage.shown(), Look::default());

    // Another wish after that works, and so does the same one once the files are there.
    std::fs::write(&path, &bytes).expect("room.bin");
    stage.look(|look| *look = Look::default());
    stage.draw(time);
    stage.look(|look| *look = day());
    stage.settle(time + 1.0);
    assert_eq!(*stage.shown(), day());
}

#[test]
fn a_missing_room_at_the_start_becomes_the_usual_one() {
    let state = State {
        look: day(),
        ..State::default()
    };
    let mut stage = Stage::new("missing-start", synthetic::SIZE, state);
    assert_eq!(stage.draw(0.0), Next::WhenWoken);
    assert_eq!(*stage.shown(), Look::default());
}

#[test]
fn without_background_only_the_things_and_their_shadow_stay() {
    let mut state = State {
        cover: Some(solid([200, 90, 30, 255])),
        ..State::default()
    };
    let mut stage = Stage::new("no-background", synthetic::SIZE, state.clone());
    stage.draw(0.0);
    let filled = stage.screen.read().expect("read");
    state.look.background = false;
    stage.handle.set(state.clone());
    let time = stage.settle(1.0);
    let cut = stage.screen.read().expect("read");
    let pairs = filled.as_chunks::<4>().0.iter().zip(cut.as_chunks::<4>().0);
    for (i, (filled, cut)) in (0..).zip(pairs) {
        let (x, y) = (i % synthetic::SIZE.0, i / synthetic::SIZE.0);
        match synthetic::cutout(x, y, 5) {
            [255, ..] => assert_eq!(filled, cut, "{x} {y}"),
            [_, shadow, ..] => assert_eq!(*cut, [0, 0, 0, shadow], "{x} {y}"),
        }
    }

    // At half size everything moves towards the middle of the bottom edge.
    stage.look(|look| look.size = 0.5);
    stage.settle(time);
    let small = stage.screen.read().expect("read");
    let alpha = |u: f64, v: f64| {
        let (x, y) = ((u * 160.0) as usize, (v * 96.0) as usize);
        small[(y * 160 + x) * 4 + 3]
    };
    let [left, top, right, bottom] = synthetic::COVER;
    let middle = ((left + right) / 2.0, (top + bottom) / 2.0);
    assert_eq!(alpha(0.25 + middle.0 / 2.0, 0.5 + middle.1 / 2.0), 255);
    assert_eq!(alpha(middle.0, 0.3), 0);
}

/// The wall in the made-up room is as bright as white paper, so what is left of it next to a cover
/// would be a light line.
#[test]
fn without_background_no_wall_shows_at_the_edges_of_covers() {
    for (screen, size) in [((160, 96), 0.7), ((240, 150), 1.0), ((700, 420), 1.3)] {
        let state = State {
            look: Look {
                background: false,
                size,
                ..Look::default()
            },
            ..State::default()
        };
        let fit = Fit::standing(synthetic::SIZE, screen, f64::from(size));
        let mut stage = Stage::with_stack(&format!("edges-{}", screen.0), screen, state);
        let mut time = 0.0;
        // Dark covers would become too bright and coloured ones too grey.
        for colour in [[0, 0, 0, 255], [200, 20, 20, 255]] {
            for count in 0..=5 {
                stage.handle.update(|state| {
                    state.cover = Some(solid(colour));
                    state.recent = (0..count).map(|_| solid(colour)).collect();
                });
                time = stage.rest(time);
                let picture = stage.screen.read().expect("read");
                let name = format!("{count} of {colour:?} on {screen:?}");
                let covers = (0..count).map(synthetic::recent);
                for area in covers.chain([synthetic::COVER]) {
                    check_edges(&picture, screen, &fit, area, &name);
                }
            }
        }
    }
}

/// Every pixel that is partly cover has a colour that is also on the cover itself, as far as its
/// alpha goes.
fn check_edges(picture: &[u8], screen: (u32, u32), fit: &Fit, area: [f64; 4], name: &str) {
    let [left, top, right, bottom] = area;
    let corners = [DVec2::new(left, top), DVec2::new(right, bottom)].map(|at| fit.place(at));
    let reach = fit.scale.max(1.0) + 1.0;
    let around = Area::around(corners, reach, screen).expect("on screen");
    let pixels = picture.as_chunks::<4>().0;
    let (mut most, mut edges) = ([0.0_f32; 3], Vec::new());
    for y in around.y..around.y + around.height {
        for x in around.x..around.x + around.width {
            let pixel = pixels[(y * screen.0 + x) as usize].map(f32::from);
            if pixel[3] == 255.0 {
                most = [0, 1, 2].map(|c| most[c].max(pixel[c]));
            } else {
                edges.push(((x, y), pixel));
            }
        }
    }
    assert!(edges.iter().any(|(_, pixel)| pixel[3] > 0.0), "{name}");
    for ((x, y), pixel) in edges {
        for c in 0..3 {
            let wanted = most[c] * pixel[3] / 255.0;
            // Rounding, dither, and more of the bulb's glow on the side towards it.
            assert!(
                pixel[c] <= wanted + 4.0,
                "{name}: {x} {y} {pixel:?} {most:?}"
            );
        }
    }
}

#[test]
fn text_without_background_has_a_dark_edge() {
    let state = State {
        title: "Wide words to read".into(),
        look: Look {
            background: false,
            ..Look::default()
        },
        ..State::default()
    };
    let size = (640, 400);
    let mut stage = Stage::new("text-edge", size, state);
    stage.draw(0.0);
    let picture = stage.screen.read().expect("read");
    // Below everything else in the made-up room.
    let rows = &picture[640 * 4 * 330..];
    let bright = |pixel: &&[u8; 4]| pixel[1] > 180 && pixel[3] > 200;
    let dark = |pixel: &&[u8; 4]| pixel[1] < 40 && pixel[3] > 60;
    let pixels = rows.as_chunks::<4>().0;
    assert!(pixels.iter().filter(bright).count() > 20);
    assert!(pixels.iter().filter(dark).count() > 100);
    assert!(pixels.iter().all(|p| p[..3].iter().all(|c| *c <= p[3])));
}

#[test]
fn a_scene_with_only_a_record_works() {
    let deck = Look {
        scene: SceneKind::Turntable,
        framing: Framing::Close,
        ..Look::default()
    };
    let state = State {
        cover: Some(quarters()),
        title: "A title".into(),
        ..State::default()
    };
    let mut stage = Stage::new("deck", synthetic::SIZE, state);
    let room = stage.folder.add(&deck.simplified());
    let [left, top, right, bottom] = synthetic::LABEL;
    let text = format!(
        "{{\"size\":[160,96],\"layers\":[\"key\",\"fill\",\"rim\",\"a\",\"b\"],\"exposure\":0.55,\"quads\":{{\
         \"label\":[[{left},{top}],[{right},{top}],[{right},{bottom}],[{left},{bottom}]]}}}}"
    );
    std::fs::write(room.join("scene.json"), text).expect("scene.json");
    stage.draw(0.0);
    stage.look(|look| *look = deck.clone());
    stage.settle(1.0);
    assert_eq!(*stage.shown(), deck.simplified());
    assert_eq!(stage.quarters_of(synthetic::LABEL), "rgbk");
}

/// All of the screen except the part that may change with the stack.
fn outside_the_stack(stage: &Stage) -> Vec<[u8; 4]> {
    let screen = stage.screen.target().size;
    let fit = Fit::cover(synthetic::SIZE, screen);
    let area = stage.room.stack_on_screen(&fit, screen).expect("a stack");
    let holds = |x: u32, y: u32| {
        (area.x..area.x + area.width).contains(&x) && (area.y..area.y + area.height).contains(&y)
    };
    let picture = stage.screen.read().expect("read");
    let pixels = (0..).zip(picture.as_chunks::<4>().0);
    let outside = pixels.filter(|(i, _)| !holds(i % screen.0, i / screen.0));
    outside.map(|(_, pixel)| *pixel).collect()
}

#[test]
fn records_come_and_go_and_leave_no_trace() {
    let records = RECORDS.map(solid);
    // The numbers of records one after the other, and frames to draw before the next change:
    // 0 waits for the end, 3 changes in the middle of loading or fading.
    for (name, size, counts, frames) in [
        ("up", synthetic::SIZE, vec![0, 1, 2, 3, 4, 5, 6], 0),
        ("down", (240, 150), vec![5, 4, 3, 2, 1, 0], 0),
        ("jumps", (131, 90), vec![5, 0, 3, 1, 4, 2], 0),
        (
            "quickly",
            synthetic::SIZE,
            vec![1, 2, 3, 4, 2, 0, 5, 1, 3],
            3,
        ),
        ("at-once", synthetic::SIZE, vec![0, 1, 2, 3, 4], 1),
    ] {
        let state = State {
            cover: Some(quarters()),
            recent: records[..counts[0]].to_vec(),
            ..State::default()
        };
        let mut stage = Stage::with_stack(name, size, state.clone());
        let mut time = stage.rest(0.0);
        let before = outside_the_stack(&stage);
        for count in &counts[1..] {
            stage.stack(&records[..*count]);
            if frames == 0 {
                time = stage.rest(time);
                assert!(outside_the_stack(&stage) == before, "{name} {count}");
            }
            for _ in 0..frames {
                stage.draw(time);
                time += 1.0 / 60.0;
            }
        }
        let time = stage.rest(time);
        let last = *counts.last().expect("a number");
        let gpu = stage.scene.stage.as_ref().expect("prepared");
        let wanted = if last < 5 { vec![last] } else { vec![] };
        assert_eq!(gpu.shown.stack.in_memory(), wanted, "{name}");
        assert_eq!(stage.draw(time), Next::WhenWoken);

        let state = State {
            recent: records[..last].to_vec(),
            ..state
        };
        let mut fresh = Stage::with_stack(&format!("{name}-fresh"), size, state);
        fresh.draw(0.0);
        assert!(
            stage.screen.read().expect("read") == fresh.screen.read().expect("read"),
            "{name}"
        );
    }
}

#[test]
fn a_new_record_fades_in_on_top_of_the_others() {
    let records = RECORDS.map(solid);
    let mut state = State {
        cover: Some(records[0].clone()),
        recent: vec![records[1].clone()],
        ..State::default()
    };
    let mut stage = Stage::with_stack("lands", synthetic::SIZE, state.clone());
    let time = stage.rest(0.0);
    // Corners that no higher record covers.
    let corner = |stage: &Stage, place| stage.pixel(synthetic::recent(place), 0.06, 0.06);
    let (lowest, desk) = (corner(&stage, 0), corner(&stage, 1));
    let right = |stage: &Stage| stage.pixel(synthetic::recent(1), 0.97, 0.97);
    let empty = right(&stage);

    state.cover = Some(records[2].clone());
    state.recent.insert(0, records[0].clone());
    stage.handle.set(state);
    let mut seen = vec![empty];
    let mut time = time;
    loop {
        let next = stage.draw(time);
        time += 1.0 / 60.0;
        assert_eq!(corner(&stage, 0), lowest, "a record below never changes");
        seen.push(right(&stage));
        if next == Next::WhenWoken {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let last = right(&stage);
    assert!(last[1] > empty[1] + 10, "{empty:?} {last:?}");
    assert_ne!(corner(&stage, 1), desk);
    assert!(seen.is_sorted_by(|a, b| a[1] <= b[1]), "{seen:?}");
    let steps = seen
        .iter()
        .filter(|pixel| **pixel != empty && **pixel != last);
    assert!(steps.count() > 10, "it fades");
}

#[test]
fn damaged_or_missing_pictures_of_the_stack_are_done_without() {
    let folder = synthetic::folder("stack-broken");
    folder.add_stack();
    let stack = folder.path().join("stack");
    let light = stack.join("1/room.bin");
    let bytes = std::fs::read(&light).expect("room.bin");
    std::fs::write(&light, &bytes[..bytes.len() - 9]).expect("room.bin");
    std::fs::remove_dir_all(stack.join("2")).expect("removed");
    std::fs::copy(folder.path().join("masks.png"), stack.join("3/masks.png")).expect("copied");
    let records = RECORDS.map(solid);
    let mut stage = Stage::in_folder(folder, synthetic::SIZE, State::default());
    let mut time = stage.rest(0.0);
    for count in [1, 2, 3, 4, 1, 0] {
        stage.stack(&records[..count]);
        time = stage.rest(time);
        let state = State {
            recent: records[..count].to_vec(),
            ..State::default()
        };
        let name = format!("stack-broken-{count}");
        let whole = matches!(count, 0 | 4);
        let mut same = if whole {
            Stage::with_stack(&name, synthetic::SIZE, state)
        } else {
            Stage::new(&name, synthetic::SIZE, state)
        };
        same.draw(0.0);
        let [stage, same] = [&stage, &same].map(|stage| stage.screen.read().expect("read"));
        assert!(stage == same, "{count}");
    }

    // The same at the start.
    let state = State {
        recent: records[..1].to_vec(),
        ..State::default()
    };
    stage.handle.set(state.clone());
    stage.scene.motion = None;
    stage.scene.prepare(&stage.screen.target()).expect("again");
    stage.draw(time);
    let mut same = Stage::new("stack-broken-start", synthetic::SIZE, state);
    same.draw(0.0);
    assert!(stage.screen.read().expect("read") == same.screen.read().expect("read"));
}

/// Lyrics large enough to be nearly everywhere.
fn with_lyrics(state: &mut State) {
    state.lyrics = Some(Arc::new(Verse {
        before: "MMMM WWWW MMMM".into(),
        line: "WWWWW MMMMM WWWWW MMMMM".into(),
        after: "MMMM WWWW MMMM".into(),
    }));
    state.lyrics_style = LyricsStyle {
        size: 2.0,
        neighbours: true,
        ..LyricsStyle::default()
    };
}

#[test]
fn lyrics_are_behind_the_things_and_the_frame() {
    let records = RECORDS.map(solid);
    let mut stage = Stage::with_stack("lyrics-behind", synthetic::SIZE, State::default());
    let mut time = stage.rest(0.0);
    let (width, height) = synthetic::SIZE;
    for background in [true, false] {
        for count in [0, 2, 5] {
            stage.look(|look| look.background = background);
            stage.stack(&records[..count]);
            stage.handle.update(|state| state.lyrics = None);
            time = stage.rest(time);
            let bare = stage.screen.read().expect("read");
            stage.handle.update(with_lyrics);
            time = stage.rest(time);
            let sung = stage.screen.read().expect("read");
            let [left, top, right, bottom] = synthetic::PICTURE;
            let mut changed = 0;
            let pairs = bare.as_chunks::<4>().0.iter().zip(sung.as_chunks::<4>().0);
            for (i, (bare, sung)) in (0..).zip(pairs) {
                let (x, y) = (i % width, i / width);
                let (u, v) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                let (u, v) = (u / f64::from(width), v / f64::from(height));
                let in_frame =
                    background && (left..right).contains(&u) && (top..bottom).contains(&v);
                if in_frame || synthetic::cutout(x, y, count)[0] == 255 {
                    assert_eq!(bare, sung, "{background} {count}: {x} {y}");
                } else if bare != sung {
                    changed += 1;
                }
            }
            assert!(changed > 500, "{background} {count}: only {changed} pixels");
        }
    }
    // Without them everything is as before.
    let mut fresh = (*stage.handle.get()).clone();
    fresh.lyrics = None;
    stage.handle.set(fresh.clone());
    stage.rest(time);
    let mut other = Stage::with_stack("lyrics-gone", synthetic::SIZE, fresh);
    other.draw(0.0);
    assert!(stage.screen.read().expect("read") == other.screen.read().expect("read"));
}

#[test]
fn lyrics_can_change_while_the_room_does() {
    let mut stage = Stage::new("lyrics-room", synthetic::SIZE, State::default());
    add_day(&stage.folder);
    stage.handle.update(with_lyrics);
    let time = stage.rest(0.0);
    stage.look(|look| *look = day());
    let time = stage.until_fading(time);
    for (i, line) in ["one", "two", "three"].into_iter().enumerate() {
        stage.handle.update(|state| {
            state.lyrics = Some(Arc::new(Verse {
                line: line.into(),
                ..Verse::default()
            }));
            state.lyrics_style.size = 0.5 + i as f32 / 2.0;
            state.lyrics_style.tilt = 30.0 * i as f32 - 30.0;
        });
        stage.draw(time + 0.1 * (i + 1) as f64);
    }
    stage.rest(time + 0.4);
    let state = (*stage.handle.get()).clone();
    let shown = stage.screen.read().expect("read");
    let folder = synthetic::folder("lyrics-room-fresh");
    add_day(&folder);
    let mut fresh = Stage::in_folder(folder, synthetic::SIZE, state);
    fresh.draw(0.0);
    assert!(shown == fresh.screen.read().expect("read"));
}

#[test]
fn the_stack_changes_without_background_too() {
    let records = RECORDS.map(solid);
    let mut stage = Stage::with_stack("stack-cut", synthetic::SIZE, State::default());
    let mut time = stage.rest(0.0);
    for count in [0, 1, 3, 5, 2] {
        stage.stack(&records[..count]);
        stage.look(|look| look.background = true);
        time = stage.rest(time);
        let filled = stage.screen.read().expect("read");
        stage.look(|look| look.background = false);
        time = stage.rest(time);
        let cut = stage.screen.read().expect("read");
        let pairs = filled.as_chunks::<4>().0.iter().zip(cut.as_chunks::<4>().0);
        for (i, (filled, cut)) in (0..).zip(pairs) {
            let (x, y) = (i % synthetic::SIZE.0, i / synthetic::SIZE.0);
            match synthetic::cutout(x, y, count) {
                [255, ..] => assert_eq!(filled, cut, "{count}: {x} {y}"),
                [_, shadow, ..] => assert_eq!(*cut, [0, 0, 0, shadow], "{count}: {x} {y}"),
            }
        }
    }
    // Smaller, and changing in between.
    stage.look(|look| look.size = 0.7);
    stage.stack(&records[..4]);
    stage.rest(time);
    let state = (*stage.handle.get()).clone();
    let mut fresh = Stage::with_stack("stack-cut-fresh", synthetic::SIZE, state);
    fresh.draw(0.0);
    assert!(stage.screen.read().expect("read") == fresh.screen.read().expect("read"));
}

#[test]
fn the_stack_can_change_while_the_room_does() {
    let records = RECORDS.map(solid);
    for day_has_stack in [true, false] {
        for wait in [0, 2, 9, 40] {
            let name = format!("stack-day-{day_has_stack}-{wait}");
            let state = State {
                cover: Some(quarters()),
                recent: records[..2].to_vec(),
                ..State::default()
            };
            let stage_with_day = |name: &str, state: State| {
                let folder = synthetic::folder(name);
                if day_has_stack {
                    folder.add_stack();
                    add_day(&folder);
                    let from = folder.path().join("stack");
                    let to = folder.assets().join("day/wide/stack");
                    copy_folders(&from, &to);
                } else {
                    add_day(&folder);
                    folder.add_stack();
                }
                Stage::in_folder(folder, synthetic::SIZE, state)
            };
            let mut stage = stage_with_day(&name, state.clone());
            let mut time = stage.rest(0.0);
            stage.look(|look| *look = day());
            for count in [3, 4, 1] {
                for _ in 0..wait {
                    stage.draw(time);
                    time += 1.0 / 60.0;
                    std::thread::sleep(Duration::from_millis(1));
                }
                stage.stack(&records[..count]);
            }
            time = stage.settle(time);
            stage.rest(time);
            assert_eq!(*stage.shown(), day());

            let state = State {
                recent: records[..1].to_vec(),
                look: day(),
                ..state
            };
            let mut fresh = stage_with_day(&format!("{name}-fresh"), state);
            fresh.draw(0.0);
            assert!(
                stage.screen.read().expect("read") == fresh.screen.read().expect("read"),
                "{name}"
            );
        }
    }
}

fn copy_folders(from: &Path, to: &Path) {
    for folder in std::fs::read_dir(from).expect("folder") {
        let folder = folder.expect("entry").path();
        let to = to.join(folder.file_name().expect("name"));
        std::fs::create_dir_all(&to).expect("folder");
        for file in std::fs::read_dir(&folder).expect("folder") {
            let file = file.expect("entry").path();
            std::fs::copy(&file, to.join(file.file_name().expect("name"))).expect("copied");
        }
    }
}

fn real_assets() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets")
}

/// Needs the real files: `cargo test --release -p runout-scene -- --ignored stack`
#[test]
#[ignore = "takes long"]
fn in_every_view_the_stack_changes_only_its_area() {
    let size = (1920, 1200);
    let screen = Offscreen::new(size).expect("GPU");
    let records = RECORDS.map(solid);
    let mut views = 0;
    for scene in [SceneKind::Evening, SceneKind::Day] {
        for framing in [Framing::Wide, Framing::Mid, Framing::Close] {
            let look = Look {
                scene,
                framing,
                ..Look::default()
            };
            let room = Room::open(&real_assets().join(look.folder())).expect("room");
            let name = look.folder().display().to_string();
            if room.stack_area.is_none() {
                println!("{name}: no pictures of the stack");
                continue;
            }
            views += 1;
            let area = room.stack_on_screen(&Fit::cover(room.size, size), size);
            let area = area.expect("on screen");
            let pictures = [5, 0, 1, 2, 3, 4].map(|count| {
                let handle = Handle::default();
                handle.set(State {
                    recent: records[..count].to_vec(),
                    look: look.clone(),
                    ..State::default()
                });
                let mut scene = RoomScene::new(real_assets(), handle);
                scene.prepare(&screen.target()).expect("prepare");
                let gpu = scene.stage.as_ref().expect("prepared");
                let wanted = if count < 5 { vec![count] } else { vec![] };
                assert_eq!(gpu.shown.stack.in_memory(), wanted, "{name}");
                scene
                    .draw(&screen.target(), &screen.view(), Instant::now())
                    .expect("draw");
                screen.read().expect("read back")
            });
            let [full, fewer @ ..] = &pictures;
            for (count, picture) in fewer.iter().enumerate() {
                let (mut inside, mut border) = (0, 0);
                let pairs = full
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(picture.as_chunks::<4>().0);
                for (i, (full, picture)) in (0..).zip(pairs) {
                    let (x, y) = (i % size.0, i / size.0);
                    // How far inside the area, 0 on its outermost pixels.
                    let across = i64::from(x) - i64::from(area.x);
                    let down = i64::from(y) - i64::from(area.y);
                    let across = across.min(i64::from(area.width) - 1 - across);
                    let down = down.min(i64::from(area.height) - 1 - down);
                    let step = (0..4).map(|c| full[c].abs_diff(picture[c])).max();
                    let step = step.expect("four channels");
                    let on_screen_edge = x == 0 || y == 0 || x == size.0 - 1 || y == size.1 - 1;
                    match across.min(down) {
                        ..0 => assert_eq!(step, 0, "{name}, {count} records: {x} {y}"),
                        0 if !on_screen_edge => border = border.max(step),
                        _ => inside += u32::from(step > 0),
                    }
                }
                println!("{name}, {count} records: border {border}, {inside} pixels changed");
                assert!(border <= 2, "a seam: {border} display steps");
                assert!(inside > 0);
            }
        }
    }
    assert!(views > 0);
}

/// The user approved this picture, so nothing may change it by accident. Since the stack grows, only
/// the area of the stack and the cover on the stand differ from the approved one. Needs the real files, and
/// the numbers hold only for the graphics driver and fonts of the development PC:
/// `cargo test --release -p runout-scene -- --ignored evening`
#[test]
#[ignore = "only for the development PC"]
fn the_approved_evening_stays_as_it_is() {
    let handle = Handle::default();
    let covers = [[200, 90, 30, 255], [20, 160, 90, 255], [120, 130, 240, 255]];
    handle.set(State {
        cover: Some(quarters()),
        recent: covers.map(solid).to_vec(),
        title: "Paper Lanterns".into(),
        artist: "The Quiet Hours".into(),
        ..State::default()
    });
    let screen = Offscreen::new((1920, 1200)).expect("GPU");
    let mut scene = RoomScene::new(real_assets(), handle);
    scene.prepare(&screen.target()).expect("prepare");
    scene
        .draw(&screen.target(), &screen.view(), Instant::now())
        .expect("draw");
    let picture = screen.read().expect("read back");
    // FNV-1a.
    let sum = picture.iter().fold(0xcbf2_9ce4_8422_2325_u64, |sum, byte| {
        (sum ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    });
    // Each kind of build gives the same picture every time, but not the same as the other.
    let approved = if cfg!(debug_assertions) {
        6_986_024_677_011_118_703
    } else {
        17_877_291_411_316_617_231
    };
    assert_eq!(sum, approved);
}
