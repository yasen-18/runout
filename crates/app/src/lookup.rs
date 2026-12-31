//! Asks LRCLIB, a free collection that needs no account, for a song's lyrics.

use std::fmt::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use runout_players::Track;
use windows::Data::Json::{JsonArray, JsonObject, JsonValueType};
use windows::core::HSTRING;

use crate::art::Failure;
use crate::lyrics::Song;
use crate::web;

const SERVER: &str = "https://lrclib.net/api";
/// Recordings whose lengths differ by more seconds than this are different ones.
const MOST_DIFFERENCE: f64 = 3.0;

/// Looks up one song at a time, on a thread of its own.
#[derive(Default)]
pub struct Loader {
    latest: Arc<AtomicBool>,
}

impl Loader {
    /// Gives up on the song asked for before, whose `done` is then not called any more.
    pub fn load(
        &mut self,
        track: Track,
        done: impl FnOnce(Track, Result<Option<Song>, Failure>) + Send + 'static,
    ) {
        self.cancel();
        self.latest = Arc::default();
        let cancelled = self.latest.clone();
        std::thread::spawn(move || {
            let result = find(&track, |address| web::get(address, &cancelled));
            if !cancelled.load(Ordering::Acquire) {
                done(track, result);
            }
        });
    }

    /// Its `done` is not called any more.
    pub fn cancel(&self) {
        self.latest.store(true, Ordering::Release);
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// `None` if the collection has no timed lyrics for it.
fn find(
    track: &Track,
    get: impl Fn(&str) -> Result<Vec<u8>, Failure>,
) -> Result<Option<Song>, Failure> {
    let title = plain_title(&track.title);
    let artist = first_artist(&track.artists);
    // Too many songs have the same title to guess whose this is.
    if title.is_empty() || artist.is_empty() || is_instrumental(&track.title) {
        return Ok(None);
    }
    if !track.duration.is_zero() {
        let address = address(
            "get",
            &[
                ("track_name", &track.title),
                ("artist_name", &track.artists),
                ("album_name", &track.album),
                ("duration", &track.duration.as_secs().to_string()),
            ],
        );
        match get(&address) {
            Ok(answer) => {
                let song = object(&answer).and_then(|entry| timed(&entry));
                if song.is_some() {
                    return Ok(song);
                }
            }
            // It is not there under exactly this name.
            Err(Failure::Permanent(_)) => {}
            Err(failure) => return Err(failure),
        }
    }
    let address = address("search", &[("track_name", title), ("artist_name", artist)]);
    match get(&address) {
        Ok(answer) => Ok(best(&answer, track)),
        Err(Failure::Permanent(_)) => Ok(None),
        Err(failure) => Err(failure),
    }
}

fn address(what: &str, fields: &[(&str, &str)]) -> String {
    let mut address = format!("{SERVER}/{what}");
    let mut mark = '?';
    for (name, value) in fields {
        if value.is_empty() {
            continue;
        }
        let _ = write!(address, "{mark}{name}=");
        // Nobody's title is longer, and a server need not take longer addresses.
        for byte in value.chars().take(200).collect::<String>().bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                address.push(char::from(byte));
            } else {
                let _ = write!(address, "%{byte:02X}");
            }
        }
        mark = '&';
    }
    address
}

fn json(answer: &[u8]) -> HSTRING {
    HSTRING::from(&*String::from_utf8_lossy(answer))
}

fn object(answer: &[u8]) -> Option<JsonObject> {
    JsonObject::Parse(&json(answer)).ok()
}

fn text(entry: &JsonObject, name: &str) -> Option<String> {
    let value = entry.GetNamedValue(&HSTRING::from(name)).ok()?;
    (value.ValueType() == Ok(JsonValueType::String)).then_some(())?;
    Some(value.GetString().ok()?.to_string_lossy())
}

fn timed(entry: &JsonObject) -> Option<Song> {
    Song::parse(&text(entry, "syncedLyrics")?)
}

