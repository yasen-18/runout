//! Runs real sessions inside hidden windows of the test's own, so nothing appears on screen.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use runout_desktop::disc::Disc;
use runout_desktop::geometry::Rect;
use runout_desktop::render::SurfaceMode;
use runout_desktop::session::{Options, Place, Session};
use runout_desktop::tree::{AttachPlan, ICON_VIEW, Layout, WORKER, WindowId};
use runout_desktop::{Factory, Next, Scene, Target, explore};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_BOTTOM, HWND_TOP, RegisterClassW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetParent, SetWindowPos, WINDOW_EX_STYLE, WNDCLASSW,
    WS_CHILD, WS_CLIPSIBLINGS, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR};

const AREA: Rect = Rect::new(0, 0, 320, 240);

unsafe extern "system" fn plain_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: forwards the original arguments.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// Creates a hidden window. Classes are private to this program, whatever their names.
fn create(class: &str, parent: Option<HWND>) -> HWND {
    let name = HSTRING::from(class);
    let style = match parent {
        Some(_) => WS_CHILD | WS_CLIPSIBLINGS,
        None => WS_POPUP,
    };
    // SAFETY: `name` outlives both calls; registering a class twice fails harmlessly.
    unsafe {
        let module = GetModuleHandleW(None).expect("own module").into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(plain_procedure),
            hInstance: module,
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        });
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            &name,
            &name,
            style,
            0,
            0,
            AREA.width(),
            AREA.height(),
            parent,
            None,
            Some(module),
            None,
        )
    }
    .expect("create window")
}

fn reorder(window: HWND, after: HWND) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    // SAFETY: a window of this thread.
    unsafe { SetWindowPos(window, Some(after), 0, 0, 0, 0, flags) }.expect("reorder");
}

/// A hidden stand-in for Explorer's `Progman` with only the icons in it.
struct FakeDesktop {
    progman: HWND,
    icons: HWND,
}

impl FakeDesktop {
    fn new() -> Self {
        let progman = create("RunoutTestProgman", None);
        let icons = create(ICON_VIEW, Some(progman));
        Self { progman, icons }
    }

    fn session(&self, area: Rect, factory: Arc<Factory>) -> Session {
        let plan = AttachPlan {
            layout: Layout::ProgmanWithoutWorker,
            parent: explore::id(self.progman),
            insert_after: Some(explore::id(self.icons)),
        };
        let options = Options {
            place: Place::Window(plan, area),
            mode: SurfaceMode::Visual,
            pause_when_covered: false,
            log_fps: false,
        };
        Session::start(options, factory).expect("start")
    }

    fn classes(&self) -> Vec<String> {
        explore::children(explore::id(self.progman))
            .into_iter()
            .map(|(_, class)| class)
            .collect()
    }
}

impl Drop for FakeDesktop {
    fn drop(&mut self) {
        // SAFETY: a window of this thread; destroys its children too.
        let _ = unsafe { DestroyWindow(self.progman) };
    }
}

fn seconds(seconds: f32) -> Instant {
    Instant::now() + Duration::from_secs_f32(seconds)
}

fn frames(session: &Session) -> u64 {
    session.controls().map(|control| control.frames()).sum()
}

fn disc() -> Arc<Factory> {
    Arc::new(|_, _| Box::new(Disc::new(SurfaceMode::Visual, 0.0)))
}

/// The size given to each `prepare`.
type Sizes = Arc<Mutex<Vec<(u32, u32)>>>;

/// Draws nothing itself but does as told.
struct Scripted {
    draw: Box<dyn FnMut() -> Result<Next, String> + Send>,
    prepared: Sizes,
}

impl Scene for Scripted {
    fn prepare(&mut self, target: &Target<'_>) -> Result<(), String> {
        self.prepared.lock().expect("lock").push(target.size);
        Ok(())
    }

    fn draw(&mut self, _: &Target<'_>, _: &wgpu::TextureView, _: Instant) -> Result<Next, String> {
        (self.draw)()
    }
}

/// A factory whose scenes all run `draw`, given the number of scenes made before it.
fn scripted(
    draw: impl Fn(u32) -> Result<Next, String> + Send + Sync + 'static,
) -> (Arc<Factory>, Arc<AtomicU32>, Sizes) {
    let draw = Arc::new(draw);
    let made = Arc::new(AtomicU32::new(0));
    let prepared = Arc::new(Mutex::new(Vec::new()));
    let (count, sizes) = (made.clone(), prepared.clone());
    let factory: Arc<Factory> = Arc::new(move |_, _| {
        let number = count.fetch_add(1, Ordering::Relaxed);
        let draw = draw.clone();
        Box::new(Scripted {
            draw: Box::new(move || draw(number)),
            prepared: sizes.clone(),
        })
    });
    (factory, made, prepared)
}

