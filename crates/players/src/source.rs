//! Several players behind one trait, and the choice of which one is shown.

use std::time::{Duration, Instant};

use crate::spin::{CHANGE_GRACE, CHANGE_WINDOW};
use crate::track::{PlayState, Snapshot};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceId {
    Spotifast,
    /// A Windows media session, by the app ID it reports.
    MediaSession(String),
}

impl SourceId {
    /// Spotifast also publishes a media session, which would otherwise show up as a second player.
    pub fn is_spotifast_session(&self) -> bool {
        matches!(self, SourceId::MediaSession(app) if app.to_ascii_lowercase().contains("spotifast"))
    }

    /// Spotify's own app, from its website or from the Microsoft Store.
    pub fn is_spotify(&self) -> bool {
        let SourceId::MediaSession(app) = self else {
            return false;
        };
        let app = app.to_ascii_lowercase();
        let program = app.rsplit(['\\', '/']).next().unwrap_or(&app);
        program == "spotify.exe" || program == "spotify" || app.starts_with("spotifyab.spotify")
    }
}

/// The player setting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Choice {
    #[default]
    Auto,
    Spotifast,
    /// Spotify's own app.
    Spotify,
    /// Any media session.
    MediaSessions,
    /// One app's media session, by app ID.
    App(String),
}

impl Choice {
    fn allows(&self, id: &SourceId, has_spotifast: bool) -> bool {
        match self {
            Choice::Auto => !(has_spotifast && id.is_spotifast_session()),
            Choice::Spotifast => *id == SourceId::Spotifast,
            Choice::Spotify => id.is_spotify(),
            Choice::MediaSessions => matches!(id, SourceId::MediaSession(_)),
            Choice::App(app) => matches!(id, SourceId::MediaSession(session) if session == app),
        }
    }
}

/// What a player can be told to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    PlayPause,
    Next,
    Previous,
    /// To this far from the start of the track.
    SeekTo(Duration),
}

#[derive(Clone, Debug)]
pub struct Reading {
    pub source: SourceId,
    pub snapshot: Snapshot,
}

/// Sent by a source's worker thread.
#[derive(Clone, Debug)]
pub enum Event {
    /// `readings` may now return something new.
    Updated,
    /// Spotifast's command was run.
    CliCall { took: Duration, outcome: String },
    /// Something went wrong that the source will retry by itself.
    Problem(String),
}

pub trait PlayerSource: Send {
    /// The latest readings, most relevant first. Never blocks on the player.
    fn readings(&self) -> Vec<Reading>;

    /// Passes a command on without waiting for the player. False if `player` is not one of its own.
    fn command(&self, player: &SourceId, command: Command) -> bool;
}

/// Picks the reading to show: an index into `candidates`, given as (source, state).
///
/// A manual choice never falls back to another player. Otherwise a playing source beats an idle
/// one, the current source is kept while it is as good as the others, and Spotifast is preferred.
pub fn select(
    choice: &Choice,
    current: Option<&SourceId>,
    candidates: &[(&SourceId, PlayState)],
) -> Option<usize> {
    let find = |wanted: &dyn Fn(&SourceId, PlayState) -> bool| {
        candidates.iter().position(|(id, state)| wanted(id, *state))
    };
    // Its media session is only a stand-in for when the command line gives nothing.
    let has_spotifast = find(&|id, _| *id == SourceId::Spotifast).is_some();
    let allowed = |id: &SourceId| choice.allows(id, has_spotifast);
    let is_current = |id: &SourceId| {
        current.is_some_and(|current| {
            id == current || (*id == SourceId::Spotifast && current.is_spotifast_session())
        })
    };

    for wanted in [PlayState::Playing, PlayState::Paused] {
        let ready = |id: &SourceId, state| state == wanted && allowed(id);
        let best = find(&|id, state| ready(id, state) && is_current(id))
            .or_else(|| find(&|id, state| ready(id, state) && *id == SourceId::Spotifast))
            .or_else(|| find(&ready));
        if best.is_some() {
            return best;
        }
    }
    None
}

/// The lowest is the one that `select` shows.
pub(crate) fn rank(state: Option<PlayState>) -> u8 {
    match state {
        Some(PlayState::Playing) => 0,
        Some(PlayState::Paused) => 1,
        _ => 2,
    }
}

/// Combines the sources into the one reading to show.
pub struct Players {
    sources: Vec<Box<dyn PlayerSource>>,
    choice: Choice,
    readings: Vec<Reading>,
    current: Option<usize>,
    /// The one that is or was shown, or while `hold` lasts the one that skips.
    last: Option<SourceId>,
    /// Until when no other player may take over. Players pause for a moment when they skip or seek.
    hold: Option<Instant>,
}

