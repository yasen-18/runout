//! Talking to someone who started the program without a console.

use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_ICONERROR, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND, MB_YESNO, MESSAGEBOX_RESULT,
    MESSAGEBOX_STYLE, MessageBoxW,
};
use windows::core::{HSTRING, w};

/// Windows gives this program no console of its own. With this, options typed in a terminal are
/// answered there. Only for those: closing that terminal also ends the program.
pub fn use_callers_console() {
    // Fails when there is none, for example in a shortcut. Then there is nobody to tell.
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

pub fn stop_running_one() -> bool {
    show(
        "Runout is already on your desktop.\n\nStop it?",
        MB_YESNO | MB_ICONQUESTION,
    ) == IDYES
}

pub fn tell_problem(problem: &str) {
    show(problem, MB_OK | MB_ICONERROR);
}

fn show(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            w!("Runout"),
            style | MB_SETFOREGROUND,
        )
    }
}
