//! Reads a room on a thread of its own and hands it over in pieces, so that drawing never waits for
//! files and only one or two big pictures are in memory at a time.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread::JoinHandle;

use glam::DVec2;

use crate::Error;
use crate::geometry::{Fit, crop};
use crate::painting;
use crate::room::Room;
use crate::shrink;
use crate::state::{Look, SceneKind};

/// Pieces waiting to be taken, besides the one being worked on.
const WAITING: usize = 1;
/// A photo in the frame is kept no larger than this.
const LONGEST_PHOTO_SIDE: f64 = 1024.0;

/// Everything is already scaled to the screen. `Room` comes first and `Done` or `Failed` last.
pub enum Piece {
    Room(Arc<Room>, Fit),
    Light(u32, Vec<u32>),
    Masks(Vec<u8>),
    Cutout(Vec<u8>),
    /// For the frame on the wall: its size and every smaller size after it.
    Picture((u32, u32), Vec<Vec<u8>>),
    Done,
    Failed(String),
}

pub struct Loading {
    pub look: Look,
    /// `None` once nobody wants the room any more.
    pieces: Option<Receiver<Piece>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Loading {
    pub fn start(assets: &Path, look: Look, screen: (u32, u32)) -> Result<Self, Error> {
        let (sender, receiver) = sync_channel(WAITING);
        let stop = Arc::new(AtomicBool::new(false));
        let order = Order {
            folder: assets.join(look.folder()),
            look: look.clone(),
            screen,
            stop: stop.clone(),
        };
        let worker = std::thread::Builder::new()
            .name("room loader".into())
            .spawn(move || {
                let last = match order.fill(&sender) {
                    Ok(()) => Piece::Done,
                    Err(error) => Piece::Failed(error.to_string()),
                };
                let _ = sender.send(last);
            })?;
        Ok(Self {
            look,
            pieces: Some(receiver),
            stop,
            worker: Some(worker),
        })
    }

    /// The next piece if it is ready.
    pub fn try_next(&self) -> Option<Piece> {
        match self.pieces.as_ref()?.try_recv() {
            Ok(piece) => Some(piece),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Self::broken()),
        }
    }

    /// Waits for the next piece.
    pub fn next(&self) -> Piece {
        let piece = self.pieces.as_ref().and_then(|pieces| pieces.recv().ok());
        piece.unwrap_or_else(Self::broken)
    }

    fn broken() -> Piece {
        Piece::Failed("the loader ended early".into())
    }

    /// Asks the thread to end, without waiting for it.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Ends a wait for room in the queue.
        self.pieces = None;
    }

    pub fn has_ended(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Order {
    folder: PathBuf,
    look: Look,
    screen: (u32, u32),
    stop: Arc<AtomicBool>,
}

impl Order {
    fn fill(&self, pieces: &SyncSender<Piece>) -> Result<(), Error> {
        let screen = self.screen;
        let mut room = Room::open(&self.folder)?;
        room.stand_light = room.stand_light.or(usual_stand_light(self.look.scene));
        let fit = if self.look.background {
            Fit::cover(room.size, screen)
        } else {
            Fit::standing(room.size, screen, f64::from(self.look.size))
        };
        let quad = room.picture.map(|quad| fit.place_quad(&quad));
        let room = Arc::new(room);
        pieces.send(Piece::Room(room.clone(), fit))?;

        if let Some([top_left, top_right, _, bottom_left]) = quad {
            let size = DVec2::new(top_left.distance(top_right), top_left.distance(bottom_left));
            let (size, levels) = self.picture(size);
            pieces.send(Piece::Picture(size, levels))?;
        }
        pieces.send(Piece::Masks(room.read_masks(&fit, screen)?))?;
        if !self.look.background {
            pieces.send(Piece::Cutout(room.read_cutout(&fit, screen)?))?;
        }
        room.read_layers(&fit, screen, &self.stop, |layer, pixels| {
            // Fails only if nobody wants the room any more, and then `stop` is set too.
            let _ = pieces.send(Piece::Light(layer, pixels));
        })
    }

    /// The user's photo or our own painting, for a frame of the given size in pixels.
    fn picture(&self, frame: DVec2) -> ((u32, u32), Vec<Vec<u8>>) {
        let Some(photo) = &self.look.photo else {
            let painting = match self.look.scene {
                SceneKind::Day => painting::meadow(),
                _ => painting::dusk(),
            };
            let size = painting.size();
            let whole = (DVec2::ZERO, DVec2::ONE);
            return (size, shrink::levels(&painting, size, whole));
        };
        let frame = frame.max(DVec2::ONE);
        let part = crop(photo.size(), frame.x / frame.y);
        let (width, height) = photo.size();
        let sharpest = part.1.x * f64::from(width) / frame.x;
        debug_assert!((sharpest - part.1.y * f64::from(height) / frame.y).abs() < 1e-6 * sharpest);
        let scale = (LONGEST_PHOTO_SIDE / frame.max_element())
            .min(sharpest)
            .min(1.0);
        let size = (frame * scale).round().max(DVec2::ONE);
        let size = (size.x as u32, size.y as u32);
        (size, shrink::levels(photo, size, part))
    }
}

/// For scenes that do not say. In the evening the cover on the stand faces away from the lamps and
/// would be hard to make out. Set so that its brightest parts match the reference.
fn usual_stand_light(scene: SceneKind) -> Option<[f32; 3]> {
    (scene == SceneKind::Evening).then_some([2.4, 2.7, 3.1])
}
