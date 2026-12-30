//! Draws a spinning test disc behind the desktop icons for a few seconds, then cleans up.

use std::sync::Arc;
use std::time::{Duration, Instant};

use runout_desktop::disc::Disc;
use runout_desktop::metrics::Usage;
use runout_desktop::render::{Error, SurfaceMode};
use runout_desktop::session::{Options, Place, Session};
use runout_desktop::{explore, tree, win};

const HELP: &str = "desktop-proto [--seconds N] [--transparent | --layered] [--fps-log]
              [--ignore-coverage] [--still] [--fake-display-change] [--fake-device-loss]";

struct Arguments {
    seconds: u64,
    options: Options,
    still: bool,
    fake_display_change: bool,
    fake_device_loss: bool,
}

fn parse() -> Result<Arguments, Error> {
    let mut parsed = Arguments {
        seconds: 10,
        options: Options {
            place: Place::Desktop,
            mode: SurfaceMode::Opaque,
            pause_when_covered: true,
            log_fps: false,
        },
        still: false,
        fake_display_change: false,
        fake_device_loss: false,
    };
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        match word.as_str() {
            "--seconds" => parsed.seconds = words.next().ok_or(HELP)?.parse()?,
            "--transparent" => parsed.options.mode = SurfaceMode::Visual,
            "--layered" => parsed.options.mode = SurfaceMode::Layered,
            "--fps-log" => parsed.options.log_fps = true,
            "--still" => parsed.still = true,
            "--ignore-coverage" => parsed.options.pause_when_covered = false,
            "--fake-display-change" => parsed.fake_display_change = true,
            "--fake-device-loss" => parsed.fake_device_loss = true,
            _ => return Err(HELP.into()),
        }
    }
    Ok(parsed)
}

fn main() -> Result<(), Error> {
    let arguments = parse()?;
    win::use_physical_pixels()?;
    exit_even_if_stuck(Duration::from_secs(arguments.seconds + 5));

    let result = run(&arguments);

    let desktop = explore::read_desktop();
    println!("--- after exit\n{desktop}");
    let left_over = desktop
        .windows
        .iter()
        .flat_map(|window| &window.children)
        .filter(|child| child.class.starts_with("Runout"))
        .count();
    println!(
        "our windows left: {left_over}; plan: {:?}",
        tree::plan(&desktop)
    );
    result
}

fn run(arguments: &Arguments) -> Result<(), Error> {
    let start = Instant::now();
    let deadline = start + Duration::from_secs(arguments.seconds);
    println!(
        "before attaching: {:.0} MB private",
        Usage::now().private_bytes as f64 / 1e6
    );
    let (mode, still) = (arguments.options.mode, arguments.still);
    let mut session = Session::start(
        arguments.options,
        Arc::new(move |_, _| {
            let mut disc = Disc::new(mode, 0.0);
            disc.still = still;
            Box::new(disc)
        }),
    )?;

    // Skip start-up, which costs far more than steady drawing.
    let settled = (start + Duration::from_secs(3)).min(deadline);
    session.run_until(settled, |_| false);
    if arguments.fake_display_change {
        session.listener().pretend_display_change();
    }
    if arguments.fake_device_loss {
        session.controls().for_each(|control| control.lose_device());
    }
    let before = Usage::now();
    let frames_before: u64 = session.controls().map(|control| control.frames()).sum();
    session.run_until(deadline, |_| false);
    let after = Usage::now();
    let frames: u64 = session.controls().map(|control| control.frames()).sum();
    println!(
        "steady: {:.2}% CPU, {} frames, {:.0} MB private, {:.0} MB working set, {} rebuilds",
        after.cpu_percent_since(&before),
        frames.saturating_sub(frames_before),
        after.private_bytes as f64 / 1e6,
        after.working_set as f64 / 1e6,
        session.rebuilds
    );
    match session.last_problem() {
        Some(problem) if !session.is_attached() => Err(problem.into()),
        _ => Ok(()),
    }
}

/// A hang must not leave a window on the user's desktop. Ending the process destroys them all.
fn exit_even_if_stuck(limit: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        eprintln!("still running after {limit:?}, exiting");
        std::process::exit(3);
    });
}
