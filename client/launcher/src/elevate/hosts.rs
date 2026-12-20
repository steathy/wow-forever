//! The hosts fix: point the portal name at this PC. `<System32>\drivers\etc\hosts` is backed up, every active
//! line whose only host name is the portal is removed, and one line is appended. The new text is written to a
//! temporary file and swapped in with `ReplaceFileW`, so the hosts file is never left half written.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{ReplaceFileW, REPLACE_FILE_FLAGS};

use super::{
    because, exit_code, split_code, unexpected, Outcome, EXIT_HOSTS_BACKUP, EXIT_HOSTS_LOST, EXIT_HOSTS_NO_FLUSH,
    EXIT_HOSTS_READ, EXIT_HOSTS_READ_ONLY, EXIT_HOSTS_WRITE, EXIT_OK,
};
use crate::winutil::{io_error, system_directory, wide_os};
use crate::PORTAL;

/// The backup's file name, beside the hosts file.
pub const BACKUP: &str = "hosts.wowforever.bak";
/// The temporary file's name, beside the hosts file.
const TEMP: &str = "hosts.wowforever.tmp";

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

/// How the new text is put in place: `replace(hosts, temporary, backup)`. On the PC it is `ReplaceFileW`; the tests
/// substitute the failures Microsoft documents.
pub type Replace = dyn Fn(&Path, &Path, &Path) -> io::Result<()>;

/// `ReplaceFileW`, always with the backup name: Microsoft documents that without one, error 1176
/// (`ERROR_UNABLE_TO_MOVE_REPLACEMENT`) can leave the original gone; with one, both files keep their names. The
/// original file itself becomes the backup, and the hosts file keeps its permissions and attributes.
fn replace_file(hosts: &Path, temp: &Path, backup: &Path) -> io::Result<()> {
    let (hosts, temp, backup) = (
        wide_os(hosts.as_os_str()),
        wide_os(temp.as_os_str()),
        wide_os(backup.as_os_str()),
    );
    unsafe {
        ReplaceFileW(
            PCWSTR(hosts.as_ptr()),
            PCWSTR(temp.as_ptr()),
            PCWSTR(backup.as_ptr()),
            REPLACE_FILE_FLAGS(0),
            None,
            None,
        )
    }
    .map_err(|e| io_error(&e))
}

/// Backs the file up to `hosts.wowforever.bak` beside it, puts the fixed text in place, and (when asked) empties the
/// DNS cache. Returns the helper's exit code (with Windows' error packed in, see `exit_code`).
pub fn apply(path: &Path, flush: bool) -> i32 {
    apply_with(path, flush, &replace_file)
}

pub fn apply_with(path: &Path, flush: bool, replace: &Replace) -> i32 {
    let current = match fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return exit_code(EXIT_HOSTS_READ, e.raw_os_error()),
    };
    let backup = path.with_file_name(BACKUP);
    if current.is_none() && backup.exists() {
        // the hosts file is gone and its backup is there (an earlier fix could not put it back): the backup may be
        // the only copy of the original, so nothing is written; the message says how to put it back
        return EXIT_HOSTS_LOST;
    }
    let wanted = edit(current.as_deref().unwrap_or_default());
    if current.as_deref() == Some(wanted.as_slice()) {
        // nothing to change: neither the file nor its backup is touched, so a retry can never replace the backup
        // of the original file with the fixed one
        return flushed(flush);
    }
    if current.is_some() && fs::metadata(path).map_or(false, |m| m.permissions().readonly()) {
        return EXIT_HOSTS_READ_ONLY;
    }
    if let Err(e) = fs::write(&backup, current.as_deref().unwrap_or_default()) {
        return exit_code(EXIT_HOSTS_BACKUP, e.raw_os_error());
    }
    let temp = path.with_file_name(TEMP);
    let placed = fs::write(&temp, &wanted).and_then(|()| match current {
        Some(_) => replace(path, &temp, &backup),
        None => fs::rename(&temp, path), // no hosts file yet: nothing to replace
    });
    let code = match placed {
        Ok(()) => flushed(flush),
        // the replace may have moved the original away (error 1177 leaves it under the backup name): put it back
        Err(e) if !path.exists() => match fs::copy(&backup, path) {
            Ok(_) => exit_code(EXIT_HOSTS_WRITE, e.raw_os_error()),
            Err(_) => exit_code(EXIT_HOSTS_LOST, e.raw_os_error()),
        },
        Err(e) => exit_code(EXIT_HOSTS_WRITE, e.raw_os_error()),
    };
    let _ = fs::remove_file(&temp); // only now: after the hosts path was checked
    code
}

