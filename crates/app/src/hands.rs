//! Turns what the mouse does on the desktop into turns of the knob and the record, and clicks on things.

use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use runout_desktop::mouse::{self, Event, Ground, Kind, Mouse};
use runout_scene::touch::Map;
use runout_scene::{Handle, Screens, Thing};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

/// From one end of the knob to the other, as it is drawn.
const KNOB_DEGREES: f64 = 270.0;
/// How much of the whole volume one notch of the wheel is, like the keys for it.
const NOTCH: f32 = 0.02;
/// A hand that moves further than this, in pixels, does not click.
const SLIP: i32 = 6;
/// More in one movement means that the pointer jumped across the knob. A hand turns it by a few
/// degrees at a time, and nobody wants the music suddenly much louder.
const MOST_OF_KNOB: f64 = 30.0;
/// The same for the record, which can be spun faster and does no harm.
const MOST_OF_RECORD: f64 = 90.0;
/// How far the pointer may be, in pixels, from where icons were last looked for.
const SAME_PLACE: i32 = 4;
/// After this time icons are looked for again, as a new file may have appeared. Until the answer is
/// there the old one counts.
const FRESH: Duration = Duration::from_secs(1);
/// A click that had to wait longer for Explorer is forgotten. By then nobody expects it.
const LATE: Duration = Duration::from_secs(1);
/// So long after the button was let go Explorer should have put down what was being dragged.
const PUT_DOWN: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Deed {
    /// The knob is under the pointer, or no longer.
    Light(bool),
    /// By this much of the whole volume.
    Turn(f32),
    /// The record, by so many turns clockwise. It is held from the first of these on.
    Spin(f64),
    /// Of the record.
    LetGo,
    Click(Thing),
}

/// What lies at one place of the desktop.
#[derive(Clone)]
struct Spot {
    thing: Thing,
    map: Arc<Map>,
    /// The monitor's top left corner.
    corner: (i32, i32),
    /// `None` if that is not known yet.
    icon: Option<bool>,
}

impl Spot {
    fn angle(&self, event: &Event) -> Option<f64> {
        let (x, y) = (event.x - self.corner.0, event.y - self.corner.1);
        self.map.around(self.thing, f64::from(x), f64::from(y))
    }
}

enum Held {
    Nothing,
    /// The knob or the record. Windows does not know that the button is down.
    Dial {
        spot: Spot,
        /// Where around it the pointer was last.
        angle: Option<f64>,
        /// Where the record was pressed, for as long as that can become a click.
        click: Option<(i32, i32)>,
    },
    Thing {
        thing: Thing,
        at: (i32, i32),
    },
}

/// What the hand is doing.
struct Hand {
    held: Held,
    lit: bool,
}

impl Hand {
    fn new() -> Self {
        Self {
            held: Held::Nothing,
            lit: false,
        }
    }

    /// Whether to keep the event from Windows, and what it means.
    fn feel(
        &mut self,
        event: Event,
        look: impl Fn(i32, i32) -> Option<Spot>,
    ) -> (bool, Option<Deed>) {
        let look = || look(event.x, event.y);
        match event.kind {
            Kind::Move => (false, self.follow(event, look)),
            Kind::Press => {
                // Windows does not tell of every release.
                let dropped = self.open();
                let Some(spot) = look() else {
                    return (false, dropped);
                };
                let (is_knob, at) = (spot.thing == Thing::Knob, (event.x, event.y));
                if (is_knob || spot.thing == Thing::Record) && spot.icon == Some(false) {
                    self.held = Held::Dial {
                        angle: spot.angle(&event),
                        click: (!is_knob).then_some(at),
                        spot,
                    };
                    // Otherwise Explorer would draw its selection frame.
                    return (true, dropped.or_else(|| self.light(is_knob)));
                }
                if !is_knob {
                    let thing = spot.thing;
                    self.held = Held::Thing { thing, at };
                }
                (false, dropped)
            }
            Kind::Release => match std::mem::replace(&mut self.held, Held::Nothing) {
                Held::Nothing => (false, None),
                Held::Dial { spot, click, .. } => {
                    let deed = match spot.thing {
                        Thing::Record if click.is_some() => Some(Deed::Click(Thing::Record)),
                        Thing::Record => Some(Deed::LetGo),
                        _ => None,
                    };
                    (true, deed)
                }
                Held::Thing { thing, .. } => {
                    let is_there = look().is_some_and(|spot| {
                        // The stack may have grown or moved on meanwhile.
                        let is_same = match (spot.thing, thing) {
                            (Thing::Sleeve(_), Thing::Sleeve(_)) => true,
                            (now, before) => now == before,
                        };
                        is_same && spot.icon != Some(true)
                    });
                    (false, is_there.then_some(Deed::Click(thing)))
                }
            },
            Kind::Wheel(notches) => {
                let on_knob = look().is_some_and(|spot| is_free_knob(&spot));
                (on_knob, on_knob.then_some(Deed::Turn(notches * NOTCH)))
            }
            Kind::Gone => (false, self.open().or_else(|| self.light(false))),
        }
    }

