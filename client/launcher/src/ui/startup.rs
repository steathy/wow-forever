//! "Start with Windows": the value WoWForeverLauncher under HKCU\Software\Microsoft\Windows\CurrentVersion\Run.
//! The checkbox shows the registry's state; nothing about it is in settings.ini.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ,
};

use crate::winutil::{from_wide, wide};

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const VALUE: &str = "WoWForeverLauncher";
/// The registry type of a string value.
const REG_SZ: u32 = 1;

/// The command Windows runs at sign-in: the exe, hidden in the tray.
pub fn command(exe: &Path) -> String {
    format!("\"{}\" --tray", exe.display())
}

/// A string value under HKEY_CURRENT_USER, or `None` when it does not exist.
pub fn read(key: &str, value: &str) -> Option<String> {
    let (key, value) = (wide(key), wide(value));
    let mut buf = [0u16; 1024];
    let mut size = std::mem::size_of_val(&buf) as u32; // in bytes
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut size),
        )
    };
    if status.is_ok() {
        Some(from_wide(&buf))
    } else {
        None
    }
}

/// Writes a string value under HKEY_CURRENT_USER (the key is created when it is missing).
pub fn write(key: &str, value: &str, data: &str) -> bool {
    let (key, value, data) = (wide(key), wide(value), wide(data));
    let bytes = (data.len() * 2) as u32; // with the terminating zero
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            REG_SZ,
            Some(data.as_ptr() as *const c_void),
            bytes,
        )
    };
    status.is_ok()
}

/// Deletes a value under HKEY_CURRENT_USER; false when it was not there.
pub fn delete(key: &str, value: &str) -> bool {
    let (key, value) = (wide(key), wide(value));
    unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR(value.as_ptr())) }.is_ok()
}

/// The exe a command of the form `"<exe>" --tray` names; `None` for anything else.
pub fn registered_exe(command: &str) -> Option<PathBuf> {
    let exe = command.strip_prefix('"')?.strip_suffix("\" --tray")?;
    if exe.is_empty() || exe.contains('"') {
        None
    } else {
        Some(PathBuf::from(exe))
    }
}

/// True when the value is the launcher's, names another exe than the one that runs now, and that exe no longer
/// exists: the launcher was moved. A copy that runs beside the registered exe (a test build, a second folder)
/// never takes the value over.
pub fn needs_update(current: Option<&str>, wanted: &str, exists: &dyn Fn(&Path) -> bool) -> bool {
    match current {
        Some(now) if now != wanted => registered_exe(now).map_or(false, |old| !exists(&old)),
        _ => false,
    }
}

/// Whether the launcher starts with Windows: the registry is the only state.
pub fn is_enabled() -> bool {
    read(RUN_KEY, VALUE).is_some()
}

/// Ticked: write the value for the exe that runs now. Unticked: remove it. True when the registry now says so.
pub fn set_enabled(on: bool) -> bool {
    if on {
        match std::env::current_exe() {
            Ok(exe) => write(RUN_KEY, VALUE, &command(&exe)),
            Err(_) => false,
        }
    } else {
        delete(RUN_KEY, VALUE);
        !is_enabled()
    }
}

/// At start: if the launcher starts with Windows but its exe was moved away, write the new path.
pub fn refresh() {
    if let Ok(exe) = std::env::current_exe() {
        let wanted = command(&exe);
        if needs_update(read(RUN_KEY, VALUE).as_deref(), &wanted, &|old: &Path| old.exists()) {
            write(RUN_KEY, VALUE, &wanted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::unique;
    use windows::Win32::System::Registry::RegDeleteKeyW;

    #[test]
    fn the_command_is_the_quoted_exe_with_tray() {
        assert_eq!(
            command(Path::new(r"C:\Tools\WoW Forever\WoWForeverLauncher.exe")),
            "\"C:\\Tools\\WoW Forever\\WoWForeverLauncher.exe\" --tray"
        );
    }

    #[test]
    fn the_registered_exe_is_read_back_from_the_command() {
        assert_eq!(
            registered_exe("\"C:\\Tools\\WoW Forever\\WoWForeverLauncher.exe\" --tray"),
            Some(PathBuf::from(r"C:\Tools\WoW Forever\WoWForeverLauncher.exe"))
        );
        for other in [
            "C:\\Tools\\WoWForeverLauncher.exe --tray",
            "\"C:\\Tools\\WoWForeverLauncher.exe\"",
            "\"C:\\Tools\\WoWForeverLauncher.exe\" --other",
            "\"\" --tray",
            "",
        ] {
            assert_eq!(registered_exe(other), None, "{other}");
        }
    }

    #[test]
    fn only_an_exe_that_was_moved_away_updates_the_value() {
        let old = "\"C:\\old\\WoWForeverLauncher.exe\" --tray";
        let new = "\"C:\\new\\WoWForeverLauncher.exe\" --tray";
        let gone = |_: &Path| false;
        let still_there = |_: &Path| true;
        assert!(needs_update(Some(old), new, &gone)); // the exe was moved: the value follows it
        assert!(!needs_update(Some(old), new, &still_there)); // another copy runs (a test build): the value stays
        assert!(!needs_update(Some(new), new, &gone)); // already right
        assert!(!needs_update(None, new, &gone)); // not ticked: nothing to update
        assert!(!needs_update(Some("something else"), new, &gone)); // not the launcher's command: never touched
    }

    #[test]
    fn a_value_can_be_written_read_and_deleted() {
        // a key of the test's own; the real Run value is never touched by a test
        let key = format!(r"Software\WoWForeverLauncherTest-{}-{}", std::process::id(), unique());
        assert_eq!(read(&key, "Value"), None);
        assert!(write(&key, "Value", "\"C:\\a b\\x.exe\" --tray"));
        assert_eq!(read(&key, "Value").as_deref(), Some("\"C:\\a b\\x.exe\" --tray"));
        assert!(write(&key, "Value", "second"));
        assert_eq!(read(&key, "Value").as_deref(), Some("second"));
        assert!(delete(&key, "Value"));
        assert_eq!(read(&key, "Value"), None);
        assert!(!delete(&key, "Value")); // already gone
        let wide_key = wide(&key);
        assert!(unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(wide_key.as_ptr())) }.is_ok());
    }
}
