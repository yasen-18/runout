//! Times the simulation, layout and draw list without any window: `snow-bench`

use runout_snow::draw::DrawList;
use runout_snow::geometry::Rect;
use runout_snow::layout::{WindowInfo, compute_layout};
use runout_snow::rng::Rng;
use runout_snow::sim::{Pointer, Sim, SimConfig};
use std::hint::black_box;
use std::time::Instant;

const SCREEN: Rect = Rect::new(0, 0, 1920, 1200);
const WARM_UP: usize = 1200;
const MEASURED: usize = 1200;

fn main() {
    println!("mean microseconds; one 60 fps frame is 16667");
    println!("flakes windows   step  stirred  build  layout");
    for flakes in [1000, 2000, 4000] {
        for windows in [5, 20, 50] {
            run(flakes, windows);
        }
    }
}

fn run(flakes: usize, count: i32) {
    let windows = random_windows(count);
    let layout = compute_layout(SCREEN, &windows);
    let mut sim = Sim::new(SimConfig {
        width: SCREEN.right,
        height: SCREEN.bottom,
        scale: 1.5,
        flakes,
        seed: 5,
    });
    sim.set_layout(&layout);
    for _ in 0..WARM_UP {
        sim.step(None);
    }

    let step = mean_microseconds(|_| sim.step(None));
    let stirred = mean_microseconds(|index| {
        let x = (index * 23 % 1900) as f32;
        sim.step(Some(Pointer {
            from: [x, 400.0],
            to: [x + 23.0, 410.0],
        }));
    });
    let mut list = DrawList::default();
    list.reserve_for(&sim, &layout);
    let build = mean_microseconds(|_| {
        list.build(&sim, &layout, &[], 0.0);
        black_box(&list);
    });
    let layout_time = mean_microseconds(|_| {
        black_box(compute_layout(SCREEN, black_box(&windows)));
    });
    println!("{flakes:6} {count:7} {step:6.1} {stirred:8.1} {build:6.1} {layout_time:7.1}");
}

fn mean_microseconds(mut job: impl FnMut(usize)) -> f64 {
    let started = Instant::now();
    for index in 0..MEASURED {
        job(index);
    }
    started.elapsed().as_secs_f64() * 1e6 / MEASURED as f64
}

fn random_windows(count: i32) -> Vec<WindowInfo> {
    let mut rng = Rng::new(count as u64);
    (0..count)
        .map(|id| {
            let (left, top) = (rng.int(-100, 1700), rng.int(20, 1100));
            WindowInfo {
                id: id as isize,
                rect: Rect::new(left, top, left + rng.int(200, 900), top + rng.int(150, 700)),
                holds_snow: true,
                corner: 9,
            }
        })
        .collect()
}
