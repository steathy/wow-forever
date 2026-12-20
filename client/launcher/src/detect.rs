//! Finds the game folder (the one that holds Wow.exe) and reads the client's version.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetFileVersionInfoSizeW, GetFileVersionInfoW, GetLogicalDrives, VerQueryValueW, VS_FIXEDFILEINFO,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

use crate::winutil::{from_wide, wide, wide_os};

/// `GetDriveTypeW`'s answer for a hard disk.
const DRIVE_FIXED: u32 = 3;

/// A folder counts as the game folder when it holds Wow.exe.
pub fn is_game_dir(dir: &Path) -> bool {
    dir.join("Wow.exe").is_file()
}

/// The folder itself or its `_forever_` folder, whichever holds Wow.exe (as play.ps1's -Client).
pub fn resolve_game_dir(dir: &Path) -> Option<PathBuf> {
    if dir.as_os_str().is_empty() {
        return None;
    }
    [dir.to_path_buf(), dir.join("_forever_")]
        .into_iter()
        .find(|d| is_game_dir(d))
}

/// `<drive>:\Program Files (x86)\World of Warcraft\_forever_` and `<drive>:\World of Warcraft\_forever_`.
pub fn common_folders(drives: &[char]) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for drive in drives {
        folders.push(PathBuf::from(format!(
            r"{drive}:\Program Files (x86)\World of Warcraft\_forever_"
        )));
        folders.push(PathBuf::from(format!(r"{drive}:\World of Warcraft\_forever_")));
    }
    folders
}

/// The registry's folder first (itself or its `_forever_` folder), then the first common folder with Wow.exe.
pub fn find_in(registry: Option<&Path>, common: &[PathBuf]) -> Option<PathBuf> {
    registry
        .and_then(resolve_game_dir)
        .or_else(|| common.iter().find(|d| is_game_dir(d)).cloned())
}

/// The game folder on this PC, if it can be found.
pub fn find() -> Option<PathBuf> {
    find_in(registry_install_path().as_deref(), &common_folders(&fixed_drives()))
}

/// `HKLM\SOFTWARE\WOW6432Node\Blizzard Entertainment\World of Warcraft`, value `InstallPath`.
pub fn registry_install_path() -> Option<PathBuf> {
    let key = wide(r"SOFTWARE\WOW6432Node\Blizzard Entertainment\World of Warcraft");
    let value = wide("InstallPath");
    let mut buf = [0u16; 1024];
    let mut size = std::mem::size_of_val(&buf) as u32; // in bytes
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut size),
        )
    };
    if status.is_err() {
        return None;
    }
    let path = from_wide(&buf);
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

/// The letters of the hard disks (no removable, network or optical drives).
pub fn fixed_drives() -> Vec<char> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1u32 << i) != 0)
        .map(|i| (b'A' + i) as char)
        .filter(|drive| {
            let root = wide(&format!(r"{drive}:\"));
            unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == DRIVE_FIXED }
        })
        .collect()
}

/// The client's version: Wow.exe's `FileVersion` text ("1.60.1.71427"), or its numeric version when the file
/// has no such text. The text comes first because a build number above 65535 does not fit the numeric fields:
/// for 1.60.1.71427 they read 160.1.7142.7.
pub fn client_version(game_dir: &Path) -> Option<String> {
    let exe = game_dir.join("Wow.exe");
    choose_version(file_version_text(&exe), file_version_numbers(&exe))
}

/// The version text when there is one, otherwise the numbers.
pub fn choose_version(text: Option<String>, numbers: Option<String>) -> Option<String> {
    match text.as_deref().map(str::trim) {
        Some(text) if !text.is_empty() => Some(text.to_string()),
        _ => numbers,
    }
}

