//! The rule that matters most, checked on real rendered pixels: no snow inside any window.

use runout_snow::draw::DrawList;
use runout_snow::geometry::Rect;
use runout_snow::gpu::{Renderer, create_instance};
use runout_snow::layout::{WindowInfo, compute_layout, predicted_occluders};
use runout_snow::rng::Rng;
use runout_snow::sim::{DT, Pointer, Sim, SimConfig};

const SCREEN: Rect = Rect::new(0, 0, 512, 384);

fn random_stack(rng: &mut Rng) -> Vec<WindowInfo> {
    (0..rng.int(1, 14))
        .map(|id| {
            let (left, top) = (rng.int(-80, 490), rng.int(-40, 370));
            WindowInfo {
                id: id as isize,
                rect: Rect::new(left, top, left + rng.int(5, 260), top + rng.int(5, 200)),
                holds_snow: rng.unit() < 0.8,
                corner: rng.int(0, 8),
            }
        })
        .collect()
}

#[test]
fn no_snow_is_ever_drawn_inside_a_window() {
    let (width, height) = (SCREEN.right as u32, SCREEN.bottom as u32);
    let (mut renderer, _) = Renderer::new(&create_instance(), None, width, height)
        .expect("this test needs a DirectX 12 adapter");
    let mut rng = Rng::new(99);
    let mut list = DrawList::default();
    let mut lips_seen = 0;
    let mut desktop_pixels_drawn = 0;

    for stack in 0..60 {
        let mut windows = random_stack(&mut rng);
        let mut layout = compute_layout(SCREEN, &windows);
        let mut sim = Sim::new(SimConfig {
            width: SCREEN.right,
            height: SCREEN.bottom,
            scale: 1.0 + rng.unit(),
            flakes: 1200,
            seed: stack,
        });
        sim.set_layout(&layout);
        for step in 0..700 {
            let x = rng.range(0.0, 512.0);
            sim.step((step % 50 == 0).then_some(Pointer {
                from: [x, 100.0],
                to: [x + 30.0, 130.0],
            }));
        }
        // Each stack is checked at rest, then right after one window moved and shed its snow.
        for moved in [false, true] {
            let mut ahead = Vec::new();
            if moved {
                let index = rng.int(0, windows.len() as i32) as usize;
                windows[index].rect = windows[index].rect.translated(9, -7);
                let next = compute_layout(SCREEN, &windows);
                ahead = predicted_occluders(&layout, &next);
                sim.set_layout(&next);
                layout = next;
                sim.step(None);
            }
            list.build(&sim, &layout, &ahead, rng.range(0.0, DT));
            lips_seen += list.lips.len();
            let pixels = renderer.read_back(&list, width, height).unwrap();
            for y in 0..SCREEN.bottom {
                for x in 0..SCREEN.right {
                    let alpha = pixels[(y * SCREEN.right + x) as usize * 4 + 3];
                    let window = windows.iter().find(|w| w.rect.contains(x, y));
                    if let Some(window) = window {
                        assert_eq!(alpha, 0, "stack {stack}: snow at {x},{y} in {window:?}");
                    } else {
                        desktop_pixels_drawn += usize::from(alpha > 0);
                    }
                }
            }
        }
    }
    // Guards against passing because nothing was drawn at all.
    assert!(lips_seen > 1000, "{lips_seen}");
    assert!(desktop_pixels_drawn > 100_000, "{desktop_pixels_drawn}");
}
