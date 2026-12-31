//! Which line of a song is being sung. No threads, windows or network here.

use std::sync::Arc;
use std::time::{Duration, Instant};

use runout_players::{PlayState, Snapshot, Track};
use runout_scene::Verse;

use crate::art::Failure;

/// Stands for music without words.
const NOTE: &str = "♪";
/// Shorter breaks are not worth a note. The line before stays instead.
const SHORTEST_BREAK: f64 = 4.0;
/// How long the last line stays if the file does not say.
const LAST_LINE: f64 = 10.0;
/// Changing takes a moment, so it starts this much before the line does.
const LEAD: f64 = 0.25;

/// More is no song.
const MOST_LINES: usize = 2000;

/// Skipping through songs must not ask for each of them.
const PAUSE_BEFORE_ASKING: Duration = Duration::from_millis(1200);
const FIRST_RETRY: Duration = Duration::from_secs(5);
const LONGEST_RETRY: Duration = Duration::from_secs(300);
/// Songs whose lyrics, or the lack of them, are remembered.
const MOST_KNOWN: usize = 30;

/// A song's lines with the seconds at which they start, in order.
/// The first starts with the song, and the last is empty.
#[derive(Debug, PartialEq)]
pub struct Song(Vec<(f64, String)>);

impl Song {
    /// Reads the LRC format: lines that start with one or more times such as `[01:23.45]`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut lines = Vec::new();
        for line in text.lines() {
            let (times, words) = split(line);
            for time in times {
                lines.push((time, words.clone()));
            }
            if lines.len() > MOST_LINES {
                return None;
            }
        }
        lines.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Some files repeat a line in another language at the same time.
        lines.dedup_by(|later, kept| {
            let is_same_time = later.0 - kept.0 < 0.05;
            if is_same_time && kept.1.is_empty() {
                kept.1 = std::mem::take(&mut later.1);
            }
            is_same_time
        });
        let last = lines.iter().rposition(|(_, words)| !words.is_empty())?;
        let end = match lines.get(last + 1) {
            Some((time, _)) => *time,
            None => lines[last].0 + LAST_LINE,
        };
        lines.truncate(last + 1);

        let mut kept: Vec<(f64, String)> = vec![(0.0, String::new())];
        for i in 0..lines.len() {
            let next = lines.get(i + 1).map_or(end, |line| line.0);
            let (time, words) = &mut lines[i];
            if words.is_empty() && next - *time < SHORTEST_BREAK {
                continue;
            }
            let was_break = kept.last().is_some_and(|line| line.1.is_empty());
            if words.is_empty() && was_break {
                continue;
            }
            if *time <= 0.0 {
                kept.clear();
            }
            kept.push((*time, std::mem::take(words)));
        }
        kept.push((end, String::new()));
        Some(Self(kept))
    }

    pub fn len(&self) -> usize {
        self.0.iter().filter(|line| !line.1.is_empty()).count()
    }

    fn line_at(&self, seconds: f64) -> usize {
        let started = self.0.partition_point(|line| line.0 <= seconds);
        started.saturating_sub(1)
    }

    /// `None` once the last line is over.
    fn verse_at(&self, seconds: f64) -> Option<Verse> {
        let now = self.line_at(seconds);
        let last = self.0.len() - 1;
        let show = |i: Option<usize>| match i.and_then(|i| self.0.get(i)) {
            Some((_, words)) if !words.is_empty() => words.clone(),
            Some(_) if i != Some(last) => NOTE.into(),
            _ => String::new(),
        };
        (now < last).then(|| Verse {
            before: show(now.checked_sub(1)),
            line: show(Some(now)),
            after: show(Some(now + 1)),
        })
    }

    /// Seconds until the next line.
    fn until_next(&self, seconds: f64) -> Option<f64> {
        let next = self.0.get(self.line_at(seconds) + 1)?;
        Some(next.0 - seconds)
    }
}

