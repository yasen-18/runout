//! Checks what unit tests cannot, using small windows of its own instead of the real desktop.
//!
//! A helper process stands in for Explorer: it owns a miniature `Progman` (wallpaper below,
//! "icons" on top) that can be closed or killed, and windows that can cover a pretend monitor.
//! Only those windows are ever read back; the user's screen is not captured.

use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child as Process, ChildStdin, Command, Stdio};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use runout_desktop::disc::Disc;
use runout_desktop::geometry::Rect;
use runout_desktop::render::{self, Error, SurfaceMode};
use runout_desktop::session::{Options, Place, Session};
use runout_desktop::tree::{AttachPlan, Layout, WindowId};
use runout_desktop::watch::Watcher;
use runout_desktop::{explore, win};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_TOPMOST, LWA_ALPHA, LWA_COLORKEY,
    PW_RENDERFULLCONTENT, RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SetLayeredWindowAttributes, SetWindowPos, ShowWindow, WINDOW_EX_STYLE, WNDCLASSW, WS_CHILD,
    WS_CLIPSIBLINGS, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE, WindowFromPoint,
};
use windows::core::{PCWSTR, w};

const FAKE_DESKTOP: Rect = Rect::new(40, 40, 360, 280);
const FAKE_MONITOR: Rect = Rect::new(40, 300, 360, 400);
/// Blue, green, red: the order pixels are read back in.
const WALLPAPER: [u8; 3] = [200, 140, 30];
const ICON: [u8; 3] = [40, 220, 240];
const KEY: [u8; 3] = [255, 0, 255];
const HELPER_LIFETIME: Duration = Duration::from_secs(14);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn main() -> Result<(), Error> {
    win::use_physical_pixels()?;
    let words: Vec<String> = std::env::args().skip(1).collect();
    match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--helper"] => helper(),
        [] => run_checks(10),
        ["--seconds", seconds] => run_checks(seconds.parse()?),
        _ => Err("desktop-selftest [--seconds N]".into()),
    }
}

/// Returns what it saw, for the log.
type Check = fn() -> Result<String, Error>;

fn run_checks(seconds: u64) -> Result<(), Error> {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(seconds));
        eprintln!("FAIL out of time after {seconds} s");
        std::process::exit(3);
    });
    let checks: [(&str, Check); 7] = [
        ("off-screen frame", check_snapshot),
        ("transparent composition", || {
            check_composition(SurfaceMode::Visual)
        }),
        ("opaque composition", || {
            check_composition(SurfaceMode::Opaque)
        }),
        ("layered composition", || {
            check_composition(SurfaceMode::Layered)
        }),
        ("parent closed", || check_lost_parent(false)),
        ("parent process killed", || check_lost_parent(true)),
        ("coverage events", check_coverage),
    ];
    let mut failed = 0;
    for (name, check) in checks {
        match check() {
            Ok(detail) => println!("PASS {name}: {detail}"),
            Err(error) => {
                failed += 1;
                println!("FAIL {name}: {error}");
            }
        }
    }
    if failed > 0 {
        return Err(format!("{failed} checks failed").into());
    }
    Ok(())
}

// ---- checks ----

struct Image {
    size: (u32, u32),
    pixels: Vec<u8>,
}

impl Image {
    fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let start = ((y * self.size.0 + x) * 4) as usize;
        [0, 1, 2, 3].map(|channel| self.pixels[start + channel])
    }

    /// Writes a 32-bit BMP with the rows stored top first.
    fn save(&self, path: &str) -> std::io::Result<()> {
        let path = Path::new(path);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let mut file = Vec::with_capacity(self.pixels.len() + 54);
        file.extend(b"BM");
        file.extend((self.pixels.len() as u32 + 54).to_le_bytes());
        file.extend([0; 4]);
        for value in [
            54,
            40,
            self.size.0,
            self.size.1.wrapping_neg(),
            1 | (32 << 16),
        ] {
            file.extend(value.to_le_bytes());
        }
        file.extend([0; 24]);
        file.extend(&self.pixels);
        std::fs::write(path, file)
    }
}

fn near(pixel: [u8; 4], colour: [u8; 3]) -> bool {
    pixel.iter().zip(colour).all(|(a, b)| a.abs_diff(b) <= 3)
}

