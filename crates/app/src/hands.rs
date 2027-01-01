//! Turns what the mouse does on the desktop into turns of the knob and clicks on things.

use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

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
/// More in one movement means that the pointer jumped across the knob.
const MOST_DEGREES: f64 = 90.0;
/// How far the pointer may be, in pixels, from where icons were last looked for.
const SAME_PLACE: i32 = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Deed {
    /// The knob is under the pointer, or no longer.
    Light(bool),
    /// By this much of the whole volume.
    Turn(f32),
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
        self.map.around_knob(f64::from(x), f64::from(y))
    }
}

enum Held {
    Nothing,
    Knob {
        spot: Spot,
        /// Where around it the pointer was last.
        angle: Option<f64>,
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
                self.held = Held::Nothing;
                let Some(spot) = look() else {
                    return (false, None);
                };
                if spot.thing != Thing::Knob {
                    self.held = Held::Thing {
                        thing: spot.thing,
                        at: (event.x, event.y),
                    };
                    return (false, None);
                }
                if spot.icon != Some(false) {
                    return (false, None);
                }
                let angle = spot.angle(&event);
                self.held = Held::Knob { spot, angle };
                // Otherwise Explorer would draw its selection frame.
                (true, self.light(true))
            }
            Kind::Release => match std::mem::replace(&mut self.held, Held::Nothing) {
                Held::Nothing => (false, None),
                Held::Knob { .. } => (true, None),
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
            Kind::Gone => {
                self.held = Held::Nothing;
                (false, self.light(false))
            }
        }
    }

    fn follow(&mut self, event: Event, look: impl Fn() -> Option<Spot>) -> Option<Deed> {
        match &mut self.held {
            Held::Knob { spot, angle } => {
                // Too near to its middle there is no angle, and the next one starts afresh.
                let before = std::mem::replace(angle, spot.angle(&event));
                let turned = (*angle)? - before?;
                let turned = (turned + 180.0).rem_euclid(360.0) - 180.0;
                let share = (turned / KNOB_DEGREES) as f32;
                return (turned != 0.0 && turned.abs() <= MOST_DEGREES)
                    .then_some(Deed::Turn(share));
            }
            Held::Thing { at, .. } => {
                if (event.x - at.0).abs().max((event.y - at.1).abs()) > SLIP {
                    self.held = Held::Nothing;
                }
            }
            Held::Nothing => {}
        }
        let on_knob = look().is_some_and(|spot| is_free_knob(&spot));
        self.light(on_knob)
    }

    fn light(&mut self, on: bool) -> Option<Deed> {
        (std::mem::replace(&mut self.lit, on) != on).then_some(Deed::Light(on))
    }
}

fn is_free_knob(spot: &Spot) -> bool {
    spot.thing == Thing::Knob && spot.icon == Some(false)
}

/// What Explorer last said about icons, and where that was.
type Known = Arc<Mutex<Option<(i32, i32, bool)>>>;

fn recall(known: &Known, x: i32, y: i32) -> Option<bool> {
    let known = *known.lock().unwrap_or_else(PoisonError::into_inner);
    let (there_x, there_y, icon) = known?;
    let is_near = (x - there_x).abs().max((y - there_y).abs()) <= SAME_PLACE;
    is_near.then_some(icon)
}

/// For the thread that may wait for Explorer.
enum Task {
    LookForIcon(i32, i32),
    Do(Deed, i32, i32),
}

pub struct Hands {
    // Dropped first: it holds the sender that keeps the other thread going.
    mouse: Option<Mouse>,
    thread: Option<JoinHandle<()>>,
}

