//! What is in the settings window and where. Lengths are in units of 1/96 inch.

use runout_scene::{Framing, Ink, SceneKind};

use crate::settings::{Player, Scene};

pub const WIDTH: f32 = 640.0;
pub const HEIGHT: f32 = 1136.0;
const EDGE: f32 = 24.0;
const INNER: f32 = WIDTH - 2.0 * EDGE;

const ROWS_TOP: f32 = 320.0;
const ROW: f32 = 40.0;
/// For the explanation under the row that it belongs to.
const HINT: f32 = 44.0;
const LYRICS_TOP: f32 = ROWS_TOP + 7.0 * ROW + HINT + 16.0;
const LAST_TOP: f32 = LYRICS_TOP + 9.0 * ROW + 16.0;
/// Buttons are a little lower than their row, so that they do not touch.
const BUTTON: f32 = 32.0;
const GAP: f32 = 8.0;
const CARD_GAP: f32 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// Smaller by `by` on every side.
    pub fn inset(&self, by: f32) -> Self {
        Self::new(
            self.x + by,
            self.y + by,
            self.w - 2.0 * by,
            self.h - 2.0 * by,
        )
    }
}

pub const COVER: Area = Area::new(EDGE, 20.0, 104.0, 104.0);
const BESIDE_COVER: f32 = 148.0;
pub const TITLE: Area = Area::new(BESIDE_COVER, 18.0, WIDTH - EDGE - BESIDE_COVER, 26.0);
pub const ARTIST: Area = Area::new(BESIDE_COVER, 43.0, TITLE.w, 21.0);
pub const SOURCE: Area = Area::new(BESIDE_COVER, 65.0, TITLE.w, 18.0);
/// Between the parts of the window.
pub const LINES: [f32; 4] = [142.0, 312.0, LYRICS_TOP - 8.0, LAST_TOP - 8.0];
pub const NETWORK: Area = Area::new(EDGE, LAST_TOP + ROW + 6.0, INNER, 52.0);

pub const CONTROLS_HINT: Area = {
    let row = Row::Controls.area();
    Area::new(EDGE, row.y + ROW - 4.0, INNER, HINT)
};

/// How much of a scene's card is picture; its name is below.
pub const CARD_PICTURE: f32 = 116.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    View,
    HideBackground,
    Size,
    ShowText,
    HideCover,
    Photo,
    Controls,
    Lyrics,
    LyricsSize,
    LyricsTransparency,
    LyricsAcross,
    LyricsDown,
    LyricsTilt,
    LyricsColour,
    LyricsNeighbours,
    LyricsDelay,
    Startup,
}

impl Row {
    pub const fn area(self) -> Area {
        let gaps = match self {
            Row::Startup => HINT + 2.0 * 16.0,
            _ if self as u32 >= Row::Lyrics as u32 => HINT + 16.0,
            _ => 0.0,
        };
        let top = ROWS_TOP + self as u32 as f32 * ROW + gaps;
        Area::new(EDGE, top, INNER, ROW)
    }

    /// Where the slider goes in a row that has one.
    const fn slider(self) -> Area {
        let row = self.area();
        let value = self.value();
        Area::new(300.0, row.y + (ROW - BUTTON) / 2.0, value.x - 300.0, BUTTON)
    }

    /// For the text at the right end of a row with a slider.
    pub const fn value(self) -> Area {
        let row = self.area();
        Area::new(WIDTH - EDGE - 88.0, row.y, 88.0, row.h)
    }
}

/// The rows with a slider and what they are called.
pub const SLIDERS: [(Row, Action, &str, &str); 7] = [
    (Row::Size, Action::Size, "Size", "Size"),
    (
        Row::LyricsSize,
        Action::LyricsSize,
        "Text size",
        "Lyrics: text size",
    ),
    (
        Row::LyricsTransparency,
        Action::LyricsTransparency,
        "Transparency",
        "Lyrics: transparency",
    ),
    (
        Row::LyricsAcross,
        Action::LyricsAcross,
        "Left or right",
        "Lyrics: further left or right",
    ),
    (
        Row::LyricsDown,
        Action::LyricsDown,
        "Up or down",
        "Lyrics: further up or down",
    ),
    (
        Row::LyricsTilt,
        Action::LyricsTilt,
        "Tilt",
        "Lyrics: lean back or forward",
    ),
    (
        Row::LyricsDelay,
        Action::LyricsDelay,
        "Timing",
        "Lyrics: earlier or later",
    ),
];

