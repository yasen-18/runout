//! Where title, artist and lyrics go: on a quiet part of the picture, clear of the art and the
//! taskbar.

use glam::DVec2;

use crate::geometry::{Fit, Quad};
use crate::room::Room;
use crate::state::{Framing, Ink, Look, LyricsStyle, SceneKind};
use crate::text::Style;
use crate::verse::Paper;

/// Share of the screen's height kept free below the text, for the taskbar.
const BOTTOM_MARGIN: f64 = 0.045;
/// The same above the text.
const TOP_MARGIN: f64 = 0.02;

/// Text on the screen, in pixels.
#[derive(Debug, PartialEq)]
pub struct Placed {
    pub left: u32,
    pub top: u32,
    pub style: Style,
    /// Red, green, blue as shown, and how dark the soft edge around the letters is.
    pub colour: [f32; 4],
}

/// What the text is centred on.
#[derive(Clone, Copy)]
enum Middle {
    Record,
    Stand,
    /// Share of the room's width.
    At(f64),
}

/// All in shares of the room's width and height.
#[derive(Clone, Copy)]
struct Place {
    middle: Middle,
    /// Where the text starts, or where it ends if `upwards`.
    row: f64,
    upwards: bool,
    /// Free space across. Longer text is cut off with an ellipsis.
    width: f64,
}

fn below(middle: Middle, row: f64) -> Place {
    Place {
        middle,
        row,
        upwards: false,
        width: 1.0,
    }
}

fn beside(middle: Middle, row: f64, width: f64) -> Place {
    Place {
        middle,
        row,
        upwards: false,
        width,
    }
}

fn above(middle: Middle, row: f64, width: f64) -> Place {
    Place {
        middle,
        row,
        upwards: true,
        width,
    }
}

/// Places from best to worst. The first one that is wholly on the screen is used: in front of the
/// deck, else beside it where a wide screen cuts that off. Small things without background may
/// leave no space below them, so there the second place is over the deck.
fn places(look: &Look) -> [Place; 2] {
    use Middle::{At, Record, Stand};
    match (look.scene, look.framing, look.background) {
        (SceneKind::Turntable, _, true) => [below(At(0.5), 0.885), above(At(0.085), 0.80, 0.15)],
        (SceneKind::Turntable, _, false) => [below(At(0.5), 0.885), above(At(0.5), 0.07, 0.6)],
        (_, Framing::Wide, true) => [below(Record, 0.835), below(Stand, 0.765)],
        (_, Framing::Wide, false) => [below(Record, 0.835), above(At(0.528), 0.44, 0.42)],
        (_, Framing::Mid, true) => [below(Record, 0.868), beside(Stand, 0.785, 0.28)],
        (_, Framing::Mid, false) => [below(Record, 0.868), above(At(0.565), 0.41, 0.38)],
        (_, Framing::Close, true) => [below(Record, 0.858), beside(At(0.12), 0.70, 0.2)],
        (_, Framing::Close, false) => [below(Record, 0.858), above(At(0.5), 0.12, 0.6)],
    }
}

pub fn place_text(fit: &Fit, room: &Room, look: &Look, screen: (u32, u32)) -> Placed {
    let (style, colour) = appearance(look, screen);
    let places = places(look);
    let on_screen = |place: &Place| position(fit, room, place, style, screen);
    let best = places.iter().map(on_screen).find(|(_, _, fits)| *fits);
    let (corner, style, _) = best.unwrap_or_else(|| on_screen(&places[1]));
    let screen = DVec2::new(f64::from(screen.0), f64::from(screen.1));
    let size = DVec2::new(f64::from(style.width), f64::from(style.height));
    let corner = corner.clamp(DVec2::ZERO, (screen - size).max(DVec2::ZERO));
    Placed {
        left: corner.x as u32,
        top: corner.y as u32,
        style,
        colour,
    }
}

