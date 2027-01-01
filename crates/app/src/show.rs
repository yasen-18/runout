//! Turns player readings into what the room shows. No threads, windows or network here.

use std::sync::Arc;
use std::time::{Duration, Instant};

use runout_players::spin::Spin;
use runout_players::{Art, PlayState, Reading, SourceId, Track};
use runout_scene::{Look, Picture, State};

use crate::art::Failure;

const MOST_RECENT: usize = 5;

/// How long a new track may go without its best cover before the next best is used. Spotifast's
/// media session usually has the picture within a moment, which saves a download. After starting
/// it also takes a moment until the media sessions are known at all.
const PATIENCE: Duration = Duration::from_millis(1500);

const FIRST_RETRY: Duration = Duration::from_secs(2);
const LONGEST_RETRY: Duration = Duration::from_secs(300);

/// A picture that has been on the stand.
#[derive(Clone)]
struct Cover {
    art: Art,
    /// The first track it was shown for.
    track: Track,
    picture: Arc<Picture>,
}

/// The cover chosen for the current track.
struct Chosen {
    art: Art,
    progress: Progress,
    failures: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Progress {
    /// To be loaded at this time.
    Due(Instant),
    Loading,
    Shown,
    /// Not worth trying again.
    Failed,
}

pub struct Show {
    started: Instant,
    spin: Spin,
    track: Option<Track>,
    track_since: Instant,
    /// The best cover on offer for the track, and whether to use it without waiting for better.
    offer: (Art, bool),
    chosen: Option<Chosen>,
    on_stand: Option<Cover>,
    recent: Vec<Cover>,
    animations: bool,
    energy_saver: bool,
    look: Look,
    show_text: bool,
    hide_cover_while_paused: bool,
}

impl Show {
    pub fn new(now: Instant, animations: bool) -> Self {
        Self {
            started: now,
            spin: Spin::default(),
            track: None,
            track_since: now,
            offer: (Art::None, false),
            chosen: None,
            on_stand: None,
            recent: Vec::new(),
            animations,
            energy_saver: false,
            look: Look::default(),
            show_text: true,
            hide_cover_while_paused: false,
        }
    }

    pub fn set_look(&mut self, look: Look) {
        self.look = look;
    }

    pub fn look(&self) -> &Look {
        &self.look
    }

    pub fn set_show_text(&mut self, on: bool) {
        self.show_text = on;
    }

    pub fn set_hide_cover_while_paused(&mut self, on: bool) {
        self.hide_cover_while_paused = on;
    }

    /// The cover of the current track, also while the room hides it.
    pub fn cover_on_stand(&self) -> Option<&Arc<Picture>> {
        self.on_stand.as_ref().map(|cover| &cover.picture)
    }

    pub fn set_animations(&mut self, on: bool) {
        self.animations = on;
    }

    pub fn set_energy_saver(&mut self, on: bool) {
        self.energy_saver = on;
    }

    /// `all` are the readings of every player, for covers that one has and another lacks.
    pub fn read(&mut self, current: Option<&Reading>, all: &[Reading], now: Instant) {
        let state = current.map_or(PlayState::Stopped, |reading| reading.snapshot.state);
        self.spin.update(state, now);
        // Without a track the last record stays where it is.
        let Some(reading) = current else { return };
        let Some(track) = &reading.snapshot.track else {
            return;
        };
        let is_new = !self.track.as_ref().is_some_and(|old| old.is_same(track));
        if is_new {
            if self.track.is_some() {
                self.spin.track_changed(now);
            }
            self.track_since = now;
            self.chosen = None;
        }
        self.track = Some(track.clone());
        let sessions_known = now >= self.started + PATIENCE;
        self.offer = offer(reading, track, all, sessions_known);
        self.choose(now);
    }

