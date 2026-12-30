//! Changes scene, view and background many times and prints memory, to find leaks.
//! `cargo run --release -p runout-scene --example many-scenes -- [COUNT] [ASSETS] [live]`
//! With `live` in the real wallpaper window instead of offscreen, for at most 15 seconds. Quit
//! Runout first.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use runout_desktop::metrics::Usage;
use runout_desktop::render::SurfaceMode;
use runout_desktop::scene::Scene;
use runout_desktop::session::{self, Place, Session};
use runout_desktop::win;
use runout_scene::offscreen::Offscreen;
use runout_scene::{Error, Framing, Handle, Look, Picture, RoomScene, SceneKind, State};

const LONGEST_LIVE_RUN: Duration = Duration::from_secs(15);

fn cover(number: u32) -> Arc<Picture> {
    let side: u32 = 640;
    let pixels = (0..side * side).flat_map(|i| {
        let ring = ((i % side).abs_diff(side / 2) + (i / side).abs_diff(side / 2)) / 40;
        let shade = (ring * 40 + number * 37) as u8;
        [shade, shade / 2, 255 - shade, 255]
    });
    Arc::new(Picture::new(side, side, pixels.collect()).expect("size matches"))
}

/// Every look whose files are there.
fn looks(assets: &std::path::Path) -> Vec<Look> {
    let mut looks = Vec::new();
    for scene in [SceneKind::Evening, SceneKind::Day, SceneKind::Turntable] {
        for framing in [Framing::Wide, Framing::Mid, Framing::Close] {
            for background in [true, false] {
                let look = Look {
                    scene,
                    framing,
                    background,
                    size: 0.8,
                    photo: None,
                }
                .simplified();
                let folder = assets.join(look.folder());
                let there = folder.join("room.bin").is_file()
                    && (background || folder.join("cutout.png").is_file());
                if there && !looks.contains(&look) {
                    looks.push(look);
                }
            }
        }
    }
    // Not in the order of the files, so that light layers and covers change size often.
    let half = looks.len().div_ceil(2);
    let second = looks.split_off(half);
    let mut second = second.into_iter();
    let mut mixed = Vec::new();
    for look in looks {
        mixed.push(look);
        mixed.extend(second.next());
    }
    mixed
}

fn memory(number: u32, look: &Look) {
    let megabytes = Usage::now().private_bytes >> 20;
    let background = if look.background { "" } else { ", cut out" };
    let folder = look.folder();
    println!(
        "{number:3} changes: {megabytes} MB private, {}{background}",
        folder.display()
    );
}

fn main() -> Result<(), Error> {
    let mut arguments = std::env::args().skip(1);
    let count: u32 = arguments.next().map_or(Ok(30), |text| text.parse())?;
    let assets: PathBuf = arguments.next().unwrap_or("assets".into()).into();
    let live = arguments.next().is_some_and(|word| word == "live");
    let looks = looks(&assets);
    println!("{} looks", looks.len());
    let handle = Handle::default();
    handle.set(State {
        spinning: true,
        cover: Some(cover(0)),
        recent: (1..6).map(cover).collect(),
        title: "Paper Lanterns".into(),
        artist: "The Quiet Hours".into(),
        ..State::default()
    });
    let choose = |number: u32| {
        let look = looks[number as usize % looks.len()].clone();
        handle.update(|state| state.look = look.clone());
        look
    };
    if live {
        run_live(assets, &handle, count, choose)
    } else {
        run_offscreen(assets, &handle, count, choose)
    }
}

fn run_offscreen(
    assets: PathBuf,
    handle: &Handle,
    count: u32,
    choose: impl Fn(u32) -> Look,
) -> Result<(), Error> {
    let screen = Offscreen::new((1920, 1200))?;
    let mut scene = RoomScene::new(assets, handle.clone());
    choose(0);
    scene.prepare(&screen.target())?;
    let mut slowest = Duration::ZERO;
    let mut most = 0;
    for number in 0..=count {
        let look = choose(number);
        let start = Instant::now();
        loop {
            let frame = Instant::now();
            scene.draw(&screen.target(), &screen.view(), frame)?;
            slowest = slowest.max(frame.elapsed());
            screen.finish()?;
            most = most.max(Usage::now().private_bytes >> 20);
            if scene
                .shown()
                .is_some_and(|(shown, busy)| !busy && *shown == look)
            {
                break;
            }
            if start.elapsed() > Duration::from_secs(20) {
                return Err("the change never ended".into());
            }
            std::thread::sleep(Duration::from_millis(16).saturating_sub(frame.elapsed()));
        }
        memory(number, &look);
    }
    // The graphics driver gives memory back only after a few seconds of drawing.
    let rest = Instant::now();
    while rest.elapsed() < Duration::from_secs(8) {
        scene.draw(&screen.target(), &screen.view(), Instant::now())?;
        screen.finish()?;
        std::thread::sleep(Duration::from_millis(16));
    }
    println!(
        "eight seconds later: {} MB",
        Usage::now().private_bytes >> 20
    );
    println!(
        "most at any time: {most} MB, slowest draw call {:.1} ms",
        slowest.as_secs_f64() * 1e3
    );
    Ok(())
}

fn run_live(
    assets: PathBuf,
    handle: &Handle,
    count: u32,
    choose: impl Fn(u32) -> Look,
) -> Result<(), Error> {
    win::use_physical_pixels()?;
    let end = Instant::now() + LONGEST_LIVE_RUN;
    choose(0);
    let for_scenes = handle.clone();
    let mut session = Session::start(
        session::Options {
            place: Place::Desktop,
            mode: SurfaceMode::Visual,
            pause_when_covered: false,
            log_fps: false,
        },
        Arc::new(move |_, _| Box::new(RoomScene::new(assets.clone(), for_scenes.clone()))),
    )?;
    let waker = session.waker();
    session.run_until(Instant::now() + Duration::from_secs(2), |_| false);
    for number in 1..=count {
        let look = choose(number);
        waker.wake();
        session.run_until(
            end.min(Instant::now() + Duration::from_millis(1900)),
            |_| false,
        );
        memory(number, &look);
        if Instant::now() >= end {
            break;
        }
    }
    Ok(())
}
