//! Spotifast as a player source: one worker thread that runs its command when worthwhile.

pub mod parse;
pub mod run;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::source::{Command, Event, PlayerSource, Reading, SourceId};
use crate::track::{PlayState, Snapshot};
use run::RunError;

/// How long to wait between reads. Each one costs about 55 ms of CPU time.
mod interval {
    use std::time::Duration;

    /// While Spotifast's media session announces changes, reads only correct drift.
    pub const PLAYING_WITH_SESSION: Duration = Duration::from_secs(15);
    pub const IDLE_WITH_SESSION: Duration = Duration::from_secs(30);
    /// The command may not have caught up yet when a change is announced, so look again soon.
    pub const AFTER_CHANGE: Duration = Duration::from_secs(1);

    pub const PLAYING: Duration = Duration::from_secs(1);
    pub const IDLE: Duration = Duration::from_secs(3);
    /// Only looks for the process; the command is not run.
    pub const NOT_RUNNING: Duration = Duration::from_secs(5);
}

/// The command needs about 3.2 s to report that Spotifast is unreachable, so this must be longer.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// One track change fires several media session events; this turns them into one or two calls.
const MIN_CALL_GAP: Duration = Duration::from_millis(250);

/// One bad read is a hiccup. After this many in a row the last reading is no longer trusted.
const FAILURES_BEFORE_CLEARING: u32 = 2;

enum Wake {
    Read,
    Do(Command),
}

/// Passes on what Spotifast's own media session shows. Never blocks; usable from any thread.
#[derive(Clone)]
pub struct Nudge {
    wake: mpsc::Sender<Wake>,
    has_session: Arc<AtomicBool>,
}

impl Nudge {
    /// Asks for an immediate read.
    pub fn read_now(&self) {
        let _ = self.wake.send(Wake::Read);
    }

    /// While a session exists, `read_now` is expected on every change and regular reads slow down.
    pub fn set_session_exists(&self, exists: bool) {
        if self.has_session.swap(exists, Ordering::Relaxed) != exists {
            self.read_now();
        }
    }
}

pub struct SpotifastSource {
    latest: Arc<Mutex<Option<Snapshot>>>,
    nudge: Nudge,
    stop: Arc<AtomicBool>,
}

/// Finds the program, given the path from Settings. Can take long if a drive does not answer.
type Finder = fn(Option<&Path>) -> Option<PathBuf>;

impl SpotifastSource {
    /// `configured_exe` is the path from Settings, if there is one.
    pub fn start(configured_exe: Option<PathBuf>, events: mpsc::Sender<Event>) -> Self {
        Self::start_with(run::find_exe, configured_exe, events)
    }

    fn start_with(
        find_exe: Finder,
        configured_exe: Option<PathBuf>,
        events: mpsc::Sender<Event>,
    ) -> Self {
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (wake, woken) = mpsc::channel();
        let has_session = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            find_exe,
            configured_exe,
            found_exe: None,
            has_session: has_session.clone(),
            latest: latest.clone(),
            events,
            stop: stop.clone(),
            failures: 0,
        };
        thread::spawn(move || worker.run(&woken));
        Self {
            latest,
            nudge: Nudge { wake, has_session },
            stop,
        }
    }

    pub fn nudge(&self) -> Nudge {
        self.nudge.clone()
    }
}

impl PlayerSource for SpotifastSource {
    fn readings(&self) -> Vec<Reading> {
        let latest = self.latest.lock().unwrap_or_else(PoisonError::into_inner);
        latest
            .iter()
            .map(|snapshot| Reading {
                source: SourceId::Spotifast,
                snapshot: snapshot.clone(),
            })
            .collect()
    }

    fn command(&self, player: &SourceId, command: Command) -> bool {
        *player == SourceId::Spotifast && self.nudge.wake.send(Wake::Do(command)).is_ok()
    }
}

impl Drop for SpotifastSource {
    /// Does not wait for the worker, which may be stuck looking for the program on a drive that
    /// does not answer. It ends by itself, and within 50 ms kills a command it is running.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.nudge.read_now();
    }
}

struct Worker {
    find_exe: Finder,
    configured_exe: Option<PathBuf>,
    /// Kept until it cannot be started, because looking for it can be slow.
    found_exe: Option<PathBuf>,
    has_session: Arc<AtomicBool>,
    latest: Arc<Mutex<Option<Snapshot>>>,
    events: mpsc::Sender<Event>,
    stop: Arc<AtomicBool>,
    failures: u32,
}

impl Worker {
    fn run(mut self, woken: &mpsc::Receiver<Wake>) {
        let mut change_announced = false;
        let mut commands = Vec::new();
        while !self.stop.load(Ordering::Relaxed) {
            for command in commands.drain(..) {
                self.pass_on(command);
            }
            let mut interval = self.read();
            if change_announced {
                interval = interval.min(interval::AFTER_CHANGE);
            }
            change_announced = false;
            let gap_end = Instant::now() + MIN_CALL_GAP;
            match woken.recv_timeout(interval) {
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
                Ok(Wake::Read) => {}
                Ok(Wake::Do(command)) => commands.push(command),
            }
            change_announced = true;
            // Let the rest of a burst arrive, then answer all of it with one read.
            // A command must not wait for that.
            while commands.is_empty() && !self.stop.load(Ordering::Relaxed) {
                let gap = gap_end.saturating_duration_since(Instant::now());
                match woken.recv_timeout(gap) {
                    Ok(Wake::Read) => {}
                    Ok(Wake::Do(command)) => commands.push(command),
                    Err(_) => break,
                }
            }
        }
    }

