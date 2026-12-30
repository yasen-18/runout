//! Ties the parts together: attach, draw, pause when covered, rebuild, and clean up.

use std::os::windows::io::AsRawHandle;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HANDLE;

use crate::explore;
use crate::geometry::Rect;
use crate::host::{Child, Listener, ListenerHandle};
use crate::render::{self, Control, Error, Report, SurfaceMode};
use crate::tree::{self, AttachPlan, PROGMAN, WindowId};
use crate::watch::Watcher;
use crate::win;

const RETRY_MS: u32 = 500;
/// Twenty seconds of retries: enough for Explorer to come back after a restart.
const MAX_ATTEMPTS: u32 = 40;
/// A renderer that lasted this long was healthy, so earlier failures no longer count.
const HEALTHY: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug)]
pub enum Target {
    /// Under the icons, one window per monitor.
    Desktop,
    /// Inside a window supplied by the self-test, treated as a single monitor.
    Window(AttachPlan, Rect),
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub target: Target,
    pub mode: SurfaceMode,
    pub pause_when_covered: bool,
    pub log_fps: bool,
}

struct Pane {
    child: Child,
    control: Arc<Control>,
    thread: Option<JoinHandle<()>>,
}

pub struct Session {
    options: Options,
    watcher: Option<Watcher>,
    panes: Vec<Pane>,
    // Dropped last: children post to it while they are being destroyed.
    listener: Listener,
    attempts: u32,
    attached_at: Instant,
    pub rebuilds: u32,
}

impl Session {
    pub fn start(options: Options) -> Result<Self, Error> {
        let mut session = Self {
            options,
            watcher: None,
            panes: Vec::new(),
            listener: Listener::new()?,
            attempts: 0,
            attached_at: Instant::now(),
            rebuilds: 0,
        };
        session.attach()?;
        Ok(session)
    }

    pub fn listener(&self) -> ListenerHandle {
        self.listener.handle()
    }

    pub fn controls(&self) -> impl Iterator<Item = &Arc<Control>> {
        self.panes.iter().map(|pane| &pane.control)
    }

    /// Handles messages until `deadline` or until `done` says so, rebuilding when needed.
    pub fn run_until(
        &mut self,
        deadline: Instant,
        mut done: impl FnMut(&Self) -> bool,
    ) -> Result<(), Error> {
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            win::pump(None, left.as_millis().clamp(1, 1000) as u32);
            if let Some(reason) = self.listener.take_due() {
                self.rebuild(reason)?;
            }
        }
        Ok(())
    }

    fn rebuild(&mut self, reason: &'static str) -> Result<(), Error> {
        if self.attached_at.elapsed() > HEALTHY {
            self.attempts = 0;
        }
        self.attempts += 1;
        println!("rebuild: {reason} (attempt {})", self.attempts);
        self.detach();
        let attached = self.attach();
        if attached.is_err() {
            // Do not leave a half-placed window visible while waiting to retry.
            self.detach();
        }
        match attached {
            Ok(()) => {
                self.rebuilds += 1;
                Ok(())
            }
            Err(error) if self.attempts < MAX_ATTEMPTS => {
                println!("attach failed, will retry: {error}");
                self.listener.schedule("retry", RETRY_MS);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    fn attach(&mut self) -> Result<(), Error> {
        let (plan, monitors) = match self.options.target {
            Target::Desktop => {
                explore::request_worker()?;
                (tree::plan(&explore::read_desktop())?, win::monitors())
            }
            Target::Window(plan, area) => (plan, vec![area]),
        };
        if monitors.is_empty() {
            return Err("no active monitors".into());
        }

        for monitor in &monitors {
            let pane = self.open_pane(&plan, *monitor)?;
            self.panes.push(pane);
        }
        if matches!(self.options.target, Target::Desktop) {
            self.check_order(&plan)?;
        }
        if self.options.pause_when_covered {
            let controls: Vec<_> = self.controls().cloned().collect();
            self.watcher = Some(Watcher::start(monitors, None, move |covered| {
                println!("covered: {covered:?}");
                for (control, covered) in controls.iter().zip(covered) {
                    control.hold(*covered);
                }
            })?);
        }
        self.attached_at = Instant::now();
        Ok(())
    }

    fn open_pane(&self, plan: &AttachPlan, monitor: Rect) -> Result<Pane, Error> {
        let control = Arc::new(Control::default());
        // Until the watcher has looked, assume the desktop is hidden rather than draw for nobody.
        control.hold(self.options.pause_when_covered);
        let mode = self.options.mode;
        let listener = self.listener.handle();
        let child = Child::new(plan, monitor, mode, control.clone(), listener)?;
        let window = child.id();
        println!(
            "attached {window} for {monitor:?} to {} ({:?}, {mode:?})",
            plan.parent, plan.layout
        );

        let size = (monitor.width() as u32, monitor.height() as u32);
        let log_fps = self.options.log_fps;
        let thread_control = control.clone();
        let thread = std::thread::Builder::new()
            .name("render".into())
            .spawn(move || {
                let outcome = draw(window, size, mode, &thread_control, log_fps);
                println!("renderer {window}: {outcome:?}");
                if outcome.is_err() && !thread_control.is_stopped() {
                    listener.renderer_failed();
                }
            })?;
        Ok(Pane {
            child,
            control,
            thread: Some(thread),
        })
    }

    /// Confirms Explorer kept our windows directly under the icons.
    fn check_order(&self, plan: &AttachPlan) -> Result<(), Error> {
        let desktop = explore::read_desktop();
        let parent = desktop.windows.iter().find(|node| node.id == plan.parent);
        let siblings: Vec<WindowId> = parent.map_or_else(Vec::new, |node| {
            node.children.iter().map(|c| c.id).collect()
        });
        let position = |id| siblings.iter().position(|sibling| *sibling == id);
        let icons = plan.insert_after.and_then(position);
        for pane in &self.panes {
            let ours = position(pane.child.id()).ok_or("our window is not in the desktop tree")?;
            if icons.is_some_and(|icons| ours < icons) {
                return Err("our window ended up above the icons".into());
            }
        }
        let classes: Vec<&str> = parent.map_or_else(Vec::new, |node| {
            node.children.iter().map(|c| c.class.as_str()).collect()
        });
        println!("order in {PROGMAN}, top first: {classes:?}");
        Ok(())
    }

    fn detach(&mut self) {
        if let Some(watcher) = self.watcher.take() {
            let counters = &watcher.counters;
            let checks = counters.checks.load(Ordering::Relaxed);
            println!(
                "coverage: {} events, {checks} checks, {:.2} ms each",
                counters.events.load(Ordering::Relaxed),
                counters.check_nanos.load(Ordering::Relaxed) as f64 / checks.max(1) as f64 / 1e6
            );
        }
        for pane in &self.panes {
            pane.control.stop();
        }
        // DXGI may send messages to our windows while shutting down, so keep answering them.
        for pane in &mut self.panes {
            if let Some(thread) = pane.thread.take() {
                while !win::pump(Some(HANDLE(thread.as_raw_handle())), 1000) {}
                if thread.join().is_err() {
                    eprintln!("render thread panicked");
                }
            }
        }
        self.panes.clear();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.detach();
    }
}

fn draw(
    window: WindowId,
    size: (u32, u32),
    mode: SurfaceMode,
    control: &Control,
    log_fps: bool,
) -> Result<Report, Error> {
    render::run(window, size, mode, control, |stats| {
        if log_fps {
            println!(
                "{:.1} fps, longest frame {:.1} ms",
                stats.fps,
                stats.longest.as_secs_f64() * 1000.0
            );
        }
    })
}
