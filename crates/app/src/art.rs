//! Fetches and unpacks covers, away from the render thread.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use runout_players::Art;
use runout_scene::Picture;

use crate::web;

/// Longest side of a cover in memory. The room never shows one larger.
const LONGEST_SIDE: u32 = 1024;
/// For local files. Album scans can be larger than what the web serves.
const MOST_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Skipping through tracks quickly must not pile up slow downloads.
const MOST_AT_ONCE: usize = 4;

/// The texts go to the log, so they never name the track, address or file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Trying again would give the same result.
    Permanent(String),
    Temporary(String),
}

/// Loads covers, each on a thread of its own, because one slow server must not hold up the next.
#[derive(Default)]
pub struct Loader {
    running: Arc<AtomicUsize>,
    latest: Arc<AtomicBool>,
}

impl Loader {
    /// Gives up on the cover asked for before, whose `done` is then not called any more, and calls
    /// `done` with the result of this one. The same cover can be asked for twice in a row, and an
    /// answer from the first time would pass for one from the second.
    pub fn load(
        &mut self,
        art: Art,
        done: impl FnOnce(Art, Result<Arc<Picture>, Failure>) + Send + 'static,
    ) {
        self.cancel();
        self.latest = Arc::default();
        let cancelled = self.latest.clone();
        let running = self.running.clone();
        if running.fetch_add(1, Ordering::AcqRel) >= MOST_AT_ONCE {
            running.fetch_sub(1, Ordering::AcqRel);
            return done(art, Err(Failure::Temporary("too many downloads".into())));
        }
        std::thread::spawn(move || {
            let result = load(&art, &cancelled).map(Arc::new);
            running.fetch_sub(1, Ordering::AcqRel);
            if !cancelled.load(Ordering::Acquire) {
                done(art, result);
            }
        });
    }

    fn cancel(&self) {
        self.latest.store(true, Ordering::Release);
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn load(art: &Art, cancelled: &AtomicBool) -> Result<Picture, Failure> {
    match art {
        Art::None => Err(Failure::Permanent("no cover".into())),
        Art::Embedded(file) => decode(file),
        Art::Branded(file) => {
            runout_scene::image::decode_branded(file, LONGEST_SIDE).map_err(unreadable)
        }
        Art::LocalFile(path) => decode(&read(path)?),
        Art::Web(address) => decode(&web::get(address, cancelled)?),
    }
}

fn decode(file: &[u8]) -> Result<Picture, Failure> {
    runout_scene::image::decode(file, LONGEST_SIDE).map_err(unreadable)
}

fn unreadable(error: runout_scene::Error) -> Failure {
    Failure::Permanent(format!("cannot read the picture: {error}"))
}

fn read(path: &Path) -> Result<Vec<u8>, Failure> {
    let failed = |error: std::io::Error| {
        Failure::Permanent(format!("cannot read the file: {:?}", error.kind()))
    };
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(failed)?
        .take(MOST_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    if bytes.len() as u64 > MOST_FILE_BYTES {
        return Err(Failure::Permanent("the file is too large".into()));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn loaded(art: Art) -> Result<Arc<Picture>, Failure> {
        let (sender, receiver) = mpsc::channel();
        // Dropping it would cancel.
        let mut loader = Loader::default();
        loader.load(art.clone(), move |back, result| {
            let _ = sender.send((back, result));
        });
        let (back, result) = receiver
            .recv_timeout(Duration::from_secs(10))
            .expect("an answer");
        assert_eq!(back, art);
        result
    }

    #[test]
    fn local_and_embedded_covers_are_unpacked_and_shrunk() {
        let name = format!("runout-{}-cover.png", std::process::id());
        let path = std::env::temp_dir().join(name);
        let pixels = [30, 20, 10, 255].repeat(1500 * 1500);
        runout_scene::image::save_png(&path, (1500, 1500), &pixels).expect("written");
        let bytes = std::fs::read(&path).expect("read back");
        let results = [Art::LocalFile(path.clone()), Art::Embedded(bytes.into())].map(loaded);
        std::fs::remove_file(&path).expect("removed");
        for result in results {
            let picture = result.expect("a picture");
            assert_eq!(picture.size(), (1024, 1024));
            assert_eq!(picture.pixels()[..4], [10, 20, 30, 255]);
        }
    }

    #[test]
    fn a_cover_given_up_on_does_not_answer() {
        let name = format!("runout-{}-slow.png", std::process::id());
        let path = std::env::temp_dir().join(name);
        // Large, so that it is still being unpacked when the next one is asked for.
        let pixels = [30, 20, 10, 255].repeat(2000 * 2000);
        runout_scene::image::save_png(&path, (2000, 2000), &pixels).expect("written");
        let art = Art::LocalFile(path.clone());
        let (sender, answers) = mpsc::channel();
        let mut loader = Loader::default();
        for time in 1..=2 {
            let sender = sender.clone();
            loader.load(art.clone(), move |_, result| {
                let _ = sender.send((time, result.is_ok()));
            });
        }
        drop(sender);
        let answers: Vec<_> = answers.iter().collect();
        std::fs::remove_file(&path).expect("removed");
        assert_eq!(answers, [(2, true)]);
    }

    #[test]
    fn failures_do_not_name_the_file() {
        let missing = Art::LocalFile("C:\\no such folder\\My Song.jpg".into());
        for art in [missing, Art::Embedded(b"My Song"[..].into())] {
            let Err(Failure::Permanent(text)) = loaded(art) else {
                panic!("not a permanent failure")
            };
            assert!(!text.contains("Song"), "{text}");
        }
    }
}
