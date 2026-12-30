//! Decides where a wallpaper window belongs, from a description of Explorer's desktop windows.
//!
//! Pure: `explore` produces the description. The hierarchy is undocumented and has changed
//! between Windows releases, so an unknown shape is an error, never a best guess.

use std::fmt;

use crate::geometry::Rect;

pub const PROGMAN: &str = "Progman";
pub const WORKER: &str = "WorkerW";
pub const ICON_VIEW: &str = "SHELLDLL_DefView";

const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;

/// A window handle as a plain number, so this module needs no Win32 types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowId(pub isize);

impl fmt::Display for WindowId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:X}", self.0)
    }
}

#[derive(Clone, Debug)]
pub struct Node {
    pub id: WindowId,
    pub class: String,
    pub style: u32,
    pub ex_style: u32,
    pub visible: bool,
    pub rect: Rect,
    /// Direct children, topmost first.
    pub children: Vec<Node>,
}

impl Node {
    fn child(&self, class: &str) -> Option<(usize, &Node)> {
        self.children
            .iter()
            .enumerate()
            .find(|(_, child)| child.class == class)
    }
}

#[derive(Clone, Debug)]
pub struct Desktop {
    pub build: u32,
    /// Top-level `Progman` and `WorkerW` windows, topmost first.
    pub windows: Vec<Node>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// 24H2 and later: icons and wallpaper are both children of `Progman`.
    ProgmanWithWorker,
    /// 24H2 and later before `0x052C` has taken effect: `Progman` holds only the icons.
    ProgmanWithoutWorker,
    /// Before 24H2: a separate top-level `WorkerW` sits behind the one holding the icons.
    SeparateWorker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachPlan {
    pub layout: Layout,
    pub parent: WindowId,
    /// The sibling directly above our window; `None` means top of the parent's children.
    pub insert_after: Option<WindowId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    NoProgman,
    Unrecognised(&'static str),
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoProgman => write!(f, "no Progman window (is Explorer running?)"),
            Self::Unrecognised(why) => write!(f, "unrecognised desktop layout: {why}"),
        }
    }
}

impl std::error::Error for PlanError {}

pub fn plan(desktop: &Desktop) -> Result<AttachPlan, PlanError> {
    let progman = desktop
        .windows
        .iter()
        .find(|window| window.class == PROGMAN)
        .ok_or(PlanError::NoProgman)?;

    match progman.child(ICON_VIEW) {
        Some((icon_index, icons)) => plan_inside_progman(progman, icon_index, icons),
        None => plan_separate_worker(desktop, progman),
    }
}

/// Plans from repeated looks at the desktop, because Explorer builds its wallpaper window some
/// time after answering the request for it. Attaching before that could leave ours hidden.
///
/// `wait` pauses between looks and returns false when time is up; the last look then decides.
pub fn plan_when_settled(
    mut look: impl FnMut() -> Desktop,
    mut wait: impl FnMut() -> bool,
) -> Result<AttachPlan, PlanError> {
    loop {
        let plan = plan(&look());
        let settled = plan
            .as_ref()
            .is_ok_and(|plan| plan.layout != Layout::ProgmanWithoutWorker);
        if settled || !wait() {
            return plan;
        }
    }
}

/// Where one of our windows stands among its siblings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Right,
    /// Explorer's wallpaper window is above ours.
    Covered,
    AboveIcons,
    /// Our window or the icons are no longer there.
    Missing,
}

/// `siblings` are the parent's children, topmost first, with their classes.
pub fn order(
    siblings: &[(WindowId, String)],
    insert_after: Option<WindowId>,
    ours: WindowId,
) -> Order {
    let position = |id| siblings.iter().position(|sibling| sibling.0 == id);
    let Some(our_index) = position(ours) else {
        return Order::Missing;
    };
    match insert_after.map(position) {
        Some(None) => return Order::Missing,
        Some(Some(icon_index)) if icon_index > our_index => return Order::AboveIcons,
        _ => {}
    }
    // Other programs' windows are left alone: moving above them could start an endless contest.
    if siblings[..our_index]
        .iter()
        .any(|(_, class)| class == WORKER)
    {
        Order::Covered
    } else {
        Order::Right
    }
}