/// Where remarks beside a row's title start.
pub const NOTES: f32 = 220.0;

/// The name of the photo, between the row's title and its buttons.
pub const PHOTO_NAME: Area = {
    let row = Row::Photo.area();
    Area::new(NOTES, row.y, 196.0, row.h)
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Player(Player),
    Scene(Scene),
    Framing(Framing),
    HideBackground,
    Size,
    ShowText,
    HideCover,
    ChoosePhoto,
    ClearPhoto,
    Controls,
    Lyrics,
    LyricsSize,
    LyricsTransparency,
    LyricsAcross,
    LyricsDown,
    LyricsTilt,
    LyricsColour(Ink),
    LyricsNeighbours,
    LyricsDelay,
    Startup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// One of several, of which exactly one is on.
    Radio,
    /// The same, with a picture.
    Card,
    /// A whole row with a switch at its end.
    Switch,
    Slider,
    Button,
}

#[derive(Clone, Copy, Debug)]
pub struct Control {
    pub action: Action,
    pub kind: Kind,
    /// What is drawn.
    pub label: &'static str,
    /// What a screen reader says.
    pub name: &'static str,
    pub area: Area,
    /// The arrow keys move within a group, the tab key between groups.
    pub starts_group: bool,
}

/// In the order of the tab key.
pub fn controls() -> Vec<Control> {
    let mut controls = Vec::new();

    let players = [
        (Player::Automatic, "Automatic", "Player: automatic"),
        (Player::Spotify, "Spotify", "Player: Spotify"),
        (Player::Spotifast, "Spotifast", "Player: Spotifast"),
        (
            Player::WindowsMedia,
            "Windows media",
            "Player: any app that reports to Windows",
        ),
    ];
    let player_width = (TITLE.w - 3.0 * GAP) / 4.0;
    for (i, (player, label, name)) in players.into_iter().enumerate() {
        controls.push(Control {
            action: Action::Player(player),
            kind: Kind::Radio,
            label,
            name,
            area: Area::new(
                BESIDE_COVER + i as f32 * (player_width + GAP),
                COVER.bottom() - BUTTON,
                player_width,
                BUTTON,
            ),
            starts_group: i == 0,
        });
    }

    let scenes = [
        (
            Scene::ByTime,
            "By time of day",
            "Scene: daylight by day and evening after sunset",
        ),
        (Scene::Always(SceneKind::Day), "Daylight", "Scene: daylight"),
        (
            Scene::Always(SceneKind::Evening),
            "Evening",
            "Scene: evening",
        ),
        (
            Scene::Always(SceneKind::Turntable),
            "Turntable",
            "Scene: turntable",
        ),
    ];
    let card_width = (INNER - 3.0 * CARD_GAP) / 4.0;
    for (i, (scene, label, name)) in scenes.into_iter().enumerate() {
        controls.push(Control {
            action: Action::Scene(scene),
            kind: Kind::Card,
            label,
            name,
            area: Area::new(
                EDGE + i as f32 * (card_width + CARD_GAP),
                LINES[0] + 12.0,
                card_width,
                CARD_PICTURE + 30.0,
            ),
            starts_group: i == 0,
        });
    }

    let framings = [
        (Framing::Wide, "Wide", "View: wide"),
        (Framing::Mid, "Middle", "View: middle"),
        (Framing::Close, "Close", "View: close"),
    ];
    for (i, (framing, label, name)) in framings.into_iter().enumerate() {
        controls.push(Control {
            action: Action::Framing(framing),
            kind: Kind::Radio,
            label,
            name,
            area: from_the_right(Row::View, 2 - i, 92.0),
            starts_group: i == 0,
        });
    }

    let switch = |action, row: Row, label| Control {
        action,
        kind: Kind::Switch,
        label,
        name: label,
        area: row.area(),
        starts_group: true,
    };
    controls.push(switch(
        Action::HideBackground,
        Row::HideBackground,
        "Hide the background",
    ));
    let slider = |(row, action, _, name): (Row, Action, _, _)| Control {
        action,
        kind: Kind::Slider,
        label: "",
        name,
        area: row.slider(),
        starts_group: true,
    };
    let [size, lyrics_size, transparency, across, down, tilt, delay] = SLIDERS.map(slider);
    controls.push(size);
    controls.push(switch(
        Action::ShowText,
        Row::ShowText,
        "Show title and artist",
    ));
    controls.push(switch(
        Action::HideCover,
        Row::HideCover,
        "Hide the cover while paused",
    ));
    for (i, action, label, name) in [
        (
            1,
            Action::ChoosePhoto,
            "Choose…",
            "Choose a photo for the frame",
        ),
        (
            0,
            Action::ClearPhoto,
            "Remove",
            "Remove the photo from the frame",
        ),
    ] {
        controls.push(Control {
            action,
            kind: Kind::Button,
            label,
            name,
            area: from_the_right(Row::Photo, i, 92.0),
            starts_group: true,
        });
    }
    controls.push(switch(
        Action::Controls,
        Row::Controls,
        "Click and turn things on the desktop",
    ));
    controls.push(switch(Action::Lyrics, Row::Lyrics, "Show lyrics"));
    controls.extend([lyrics_size, transparency, across, down, tilt]);
    let inks = [
        (Ink::Automatic, "Automatic", "Lyrics: automatic colour"),
        (Ink::Light, "Light", "Lyrics: light"),
        (Ink::Dark, "Dark", "Lyrics: dark"),
    ];
    for (i, (ink, label, name)) in inks.into_iter().enumerate() {
        controls.push(Control {
            action: Action::LyricsColour(ink),
            kind: Kind::Radio,
            label,
            name,
            area: from_the_right(Row::LyricsColour, 2 - i, 92.0),
            starts_group: i == 0,
        });
    }
    controls.push(switch(
        Action::LyricsNeighbours,
        Row::LyricsNeighbours,
        "Also show the lines around it",
    ));
    controls.push(delay);
    controls.push(switch(Action::Startup, Row::Startup, "Start with Windows"));
    controls
}

