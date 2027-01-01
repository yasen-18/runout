//! What the user has chosen, kept in `settings.json`.

use std::fs;
use std::io;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use runout_players::Choice;
use runout_scene::{Framing, Ink, SceneKind};
use windows::Data::Json::{JsonObject, JsonValue, JsonValueType};
use windows::core::HSTRING;

use crate::log;

/// Dragging the size slider makes many changes; only the last one is worth writing.
const QUIET_BEFORE_SAVING: Duration = Duration::from_millis(500);

/// Another program, such as a backup, may hold the file for a moment.
const PAUSE_BETWEEN_TRIES: Duration = Duration::from_millis(100);
const TRIES: u32 = 10;
/// Until the next attempt to save if all of these failed.
const PAUSE_AFTER_FAILURE: Duration = Duration::from_secs(10);

pub const SIZES: RangeInclusive<f32> = 0.5..=1.5;
pub const LYRICS_SIZES: RangeInclusive<f32> = 0.2..=2.0;
/// Never quite invisible, or it would look as if the lyrics were broken.
pub const TRANSPARENCIES: RangeInclusive<f32> = 0.0..=0.9;
pub const SHIFTS: RangeInclusive<f32> = -0.5..=0.5;
/// In degrees.
pub const TILTS: RangeInclusive<f32> = -60.0..=60.0;
/// In seconds.
pub const DELAYS: RangeInclusive<f32> = -3.0..=3.0;

/// The players the user can choose between.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Player {
    #[default]
    Automatic,
    Spotify,
    Spotifast,
    WindowsMedia,
}

impl From<Player> for Choice {
    fn from(player: Player) -> Self {
        match player {
            Player::Automatic => Choice::Auto,
            Player::Spotify => Choice::Spotify,
            Player::Spotifast => Choice::Spotifast,
            Player::WindowsMedia => Choice::MediaSessions,
        }
    }
}

/// What the user wants to see.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scene {
    /// The same room by day and in the evening, as it is outside.
    #[default]
    ByTime,
    Always(SceneKind),
}

