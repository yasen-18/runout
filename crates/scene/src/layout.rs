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
/// In pixels, so that the paper with lyrics stays within what a graphics card can take.
const LARGEST_LETTERS: f64 = 700.0;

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
    /// Middle of the paper in pixels.
    pub middle: DVec2,
    pub lean: Lean,
    pub paper: Paper,
    /// Red, green, blue as shown, and how strong the soft edge around the letters is.
    pub ink: [f32; 4],
    /// The colour of that edge.
    pub edge: [f32; 3],
}

/// How paper leans back, with its middle where it was.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lean {
    pub cos: f64,
    pub sin: f64,
    /// From the eye to the paper's middle, in pixels.
    pub eye: f64,
}

impl Lean {
    /// `reach` is half the paper's height.
    fn new(degrees: f64, reach: f64, screen: DVec2) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        // Closer than a real eye, so that the lean is easy to see, but never within the paper.
        let eye = (screen.y * 0.55).max(reach * sin.abs() * 1.5);
        Self { cos, sin, eye }
    }

    /// From pixels on the paper to pixels on the screen, both counted from the middle.
    pub fn on_screen(&self, at: DVec2) -> DVec2 {
        DVec2::new(at.x, at.y * self.cos) * self.growth(at.y)
    }

    /// How many samples the smallest pixels of a paper need, whose height is twice `reach`.
    pub fn samples(&self, reach: f64) -> f64 {
        let growth = self.growth(reach).min(self.growth(-reach));
        // How many rows of the paper are in one pixel there.
        let rows = 1.0 / (self.cos * growth * growth);
        (rows - 0.05).ceil().clamp(1.0, 4.0)
    }

    /// The other way round, for how far something is below the middle.
    fn on_paper(&self, down: f64) -> f64 {
        down * self.eye / (self.cos * self.eye + down * self.sin)
    }

    /// How much larger things look so far below the middle.
    fn growth(&self, down: f64) -> f64 {
        self.eye / (self.eye - down * self.sin)
    }
}

/// The middle of the lyrics, how wide they may be, in shares of the room, how large their letters
/// are, in shares of the screen's height, and how many rows they may take. They are behind the things, so this leaves as much
/// as possible of them on the free wall.
fn wall(look: &Look) -> (DVec2, f64, f64, u32) {
    match (look.scene, look.framing) {
        (SceneKind::Turntable, _) => (DVec2::new(0.5, 0.42), 0.88, 0.22, 3),
        (_, Framing::Wide) => (DVec2::new(0.5, 0.33), 0.86, 0.19, 3),
        (_, Framing::Mid) => (DVec2::new(0.52, 0.29), 0.84, 0.185, 3),
        (_, Framing::Close) => (DVec2::new(0.55, 0.16), 0.80, 0.18, 2),
    }
}

