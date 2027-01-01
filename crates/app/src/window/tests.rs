//! With real windows, but beside all screens and never in front.

use std::path::Path;
use std::time::{Duration, Instant};

use runout_desktop::metrics::Usage;
use runout_scene::{Framing, Ink};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationLegacyIAccessiblePattern,
    IUIAutomationRangeValuePattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern,
    IUIAutomationValuePattern, UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId,
    UIA_LegacyIAccessiblePatternId, UIA_RadioButtonControlTypeId, UIA_RangeValuePatternId,
    UIA_SelectionItemPatternId, UIA_SliderControlTypeId, UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    IsWindowEnabled, VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    PM_REMOVE, PeekMessageW, PostMessageW, WM_KEYDOWN, WM_KEYUP,
};

use super::*;
use crate::settings::{Player, Settings, Store};
use crate::startup::Startup;

fn board(settings: Settings) -> Arc<Board> {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    Board::new(
        Store::unsaved(settings),
        Startup::new(Path::new("")),
        assets,
    )
}

fn open(board: &Arc<Board>, dpi: u32) -> Box<Window> {
    // SAFETY: this thread belongs to the test and ends with it.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let opening = Opening {
        out_of_sight: true,
        dpi: Some(dpi),
    };
    let window = Window::open(board.clone(), opening).expect("a window");
    board.set_window(Some(window.handle.get()));
    window
}

impl Window {
    fn settle(&self) {
        let mut message = MSG::default();
        // SAFETY: a valid out-parameter.
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            self.pass_on(&message);
        }
    }

    /// As if the key was pressed while this window is in front. Nothing is sent to Windows.
    fn press(&self, key: VIRTUAL_KEY) {
        // SAFETY: posts to the control of this thread that has the keyboard.
        unsafe {
            for message in [WM_KEYDOWN, WM_KEYUP] {
                let key = WPARAM(key.0 as usize);
                let up = if message == WM_KEYUP { 3 << 30 } else { 0 };
                PostMessageW(Some(GetFocus()), message, key, LPARAM(up | 1)).expect("posted");
            }
        }
        self.settle();
    }

    fn focus(&self) -> Option<Action> {
        // SAFETY: no preconditions.
        Some(self.control(unsafe { GetFocus() })?.action)
    }

    fn is_enabled(&self, action: Action) -> bool {
        let i = self.controls.iter().position(|c| c.action == action);
        let handle = self.handles.borrow()[i.expect("a control")];
        // SAFETY: our own control.
        unsafe { IsWindowEnabled(handle) }.as_bool()
    }
}

#[test]
fn everything_can_be_done_from_the_keyboard() {
    let evening = Scene::Always(SceneKind::Evening);
    let board = board(Settings {
        scene: evening,
        ..Settings::default()
    });
    let window = open(&board, 96);
    let settings = || board.store.get();
    // SAFETY: our own window.
    unsafe { SetFocus(Some(window.handle.get())) }.expect("the keyboard");
    assert_eq!(window.focus(), Some(Action::Scene(evening)));
    assert!(!window.is_enabled(Action::Size) && window.is_enabled(Action::Framing(Framing::Mid)));

    window.press(VK_RIGHT);
    assert_eq!(settings().scene, Scene::Always(SceneKind::Turntable));
    assert!(!window.is_enabled(Action::Framing(Framing::Mid)));
    // Around to the first.
    window.press(VK_DOWN);
    assert_eq!(settings().scene, Scene::ByTime);

    window.press(VK_TAB);
    assert_eq!(window.focus(), Some(Action::Framing(Framing::Wide)));
    window.press(VK_RIGHT);
    assert_eq!(settings().framing, Framing::Mid);

    window.press(VK_TAB);
    assert_eq!(window.focus(), Some(Action::HideBackground));
    window.press(VK_SPACE);
    assert!(!settings().background && window.is_enabled(Action::Size));
    window.press(VK_TAB);
    assert_eq!(window.focus(), Some(Action::Size));
    window.press(VK_RIGHT);
    assert_eq!(settings().size, 1.05);

    window.press(VK_TAB);
    window.press(VK_RETURN);
    assert!(!settings().show_text);
    window.press(VK_TAB);
    window.press(VK_SPACE);
    assert!(settings().hide_cover_while_paused);
    window.press(VK_TAB);
    assert_eq!(window.focus(), Some(Action::ChoosePhoto));
    // Removing a photo is not possible here.
    window.press(VK_TAB);
    assert_eq!(window.focus(), Some(Action::Controls));
    window.press(VK_SPACE);
    assert!(!settings().controls);
    window.press(VK_TAB);
    assert_eq!(window.focus(), Some(Action::Lyrics));
    assert!(!window.is_enabled(Action::LyricsSize));
    window.press(VK_SPACE);
    assert!(settings().lyrics.on && window.is_enabled(Action::LyricsSize));
    let mut lyrics = settings().lyrics;
    for _ in 0..5 {
        window.press(VK_TAB);
        window.press(VK_RIGHT);
    }
    (lyrics.size, lyrics.transparency, lyrics.across, lyrics.down) = (1.05, 0.45, 0.02, 0.02);
    lyrics.tilt = 25.0;
    window.press(VK_TAB);
    window.press(VK_RIGHT);
    lyrics.ink = Ink::Light;
    window.press(VK_TAB);
    window.press(VK_SPACE);
    lyrics.neighbours = true;
    window.press(VK_TAB);
    window.press(VK_RIGHT);
    lyrics.delay = 0.1;
    assert_eq!(settings().lyrics, lyrics);
    // Starting with Windows is not possible either, so it goes around.
    window.press(VK_TAB);
    assert_eq!(window.focus(), Some(Action::Player(Player::Automatic)));
    window.press(VK_RIGHT);
    assert_eq!(settings().player, Player::Spotify);

    // Changes from elsewhere, such as the menu, arrive as well.
    board
        .store
        .change(|settings| settings.photo = Some("C:\\a.png".into()));
    window.settle();
    assert!(window.is_enabled(Action::ClearPhoto));
    window.focus_on(Action::ClearPhoto);
    window.press(VK_SPACE);
    assert_eq!(settings().photo, None);
    assert_eq!(window.focus(), Some(Action::ChoosePhoto));

    window.press(VK_ESCAPE);
    assert!(window.handle.get().is_invalid(), "still open");
}

