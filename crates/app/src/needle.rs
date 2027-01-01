//! Where in the song the needle is while the record is turned by hand, and just after that. No
//! threads or players here.

use std::borrow::Cow;
use std::time::{Duration, Instant};

use runout_players::{PlayState, Snapshot, Track};

/// How many seconds of the song pass in one turn. On a real record it would be less than two, which
/// would make it hard work to get anywhere.
const SECONDS_A_TURN: f64 = 15.0;
/// The needle stays this far from the end, where a player would go on to the next song.
const END: Duration = Duration::from_secs(1);
/// A shorter way than this leaves the music alone.
const LEAST: Duration = Duration::from_millis(300);
/// After a jump a player may still tell the old place for a moment. For so long that is not
/// believed.
const PATIENCE: Duration = Duration::from_secs(3);
/// A player that is so close to where it should be has got there.
const CLOSE: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub struct Needle {
    hand: Option<Hand>,
    jump: Option<Jump>,
}

/// It holds the record.
struct Hand {
    turned: f64,
    /// `None` if there is nothing to move through. The record can be turned all the same.
    song: Option<Song>,
}

struct Song {
    track: Track,
    /// Where the needle was when the hand took hold.
    from: Duration,
}

struct Jump {
    track: Track,
    /// Where the music was.
    from: Duration,
    to: Duration,
    at: Instant,
}

impl Needle {
    /// The hand turns the record by this many turns, clockwise, and takes hold of it first if it has
    /// not yet. `current` is what the player says.
    pub fn turn(&mut self, by: f64, current: Option<&Snapshot>, now: Instant) {
        if self.hand.is_none() {
            let song = current.and_then(|current| {
                let track = current.track.clone()?;
                let is_there = current.state != PlayState::Stopped && !track.duration.is_zero();
                let from = self.correct(current, now).position_at(now);
                is_there.then_some(Song { track, from })
            });
            self.hand = Some(Hand { turned: 0.0, song });
        }
        if let Some(hand) = &mut self.hand {
            hand.turned += by;
            if let Some(song) = &hand.song {
                // It stops at both ends, and turns back from there at once.
                let end = song.track.duration.saturating_sub(END);
                let back = song.from.as_secs_f64() / SECONDS_A_TURN;
                let on = end.saturating_sub(song.from).as_secs_f64() / SECONDS_A_TURN;
                hand.turned = hand.turned.clamp(-back, on);
            }
        }
    }

    /// Where the player should go, if anywhere.
    pub fn let_go(&mut self, current: Option<&Snapshot>, now: Instant) -> Option<Duration> {
        let hand = self.hand.take()?;
        let to = hand.position()?;
        let track = hand.song?.track;
        // The music has gone on while the record was held.
        let from = self.correct(current?, now).position_at(now);
        if to.abs_diff(from) < LEAST {
            return None;
        }
        let at = now;
        self.jump = Some(Jump {
            track,
            from,
            to,
            at,
        });
        Some(to)
    }

    /// Takes in what the player says now.
    pub fn read(&mut self, current: Option<&Snapshot>, now: Instant) {
        let is_playing = |track: &Track| current.is_some_and(|current| plays(current, track));
        if let Some(hand) = &mut self.hand {
            // There is no way back into a song that has ended meanwhile.
            hand.song.take_if(|song| !is_playing(&song.track));
        }
        self.jump.take_if(|jump| {
            let has_arrived = current.is_some_and(|current| {
                let off = |place| {
                    let there = jump.correct(current, place).position_at(now);
                    current.position_at(now).abs_diff(there)
                };
                // After a short jump the old place is close too.
                off(jump.to) <= CLOSE && off(jump.to) < off(jump.from)
            });
            has_arrived || !is_playing(&jump.track)
        });
    }

    /// What the player says, but with the place where the needle is.
    pub fn correct<'a>(&self, current: &'a Snapshot, now: Instant) -> Cow<'a, Snapshot> {
        if let Some(position) = self.hand.as_ref().and_then(Hand::position) {
            return Cow::Owned(Snapshot {
                state: PlayState::Paused,
                position,
                read_at: now,
                ..current.clone()
            });
        }
        let jump = self.jump.as_ref();
        let counts = |jump: &&Jump| now < jump.at + PATIENCE && plays(current, &jump.track);
        match jump.filter(counts) {
            Some(jump) => Cow::Owned(jump.correct(current, jump.to)),
            None => Cow::Borrowed(current),
        }
    }

    /// When `correct` stops changing anything by itself.
    pub fn next_change(&self, now: Instant) -> Option<Instant> {
        let end = self.jump.as_ref().map(|jump| jump.at + PATIENCE);
        end.filter(|end| now < *end)
    }

    /// How far the hand has turned the record, in turns, while it holds it.
    pub fn turned(&self) -> Option<f64> {
        self.hand.as_ref().map(|hand| hand.turned)
    }

    /// Where letting go would lead, such as `1:05 / 3:20`.
    pub fn note(&self) -> Option<String> {
        let hand = self.hand.as_ref()?;
        let duration = hand.song.as_ref()?.track.duration;
        Some(format!("{} / {}", clock(hand.position()?), clock(duration)))
    }
}

