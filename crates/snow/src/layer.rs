//! Runs the snow on one monitor: events in, frames out, and nothing at all while it cannot be seen.

use crate::draw::DrawList;
use crate::events::WindowEvents;
use crate::geometry::Rect;
use crate::layout::{Layout, compute_layout, predicted_occluders};
use crate::overlay::Overlay;
use crate::sim::{DT, Pointer, Sim, SimConfig};
use crate::windows_scan::{Monitor, Scanner};
use std::error::Error;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetCursorPos, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx,
    PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage,
};

/// Some windows reach their final state just after their last event, so one more look follows.
const SETTLE: Duration = Duration::from_millis(150);
/// Longer gaps are treated as a pause rather than caught up.
const MOST_STEPS_PER_FRAME: u32 = 4;
/// Frames for which the space ahead of a moving window stays clear.
const AHEAD_FRAMES: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Snowing,
    /// A menu is open: the last frame stays, without moving.
    MenuOpen,
    FullScreen,
    /// Windows hide the whole desktop, so there is nowhere to snow.
    Covered,
}

impl State {
    fn hides_overlay(self) -> bool {
        matches!(self, State::FullScreen | State::Covered)
    }
}

fn choose_state(full_screen: bool, covered: bool, menu_open: bool, draw_covered: bool) -> State {
    if full_screen {
        State::FullScreen
    } else if covered && !draw_covered {
        State::Covered
    } else if menu_open {
        State::MenuOpen
    } else {
        State::Snowing
    }
}

/// Count, total and worst case of one repeated job.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timing {
    pub count: u32,
    pub total: Duration,
    pub worst: Duration,
}

impl Timing {
    fn add(&mut self, started: Instant) {
        let spent = started.elapsed();
        self.count += 1;
        self.total += spent;
        self.worst = self.worst.max(spent);
    }

    pub fn mean(&self) -> Duration {
        self.total.checked_div(self.count).unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub frames: u32,
    pub steps: Timing,
    pub scans: Timing,
    pub builds: Timing,
    /// Upload, encode, submit and present.
    pub presents: Timing,
}

pub struct SnowLayer {
    monitor: Monitor,
    overlay: Overlay,
    events: WindowEvents,
    scanner: Scanner,
    layout: Layout,
    ahead: Vec<Rect>,
    ahead_frames: u32,
    sim: Sim,
    list: DrawList,
    pointer: Option<[f32; 2]>,
    last_frame: Option<Instant>,
    unspent: f32,
    settle_at: Option<Instant>,
    needs_draw: bool,
    /// Keeps drawing while the desktop is covered, for measuring. Everything is still cleared from windows.
    draw_covered: bool,
    state: State,
    pub stats: Stats,
}

impl SnowLayer {
    pub fn new(
        monitor: Monitor,
        flakes: usize,
        seed: u64,
        draw_covered: bool,
    ) -> Result<Self, Box<dyn Error>> {
        // Listening starts before the first look, so no change can fall between them.
        let events = WindowEvents::install()?;
        let overlay = Overlay::new(&monitor)?;
        let sim = Sim::new(SimConfig {
            width: monitor.rect.width(),
            height: monitor.rect.height(),
            scale: monitor.scale,
            flakes,
            seed,
        });
        let mut layer = Self {
            monitor,
            overlay,
            events,
            scanner: Scanner::default(),
            layout: Layout::default(),
            ahead: Vec::new(),
            ahead_frames: 0,
            sim,
            list: DrawList::default(),
            pointer: None,
            last_frame: None,
            unspent: 0.0,
            settle_at: None,
            needs_draw: true,
            draw_covered,
            state: State::Covered,
            stats: Stats::default(),
        };
        layer.scan()?;
        Ok(layer)
    }

    pub fn overlay(&self) -> &Overlay {
        &self.overlay
    }