/// Asks like a screen reader, from another thread, while the window goes on working.
fn ask<T: Send + 'static>(
    window: &Window,
    question: impl FnOnce(&IUIAutomation) -> Result<T> + Send + 'static,
) -> T {
    let reader = std::thread::spawn(move || {
        // SAFETY: plain COM calls, on a thread of its own that ends right after.
        let reader = unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?
        };
        question(&reader)
    });
    while !reader.is_finished() {
        window.settle();
        std::thread::sleep(Duration::from_millis(1));
    }
    let answer = reader.join().expect("the reader's thread");
    answer.expect("an answer")
}

fn element(reader: &IUIAutomation, handle: isize) -> Result<IUIAutomationElement> {
    // SAFETY: a stale handle is refused.
    unsafe { reader.ElementFromHandle(HWND(handle as *mut c_void)) }
}

#[derive(Debug, PartialEq)]
struct Told {
    kind: i32,
    name: String,
    is_on: Option<bool>,
    /// The words for where a slider is, for newer and for older readers.
    value: Option<String>,
    older_value: Option<String>,
}

fn told(part: &IUIAutomationElement) -> Result<Told> {
    // SAFETY: plain COM calls on live objects.
    unsafe {
        let toggle: Result<IUIAutomationTogglePattern> =
            part.GetCurrentPatternAs(UIA_TogglePatternId);
        let choice: Result<IUIAutomationSelectionItemPattern> =
            part.GetCurrentPatternAs(UIA_SelectionItemPatternId);
        let is_on = match (toggle, choice) {
            (Ok(toggle), _) => Some(toggle.CurrentToggleState()?.0 == 1),
            (_, Ok(choice)) => Some(choice.CurrentIsSelected()?.as_bool()),
            _ => None,
        };
        let value: Result<IUIAutomationValuePattern> = part.GetCurrentPatternAs(UIA_ValuePatternId);
        let older: IUIAutomationLegacyIAccessiblePattern =
            part.GetCurrentPatternAs(UIA_LegacyIAccessiblePatternId)?;
        let older = older.CurrentValue()?.to_string();
        Ok(Told {
            kind: part.CurrentControlType()?.0,
            name: part.CurrentName()?.to_string(),
            is_on,
            value: value
                .ok()
                .map(|value| value.CurrentValue())
                .transpose()?
                .map(|value| value.to_string()),
            older_value: (!older.is_empty()).then_some(older),
        })
    }
}

#[test]
fn screen_readers_know_every_control() {
    let board = board(Settings::default());
    let window = open(&board, 96);
    let handles = window.handles.borrow().clone();
    let handles: Vec<_> = handles.iter().map(|handle| handle.0 as isize).collect();
    let whole = window.handle.get().0 as isize;
    let (title, answers) = ask(&window, move |reader| {
        // SAFETY: a plain COM call on a live object.
        let title = unsafe { element(reader, whole)?.CurrentName() }?.to_string();
        let answers = handles
            .iter()
            .map(|handle| told(&element(reader, *handle)?));
        Ok((title, answers.collect::<Result<Vec<_>>>()?))
    });
    assert_eq!(title, "Runout");
    let shown = window.shown.borrow();
    for (control, answer) in window.controls.iter().zip(answers) {
        let (kind, has_state) = match control.kind {
            Kind::Radio | Kind::Card => (UIA_RadioButtonControlTypeId, true),
            Kind::Switch => (UIA_CheckBoxControlTypeId, true),
            Kind::Button => (UIA_ButtonControlTypeId, false),
            Kind::Slider => (UIA_SliderControlTypeId, false),
        };
        let value =
            (control.kind == Kind::Slider).then(|| sliders::text(&shown.settings, control.action));
        let wanted = Told {
            kind: kind.0,
            name: control.name.into(),
            is_on: has_state.then(|| shown.is_on(control.action)),
            value: value.clone(),
            older_value: value,
        };
        assert_eq!(answer, wanted);
    }
}