/// The times at the start of a line, and the words after them.
fn split(line: &str) -> (Vec<f64>, String) {
    let mut rest = line.trim_start_matches('\u{feff}').trim();
    let mut times = Vec::new();
    while let Some((inside, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
        let Some(time) = seconds(inside) else { break };
        times.push(time);
        rest = after.trim_start();
    }
    // Some files also have a time for every word.
    let mut words = String::new();
    while let Some((before, after)) = rest.split_once('<') {
        words.push_str(before);
        match after.split_once('>') {
            Some((inside, after)) if seconds(inside).is_some() => rest = after,
            _ => {
                words.push('<');
                rest = after;
            }
        }
    }
    words.push_str(rest);
    let words: Vec<&str> = words.split_whitespace().collect();
    (times, words.join(" "))
}

/// `mm:ss`, `mm:ss.xx` or `mm:ss:xx`.
fn seconds(time: &str) -> Option<f64> {
    let (minutes, seconds) = time.trim().split_once(':')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let (whole, part) = seconds.split_once(['.', ':']).unwrap_or((seconds, "0"));
    if !(digits(minutes) && digits(whole) && digits(part)) {
        return None;
    }
    let minutes: u32 = minutes.parse().ok().filter(|minutes| *minutes < 1000)?;
    let seconds: f64 = format!("{whole}.{part}").parse().ok()?;
    Some(f64::from(minutes) * 60.0 + seconds)
}

#[derive(Clone)]
enum Progress {
    /// To be asked for at this time.
    Due(Instant),
    Loading,
    /// `None` if there are none.
    Done(Option<Arc<Song>>),
}

/// Follows the current song and decides what to show.
pub struct Follower {
    on: bool,
    /// In seconds. Positive shows the lines later.
    delay: f64,
    track: Option<Track>,
    progress: Progress,
    failures: u32,
    known: Vec<(Track, Option<Arc<Song>>)>,
}

impl Default for Follower {
    fn default() -> Self {
        Self {
            on: false,
            delay: 0.0,
            track: None,
            progress: Progress::Done(None),
            failures: 0,
            known: Vec::new(),
        }
    }
}

impl Follower {
    pub fn set(&mut self, on: bool, delay: f32) {
        self.on = on;
        // Whoever looks it up is told to stop, so it has to be asked for again.
        if !on && matches!(self.progress, Progress::Loading) {
            self.progress = Progress::Due(Instant::now());
        }
        self.delay = f64::from(delay);
    }

    pub fn read(&mut self, current: Option<&Snapshot>, now: Instant) {
        let Some(track) = current.and_then(|snapshot| snapshot.track.as_ref()) else {
            return;
        };
        let is_same = self.track.as_ref().is_some_and(|old| old.is_same(track));
        let was_unsure = self
            .track
            .as_ref()
            .is_some_and(|old| old.duration.is_zero() && !track.duration.is_zero());
        if is_same && !was_unsure {
            return;
        }
        self.track = Some(track.clone());
        self.failures = 0;
        let known = self.known.iter().find(|(known, _)| {
            // Without the length another recording may have been taken for this one.
            known.is_same(track) && (!known.duration.is_zero() || track.duration.is_zero())
        });
        self.progress = match known {
            Some((_, song)) => Progress::Done(song.clone()),
            _ if track.title.is_empty() => Progress::Done(None),
            _ => Progress::Due(now + PAUSE_BEFORE_ASKING),
        };
    }

    /// The song to look up now, if any. Answer with `loaded`.
    pub fn next_load(&mut self, now: Instant) -> Option<Track> {
        match self.progress {
            Progress::Due(at) if self.on && at <= now => {
                self.progress = Progress::Loading;
                self.track.clone()
            }
            _ => None,
        }
    }

    pub fn loaded(&mut self, track: &Track, result: Result<Option<Song>, Failure>, now: Instant) {
        // An answer for a song that is over is still worth keeping.
        let is_wanted = self.track.as_ref() == Some(track);
        let song = match result {
            Ok(song) => song.map(Arc::new),
            Err(Failure::Permanent(_)) => None,
            Err(Failure::Temporary(_)) => {
                if is_wanted {
                    let pause = FIRST_RETRY.saturating_mul(2u32.saturating_pow(self.failures));
                    self.failures += 1;
                    self.progress = Progress::Due(now + pause.min(LONGEST_RETRY));
                }
                return;
            }
        };
        self.known.retain(|(known, _)| !known.is_same(track));
        self.known.insert(0, (track.clone(), song.clone()));
        self.known.truncate(MOST_KNOWN);
        if is_wanted {
            self.progress = Progress::Done(song);
        }
    }

    pub fn verse(&self, current: Option<&Snapshot>, now: Instant) -> Option<Verse> {
        let (song, snapshot) = self.showing(current)?;
        song.verse_at(self.seconds(snapshot, now))
    }

    /// When to look again if nothing happens before.
    pub fn next_change(&self, current: Option<&Snapshot>, now: Instant) -> Option<Instant> {
        let due = match self.progress {
            Progress::Due(at) if self.on => Some(at),
            _ => None,
        };
        due.or_else(|| {
            let (song, snapshot) = self.showing(current)?;
            let duration = snapshot.track.as_ref()?.duration;
            let has_ended = !duration.is_zero() && snapshot.position_at(now) >= duration;
            if snapshot.state != PlayState::Playing || has_ended {
                return None;
            }
            let rate = if snapshot.rate.is_finite() && snapshot.rate > 0.0 {
                snapshot.rate
            } else {
                1.0
            };
            let wait = song.until_next(self.seconds(snapshot, now))? / rate;
            // Not at once, however the numbers were rounded.
            Some(now + Duration::try_from_secs_f64(wait.max(0.01)).ok()?)
        })
    }

    fn showing<'a>(&'a self, current: Option<&'a Snapshot>) -> Option<(&'a Song, &'a Snapshot)> {
        let snapshot = current.filter(|snapshot| snapshot.state != PlayState::Stopped)?;
        let is_same = snapshot
            .track
            .as_ref()
            .zip(self.track.as_ref())
            .is_some_and(|(new, own)| new.is_same(own));
        match &self.progress {
            Progress::Done(Some(song)) if self.on && is_same => Some((song, snapshot)),
            _ => None,
        }
    }

    fn seconds(&self, snapshot: &Snapshot, now: Instant) -> f64 {
        snapshot.position_at(now).as_secs_f64() + LEAD - self.delay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INVENTED: &str = "[ar:The Invented]\n[00:10.00] Paper lanterns\n\
        [00:14.50]drifting <00:15.00>down the <00:16.10>stairs\n[00:18.00]\n[00:19.00] every window\n\
        [00:22.00]\n[00:40.00][01:00.00] a little light\n[01:05.00] \n";

    fn song() -> Song {
        Song::parse(INVENTED).expect("a song")
    }

    fn at(seconds: f64) -> Option<(String, String, String)> {
        let verse = song().verse_at(seconds)?;
        Some((verse.before, verse.line, verse.after))
    }

    fn three(a: &str, b: &str, c: &str) -> Option<(String, String, String)> {
        Some((a.into(), b.into(), c.into()))
    }

    #[test]
    fn lines_come_at_their_times() {
        assert_eq!(song().len(), 5);
        assert_eq!(at(0.0), three("", NOTE, "Paper lanterns"));
        assert_eq!(
            at(10.0),
            three(NOTE, "Paper lanterns", "drifting down the stairs")
        );
        // The short break after this line is left out, the long one after the next is not.
        assert_eq!(
            at(18.5),
            three("Paper lanterns", "drifting down the stairs", "every window")
        );
        assert_eq!(at(30.0), three("every window", NOTE, "a little light"));
        // Two times on one line.
        assert_eq!(at(45.0), three(NOTE, "a little light", "a little light"));
        assert_eq!(at(64.0), three("a little light", "a little light", ""));
        assert_eq!(at(65.0), None);
        assert_eq!(at(1e9), None);
        assert_eq!(at(-5.0), three("", NOTE, "Paper lanterns"));
    }

    #[test]
    fn the_next_line_is_announced() {
        assert_eq!(song().until_next(4.0), Some(6.0));
        assert_eq!(song().until_next(-1.0), Some(11.0));
        assert_eq!(song().until_next(65.0), None);
    }

    #[test]
    fn odd_files_do_no_harm() {
        for text in [
            "",
            "plain words",
            "[00:10.00]",
            "[ar:x]\n[length: 03:00]",
            "[99999999999:00]x",
            "[-1:00]x",
            "[1:-2]x",
            "[a:b]x",
            "[00:1e5]x",
        ] {
            assert_eq!(Song::parse(text), None, "{text}");
        }
        let long = "[00:01.00]x\n".repeat(MOST_LINES + 5);
        assert_eq!(Song::parse(&long), None);
        // Starts at once, uses the other separators, is out of order and has another language.
        let text = "\u{feff}[00:05:50] b < c <3\n[0:00]a\n[00:05.50]autre";
        let song = Song::parse(text).expect("a song");
        let lines = [(0.0, "a"), (5.5, "b < c <3"), (15.5, "")];
        assert_eq!(song.0, lines.map(|(time, words)| (time, words.to_string())));
    }

    fn track(title: &str, seconds: u64) -> Track {
        Track {
            title: title.into(),
            artists: "The Invented".into(),
            album: String::new(),
            duration: Duration::from_secs(seconds),
        }
    }

    fn snapshot(state: PlayState, title: &str, position: f64, read_at: Instant) -> Snapshot {
        Snapshot {
            state,
            track: Some(track(title, 100)),
            position: Duration::from_secs_f64(position),
            ..Snapshot::stopped(read_at)
        }
    }

    fn after(start: Instant, seconds: f64) -> Instant {
        start + Duration::from_secs_f64(seconds)
    }

    fn following(start: Instant) -> (Follower, Snapshot) {
        let playing = snapshot(PlayState::Playing, "one", 0.0, start);
        let mut follower = Follower::default();
        follower.set(true, 0.0);
        follower.read(Some(&playing), start);
        assert_eq!(follower.next_load(start), None, "asked at once");
        let due = follower.next_change(Some(&playing), start).expect("due");
        let asked = follower.next_load(due).expect("asked");
        assert_eq!(follower.next_load(due), None, "asked twice");
        follower.loaded(&asked, Ok(Some(song())), due);
        (follower, playing)
    }

    #[test]
    fn the_line_follows_the_song() {
        let start = Instant::now();
        let (mut follower, playing) = following(start);
        let line = |follower: &Follower, snapshot: &Snapshot, seconds| {
            let verse = follower.verse(Some(snapshot), after(start, seconds));
            verse.map(|verse| verse.line)
        };
        assert_eq!(line(&follower, &playing, 9.0).as_deref(), Some(NOTE));
        let now = after(start, 9.0);
        let next = follower.next_change(Some(&playing), now).expect("a time");
        let wait = (next - now).as_secs_f64();
        assert!((wait - (1.0 - LEAD)).abs() < 1e-6, "{wait}");
        assert_eq!(
            line(&follower, &playing, 9.8).as_deref(),
            Some("Paper lanterns")
        );
        follower.set(true, 1.0);
        assert_eq!(line(&follower, &playing, 9.8).as_deref(), Some(NOTE));

        // At rest the line stays, and nothing has to be done.
        let paused = snapshot(PlayState::Paused, "one", 12.0, start);
        assert_eq!(
            line(&follower, &paused, 50.0).as_deref(),
            Some("Paper lanterns")
        );
        assert_eq!(follower.next_change(Some(&paused), now), None);
        // Past its end a player may stay for a moment.
        let long_after = after(start, 200.0);
        assert_eq!(follower.next_change(Some(&playing), long_after), None);

        let stopped = snapshot(PlayState::Stopped, "one", 12.0, start);
        assert_eq!(line(&follower, &stopped, 0.0), None);
        assert_eq!(follower.verse(None, start), None);
        follower.set(false, 0.0);
        assert_eq!(line(&follower, &playing, 9.8), None);
    }

    #[test]
    fn nothing_is_asked_while_switched_off() {
        let start = Instant::now();
        let playing = snapshot(PlayState::Playing, "one", 0.0, start);
        let mut follower = Follower::default();
        follower.read(Some(&playing), start);
        let later = after(start, 10.0);
        assert_eq!(follower.next_load(later), None);
        assert_eq!(follower.next_change(Some(&playing), later), None);
        follower.set(true, 0.0);
        assert_eq!(follower.next_load(later), Some(track("one", 100)));
    }

    #[test]
    fn a_song_is_only_looked_up_once() {
        let start = Instant::now();
        let (mut follower, first) = following(start);
        let second = snapshot(PlayState::Playing, "two", 0.0, start);
        follower.read(Some(&second), start);
        assert_eq!(follower.verse(Some(&second), start), None);
        let later = after(start, 5.0);
        let asked = follower.next_load(later).expect("asked");
        // Back before the answer has come, which is kept for later.
        follower.read(Some(&first), later);
        assert!(follower.verse(Some(&first), later).is_some());
        follower.loaded(&asked, Ok(None), later);
        assert!(follower.verse(Some(&first), later).is_some());
        follower.read(Some(&second), later);
        assert_eq!(follower.next_load(after(start, 60.0)), None);
    }

    #[test]
    fn passing_trouble_is_tried_again_and_other_trouble_is_not() {
        let start = Instant::now();
        let playing = snapshot(PlayState::Playing, "one", 0.0, start);
        let mut follower = Follower::default();
        follower.set(true, 0.0);
        follower.read(Some(&playing), start);
        let mut now = after(start, 5.0);
        for wait in [5.0, 10.0, 20.0] {
            let asked = follower.next_load(now).expect("asked");
            follower.loaded(&asked, Err(Failure::Temporary("busy".into())), now);
            assert_eq!(
                follower.next_change(Some(&playing), now),
                Some(after(now, wait))
            );
            now = after(now, wait);
        }
        let asked = follower.next_load(now).expect("asked");
        follower.loaded(&asked, Err(Failure::Permanent("no".into())), now);
        assert_eq!(follower.next_load(after(now, 1000.0)), None);
    }

    #[test]
    fn a_length_that_comes_late_leads_to_a_second_look() {
        let start = Instant::now();
        let mut playing = snapshot(PlayState::Playing, "one", 0.0, start);
        playing.track = Some(track("one", 0));
        let mut follower = Follower::default();
        follower.set(true, 0.0);
        follower.read(Some(&playing), start);
        let later = after(start, 5.0);
        let asked = follower.next_load(later).expect("asked");
        // Even with an answer, as it may be for another recording.
        let song = Song::parse("[00:01.00] steam");
        follower.loaded(&asked, Ok(song), later);
        playing.track = Some(track("one", 100));
        follower.read(Some(&playing), later);
        assert_eq!(
            follower.next_load(after(start, 9.0)),
            Some(track("one", 100))
        );
    }

    #[test]
    fn switched_off_while_asking_it_asks_again_later() {
        let start = Instant::now();
        let mut follower = Follower::default();
        follower.set(true, 0.0);
        follower.read(
            Some(&snapshot(PlayState::Playing, "one", 0.0, start)),
            start,
        );
        let later = after(start, 5.0);
        assert!(follower.next_load(later).is_some());
        follower.set(false, 0.0);
        assert_eq!(follower.next_load(later), None);
        follower.set(true, 0.0);
        assert!(follower.next_load(later).is_some());
    }
}