/// The entry that is closest to the track in length, out of those with the same title and artist.
fn best(answer: &[u8], track: &Track) -> Option<Song> {
    let title = letters(plain_title(&track.title));
    let artist = letters(first_artist(&track.artists));
    let duration = track.duration.as_secs_f64();
    let entries = JsonArray::Parse(&json(answer)).ok()?;
    let mut fitting = Vec::new();
    for i in 0..entries.Size().ok()? {
        let Ok(entry) = entries.GetObjectAt(i) else {
            continue;
        };
        let its_title = letters(plain_title(&text(&entry, "trackName").unwrap_or_default()));
        let its_artist = letters(&text(&entry, "artistName").unwrap_or_default());
        let its_duration = entry.GetNamedNumber(&HSTRING::from("duration"));
        let difference = match its_duration {
            Ok(length) if duration > 0.0 => (length - duration).abs(),
            _ => 0.0,
        };
        if its_title == title && its_artist.contains(&artist) && difference <= MOST_DIFFERENCE {
            fitting.push((difference, entry));
        }
    }
    fitting.sort_by(|a, b| a.0.total_cmp(&b.0));
    fitting.iter().find_map(|(_, entry)| timed(entry))
}

/// For comparing, as everyone writes titles a little differently.
fn letters(text: &str) -> String {
    let lower = text.trim().to_lowercase();
    let letters: String = lower.chars().filter(|c| c.is_alphanumeric()).collect();
    // Some names are only symbols, and nothing would fit every other name.
    if letters.is_empty() { lower } else { letters }
}

/// Whether the title says so behind the song's name.
fn is_instrumental(title: &str) -> bool {
    let added = [" (", " [", " - "]
        .iter()
        .filter_map(|mark| title.find(mark));
    added.min().is_some_and(|start| {
        let added = title[start..].to_lowercase();
        added.contains("instrumental") || added.contains("karaoke")
    })
}

/// Without what stores add behind the title: guests, and which edition it is.
fn plain_title(title: &str) -> &str {
    const ADDED: [&str; 11] = [
        "feat", "ft.", "with ", "remaster", "version", "edit", "mono", "stereo", "bonus", "from ",
        "explicit",
    ];
    // These are recordings of their own, with a timing of their own.
    const OTHERS: [&str; 4] = ["live", "acoustic", "remix", "demo"];
    let mut plain = title.trim();
    loop {
        // The last part in brackets or behind a dash.
        let cut = if plain.ends_with([')', ']']) {
            plain.rfind(['(', '['])
        } else {
            plain.rfind(" - ")
        };
        let Some(cut) = cut.filter(|cut| *cut > 0) else {
            return plain;
        };
        let last = plain[cut..].to_lowercase();
        let mut words = last.split(|c: char| !c.is_alphanumeric());
        let is_other = words.any(|word| OTHERS.contains(&word));
        if is_other || !ADDED.iter().any(|added| last.contains(added)) {
            return plain;
        }
        plain = plain[..cut].trim_end();
    }
}

