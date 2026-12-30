//! Ties the parts together: attach, draw, pause when covered, rebuild, and clean up.

use std::os::windows::io::AsRawHandle;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HANDLE;

use crate::control::{Control, Waker};
use crate::explore;
use crate::geometry::Rect;
use crate::host::{Child, EXPLORER_RESTARTED, Listener, ListenerHandle, WATCHER_FAILED};
use crate::order::OrderWatch;
use crate::render::{self, Error, Report, SurfaceMode};
use crate::retry::Retry;
use crate::scene::Factory;
use crate::tree::{self, AttachPlan, Order, PlanError};
use crate::watch::Watcher;
use crate::win;

/// Explorer normally adds its wallpaper window within a few milliseconds of being asked.
const WORKER_WAIT: Duration = Duration::from_secs(1);
const WORKER_LOOK_MS: u32 = 50;

#[derive(Clone, Copy, Debug)]
pub enum Place {
    /// Under the icons, one window per monitor.
    Desktop,
    /// Inside a window supplied by a test, treated as a single monitor.
    Window(AttachPlan, Rect),
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub place: Place,
    pub mode: SurfaceMode,
    pub pause_when_covered: bool,
    pub log_fps: bool,
}

struct Pane {
    child: Child,
    control: Arc<Control>,
    thread: Option<JoinHandle<Result<Report, String>>>,
}

pub struct Session {
    options: Options,
    factory: Arc<Factory>,
    waker: Waker,
    watcher: Option<Watcher>,
    order: Option<OrderWatch>,
    /// How the current windows were placed, while there are any.
    plan: Option<AttachPlan>,
    panes: Vec<Pane>,
    // Dropped last: children post to it while they are being destroyed.
    listener: Listener,
    retry: Retry,
    problem: Option<String>,
    pub rebuilds: u32,
}

impl Session {
    /// Attaches now if possible. If not, for example because Explorer is not ready yet,
    /// `run_until` keeps trying. Fails only if this program cannot create its own window.
    pub fn start(options: Options, factory: Arc<Factory>) -> Result<Self, Error> {
        let mut session = Self {
            options,
            factory,
            waker: Waker::default(),
            watcher: None,
            order: None,
            plan: None,
            panes: Vec::new(),
            listener: Listener::new()?,
            retry: Retry::default(),
            problem: None,
            rebuilds: 0,
        };
        session.attach_or_retry();
        Ok(session)
    }

    /// Makes every renderer draw a frame, including those of later rebuilds.
    pub fn waker(&self) -> Waker {
        self.waker.clone()
    }

    pub fn is_attached(&self) -> bool {
        !self.panes.is_empty()
    }

    /// Failures in a row, zero if there was none since the last healthy run.
    pub fn failures(&self) -> u32 {
        self.retry.failures()
    }

    /// The most recent failure, even if it has been recovered from.
    pub fn last_problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    pub fn listener(&self) -> ListenerHandle {
        self.listener.handle()
    }

    pub fn controls(&self) -> impl Iterator<Item = &Arc<Control>> {
        self.panes.iter().map(|pane| &pane.control)
    }

