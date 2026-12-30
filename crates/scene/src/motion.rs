//! Everything that changes over time, driven by the clock and never by the number of frames.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::state::{Picture, State};

/// Judged by eye from the reference video, a little slower than 33 1/3. Not measured: the video
/// is not in the repository. This is the only place that sets it.
pub const TURNS_PER_MINUTE: f64 = 28.0;
pub const START_SECONDS: f64 = 0.6;
pub const STOP_SECONDS: f64 = 0.8;
pub const FADE: Duration = Duration::from_millis(330);

/// A longer gap between two frames counts as this much, so a stalled screen does not make the
/// record leap.
const LONGEST_STEP: f64 = 0.25;

/// Light drift is redrawn at most this often.
const LIGHT_INTERVAL: Duration = Duration::from_millis(83);
/// Smaller changes of a light than this do not move any pixel by a whole display step.
const VISIBLE_LIGHT_CHANGE: f32 = 0.002;

pub const RECENT: usize = 5;

fn smooth(x: f64) -> f64 {
    x * x * (3.0 - 2.0 * x)
}

/// Area under `smooth` from 0 to `x`.
fn smooth_area(x: f64) -> f64 {
    x * x * x * (1.0 - x / 2.0)
}

/// The record. Clockwise as seen on screen.
#[derive(Clone, Copy, Debug, Default)]
pub struct Turn {
    /// 0 at rest, 1 at full speed; the speed follows it smoothly.
    ramp: f64,
    angle: f64,
}

impl Turn {
    /// Integrates exactly, so the angle does not depend on how time is cut into frames.
    pub fn advance(&mut self, seconds: f64, spinning: bool) {
        let (goal, ramp_seconds) = if spinning {
            (1.0, START_SECONDS)
        } else {
            (0.0, STOP_SECONDS)
        };
        let ramp_time = ((goal - self.ramp).abs() * ramp_seconds).min(seconds);
        let mut next = self.ramp + (goal - self.ramp).signum() * ramp_time / ramp_seconds;
        if ramp_time < seconds {
            next = goal;
        }
        let eased = (smooth_area(next) - smooth_area(self.ramp)).abs() * ramp_seconds;
        self.ramp = next;
        let steady = (seconds - ramp_time) * smooth(next);
        let turns = (eased + steady) * TURNS_PER_MINUTE / 60.0;
        self.angle = (self.angle + turns * std::f64::consts::TAU).rem_euclid(std::f64::consts::TAU);
    }

    /// Radians.
    pub fn angle(&self) -> f64 {
        self.angle
    }

    /// Share of full speed.
    pub fn speed(&self) -> f64 {
        smooth(self.ramp)
    }
}

/// Slow, slight changes of the lights. All start at 1.
pub fn light_weight(name: &str, seconds: f64) -> f32 {
    let wave = |size: f64, period: f64| size * (std::f64::consts::TAU * seconds / period).sin();
    let change = match name {
        "left" => wave(0.045, 41.0) + wave(0.02, 67.0),
        "lamp" => wave(-0.035, 23.0) + wave(0.012, 5.3),
        "right" => wave(-0.04, 47.0) + wave(0.02, 29.0),
        "strip" => wave(0.03, 53.0),
        _ => wave(-0.025, 71.0),
    };
    (1.0 + change) as f32
}

/// A change from one thing to the next. A new wish waits until the running fade has ended, so
/// nothing ever jumps; only the latest wish counts.
#[derive(Clone, Debug)]
pub struct Fade<T> {
    pub from: T,
    pub to: T,
    start: Option<Instant>,
    /// Looks different from the last time `take_changed` was asked.
    changed: bool,
}

impl<T: Clone + PartialEq> Fade<T> {
    pub fn new(value: T) -> Self {
        Self {
            from: value.clone(),
            to: value,
            start: None,
            changed: true,
        }
    }

    /// Ends the fade if its time is over.
    pub fn settle(&mut self, now: Instant) {
        if let Some(start) = self.start {
            self.changed = true;
            if now.saturating_duration_since(start) >= FADE {
                self.from = self.to.clone();
                self.start = None;
            }
        }
    }

    pub fn follow(&mut self, wish: &T, now: Instant) {
        if self.start.is_none() && *wish != self.to {
            self.to = wish.clone();
            self.start = Some(now);
            self.changed = true;
        }
    }

