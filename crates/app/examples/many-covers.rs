//! Changes the cover many times in the real wallpaper window and prints memory, to find leaks.
//! `cargo run --release -p runout --example many-covers -- [COUNT] [SECONDS BETWEEN] [WHAT]`
//! WHAT is `both`, `title`, or `cover` (eight covers made beforehand).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use runout_desktop::metrics::Usage;
use runout_desktop::render::SurfaceMode;
use runout_desktop::session::{self, Place, Session};
use runout_desktop::win;
use runout_scene::{Handle, Picture, RoomScene, State};

const SIDE: u32 = 640;

fn cover(number: u32) -> Arc<Picture> {
    let pixels = (0..SIDE * SIDE).flat_map(|i| {
        let ring = ((i % SIDE).abs_diff(SIDE / 2) + (i / SIDE).abs_diff(SIDE / 2)) / 40;
        let shade = (ring * 40 + number * 37) as u8;
        [shade, shade / 2, 255 - shade, 255]
    });
    Arc::new(Picture::new(SIDE, SIDE, pixels.collect()).expect("size matches"))
}

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut numbers = std::env::args().skip(1);
    let count: u32 = numbers.next().map_or(Ok(60), |text| text.parse())?;
    let pause: f64 = numbers.next().map_or(Ok(0.7), |text| text.parse())?;
    let what = numbers.next().unwrap_or("both".into());
    let ready: Vec<_> = (0..8).map(cover).collect();
    win::use_physical_pixels()?;
    let room = PathBuf::from("assets/evening/wide");
    let handle = Handle::default();
    handle.set(State {
        spinning: true,
        animate: true,
        drift_light: true,
        ..Default::default()
    });
    let for_scenes = handle.clone();
    let mut session = Session::start(
        session::Options {
            place: Place::Desktop,
            mode: SurfaceMode::Opaque,
            pause_when_covered: false,
            log_fps: false,
        },
        Arc::new(move |_, _| Box::new(RoomScene::new(room.clone(), for_scenes.clone()))),
    )?;
    let waker = session.waker();
    session.run_until(Instant::now() + Duration::from_secs(3), |_| false);
    for number in 0..count {
        handle.update(|state| {
            if what != "title" {
                let next = match what.as_str() {
                    "cover" => ready[number as usize % ready.len()].clone(),
                    _ => cover(number),
                };
                if let Some(old) = state.cover.replace(next) {
                    state.recent.insert(0, old);
                    state.recent.truncate(5);
                }
            }
            if what != "cover" {
                state.title = format!("Song {number}");
            }
        });
        waker.wake();
        session.run_until(Instant::now() + Duration::from_secs_f64(pause), |_| false);
        if number % 10 == 9 {
            println!(
                "{:3} covers: {} MB private",
                number + 1,
                Usage::now().private_bytes >> 20
            );
        }
    }
    Ok(())
}
