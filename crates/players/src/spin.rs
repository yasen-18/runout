//! Whether the record should be turning, which is calmer than the player's own state.

use std::time::{Duration, Instant};

use crate::track::PlayState;

/// Spotifast reports a pause of about 0.37 s on every seek and skip. Following it would make the
/// record stutter, so a pause has to outlast this before the record stops.
pub const PAUSE_GRACE: Duration = Duration::from_millis(600);

#[derive(Clone, Copy, Debug, Default)]
pub struct Spin {
    playing: bool,
    stops_at: Option<Instant>,
}

impl Spin {
    /// Takes in the player's state. Safe to repeat: a pause is timed from when it was first seen.
    pub fn update(&mut self, state: PlayState, now: Instant) {
        let playing = state == PlayState::Playing;
        if playing {
            self.stops_at = None;
        } else if self.playing {
            self.stops_at = Some(now + PAUSE_GRACE);
        }
        self.playing = playing;
    }

    pub fn is_spinning(&self, now: Instant) -> bool {
        self.playing || self.stops_at.is_some_and(|stop| now < stop)
    }

    /// When to look again without waiting for an event, if a pause is still being waited out.
    pub fn next_change(&self, now: Instant) -> Option<Instant> {
        self.stops_at.filter(|stop| now < *stop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PlayState::{Paused, Playing, Stopped};

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn a_record_starts_still_and_spins_at_once() {
        let now = Instant::now();
        let mut spin = Spin::default();
        spin.update(Paused, now);
        assert!(!spin.is_spinning(now));
        spin.update(Playing, now);
        assert!(spin.is_spinning(now));
        assert_eq!(spin.next_change(now), None);
    }

    /// Blips recorded from Spotifast 0.19.0 on a seek and on a skip.
    #[test]
    fn recorded_seek_and_skip_blips_do_not_stop_it() {
        for blip in [370, 376] {
            let start = Instant::now();
            let mut spin = Spin::default();
            spin.update(Playing, start);
            spin.update(Paused, start + ms(1000));
            for at in (0..=blip).step_by(10) {
                assert!(spin.is_spinning(start + ms(1000 + at)));
            }
            spin.update(Playing, start + ms(1000 + blip));
            assert!(spin.is_spinning(start + ms(10_000)));
        }
    }

    #[test]
    fn a_real_pause_stops_it_after_the_grace_period() {
        for idle in [Paused, Stopped] {
            let start = Instant::now();
            let mut spin = Spin::default();
            spin.update(Playing, start);
            spin.update(idle, start);
            let stop = start + PAUSE_GRACE;
            assert_eq!(spin.next_change(start), Some(stop));
            assert!(spin.is_spinning(stop - ms(1)));
            assert!(!spin.is_spinning(stop));
            assert_eq!(spin.next_change(stop), None);
        }
    }

    #[test]
    fn repeated_pause_readings_do_not_extend_the_wait() {
        let start = Instant::now();
        let mut spin = Spin::default();
        spin.update(Playing, start);
        spin.update(Paused, start);
        spin.update(Paused, start + ms(500));
        spin.update(Stopped, start + ms(590));
        assert!(!spin.is_spinning(start + PAUSE_GRACE));
    }
}
