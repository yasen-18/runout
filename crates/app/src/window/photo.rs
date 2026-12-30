//! Asks for a picture file with the Windows file dialog.

use std::path::PathBuf;

use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
};
use windows::core::{HRESULT, Result, w};

/// `None` if the user changed their mind. Handles the window's messages until then.
pub fn choose(owner: HWND) -> Result<Option<PathBuf>> {
    let pictures = COMDLG_FILTERSPEC {
        pszName: w!("Pictures"),
        pszSpec: w!("*.jpg;*.jpeg;*.png;*.webp;*.heic;*.avif;*.bmp;*.gif;*.tif;*.tiff"),
    };
    // SAFETY: the thread has COM; all structures outlive their calls; the name is copied before it is
    // given back.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetTitle(w!("Choose a photo for the frame"))?;
        dialog.SetFileTypes(&[pictures])?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST)?;
        match dialog.Show(Some(owner)) {
            Err(error) if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => {
                return Ok(None);
            }
            result => result?,
        }
        let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = name.to_hstring().to_os_string();
        CoTaskMemFree(Some(name.0.cast()));
        Ok(Some(path.into()))
    }
}