pub fn place_lyrics(fit: &Fit, look: &Look, style: &LyricsStyle, screen: (u32, u32)) -> Page {
    let screen = DVec2::new(f64::from(screen.0), f64::from(screen.1));
    let size = f64::from(style.size);
    let (middle, share, letters, rows) = wall(look);
    // Otherwise larger letters would only be made smaller again to fit.
    let rows = rows + u32::from(size > 1.3);
    let font = (screen.y * letters * size).clamp(8.0, LARGEST_LETTERS);
    let shift = DVec2::new(f64::from(style.shift.0), f64::from(style.shift.1));
    let middle = fit.place(middle) + shift * screen;

    // On the wall the letters look painted. Nobody knows what is behind things without a background.
    let edge = !look.background;
    let height = f64::from(Paper::new(1.0, font, style.neighbours, (rows, f64::MAX), edge).height);
    let lean = Lean::new(f64::from(style.tilt), height / 2.0, screen);
    // Where they usually are, a line must fit between the top and the bottom of the screen. The space
    // above its first letters may be beyond.
    let usual = fit
        .place(wall(look).0)
        .y
        .clamp(screen.y * 0.1, screen.y * 0.9);
    let above = lean.on_paper(-usual * 1.08);
    let below = lean.on_paper((screen.y - usual) * 1.02);
    let tallest = 2.0 * below.min(-above);
    let row = Paper::usual_reach(font, style.neighbours);
    let growth = lean.growth(row).max(lean.growth(-row));
    // The row that looks largest decides how much space there is.
    let all_rows = f64::from(rows - 1) * Paper::usual_reach(font, false) + row;
    let widest = lean.growth(all_rows).max(lean.growth(-all_rows));

    // Near an edge of the screen the lines are shorter instead of running over it.
    let least = (font * 5.0).min(screen.x * 0.9);
    let across = middle.x.clamp(least / 2.0, screen.x - least / 2.0);
    let room = 2.0 * across.min(screen.x - across) * 0.96;
    let width = (fit.length(share) * size.max(1.0)).max(screen.x * 0.3);
    let width = width.min(room) / widest;
    let width = width.max(least);
    let reach = row * lean.cos * growth + screen.y * TOP_MARGIN / 2.0;
    let lowest = screen.y * (1.0 - BOTTOM_MARGIN) - reach;
    let down = middle.y.min(lowest).max(reach);

    let paper = Paper::new(width, font, style.neighbours, (rows, tallest), edge);
    // Upright letters are sharpest on whole pixels.
    let half = DVec2::new(f64::from(paper.width), f64::from(paper.height)) / 2.0;
    let middle = (DVec2::new(across, down) - half).round() + half;
    let light = match style.ink {
        Ink::Automatic => !(look.background && look.scene == SceneKind::Day),
        Ink::Light => true,
        Ink::Dark => false,
    };
    let strength = if edge { 0.6 } else { 0.0 };
    let (ink, edge_colour) = if light {
        ([1.0, 0.95, 0.88, strength], [0.05, 0.02, 0.01])
    } else {
        ([0.13, 0.07, 0.03, strength], [1.0, 0.96, 0.90])
    };
    Page {
        middle,
        lean,
        paper,
        ink,
        edge: edge_colour,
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

    #[test]
    fn the_leaning_paper_is_found_again() {
        for degrees in [-60.0, -20.0, 0.0, 20.0, 60.0] {
            let lean = Lean::new(degrees, 500.0, DVec2::new(1920.0, 1200.0));
            for down in [-500.0, -100.0, 0.0, 300.0, 500.0] {
                let screen = lean.on_screen(DVec2::new(0.0, down)).y;
                assert!(
                    (lean.on_paper(screen) - down).abs() < 1e-6,
                    "{degrees} {down}"
                );
            }
        }
    }

    #[test]
    fn lyrics_of_any_size_and_tilt_stay_usable() {
        for (scene, framing) in [
            (SceneKind::Evening, Framing::Wide),
            (SceneKind::Day, Framing::Mid),
            (SceneKind::Day, Framing::Close),
            (SceneKind::Turntable, Framing::Wide),
        ] {
            let look = Look {
                scene,
                framing,
                ..Look::default()
            };
            for screen in [
                (7680, 4320),
                (5120, 1440),
                (1200, 1920),
                (800, 600),
                (64, 64),
            ] {
                let fit = Fit::cover((2560, 1440), screen);
                for (i, size) in [0.2, 1.0, 2.0].into_iter().enumerate() {
                    for tilt in [-60.0, 0.0, 40.0, 60.0] {
                        for shift in [(-0.5, -0.5), (0.0, 0.0), (0.5, 0.5)] {
                            let style = LyricsStyle {
                                size,
                                tilt,
                                shift,
                                neighbours: i == 2,
                                ..LyricsStyle::default()
                            };
                            let page = place_lyrics(&fit, &look, &style, screen);
                            let name =
                                format!("{scene:?} {framing:?} {screen:?} {style:?}: {page:?}");
                            // What every graphics card for DirectX 12 can take.
                            assert!(page.paper.width.max(page.paper.height) <= 8192, "{name}");
                            let half = f64::from(page.paper.height) / 2.0;
                            let (top, bottom) = (page.lean.growth(-half), page.lean.growth(half));
                            assert!(top > 0.0 && bottom > 0.0 && top.max(bottom) < 4.0, "{name}");
                            let (width, height) = (f64::from(screen.0), f64::from(screen.1));
                            assert!((0.0..=width).contains(&page.middle.x), "{name}");
                            assert!(
                                page.middle.y.is_finite() && page.middle.y < height * 1.5,
                                "{name}"
                            );
                        }
                    }
                }
            }
        }
    }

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
