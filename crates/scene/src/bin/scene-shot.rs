//! Draws a room to a PNG without a window, with invented covers.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use runout_desktop::metrics::Usage;
use runout_desktop::scene::Scene;
use runout_scene::image::{decode, save_png};
use runout_scene::offscreen::Offscreen;
use runout_scene::{
    Error, Framing, Handle, Ink, Look, LyricsStyle, Picture, RoomScene, SceneKind, State, Verse,
};

const USAGE: &str = "scene-shot [--assets assets] [--out target/proto/scene.png]
  --size 1920x1200   screen size
  --scene evening    day, evening or turntable
  --framing wide     wide, mid or close
  --no-background    only the things; the PNG is see-through
  --size-factor 1    their size, 0.5 to 1.5
  --photo FILE       picture for the frame on the wall
  --no-text          leave out title and artist
  --time 2           seconds after the start
  --change 1.8       change the track at this time
  --recent 5         recent covers
  --no-cover         plain paper on the stand
  --paused           record at rest
  --still            animation off
  --title, --artist  text
  --volume 0.5       how far the knob is turned up, 0 to 1
  --knob-lit         as if the pointer were on the knob
  --turn             keep turning the knob, to measure that
  --lamp-off         the lamp of the evening is out
  --lyrics           also show invented lyrics, which go on with --change
  --lyrics-size 1, --lyrics-opacity 1, --lyrics-shift 0x0, --lyrics-ink light|dark,
  --lyrics-tilt 45, --around
  --measure          also print GPU and processor time per frame, at 60 frames a second";

struct Options {
    assets: PathBuf,
    out: PathBuf,
    size: (u32, u32),
    look: Look,
    show_text: bool,
    time: f64,
    change: Option<f64>,
    recent: usize,
    cover: bool,
    spinning: bool,
    animate: bool,
    title: String,
    artist: String,
    lyrics: bool,
    line: Option<String>,
    lyrics_style: LyricsStyle,
    measure: bool,
    volume: f32,
    knob_lit: bool,
    turn: bool,
    lamp_on: bool,
}

fn options() -> Result<Options, Error> {
    let mut options = Options {
        assets: "assets".into(),
        out: "target/proto/scene.png".into(),
        size: (1920, 1200),
        look: Look::default(),
        show_text: true,
        time: 2.0,
        change: None,
        recent: 5,
        cover: true,
        spinning: true,
        animate: true,
        title: "Paper Lanterns".into(),
        artist: "The Quiet Hours".into(),
        lyrics: false,
        line: None,
        lyrics_style: LyricsStyle::default(),
        measure: false,
        volume: 0.5,
        knob_lit: false,
        turn: false,
        lamp_on: true,
    };
    let mut arguments = std::env::args().skip(1);
    while let Some(name) = arguments.next() {
        let mut value = || arguments.next().ok_or(format!("{name} needs a value"));
        match name.as_str() {
            "--assets" => options.assets = value()?.into(),
            "--out" => options.out = value()?.into(),
            "--size" => {
                let size = value()?;
                let (width, height) = size.split_once('x').ok_or("--size needs WxH")?;
                options.size = (width.parse()?, height.parse()?);
                if !(1..=8192).contains(&options.size.0) || !(1..=8192).contains(&options.size.1) {
                    return Err("--size is out of range".into());
                }
            }
            "--scene" => {
                options.look.scene = match value()?.as_str() {
                    "day" => SceneKind::Day,
                    "evening" => SceneKind::Evening,
                    "turntable" => SceneKind::Turntable,
                    other => return Err(format!("no scene {other}").into()),
                }
            }
            "--framing" => {
                options.look.framing = match value()?.as_str() {
                    "wide" => Framing::Wide,
                    "mid" => Framing::Mid,
                    "close" => Framing::Close,
                    other => return Err(format!("no framing {other}").into()),
                }
            }
            "--no-background" => options.look.background = false,
            "--size-factor" => options.look.size = value()?.parse()?,
            "--photo" => {
                let file = std::fs::read(value()?)?;
                options.look.photo = Some(Arc::new(decode(&file, 1600)?));
            }
            "--no-text" => options.show_text = false,
            "--time" => options.time = value()?.parse::<f64>()?.clamp(0.0, 600.0),
            "--change" => options.change = Some(value()?.parse()?),
            "--recent" => options.recent = value()?.parse()?,
            "--no-cover" => options.cover = false,
            "--paused" => options.spinning = false,
            "--still" => options.animate = false,
            "--title" => options.title = value()?,
            "--artist" => options.artist = value()?,
            "--lyrics" => options.lyrics = true,
            "--line" => options.line = Some(value()?),
            "--lyrics-size" => options.lyrics_style.size = value()?.parse()?,
            "--lyrics-opacity" => options.lyrics_style.opacity = value()?.parse()?,
            "--lyrics-shift" => {
                let shift = value()?;
                let (right, down) = shift.split_once('x').ok_or("--lyrics-shift needs XxY")?;
                options.lyrics_style.shift = (right.parse()?, down.parse()?);
            }
            "--lyrics-ink" => {
                options.lyrics_style.ink = match value()?.as_str() {
                    "light" => Ink::Light,
                    "dark" => Ink::Dark,
                    other => return Err(format!("no ink {other}").into()),
                }
            }
            "--lyrics-tilt" => options.lyrics_style.tilt = value()?.parse()?,
            "--around" => options.lyrics_style.neighbours = true,
            "--measure" => options.measure = true,
            "--volume" => options.volume = value()?.parse::<f32>()?.clamp(0.0, 1.0),
            "--knob-lit" => options.knob_lit = true,
            "--turn" => options.turn = true,
            "--lamp-off" => options.lamp_on = false,
            _ => return Err(format!("unknown option {name}\n{USAGE}").into()),
        }
    }
    Ok(options)
}

