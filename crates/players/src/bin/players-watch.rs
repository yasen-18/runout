//! Prints what is playing as it changes.
//!
//! `players-watch [--seconds N] [--source auto|spotifast|smtc] [--exe PATH] [--browsers]
//! [--compare]`
//!
//! `--compare` adds a line every second with the position each source gives, for testing by hand
//! whether they agree after a pause, seek, skip or minimise.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use runout_players::smtc::{AppFilter, SmtcSource};
use runout_players::spin::Spin;
use runout_players::spotifast::SpotifastSource;
use runout_players::{Art, Choice, Event, PlayState, PlayerSource, Players, Reading, SourceId};

const COMPARE_INTERVAL: Duration = Duration::from_secs(1);

struct Options {
    seconds: u64,
    choice: Choice,
    exe: Option<PathBuf>,
    browsers: bool,
    compare: bool,
}

fn parse_options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        seconds: 10,
        choice: Choice::Auto,
        exe: None,
        browsers: false,
        compare: false,
    };
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--seconds" => {
                options.seconds = value()?
                    .parse()
                    .map_err(|_| "--seconds needs a whole number".to_owned())?;
            }
            "--source" => {
                options.choice = match value()?.as_str() {
                    "auto" => Choice::Auto,
                    "spotifast" => Choice::Spotifast,
                    "smtc" => Choice::MediaSessions,
                    other => return Err(format!("unknown source {other:?}")),
                };
            }
            "--exe" => options.exe = Some(value()?.into()),
            "--browsers" => options.browsers = true,
            "--compare" => options.compare = true,
            _ => return Err(format!("unknown option {arg:?}")),
        }
    }
    Ok(options)
}

fn main() -> ExitCode {
    match parse_options(std::env::args().skip(1)) {
        Ok(options) => {
            watch(options);
            ExitCode::SUCCESS
        }
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::FAILURE
        }
    }
}

fn watch(options: Options) {
    let started = Instant::now();
    let end = started + Duration::from_secs(options.seconds);
    let log = |text: String| println!("{:8.3}  {text}", started.elapsed().as_secs_f64());

    let (events, inbox) = mpsc::channel();
    let mut sources: Vec<Box<dyn PlayerSource>> = Vec::new();
    let mut nudge = None;
    if options.choice != Choice::MediaSessions {
        let spotifast = SpotifastSource::start(options.exe, events.clone());
        nudge = Some(spotifast.nudge());
        sources.push(Box::new(spotifast));
    }
    // Needed for Spotifast too: its own session's events make it read at once.
    let filter = AppFilter {
        browsers: options.browsers,
        ..AppFilter::default()
    };
    sources.push(Box::new(SmtcSource::start(filter, nudge, events)));

    let mut players = Players::new(sources, options.choice);
    log("nothing playing yet".to_owned());
    let mut spin = Spin::default();
    let mut spinning = false;
    let mut next_comparison = started + COMPARE_INTERVAL;
    loop {
        let now = Instant::now();
        if now >= end {
            break;
        }
        if options.compare && now >= next_comparison {
            log(compare(players.readings(), now));
            next_comparison += COMPARE_INTERVAL;
        }
        if spin.is_spinning(now) != spinning {
            spinning = !spinning;
            log(format!(
                "record {}",
                if spinning { "spins" } else { "stops" }
            ));
        }
        let mut wake_at = spin.next_change(now).unwrap_or(end).min(end);
        if options.compare {
            wake_at = wake_at.min(next_comparison);
        }
        let event = match inbox.recv_timeout(wake_at.saturating_duration_since(now)) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        match event {
            Event::Updated => {
                if players.refresh() {
                    log(describe(players.current()));
                }
                let state = players
                    .current()
                    .map_or(PlayState::Stopped, |reading| reading.snapshot.state);
                spin.update(state, Instant::now());
            }
            Event::CliCall { took, outcome } => {
                log(format!("cli call {} ms, {outcome}", took.as_millis()));
            }
            Event::Problem(problem) => log(format!("problem: {problem}")),
        }
    }
    log("done".to_owned());
}

fn name(source: &SourceId) -> &str {
    match source {
        SourceId::Spotifast => "cli",
        SourceId::MediaSession(app) => app,
    }
}

fn compare(readings: &[Reading], now: Instant) -> String {
    let positions: Vec<String> = readings
        .iter()
        .map(|Reading { source, snapshot }| {
            format!(
                "{} {:?} {:.2} s (read {:.1} s ago)",
                name(source),
                snapshot.state,
                snapshot.position_at(now).as_secs_f64(),
                now.saturating_duration_since(snapshot.read_at)
                    .as_secs_f64(),
            )
        })
        .collect();
    format!("compare: {}", positions.join(" | "))
}

fn describe(reading: Option<&Reading>) -> String {
    let Some(Reading { source, snapshot }) = reading else {
        return "nothing playing".to_owned();
    };
    let source = name(source);
    let position = snapshot.position_at(Instant::now()).as_secs();
    let track = snapshot.track.clone().unwrap_or_default();
    let art = match &snapshot.art {
        Art::None => "none".to_owned(),
        Art::Web(address) => address.clone(),
        Art::LocalFile(path) => path.display().to_string(),
        Art::Embedded(image) | Art::Branded(image) => format!("{} bytes", image.len()),
    };
    format!(
        "[{source}] {:?} {position}/{} s  {:?} by {:?} on {:?}  art: {art}",
        snapshot.state,
        track.duration.as_secs(),
        track.title,
        track.artists,
        track.album,
    )
}