fn plan_inside_progman(
    progman: &Node,
    icon_index: usize,
    icons: &Node,
) -> Result<AttachPlan, PlanError> {
    let layout = match progman.child(WORKER) {
        Some((worker_index, _)) if worker_index > icon_index => Layout::ProgmanWithWorker,
        Some(_) => {
            return Err(PlanError::Unrecognised(
                "WorkerW is above the icons inside Progman",
            ));
        }
        // Without this style Progman paints the wallpaper itself, over anything placed under
        // the icons, so the same arrangement of windows means something different.
        None if progman.ex_style & WS_EX_NOREDIRECTIONBITMAP != 0 => Layout::ProgmanWithoutWorker,
        None => {
            return Err(PlanError::Unrecognised(
                "icons are in an older Progman that has not been split",
            ));
        }
    };
    Ok(AttachPlan {
        layout,
        parent: progman.id,
        insert_after: Some(icons.id),
    })
}

fn plan_separate_worker(desktop: &Desktop, progman: &Node) -> Result<AttachPlan, PlanError> {
    let holder = desktop
        .windows
        .iter()
        .position(|window| window.class == WORKER && window.child(ICON_VIEW).is_some())
        .ok_or(PlanError::Unrecognised("no window holds the icons"))?;

    // Explorer owns several small hidden WorkerW windows; the wallpaper one spans the desktop.
    let worker = desktop.windows[holder + 1..]
        .iter()
        .find(|window| {
            window.class == WORKER && window.visible && window.rect.contains(&progman.rect)
        })
        .ok_or(PlanError::Unrecognised(
            "no desktop-sized WorkerW behind the icons",
        ))?;
    Ok(AttachPlan {
        layout: Layout::SeparateWorker,
        parent: worker.id,
        insert_after: None,
    })
}

impl fmt::Display for Desktop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Windows build {}", self.build)?;
        for window in &self.windows {
            write_node(f, window, 0)?;
        }
        Ok(())
    }
}

