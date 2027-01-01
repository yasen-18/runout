//! What the room shows, handed in from any thread.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

/// A decoded picture: display-encoded (sRGB) RGBA, four bytes a pixel, top row first.
pub struct Picture {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Picture {
    /// `None` if the byte count does not match the size, or the picture is empty.
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Option<Self> {
        let bytes = u128::from(width) * u128::from(height) * 4;
        (bytes > 0 && pixels.len() as u128 == bytes).then_some(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}x{})", self.width, self.height)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SceneKind {
    Day,
    #[default]
    Evening,
    Turntable,
}

/// How near the camera stands. `Turntable` has only one view and ignores it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Framing {
    #[default]
    Wide,
    Mid,
    Close,
}

#[derive(Clone, Debug)]
pub struct Look {
    pub scene: SceneKind,
    pub framing: Framing,
    /// `false` shows only the things, over the user's own wallpaper.
    pub background: bool,
    /// 0.5 to 1.5, used only without background. Anchored to the bottom centre.
    pub size: f32,
    /// For the frame on the wall. `None` hangs our own painting there.
    pub photo: Option<Arc<Picture>>,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            scene: SceneKind::default(),
            framing: Framing::default(),
            background: true,
            size: 1.0,
            photo: None,
        }
    }
}

/// The photo counts as the same only if it is the same `Arc`.
impl PartialEq for Look {
    fn eq(&self, other: &Self) -> bool {
        let same_photo = match (&self.photo, &other.photo) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        same_photo
            && self.scene == other.scene
            && self.framing == other.framing
            && self.background == other.background
            && self.size == other.size
    }
}

impl Look {
    /// Without the wishes that make no difference, so that changing those loads nothing.
    pub fn simplified(&self) -> Self {
        let mut look = self.clone();
        if look.scene == SceneKind::Turntable {
            look.framing = Framing::default();
        }
        look.size = if look.background || !look.size.is_finite() {
            1.0
        } else {
            look.size.clamp(0.5, 1.5)
        };
        look
    }

    /// Whether going from one to the other is at most a step of the size slider.
    pub(crate) fn is_same_but_for_size(&self, other: &Self) -> bool {
        let resized = Self {
            size: other.size,
            ..self.clone()
        };
        resized == *other
    }

    /// Where the files are, inside the `assets` folder.
    pub fn folder(&self) -> PathBuf {
        let scene = match self.scene {
            SceneKind::Day => "day",
            SceneKind::Evening => "evening",
            SceneKind::Turntable => return "turntable".into(),
        };
        let framing = match self.framing {
            Framing::Wide => "wide",
            Framing::Mid => "mid",
            Framing::Close => "close",
        };
        [scene, framing].iter().collect()
    }
}

/// The part of a song's text that is on show. Empty lines leave their place free.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verse {
    pub before: String,
    /// Being sung now.
    pub line: String,
    pub after: String,
}

/// The colour of the lyrics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ink {
    /// Whichever suits the room.
    #[default]
    Automatic,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LyricsStyle {
    /// 1 is the usual size of the letters.
    pub size: f32,
    /// 0 to 1.
    pub opacity: f32,
    /// How far they are from their usual place in the room, in shares of the screen, to the right
    /// and down.
    pub shift: (f32, f32),
    /// In degrees. Positive leans the top back, away from the eye.
    pub tilt: f32,
    pub ink: Ink,
    /// Whether to show the lines before and after the current one.
    pub neighbours: bool,
}

impl Default for LyricsStyle {
    fn default() -> Self {
        Self {
            size: 1.0,
            opacity: 0.6,
            shift: (0.0, 0.0),
            tilt: 20.0,
            ink: Ink::default(),
            neighbours: false,
        }
    }
}

