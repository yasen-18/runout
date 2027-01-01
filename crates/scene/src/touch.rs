//! Which things on the screen can be clicked or turned, for whoever watches the mouse.

use std::sync::{Arc, Mutex, PoisonError, Weak};

use glam::DVec2;

use crate::geometry::{Area, Dial, Fit, Quad};
use crate::room::Room;
use crate::state::{Framing, Look};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Thing {
    Knob,
    Start,
    Record,
    Cover,
    /// The sleeve on this place of the stack, 0 being the lowest.
    Sleeve(usize),
    Lamp,
}

/// The names that scene.json uses, the nearest to the eye first.
const NAMES: [(&str, Thing); 4] = [
    ("knob", Thing::Knob),
    ("start", Thing::Start),
    ("record", Thing::Record),
    ("lamp", Thing::Lamp),
];

/// The things on one monitor, in pixels from its top left corner.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Map {
    things: Vec<(Thing, Vec<DVec2>)>,
    knob: Option<Dial>,
    /// By its label.
    record: Option<Dial>,
}

impl Map {
    /// Things of which nothing is on the screen are left out.
    pub(crate) fn new(room: &Room, look: &Look, fit: &Fit, screen: (u32, u32)) -> Self {
        let is_there = |thing: Thing| {
            let without_light = thing == Thing::Lamp && !room.lights.iter().any(|l| l == "lamp");
            !without_light && (look.background || stays(thing, look.framing))
        };
        let named = NAMES.iter().filter_map(|(name, thing)| {
            let (_, outline) = room.touch.iter().find(|(known, _)| known == name)?;
            let outline = match (thing, &room.knob) {
                (Thing::Knob, Some(top)) => whole_knob(outline, top),
                _ => outline.clone(),
            };
            Some((*thing, outline))
        });
        let cover = room.cover.map(|quad| (Thing::Cover, quad.to_vec()));
        // The topmost is asked first.
        let sleeves = room.recent.iter().enumerate().rev();
        let sleeves =
            sleeves.filter_map(|(i, quad)| quad.map(|quad| (Thing::Sleeve(i), quad.to_vec())));
        let place = |outline: Vec<DVec2>| -> Option<Vec<DVec2>> {
            let outline: Vec<_> = outline.into_iter().map(|at| fit.place(at)).collect();
            let is_seen = Area::around(outline.iter().copied(), 0.0, screen).is_some();
            is_seen.then_some(outline)
        };
        Self {
            things: named
                .chain(cover)
                .chain(sleeves)
                .filter(|(thing, _)| is_there(*thing))
                .filter_map(|(thing, outline)| Some((thing, place(outline)?)))
                .collect(),
            knob: room.knob.map(|quad| {
                let corners = fit.place_quad(&quad);
                let low = corners.iter().fold(DVec2::INFINITY, |a, b| a.min(*b));
                let high = corners.iter().fold(DVec2::NEG_INFINITY, |a, b| a.max(*b));
                Dial::upright((low + high) / 2.0, (high - low) / 2.0)
            }),
            record: room
                .label
                .and_then(|quad| Dial::lying(&fit.place_quad(&quad))),
        }
    }

    /// A map of these outlines, the nearest first, with the middles and half the sizes of the knob and the
    /// label of the record.
    pub fn of(
        things: &[(Thing, Vec<(f64, f64)>)],
        [knob, label]: [((f64, f64), (f64, f64)); 2],
    ) -> Self {
        let dial =
            |(middle, half): ((f64, f64), (f64, f64))| Dial::upright(middle.into(), half.into());
        let outline = |points: &[(f64, f64)]| points.iter().map(|at| DVec2::from(*at)).collect();
        Self {
            things: things
                .iter()
                .map(|(t, points)| (*t, outline(points)))
                .collect(),
            knob: Some(dial(knob)),
            record: Some(dial(label)),
        }
    }

    pub(crate) fn has(&self, thing: Thing) -> bool {
        self.things.iter().any(|(known, _)| *known == thing)
    }

    /// What is at this place while `records` lie in the stack.
    pub fn at(&self, x: f64, y: f64, records: usize) -> Option<Thing> {
        let at = DVec2::new(x, y);
        let is_there = |thing: Thing| !matches!(thing, Thing::Sleeve(place) if place >= records);
        let mut things = self.things.iter();
        let found = things.find(|(thing, outline)| is_there(*thing) && is_inside(at, outline))?;
        Some(found.0)
    }

