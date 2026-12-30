//! Snow that falls over the visible desktop and settles on window tops.
//!
//! `geometry`, `layout`, `sim` and `draw` are pure and hold every rule about where snow may be. `windows_scan`,
//! `events`, `gpu`, `overlay` and `layer` connect them to Windows.

pub mod bmp;
pub mod draw;
pub mod events;
pub mod geometry;
pub mod gpu;
pub mod layer;
pub mod layout;
pub mod overlay;
pub mod rng;
pub mod sim;
pub mod usage;
pub mod windows_scan;
