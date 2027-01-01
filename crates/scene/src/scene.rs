//! Draws the room the user picked, and fades to another one once that is loaded.

mod covers;
mod gpu;
mod live;
mod lyrics;
mod stack;

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use runout_desktop::geometry::Rect;
use runout_desktop::scene::{Next, Scene, Target};

use crate::layout::place_lyrics;
use crate::loader::{Loading, News, Piece};
use crate::motion::{Art, Changes, Lighting, Motion, RECENT, smooth};
use crate::state::{Handle, Look, State};
use crate::touch::{Map, Screens, Shown, Thing};
use crate::{Error, log};
use gpu::{begin, free_upload_memory};
use live::{Kit, LiveRoom};
use lyrics::Lyrics;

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
    touch: Option<Touch>,
}

/// Tells whoever watches the mouse what is where.
struct Touch {
    monitor: Rect,
    shared: Arc<Shown>,
    told: Option<Map>,
}

impl Touch {
    fn tell(&mut self, map: &Map) {
        if self.told.as_ref() == Some(map) {
            return;
        }
        self.told = Some(map.clone());
        let Rect {
            left,
            top,
            right,
            bottom,
        } = self.monitor;
        *self.shared.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(([left, top, right, bottom], Arc::new(map.clone())));
    }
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
            touch: None,
        }
    }

    /// Keeps `screens` informed about what can be clicked on this monitor.
    pub fn touchable(mut self, screens: &Screens, monitor: Rect) -> Self {
        self.touch = Some(Touch {
            monitor,
            shared: screens.join(),
            told: None,
        });
        self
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
            motion,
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
        let mut state = self.handle.get();
        // The lamp goes with the room that is coming, so that it is right when that room is there.
        let room = match &stage.change {
            Change::Fading(room, _) => room,
            _ => &stage.shown,
        };
        // Nobody could switch on a lamp again that is out of the picture.
        if !state.lamp_on && !room.touch.has(Thing::Lamp) {
            state = Arc::new(State {
                lamp_on: true,
                ..(*state).clone()
            });
        }
        let changes = motion.step(&state, now, |count| stage.has_stack(count));
        stage.follow_stack(target, motion, state.recent.len().min(RECENT));
        stage
            .follow(target, &self.assets, &state.look.simplified(), motion, now)
            .and_then(|()| stage.draw(target, view, &state, (motion, changes, now)))
            .map_err(|error| error.to_string())?;
        if let Some(touch) = &mut self.touch {
            touch.tell(&stage.shown.touch);
        }
        Ok(if changes.moving {
            Next::Vsync
        } else if changes.waiting {
            Next::At(now + LOADING_INTERVAL)
        } else {
            stage.next(now)
        })
    }
}

/// On the way to another room. At most one other room is in memory.
enum Change {
    None,
    /// The room is there as soon as the loader has sent its description.
    Loading(Look, Loading, Option<Box<LiveRoom>>),
    /// Everything has arrived; covers still have to be uploaded.
    Ready(Box<LiveRoom>),
    /// Waiting for a loader that is no longer wanted, so that only one ever runs.
    Stopping(Loading),
    Fading(Box<LiveRoom>, Instant),
}

impl Change {
    /// Lets go of a room without waiting for its stack, which may still be loading.
    fn after(mut room: Box<LiveRoom>) -> Self {
        room.stack.stop_loading().map_or(Self::None, Self::Stopping)
    }
}

/// Everything that belongs to one device.
struct Stage {
    kit: Kit,
    shown: Box<LiveRoom>,
    change: Change,
    /// `None` while there are none to show.
    lyrics: Option<Lyrics>,
    /// A look that could not be loaded. Not tried again until another one was wished for.
    failed: Option<Look>,
}

impl Stage {
    fn new(
        target: &Target<'_>,
        assets: &Path,
        look: Look,
        motion: &Motion,
        measure: bool,
    ) -> Result<Self, Error> {
        let kit = Kit::new(target, measure)?;
        let mut failed = None;
        let shown = match load_now(target, &kit, assets, look.clone(), motion) {
            Err(error) if look != Look::default() => {
                report(&look, &error.to_string());
                failed = Some(look);
                load_now(target, &kit, assets, Look::default(), motion)?
            }
            result => result?,
        };
        Ok(Self {
            kit,
            shown,
            change: Change::None,
            lyrics: None,
            failed,
        })
    }

    /// Whether every room on screen can show so many records in its stack.
    fn has_stack(&self, count: usize) -> bool {
        let fading_in = match &self.change {
            Change::Fading(room, _) => Some(room),
            _ => None,
        };
        let mut rooms = std::iter::once(&self.shown).chain(fading_in);
        rooms.all(|room| room.stack.has(count))
    }