#[test]
fn helpers_can_move_a_slider_and_hear_its_new_value() {
    let mut settings = Settings::default();
    settings.lyrics.on = true;
    let board = board(settings);
    let window = open(&board, 96);
    let tilt = |i: &Control| i.action == Action::LyricsTilt;
    let i = window.controls.iter().position(tilt).expect("a control");
    let slider = window.handles.borrow()[i].0 as isize;
    // By the place of the knob, as programs for speaking to the computer do it.
    let (place, after) = ask(&window, move |reader| {
        let part = element(reader, slider)?;
        // SAFETY: plain COM calls on live objects.
        unsafe {
            let range: IUIAutomationRangeValuePattern =
                part.GetCurrentPatternAs(UIA_RangeValuePatternId)?;
            range.SetValue(50.0)?;
            Ok((range.CurrentValue()?, told(&part)?))
        }
    });
    assert_eq!((place, board.store.get().lyrics.tilt), (50.0, 0.0));
    let upright = Some("Upright".to_string());
    assert_eq!((after.value, after.older_value), (upright.clone(), upright));
    // By the words.
    let (nonsense, after) = ask(&window, move |reader| {
        let part = element(reader, slider)?;
        // SAFETY: plain COM calls on live objects.
        unsafe {
            let words: IUIAutomationValuePattern = part.GetCurrentPatternAs(UIA_ValuePatternId)?;
            let nonsense = words.SetValue(&"sideways".into());
            words.SetValue(&"35° back".into())?;
            Ok((nonsense, told(&part)?))
        }
    });
    assert!(nonsense.is_err());
    assert_eq!(board.store.get().lyrics.tilt, 35.0);
    let back = Some("35° back".to_string());
    assert_eq!((after.value, after.older_value), (back.clone(), back));
}

#[test]
fn a_window_that_does_not_fit_scrolls_to_the_keyboard() {
    let board = board(Settings::default());
    // Too large for any screen.
    let window = open(&board, 96 * 8);
    let visible = window.visible();
    assert!(visible < HEIGHT);
    window.focus_on(Action::ChoosePhoto);
    window.reveal(window.handles.borrow()[window.controls.len() - 3]);
    let scroll = window.scroll.get();
    let photo = layout::Row::Photo.area();
    assert!(scroll > 0.0 && photo.bottom() <= scroll + visible + 0.5);
    send(window.handle.get(), WM_VSCROLL, SB_TOP.0 as usize, 0);
    assert_eq!(window.scroll.get(), 0.0);
    let notch_down = (-120i16 as u16 as usize) << 16;
    send(window.handle.get(), WM_MOUSEWHEEL, notch_down, 0);
    assert!(window.scroll.get() > 0.0);
    send(window.handle.get(), WM_VSCROLL, SB_BOTTOM.0 as usize, 0);
    assert_eq!(window.scroll.get(), layout::most_scroll(visible));
}

/// `cargo test --release -p runout memory -- --ignored --nocapture`
#[test]
#[ignore = "for measuring"]
fn memory_of_the_open_and_the_closed_window() {
    let board = board(Settings::default());
    board.set_playing(picture::invented());
    let report = |what: &str| {
        let usage = Usage::now();
        let mb = |bytes: usize| bytes as f64 / 1e6;
        // SAFETY: no preconditions.
        let handles = unsafe {
            [GR_GDIOBJECTS, GR_USEROBJECTS].map(|kind| GetGuiResources(GetCurrentProcess(), kind))
        };
        println!(
            "{what}: {:.1} MB private, {:.1} MB working set, {handles:?} drawing and window handles",
            mb(usage.private_bytes),
            mb(usage.working_set)
        );
    };
    report("before");
    for round in 1..=40 {
        let for_window = board.clone();
        let thread = std::thread::spawn(move || {
            let opening = Opening {
                out_of_sight: true,
                dpi: Some(144),
            };
            run(for_window, opening);
        });
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(400) {
            std::thread::sleep(Duration::from_millis(100));
            // As if the size slider was being moved.
            board.store.change(|settings| {
                settings.background = false;
                settings.size = if settings.size > 1.0 { 0.9 } else { 1.1 };
            });
        }
        report(&format!("open {round}"));
        board.tell_window(WM_CLOSE);
        thread.join().expect("the window's thread");
        report(&format!("closed {round}"));
    }
}
