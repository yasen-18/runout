//! Runout: a record player on the desktop that shows what is playing.

#![windows_subsystem = "windows"]

mod art;
mod ask;
mod assets;
mod board;
mod director;
mod instance;
mod log;
mod options;
mod settings;
mod show;
mod startup;
mod stats;
mod system;
mod web;

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use runout_desktop::render::SurfaceMode;
use runout_desktop::session::{self, Place, Session};
use runout_desktop::win;
use runout_scene::{Handle, RoomScene};

use board::Board;
use director::Director;
use instance::{Instance, NAMES, Quit};
use options::Options;
use startup::Startup;
use stats::Stats;

type Error = Box<dyn std::error::Error + Send + Sync>;

static STOPPING: AtomicBool = AtomicBool::new(false);

fn main() -> ExitCode {
    // From the Start menu there are no options and no console.
    let from_start_menu = std::env::args_os().len() <= 1;
    if !from_start_menu {
        ask::use_callers_console();
    }
    let options = match options::parse(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(problem) => {
            eprintln!("{problem}");
            return ExitCode::FAILURE;
        }
    };
    let result = if options.help {
        println!("{}", options::HELP);
        Ok(())
    } else if options.quit {
        quit()
    } else {
        start(&options, from_start_menu)
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            if from_start_menu {
                ask::tell_problem(&error.to_string());
            }
            ExitCode::FAILURE
        }
    }
}

fn quit() -> Result<(), Error> {
    match instance::quit_running(NAMES)? {
        Quit::Closed => println!("Runout has stopped."),
        Quit::WasNotRunning => println!("Runout is not running."),
        Quit::StillClosing => return Err("Runout was asked to stop but is still running.".into()),
    }
    Ok(())
}

fn start(options: &Options, from_start_menu: bool) -> Result<(), Error> {
    // Held until everything else is gone.
    let Some(instance) = Instance::claim(NAMES)? else {
        if from_start_menu {
            return if ask::stop_running_one() {
                quit()
            } else {
                Ok(())
            };
        }
        return Err("Runout is already running. `runout --quit` stops it.".into());
    };
    log::open();
    log::record_panics();
    runout_desktop::log::send_to(log::write);
    log::write(&format!("runout {} starts", env!("CARGO_PKG_VERSION")));
    let result = run(options, &instance);
    match &result {
        Ok(()) => log::write("runout ends"),
        Err(error) => log::write_to_file(&format!("runout ends: {error}")),
    }
    result
}

fn run(options: &Options, instance: &Instance) -> Result<(), Error> {
    let program = std::env::current_exe()?;
    let assets = assets::find(program.parent().ok_or("the program has no folder")?)?;
    let path = settings::usual_path().ok_or("LOCALAPPDATA is not set")?;
    let (store, _saver, _is_first) = settings::open(path)?;
    let board = Board::new(store, Startup::new(&program), assets.clone());
    win::use_physical_pixels()?;
    let limit = options.seconds.map(|s| Duration::from_secs(s.into()));
    instance.watch(limit, &STOPPING, end_if_stuck)?;

    let handle = Handle::default();
    let for_scenes = handle.clone();
    let mut session = Session::start(
        session::Options {
            place: Place::Desktop,
            // The room covers every pixel.
            mode: SurfaceMode::Opaque,
            pause_when_covered: !options.draw_when_covered,
            log_fps: false,
        },
        Arc::new(move |_, _| Box::new(RoomScene::new(assets.clone(), for_scenes.clone()))),
    )?;
    let mut animations = system::animations_on();
    let spotifast = options.spotifast.clone().or(board.store.get().spotifast);
    // Dropped before the session, so that nothing wakes a renderer that is closing.
    let director = Director::start(board, spotifast, animations, handle, session.waker())?;

    let mut stats = options.stats.then(Stats::new);
    while !STOPPING.load(Ordering::Acquire) {
        let far_off = Instant::now() + Duration::from_secs(3600);
        session.run_until(far_off, |session| {
            // Windows announces a change to all windows, which ends the wait in `run_until`.
            // Asking is cheaper than telling that message from others.
            let now = system::animations_on();
            if now != animations {
                animations = now;
                director.set_animations(now);
            }
            if let Some(stats) = &mut stats {
                stats.tick(session);
            }
            STOPPING.load(Ordering::Acquire) || !director.is_running()
        });
        if !director.is_running() {
            return Err("the part that follows the players stopped".into());
        }
    }
    if let Some(stats) = &mut stats {
        stats.finish(&session);
    }
    match session.last_problem() {
        Some(problem) if !session.is_attached() => Err(problem.into()),
        _ => Ok(()),
    }
}

/// Ending the process removes its windows, so nothing can stay behind on the desktop.
fn end_if_stuck() {
    std::thread::sleep(instance::CLOSING_LIMIT);
    log::write("closing took too long, ending now");
    std::process::exit(3);
}
