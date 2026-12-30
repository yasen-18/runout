//! Turns the simulation into instances for the GPU, in drawing order: loose snow, settled snow, then clearing.
//!
//! The last group is what keeps snow off windows. It writes full transparency over every window rectangle, so
//! nothing drawn earlier can survive there, whatever the simulation did.

use crate::geometry::Rect;
use crate::layout::Layout;
use crate::sim::{Bank, CELL, Sim, Speck};
use bytemuck::{Pod, Zeroable};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct SpeckInstance {
    pub centre: [f32; 2],
    pub radius: f32,
    pub alpha: f32,
}

/// A column of settled snow with a sloping top.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct LipInstance {
    pub left: f32,
    pub right: f32,
    /// The window's top edge. Snow is drawn from here upwards only.
    pub base: f32,
    pub height_left: f32,
    pub height_right: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ClearInstance {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

/// Reused every frame, so building one does not allocate once it has grown.
#[derive(Clone, Debug, Default)]
pub struct DrawList {
    pub specks: Vec<SpeckInstance>,
    pub lips: Vec<LipInstance>,
    pub clears: Vec<ClearInstance>,
}

impl DrawList {
    pub fn reserve_for(&mut self, sim: &Sim, layout: &Layout) {
        let columns = sim.banks().iter().map(|bank| bank.heights.len()).sum();
        self.clear();
        self.specks.reserve(sim.particle_capacity());
        self.lips.reserve(columns);
        // Each window can add one more rectangle for where it is heading.
        self.clears.reserve(layout.occluders.len() * 2);
    }

    fn clear(&mut self) {
        self.specks.clear();
        self.lips.clear();
        self.clears.clear();
    }

    /// `lead` is the time since the last step, `ahead` the space to keep clear in front of moving windows.
    pub fn build(&mut self, sim: &Sim, layout: &Layout, ahead: &[Rect], lead: f32) {
        self.clear();
        let on_screen = |speck: &Speck| {
            speck.y > -speck.radius
                && speck.y < layout.height as f32 + speck.radius
                && speck.x > -speck.radius
                && speck.x < layout.width as f32 + speck.radius
        };
        self.specks.extend(
            sim.specks(lead)
                .filter(on_screen)
                .map(|speck| SpeckInstance {
                    centre: [speck.x, speck.y],
                    radius: speck.radius,
                    alpha: speck.alpha,
                }),
        );
        for bank in sim.banks() {
            push_lips(&mut self.lips, bank);
        }
        self.clears.extend(
            layout
                .occluders
                .iter()
                .chain(ahead)
                .map(|rect| ClearInstance {
                    min: [rect.left as f32, rect.top as f32],
                    max: [rect.right as f32, rect.bottom as f32],
                }),
        );
    }
}

fn push_lips(lips: &mut Vec<LipInstance>, bank: &Bank) {
    const THINNEST: f32 = 0.25;
    let height = |index: Option<usize>| {
        index
            .filter(|&index| index < bank.heights.len() && bank.is_exposed(index))
            .map_or(0.0, |index| bank.heights[index])
    };
    for index in 0..bank.heights.len() {
        let own = height(Some(index));
        if own < THINNEST {
            continue;
        }
        let left = (bank.first_cell + index as i32) * CELL;
        lips.push(LipInstance {
            left: left.max(bank.window.left) as f32,
            right: (left + CELL).min(bank.window.right) as f32,
            base: bank.window.top as f32,
            height_left: (own + height(index.checked_sub(1))) * 0.5,
            height_right: (own + height(Some(index + 1))) * 0.5,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{WindowInfo, compute_layout};
    use crate::rng::Rng;
    use crate::sim::SimConfig;

    #[test]
    fn settled_snow_is_a_thin_lip_on_exposed_edges_only() {
        let screen = Rect::new(0, 0, 640, 400);
        let mut rng = Rng::new(3);
        for seed in 0..12 {
            let windows: Vec<WindowInfo> = (0..rng.int(1, 8))
                .map(|id| {
                    let (left, top) = (rng.int(-60, 560), rng.int(-20, 380));
                    WindowInfo {
                        id: id as isize,
                        rect: Rect::new(left, top, left + rng.int(40, 300), top + rng.int(30, 250)),
                        holds_snow: true,
                        corner: 0,
                    }
                })
                .collect();
            let layout = compute_layout(screen, &windows);
            let mut sim = Sim::new(SimConfig {
                width: 640,
                height: 400,
                scale: 1.0,
                flakes: 1500,
                seed,
            });
            sim.set_layout(&layout);
            for _ in 0..900 {
                sim.step(None);
            }
            let mut list = DrawList::default();
            list.build(&sim, &layout, &[], 0.0);

            for lip in &list.lips {
                assert!(lip.height_left.max(lip.height_right) <= sim.max_height());
                let centre = ((lip.left + lip.right) * 0.5) as i32;
                let slack = CELL / 2;
                let on_exposed_edge = layout.ledges.iter().any(|ledge| {
                    ledge.window.top as f32 == lip.base
                        && ledge
                            .exposed
                            .iter()
                            .any(|s| centre >= s.start - slack && centre < s.end + slack)
                });
                assert!(on_exposed_edge, "{lip:?}");
            }
            for occluder in &layout.occluders {
                let cleared = list.clears.iter().any(|clear| {
                    clear.min == [occluder.left as f32, occluder.top as f32]
                        && clear.max == [occluder.right as f32, occluder.bottom as f32]
                });
                assert!(cleared, "{occluder:?} is not cleared");
            }
        }
    }
}
