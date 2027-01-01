//! Runout: a record player on the desktop that shows what is playing.

#![windows_subsystem = "windows"]

mod art;
mod ask;
mod assets;
mod board;
mod daylight;
mod director;
mod hands;
mod instance;
mod log;
mod lookup;
mod lyrics;
mod needle;
mod options;
mod settings;
mod show;
mod startup;
mod stats;
mod system;
mod tray;
mod volume;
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
use runout_scene::{Handle, RoomScene, Screens, State};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_NULL};

use board::Board;
use director::{Director, Message};
use hands::Hands;
use instance::{Instance, Names, Quit};
use options::Options;
use settings::{Settings, Store};
use startup::Startup;
use stats::Stats;
use tray::Tray;
use volume::Volume;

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
    runout_scene::log::send_to(log::write);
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

    // SAFETY: no preconditions.
    let main_thread = unsafe { GetCurrentThreadId() };
    board.store.listen(move || {
        // Ends the wait below, so that changes are seen at once.
        // SAFETY: carries no pointers, and fails harmlessly if the thread has ended.
        let _ = unsafe { PostThreadMessageW(main_thread, WM_NULL, WPARAM(0), LPARAM(0)) };
    });

    let handle = Handle::default();
    // The first picture is already the chosen one.
    handle.set(State {
        look: director::look_for(&chosen, daylight::is_day_now(), &assets),
        show_text: chosen.show_text,
        lamp_on: chosen.lamp || !chosen.controls,
        ..State::default()
    });
    let screens = Screens::default();
    let mut mode = mode_for(chosen.background);
    let mut session = if options.no_room {
        None
    } else {
        Some(start_session(options, mode, &assets, &handle, &screens)?)
    };
    let waker = session.as_ref().map_or_else(Waker::default, Session::waker);
    let mut animations = system::animations_on();
    let spotifast = options.spotifast.clone().or(chosen.spotifast);
    // Dropped before the session, so that nothing wakes a renderer that is closing.
    let director = Director::start(board.clone(), spotifast, animations, handle.clone(), waker)?;
    let hands = if options.no_room {
        None
    } else {
        start_hands(&director, screens.clone(), handle.clone())
    };
    // Without it the desktop still works.
    let tray = Tray::start(&names.tray, board.clone(), instance.stopper()?)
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
        if let (Some((hands, _)), Some(session)) = (&hands, session) {
            let is_seen = session.controls().any(|control| !control.is_held());
            hands.watch(is_seen && board.store.get().controls);
        }
        if let Some(stats) = &mut stats {
            stats.tick(session);
        }
        STOPPING.load(Ordering::Acquire) || !director.is_running()
    };
    while !look_around(session.as_ref()) {
        let Some(running) = &mut session else {
            win::pump(None, 1000);
            continue;
        };
        let wanted = || mode_for(board.store.get().background);
        let far_off = Instant::now() + Duration::from_secs(3600);
        running.run_until(far_off, |session| {
            wanted() != mode || look_around(Some(session))
        });
        if wanted() != mode {
            mode = wanted();
            log::write(&format!("starting over with {mode:?}"));
            // The old windows have to go first.
            drop(session.take());
            let new = start_session(options, mode, &assets, &handle, &screens)?;
            director.set_waker(new.waker());
            session = Some(new);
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

/// A see-through window makes Windows blend the whole screen for every frame. The room covers every
/// pixel, so it does without.
fn mode_for(background: bool) -> SurfaceMode {
    if background {
        SurfaceMode::Opaque
    } else {
        SurfaceMode::Visual
    }
}

fn start_session(
    options: &Options,
    mode: SurfaceMode,
    assets: &Path,
    handle: &Handle,
    screens: &Screens,
) -> Result<Session, Error> {
    let options = session::Options {
        place: Place::Desktop,
        mode,
        pause_when_covered: !options.draw_when_covered,
        log_fps: false,
    };
    let (assets, handle, screens) = (assets.to_path_buf(), handle.clone(), screens.clone());
    let scenes = move |monitor, _: &Waker| -> Box<dyn runout_desktop::Scene> {
        let room = RoomScene::new(assets.clone(), handle.clone());
        Box::new(room.touchable(&screens, monitor))
    };
    Session::start(options, Arc::new(scenes))
}

/// The knob and everything that can be clicked. Without them the record still turns.
fn start_hands(director: &Director, screens: Screens, room: Handle) -> Option<(Hands, Volume)> {
    let (volumes, deeds) = (director.messages(), director.messages());
    let start = || -> std::io::Result<_> {
        let volume = Volume::start(move |volume| {
            let _ = volumes.send(Message::Volume(volume));
        })?;
        let hands = Hands::start(screens, room, volume.turner(), move |deed| {
            let _ = deeds.send(Message::Deed(deed));
        })?;
        Ok((hands, volume))
    };
    start()
        .inspect_err(|error| log::write(&format!("nothing can be clicked: {error}")))
        .ok()
}

/// Ending the process removes its windows, so nothing can stay behind on the desktop.
fn end_if_stuck() {
    std::thread::sleep(instance::CLOSING_LIMIT);
    log::write("closing took too long, ending now");
    std::process::exit(3);
}