impl Hands {
    /// `turn` is called at once and must not wait. Everything else goes to `act`, on another thread.
    /// Nothing happens before `watch`.
    pub fn start(
        screens: Screens,
        room: Handle,
        turn: impl Fn(f32) + Send + 'static,
        act: impl Fn(Deed) + Send + 'static,
    ) -> std::io::Result<Self> {
        let (tasks, inbox) = mpsc::channel();
        let known = Known::default();
        let learnt = known.clone();
        let thread = std::thread::Builder::new()
            .name("hands".into())
            .spawn(move || work(&inbox, &learnt, act))?;
        let mut hand = Hand::new();
        let mouse = Mouse::start(move |event| {
            let look = |x, y| {
                let (map, at) = screens.find(x, y)?;
                let thing = map.at(at.0, at.1, room.get().recent.len())?;
                let icon = match mouse::desktop_at(x, y)? {
                    Ground::Bare => Some(false),
                    Ground::WithIcons => recall(&known, x, y),
                };
                if icon.is_none() {
                    let _ = tasks.send(Task::LookForIcon(x, y));
                }
                Some(Spot {
                    thing,
                    map,
                    corner: (x - at.0 as i32, y - at.1 as i32),
                    icon,
                })
            };
            let (keep, deed) = hand.feel(event, look);
            match deed {
                Some(Deed::Turn(by)) => turn(by),
                Some(deed) => {
                    let _ = tasks.send(Task::Do(deed, event.x, event.y));
                }
                None => {}
            }
            keep
        })?;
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

fn work(inbox: &mpsc::Receiver<Task>, known: &Known, act: impl Fn(Deed)) {
    // SAFETY: undone below if it succeeded, on the same thread.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let ask = |x, y| {
        let icon = mouse::is_icon(x, y);
        *known.lock().unwrap_or_else(PoisonError::into_inner) = Some((x, y, icon));
        icon
    };
    while let Ok(first) = inbox.recv() {
        // Only the last place matters, as the pointer has left the others.
        let mut place = None;
        for task in std::iter::once(first).chain(inbox.try_iter()) {
            match task {
                Task::LookForIcon(x, y) => place = Some((x, y)),
                Task::Do(deed @ Deed::Click(_), x, y) => {
                    let is_icon = match mouse::desktop_at(x, y) {
                        Some(Ground::Bare) => false,
                        Some(Ground::WithIcons) => recall(known, x, y).unwrap_or_else(|| ask(x, y)),
                        None => true,
                    };
                    if !is_icon {
                        act(deed);
                    }
                }
                Task::Do(deed, ..) => act(deed),
            }
        }
        if let Some((x, y)) = place {
            ask(x, y);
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

    /// A monitor whose corner is at (-1000, 100), with a knob of radius 50 at (200, 200) on it and a
    /// record to its left.
    const KNOB: (i32, i32) = (-800, 300);
    const RECORD: (i32, i32) = (-950, 300);

    fn spot(x: i32, y: i32, icon: Option<bool>) -> Option<Spot> {
        let square = |x: f64, half: f64| {
            vec![
                (x - half, 200.0 - half),
                (x + half, 200.0 - half),
                (x + half, 200.0 + half),
                (x - half, 200.0 + half),
            ]
        };
        let things = [
            (Thing::Knob, square(200.0, 50.0)),
            (Thing::Record, square(50.0, 40.0)),
        ];
        let map = Arc::new(Map::of(&things, Some(((200.0, 200.0), (50.0, 50.0)))));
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
        assert!(is_near(turned(&[(0, -40), (28, -28), (40, 0)]), quarter));
        assert!(is_near(turned(&[(40, 0), (28, -28), (0, -40)]), -quarter));
        // Across the bottom, where the angle jumps from 180 to -180, and far outside of the knob.
        assert!(is_near(turned(&[(28, 28), (0, 40), (-28, 28)]), quarter));
        assert!(is_near(turned(&[(0, -40), (900, -900), (900, 0)]), quarter));
        // Straight across the middle is no turn.
        let across: Vec<_> = (-40..=40).step_by(5).map(|x| (x, 0)).collect();
        assert!(is_near(turned(&across), 0.0));
        assert!(is_near(turned(&[(-40, 1), (40, 0)]), 0.0));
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
        let mut hand = Hand::new();
        let click = Some(Deed::Click(Thing::Record));
        // Windows gets these too, so that the desktop works as always.
        assert_eq!(feel(&mut hand, Kind::Press, RECORD), (false, None));
        let near = (RECORD.0 + 3, RECORD.1 - 2);
        assert_eq!(feel(&mut hand, Kind::Move, near), (false, None));
        assert_eq!(feel(&mut hand, Kind::Release, near), (false, click));
        assert_eq!(feel(&mut hand, Kind::Release, near), (false, None));
        // A selection frame is no click, even if it comes back.
        feel(&mut hand, Kind::Press, RECORD);
        feel(&mut hand, Kind::Move, (RECORD.0 + 30, RECORD.1));
        feel(&mut hand, Kind::Move, RECORD);
        assert_eq!(feel(&mut hand, Kind::Release, RECORD), (false, None));
        // Nor is one that begins elsewhere.
        feel(&mut hand, Kind::Press, (0, 0));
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
        assert!(matches!(deed, Some(Deed::Turn(_))), "{deed:?}");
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

    #[test]
    fn what_is_known_about_icons_holds_only_nearby() {
        let known = Known::default();
        assert_eq!(recall(&known, 5, 5), None);
        *known.lock().expect("known") = Some((5, 5, true));
        assert_eq!(recall(&known, 9, 1), Some(true));
        assert_eq!(recall(&known, 10, 5), None);
    }
}
