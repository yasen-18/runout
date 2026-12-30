//! Reads the tab-separated line printed by `spotifast now-playing --raw`.

use std::fmt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::{Duration, Instant};

use crate::track::{Art, PlayState, Snapshot, Track};

/// Versions before cover art was added print only the fields up to `repeat`.
const OLDEST_FIELD_COUNT: usize = 9;

const LOCAL_ART_PREFIX: &str = "spotifast-local-art:";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NowPlaying {
    Stopped,
    Loaded(Box<Loaded>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loaded {
    pub playing: bool,
    pub track: Track,
    pub position: Duration,
    pub volume_percent: u8,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub art: Art,
    /// `None` when Spotifast does not know.
    pub saved: Option<bool>,
    pub device: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeat {
    Off,
    Context,
    Track,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    TooFewFields(usize),
    BadField { name: &'static str, value: String },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooFewFields(count) => {
                write!(
                    f,
                    "only {count} fields, expected {OLDEST_FIELD_COUNT} or more"
                )
            }
            // Not the value: with shifted fields it can be a title, which has no place in a log.
            Self::BadField { name, .. } => write!(f, "unexpected {name}"),
        }
    }
}

impl NowPlaying {
    pub fn into_snapshot(self, read_at: Instant) -> Snapshot {
        match self {
            Self::Stopped => Snapshot::stopped(read_at),
            Self::Loaded(loaded) => Snapshot {
                state: if loaded.playing {
                    PlayState::Playing
                } else {
                    PlayState::Paused
                },
                track: Some(loaded.track),
                art: loaded.art,
                position: loaded.position,
                rate: 1.0,
                read_at,
            },
        }
    }
}

pub fn parse(output: &str) -> Result<NowPlaying, ParseError> {
    // Titles may contain line breaks, so only the final line ending is not data.
    let line = output.strip_suffix('\n').unwrap_or(output);
    let line = line.strip_suffix('\r').unwrap_or(line);
    let fields: Vec<&str> = line.split('\t').collect();

    let playing = match fields[0] {
        "stopped" => return Ok(NowPlaying::Stopped),
        "playing" => true,
        "paused" => false,
        other => return Err(bad("state", other)),
    };
    if fields.len() < OLDEST_FIELD_COUNT {
        return Err(ParseError::TooFewFields(fields.len()));
    }
    let optional = |index: usize| fields.get(index).copied().unwrap_or_default();

    Ok(NowPlaying::Loaded(Box::new(Loaded {
        playing,
        track: Track {
            title: fields[1].to_owned(),
            artists: fields[2].to_owned(),
            album: fields[3].to_owned(),
            duration: milliseconds("duration_ms", fields[5])?,
        },
        position: milliseconds("position_ms", fields[4])?,
        volume_percent: percent("volume", fields[6])?,
        shuffle: match fields[7] {
            "on" => true,
            "off" => false,
            other => return Err(bad("shuffle", other)),
        },
        repeat: match fields[8] {
            "off" => Repeat::Off,
            "context" => Repeat::Context,
            "track" => Repeat::Track,
            other => return Err(bad("repeat", other)),
        },
        art: art(optional(9)),
        saved: match optional(10) {
            "yes" => Some(true),
            "no" => Some(false),
            "unknown" | "" => None,
            other => return Err(bad("saved", other)),
        },
        device: Some(optional(11))
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
    })))
}

fn bad(name: &'static str, value: &str) -> ParseError {
    ParseError::BadField {
        name,
        value: value.chars().take(40).collect(),
    }
}

fn milliseconds(name: &'static str, value: &str) -> Result<Duration, ParseError> {
    value
        .parse()
        .map(Duration::from_millis)
        .map_err(|_| bad(name, value))
}

fn percent(name: &'static str, value: &str) -> Result<u8, ParseError> {
    match value.parse() {
        Ok(percent) if percent <= 100 => Ok(percent),
        _ => Err(bad(name, value)),
    }
}

/// Unusable art is not worth losing the track over, so it counts as no art.
fn art(value: &str) -> Art {
    if let Some(path) = value.strip_prefix(LOCAL_ART_PREFIX) {
        let path = Path::new(path);
        return if is_on_local_drive(path) {
            Art::LocalFile(PathBuf::from(path))
        } else {
            Art::None
        };
    }
    let is_https = value
        .get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"));
    if is_https && value.len() > 8 {
        Art::Web(value.to_owned())
    } else {
        Art::None
    }
}

/// Opening a `\\server\share` path would contact that server and offer it the user's credentials.
fn is_on_local_drive(path: &Path) -> bool {
    path.is_absolute()
        && matches!(
            path.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = "playing\tGlass Harbour\tThe Invented, Nobody\tNowhere\t61500\t203000\t65\ton\tcontext\thttps://example.invalid/a.jpg\tyes\tDesk\n";

    fn loaded(output: &str) -> Loaded {
        match parse(output) {
            Ok(NowPlaying::Loaded(loaded)) => *loaded,
            other => panic!("expected a track, got {other:?}"),
        }
    }

    /// `FULL` with one field replaced.
    fn with(index: usize, value: &str) -> String {
        let mut fields: Vec<&str> = FULL.trim_end().split('\t').collect();
        fields[index] = value;
        fields.join("\t") + "\n"
    }

    #[test]
    fn reads_all_twelve_fields() {
        let expected = Loaded {
            playing: true,
            track: Track {
                title: "Glass Harbour".into(),
                artists: "The Invented, Nobody".into(),
                album: "Nowhere".into(),
                duration: Duration::from_secs(203),
            },
            position: Duration::from_millis(61_500),
            volume_percent: 65,
            shuffle: true,
            repeat: Repeat::Context,
            art: Art::Web("https://example.invalid/a.jpg".into()),
            saved: Some(true),
            device: Some("Desk".into()),
        };
        assert_eq!(loaded(FULL), expected);
    }

    #[test]
    fn reads_a_real_sample() {
        // Captured from Spotifast 0.19.0, with the text replaced by invented names.
        let sample = loaded(include_str!("../../tests/fixtures/playing_v0.19.0.tsv"));
        assert_eq!(sample.track.title, "Example Song (feat. Guest)");
        assert_eq!(sample.track.duration, Duration::from_secs(160));
        assert_eq!(sample.position, Duration::from_millis(24_948));
        assert_eq!(
            (sample.volume_percent, sample.repeat),
            (89, Repeat::Context)
        );
        assert_eq!(sample.device, Some("Spotifast Soloist (00000000)".into()));
    }

    #[test]
    fn ignores_fields_added_later() {
        let longer = FULL.trim_end().to_owned() + "\tnew\tnewer\n";
        assert_eq!(loaded(&longer), loaded(FULL));
    }

    #[test]
    fn reads_older_versions() {
        let nine: Vec<&str> = FULL.split('\t').take(9).collect();
        let old = loaded(&(nine.join("\t") + "\n"));
        assert_eq!(old.track, loaded(FULL).track);
        assert_eq!((old.art, old.saved, old.device), (Art::None, None, None));
        let eight = nine[..8].join("\t");
        assert_eq!(parse(&eight), Err(ParseError::TooFewFields(8)));
    }

    #[test]
    fn stopped_is_a_lone_word() {
        for output in ["stopped", "stopped\n", "stopped\r\n"] {
            assert_eq!(parse(output), Ok(NowPlaying::Stopped));
        }
    }

    #[test]
    fn keeps_line_breaks_and_spaces_inside_text() {
        assert_eq!(loaded(&with(1, "One\nTwo")).track.title, "One\nTwo");
        assert_eq!(loaded(&with(1, " padded ")).track.title, " padded ");
        assert_eq!(loaded(&with(11, "Desk\n")).device, Some("Desk\n".into()));
    }

    #[test]
    fn keeps_empty_fields_in_place() {
        let bare = loaded("paused\tDemo\t\t\t0\t0\t0\toff\toff\t\tunknown\t\n");
        assert!(!bare.playing);
        assert_eq!(bare.track.artists, "");
        assert_eq!((bare.art, bare.saved, bare.device), (Art::None, None, None));
    }

    #[test]
    fn keeps_non_ascii_text() {
        assert_eq!(
            loaded(&with(1, "Стъклен 港 🎧")).track.title,
            "Стъклен 港 🎧"
        );
    }

    #[test]
    fn rejects_unexpected_values() {
        for (index, value) in [
            (0, "buffering"),
            (4, "-1"),
            (4, "1.5"),
            (5, ""),
            (6, "101"),
            (7, "yes"),
            (8, "all"),
            (10, "maybe"),
        ] {
            let output = with(index, value);
            assert!(
                matches!(parse(&output), Err(ParseError::BadField { .. })),
                "{output:?}"
            );
        }
        assert!(parse("").is_err());
        assert!(parse("error: something\n").is_err());
    }

    #[test]
    fn accepts_only_https_and_local_drive_art() {
        let art_of = |value: &str| loaded(&with(9, value)).art;
        assert_eq!(
            art_of(r"spotifast-local-art:C:\Music\кавър.jpg"),
            Art::LocalFile(PathBuf::from(r"C:\Music\кавър.jpg"))
        );
        assert_eq!(
            art_of(r"spotifast-local-art:\\?\C:\Music\a.jpg"),
            Art::LocalFile(PathBuf::from(r"\\?\C:\Music\a.jpg"))
        );
        for refused in [
            "http://example.invalid/a.jpg",
            "file:///C:/a.jpg",
            "https://",
            "spotifast-local-art:",
            r"spotifast-local-art:covers\a.jpg",
            r"spotifast-local-art:C:a.jpg",
            r"spotifast-local-art:\\server\share\a.jpg",
            "spotifast-local-art://server/share/a.jpg",
            r"spotifast-local-art:\\?\UNC\server\share\a.jpg",
            r"spotifast-local-art:\\.\pipe\a",
        ] {
            assert_eq!(art_of(refused), Art::None, "{refused}");
        }
    }
}