    /// The cover to load now, if any. Answer with `loaded`.
    pub fn next_load(&mut self, now: Instant) -> Option<Art> {
        self.choose(now);
        let chosen = self.chosen.as_mut()?;
        match chosen.progress {
            Progress::Due(at) if at <= now => {
                chosen.progress = Progress::Loading;
                Some(chosen.art.clone())
            }
            _ => None,
        }
    }

    pub fn loaded(&mut self, art: &Art, result: Result<Arc<Picture>, Failure>, now: Instant) {
        let Some(chosen) = &mut self.chosen else {
            return;
        };
        if chosen.art != *art || chosen.progress != Progress::Loading {
            // For a track that is over.
            return;
        }
        let picture = match result {
            Ok(picture) => {
                chosen.progress = Progress::Shown;
                Some(picture)
            }
            Err(Failure::Permanent(_)) => {
                chosen.progress = Progress::Failed;
                None
            }
            Err(Failure::Temporary(_)) => {
                chosen.progress = Progress::Due(now + retry_delay(chosen.failures));
                chosen.failures += 1;
                None
            }
        };
        let cover = picture.map(|picture| self.cover(art.clone(), picture));
        // Without a picture the last track's cover would be wrong, so plain paper takes its place.
        self.put_on_stand(cover);
    }

    /// When to call `next_load` and `state` again if nothing happens before.
    pub fn next_change(&self, now: Instant) -> Option<Instant> {
        let cover = match &self.chosen {
            Some(chosen) => match chosen.progress {
                Progress::Due(at) => Some(at),
                _ => None,
            },
            None => self.track.as_ref().map(|_| self.track_since + PATIENCE),
        };
        self.spin.next_change(now).into_iter().chain(cover).min()
    }

    pub fn state(&self, now: Instant) -> State {
        let track = self.track.clone().unwrap_or_default();
        let spinning = self.spin.is_spinning(now);
        // The room fades to plain paper, as it does for a track without a cover.
        let hidden = self.hide_cover_while_paused && !spinning;
        State {
            spinning,
            cover: self.cover_on_stand().filter(|_| !hidden).cloned(),
            recent: self.recent.iter().map(|c| c.picture.clone()).collect(),
            title: track.title,
            artist: track.artists,
            animate: self.animations,
            drift_light: !self.energy_saver,
            look: self.look.clone(),
            show_text: self.show_text,
            // Added by the director.
            ..State::default()
        }
    }

    fn choose(&mut self, now: Instant) {
        if self.track.is_none() {
            return;
        }
        let (art, at_once) = &self.offer;
        match &self.chosen {
            Some(chosen) if chosen.art == *art => return,
            // The same cover from elsewhere is not worth a fade. Another one from the same place
            // is: media sessions can announce a track before its picture.
            Some(chosen)
                if chosen.progress == Progress::Shown && !is_same_kind(&chosen.art, art) =>
            {
                return;
            }
            _ => {}
        }
        if !at_once && now < self.track_since + PATIENCE {
            return;
        }
        let art = art.clone();
        let known = self.find_known(&art);
        let progress = if known.is_some() {
            Progress::Shown
        } else if art == Art::None {
            Progress::Failed
        } else {
            Progress::Due(now)
        };
        if progress != Progress::Due(now) {
            self.put_on_stand(known);
        }
        self.chosen = Some(Chosen {
            art,
            progress,
            failures: 0,
        });
    }

    fn cover(&self, art: Art, picture: Arc<Picture>) -> Cover {
        Cover {
            art,
            track: self.track.clone().unwrap_or_default(),
            picture,
        }
    }

    /// A picture that was loaded before and is still in memory.
    fn find_known(&self, art: &Art) -> Option<Cover> {
        if *art == Art::None {
            return None;
        }
        let track = self.track.as_ref()?;
        self.on_stand
            .iter()
            .chain(&self.recent)
            .find(|cover| cover.shows(art, track))
            .cloned()
    }