impl Players {
    pub fn new(sources: Vec<Box<dyn PlayerSource>>, choice: Choice) -> Self {
        Self {
            sources,
            choice,
            readings: Vec::new(),
            current: None,
            last: None,
            hold: None,
        }
    }

    pub fn set_choice(&mut self, choice: Choice) {
        self.choice = choice;
    }

    pub fn current(&self) -> Option<&Reading> {
        self.readings.get(self.current?)
    }

    /// Tells the player that is shown, or the one whose record still lies there after it has
    /// stopped. False if there is none.
    pub fn command(&mut self, command: Command) -> bool {
        let Some(index) = self.current.or_else(|| self.find_last()) else {
            return false;
        };
        let player = &self.readings[index].source;
        let mut sources = self.sources.iter();
        let taken = sources.any(|source| source.command(player, command));
        if taken {
            self.last = Some(player.clone());
            // A pause that was asked for is a real one.
            let moves = command != Command::PlayPause;
            self.hold = moves.then(|| Instant::now() + CHANGE_WINDOW + CHANGE_GRACE);
        }
        taken
    }

    /// When to call `refresh` even if no player has reported anything.
    pub fn next_change(&self) -> Option<Instant> {
        self.hold
    }

    fn find_last(&self) -> Option<usize> {
        let last = self.last.as_ref()?;
        let mut sources = self.readings.iter().map(|reading| &reading.source);
        let has_spotifast = sources.any(|id| *id == SourceId::Spotifast);
        // One app can have several, and then the one that plays is shown.
        let own = self.readings.iter().enumerate();
        let own = own.filter(|(_, reading)| reading.source == *last);
        let (index, _) = own.min_by_key(|(_, reading)| rank(Some(reading.snapshot.state)))?;
        self.choice.allows(last, has_spotifast).then_some(index)
    }

    /// Every source's latest reading, shown or not.
    pub fn readings(&self) -> &[Reading] {
        &self.readings
    }

