//! What is playing and where in the track it is. No Windows calls here.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Players round durations differently between reads, and a media session may refine one late.
const DURATION_DRIFT: Duration = Duration::from_secs(2);

/// A position further than this from the predicted one means the user moved within the track.
const SEEK_THRESHOLD: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayState {
    Playing,
    Paused,
    Stopped,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    pub title: String,
    pub artists: String,
    pub album: String,
    /// Zero when the player does not say.
    pub duration: Duration,
}

impl Track {
    /// Players give no track ID, so the text plus an approximate duration stands in for one.
    /// An unknown duration matches any, because media sessions often report it after the title.
    pub fn is_same(&self, other: &Track) -> bool {
        let durations_match = self.duration.is_zero()
            || other.duration.is_zero()
            || self.duration.abs_diff(other.duration) <= DURATION_DRIFT;
        durations_match
            && self.title == other.title
            && self.artists == other.artists
            && self.album == other.album
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Art {
    #[default]
    None,
    /// Always an https address.
    Web(String),
    /// Always an absolute path on a local drive.
    LocalFile(PathBuf),
    /// An encoded image (PNG, JPEG, ...) supplied by a media session.
    Embedded(Arc<[u8]>),
    /// The same from Spotify, which puts the cover on a larger ground with its own name below.
    Branded(Arc<[u8]>),
}

/// One reading of a player. The position is only true at `read_at`.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub state: PlayState,
    pub track: Option<Track>,
    pub art: Art,
    pub position: Duration,
    /// Playback speed, 1.0 being normal.
    pub rate: f64,
    pub read_at: Instant,
}

impl Snapshot {
    pub fn stopped(read_at: Instant) -> Self {
        Self {
            state: PlayState::Stopped,
            track: None,
            art: Art::None,
            position: Duration::ZERO,
            rate: 1.0,
            read_at,
        }
    }

    /// Where the track is at `now`, assuming nothing changed since the reading.
    pub fn position_at(&self, now: Instant) -> Duration {
        let mut position = self.position;
        if self.state == PlayState::Playing {
            let elapsed = now.saturating_duration_since(self.read_at);
            position = position.saturating_add(scale(elapsed, self.rate));
        }
        match &self.track {
            Some(track) if !track.duration.is_zero() => position.min(track.duration),
            _ => position,
        }
    }

    /// Whether going from `earlier` to `self` is news, rather than the track simply playing on.
    pub fn differs_from(&self, earlier: &Snapshot) -> bool {
        let same_track = match (&self.track, &earlier.track) {
            (Some(new), Some(old)) => {
                new.is_same(old) && new.duration.is_zero() == old.duration.is_zero()
            }
            (None, None) => true,
            _ => false,
        };
        let predicted = earlier.position_at(self.read_at);
        !same_track
            || self.state != earlier.state
            || self.art != earlier.art
            || self.position.abs_diff(predicted) > SEEK_THRESHOLD
    }
}

/// `Duration::mul_f64` panics on odd factors, and the rate comes from other programs.
pub(crate) fn scale(elapsed: Duration, rate: f64) -> Duration {
    let rate = if rate.is_finite() && rate > 0.0 {
        rate
    } else {
        1.0
    };
    Duration::try_from_secs_f64(elapsed.as_secs_f64() * rate).unwrap_or(Duration::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(seconds: u64) -> Track {
        Track {
            title: "Glass Harbour".into(),
            artists: "The Invented".into(),
            album: "Nowhere".into(),
            duration: Duration::from_secs(seconds),
        }
    }

    fn snapshot(state: PlayState, position: u64, read_at: Instant) -> Snapshot {
        Snapshot {
            state,
            track: Some(track(200)),
            position: Duration::from_secs(position),
            ..Snapshot::stopped(read_at)
        }
    }

    #[test]
    fn position_advances_only_while_playing() {
        let start = Instant::now();
        let later = start + Duration::from_secs(5);
        let at = |state| snapshot(state, 10, start).position_at(later).as_secs();
        assert_eq!(at(PlayState::Playing), 15);
        assert_eq!(at(PlayState::Paused), 10);
    }

    #[test]
    fn position_stops_at_the_end() {
        let start = Instant::now();
        let playing = snapshot(PlayState::Playing, 198, start);
        let later = start + Duration::from_secs(60);
        assert_eq!(playing.position_at(later).as_secs(), 200);
        let past_the_end = snapshot(PlayState::Paused, 500, start);
        assert_eq!(past_the_end.position_at(start).as_secs(), 200);
    }

    #[test]
    fn unknown_duration_does_not_clamp() {
        let start = Instant::now();
        let mut playing = snapshot(PlayState::Playing, 10, start);
        playing.track = Some(track(0));
        let later = start + Duration::from_secs(60);
        assert_eq!(playing.position_at(later).as_secs(), 70);
    }

    #[test]
    fn a_moment_before_the_reading_does_not_rewind() {
        let start = Instant::now();
        let playing = snapshot(PlayState::Playing, 10, start + Duration::from_secs(5));
        assert_eq!(playing.position_at(start).as_secs(), 10);
    }

    #[test]
    fn odd_rates_are_safe() {
        let two = Duration::from_secs(2);
        assert_eq!(scale(two, 1.5).as_secs(), 3);
        for rate in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(scale(two, rate), two);
        }
        assert_eq!(scale(two, f64::MAX), Duration::MAX);
    }

    #[test]
    fn identity_allows_small_duration_drift() {
        assert!(track(200).is_same(&track(201)));
        assert!(track(200).is_same(&track(0)));
        assert!(!track(200).is_same(&track(230)));
        let mut other_album = track(200);
        other_album.album = "Nowhere (Live)".into();
        assert!(!track(200).is_same(&other_album));
    }

    #[test]
    fn playing_on_is_not_news_but_a_seek_is() {
        let start = Instant::now();
        let later = start + Duration::from_secs(1);
        let first = snapshot(PlayState::Playing, 10, start);
        assert!(!snapshot(PlayState::Playing, 11, later).differs_from(&first));
        assert!(snapshot(PlayState::Playing, 60, later).differs_from(&first));
        assert!(snapshot(PlayState::Paused, 11, later).differs_from(&first));
        assert!(Snapshot::stopped(later).differs_from(&first));
    }

    #[test]
    fn late_details_are_news() {
        let start = Instant::now();
        let full = snapshot(PlayState::Paused, 10, start);
        let mut early = full.clone();
        early.track = Some(track(0));
        assert!(full.differs_from(&early));
        let mut without_art = full.clone();
        without_art.art = Art::Web("https://example.invalid/a.jpg".into());
        assert!(full.differs_from(&without_art));
    }
}
