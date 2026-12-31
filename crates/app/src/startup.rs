//! Start with Windows: one value under the user's own `Run` key.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::core::{HSTRING, Result, w};

const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
/// Where Task Manager and Settings note that the user switched a program's start off.
const APPROVED: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
const VALUE: &str = "Runout";

pub struct Startup {
    run: HSTRING,
    approved: HSTRING,
    /// `None` for a copy that is not installed: its place may change or vanish any time.
    command: Option<String>,
}

impl Startup {
    pub fn new(program: &Path) -> Self {
        let installed = std::env::var_os("LOCALAPPDATA")
            .map(|folder| PathBuf::from(folder).join("Programs\\Runout\\runout.exe"))
            .is_some_and(|installed| is_same_path(&installed, program));
        Self {
            run: RUN.into(),
            approved: APPROVED.into(),
            command: installed.then(|| command(program)),
        }
    }

    pub fn is_possible(&self) -> bool {
        self.command.is_some()
    }

    pub fn is_on(&self) -> bool {
        let Some(command) = &self.command else {
            return false;
        };
        self.read_run().is_some_and(|value| value == *command) && !self.is_switched_off()
    }

    /// Does nothing for a copy that is not installed.
    pub fn set(&self, on: bool) -> Result<()> {
        let Some(command) = &self.command else {
            return Ok(());
        };
        // Without this Windows would go on skipping the program.
        delete(&self.approved)?;
        if !on {
            return delete(&self.run);
        }
        let value = HSTRING::from(command.as_str());
        // With the closing zero.
        let bytes = (value.len() + 1) * 2;
        // SAFETY: an HSTRING ends in a zero, so `bytes` can be read from it.
        let result = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &self.run,
                &HSTRING::from(VALUE),
                REG_SZ.0,
                Some(value.as_ptr().cast()),
                bytes as u32,
            )
        };
        result.ok()
    }

    fn read_run(&self) -> Option<String> {
        let mut text = [0u16; 1024];
        let mut bytes = size_of_val(&text) as u32;
        // SAFETY: the buffer is as large as `bytes` says, and Windows ends the text with a zero.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &self.run,
                &HSTRING::from(VALUE),
                RRF_RT_REG_SZ,
                None,
                Some(text.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        result.is_ok().then(|| {
            let length = (bytes as usize / 2).saturating_sub(1);
            String::from_utf16_lossy(&text[..length])
        })
    }

    fn is_switched_off(&self) -> bool {
        // An odd first byte means off.
        let mut note = [0u8; 12];
        let mut bytes = note.len() as u32;
        // SAFETY: the buffer is as large as `bytes` says.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &self.approved,
                w!("Runout"),
                RRF_RT_REG_BINARY,
                None,
                Some(note.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        result.is_ok() && note[0] % 2 == 1
    }
}

fn delete(key: &HSTRING) -> Result<()> {
    // SAFETY: both names are valid strings.
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, &HSTRING::from(VALUE)) } {
        WIN32_ERROR(0) | ERROR_FILE_NOT_FOUND => Ok(()),
        error => error.ok(),
    }
}

fn command(program: &Path) -> String {
    format!("\"{}\" --at-sign-in", program.display())
}

fn is_same_path(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{REG_BINARY, RegDeleteTreeW};

    /// A key of one test alone, because tests run side by side. Removed at the end, also when the test fails.
    struct Key(String);

    impl Key {
        fn new(test: &str) -> Self {
            Self(format!(
                "Software\\RunoutTest-{}-{test}",
                std::process::id()
            ))
        }

        fn startup(&self, program: Option<&str>) -> Startup {
            Startup {
                run: format!("{}\\Run", self.0).into(),
                approved: format!("{}\\Approved", self.0).into(),
                command: program.map(|program| command(Path::new(program))),
            }
        }
    }

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: a key only this test uses.
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&self.0)) };
        }
    }

    #[test]
    fn is_written_and_removed_under_a_key_of_the_test() {
        let key = Key::new("written");
        let ours = key.startup(Some("C:\\Some Folder\\runout.exe"));
        assert!(ours.is_possible() && !ours.is_on());
        ours.set(false).expect("nothing to remove is fine");
        ours.set(true).expect("written");
        assert!(ours.is_on());
        assert_eq!(
            ours.read_run().as_deref(),
            Some("\"C:\\Some Folder\\runout.exe\" --at-sign-in")
        );
        // A value for a copy elsewhere does not start this one.
        assert!(!key.startup(Some("D:\\runout.exe")).is_on());

        // Switched off in Task Manager, and on again here.
        let note = [3u8, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
        // SAFETY: the data is as long as stated.
        let result = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &ours.approved,
                &HSTRING::from(VALUE),
                REG_BINARY.0,
                Some(note.as_ptr().cast()),
                note.len() as u32,
            )
        };
        result.ok().expect("written");
        assert!(!ours.is_on());
        ours.set(true).expect("written");
        assert!(ours.is_on());

        ours.set(false).expect("removed");
        assert!(!ours.is_on() && ours.read_run().is_none());
    }

    #[test]
    fn only_the_installed_copy_can_start_with_windows() {
        let key = Key::new("elsewhere");
        let elsewhere = key.startup(None);
        elsewhere.set(true).expect("nothing to do");
        assert!(!elsewhere.is_possible() && !elsewhere.is_on());
        assert!(elsewhere.read_run().is_none());

        let test_program = std::env::current_exe().expect("a path");
        assert!(!Startup::new(&test_program).is_possible());
        let folder = std::env::var_os("LOCALAPPDATA").expect("set by Windows");
        let installed = PathBuf::from(folder).join("programs\\runout\\RUNOUT.exe");
        assert!(Startup::new(&installed).is_possible());
    }
}