fn expect(what: &str, ok: bool, pixel: [u8; 4]) -> Result<(), Error> {
    if ok {
        Ok(())
    } else {
        Err(format!("{what} is {pixel:?}").into())
    }
}

fn check_snapshot() -> Result<String, Error> {
    let size = (960, 600);
    let image = Image {
        size,
        pixels: render::snapshot(
            &mut Disc::new(SurfaceMode::Visual, 0.5),
            size,
            Instant::now(),
        )?,
    };
    image.save("target/proto/disc-transparent.bmp")?;
    let (corner, hole) = (image.at(2, 2), image.at(480, 300));
    let (record, shadow) = (image.at(480, 300 + 150), image.at(480, 300 + 187));
    expect("corner", corner == [0; 4], corner)?;
    expect("spindle hole alpha", hole[3] < 130, hole)?;
    expect("record alpha", record[3] == 255, record)?;
    expect("shadow alpha", (20..200).contains(&shadow[3]), shadow)?;
    Ok(format!("corner alpha 0, record 255, shadow {}", shadow[3]))
}

fn window_options(helper: &Helper, mode: SurfaceMode) -> Options {
    Options {
        place: Place::Window(
            AttachPlan {
                layout: Layout::ProgmanWithWorker,
                parent: helper.windows[0],
                insert_after: Some(helper.windows[1]),
            },
            FAKE_DESKTOP,
        ),
        mode,
        pause_when_covered: false,
        log_fps: false,
    }
}

fn start(helper: &Helper, mode: SurfaceMode) -> Result<Session, Error> {
    Session::start(
        window_options(helper, mode),
        Arc::new(move |_, _| Box::new(Disc::new(mode, 0.0))),
    )
}

fn soon(seconds: f32) -> Instant {
    Instant::now() + Duration::from_secs_f32(seconds)
}

fn drew(session: &Session, frames: u64) -> bool {
    session.controls().all(|control| control.frames() >= frames)
}

fn check_composition(mode: SurfaceMode) -> Result<String, Error> {
    let helper = Helper::start()?;
    let mut session = start(&helper, mode)?;
    session.run_until(soon(2.0), |session| drew(session, 20));
    if !drew(&session, 20) {
        return Err("fewer than 20 frames in 2 s".into());
    }

    let image = capture_own_window(
        explore::hwnd(helper.windows[0]),
        (FAKE_DESKTOP.width() as u32, FAKE_DESKTOP.height() as u32),
    )?;
    image.save(&format!("target/proto/composed-{mode:?}.bmp").to_lowercase())?;

    let (corner, icon) = (image.at(300, 10), image.at(12, 12));
    let record = image.at(160, 120 + 52);
    let shadow = image.at(160, 120 + 75);
    expect("icon", near(icon, ICON), icon)?;
    expect("record", record[..3].iter().all(|v| *v < 100), record)?;
    let see_through = near(corner, WALLPAPER);
    expect(
        "background",
        see_through == (mode == SurfaceMode::Visual),
        corner,
    )?;
    if see_through {
        let blended = shadow[0] < WALLPAPER[0] - 10 && shadow[0] > WALLPAPER[0] / 3;
        expect("shadow", blended, shadow)?;
    }

    // The point under our window must still belong to the helper, as it would to Explorer.
    let middle = POINT { x: 200, y: 160 };
    // SAFETY: a plain query.
    let hit = explore::id(unsafe { WindowFromPoint(middle) });
    if !helper.windows.contains(&hit) {
        return Err(format!("mouse would hit {hit}, not the desktop").into());
    }

    let mut recovered = String::new();
    if mode == SurfaceMode::Visual {
        let before: u64 = session.controls().map(|control| control.frames()).sum();
        session.controls().for_each(|control| control.lose_device());
        session.run_until(soon(2.0), |session| drew(session, before + 20));
        if !drew(&session, before + 20) {
            return Err("no frames after losing the GPU device".into());
        }
        recovered = ", drew again after device loss".into();
    }
    Ok(format!(
        "background {corner:?}, shadow {shadow:?}, icon on top, mouse passes through{recovered}"
    ))
}

