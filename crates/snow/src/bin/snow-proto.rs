//! Snows on the real desktop for a few seconds, then reports what it cost.
//!
//! `snow-proto [--seconds N] [--flakes N] [--log] [--measure] [--still]`

use runout_snow::layer::{SnowLayer, State, Timing};
use runout_snow::overlay::{OwnedWindow, module, register_class};
use runout_snow::windows_scan::{Monitor, primary_monitor};
use runout_snow::{bmp, usage};
use std::error::Error;
use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, FindWindowW, GWL_EXSTYLE, GetWindowLongPtrW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, ShowWindow, WINDOW_EX_STYLE,
    WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WindowFromPoint,
};
use windows::core::{PCWSTR, w};

struct Options {
    seconds: f32,
    flakes: usize,
    log: bool,
    /// Do the full work for the two test windows and the taskbar even if other windows cover the desktop.
    measure: bool,
    /// Leave the two test windows where they are.
    still: bool,
}

fn options() -> Result<Options, Box<dyn Error>> {
    let mut options = Options {
        seconds: 10.0,
        flakes: 2000,
        log: false,
        measure: false,
        still: false,
    };
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        let mut value = || arguments.next().ok_or(format!("{argument} needs a value"));
        match argument.as_str() {
            "--seconds" => options.seconds = value()?.parse::<f32>()?.clamp(1.0, 60.0),
            "--flakes" => options.flakes = value()?.parse::<usize>()?.clamp(1, 20_000),
            "--log" => options.log = true,
            "--measure" => options.measure = true,
            "--still" => options.still = true,
            _ => return Err(format!("unknown option {argument}").into()),
        }
    }
    Ok(options)
}

fn main() -> Result<(), Box<dyn Error>> {
    let options = options()?;
    // SAFETY: called before any window exists.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }?;
    let monitor = primary_monitor()?;
    let launched = Instant::now();
    let landing = [
        TestWindow::open(&monitor, [0.12, 0.45, 0.26, 0.22])?,
        TestWindow::open(&monitor, [0.55, 0.30, 0.30, 0.25])?,
    ];
    let rehearsal = options.measure.then(|| {
        landing
            .iter()
            .map(|test| test.window.handle())
            .chain(taskbar())
            .map(|window| window.0 as isize)
            .collect()
    });
    let mut layer = SnowLayer::new(monitor, options.flakes, 2026, rehearsal)?;
    println!(
        "monitor {}x{} at {:.0}%, adapter {}, {} flakes, ready in {:.0} ms",
        monitor.rect.width(),
        monitor.rect.height(),
        monitor.scale * 100.0,
        layer.overlay().adapter_name(),
        options.flakes,
        launched.elapsed().as_secs_f32() * 1000.0
    );

    let started = Instant::now();
    let mut used = [StateUse::default(); 2];
    let length = Duration::from_secs_f32(options.seconds);
    let mut next_line = Duration::ZERO;
    let mut last_state = None;
    let mut checked = false;
    loop {
        let elapsed = started.elapsed();
        if elapsed >= length {
            break;
        }
        if !options.still {
            let progress = elapsed.as_secs_f32() / options.seconds;
            landing[0].slide(progress)?;
            landing[1].widen(progress)?;
        }
        let before = (
            Instant::now(),
            usage::cpu_time()?,
            usage::thread_cpu_time()?,
        );
        layer.tick(length - elapsed)?;
        let share = &mut used[usize::from(layer.state() == State::Snowing)];
        share.wall += before.0.elapsed();
        share.cpu += usage::cpu_time()?.saturating_sub(before.1);
        share.own_thread += usage::thread_cpu_time()?.saturating_sub(before.2);

        if last_state != Some(layer.state()) {
            println!("{:5.2}s {:?}", elapsed.as_secs_f32(), layer.state());
            last_state = Some(layer.state());
        }
        if !checked && layer.state() == State::Snowing && layer.stats.frames > 10 {
            checked = true;
            check_desktop_untouched(&monitor, layer.overlay().handle());
        }
        if options.log && elapsed >= next_line {
            next_line += Duration::from_secs(1);
            println!(
                "{:5.2}s frames {:4} landed {:5} settled {:6.0} px powder made {:5} ledges {} exposed {} events {} CPU {} ms ours {} ms",
                elapsed.as_secs_f32(),
                layer.stats.frames,
                layer.sim().landed(),
                layer.sim().settled_area(),
                layer.sim().shed(),
                layer.layout().ledges.len(),
                layer
                    .layout()
                    .ledges
                    .iter()
                    .filter(|l| !l.exposed.is_empty())
                    .count(),
                layer.events_received(),
                usage::cpu_time()?.as_millis(),
                usage::thread_cpu_time()?.as_millis(),
            );
        }
    }
    let wall = started.elapsed().as_secs_f64();
    let stats = layer.stats;
    println!(
        "ran {wall:.2} s, {} frames, {} events, memory {} MB",
        stats.frames,
        layer.events_received(),
        usage::memory()? / 1_000_000
    );
    used[0].print("idle", 0);
    used[1].print("snowing", stats.frames);
    for (name, timing) in [
        ("step", stats.steps),
        ("scan", stats.scans),
        ("build", stats.builds),
        ("present", stats.presents),
    ] {
        print_timing(name, &timing);
    }

    let (width, height, pixels) = layer.picture()?;
    let path = Path::new("target/proto/snow.bmp");
    bmp::write(path, width, height, &pixels)?;
    let drawn_inside_windows = layer
        .layout()
        .occluders
        .iter()
        .flat_map(|r| (r.top..r.bottom).flat_map(move |y| (r.left..r.right).map(move |x| (x, y))))
        .filter(|(x, y)| pixels[(*y as usize * width as usize + *x as usize) * 4 + 3] != 0)
        .count();
    let drawn = pixels
        .iter()
        .skip(3)
        .step_by(4)
        .filter(|a| **a != 0)
        .count();
    println!(
        "picture {}: {drawn} pixels drawn, {drawn_inside_windows} of them inside windows",
        path.display()
    );
    if let Some(pixels) = layer.rehearsal_picture()? {
        let path = Path::new("target/proto/snow-rehearsal.bmp");
        bmp::write(path, width, height, &pixels)?;
    }
    Ok(())
}

