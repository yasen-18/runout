//! The parts of reading media sessions that need no Windows calls.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::track::{PlayState, scale};

/// WinRT times count 100 ns steps from the start of 1601.
const TICKS_FROM_1601_TO_1970: i64 = 116_444_736_000_000_000;

/// Matched against the start of each word in an app ID.
const BROWSER_WORDS: [&str; 15] = [
    "brave",
    "chrome",
    "chromium",
    "duckduckgo",
    "firefox",
    "iexplore",
    "librewolf",
    "microsoftedge",
    "msedge",
    "opera",
    "thebrowsercompany",
    "thorium",
    "vivaldi",
    "waterfox",
    "yandex",
];

/// Which media sessions to listen to.
#[derive(Clone, Debug, Default)]
pub struct AppFilter {
    /// Off by default so that videos do not take over the record.
    pub browsers: bool,
    /// App IDs the user never wants shown.
    pub hidden: Vec<String>,
}

impl AppFilter {
    pub fn allows(&self, app_id: &str) -> bool {
        let is_hidden = self.hidden.iter().any(|id| id.eq_ignore_ascii_case(app_id));
        !is_hidden && (self.browsers || !is_browser(app_id))
    }
}

/// App IDs are either an exe name or a dotted ID chosen by the app, such as `Chrome.ABC123`.
fn is_browser(app_id: &str) -> bool {
    // Firefox identifies itself by a 64-bit hash of its install folder.
    let is_firefox_hash = app_id.len() == 16 && app_id.bytes().all(|b| b.is_ascii_hexdigit());
    let lower = app_id.to_ascii_lowercase();
    is_firefox_hash
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| {
                word == "zen"
                    || BROWSER_WORDS
                        .iter()
                        .any(|browser| word.starts_with(browser))
            })
}

/// A session's timeline as Windows reports it, in ticks.
#[derive(Clone, Copy, Debug, Default)]
pub struct RawTimeline {
    pub start: i64,
    pub end: i64,
    pub position: i64,
    /// When `position` was true. Players that never set it leave it at or near zero.
    pub updated_at: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Timeline {
    pub position: Duration,
    pub duration: Duration,
}

impl RawTimeline {
    /// Players update the timeline only now and then, so the position is brought forward to `now`.
    pub fn at(&self, now: i64, state: PlayState, rate: f64) -> Timeline {
        let duration = ticks(self.end.saturating_sub(self.start));
        let mut position = ticks(self.position.saturating_sub(self.start));
        // Before 1970 means "never set"; adding centuries would jump to the end of the track.
        if state == PlayState::Playing && self.updated_at > TICKS_FROM_1601_TO_1970 {
            let age = ticks(now.saturating_sub(self.updated_at));
            position = position.saturating_add(scale(age, rate));
        }
        if !duration.is_zero() {
            position = position.min(duration);
        }
        Timeline { position, duration }
    }
}

/// Negative spans, which a clock change can cause, count as zero.
fn ticks(count: i64) -> Duration {
    Duration::from_nanos(u64::try_from(count).unwrap_or(0).saturating_mul(100))
}

pub fn ticks_since_1601(time: SystemTime) -> i64 {
    let since_1970 = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    to_ticks(since_1970).saturating_add(TICKS_FROM_1601_TO_1970)
}

pub fn to_ticks(time: Duration) -> i64 {
    i64::try_from(time.as_nanos() / 100).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: i64 = 10_000_000;

    #[test]
    fn browsers_are_off_by_default() {
        let default = AppFilter::default();
        for browser in [
            "chrome.exe",
            "Chrome",
            "ChromeBeta",
            "Chrome._crx_abcdefgh",
            "MSEdge",
            "msedge.exe",
            "Microsoft.MicrosoftEdge.Stable_8wekyb3d8bbwe!App",
            "308046B0AF4A39CB",
            "firefox.exe",
            "Brave.ABC123",
            "OperaStable",
            "zen.exe",
        ] {
            assert!(!default.allows(browser), "{browser}");
        }
        let with_browsers = AppFilter {
            browsers: true,
            ..AppFilter::default()
        };
        assert!(with_browsers.allows("chrome.exe"));
    }

    #[test]
    fn music_players_are_on() {
        for player in [
            "Spotify.exe",
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
            "AppleInc.AppleMusicWin_nzyj5cx40ttqa!App",
            "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
            "foobar2000.exe",
            "Spotifast",
        ] {
            assert!(AppFilter::default().allows(player), "{player}");
        }
    }

    #[test]
    fn hidden_apps_stay_hidden() {
        let filter = AppFilter {
            browsers: true,
            hidden: vec!["Spotify.exe".into()],
        };
        assert!(!filter.allows("spotify.exe"));
        assert!(filter.allows("foobar2000.exe"));
    }

    #[test]
    fn position_is_brought_forward_while_playing() {
        let updated_at = ticks_since_1601(UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        let raw = RawTimeline {
            start: 0,
            end: 200 * SECOND,
            position: 10 * SECOND,
            updated_at,
        };
        let seconds = |now, state, rate| raw.at(now, state, rate).position.as_secs();
        let later = updated_at + 5 * SECOND;
        assert_eq!(seconds(later, PlayState::Playing, 1.0), 15);
        assert_eq!(seconds(later, PlayState::Playing, 2.0), 20);
        assert_eq!(seconds(later, PlayState::Paused, 1.0), 10);
        assert_eq!(
            seconds(updated_at + 999 * SECOND, PlayState::Playing, 1.0),
            200
        );
        assert_eq!(
            seconds(updated_at - 5 * SECOND, PlayState::Playing, 1.0),
            10
        );
    }

    #[test]
    fn an_update_time_that_was_never_set_is_ignored() {
        let now = ticks_since_1601(UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        for updated_at in [i64::MIN, 0, 1, 500 * SECOND] {
            let raw = RawTimeline {
                start: 0,
                end: 200 * SECOND,
                position: 10 * SECOND,
                updated_at,
            };
            assert_eq!(raw.at(now, PlayState::Playing, 1.0).position.as_secs(), 10);
        }
    }

    #[test]
    fn a_timeline_may_start_after_zero_or_be_missing() {
        let raw = RawTimeline {
            start: 30 * SECOND,
            end: 90 * SECOND,
            position: 40 * SECOND,
            updated_at: 0,
        };
        let expected = Timeline {
            position: Duration::from_secs(10),
            duration: Duration::from_secs(60),
        };
        assert_eq!(raw.at(0, PlayState::Paused, 1.0), expected);
        let missing = RawTimeline::default().at(0, PlayState::Playing, 1.0);
        assert_eq!(missing.duration, Duration::ZERO);
        assert_eq!(missing.position, Duration::ZERO);
    }

    #[test]
    fn converts_clock_times() {
        // 2000-01-01 as a Windows file time.
        let y2k = UNIX_EPOCH + Duration::from_secs(946_684_800);
        assert_eq!(ticks_since_1601(y2k), 125_911_584_000_000_000);
    }
}
