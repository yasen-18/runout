//! Windows media sessions as a player source.
//!
//! One worker thread owns every session and does all the reading. Windows calls the event
//! handlers on its own threads, and those only post a signal to the worker.

mod pure;

use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionMediaProperties as MediaProperties,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};
use windows::Storage::Streams::{Buffer, DataReader, InputStreamOptions};
use windows::Win32::Foundation::ERROR_TIMEOUT;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::{Error, Result};

pub use pure::AppFilter;
use pure::{RawTimeline, ticks_since_1601, to_ticks};

use crate::source::{Command, Event, PlayerSource, Reading, SourceId, rank};
use crate::spotifast::Nudge;
use crate::track::{Art, PlayState, Snapshot, Track};

/// A hung player must not hold up the others for long.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);

/// Wait before asking again after Windows refuses to list sessions.
const RETRY_INTERVAL: Duration = Duration::from_secs(10);

const MAX_THUMBNAIL_BYTES: usize = 8 * 1024 * 1024;
const MIN_THUMBNAIL_READ: usize = 64 * 1024;

#[derive(Clone, PartialEq, Eq)]
enum Signal {
    /// Sessions came, went, or changed order.
    Sessions,
    /// The session with this key has new text or art.
    Media(u64),
    /// The session with this key has a new state or position.
    Playback(u64),
    Do(SourceId, Command),
    Stop,
}

/// What a batch of signals calls for.
#[derive(Debug, Default, PartialEq, Eq)]
struct Reaction {
    stop: bool,
    /// Open all sessions afresh. Their keys change, so signals about single ones are then spent.
    reopen: bool,
    /// Spotifast's command may now give a different answer.
    read_spotifast: bool,
}

impl Reaction {
    /// `spotifast_keys` are the open sessions that belong to Spotifast.
    fn to(batch: &[Signal], spotifast_keys: &[u64]) -> Self {
        let mut reaction = Self::default();
        for signal in batch {
            match signal {
                Signal::Stop => reaction.stop = true,
                Signal::Sessions => {
                    reaction.reopen = true;
                    // Changes announced while the handlers are being replaced go unheard.
                    // A session that appears or goes is reported by `tell_spotifast`.
                    reaction.read_spotifast |= !spotifast_keys.is_empty();
                }
                Signal::Media(key) | Signal::Playback(key) => {
                    reaction.read_spotifast |= spotifast_keys.contains(key);
                }
                Signal::Do(..) => {}
            }
        }
        reaction
    }
}

pub struct SmtcSource {
    latest: Arc<Mutex<Vec<Reading>>>,
    signals: mpsc::Sender<Signal>,
}

impl SmtcSource {
    /// `spotifast` is nudged whenever Spotifast's own media session changes.
    pub fn start(filter: AppFilter, spotifast: Option<Nudge>, events: mpsc::Sender<Event>) -> Self {
        let latest = Arc::new(Mutex::new(Vec::new()));
        let (signals, inbox) = mpsc::channel();
        let worker = Worker {
            filter,
            spotifast,
            events,
            latest: latest.clone(),
            signals: signals.clone(),
            next_key: 0,
        };
        thread::spawn(move || worker.run(&inbox));
        Self { latest, signals }
    }
}

