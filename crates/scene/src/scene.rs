//! Draws the room the user picked, and fades to another one once that is loaded.

mod covers;
mod gpu;
mod live;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use runout_desktop::scene::{Next, Scene, Target};

use crate::loader::{Loading, Piece};
use crate::motion::{Art, Changes, Motion, smooth};
use crate::state::{Handle, Look};
use crate::{Error, log};
use gpu::{begin, free_upload_memory};
use live::{Kit, LiveRoom};

pub use gpu::GpuTime;

/// Time to fade from one room to another.
const ROOM_FADE: Duration = Duration::from_millis(500);
/// How often to look for the next part of a room while nothing else moves.
const LOADING_INTERVAL: Duration = Duration::from_millis(15);

pub struct RoomScene {
    assets: PathBuf,
    handle: Handle,
    motion: Option<Motion>,
    stage: Option<Stage>,
    measure: bool,
}

impl RoomScene {
    /// `assets` holds a folder for every scene and view. Nothing is read before `prepare`.
    pub fn new(assets: PathBuf, handle: Handle) -> Self {
        Self {
            assets,
            handle,
            motion: None,
            stage: None,
            measure: false,
        }
    }

    /// Time every frame on the GPU, if the device was made with `TIMESTAMP_QUERY`.
    /// Takes effect with the next `prepare`.
    pub fn measure(&mut self) {
        self.measure = true;
    }

    /// GPU time of the last frame. Waits for the GPU, so only for measuring.
    pub fn gpu_time(&self, target: &Target<'_>) -> Result<Option<GpuTime>, Error> {
        let timer = self
            .stage
            .as_ref()
            .and_then(|stage| stage.kit.timer.as_ref());
        timer.map(|timer| timer.read(target)).transpose()
    }

    /// The look on screen, and whether another one is on its way.
    pub fn shown(&self) -> Option<(&Look, bool)> {
        let stage = self.stage.as_ref()?;
        Some((&stage.shown.look, !matches!(stage.change, Change::None)))
    }
}

impl Scene for RoomScene {
    fn prepare(&mut self, target: &Target<'_>) -> Result<(), String> {
        // Free the old textures before making new ones.
        self.stage = None;
        let state = self.handle.get();
        let motion = self.motion.get_or_insert_with(|| Motion::new(&state));
        let stage = Stage::new(
            target,
            &self.assets,
            state.look.simplified(),
            motion.light_clock(),
            self.measure,
        );
        self.stage = Some(stage.map_err(|error| error.to_string())?);
        Ok(())
    }

    fn draw(
        &mut self,
        target: &Target<'_>,
        view: &wgpu::TextureView,
        now: Instant,
    ) -> Result<Next, String> {
        let (Some(stage), Some(motion)) = (&mut self.stage, &mut self.motion) else {
            return Err("the room was drawn before it was prepared".into());
        };
        let state = self.handle.get();
        let changes = motion.step(&state, now);
        stage
            .follow(target, &self.assets, &state.look.simplified(), motion, now)
            .and_then(|()| stage.draw(target, view, (motion, changes, now)))
            .map_err(|error| error.to_string())?;
        Ok(if changes.moving {
            Next::Vsync
        } else {
            stage.next(now)
        })
    }
}

/// On the way to another room. At most one other room is in memory.
enum Change {
    None,
    /// The room is there as soon as the loader has sent its description.
    Loading(Loading, Option<Box<LiveRoom>>),
    /// Everything has arrived; covers still have to be uploaded.
    Ready(Box<LiveRoom>),
    /// Waiting for a loader that is no longer wanted, so that only one ever runs.
    Stopping(Loading),
    Fading(Box<LiveRoom>, Instant),
}

/// Everything that belongs to one device.
struct Stage {
    kit: Kit,
    shown: Box<LiveRoom>,
    change: Change,
    /// A look that could not be loaded. Not tried again until another one was wished for.
    failed: Option<Look>,
}

impl Stage {
    fn new(
        target: &Target<'_>,
        assets: &Path,
        look: Look,
        light_clock: f64,
        measure: bool,
    ) -> Result<Self, Error> {
        let kit = Kit::new(target, measure)?;
        let mut failed = None;
        let shown = match load_now(target, &kit, assets, look.clone(), light_clock) {
            Err(error) if look != Look::default() => {
                report(&look, &error.to_string());
                failed = Some(look);
                load_now(target, &kit, assets, Look::default(), light_clock)?
            }
            result => result?,
        };
        Ok(Self {
            kit,
            shown,
            change: Change::None,
            failed,
        })
    }

