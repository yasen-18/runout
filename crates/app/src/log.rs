//! Messages for the console and for `%LOCALAPPDATA%\Runout\log.txt`.
//!
//! Never pass in track titles, artists, web addresses of covers or paths of music files.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use windows::Win32::System::SystemInformation::GetLocalTime;

/// A full log is kept once as `log.old.txt`, so both together take at most twice this.
const MOST_BYTES: u64 = 256 * 1024;
/// One message must not fill the log.
const LONGEST_MESSAGE: usize = 2000;

struct Log {
    path: PathBuf,
    file: File,
    bytes: u64,
    most: u64,
}

static LOG: Mutex<Option<Log>> = Mutex::new(None);

impl Log {
    fn open(folder: &Path, most: u64) -> io::Result<Self> {
        std::fs::create_dir_all(folder)?;
        let path = folder.join("log.txt");
        let file = append_to(&path)?;
        Ok(Self {
            bytes: file.metadata()?.len(),
            path,
            file,
            most,
        })
    }

    fn write(&mut self, line: &str) -> io::Result<()> {
        if self.bytes + line.len() as u64 > self.most {
            self.start_over()?;
        }
        self.file.write_all(line.as_bytes())?;
        self.bytes += line.len() as u64;
        Ok(())
    }

    fn start_over(&mut self) -> io::Result<()> {
        // Someone may have either file open. Then the log is emptied instead of growing.
        if std::fs::rename(&self.path, self.path.with_file_name("log.old.txt")).is_err() {
            self.file.set_len(0)?;
        }
        self.file = append_to(&self.path)?;
        self.bytes = self.file.metadata()?.len();
        Ok(())
    }
}

fn append_to(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

/// Starts writing to the file as well. Without it the console still gets everything.
pub fn open() {
    let opened = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| io::Error::other("LOCALAPPDATA is not set"))
        .and_then(|folder| Log::open(&PathBuf::from(folder).join("Runout"), MOST_BYTES));
    match opened {
        Ok(log) => *LOG.lock().unwrap_or_else(PoisonError::into_inner) = Some(log),
        Err(error) => write(&format!("no log file: {error}")),
    }
}

pub fn write(message: &str) {
    let line = line(message);
    // Nobody may be reading the console.
    let _ = io::stdout().write_all(line.as_bytes());
    keep(&line);
}

/// For what the console shows in another way.
pub fn write_to_file(message: &str) {
    keep(&line(message));
}

fn keep(line: &str) {
    if let Some(log) = &mut *LOG.lock().unwrap_or_else(PoisonError::into_inner) {
        // There is nowhere to report a full disk to.
        let _ = log.write(line);
    }
}

fn line(message: &str) -> String {
    let mut end = message.len().min(LONGEST_MESSAGE);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}  {}\r\n", time(), &message[..end])
}

fn time() -> String {
    // SAFETY: no preconditions.
    let now = unsafe { GetLocalTime() };
    format!(
        "{}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond, now.wMilliseconds
    )
}

/// Records where a panic happened. Not its text, which can quote what was being worked on.
pub fn record_panics() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        let place = panic.location().map(ToString::to_string);
        write(&format!("panic at {}", place.as_deref().unwrap_or("?")));
        usual(panic);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_stays_small_and_keeps_the_newest_lines() {
        let folder = std::env::temp_dir().join(format!("runout-{}-log", std::process::id()));
        let read = |name| std::fs::read_to_string(folder.join(name)).unwrap_or_default();
        let mut log = Log::open(&folder, 100).expect("a log");
        for i in 0..50 {
            log.write(&format!("line {i:04}\n")).expect("written");
            assert!(read("log.txt").len() <= 100);
        }
        assert!(read("log.txt").ends_with("line 0049\n"));
        assert_eq!(read("log.old.txt").len(), 100);

        // The size counts from earlier runs too.
        drop(log);
        let before = read("log.txt").len() as u64;
        let again = Log::open(&folder, 100).expect("a log");
        assert_eq!(again.bytes, before);
        drop(again);
        std::fs::remove_dir_all(&folder).expect("removed");
    }
}
