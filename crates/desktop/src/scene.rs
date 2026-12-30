//! What is drawn behind the icons. The session owns windows, devices and timing; a scene only
//! fills the picture and says when it wants to do so again.

use std::time::Instant;

use crate::control::Waker;
use crate::geometry::Rect;

/// What a scene draws with.
pub struct Target<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub format: wgpu::TextureFormat,
    pub size: (u32, u32),
}

/// When to draw again. A wake, a new device and an uncovered desktop always draw sooner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    At(Instant),
    /// With the next refresh of the screen.
    Vsync,
    /// Not until something changes. Costs no processor time.
    WhenWoken,
}

/// Draws one monitor, on that monitor's render thread.
///
/// The output is premultiplied and display-encoded, because the desktop compositor blends
/// display values. An error or panic makes the session start over with a new scene.
pub trait Scene: Send {
    /// Called before the first `draw`, and again for every new device or size. Anything made
    /// with an earlier device must be made again.
    fn prepare(&mut self, target: &Target<'_>) -> Result<(), String>;

    /// Fills every pixel of `view`; its earlier contents are undefined.
    fn draw(
        &mut self,
        target: &Target<'_>,
        view: &wgpu::TextureView,
        now: Instant,
    ) -> Result<Next, String>;
}

/// Makes the scene for one monitor, given its place on the virtual screen.
///
/// Runs on the render thread, so it may load files. It runs again after every rebuild, so state
/// that must survive one belongs to the caller. The waker is the same one as `Session::waker`.
pub type Factory = dyn Fn(Rect, &Waker) -> Box<dyn Scene> + Send + Sync;
