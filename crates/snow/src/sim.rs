//! The snow itself: flakes, the banks they settle into, and the powder that breaks off.
//!
//! Pure and seeded. `step` never allocates; only `set_layout` may, and that runs when windows change.

use crate::geometry::Rect;
use crate::layout::{Layout, Ledge};
use crate::rng::{Rng, hash_unit};

/// Fixed time step in seconds.
pub const DT: f32 = 1.0 / 60.0;
/// Width of one column of settled snow in pixels. Columns sit on fixed screen positions, so resizing a window
/// leaves its snow where it lies.
pub const CELL: i32 = 4;

const NEAR_SHARE: f32 = 0.55;
/// Banks are smoothed in turn, a quarter of them each step.
const SLUMP_TURNS: usize = 4;
const POWDER_FADE_SECONDS: f32 = 0.6;

#[derive(Clone, Copy, Debug)]
pub struct SimConfig {
    pub width: i32,
    pub height: i32,
    /// Display scale, 1.0 at 96 DPI.
    pub scale: f32,
    pub flakes: usize,
    pub seed: u64,
}

/// Pointer movement over one step, in monitor pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointer {
    pub from: [f32; 2],
    pub to: [f32; 2],
}

/// Snow lying on one window top.
#[derive(Clone, Debug)]
pub struct Bank {
    pub id: isize,
    pub window: Rect,
    /// Screen column of `heights[0]`, in units of `CELL`.
    pub first_cell: i32,
    pub heights: Vec<f32>,
    /// Greatest height per column. Zero where the edge is hidden, so nothing collects there.
    limits: Vec<f32>,
}

impl Bank {
    fn new(ledge: &Ledge, max_height: f32) -> Self {
        let first_cell = ledge.window.left.div_euclid(CELL);
        let end_cell = (ledge.window.right + CELL - 1).div_euclid(CELL);
        let limits: Vec<f32> = (first_cell..end_cell)
            .map(|cell| column_limit(ledge, cell, max_height))
            .collect();
        Self {
            id: ledge.id,
            window: ledge.window,
            first_cell,
            heights: vec![0.0; limits.len()],
            limits,
        }
    }

    pub fn is_exposed(&self, index: usize) -> bool {
        self.limits[index] > 0.0
    }

    fn keep_snow_of(&mut self, old: &Bank) {
        let shift = self.first_cell - old.first_cell;
        for (index, height) in self.heights.iter_mut().enumerate() {
            let source = index as i32 + shift;
            if let Ok(source) = usize::try_from(source) {
                *height = old.heights.get(source).copied().unwrap_or(0.0);
            }
        }
    }

    fn index_at(&self, x: f32) -> Option<usize> {
        let index = (x / CELL as f32).floor() as i32 - self.first_cell;
        let index = usize::try_from(index).ok()?;
        (index < self.heights.len()).then_some(index)
    }

    fn deposit(&mut self, index: usize, area: f32) {
        const SPREAD: [f32; 5] = [0.1, 0.22, 0.36, 0.22, 0.1];
        for (offset, share) in SPREAD.iter().enumerate() {
            let Some(cell) = (index + offset).checked_sub(2) else {
                continue;
            };
            let Some(&limit) = self.limits.get(cell) else {
                continue;
            };
            if limit > 0.0 {
                let height = self.heights[cell];
                // Filling slows towards the limit, which rounds the drifts off.
                let room = (1.0 - height / limit).max(0.0);
                self.heights[cell] = (height + area * share * room / CELL as f32).min(limit);
            }
        }
    }

    fn slump(&mut self) {
        const STEEPEST: f32 = CELL as f32 * 0.55;
        const RATE: f32 = 0.12;
        for right in 1..self.heights.len() {
            let left = right - 1;
            if self.limits[left] <= 0.0 || self.limits[right] <= 0.0 {
                continue;
            }
            let difference = self.heights[left] - self.heights[right];
            let excess = difference.abs() - STEEPEST;
            if excess > 0.0 {
                let slide = (excess * RATE).copysign(difference);
                self.heights[left] -= slide;
                self.heights[right] += slide;
            }
        }
        for (height, limit) in self.heights.iter_mut().zip(&self.limits) {
            // Only exposed columns wear down: hidden snow waits to be uncovered.
            if *limit > 0.0 && *height > *limit {
                *height += (*limit - *height) * RATE;
            }
        }
    }
}

