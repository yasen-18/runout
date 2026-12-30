//! Where title and artist go: on a quiet part of the picture, clear of the art and the taskbar.

use glam::DVec2;

use crate::geometry::Fit;
use crate::room::Room;
use crate::state::{Look, SceneKind};
use crate::text::Style;

/// Top of the text in room coordinates: on the desk in front of the turntable.
const TEXT_TOP: f64 = 0.835;
/// The same on the desk in front of the cover's stand.
const TEXT_TOP_AT_STAND: f64 = 0.765;
/// Share of the screen's height kept free below the text, for the taskbar.
const TEXT_BOTTOM_MARGIN: f64 = 0.045;

/// Left and top in pixels. Centred under the record, or under the cover if a wide screen cuts off
/// the desk in front of the turntable.
pub fn text_place(fit: &Fit, room: &Room, style: &Style, screen: (u32, u32)) -> (u32, u32) {
    let (width, height) = (f64::from(screen.0), f64::from(screen.1));
    let margin = f64::from(style.margin);
    let lowest = height * (1.0 - TEXT_BOTTOM_MARGIN) - f64::from(style.height) + margin;
    let row = |top| fit.place(DVec2::new(0.0, top)).y;
    let under_record = row(TEXT_TOP);
    let (quad, top) = match room.cover {
        Some(cover) if under_record > lowest => (Some(cover), row(TEXT_TOP_AT_STAND).min(lowest)),
        _ => (room.label, under_record.min(lowest)),
    };
    let middle = quad.map_or(width / 2.0, |quad| {
        fit.place(quad.iter().sum::<DVec2>() / 4.0).x
    });
    let left = middle - f64::from(style.width) / 2.0;
    (
        left.clamp(0.0, (width - f64::from(style.width)).max(0.0)) as u32,
        (top - margin).max(0.0) as u32,
    )
}

/// Red, green, blue as shown, and how dark the soft edge around the letters is.
pub fn text_colour(look: &Look) -> [f32; 4] {
    if !look.background {
        return [0.98, 0.95, 0.90, 0.75];
    }
    match look.scene {
        SceneKind::Evening | SceneKind::Turntable => [0.95, 0.80, 0.64, 0.0],
        SceneKind::Day => [0.20, 0.12, 0.07, 0.0],
    }
}