#[test]
fn a_panicking_renderer_is_replaced() {
    let desktop = FakeDesktop::new();
    let (factory, made, _) = scripted(|number| {
        assert!(number > 0, "first scene breaks");
        Ok(Next::Vsync)
    });
    let mut session = desktop.session(AREA, factory);
    session.run_until(seconds(5.0), |session| frames(session) > 3);
    assert!(frames(&session) > 3);
    assert_eq!(made.load(Ordering::Relaxed), 2);
    let problem = session.last_problem().expect("a problem");
    assert!(problem.contains("first scene breaks"), "{problem}");
}

#[test]
fn a_surface_that_cannot_be_configured_is_an_error_not_a_panic() {
    let desktop = FakeDesktop::new();
    let mut session = desktop.session(Rect::new(0, 0, 40_000, 100), disc());
    session.run_until(seconds(5.0), |session| session.last_problem().is_some());
    let problem = session.last_problem().expect("a problem");
    assert!(problem.starts_with("gpu error"), "{problem}");
}

#[test]
fn a_renderer_that_keeps_failing_is_retried_ever_more_slowly() {
    let desktop = FakeDesktop::new();
    let begun = Arc::new(Mutex::new(Vec::new()));
    let times = begun.clone();
    let (factory, _, _) = scripted(move |_| {
        times.lock().expect("lock").push(Instant::now());
        Err("always".into())
    });
    let mut session = desktop.session(AREA, factory);
    let count = |_: &Session| begun.lock().expect("lock").len() >= 4;
    session.run_until(seconds(12.0), count);
    let times = begun.lock().expect("lock").clone();
    let gaps: Vec<_> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert_eq!(gaps.len(), 3, "{gaps:?}");
    for (gap, wait) in gaps.iter().zip([500, 1000, 2000]) {
        assert!(*gap >= Duration::from_millis(wait), "{gaps:?}");
    }
}

#[test]
fn a_first_attach_that_fails_is_tried_again() {
    let mut desktop = FakeDesktop::new();
    let elsewhere = create("RunoutTestProgman", None);
    // SAFETY: windows of this thread.
    unsafe { SetParent(desktop.icons, Some(elsewhere)) }.expect("move icons away");
    let mut session = desktop.session(AREA, disc());
    assert!(!session.is_attached());
    assert_eq!(session.failures(), 1);

    // SAFETY: as above.
    unsafe { SetParent(desktop.icons, Some(desktop.progman)) }.expect("bring icons back");
    reorder(desktop.icons, HWND_TOP);
    session.run_until(seconds(5.0), |session| frames(session) > 3);
    assert!(frames(&session) > 3);
    drop(session);
    desktop.icons = HWND::default();
    // SAFETY: a window of this thread.
    let _ = unsafe { DestroyWindow(elsewhere) };
}

#[test]
fn a_late_wallpaper_window_does_not_stay_above_ours() {
    let desktop = FakeDesktop::new();
    let mut session = desktop.session(AREA, disc());
    // Past the look that follows every attach, so that only the event can tell.
    session.run_until(seconds(1.0), |_| false);
    let ours = "RunoutWallpaper";
    assert_eq!(desktop.classes(), [ICON_VIEW, ours]);

    let worker = create(WORKER, Some(desktop.progman));
    reorder(worker, HWND_BOTTOM);
    reorder(worker, desktop.icons);
    assert_eq!(desktop.classes(), [ICON_VIEW, WORKER, ours]);
    session.run_until(seconds(3.0), |_| desktop.classes()[1] == ours);
    assert_eq!(desktop.classes(), [ICON_VIEW, ours, WORKER]);
    assert_eq!(session.rebuilds, 0);
}

#[test]
fn a_sleeping_scene_draws_only_when_woken_and_survives_device_loss() {
    let desktop = FakeDesktop::new();
    let (factory, made, prepared) = scripted(|_| Ok(Next::WhenWoken));
    let mut session = desktop.session(AREA, factory);
    let waker = session.waker();
    session.run_until(seconds(5.0), |session| frames(session) > 0);
    session.run_until(seconds(1.0), |_| false);
    assert_eq!(frames(&session), 1);

    std::thread::spawn(move || waker.wake())
        .join()
        .expect("wake");
    session.run_until(seconds(2.0), |session| frames(session) > 1);
    session.run_until(seconds(0.5), |_| false);
    assert_eq!(frames(&session), 2);

    session.controls().for_each(|control| control.lose_device());
    session.run_until(seconds(5.0), |session| frames(session) > 2);
    assert_eq!(frames(&session), 3);
    assert_eq!(made.load(Ordering::Relaxed), 1);
    assert_eq!(*prepared.lock().expect("lock"), [(320, 240), (320, 240)]);
}

#[test]
fn a_lost_parent_is_retried_without_giving_up() {
    let desktop = FakeDesktop::new();
    let mut session = desktop.session(AREA, disc());
    session.run_until(seconds(5.0), |session| frames(session) > 3);
    assert_ne!(explore::id(desktop.progman), WindowId(0));
    drop(desktop);
    session.run_until(seconds(4.0), |session| session.failures() >= 3);
    assert!(session.failures() >= 3);
    assert!(!session.is_attached());
}
