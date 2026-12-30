//! Rectangle maths in physical pixels. No Win32 calls.

/// Half-open rectangle: `right` and `bottom` are one past the last pixel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let overlap = Rect::new(
            self.left.max(other.left),
            self.top.max(other.top),
            self.right.min(other.right),
            self.bottom.min(other.bottom),
        );
        (!overlap.is_empty()).then_some(overlap)
    }

    pub fn contains(&self, other: &Rect) -> bool {
        self.intersect(other) == Some(*other)
    }

    /// The same rectangle measured from `origin`, given in the same coordinates as `self`.
    ///
    /// A child window is placed relative to its parent's client area, and the desktop parent
    /// starts at the top-left of the whole virtual screen, which is negative as soon as a
    /// monitor sits left of or above the primary one.
    pub fn relative_to(&self, origin: (i32, i32)) -> Rect {
        Rect::new(
            self.left - origin.0,
            self.top - origin.1,
            self.right - origin.0,
            self.bottom - origin.1,
        )
    }

    /// Appends the parts of `self` outside `hole` (at most four, never overlapping).
    fn subtract_into(&self, hole: &Rect, out: &mut Vec<Rect>) {
        let Some(cut) = self.intersect(hole) else {
            out.push(*self);
            return;
        };
        let pieces = [
            Rect::new(self.left, self.top, self.right, cut.top),
            Rect::new(self.left, cut.bottom, self.right, self.bottom),
            Rect::new(self.left, cut.top, cut.left, cut.bottom),
            Rect::new(cut.right, cut.top, self.right, cut.bottom),
        ];
        out.extend(pieces.into_iter().filter(|piece| !piece.is_empty()));
    }
}

/// What is left of `area` after removing every rectangle in `holes`.
pub fn subtract_all(area: Rect, holes: &[Rect]) -> Vec<Rect> {
    let mut left_over = Vec::new();
    if !area.is_empty() {
        left_over.push(area);
    }
    let mut next = Vec::new();
    for hole in holes {
        if left_over.is_empty() {
            break;
        }
        next.clear();
        for piece in &left_over {
            piece.subtract_into(hole, &mut next);
        }
        std::mem::swap(&mut left_over, &mut next);
    }
    left_over
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0, 0, 1920, 1200);

    fn area(pieces: &[Rect]) -> i64 {
        pieces
            .iter()
            .map(|r| i64::from(r.width()) * i64::from(r.height()))
            .sum()
    }

    #[test]
    fn hole_in_the_middle_leaves_four_pieces() {
        let left = subtract_all(SCREEN, &[Rect::new(100, 100, 300, 200)]);
        assert_eq!(left.len(), 4);
        assert_eq!(area(&left), 1920 * 1200 - 200 * 100);
    }

    #[test]
    fn overlapping_holes_are_not_counted_twice() {
        let holes = [Rect::new(0, 0, 100, 100), Rect::new(50, 50, 150, 150)];
        assert_eq!(
            area(&subtract_all(SCREEN, &holes)),
            1920 * 1200 - (10_000 + 10_000 - 2_500)
        );
    }

    #[test]
    fn touching_rectangles_do_not_intersect() {
        let a = Rect::new(0, 0, 10, 10);
        assert_eq!(a.intersect(&Rect::new(10, 0, 20, 10)), None);
    }

    #[test]
    fn empty_area_has_nothing_left() {
        assert!(subtract_all(Rect::default(), &[]).is_empty());
    }

    #[test]
    fn child_position_with_a_monitor_left_of_and_above_the_primary() {
        // Virtual screen starts at (-2560, -300); that is where the desktop parent starts too.
        let origin = (-2560, -300);
        let left_monitor = Rect::new(-2560, -300, 0, 1140);
        assert_eq!(
            left_monitor.relative_to(origin),
            Rect::new(0, 0, 2560, 1440)
        );
        assert_eq!(
            SCREEN.relative_to(origin),
            Rect::new(2560, 300, 4480, 1500)
        );
    }

    #[test]
    fn child_position_on_a_single_monitor_is_unchanged() {
        assert_eq!(SCREEN.relative_to((0, 0)), SCREEN);
    }
}
