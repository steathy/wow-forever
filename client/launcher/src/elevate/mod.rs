//! The two administrator tasks. The window re-runs this exe through UAC with exactly one task; the elevated
//! helper checks its input again, does the task, and exits with a code that the window turns into the status line.
pub mod cacert;
pub mod hosts;

use std::ffi::{c_void, OsString};
use std::path::PathBuf;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HWND};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};

use crate::winutil::{wide, wide_os};

pub const EXIT_OK: i32 = 0;
/// The arguments are not one of the launcher's modes.
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_HOSTS_READ: i32 = 10;
pub const EXIT_HOSTS_BACKUP: i32 = 11;
pub const EXIT_HOSTS_WRITE: i32 = 12;
/// The hosts file is right, but Windows' DNS cache could not be emptied.
pub const EXIT_HOSTS_NO_FLUSH: i32 = 13;
/// The hosts file has the read-only attribute: nothing was changed.
pub const EXIT_HOSTS_READ_ONLY: i32 = 14;
/// The replace failed and the hosts file is missing afterwards; copying the backup back failed too. Also returned at
/// the start, before anything is written, when the hosts file is missing and its backup is there (the backup may be
/// the only copy of the original).
pub const EXIT_HOSTS_LOST: i32 = 15;
pub const EXIT_CA_READ: i32 = 20;
pub const EXIT_CA_NOT_A_CERTIFICATE: i32 = 21;
pub const EXIT_CA_FINGERPRINT: i32 = 22;
pub const EXIT_CA_NOT_CA: i32 = 23;
pub const EXIT_CA_NO_CONSTRAINTS: i32 = 24;
pub const EXIT_CA_NOT_CRITICAL: i32 = 25;
pub const EXIT_CA_WRONG_CONSTRAINTS: i32 = 26;
pub const EXIT_CA_IMPORT: i32 = 27;
/// Windows could not compute the certificate's SHA-256.
pub const EXIT_CA_HASH: i32 = 28;
/// The CA has two basic-constraints or two name-constraints extensions.
pub const EXIT_CA_DUPLICATE: i32 = 29;

/// What the exe was started for.
#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    /// The normal program; `tray`: start hidden in the tray (Windows startup).
    Window { tray: bool },
    /// Elevated helper: the hosts fix.
    HostsAdd,
    /// Elevated helper: check the CA certificate file against the fingerprint and import it.
    TrustCa { file: PathBuf, sha256: String },
}

/// The helper's exit code: the `result` (one of the codes above, below 256) plus Windows' error number × 256, when
/// one is known and fits (an HRESULT `0x8007xxxx` counts as `xxxx`; an error of 2^23 or more is left out).
pub fn exit_code(result: i32, error: Option<i32>) -> i32 {
    match error.map(crate::winutil::win32_code) {
        Some(e) if (1..1 << 23).contains(&e) => result + (e << 8),
        _ => result,
    }
}

/// The two parts of a helper's exit code: the result and Windows' error number, if one was packed. A negative code
/// (a crash, for example) has no parts: it is returned as it is, without an error.
pub fn split_code(code: i32) -> (i32, Option<i32>) {
    if code < 0 {
        return (code, None);
    }
    (code & 0xFF, Some(code >> 8).filter(|&e| e != 0))
}

/// ": <Windows' text> (os error N)" for a packed error, nothing without one.
pub fn because(error: Option<i32>) -> String {
    error
        .map(|e| format!(": {}", std::io::Error::from_raw_os_error(e)))
        .unwrap_or_default()
}

/// What the window says about an exit code it does not know.
pub fn unexpected(code: i32) -> String {
    format!("The administrator helper ended with code 0x{:08X}.", code as u32)
}

/// `None` for anything that is not exactly one of the modes.
pub fn parse_args(args: &[OsString]) -> Option<Mode> {
    let first = args.first().map(|a| a.to_string_lossy().into_owned());
    match (first.as_deref(), args.len()) {
        (None, 0) => Some(Mode::Window { tray: false }),
        (Some("--tray"), 1) => Some(Mode::Window { tray: true }),
        (Some("--hosts-add"), 1) => Some(Mode::HostsAdd),
        (Some("--trust-ca"), 3) => Some(Mode::TrustCa {
            file: PathBuf::from(&args[1]),
            sha256: args[2].to_string_lossy().into_owned(),
        }),
        _ => None,
    }
}

/// One command-line argument in quotes, escaped so that the C runtime (and Rust's `std::env::args`) reads back
/// exactly `arg`: backslashes before a quote are doubled and the quote is escaped; backslashes before the
/// closing quote are doubled.
pub fn quote_arg(arg: &str) -> String {
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// How the elevated helper ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The helper ran and exited with this code.
    Exit(i32),
    /// The user said no at the UAC prompt: nothing changed.
    Cancelled,
    /// The helper could not be started.
    Failed(String),
}

