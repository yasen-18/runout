use std::time::Duration;

use super::*;
use crate::offscreen::Offscreen;
use crate::rgb9e5;
use crate::state::State;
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
    _folder: synthetic::Folder,
}

impl Stage {
    fn new(name: &str, size: (u32, u32), state: State) -> Self {
        let folder = synthetic::folder(name);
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
            _folder: folder,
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
    let cover = [200, 90, 30, 255];
    let recent = [[20, 160, 90, 255], [120, 130, 240, 255]];
    let state = State {
        cover: Some(solid(cover)),
        recent: recent.map(solid).to_vec(),
        ..State::default()
    };
    let mut stage = Stage::new("reference", synthetic::SIZE, state);
    let gpu = stage.scene.gpu.as_mut().expect("prepared");
    gpu.picture = gpu.paper.clone();
    stage.draw(0.0);
    let picture = stage.screen.read().expect("read back");

    let ink = |colour: [u8; 4]| [0, 1, 2].map(|i| linear(colour[i]) * 0.97 + 0.012);
    let sleeves = [PAPER, PAPER, PAPER, recent[1], recent[0]].map(ink);
    let masks = stage.room.read_masks(synthetic::SIZE).expect("masks");
    let bulb = stage.room.bulb * DVec2::new(160.0, 96.0);
    let radius = stage.room.bulb_radius as f32 * 96.0;
    let mut worst = 0.0f32;
    for (i, (pixel, mask)) in picture
        .as_chunks::<4>()
        .0
        .iter()
        .zip(masks.as_chunks::<4>().0)
        .enumerate()
    {
        let (x, y) = (i as u32 % 160, i as u32 / 160);
        let mut light = [0.0; 3];
        for layer in 0..5 {
            let part = rgb9e5::decode(rgb9e5::encode(synthetic::light(layer, x, y)));
            light = [0, 1, 2].map(|c| light[c] + part[c]);
        }
        let mut print = |colour: [f32; 3], share: f32| {
            light = [0, 1, 2].map(|c| light[c] * (1.0 + (colour[c] - 1.0) * share));
        };
        // STAND_LIGHT in room.wgsl.
        let lit = [2.4, 2.7, 3.1];
        print(
            [0, 1, 2].map(|c| ink(cover)[c] * lit[c]),
            f32::from(mask[0]) / 255.0,
        );
        print(ink(cover), f32::from(mask[1]) / 255.0);
        print(ink(PAPER), f32::from(mask[2]) / 255.0);
        if let Some(packed) = mask[3].checked_sub(1) {
            print(
                sleeves[usize::from(packed / 40)],
                f32::from(packed % 40 + 1) / 40.0,
            );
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

#[test]
fn text_stays_clear_of_the_turntable_and_the_taskbar() {
    let folder = synthetic::folder("text-place");
    let mut room = Room::open(folder.path()).expect("room");
    room.size = (2560, 1440);
    for (size, under_record) in [
        ((1920, 1200), true),
        ((2560, 1440), true),
        ((3440, 1440), false),
        ((1080, 1920), true),
    ] {
        let fit = Fit::cover(room.size, size);
        let style = Style::for_screen(size);
        let (x, y) = text_place(&fit, &room, &style, size);
        assert!(x + style.width <= size.0, "{size:?}");
        assert!(f64::from(y + style.height) <= f64::from(size.1) * 0.956);
        let middle = f64::from(x) + f64::from(style.width) / 2.0;
        // The label is centred in the made-up room and the cover lies left of it.
        let centred = (middle - f64::from(size.0) / 2.0).abs() < 2.0;
        assert_eq!(centred, under_record, "{size:?}");
    }
}
