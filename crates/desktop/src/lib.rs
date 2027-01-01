//! Prototype: draw behind the desktop icons.
//!
//! `tree`, `geometry` and the top of `coverage` are pure; the other modules talk to Win32.

pub mod control;
pub mod coverage;
pub mod disc;
pub mod explore;
pub mod geometry;
pub mod host;
pub mod log;
pub mod metrics;
pub mod mouse;
mod order;
pub mod render;
mod retry;
pub mod scene;
pub mod session;
pub mod tree;
pub mod watch;
pub mod win;

pub use control::Waker;
pub use scene::{Factory, Next, Scene, Target};
