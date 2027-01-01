//! The thread between the players and the room. It sleeps until something happens and wakes the
//! renderer only when the picture should change.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use runout_desktop::Waker;
use runout_players::smtc::{AppFilter, SmtcSource};
use runout_players::spotifast::SpotifastSource;
use runout_players::{
    Art, Choice, Command, Event, PlayerSource, Players, Reading, Snapshot, SourceId, Track,
};
use runout_scene::{Handle, Look, LyricsStyle, Picture, State, Thing};

use crate::art::{Failure, Loader};
use crate::assets;
use crate::board::{Board, Playing, player_name};
use crate::daylight;
use crate::hands::Deed;
use crate::log;
use crate::lookup;
use crate::lyrics::{Follower, Song};
use crate::needle::Needle;
use crate::settings::{Scene, Settings};
use crate::show::{Show, looks_same};
use crate::system;

/// How often to look whether the day has begun or ended.
const DAYLIGHT_PAUSE: Duration = Duration::from_secs(60);

pub enum Message {
    Player(Event),
    Cover(Art, Result<Arc<Picture>, Failure>),
    Photo(Art, Result<Arc<Picture>, Failure>),
    Lyrics(Track, Result<Option<Song>, Failure>),
    /// The user changed something.
    Settings,
    /// The renderers have been replaced.
    Waker(Waker),
    Animations(bool),
    EnergySaver(bool),
    /// Of Windows, from 0 to 1.
    Volume(f32),
    /// What the user did on the desktop, except for turning the knob.
    Deed(Deed),
    Stop,
}

pub struct Director {
    messages: mpsc::Sender<Message>,
    thread: Option<JoinHandle<()>>,
}

impl Director {
    /// `animations` is the setting now; report later changes with `set_animations`.
    pub fn start(
        board: Arc<Board>,
        spotifast: Option<PathBuf>,
        animations: bool,
        room: Handle,
        waker: Waker,
    ) -> std::io::Result<Self> {
        let (messages, inbox) = mpsc::channel();
        let sender = messages.clone();
        board.store.listen(move || {
            let _ = sender.send(Message::Settings);
        });
        let sender = messages.clone();
        let thread = std::thread::Builder::new()
            .name("director".into())
            .spawn(move || {
                let players = start_players(spotifast, &sender);
                let wake = Box::new(move || waker.wake());
                let clock = daylight::is_day_now;
                Worker::new(board, players, animations, clock, sender, room, wake).run(&inbox);
            })?;

        let sender = messages.clone();
        let watching = system::watch_energy_saver(move |on| {
            let _ = sender.send(Message::EnergySaver(on));
        });
        if let Err(problem) = watching {
            log::write(&problem);
        }
        Ok(Self {
            messages,
            thread: Some(thread),
        })
    }

    pub fn set_animations(&self, on: bool) {
        let _ = self.messages.send(Message::Animations(on));
    }

    pub fn set_waker(&self, waker: Waker) {
        let _ = self.messages.send(Message::Waker(waker));
    }

    /// For what happens elsewhere.
    pub fn messages(&self) -> mpsc::Sender<Message> {
        self.messages.clone()
    }

    /// False if it ended by itself, which only a panic can cause.
    pub fn is_running(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
    }
}

impl Drop for Director {
    fn drop(&mut self) {
        let _ = self.messages.send(Message::Stop);
        if let Some(thread) = self.thread.take() {
            // A panic has already been logged.
            let _ = thread.join();
        }
    }
}

fn start_players(spotifast: Option<PathBuf>, messages: &mpsc::Sender<Message>) -> Players {
    let (events, from_players) = mpsc::channel();
    let messages = messages.clone();
    // Ends when the last player has.
    std::thread::spawn(move || {
        for event in from_players {
            if messages.send(Message::Player(event)).is_err() {
                return;
            }
        }
    });
    let spotifast = SpotifastSource::start(spotifast, events.clone());
    // Its media session's events make the command be read at once.
    let sessions = SmtcSource::start(AppFilter::default(), Some(spotifast.nudge()), events);
    let sources: Vec<Box<dyn PlayerSource>> = vec![Box::new(spotifast), Box::new(sessions)];
    Players::new(sources, Choice::Auto)
}

