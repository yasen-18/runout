//! What the sliders stand for. A slider itself only knows whole numbers.

use std::ops::RangeInclusive;

use super::layout::Action;
use crate::settings::{DELAYS, LYRICS_SIZES, SHIFTS, SIZES, Settings, TILTS, TRANSPARENCIES};

pub struct Scale {
    range: RangeInclusive<f32>,
    /// Steps of the slider in one unit of the setting.
    parts: f32,
    /// How far the arrow keys go, in steps of the slider. The page keys go twice as far.
    pub step: i32,
}

impl Scale {
    /// `None` for what is not a slider.
    pub fn of(action: Action) -> Option<Self> {
        let (range, parts, step) = match action {
            Action::Size => (SIZES, 100.0, 5),
            Action::LyricsSize => (LYRICS_SIZES, 100.0, 5),
            Action::LyricsTransparency => (TRANSPARENCIES, 100.0, 5),
            Action::LyricsAcross | Action::LyricsDown => (SHIFTS, 100.0, 2),
            Action::LyricsTilt => (TILTS, 1.0, 5),
            Action::LyricsDelay => (DELAYS, 10.0, 1),
            _ => return None,
        };
        Some(Self { range, parts, step })
    }

    /// The last step. The first is 0, as sliders are made for positive numbers.
    pub fn steps(&self) -> i32 {
        self.step_for(*self.range.end())
    }

    pub fn step_for(&self, value: f32) -> i32 {
        ((value - self.range.start()) * self.parts).round() as i32
    }

    fn value_at(&self, step: i32) -> f32 {
        let start = (self.range.start() * self.parts).round();
        (start + step as f32) / self.parts
    }
}

pub fn value(settings: &Settings, action: Action) -> f32 {
    let lyrics = &settings.lyrics;
    match action {
        Action::LyricsSize => lyrics.size,
        Action::LyricsTransparency => lyrics.transparency,
        Action::LyricsAcross => lyrics.across,
        Action::LyricsDown => lyrics.down,
        Action::LyricsTilt => lyrics.tilt,
        Action::LyricsDelay => lyrics.delay,
        _ => settings.size,
    }
}

pub fn set(settings: &mut Settings, action: Action, step: i32) {
    let Some(scale) = Scale::of(action) else {
        return;
    };
    let lyrics = &mut settings.lyrics;
    let setting = match action {
        Action::LyricsSize => &mut lyrics.size,
        Action::LyricsTransparency => &mut lyrics.transparency,
        Action::LyricsAcross => &mut lyrics.across,
        Action::LyricsDown => &mut lyrics.down,
        Action::LyricsTilt => &mut lyrics.tilt,
        Action::LyricsDelay => &mut lyrics.delay,
        _ => &mut settings.size,
    };
    *setting = scale.value_at(step.clamp(0, scale.steps()));
}

/// The text beside the slider.
pub fn text(settings: &Settings, action: Action) -> String {
    let value = value(settings, action);
    let percent = (value * 100.0).round();
    let moved = |less, more| match percent {
        0.0 => "Usual".into(),
        _ if percent < 0.0 => format!("{}% {less}", -percent),
        _ => format!("{percent}% {more}"),
    };
    match action {
        Action::LyricsAcross => moved("left", "right"),
        Action::LyricsDown => moved("up", "down"),
        Action::LyricsTilt => match value.round() {
            0.0 => "Upright".into(),
            degrees if degrees < 0.0 => format!("{}° forward", -degrees),
            degrees => format!("{degrees}° back"),
        },
        Action::LyricsDelay => match (value * 10.0).round() {
            0.0 => "On time".into(),
            tenths if tenths < 0.0 => format!("{:.1} s earlier", -tenths / 10.0),
            tenths => format!("{:.1} s later", tenths / 10.0),
        },
        _ => format!("{percent}%"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Action; 7] = [
        Action::Size,
        Action::LyricsSize,
        Action::LyricsTransparency,
        Action::LyricsAcross,
        Action::LyricsDown,
        Action::LyricsTilt,
        Action::LyricsDelay,
    ];

    #[test]
    fn every_step_survives_the_way_there_and_back() {
        for action in ALL {
            let scale = Scale::of(action).expect("a slider");
            let mut settings = Settings::default();
            for step in 0..=scale.steps() {
                set(&mut settings, action, step);
                let value = value(&settings, action);
                assert!(scale.range.contains(&value), "{action:?}: {value}");
                assert_eq!(scale.step_for(value), step, "{action:?}");
                // The file must not change it either.
                let text = settings.to_json().expect("text");
                assert_eq!(Settings::from_json(&text), settings, "{action:?}: {value}");
            }
            set(&mut settings, action, scale.steps() + 50);
            assert_eq!(value(&settings, action), *scale.range.end());
        }
    }

    #[test]
    fn the_text_says_what_it_means() {
        let mut settings = Settings::default();
        let mut say = |action, value: f32| {
            let step = Scale::of(action).expect("a slider").step_for(value);
            set(&mut settings, action, step);
            text(&settings, action)
        };
        assert_eq!(say(Action::Size, 0.85), "85%");
        assert_eq!(say(Action::LyricsTransparency, 0.0), "0%");
        assert_eq!(say(Action::LyricsAcross, 0.0), "Usual");
        assert_eq!(say(Action::LyricsAcross, -0.3), "30% left");
        assert_eq!(say(Action::LyricsDown, 0.07), "7% down");
        assert_eq!(say(Action::LyricsTilt, 0.0), "Upright");
        assert_eq!(say(Action::LyricsTilt, 40.0), "40° back");
        assert_eq!(say(Action::LyricsTilt, -15.0), "15° forward");
        assert_eq!(say(Action::LyricsDelay, 0.0), "On time");
        assert_eq!(say(Action::LyricsDelay, -0.5), "0.5 s earlier");
        assert_eq!(say(Action::LyricsDelay, 3.0), "3.0 s later");
    }
}