/// Invented covers: flat shapes in two or three colours, each clearly different and not symmetric.
fn cover(kind: usize) -> Arc<Picture> {
    // One is not square, to show the cropping.
    let (width, height) = if kind == 2 { (900, 600) } else { (640, 640) };
    let palettes: [[[f32; 3]; 3]; 7] = [
        [[0.13, 0.27, 0.33], [0.93, 0.66, 0.32], [0.94, 0.90, 0.80]],
        [[0.72, 0.22, 0.16], [0.95, 0.84, 0.66], [0.14, 0.12, 0.16]],
        [[0.88, 0.84, 0.74], [0.18, 0.36, 0.32], [0.82, 0.42, 0.24]],
        [[0.10, 0.10, 0.12], [0.62, 0.62, 0.66], [0.80, 0.24, 0.30]],
        [[0.30, 0.44, 0.62], [0.95, 0.92, 0.86], [0.12, 0.18, 0.30]],
        [[0.86, 0.60, 0.20], [0.36, 0.16, 0.14], [0.96, 0.88, 0.70]],
        [[0.36, 0.22, 0.40], [0.90, 0.58, 0.60], [0.98, 0.90, 0.78]],
    ];
    let [ground, shape, accent] = palettes[kind % palettes.len()];
    let mut pixels = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let u = (x as f32 - (width - height) as f32 / 2.0) / height as f32;
            let v = y as f32 / height as f32;
            let circle = |cx: f32, cy: f32, r: f32| (u - cx).hypot(v - cy) < r;
            let (in_shape, in_accent) = match kind % 4 {
                0 => (circle(0.62, 0.40, 0.25), v > 0.70 + 0.04 * (u * 9.0).sin()),
                1 => (u + v * 0.6 > 0.95, circle(0.30, 0.30, 0.14)),
                2 => ((v * 9.0).fract() < 0.5 && u > 0.35, u < 0.22),
                _ => (
                    circle(0.45, 0.60, 0.33) && !circle(0.52, 0.55, 0.24),
                    v < 0.12 && u < 0.6,
                ),
            };
            let colour = if in_accent {
                accent
            } else if in_shape {
                shape
            } else {
                ground
            };
            pixels.extend(colour.map(|value| (value * 255.0) as u8));
            pixels.push(255);
        }
    }
    Arc::new(Picture::new(width as u32, height as u32, pixels).expect("size matches"))
}

/// Invented, like the covers.
fn verse(first: usize, line: &Option<String>) -> Arc<Verse> {
    let lines = [
        "The kettle hums a tune it never learned",
        "Paper lanterns drifting down the stairs",
        "And every window keeps a little light for you",
        "We leave the needle running until dawn",
    ];
    Arc::new(Verse {
        before: lines[first].into(),
        line: line.clone().unwrap_or_else(|| lines[first + 1].into()),
        after: lines[first + 2].into(),
    })
}

