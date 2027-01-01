//! Runs the real reading code against a stand-in for `spotifast.exe`.

use std::path::PathBuf;
use std::process::{self, Child};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use runout_players::spotifast::SpotifastSource;
use runout_players::spotifast::parse::NowPlaying;
use runout_players::spotifast::run::{RunError, now_playing};
use runout_players::{Art, Command, Event, PlayState, PlayerSource, Snapshot, SourceId};

const PLENTY: Duration = Duration::from_secs(10);

/// A private copy of the fake player. Its own file name keeps tests from seeing each other.
struct Fake {
    exe: PathBuf,
    app: Option<Child>,
}

impl Fake {
    fn new(name: &str, mode: &str) -> Self {
        let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).expect("create folder");
        let exe = folder.join(format!("fake-{name}-{}.exe", std::process::id()));
        std::fs::copy(env!("CARGO_BIN_EXE_fake-spotifast"), &exe).expect("copy fake");
        let fake = Self { exe, app: None };
        fake.set_mode(mode);
        fake
    }

    fn set_mode(&self, mode: &str) {
        std::fs::write(self.exe.with_extension("mode"), mode).expect("write mode");
    }

    fn open_app(&mut self) {
        let app = process::Command::new(&self.exe).arg("serve").spawn();
        self.app = Some(app.expect("start fake app"));
    }

    fn close_app(&mut self) {
        if let Some(mut app) = self.app.take() {
            let _ = app.kill();
            let _ = app.wait();
        }
    }

    /// Start and end times of each call, in milliseconds.
    fn calls(&self) -> Vec<(String, u128)> {
        std::fs::read_to_string(self.exe.with_extension("calls"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let (what, time) = line.split_once(' ')?;
                Some((what.to_owned(), time.parse().ok()?))
            })
            .collect()
    }

    fn run(&self) -> Result<NowPlaying, RunError> {
        now_playing(&self.exe, PLENTY, &AtomicBool::new(false))
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.close_app();
    }
}

fn read_with(mode: &str) -> Result<NowPlaying, RunError> {
    Fake::new(&format!("once-{mode}"), mode).run()
}

fn snapshot_with(mode: &str) -> Snapshot {
    let now_playing = read_with(mode).unwrap_or_else(|error| panic!("{mode}: {error}"));
    now_playing.into_snapshot(Instant::now())
}

#[test]
fn commands_arrive_in_order_and_show_at_once() {
    let mut fake = Fake::new("commands", "playing");
    fake.open_app();
    let (events, _inbox) = mpsc::channel();
    let source = SpotifastSource::start(Some(fake.exe.clone()), events);
    // Regular reads are far apart then.
    source.nudge().set_session_exists(true);
    let wait_for = |wanted| {
        let asked = Instant::now();
        while source.readings().first().map(|r| r.snapshot.state) != Some(wanted) {
            assert!(asked.elapsed() < PLENTY, "never {wanted:?}");
            thread::sleep(Duration::from_millis(10));
        }
        asked.elapsed()
    };
    wait_for(PlayState::Playing);
    let other = SourceId::MediaSession("Other".into());
    assert!(!source.command(&other, Command::Next));
    assert!(source.command(&SourceId::Spotifast, Command::PlayPause));
    let took = wait_for(PlayState::Paused);
    assert!(took < Duration::from_secs(3), "{took:?}");
    for command in [Command::Next, Command::Previous, Command::PlayPause] {
        assert!(source.command(&SourceId::Spotifast, command));
    }
    wait_for(PlayState::Playing);
    let to = Duration::from_millis(92_600);
    assert!(source.command(&SourceId::Spotifast, Command::SeekTo(to)));
    let asked = Instant::now();
    while source.readings()[0].snapshot.position != Duration::from_secs(93) {
        assert!(asked.elapsed() < PLENTY, "never went there");
        thread::sleep(Duration::from_millis(10));
    }
    let calls = fake.calls();
    let words = calls.iter().map(|(what, _)| what.as_str());
    let words: Vec<_> = words
        .filter(|what| !["start", "end"].contains(what))
        .collect();
    let wanted = ["play-pause", "next", "previous", "play-pause", "seek-to:93"];
    assert_eq!(words, wanted);
}

#[test]
fn reads_every_supported_shape() {
    for mode in ["playing", "nine", "fourteen", "slow"] {
        let snapshot = snapshot_with(mode);
        assert_eq!(snapshot.state, PlayState::Playing, "{mode}");
        assert_eq!(snapshot.position, Duration::from_millis(61_500), "{mode}");
        let track = snapshot.track.expect("a track");
        assert_eq!(track.title, "Glass Harbour", "{mode}");
    }
    assert_eq!(snapshot_with("nine").art, Art::None);
    assert_eq!(snapshot_with("paused").state, PlayState::Paused);
    assert_eq!(snapshot_with("stopped").state, PlayState::Stopped);
    let track = snapshot_with("unicode").track.expect("a track");
    assert_eq!(track.title, "Стъклен 港 🎧");
}

#[test]
fn refuses_unusable_output() {
    assert!(matches!(
        read_with("failing"),
        Err(RunError::Failed(Some(1)))
    ));
    assert!(matches!(read_with("garbage"), Err(RunError::Parse(_))));
    assert!(matches!(read_with("bytes"), Err(RunError::Unreadable)));
    assert!(matches!(read_with("flood"), Err(RunError::Unreadable)));
    let missing = now_playing(
        &PathBuf::from(r"C:\no-such-folder\spotifast.exe"),
        PLENTY,
        &AtomicBool::new(false),
    );
    assert!(matches!(missing, Err(RunError::Start(_))));
}