    /// Drops what it holds, without a click.
    fn open(&mut self) -> Option<Deed> {
        let held = std::mem::replace(&mut self.held, Held::Nothing);
        let was_turning = matches!(
            held,
            Held::Dial { spot, click: None, .. } if spot.thing == Thing::Record
        );
        was_turning.then_some(Deed::LetGo)
    }

    fn follow(&mut self, event: Event, look: impl Fn() -> Option<Spot>) -> Option<Deed> {
        match &mut self.held {
            Held::Dial { spot, angle, click } => {
                if click.is_some_and(|at| !has_slipped(at, &event)) {
                    return None;
                }
                *click = None;
                // Too near to its middle there is no angle, and the next one starts afresh.
                let before = std::mem::replace(angle, spot.angle(&event));
                let turned = (*angle)? - before?;
                let turned = (turned + 180.0).rem_euclid(360.0) - 180.0;
                let (most, deed) = if spot.thing == Thing::Knob {
                    let share = (turned / KNOB_DEGREES) as f32;
                    (MOST_OF_KNOB, Deed::Turn(share))
                } else {
                    (MOST_OF_RECORD, Deed::Spin(turned / 360.0))
                };
                return (turned != 0.0 && turned.abs() <= most).then_some(deed);
            }
            Held::Thing { at, .. } => {
                if has_slipped(*at, &event) {
                    self.held = Held::Nothing;
                }
            }
            Held::Nothing => {}
        }
        match look() {
            // The answer is on its way, and then this is asked again.
            Some(spot) if spot.thing == Thing::Knob && spot.icon.is_none() => None,
            spot => self.light(spot.is_some_and(|spot| is_free_knob(&spot))),
        }
    }

    fn light(&mut self, on: bool) -> Option<Deed> {
        (std::mem::replace(&mut self.lit, on) != on).then_some(Deed::Light(on))
    }
}

fn has_slipped(from: (i32, i32), event: &Event) -> bool {
    (event.x - from.0).abs().max((event.y - from.1).abs()) > SLIP
}

fn is_free_knob(spot: &Spot) -> bool {
    spot.thing == Thing::Knob && spot.icon == Some(false)
}

/// What Explorer last said about icons.
#[derive(Clone, Copy)]
struct Answer {
    at: (i32, i32),
    is_icon: bool,
    when: Instant,
}

#[derive(Clone, Default)]
struct Known(Arc<Mutex<Option<Answer>>>);

impl Known {
    fn set(&self, answer: Option<Answer>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = answer;
    }

    fn near(&self, x: i32, y: i32) -> Option<Answer> {
        let answer = *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        answer.filter(|Answer { at, .. }| (x - at.0).abs().max((y - at.1).abs()) <= SAME_PLACE)
    }
}

/// For the thread that may wait for Explorer.
enum Task {
    /// Not before the given time. Only the latest of these counts.
    LookForIcon((i32, i32), Instant),
    Click {
        deed: Deed,
        at: (i32, i32),
        when: Instant,
        /// From Windows, which did not get to know of this click.
        was_kept: bool,
    },
}

pub struct Hands {
    // It holds the sender that keeps the other thread going.
    mouse: Option<Mouse>,
    thread: Option<JoinHandle<()>>,
}