    /// Handles messages until `deadline` or until `done` says so, rebuilding when needed.
    pub fn run_until(&mut self, deadline: Instant, mut done: impl FnMut(&Self) -> bool) {
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            win::pump(None, left.as_millis().clamp(1, 1000) as u32);
            if let Some(reason) = self.listener.take_due() {
                self.rebuild(reason);
            }
            if self.listener.take_order_due() {
                self.restore_order();
            }
        }
    }

    fn rebuild(&mut self, reason: &'static str) {
        println!("rebuild: {reason}");
        if reason == EXPLORER_RESTARTED {
            // Whatever failed before did so without Explorer.
            self.retry = Retry::default();
        }
        // The shortest run counts: one healthy monitor must not hide a broken one.
        let mut worked_for = self
            .panes
            .iter()
            .filter_map(|pane| pane.control.failed_after())
            .min();
        if reason == WATCHER_FAILED {
            worked_for = Some(Duration::ZERO);
        }
        self.detach();
        self.rebuilds += 1;
        match worked_for {
            Some(worked_for) => self.retry_later(worked_for),
            None => self.attach_or_retry(),
        }
    }

    fn attach_or_retry(&mut self) {
        // Attaching reads the current state of everything, so it answers all earlier requests.
        self.listener.forget_requests();
        if let Err(error) = self.attach() {
            println!("attach failed: {error}");
            self.problem = Some(error.to_string());
            // Do not leave a half-placed window visible while waiting to retry.
            self.detach();
            self.retry_later(Duration::ZERO);
        }
    }

    fn retry_later(&mut self, worked_for: Duration) {
        let delay = self.retry.after_failure(worked_for);
        println!("failure {}, next try in {delay:?}", self.retry.failures());
        self.listener.forget_requests();
        self.listener.schedule("retry", delay.as_millis() as u32);
    }

    fn attach(&mut self) -> Result<(), Error> {
        let (plan, monitors) = match self.options.place {
            Place::Desktop => (plan_desktop()?, win::monitors()),
            Place::Window(plan, area) => (plan, vec![area]),
        };
        if monitors.is_empty() {
            return Err("no active monitors".into());
        }

        // Before our windows, so that no change around them goes unseen.
        self.order = OrderWatch::start(plan.parent, self.listener.handle())
            .inspect_err(|error| println!("cannot watch the window order: {error}"))
            .ok();
        self.plan = Some(plan);
        for monitor in &monitors {
            let pane = self.open_pane(&plan, *monitor)?;
            self.panes.push(pane);
        }
        let wrong = self
            .panes
            .iter()
            .map(|pane| self.order_of(pane, &plan))
            .find(|order| *order != Order::Right);
        if let Some(order) = wrong {
            return Err(format!("our window is in the wrong place: {order:?}").into());
        }
        // Look once more when things have settled, in case an event was missed.
        self.listener.handle().order_changed();

        let controls: Vec<_> = self.controls().cloned().collect();
        self.waker.set(controls.clone());
        if self.options.pause_when_covered {
            let listener = self.listener.handle();
            self.watcher = Some(Watcher::start(
                monitors,
                None,
                move |covered| {
                    println!("covered: {covered:?}");
                    for (control, covered) in controls.iter().zip(covered) {
                        control.hold(*covered);
                    }
                },
                move |error| {
                    println!("cannot watch for covered desktops: {error}");
                    listener.watcher_failed();
                },
            )?);
        }
        Ok(())
    }

    fn order_of(&self, pane: &Pane, plan: &AttachPlan) -> Order {
        let siblings = explore::children(plan.parent);
        tree::order(&siblings, plan.insert_after, pane.child.id())
    }

    /// Puts our windows back directly under the icons if Explorer placed another over them.
    fn restore_order(&mut self) {
        let Some(plan) = self.plan else {
            return;
        };
        let mut lost = false;
        for pane in &self.panes {
            let order = self.order_of(pane, &plan);
            if order == Order::Right {
                continue;
            }
            println!("order: {} is {order:?}, moving it back", pane.child.id());
            lost |= order == Order::Missing || pane.child.place_below(plan.insert_after).is_err();
        }
        if lost {
            self.rebuild("desktop windows changed");
        }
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
        let (factory, waker) = (self.factory.clone(), self.waker.clone());
        let thread = std::thread::Builder::new()
            .name("render".into())
            .spawn(move || {
                // A panic must reach the session like any other failure, or the wallpaper would
                // stay blank. Everything the closure touches is dropped or only holds flags.
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    let mut scene = factory(monitor, &waker);
                    render::run(window, size, mode, &thread_control, &mut *scene, |stats| {
                        if log_fps {
                            println!(
                                "{:.1} fps, longest frame {:.1} ms",
                                stats.fps,
                                stats.longest.as_secs_f64() * 1000.0
                            );
                        }
                    })
                }));
                let outcome = match outcome {
                    Ok(result) => result.map_err(|error| error.to_string()),
                    Err(panic) => Err(format!("renderer panicked: {}", panic_text(&*panic))),
                };
                println!("renderer {window}: {outcome:?}");
                if thread_control.mark_ended() {
                    listener.renderer_failed();
                }
                outcome
            })?;
        Ok(Pane {
            child,
            control,
            thread: Some(thread),
        })
    }

    fn detach(&mut self) {
        self.order = None;
        self.plan = None;
        self.waker.set(Vec::new());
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
                match thread.join() {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => self.problem = Some(error),
                    Err(_) => self.problem = Some("render thread panicked".into()),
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

fn plan_desktop() -> Result<AttachPlan, Error> {
    explore::request_worker()?;
    let deadline = Instant::now() + WORKER_WAIT;
    // We have no windows inside Explorer's at this point, so this wait holds up nobody.
    let plan: Result<_, PlanError> = tree::plan_when_settled(explore::read_desktop, || {
        win::pump(None, WORKER_LOOK_MS);
        Instant::now() < deadline
    });
    Ok(plan?)
}

fn panic_text(panic: &(dyn std::any::Any + Send)) -> &str {
    let text = panic.downcast_ref::<&str>().copied();
    text.or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no message")
}
