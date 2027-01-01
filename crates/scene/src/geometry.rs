//! Where things land on the screen.

use glam::{DMat2, DMat3, DVec2, DVec3};

/// Four corners: top left, top right, bottom right, bottom left, as seen upright on the art.
pub type Quad = [DVec2; 4];

/// How the room's picture lies on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    /// Screen pixels per source pixel.
    pub scale: f64,
    /// Source pixel at the screen's top left corner.
    pub origin: DVec2,
    source: DVec2,
}

impl Fit {
    /// Fills the screen with the room and crops the overhang evenly.
    pub fn cover(source: (u32, u32), screen: (u32, u32)) -> Self {
        let source = DVec2::new(f64::from(source.0), f64::from(source.1));
        let screen = DVec2::new(f64::from(screen.0), f64::from(screen.1));
        let scale = (screen / source).max_element();
        Self {
            scale,
            origin: (source - screen / scale) / 2.0,
            source,
        }
    }

    /// For things without their background: `size` times as high as the screen, on the middle of its
    /// bottom edge. Cuts nothing off the top or bottom on wide screens.
    pub fn standing(source: (u32, u32), screen: (u32, u32), size: f64) -> Self {
        let source = DVec2::new(f64::from(source.0), f64::from(source.1));
        let screen = DVec2::new(f64::from(screen.0), f64::from(screen.1));
        let scale = screen.y / source.y * size;
        let foot = DVec2::new(0.5, 1.0);
        Self {
            scale,
            origin: (source - screen / scale) * foot,
            source,
        }
    }

    /// From 0..1 room coordinates to screen pixels.
    pub fn place(&self, point: DVec2) -> DVec2 {
        (point * self.source - self.origin) * self.scale
    }

    /// From a share of the room's width to screen pixels.
    pub fn length(&self, share: f64) -> f64 {
        share * self.source.x * self.scale
    }

    pub fn place_quad(&self, quad: &Quad) -> Quad {
        quad.map(|corner| self.place(corner))
    }
}

/// The part of a picture to use on a square, as (offset, size) in 0..1: centred, no stretching.
pub fn square_crop(width: u32, height: u32) -> (DVec2, DVec2) {
    crop((width, height), 1.0)
}

/// The same for any shape, given as width divided by height.
pub fn crop((width, height): (u32, u32), shape: f64) -> (DVec2, DVec2) {
    let size = DVec2::new(f64::from(width), f64::from(height));
    let wanted = DVec2::new(shape, 1.0);
    let part = wanted * (size / wanted).min_element() / size;
    ((DVec2::ONE - part) / 2.0, part)
}

/// Perspective transform from the unit square (y down) to a quad (Heckbert, 1989).
/// `None` for a quad without area.
fn square_to_quad(quad: &Quad) -> Option<DMat3> {
    let [p0, p1, p2, p3] = *quad;
    let (right, left) = (p1 - p2, p3 - p2);
    let bend = p0 - p1 + p2 - p3;
    let area = right.perp_dot(left);
    if area.abs() < 1e-9 {
        return None;
    }
    let g = bend.perp_dot(left) / area;
    let h = right.perp_dot(bend) / area;
    Some(DMat3::from_cols(
        (p1 - p0 + g * p1).extend(g),
        (p3 - p0 + h * p3).extend(h),
        p0.extend(1.0),
    ))
}

/// Perspective transform from the plane of `quad` to 0..1 art coordinates.
pub fn quad_to_square(quad: &Quad) -> Option<DMat3> {
    let forward = square_to_quad(quad)?;
    (forward.determinant().abs() > 1e-9).then(|| forward.inverse())
}

pub fn project(matrix: &DMat3, point: DVec2) -> DVec2 {
    let DVec3 { x, y, z } = *matrix * point.extend(1.0);
    DVec2::new(x / z, y / z)
}

/// A round thing that can be turned, as it is seen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dial {
    middle: DVec2,
    /// From an offset on the screen to one on the thing itself, where the edge is at 1.
    flat: DMat2,
}

impl Dial {
    /// One that is as good as upright, filling a box of this middle and half this size.
    pub fn upright(middle: DVec2, half: DVec2) -> Self {
        let flat = DMat2::from_diagonal(half.recip());
        Self { middle, flat }
    }

    /// One that fills the square seen as `quad`. `None` for a quad without area.
    pub fn lying(quad: &Quad) -> Option<Self> {
        let matrix = quad_to_square(quad)?;
        let centre = DVec2::splat(0.5);
        let middle = project(&matrix.inverse(), centre);
        let depth = (matrix * middle.extend(1.0)).z;
        // How the plane is stretched right at the middle. A straight line through it is seen as
        // one, so this gives the right direction at any distance, even beyond the horizon.
        let column = |column: DVec3| (column.truncate() - centre * column.z) / depth * 2.0;
        let flat = DMat2::from_cols(column(matrix.x_axis), column(matrix.y_axis));
        Some(Self { middle, flat })
    }