    /// Takes the next step towards the wished look.
    fn follow(
        &mut self,
        target: &Target<'_>,
        assets: &Path,
        wish: &Look,
        motion: &Motion,
        now: Instant,
    ) -> Result<(), Error> {
        if self.failed.as_ref().is_some_and(|failed| failed != wish) {
            self.failed = None;
        }
        let covers = covers_on_show(motion);
        let was_busy = !matches!(self.change, Change::None);
        self.change = match std::mem::replace(&mut self.change, Change::None) {
            Change::Loading(mut loading, _) if loading.look != *wish => {
                loading.stop();
                Change::Stopping(loading)
            }
            Change::Loading(loading, room) => match loading.try_next() {
                None => Change::Loading(loading, room),
                Some(piece) => {
                    let clock = motion.light_clock();
                    match receive(target, &self.kit, wish, piece, room, clock) {
                        Ok(Arrival::Partly(room)) => Change::Loading(loading, Some(room)),
                        Ok(Arrival::Complete(room)) => Change::Ready(room),
                        Err(error) => {
                            report(wish, &error.to_string());
                            self.failed = Some(wish.clone());
                            Change::None
                        }
                    }
                }
            },
            Change::Ready(room) if room.look != *wish => Change::None,
            Change::Ready(mut room) => {
                // One cover a frame, so that no frame takes long.
                if room.bind_covers(target, &mut self.kit, &covers, 1) {
                    Change::Fading(room, now)
                } else {
                    Change::Ready(room)
                }
            }
            Change::Stopping(loading) if !loading.has_ended() => Change::Stopping(loading),
            Change::Fading(room, start) if now.saturating_duration_since(start) >= ROOM_FADE => {
                self.shown = room;
                Change::None
            }
            Change::Fading(room, start) => Change::Fading(room, start),
            Change::None | Change::Stopping(_) => Change::None,
        };
        if was_busy {
            self.release_covers(&covers);
        }
        let idle = matches!(self.change, Change::None);
        if was_busy && idle {
            self.kit.covers.drop_spare();
        }
        if idle && self.shown.look != *wish && self.failed.is_none() {
            let loading = Loading::start(assets, wish.clone(), target.size)?;
            self.change = Change::Loading(loading, None);
        }
        Ok(())
    }

    fn draw(
        &mut self,
        target: &Target<'_>,
        view: &wgpu::TextureView,
        (motion, changes, now): (&Motion, Changes, Instant),
    ) -> Result<(), Error> {
        let covers = covers_on_show(motion);
        if changes.cover || changes.stack {
            self.release_covers(&covers);
        }
        let mut encoder = target.device.create_command_encoder(&Default::default());
        let frame = (motion, changes, now);
        self.shown
            .bind_covers(target, &mut self.kit, &covers, usize::MAX);
        let redrawn = self
            .shown
            .refresh(target, &self.kit, &mut encoder, frame, false)?;
        if let Change::Fading(room, _) = &mut self.change {
            room.bind_covers(target, &mut self.kit, &covers, usize::MAX);
            room.refresh(target, &self.kit, &mut encoder, frame, true)?;
        }
        {
            let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
            let timer = self.kit.timer.as_ref().map(|timer| timer.writes(2));
            let mut pass = begin(&mut encoder, "frame", view, clear, timer);
            self.shown.present(&self.kit, &mut pass);
            if let Change::Fading(room, start) = &self.change {
                let time = now.saturating_duration_since(*start).as_secs_f64();
                let share = (time / ROOM_FADE.as_secs_f64()).min(1.0);
                room.present_over(&self.kit, &mut pass, smooth(share));
            }
        }
        if let Some(timer) = &mut self.kit.timer {
            timer.composited = redrawn;
            timer.resolve(&mut encoder);
        }
        target.queue.submit([encoder.finish()]);
        Ok(())
    }

    /// Lets go of covers that neither room shows any more.
    fn release_covers(&mut self, covers: &[Art]) {
        let other = match &self.change {
            Change::Ready(room) | Change::Fading(room, _) => room,
            _ => &self.shown,
        };
        let sides = [self.shown.cover_side, other.cover_side];
        self.kit.covers.keep_only(covers, &sides);
    }

    /// When to draw again if nothing in the room moves.
    fn next(&self, now: Instant) -> Next {
        match self.change {
            Change::None => Next::WhenWoken,
            Change::Fading(..) => Next::Vsync,
            Change::Loading(..) | Change::Ready(_) | Change::Stopping(_) => {
                Next::At(now + LOADING_INTERVAL)
            }
        }
    }
}

/// Both states of the cover, then both states of the stack, as the shader numbers them.
fn covers_on_show(motion: &Motion) -> Vec<Art> {
    [&motion.cover.from, &motion.cover.to]
        .into_iter()
        .chain(&motion.stack.from)
        .chain(&motion.stack.to)
        .cloned()
        .collect()
}

enum Arrival {
    Partly(Box<LiveRoom>),
    Complete(Box<LiveRoom>),
}

/// Adds the loader's next piece to the room.
fn receive(
    target: &Target<'_>,
    kit: &Kit,
    look: &Look,
    piece: Piece,
    room: Option<Box<LiveRoom>>,
    light_clock: f64,
) -> Result<Arrival, Error> {
    match (piece, room) {
        (Piece::Room(files, fit), None) => {
            let room = LiveRoom::new(target, kit, look.clone(), &files, &fit, light_clock)?;
            Ok(Arrival::Partly(Box::new(room)))
        }
        (Piece::Failed(problem), _) => Err(problem.into()),
        (Piece::Done, Some(room)) => Ok(Arrival::Complete(room)),
        (piece, Some(mut room)) => {
            room.add(target, &piece);
            Ok(Arrival::Partly(room))
        }
        (_, None) => Err("a part came before the room's description".into()),
    }
}

/// Loads a room while the caller waits, for when there is nothing to show meanwhile.
fn load_now(
    target: &Target<'_>,
    kit: &Kit,
    assets: &Path,
    look: Look,
    light_clock: f64,
) -> Result<Box<LiveRoom>, Error> {
    let loading = Loading::start(assets, look, target.size)?;
    let mut room = None;
    loop {
        let piece = loading.next();
        match receive(target, kit, &loading.look, piece, room, light_clock)? {
            Arrival::Partly(partly) => room = Some(partly),
            Arrival::Complete(room) => return Ok(room),
        }
        free_upload_memory(target);
    }
}

fn report(look: &Look, problem: &str) {
    log::write(&format!(
        "the room {} could not be loaded: {problem}",
        look.folder().display()
    ));
}

#[cfg(test)]
mod tests;
