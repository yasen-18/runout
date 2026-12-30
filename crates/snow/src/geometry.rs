//! Pixel rectangles and one-dimensional spans, both half-open.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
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

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && self.covers_row(y)
    }

    pub fn covers_row(&self, y: i32) -> bool {
        y >= self.top && y < self.bottom
    }

    pub fn encloses(&self, other: &Rect) -> bool {
        self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }

    pub fn intersect(&self, other: &Rect) -> Rect {
        Rect {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    pub fn translated(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(
            self.left + dx,
            self.top + dy,
            self.right + dx,
            self.bottom + dy,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: i32,
    pub end: i32,
}

impl Span {
    pub fn contains(&self, x: i32) -> bool {
        x >= self.start && x < self.end
    }
}

/// Removes `cut` from sorted, disjoint `spans`.
pub fn subtract_span(spans: &mut Vec<Span>, cut: Span) {
    if cut.start >= cut.end {
        return;
    }
    let mut kept = Vec::with_capacity(spans.len() + 1);
    for span in spans.iter() {
        let before = Span {
            start: span.start,
            end: span.end.min(cut.start),
        };
        let after = Span {
            start: span.start.max(cut.end),
            end: span.end,
        };
        kept.extend([before, after].into_iter().filter(|s| s.start < s.end));
    }
    *spans = kept;
}

/// Removes `cut` from a set of disjoint rectangles, leaving disjoint rectangles.
pub fn subtract_rect(region: &mut Vec<Rect>, cut: &Rect) {
    let mut kept = Vec::with_capacity(region.len() + 3);
    for rect in region.iter() {
        let hit = rect.intersect(cut);
        if hit.is_empty() {
            kept.push(*rect);
            continue;
        }
        let pieces = [
            Rect::new(rect.left, rect.top, rect.right, hit.top),
            Rect::new(rect.left, hit.bottom, rect.right, rect.bottom),
            Rect::new(rect.left, hit.top, hit.left, hit.bottom),
            Rect::new(hit.right, hit.top, rect.right, hit.bottom),
        ];
        kept.extend(pieces.into_iter().filter(|piece| !piece.is_empty()));
    }
    *region = kept;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtracting_a_middle_span_leaves_both_sides() {
        let mut spans = vec![Span { start: 0, end: 10 }];
        subtract_span(&mut spans, Span { start: 3, end: 5 });
        assert_eq!(
            spans,
            [Span { start: 0, end: 3 }, Span { start: 5, end: 10 }]
        );
        subtract_span(&mut spans, Span { start: 8, end: 2 });
        assert_eq!(spans.len(), 2, "an empty cut changes nothing");
        subtract_span(&mut spans, Span { start: -5, end: 50 });
        assert!(spans.is_empty());
    }

    #[test]
    fn subtracting_a_rectangle_keeps_the_exact_area() {
        let mut region = vec![Rect::new(0, 0, 10, 10)];
        subtract_rect(&mut region, &Rect::new(3, 3, 6, 7));
        let area: i32 = region.iter().map(|r| r.width() * r.height()).sum();
        assert_eq!(area, 100 - 12);
        for y in 0..10 {
            for x in 0..10 {
                let hits = region.iter().filter(|r| r.contains(x, y)).count();
                let expected = usize::from(!Rect::new(3, 3, 6, 7).contains(x, y));
                assert_eq!(hits, expected, "at {x},{y}");
            }
        }
    }
}