    pub fn is_running(&self) -> bool {
        self.start.is_some()
    }

    /// 0 shows `from`, 1 shows `to`.
    pub fn amount(&self, now: Instant) -> f32 {
        self.start.map_or(0.0, |start| {
            let share = now.saturating_duration_since(start).as_secs_f64() / FADE.as_secs_f64();
            smooth(share.min(1.0)) as f32
        })
    }

    fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

/// A picture or plain paper, equal only if it is the same `Arc`.
#[derive(Clone, Debug, Default)]
pub struct Art(pub Option<Arc<Picture>>);

impl PartialEq for Art {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

/// Bottom first, as the room numbers its sleeves. With fewer covers the lower ones are paper.
pub fn stack(recent: &[Arc<Picture>]) -> [Art; RECENT] {
    std::array::from_fn(|i| Art(recent.get(RECENT - 1 - i).cloned()))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Words {
    pub title: String,
    pub artist: String,
}

/// What has to be drawn again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Changes {
    pub light: bool,
    pub cover: bool,
    pub stack: bool,
    pub words: bool,
    /// Something still moves, so the next frame is needed too.
    pub moving: bool,
}

pub struct Motion {
    pub turn: Turn,
    pub cover: Fade<Art>,
    pub stack: Fade<[Art; RECENT]>,
    pub words: Fade<Words>,
    lights: Vec<String>,
    /// Runs only while the light drifts, so freezing it never makes it jump.
    light_clock: f64,
    shown_weights: Vec<f32>,
    light_shown_at: Option<Instant>,
    /// Time of the last frame. `None` after a rest, which may have lasted any time.
    last: Option<Instant>,
}

impl Motion {
    /// Starts with everything in place: no fades, record at rest.
    pub fn new(state: &State, lights: &[String]) -> Self {
        Self {
            turn: Turn::default(),
            cover: Fade::new(Art(state.cover.clone())),
            stack: Fade::new(stack(&state.recent)),
            words: Fade::new(words(state)),
            lights: lights.to_vec(),
            light_clock: 0.0,
            shown_weights: lights.iter().map(|name| light_weight(name, 0.0)).collect(),
            light_shown_at: None,
            last: None,
        }
    }

    /// The weights the picture was last drawn with. They change only with `Changes::light`.
    pub fn weights(&self) -> &[f32] {
        &self.shown_weights
    }

    /// Weight of the lamp, for its glow.
    pub fn lamp(&self) -> f32 {
        let lamp = self.lights.iter().position(|name| name == "lamp");
        lamp.map_or(1.0, |lamp| self.shown_weights[lamp])
    }

    pub fn step(&mut self, state: &State, now: Instant) -> Changes {
        let elapsed = self.last.map_or(0.0, |last| {
            now.saturating_duration_since(last)
                .as_secs_f64()
                .min(LONGEST_STEP)
        });
        let spinning = state.spinning && state.animate;
        self.turn.advance(elapsed, spinning);

        self.words.settle(now);
        self.words.follow(&words(state), now);
        self.cover.settle(now);
        self.cover.follow(&Art(state.cover.clone()), now);
        self.stack.settle(now);
        // The cover that just played reaches the stack only once it has left the stand.
        if !self.cover.is_running() {
            self.stack.follow(&stack(&state.recent), now);
        }

        // Tied to the record's speed so that light and record come to rest together.
        if state.animate && state.drift_light {
            self.light_clock += elapsed * self.turn.speed();
        }
        let light = self.refresh_light(now);

        let moving = spinning
            || self.turn.speed() > 0.0
            || self.cover.is_running()
            || self.stack.is_running()
            || self.words.is_running();
        self.last = moving.then_some(now);
        Changes {
            light,
            cover: self.cover.take_changed(),
            stack: self.stack.take_changed(),
            words: self.words.take_changed(),
            moving,
        }
    }

