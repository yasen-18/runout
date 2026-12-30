//! Is a monitor's desktop completely hidden by windows? Pure; `watch` supplies the facts.

use crate::geometry::{Rect, subtract_all};

/// What matters about one top-level window.
#[derive(Clone, Copy, Debug)]
pub struct WindowFacts {
    pub visible: bool,
    pub minimised: bool,
    /// Hidden by the compositor: another virtual desktop, or a suspended store app.
    pub cloaked: bool,
    /// WS_EX_TRANSPARENT, as used by click-through overlays.
    pub click_through: bool,
    /// Whole-window opacity below 100%, a colour key, per-pixel alpha, or a cut-out shape.
    pub see_through: bool,
    pub ours: bool,
    /// The desktop itself (`Progman`, `WorkerW`).
    pub desktop: bool,
    pub frame: Rect,
}

impl WindowFacts {
    pub fn hides_desktop(&self) -> bool {
        self.visible
            && !self.minimised
            && !self.cloaked
            && !self.click_through
            && !self.see_through
            && !self.ours
            && !self.desktop
            && !self.frame.is_empty()
    }
}

/// True when no pixel of `monitor` is left uncovered. A single exposed pixel counts as visible.
pub fn is_covered(monitor: Rect, windows: &[WindowFacts]) -> bool {
    let blockers: Vec<Rect> = windows
        .iter()
        .filter(|window| window.hides_desktop())
        .map(|window| window.frame)
        .collect();
    subtract_all(monitor, &blockers).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0, 0, 1920, 1200);

    fn window(frame: Rect) -> WindowFacts {
        WindowFacts {
            visible: true,
            minimised: false,
            cloaked: false,
            click_through: false,
            see_through: false,
            ours: false,
            desktop: false,
            frame,
        }
    }

    #[test]
    fn two_half_screen_windows_cover_it() {
        let halves = [
            window(Rect::new(0, 0, 960, 1200)),
            window(Rect::new(960, 0, 1920, 1200)),
        ];
        assert!(is_covered(SCREEN, &halves));
        assert!(!is_covered(SCREEN, &halves[..1]));
    }

    #[test]
    fn a_one_pixel_gap_is_not_covered() {
        let gap = [
            window(Rect::new(0, 0, 960, 1200)),
            window(Rect::new(961, 0, 1920, 1200)),
        ];
        assert!(!is_covered(SCREEN, &gap));
    }

    #[test]
    fn maximised_window_plus_taskbar_covers_it() {
        let windows = [
            window(Rect::new(0, 0, 1920, 1152)),
            window(Rect::new(0, 1152, 1920, 1200)),
        ];
        assert!(is_covered(SCREEN, &windows));
    }

    #[test]
    fn monitors_are_judged_separately() {
        let left = Rect::new(-1920, 0, 0, 1080);
        let windows = [window(Rect::new(-1930, -10, 5, 1090))];
        assert!(is_covered(left, &windows));
        assert!(!is_covered(SCREEN, &windows));
    }

    #[test]
    fn windows_you_can_see_past_do_not_count() {
        let full = window(SCREEN);
        let ignored = [
            WindowFacts {
                visible: false,
                ..full
            },
            WindowFacts {
                minimised: true,
                ..full
            },
            WindowFacts {
                cloaked: true,
                ..full
            },
            WindowFacts {
                click_through: true,
                ..full
            },
            WindowFacts {
                see_through: true,
                ..full
            },
            WindowFacts { ours: true, ..full },
            WindowFacts {
                desktop: true,
                ..full
            },
        ];
        assert!(!is_covered(SCREEN, &ignored));
        assert!(is_covered(SCREEN, &[full]));
    }
}