struct Worker {
    board: Arc<Board>,
    /// What the user had chosen when last looked at.
    settings: Settings,
    players: Players,
    show: Show,
    loader: Loader,
    photo_loader: Loader,
    photo_failed: bool,
    lyrics: Follower,
    lyrics_loader: lookup::Loader,
    messages: mpsc::Sender<Message>,
    room: Handle,
    wake: Box<dyn Fn()>,
    /// For the log, which only gets news.
    source: Option<SourceId>,
    problem: String,
    energy_saver: bool,
    volume: f32,
    knob_lit: bool,
    needle: Needle,
    is_day_now: fn() -> bool,
    is_day: bool,
    /// When to look again.
    daylight_due: Instant,
}

impl Worker {
    fn new(
        board: Arc<Board>,
        players: Players,
        animations: bool,
        is_day_now: fn() -> bool,
        messages: mpsc::Sender<Message>,
        room: Handle,
        wake: Box<dyn Fn()>,
    ) -> Self {
        Self {
            board,
            settings: Settings::default(),
            players,
            show: Show::new(Instant::now(), animations),
            loader: Loader::default(),
            photo_loader: Loader::default(),
            photo_failed: false,
            lyrics: Follower::default(),
            lyrics_loader: lookup::Loader::default(),
            messages,
            room,
            wake,
            source: None,
            problem: String::new(),
            energy_saver: false,
            volume: State::default().volume,
            knob_lit: false,
            needle: Needle::default(),
            is_day_now,
            is_day: is_day_now(),
            daylight_due: Instant::now() + DAYLIGHT_PAUSE,
        }
    }

    fn run(mut self, inbox: &mpsc::Receiver<Message>) {
        self.follow_settings();
        // That only does what differs from the usual settings.
        self.choose_look();
        let mut shown = self.state(Instant::now());
        self.room.set(shown.clone());
        loop {
            let now = Instant::now();
            if let Some(art) = self.show.next_load(now) {
                self.load(art);
            }
            if let Some(track) = self.lyrics.next_load(now) {
                self.load_lyrics(track);
            }
            let state = self.state(now);
            if !looks_same(&state, &shown) {
                if state.spinning != shown.spinning {
                    log::write(if state.spinning {
                        "record turns"
                    } else {
                        "record rests"
                    });
                }
                shown = state;
                self.room.set(shown.clone());
                (self.wake)();
            }
            self.board.set_playing(Playing {
                source: self.source.as_ref().map(player_name),
                title: shown.title.clone(),
                artist: shown.artist.clone(),
                cover: self.show.cover_on_stand().cloned(),
                photo_failed: self.photo_failed,
            });

            let next_line = self.lyrics.next_change(self.snapshot(now).as_deref(), now);
            let daylight = (self.settings.scene == Scene::ByTime).then_some(self.daylight_due);
            let next = self.show.next_change(now).into_iter();
            let players = self.players.next_change();
            let needle = self.needle.next_change(now);
            let next = next.chain(next_line).chain(daylight);
            let next = next.chain(players).chain(needle);
            let message = match next.min() {
                Some(at) => inbox.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(message) => self.take(message),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            if self.players.next_change().is_some_and(|due| due <= now) {
                self.read_players(now);
            }
            self.follow_daylight(now);
        }
    }

    fn follow_daylight(&mut self, now: Instant) {
        if self.settings.scene != Scene::ByTime || now < self.daylight_due {
            return;
        }
        self.daylight_due = now + DAYLIGHT_PAUSE;
        let is_day = (self.is_day_now)();
        if is_day != self.is_day {
            self.is_day = is_day;
            log::write(if is_day {
                "day begins"
            } else {
                "evening begins"
            });
            self.choose_look();
        }
    }

    fn snapshot(&self, now: Instant) -> Option<Cow<'_, Snapshot>> {
        let current = self.players.current()?;
        Some(self.needle.correct(&current.snapshot, now))
    }

