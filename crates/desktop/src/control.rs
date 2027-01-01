//! Tells render threads when to draw, sleep and stop.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::scene::Next;

/// Lets other threads pause or stop a render thread. Safe to call from a window procedure:
/// the lock is only ever held for a few instructions.
#[derive(Default)]
pub struct Control {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    stop: bool,
    window_lost: bool,
    hold: bool,
    woken: bool,
    lose_device: bool,
    frames: u64,
    first_frame: Option<Instant>,
    /// When the window or its renderer was lost without having been told to stop.
    failed: Option<Instant>,
}

impl Control {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.lock());
        self.changed.notify_all();
    }

    pub fn stop(&self) {
        self.update(|state| state.stop = true);
    }

    /// The window is gone, so nothing may be presented to it any more.
    /// Returns true if that was not expected.
    pub fn mark_window_lost(&self) -> bool {
        let mut unexpected = false;
        self.update(|state| {
            unexpected = !state.stop;
            if unexpected {
                state.failed.get_or_insert_with(Instant::now);
            }
            state.window_lost = true;
            state.stop = true;
        });
        unexpected
    }

    /// The render thread has ended. Returns true if nobody told it to.
    pub fn mark_ended(&self) -> bool {
        let mut state = self.lock();
        if !state.stop {
            state.failed.get_or_insert_with(Instant::now);
        }
        !state.stop
    }

    pub fn hold(&self, hold: bool) {
        self.update(|state| state.hold = hold);
    }

    /// Whether nothing of the desktop can be seen on this monitor.
    pub fn is_held(&self) -> bool {
        self.lock().hold
    }

    /// Draws a frame soon, whatever the scene asked for. Waits for the desktop to be visible.
    pub fn wake(&self) {
        self.update(|state| state.woken = true);
    }

    /// Test hook: destroy the GPU device to exercise recovery.
    pub fn lose_device(&self) {
        self.update(|state| {
            state.lose_device = true;
            state.woken = true;
        });
    }

    pub(crate) fn take_lose_device(&self) -> bool {
        std::mem::take(&mut self.lock().lose_device)
    }

    pub fn is_stopped(&self) -> bool {
        self.lock().stop
    }

    pub fn window_lost(&self) -> bool {
        self.lock().window_lost
    }

    pub fn frames(&self) -> u64 {
        self.lock().frames
    }

    pub(crate) fn count_frame(&self, now: Instant) {
        let mut state = self.lock();
        state.frames += 1;
        state.first_frame.get_or_insert(now);
    }

    /// If this renderer failed: how long it had been working, from its first frame on.
    pub fn failed_after(&self) -> Option<Duration> {
        let state = self.lock();
        let failed = state.failed?;
        Some(state.first_frame.map_or(Duration::ZERO, |first| {
            failed.saturating_duration_since(first)
        }))
    }

    /// Blocks until a frame is due. Returns false when the thread should end.
    pub(crate) fn wait_until_due(&self, next: Next) -> bool {
        let mut state = self.lock();
        let mut held = false;
        loop {
            if state.stop {
                return false;
            }
            let left = match next {
                // The picture may be out of date after a pause, so that always means a frame.
                _ if state.hold || held || state.woken => None,
                Next::Vsync => Some(Duration::ZERO),
                Next::At(due) => Some(due.saturating_duration_since(Instant::now())),
                Next::WhenWoken => None,
            };
            let due = !state.hold && (held || state.woken || left == Some(Duration::ZERO));
            if due {
                state.woken = false;
                return true;
            }
            held |= state.hold;
            state = match left {
                Some(left) => {
                    self.changed
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    /// Sleeps, but wakes at once when told to stop.
    pub(crate) fn pause(&self, time: Duration) {
        let state = self.lock();
        let _ = self
            .changed
            .wait_timeout_while(state, time, |state| !state.stop);
    }
}

/// Makes sleeping renderers draw. Cheap to clone, usable from any thread, and valid across
/// rebuilds. Without a renderer it does nothing: a new one always starts with a frame.
#[derive(Clone, Default)]
pub struct Waker {
    controls: Arc<Mutex<Vec<Arc<Control>>>>,
}

impl Waker {
    pub fn wake(&self) {
        for control in self.lock().iter() {
            control.wake();
        }
    }

    pub(crate) fn set(&self, controls: Vec<Arc<Control>>) {
        *self.lock() = controls;
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Arc<Control>>> {
        self.controls.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOON: Duration = Duration::from_millis(50);

    /// Waits on another thread, runs `then`, and returns the answer and how long it took.
    fn waiting(control: &Control, next: Next, then: impl FnOnce()) -> (bool, Duration) {
        std::thread::scope(|scope| {
            let start = Instant::now();
            let waiter = scope.spawn(|| control.wait_until_due(next));
            std::thread::sleep(SOON);
            then();
            (waiter.join().expect("waiting thread"), start.elapsed())
        })
    }

    #[test]
    fn stopping_releases_a_held_renderer() {
        let control = Control::default();
        control.hold(true);
        assert!(!waiting(&control, Next::Vsync, || control.stop()).0);
    }

    #[test]
    fn each_next_waits_as_it_says() {
        let control = Control::default();
        let start = Instant::now();
        assert!(control.wait_until_due(Next::Vsync));
        assert!(start.elapsed() < SOON);
        assert!(control.wait_until_due(Next::At(start + SOON)));
        assert!(start.elapsed() >= SOON);

        // Only the wake lets this one through, and one wake is one frame.
        let (drew, took) = waiting(&control, Next::WhenWoken, || control.wake());
        assert!(drew && took >= SOON);
        assert!(!waiting(&control, Next::WhenWoken, || control.stop()).0);
    }

    #[test]
    fn a_covered_desktop_is_not_drawn_even_when_woken() {
        let control = Control::default();
        control.hold(true);
        let (drew, took) = waiting(&control, Next::WhenWoken, || {
            control.wake();
            std::thread::sleep(SOON);
            control.hold(false);
        });
        assert!(drew && took >= SOON * 2);
    }

    #[test]
    fn uncovering_draws_without_a_wake() {
        let control = Control::default();
        control.hold(true);
        assert!(waiting(&control, Next::WhenWoken, || control.hold(false)).0);
    }

    #[test]
    fn only_unexpected_endings_are_failures() {
        let stopped = Control::default();
        stopped.stop();
        assert!(!stopped.mark_ended() && !stopped.mark_window_lost());
        assert_eq!(stopped.failed_after(), None);

        let failed = Control::default();
        assert!(failed.mark_ended());
        assert_eq!(failed.failed_after(), Some(Duration::ZERO));

        let lost = Control::default();
        lost.count_frame(Instant::now());
        std::thread::sleep(SOON);
        assert!(lost.mark_window_lost());
        // The thread noticing afterwards changes nothing.
        assert!(!lost.mark_ended());
        let worked_for = lost.failed_after().expect("a failure");
        std::thread::sleep(SOON);
        assert!(worked_for >= SOON);
        assert_eq!(lost.failed_after(), Some(worked_for));
    }

    #[test]
    fn a_waker_reaches_the_renderers_of_later_rebuilds() {
        let waker = Waker::default();
        let early = waker.clone();
        early.wake();
        let control = Arc::new(Control::default());
        waker.set(vec![control.clone()]);
        early.wake();
        assert!(control.wait_until_due(Next::WhenWoken));
    }
}