#[test]
fn kills_a_call_that_hangs() {
    let fake = Fake::new("hang", "hanging");
    let started = Instant::now();
    let timeout = Duration::from_millis(600);
    let result = now_playing(&fake.exe, timeout, &AtomicBool::new(false));
    assert!(matches!(result, Err(RunError::TimedOut)));
    assert!(started.elapsed() < Duration::from_secs(3));
    // Windows refuses to delete the file of a running program.
    std::fs::remove_file(&fake.exe).expect("the child should be gone");
}

#[test]
fn closing_the_app_interrupts_a_call() {
    let fake = Fake::new("cancel", "hanging");
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let call = scope.spawn(|| now_playing(&fake.exe, PLENTY, &stop));
        thread::sleep(Duration::from_millis(300));
        let stopped_at = Instant::now();
        stop.store(true, Ordering::Relaxed);
        let result = call.join().expect("no panic");
        assert!(matches!(result, Err(RunError::Cancelled)));
        assert!(stopped_at.elapsed() < Duration::from_secs(1));
    });
}

/// Waits until the source reports `wanted`, or fails after `limit`.
fn wait_for(source: &SpotifastSource, wanted: Option<PlayState>, limit: Duration) {
    let deadline = Instant::now() + limit;
    loop {
        let state = source.readings().first().map(|r| r.snapshot.state);
        if state == wanted {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "wanted {wanted:?}, still {state:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn follows_the_app_and_never_overlaps_calls() {
    let mut fake = Fake::new("follow", "slow");
    let (events, _inbox) = mpsc::channel();
    fake.open_app();
    let source = SpotifastSource::start(Some(fake.exe.clone()), events);
    // Reading must be instant even while a slow call is under way.
    let asked = Instant::now();
    assert!(source.readings().is_empty());
    assert!(asked.elapsed() < Duration::from_millis(100));
    wait_for(&source, Some(PlayState::Playing), Duration::from_secs(5));

    // Hurrying it along must not start a second call beside the first.
    for _ in 0..20 {
        source.nudge().read_now();
        thread::sleep(Duration::from_millis(50));
    }
    fake.set_mode("paused");
    source.nudge().read_now();
    wait_for(&source, Some(PlayState::Paused), Duration::from_secs(4));
    drop(source);

    let calls = fake.calls();
    assert!(calls.len() >= 4, "{calls:?}");
    for (index, (what, _)) in calls.iter().enumerate() {
        let expected = if index % 2 == 0 { "start" } else { "end" };
        assert_eq!(what, expected, "{calls:?}");
    }
}

#[test]
fn reads_rarely_while_a_session_announces_changes() {
    let mut fake = Fake::new("session", "playing");
    let (events, _inbox) = mpsc::channel();
    fake.open_app();
    let source = SpotifastSource::start(Some(fake.exe.clone()), events);
    source.nudge().set_session_exists(true);
    wait_for(&source, Some(PlayState::Playing), Duration::from_secs(5));
    // Long enough for the first read, the one for the new session, and its follow-up.
    thread::sleep(Duration::from_millis(2500));
    let settled = fake.calls().len();
    thread::sleep(Duration::from_millis(2500));
    assert_eq!(fake.calls().len(), settled, "should have gone quiet");

    fake.set_mode("paused");
    source.nudge().read_now();
    wait_for(&source, Some(PlayState::Paused), Duration::from_secs(1));

    // Losing the session brings regular reads back.
    source.nudge().set_session_exists(false);
    fake.set_mode("playing");
    wait_for(&source, Some(PlayState::Playing), Duration::from_secs(5));
    let before = fake.calls().len();
    thread::sleep(Duration::from_millis(2500));
    assert!(fake.calls().len() > before);
}

#[test]
fn does_not_run_the_command_while_the_app_is_closed() {
    let fake = Fake::new("closed", "playing");
    let (events, inbox) = mpsc::channel();
    let source = SpotifastSource::start(Some(fake.exe.clone()), events);
    thread::sleep(Duration::from_millis(500));
    source.nudge().read_now();
    thread::sleep(Duration::from_millis(500));
    assert!(source.readings().is_empty());
    drop(source);
    assert!(fake.calls().is_empty());
    assert_eq!(inbox.iter().count(), 0);
}

#[test]
fn clears_the_track_when_the_app_closes() {
    let mut fake = Fake::new("quit", "playing");
    let (events, inbox) = mpsc::channel();
    fake.open_app();
    let source = SpotifastSource::start(Some(fake.exe.clone()), events);
    wait_for(&source, Some(PlayState::Playing), Duration::from_secs(5));
    fake.close_app();
    source.nudge().read_now();
    wait_for(&source, None, Duration::from_secs(3));
    drop(source);
    let reported_a_call = inbox
        .iter()
        .any(|event| matches!(event, Event::CliCall { outcome, .. } if outcome == "ok"));
    assert!(reported_a_call);
}

#[test]
fn survives_one_bad_answer() {
    let mut fake = Fake::new("hiccup", "playing");
    let (events, inbox) = mpsc::channel();
    fake.open_app();
    let source = SpotifastSource::start(Some(fake.exe.clone()), events);
    wait_for(&source, Some(PlayState::Playing), Duration::from_secs(5));

    fake.set_mode("garbage");
    let wait_for_problem = || {
        source.nudge().read_now();
        let deadline = Instant::now() + Duration::from_secs(5);
        while let Ok(event) = inbox.recv_timeout(deadline - Instant::now()) {
            if matches!(event, Event::Problem(_)) {
                return;
            }
        }
        panic!("the bad answer was not reported");
    };
    wait_for_problem();
    assert_eq!(source.readings().len(), 1);
    wait_for_problem();
    wait_for(&source, None, Duration::from_secs(1));
}