impl PlayerSource for SmtcSource {
    fn readings(&self) -> Vec<Reading> {
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn command(&self, player: &SourceId, command: Command) -> bool {
        matches!(player, SourceId::MediaSession(_))
            && self
                .signals
                .send(Signal::Do(player.clone(), command))
                .is_ok()
    }
}

impl Drop for SmtcSource {
    /// Does not wait for the worker, which may be up to `ANSWER_TIMEOUT` deep in a slow player.
    fn drop(&mut self) {
        let _ = self.signals.send(Signal::Stop);
    }
}

struct Worker {
    filter: AppFilter,
    spotifast: Option<Nudge>,
    events: mpsc::Sender<Event>,
    latest: Arc<Mutex<Vec<Reading>>>,
    signals: mpsc::Sender<Signal>,
    next_key: u64,
}

impl Worker {
    fn run(mut self, inbox: &mpsc::Receiver<Signal>) {
        let _apartment = match Apartment::enter() {
            Ok(apartment) => apartment,
            Err(error) => return self.report("could not start Windows Runtime", &error),
        };
        loop {
            let result = self.listen(inbox);
            // Without us listening, Spotifast has to go back to reading regularly.
            self.tell_spotifast(&[]);
            let Err(error) = result else {
                return;
            };
            self.report("could not read media sessions", &error);
            self.publish(&[]);
            let retry_at = Instant::now() + RETRY_INTERVAL;
            loop {
                match inbox.recv_timeout(retry_at.saturating_duration_since(Instant::now())) {
                    Ok(Signal::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                    Ok(_) => {}
                    Err(RecvTimeoutError::Timeout) => break,
                }
            }
        }
    }

    /// Follows the sessions until told to stop.
    fn listen(&mut self, inbox: &mpsc::Receiver<Signal>) -> Result<()> {
        let request = Manager::RequestAsync()?;
        let manager = wait(|done| request.when(done))?;
        let _handlers = ManagerHandlers::register(&manager, &self.signals)?;
        let mut sessions = self.open_sessions(&manager, &[])?;
        self.tell_spotifast(&sessions);

        loop {
            put_playing_first(&mut sessions, |a, b| a.source == b.source, Watched::plays);
            self.publish(&sessions);
            let Ok(first) = inbox.recv() else {
                return Ok(());
            };
            // Players fire several events per change, so take everything that is waiting.
            let batch: Vec<Signal> = std::iter::once(first).chain(inbox.try_iter()).collect();
            let spotifast_keys: Vec<u64> = sessions
                .iter()
                .filter(|session| session.source.is_spotifast_session())
                .map(|session| session.key)
                .collect();
            let reaction = Reaction::to(&batch, &spotifast_keys);
            if reaction.stop {
                return Ok(());
            }
            for signal in &batch {
                if let Signal::Do(player, command) = signal {
                    self.pass_on(&sessions, player, *command);
                }
            }
            if reaction.reopen {
                sessions = self.open_sessions(&manager, &sessions)?;
                self.tell_spotifast(&sessions);
            }
            if reaction.read_spotifast
                && let Some(spotifast) = &self.spotifast
            {
                spotifast.read_now();
            }
            if reaction.reopen {
                continue;
            }
            for session in &mut sessions {
                let media_changed = batch.contains(&Signal::Media(session.key));
                if !media_changed && !batch.contains(&Signal::Playback(session.key)) {
                    continue;
                }
                self.read(session, media_changed);
            }
        }
    }

    /// Opens all allowed sessions afresh, the one Windows considers current first.
    fn open_sessions(&mut self, manager: &Manager, previous: &[Watched]) -> Result<Vec<Watched>> {
        let current_app = manager
            .GetCurrentSession()
            .and_then(|session| session.SourceAppUserModelId());
        let (mut sessions, mut in_front) = (Vec::new(), 0);
        for session in manager.GetSessions()? {
            // A session can vanish at any point here. Windows then signals another change.
            let Ok(app_id) = session.SourceAppUserModelId() else {
                continue;
            };
            let is_current = current_app.as_ref().is_ok_and(|current| *current == app_id);
            let app_id = app_id.to_string_lossy();
            if !self.filter.allows(&app_id) {
                continue;
            }
            self.next_key += 1;
            let Ok(handlers) = SessionHandlers::register(&session, self.next_key, &self.signals)
            else {
                continue;
            };
            let source = SourceId::MediaSession(app_id);
            let last_state = previous
                .iter()
                .find(|old| old.source == source)
                .map_or(PlayState::Paused, |old| old.last_state);
            let mut watched = Watched {
                key: self.next_key,
                source,
                handlers,
                details: None,
                last_state,
                snapshot: None,
            };
            self.read(&mut watched, true);
            if is_current {
                sessions.insert(in_front, watched);
                in_front += 1;
            } else {
                sessions.push(watched);
            }
        }
        Ok(sessions)
    }

    /// The player announces what came of it like any other change.
    fn pass_on(&self, sessions: &[Watched], player: &SourceId, command: Command) {
        // One app can have several, and then the one that plays is shown.
        let own = sessions.iter().filter(|session| session.source == *player);
        let state = |session: &&Watched| session.snapshot.as_ref().map(|now| now.state);
        let Some(watched) = own.min_by_key(|session| rank(state(session))) else {
            return;
        };
        let session = &watched.handlers.session;
        let request = match command {
            Command::PlayPause => session.TryTogglePlayPauseAsync(),
            Command::Next => session.TrySkipNextAsync(),
            Command::Previous => session.TrySkipPreviousAsync(),
            // The player's own times need not begin at zero.
            Command::SeekTo(position) => session
                .GetTimelineProperties()
                .and_then(|timeline| timeline.StartTime())
                .and_then(|start| {
                    let position = start.Duration.saturating_add(to_ticks(position));
                    session.TryChangePlaybackPositionAsync(position)
                }),
        };
        match request.and_then(|request| wait(|done| request.when(done))) {
            Ok(true) => {}
            Ok(false) => {
                let problem = format!("the player did not take {command:?}");
                let _ = self.events.send(Event::Problem(problem));
            }
            Err(error) => self.report(&format!("could not pass on {command:?}"), &error),
        }
    }

    fn read(&self, session: &mut Watched, media_changed: bool) {
        if let Err(error) = session.read(media_changed) {
            // Usually the session is closing. Showing nothing beats showing something stale.
            session.snapshot = None;
            self.report("could not read a media session", &error);
        }
    }

    fn tell_spotifast(&self, sessions: &[Watched]) {
        if let Some(spotifast) = &self.spotifast {
            let exists = sessions
                .iter()
                .any(|session| session.source.is_spotifast_session());
            spotifast.set_session_exists(exists);
        }
    }

    fn publish(&self, sessions: &[Watched]) {
        let readings = sessions
            .iter()
            .filter_map(|session| {
                Some(Reading {
                    source: session.source.clone(),
                    snapshot: session.snapshot.clone()?,
                })
            })
            .collect();
        *self.latest.lock().unwrap_or_else(PoisonError::into_inner) = readings;
        let _ = self.events.send(Event::Updated);
    }

    fn report(&self, what: &str, error: &Error) {
        let _ = self.events.send(Event::Problem(format!("{what}: {error}")));
    }
}

/// Moves whatever plays before the others of the same app, where it stays when it pauses. So a pause
/// does not change which one is shown and gets the commands.
fn put_playing_first<T>(
    sessions: &mut [T],
    is_same_app: impl Fn(&T, &T) -> bool,
    plays: impl Fn(&T) -> bool,
) {
    for place in 1..sessions.len() {
        let (before, rest) = sessions.split_at(place);
        let now = &rest[0];
        let idle = |other: &T| is_same_app(other, now) && !plays(other);
        if plays(now)
            && let Some(first) = before.iter().position(idle)
        {
            sessions[first..=place].rotate_right(1);
        }
    }
}

struct Watched {
    key: u64,
    source: SourceId,
    handlers: SessionHandlers,
    details: Option<Details>,
    last_state: PlayState,
    snapshot: Option<Snapshot>,
}

/// The part of a session that is slow to read and changes only with the track.
struct Details {
    title: String,
    artists: String,
    album: String,
    art: Art,
}

impl Watched {
    fn plays(&self) -> bool {
        let now = self.snapshot.as_ref();
        now.is_some_and(|now| now.state == PlayState::Playing)
    }

