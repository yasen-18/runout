//! What the room shows, handed in from any thread.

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
    /// `false` holds the record still and freezes the light. Covers still fade.
    pub animate: bool,
    pub drift_light: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            spinning: false,
            cover: None,
            recent: Vec::new(),
            title: String::new(),
            artist: String::new(),
            animate: true,
            drift_light: true,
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
    fn clones_of_a_handle_share_the_state() {
        let handle = Handle::default();
        let other = handle.clone();
        std::thread::spawn(move || other.update(|state| state.title = "Tea".into()))
            .join()
            .expect("thread");
        assert_eq!(handle.get().title, "Tea");
    }
}
