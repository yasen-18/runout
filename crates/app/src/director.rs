//! The thread between the players and the room. It sleeps until something happens and wakes the
//! renderer only when the picture should change.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Instant;

use runout_desktop::Waker;
use runout_players::smtc::{AppFilter, SmtcSource};
use runout_players::spotifast::SpotifastSource;
use runout_players::{Art, Choice, Event, PlayerSource, Players, Reading, SourceId};
use runout_scene::{Handle, Picture};

use crate::art::{Failure, Loader};
use crate::log;
use crate::show::{Show, looks_same};
use crate::system;

pub enum Message {
    Player(Event),
    Cover(Art, Result<Arc<Picture>, Failure>),
    Animations(bool),
    EnergySaver(bool),
    Stop,
}

pub struct Director {
    messages: mpsc::Sender<Message>,
    thread: Option<JoinHandle<()>>,
}

impl Director {
    /// `animations` is the setting now; report later changes with `set_animations`.
    pub fn start(
        spotifast: Option<PathBuf>,
        animations: bool,
        room: Handle,
        waker: Waker,
    ) -> std::io::Result<Self> {
        let (messages, inbox) = mpsc::channel();
        let sender = messages.clone();
        let thread = std::thread::Builder::new()
            .name("director".into())
            .spawn(move || {
                let players = start_players(spotifast, &sender);
                Worker {
                    players,
                    show: Show::new(Instant::now(), animations),
                    loader: Loader::default(),
                    messages: sender,
                    room,
                    waker,
                    source: None,
                    problem: String::new(),
                }
                .run(&inbox);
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
    players: Players,
    show: Show,
    loader: Loader,
    messages: mpsc::Sender<Message>,
    room: Handle,
    waker: Waker,
    /// For the log.
    source: Option<SourceId>,
    problem: String,
}

impl Worker {
    fn run(mut self, inbox: &mpsc::Receiver<Message>) {
        let mut shown = self.show.state(Instant::now());
        self.room.set(shown.clone());
        loop {
            let now = Instant::now();
            if let Some(art) = self.show.next_load(now) {
                self.load(art);
            }
            let state = self.show.state(now);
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
                self.waker.wake();
            }

            let message = match self.show.next_change(now) {
                Some(at) => inbox.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(message) => self.take(message),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn take(&mut self, message: Message) {
        let now = Instant::now();
        match message {
            Message::Player(Event::Updated) => {
                self.players.refresh();
                let current = self.players.current();
                self.show.read(current, self.players.readings(), now);
                let source = current.map(|reading: &Reading| &reading.source);
                if source != self.source.as_ref() {
                    self.source = source.cloned();
                    log::write(&format!("player: {}", name(self.source.as_ref())));
                }
            }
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
            Message::Animations(on) => {
                log::write(&format!("animation effects: {on}"));
                self.show.set_animations(on);
            }
            Message::EnergySaver(on) => {
                log::write(&format!("energy saver: {on}"));
                self.show.set_energy_saver(on);
            }
            Message::Stop => {}
        }
    }

    fn load(&mut self, art: Art) {
        let messages = self.messages.clone();
        self.loader.load(art, move |art, result| {
            let _ = messages.send(Message::Cover(art, result));
        });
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
        Art::Embedded(_) => "from the media session",
    }
}