impl Hand {
    fn position(&self) -> Option<Duration> {
        let from = self.song.as_ref()?.from.as_secs_f64();
        let position = from + self.turned * SECONDS_A_TURN;
        Some(Duration::try_from_secs_f64(position).unwrap_or_default())
    }
}

impl Jump {
    /// What the player would say if it had been at `place` when this happened.
    fn correct(&self, current: &Snapshot, place: Duration) -> Snapshot {
        Snapshot {
            position: place,
            read_at: self.at,
            ..current.clone()
        }
    }
}

fn plays(current: &Snapshot, track: &Track) -> bool {
    let playing = current.track.as_ref();
    playing.is_some_and(|playing| playing.is_same(track))
}

fn clock(time: Duration) -> String {
    let (minutes, seconds) = (time.as_secs() / 60, time.as_secs() % 60);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes}:{seconds:02}"),
        (hours, minutes) => format!("{hours}:{minutes:02}:{seconds:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PlayState::{Paused, Playing};

    fn s(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    fn song(title: &str, state: PlayState, position: u64, read_at: Instant) -> Snapshot {
        Snapshot {
            state,
            track: Some(Track {
                title: title.into(),
                duration: s(200),
                ..Track::default()
            }),
            position: s(position),
            ..Snapshot::stopped(read_at)
        }
    }

    #[test]
    fn a_turn_is_fifteen_seconds_either_way() {
        let start = Instant::now();
        let playing = song("One", Playing, 60, start);
        let mut needle = Needle::default();
        assert_eq!((needle.turned(), needle.note()), (None, None));
        // Taken hold of five seconds later.
        needle.turn(0.5, Some(&playing), start + s(5));
        needle.turn(0.5, Some(&playing), start + s(6));
        assert_eq!(needle.turned(), Some(1.0));
        assert_eq!(needle.note().as_deref(), Some("1:20 / 3:20"));
        // The song stands still meanwhile, like the record.
        let held = needle.correct(&playing, start + s(7));
        assert_eq!(held.position_at(start + s(50)), s(80));
        needle.turn(-3.0, Some(&playing), start + s(7));
        assert_eq!(needle.let_go(Some(&playing), start + s(8)), Some(s(35)));
        assert_eq!((needle.turned(), needle.note()), (None, None));
        assert_eq!(needle.let_go(Some(&playing), start + s(8)), None);
    }

    #[test]
    fn the_needle_stays_on_the_record() {
        let now = Instant::now();
        let paused = song("One", Paused, 30, now);
        let mut needle = Needle::default();
        needle.turn(-50.0, Some(&paused), now);
        assert_eq!(needle.turned(), Some(-2.0));
        // It does not have to be turned back first by as much as it went too far.
        needle.turn(1.0, Some(&paused), now);
        assert_eq!(needle.note().as_deref(), Some("0:15 / 3:20"));
        needle.turn(999.0, Some(&paused), now);
        assert_eq!(needle.let_go(Some(&paused), now), Some(s(199)));

        // From the last second there is no way on, but one back.
        let ending = song("Two", Paused, 200, now);
        needle.turn(1.0, Some(&ending), now);
        assert_eq!(needle.turned(), Some(0.0));
        needle.turn(-1.0, Some(&ending), now);
        assert_eq!(needle.let_go(Some(&ending), now), Some(s(185)));
    }

    #[test]
    fn the_next_turn_starts_where_the_last_one_ended() {
        let start = Instant::now();
        let old = song("One", Playing, 60, start);
        let mut needle = Needle::default();
        needle.turn(2.0, Some(&old), start);
        assert_eq!(needle.let_go(Some(&old), start), Some(s(90)));
        // The player has not moved yet, but says so again.
        let late = song("One", Playing, 61, start + s(1));
        needle.read(Some(&late), start + s(1));
        let corrected = needle.correct(&late, start + s(1));
        assert_eq!(corrected.position_at(start + s(1)), s(91));
        needle.turn(1.0, Some(&late), start + s(1));
        assert_eq!(needle.let_go(Some(&late), start + s(1)), Some(s(106)));

        // Now it is there, and is believed again.
        assert_eq!(needle.next_change(start + s(1)), Some(start + s(4)));
        let there = song("One", Playing, 107, start + s(2));
        needle.read(Some(&there), start + s(2));
        assert_eq!(needle.next_change(start + s(2)), None);
        let same = needle.correct(&there, start + s(2));
        assert!(matches!(same, Cow::Borrowed(_)));
    }

    #[test]
    fn a_player_that_does_not_jump_is_believed_in_the_end() {
        let start = Instant::now();
        let stubborn = song("One", Playing, 60, start);
        let mut needle = Needle::default();
        needle.turn(2.0, Some(&stubborn), start);
        needle.let_go(Some(&stubborn), start);
        needle.read(Some(&stubborn), start + s(1));
        let end = needle.next_change(start + s(1)).expect("it waits");
        let position = needle.correct(&stubborn, end).position_at(end);
        assert_eq!(position, s(63));
        assert_eq!(needle.next_change(end), None);
    }

    #[test]
    fn a_song_that_has_ended_cannot_be_moved_through() {
        let now = Instant::now();
        let (one, two) = (song("One", Playing, 190, now), song("Two", Playing, 0, now));
        let mut needle = Needle::default();
        needle.turn(-1.0, Some(&one), now);
        needle.read(Some(&one), now);
        assert!(needle.note().is_some());
        needle.read(Some(&two), now);
        assert_eq!(needle.note(), None);
        needle.turn(-1.0, Some(&two), now);
        assert_eq!(needle.turned(), Some(-2.0), "the hand still holds it");
        assert!(matches!(needle.correct(&two, now), Cow::Borrowed(_)));
        assert_eq!(needle.let_go(Some(&two), now), None);

        // A jump in the old song says nothing about the next one either.
        needle.turn(-1.0, Some(&one), now);
        assert!(needle.let_go(Some(&one), now).is_some());
        needle.read(Some(&two), now);
        assert!(matches!(needle.correct(&two, now), Cow::Borrowed(_)));
    }

    #[test]
    fn without_a_song_the_record_turns_all_the_same() {
        let now = Instant::now();
        let mut unknown = song("One", Playing, 0, now);
        unknown.track.as_mut().expect("a track").duration = Duration::ZERO;
        for current in [None, Some(&unknown), Some(&Snapshot::stopped(now))] {
            let mut needle = Needle::default();
            needle.turn(0.25, current, now);
            assert_eq!((needle.turned(), needle.note()), (Some(0.25), None));
            assert_eq!(needle.let_go(current, now), None);
        }
    }

    #[test]
    fn the_music_goes_back_to_where_the_record_was_held() {
        let start = Instant::now();
        let playing = song("One", Playing, 60, start);
        let mut needle = Needle::default();
        needle.turn(-1.0, Some(&playing), start);
        needle.turn(1.0, Some(&playing), start + s(10));
        assert_eq!(needle.note().as_deref(), Some("1:00 / 3:20"));
        let to = needle.let_go(Some(&playing), start + s(20));
        assert_eq!(to, Some(s(60)));
    }

    #[test]
    fn short_jumps_add_up() {
        let now = Instant::now();
        let paused = song("One", Paused, 60, now);
        let mut needle = Needle::default();
        for to in [61_200, 62_400] {
            needle.turn(0.08, Some(&paused), now);
            let got = needle.let_go(Some(&paused), now).expect("a jump");
            assert!(got.abs_diff(Duration::from_millis(to)) < Duration::from_millis(1));
            // The player says once more where it was.
            needle.read(Some(&paused), now);
        }
        let mut there = song("One", Paused, 62, now);
        there.position = Duration::from_millis(62_400);
        needle.read(Some(&there), now);
        assert_eq!(needle.next_change(now), None);
    }

    #[test]
    fn a_slip_of_the_hand_is_no_jump() {
        let now = Instant::now();
        let playing = song("One", Playing, 60, now);
        let mut needle = Needle::default();
        needle.turn(0.01, Some(&playing), now);
        assert_eq!(needle.let_go(Some(&playing), now), None);
        assert_eq!(needle.next_change(now), None);
    }

    #[test]
    fn times_are_written_as_players_do() {
        let times = [0, 9, 65, 600, 3599, 3600, 7384].map(|time| clock(s(time)));
        let wanted = [
            "0:00", "0:09", "1:05", "10:00", "59:59", "1:00:00", "2:03:04",
        ];
        assert_eq!(times, wanted);
    }
}
