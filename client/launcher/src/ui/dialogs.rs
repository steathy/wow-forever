//! The system's "choose a folder" and "choose a file" dialogs.
use std::ffi::c_void;
use std::path::PathBuf;

use windows::core::w;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};

pub enum Pick {
    /// A folder (the game folder).
    Folder,
    /// A certificate file (the CA to trust).
    Certificate,
}

/// Shows the dialog over `owner`; `None` when the user cancels (or the dialog cannot be shown).
pub fn pick(owner: HWND, what: Pick) -> Option<PathBuf> {
    unsafe {
        // the dialog is a COM object; COM stays initialised on the window's thread for the launcher's lifetime
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        match what {
            Pick::Folder => {
                let options = dialog.GetOptions().ok()?;
                dialog
                    .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
                    .ok()?;
            }
            Pick::Certificate => {
                let types = [
                    COMDLG_FILTERSPEC {
                        pszName: w!("Certificates"),
                        pszSpec: w!("*.crt;*.cer;*.pem"),
                    },
                    COMDLG_FILTERSPEC {
                        pszName: w!("All files"),
                        pszSpec: w!("*.*"),
                    },
                ];
                dialog.SetFileTypes(&types).ok()?;
            }
        }
        dialog.Show(owner).ok()?; // an error when the user cancels
        let item = dialog.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = PathBuf::from(String::from_utf16_lossy(name.as_wide()));
        CoTaskMemFree(Some(name.0 as *const c_void));
        Some(path)
    }
}