    /// Where a place lies around the knob or the record, in degrees clockwise from the top. `None` too
    /// near to the middle to tell, and for things that do not turn.
    pub fn around(&self, thing: Thing, x: f64, y: f64) -> Option<f64> {
        let dial = match thing {
            Thing::Knob => self.knob,
            Thing::Record => self.record,
            _ => None,
        };
        dial?.angle(DVec2::new(x, y))
    }
}

/// Whether a thing is still there when the background is left out.
fn stays(thing: Thing, framing: Framing) -> bool {
    match (framing, thing) {
        (Framing::Wide, _) | (_, Thing::Knob | Thing::Start | Thing::Record) => true,
        (Framing::Mid, thing) => !matches!(thing, Thing::Sleeve(_)),
        (Framing::Close, _) => false,
    }
}

/// `ring` goes around the knob a little over the middle of its height. The top, which has the mark,
/// and the foot stick out from that.
fn whole_knob(ring: &[DVec2], top: &Quad) -> Vec<DVec2> {
    let box_of = |points: &[DVec2]| {
        let low = points.iter().fold(DVec2::INFINITY, |a, b| a.min(*b));
        let high = points.iter().fold(DVec2::NEG_INFINITY, |a, b| a.max(*b));
        ((low + high) / 2.0, (high - low) / 2.0)
    };
    let (middle, half) = box_of(top);
    let down = box_of(ring).0 - middle;
    let top = (0..24).map(|i| {
        let (sin, cos) = f64::from(i * 15).to_radians().sin_cos();
        middle + half * DVec2::new(cos, sin)
    });
    let foot = ring.iter().map(|at| *at + down);
    hull(ring.iter().copied().chain(foot).chain(top).collect())
}

/// The line that a rubber band around these points would take.
fn hull(mut points: Vec<DVec2>) -> Vec<DVec2> {
    fn side(points: impl Iterator<Item = DVec2>) -> Vec<DVec2> {
        let mut side: Vec<DVec2> = Vec::new();
        for point in points {
            while let [.., a, b] = side[..]
                && (b - a).perp_dot(point - b) <= 0.0
            {
                side.pop();
            }
            side.push(point);
        }
        // The other side begins with it.
        side.pop();
        side
    }
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    let mut outline = side(points.iter().copied());
    outline.extend(side(points.iter().rev().copied()));
    outline
}

/// Counts how often a line to the right crosses the outline.
fn is_inside(at: DVec2, outline: &[DVec2]) -> bool {
    let next = outline.iter().cycle().skip(1);
    let crossings = outline.iter().zip(next).filter(|(a, b)| {
        (a.y > at.y) != (b.y > at.y) && at.x < a.x + (at.y - a.y) / (b.y - a.y) * (b.x - a.x)
    });
    crossings.count() % 2 == 1
}

pub(crate) type Shown = Mutex<Option<(Place, Arc<Map>)>>;

/// Left, top, right and bottom of a monitor on the virtual screen.
type Place = [i32; 4];

/// What all monitors show. Each scene keeps its own part up to date, and that ends with it.
#[derive(Clone, Default)]
pub struct Screens(Arc<Mutex<Vec<Weak<Shown>>>>);