/// Empties the DNS cache when asked: `EXIT_OK`, or `EXIT_HOSTS_NO_FLUSH` when Windows refused.
fn flushed(flush: bool) -> i32 {
    if flush && unsafe { DnsFlushResolverCache() } == 0 {
        EXIT_HOSTS_NO_FLUSH
    } else {
        EXIT_OK
    }
}

/// The elevated task `--hosts-add`.
pub fn run() -> i32 {
    apply(&hosts_path(), true)
}

/// What the status line says after the helper: Windows' own text where the helper packed an error, and a hint only
/// for the errors it is true for.
pub fn message(outcome: &Outcome) -> String {
    let code = match outcome {
        Outcome::Cancelled => return "Nothing was changed (the administrator prompt was cancelled).".to_string(),
        Outcome::Failed(e) => return format!("The administrator helper could not be started: {e}"),
        Outcome::Exit(code) => *code,
    };
    let (result, error) = split_code(code);
    let why = because(error);
    match result {
        EXIT_OK => "The hosts file now points the portal at this PC.".to_string(),
        EXIT_HOSTS_READ => format!("The hosts file could not be read{why}. Nothing was changed."),
        EXIT_HOSTS_BACKUP => format!("The backup {BACKUP} could not be written{why}. The hosts file was not changed."),
        EXIT_HOSTS_WRITE => {
            let mut text = format!("The hosts file could not be written{why}. The hosts file was not changed.");
            if matches!(error, Some(5) | Some(32)) {
                text.push_str(&format!(
                    " Antivirus may block it (for example as \"HostsFileHijack\"): allow WoWForeverLauncher.exe to \
                     change the hosts file and press the button again, or add this line yourself as administrator: \
                     127.0.0.1 {PORTAL}"
                ));
            }
            text
        }
        EXIT_HOSTS_NO_FLUSH => "The hosts file now points the portal at this PC, but Windows' DNS cache could not be \
                                emptied: run `ipconfig /flushdns` or wait a few minutes, then press Play."
            .to_string(),
        EXIT_HOSTS_READ_ONLY => "The hosts file is read-only: clear Read-only in its Properties (or in the tool that \
                                 set it), then press the button again."
            .to_string(),
        EXIT_HOSTS_LOST => {
            let hosts = hosts_path();
            let backup = hosts.with_file_name(BACKUP);
            if error.is_some() {
                format!(
                    "The hosts file could not be replaced{why} and is now missing: as administrator, copy {} back to \
                     {}.",
                    backup.display(),
                    hosts.display()
                )
            } else {
                // found so at the start (an earlier fix could not put it back): nothing was written
                format!(
                    "The hosts file is missing and its backup is there: as administrator, copy {} back to {}, then \
                     press the button again.",
                    backup.display(),
                    hosts.display()
                )
            }
        }
        _ => unexpected(code),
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
    fn a_read_only_hosts_file_is_reported_and_nothing_is_written() {
        let dir = TempDir::new();
        let hosts = dir.path().join("hosts");
        fs::write(&hosts, b"127.0.0.1 localhost\r\n").unwrap();
        let mut permissions = fs::metadata(&hosts).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&hosts, permissions.clone()).unwrap();

        assert_eq!(apply(&hosts, false), EXIT_HOSTS_READ_ONLY);
        assert_eq!(fs::read(&hosts).unwrap(), b"127.0.0.1 localhost\r\n");
        assert!(!dir.path().join(BACKUP).exists() && !dir.path().join(TEMP).exists());

        permissions.set_readonly(false); // so that the temp folder can be removed
        fs::set_permissions(&hosts, permissions).unwrap();
    }

    const ORIGINAL: &[u8] = b"127.0.0.1 localhost\r\n198.51.100.10 trinity.actual.battle.net\r\n";

    fn hosts_with_original() -> (TempDir, PathBuf) {
        let dir = TempDir::new();
        let hosts = dir.path().join("hosts");
        fs::write(&hosts, ORIGINAL).unwrap();
        (dir, hosts)
    }

    #[test]
    fn replace_file_puts_the_fix_in_place_and_keeps_the_original_as_the_backup() {
        let (dir, hosts) = hosts_with_original();
        assert_eq!(apply(&hosts, false), EXIT_OK); // the real ReplaceFileW, in a temp folder
        assert_eq!(
            fs::read(&hosts).unwrap(),
            joined(&[b"127.0.0.1 localhost\r\n", LINE, b"\r\n"])
        );
        assert_eq!(fs::read(dir.path().join(BACKUP)).unwrap(), ORIGINAL);
        assert!(!dir.path().join(TEMP).exists());
    }

    #[test]
    fn applying_twice_keeps_the_backup_of_the_original() {
        let (dir, hosts) = hosts_with_original();
        assert_eq!(apply(&hosts, false), EXIT_OK);
        let fixed = fs::read(&hosts).unwrap();
        assert_eq!(apply(&hosts, false), EXIT_OK); // nothing to change: neither file is touched
        assert_eq!(fs::read(&hosts).unwrap(), fixed);
        assert_eq!(fs::read(dir.path().join(BACKUP)).unwrap(), ORIGINAL);
    }

    #[test]
    fn a_replace_that_keeps_both_names_leaves_the_original() {
        // error 1176 with a backup name: the replaced and the replacement file keep their names
        let (dir, hosts) = hosts_with_original();
        let refuse = |_: &Path, _: &Path, _: &Path| Err(io::Error::from_raw_os_error(1176));
        let code = apply_with(&hosts, false, &refuse);
        assert_eq!(split_code(code), (EXIT_HOSTS_WRITE, Some(1176)));
        assert_eq!(fs::read(&hosts).unwrap(), ORIGINAL);
        assert_eq!(fs::read(dir.path().join(BACKUP)).unwrap(), ORIGINAL);
        assert!(!dir.path().join(TEMP).exists());
    }

    #[test]
    fn a_replace_that_moves_the_original_away_is_undone() {
        // error 1177: the original is left under the backup name, the hosts path is empty
        let (dir, hosts) = hosts_with_original();
        let move_away = |hosts: &Path, _: &Path, backup: &Path| {
            fs::rename(hosts, backup).unwrap();
            Err(io::Error::from_raw_os_error(1177))
        };
        let code = apply_with(&hosts, false, &move_away);
        assert_eq!(split_code(code), (EXIT_HOSTS_WRITE, Some(1177)));
        assert_eq!(fs::read(&hosts).unwrap(), ORIGINAL); // copied back from the backup
        assert_eq!(fs::read(dir.path().join(BACKUP)).unwrap(), ORIGINAL);
        assert!(!dir.path().join(TEMP).exists());
    }

    #[test]
    fn a_retry_after_a_lost_hosts_file_keeps_the_backup_of_the_original() {
        use std::cell::RefCell;
        use std::os::windows::fs::OpenOptionsExt;
        use std::rc::Rc;
        let (dir, hosts) = hosts_with_original();
        let lock: Rc<RefCell<Option<fs::File>>> = Rc::new(RefCell::new(None));
        let held = lock.clone(); // `Replace` takes a closure that borrows nothing
        let move_away_and_hold = move |hosts: &Path, _: &Path, backup: &Path| {
            // error 1177: the original is left under the backup name
            fs::rename(hosts, backup).unwrap();
            // held open without sharing (as antivirus might): the copy back fails
            *held.borrow_mut() = Some(fs::OpenOptions::new().read(true).share_mode(0).open(backup).unwrap());
            Err(io::Error::from_raw_os_error(1177))
        };
        let code = apply_with(&hosts, false, &move_away_and_hold);
        assert_eq!(split_code(code), (EXIT_HOSTS_LOST, Some(1177)));
        drop(lock.borrow_mut().take()); // released: a retry could now write over the backup
        assert_eq!(apply(&hosts, false), EXIT_HOSTS_LOST); // the retry writes nothing
        assert!(!hosts.exists());
        assert_eq!(fs::read(dir.path().join(BACKUP)).unwrap(), ORIGINAL); // the only copy of the original
        assert!(!dir.path().join(TEMP).exists());
    }

    #[test]
    fn a_hosts_file_that_cannot_be_put_back_is_reported_as_lost() {
        let (dir, hosts) = hosts_with_original();
        let lose_both = |hosts: &Path, _: &Path, backup: &Path| {
            fs::remove_file(hosts).unwrap();
            fs::remove_file(backup).unwrap();
            Err(io::Error::from_raw_os_error(1177))
        };
        let code = apply_with(&hosts, false, &lose_both);
        assert_eq!(split_code(code), (EXIT_HOSTS_LOST, Some(1177)));
        assert!(!dir.path().join(TEMP).exists());
    }

    #[test]
    fn messages_give_windows_text_and_each_hint_only_for_its_errors() {
        let os = |n: i32| io::Error::from_raw_os_error(n).to_string();
        let say = |code: i32| message(&Outcome::Exit(code));
        assert_eq!(say(EXIT_OK), "The hosts file now points the portal at this PC.");
        assert_eq!(
            say(exit_code(EXIT_HOSTS_READ, Some(32))),
            format!("The hosts file could not be read: {}. Nothing was changed.", os(32))
        );
        assert_eq!(
            say(EXIT_HOSTS_READ),
            "The hosts file could not be read. Nothing was changed."
        );
        assert_eq!(
            say(exit_code(EXIT_HOSTS_BACKUP, Some(5))),
            format!(
                "The backup hosts.wowforever.bak could not be written: {}. The hosts file was not changed.",
                os(5)
            )
        );
        for antivirus in [5, 32] {
            let text = say(exit_code(EXIT_HOSTS_WRITE, Some(antivirus)));
            assert!(
                text.starts_with(&format!(
                    "The hosts file could not be written: {}. The hosts file was not changed. Antivirus may block it",
                    os(antivirus)
                )),
                "{text}"
            );
            assert!(text.ends_with("127.0.0.1 trinity.actual.battle.net"), "{text}");
        }
        assert_eq!(
            say(exit_code(EXIT_HOSTS_WRITE, Some(1176))),
            format!(
                "The hosts file could not be written: {}. The hosts file was not changed.",
                os(1176)
            )
        );
        assert!(say(EXIT_HOSTS_NO_FLUSH).contains("run `ipconfig /flushdns` or wait a few minutes, then press Play."));
        assert!(say(EXIT_HOSTS_READ_ONLY).starts_with("The hosts file is read-only: clear Read-only"));
        let lost = say(exit_code(EXIT_HOSTS_LOST, Some(1177)));
        let hosts = hosts_path();
        assert!(
            lost.ends_with(&format!(
                "and is now missing: as administrator, copy {} back to {}.",
                hosts.with_file_name(BACKUP).display(),
                hosts.display()
            )),
            "{lost}"
        );
        assert_eq!(
            say(EXIT_HOSTS_LOST),
            format!(
                "The hosts file is missing and its backup is there: as administrator, copy {} back to {}, then press \
                 the button again.",
                hosts.with_file_name(BACKUP).display(),
                hosts.display()
            )
        );
        assert_eq!(say(99), "The administrator helper ended with code 0x00000063.");
        assert!(message(&Outcome::Cancelled).contains("cancelled"));
        assert!(message(&Outcome::Failed("no".into())).contains("could not be started: no"));
    }

    #[test]
    fn the_hosts_file_is_found_through_windows_not_the_environment() {
        // the helper runs elevated with the user's environment variables: %SystemRoot% may point anywhere
        use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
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
}
