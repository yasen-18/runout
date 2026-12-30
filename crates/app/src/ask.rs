//! Talking to someone who started the program without a console.

use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW};
use windows::core::{HSTRING, w};

/// Windows gives this program no console of its own. With this, options typed in a terminal are
/// answered there. Only for those: closing that terminal also ends the program.
pub fn use_callers_console() {
    // Fails when there is none, for example in a shortcut. Then there is nobody to tell.
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

pub fn tell_problem(problem: &str) {
    // SAFETY: the strings outlive the call.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(problem),
            w!("Runout"),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        )
    };
}