    fn state(&self, now: Instant) -> State {
        let lyrics = &self.settings.lyrics;
        State {
            lyrics: self
                .lyrics
                .verse(self.snapshot(now).as_deref(), now)
                .map(Arc::new),
            lyrics_style: LyricsStyle {
                size: lyrics.size,
                opacity: 1.0 - lyrics.transparency,
                shift: (lyrics.across, lyrics.down),
                tilt: lyrics.tilt,
                ink: lyrics.ink,
                neighbours: lyrics.neighbours,
            },
            volume: self.volume,
            knob_lit: self.knob_lit,
            note: self.needle.note(),
            turned: self.needle.turned(),
            // Nobody could switch it on again without controls.
            lamp_on: self.settings.lamp || !self.settings.controls,
            ..self.show.state(now)
        }
    }

    fn load_lyrics(&mut self, track: Track) {
        let messages = self.messages.clone();
        self.lyrics_loader.load(track, move |track, result| {
            let _ = messages.send(Message::Lyrics(track, result));
        });
    }

    fn take(&mut self, message: Message) {
        let now = Instant::now();
        match message {
            Message::Player(Event::Updated) => self.read_players(now),
            // Problems with it are also reported as one.
            Message::Player(Event::CliCall { .. }) => {}
            Message::Player(Event::Problem(problem)) => {
                // The same one can come back every few seconds for as long as it lasts.
                if problem != self.problem {
                    log::write(&format!("player problem: {problem}"));
                    self.problem = problem;
                }
            }
            Message::Cover(art, result) => {
                match &result {
                    Ok(picture) => {
                        let (width, height) = picture.size();
                        log::write(&format!("cover {}: {width}x{height}", origin(&art)));
                    }
                    Err(Failure::Permanent(why)) => {
                        log::write(&format!("cover {}: {why}", origin(&art)));
                    }
                    Err(Failure::Temporary(why)) => {
                        log::write(&format!("cover {}: {why}, will try again", origin(&art)));
                    }
                }
                self.show.loaded(&art, result, now);
            }
            Message::Photo(art, result) => self.hang_photo(&art, result),
            Message::Lyrics(track, result) => {
                match &result {
                    Ok(Some(song)) => log::write(&format!("lyrics: {} lines", song.len())),
                    Ok(None) => log::write("lyrics: none for this song"),
                    Err(Failure::Permanent(why) | Failure::Temporary(why)) => {
                        log::write(&format!("lyrics: {why}"));
                    }
                }
                self.lyrics.loaded(&track, result, now);
            }
            Message::Settings => self.follow_settings(),
            // New renderers start with the current state, so there is nothing to catch up on.
            Message::Waker(waker) => self.wake = Box::new(move || waker.wake()),
            Message::Animations(on) => {
                log::write(&format!("animation effects: {on}"));
                self.show.set_animations(on);
            }
            Message::EnergySaver(on) => {
                if on != self.energy_saver {
                    self.energy_saver = on;
                    log::write(&format!("energy saver: {on}"));
                }
                self.show.set_energy_saver(on);
            }
            Message::Volume(volume) => self.volume = volume,
            Message::Deed(deed) => self.follow(deed, now),
            Message::Stop => {}
        }
    }

    fn follow(&mut self, deed: Deed, now: Instant) {
        let current = self.players.current().map(|reading| &reading.snapshot);
        let command = match deed {
            Deed::Light(on) => {
                self.knob_lit = on;
                return;
            }
            // Goes straight to Windows, which then reports the new volume.
            Deed::Turn(_) | Deed::Click(Thing::Knob) => return,
            Deed::Spin(by) => {
                self.needle.turn(by, current, now);
                return;
            }
            Deed::LetGo => match self.needle.let_go(current, now) {
                Some(position) => Command::SeekTo(position),
                None => return,
            },
            Deed::Click(Thing::Lamp) => {
                self.board.store.change(|settings| settings.lamp ^= true);
                return;
            }
            Deed::Click(Thing::Record | Thing::Start) => Command::PlayPause,
            Deed::Click(Thing::Cover) => Command::Next,
            Deed::Click(Thing::Sleeve(_)) => Command::Previous,
        };
        let player = name(self.source.as_ref());
        let taken = self.players.command(command);
        let outcome = if taken {
            ""
        } else {
            ", but there is nothing to tell"
        };
        log::write(&format!("by hand: {command:?} for {player}{outcome}"));
    }

