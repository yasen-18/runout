//! Turns an ordered stack of windows into the places where snow may fall and settle.

use crate::geometry::{Rect, Span, subtract_rect, subtract_span};

/// One window that hides what is behind it, in virtual-screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: isize,
    pub rect: Rect,
    /// False for menus, tooltips and other frameless popups: they hide snow but never collect it.
    pub holds_snow: bool,
    /// Pixels trimmed from both ends of the top edge, for rounded corners.
    pub corner: i32,
}

/// The top edge of one window, in monitor pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ledge {
    pub id: isize,
    /// The whole window, unclipped, so that a move can be told from a resize.
    pub window: Rect,
    /// Parts of the edge with visible desktop directly above. Sorted and disjoint.
    pub exposed: Vec<Span>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    pub ledges: Vec<Ledge>,
    /// Visible desktop as disjoint rectangles.
    pub desktop: Vec<Rect>,
    /// Every window clipped to the monitor. Nothing may be drawn inside these.
    pub occluders: Vec<Rect>,
}

impl Layout {
    pub fn desktop_is_covered(&self) -> bool {
        self.desktop.is_empty()
    }
}

/// `windows` is ordered front to back; `monitor` is in the same coordinates.
pub fn compute_layout(monitor: Rect, windows: &[WindowInfo]) -> Layout {
    let screen = Rect::new(0, 0, monitor.width(), monitor.height());
    let local: Vec<Rect> = windows
        .iter()
        .map(|w| w.rect.translated(-monitor.left, -monitor.top))
        .collect();

    let mut desktop = vec![screen];
    let mut occluders = Vec::with_capacity(local.len());
    for rect in &local {
        let visible = rect.intersect(&screen);
        if !visible.is_empty() {
            subtract_rect(&mut desktop, &visible);
            occluders.push(visible);
        }
    }

    let mut ledges = Vec::new();
    for (index, info) in windows.iter().enumerate() {
        let rect = local[index];
        if !info.holds_snow || rect.is_empty() {
            continue;
        }
        let exposed = exposed_spans(&screen, &local, index, info.corner);
        // A fully hidden edge is still listed, so its snow is kept until it shows again.
        ledges.push(Ledge {
            id: info.id,
            window: rect,
            exposed,
        });
    }

    Layout {
        width: screen.right,
        height: screen.bottom,
        ledges,
        desktop,
        occluders,
    }
}

fn exposed_spans(screen: &Rect, windows: &[Rect], index: usize, corner: i32) -> Vec<Span> {
    let rect = windows[index];
    let edge = rect.top;
    let above = edge - 1;
    if !screen.covers_row(edge) || !screen.covers_row(above) {
        return Vec::new();
    }
    let start = (rect.left + corner).max(screen.left);
    let end = (rect.right - corner).min(screen.right);
    if start >= end {
        return Vec::new();
    }

    let mut spans = vec![Span { start, end }];
    for (other_index, other) in windows.iter().enumerate() {
        if other_index == index || other.is_empty() {
            continue;
        }
        // Snow stands in the row above the edge, so any window there hides it, even one further back:
        // drawing it would put snow over that window's contents.
        let hides_snow = other.covers_row(above);
        let hides_edge = other_index < index && other.covers_row(edge);
        if hides_snow || hides_edge {
            subtract_span(
                &mut spans,
                Span {
                    start: other.left,
                    end: other.right,
                },
            );
        }
    }
    spans
}