    pub fn sim(&self) -> &Sim {
        &self.sim
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn events_received(&self) -> u64 {
        self.events.received()
    }

    /// Does one frame if there is something to see, otherwise sleeps until something changes or `limit` passes.
    pub fn tick(&mut self, limit: Duration) -> Result<(), Box<dyn Error>> {
        handle_messages();
        self.scan_if_changed()?;
        self.state = choose_state(
            self.scanner.full_screen,
            self.layout.desktop_is_covered(),
            self.events.menu_is_open(),
            self.draw_covered,
        );
        self.overlay.set_shown(!self.state.hides_overlay());

        let draws = match self.state {
            State::Snowing => true,
            // The menu itself is a new window that the still picture must make room for.
            State::MenuOpen => self.needs_draw,
            State::FullScreen | State::Covered => false,
        };
        if draws {
            return self.frame();
        }
        self.last_frame = None;
        self.pointer = None;
        let settle = self
            .settle_at
            .map(|at| at.saturating_duration_since(Instant::now()));
        // Menus are checked for having vanished without an event; hidden snow needs no such check.
        let longest = if self.state == State::MenuOpen {
            Duration::from_millis(250)
        } else {
            Duration::from_secs(1)
        };
        wait_for_messages(limit.min(longest).min(settle.unwrap_or(longest)));
        Ok(())
    }

    fn frame(&mut self) -> Result<(), Box<dyn Error>> {
        let Some(target) = self.overlay.next_frame()? else {
            wait_for_messages(Duration::from_millis(16));
            return Ok(());
        };
        // Waiting for the display took most of the frame, so look again to draw windows where they are now.
        handle_messages();
        self.scan_if_changed()?;

        if self.state == State::Snowing {
            self.advance();
        }
        let started = Instant::now();
        let ahead: &[Rect] = if self.ahead_frames > 0 {
            &self.ahead
        } else {
            &[]
        };
        self.list
            .build(&self.sim, &self.layout, ahead, self.unspent);
        self.stats.builds.add(started);
        self.ahead_frames = self.ahead_frames.saturating_sub(1);

        let started = Instant::now();
        self.overlay.present(target, &self.list);
        self.stats.presents.add(started);
        self.stats.frames += 1;
        self.needs_draw = false;
        Ok(())
    }

    fn advance(&mut self) {
        let now = Instant::now();
        let passed = self
            .last_frame
            .replace(now)
            .map_or(DT, |last| (now - last).as_secs_f32());
        self.unspent = (self.unspent + passed).min(DT * MOST_STEPS_PER_FRAME as f32);
        while self.unspent >= DT {
            self.unspent -= DT;
            let pointer = self.read_pointer();
            let started = Instant::now();
            self.sim.step(pointer);
            self.stats.steps.add(started);
        }
    }

    fn read_pointer(&mut self) -> Option<Pointer> {
        let mut point = POINT::default();
        // Fails on the lock screen, where there is nothing to push.
        // SAFETY: the out pointer is a live local.
        unsafe { GetCursorPos(&mut point) }.ok()?;
        let to = [
            (point.x - self.monitor.rect.left) as f32,
            (point.y - self.monitor.rect.top) as f32,
        ];
        let from = self.pointer.replace(to)?;
        Some(Pointer { from, to })
    }

    fn scan_if_changed(&mut self) -> Result<(), Box<dyn Error>> {
        if self.events.take_changed() {
            self.scan()?;
            self.settle_at = Some(Instant::now() + SETTLE);
        } else if self.settle_at.is_some_and(|at| Instant::now() >= at) {
            self.scan()?;
            self.settle_at = None;
        }
        Ok(())
    }

    fn scan(&mut self) -> Result<(), Box<dyn Error>> {
        let started = Instant::now();
        self.scanner.scan(&self.monitor, self.overlay.handle())?;
        let layout = compute_layout(self.monitor.rect, &self.scanner.windows);
        // Most events change nothing that matters here.
        if layout != self.layout {
            self.ahead = predicted_occluders(&self.layout, &layout);
            self.ahead_frames = AHEAD_FRAMES;
            self.sim.set_layout(&layout);
            self.layout = layout;
            self.list.reserve_for(&self.sim, &self.layout);
            self.needs_draw = true;
        }
        self.stats.scans.add(started);
        Ok(())
    }

    /// The current picture as top-down premultiplied BGRA, and its size.
    pub fn picture(&mut self) -> Result<(u32, u32, Vec<u8>), Box<dyn Error>> {
        self.list.build(&self.sim, &self.layout, &[], 0.0);
        let pixels = self.overlay.read_back(&self.list)?;
        Ok((self.layout.width as u32, self.layout.height as u32, pixels))
    }
}

/// Delivers window messages and window events that are already waiting.
pub fn handle_messages() {
    let mut message = MSG::default();
    // SAFETY: `message` is a live local, and is only used after Windows filled it in.
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn wait_for_messages(limit: Duration) {
    let milliseconds = limit.as_millis().clamp(1, 60_000) as u32;
    // SAFETY: waits for this thread's own messages only, with no handles.
    unsafe {
        MsgWaitForMultipleObjectsEx(None, milliseconds, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_wins_over_an_open_menu() {
        assert_eq!(choose_state(true, true, true, true), State::FullScreen);
        assert_eq!(choose_state(false, true, true, false), State::Covered);
        assert_eq!(choose_state(false, true, false, true), State::Snowing);
        assert_eq!(choose_state(false, false, true, false), State::MenuOpen);
        assert_eq!(choose_state(false, false, false, false), State::Snowing);
    }
}