fn first_artist(artists: &str) -> &str {
    let first = artists.split([',', ';']).next().unwrap_or_default().trim();
    if first.is_empty() {
        artists.trim()
    } else {
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::time::Duration;

    fn track(title: &str) -> Track {
        Track {
            title: title.into(),
            artists: "The Invented, Señor Ñ".into(),
            album: "Nowhere & Back".into(),
            duration: Duration::from_millis(200_400),
        }
    }

    fn entry(title: &str, artist: &str, duration: f64, words: Option<&str>) -> String {
        let words = words.map_or("null".into(), |words| format!("\"[00:01.00] {words}\""));
        format!(
            "{{\"trackName\": \"{title}\", \"artistName\": \"{artist}\", \
             \"duration\": {duration}, \"syncedLyrics\": {words}}}"
        )
    }

    fn song(words: &str) -> Option<Song> {
        Song::parse(&format!("[00:01.00] {words}"))
    }

    fn not_found() -> Failure {
        Failure::Permanent("the server answered 404".into())
    }

    #[test]
    fn addresses_carry_any_text() {
        let asked = RefCell::new(Vec::new());
        let found = find(&track("Tea? 100% & more"), |address| {
            asked.borrow_mut().push(address.to_string());
            Err(not_found())
        });
        assert_eq!(found, Ok(None));
        assert_eq!(
            *asked.borrow(),
            [
                "https://lrclib.net/api/get?track_name=Tea%3F%20100%25%20%26%20more\
                 &artist_name=The%20Invented%2C%20Se%C3%B1or%20%C3%91\
                 &album_name=Nowhere%20%26%20Back&duration=200",
                "https://lrclib.net/api/search?track_name=Tea%3F%20100%25%20%26%20more\
                 &artist_name=The%20Invented",
            ]
        );
    }

    #[test]
    fn an_exact_answer_is_used_without_a_search() {
        let found = find(&track("Tea"), |address| {
            assert!(address.contains("/get?"));
            Ok(entry("Tea", "x", 200.0, Some("steam")).into_bytes())
        });
        assert_eq!(found, Ok(song("steam")));
    }

    #[test]
    fn a_search_takes_only_the_same_song() {
        let answer = [
            entry("Tea", "Somebody Else", 200.0, Some("wrong artist")),
            entry("Tea Time", "The Invented", 200.0, Some("wrong title")),
            entry("Tea", "The Invented", 230.0, Some("wrong length")),
            entry("Tea", "The Invented", 200.4, None),
            entry("TEA (Mono Version)", "the invented", 202.0, Some("near")),
            entry("Tea!", "The Invented", 200.0, Some("nearest")),
        ];
        let answer = format!("[{}, 7, null]", answer.join(","));
        let search = |answer: &str| {
            find(&track("Tea - 2011 Remaster"), |address| {
                if address.contains("/get?") {
                    return Err(not_found());
                }
                assert!(address.contains("track_name=Tea&"));
                Ok(answer.as_bytes().to_vec())
            })
        };
        assert_eq!(search(&answer), Ok(song("nearest")));
        for odd in ["", "{}", "[]", "[[]]", "nonsense", "[{\"trackName\": 5}]"] {
            assert_eq!(search(odd), Ok(None), "{odd}");
        }
    }

    #[test]
    fn songs_that_cannot_be_told_apart_are_not_looked_up() {
        let nameless = Track {
            artists: " ".into(),
            ..track("Tea")
        };
        let titles = [
            "Tea (Instrumental Version)",
            "Tea - Karaoke",
            "Tea [Instrumental]",
            " ",
        ];
        for track in titles.map(track).into_iter().chain([nameless]) {
            assert_eq!(find(&track, |address| panic!("asked {address}")), Ok(None));
        }
        assert!(!is_instrumental("Instrumental") && !is_instrumental("Karaoke Night (feat. Milk)"));
    }

    #[test]
    fn names_of_symbols_fit_only_themselves() {
        let track = Track {
            artists: "!!!".into(),
            duration: Duration::ZERO,
            ..track("Tea")
        };
        let answer = |artist: &str| format!("[{}]", entry("Tea", artist, 200.0, Some("steam")));
        assert_eq!(best(answer("Somebody").as_bytes(), &track), None);
        assert_eq!(best(answer("!!!").as_bytes(), &track), song("steam"));
    }

    #[test]
    fn passing_trouble_is_reported() {
        let trouble = || Failure::Temporary("busy".into());
        assert_eq!(find(&track("Tea"), |_| Err(trouble())), Err(trouble()));
    }

    #[test]
    fn titles_lose_only_what_was_added() {
        for (title, plain) in [
            ("Tea", "Tea"),
            ("Tea (feat. Milk)", "Tea"),
            ("Tea [with Milk] - 2011 Remaster", "Tea"),
            ("Tea (Part 2)", "Tea (Part 2)"),
            ("Tea - Live", "Tea - Live"),
            ("Tea (Live Version)", "Tea (Live Version)"),
            ("Tea (feat. Olive)", "Tea"),
            ("(Remastered)", "(Remastered)"),
            ("Чай (feat. Мляко)", "Чай"),
        ] {
            assert_eq!(plain_title(title), plain);
        }
    }

    /// `cargo test --release -p runout lrclib -- --ignored --nocapture`
    #[test]
    #[ignore = "goes online"]
    fn lrclib_answers() {
        let track = Track {
            title: "Twinkle Twinkle Little Star".into(),
            artists: "Super Simple Songs".into(),
            album: String::new(),
            duration: Duration::from_secs(151),
        };
        let found = find(&track, |address| web::get(address, &AtomicBool::new(false)));
        let lines = found.expect("an answer").expect("lyrics").len();
        println!("{lines} lines");
        assert!(lines > 5);
    }
}