    fn read_players(&mut self, now: Instant) {
        self.players.refresh();
        let current = self.players.current();
        self.show.read(current, self.players.readings(), now);
        self.needle
            .read(current.map(|reading| &reading.snapshot), now);
        self.lyrics
            .read(current.map(|reading| &reading.snapshot), now);
        let source = current.map(|reading: &Reading| &reading.source);
        if source != self.source.as_ref() {
            self.source = source.cloned();
            log::write(&format!("player: {}", name(self.source.as_ref())));
        }
    }

    fn follow_settings(&mut self) {
        let new = self.board.store.get();
        let old = std::mem::replace(&mut self.settings, new.clone());
        if new.player != old.player {
            self.players.set_choice(new.player.into());
            self.read_players(Instant::now());
        }
        self.show.set_show_text(new.show_text);
        self.lyrics.set(new.lyrics.on, new.lyrics.delay);
        if !new.lyrics.on {
            self.lyrics_loader.cancel();
        }
        self.show
            .set_hide_cover_while_paused(new.hide_cover_while_paused);
        let choices = |s: &Settings| (s.scene, s.framing, s.background, s.size);
        if choices(&new) != choices(&old) {
            self.is_day = (self.is_day_now)();
            self.choose_look();
        }
        if new.photo != old.photo {
            self.photo_failed = false;
            match new.photo {
                // The old one hangs until the new one is there.
                Some(photo) => self.load_photo(photo),
                None => self.set_photo(None),
            }
        }
    }

    fn choose_look(&mut self) {
        let photo = self.show.look().photo.clone();
        self.show.set_look(Look {
            photo,
            ..look_for(&self.settings, self.is_day, &self.board.assets)
        });
    }

    fn load_photo(&mut self, photo: PathBuf) {
        let messages = self.messages.clone();
        self.photo_loader
            .load(Art::LocalFile(photo), move |art, result| {
                let _ = messages.send(Message::Photo(art, result));
            });
    }

    fn hang_photo(&mut self, art: &Art, result: Result<Arc<Picture>, Failure>) {
        let is_wanted =
            matches!(art, Art::LocalFile(path) if Some(path) == self.settings.photo.as_ref());
        if !is_wanted {
            return;
        }
        match result {
            Ok(picture) => self.set_photo(Some(picture)),
            Err(Failure::Permanent(why) | Failure::Temporary(why)) => {
                log::write(&format!("photo: {why}"));
                self.photo_failed = true;
                self.set_photo(None);
            }
        }
    }

    fn set_photo(&mut self, photo: Option<Arc<Picture>>) {
        let look = self.show.look().clone();
        self.show.set_look(Look { photo, ..look });
    }

    fn load(&mut self, art: Art) {
        let messages = self.messages.clone();
        self.loader.load(art, move |art, result| {
            let _ = messages.send(Message::Cover(art, result));
        });
    }
}

/// The look the user has chosen, without the photo, which has to be read first.
pub fn look_for(settings: &Settings, is_day: bool, assets: &Path) -> Look {
    let wanted = Look {
        scene: settings.scene.now(is_day),
        framing: settings.framing,
        background: settings.background,
        size: settings.size,
        photo: None,
    };
    available(assets, wanted)
}

