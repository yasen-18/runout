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
mod tray;
mod web;
mod window;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use runout_desktop::render::SurfaceMode;
use runout_desktop::session::{self, Place, Session};
use runout_desktop::{Waker, win};
use runout_scene::{Handle, RoomScene, State};

use board::Board;
use director::Director;
use instance::{Instance, Names, Quit};
use options::Options;
use settings::{Settings, Store};
use startup::Startup;
use stats::Stats;
use tray::Tray;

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
        quit(&Names::new(options.instance.as_deref()))
    } else if let Some(file) = &options.picture {
        picture(file, options.scale.unwrap_or(100))
    } else {
        start(&options)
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

fn quit(names: &Names) -> Result<(), Error> {
    match instance::quit_running(names)? {
        Quit::Closed => println!("Runout has stopped."),
        Quit::WasNotRunning => println!("Runout is not running."),
        Quit::StillClosing => return Err("Runout was asked to stop but is still running.".into()),
    }
    Ok(())
}

fn picture(file: &Path, percent: u32) -> Result<(), Error> {
    let program = std::env::current_exe()?;
    win::use_physical_pixels()?;
    let store = Store::unsaved(Settings::default());
    let board = Board::new(store, Startup::new(&program), find_assets(&program)?);
    window::picture::take(board, 96 * percent / 100, file)
}

fn find_assets(program: &Path) -> Result<PathBuf, Error> {
    Ok(assets::find(
        program.parent().ok_or("the program has no folder")?,
    )?)
}

fn start(options: &Options) -> Result<(), Error> {
    let names = Names::new(options.instance.as_deref());
    // Held until everything else is gone.
    let Some(instance) = Instance::claim(&names)? else {
        return meet_running_copy(options, &names);
    };
    let settings = match &options.settings {
        Some(path) => std::path::absolute(path)?,
        None => settings::usual_path().ok_or("LOCALAPPDATA is not set")?,
    };
    log::open(settings.parent().ok_or("the settings file has no folder")?);
    log::record_panics();
    runout_desktop::log::send_to(log::write);
    log::write(&format!("runout {} starts", env!("CARGO_PKG_VERSION")));
    let result = run(options, &names, &instance, settings);
    match &result {
        Ok(()) => log::write("runout ends"),
        Err(error) => log::write_to_file(&format!("runout ends: {error}")),
    }
    result
}

fn meet_running_copy(options: &Options, names: &Names) -> Result<(), Error> {
    if options.at_sign_in {
        return Ok(());
    }
    if options.is_plain() {
        // It may have started a moment ago and not be listening yet.
        for _ in 0..20 {
            if tray::open_settings_of(&names.tray) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Err("Runout is already running. `runout --quit` stops it.".into())
}

fn run(
    options: &Options,
    names: &Names,
    instance: &Instance,
    settings: PathBuf,
) -> Result<(), Error> {
    let program = std::env::current_exe()?;
    let assets = find_assets(&program)?;
    // Dropped last, so that no change is lost.
    let (store, _saver, is_first_start) = settings::open(settings)?;
    let chosen = store.get();
    let board = Board::new(store, Startup::new(&program), assets.clone());
    win::use_physical_pixels()?;
    let limit = options.seconds.map(|s| Duration::from_secs(s.into()));
    instance.watch(limit, &STOPPING, end_if_stuck)?;

    let handle = Handle::default();
    // The first picture is already the chosen one.
    handle.set(State {
        look: director::look_for(&chosen, &assets),
        show_text: chosen.show_text,
        ..State::default()
    });
    let mut session = if options.no_room {
        None
    } else {
        Some(start_session(options, assets, handle.clone())?)
    };
    let waker = session.as_ref().map_or_else(Waker::default, Session::waker);
    let mut animations = system::animations_on();
    let spotifast = options.spotifast.clone().or(chosen.spotifast);
    // Dropped before the session, so that nothing wakes a renderer that is closing.
    let director = Director::start(board.clone(), spotifast, animations, handle, waker)?;
    // Without it the desktop still works.
    let tray = Tray::start(&names.tray, board, instance.stopper()?)
        .inspect_err(|error| log::write(&format!("no icon: {error}")))
        .ok();
    if let Some(tray) = &tray
        && (options.open || (is_first_start && !options.at_sign_in))
    {
        tray.open_settings();
    }

    let mut stats = options.stats.then(Stats::new);
    // True when it is time to stop.
    let mut look_around = |session: Option<&Session>| {
        // Windows announces a change to all windows, which ends the wait below. Asking is cheaper
        // than telling that message from others.
        let now = system::animations_on();
        if now != animations {
            animations = now;
            director.set_animations(now);
        }
        if let Some(stats) = &mut stats {
            stats.tick(session);
        }
        STOPPING.load(Ordering::Acquire) || !director.is_running()
    };
    match &mut session {
        Some(session) => {
            while !look_around(Some(session)) {
                let far_off = Instant::now() + Duration::from_secs(3600);
                session.run_until(far_off, |session| look_around(Some(session)));
            }
        }
        None => {
            while !look_around(None) {
                win::pump(None, 1000);
            }
        }
    }
    if !director.is_running() {
        return Err("the part that follows the players stopped".into());
    }
    if let Some(stats) = &mut stats {
        stats.finish(session.as_ref());
    }
    let problem = session
        .as_ref()
        .filter(|session| !session.is_attached())
        .and_then(Session::last_problem);
    match problem {
        Some(problem) => Err(problem.into()),
        None => Ok(()),
    }
}

fn start_session(options: &Options, assets: PathBuf, handle: Handle) -> Result<Session, Error> {
    let options = session::Options {
        place: Place::Desktop,
        // The room covers every pixel.
        mode: SurfaceMode::Opaque,
        pause_when_covered: !options.draw_when_covered,
        log_fps: false,
    };
    let scenes = move |_, _: &Waker| -> Box<dyn runout_desktop::Scene> {
        Box::new(RoomScene::new(assets.clone(), handle.clone()))
    };
    Session::start(options, Arc::new(scenes))
}

/// Ending the process removes its windows, so nothing can stay behind on the desktop.
fn end_if_stuck() {
    std::thread::sleep(instance::CLOSING_LIMIT);
    log::write("closing took too long, ending now");
    std::process::exit(3);
}
