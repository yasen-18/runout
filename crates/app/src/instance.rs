//! One running copy at a time, and ways to ask it to stop: `--quit`, Ctrl+C or a time limit.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, GetCurrentThreadId, INFINITE, OpenEventW,
    ReleaseMutex, ResetEvent, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_NULL};
use windows::core::{BOOL, HSTRING, Result};

/// How long closing may take before the program is ended by force.
pub const CLOSING_LIMIT: Duration = Duration::from_secs(10);

/// Names of the lock and of the event that asks its owner to stop. Both are per signed-in user.
pub struct Names {
    lock: HSTRING,
    quit: HSTRING,
    /// Of the class of the window that listens to other copies.
    pub tray: String,
}

impl Names {
    /// `None` for the usual copy. Tests use a name of their own, so that they never meet the
    /// user's running copy.
    pub fn new(test: Option<&str>) -> Self {
        let name = test.map_or("Runout".into(), |test| format!("Runout.{test}"));
        Self {
            lock: format!("Local\\{name}.Running").into(),
            quit: format!("Local\\{name}.Quit").into(),
            tray: format!("{name}.Tray"),
        }
    }
}

fn handle(owned: &OwnedHandle) -> HANDLE {
    HANDLE(owned.as_raw_handle())
}

fn owned(handle: HANDLE) -> OwnedHandle {
    // SAFETY: only called with a handle that was just created and has no other owner.
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}

fn lock_named(name: &HSTRING, wait: Duration) -> Result<Option<OwnedHandle>> {
    // SAFETY: the name is a valid string.
    let lock = owned(unsafe { CreateMutexW(None, false, name) }?);
    // SAFETY: the handle is open for the whole call.
    let result = unsafe { WaitForSingleObject(handle(&lock), wait.as_millis() as u32) };
    // Abandoned means the last owner was killed, which leaves nothing to repair.
    Ok([WAIT_OBJECT_0, WAIT_ABANDONED]
        .contains(&result)
        .then_some(lock))
}

/// Held by the running copy. Belongs to the thread that claimed it.
pub struct Instance {
    lock: OwnedHandle,
    quit: OwnedHandle,
}

impl Instance {
    /// `None` if another copy is running.
    pub fn claim(names: &Names) -> Result<Option<Self>> {
        // `--quit` holds the lock for a moment after the old copy has gone.
        let Some(lock) = lock_named(&names.lock, Duration::from_millis(300))? else {
            return Ok(None);
        };
        // SAFETY: the name is a valid string.
        let quit = owned(unsafe { CreateEventW(None, true, false, &names.quit) }?);
        // A `--quit` meant for the previous copy may have kept the event alive.
        // SAFETY: the handle is open.
        unsafe { ResetEvent(handle(&quit)) }?;
        Ok(Some(Self { lock, quit }))
    }

    /// Makes a function that asks this copy to stop, like `--quit` does.
    pub fn stopper(&self) -> Result<impl Fn() + Send + 'static> {
        let quit = self.quit.try_clone().map_err(windows::core::Error::from)?;
        Ok(move || {
            // SAFETY: the function owns the handle.
            let _ = unsafe { SetEvent(handle(&quit)) };
        })
    }

    /// Watches for a reason to stop. Then `stopping` turns true and the calling thread's message
    /// loop is woken. `afterwards` then runs on a thread of its own.
    pub fn watch(
        &self,
        limit: Option<Duration>,
        stopping: &'static AtomicBool,
        afterwards: fn(),
    ) -> Result<()> {
        let quit = self.quit.try_clone().map_err(windows::core::Error::from)?;
        stop_on_ctrl_c(&quit)?;
        // SAFETY: no preconditions.
        let main_thread = unsafe { GetCurrentThreadId() };
        let limit = limit.map_or(INFINITE, |limit| {
            limit.as_millis().min(u128::from(INFINITE - 1)) as u32
        });
        std::thread::spawn(move || {
            // Whatever ends the wait, time, request or error, is a reason to stop.
            // SAFETY: the thread owns the handle.
            unsafe { WaitForSingleObject(handle(&quit), limit) };
            stopping.store(true, Ordering::Release);
            // SAFETY: carries no pointers, and fails harmlessly if the thread has ended.
            let _ = unsafe { PostThreadMessageW(main_thread, WM_NULL, WPARAM(0), LPARAM(0)) };
            afterwards();
        });
        Ok(())
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: the handle is open. Should this be another thread than the one that claimed it,
        // the call only fails, and the end of the process releases the lock.
        let _ = unsafe { ReleaseMutex(handle(&self.lock)) };
    }
}

