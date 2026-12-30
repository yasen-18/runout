//! The live room: a pre-rendered evening scene with covers, a turning label and slow light.
//!
//! `state` is what callers hand in. `geometry`, `motion`, `resample` and `rgb9e5` are pure.
//! `scene` draws. Nothing here knows about players or windows.

pub mod geometry;
pub mod image;
pub mod motion;
pub mod offscreen;
mod painting;
pub mod resample;
pub mod rgb9e5;
pub mod room;
pub mod scene;
mod shrink;
pub mod state;
#[cfg(test)]
mod synthetic;
pub mod text;

pub use scene::RoomScene;
pub use state::{Framing, Handle, Look, Picture, SceneKind, State};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