fn median(values: &mut [f64]) -> String {
    values.sort_by(f64::total_cmp);
    match values.len() {
        0 => "none".into(),
        n => format!(
            "median {:.3}, 95% {:.3} ms ({n} frames)",
            values[n / 2],
            values[(n * 95 / 100).min(n - 1)]
        ),
    }
}

fn main() -> Result<(), Error> {
    let options = options()?;
    let handle = Handle::default();
    handle.set(State {
        spinning: options.spinning,
        cover: options.cover.then(|| cover(0)),
        recent: (1..=options.recent.min(6)).map(cover).collect(),
        title: options.title.clone(),
        artist: options.artist.clone(),
        animate: options.animate,
        drift_light: true,
        look: options.look.clone(),
        show_text: options.show_text,
        lyrics: options.lyrics.then(|| verse(0, &options.line)),
        lyrics_style: options.lyrics_style,
        volume: options.volume,
        knob_lit: options.knob_lit,
        lamp_on: options.lamp_on,
        // Nobody holds the record.
        ..State::default()
    });

    let screen = Offscreen::new(options.size)?;
    let view = screen.view();
    let mut scene = RoomScene::new(options.assets.clone(), handle.clone());
    if options.measure {
        scene.measure();
    }
    let started = Instant::now();
    scene.prepare(&screen.target())?;
    screen.finish()?;
    println!(
        "{}, prepared in {:.0} ms",
        screen.adapter,
        started.elapsed().as_secs_f64() * 1e3
    );

    let memory = |when: &str| {
        println!(
            "private memory {when}: {} MB",
            Usage::now().private_bytes >> 20
        );
    };
    if options.measure {
        memory("once prepared");
    }

    let (mut frames, mut full, mut parts, mut processor) = (vec![], vec![], vec![], vec![]);
    let real_start = Instant::now();
    let start = real_start;
    let mut changed = false;
    let mut worst = Duration::ZERO;
    let last = (options.time * 60.0).round() as u32;
    for frame in 0..=last {
        let time = f64::from(frame) / 60.0;
        if !changed && options.change.is_some_and(|change| time >= change) {
            changed = true;
            handle.update(|state| {
                if let Some(old) = state.cover.replace(cover(6)) {
                    state.recent.insert(0, old);
                    state.recent.truncate(5);
                }
                state.title = "Late Train Home".into();
                state.artist = "Marrow & Pine".into();
                state.lyrics = options.lyrics.then(|| verse(1, &options.line));
            });
        }
        if options.turn {
            handle.update(|state| state.volume = 0.5 - 0.5 * (time as f32).cos());
        }
        if options.measure {
            // Real pacing, so that the GPU runs at the speed it would have in use.
            let due = real_start + Duration::from_secs_f64(time);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        let before = Instant::now();
        scene.draw(
            &screen.target(),
            &view,
            start + Duration::from_secs_f64(time),
        )?;
        let spent = before.elapsed();
        screen.finish()?;
        if options.measure
            && frame > 5
            && let Some(time) = scene.gpu_time(&screen.target())?
        {
            worst = worst.max(spent);
            processor.push(spent.as_secs_f64() * 1e3);
            match time.composite {
                Some((composite, share)) if share >= 1.0 => full.push(composite),
                Some((composite, _)) => parts.push(composite),
                None => {}
            }
            frames.push(time.frame);
        }
    }
    if options.measure {
        memory("after the last frame");
        println!("GPU, copy and label:     {}", median(&mut frames));
        println!("GPU, full composite:     {}", median(&mut full));
        println!("GPU, part of composite:  {}", median(&mut parts));
        println!(
            "processor, draw call:    {}, worst {:.1} ms",
            median(&mut processor),
            worst.as_secs_f64() * 1e3
        );
    }
    if let Some(folder) = options.out.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut pixels = screen.read()?;
    // PNG wants colours that are not yet multiplied with their alpha.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if (1..255).contains(&alpha) {
            for value in &mut pixel[..3] {
                *value = (u32::from(*value) * 255 / alpha).min(255) as u8;
            }
        }
    }
    save_png(&options.out, options.size, &pixels)?;
    println!("{}", options.out.display());
    Ok(())
}