fn column_limit(ledge: &Ledge, cell: i32, max_height: f32) -> f32 {
    let centre = cell * CELL + CELL / 2;
    if !ledge.exposed.iter().any(|span| span.contains(centre)) {
        return 0.0;
    }
    let key = (ledge.id as u64).rotate_left(32);
    let broad = smooth_noise(key, centre as f32 / 90.0);
    let fine = smooth_noise(key ^ 0x5bd1, centre as f32 / 23.0);
    let drift = 0.45 + 0.4 * broad + 0.15 * fine;
    let from_end = (centre - ledge.window.left).min(ledge.window.right - centre) as f32;
    let taper = (from_end / (max_height * 2.0)).clamp(0.08, 1.0).sqrt();
    max_height * drift * taper
}

fn smooth_noise(key: u64, position: f32) -> f32 {
    let base = position.floor();
    let t = position - base;
    let at = |offset: i64| hash_unit(key ^ (base as i64 + offset) as u64);
    let eased = t * t * (3.0 - 2.0 * t);
    at(0) + (at(1) - at(0)) * eased
}

/// How a window's rectangle changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    None,
    Resized,
    Moved,
}

/// A resize keeps at least one side edge in place; anything else carries the window away from its snow.
pub fn classify_change(old: &Rect, new: &Rect) -> Change {
    if old == new {
        return Change::None;
    }
    let same_size = old.width() == new.width() && old.height() == new.height();
    let side_held = old.left == new.left || old.right == new.right;
    if !same_size && side_held {
        Change::Resized
    } else {
        Change::Moved
    }
}

/// Loose particles in parallel arrays.
#[derive(Clone, Debug, Default)]
struct Particles {
    x: Vec<f32>,
    y: Vec<f32>,
    /// Velocity from pointer pushes and shedding, on top of the normal fall. It decays.
    push_x: Vec<f32>,
    push_y: Vec<f32>,
    radius: Vec<f32>,
    fall: Vec<f32>,
    phase: Vec<f32>,
}

impl Particles {
    fn with_len(len: usize) -> Self {
        Self {
            x: vec![0.0; len],
            y: vec![0.0; len],
            push_x: vec![0.0; len],
            push_y: vec![0.0; len],
            radius: vec![0.0; len],
            fall: vec![0.0; len],
            phase: vec![0.0; len],
        }
    }

    fn len(&self) -> usize {
        self.x.len()
    }
}

/// What to draw for one particle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Speck {
    pub x: f32,
    pub y: f32,
    pub radius: f32,
    pub alpha: f32,
}

#[derive(Clone, Debug)]
pub struct Sim {
    width: f32,
    height: f32,
    scale: f32,
    time: f32,
    turn: usize,
    rng: Rng,
    /// Flakes before this index land on ledges; the rest are further away and pass behind windows.
    near: usize,
    flakes: Particles,
    powder: Particles,
    powder_life: Vec<f32>,
    powder_next: usize,
    /// Sorted by the height of the edge, so each flake looks at only one or two.
    banks: Vec<Bank>,
    landed: u64,
    shed: u64,
}

impl Sim {
    pub fn new(config: SimConfig) -> Self {
        let near = (config.flakes as f32 * NEAR_SHARE) as usize;
        let powder = (config.flakes / 2).max(64);
        let mut sim = Self {
            width: config.width as f32,
            height: config.height as f32,
            scale: config.scale,
            time: 0.0,
            turn: 0,
            rng: Rng::new(config.seed),
            near,
            flakes: Particles::with_len(config.flakes),
            powder: Particles::with_len(powder),
            powder_life: vec![0.0; powder],
            powder_next: 0,
            banks: Vec::new(),
            landed: 0,
            shed: 0,
        };
        for index in 0..config.flakes {
            let is_near = index < near;
            let depth = sim.rng.unit();
            let (radius, fall) = if is_near {
                (1.7 + 1.5 * depth, 75.0 + 45.0 * depth)
            } else {
                (0.9 + 0.8 * depth, 38.0 + 30.0 * depth)
            };
            sim.flakes.radius[index] = radius * sim.scale;
            sim.flakes.fall[index] = fall * sim.scale;
            sim.flakes.phase[index] = sim.rng.range(0.0, std::f32::consts::TAU);
            sim.flakes.x[index] = sim.rng.range(0.0, sim.width);
            // Starting above the screen lets the snowfall arrive instead of appearing at once.
            sim.flakes.y[index] = -sim.rng.unit() * sim.height;
        }
        sim
    }