    /// Moves the old cover to the stack, which holds every cover once and never the current one.
    /// Only a cover of an earlier track goes there, not one that a better one of the same replaces.
    fn put_on_stand(&mut self, new: Option<Cover>) {
        let is_of_track = |cover: &Cover| {
            let track = self.track.as_ref();
            track.is_some_and(|track| has_same_cover(&cover.track, track))
        };
        let had_one = self.on_stand.as_ref().is_some_and(is_of_track);
        if had_one && new.is_none() {
            return;
        }
        if let Some(new) = &new {
            self.recent.retain(|cover| !cover.is_same(new));
        }
        let old = std::mem::replace(&mut self.on_stand, new);
        let Some(old) = old else { return };
        if had_one || self.on_stand.as_ref().is_some_and(|new| new.is_same(&old)) {
            return;
        }
        self.recent.retain(|cover| !cover.is_same(&old));
        self.recent.insert(0, old);
        self.recent.truncate(MOST_RECENT);
    }
}

impl Cover {
    fn is_same(&self, other: &Cover) -> bool {
        Arc::ptr_eq(&self.picture, &other.picture) || self.shows(&other.art, &other.track)
    }

    /// The web and a media session deliver one cover as different files, so between those the
    /// album has to do. Within one of them the file decides, as an album can have several covers.
    fn shows(&self, art: &Art, track: &Track) -> bool {
        if is_same_kind(&self.art, art) {
            self.art == *art
        } else {
            let own = &self.track;
            !track.album.is_empty() && own.album == track.album && own.artists == track.artists
        }
    }
}

fn is_same_kind(a: &Art, b: &Art) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
}

/// The best cover for the reading's track, and whether nothing better can be expected.
fn offer(reading: &Reading, track: &Track, all: &[Reading], sessions_known: bool) -> (Art, bool) {
    let own = &reading.snapshot.art;
    if reading.source != SourceId::Spotifast {
        return (own.clone(), *own != Art::None);
    }
    // Spotifast's command gives an address; its media session has the picture itself.
    let session = all
        .iter()
        .find(|other| other.source.is_spotifast_session())
        .map(|other| &other.snapshot);
    if let Some(session) = session
        && matches!(session.art, Art::Embedded(_))
        && session
            .track
            .as_ref()
            .is_some_and(|its| has_same_cover(its, track))
    {
        return (session.art.clone(), true);
    }
    let at_once = match own {
        Art::None => false,
        Art::Web(_) => sessions_known && session.is_none(),
        Art::LocalFile(_) | Art::Embedded(_) | Art::Branded(_) => true,
    };
    (own.clone(), at_once)
}

/// Like `Track::is_same`, but the two ways of asking Spotifast may list several artists differently.
fn has_same_cover(a: &Track, b: &Track) -> bool {
    let a = Track {
        artists: b.artists.clone(),
        ..a.clone()
    };
    a.is_same(b)
}

fn retry_delay(failures: u32) -> Duration {
    FIRST_RETRY
        .saturating_mul(2u32.saturating_pow(failures))
        .min(LONGEST_RETRY)
}

/// Whether both states look the same, so that there is no reason to draw.
pub fn looks_same(a: &State, b: &State) -> bool {
    let same = |a: &Arc<Picture>, b: &Arc<Picture>| Arc::ptr_eq(a, b);
    let same_cover = match (&a.cover, &b.cover) {
        (Some(a), Some(b)) => same(a, b),
        (None, None) => true,
        _ => false,
    };
    same_cover
        && a.recent.len() == b.recent.len()
        && a.recent.iter().zip(&b.recent).all(|(a, b)| same(a, b))
        && (a.spinning, a.animate, a.drift_light) == (b.spinning, b.animate, b.drift_light)
        && (&a.title, &a.artist) == (&b.title, &b.artist)
        && a.show_text == b.show_text
        && (&a.note, a.turned) == (&b.note, b.turned)
        && (a.volume, a.knob_lit, a.lamp_on) == (b.volume, b.knob_lit, b.lamp_on)
        && a.lyrics == b.lyrics
        && a.lyrics_style == b.lyrics_style
        && a.look == b.look
}

