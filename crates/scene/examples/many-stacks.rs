//! Changes the number of records in the stack many times, without a window, and prints memory and the
//! slowest draw calls, with how many frames after a change they came. `many-stacks [changes] [assets]`; the covers stay the same, so what counts is
//! the loading of the stack.

use std::sync::Arc;
use std::time::{Duration, Instant};

use runout_desktop::metrics::Usage;
use runout_desktop::scene::Scene;
use runout_scene::offscreen::Offscreen;
use runout_scene::{Error, Handle, Picture, RoomScene, State};

const FRAME: Duration = Duration::from_micros(16_667);
/// Longer than loading and fading take.
const BETWEEN: u32 = 50;

fn main() -> Result<(), Error> {
    let mut arguments = std::env::args().skip(1);
    let changes: u32 = arguments.next().map_or(Ok(40), |text| text.parse())?;
    let assets = arguments.next().unwrap_or("assets".into());
    let covers: Vec<_> = (0..5u8)
        .filter_map(|i| Picture::new(8, 8, [40 * i, 90, 200 - 40 * i, 255].repeat(64)))
        .map(Arc::new)
        .collect();
    let handle = Handle::default();
    handle.set(State {
        spinning: true,
        cover: covers.first().cloned(),
        recent: covers.clone(),
        ..State::default()
    });
    let screen = Offscreen::new((1920, 1200))?;
    let mut scene = RoomScene::new(assets.into(), handle.clone());
    scene.prepare(&screen.target())?;

    let mut times = Vec::new();
    let memory = || Usage::now().private_bytes >> 20;
    println!("at the start: {} MB", memory());
    for number in 1..=changes {
        // Every step up and down, small and large.
        let count = [0, 1, 2, 3, 4, 5, 3, 1, 4, 2][number as usize % 10];
        handle.update(|state| state.recent = covers[..count].to_vec());
        for frame in 0..BETWEEN {
            let start = Instant::now();
            scene.draw(&screen.target(), &screen.view(), start)?;
            times.push((start.elapsed().as_secs_f64() * 1e3, frame));
            screen.finish()?;
            std::thread::sleep(FRAME.saturating_sub(start.elapsed()));
        }
        if number % 10 == 0 {
            println!("{number:3} changes: {} MB", memory());
        }
    }
    times.sort_by(|a, b| a.0.total_cmp(&b.0));
    let worst = times.iter().rev().take(8);
    let worst: Vec<_> = worst
        .map(|time| format!("{:.1} ms at {}", time.0, time.1))
        .collect();
    println!(
        "draw call: median {:.1} ms, slowest of {} frames: {}",
        times[times.len() / 2].0,
        times.len(),
        worst.join(", ")
    );
    Ok(())
}