impl Hands {
    /// `turn` and `act` must not wait. Clicks come from a thread of their own.
    /// Nothing happens before `watch`.
    pub fn start(
        screens: Screens,
        room: Handle,
        turn: impl Fn(f32) + Send + 'static,
        act: impl Fn(Deed) + Send + Clone + 'static,
    ) -> std::io::Result<Self> {
        let (tasks, inbox) = mpsc::channel();
        let known = Known::default();
        let (learnt, act_on_click) = (known.clone(), act.clone());
        let mut hand = Hand::new();
        let mouse = Mouse::start(move |event| {
            let look = |x, y| {
                let (map, at) = screens.find(x, y)?;
                let thing = map.at(at.0, at.1, room.get().recent.len())?;
                let icon = match mouse::desktop_at(x, y)? {
                    Ground::Bare => Some(false),
                    Ground::WithIcons => {
                        let answer = known.near(x, y);
                        if answer.is_none_or(|answer| answer.when.elapsed() > FRESH) {
                            let _ = tasks.send(Task::LookForIcon((x, y), Instant::now()));
                        }
                        answer.map(|answer| answer.is_icon)
                    }
                };
                Some(Spot {
                    thing,
                    map,
                    corner: (x - at.0 as i32, y - at.1 as i32),
                    icon,
                })
            };
            let (keep, deed) = hand.feel(event, look);
            if event.kind == Kind::Release {
                let mut when = Instant::now();
                if !keep {
                    // Explorer may put an icon down here, but gets to know of this only after us.
                    known.set(None);
                    when += PUT_DOWN;
                }
                // Nobody has looked here while something was held, and it may be held again at once.
                let _ = tasks.send(Task::LookForIcon((event.x, event.y), when));
            }
            match deed {
                Some(Deed::Turn(by)) => turn(by),
                Some(deed @ Deed::Click(_)) => {
                    let _ = tasks.send(Task::Click {
                        deed,
                        at: (event.x, event.y),
                        when: Instant::now(),
                        was_kept: keep,
                    });
                }
                Some(deed) => act(deed),
                None => {}
            }
            keep
        })?;
        let again = mouse.again();
        let thread = std::thread::Builder::new()
            .name("hands".into())
            .spawn(move || work(&inbox, &learnt, act_on_click, again))?;
        Ok(Self {
            mouse: Some(mouse),
            thread: Some(thread),
        })
    }

    /// Whether to care about the mouse at all. Cheap to call again with the same answer.
    pub fn watch(&self, on: bool) {
        if let Some(mouse) = &self.mouse {
            mouse.watch(on);
        }
    }
}

impl Drop for Hands {
    fn drop(&mut self) {
        self.mouse = None;
        // Not waited for: it may be asking an Explorer that hangs. It ends by itself.
        self.thread = None;
    }
}