fn stop_on_ctrl_c(quit: &OwnedHandle) -> Result<()> {
    static QUIT: OnceLock<OwnedHandle> = OnceLock::new();

    unsafe extern "system" fn handler(kind: u32) -> BOOL {
        if let Some(quit) = QUIT.get() {
            // SAFETY: the static keeps the handle open.
            let _ = unsafe { SetEvent(handle(quit)) };
        }
        if kind != CTRL_C_EVENT && kind != CTRL_BREAK_EVENT {
            // The console is closing or the user signs out: Windows ends the program as soon as
            // this returns, so leave the main thread time to clean up.
            std::thread::sleep(CLOSING_LIMIT);
        }
        true.into()
    }

    let _ = QUIT.set(quit.try_clone().map_err(windows::core::Error::from)?);
    // SAFETY: the handler is a plain function that lives as long as the program.
    unsafe { SetConsoleCtrlHandler(Some(handler), true) }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Quit {
    WasNotRunning,
    Closed,
    StillClosing,
}

/// Asks the running copy to stop and waits for it.
pub fn quit_running(names: &Names) -> Result<Quit> {
    // SAFETY: the name is a valid string.
    let Ok(quit) = (unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &names.quit) }) else {
        return Ok(Quit::WasNotRunning);
    };
    let quit = owned(quit);
    // SAFETY: the handle is open.
    unsafe { SetEvent(handle(&quit)) }?;
    let wait = CLOSING_LIMIT + Duration::from_secs(1);
    match lock_named(&names.lock, wait)? {
        Some(lock) => {
            // SAFETY: this thread has just been given the lock.
            unsafe { ReleaseMutex(handle(&lock)) }?;
            Ok(Quit::Closed)
        }
        None => Ok(Quit::StillClosing),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn one_copy_runs_until_asked_to_stop() {
        static STOPPING: AtomicBool = AtomicBool::new(false);
        let names = Names::new(Some("UnitTest"));
        assert_eq!(quit_running(&names), Ok(Quit::WasNotRunning));

        let (claimed, ready) = std::sync::mpsc::channel();
        let first = std::thread::spawn(move || {
            let names = Names::new(Some("UnitTest"));
            let instance = Instance::claim(&names)
                .expect("no error")
                .expect("the lock");
            instance.watch(None, &STOPPING, || {}).expect("watching");
            claimed.send(()).expect("test waits");
            while !STOPPING.load(Ordering::Acquire) {
                runout_desktop::win::pump(None, 5000);
            }
        });
        ready.recv().expect("claimed");
        assert!(Instance::claim(&names).expect("no error").is_none());
        assert!(!STOPPING.load(Ordering::Acquire));

        let asked = Instant::now();
        assert_eq!(quit_running(&names), Ok(Quit::Closed));
        assert!(
            asked.elapsed() < Duration::from_secs(2),
            "the wait was not cut short"
        );
        first.join().expect("first copy");
        // The request was for the first copy only, and the lock is free again.
        let second = Instance::claim(&names)
            .expect("no error")
            .expect("the lock");
        // SAFETY: the handle is open.
        let asked = unsafe { WaitForSingleObject(handle(&second.quit), 0) };
        assert_ne!(asked, WAIT_OBJECT_0);
    }
}
