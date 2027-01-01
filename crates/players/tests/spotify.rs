//! Reads and controls a stand-in for Spotify through the real Windows media sessions.
//!
//! Ignored, because whoever uses the PC sees the invented song for a few seconds in everything that
//! shows what is playing. Run it with `cargo test -p runout-players --test spotify -- --ignored`.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command as Process, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use runout_players::smtc::{AppFilter, SmtcSource};
use runout_players::{Art, Choice, Command, PlayState, PlayerSource, Players, Reading};

struct Fake(Child);

impl Drop for Fake {
    fn drop(&mut self) {
        // Its input closes, which ends it; this is for when it hangs.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "shows an invented song to whoever uses the PC"]
fn spotify_is_shown_and_takes_commands() {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("spotify");
    std::fs::create_dir_all(&folder).expect("create folder");
    let exe = folder.join("Spotify.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_fake-spotify"), &exe).expect("copy fake");
    let mut process = Process::new(&exe);
    let process = process.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut fake = Fake(process.spawn().expect("start fake"));
    let output = BufReader::new(fake.0.stdout.take().expect("its output"));
    let mut lines = output.lines().map(|line| line.expect("a line"));
    assert_eq!(lines.next().as_deref(), Some("ready"));

    let (events, _inbox) = mpsc::channel();
    let source: Box<dyn PlayerSource> =
        Box::new(SmtcSource::start(AppFilter::default(), None, events));
    let mut players = Players::new(vec![source], Choice::Spotify);
    let mut wait_for = |what: &dyn Fn(&Reading) -> bool, then: Option<Command>| {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            players.refresh();
            if let Some(reading) = players.current()
                && what(reading)
            {
                let reading = reading.clone();
                if let Some(command) = then {
                    assert!(players.command(command));
                }
                return reading;
            }
            assert!(
                Instant::now() < end,
                "never happened: {:?}",
                players.current()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let title = |reading: &Reading| reading.snapshot.track.clone().unwrap_or_default().title;
    let state = |reading: &Reading| reading.snapshot.state;

    let first = wait_for(&|r| title(r) == "Glass Harbour", Some(Command::PlayPause));
    assert!(first.source.is_spotify(), "{:?}", first.source);
    assert!(matches!(first.snapshot.art, Art::Branded(_)));
    assert_eq!(state(&first), PlayState::Playing);
    wait_for(&|r| state(r) == PlayState::Paused, Some(Command::Next));
    wait_for(&|r| title(r) == "Second Tide", Some(Command::Previous));
    wait_for(&|r| title(r) == "Glass Harbour", Some(Command::PlayPause));
    let to = Duration::from_secs(90);
    wait_for(
        &|r| {
            state(r) == PlayState::Playing && !r.snapshot.track.clone().unwrap().duration.is_zero()
        },
        Some(Command::SeekTo(to)),
    );
    wait_for(&|r| r.snapshot.position_at(Instant::now()) >= to, None);
    let pressed: Vec<_> = lines.take(5).collect();
    // Its time begins at five seconds.
    assert_eq!(pressed, ["pause", "next", "previous", "play", "seek 95"]);
}