    fn read(&mut self, media_changed: bool) -> Result<()> {
        let session = &self.handlers.session;
        // Also retried when an earlier attempt failed.
        if media_changed || self.details.is_none() {
            self.details = None;
            let mut details = read_details(session)?;
            if self.source.is_spotify()
                && let Art::Embedded(file) = details.art
            {
                details.art = Art::Branded(file);
            }
            self.details = Some(details);
        }
        let playback = session.GetPlaybackInfo()?;
        let state = play_state(playback.PlaybackStatus()?, self.last_state);
        self.last_state = state;
        // Most players leave the rate out, which reads as an error.
        let rate = playback
            .PlaybackRate()
            .and_then(|rate| rate.Value())
            .unwrap_or(1.0);
        let timeline = session.GetTimelineProperties()?;
        let raw = RawTimeline {
            start: timeline.StartTime()?.Duration,
            end: timeline.EndTime()?.Duration,
            position: timeline.Position()?.Duration,
            updated_at: timeline.LastUpdatedTime()?.UniversalTime,
        };
        let read_at = Instant::now();
        let timeline = raw.at(ticks_since_1601(SystemTime::now()), state, rate);

        self.snapshot = self
            .details
            .as_ref()
            .filter(|details| !(details.title.is_empty() && details.artists.is_empty()))
            .map(|details| Snapshot {
                state,
                track: Some(Track {
                    title: details.title.clone(),
                    artists: details.artists.clone(),
                    album: details.album.clone(),
                    duration: timeline.duration,
                }),
                art: details.art.clone(),
                position: timeline.position,
                rate,
                read_at,
            });
        Ok(())
    }
}

/// Between tracks a player is briefly in neither state, which should not stop the record.
fn play_state(status: PlaybackStatus, last: PlayState) -> PlayState {
    match status {
        PlaybackStatus::Playing => PlayState::Playing,
        PlaybackStatus::Paused => PlayState::Paused,
        PlaybackStatus::Opened | PlaybackStatus::Changing => last,
        _ => PlayState::Stopped,
    }
}

fn read_details(session: &Session) -> Result<Details> {
    let request = session.TryGetMediaPropertiesAsync()?;
    let properties = wait(|done| request.when(done))?;
    let mut artists = properties.Artist()?.to_string_lossy();
    if artists.is_empty() {
        artists = properties.AlbumArtist()?.to_string_lossy();
    }
    Ok(Details {
        title: properties.Title()?.to_string_lossy(),
        artists,
        album: properties.AlbumTitle()?.to_string_lossy(),
        // A track without its cover is still worth showing.
        art: read_thumbnail(&properties).unwrap_or_default(),
    })
}

fn read_thumbnail(properties: &MediaProperties) -> Result<Art> {
    let request = properties.Thumbnail()?.OpenReadAsync()?;
    let stream = wait(|done| request.when(done))?;
    let size = usize::try_from(stream.Size()?).unwrap_or(usize::MAX);
    if size > MAX_THUMBNAIL_BYTES {
        return Ok(Art::None);
    }
    // The reported size is only a hint: the stream belongs to another program.
    let chunk = size.max(MIN_THUMBNAIL_READ) as u32;
    let buffer = Buffer::Create(chunk)?;
    let mut image = Vec::new();
    loop {
        let request = stream.ReadAsync(&buffer, chunk, InputStreamOptions::None)?;
        let filled = wait(|done| request.when(done))?;
        let length = filled.Length()? as usize;
        if length == 0 {
            break;
        }
        let start = image.len();
        if start + length > MAX_THUMBNAIL_BYTES {
            return Ok(Art::None);
        }
        image.resize(start + length, 0);
        DataReader::FromBuffer(&filled)?.ReadBytes(&mut image[start..])?;
    }
    if image.is_empty() {
        return Ok(Art::None);
    }
    Ok(Art::Embedded(image.into()))
}

type Done<T> = Box<dyn FnOnce(Result<T>) + Send>;

/// Waits for an asynchronous call, giving up after `ANSWER_TIMEOUT`. The usual `join` has no limit.
fn wait<T: 'static>(when_done: impl FnOnce(Done<T>) -> Result<()>) -> Result<T> {
    /// Carries a result from the Windows thread that finished the call to the worker.
    struct Handover<T>(Result<T>);
    // SAFETY: the worker and the threads Windows completes calls on share the multithreaded
    // apartment, inside which COM references may be used from any thread.
    unsafe impl<T> Send for Handover<T> {}