impl Screens {
    pub(crate) fn join(&self) -> Arc<Shown> {
        let own = Arc::new(Shown::default());
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|screen| screen.strong_count() > 0);
        all.push(Arc::downgrade(&own));
        own
    }

    /// The map of the monitor with this point of the virtual screen, and the point on that map.
    pub fn find(&self, x: i32, y: i32) -> Option<(Arc<Map>, (f64, f64))> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.iter().filter_map(Weak::upgrade).find_map(|screen| {
            let shown = screen.lock().unwrap_or_else(PoisonError::into_inner);
            let ([left, top, right, bottom], map) = shown.as_ref()?;
            let is_here = (*left..*right).contains(&x) && (*top..*bottom).contains(&y);
            is_here.then(|| (map.clone(), (f64::from(x - left), f64::from(y - top))))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::SceneKind;
    use crate::synthetic;

    const SCREEN: (u32, u32) = (1600, 960);

    fn map(name: &str, look: &Look) -> Map {
        map_on(name, look, SCREEN)
    }

    fn map_on(name: &str, look: &Look, screen: (u32, u32)) -> Map {
        let folder = synthetic::folder(name);
        let room = Room::open(folder.path()).expect("room");
        Map::new(&room, look, &Fit::cover(room.size, screen), screen)
    }

    #[test]
    fn what_a_narrow_screen_cuts_off_is_not_there() {
        assert!(map("touch-lying", &Look::default()).has(Thing::Lamp));
        let upright = map_on("touch-upright", &Look::default(), (540, 960));
        assert!(!upright.has(Thing::Lamp));
        assert!(upright.has(Thing::Record));
    }

    fn middle([left, top, right, bottom]: [f64; 4]) -> (f64, f64) {
        let (width, height) = (f64::from(SCREEN.0), f64::from(SCREEN.1));
        ((left + right) / 2.0 * width, (top + bottom) / 2.0 * height)
    }

    #[test]
    fn things_are_found_where_they_are_drawn() {
        let map = map("touch", &Look::default());
        let at = |area, records| {
            let (x, y) = middle(area);
            map.at(x, y, records)
        };
        assert_eq!(at(synthetic::KNOB, 0), Some(Thing::Knob));
        assert_eq!(at(synthetic::COVER, 0), Some(Thing::Cover));
        assert_eq!(at(synthetic::LABEL, 0), Some(Thing::Record));
        assert_eq!(at(synthetic::recent(4), 5), Some(Thing::Sleeve(4)));
        assert_eq!(at(synthetic::recent(4), 2), Some(Thing::Sleeve(1)));
        assert_eq!(at(synthetic::recent(4), 0), None);
        assert_eq!(map.at(1.0, 1.0, 5), None);
        assert_eq!(map.at(-500.0, 1e6, 5), None);
    }

    #[test]
    fn only_what_is_on_screen_can_be_touched() {
        let (x, y) = middle(synthetic::COVER);
        let has_cover = |name: &str, framing| {
            let look = Look {
                background: false,
                framing,
                ..Look::default()
            };
            map(name, &look).at(x, y, 0).is_some()
        };
        assert!(has_cover("touch-wide", Framing::Wide));
        assert!(has_cover("touch-mid", Framing::Mid));
        assert!(!has_cover("touch-close", Framing::Close));
        let deck = Look {
            scene: SceneKind::Turntable,
            ..Look::default()
        };
        assert!(map("touch-deck", &deck).at(x, y, 0).is_some());
    }

    #[test]
    fn angles_go_clockwise_from_the_top() {
        let map = map("touch-angle", &Look::default());
        for (thing, area) in [
            (Thing::Knob, synthetic::KNOB),
            (Thing::Record, synthetic::LABEL),
        ] {
            let (x, y) = middle(area);
            assert_eq!(map.around(thing, x, y), None);
            for (dx, dy, angle) in [(0.0, -1.0, 0.0), (1.0, 0.0, 90.0), (-1.0, 0.0, -90.0)] {
                let got = map.around(thing, x + 500.0 * dx, y + 500.0 * dy);
                let off = got.expect("far enough") - angle;
                assert!(off.abs() < 1e-6, "{thing:?} {dx} {dy}");
            }
            assert_eq!(map.around(Thing::Cover, x + 500.0, y), None);
        }
    }

    #[test]
    fn the_whole_knob_can_be_grabbed() {
        // As in the evening room: the top is higher up than the ring that scene.json has.
        let round = |x: f64, y: f64, half: (f64, f64)| -> Vec<DVec2> {
            let angles = (0..24).map(|i| f64::from(i * 15).to_radians());
            angles
                .map(|angle| DVec2::new(x + half.0 * angle.cos(), y + half.1 * angle.sin()))
                .collect()
        };
        let ring = round(1513.0, 975.0, (37.0, 17.0));
        let top = [(1486, 950), (1537, 950), (1542, 974), (1490, 974)];
        let top = top.map(|(x, y)| DVec2::new(f64::from(x), f64::from(y)));
        let knob = whole_knob(&ring, &top);
        for (x, y) in [
            (1513.0, 952.0),
            (1513.0, 975.0),
            (1513.0, 1003.0),
            (1480.0, 985.0),
        ] {
            assert!(is_inside(DVec2::new(x, y), &knob), "{x} {y}");
        }
        for (x, y) in [
            (1513.0, 946.0),
            (1513.0, 1010.0),
            (1470.0, 975.0),
            (1480.0, 952.0),
        ] {
            assert!(!is_inside(DVec2::new(x, y), &knob), "{x} {y}");
        }
    }

    #[test]
    fn a_screen_is_forgotten_with_its_scene() {
        let screens = Screens::default();
        let own = screens.join();
        assert!(screens.find(-10, 10).is_none());
        *own.lock().expect("own") = Some(([-100, 0, 0, 50], Arc::default()));
        assert_eq!(
            screens.find(-10, 10).map(|found| found.1),
            Some((90.0, 10.0))
        );
        assert!(screens.find(0, 10).is_none());
        drop(own);
        assert!(screens.find(-10, 10).is_none());
    }
}