/// A file's version resource, in a buffer that is aligned for the structures and strings read from it.
fn version_block(file: &Path) -> Option<Vec<u32>> {
    let name = wide_os(file.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(name.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut block = vec![0u32; (size as usize + 3) / 4];
        GetFileVersionInfoW(PCWSTR(name.as_ptr()), 0, size, block.as_mut_ptr() as *mut c_void).ok()?;
        Some(block)
    }
}

/// One value of a version resource: where it is, and its length (in characters for a string, in bytes for
/// anything else).
unsafe fn version_value(block: &[u32], name: &str) -> Option<(*const c_void, usize)> {
    let name = wide(name);
    let mut value: *mut c_void = std::ptr::null_mut();
    let mut len = 0u32;
    let found = VerQueryValueW(
        block.as_ptr() as *const c_void,
        PCWSTR(name.as_ptr()),
        &mut value,
        &mut len,
    );
    if found.as_bool() && !value.is_null() && len > 0 {
        Some((value as *const c_void, len as usize))
    } else {
        None
    }
}

/// A file's numeric version as `a.b.c.d`.
pub fn file_version_numbers(file: &Path) -> Option<String> {
    let block = version_block(file)?;
    unsafe {
        let (value, bytes) = version_value(&block, r"\")?;
        if bytes < std::mem::size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let fixed = &*(value as *const VS_FIXEDFILEINFO);
        Some(format!(
            "{}.{}.{}.{}",
            fixed.dwFileVersionMS >> 16,
            fixed.dwFileVersionMS & 0xFFFF,
            fixed.dwFileVersionLS >> 16,
            fixed.dwFileVersionLS & 0xFFFF
        ))
    }
}

/// A file's `FileVersion` text, as Explorer shows it: from the string table of each language the file lists,
/// then from the usual tables (US English with the Unicode or the Windows code page, and language neutral).
pub fn file_version_text(file: &Path) -> Option<String> {
    let block = version_block(file)?;
    unsafe {
        let mut tables: Vec<String> = Vec::new();
        if let Some((value, bytes)) = version_value(&block, r"\VarFileInfo\Translation") {
            // pairs of 16-bit numbers: language, code page
            let pairs = std::slice::from_raw_parts(value as *const u16, bytes / 2);
            tables.extend(
                pairs
                    .chunks_exact(2)
                    .map(|pair| format!("{:04x}{:04x}", pair[0], pair[1])),
            );
        }
        tables.extend(["040904b0", "040904e4", "04090000"].map(String::from));
        for table in tables {
            let name = format!(r"\StringFileInfo\{table}\FileVersion");
            if let Some((value, characters)) = version_value(&block, &name) {
                let text = from_wide(std::slice::from_raw_parts(value as *const u16, characters));
                if !text.trim().is_empty() {
                    return Some(text.trim().to_string());
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::fs;

    /// A folder tree `<temp>\World of Warcraft\_forever_\Wow.exe`; returns the World of Warcraft folder.
    fn wow_folder(temp: &TempDir) -> PathBuf {
        let wow = temp.path().join("World of Warcraft");
        fs::create_dir_all(wow.join("_forever_")).unwrap();
        fs::write(wow.join("_forever_").join("Wow.exe"), b"not a real exe").unwrap();
        wow
    }

    #[test]
    fn a_folder_counts_when_it_holds_wow_exe() {
        let temp = TempDir::new();
        let wow = wow_folder(&temp);
        assert!(is_game_dir(&wow.join("_forever_")));
        assert!(!is_game_dir(&wow));
        assert!(!is_game_dir(&temp.path().join("missing")));
    }

    #[test]
    fn the_wow_folder_or_its_forever_folder_resolves() {
        let temp = TempDir::new();
        let wow = wow_folder(&temp);
        assert_eq!(resolve_game_dir(&wow), Some(wow.join("_forever_")));
        assert_eq!(resolve_game_dir(&wow.join("_forever_")), Some(wow.join("_forever_")));
        assert_eq!(resolve_game_dir(temp.path()), None);
        assert_eq!(resolve_game_dir(Path::new("")), None);
    }

    #[test]
    fn common_folders_are_the_forever_folders_on_each_fixed_drive() {
        assert_eq!(
            common_folders(&['C', 'D']),
            vec![
                PathBuf::from(r"C:\Program Files (x86)\World of Warcraft\_forever_"),
                PathBuf::from(r"C:\World of Warcraft\_forever_"),
                PathBuf::from(r"D:\Program Files (x86)\World of Warcraft\_forever_"),
                PathBuf::from(r"D:\World of Warcraft\_forever_"),
            ]
        );
    }

    #[test]
    fn the_registry_folder_wins_then_the_common_folders() {
        let (a, b) = (TempDir::new(), TempDir::new());
        let (from_registry, common) = (wow_folder(&a), wow_folder(&b).join("_forever_"));
        let missing = a.path().join("missing");
        let commons = vec![missing.clone(), common.clone()];
        assert_eq!(
            find_in(Some(from_registry.as_path()), &commons),
            Some(from_registry.join("_forever_"))
        );
        assert_eq!(find_in(Some(missing.as_path()), &commons), Some(common.clone()));
        assert_eq!(find_in(None, &commons), Some(common));
        assert_eq!(find_in(None, &[missing]), None);
    }

    #[test]
    fn a_common_folder_must_hold_wow_exe_itself() {
        // the World of Warcraft folder is not a common folder: only its _forever_ folder is
        let temp = TempDir::new();
        let wow = wow_folder(&temp);
        assert_eq!(find_in(None, &[wow]), None);
    }

    fn kernel32() -> PathBuf {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("kernel32.dll")
    }

    #[test]
    fn the_numeric_version_of_a_windows_file_has_four_parts() {
        let version = file_version_numbers(&kernel32()).expect("kernel32.dll has a version");
        let parts: Vec<&str> = version.split('.').collect();
        assert_eq!(parts.len(), 4, "{version}");
        assert!(parts.iter().all(|p| p.parse::<u32>().is_ok()), "{version}");
    }

    #[test]
    fn the_version_text_of_a_windows_file_is_read() {
        // the FileVersion string, as Explorer shows it: "10.0.19041.1 (WinBuild.160101.0800)" or the like
        let text = file_version_text(&kernel32()).expect("kernel32.dll has a FileVersion string");
        assert!(text.starts_with(|c: char| c.is_ascii_digit()), "{text}");
        assert_eq!(text, text.trim());
    }

    #[test]
    fn the_version_text_wins_over_the_numbers() {
        // Wow.exe 1.60.1.71427: the build does not fit a 16-bit field, so its numeric fields read 160.1.7142.7
        let numbers = Some("160.1.7142.7".to_string());
        assert_eq!(
            choose_version(Some("1.60.1.71427".to_string()), numbers.clone()),
            Some("1.60.1.71427".to_string())
        );
        assert_eq!(
            choose_version(Some(" 1.60.1.71427 ".to_string()), None),
            Some("1.60.1.71427".to_string())
        );
        assert_eq!(choose_version(None, numbers.clone()), numbers);
        assert_eq!(choose_version(Some("  ".to_string()), numbers.clone()), numbers); // an empty text is no text
        assert_eq!(choose_version(None, None), None);
    }

    #[test]
    fn a_file_without_version_information_has_none() {
        let temp = TempDir::new();
        let wow = wow_folder(&temp);
        assert_eq!(client_version(&wow.join("_forever_")), None);
        assert_eq!(file_version_text(&temp.path().join("missing.exe")), None);
        assert_eq!(file_version_numbers(&temp.path().join("missing.exe")), None);
    }

    #[test]
    fn the_system_drive_is_a_fixed_drive() {
        let system = std::env::var("SystemRoot")
            .unwrap()
            .to_ascii_uppercase()
            .chars()
            .next()
            .unwrap();
        assert!(fixed_drives().contains(&system));
    }
}