    /// Where a place on the screen lies around it, in degrees clockwise from the top. `None` too near to
    /// the middle to tell.
    pub fn angle(&self, at: DVec2) -> Option<f64> {
        let offset = self.flat * (at - self.middle);
        (offset.length() > 0.3).then(|| offset.x.atan2(-offset.y).to_degrees())
    }
}

/// Whole-pixel rectangle: left, top, width, height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Area {
    pub fn full(screen: (u32, u32)) -> Self {
        Self {
            x: 0,
            y: 0,
            width: screen.0,
            height: screen.1,
        }
    }

    /// Smallest area around the points, `margin` wider on every side and cut to the screen.
    /// `None` if nothing of it is on screen.
    pub fn around(
        points: impl IntoIterator<Item = DVec2>,
        margin: f64,
        screen: (u32, u32),
    ) -> Option<Self> {
        let (low, high) = points.into_iter().fold(
            (DVec2::INFINITY, DVec2::NEG_INFINITY),
            |(low, high), point| (low.min(point), high.max(point)),
        );
        let limit = DVec2::new(f64::from(screen.0), f64::from(screen.1));
        let low = (low - margin).floor().clamp(DVec2::ZERO, limit);
        let high = (high + margin).ceil().clamp(DVec2::ZERO, limit);
        let size = high - low;
        (size.x >= 1.0 && size.y >= 1.0).then_some(Self {
            x: low.x as u32,
            y: low.y as u32,
            width: size.x as u32,
            height: size.y as u32,
        })
    }

    /// The screen pixels made only from a part of the source picture, given as left, top, width and
    /// height in its pixels. See `Axis` for how far a screen pixel reaches.
    pub fn inside(part: [u32; 4], fit: &Fit, screen: (u32, u32)) -> Option<Self> {
        let [x, y, width, height] = part.map(f64::from);
        let limit = DVec2::new(f64::from(screen.0), f64::from(screen.1));
        let (low, high) = (DVec2::new(x, y), DVec2::new(x + width, y + height));
        // Nothing is missing beyond the edge of the whole picture.
        let reach = (1.0 / fit.scale).max(1.0) - 0.5;
        let low = low + DVec2::select(low.cmple(DVec2::ZERO), DVec2::ZERO, DVec2::splat(reach));
        let high = high - DVec2::select(high.cmpge(fit.source), DVec2::ZERO, DVec2::splat(reach));
        // From source pixels to the numbers of screen pixels, whose middles are at .5.
        let number = |corner: DVec2| (corner - fit.origin) * fit.scale - 0.5;
        let first = number(low).ceil().clamp(DVec2::ZERO, limit).as_uvec2();
        let end = (number(high).floor() + 1.0).clamp(DVec2::ZERO, limit);
        let size = end.as_uvec2().saturating_sub(first);
        (size.x > 0 && size.y > 0).then_some(Self {
            x: first.x,
            y: first.y,
            width: size.x,
            height: size.y,
        })
    }

    pub fn overlap(&self, other: &Self) -> Option<Self> {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        (x < right && y < bottom).then(|| Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        })
    }
}

