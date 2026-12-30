//! Spotifast as a player source: one worker thread that runs its command when worthwhile.

pub mod parse;
pub mod run;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::source::{Event, PlayerSource, Reading, SourceId};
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

/// Passes on what Spotifast's own media session shows. Never blocks; usable from any thread.
#[derive(Clone)]
pub struct Nudge {
    wake: mpsc::Sender<()>,
    has_session: Arc<AtomicBool>,
}

impl Nudge {
    /// Asks for an immediate read.
    pub fn read_now(&self) {
        let _ = self.wake.send(());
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
    worker: Option<JoinHandle<()>>,
}

impl SpotifastSource {
    /// `configured_exe` is the path from Settings, if there is one.
    pub fn start(configured_exe: Option<PathBuf>, events: mpsc::Sender<Event>) -> Self {
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (wake, woken) = mpsc::channel();
        let has_session = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            configured_exe,
            has_session: has_session.clone(),
            latest: latest.clone(),
            events,
            stop: stop.clone(),
            failures: 0,
        };
        Self {
            latest,
            nudge: Nudge { wake, has_session },
            stop,
            worker: Some(thread::spawn(move || worker.run(&woken))),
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
}

impl Drop for SpotifastSource {
    /// Waits for the worker so that no child process is left behind. It notices within 50 ms.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.nudge.read_now();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Worker {
    configured_exe: Option<PathBuf>,
    has_session: Arc<AtomicBool>,
    latest: Arc<Mutex<Option<Snapshot>>>,
    events: mpsc::Sender<Event>,
    stop: Arc<AtomicBool>,
    failures: u32,
}

impl Worker {
    fn run(mut self, woken: &mpsc::Receiver<()>) {
        let mut change_announced = false;
        while !self.stop.load(Ordering::Relaxed) {
            let mut interval = self.read();
            if change_announced {
                interval = interval.min(interval::AFTER_CHANGE);
            }
            change_announced = false;
            let gap_end = Instant::now() + MIN_CALL_GAP;
            match woken.recv_timeout(interval) {
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
                Ok(()) => change_announced = true,
            }
            // Let the rest of a burst arrive, then answer all of it with one read.
            while !self.stop.load(Ordering::Relaxed) {
                let gap = gap_end.saturating_duration_since(Instant::now());
                if woken.recv_timeout(gap).is_err() {
                    break;
                }
            }
        }
    }

    /// Reads once and returns how long to wait before the next read.
    fn read(&mut self) -> Duration {
        let Some(exe) = run::find_exe(self.configured_exe.as_deref()) else {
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
            Err(error) => self.failed(format!("could not read Spotifast: {error}")),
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