#[cfg(test)]
mod tests {
    use super::*;
    use PlayState::{Paused, Playing};
    use runout_players::Snapshot;

    fn web(name: &str) -> Art {
        Art::Web(format!("https://example.invalid/{name}"))
    }

    fn embedded(name: &str) -> Art {
        Art::Embedded(name.as_bytes().into())
    }

    fn reading(source: SourceId, state: PlayState, title: &str, art: Art) -> Reading {
        Reading {
            source,
            snapshot: Snapshot {
                state,
                track: Some(Track {
                    title: title.into(),
                    artists: "The Invented".into(),
                    album: format!("Album of {title}"),
                    duration: Duration::from_secs(200),
                }),
                art,
                ..Snapshot::stopped(Instant::now())
            },
        }
    }

    fn cli(title: &str, art: Art) -> Reading {
        reading(SourceId::Spotifast, Playing, title, art)
    }

    fn session(title: &str, art: Art) -> Reading {
        let id = SourceId::MediaSession("spotifast.exe".into());
        reading(id, Playing, title, art)
    }

    fn picture() -> Arc<Picture> {
        Arc::new(Picture::new(1, 1, vec![0; 4]).expect("one pixel"))
    }

    /// A show and its clock, with the first of the readings as the current one.
    struct Stage {
        show: Show,
        now: Instant,
    }

    impl Stage {
        fn new() -> Self {
            let now = Instant::now();
            Self {
                show: Show::new(now, true),
                now: now + PATIENCE,
            }
        }

        fn read(&mut self, all: &[Reading]) {
            self.show.read(all.first(), all, self.now);
        }

        fn wait(&mut self, time: Duration) {
            self.now += time;
        }

        fn next_load(&mut self) -> Option<Art> {
            self.show.next_load(self.now)
        }

        fn state(&self) -> State {
            self.show.state(self.now)
        }

        fn load(&mut self, art: &Art) -> Arc<Picture> {
            assert_eq!(self.next_load().as_ref(), Some(art));
            let picture = picture();
            self.show.loaded(art, Ok(picture.clone()), self.now);
            picture
        }

        fn fail(&mut self, failure: Failure) {
            let art = self.next_load().expect("something to load");
            self.show.loaded(&art, Err(failure), self.now);
        }

        /// Plays a track whose cover is `art`, and returns the picture.
        fn play(&mut self, title: &str, art: Art) -> Arc<Picture> {
            self.read(&[cli(title, art.clone())]);
            self.load(&art)
        }

        fn shows(&self, cover: Option<&Arc<Picture>>, recent: &[&Arc<Picture>]) -> bool {
            let state = self.state();
            let wanted = State {
                cover: cover.cloned(),
                recent: recent.iter().map(|cover| (*cover).clone()).collect(),
                ..state.clone()
            };
            looks_same(&state, &wanted)
        }
    }

    #[test]
    fn the_sessions_own_picture_saves_the_download() {
        let mut stage = Stage::new();
        stage.read(&[cli("A", web("a")), session("A", embedded("a"))]);
        assert_eq!(stage.next_load(), Some(embedded("a")));

        let mut other_artists = session("B", embedded("b"));
        if let Some(track) = &mut other_artists.snapshot.track {
            track.artists = "The Invented & Friends".into();
        }
        stage.read(&[cli("B", web("b")), other_artists]);
        assert_eq!(stage.next_load(), Some(embedded("b")));
    }