    let (sender, receiver) = mpsc::channel();
    when_done(Box::new(move |result| {
        let _ = sender.send(Handover(result));
    }))?;
    match receiver.recv_timeout(ANSWER_TIMEOUT) {
        Ok(Handover(result)) => result,
        Err(_) => Err(Error::from_hresult(ERROR_TIMEOUT.to_hresult())),
    }
}

/// Puts the worker thread into the multithreaded apartment for as long as this exists.
struct Apartment;

impl Apartment {
    fn enter() -> Result<Self> {
        // SAFETY: called once on a thread of our own, and balanced by `drop`.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances the successful `RoInitialize` in `enter`, on the same thread.
        unsafe { RoUninitialize() };
    }
}

/// Event registrations on the session list, removed on drop.
struct ManagerHandlers {
    manager: Manager,
    sessions: Option<i64>,
    current: Option<i64>,
}

impl ManagerHandlers {
    fn register(manager: &Manager, signals: &mpsc::Sender<Signal>) -> Result<Self> {
        // Built first, so that `drop` cleans up if a later registration fails.
        let mut handlers = Self {
            manager: manager.clone(),
            sessions: None,
            current: None,
        };
        let post = poster(signals, Signal::Sessions);
        handlers.sessions = Some(manager.SessionsChanged(&TypedEventHandler::new(
            move |_, _| {
                post();
                Ok(())
            },
        ))?);
        let post = poster(signals, Signal::Sessions);
        handlers.current = Some(manager.CurrentSessionChanged(&TypedEventHandler::new(
            move |_, _| {
                post();
                Ok(())
            },
        ))?);
        Ok(handlers)
    }
}

impl Drop for ManagerHandlers {
    fn drop(&mut self) {
        if let Some(token) = self.sessions {
            let _ = self.manager.RemoveSessionsChanged(token);
        }
        if let Some(token) = self.current {
            let _ = self.manager.RemoveCurrentSessionChanged(token);
        }
    }
}

/// A session and the event registrations on it, removed on drop.
struct SessionHandlers {
    session: Session,
    media: Option<i64>,
    playback: Option<i64>,
    timeline: Option<i64>,
}

impl SessionHandlers {
    fn register(session: &Session, key: u64, signals: &mpsc::Sender<Signal>) -> Result<Self> {
        let mut handlers = Self {
            session: session.clone(),
            media: None,
            playback: None,
            timeline: None,
        };
        let post = poster(signals, Signal::Media(key));
        handlers.media = Some(session.MediaPropertiesChanged(&TypedEventHandler::new(
            move |_, _| {
                post();
                Ok(())
            },
        ))?);
        let post = poster(signals, Signal::Playback(key));
        handlers.playback = Some(session.PlaybackInfoChanged(&TypedEventHandler::new(
            move |_, _| {
                post();
                Ok(())
            },
        ))?);
        let post = poster(signals, Signal::Playback(key));
        handlers.timeline = Some(session.TimelinePropertiesChanged(&TypedEventHandler::new(
            move |_, _| {
                post();
                Ok(())
            },
        ))?);
        Ok(handlers)
    }
}

impl Drop for SessionHandlers {
    /// The session may already be gone, in which case there is nothing left to remove.
    fn drop(&mut self) {
        if let Some(token) = self.media {
            let _ = self.session.RemoveMediaPropertiesChanged(token);
        }
        if let Some(token) = self.playback {
            let _ = self.session.RemovePlaybackInfoChanged(token);
        }
        if let Some(token) = self.timeline {
            let _ = self.session.RemoveTimelinePropertiesChanged(token);
        }
    }
}

/// All that an event handler does. Reading from inside one could deadlock with the player.
fn poster(signals: &mpsc::Sender<Signal>, signal: Signal) -> impl Fn() + Send + 'static {
    let signals = signals.clone();
    move || {
        let _ = signals.send(signal.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_plays_goes_before_its_siblings_and_stays_there() {
        // App, number of the session, and whether it plays.
        let order = |sessions: &[(char, u8, bool)]| {
            let mut sessions = sessions.to_vec();
            put_playing_first(&mut sessions, |a, b| a.0 == b.0, |session| session.2);
            sessions.iter().map(|session| session.1).collect::<Vec<_>>()
        };
        assert_eq!(order(&[]), []);
        let idle = [('a', 1, false), ('b', 2, false), ('a', 3, false)];
        assert_eq!(order(&idle), [1, 2, 3]);
        assert_eq!(order(&[idle[0], idle[1], ('a', 3, true)]), [3, 1, 2]);
        assert_eq!(order(&[idle[0], ('b', 2, true), idle[2]]), [1, 2, 3]);
        assert_eq!(order(&[('a', 1, true), idle[1], ('a', 3, true)]), [1, 2, 3]);
    }

    #[test]
    fn a_track_change_keeps_the_last_state() {
        let playing = PlayState::Playing;
        assert_eq!(play_state(PlaybackStatus::Changing, playing), playing);
        assert_eq!(play_state(PlaybackStatus::Opened, playing), playing);
        assert_eq!(
            play_state(PlaybackStatus::Paused, playing),
            PlayState::Paused
        );
        assert_eq!(
            play_state(PlaybackStatus::Closed, playing),
            PlayState::Stopped
        );
        assert_eq!(
            play_state(PlaybackStatus::Stopped, playing),
            PlayState::Stopped
        );
    }

    #[test]
    fn a_spotifast_change_is_read_even_when_sessions_change_with_it() {
        const SPOTIFAST: u64 = 4;
        let react = |batch: &[Signal]| Reaction::to(batch, &[SPOTIFAST]);
        for change in [Signal::Playback(SPOTIFAST), Signal::Media(SPOTIFAST)] {
            let alone = react(std::slice::from_ref(&change));
            assert!(alone.read_spotifast && !alone.reopen);
            for batch in [
                [change.clone(), Signal::Sessions],
                [Signal::Sessions, change],
            ] {
                let both = react(&batch);
                assert!(both.read_spotifast && both.reopen);
            }
        }
        assert!(react(&[Signal::Sessions]).read_spotifast);
        assert!(!react(&[Signal::Playback(9)]).read_spotifast);
        assert!(react(&[Signal::Playback(9), Signal::Stop]).stop);
        // Without a session of its own, Spotifast is read regularly anyway.
        assert!(!Reaction::to(&[Signal::Sessions, Signal::Media(9)], &[]).read_spotifast);
    }

    #[test]
    fn waiting_returns_the_answer_or_gives_up() {
        assert_eq!(
            wait(|done| {
                done(Ok(7));
                Ok(())
            }),
            Ok(7)
        );
        // Dropping the callback is how an abandoned call looks.
        assert!(wait::<i32>(|_| Ok(())).is_err());
    }
}
