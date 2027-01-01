//! Whether the record should be turning, which is calmer than the player's own state.

use std::time::{Duration, Instant};

use crate::track::PlayState;

/// Spotifast reports a pause of about 0.37 s on every seek and skip. Following it would make the
/// record stutter, so a pause has to outlast this before the record stops.
pub const PAUSE_GRACE: Duration = Duration::from_millis(600);

/// The pause while the next track loads is longer, 0.74 to 0.85 s in practice, and depends on the
/// network.
pub const CHANGE_GRACE: Duration = Duration::from_millis(1500);

/// That pause began up to 1.4 s after the new track was there, or just before it.
pub const CHANGE_WINDOW: Duration = Duration::from_millis(3000);

#[derive(Clone, Copy, Debug, Default)]
pub struct Spin {
    playing: bool,
    stops_at: Option<Instant>,
    /// Until when a pause counts as loading the track that just started.
    changing_until: Option<Instant>,
}

impl Spin {
    /// Takes in the player's state. Safe to repeat: a pause is timed from when it was first seen.
    pub fn update(&mut self, state: PlayState, now: Instant) {
        let playing = state == PlayState::Playing;
        if playing {
            self.stops_at = None;
        } else if self.playing {
            let changing = self.changing_until.is_some_and(|until| now < until);
            self.stops_at = Some(now + if changing { CHANGE_GRACE } else { PAUSE_GRACE });
        }
        self.playing = playing;
    }

    /// Another track is there. Call it once per change. A record at rest stays at rest.
    pub fn track_changed(&mut self, now: Instant) {
        self.changing_until = Some(now + CHANGE_WINDOW);
        if let Some(stop) = self.stops_at.filter(|stop| now < *stop) {
            self.stops_at = Some(stop.max(now + CHANGE_GRACE));
        }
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

    /// When the pause began, when the track changed and when it played on, in ms. From the log of a
    /// real evening with Spotifast.
    #[test]
    fn real_track_changes_do_not_stop_it() {
        for (pause, change, play) in [(1000, 1004, 1744), (1000, 1369, 1848), (2434, 1000, 3178)] {
            let start = Instant::now();
            let mut spin = Spin::default();
            spin.update(Playing, start);
            for at in 0..5000 {
                let now = start + ms(at);
                if at == pause {
                    spin.update(Paused, now);
                }
                if at == change {
                    spin.track_changed(now);
                }
                if at == play {
                    spin.update(Playing, now);
                }
                assert!(spin.is_spinning(now), "stopped at {at} ms");
            }
        }
    }

    #[test]
    fn a_pause_long_after_a_change_is_as_quick_as_ever() {
        let start = Instant::now();
        let mut spin = Spin::default();
        spin.update(Playing, start);
        spin.track_changed(start);
        spin.update(Paused, start + ms(5000));
        assert!(!spin.is_spinning(start + ms(5000) + PAUSE_GRACE));
    }

    #[test]
    fn a_change_while_paused_does_not_start_it() {
        let start = Instant::now();
        let mut spin = Spin::default();
        spin.update(Playing, start);
        spin.update(Paused, start);
        let later = start + ms(3000);
        spin.track_changed(later);
        assert!(!spin.is_spinning(later));
        assert_eq!(spin.next_change(later), None);
    }

    #[test]
    fn it_stops_when_the_next_track_never_plays() {
        let start = Instant::now();
        let mut spin = Spin::default();
        spin.update(Playing, start);
        spin.update(Paused, start);
        spin.track_changed(start + ms(10));
        let stop = start + ms(10) + CHANGE_GRACE;
        assert_eq!(spin.next_change(start + ms(20)), Some(stop));
        assert!(!spin.is_spinning(stop));
    }
}