    #[test]
    fn a_session_that_lags_behind_gets_a_moment() {
        let mut stage = Stage::new();
        stage.read(&[cli("B", web("b")), session("A", embedded("a"))]);
        assert_eq!(stage.next_load(), None);
        let due = stage.show.next_change(stage.now);
        assert_eq!(due, Some(stage.now + PATIENCE));
        stage.wait(PATIENCE / 2);
        stage.read(&[cli("B", web("b")), session("B", embedded("b"))]);
        assert_eq!(stage.next_load(), Some(embedded("b")));
    }

    #[test]
    fn right_after_starting_the_session_may_still_be_unknown() {
        let mut stage = Stage::new();
        stage.now = stage.show.started;
        stage.read(&[cli("A", web("a"))]);
        assert_eq!(stage.next_load(), None);
        stage.wait(PATIENCE / 2);
        stage.read(&[cli("A", web("a")), session("A", embedded("a"))]);
        assert_eq!(stage.next_load(), Some(embedded("a")));
    }

    #[test]
    fn a_session_without_the_picture_leads_to_the_web() {
        let mut stage = Stage::new();
        stage.read(&[cli("A", web("a")), session("A", Art::None)]);
        assert_eq!(stage.next_load(), None);
        stage.wait(PATIENCE);
        assert_eq!(stage.next_load(), Some(web("a")));
        assert_eq!(stage.next_load(), None);
        assert_eq!(stage.show.next_change(stage.now), None);
    }

    #[test]
    fn no_session_or_a_local_file_needs_no_wait() {
        let mut stage = Stage::new();
        stage.read(&[cli("A", web("a"))]);
        assert_eq!(stage.next_load(), Some(web("a")));
        let file = Art::LocalFile("C:\\b.jpg".into());
        stage.read(&[cli("B", file.clone()), session("B", Art::None)]);
        assert_eq!(stage.next_load(), Some(file));
    }

    #[test]
    fn the_old_cover_stays_until_the_new_one_is_there() {
        let mut stage = Stage::new();
        let a = stage.play("A", web("a"));
        stage.read(&[cli("B", web("b"))]);
        assert!(stage.shows(Some(&a), &[]));
        assert_eq!(stage.state().title, "B");
        let b = stage.load(&web("b"));
        assert!(stage.shows(Some(&b), &[&a]));
    }

    #[test]
    fn a_picture_that_comes_too_late_is_dropped() {
        let mut stage = Stage::new();
        stage.read(&[cli("A", web("a"))]);
        assert_eq!(stage.next_load(), Some(web("a")));
        let b = stage.play("B", web("b"));
        stage.show.loaded(&web("a"), Ok(picture()), stage.now);
        assert!(stage.shows(Some(&b), &[]));
    }

    #[test]
    fn five_different_covers_are_remembered() {
        let mut stage = Stage::new();
        let covers: Vec<_> = ["a", "b", "c", "d", "e", "f", "g"]
            .map(|name| stage.play(name, web(name)))
            .into();
        let [_, b, c, d, e, f, g] = &covers[..] else {
            panic!("seven covers")
        };
        assert!(stage.shows(Some(g), &[f, e, d, c, b]));
        // An old one comes back from memory and leaves the stack.
        stage.read(&[cli("d", web("d"))]);
        assert_eq!(stage.next_load(), None);
        assert!(stage.shows(Some(d), &[g, f, e, c, b]));
    }

    #[test]
    fn tracks_of_one_album_share_one_cover() {
        let mut stage = Stage::new();
        let a = stage.play("A", web("same"));
        stage.read(&[cli("B", web("same"))]);
        assert_eq!(stage.next_load(), None);
        assert!(stage.shows(Some(&a), &[]));
    }

    #[test]
    fn the_same_cover_from_elsewhere_changes_nothing() {
        let mut stage = Stage::new();
        let a = stage.play("A", web("a"));
        stage.read(&[cli("A", web("a")), session("A", embedded("a"))]);
        assert_eq!(stage.next_load(), None);
        // Nor does it count as a second one when the track is played again.
        let b = stage.play("B", web("b"));
        stage.read(&[cli("A", web("a")), session("A", embedded("a"))]);
        assert_eq!(stage.next_load(), None);
        assert!(stage.shows(Some(&a), &[&b]));
        // Closing the media session does not start a download.
        stage.read(&[cli("A", web("a"))]);
        assert_eq!(stage.next_load(), None);
    }