    /// Greatest possible height of settled snow, in pixels.
    pub fn max_height(&self) -> f32 {
        14.0 * self.scale
    }

    pub fn banks(&self) -> &[Bank] {
        &self.banks
    }

    pub fn landed(&self) -> u64 {
        self.landed
    }

    pub fn shed(&self) -> u64 {
        self.shed
    }

    pub fn particle_capacity(&self) -> usize {
        self.flakes.len() + self.powder.len()
    }

    pub fn settled_area(&self) -> f32 {
        let columns: f32 = self.banks.iter().flat_map(|bank| &bank.heights).sum();
        columns * CELL as f32
    }

    /// Call when windows changed. Snow stays on edges that kept their place and breaks off the others.
    pub fn set_layout(&mut self, layout: &Layout) {
        let max_height = self.max_height();
        let mut old_banks = std::mem::take(&mut self.banks);
        let mut banks = Vec::with_capacity(layout.ledges.len());
        for ledge in &layout.ledges {
            let mut bank = Bank::new(ledge, max_height);
            let old = old_banks.iter().position(|old| old.id == ledge.id);
            if let Some(old) = old.map(|index| old_banks.swap_remove(index)) {
                match classify_change(&old.window, &ledge.window) {
                    Change::None | Change::Resized => bank.keep_snow_of(&old),
                    Change::Moved => self.shed_bank(&old),
                }
            }
            banks.push(bank);
        }
        for closed in &old_banks {
            self.shed_bank(closed);
        }
        banks.sort_by_key(|bank| bank.window.top);
        self.banks = banks;
    }

    fn shed_bank(&mut self, bank: &Bank) {
        let area: f32 = bank.heights.iter().sum::<f32>() * CELL as f32;
        if area < 1.0 {
            return;
        }
        // One window may not use up all the powder, however much snow it carried.
        let wanted = (area / self.powder_area()).min(self.powder.len() as f32 * 0.6);
        let per_height = wanted / (area / CELL as f32);
        for (index, &height) in bank.heights.iter().enumerate() {
            if bank.is_exposed(index) {
                let x = ((bank.first_cell + index as i32) * CELL) as f32;
                self.puff(
                    x,
                    bank.window.top as f32,
                    height,
                    height * per_height,
                    [0.0, 0.0],
                );
            }
        }
    }

    fn powder_area(&self) -> f32 {
        5.0 * self.scale * self.scale
    }

    /// Turns part of one column into powder. The fraction of `count` becomes a chance of one more speck.
    fn puff(&mut self, x: f32, edge: f32, height: f32, count: f32, velocity: [f32; 2]) {
        let whole = (count + self.rng.unit()) as usize;
        for _ in 0..whole {
            let index = self.powder_next;
            self.powder_next = (index + 1) % self.powder.len();
            let scale = self.scale;
            self.powder.x[index] = x + self.rng.range(0.0, CELL as f32);
            self.powder.y[index] = edge - self.rng.unit() * height;
            self.powder.push_x[index] = velocity[0] + self.rng.range(-35.0, 35.0) * scale;
            self.powder.push_y[index] = velocity[1] + self.rng.range(-45.0, 10.0) * scale;
            self.powder.radius[index] = self.rng.range(0.7, 1.6) * scale;
            self.powder.fall[index] = self.rng.range(70.0, 130.0) * scale;
            self.powder.phase[index] = self.rng.range(0.0, std::f32::consts::TAU);
            self.powder_life[index] = self.rng.range(1.0, 2.4);
            self.shed += 1;
        }
    }