/// Longest edge of a quad.
pub fn longest_edge(quad: &Quad) -> f64 {
    (0..4)
        .map(|i| quad[i].distance(quad[(i + 1) % 4]))
        .fold(0.0, f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKEWED: Quad = [
        DVec2::new(102.0, 40.0),
        DVec2::new(371.0, 21.0),
        DVec2::new(355.0, 412.0),
        DVec2::new(77.0, 380.0),
    ];

    #[test]
    fn corners_land_on_the_corners_of_the_art() {
        let matrix = quad_to_square(&SKEWED).expect("quad has area");
        let wanted = [DVec2::ZERO, DVec2::X, DVec2::ONE, DVec2::Y];
        for (corner, wanted) in SKEWED.iter().zip(wanted) {
            assert!(project(&matrix, *corner).distance(wanted) < 1e-9);
        }
    }

    #[test]
    fn diagonals_cross_in_the_middle_of_the_art() {
        // In a perspective view the middle of the art is where the diagonals cross, not the
        // average of the corners.
        let [a, b, c, d] = SKEWED;
        let along = (b - a).perp_dot(d - b) / (c - a).perp_dot(d - b);
        let crossing = a + (c - a) * along;
        let matrix = quad_to_square(&SKEWED).expect("quad has area");
        assert!(project(&matrix, crossing).distance(DVec2::splat(0.5)) < 1e-9);
    }

    #[test]
    fn a_lying_dial_knows_directions_at_any_distance() {
        let dial = Dial::lying(&SKEWED).expect("quad has area");
        let to_screen = quad_to_square(&SKEWED).expect("quad has area").inverse();
        for degrees in (-170..=180).step_by(10) {
            let (sin, cos) = f64::from(degrees).to_radians().sin_cos();
            let place =
                |far: f64| project(&to_screen, DVec2::splat(0.5) + far * DVec2::new(sin, -cos));
            for at in [place(0.2), place(0.5)] {
                let got = dial.angle(at).expect("far enough");
                let off = (got - f64::from(degrees) + 180.0).rem_euclid(360.0) - 180.0;
                assert!(off.abs() < 1e-6, "{degrees}: {got}");
                // Far outside, where the plane itself may no longer be seen.
                let middle = place(0.0);
                let same = dial
                    .angle(middle + (at - middle) * 50.0)
                    .expect("far enough");
                assert!((same - got).abs() < 1e-6, "{degrees}: {same}");
            }
            assert_eq!(dial.angle(place(0.1)), None);
        }
        assert_eq!(Dial::lying(&[DVec2::ONE; 4]), None);
    }

    #[test]
    fn a_quad_without_area_is_refused() {
        let line = [DVec2::ZERO, DVec2::X, DVec2::X * 2.0, DVec2::X * 3.0];
        assert!(quad_to_square(&line).is_none());
        assert!(quad_to_square(&[DVec2::ONE; 4]).is_none());
    }

    #[test]
    fn a_taller_screen_crops_the_sides_evenly() {
        let fit = Fit::cover((2560, 1440), (1920, 1200));
        assert!((fit.scale - 1200.0 / 1440.0).abs() < 1e-12);
        assert!((fit.origin - DVec2::new(128.0, 0.0)).length() < 1e-9);
        assert!((fit.place(DVec2::splat(0.5)) - DVec2::new(960.0, 600.0)).length() < 1e-9);
    }

    #[test]
    fn a_wider_screen_crops_top_and_bottom_evenly() {
        let fit = Fit::cover((2560, 1440), (3440, 1440));
        assert!((fit.scale - 3440.0 / 2560.0).abs() < 1e-12);
        assert_eq!(fit.origin.x, 0.0);
        let top = fit.place(DVec2::ZERO).y;
        let bottom = fit.place(DVec2::ONE).y;
        assert!(top < 0.0 && (top + (bottom - 1440.0)).abs() < 1e-9);
    }

    #[test]
    fn things_without_background_stand_on_the_bottom_edge() {
        let screen = (1920, 1200);
        let full = Fit::standing((2560, 1440), screen, 1.0);
        let filling = Fit::cover((2560, 1440), screen);
        assert!((full.scale - filling.scale).abs() < 1e-12);
        assert!((full.origin - filling.origin).length() < 1e-9);
        for size in [0.5, 0.8, 1.5] {
            for screen in [(1920, 1200), (3440, 1440)] {
                let fit = Fit::standing((2560, 1440), screen, size);
                let foot = fit.place(DVec2::new(0.5, 1.0));
                let wanted = DVec2::new(f64::from(screen.0) / 2.0, f64::from(screen.1));
                assert!((foot - wanted).length() < 1e-9);
                let top = fit.place(DVec2::ZERO).y;
                assert!((foot.y - top - f64::from(screen.1) * size).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn a_wide_picture_is_cropped_not_squeezed() {
        let (offset, size) = square_crop(400, 200);
        assert_eq!(offset, DVec2::new(0.25, 0.0));
        assert_eq!(size, DVec2::new(0.5, 1.0));
        assert_eq!(square_crop(64, 64), (DVec2::ZERO, DVec2::ONE));
        let (offset, size) = crop((300, 300), 2.0);
        assert_eq!(
            (offset, size),
            (DVec2::new(0.0, 0.25), DVec2::new(1.0, 0.5))
        );
    }

    #[test]
    fn overlap_is_the_shared_part() {
        let area = |x, y, width, height| Area {
            x,
            y,
            width,
            height,
        };
        assert_eq!(
            area(0, 0, 10, 10).overlap(&area(6, 4, 10, 3)),
            Some(area(6, 4, 4, 3))
        );
        assert_eq!(area(0, 0, 10, 10).overlap(&area(10, 0, 5, 5)), None);
    }

    #[test]
    fn a_part_of_the_source_covers_the_pixels_made_only_from_it() {
        let area = |x, y, width, height| {
            Some(Area {
                x,
                y,
                width,
                height,
            })
        };
        let same = Fit::cover((100, 50), (100, 50));
        assert_eq!(
            Area::inside([10, 20, 30, 5], &same, (100, 50)),
            area(10, 20, 30, 5)
        );
        // Left half cropped away, right half beyond the lower edge.
        let half = Fit::cover((100, 50), (50, 50));
        assert_eq!(
            Area::inside([10, 20, 30, 30], &half, (50, 50)),
            area(0, 20, 15, 30)
        );
        assert_eq!(Area::inside([0, 0, 25, 50], &half, (50, 50)), None);
        let small = Fit::cover((100, 50), (50, 25));
        assert_eq!(
            Area::inside([11, 0, 4, 50], &small, (50, 25)),
            area(6, 0, 1, 25)
        );
    }

    #[test]
    fn areas_stay_on_the_screen() {
        let area = Area::around(
            [DVec2::new(-20.0, 4.5), DVec2::new(30.2, 900.0)],
            2.0,
            (100, 50),
        );
        assert_eq!(
            area,
            Some(Area {
                x: 0,
                y: 2,
                width: 33,
                height: 48
            })
        );
        assert_eq!(
            Area::around([DVec2::splat(-50.0), DVec2::splat(-10.0)], 2.0, (100, 50)),
            None
        );
    }
}
