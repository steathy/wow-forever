//! The hosts fix: point the portal name at this PC. `<System32>\drivers\etc\hosts` is backed up, every active
//! line whose only host name is the portal is removed, and one line is appended.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

use super::{Outcome, EXIT_HOSTS_BACKUP, EXIT_HOSTS_READ, EXIT_HOSTS_WRITE, EXIT_OK};
use crate::winutil::from_wide;
use crate::PORTAL;

/// The comment that marks the launcher's line.
pub const MARK: &str = "# wow-forever-launcher";

#[link(name = "dnsapi", kind = "raw-dylib")]
extern "system" {
    /// Empties the DNS client's cache (what `ipconfig /flushdns` calls). It is not in the SDK headers.
    fn DnsFlushResolverCache() -> i32;
}

/// `127.0.0.1 trinity.actual.battle.net # wow-forever-launcher`
pub fn line() -> String {
    format!("127.0.0.1 {PORTAL} {MARK}")
}

/// True for an active line (not a comment) whose host list is exactly the portal name: an address, then the
/// portal, then nothing but an optional comment.
fn is_portal_line(line: &[u8]) -> bool {
    let active = match line.iter().position(|&b| b == b'#') {
        Some(comment) => &line[..comment],
        None => line,
    };
    let mut tokens = active
        .split(|b| b.is_ascii_whitespace())
        .filter(|token| !token.is_empty());
    let (Some(_address), Some(host), None) = (tokens.next(), tokens.next(), tokens.next()) else {
        return false;
    };
    host.eq_ignore_ascii_case(PORTAL.as_bytes())
}

/// The new hosts file: every portal line removed, the launcher's line appended, every other byte and the
/// file's line endings kept.
pub fn edit(input: &[u8]) -> Vec<u8> {
    let crlf = input.windows(2).any(|pair| pair == b"\r\n") || !input.contains(&b'\n');
    let line_end: &[u8] = if crlf { b"\r\n" } else { b"\n" };
    let mut out = Vec::with_capacity(input.len() + 80);
    for line in input.split_inclusive(|&b| b == b'\n') {
        if !is_portal_line(line) {
            out.extend_from_slice(line);
        }
    }
    if !out.is_empty() && !out.ends_with(b"\n") {
        out.extend_from_slice(line_end);
    }
    out.extend_from_slice(line().as_bytes());
    out.extend_from_slice(line_end);
    out
}

/// `<System32>\drivers\etc\hosts`, with the System32 folder that Windows reports. Not from `%SystemRoot%`: the
/// elevated helper inherits the user's environment variables, which the user can set (`HKCU\Environment`), and they
/// must not choose the file that an administrator writes.
pub fn hosts_path() -> PathBuf {
    system_directory().join(r"drivers\etc\hosts")
}

/// The System32 folder, from `GetSystemDirectoryW` (it never fails in practice; the fallback is fixed too).
fn system_directory() -> PathBuf {
    let mut buf = [0u16; 1024];
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if len == 0 || len >= buf.len() {
        return PathBuf::from(r"C:\Windows\System32");
    }
    PathBuf::from(from_wide(&buf[..len]))
}

/// Backs the file up to `hosts.wowforever.bak` beside it, rewrites it, and (when asked) empties the DNS cache.
/// Returns the helper's exit code.
pub fn apply(path: &Path, flush: bool) -> i32 {
    let current = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
        Err(_) => return EXIT_HOSTS_READ,
    };
    if fs::write(path.with_file_name("hosts.wowforever.bak"), &current).is_err() {
        return EXIT_HOSTS_BACKUP;
    }
    if fs::write(path, edit(&current)).is_err() {
        return EXIT_HOSTS_WRITE;
    }
    if flush {
        unsafe {
            DnsFlushResolverCache();
        }
    }
    EXIT_OK
}

/// The elevated task `--hosts-add`.
pub fn run() -> i32 {
    apply(&hosts_path(), true)
}