    /// Advances by `DT`.
    pub fn step(&mut self, pointer: Option<Pointer>) {
        self.time += DT;
        // Two slow waves that never line up read as gentle, irregular wind.
        let wind =
            (14.0 * (self.time * 0.21).sin() + 9.0 * (self.time * 0.53 + 1.3).sin()) * self.scale;

        if let Some(pointer) = pointer.and_then(|p| Sweep::new(p, self.scale)) {
            pointer.push(&mut self.flakes);
            pointer.push(&mut self.powder);
            self.brush(&pointer);
        }
        self.fall_near(wind);
        self.fall_far(wind);
        self.fall_powder(wind);

        for bank in self.banks.iter_mut().skip(self.turn).step_by(SLUMP_TURNS) {
            bank.slump();
        }
        self.turn = (self.turn + 1) % SLUMP_TURNS;
    }

    fn fall_near(&mut self, wind: f32) {
        let highest_snow = self.max_height();
        for index in 0..self.near {
            let before = self.flakes.y[index];
            advance(&mut self.flakes, index, wind, self.time);
            wrap_sideways(&mut self.flakes.x[index], self.width);
            let (x, y) = (self.flakes.x[index], self.flakes.y[index]);
            if y > self.height + self.flakes.radius[index] {
                self.respawn(index);
            } else if let Some((bank, cell)) = landing(&self.banks, x, before, y, highest_snow) {
                let radius = self.flakes.radius[index];
                self.banks[bank].deposit(cell, std::f32::consts::PI * radius * radius);
                self.landed += 1;
                self.respawn(index);
            }
        }
    }

    fn fall_far(&mut self, wind: f32) {
        for index in self.near..self.flakes.len() {
            advance(&mut self.flakes, index, wind * 0.6, self.time);
            wrap_sideways(&mut self.flakes.x[index], self.width);
            if self.flakes.y[index] > self.height + self.flakes.radius[index] {
                self.respawn(index);
            }
        }
    }

    fn fall_powder(&mut self, wind: f32) {
        for index in 0..self.powder.len() {
            if self.powder_life[index] > 0.0 {
                self.powder_life[index] -= DT;
                advance(&mut self.powder, index, wind, self.time);
            }
        }
    }

    fn respawn(&mut self, index: usize) {
        self.flakes.x[index] = self.rng.range(0.0, self.width);
        self.flakes.y[index] = -self.flakes.radius[index] - self.rng.unit() * 30.0 * self.scale;
        self.flakes.push_x[index] = 0.0;
        self.flakes.push_y[index] = 0.0;
    }

    fn brush(&mut self, sweep: &Sweep) {
        const TAKEN: f32 = 0.75;
        let reach = 14.0 * self.scale;
        let highest_snow = self.max_height();
        let velocity = [sweep.velocity[0] * 0.35, sweep.velocity[1] * 0.35 - 20.0];
        let powder_area = self.powder_area();
        for index in 0..self.banks.len() {
            let edge = self.banks[index].window.top as f32;
            if sweep.bottom() < edge - highest_snow - reach || sweep.top() > edge + reach {
                continue;
            }
            let first = self.banks[index].first_cell;
            let count = self.banks[index].heights.len() as i32;
            let start = ((sweep.left() - reach) / CELL as f32).floor() as i32 - first;
            let end = ((sweep.right() + reach) / CELL as f32).ceil() as i32 - first;
            for cell in start.clamp(0, count) as usize..end.clamp(0, count) as usize {
                let bank = &mut self.banks[index];
                let height = bank.heights[cell];
                if !bank.is_exposed(cell) || height < 0.2 {
                    continue;
                }
                bank.heights[cell] = height * (1.0 - TAKEN);
                let x = ((first + cell as i32) * CELL) as f32;
                let count = height * TAKEN * CELL as f32 / powder_area;
                self.puff(x, edge, height, count, velocity);
            }
        }
    }