/// The text's top left corner, its style with the place's width, and whether it is on the screen,
/// clear of the taskbar. If it is not, the corner is as near as the taskbar allows.
fn position(
    fit: &Fit,
    room: &Room,
    place: &Place,
    style: Style,
    screen: (u32, u32),
) -> (DVec2, Style, bool) {
    let (width, height) = (f64::from(screen.0), f64::from(screen.1));
    let margin = f64::from(style.margin);
    let most = fit.length(place.width) + 2.0 * margin;
    let style = Style {
        width: style.width.min(most as u32).max(1),
        ..style
    };
    let centre = |quad: Option<Quad>| {
        quad.map_or(width / 2.0, |quad| {
            fit.place(quad.iter().sum::<DVec2>() / 4.0).x
        })
    };
    let middle = match place.middle {
        Middle::Record => centre(room.label),
        Middle::Stand => centre(room.cover),
        Middle::At(share) => fit.place(DVec2::new(share, 0.0)).x,
    };
    let row = fit.place(DVec2::new(0.0, place.row)).y;
    let text_height = f64::from(style.height) - 2.0 * margin;
    let top = if place.upwards {
        row - text_height
    } else {
        row
    };
    let lowest = height * (1.0 - BOTTOM_MARGIN) - text_height;
    let fits = (height * TOP_MARGIN..=lowest).contains(&top);
    let left = middle - f64::from(style.width) / 2.0;
    (DVec2::new(left, top.min(lowest) - margin), style, fits)
}

fn appearance(look: &Look, screen: (u32, u32)) -> (Style, [f32; 4]) {
    if !look.background {
        return (Style::over_wallpaper(screen), [0.98, 0.95, 0.90, 0.75]);
    }
    let style = Style::for_screen(screen);
    let stronger = Style {
        strength: (0.95, 0.78),
        ..style
    };
    // Daylight on the desk leaves less contrast than lamplight on dark wood.
    let dark = Style {
        strength: (1.0, 0.95),
        ..style
    };
    match look.scene {
        SceneKind::Evening => (style, [0.95, 0.80, 0.64, 0.0]),
        SceneKind::Day => (dark, [0.10, 0.05, 0.02, 0.0]),
        SceneKind::Turntable => (stronger, [0.95, 0.80, 0.64, 0.0]),
    }
}

/// Lyrics on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Page {
    /// Top left corner in pixels. It may be beyond the screen, where the paper is empty.
    pub corner: (i32, i32),
    pub paper: Paper,
    /// Red, green, blue as shown, and how strong the soft edge around the letters is.
    pub ink: [f32; 4],
    /// The colour of that edge.
    pub edge: [f32; 3],
}

/// The middle of the lyrics and how wide they may be, in shares of the room: on the wall between
/// the things, or on the wood behind the deck.
fn wall(look: &Look) -> (DVec2, f64) {
    match (look.scene, look.framing) {
        (SceneKind::Turntable, _) => (DVec2::new(0.5, 0.075), 0.8),
        (_, Framing::Wide) => (DVec2::new(0.525, 0.375), 0.45),
        (_, Framing::Mid) => (DVec2::new(0.575, 0.29), 0.44),
        (_, Framing::Close) => (DVec2::new(0.47, 0.095), 0.52),
    }
}