/// Time and processor use while the overlay was in one kind of state.
#[derive(Clone, Copy, Default)]
struct StateUse {
    wall: Duration,
    cpu: Duration,
    own_thread: Duration,
}

impl StateUse {
    fn print(&self, name: &str, frames: u32) {
        let wall = self.wall.as_secs_f64();
        if wall < 0.1 {
            println!("{name}: hardly any time");
            return;
        }
        let processors = std::thread::available_parallelism().map_or(1, |count| count.get());
        println!(
            "{name}: {wall:.2} s at {:.1} fps, CPU {:.0} ms ({:.0} ms on our thread) = {:.2}% of all {processors} processors",
            f64::from(frames) / wall,
            self.cpu.as_secs_f64() * 1000.0,
            self.own_thread.as_secs_f64() * 1000.0,
            self.cpu.as_secs_f64() / wall / processors as f64 * 100.0
        );
    }
}

fn print_timing(name: &str, timing: &Timing) {
    println!(
        "{name:8} {:5} times, mean {:7.1} us, worst {:7.1} us",
        timing.count,
        timing.mean().as_secs_f64() * 1e6,
        timing.worst.as_secs_f64() * 1e6
    );
}

/// Confirms, without sending input, that the pointer would reach what is underneath and the taskbar stays on top.
fn check_desktop_untouched(monitor: &Monitor, overlay: HWND) {
    let rect = monitor.rect;
    let mut hits = 0;
    for row in 1..10 {
        for column in 1..10 {
            let point = POINT {
                x: rect.left + rect.width() * column / 10,
                y: rect.top + rect.height() * row / 10,
            };
            // SAFETY: only asks which window is there.
            hits += u32::from(unsafe { WindowFromPoint(point) } == overlay);
        }
    }
    let taskbar_on_top = taskbar().is_some_and(|bar| {
        // SAFETY: only reads the window's style.
        let ex_style = unsafe { GetWindowLongPtrW(bar, GWL_EXSTYLE) } as u32;
        ex_style & WS_EX_TOPMOST.0 != 0
    });
    println!(
        "overlay catches the pointer at {hits} of 81 points, taskbar on top: {taskbar_on_top}"
    );
}

fn taskbar() -> Option<HWND> {
    // SAFETY: only looks a window up; the class name is a static string.
    unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }.ok()
}

/// A plain window for snow to land on.
struct TestWindow {
    window: OwnedWindow,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
}

impl TestWindow {
    /// `place` is left, top, width and height as shares of the monitor.
    fn open(monitor: &Monitor, place: [f32; 4]) -> Result<Self, Box<dyn Error>> {
        const CLASS: PCWSTR = w!("RunoutSnowTest");
        register_class(CLASS, Some(test_procedure))?;
        let share = |of: i32, part: f32| (of as f32 * part) as i32;
        let left = monitor.rect.left + share(monitor.rect.width(), place[0]);
        let top = monitor.rect.top + share(monitor.rect.height(), place[1]);
        let width = share(monitor.rect.width(), place[2]);
        let height = share(monitor.rect.height(), place[3]);
        // SAFETY: the class is registered, the strings are static, and no pointer is passed on.
        let window = OwnedWindow::new(unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                CLASS,
                w!("Snow test (closes by itself)"),
                WS_OVERLAPPEDWINDOW,
                left,
                top,
                width,
                height,
                None,
                None,
                Some(module()?),
                None,
            )
        }?);
        // SAFETY: the window is alive and belongs to this thread. It must not take focus from the user.
        let _ = unsafe { ShowWindow(window.handle(), SW_SHOWNOACTIVATE) };
        Ok(Self {
            window,
            left,
            top,
            width,
            height,
        })
    }

    /// Moves sideways and back around the middle of the run, which should shed the snow.
    fn slide(&self, progress: f32) -> windows::core::Result<()> {
        if !(0.55..0.65).contains(&progress) {
            return Ok(());
        }
        let offset = ((progress - 0.55) / 0.1 * std::f32::consts::PI).sin() * 80.0;
        self.place(self.left + offset as i32, self.width)
    }

    /// Grows to the right late in the run, which should keep the snow.
    fn widen(&self, progress: f32) -> windows::core::Result<()> {
        if !(0.75..0.85).contains(&progress) {
            return Ok(());
        }
        self.place(self.left, self.width + ((progress - 0.75) * 1000.0) as i32)
    }

    fn place(&self, left: i32, width: i32) -> windows::core::Result<()> {
        // SAFETY: the window belongs to this thread; a closed one only gives an error.
        unsafe {
            SetWindowPos(
                self.window.handle(),
                None,
                left,
                self.top,
                width,
                self.height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )
        }
    }
}

unsafe extern "system" fn test_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: passes on exactly what Windows delivered.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}
