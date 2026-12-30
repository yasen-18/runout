//! A frame of simulation and draw list must not touch the heap.

use runout_snow::draw::DrawList;
use runout_snow::geometry::Rect;
use runout_snow::layout::{WindowInfo, compute_layout};
use runout_snow::sim::{Pointer, Sim, SimConfig};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static ALLOCATIONS: Cell<u32> = const { Cell::new(0) };
}

struct Counting;

// SAFETY: every call is passed unchanged to the system allocator; the counter itself never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.set(ALLOCATIONS.get() + 1);
        // SAFETY: the caller's guarantees are passed on.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: the caller's guarantees are passed on.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn steps_and_draw_lists_do_not_allocate() {
    let screen = Rect::new(0, 0, 1920, 1200);
    let windows = [
        (1, Rect::new(100, 500, 900, 900)),
        (2, Rect::new(700, 300, 1500, 800)),
        (3, Rect::new(0, 1140, 1920, 1200)),
    ]
    .map(|(id, rect)| WindowInfo {
        id,
        rect,
        holds_snow: true,
        corner: 0,
    });
    let layout = compute_layout(screen, &windows);
    let mut sim = Sim::new(SimConfig {
        width: 1920,
        height: 1200,
        scale: 1.5,
        flakes: 2000,
        seed: 1,
    });
    sim.set_layout(&layout);
    let mut list = DrawList::default();
    list.reserve_for(&sim, &layout);

    let before = ALLOCATIONS.get();
    for step in 0..2000 {
        let x = (step % 1900) as f32;
        // Runs along the first window's top, so brushing and powder are covered too.
        sim.step((step % 3 == 0).then_some(Pointer {
            from: [x, 495.0],
            to: [x + 9.0, 495.0],
        }));
        list.build(&sim, &layout, &[], 0.0);
    }
    assert_eq!(ALLOCATIONS.get() - before, 0);
    assert!(sim.landed() > 0 && sim.shed() > 0);
}