/// Where moving windows are about to be, two frames ahead.
///
/// The compositor can show a dragged window at its new place a frame before the overlay hears about it. Keeping
/// the space ahead of it clear stops snow from flashing over its contents.
pub fn predicted_occluders(previous: &Layout, current: &Layout) -> Vec<Rect> {
    const FRAMES_AHEAD: i32 = 2;
    let screen = Rect::new(0, 0, current.width, current.height);
    current
        .ledges
        .iter()
        .filter_map(|ledge| {
            let old = previous.ledges.iter().find(|old| old.id == ledge.id)?;
            let dx = ledge.window.left - old.window.left;
            let dy = ledge.window.top - old.window.top;
            let same_size = ledge.window.width() == old.window.width()
                && ledge.window.height() == old.window.height();
            if (dx, dy) == (0, 0) || !same_size {
                return None;
            }
            let ahead = ledge
                .window
                .translated(dx * FRAMES_AHEAD, dy * FRAMES_AHEAD)
                .intersect(&screen);
            (!ahead.is_empty()).then_some(ahead)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    const MONITOR: Rect = Rect::new(0, 0, 100, 80);

    fn window(id: isize, rect: Rect) -> WindowInfo {
        WindowInfo {
            id,
            rect,
            holds_snow: true,
            corner: 0,
        }
    }

    #[test]
    fn a_lone_window_exposes_its_whole_top() {
        let layout = compute_layout(MONITOR, &[window(1, Rect::new(10, 20, 60, 50))]);
        assert_eq!(layout.ledges[0].exposed, [Span { start: 10, end: 60 }]);
        assert!(!layout.desktop_is_covered());
    }

    #[test]
    fn a_window_in_front_hides_the_edge_behind_it() {
        let front = window(1, Rect::new(30, 10, 50, 40));
        let back = window(2, Rect::new(10, 20, 90, 60));
        let layout = compute_layout(MONITOR, &[front, back]);
        assert_eq!(
            layout.ledges[1].exposed,
            [Span { start: 10, end: 30 }, Span { start: 50, end: 90 }]
        );
    }

    #[test]
    fn an_edge_over_a_window_further_back_is_not_exposed() {
        let front = window(1, Rect::new(30, 30, 95, 50));
        let back = window(2, Rect::new(10, 20, 80, 60));
        let layout = compute_layout(MONITOR, &[front, back]);
        assert_eq!(layout.ledges[0].exposed, [Span { start: 80, end: 95 }]);
    }

    #[test]
    fn a_maximised_window_leaves_no_edge_and_no_desktop() {
        let layout = compute_layout(
            MONITOR,
            &[
                window(1, Rect::new(0, 70, 100, 80)),
                window(2, Rect::new(0, 0, 100, 70)),
            ],
        );
        assert!(layout.desktop_is_covered());
        assert!(layout.ledges.iter().all(|ledge| ledge.exposed.is_empty()));
    }

    #[test]
    fn popups_hide_snow_but_hold_none_and_corners_are_trimmed() {
        let mut popup = window(1, Rect::new(20, 10, 30, 40));
        popup.holds_snow = false;
        let mut rounded = window(2, Rect::new(10, 20, 60, 50));
        rounded.corner = 4;
        let layout = compute_layout(MONITOR, &[popup, rounded]);
        assert_eq!(layout.ledges.len(), 1);
        assert_eq!(
            layout.ledges[0].exposed,
            [Span { start: 14, end: 20 }, Span { start: 30, end: 56 }]
        );
        assert_eq!(layout.occluders.len(), 2);
    }

    #[test]
    fn coordinates_follow_a_monitor_left_of_the_primary() {
        let monitor = Rect::new(-100, 40, 0, 120);
        let layout = compute_layout(monitor, &[window(1, Rect::new(-90, 60, 20, 100))]);
        assert_eq!(layout.ledges[0].window, Rect::new(10, 20, 120, 60));
        assert_eq!(
            layout.ledges[0].exposed,
            [Span {
                start: 10,
                end: 100
            }]
        );
        assert_eq!(layout.occluders, [Rect::new(10, 20, 100, 60)]);
    }

    #[test]
    fn random_stacks_match_a_pixel_by_pixel_check() {
        let mut rng = Rng::new(7);
        for _ in 0..300 {
            let windows: Vec<WindowInfo> = (0..rng.int(0, 9))
                .map(|id| {
                    let left = rng.int(-20, 95);
                    let top = rng.int(-20, 75);
                    window(
                        id as isize,
                        Rect::new(left, top, left + rng.int(1, 70), top + rng.int(1, 60)),
                    )
                })
                .collect();
            let layout = compute_layout(MONITOR, &windows);
            let front_at = |x, y| windows.iter().find(|w| w.rect.contains(x, y));

            for y in 0..MONITOR.bottom {
                for x in 0..MONITOR.right {
                    let hits = layout.desktop.iter().filter(|r| r.contains(x, y)).count();
                    assert_eq!(hits, usize::from(front_at(x, y).is_none()));
                }
            }
            for ledge in &layout.ledges {
                let top = ledge.window.top;
                for x in 0..MONITOR.right {
                    let expected = top > 0
                        && top < MONITOR.bottom
                        && front_at(x, top).is_some_and(|w| w.id == ledge.id)
                        && front_at(x, top - 1).is_none();
                    let actual = ledge.exposed.iter().any(|span| span.contains(x));
                    assert_eq!(actual, expected, "ledge {} at {x}", ledge.id);
                }
            }
        }
    }

    #[test]
    fn a_moving_window_keeps_the_space_ahead_clear() {
        let before = compute_layout(MONITOR, &[window(1, Rect::new(10, 20, 30, 40))]);
        let moved = compute_layout(MONITOR, &[window(1, Rect::new(15, 21, 35, 41))]);
        let resized = compute_layout(MONITOR, &[window(1, Rect::new(10, 20, 50, 40))]);
        assert_eq!(
            predicted_occluders(&before, &moved),
            [Rect::new(25, 23, 45, 43)]
        );
        assert!(predicted_occluders(&before, &resized).is_empty());
        assert!(predicted_occluders(&before, &before).is_empty());
    }
}