/// What the status line says after the helper.
pub fn message(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Exit(EXIT_OK) => "The hosts file now points the portal at this PC.".to_string(),
        Outcome::Cancelled => "Nothing was changed (the administrator prompt was cancelled).".to_string(),
        Outcome::Exit(EXIT_HOSTS_READ) => "The hosts file could not be read: nothing was changed.".to_string(),
        Outcome::Exit(EXIT_HOSTS_BACKUP) => {
            "The backup hosts.wowforever.bak could not be written: the hosts file was not changed.".to_string()
        }
        Outcome::Exit(EXIT_HOSTS_WRITE) => format!(
            "The hosts file could not be written; antivirus may block it (for example as \"HostsFileHijack\"). \
             Allow WoWForeverLauncher.exe to change the hosts file in your antivirus and press the button again, \
             or add this line yourself as administrator: 127.0.0.1 {PORTAL}"
        ),
        Outcome::Exit(code) => format!("The hosts fix failed (code {code})."),
        Outcome::Failed(e) => format!("The administrator helper could not be started: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::fs;

    const LINE: &[u8] = b"127.0.0.1 trinity.actual.battle.net # wow-forever-launcher";

    fn joined(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    #[test]
    fn the_line_is_appended_and_everything_else_is_kept() {
        let before: &[u8] = b"# Copyright (c) 1993-2009 Microsoft Corp.\r\n#\r\n#\t127.0.0.1       localhost\r\n\r\n198.51.100.7 nas.example\r\n";
        assert_eq!(edit(before), joined(&[before, LINE, b"\r\n"]));
        assert_eq!(line().as_bytes(), LINE);
    }

    #[test]
    fn the_line_of_karrzs_launcher_is_replaced() {
        let before = b"127.0.0.1 localhost\r\n127.0.0.1 trinity.actual.battle.net # wow-forever-join\r\n";
        assert_eq!(edit(before), joined(&[b"127.0.0.1 localhost\r\n", LINE, b"\r\n"]));
    }

    #[test]
    fn an_old_line_with_another_address_is_removed_whatever_its_spacing_and_case() {
        for old in [
            &b"198.51.100.10 trinity.actual.battle.net\r\n"[..],
            b"198.51.100.10\ttrinity.actual.battle.net\r\n",
            b"  198.51.100.10   TRINITY.ACTUAL.BATTLE.NET   # the server\r\n",
        ] {
            assert_eq!(edit(old), joined(&[LINE, b"\r\n"]), "{}", String::from_utf8_lossy(old));
        }
    }

    #[test]
    fn comments_and_lines_with_other_names_stay_and_line_feeds_stay_line_feeds() {
        let before: &[u8] = b"# 127.0.0.1 trinity.actual.battle.net\n\
                              127.0.0.1 trinity.actual.battle.net other.example\n\
                              127.0.0.1 xtrinity.actual.battle.net\n\
                              trinity.actual.battle.net\n";
        assert_eq!(edit(before), joined(&[before, LINE, b"\n"]));
    }

    #[test]
    fn a_missing_last_line_end_is_added_first() {
        assert_eq!(
            edit(b"127.0.0.1 localhost"),
            joined(&[b"127.0.0.1 localhost\r\n", LINE, b"\r\n"])
        );
        assert_eq!(
            edit(b"# a\n127.0.0.1 localhost"),
            joined(&[b"# a\n127.0.0.1 localhost\n", LINE, b"\n"])
        );
        assert_eq!(edit(b""), joined(&[LINE, b"\r\n"]));
    }

    #[test]
    fn fixing_twice_changes_nothing_more() {
        let once = edit(b"127.0.0.1 localhost\r\n198.51.100.10 trinity.actual.battle.net\r\n");
        assert_eq!(edit(&once), once);
    }

    #[test]
    fn bytes_that_are_not_utf8_survive() {
        let before: &[u8] = b"# \xC4\xE3\xBA\xC3 \xFF\xFE\r\n127.0.0.1 localhost\r\n";
        assert_eq!(edit(before), joined(&[before, LINE, b"\r\n"]));
    }

    #[test]
    fn apply_backs_up_then_rewrites_the_file() {
        let dir = TempDir::new();
        let hosts = dir.path().join("hosts");
        let before = b"127.0.0.1 localhost\r\n127.0.0.1 trinity.actual.battle.net # wow-forever-join\r\n";
        fs::write(&hosts, before).unwrap();
        assert_eq!(apply(&hosts, false), EXIT_OK);
        assert_eq!(fs::read(dir.path().join("hosts.wowforever.bak")).unwrap(), before);
        assert_eq!(
            fs::read(&hosts).unwrap(),
            joined(&[b"127.0.0.1 localhost\r\n", LINE, b"\r\n"])
        );
    }

    #[test]
    fn apply_creates_a_missing_hosts_file() {
        let dir = TempDir::new();
        let hosts = dir.path().join("hosts");
        assert_eq!(apply(&hosts, false), EXIT_OK);
        assert_eq!(fs::read(&hosts).unwrap(), joined(&[LINE, b"\r\n"]));
    }

    #[test]
    fn a_blocked_write_is_reported_and_the_file_stays_as_it_was() {
        let dir = TempDir::new();
        let hosts = dir.path().join("hosts");
        fs::write(&hosts, b"127.0.0.1 localhost\r\n").unwrap();
        let mut permissions = fs::metadata(&hosts).unwrap().permissions();
        permissions.set_readonly(true); // stands in for antivirus that blocks the write
        fs::set_permissions(&hosts, permissions.clone()).unwrap();

        assert_eq!(apply(&hosts, false), EXIT_HOSTS_WRITE);
        assert_eq!(fs::read(&hosts).unwrap(), b"127.0.0.1 localhost\r\n");

        permissions.set_readonly(false); // so that the temp folder can be removed
        fs::set_permissions(&hosts, permissions).unwrap();
    }

    #[test]
    fn the_hosts_file_is_found_through_windows_not_the_environment() {
        // the helper runs elevated with the user's environment variables: %SystemRoot% may point anywhere
        let mut buf = [0u16; 1024];
        let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
        assert!(len > 0 && len < buf.len());
        let system = PathBuf::from(String::from_utf16(&buf[..len]).unwrap());
        let path = hosts_path();
        assert!(
            path.starts_with(&system),
            "{} is not under {}",
            path.display(),
            system.display()
        );
        assert!(path.ends_with(r"drivers\etc\hosts"), "{}", path.display());
        assert_eq!(path, system.join("drivers").join("etc").join("hosts"));
    }

    #[test]
    fn the_window_gets_a_message_for_every_outcome() {
        assert!(message(&Outcome::Exit(EXIT_OK)).contains("now points the portal at this PC"));
        assert!(message(&Outcome::Cancelled).contains("Nothing was changed"));
        let blocked = message(&Outcome::Exit(EXIT_HOSTS_WRITE));
        assert!(
            blocked.contains("antivirus") && blocked.contains("127.0.0.1 trinity.actual.battle.net"),
            "{blocked}"
        );
        assert!(message(&Outcome::Exit(EXIT_HOSTS_READ)).contains("could not be read"));
        assert!(message(&Outcome::Exit(EXIT_HOSTS_BACKUP)).contains("backup"));
        assert!(message(&Outcome::Exit(99)).contains("code 99"));
        assert!(message(&Outcome::Failed("no".into())).contains("could not be started: no"));
    }
}