    /// Takes the next step towards a stack of `wish` records.
    fn follow_stack(&mut self, target: &Target<'_>, motion: &Motion, wish: usize) {
        let stack = &motion.stack;
        let counts = if stack.is_running() {
            [stack.from.len(), stack.to.len()]
        } else {
            [stack.to.len(), wish]
        };
        self.shown.stack.follow(target, counts);
        if let Change::Ready(room) | Change::Fading(room, _) = &mut self.change {
            room.stack.follow(target, counts);
        }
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
        // While the size slider moves, each size that has begun to load is still shown. Starting
        // again at every step would show nothing until the slider rests.
        let back_already = self.shown.look == *wish;
        let is_still_wanted = |look: &Look| look.is_same_but_for_size(wish) && !back_already;
        self.change = match std::mem::replace(&mut self.change, Change::None) {
            Change::Loading(look, mut loading, _) if !is_still_wanted(&look) => {
                loading.stop();
                Change::Stopping(loading)
            }
            Change::Loading(look, loading, room) => match loading.try_next() {
                None => Change::Loading(look, loading, room),
                Some(news) => {
                    let lighting = motion.lighting();
                    match receive(target, &self.kit, &look, news, room, lighting) {
                        Ok(Arrival::Partly(room)) => Change::Loading(look, loading, Some(room)),
                        Ok(Arrival::Complete(room)) => Change::Ready(room),
                        Err(error) => {
                            report(&look, &error.to_string());
                            self.failed = Some(look);
                            Change::None
                        }
                    }
                }
            },
            Change::Ready(room) if !is_still_wanted(&room.look) => Change::after(room),
            Change::Ready(mut room) => {
                // One cover a frame, so that no frame takes long.
                if room.bind_covers(target, &mut self.kit, motion, 1) {
                    Change::Fading(room, now)
                } else {
                    Change::Ready(room)
                }
            }
            Change::Stopping(loading) if !loading.has_ended() => Change::Stopping(loading),
            Change::Fading(room, start) if now.saturating_duration_since(start) >= ROOM_FADE => {
                Change::after(std::mem::replace(&mut self.shown, room))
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
            let loading = Loading::room(assets, wish, target.size)?;
            self.change = Change::Loading(wish.clone(), loading, None);
        }
        Ok(())
    }

    fn draw(
        &mut self,
        target: &Target<'_>,
        view: &wgpu::TextureView,
        state: &State,
        (motion, changes, now): (&Motion, Changes, Instant),
    ) -> Result<(), Error> {
        if changes.cover || changes.stack {
            self.release_covers(&covers_on_show(motion));
        }
        self.write_lyrics(target, state, motion, now)?;
        let mut encoder = target.device.create_command_encoder(&Default::default());
        let frame = (motion, changes, now);
        self.shown
            .bind_covers(target, &mut self.kit, motion, usize::MAX);
        let redrawn = self
            .shown
            .refresh(target, &self.kit, &mut encoder, frame, false)?;
        if let Change::Fading(room, _) = &mut self.change {
            room.bind_covers(target, &mut self.kit, motion, usize::MAX);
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
            if let Some(lyrics) = &self.lyrics {
                lyrics.present(&self.kit, &mut pass, self.lyrics_room(now).0);
            }
        }
        if let Some(timer) = &mut self.kit.timer {
            timer.composited = redrawn;
            timer.resolve(&mut encoder);
        }
        target.queue.submit([encoder.finish()]);
        Ok(())
    }

    /// The room to show the lyrics in, and how visible they are. Another room has another place for
    /// them, so they fade out and in again on the way there.
    fn lyrics_room(&self, now: Instant) -> (&LiveRoom, f32) {
        let Change::Fading(room, start) = &self.change else {
            return (&self.shown, 1.0);
        };
        let time = now.saturating_duration_since(*start).as_secs_f64();
        let share = (time / ROOM_FADE.as_secs_f64()).min(1.0);
        let room = if share < 0.5 { &self.shown } else { room };
        (room, smooth((2.0 * share - 1.0).abs()) as f32)
    }

    /// Brings the lyrics up to date. They are drawn over the finished picture, so they cost no
    /// redrawing of the room.
    fn write_lyrics(
        &mut self,
        target: &Target<'_>,
        state: &State,
        motion: &Motion,
        now: Instant,
    ) -> Result<(), Error> {
        if motion.lyrics.from.is_none() && motion.lyrics.to.is_none() {
            self.lyrics = None;
            return Ok(());
        }
        let (room, visible) = self.lyrics_room(now);
        let style = &state.lyrics_style;
        let page = place_lyrics(&room.fit, &room.look, style, target.size);
        let opacity = style.opacity * visible;
        if self
            .lyrics
            .as_ref()
            .is_none_or(|lyrics| !lyrics.has_paper(&page))
        {
            // The old one is freed first.
            self.lyrics = None;
        }
        let lyrics = self
            .lyrics
            .get_or_insert_with(|| Lyrics::new(target, &self.kit, &page));
        let frame = (&motion.lyrics, now);
        // Without neighbours there is no space on the paper to slide through.
        let slides = state.animate && style.neighbours;
        lyrics.write(target, &self.kit, &page, opacity, frame, slides)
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

/// Both states of the cover and of the stack.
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
    news: News,
    room: Option<Box<LiveRoom>>,
    lighting: Lighting,
) -> Result<Arrival, Error> {
    match (news, room) {
        (News::Piece(Piece::Room(files, fit)), None) => {
            let room = LiveRoom::new(target, kit, look.clone(), &files, &fit, lighting)?;
            Ok(Arrival::Partly(Box::new(room)))
        }
        (News::Failed(problem), _) => Err(problem.into()),
        (News::Done, Some(room)) => Ok(Arrival::Complete(room)),
        (News::Piece(piece), Some(mut room)) => {
            room.add(target, &piece);
            Ok(Arrival::Partly(room))
        }
        (_, None) => Err("a part came before the room's description".into()),
    }
}

/// Loads a room and its stack while the caller waits, for when there is nothing to show meanwhile.
fn load_now(
    target: &Target<'_>,
    kit: &Kit,
    assets: &Path,
    look: Look,
    motion: &Motion,
) -> Result<Box<LiveRoom>, Error> {
    let loading = Loading::room(assets, &look, target.size)?;
    let mut room = None;
    loop {
        let news = loading.next();
        match receive(target, kit, &look, news, room, motion.lighting())? {
            Arrival::Partly(partly) => room = Some(partly),
            Arrival::Complete(mut room) => {
                let counts = [motion.stack.from.len(), motion.stack.to.len()];
                room.stack.wait_for(target, counts);
                return Ok(room);
            }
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