fn write_node(f: &mut fmt::Formatter<'_>, node: &Node, depth: usize) -> fmt::Result {
    let Rect {
        left,
        top,
        right,
        bottom,
    } = node.rect;
    writeln!(
        f,
        "{:indent$}{} {} style={:08X} ex={:08X} {} rect=({left},{top})-({right},{bottom})",
        "",
        node.id,
        node.class,
        node.style,
        node.ex_style,
        if node.visible { "visible" } else { "hidden" },
        indent = depth * 2,
    )?;
    for child in &node.children {
        write_node(f, child, depth + 1)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0, 0, 1920, 1200);

    fn node(id: isize, class: &str, children: Vec<Node>) -> Node {
        Node {
            id: WindowId(id),
            class: class.into(),
            style: 0,
            ex_style: 0,
            visible: true,
            rect: SCREEN,
            children,
        }
    }

    fn new_progman(children: Vec<Node>) -> Node {
        Node {
            ex_style: WS_EX_NOREDIRECTIONBITMAP,
            ..node(1, PROGMAN, children)
        }
    }

    fn desktop(windows: Vec<Node>) -> Desktop {
        Desktop {
            build: 26100,
            windows,
        }
    }

    #[test]
    fn new_layout_goes_between_icons_and_worker() {
        let tree = desktop(vec![new_progman(vec![
            node(2, ICON_VIEW, vec![node(4, "SysListView32", vec![])]),
            node(3, WORKER, vec![]),
        ])]);
        assert_eq!(
            plan(&tree),
            Ok(AttachPlan {
                layout: Layout::ProgmanWithWorker,
                parent: WindowId(1),
                insert_after: Some(WindowId(2)),
            })
        );
    }

    #[test]
    fn new_layout_without_worker_still_goes_under_the_icons() {
        let tree = desktop(vec![new_progman(vec![node(2, ICON_VIEW, vec![])])]);
        assert_eq!(
            plan(&tree),
            Ok(AttachPlan {
                layout: Layout::ProgmanWithoutWorker,
                parent: WindowId(1),
                insert_after: Some(WindowId(2)),
            })
        );
    }

    #[test]
    fn waits_for_a_late_worker() {
        let icons = || node(2, ICON_VIEW, vec![]);
        let mut looks = vec![
            desktop(vec![new_progman(vec![icons(), node(3, WORKER, vec![])])]),
            desktop(vec![new_progman(vec![icons()])]),
            desktop(vec![new_progman(vec![icons()])]),
        ];
        let plan = plan_when_settled(|| looks.pop().expect("a look"), || true);
        assert_eq!(plan.map(|p| p.layout), Ok(Layout::ProgmanWithWorker));

        // Without one, the layout as it is has to do.
        let mut waits = 3;
        let plan = plan_when_settled(
            || desktop(vec![new_progman(vec![icons()])]),
            || {
                waits -= 1;
                waits > 0
            },
        );
        assert_eq!(plan.map(|p| p.layout), Ok(Layout::ProgmanWithoutWorker));
        assert_eq!(waits, 0);
    }

    #[test]
    fn notices_every_wrong_order() {
        let siblings = |classes: &[(isize, &str)]| -> Vec<(WindowId, String)> {
            classes
                .iter()
                .map(|(id, class)| (WindowId(*id), (*class).to_owned()))
                .collect()
        };
        let (icons, ours) = ((2, ICON_VIEW), (9, "RunoutWallpaper"));
        let check =
            |classes: &[(isize, &str)]| order(&siblings(classes), Some(WindowId(2)), WindowId(9));
        assert_eq!(check(&[icons, ours, (3, WORKER)]), Order::Right);
        assert_eq!(check(&[icons, (8, "Other"), ours]), Order::Right);
        assert_eq!(check(&[icons, (3, WORKER), ours]), Order::Covered);
        assert_eq!(check(&[ours, icons, (3, WORKER)]), Order::AboveIcons);
        assert_eq!(check(&[icons, (3, WORKER)]), Order::Missing);
        assert_eq!(check(&[ours, (3, WORKER)]), Order::Missing);
        assert_eq!(order(&siblings(&[ours]), None, WindowId(9)), Order::Right);
    }

    #[test]
    fn older_layout_uses_the_worker_behind_the_icons() {
        let small = Node {
            rect: Rect::new(0, 0, 100, 20),
            ..node(8, WORKER, vec![])
        };
        let hidden = Node {
            visible: false,
            ..node(9, WORKER, vec![])
        };
        let tree = desktop(vec![
            node(7, WORKER, vec![]),
            node(5, WORKER, vec![node(2, ICON_VIEW, vec![])]),
            small,
            hidden,
            node(6, WORKER, vec![]),
            node(1, PROGMAN, vec![]),
        ]);
        assert_eq!(
            plan(&tree),
            Ok(AttachPlan {
                layout: Layout::SeparateWorker,
                parent: WindowId(6),
                insert_after: None,
            })
        );
    }

    #[test]
    fn unknown_layouts_are_errors() {
        let unsplit = desktop(vec![node(1, PROGMAN, vec![node(2, ICON_VIEW, vec![])])]);
        let upside_down = desktop(vec![new_progman(vec![
            node(3, WORKER, vec![]),
            node(2, ICON_VIEW, vec![]),
        ])]);
        let no_icons = desktop(vec![node(1, PROGMAN, vec![]), node(6, WORKER, vec![])]);
        let nothing_behind = desktop(vec![
            node(6, WORKER, vec![]),
            node(5, WORKER, vec![node(2, ICON_VIEW, vec![])]),
            node(1, PROGMAN, vec![]),
        ]);
        for tree in [unsplit, upside_down, no_icons, nothing_behind] {
            assert!(
                matches!(plan(&tree), Err(PlanError::Unrecognised(_))),
                "{tree}"
            );
        }
    }

    #[test]
    fn missing_progman_is_its_own_error() {
        assert_eq!(plan(&desktop(vec![])), Err(PlanError::NoProgman));
    }
}