fn check_lost_parent(kill: bool) -> Result<String, Error> {
    let mut helper = Helper::start()?;
    let mut session = start(&helper, SurfaceMode::Visual)?;
    session.run_until(soon(2.0), |session| drew(session, 5));
    let controls: Vec<_> = session.controls().cloned().collect();

    let start = Instant::now();
    if kill {
        helper.process.kill()?;
    } else {
        helper.send("close")?;
    }
    let lost = || controls.iter().all(|control| control.window_lost());
    session.run_until(soon(1.5), |_| lost());
    if !lost() {
        return Err("our window was not reported as destroyed".into());
    }
    let noticed = start.elapsed();
    // Long enough for the session to try re-attaching to the missing parent at least once.
    session.run_until(soon(0.5), |_| false);
    Ok(format!("noticed in {} ms, no crash", noticed.as_millis()))
}

fn check_coverage() -> Result<String, Error> {
    let mut helper = Helper::start()?;
    let (sender, changes) = mpsc::channel();
    let watcher = Watcher::start(
        vec![FAKE_MONITOR],
        Some(helper.process.id()),
        move |covered| {
            let _ = sender.send(covered[0]);
        },
        |error| println!("coverage watcher: {error}"),
    )?;
    let wait_for = |step: &str, wanted: bool| -> Result<u128, Error> {
        let start = Instant::now();
        match changes.recv_timeout(Duration::from_millis(1500)) {
            Ok(covered) if covered == wanted => Ok(start.elapsed().as_millis()),
            other => Err(format!("{step}: expected {wanted}, got {other:?}").into()),
        }
    };
    wait_for("start", false)?;
    let mut slowest = 0;
    for (command, covered) in [
        ("halves", true),
        ("gap", false),
        ("halves", true),
        ("hide", false),
    ] {
        helper.send(command)?;
        slowest = slowest.max(wait_for(command, covered)?);
    }
    helper.send("halves")?;
    wait_for("halves", true)?;
    helper.process.kill()?;
    slowest = slowest.max(wait_for("killed", false)?);
    drop(watcher);
    Ok(format!(
        "two halves, 1 px gap, hidden and killed all noticed, slowest {slowest} ms"
    ))
}

/// Reads one window's own picture from the compositor. Used only on the helper's window.
fn capture_own_window(window: HWND, size: (u32, u32)) -> Result<Image, Error> {
    let description = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size.0 as i32,
            biHeight: -(size.1 as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let length = (size.0 * size.1 * 4) as usize;
    let mut bits = std::ptr::null_mut();
    // SAFETY: the bitmap owns `length` bytes at `bits` until it is deleted at the end, and the
    // pixels are copied out before that.
    unsafe {
        let context = CreateCompatibleDC(None);
        let bitmap = CreateDIBSection(
            Some(context),
            &description,
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        )?;
        let previous = SelectObject(context, bitmap.into());
        let printed = PrintWindow(window, context, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT));
        let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), length).to_vec();
        SelectObject(context, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(context);
        if !printed.as_bool() {
            return Err("PrintWindow failed".into());
        }
        Ok(Image { size, pixels })
    }
}

// ---- helper process ----

/// The stand-in for Explorer, ended when dropped.
struct Helper {
    process: Process,
    input: ChildStdin,
    /// Fake `Progman`, its icon layer, wallpaper layer and one icon.
    windows: Vec<WindowId>,
}

impl Helper {
    fn start() -> Result<Self, Error> {
        let mut process = Command::new(std::env::current_exe()?)
            .arg("--helper")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        let input = process.stdin.take().ok_or("helper has no input")?;
        let output = process.stdout.take().ok_or("helper has no output")?;
        let mut helper = Self {
            process,
            input,
            windows: Vec::new(),
        };
        let mut line = String::new();
        BufReader::new(output).read_line(&mut line)?;
        for word in line.split_whitespace() {
            helper.windows.push(WindowId(word.parse()?));
        }
        if helper.windows.len() != 4 {
            return Err("helper did not start".into());
        }
        Ok(helper)
    }

    fn send(&mut self, command: &str) -> std::io::Result<()> {
        writeln!(self.input, "{command}")?;
        self.input.flush()
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

unsafe extern "system" fn plain_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: forwards the original arguments.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

fn colour([blue, green, red]: [u8; 3]) -> COLORREF {
    COLORREF(u32::from_le_bytes([red, green, blue, 0]))
}

fn register(name: PCWSTR, fill: [u8; 3]) -> Result<(), Error> {
    // SAFETY: static names and a procedure that lives as long as the program; the brush is
    // owned by the class from here on.
    let atom = unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(plain_procedure),
            hInstance: GetModuleHandleW(None)?.into(),
            hbrBackground: CreateSolidBrush(colour(fill)),
            lpszClassName: name,
            ..Default::default()
        })
    };
    if atom == 0 {
        return Err(windows::core::Error::from_thread().into());
    }
    Ok(())
}

