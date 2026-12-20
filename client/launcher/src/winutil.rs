//! Small helpers shared by the modules that call Win32.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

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
}
