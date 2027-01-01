//! Everything that changes over time, driven by the clock and never by the number of frames.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::state::{Picture, State, Verse};

/// Measured from the reference video by matching the label between frames: 24.5 to 25.4 in both
/// rooms. This is the only place that sets it.
pub const TURNS_PER_MINUTE: f64 = 25.0;
pub const START_SECONDS: f64 = 0.6;
pub const STOP_SECONDS: f64 = 0.8;
pub const FADE: Duration = Duration::from_millis(330);

/// A longer gap between two frames counts as this much, so a stalled screen does not make the
/// record leap.
const LONGEST_STEP: f64 = 0.25;

/// Light drift is redrawn at most this often.
const LIGHT_INTERVAL: Duration = Duration::from_millis(83);
/// About how long the knob, its shine and the lamp take to get most of the way.
const KNOB_SECONDS: f32 = 0.045;
const SHINE_SECONDS: f32 = 0.08;
const LAMP_SECONDS: f32 = 0.11;

/// Smaller changes of a light than this do not move any pixel by a whole display step.
const VISIBLE_LIGHT_CHANGE: f32 = 0.002;

/// The sun moves from its first direction to the second and back in this time.
const SUN_SECONDS: f64 = 96.0;

pub const RECENT: usize = 5;

pub(crate) fn smooth(x: f64) -> f64 {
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
    /// How far the hand that holds it had turned it when last looked at.
    by_hand: Option<f64>,
}

impl Turn {
    /// Goes where the hand goes, which has made `turned` turns since it took hold. Let go, the record
    /// starts from rest.
    fn hold(&mut self, turned: f64) {
        let more = turned - self.by_hand.replace(turned).unwrap_or(0.0);
        self.angle = (self.angle + more * std::f64::consts::TAU).rem_euclid(std::f64::consts::TAU);
        self.ramp = 0.0;
    }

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

/// Slow, slight changes of the lights. All start at 1, except for the sun's second direction.
pub fn light_weight(name: &str, seconds: f64) -> f32 {
    let wave = |size: f64, period: f64| size * (std::f64::consts::TAU * seconds / period).sin();
    // Two pictures of the same sun, so together they always make one.
    let first_sun = 0.5 + 0.5 * (std::f64::consts::TAU * seconds / SUN_SECONDS).cos();
    let change = match name {
        "sun_a" => first_sun - 1.0,
        "sun_b" => -first_sun,
        "sky" => wave(0.03, 59.0) + wave(0.015, 37.0),
        "bounce" => wave(-0.025, 43.0),
        "key" => wave(0.03, 43.0) + wave(0.015, 27.0),
        "fill" => wave(-0.03, 61.0),
        "rim" => wave(0.04, 37.0),
        "left" => wave(0.045, 41.0) + wave(0.02, 67.0),
        "lamp" => wave(-0.035, 23.0) + wave(0.012, 5.3),
        "right" => wave(-0.04, 47.0) + wave(0.02, 29.0),
        "strip" => wave(0.03, 53.0),
        _ => wave(-0.025, 71.0),
    };
    (1.0 + change) as f32
}

/// What the strength of the lights depends on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lighting {
    /// In seconds.
    pub clock: f64,
    /// 0 is off, 1 is on.
    pub lamp: f32,
}

/// How strong each light of one room is now.
pub struct Drift {
    lights: Vec<String>,
    shown: Vec<f32>,
    lamp: f32,
    shown_at: Option<Instant>,
}

impl Drift {
    pub fn new(lights: &[String], lighting: Lighting) -> Self {
        let mut drift = Self {
            lights: lights.to_vec(),
            shown: Vec::new(),
            lamp: lighting.lamp,
            shown_at: None,
        };
        drift.shown = drift.weights_at(lighting);
        drift
    }

    /// The weights the picture was last drawn with, in the order of the lights.
    pub fn weights(&self) -> &[f32] {
        &self.shown
    }