    #[test]
    fn a_picture_announced_after_its_title_replaces_the_stale_one() {
        let mut stage = Stage::new();
        stage.read(&[cli("A", web("a")), session("A", embedded("a"))]);
        let a = stage.load(&embedded("a"));
        stage.read(&[cli("B", web("b")), session("B", embedded("a"))]);
        assert_eq!(stage.next_load(), None);
        assert!(stage.shows(Some(&a), &[]));
        stage.read(&[cli("B", web("b")), session("B", embedded("b"))]);
        let b = stage.load(&embedded("b"));
        assert!(stage.shows(Some(&b), &[&a]));
    }

    #[test]
    fn a_song_never_puts_its_own_cover_into_the_stack() {
        // A better picture of the first song after the start.
        let mut stage = Stage::new();
        stage.read(&[session("A", embedded("small"))]);
        stage.load(&embedded("small"));
        stage.read(&[session("A", embedded("large"))]);
        let a = stage.load(&embedded("large"));
        assert!(stage.shows(Some(&a), &[]));
        // One that cannot be loaded changes nothing.
        stage.read(&[session("A", embedded("bad"))]);
        stage.fail(Failure::Permanent("cannot read the picture".into()));
        assert!(stage.shows(Some(&a), &[]));

        // The media session stands in for the command, and lists the artists differently.
        let b = stage.play("B", web("b"));
        assert!(stage.shows(Some(&b), &[&a]));
        let mut other_artists = session("B", embedded("b"));
        if let Some(track) = &mut other_artists.snapshot.track {
            track.artists = "The Invented & Friends".into();
        }
        stage.read(&[other_artists]);
        let b = stage.load(&embedded("b"));
        assert!(stage.shows(Some(&b), &[&a]));

        // The next song puts it there as always.
        let c = stage.play("C", web("c"));
        assert!(stage.shows(Some(&c), &[&b, &a]));
    }

    #[test]
    fn failed_downloads_show_paper_and_are_tried_again_ever_later() {
        let mut stage = Stage::new();
        let a = stage.play("A", web("a"));
        stage.read(&[cli("B", web("b"))]);
        for seconds in [2, 4, 8, 16, 32, 64, 128, 256, 300, 300] {
            stage.fail(Failure::Temporary("offline".into()));
            assert!(stage.shows(None, &[&a]));
            let due = stage.now + Duration::from_secs(seconds);
            assert_eq!(stage.show.next_change(stage.now), Some(due));
            assert_eq!(stage.next_load(), None);
            stage.now = due;
        }
        let b = stage.load(&web("b"));
        assert!(stage.shows(Some(&b), &[&a]));
    }

    #[test]
    fn a_hopeless_cover_is_not_tried_again_but_a_better_one_is_used() {
        let mut stage = Stage::new();
        stage.read(&[cli("A", web("a"))]);
        stage.fail(Failure::Permanent("not found".into()));
        assert_eq!(stage.show.next_change(stage.now), None);
        stage.wait(Duration::from_secs(1000));
        stage.read(&[cli("A", web("a"))]);
        assert_eq!(stage.next_load(), None);
        stage.read(&[cli("A", web("a")), session("A", embedded("a"))]);
        stage.load(&embedded("a"));
    }

    #[test]
    fn a_track_without_any_cover_gets_paper() {
        let mut stage = Stage::new();
        let a = stage.play("A", web("a"));
        stage.read(&[cli("B", Art::None)]);
        assert!(stage.shows(Some(&a), &[]));
        stage.wait(PATIENCE);
        assert_eq!(stage.next_load(), None);
        assert!(stage.shows(None, &[&a]));
        assert_eq!(stage.show.next_change(stage.now), None);
    }