/// The nearest look whose files are there. A room that cannot be opened would leave the desktop
/// empty.
fn available(assets: &Path, wanted: Look) -> Look {
    let usual = Look::default();
    let same_scene = Look {
        framing: usual.framing,
        ..wanted.clone()
    };
    let same_choices = Look {
        scene: usual.scene,
        ..same_scene.clone()
    };
    if assets::has(assets, &wanted) {
        return wanted;
    }
    log::write(&format!("no files for {}", wanted.folder().display()));
    if assets::has(assets, &same_scene) {
        same_scene
    } else {
        same_choices
    }
}

fn name(source: Option<&SourceId>) -> &str {
    match source {
        None => "none",
        Some(SourceId::Spotifast) => "Spotifast",
        Some(SourceId::MediaSession(app)) => app,
    }
}

fn origin(art: &Art) -> &'static str {
    match art {
        Art::None => "from nowhere",
        Art::Web(_) => "from the web",
        Art::LocalFile(_) => "from a file",
        Art::Embedded(_) | Art::Branded(_) => "from the media session",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Player, Store};
    use crate::startup::Startup;
    use runout_players::PlayState;
    use runout_scene::{Framing, SceneKind};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};

    type Script = Arc<Mutex<Vec<Reading>>>;
    type Commands = Arc<Mutex<Vec<Command>>>;

    struct Scripted(Script, Commands);

    impl PlayerSource for Scripted {
        fn readings(&self) -> Vec<Reading> {
            self.0.lock().expect("script").clone()
        }

        fn command(&self, _: &SourceId, command: Command) -> bool {
            self.1.lock().expect("commands").push(command);
            true
        }
    }

    /// A real worker with real covers, but with a scripted player and a counter for a renderer.
    struct Stage {
        script: Script,
        commands: Commands,
        room: Handle,
        wakes: Arc<AtomicU32>,
        messages: mpsc::Sender<Message>,
        thread: JoinHandle<()>,
        board: Arc<Board>,
    }

    impl Stage {
        fn new() -> Self {
            Self::with_clock(|| false)
        }

        fn with_clock(is_day_now: fn() -> bool) -> Self {
            let (script, room) = (Script::default(), Handle::default());
            let wakes = Arc::new(AtomicU32::new(0));
            let (messages, inbox) = mpsc::channel();
            let commands = Commands::default();
            let player = Scripted(script.clone(), commands.clone());
            let (sender, handle, counter) = (messages.clone(), room.clone(), wakes.clone());
            let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
            let board = Board::new(
                Store::unsaved(Settings::default()),
                Startup::new(Path::new("")),
                assets,
            );
            let listener = messages.clone();
            board.store.listen(move || {
                let _ = listener.send(Message::Settings);
            });
            let for_worker = board.clone();
            let thread = std::thread::spawn(move || {
                let players = Players::new(vec![Box::new(player)], Choice::Auto);
                let wake = Box::new(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                });
                Worker::new(for_worker, players, true, is_day_now, sender, handle, wake)
                    .run(&inbox);
            });
            Self {
                script,
                commands,
                room,
                wakes,
                messages,
                thread,
                board,
            }
        }

        fn stop(self) {
            self.messages.send(Message::Stop).expect("sent");
            self.thread.join().expect("worker");
        }

        fn say(&self, readings: Vec<Reading>) {
            *self.script.lock().expect("script") = readings;
            self.messages
                .send(Message::Player(Event::Updated))
                .expect("worker listens");
        }

        fn wait_for(&self, what: impl Fn(&State) -> bool) -> Arc<State> {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let state = self.room.get();
                if what(&state) {
                    return state;
                }
                assert!(Instant::now() < deadline, "never happened: {state:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn wakes(&self) -> u32 {
            self.wakes.load(Ordering::SeqCst)
        }
    }

    fn cover(colour: u8) -> Art {
        let name = format!("runout-{}-director-{colour}.png", std::process::id());
        let path = std::env::temp_dir().join(name);
        runout_scene::image::save_png(&path, (4, 4), &[colour, colour, colour, 255].repeat(16))
            .expect("written");
        let file = std::fs::read(&path).expect("read back");
        std::fs::remove_file(&path).expect("removed");
        Art::Embedded(file.into())
    }

    fn reading(title: &str, state: PlayState, art: &Art) -> Vec<Reading> {
        vec![Reading {
            source: SourceId::MediaSession("Player".into()),
            snapshot: Snapshot {
                state,
                track: Some(Track {
                    title: title.into(),
                    ..Track::default()
                }),
                art: art.clone(),
                ..Snapshot::stopped(Instant::now())
            },
        }]
    }

    #[test]
    fn lyrics_follow_the_song_as_long_as_they_are_wanted() {
        let stage = Stage::new();
        stage.board.store.change(|settings| {
            settings.lyrics.on = true;
            settings.lyrics.transparency = 0.25;
        });
        stage.say(reading("One", PlayState::Playing, &Art::None));
        let song = Song::parse("[00:00.90]paper lanterns\n[00:01.60]drifting").expect("a song");
        let track = Track {
            title: "One".into(),
            ..Track::default()
        };
        // Before the worker would go online for it.
        stage
            .messages
            .send(Message::Lyrics(track, Ok(Some(song))))
            .expect("sent");
        let line = |state: &State| state.lyrics.as_ref().map(|verse| verse.line.clone());
        stage.wait_for(|state| line(state).as_deref() == Some("♪"));
        let state = stage.wait_for(|state| line(state).as_deref() == Some("paper lanterns"));
        assert_eq!(state.lyrics_style.opacity, 0.75);
        // Nothing but the time makes the next one come.
        stage.wait_for(|state| line(state).as_deref() == Some("drifting"));
        stage
            .board
            .store
            .change(|settings| settings.lyrics.on = false);
        stage.wait_for(|state| state.lyrics.is_none());
        stage.stop();
    }

    #[test]
    fn from_a_player_to_the_room() {
        use PlayState::{Paused, Playing};
        let stage = Stage::new();
        let (first, second) = (cover(10), cover(20));

        stage.say(reading("One", Playing, &first));
        let state = stage.wait_for(|state| state.cover.is_some());
        assert_eq!(state.title, "One");
        assert!(state.spinning && state.recent.is_empty());

        stage.say(reading("Two", Playing, &second));
        let state = stage.wait_for(|state| state.recent.len() == 1);
        let pixel = |i: usize| {
            state
                .recent
                .iter()
                .chain(&state.cover)
                .nth(i)
                .map(|p| p.pixels()[0])
        };
        assert_eq!((pixel(0), pixel(1)), (Some(10), Some(20)));

        // Reading the same thing again is no reason to draw.
        let wakes = stage.wakes();
        for _ in 0..20 {
            stage.say(reading("Two", Playing, &second));
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(stage.wakes(), wakes);

        // A short pause goes unnoticed, a long one stops the record with exactly one wake.
        stage.say(reading("Two", Paused, &second));
        std::thread::sleep(Duration::from_millis(100));
        stage.say(reading("Two", Playing, &second));
        std::thread::sleep(Duration::from_millis(800));
        assert_eq!(stage.wakes(), wakes);
        stage.say(reading("Two", Paused, &second));
        stage.wait_for(|state| !state.spinning);
        assert_eq!(stage.wakes(), wakes + 1);

        // The player closes: everything stays.
        stage.say(Vec::new());
        stage
            .messages
            .send(Message::EnergySaver(true))
            .expect("sent");
        let state = stage.wait_for(|state| !state.drift_light);
        assert!(state.cover.is_some() && state.title == "Two" && !state.spinning);
        stage
            .messages
            .send(Message::Animations(false))
            .expect("sent");
        stage.wait_for(|state| !state.animate);
        assert_eq!(stage.wakes(), wakes + 3);

        stage.stop();
    }

    #[test]
    fn choices_reach_the_room_and_the_window() {
        let stage = Stage::new();
        let art = cover(30);
        stage.say(reading("One", PlayState::Playing, &art));
        stage.wait_for(|state| state.cover.is_some());
        let playing = stage.board.playing();
        assert_eq!(playing.source.as_deref(), Some("Player"));
        assert!(playing.title == "One" && playing.cover.is_some());

        let store = &stage.board.store;
        store.change(|settings| settings.show_text = false);
        stage.wait_for(|state| !state.show_text);
        store.change(|settings| (settings.background, settings.size) = (false, 0.8));
        stage.wait_for(|state| !state.look.background && state.look.size == 0.8);

        // The only reading is from a media session, so this choice shows nothing.
        store.change(|settings| settings.player = Player::Spotifast);
        stage.wait_for(|state| !state.spinning && state.cover.is_some());
        assert_eq!(stage.board.playing().source, None);
        store.change(|settings| settings.hide_cover_while_paused = true);
        stage.wait_for(|state| state.cover.is_none());
        assert!(stage.board.playing().cover.is_some());
        store.change(|settings| settings.player = Player::WindowsMedia);
        stage.wait_for(|state| state.cover.is_some());
        stage.stop();
    }

    #[test]
    fn what_the_user_does_reaches_the_room_and_the_player() {
        let stage = Stage::new();
        let send = |message| stage.messages.send(message).expect("sent");
        send(Message::Volume(0.25));
        send(Message::Deed(Deed::Light(true)));
        stage.wait_for(|state| state.volume == 0.25 && state.knob_lit);

        // Without a player there is nobody to tell.
        let click = |thing| send(Message::Deed(Deed::Click(thing)));
        click(Thing::Record);
        stage.say(reading("One", PlayState::Playing, &Art::None));
        stage.wait_for(|state| state.spinning);
        for thing in [Thing::Start, Thing::Cover, Thing::Sleeve(3), Thing::Record] {
            click(thing);
        }
        click(Thing::Lamp);
        stage.wait_for(|state| !state.lamp_on);
        use Command::{Next, PlayPause, Previous};
        let told = stage.commands.lock().expect("commands").clone();
        assert_eq!(told, [PlayPause, Next, Previous, PlayPause]);

        // Nobody is left in the dark.
        stage
            .board
            .store
            .change(|settings| settings.controls = false);
        stage.wait_for(|state| state.lamp_on);
        stage
            .board
            .store
            .change(|settings| settings.controls = true);
        stage.wait_for(|state| !state.lamp_on);
        click(Thing::Lamp);
        stage.wait_for(|state| state.lamp_on);
        stage.stop();
    }

    #[test]
    fn the_record_is_a_way_through_the_song() {
        let stage = Stage::new();
        stage
            .board
            .store
            .change(|settings| settings.lyrics.on = true);
        let playing = |position| {
            let mut readings = reading("One", PlayState::Playing, &Art::None);
            let snapshot = &mut readings[0].snapshot;
            snapshot.position = Duration::from_secs(position);
            snapshot.track.as_mut().expect("a track").duration = Duration::from_secs(200);
            readings
        };
        let track = playing(0)[0].snapshot.track.clone().expect("a track");
        stage.say(playing(60));
        stage.wait_for(|state| state.title == "One");
        let song = Song::parse("[00:10.00]paper lanterns\n[00:30.00]drifting\n[01:59.00]home");
        let lyrics = Message::Lyrics(track, Ok(song));
        let send = |message| stage.messages.send(message).expect("sent");
        send(lyrics);
        let line = |state: &State| state.lyrics.as_ref().map(|verse| verse.line.clone());
        stage.wait_for(|state| line(state).as_deref() == Some("drifting"));

        // Back to about 0:15. The room shows where that is before anything is asked of the player.
        send(Message::Deed(Deed::Spin(-1.0)));
        send(Message::Deed(Deed::Spin(-2.0)));
        let state = stage.wait_for(|state| state.turned == Some(-3.0));
        assert_eq!(state.note.as_deref(), Some("0:15 / 3:20"));
        assert_eq!(line(&state).as_deref(), Some("paper lanterns"));
        assert!(stage.commands.lock().expect("commands").is_empty());

        // The player is slow to follow, which does not show.
        send(Message::Deed(Deed::LetGo));
        let state = stage.wait_for(|state| state.turned.is_none());
        assert_eq!(state.note, None);
        stage.say(playing(61));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(line(&stage.room.get()).as_deref(), Some("paper lanterns"));
        let told = stage.commands.lock().expect("commands").clone();
        let [Command::SeekTo(to)] = told[..] else {
            panic!("{told:?}");
        };
        let off = to.abs_diff(Duration::from_secs(15));
        assert!(off < Duration::from_secs(2), "{to:?}");
        // Somebody moves it elsewhere, and after a while that counts.
        stage.say(playing(120));
        stage.wait_for(|state| line(state).as_deref() == Some("home"));
        stage.stop();
    }

    #[test]
    fn the_usual_settings_show_the_room_as_it_is_outside() {
        let stage = Stage::with_clock(|| true);
        assert_eq!(stage.board.store.get(), Settings::default());
        stage.wait_for(|state| state.look.scene == SceneKind::Day);
        // What comes next does not change it back.
        stage.messages.send(Message::Volume(0.75)).expect("sent");
        let state = stage.wait_for(|state| state.volume == 0.75);
        assert_eq!(state.look.scene, SceneKind::Day);
        stage.stop();
    }

    #[test]
    fn the_scene_follows_the_time_only_if_it_should() {
        let kind = |scene: Scene, is_day| {
            let settings = Settings {
                scene,
                ..Settings::default()
            };
            let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
            look_for(&settings, is_day, &assets).scene
        };
        assert_eq!(kind(Scene::ByTime, true), SceneKind::Day);
        assert_eq!(kind(Scene::ByTime, false), SceneKind::Evening);
        for is_day in [true, false] {
            let always = Scene::Always(SceneKind::Turntable);
            assert_eq!(kind(always, is_day), SceneKind::Turntable);
        }
    }

    #[test]
    fn a_photo_is_hung_and_taken_down() {
        let stage = Stage::new();
        let name = format!("runout-{}-photo.png", std::process::id());
        let path = std::env::temp_dir().join(name);
        runout_scene::image::save_png(&path, (2, 1), &[9; 8]).expect("written");
        let hang = |photo: Option<&Path>| {
            let photo = photo.map(Path::to_path_buf);
            stage.board.store.change(|settings| settings.photo = photo);
        };
        hang(Some(&path));
        let state = stage.wait_for(|state| state.look.photo.is_some());
        assert_eq!(state.look.photo.as_ref().map(|p| p.size()), Some((2, 1)));
        std::fs::remove_file(&path).expect("removed");

        hang(Some(Path::new("C:\\no such folder\\photo.png")));
        stage.wait_for(|state| state.look.photo.is_none());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !stage.board.playing().photo_failed {
            assert!(Instant::now() < deadline, "the problem was not told");
            std::thread::sleep(Duration::from_millis(5));
        }
        hang(None);
        stage.stop();
    }

    #[test]
    fn a_view_without_files_gives_way_to_one_that_has_them() {
        let folder = std::env::temp_dir().join(format!("runout-{}-views", std::process::id()));
        for view in ["evening/wide", "day/wide"] {
            let view = folder.join(view);
            std::fs::create_dir_all(&view).expect("a folder");
            for file in ["scene.json", "room.bin", "masks.png", "tone.bin"] {
                std::fs::write(view.join(file), "x").expect("a file");
            }
        }
        let look = |scene, framing| Look {
            scene,
            framing,
            size: 0.7,
            ..Look::default()
        };
        let chosen = |scene, framing| available(&folder, look(scene, framing));
        let (wide, close) = (Framing::Wide, Framing::Close);
        assert_eq!(chosen(SceneKind::Day, close), look(SceneKind::Day, wide));
        assert_eq!(
            chosen(SceneKind::Turntable, close),
            look(SceneKind::Evening, wide)
        );
        std::fs::remove_dir_all(&folder).expect("removed");
    }
}