    /// The next read shows what came of it. Spotifast is running, or there would be nothing to click.
    fn pass_on(&self, command: Command) {
        let Some(exe) = &self.found_exe else {
            return;
        };
        let seconds;
        let words: &[&str] = match command {
            Command::PlayPause => &["play-pause"],
            Command::Next => &["next"],
            Command::Previous => &["previous"],
            Command::SeekTo(position) => {
                seconds = position.as_secs_f64().round().to_string();
                &["seek-to", &seconds]
            }
        };
        if let Err(error) = run::run(exe, words, CALL_TIMEOUT, &self.stop) {
            let problem = format!("Spotifast did not take {}: {error}", words[0]);
            let _ = self.events.send(Event::Problem(problem));
        }
    }

    /// Reads once and returns how long to wait before the next read.
    fn read(&mut self) -> Duration {
        if self.found_exe.is_none() {
            self.found_exe = (self.find_exe)(self.configured_exe.as_deref());
            if self.stop.load(Ordering::Relaxed) {
                return Duration::ZERO;
            }
        }
        let Some(exe) = self.found_exe.clone() else {
            return self.not_running();
        };
        match run::is_process_running(exe.file_name().unwrap_or_default()) {
            Ok(true) => {}
            Ok(false) => return self.not_running(),
            Err(error) => return self.failed(format!("could not list processes: {error}")),
        }

        let started = Instant::now();
        let result = run::now_playing(&exe, CALL_TIMEOUT, &self.stop);
        let finished = Instant::now();
        let _ = self.events.send(Event::CliCall {
            took: finished - started,
            outcome: match &result {
                Ok(_) => "ok".to_owned(),
                Err(error) => error.to_string(),
            },
        });

        match result {
            Ok(now_playing) => {
                let snapshot = now_playing.into_snapshot(finished);
                let has_session = self.has_session.load(Ordering::Relaxed);
                let interval = interval_for(snapshot.state, has_session);
                self.failures = 0;
                self.publish(Some(snapshot));
                interval
            }
            Err(RunError::Failed(_)) => self.not_running(),
            Err(RunError::Cancelled) => Duration::ZERO,
            Err(error) => {
                if matches!(error, RunError::Start(_)) {
                    self.found_exe = None;
                }
                self.failed(format!("could not read Spotifast: {error}"))
            }
        }
    }

    fn not_running(&mut self) -> Duration {
        self.failures = 0;
        self.publish(None);
        interval::NOT_RUNNING
    }

    fn failed(&mut self, problem: String) -> Duration {
        self.failures += 1;
        let _ = self.events.send(Event::Problem(problem));
        if self.failures >= FAILURES_BEFORE_CLEARING {
            self.publish(None);
        }
        interval::IDLE
    }

    fn publish(&self, snapshot: Option<Snapshot>) {
        let mut latest = self.latest.lock().unwrap_or_else(PoisonError::into_inner);
        if latest.is_none() && snapshot.is_none() {
            return;
        }
        *latest = snapshot;
        drop(latest);
        let _ = self.events.send(Event::Updated);
    }
}

fn interval_for(state: PlayState, has_session: bool) -> Duration {
    match (state, has_session) {
        (PlayState::Playing, true) => interval::PLAYING_WITH_SESSION,
        (PlayState::Playing, false) => interval::PLAYING,
        (PlayState::Paused | PlayState::Stopped, true) => interval::IDLE_WITH_SESSION,
        (PlayState::Paused | PlayState::Stopped, false) => interval::IDLE,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use super::*;

    /// Keeps announcing changes, which makes the worker read about four times a second.
    fn nudge_for(source: &SpotifastSource, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            source.nudge().read_now();
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn closing_does_not_wait_for_a_slow_search() {
        let (events, inbox) = mpsc::channel();
        let slow: Finder = |_| {
            thread::sleep(Duration::from_millis(1500));
            None
        };
        let source = SpotifastSource::start_with(slow, None, events);
        thread::sleep(Duration::from_millis(100));
        let closing = Instant::now();
        drop(source);
        assert!(closing.elapsed() < Duration::from_millis(500));
        // The worker still ends, and drops its sender when it does.
        assert_eq!(
            inbox.recv_timeout(Duration::from_secs(5)).err(),
            Some(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn a_found_program_is_not_searched_for_again() {
        static SEARCHES: AtomicU32 = AtomicU32::new(0);
        let find: Finder = |_| {
            SEARCHES.fetch_add(1, Ordering::Relaxed);
            Some(PathBuf::from(r"C:\no-such-folder\not-running-either.exe"))
        };
        let (events, _inbox) = mpsc::channel();
        let source = SpotifastSource::start_with(find, None, events);
        nudge_for(&source, Duration::from_millis(1200));
        assert_eq!(SEARCHES.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_program_that_cannot_be_started_is_searched_for_again() {
        static SEARCHES: AtomicU32 = AtomicU32::new(0);
        // The name of a running process, so that the command is tried, in a missing folder.
        let find: Finder = |_| {
            SEARCHES.fetch_add(1, Ordering::Relaxed);
            let own = std::env::current_exe().ok()?;
            Some(Path::new(r"C:\no-such-folder").join(own.file_name()?))
        };
        let (events, inbox) = mpsc::channel();
        let source = SpotifastSource::start_with(find, None, events);
        nudge_for(&source, Duration::from_millis(1200));
        assert!(SEARCHES.load(Ordering::Relaxed) >= 2);
        drop(source);
        assert!(inbox.iter().any(|event| matches!(event, Event::Problem(_))));
    }
}