    /// Spotifast pauses for up to 0.85 s while the next track loads.
    #[test]
    fn the_record_turns_on_while_the_next_track_loads() {
        let start = Instant::now();
        let mut show = Show::new(start, true);
        let at = |ms| start + Duration::from_millis(ms);
        let mut read = |state, title, now| {
            let reading = reading(SourceId::Spotifast, state, title, Art::None);
            show.read(Some(&reading), std::slice::from_ref(&reading), now);
            show.state(now + Duration::from_millis(840)).spinning
        };
        assert!(read(PlayState::Playing, "One", at(0)));
        assert!(read(PlayState::Paused, "Two", at(60_000)));
        assert!(read(PlayState::Playing, "Two", at(60_850)));
        assert!(!read(PlayState::Paused, "Two", at(90_000)));
    }

    #[test]
    fn paused_stopped_or_closed_the_record_stays_and_stops() {
        for rest in [
            vec![reading(SourceId::Spotifast, Paused, "A", web("a"))],
            vec![Reading {
                source: SourceId::Spotifast,
                snapshot: Snapshot::stopped(Instant::now()),
            }],
            vec![],
        ] {
            let mut stage = Stage::new();
            let a = stage.play("A", web("a"));
            assert!(stage.state().spinning);
            stage.read(&rest);
            let stop = stage.show.next_change(stage.now).expect("a wait");
            assert!(stage.state().spinning);
            stage.now = stop;
            assert!(!stage.state().spinning);
            assert!(stage.shows(Some(&a), &[]));
            assert_eq!(stage.state().title, "A");
            assert_eq!(stage.show.next_change(stage.now), None);
        }
    }

    #[test]
    fn windows_settings_reach_the_room() {
        let mut stage = Stage::new();
        assert!(stage.state().animate && stage.state().drift_light);
        stage.show.set_animations(false);
        stage.show.set_energy_saver(true);
        assert!(!stage.state().animate && !stage.state().drift_light);
    }

    #[test]
    fn playing_on_does_not_change_the_look() {
        let mut stage = Stage::new();
        stage.play("A", web("a"));
        let before = stage.state();
        stage.wait(Duration::from_secs(5));
        stage.read(&[cli("A", web("a"))]);
        assert!(looks_same(&before, &stage.state()));
        stage.show.set_energy_saver(true);
        assert!(!looks_same(&before, &stage.state()));
    }

    #[test]
    fn a_hidden_cover_comes_back_with_the_music() {
        let mut stage = Stage::new();
        let a = stage.play("A", web("a"));
        stage.show.set_hide_cover_while_paused(true);
        assert!(stage.shows(Some(&a), &[]));
        stage.read(&[reading(SourceId::Spotifast, Paused, "A", web("a"))]);
        assert!(stage.shows(Some(&a), &[]), "a short pause hides nothing");
        stage.now = stage.show.next_change(stage.now).expect("a wait");
        assert!(stage.shows(None, &[]));
        assert!(
            stage
                .show
                .cover_on_stand()
                .is_some_and(|c| Arc::ptr_eq(c, &a))
        );
        stage.show.set_hide_cover_while_paused(false);
        assert!(stage.shows(Some(&a), &[]));
        stage.show.set_hide_cover_while_paused(true);
        stage.read(&[cli("A", web("a"))]);
        assert!(stage.shows(Some(&a), &[]));
    }

    #[test]
    fn choices_about_the_room_are_a_reason_to_draw() {
        let mut stage = Stage::new();
        let before = stage.state();
        stage.show.set_show_text(false);
        assert!(!looks_same(&before, &stage.state()));
        let before = stage.state();
        stage.show.set_look(Look {
            size: 0.8,
            ..Look::default()
        });
        assert!(!looks_same(&before, &stage.state()));
    }
}
