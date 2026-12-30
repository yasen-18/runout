//! What the director, the tray and the settings window know of each other.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use runout_players::SourceId;
use runout_scene::Picture;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::settings::Store;
use crate::startup::Startup;

/// Sent to the settings window when something it shows has changed.
pub const WM_CHANGED: u32 = WM_APP + 1;
/// Sent to the settings window to bring it to the front.
pub const WM_COME_FORWARD: u32 = WM_APP + 2;

#[derive(Clone, Debug, Default)]
pub struct Playing {
    /// `None` if no player has anything. The last track is then still given.
    pub source: Option<String>,
    pub title: String,
    pub artist: String,
    /// Also while the desktop hides it.
    pub cover: Option<Arc<Picture>>,
    /// The user's photo cannot be read.
    pub photo_failed: bool,
}

impl PartialEq for Playing {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
            && self.title == other.title
            && self.artist == other.artist
            && self.cover.as_ref().map(Arc::as_ptr) == other.cover.as_ref().map(Arc::as_ptr)
            && self.photo_failed == other.photo_failed
    }
}

pub struct Board {
    pub store: Store,
    pub startup: Startup,
    pub assets: PathBuf,
    playing: Mutex<Playing>,
    /// The settings window's handle while it is open, otherwise 0.
    window: AtomicIsize,
}

impl Board {
    pub fn new(store: Store, startup: Startup, assets: PathBuf) -> Arc<Self> {
        let board = Arc::new(Self {
            store,
            startup,
            assets,
            playing: Mutex::default(),
            window: AtomicIsize::new(0),
        });
        // Weak, because the store is part of the board.
        let weak = Arc::downgrade(&board);
        board.store.listen(move || {
            if let Some(board) = weak.upgrade() {
                board.tell_window(WM_CHANGED);
            }
        });
        board
    }

    pub fn playing(&self) -> Playing {
        self.playing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn set_playing(&self, playing: Playing) {
        {
            let mut current = self.playing.lock().unwrap_or_else(PoisonError::into_inner);
            if *current == playing {
                return;
            }
            *current = playing;
        }
        self.tell_window(WM_CHANGED);
    }

    pub fn set_window(&self, window: Option<HWND>) {
        let handle = window.map_or(0, |window| window.0 as isize);
        self.window.store(handle, Ordering::Release);
    }

    pub fn tell_window(&self, message: u32) {
        let handle = self.window.load(Ordering::Acquire);
        if handle != 0 {
            let window = HWND(handle as *mut c_void);
            // SAFETY: carries no pointers, and fails harmlessly if the window has just closed.
            let _ = unsafe { PostMessageW(Some(window), message, WPARAM(0), LPARAM(0)) };
        }
    }
}

/// The player's name as people know it. Media sessions only report an app ID, such as
/// `chrome.exe`, `Maker.Player_8wekyb3d8bbwe!App` or `C:\Folder\player.exe`.
pub fn player_name(source: &SourceId) -> String {
    let id = match source {
        SourceId::Spotifast => return "Spotifast".into(),
        SourceId::MediaSession(id) => id,
    };
    let name = match id.split_once('!') {
        Some((_, app)) if !app.eq_ignore_ascii_case("app") => app,
        Some((package, _)) => {
            let full_name = package.split('_').next().unwrap_or(package);
            full_name.rsplit('.').next().unwrap_or(full_name)
        }
        None => id.rsplit(['\\', '/']).next().unwrap_or(id),
    };
    let name = match name
        .len()
        .checked_sub(4)
        .and_then(|at| name.split_at_checked(at))
    {
        Some((stem, end)) if end.eq_ignore_ascii_case(".exe") => stem,
        _ => name,
    };
    let mut letters = name.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => "another app".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn players_have_readable_names() {
        for (id, name) in [
            ("chrome.exe", "Chrome"),
            ("C:\\Program Files\\Foo\\foobar2000.EXE", "Foobar2000"),
            (
                "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
                "Microsoft.ZuneMusic",
            ),
            ("SomeoneAB.Music_zpdnekdrzrea0!Spotify", "Spotify"),
            ("Maker.TunePlayer_8wekyb3d8bbwe!App", "TunePlayer"),
            ("éé", "Éé"),
            ("", "another app"),
        ] {
            assert_eq!(player_name(&SourceId::MediaSession(id.into())), name);
        }
        assert_eq!(player_name(&SourceId::Spotifast), "Spotifast");
    }
}