    /// Everything loose, moved `lead` seconds past the last step so that motion stays even on any display.
    pub fn specks(&self, lead: f32) -> impl Iterator<Item = Speck> + '_ {
        let flakes = (0..self.flakes.len()).map(move |index| Speck {
            x: self.flakes.x[index] + self.flakes.push_x[index] * lead,
            y: self.flakes.y[index] + (self.flakes.fall[index] + self.flakes.push_y[index]) * lead,
            radius: self.flakes.radius[index],
            alpha: if index < self.near { 0.95 } else { 0.6 },
        });
        let powder = (0..self.powder.len())
            .filter(|&index| self.powder_life[index] > 0.0)
            .map(move |index| Speck {
                x: self.powder.x[index] + self.powder.push_x[index] * lead,
                y: self.powder.y[index]
                    + (self.powder.fall[index] + self.powder.push_y[index]) * lead,
                radius: self.powder.radius[index],
                alpha: 0.9 * (self.powder_life[index] / POWDER_FADE_SECONDS).min(1.0),
            });
        flakes.chain(powder)
    }
}

fn advance(particles: &mut Particles, index: usize, wind: f32, time: f32) {
    // About a quarter of a second for a push to fade.
    const KEEP: f32 = 1.0 - 4.0 * DT;
    let fall = particles.fall[index];
    let sway = (time * 1.1 + particles.phase[index]).sin() * fall * 0.18;
    particles.x[index] += (wind + sway + particles.push_x[index]) * DT;
    particles.y[index] += (fall + particles.push_y[index]) * DT;
    particles.push_x[index] *= KEEP;
    particles.push_y[index] *= KEEP;
}

fn wrap_sideways(x: &mut f32, width: f32) {
    const MARGIN: f32 = 8.0;
    if *x < -MARGIN {
        *x += width + 2.0 * MARGIN;
    } else if *x > width + MARGIN {
        *x -= width + 2.0 * MARGIN;
    }
}

/// The bank and column a flake reaches while falling from `before` to `y`.
fn landing(
    banks: &[Bank],
    x: f32,
    before: f32,
    y: f32,
    highest_snow: f32,
) -> Option<(usize, usize)> {
    let first = banks.partition_point(|bank| (bank.window.top as f32) < before);
    for (offset, bank) in banks[first..].iter().enumerate() {
        let edge = bank.window.top as f32;
        if edge - highest_snow > y {
            return None;
        }
        if let Some(cell) = bank.index_at(x)
            && bank.is_exposed(cell)
            && y >= edge - bank.heights[cell]
        {
            return Some((first + offset, cell));
        }
    }
    None
}

/// A moving pointer as a line segment, so fast movement leaves no gaps.
struct Sweep {
    from: [f32; 2],
    along: [f32; 2],
    length_squared: f32,
    velocity: [f32; 2],
    reach: f32,
}

impl Sweep {
    fn new(pointer: Pointer, scale: f32) -> Option<Self> {
        const FASTEST: f32 = 2500.0;
        let along = [
            pointer.to[0] - pointer.from[0],
            pointer.to[1] - pointer.from[1],
        ];
        let length_squared = along[0] * along[0] + along[1] * along[1];
        if length_squared < 0.25 {
            return None;
        }
        let speed = length_squared.sqrt() / DT;
        let limited = (FASTEST * scale / speed).min(1.0) / DT;
        Some(Self {
            from: pointer.from,
            along,
            length_squared,
            velocity: [along[0] * limited, along[1] * limited],
            reach: 55.0 * scale,
        })
    }

    fn left(&self) -> f32 {
        self.from[0].min(self.from[0] + self.along[0])
    }

    fn right(&self) -> f32 {
        self.from[0].max(self.from[0] + self.along[0])
    }

    fn top(&self) -> f32 {
        self.from[1].min(self.from[1] + self.along[1])
    }

    fn bottom(&self) -> f32 {
        self.from[1].max(self.from[1] + self.along[1])
    }