impl Scene {
    pub fn now(self, is_day: bool) -> SceneKind {
        match self {
            Scene::ByTime if is_day => SceneKind::Day,
            Scene::ByTime => SceneKind::Evening,
            Scene::Always(scene) => scene,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lyrics {
    pub on: bool,
    pub size: f32,
    pub transparency: f32,
    /// How far from the usual place, in shares of the screen, to the right and down.
    pub across: f32,
    pub down: f32,
    /// In degrees. Positive leans the top away from the eye.
    pub tilt: f32,
    pub ink: Ink,
    /// Also show the lines before and after the one being sung.
    pub neighbours: bool,
    /// In seconds. Positive shows the lines later.
    pub delay: f32,
}

impl Default for Lyrics {
    fn default() -> Self {
        Self {
            on: false,
            size: 1.0,
            transparency: 0.4,
            across: 0.0,
            down: 0.0,
            tilt: 20.0,
            ink: Ink::default(),
            neighbours: false,
            delay: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub scene: Scene,
    pub framing: Framing,
    pub background: bool,
    /// Used only without background.
    pub size: f32,
    pub show_text: bool,
    pub hide_cover_while_paused: bool,
    pub photo: Option<PathBuf>,
    /// Things on the desktop can be clicked and turned.
    pub controls: bool,
    /// Only in the file: the user switches it by clicking on it.
    pub lamp: bool,
    pub lyrics: Lyrics,
    pub player: Player,
    /// Only in the file: Spotifast is normally found by itself.
    pub spotifast: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scene: Scene::default(),
            framing: Framing::default(),
            background: true,
            size: 1.0,
            show_text: true,
            hide_cover_while_paused: false,
            photo: None,
            controls: true,
            lamp: true,
            lyrics: Lyrics::default(),
            player: Player::default(),
            spotifast: None,
        }
    }
}

// The words in the file. They must stay readable by later versions.
const SCENES: [(&str, Scene); 4] = [
    ("by-time", Scene::ByTime),
    ("day", Scene::Always(SceneKind::Day)),
    ("evening", Scene::Always(SceneKind::Evening)),
    ("turntable", Scene::Always(SceneKind::Turntable)),
];
const FRAMINGS: [(&str, Framing); 3] = [
    ("wide", Framing::Wide),
    ("mid", Framing::Mid),
    ("close", Framing::Close),
];
const PLAYERS: [(&str, Player); 4] = [
    ("automatic", Player::Automatic),
    ("spotify", Player::Spotify),
    ("spotifast", Player::Spotifast),
    ("windows-media", Player::WindowsMedia),
];

const INKS: [(&str, Ink); 3] = [
    ("automatic", Ink::Automatic),
    ("light", Ink::Light),
    ("dark", Ink::Dark),
];

fn value_of<T: Copy>(words: &[(&str, T)], word: &str) -> Option<T> {
    let known = words.iter().find(|(known, _)| *known == word)?;
    Some(known.1)
}

fn word_for<T: PartialEq>(words: &[(&'static str, T)], value: &T) -> &'static str {
    let known = words.iter().find(|(_, known)| known == value);
    known.map_or("", |(word, _)| word)
}

/// The fields of the file. Each is `None` if it is missing or of another type.
struct Fields(JsonObject);

impl Fields {
    fn get(&self, name: &str, kind: JsonValueType) -> Option<JsonValue> {
        let value = self.0.GetNamedValue(&HSTRING::from(name)).ok()?;
        (value.ValueType() == Ok(kind)).then_some(value)
    }

    fn text(&self, name: &str) -> Option<String> {
        let value = self.get(name, JsonValueType::String)?;
        Some(value.GetString().ok()?.to_string_lossy())
    }

    fn number(&self, name: &str) -> Option<f64> {
        self.get(name, JsonValueType::Number)?.GetNumber().ok()
    }

    fn truth(&self, name: &str) -> Option<bool> {
        self.get(name, JsonValueType::Boolean)?.GetBoolean().ok()
    }

    fn path(&self, name: &str) -> Option<PathBuf> {
        let path = PathBuf::from(self.text(name)?);
        path.is_absolute().then_some(path)
    }
}

fn text_json(text: &str) -> windows::core::Result<JsonValue> {
    JsonValue::CreateStringValue(&HSTRING::from(text))
}

fn path_json(path: Option<&PathBuf>) -> windows::core::Result<JsonValue> {
    match path.and_then(|path| path.to_str()) {
        Some(path) => text_json(path),
        None => JsonValue::CreateNullValue(),
    }
}

impl Settings {
    /// Whatever cannot be used is replaced by the usual setting, each on its own.
    pub fn from_json(text: &str) -> Self {
        // Editors may put a mark in front of the text.
        let text = text.trim_start_matches('\u{feff}');
        let usual = Self::default();
        let Ok(fields) = JsonObject::Parse(&HSTRING::from(text)).map(Fields) else {
            return usual;
        };
        let word = |name| fields.text(name).unwrap_or_default();
        let truth = |name, usual| fields.truth(name).unwrap_or(usual);
        let number = |name, range: RangeInclusive<f32>, usual| {
            let number = fields.number(name).map(|number| number as f32);
            number
                .filter(|number| range.contains(number))
                .unwrap_or(usual)
        };
        Self {
            scene: value_of(&SCENES, &word("scene")).unwrap_or(usual.scene),
            framing: value_of(&FRAMINGS, &word("framing")).unwrap_or(usual.framing),
            background: truth("background", usual.background),
            size: number("size", SIZES, usual.size),
            show_text: truth("show_text", usual.show_text),
            hide_cover_while_paused: truth(
                "hide_cover_while_paused",
                usual.hide_cover_while_paused,
            ),
            photo: fields.path("photo"),
            controls: truth("controls", usual.controls),
            lamp: truth("lamp", usual.lamp),
            lyrics: Lyrics {
                on: truth("lyrics", usual.lyrics.on),
                size: number("lyrics_size", LYRICS_SIZES, usual.lyrics.size),
                transparency: number(
                    "lyrics_transparency",
                    TRANSPARENCIES,
                    usual.lyrics.transparency,
                ),
                across: number("lyrics_across", SHIFTS, usual.lyrics.across),
                down: number("lyrics_down", SHIFTS, usual.lyrics.down),
                tilt: number("lyrics_tilt", TILTS, usual.lyrics.tilt),
                ink: value_of(&INKS, &word("lyrics_colour")).unwrap_or(usual.lyrics.ink),
                neighbours: truth("lyrics_neighbours", usual.lyrics.neighbours),
                delay: number("lyrics_delay", DELAYS, usual.lyrics.delay),
            },
            player: value_of(&PLAYERS, &word("player")).unwrap_or(usual.player),
            spotifast: fields.path("spotifast"),
        }
    }

    pub fn to_json(&self) -> windows::core::Result<String> {
        let truth = JsonValue::CreateBooleanValue;
        // Whole percents, as in the window. A plain f32 would be written with stray digits.
        let number =
            |value: f32| JsonValue::CreateNumberValue(f64::from((value * 100.0).round()) / 100.0);
        let lyrics = &self.lyrics;
        let fields = [
            ("scene", text_json(word_for(&SCENES, &self.scene))?),
            ("framing", text_json(word_for(&FRAMINGS, &self.framing))?),
            ("background", truth(self.background)?),
            ("size", number(self.size)?),
            ("show_text", truth(self.show_text)?),
            (
                "hide_cover_while_paused",
                truth(self.hide_cover_while_paused)?,
            ),
            ("photo", path_json(self.photo.as_ref())?),
            ("controls", truth(self.controls)?),
            ("lamp", truth(self.lamp)?),
            ("lyrics", truth(lyrics.on)?),
            ("lyrics_size", number(lyrics.size)?),
            ("lyrics_transparency", number(lyrics.transparency)?),
            ("lyrics_across", number(lyrics.across)?),
            ("lyrics_down", number(lyrics.down)?),
            ("lyrics_tilt", number(lyrics.tilt)?),
            ("lyrics_colour", text_json(word_for(&INKS, &lyrics.ink))?),
            ("lyrics_neighbours", truth(lyrics.neighbours)?),
            ("lyrics_delay", number(lyrics.delay)?),
            ("player", text_json(word_for(&PLAYERS, &self.player))?),
            ("spotifast", path_json(self.spotifast.as_ref())?),
        ];
        let mut lines = Vec::new();
        for (name, value) in fields {
            lines.push(format!("  \"{name}\": {}", value.Stringify()?));
        }
        Ok(format!("{{\n{}\n}}\n", lines.join(",\n")))
    }
}

/// `%LOCALAPPDATA%\Runout\settings.json`
pub fn usual_path() -> Option<PathBuf> {
    let folder = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(folder).join("Runout").join("settings.json"))
}

type Listener = Box<dyn Fn() + Send>;

struct Shared {
    settings: Mutex<Settings>,
    listeners: Mutex<Vec<Listener>>,
    changed: mpsc::Sender<Request>,
}

enum Request {
    Save,
    Finish,
}

/// The settings, shared by all threads.
#[derive(Clone)]
pub struct Store(Arc<Shared>);

impl Store {
    /// Settings that are not kept in a file.
    pub fn unsaved(settings: Settings) -> Self {
        Self::new(settings, mpsc::channel().0)
    }

    fn new(settings: Settings, changed: mpsc::Sender<Request>) -> Self {
        Self(Arc::new(Shared {
            settings: Mutex::new(settings),
            listeners: Mutex::default(),
            changed,
        }))
    }

    pub fn get(&self) -> Settings {
        lock(&self.0.settings).clone()
    }

    /// Tells the listeners and saves, unless `change` leaves everything as it was.
    pub fn change(&self, change: impl FnOnce(&mut Settings)) {
        {
            let mut settings = lock(&self.0.settings);
            let before = settings.clone();
            change(&mut settings);
            if *settings == before {
                return;
            }
        }
        let _ = self.0.changed.send(Request::Save);
        for listener in &*lock(&self.0.listeners) {
            listener();
        }
    }

    /// `listener` runs after every change, on the thread that made it, so it must be quick. It
    /// must not change settings itself.
    pub fn listen(&self, listener: impl Fn() + Send + 'static) {
        lock(&self.0.listeners).push(Box::new(listener));
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes the settings a moment after the last change, and when dropped.
pub struct Saver {
    changed: mpsc::Sender<Request>,
    thread: Option<JoinHandle<()>>,
}

/// Reads the settings. Also says whether there were none yet; then the file is made.
pub fn open(path: PathBuf) -> io::Result<(Store, Saver, bool)> {
    let read = patiently(|| fs::read(&path));
    let is_first = matches!(&read, Err(error) if error.kind() == io::ErrorKind::NotFound);
    let mut unread = false;
    let settings = match read {
        Ok(bytes) => Settings::from_json(&String::from_utf8_lossy(&bytes)),
        Err(error) => {
            if !is_first {
                log::write(&format!("cannot read the settings: {:?}", error.kind()));
                unread = true;
            }
            Settings::default()
        }
    };
    let (changed, requests) = mpsc::channel();
    let store = Store::new(settings, changed.clone());
    if is_first {
        let _ = changed.send(Request::Save);
    }
    let settings = store.clone();
    let thread = std::thread::Builder::new()
        .name("saver".into())
        .spawn(move || save_changes(&path, &settings, &requests, unread))?;
    let saver = Saver {
        changed,
        thread: Some(thread),
    };
    Ok((store, saver, is_first))
}

impl Drop for Saver {
    fn drop(&mut self) {
        let _ = self.changed.send(Request::Finish);
        if let Some(thread) = self.thread.take() {
            // A panic has already been logged.
            let _ = thread.join();
        }
    }
}

/// `unread`: the file holds settings that could not be read, so it is put aside, not replaced.
fn save_changes(path: &Path, store: &Store, requests: &mpsc::Receiver<Request>, mut unread: bool) {
    // Whether the last attempt failed.
    let mut unsaved = false;
    loop {
        let request = if unsaved {
            requests.recv_timeout(PAUSE_AFTER_FAILURE)
        } else {
            requests.recv().map_err(RecvTimeoutError::from)
        };
        let ended = match request {
            Ok(Request::Save) => loop {
                match requests.recv_timeout(QUIET_BEFORE_SAVING) {
                    Ok(Request::Save) => {}
                    Err(RecvTimeoutError::Timeout) => break false,
                    Ok(Request::Finish) | Err(RecvTimeoutError::Disconnected) => break true,
                }
            },
            Err(RecvTimeoutError::Timeout) => false,
            Ok(Request::Finish) | Err(RecvTimeoutError::Disconnected) if unsaved => true,
            Ok(Request::Finish) | Err(RecvTimeoutError::Disconnected) => return,
        };
        let written = store.get().to_json().map_err(io::Error::from);
        let written = written.and_then(|text| {
            if unread {
                patiently(|| put_aside(path))?;
                unread = false;
            }
            patiently(|| write(path, &text))
        });
        if let Err(error) = &written
            && !unsaved
        {
            log::write(&format!("cannot save the settings: {:?}", error.kind()));
        }
        unsaved = written.is_err();
        if ended {
            return;
        }
    }
}

/// Tries again for about a second, unless there is no such file.
fn patiently<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for _ in 1..TRIES {
        match attempt() {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                std::thread::sleep(PAUSE_BETWEEN_TRIES);
            }
            result => return result,
        }
    }
    attempt()
}

fn put_aside(path: &Path) -> io::Result<()> {
    match fs::rename(path, path.with_extension("json.old")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Readers find the old file or the new one, never half of it.
fn write(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let new = path.with_extension("json.new");
    let mut file = fs::File::create(&new)?;
    io::Write::write_all(&mut file, text.as_bytes())?;
    // Otherwise a power cut could leave the new name on an empty file.
    file.sync_all()?;
    drop(file);
    fs::rename(&new, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn unusual() -> Settings {
        Settings {
            scene: Scene::Always(SceneKind::Turntable),
            framing: Framing::Close,
            background: false,
            size: 0.85,
            show_text: false,
            hide_cover_while_paused: true,
            photo: Some("C:\\Pictures\\Ёлка 1.jpg".into()),
            controls: false,
            lamp: false,
            lyrics: Lyrics {
                on: true,
                size: 1.35,
                transparency: 0.4,
                across: -0.22,
                down: 0.13,
                tilt: -15.0,
                ink: Ink::Dark,
                neighbours: true,
                delay: -1.2,
            },
            player: Player::WindowsMedia,
            spotifast: Some("D:\\spotifast.exe".into()),
        }
    }

    fn json(settings: &Settings) -> String {
        settings.to_json().expect("text")
    }

    #[test]
    fn everything_survives_the_file() {
        for settings in [Settings::default(), unusual()] {
            assert_eq!(Settings::from_json(&json(&settings)), settings);
        }
        for (_, scene) in SCENES {
            for (_, framing) in FRAMINGS {
                for (_, player) in PLAYERS {
                    let settings = Settings {
                        scene,
                        framing,
                        player,
                        ..unusual()
                    };
                    assert_eq!(Settings::from_json(&json(&settings)), settings);
                }
            }
        }
    }

    /// Puts `value` in the place of one field's value.
    fn with(lines: &str, name: &str, value: &str) -> String {
        let start = format!("  \"{name}\": ");
        let changed = lines.lines().map(|line| match line.strip_prefix(&start) {
            Some(rest) => {
                let comma = if rest.ends_with(',') { "," } else { "" };
                format!("{start}{value}{comma}")
            }
            None => line.to_string(),
        });
        changed.collect::<Vec<_>>().join("\n")
    }

    type Copy = fn(&mut Settings, &Settings);

    #[test]
    fn each_bad_value_falls_back_alone() {
        let usual = Settings::default();
        let cases: [(&str, Copy); 20] = [
            ("scene", |to, from| to.scene = from.scene),
            ("framing", |to, from| to.framing = from.framing),
            ("background", |to, from| to.background = from.background),
            ("size", |to, from| to.size = from.size),
            ("show_text", |to, from| to.show_text = from.show_text),
            ("hide_cover_while_paused", |to, from| {
                to.hide_cover_while_paused = from.hide_cover_while_paused;
            }),
            ("photo", |to, from| to.photo.clone_from(&from.photo)),
            ("controls", |to, from| to.controls = from.controls),
            ("lamp", |to, from| to.lamp = from.lamp),
            ("lyrics", |to, from| to.lyrics.on = from.lyrics.on),
            ("lyrics_size", |to, from| {
                to.lyrics.size = from.lyrics.size;
            }),
            ("lyrics_transparency", |to, from| {
                to.lyrics.transparency = from.lyrics.transparency;
            }),
            ("lyrics_across", |to, from| {
                to.lyrics.across = from.lyrics.across;
            }),
            ("lyrics_down", |to, from| {
                to.lyrics.down = from.lyrics.down;
            }),
            ("lyrics_tilt", |to, from| {
                to.lyrics.tilt = from.lyrics.tilt;
            }),
            ("lyrics_colour", |to, from| {
                to.lyrics.ink = from.lyrics.ink;
            }),
            ("lyrics_neighbours", |to, from| {
                to.lyrics.neighbours = from.lyrics.neighbours;
            }),
            ("lyrics_delay", |to, from| {
                to.lyrics.delay = from.lyrics.delay;
            }),
            ("player", |to, from| to.player = from.player),
            ("spotifast", |to, from| {
                to.spotifast.clone_from(&from.spotifast);
            }),
        ];
        for (name, reset) in cases {
            let mut expected = unusual();
            reset(&mut expected, &usual);
            for bad in ["null", "\"nonsense\"", "-700", "1e300", "[{}]", "{}"] {
                let text = with(&json(&unusual()), name, bad);
                assert!(text.contains(bad), "{name} is not in the file");
                assert_eq!(Settings::from_json(&text), expected, "{name}: {bad}");
            }
        }
    }

    #[test]
    fn a_damaged_file_gives_the_usual_settings() {
        let whole = json(&unusual());
        for text in ["", "[]", "null", "\0\0\0", &whole[..whole.len() / 2]] {
            assert_eq!(Settings::from_json(text), Settings::default(), "{text}");
        }
        assert_eq!(Settings::from_json(&format!("\u{feff}{whole}")), unusual());
        // From a later version.
        let more = whole.replacen('{', "{\"smell\": true,", 1);
        assert_eq!(Settings::from_json(&more), unusual());
    }

    #[test]
    fn changes_are_told_at_once_and_saved_soon() {
        let folder = std::env::temp_dir().join(format!("runout-{}-settings", std::process::id()));
        let path = folder.join("settings.json");
        let on_disk = || fs::read_to_string(&path).map(|text| Settings::from_json(&text));

        let (store, saver, is_first) = open(path.clone()).expect("opened");
        assert!(is_first);
        let told = Arc::new(AtomicU32::new(0));
        let counter = told.clone();
        store.listen(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        store.change(|settings| settings.size = 0.7);
        store.change(|settings| settings.size = 0.7);
        assert_eq!(told.load(Ordering::SeqCst), 1);
        assert!(on_disk().is_err(), "written too early");
        std::thread::sleep(QUIET_BEFORE_SAVING * 2);
        assert_eq!(on_disk().expect("saved").size, 0.7);
        // The last change is not lost when the program ends right after it.
        store.change(|settings| *settings = unusual());
        drop(saver);
        assert_eq!(on_disk().expect("saved"), unusual());
        assert!(!folder.join("settings.json.new").exists());

        let (store, _saver, is_first) = open(path.clone()).expect("opened");
        assert!(!is_first);
        assert_eq!(store.get(), unusual());
        drop(_saver);
        fs::remove_dir_all(&folder).expect("removed");
    }

    /// Opens the file so that nobody else can, as some backup programs do.
    fn hold(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        let mut options = fs::OpenOptions::new();
        options.read(true).share_mode(0).open(path).expect("held")
    }

    #[test]
    fn settings_that_cannot_be_read_are_not_lost() {
        let folder = std::env::temp_dir().join(format!("runout-{}-held", std::process::id()));
        let path = folder.join("settings.json");
        fs::create_dir_all(&folder).expect("folder");
        fs::write(&path, json(&unusual())).expect("written");
        let read = |path: &Path| fs::read_to_string(path).map(|text| Settings::from_json(&text));

        // Held for a moment: nothing is lost.
        let held = hold(&path);
        let release = std::thread::spawn(move || {
            std::thread::sleep(PAUSE_BETWEEN_TRIES * 2);
            drop(held);
        });
        let (store, saver, _) = open(path.clone()).expect("opened");
        assert_eq!(store.get(), unusual());
        release.join().expect("released");
        drop(saver);

        // Held for long: the old file is put aside before the first change is saved.
        let held = hold(&path);
        let (store, saver, is_first) = open(path.clone()).expect("opened");
        assert!(!is_first);
        assert_eq!(store.get(), Settings::default());
        drop(held);
        store.change(|settings| settings.size = 0.7);
        drop(saver);
        assert_eq!(read(&path).expect("saved").size, 0.7);
        let old = path.with_extension("json.old");
        assert_eq!(read(&old).expect("put aside"), unusual());

        // Held while a change is saved: that is made up for at the end.
        let (store, saver, _) = open(path.clone()).expect("opened");
        let held = hold(&path);
        store.change(|settings| settings.size = 0.9);
        std::thread::sleep(QUIET_BEFORE_SAVING + PAUSE_BETWEEN_TRIES * (TRIES + 5));
        drop(held);
        assert_eq!(read(&path).expect("the old ones").size, 0.7);
        drop(saver);
        assert_eq!(read(&path).expect("saved").size, 0.9);
        fs::remove_dir_all(&folder).expect("removed");
    }
}