/// The place of a button that has `after` others of the same width to its right.
fn from_the_right(row: Row, after: usize, width: f32) -> Area {
    let row = row.area();
    Area::new(
        row.right() - width - after as f32 * (width + GAP),
        row.y + (ROW - BUTTON) / 2.0,
        width,
        BUTTON,
    )
}

/// How far the window may scroll, given the height it has.
pub fn most_scroll(visible: f32) -> f32 {
    (HEIGHT - visible).max(0.0)
}

/// The new scroll position that brings `area` into view, moving no more than needed.
pub fn reveal(area: &Area, scroll: f32, visible: f32) -> f32 {
    let margin = GAP;
    let lowest = area.bottom() + margin - visible;
    let highest = area.y - margin;
    scroll
        .max(lowest)
        .min(highest)
        .clamp(0.0, most_scroll(visible))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlap(a: &Area, b: &Area) -> bool {
        a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
    }

    #[test]
    fn nothing_overlaps_or_leaves_the_window() {
        let controls = controls();
        let mut areas: Vec<Area> = controls.iter().map(|control| control.area).collect();
        areas.extend([COVER, TITLE, SOURCE, PHOTO_NAME, NETWORK]);
        // Its first lines may reach into the free lower edge of the row above.
        areas.push(Area {
            y: CONTROLS_HINT.y + 4.0,
            h: CONTROLS_HINT.h - 4.0,
            ..CONTROLS_HINT
        });
        areas.extend(SLIDERS.map(|(row, ..)| row.value()));
        areas.extend(LINES.map(|y| Area::new(EDGE, y, INNER, 1.0)));
        for (i, a) in areas.iter().enumerate() {
            assert!(a.x >= EDGE && a.right() <= WIDTH - EDGE + 0.01, "{a:?}");
            assert!(a.y >= 0.0 && a.bottom() <= HEIGHT, "{a:?}");
            for b in &areas[i + 1..] {
                assert!(!overlap(a, b), "{a:?} and {b:?}");
            }
        }
    }

    #[test]
    fn scrolling_shows_every_control_whole() {
        for visible in [HEIGHT, 500.0, 300.0] {
            for control in controls() {
                for from in [0.0, most_scroll(visible)] {
                    let scroll = reveal(&control.area, from, visible);
                    assert!((0.0..=most_scroll(visible)).contains(&scroll));
                    assert!(control.area.y >= scroll, "{control:?}");
                    assert!(control.area.bottom() <= scroll + visible, "{control:?}");
                }
            }
        }
        // What can be seen already does not move.
        assert_eq!(
            reveal(&Area::new(0.0, 100.0, 10.0, 10.0), 40.0, 300.0),
            40.0
        );
    }
}