/// `again` has the hand look once more where the pointer is.
fn work(inbox: &mpsc::Receiver<Task>, known: &Known, act: impl Fn(Deed), again: impl Fn()) {
    // SAFETY: undone below if it succeeded, on the same thread.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mut place: Option<((i32, i32), Instant)> = None;
    loop {
        let task = match place {
            Some((_, at)) => inbox.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => inbox.recv().map_err(Into::into),
        };
        let first = match task {
            Ok(task) => Some(task),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        // Only the last place matters, as the pointer has left the others.
        for task in first.into_iter().chain(inbox.try_iter()) {
            match task {
                Task::LookForIcon(at, when) => place = Some((at, when)),
                Task::Click {
                    deed,
                    at: (x, y),
                    when,
                    was_kept,
                } => {
                    let ground = mouse::desktop_at(x, y);
                    // It closes menus and the like, as any click on the desktop.
                    if was_kept && ground.is_some() && when.elapsed() < LATE {
                        mouse::click((x, y), SLIP);
                    }
                    let is_free = match ground {
                        Some(Ground::Bare) => true,
                        // What is known may be older than what was put down here.
                        Some(Ground::WithIcons) => when.elapsed() < LATE && !mouse::is_icon(x, y),
                        None => false,
                    };
                    if is_free && when.elapsed() < LATE {
                        act(deed);
                    }
                }
            }
        }
        if let Some((at, _)) = place.take_if(|(_, when)| *when <= Instant::now())
            // Other programs are not asked what lies in their windows.
            && mouse::desktop_at(at.0, at.1) == Some(Ground::WithIcons)
        {
            let is_icon = mouse::is_icon(at.0, at.1);
            let when = Instant::now();
            known.set(Some(Answer { at, is_icon, when }));
            again();
        }
    }
    if com.is_ok() {
        // SAFETY: balances the call above; no COM object is left.
        unsafe { CoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A monitor whose corner is at (-1000, 100), with a knob of radius 50 at (200, 200) on it, a
    /// record to its left and a cover below that.
    const KNOB: (i32, i32) = (-800, 300);
    const RECORD: (i32, i32) = (-950, 300);
    const COVER: (i32, i32) = (-950, 500);

    fn spot(x: i32, y: i32, icon: Option<bool>) -> Option<Spot> {
        let square = |x: f64, y: f64, half: f64| {
            vec![
                (x - half, y - half),
                (x + half, y - half),
                (x + half, y + half),
                (x - half, y + half),
            ]
        };
        let things = [
            (Thing::Knob, square(200.0, 200.0, 50.0)),
            (Thing::Record, square(50.0, 200.0, 40.0)),
            (Thing::Cover, square(50.0, 400.0, 40.0)),
        ];
        let dials = [
            ((200.0, 200.0), (50.0, 50.0)),
            ((50.0, 200.0), (20.0, 20.0)),
        ];
        let map = Arc::new(Map::of(&things, dials));
        let corner = (-1000, 100);
        let thing = map.at(f64::from(x - corner.0), f64::from(y - corner.1), 5)?;
        Some(Spot {
            thing,
            map,
            corner,
            icon,
        })
    }

    fn feel(hand: &mut Hand, kind: Kind, (x, y): (i32, i32)) -> (bool, Option<Deed>) {
        hand.feel(Event { kind, x, y }, |x, y| spot(x, y, Some(false)))
    }

    /// How much the knob turns when it is held and led through these places around it.
    fn turned(places: &[(i32, i32)]) -> f32 {
        let mut hand = Hand::new();
        let at = |(x, y): (i32, i32)| (KNOB.0 + x, KNOB.1 + y);
        assert!(feel(&mut hand, Kind::Press, at(places[0])).0);
        let turns = places.iter().map(|place| {
            let (kept, deed) = feel(&mut hand, Kind::Move, at(*place));
            assert!(!kept, "the pointer has to move");
            match deed {
                Some(Deed::Turn(by)) => by,
                None => 0.0,
                other => panic!("{other:?}"),
            }
        });
        let sum = turns.sum();
        assert_eq!(feel(&mut hand, Kind::Release, at(places[0])), (true, None));
        sum
    }

    #[test]
    fn the_knob_turns_with_the_hand() {
        let quarter = (90.0 / KNOB_DEGREES) as f32;
        let is_near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        // Clockwise from the top, in steps of 15 degrees.
        let around = |from: i32, to: i32, far: f64| -> Vec<(i32, i32)> {
            let steps = (to - from).abs() / 15;
            let angles = (0..=steps).map(|i| from + i * 15 * (to - from).signum());
            let angles = angles.map(|angle| f64::from(angle).to_radians());
            let place = |angle: f64| (far * angle.sin(), -far * angle.cos());
            angles
                .map(place)
                .map(|(x, y)| (x.round() as i32, y.round() as i32))
                .collect()
        };
        assert!(is_near(turned(&around(0, 90, 40.0)), quarter));
        assert!(is_near(turned(&around(90, 0, 40.0)), -quarter));
        // Across the bottom, where the angle jumps from 180 to -180, and far outside of the knob.
        assert!(is_near(turned(&around(135, 225, 40.0)), quarter));
        let mut far = vec![(0, -40)];
        far.extend(around(0, 90, 900.0));
        assert!(is_near(turned(&far), quarter));
        // Straight across the middle is no turn.
        let across: Vec<_> = (-40..=40).step_by(5).map(|x| (x, 0)).collect();
        assert!(is_near(turned(&across), 0.0));
        assert!(is_near(turned(&[(-40, 1), (40, 0)]), 0.0));
        // A jerk past it does not make the music much louder.
        let jerk = turned(&[(-20, -10), (20, -10), (20, 12), (-20, 12)]);
        assert!(jerk.abs() < 0.12, "{jerk}");
    }

    #[test]
    fn the_wheel_turns_the_knob_only_over_it() {
        let mut hand = Hand::new();
        let up = Kind::Wheel(1.0);
        assert_eq!(feel(&mut hand, up, KNOB), (true, Some(Deed::Turn(NOTCH))));
        assert_eq!(feel(&mut hand, up, RECORD), (false, None));
        assert_eq!(feel(&mut hand, up, (0, 0)), (false, None));
    }

    #[test]
    fn a_click_ends_where_it_began() {
        for (place, thing) in [(RECORD, Thing::Record), (COVER, Thing::Cover)] {
            let mut hand = Hand::new();
            let click = Some(Deed::Click(thing));
            // The record could be about to be turned, and then a selection frame would be in the way.
            // For the rest Windows gets these too.
            let kept = thing == Thing::Record;
            assert_eq!(feel(&mut hand, Kind::Press, place), (kept, None));
            let near = (place.0 + 3, place.1 - 2);
            assert_eq!(feel(&mut hand, Kind::Move, near), (false, None));
            assert_eq!(feel(&mut hand, Kind::Release, near), (kept, click));
            assert_eq!(feel(&mut hand, Kind::Release, near), (false, None));
            // Going away is no click, even if the pointer comes back.
            feel(&mut hand, Kind::Press, place);
            feel(&mut hand, Kind::Move, (place.0 + 30, place.1));
            feel(&mut hand, Kind::Move, place);
            let (_, deed) = feel(&mut hand, Kind::Release, place);
            assert!(!matches!(deed, Some(Deed::Click(_))), "{deed:?}");
            // Nor is it one if it begins elsewhere.
            feel(&mut hand, Kind::Press, (0, 0));
            assert_eq!(feel(&mut hand, Kind::Release, place), (false, None));
        }
    }

    #[test]
    fn the_record_turns_with_the_hand() {
        let at = |degrees: i32, far: f64| {
            let (sin, cos) = f64::from(degrees).to_radians().sin_cos();
            let (x, y) = ((far * sin).round() as i32, (-far * cos).round() as i32);
            (RECORD.0 + x, RECORD.1 + y)
        };
        for way in [1, -1] {
            let mut hand = Hand::new();
            assert_eq!(feel(&mut hand, Kind::Press, at(0, 38.0)), (true, None));
            let mut turns = 0.0;
            // One and a half times around, and out over the knob, which is neither lit nor turned.
            for step in 1..=36 {
                let place = at(way * step * 15, if step < 20 { 38.0 } else { 150.0 });
                match feel(&mut hand, Kind::Move, place) {
                    (false, Some(Deed::Spin(by))) => turns += by,
                    other => panic!("{other:?}"),
                }
            }
            assert!((turns - f64::from(way) * 1.5).abs() < 0.01, "{turns}");
            let end = at(way * 180, 150.0);
            assert_eq!(
                feel(&mut hand, Kind::Release, end),
                (true, Some(Deed::LetGo))
            );
            assert_eq!(feel(&mut hand, Kind::Release, end), (false, None));
        }
    }

    #[test]
    fn the_next_press_lets_go_of_a_record_whose_release_was_not_seen() {
        for (place, kept) in [
            ((0, 0), false),
            (COVER, false),
            (RECORD, true),
            (KNOB, true),
        ] {
            let mut hand = Hand::new();
            feel(&mut hand, Kind::Press, (RECORD.0 + 30, RECORD.1));
            feel(&mut hand, Kind::Move, (RECORD.0 + 30, RECORD.1 + 10));
            let press = feel(&mut hand, Kind::Press, place);
            assert_eq!(press, (kept, Some(Deed::LetGo)), "{place:?}");
            // This one is a hold of its own.
            let (_, deed) = feel(&mut hand, Kind::Release, place);
            assert_ne!(deed, Some(Deed::LetGo), "{place:?}");
        }
    }

    #[test]
    fn a_record_is_let_go_when_nothing_more_can_be_seen() {
        let mut hand = Hand::new();
        feel(&mut hand, Kind::Press, (RECORD.0 + 30, RECORD.1));
        // It may have become a click, and that is not wanted any more.
        assert_eq!(feel(&mut hand, Kind::Gone, (0, 0)), (false, None));
        feel(&mut hand, Kind::Press, (RECORD.0 + 30, RECORD.1));
        feel(&mut hand, Kind::Move, (RECORD.0 + 30, RECORD.1 + 10));
        let gone = feel(&mut hand, Kind::Gone, (0, 0));
        assert_eq!(gone, (false, Some(Deed::LetGo)));
        assert_eq!(feel(&mut hand, Kind::Release, RECORD), (false, None));
    }

    #[test]
    fn the_knob_lights_up_while_the_pointer_is_on_it() {
        let mut hand = Hand::new();
        let light = |on| (false, Some(Deed::Light(on)));
        assert_eq!(feel(&mut hand, Kind::Move, RECORD), (false, None));
        assert_eq!(feel(&mut hand, Kind::Move, KNOB), light(true));
        assert_eq!(feel(&mut hand, Kind::Move, KNOB), (false, None));
        // It stays lit while it is held.
        feel(&mut hand, Kind::Press, (KNOB.0, KNOB.1 - 40));
        let (_, deed) = feel(&mut hand, Kind::Move, (0, 0));
        assert!(!matches!(deed, Some(Deed::Light(_))), "{deed:?}");
        feel(&mut hand, Kind::Release, (0, 0));
        assert_eq!(feel(&mut hand, Kind::Move, (0, 0)), light(false));

        feel(&mut hand, Kind::Move, KNOB);
        feel(&mut hand, Kind::Press, KNOB);
        assert_eq!(feel(&mut hand, Kind::Gone, (0, 0)), light(false));
        assert_eq!(feel(&mut hand, Kind::Release, KNOB), (false, None));
    }

    #[test]
    fn icons_come_first() {
        for icon in [Some(true), None] {
            let mut hand = Hand::new();
            let mut feel =
                |kind, (x, y): (i32, i32)| hand.feel(Event { kind, x, y }, |x, y| spot(x, y, icon));
            assert_eq!(feel(Kind::Move, KNOB), (false, None));
            assert_eq!(feel(Kind::Press, KNOB), (false, None));
            assert_eq!(feel(Kind::Release, KNOB), (false, None));
            assert_eq!(feel(Kind::Wheel(1.0), KNOB), (false, None));
            feel(Kind::Press, RECORD);
            // If nobody knows, the other thread finds out before it acts.
            let click = icon.is_none().then_some(Deed::Click(Thing::Record));
            assert_eq!(feel(Kind::Release, RECORD), (false, click));
        }
    }

    /// Turns the PC's volume down a little by wheel and by hand, and up again. Only the events are
    /// made up: nothing moves the pointer.
    #[test]
    #[ignore = "changes the volume of the PC"]
    fn a_turn_arrives_as_the_same_share_of_the_volume() {
        let (sender, told) = mpsc::channel();
        let volume = crate::volume::Volume::start(move |level| {
            let _ = sender.send(level);
        })
        .expect("started");
        // The last of what comes until nothing more does.
        let settled = || {
            let mut last = told.recv_timeout(Duration::from_secs(5)).expect("told");
            while let Ok(next) = told.recv_timeout(Duration::from_millis(300)) {
                last = next;
            }
            last
        };
        let (before, turn) = (settled(), volume.turner());
        assert!(before > 0.15, "too quiet to test: {before}");
        let mut hand = Hand::new();
        let mut steps = vec![(Kind::Wheel(-1.0), KNOB)];
        let around = |angle: f64| {
            let (sin, cos) = angle.to_radians().sin_cos();
            let (x, y) = ((200.0 * sin).round() as i32, (-200.0 * cos).round() as i32);
            (KNOB.0 + x, KNOB.1 + y)
        };
        steps.push((Kind::Press, (KNOB.0, KNOB.1 - 40)));
        let back_and_forth = (0..=6).chain((0..6).rev());
        steps.extend(back_and_forth.map(|i| (Kind::Move, around(f64::from(i) * -5.0))));
        steps.push((Kind::Release, around(0.0)));
        steps.push((Kind::Wheel(1.0), KNOB));
        let mut wanted = before;
        for (kind, place) in steps {
            if let (_, Some(Deed::Turn(by))) = feel(&mut hand, kind, place) {
                wanted += by;
                turn(by);
                let got = settled();
                println!("{kind:?}: {by:+.4}, wanted {wanted:.4}, got {got:.4}");
                assert!((got - wanted).abs() < 0.006, "{before} {wanted} {got}");
            }
        }
        assert!((wanted - before).abs() < 0.002, "{before} {wanted}");
    }

    #[test]
    fn the_light_waits_for_the_answer() {
        let mut hand = Hand::new();
        let (x, y) = KNOB;
        let mut feel = |icon| {
            let kind = Kind::Move;
            let look = |x, y| spot(x, y, icon);
            hand.feel(Event { kind, x, y }, look).1
        };
        assert_eq!(feel(None), None);
        assert_eq!(feel(Some(false)), Some(Deed::Light(true)));
        assert_eq!(feel(None), None);
        assert_eq!(feel(Some(false)), None);
        assert_eq!(feel(Some(true)), Some(Deed::Light(false)));
    }

    #[test]
    fn what_is_known_about_icons_holds_only_nearby() {
        let known = Known::default();
        assert!(known.near(5, 5).is_none());
        known.set(Some(Answer {
            at: (5, 5),
            is_icon: true,
            when: Instant::now(),
        }));
        assert!(known.near(9, 1).is_some_and(|answer| answer.is_icon));
        assert!(known.near(10, 5).is_none());
        known.set(None);
        assert!(known.near(5, 5).is_none());
    }
}