    /// Takes in the latest readings. Returns true if what should be shown has changed; the
    /// stored position is corrected either way.
    pub fn refresh(&mut self) -> bool {
        let previous = self.current().cloned();
        self.readings = self.sources.iter().flat_map(|s| s.readings()).collect();
        let candidates: Vec<_> = self
            .readings
            .iter()
            .map(|reading| (&reading.source, reading.snapshot.state))
            .collect();
        let previous_source = previous.as_ref().map(|reading| &reading.source);
        let chosen = select(&self.choice, previous_source, &candidates);
        self.hold = self.hold.filter(|until| Instant::now() < *until);
        let held = self.hold.and_then(|_| self.find_last());
        let held = held.filter(|index| candidates[*index].1 != PlayState::Stopped);
        self.current = held.or(chosen);
        if self.hold.is_none()
            && let Some(current) = self.current()
        {
            self.last = Some(current.source.clone());
        }

        match (self.current(), &previous) {
            (Some(new), Some(old)) => {
                new.source != old.source || new.snapshot.differs_from(&old.snapshot)
            }
            (None, None) => false,
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use super::*;
    use PlayState::{Paused, Playing, Stopped};

    fn app(name: &str) -> SourceId {
        SourceId::MediaSession(name.into())
    }

    fn pick(
        choice: Choice,
        current: Option<SourceId>,
        candidates: &[(SourceId, PlayState)],
    ) -> Option<SourceId> {
        let borrowed: Vec<_> = candidates.iter().map(|(id, state)| (id, *state)).collect();
        select(&choice, current.as_ref(), &borrowed).map(|index| candidates[index].0.clone())
    }

    #[test]
    fn a_playing_source_beats_an_idle_one() {
        let candidates = [(SourceId::Spotifast, Paused), (app("Music"), Playing)];
        assert_eq!(pick(Choice::Auto, None, &candidates), Some(app("Music")));
        let current = Some(SourceId::Spotifast);
        assert_eq!(pick(Choice::Auto, current, &candidates), Some(app("Music")));
    }

    #[test]
    fn the_current_source_is_kept_when_several_play() {
        let candidates = [
            (SourceId::Spotifast, Playing),
            (app("A"), Playing),
            (app("B"), Playing),
        ];
        assert_eq!(
            pick(Choice::Auto, Some(app("B")), &candidates),
            Some(app("B"))
        );
        assert_eq!(
            pick(Choice::Auto, None, &candidates),
            Some(SourceId::Spotifast)
        );
    }

    #[test]
    fn stopping_one_player_leaves_the_other() {
        let candidates = [(SourceId::Spotifast, Stopped), (app("A"), Playing)];
        assert_eq!(
            pick(Choice::Auto, Some(app("A")), &candidates),
            Some(app("A"))
        );
        assert_eq!(
            pick(Choice::Auto, Some(SourceId::Spotifast), &candidates),
            Some(app("A"))
        );
        let paused = [(SourceId::Spotifast, Stopped), (app("A"), Paused)];
        assert_eq!(
            pick(Choice::Auto, Some(SourceId::Spotifast), &paused),
            Some(app("A"))
        );
    }

    #[test]
    fn pausing_everything_keeps_the_last_source() {
        let candidates = [(SourceId::Spotifast, Paused), (app("A"), Paused)];
        assert_eq!(
            pick(Choice::Auto, Some(app("A")), &candidates),
            Some(app("A"))
        );
    }

    #[test]
    fn spotifast_wins_over_its_own_session() {
        let own = app("Spotifast.exe");
        let both = [(own.clone(), Playing), (SourceId::Spotifast, Playing)];
        let current = Some(own.clone());
        assert_eq!(
            pick(Choice::Auto, current, &both),
            Some(SourceId::Spotifast)
        );
        // A stale session must not contradict the command line either.
        let stale = [(own.clone(), Playing), (SourceId::Spotifast, Stopped)];
        assert_eq!(pick(Choice::Auto, None, &stale), None);
        let alone = [(own.clone(), Playing)];
        assert_eq!(pick(Choice::Auto, None, &alone), Some(own));
    }

    #[test]
    fn taking_over_from_its_own_session_counts_as_current() {
        let candidates = [(app("A"), Playing), (SourceId::Spotifast, Playing)];
        let current = Some(app("spotifast"));
        assert_eq!(
            pick(Choice::Auto, current, &candidates),
            Some(SourceId::Spotifast)
        );
    }

    #[test]
    fn a_manual_choice_wins_and_never_falls_back() {
        let candidates = [(SourceId::Spotifast, Paused), (app("A"), Playing)];
        assert_eq!(
            pick(Choice::Spotifast, Some(app("A")), &candidates),
            Some(SourceId::Spotifast)
        );
        assert_eq!(
            pick(Choice::MediaSessions, None, &candidates),
            Some(app("A"))
        );
        assert_eq!(
            pick(Choice::App("A".into()), None, &candidates),
            Some(app("A"))
        );
        assert_eq!(pick(Choice::App("B".into()), None, &candidates), None);
    }

    struct Scripted(Arc<Mutex<Vec<Reading>>>);

    impl PlayerSource for Scripted {
        fn readings(&self) -> Vec<Reading> {
            self.0.lock().expect("test lock").clone()
        }

        fn command(&self, player: &SourceId, _: Command) -> bool {
            self.readings().iter().any(|own| own.source == *player)
        }
    }

    #[test]
    fn spotify_is_told_from_spotifast() {
        for own in [
            "Spotify.exe",
            "Spotify",
            "C:\\Users\\Someone\\AppData\\Roaming\\Spotify\\Spotify.exe",
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
        ] {
            assert!(app(own).is_spotify(), "{own}");
            assert!(!app(own).is_spotifast_session(), "{own}");
        }
        for other in [
            "Spotifast.exe",
            "spotifast",
            "Music.exe",
            "NotSpotify.exe",
            "",
        ] {
            assert!(!app(other).is_spotify(), "{other}");
        }
        assert!(!SourceId::Spotifast.is_spotify());

        let candidates = [
            (SourceId::Spotifast, Playing),
            (app("A"), Playing),
            (app("Spotify.exe"), Paused),
        ];
        let spotify = Some(app("Spotify.exe"));
        assert_eq!(pick(Choice::Spotify, None, &candidates), spotify);
        assert_eq!(pick(Choice::Spotify, None, &candidates[..2]), None);
    }

    #[test]
    fn commands_go_to_the_player_that_is_shown() {
        let script = Arc::new(Mutex::new(Vec::new()));
        let scripted = Scripted(script.clone());
        let mut players = Players::new(vec![Box::new(scripted)], Choice::Auto);
        players.refresh();
        assert!(!players.command(Command::Next));
        script.lock().expect("test lock").push(Reading {
            source: app("A"),
            snapshot: Snapshot {
                state: Playing,
                ..Snapshot::stopped(Instant::now())
            },
        });
        players.refresh();
        assert!(players.command(Command::Next));
    }

    fn reading(source: SourceId, state: PlayState) -> Reading {
        Reading {
            source,
            snapshot: Snapshot {
                state,
                ..Snapshot::stopped(Instant::now())
            },
        }
    }

    #[test]
    fn a_player_that_has_stopped_can_be_started_again() {
        let script = Arc::new(Mutex::new(vec![reading(app("A"), Stopped)]));
        let mut players = Players::new(vec![Box::new(Scripted(script.clone()))], Choice::Auto);
        players.refresh();
        // Nobody has seen it yet.
        assert!(!players.command(Command::PlayPause));
        for state in [Playing, Stopped] {
            *script.lock().expect("test lock") = vec![reading(app("A"), state)];
            players.refresh();
            assert!(players.command(Command::PlayPause));
        }
        assert!(players.current().is_none());
        players.set_choice(Choice::Spotify);
        assert!(!players.command(Command::PlayPause));
        players.set_choice(Choice::Auto);
        script.lock().expect("test lock").clear();
        players.refresh();
        assert!(!players.command(Command::PlayPause));
    }

    #[test]
    fn nobody_takes_over_while_a_player_skips() {
        let both = |state| vec![reading(app("A"), state), reading(app("B"), Playing)];
        let script = Arc::new(Mutex::new(vec![reading(app("A"), Playing)]));
        let mut players = Players::new(vec![Box::new(Scripted(script.clone()))], Choice::Auto);
        players.refresh();
        assert!(players.command(Command::Next));
        *script.lock().expect("test lock") = both(Paused);
        players.refresh();
        assert_eq!(players.current().map(|r| r.source.clone()), Some(app("A")));
        // For as long as a pause after a skip can last.
        let left = players.next_change().expect("looks again") - Instant::now();
        assert!(left > Duration::from_secs(4), "{left:?}");
        // It stays paused, so the other one is heard.
        players.hold = Some(Instant::now());
        players.refresh();
        assert_eq!(players.current().map(|r| r.source.clone()), Some(app("B")));
        assert_eq!(players.next_change(), None);
    }

    #[test]
    fn a_player_that_skips_comes_back_after_a_gap() {
        let script = Arc::new(Mutex::new(Vec::new()));
        let mut players = Players::new(vec![Box::new(Scripted(script.clone()))], Choice::Auto);
        let shown = |players: &mut Players, state| {
            *script.lock().expect("test lock") =
                vec![reading(app("B"), Paused), reading(app("A"), state)];
            players.refresh();
            players.current().map(|r| r.source.clone())
        };
        assert_eq!(shown(&mut players, Playing), Some(app("A")));
        assert!(players.command(Command::Next));
        assert_eq!(shown(&mut players, Stopped), Some(app("B")));
        assert_eq!(shown(&mut players, Playing), Some(app("A")));
    }

    #[test]
    fn a_pause_that_was_asked_for_lets_others_take_over() {
        let both = |state| vec![reading(app("A"), state), reading(app("B"), Playing)];
        let script = Arc::new(Mutex::new(vec![reading(app("A"), Playing)]));
        let mut players = Players::new(vec![Box::new(Scripted(script.clone()))], Choice::Auto);
        players.refresh();
        assert!(players.command(Command::Next));
        assert!(players.command(Command::PlayPause));
        *script.lock().expect("test lock") = both(Paused);
        players.refresh();
        assert_eq!(players.current().map(|r| r.source.clone()), Some(app("B")));
    }

    #[test]
    fn of_two_sessions_of_an_app_the_one_that_plays_stays_while_it_skips() {
        let sessions = vec![reading(app("A"), Paused), reading(app("A"), Playing)];
        let script = Arc::new(Mutex::new(sessions));
        let mut players = Players::new(vec![Box::new(Scripted(script))], Choice::Auto);
        players.refresh();
        assert!(players.command(Command::Next));
        players.refresh();
        assert_eq!(players.current().map(|r| r.snapshot.state), Some(Playing));
    }

    #[test]
    fn refresh_reports_only_real_changes() {
        let script = Arc::new(Mutex::new(Vec::new()));
        let mut players = Players::new(vec![Box::new(Scripted(script.clone()))], Choice::Auto);
        assert!(!players.refresh());

        let start = Instant::now();
        let play = |seconds| Reading {
            source: SourceId::Spotifast,
            snapshot: Snapshot {
                state: Playing,
                position: Duration::from_secs(seconds),
                ..Snapshot::stopped(start + Duration::from_secs(seconds))
            },
        };
        *script.lock().expect("test lock") = vec![play(1)];
        assert!(players.refresh());
        *script.lock().expect("test lock") = vec![play(2)];
        assert!(!players.refresh());
        assert_eq!(
            players.current().map(|r| r.snapshot.position.as_secs()),
            Some(2)
        );
        script.lock().expect("test lock").clear();
        assert!(players.refresh());
        assert!(players.current().is_none());
    }
}