/// Runs this exe again as administrator with `parameters` (one UAC prompt) and waits for it to exit.
/// It blocks until the helper is done: call it on a worker thread. `owner` is the window's handle.
pub fn run_elevated(owner: isize, parameters: &str) -> Outcome {
    let exe = match std::env::current_exe() {
        Ok(path) => wide_os(path.as_os_str()),
        Err(e) => return Outcome::Failed(e.to_string()),
    };
    let verb = wide("runas");
    let parameters = wide(parameters);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        hwnd: HWND(owner as *mut c_void),
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: 0, // SW_HIDE: the helper has no window
        ..Default::default()
    };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); // ShellExecuteEx wants COM on its thread
        if let Err(e) = ShellExecuteExW(&mut info) {
            return if e.code() == ERROR_CANCELLED.to_hresult() {
                Outcome::Cancelled
            } else {
                Outcome::Failed(e.message())
            };
        }
        if info.hProcess.is_invalid() {
            return Outcome::Failed("the helper did not start".to_string());
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        Outcome::Exit(code as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_window_modes() {
        assert_eq!(parse_args(&args(&[])), Some(Mode::Window { tray: false }));
        assert_eq!(parse_args(&args(&["--tray"])), Some(Mode::Window { tray: true }));
    }

    #[test]
    fn the_helper_takes_exactly_one_task() {
        assert_eq!(parse_args(&args(&["--hosts-add"])), Some(Mode::HostsAdd));
        assert_eq!(
            parse_args(&args(&["--trust-ca", r"C:\my certs\forever_root_ca.crt", "11:AA"])),
            Some(Mode::TrustCa {
                file: PathBuf::from(r"C:\my certs\forever_root_ca.crt"),
                sha256: "11:AA".into()
            })
        );
        for bad in [
            vec!["--hosts-add", "extra"],
            vec!["--trust-ca"],
            vec!["--trust-ca", "file.crt"],
            vec!["--trust-ca", "file.crt", "AA", "extra"],
            vec!["--tray", "--hosts-add"],
            vec!["--unknown"],
            vec!["file.crt"],
        ] {
            assert_eq!(parse_args(&args(&bad)), None, "{bad:?}");
        }
    }

    #[test]
    fn arguments_are_quoted_the_way_windows_splits_them_again() {
        assert_eq!(quote_arg("AA11"), "\"AA11\"");
        assert_eq!(quote_arg(r"C:\my certs\ca.crt"), "\"C:\\my certs\\ca.crt\"");
        assert_eq!(quote_arg(r"C:\folder\"), "\"C:\\folder\\\\\""); // a backslash before the closing quote is doubled
        assert_eq!(quote_arg("a\"b"), "\"a\\\"b\""); // a quote is escaped
        assert_eq!(quote_arg("a\\\"b"), "\"a\\\\\\\"b\""); // backslashes before a quote are doubled, then the quote
        assert_eq!(quote_arg(""), "\"\"");
    }

    #[test]
    fn exit_codes_are_distinct() {
        let codes = [
            EXIT_OK,
            EXIT_USAGE,
            EXIT_HOSTS_READ,
            EXIT_HOSTS_BACKUP,
            EXIT_HOSTS_WRITE,
            EXIT_HOSTS_NO_FLUSH,
            EXIT_HOSTS_READ_ONLY,
            EXIT_HOSTS_LOST,
            EXIT_CA_READ,
            EXIT_CA_NOT_A_CERTIFICATE,
            EXIT_CA_FINGERPRINT,
            EXIT_CA_NOT_CA,
            EXIT_CA_NO_CONSTRAINTS,
            EXIT_CA_NOT_CRITICAL,
            EXIT_CA_WRONG_CONSTRAINTS,
            EXIT_CA_IMPORT,
            EXIT_CA_HASH,
            EXIT_CA_DUPLICATE,
        ];
        let mut sorted = codes.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), codes.len());
        assert!(codes.iter().all(|&c| (0..256).contains(&c))); // a Windows error fits above them
    }

    #[test]
    fn an_exit_code_carries_the_windows_error_and_splits_back() {
        assert_eq!(exit_code(EXIT_HOSTS_WRITE, Some(5)), 12 + 5 * 256);
        assert_eq!(split_code(12 + 5 * 256), (EXIT_HOSTS_WRITE, Some(5)));
        assert_eq!(exit_code(EXIT_CA_IMPORT, Some(0x8007_0005u32 as i32)), 27 + 5 * 256); // HRESULT reduced
        assert_eq!(exit_code(EXIT_HOSTS_READ, None), EXIT_HOSTS_READ);
        assert_eq!(split_code(EXIT_HOSTS_READ), (EXIT_HOSTS_READ, None));
        assert_eq!(exit_code(EXIT_HOSTS_WRITE, Some(1 << 23)), EXIT_HOSTS_WRITE); // too large: left out
        assert_eq!(exit_code(EXIT_CA_IMPORT, Some(0x800B_0109u32 as i32)), EXIT_CA_IMPORT); // not a Windows error
        assert_eq!(split_code((1 << 23) - 1 << 8 | 12), (12, Some((1 << 23) - 1)));
        let crash = 0xC000_0005u32 as i32;
        assert_eq!(split_code(crash), (crash, None));
        assert_eq!(
            unexpected(crash),
            "The administrator helper ended with code 0xC0000005."
        );
        assert_eq!(because(None), "");
        assert_eq!(because(Some(5)), format!(": {}", std::io::Error::from_raw_os_error(5)));
    }
}