    fn refresh_light(&mut self, now: Instant) -> bool {
        let too_soon = self
            .light_shown_at
            .is_some_and(|shown| now.saturating_duration_since(shown) < LIGHT_INTERVAL);
        if too_soon {
            return false;
        }
        let weights: Vec<f32> = self
            .lights
            .iter()
            .map(|name| light_weight(name, self.light_clock))
            .collect();
        let visible = weights
            .iter()
            .zip(&self.shown_weights)
            .any(|(new, shown)| (new - shown).abs() >= VISIBLE_LIGHT_CHANGE);
        if visible {
            self.shown_weights = weights;
            self.light_shown_at = Some(now);
        }
        visible
    }
}

fn words(state: &State) -> Words {
    Words {
        title: state.title.clone(),
        artist: state.artist.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL_SPEED: f64 = TURNS_PER_MINUTE * 6.0; // degrees a second

    fn picture() -> Arc<Picture> {
        Arc::new(Picture::new(1, 1, vec![9; 4]).expect("one pixel"))
    }

    fn lights() -> Vec<String> {
        ["left", "lamp", "right", "strip", "ceiling"]
            .map(String::from)
            .to_vec()
    }

    fn after(start: Instant, seconds: f64) -> Instant {
        start + Duration::from_secs_f64(seconds)
    }

    /// Runs at 60 frames a second and returns the last result.
    fn run(motion: &mut Motion, state: &State, from: Instant, seconds: f64) -> Changes {
        let mut changes = motion.step(state, from);
        for frame in 1..=(seconds * 60.0).round() as u32 {
            changes = motion.step(state, after(from, f64::from(frame) / 60.0));
        }
        changes
    }

    #[test]
    fn full_speed_is_the_constant_at_any_frame_rate() {
        for steps in [10, 37, 1000] {
            let mut turn = Turn {
                ramp: 1.0,
                angle: 0.0,
            };
            for _ in 0..steps {
                turn.advance(1.0 / f64::from(steps), true);
            }
            assert!((turn.angle().to_degrees() - FULL_SPEED).abs() < 1e-6);
        }
    }

    #[test]
    fn easing_covers_the_same_angle_at_any_frame_rate() {
        let angle = |steps: u32| {
            let mut turn = Turn::default();
            for spinning in [true, false] {
                for _ in 0..steps {
                    turn.advance(1.0 / f64::from(steps), spinning);
                }
            }
            assert_eq!(turn.speed(), 0.0);
            turn.angle().to_degrees()
        };
        // Easing travels half as far as full speed would: 0.3 s, 0.4 s at full, 0.4 s.
        assert!((angle(1) - FULL_SPEED * 1.1).abs() < 1e-6);
        assert!((angle(1) - angle(7)).abs() < 1e-6);
        assert!((angle(1) - angle(500)).abs() < 1e-6);
    }

    #[test]
    fn starting_and_stopping_take_the_stated_time() {
        let mut turn = Turn::default();
        turn.advance(START_SECONDS - 0.01, true);
        assert!(turn.speed() > 0.99 && turn.speed() < 1.0);
        turn.advance(0.011, true);
        assert_eq!(turn.speed(), 1.0);
        turn.advance(STOP_SECONDS / 2.0, false);
        assert!((turn.speed() - 0.5).abs() < 1e-9);
        turn.advance(STOP_SECONDS / 2.0 + 0.001, false);
        assert_eq!(turn.speed(), 0.0);
    }

    #[test]
    fn a_track_change_does_not_disturb_the_record() {
        let start = Instant::now();
        let mut state = State {
            spinning: true,
            cover: Some(picture()),
            ..State::default()
        };
        let mut changing = Motion::new(&state, &lights());
        let mut steady = Motion::new(&state, &lights());
        run(&mut changing, &state, start, 1.0);
        run(&mut steady, &state, start, 1.0);
        let old = state.clone();
        state.recent = state.cover.replace(picture()).into_iter().collect();
        run(&mut changing, &state, after(start, 1.0), 1.0);
        run(&mut steady, &old, after(start, 1.0), 1.0);
        assert_eq!(changing.turn.angle(), steady.turn.angle());
    }

    #[test]
    fn the_cover_fades_first_and_the_stack_after_it() {
        let start = Instant::now();
        let (old, new) = (picture(), picture());
        let mut state = State {
            cover: Some(old.clone()),
            ..State::default()
        };
        let mut motion = Motion::new(&state, &lights());
        assert!(!motion.step(&state, start).moving);

        state.cover = Some(new.clone());
        state.recent = vec![old.clone()];
        assert!(motion.step(&state, start).moving);
        assert_eq!(motion.cover.amount(start), 0.0);
        assert!((motion.cover.amount(start + FADE / 2) - 0.5).abs() < 1e-3);

        let half = motion.step(&state, start + FADE / 2);
        assert!(half.cover && !half.stack && half.moving);

        let end = start + FADE;
        let handover = motion.step(&state, end);
        assert!(handover.cover && handover.stack && handover.moving);
        assert_eq!(motion.cover.from, Art(Some(new)));
        assert_eq!(motion.stack.to[RECENT - 1], Art(Some(old)));
        assert_eq!(motion.stack.to[0], Art(None));

        let done = motion.step(&state, end + FADE);
        assert!(done.stack && !done.cover && !done.moving);
        assert_eq!(motion.stack.amount(end + FADE), 0.0);
        let rest = motion.step(&state, end + FADE * 2);
        assert!(!rest.stack && !rest.cover && !rest.moving);
    }

    #[test]
    fn quick_skips_finish_the_running_fade_then_show_the_latest() {
        let start = Instant::now();
        let mut state = State::default();
        let mut motion = Motion::new(&state, &lights());
        let (first, second, third) = (picture(), picture(), picture());
        state.cover = Some(first.clone());
        motion.step(&state, start);
        state.cover = Some(second);
        motion.step(&state, start + FADE / 3);
        assert_eq!(motion.cover.to, Art(Some(first.clone())));
        state.cover = Some(third.clone());
        motion.step(&state, start + FADE);
        assert_eq!(motion.cover.from, Art(Some(first)));
        assert_eq!(motion.cover.to, Art(Some(third)));
    }

    #[test]
    fn the_newest_cover_lies_on_top() {
        let covers: Vec<_> = (0..7).map(|_| picture()).collect();
        let stack = stack(&covers);
        assert_eq!(stack[4], Art(Some(covers[0].clone())));
        assert_eq!(stack[0], Art(Some(covers[4].clone())));
    }

    #[test]
    fn pausing_rests_after_the_record_has_stopped() {
        let start = Instant::now();
        let mut state = State {
            spinning: true,
            ..State::default()
        };
        let mut motion = Motion::new(&state, &lights());
        assert!(run(&mut motion, &state, start, 1.0).moving);
        state.spinning = false;
        let paused = after(start, 1.0);
        assert!(run(&mut motion, &state, paused, STOP_SECONDS - 0.05).moving);
        assert!(!run(&mut motion, &state, after(paused, 0.76), 0.1).moving);

        // A long rest must not be mistaken for a long frame.
        let angle = motion.turn.angle();
        state.spinning = true;
        assert!(motion.step(&state, after(paused, 500.0)).moving);
        assert_eq!(motion.turn.angle(), angle);
    }

    #[test]
    fn without_animation_nothing_turns_or_drifts_but_covers_still_fade() {
        let start = Instant::now();
        let mut state = State {
            spinning: true,
            animate: false,
            ..State::default()
        };
        let mut motion = Motion::new(&state, &lights());
        let changes = run(&mut motion, &state, start, 30.0);
        assert!(!changes.moving && !changes.light);
        assert_eq!(motion.turn.angle(), 0.0);
        assert_eq!(motion.weights(), [1.0; 5]);
        state.cover = Some(picture());
        assert!(motion.step(&state, after(start, 31.0)).moving);
    }

    #[test]
    fn light_drifts_slightly_smoothly_and_at_most_twelve_times_a_second() {
        let start = Instant::now();
        let state = State {
            spinning: true,
            ..State::default()
        };
        let mut motion = Motion::new(&state, &lights());
        motion.step(&state, start);
        let mut redraws = 0;
        for frame in 1..=60 * 60 {
            let before = motion.weights().to_vec();
            let changes = motion.step(&state, after(start, f64::from(frame) / 60.0));
            redraws += u32::from(changes.light);
            for (old, new) in before.iter().zip(motion.weights()) {
                assert!((new - 1.0).abs() < 0.08);
                assert!((new - old).abs() < 0.004, "light jumped");
                assert!(changes.light || old == new);
            }
        }
        assert!((60..=12 * 60).contains(&redraws), "{redraws} in a minute");

        let frozen = State {
            drift_light: false,
            ..state
        };
        let first = motion.step(&frozen, after(start, 60.1));
        assert!(first.moving);
        assert!(!run(&mut motion, &frozen, after(start, 60.2), 5.0).light);
    }
}
