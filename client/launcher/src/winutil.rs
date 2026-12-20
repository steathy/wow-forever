//! Small helpers shared by the modules that call Win32.

use std::ffi::{c_void, OsStr};
use std::fs;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_MORE_DATA;
use windows::Win32::System::Registry::{RegGetValueW, HKEY, RRF_RT_REG_SZ};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

/// UTF-16 with a terminating zero, for `PCWSTR` parameters. Keep the vector alive while the pointer is used.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// As `wide`, for paths.
pub fn wide_os(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// The text up to the first zero (or the whole buffer).
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// The Windows error number inside an HRESULT of the form `0x8007xxxx` (`HRESULT_FROM_WIN32`); any other value is
/// returned as it is.
pub fn win32_code(hresult: i32) -> i32 {
    if (hresult as u32) & 0xFFFF_0000 == 0x8007_0000 {
        hresult & 0xFFFF
    } else {
        hresult
    }
}

/// A `windows` call's error as an `io::Error` that carries the Windows error number, so that it prints Windows' own
/// text and "(os error N)".
pub fn io_error(error: &windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(win32_code(error.code().0))
}

/// The System32 folder, from `GetSystemDirectoryW` (it never fails in practice; the fallback is fixed too). Not from
/// `%SystemRoot%`: the elevated helper inherits the user's environment variables, which the user can set.
pub fn system_directory() -> PathBuf {
    let mut buf = [0u16; 1024];
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if len == 0 || len >= buf.len() {
        return PathBuf::from(r"C:\Windows\System32");
    }
    PathBuf::from(from_wide(&buf[..len]))
}

/// Writes `bytes` to `<path>.tmp` beside `path`, then renames it over `path`, so that `path` is never left half
/// written. On failure the temporary file is removed and `path` is as it was.
pub fn write_replacing(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = PathBuf::from(temp);
    let result = fs::write(&temp, bytes).and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// A string value of the registry, or `None` when it does not exist or is not a string. `RRF_RT_REG_SZ` also
/// returns a `REG_EXPAND_SZ` value, expanded (measured on Windows 10, 2026-12-20). A value longer than the first
/// buffer is read again with the size Windows reports.
pub fn reg_string(root: HKEY, key: &str, value: &str) -> Option<String> {
    let (key, value) = (wide(key), wide(value));
    let mut buf = vec![0u16; 1024];
    loop {
        let mut size = (buf.len() * 2) as u32; // in bytes
        let status = unsafe {
            RegGetValueW(
                root,
                PCWSTR(key.as_ptr()),
                PCWSTR(value.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut c_void),
                Some(&mut size),
            )
        };
        if status == ERROR_MORE_DATA && size as usize / 2 > buf.len() {
            buf = vec![0u16; size as usize / 2 + 1];
            continue;
        }
        return if status.is_ok() { Some(from_wide(&buf)) } else { None };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn wide_ends_with_a_zero() {
        assert_eq!(wide("ab"), vec![97, 98, 0]);
        assert_eq!(wide(""), vec![0]);
        assert_eq!(wide_os(OsStr::new("ab")), vec![97, 98, 0]);
    }

    #[test]
    fn from_wide_stops_at_the_first_zero() {
        assert_eq!(from_wide(&[97, 0, 98]), "a");
        assert_eq!(from_wide(&[97, 98]), "ab");
        assert_eq!(from_wide(&[]), "");
    }

    #[test]
    fn a_windows_error_keeps_its_number() {
        assert_eq!(win32_code(0x8007_0005u32 as i32), 5);
        assert_eq!(win32_code(0x8007_2741u32 as i32), 10049);
        assert_eq!(win32_code(0x800B_0109u32 as i32), 0x800B_0109u32 as i32); // not a Windows error: kept
        assert_eq!(win32_code(87), 87);
        let error = windows::core::Error::from(windows::Win32::Foundation::ERROR_ACCESS_DENIED.to_hresult());
        assert_eq!(io_error(&error).raw_os_error(), Some(5));
    }

    #[test]
    fn write_replacing_replaces_the_file_and_leaves_no_temporary_file() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join("file.ini");
        write_replacing(&path, b"one").unwrap();
        write_replacing(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert!(!dir.path().join("file.ini.tmp").exists());
    }

    #[test]
    fn a_failed_write_replacing_removes_its_temporary_file() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join("taken");
        fs::create_dir(&path).unwrap(); // a folder: the rename over it fails
        assert!(write_replacing(&path, b"x").is_err());
        assert!(!dir.path().join("taken.tmp").exists());
        assert!(path.is_dir());
    }

    #[test]
    fn reg_string_reads_expanded_and_long_values() {
        use windows::Win32::System::Registry::{RegDeleteKeyW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_EXPAND_SZ};
        // a key of the test's own under HKEY_CURRENT_USER
        let key = format!(
            r"Software\WoWForeverLauncherTest-{}-{}",
            std::process::id(),
            crate::testutil::unique()
        );
        let set = |name: &str, kind: u32, data: &str| {
            let (k, n, d) = (wide(&key), wide(name), wide(data));
            let status = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    PCWSTR(k.as_ptr()),
                    PCWSTR(n.as_ptr()),
                    kind,
                    Some(d.as_ptr() as *const c_void),
                    (d.len() * 2) as u32,
                )
            };
            assert!(status.is_ok());
        };
        set("Expand", REG_EXPAND_SZ.0, r"%SystemRoot%\x");
        let long = "a".repeat(1500);
        set("Long", 1, &long); // REG_SZ
        let root = std::env::var("SystemRoot").unwrap();
        assert_eq!(
            reg_string(HKEY_CURRENT_USER, &key, "Expand"),
            Some(format!(r"{root}\x"))
        );
        assert_eq!(reg_string(HKEY_CURRENT_USER, &key, "Long"), Some(long));
        assert_eq!(reg_string(HKEY_CURRENT_USER, &key, "Missing"), None);
        let k = wide(&key);
        assert!(unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr())) }.is_ok());
    }
}