    /// Weight of the lamp, for its glow.
    pub fn lamp(&self) -> f32 {
        let lamp = self.lights.iter().position(|name| name == "lamp");
        lamp.map_or(1.0, |lamp| self.shown[lamp])
    }

    /// True if the picture has to be drawn with new weights.
    pub fn refresh(&mut self, lighting: Lighting, now: Instant) -> bool {
        // Switching the lamp has to look smooth.
        let switching = lighting.lamp != self.lamp;
        self.lamp = lighting.lamp;
        let too_soon = self
            .shown_at
            .is_some_and(|shown| now.saturating_duration_since(shown) < LIGHT_INTERVAL);
        if too_soon && !switching {
            return false;
        }
        let weights = self.weights_at(lighting);
        let visible = weights
            .iter()
            .zip(&self.shown)
            .any(|(new, shown)| (new - shown).abs() >= VISIBLE_LIGHT_CHANGE);
        if visible || switching {
            self.shown = weights;
            self.shown_at = Some(now);
        }
        visible || switching
    }

    fn weights_at(&self, lighting: Lighting) -> Vec<f32> {
        let weight = |name: &String| {
            let share = if name == "lamp" { lighting.lamp } else { 1.0 };
            light_weight(name, lighting.clock) * share
        };
        self.lights.iter().map(weight).collect()
    }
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