pub fn place_lyrics(fit: &Fit, look: &Look, style: &LyricsStyle, screen: (u32, u32)) -> Page {
    let screen = DVec2::new(f64::from(screen.0), f64::from(screen.1));
    let size = f64::from(style.size);
    let font = (screen.y * 0.031 * size).max(8.0);
    let (middle, share) = wall(look);
    let shift = DVec2::new(f64::from(style.shift.0), f64::from(style.shift.1));
    let middle = fit.place(middle) + shift * screen;

    // Near an edge of the screen the lines are shorter instead of running over it.
    let least = (font * 8.0).min(screen.x * 0.9);
    let across = middle.x.clamp(least / 2.0, screen.x - least / 2.0);
    let room = 2.0 * across.min(screen.x - across) * 0.96;
    let width = (fit.length(share).max(screen.x * 0.3) * size.max(1.0))
        .min(room)
        .max(least);
    let reach = Paper::usual_reach(font, style.neighbours) + screen.y * TOP_MARGIN / 2.0;
    let lowest = screen.y * (1.0 - BOTTOM_MARGIN) - reach;
    let down = middle.y.min(lowest).max(reach);

    let paper = Paper::new(width, font, style.neighbours);
    let half = DVec2::new(f64::from(paper.width), f64::from(paper.height)) / 2.0;
    let corner = (DVec2::new(across, down) - half).round();
    let light = match style.ink {
        Ink::Automatic => !(look.background && look.scene == SceneKind::Day),
        Ink::Light => true,
        Ink::Dark => false,
    };
    // Nobody knows what is behind things without a background.
    let strength = if look.background { 0.45 } else { 0.75 };
    let (ink, edge) = if light {
        ([1.0, 0.95, 0.88, strength], [0.05, 0.02, 0.01])
    } else {
        ([0.13, 0.07, 0.03, strength], [1.0, 0.96, 0.90])
    };
    Page {
        corner: (corner.x as i32, corner.y as i32),
        paper,
        ink,
        edge,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const SCREENS: [(u32, u32); 5] = [
        (1920, 1200),
        (1920, 1080),
        (3840, 2160),
        (3440, 1440),
        (1280, 800),
    ];

    /// Every look whose files are there, with its folder.
    fn looks() -> Vec<(Look, std::path::PathBuf)> {
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let mut looks = Vec::new();
        for scene in [SceneKind::Evening, SceneKind::Day, SceneKind::Turntable] {
            for framing in [Framing::Wide, Framing::Mid, Framing::Close] {
                for size in [None, Some(0.5), Some(0.7), Some(1.0), Some(1.5)] {
                    let look = Look {
                        scene,
                        framing,
                        background: size.is_none(),
                        size: size.unwrap_or(1.0),
                        photo: None,
                    };
                    let folder = assets.join(look.folder());
                    if folder.join("cutout.png").is_file() {
                        looks.push((look, folder));
                    }
                }
            }
        }
        looks
    }

    #[test]
    fn text_never_covers_the_things_or_the_taskbar() {
        let mut problems = Vec::new();
        let mut opened = std::collections::HashMap::new();
        for (look, folder) in looks() {
            let (room, (width, height, cutout)) =
                opened.entry(folder.clone()).or_insert_with(|| {
                    let room = Room::open(&folder).expect("room");
                    let cutout = crate::image::load(&folder.join("cutout.png")).expect("cutout");
                    (room, cutout)
                });
            for screen in SCREENS {
                let fit = if look.background {
                    Fit::cover(room.size, screen)
                } else {
                    Fit::standing(room.size, screen, f64::from(look.size))
                };
                let text = place_text(&fit, room, &look, screen);
                let margin = text.style.margin;
                let (left, top) = (text.left + margin, text.top + margin);
                let right = text.left + text.style.width - margin;
                let bottom = text.top + text.style.height - margin;
                let name = format!("{look:?} on {screen:?} at {left}..{right}, {top}..{bottom}");
                if right > screen.0 || f64::from(bottom) > f64::from(screen.1) * 0.956 {
                    problems.push(format!("off the screen: {name}"));
                }
                if right - left < screen.1 / 4 {
                    problems.push(format!("narrow: {name}"));
                }
                let covered = (top..bottom).step_by(4).any(|y| {
                    (left..right).step_by(4).any(|x| {
                        let at = DVec2::new(f64::from(x), f64::from(y)) / fit.scale + fit.origin;
                        let inside = at.cmpge(DVec2::ZERO).all()
                            && at.x < f64::from(*width)
                            && at.y < f64::from(*height);
                        inside && cutout[(at.y as usize * *width as usize + at.x as usize) * 4] > 20
                    })
                });
                if covered {
                    problems.push(format!("over the things: {name}"));
                }
            }
        }
        assert!(problems.is_empty(), "\n{}", problems.join("\n"));
    }
}
