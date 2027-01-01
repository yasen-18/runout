//! Reads a room on a thread of its own and hands it over in pieces, so that drawing never waits for
//! files and only one or two big pictures are in memory at a time.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread::JoinHandle;
use std::time::Duration;

use glam::DVec2;

use crate::Error;
use crate::geometry::{Area, Fit, crop};
use crate::painting;
use crate::pictures::Pictures;
use crate::room::Room;
use crate::shrink;
use crate::state::{Look, SceneKind};

/// Pieces waiting to be taken, besides the one being worked on.
const WAITING: usize = 1;
/// A photo in the frame is kept no larger than this.
const LONGEST_PHOTO_SIDE: f64 = 1024.0;

/// Everything is already scaled to the screen. `Room` comes first.
pub enum Piece {
    Room(Arc<Room>, Fit),
    Light(u32, Vec<u32>),
    /// Only for the area of the volume knob: the light on its mark.
    Knob(u32, Vec<u32>),
    /// As `Pictures::areas` gives them, with how much is one of the things in alpha.
    Areas(Vec<u8>),
    Cutout(Vec<u8>),
    /// For the frame on the wall: its size and every smaller size after it.
    Picture((u32, u32), Vec<Vec<u8>>),
    /// Only for the area of the stack: the sleeves, as `Pictures::sleeves` gives them, with the same
    /// in alpha.
    Sleeves(Vec<u8>),
    /// Only for the area of the stack.
    SleevesCutout(Vec<u8>),
}

/// What a loader sends, `Done` or `Failed` last.
pub enum News {
    Piece(Piece),
    Done,
    Failed(String),
}

/// A thread that reads pictures and hands them over one at a time.
pub struct Loading {
    /// `None` once nobody wants them any more.
    news: Option<Receiver<News>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

/// Where a job leaves its pieces and learns that it should end.
struct Desk {
    news: SyncSender<News>,
    stop: Arc<AtomicBool>,
}

const STACK_TRIES: u32 = 4;
const PAUSE_BETWEEN_TRIES: Duration = Duration::from_millis(100);

impl Desk {
    fn send(&self, piece: Piece) {
        // Fails only if nobody wants the pieces any more, and then `stop` is set too.
        let _ = self.news.send(News::Piece(piece));
    }
}

impl Loading {
    /// A whole room, with all its records in the stack.
    pub fn room(assets: &Path, look: &Look, screen: (u32, u32)) -> Result<Self, Error> {
        let order = Order {
            folder: assets.join(look.folder()),
            look: look.clone(),
            screen,
        };
        Self::start("room loader", move |desk| order.fill(desk))
    }

    /// `area` of the screen with fewer records in the stack.
    pub fn stack(pictures: Pictures, area: Area, background: bool) -> Result<Self, Error> {
        let load = move |desk: &Desk| {
            let brightness = pictures.read_lights(&area, &desk.stop, |layer, pixels| {
                desk.send(Piece::Light(layer, pixels));
            })?;
            let masks = pictures.read_masks()?;
            let mut sleeves = pictures.sleeves(&masks, &brightness, &area);
            let cutout = pictures.read_cutout(&area)?;
            add_things(&mut sleeves, &cutout);
            desk.send(Piece::Sleeves(sleeves));
            if !background {
                desk.send(Piece::SleevesCutout(cutout));
            }
            Ok(())
        };
        Self::start("stack loader", move |desk| {
            // Another program may hold a file for a moment, and without these pictures blank sleeves
            // would show. Pieces sent twice do no harm.
            for _ in 1..STACK_TRIES {
                match load(desk) {
                    Err(_) if !desk.stop.load(Ordering::Relaxed) => {
                        std::thread::sleep(PAUSE_BETWEEN_TRIES);
                    }
                    result => return result,
                }
            }
            load(desk)
        })
    }

    fn start(
        name: &str,
        job: impl FnOnce(&Desk) -> Result<(), Error> + Send + 'static,
    ) -> Result<Self, Error> {
        let (sender, receiver) = sync_channel(WAITING);
        let stop = Arc::new(AtomicBool::new(false));
        let desk = Desk {
            news: sender,
            stop: stop.clone(),
        };
        let worker = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let last = match job(&desk) {
                    Ok(()) => News::Done,
                    Err(error) => News::Failed(error.to_string()),
                };
                let _ = desk.news.send(last);
            })?;
        Ok(Self {
            news: Some(receiver),
            stop,
            worker: Some(worker),
        })
    }

    /// The next piece if it is ready.
    pub fn try_next(&self) -> Option<News> {
        match self.news.as_ref()?.try_recv() {
            Ok(news) => Some(news),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Self::broken()),
        }
    }

    /// Waits for the next piece.
    pub fn next(&self) -> News {
        let news = self.news.as_ref().and_then(|news| news.recv().ok());
        news.unwrap_or_else(Self::broken)
    }

    fn broken() -> News {
        News::Failed("the loader ended early".into())
    }

    /// Asks the thread to end, without waiting for it.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Ends a wait for room in the queue.
        self.news = None;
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
}

impl Order {
    fn fill(&self, desk: &Desk) -> Result<(), Error> {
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
        desk.send(Piece::Room(room.clone(), fit));

        if let Some([top_left, top_right, _, bottom_left]) = quad {
            let size = DVec2::new(top_left.distance(top_right), top_left.distance(bottom_left));
            let (size, levels) = self.picture(size);
            desk.send(Piece::Picture(size, levels));
        }
        if let Some((pictures, area)) = room.knob_pictures(&fit, screen) {
            pictures.read_lights(&area, &desk.stop, |layer, pixels| {
                desk.send(Piece::Knob(layer, pixels));
            })?;
        }
        let pictures = room.pictures(&fit);
        let whole = Area::full(screen);
        let stack = room.stack_on_screen(&fit, screen);
        let brightness = pictures.read_lights(&whole, &desk.stop, |layer, pixels| {
            desk.send(Piece::Light(layer, pixels));
        })?;
        let masks = pictures.read_masks()?;
        let cut_out = !self.look.background;
        let mut areas = pictures.areas(&masks, &brightness, &whole, cut_out);
        let cutout = pictures.read_cutout(&whole)?;
        add_things(&mut areas, &cutout);
        desk.send(Piece::Areas(areas));
        if let Some(area) = stack {
            let start = |y: u32| (y * screen.0 + area.x) as usize * 4;
            let row = |y| &cutout[start(y)..][..area.width as usize * 4];
            let part = (area.y..area.y + area.height).flat_map(row).copied();
            let part: Vec<u8> = part.collect();
            let mut sleeves = pictures.sleeves(&masks, &brightness, &area);
            add_things(&mut sleeves, &part);
            desk.send(Piece::Sleeves(sleeves));
            if cut_out {
                desk.send(Piece::SleevesCutout(part));
            }
        }
        if cut_out {
            desk.send(Piece::Cutout(cutout));
        }
        Ok(())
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

/// Puts how much of each pixel is one of the things, the red of `cutout`, into the unused alpha.
fn add_things(pixels: &mut [u8], cutout: &[u8]) {
    let pixels = pixels.as_chunks_mut::<4>().0;
    for (pixel, [things, ..]) in pixels.iter_mut().zip(cutout.as_chunks::<4>().0) {
        pixel[3] = *things;
    }
}

/// For scenes that do not say. In the evening the cover on the stand faces away from the lamps and
/// would be hard to make out. Set so that its brightest parts match the reference.
fn usual_stand_light(scene: SceneKind) -> Option<[f32; 3]> {
    (scene == SceneKind::Evening).then_some([2.4, 2.7, 3.1])
}
