//! The live rooms: pre-rendered scenes with covers, a turning label and slow light.
//!
//! `state` is what callers hand in. `geometry`, `motion`, `resample` and `rgb9e5` are pure.
//! `loader` reads a room in the background and `scene` draws. Nothing here knows about players or windows.

pub mod geometry;
pub mod image;
mod layout;
mod loader;
pub mod log;
pub mod motion;
pub mod offscreen;
mod painting;
mod pictures;
pub mod resample;
pub mod rgb9e5;
pub mod room;
pub mod scene;
mod shrink;
pub mod state;
#[cfg(test)]
mod synthetic;
pub mod text;
pub mod touch;
mod verse;

pub use scene::RoomScene;
pub use state::{Framing, Handle, Ink, Look, LyricsStyle, Picture, SceneKind, State, Verse};
pub use touch::{Screens, Thing};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