/// Pictures are compared by `Arc`, not by content, so reuse the same `Arc` for the same cover.
#[derive(Clone, Debug)]
pub struct State {
    pub spinning: bool,
    /// `None` shows plain paper. While a new cover loads, leave the old one here.
    pub cover: Option<Arc<Picture>>,
    /// Newest first. Only the first five are shown.
    pub recent: Vec<Arc<Picture>>,
    pub title: String,
    pub artist: String,
    /// Written in place of the artist while it is there, and without a fade.
    pub note: Option<String>,
    /// While a hand holds the record: how many turns it has made since it took hold, clockwise.
    pub turned: Option<f64>,
    /// `false` holds the record still and freezes the light. Covers still fade.
    pub animate: bool,
    pub drift_light: bool,
    pub look: Look,
    /// Whether to write title and artist into the picture.
    pub show_text: bool,
    pub lyrics: Option<Arc<Verse>>,
    pub lyrics_style: LyricsStyle,
    /// How far the volume knob is turned up, 0 to 1.
    pub volume: f32,
    /// The pointer is on the knob, so it lights up.
    pub knob_lit: bool,
    /// Only for rooms with a lamp.
    pub lamp_on: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            spinning: false,
            cover: None,
            recent: Vec::new(),
            title: String::new(),
            artist: String::new(),
            note: None,
            turned: None,
            animate: true,
            drift_light: true,
            look: Look::default(),
            show_text: true,
            lyrics: None,
            lyrics_style: LyricsStyle::default(),
            volume: 0.5,
            knob_lit: false,
            lamp_on: true,
        }
    }
}

/// Shared by the caller and any number of scenes. Changing it does not wake a sleeping renderer;
/// the caller does that with the renderer's own waker.
#[derive(Clone, Default)]
pub struct Handle(Arc<Mutex<Arc<State>>>);

impl Handle {
    pub fn set(&self, state: State) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(state);
    }

    pub fn update(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        change(Arc::make_mut(&mut state));
    }

    pub fn get(&self) -> Arc<State> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_needs_matching_bytes() {
        assert!(Picture::new(2, 2, vec![0; 16]).is_some());
        assert!(Picture::new(2, 2, vec![0; 15]).is_none());
        assert!(Picture::new(0, 2, vec![]).is_none());
        assert!(Picture::new(u32::MAX, u32::MAX, vec![0; 4]).is_none());
    }

    #[test]
    fn looks_compare_photos_by_pointer() {
        let photo = || Picture::new(1, 1, vec![1; 4]).map(Arc::new);
        let look = Look {
            photo: photo(),
            ..Look::default()
        };
        assert_eq!(look, look.clone());
        let other = Look {
            photo: photo(),
            ..look.clone()
        };
        assert_ne!(look, other);
        assert_ne!(look, Look::default());
    }

    #[test]
    fn wishes_without_effect_do_not_count() {
        let look = |change: fn(&mut Look)| {
            let mut look = Look::default();
            change(&mut look);
            look.simplified()
        };
        assert_eq!(look(|look| look.size = 0.7), Look::default());
        assert_ne!(look(|look| look.framing = Framing::Mid), Look::default());
        let deck = look(|look| look.scene = SceneKind::Turntable);
        let near = |look: &mut Look| {
            look.scene = SceneKind::Turntable;
            look.framing = Framing::Close;
        };
        assert_eq!(look(near), deck);
        let size = |size| {
            let look = Look {
                background: false,
                size,
                ..Look::default()
            };
            look.simplified().size
        };
        assert_eq!([0.7, 9.0, 0.1, f32::NAN].map(size), [0.7, 1.5, 0.5, 1.0]);
    }

    #[test]
    fn every_view_has_its_folder() {
        let folder = |scene, framing| {
            let look = Look {
                scene,
                framing,
                ..Look::default()
            };
            look.folder().to_string_lossy().replace('\\', "/")
        };
        assert_eq!(folder(SceneKind::Evening, Framing::Wide), "evening/wide");
        assert_eq!(folder(SceneKind::Day, Framing::Mid), "day/mid");
        assert_eq!(folder(SceneKind::Turntable, Framing::Close), "turntable");
    }

    #[test]
    fn clones_of_a_handle_share_the_state() {
        let handle = Handle::default();
        let other = handle.clone();
        std::thread::spawn(move || other.update(|state| state.title = "Tea".into()))
            .join()
            .expect("thread");
        assert_eq!(handle.get().title, "Tea");
    }
}