fn create(
    class: PCWSTR,
    ex_style: WINDOW_EX_STYLE,
    place: Rect,
    parent: Option<HWND>,
) -> Result<HWND, Error> {
    let style = match parent {
        Some(_) => WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
        None => WS_POPUP,
    };
    // SAFETY: the class is registered and `parent` is a window of this thread.
    Ok(unsafe {
        CreateWindowExW(
            ex_style,
            class,
            w!("Runout self-test"),
            style,
            place.left,
            place.top,
            place.width(),
            place.height(),
            parent,
            None,
            Some(GetModuleHandleW(None)?.into()),
            None,
        )
    }?)
}

fn show(window: HWND, place: Rect) -> Result<(), Error> {
    // SAFETY: a window of this thread; SWP_NOACTIVATE keeps the user's focus where it is.
    Ok(unsafe {
        SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            place.left,
            place.top,
            place.width(),
            place.height(),
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
    }?)
}

fn helper() -> Result<(), Error> {
    register(w!("RunoutTestWallpaper"), WALLPAPER)?;
    register(w!("RunoutTestKey"), KEY)?;
    register(w!("RunoutTestIcon"), ICON)?;

    let floating = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
    let area = Rect::new(0, 0, FAKE_DESKTOP.width(), FAKE_DESKTOP.height());
    // Same shape as Explorer's: no bitmap of its own, icons first, wallpaper last.
    let progman = create(
        w!("RunoutTestKey"),
        floating | WS_EX_NOREDIRECTIONBITMAP,
        FAKE_DESKTOP,
        None,
    )?;
    let icons = create(w!("RunoutTestKey"), WS_EX_LAYERED, area, Some(progman))?;
    let wallpaper = create(
        w!("RunoutTestWallpaper"),
        WS_EX_LAYERED,
        area,
        Some(progman),
    )?;
    let icon = create(
        w!("RunoutTestIcon"),
        WINDOW_EX_STYLE(0),
        Rect::new(4, 4, 24, 24),
        Some(icons),
    )?;
    // SAFETY: windows of this thread.
    unsafe {
        SetLayeredWindowAttributes(icons, colour(KEY), 0, LWA_COLORKEY)?;
        SetLayeredWindowAttributes(wallpaper, COLORREF(0), 255, LWA_ALPHA)?;
    }
    show(progman, FAKE_DESKTOP)?;

    let middle = (FAKE_MONITOR.left + FAKE_MONITOR.right) / 2;
    let left_half = Rect {
        right: middle,
        ..FAKE_MONITOR
    };
    let right_half = Rect {
        left: middle,
        ..FAKE_MONITOR
    };
    let covers = [
        create(w!("RunoutTestWallpaper"), floating, left_half, None)?,
        create(w!("RunoutTestIcon"), floating, right_half, None)?,
    ];

    win::pump(None, 50);
    let ids = [progman, icons, wallpaper, icon].map(|window| explore::id(window).0.to_string());
    println!("{}", ids.join(" "));

    let (sender, commands) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let end = Instant::now() + HELPER_LIFETIME;
    while Instant::now() < end {
        win::pump(None, 10);
        match commands.try_recv().as_deref() {
            Ok("halves") => {
                show(covers[0], left_half)?;
                show(covers[1], right_half)?;
            }
            Ok("gap") => {
                let narrower = Rect {
                    left: right_half.left + 1,
                    ..right_half
                };
                show(covers[1], narrower)?;
            }
            // SAFETY: windows of this thread.
            Ok("hide") => unsafe {
                let _ = ShowWindow(covers[0], SW_HIDE);
            },
            // SAFETY: as above; destroying the parent also destroys the wallpaper child that
            // the other process placed in it, exactly as Explorer does when it exits.
            Ok("close") => unsafe { DestroyWindow(progman) }?,
            Ok(_) | Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => break,
        }
    }
    Ok(())
}