    fn push(&self, particles: &mut Particles) {
        for index in 0..particles.len() {
            let dx = particles.x[index] - self.from[0];
            let dy = particles.y[index] - self.from[1];
            let t = ((dx * self.along[0] + dy * self.along[1]) / self.length_squared).clamp(0., 1.);
            let off = [dx - self.along[0] * t, dy - self.along[1] * t];
            let distance_squared = off[0] * off[0] + off[1] * off[1];
            if distance_squared < self.reach * self.reach {
                let strength = 0.25 * (1.0 - distance_squared.sqrt() / self.reach);
                // Moving towards the pointer's velocity, never past it, however often it is stirred.
                let (vx, vy) = (&mut particles.push_x[index], &mut particles.push_y[index]);
                *vx += (self.velocity[0] * 0.6 - *vx) * strength + off[0] * strength;
                *vy += (self.velocity[1] * 0.6 - *vy) * strength + off[1] * strength;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{WindowInfo, compute_layout};

    const SCREEN: Rect = Rect::new(0, 0, 800, 600);

    fn config(flakes: usize) -> SimConfig {
        SimConfig {
            width: SCREEN.right,
            height: SCREEN.bottom,
            scale: 1.0,
            flakes,
            seed: 11,
        }
    }

    fn layout_of(rects: &[(isize, Rect)]) -> Layout {
        let windows: Vec<WindowInfo> = rects
            .iter()
            .map(|&(id, rect)| WindowInfo {
                id,
                rect,
                holds_snow: true,
                corner: 0,
            })
            .collect();
        compute_layout(SCREEN, &windows)
    }

    fn run(sim: &mut Sim, seconds: f32) {
        for _ in 0..(seconds / DT) as usize {
            sim.step(None);
        }
    }

    fn snowed_in(rect: Rect) -> Sim {
        let mut sim = Sim::new(config(2000));
        sim.set_layout(&layout_of(&[(1, rect)]));
        run(&mut sim, 25.0);
        assert!(sim.settled_area() > 300.0, "{}", sim.settled_area());
        sim
    }

    fn bank(sim: &Sim, id: isize) -> &Bank {
        sim.banks().iter().find(|bank| bank.id == id).unwrap()
    }

    #[test]
    fn the_same_seed_gives_the_same_snow() {
        let layout = layout_of(&[(1, Rect::new(200, 300, 600, 500))]);
        let mut runs = (0..2).map(|_| {
            let mut sim = Sim::new(config(500));
            sim.set_layout(&layout);
            run(&mut sim, 12.0);
            (
                sim.specks(0.0).collect::<Vec<_>>(),
                bank(&sim, 1).heights.clone(),
            )
        });
        assert!(runs.next() == runs.next());
    }

    #[test]
    fn snow_settles_unevenly_and_stays_under_the_cap() {
        let mut sim = snowed_in(Rect::new(200, 300, 600, 500));
        run(&mut sim, 200.0);
        let cap = sim.max_height();
        let heights = &bank(&sim, 1).heights;
        assert!(heights.iter().all(|h| (0.0..=cap).contains(h)));
        let middle = &heights[20..80];
        let high = middle.iter().copied().fold(0.0, f32::max);
        let low = middle.iter().copied().fold(cap, f32::min);
        assert!(high - low > 1.0, "flat: {low}..{high}");
        let steepest = middle
            .windows(2)
            .map(|pair| (pair[0] - pair[1]).abs())
            .fold(0.0, f32::max);
        assert!(steepest < CELL as f32, "jagged: {steepest}");
    }

    #[test]
    fn a_ledge_behind_another_window_collects_nothing() {
        let mut sim = Sim::new(config(2000));
        let front = (1, Rect::new(300, 200, 500, 500));
        let back = (2, Rect::new(200, 300, 700, 400));
        sim.set_layout(&layout_of(&[front, back]));
        run(&mut sim, 25.0);
        let back = bank(&sim, 2);
        for (index, height) in back.heights.iter().enumerate() {
            let x = (back.first_cell + index as i32) * CELL + CELL / 2;
            if (300..500).contains(&x) {
                assert_eq!(*height, 0.0, "hidden column at {x}");
            }
        }
        assert!(back.heights.iter().sum::<f32>() > 10.0);
    }

    #[test]
    fn moving_a_window_sheds_its_snow_as_powder() {
        let mut sim = snowed_in(Rect::new(200, 300, 600, 500));
        let powder = |sim: &Sim| sim.powder_life.iter().filter(|life| **life > 0.0).count();
        assert_eq!(powder(&sim), 0);
        sim.set_layout(&layout_of(&[(1, Rect::new(210, 310, 610, 510))]));
        assert_eq!(sim.settled_area(), 0.0);
        assert!(powder(&sim) > 50, "{}", powder(&sim));
        run(&mut sim, 3.0);
        assert_eq!(powder(&sim), 0, "powder fades");
    }

    #[test]
    fn closing_a_window_sheds_its_snow() {
        let mut sim = snowed_in(Rect::new(200, 300, 600, 500));
        sim.set_layout(&layout_of(&[]));
        assert!(sim.shed() > 50);
        assert!(sim.banks().is_empty());
    }

    #[test]
    fn resizing_keeps_snow_where_it_lies() {
        let mut sim = snowed_in(Rect::new(200, 300, 600, 500));
        let before = bank(&sim, 1).clone();
        let height_at = |bank: &Bank, x: i32| {
            bank.index_at(x as f32)
                .map_or(0.0, |index| bank.heights[index])
        };
        // Left edge dragged out, right edge dragged in, then the top edge raised.
        for rect in [
            Rect::new(120, 300, 600, 500),
            Rect::new(120, 300, 480, 500),
            Rect::new(120, 260, 480, 500),
        ] {
            sim.set_layout(&layout_of(&[(1, rect)]));
            for x in (204..476).step_by(CELL as usize) {
                assert_eq!(height_at(bank(&sim, 1), x), height_at(&before, x), "at {x}");
            }
        }
        assert_eq!(sim.shed(), 0);
    }

    #[test]
    fn snow_hidden_for_a_while_is_still_there_afterwards() {
        let rect = Rect::new(200, 300, 600, 500);
        let mut sim = snowed_in(rect);
        let before = bank(&sim, 1).heights.clone();
        sim.set_layout(&layout_of(&[(2, Rect::new(100, 100, 700, 550)), (1, rect)]));
        run(&mut sim, 5.0);
        assert_eq!(bank(&sim, 1).heights, before);
    }

    #[test]
    fn moves_and_resizes_are_told_apart() {
        let old = Rect::new(10, 10, 110, 60);
        let cases = [
            (old, Change::None),
            (Rect::new(12, 10, 112, 60), Change::Moved),
            (Rect::new(10, 30, 110, 80), Change::Moved),
            (Rect::new(10, 10, 140, 60), Change::Resized),
            (Rect::new(0, 0, 110, 60), Change::Resized),
            (Rect::new(0, 0, 800, 600), Change::Moved),
        ];
        for (new, expected) in cases {
            assert_eq!(classify_change(&old, &new), expected, "{new:?}");
        }
    }

    #[test]
    fn the_pointer_pushes_flakes_the_way_it_moves() {
        let mut calm = Sim::new(config(2000));
        run(&mut calm, 10.0);
        let mut stirred = calm.clone();
        let sweep = Pointer {
            from: [300.0, 300.0],
            to: [320.0, 300.0],
        };
        calm.step(None);
        stirred.step(Some(sweep));
        let moved: Vec<f32> = calm
            .specks(0.0)
            .zip(stirred.specks(0.0))
            .map(|(a, b)| b.x - a.x)
            .filter(|dx| *dx != 0.0)
            .collect();
        assert!(!moved.is_empty() && moved.len() < 200, "{}", moved.len());
        let mean = moved.iter().sum::<f32>() / moved.len() as f32;
        assert!(mean > 0.0, "{mean}");
    }

    #[test]
    fn the_pointer_brushes_settled_snow_only_where_it_passes() {
        let mut sim = snowed_in(Rect::new(200, 300, 600, 500));
        let before = bank(&sim, 1).clone();
        sim.step(Some(Pointer {
            from: [380.0, 298.0],
            to: [400.0, 298.0],
        }));
        let after = bank(&sim, 1);
        let middle = before.index_at(390.0).unwrap();
        let far = before.index_at(250.0).unwrap();
        assert!(after.heights[middle] < before.heights[middle] * 0.5);
        assert!(after.heights[far] > before.heights[far] * 0.8);
        assert!(sim.shed() > 0);
    }

    #[test]
    fn a_still_pointer_does_nothing() {
        let mut calm = snowed_in(Rect::new(200, 300, 600, 500));
        let mut touched = calm.clone();
        calm.step(None);
        touched.step(Some(Pointer {
            from: [390.0, 298.0],
            to: [390.0, 298.0],
        }));
        assert!(calm.specks(0.0).eq(touched.specks(0.0)));
    }
}
