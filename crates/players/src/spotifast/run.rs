//! Finds Spotifast and runs its `now-playing` command without a console window.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, Read};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_NO_MORE_FILES, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, WaitForSingleObject};
use windows::core::Owned;

use super::parse::{self, NowPlaying, ParseError};

const EXE_NAME: &str = "spotifast.exe";

/// Real output is one line. The cap keeps a misbehaving program from filling memory.
const MAX_OUTPUT_BYTES: u64 = 64 * 1024;

/// How soon a running call notices that the app is closing.
const STOP_CHECK_INTERVAL: Duration = Duration::from_millis(50);

/// The configured path, then the installer's location, then PATH.
pub fn find_exe(configured: Option<&Path>) -> Option<PathBuf> {
    find_exe_in(
        configured,
        std::env::var_os("LOCALAPPDATA"),
        std::env::var_os("PATH"),
    )
}

fn find_exe_in(
    configured: Option<&Path>,
    local_app_data: Option<OsString>,
    path_variable: Option<OsString>,
) -> Option<PathBuf> {
    let installed = local_app_data.map(|folder| {
        Path::new(&folder)
            .join(r"Programs\Spotifast")
            .join(EXE_NAME)
    });
    let on_path = path_variable.iter().flat_map(std::env::split_paths);
    configured
        .map(Path::to_path_buf)
        .into_iter()
        .chain(installed)
        .chain(on_path.map(|folder| folder.join(EXE_NAME)))
        // A relative PATH entry would pick up whatever sits in the current folder.
        .find(|candidate| candidate.is_absolute() && candidate.is_file())
}

/// Whether any process was started from a file with this name.
pub fn is_process_running(image_name: &OsStr) -> windows::core::Result<bool> {
    let wanted = image_name.to_string_lossy().to_lowercase();
    // SAFETY: the call takes no pointers, and the returned handle is ours alone to close.
    let snapshot = unsafe { Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: the snapshot handle is open and `entry` has its size filled in.
    let mut step = unsafe { Process32FirstW(*snapshot, &mut entry) };
    loop {
        match step {
            Ok(()) => {}
            Err(error) if error.code() == ERROR_NO_MORE_FILES.to_hresult() => return Ok(false),
            Err(error) => return Err(error),
        }
        let name = &entry.szExeFile;
        let length = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        if String::from_utf16_lossy(&name[..length]).to_lowercase() == wanted {
            return Ok(true);
        }
        // SAFETY: as for `Process32FirstW` above.
        step = unsafe { Process32NextW(*snapshot, &mut entry) };
    }
}

#[derive(Debug)]
pub enum RunError {
    Start(io::Error),
    /// Killed after taking too long.
    TimedOut,
    /// Killed because the app is closing.
    Cancelled,
    /// Spotifast's way of saying that it is not running.
    Failed(Option<i32>),
    /// The output could not be read, was too long, or was not UTF-8.
    Unreadable,
    Parse(ParseError),
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start(error) => write!(f, "could not start: {error}"),
            Self::TimedOut => write!(f, "timed out"),
            Self::Cancelled => write!(f, "cancelled"),
            Self::Failed(Some(code)) => write!(f, "exit code {code}"),
            Self::Failed(None) => write!(f, "ended without an exit code"),
            Self::Unreadable => write!(f, "unreadable output"),
            Self::Parse(error) => write!(f, "{error}"),
        }
    }
}

/// Asks once, blocking for at most about `timeout`.
pub fn now_playing(
    exe: &Path,
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<NowPlaying, RunError> {
    let output = run(exe, &["now-playing", "--raw"], timeout, stop)?;
    let text = std::str::from_utf8(&output).map_err(|_| RunError::Unreadable)?;
    parse::parse(text).map_err(RunError::Parse)
}

/// Runs the program once with these arguments and returns what it prints.
pub fn run(
    exe: &Path,
    arguments: &[&str],
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<Vec<u8>, RunError> {
    let deadline = Instant::now() + timeout;
    let mut child = Command::new(exe)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .map_err(RunError::Start)?;

    let result = collect(&mut child, deadline, stop);
    if result.is_err() {
        // Only ever our own child. Killing one that has already ended does nothing.
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn collect(child: &mut Child, deadline: Instant, stop: &AtomicBool) -> Result<Vec<u8>, RunError> {
    let stdout = child.stdout.take().ok_or(RunError::Unreadable)?;
    // Reading blocks, so it gets its own thread, which ends when the child's output closes.
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut output = Vec::new();
        let result = stdout
            .take(MAX_OUTPUT_BYTES + 1)
            .read_to_end(&mut output)
            .map(|_| output);
        let _ = sender.send(result);
    });

    wait_for_exit(child, deadline, stop)?;
    let status = child.wait().map_err(|_| RunError::Unreadable)?;
    if !status.success() {
        return Err(RunError::Failed(status.code()));
    }
    // The pipe can outlive the child if the child passed it on, so this wait needs a limit too.
    let remaining = deadline.saturating_duration_since(Instant::now());
    match receiver.recv_timeout(remaining.max(STOP_CHECK_INTERVAL)) {
        Ok(Ok(output)) if output.len() as u64 <= MAX_OUTPUT_BYTES => Ok(output),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(RunError::TimedOut),
        _ => Err(RunError::Unreadable),
    }
}

fn wait_for_exit(child: &Child, deadline: Instant, stop: &AtomicBool) -> Result<(), RunError> {
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(RunError::Cancelled);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(RunError::TimedOut);
        }
        // Rounded up so the last wait before the deadline is not a busy loop of zero-length ones.
        let slice = remaining.min(STOP_CHECK_INTERVAL).as_millis() as u32 + 1;
        // SAFETY: `child` keeps its process handle open for the duration of the call.
        let wait = unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), slice) };
        if wait == WAIT_OBJECT_0 {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_in_order_and_skips_what_does_not_exist() {
        let root = std::env::temp_dir().join(format!("runout-find-exe-{}", std::process::id()));
        let place = |relative: &str| {
            let file = root.join(relative);
            std::fs::create_dir_all(file.parent().expect("has a parent")).expect("create folder");
            std::fs::write(&file, b"").expect("create file");
            file
        };
        let configured = place(r"custom\my-spotifast.exe");
        let installed = place(r"local\Programs\Spotifast\spotifast.exe");
        let on_path = place(r"tools\spotifast.exe");
        let local = Some(root.join("local").into_os_string());
        let path =
            std::env::join_paths([PathBuf::from("."), root.join("empty"), root.join("tools")]).ok();

        let find =
            |configured: Option<&Path>, local: &Option<OsString>, path: &Option<OsString>| {
                find_exe_in(configured, local.clone(), path.clone())
            };
        assert_eq!(find(Some(&configured), &local, &path), Some(configured));
        let missing = root.join("missing.exe");
        assert_eq!(find(Some(&missing), &local, &path), Some(installed));
        assert_eq!(find(None, &None, &path), Some(on_path));
        assert_eq!(find(None, &None, &None), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn finds_running_processes_by_file_name() {
        let own = std::env::current_exe().expect("own path");
        let own_name = own.file_name().expect("own name").to_ascii_uppercase();
        assert!(is_process_running(&own_name).expect("process list"));
        assert!(!is_process_running(OsStr::new("no-such-program.exe")).expect("process list"));
    }
}