    /// Without a fade, and ending one that is running.
    fn jump(&mut self, wish: &T) {
        self.changed |= self.start.is_some() || *wish != self.to;
        self.start = None;
        self.from = wish.clone();
        self.to = wish.clone();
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

/// A number that runs after its goal, quickly at first. The goal may move at any time.
#[derive(Clone, Copy, Debug)]
struct Glide {
    shown: f32,
    goal: f32,
}

impl Glide {
    /// Closer than this, nobody sees the rest.
    const CLOSE: f32 = 0.002;

    fn new(goal: f32) -> Self {
        Self { shown: goal, goal }
    }

    /// True if it looks different now.
    fn follow(&mut self, goal: f32, elapsed: f64, seconds: f32) -> bool {
        let before = self.shown;
        self.goal = goal;
        self.shown += (goal - self.shown) * (1.0 - (-elapsed as f32 / seconds).exp());
        if (goal - self.shown).abs() < Self::CLOSE {
            self.shown = goal;
        }
        self.shown != before
    }

    fn is_moving(&self) -> bool {
        self.shown != self.goal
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

/// The covers that lie in the stack, newest first.
pub fn stack(recent: &[Arc<Picture>]) -> Vec<Art> {
    let covers = recent.iter().take(RECENT);
    covers.map(|cover| Art(Some(cover.clone()))).collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Words {
    pub title: String,
    pub artist: String,
}

/// What has to be drawn again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Changes {
    pub cover: bool,
    pub stack: bool,
    pub words: bool,
    pub knob: bool,
    /// Something still moves, so the next frame is needed too.
    pub moving: bool,
    /// The stack should change, but not before its pictures are there.
    pub waiting: bool,
}

pub struct Motion {
    pub turn: Turn,
    pub cover: Fade<Art>,
    pub stack: Fade<Vec<Art>>,
    pub words: Fade<Words>,
    pub lyrics: Fade<Option<Arc<Verse>>>,
    knob: Glide,
    shine: Glide,
    lamp: Glide,
    /// Runs only while the light drifts, so freezing it never makes it jump.
    light_clock: f64,
    /// Time of the last frame. `None` after a rest, which may have lasted any time.
    last: Option<Instant>,
}

impl Motion {
    /// Starts with everything in place: no fades, record at rest.
    pub fn new(state: &State) -> Self {
        Self {
            turn: Turn::default(),
            cover: Fade::new(Art(state.cover.clone())),
            stack: Fade::new(stack(&state.recent)),
            words: Fade::new(words(state)),
            lyrics: Fade::new(state.lyrics.clone()),
            knob: Glide::new(state.volume),
            shine: Glide::new(share(state.knob_lit)),
            lamp: Glide::new(share(state.lamp_on)),
            light_clock: 0.0,
            last: None,
        }
    }

    pub fn lighting(&self) -> Lighting {
        Lighting {
            clock: self.light_clock,
            lamp: self.lamp.shown,
        }
    }

    /// How far the volume knob is turned up, and how much it is lit up.
    pub fn knob(&self) -> (f32, f32) {
        (self.knob.shown, self.shine.shown)
    }

    /// `has_stack` says whether the pictures for so many records in the stack are there.
    pub fn step(
        &mut self,
        state: &State,
        now: Instant,
        has_stack: impl Fn(usize) -> bool,
    ) -> Changes {
        let elapsed = self.last.map_or(0.0, |last| {
            now.saturating_duration_since(last)
                .as_secs_f64()
                .min(LONGEST_STEP)
        });
        let spinning = state.spinning && state.animate;
        match state.turned {
            Some(turned) => self.turn.hold(turned),
            None => {
                self.turn.by_hand = None;
                self.turn.advance(elapsed, spinning);
            }
        }

        self.words.settle(now);
        if state.note.is_some() {
            self.words.jump(&words(state));
        } else {
            self.words.follow(&words(state), now);
        }
        self.lyrics.settle(now);
        self.lyrics.follow(&state.lyrics, now);
        self.cover.settle(now);
        self.cover.follow(&Art(state.cover.clone()), now);
        self.stack.settle(now);
        // The cover that just played reaches the stack only once it has left the stand.
        let wish = stack(&state.recent);
        if !self.cover.is_running() && has_stack(wish.len()) {
            self.stack.follow(&wish, now);
        }

        // Tied to the record's speed so that light and record come to rest together.
        if state.animate && state.drift_light {
            self.light_clock += elapsed * self.turn.speed();
        }

        let instantly = |seconds| if state.animate { seconds } else { 1e-6 };
        // The first frame after a rest has no time of its own, and without animation there is no next.
        let passed = if state.animate { elapsed } else { 1.0 };
        let turned = self
            .knob
            .follow(state.volume, passed, instantly(KNOB_SECONDS));
        let lit = share(state.knob_lit);
        let lit = self.shine.follow(lit, passed, instantly(SHINE_SECONDS));
        self.lamp
            .follow(share(state.lamp_on), passed, instantly(LAMP_SECONDS));

        let moving = spinning
            || self.turn.speed() > 0.0
            || self.cover.is_running()
            || self.stack.is_running()
            || self.words.is_running()
            || self.lyrics.is_running()
            || [self.knob, self.shine, self.lamp]
                .iter()
                .any(Glide::is_moving);
        self.last = moving.then_some(now);
        Changes {
            cover: self.cover.take_changed(),
            stack: self.stack.take_changed(),
            words: self.words.take_changed(),
            knob: turned || lit,
            moving,
            waiting: self.stack.to != wish,
        }
    }
}

fn share(on: bool) -> f32 {
    if on { 1.0 } else { 0.0 }
}

fn words(state: &State) -> Words {
    if !state.show_text {
        return Words::default();
    }
    Words {
        title: state.title.clone(),
        artist: state.note.as_ref().unwrap_or(&state.artist).clone(),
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
        let mut changes = motion.step(state, from, |_| true);
        for frame in 1..=(seconds * 60.0).round() as u32 {
            changes = motion.step(state, after(from, f64::from(frame) / 60.0), |_| true);
        }
        changes
    }

    #[test]
    fn full_speed_is_the_constant_at_any_frame_rate() {
        for steps in [10, 37, 1000] {
            let mut turn = Turn {
                ramp: 1.0,
                ..Turn::default()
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
        let mut changing = Motion::new(&state);
        let mut steady = Motion::new(&state);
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
        let mut motion = Motion::new(&state);
        assert!(!motion.step(&state, start, |_| true).moving);

        state.cover = Some(new.clone());
        state.recent = vec![old.clone()];
        assert!(motion.step(&state, start, |_| true).moving);
        assert_eq!(motion.cover.amount(start), 0.0);
        assert!((motion.cover.amount(start + FADE / 2) - 0.5).abs() < 1e-3);

        let half = motion.step(&state, start + FADE / 2, |_| true);
        assert!(half.cover && !half.stack && half.moving);

        let end = start + FADE;
        let handover = motion.step(&state, end, |_| true);
        assert!(handover.cover && handover.stack && handover.moving);
        assert_eq!(motion.cover.from, Art(Some(new)));
        assert_eq!(motion.stack.to, [Art(Some(old))]);

        let done = motion.step(&state, end + FADE, |_| true);
        assert!(done.stack && !done.cover && !done.moving);
        assert_eq!(motion.stack.amount(end + FADE), 0.0);
        let rest = motion.step(&state, end + FADE * 2, |_| true);
        assert!(!rest.stack && !rest.cover && !rest.moving);
    }

    #[test]
    fn quick_skips_finish_the_running_fade_then_show_the_latest() {
        let start = Instant::now();
        let mut state = State::default();
        let mut motion = Motion::new(&state);
        let (first, second, third) = (picture(), picture(), picture());
        state.cover = Some(first.clone());
        motion.step(&state, start, |_| true);
        state.cover = Some(second);
        motion.step(&state, start + FADE / 3, |_| true);
        assert_eq!(motion.cover.to, Art(Some(first.clone())));
        state.cover = Some(third.clone());
        motion.step(&state, start + FADE, |_| true);
        assert_eq!(motion.cover.from, Art(Some(first)));
        assert_eq!(motion.cover.to, Art(Some(third)));
    }

    #[test]
    fn the_stack_waits_for_its_pictures_and_holds_five_at_most() {
        let start = Instant::now();
        let mut state = State::default();
        let mut motion = Motion::new(&state);
        state.recent = (0..7).map(|_| picture()).collect();
        let waiting = motion.step(&state, start, |count| count != RECENT);
        assert!(waiting.waiting && !waiting.moving && motion.stack.to.is_empty());
        let going = motion.step(&state, start + FADE, |_| true);
        assert!(!going.waiting && going.moving);
        assert_eq!(motion.stack.to, stack(&state.recent[..RECENT]));
        // Another wish has to wait for the end of the fade.
        state.recent.truncate(2);
        assert!(
            motion
                .step(&state, start + FADE * 2 - FADE / 3, |_| true)
                .waiting
        );
    }

    #[test]
    fn pausing_rests_after_the_record_has_stopped() {
        let start = Instant::now();
        let mut state = State {
            spinning: true,
            ..State::default()
        };
        let mut motion = Motion::new(&state);
        assert!(run(&mut motion, &state, start, 1.0).moving);
        state.spinning = false;
        let paused = after(start, 1.0);
        assert!(run(&mut motion, &state, paused, STOP_SECONDS - 0.05).moving);
        assert!(!run(&mut motion, &state, after(paused, 0.76), 0.1).moving);

        // A long rest must not be mistaken for a long frame.
        let angle = motion.turn.angle();
        state.spinning = true;
        assert!(motion.step(&state, after(paused, 500.0), |_| true).moving);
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
        let mut motion = Motion::new(&state);
        let changes = run(&mut motion, &state, start, 30.0);
        assert!(!changes.moving);
        assert_eq!(motion.turn.angle(), 0.0);
        assert_eq!(motion.lighting().clock, 0.0);
        state.cover = Some(picture());
        assert!(motion.step(&state, after(start, 31.0), |_| true).moving);
    }

    #[test]
    fn light_drifts_slightly_smoothly_and_at_most_twelve_times_a_second() {
        let start = Instant::now();
        let state = State {
            spinning: true,
            ..State::default()
        };
        let mut motion = Motion::new(&state);
        let mut drift = Drift::new(&lights(), motion.lighting());
        assert_eq!(drift.weights(), [1.0; 5]);
        motion.step(&state, start, |_| true);
        let mut redraws = 0;
        for frame in 1..=60 * 60 {
            let now = after(start, f64::from(frame) / 60.0);
            let before = drift.weights().to_vec();
            motion.step(&state, now, |_| true);
            let redraw = drift.refresh(motion.lighting(), now);
            redraws += u32::from(redraw);
            for (old, new) in before.iter().zip(drift.weights()) {
                assert!((new - 1.0).abs() < 0.08);
                assert!((new - old).abs() < 0.004, "light jumped");
                assert!(redraw || old == new);
            }
        }
        assert!((60..=12 * 60).contains(&redraws), "{redraws} in a minute");

        let frozen = State {
            drift_light: false,
            ..state
        };
        assert!(motion.step(&frozen, after(start, 60.1), |_| true).moving);
        let held = motion.lighting().clock;
        run(&mut motion, &frozen, after(start, 60.2), 5.0);
        assert_eq!(motion.lighting().clock, held);
    }

    #[test]
    fn the_sun_wanders_between_its_directions_and_keeps_its_strength() {
        assert_eq!(light_weight("sun_a", 0.0), 1.0);
        assert_eq!(light_weight("sun_b", 0.0), 0.0);
        let mut most = 0.0f32;
        for tenth in 0..2000 {
            let seconds = f64::from(tenth) / 10.0;
            let [a, b] = ["sun_a", "sun_b"].map(|name| light_weight(name, seconds));
            assert!((a + b - 1.0).abs() < 1e-6 && a >= 0.0 && b >= 0.0);
            let next = light_weight("sun_b", seconds + 1.0 / 12.0);
            assert!((next - b).abs() < 0.004, "the sun jumped");
            most = most.max(b);
        }
        assert!(most > 0.999);
    }

    #[test]
    fn the_knob_runs_after_the_volume_and_then_rests() {
        let start = Instant::now();
        let mut state = State {
            volume: 0.2,
            ..State::default()
        };
        let mut motion = Motion::new(&state);
        assert_eq!(motion.knob(), (0.2, 0.0));
        let still = motion.step(&state, start, |_| true);
        assert!(!still.moving && !still.knob);

        state.volume = 0.9;
        assert!(motion.step(&state, start, |_| true).moving);
        let mut last = 0.2;
        for frame in 1..=6 {
            let now = after(start, f64::from(frame) / 60.0);
            assert!(motion.step(&state, now, |_| true).knob);
            assert!(motion.knob().0 > last && motion.knob().0 < 0.9);
            last = motion.knob().0;
        }
        let rest = run(&mut motion, &state, after(start, 0.1), 0.5);
        assert!(!rest.moving && !rest.knob);
        assert_eq!(motion.knob().0, 0.9);

        // Without animation it is there at once.
        state.animate = false;
        state.volume = 0.1;
        let jump = motion.step(&state, after(start, 9.0), |_| true);
        assert!(jump.knob && !jump.moving);
        assert_eq!(motion.knob().0, 0.1);
    }

    #[test]
    fn the_lamp_goes_out_smoothly_and_takes_only_its_own_light() {
        let start = Instant::now();
        let mut state = State::default();
        let mut motion = Motion::new(&state);
        let mut drift = Drift::new(&lights(), motion.lighting());
        motion.step(&state, start, |_| true);
        state.lamp_on = false;
        let mut before = drift.lamp();
        for frame in 0..=60 {
            let now = after(start, f64::from(frame) / 60.0);
            motion.step(&state, now, |_| true);
            drift.refresh(motion.lighting(), now);
            assert!(before - drift.lamp() < 0.2, "the lamp jumped");
            before = drift.lamp();
        }
        assert_eq!(drift.weights(), [1.0, 0.0, 1.0, 1.0, 1.0]);
        assert!(!drift.refresh(motion.lighting(), after(start, 9.0)));
    }

    #[test]
    fn a_held_record_goes_where_the_hand_goes() {
        let start = Instant::now();
        let mut state = State {
            spinning: true,
            ..State::default()
        };
        let mut motion = Motion::new(&state);
        run(&mut motion, &state, start, 1.0);
        let (angle, clock) = (motion.turn.angle(), motion.lighting().clock);
        for (frame, turned) in [0.1, 0.35, 2.0, -0.25, -0.25].into_iter().enumerate() {
            state.turned = Some(turned);
            let now = after(start, 1.1 + frame as f64 / 10.0);
            assert!(motion.step(&state, now, |_| true).moving);
            let off = motion.turn.angle() / std::f64::consts::TAU - turned;
            let off = (off - angle / std::f64::consts::TAU).rem_euclid(1.0);
            assert!(off.min(1.0 - off) < 1e-9, "{turned}: {off}");
        }
        assert_eq!(motion.lighting().clock, clock);

        // Let go, it gets going again from where it is. The next hand starts afresh.
        let there = motion.turn.angle();
        state.turned = None;
        motion.step(&state, after(start, 1.52), |_| true);
        let on = motion.turn.angle() - there;
        assert!(on > 0.0 && on < 0.01, "{on}");
        let there = motion.turn.angle();
        state.turned = Some(0.0);
        motion.step(&state, after(start, 1.54), |_| true);
        assert_eq!(motion.turn.angle(), there);

        // That works with a record at rest too, and without animation.
        (state.spinning, state.animate) = (false, false);
        let mut motion = Motion::new(&state);
        state.turned = Some(0.25);
        assert!(!motion.step(&state, start, |_| true).moving);
        assert!((motion.turn.angle().to_degrees() - 90.0).abs() < 1e-9);
    }

    #[test]
    fn a_note_takes_the_place_of_the_artist_at_once() {
        let start = Instant::now();
        let mut state = State {
            title: "Tea".into(),
            artist: "The Invented".into(),
            ..State::default()
        };
        let mut motion = Motion::new(&state);
        motion.step(&state, start, |_| true);
        for (i, note) in ["1:00", "1:01"].into_iter().enumerate() {
            state.note = Some(note.into());
            let now = after(start, 1.0 + i as f64 / 100.0);
            let changes = motion.step(&state, now, |_| true);
            assert!(changes.words && !changes.moving);
            assert_eq!(motion.words.from, motion.words.to);
            assert_eq!(motion.words.to.title, "Tea");
            assert_eq!(motion.words.to.artist, note);
            assert!(!motion.step(&state, now, |_| true).words);
        }
        state.note = None;
        assert!(motion.step(&state, after(start, 2.0), |_| true).moving);
        assert_eq!(motion.words.from.artist, "1:01");
        assert_eq!(motion.words.to.artist, "The Invented");
        // Also in the middle of a fade.
        state.note = Some("1:02".into());
        let changes = motion.step(&state, after(start, 2.1), |_| true);
        assert!(changes.words && !changes.moving);
        assert_eq!(motion.words.from.artist, "1:02");
    }

    #[test]
    fn hidden_text_fades_out() {
        let start = Instant::now();
        let mut state = State {
            title: "Tea".into(),
            ..State::default()
        };
        let mut motion = Motion::new(&state);
        motion.step(&state, start, |_| true);
        state.show_text = false;
        assert!(motion.step(&state, after(start, 1.0), |_| true).words);
        assert_eq!(motion.words.from.title, "Tea");
        assert_eq!(motion.words.to, Words::default());
    }
}
