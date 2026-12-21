//! The tray icon: tooltip, notification, right-click menu.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, PostMessageW, SetForegroundWindow, TrackPopupMenu, HICON,
    MF_GRAYED, MF_SEPARATOR, MF_STRING, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_NULL,
};

use crate::winutil::wide;

/// The message the tray icon sends to the window; its `lparam` is the mouse message.
pub const CALLBACK: u32 = WM_APP + 2;
pub const MENU_PLAY: u32 = 1;
pub const MENU_OPEN: u32 = 2;
pub const MENU_EXIT: u32 = 3;
pub const MENU_QUIT: u32 = 4;
/// The launcher has one tray icon.
const ICON_ID: u32 = 1;

/// The menu's first item (id, label, enabled): Quit game… during a session; otherwise Play, greyed while Play's
/// checks run.
pub fn first_item(session: bool, play_enabled: bool) -> (u32, &'static str, bool) {
    if session {
        (MENU_QUIT, "Quit game…", true)
    } else {
        (MENU_PLAY, "Play", play_enabled)
    }
}

/// Copies `text` into a fixed UTF-16 field, cut to fit, with a terminating zero.
fn copy_text(target: &mut [u16], text: &str) {
    let units: Vec<u16> = text.encode_utf16().collect();
    let len = units.len().min(target.len() - 1);
    target[..len].copy_from_slice(&units[..len]);
    target[len] = 0;
}

fn data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        ..Default::default()
    }
}

/// Adds the icon (also again after Explorer restarted). False when Windows refused it (at logon the notification
/// area may not be ready yet).
pub fn add(hwnd: HWND, icon: HICON, tip: &str) -> bool {
    let mut d = data(hwnd);
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    d.uCallbackMessage = CALLBACK;
    d.hIcon = icon;
    copy_text(&mut d.szTip, tip);
    unsafe { Shell_NotifyIconW(NIM_ADD, &d) }.as_bool()
}

/// True when the icon is there: an add that Windows reported as failed (it timed out) may still have worked.
pub fn exists(hwnd: HWND, tip: &str) -> bool {
    let mut d = data(hwnd);
    d.uFlags = NIF_TIP;
    copy_text(&mut d.szTip, tip);
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) }.as_bool()
}

pub fn set_tip(hwnd: HWND, tip: &str) {
    let mut d = data(hwnd);
    d.uFlags = NIF_TIP;
    copy_text(&mut d.szTip, tip);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

/// A notification from the tray icon.
pub fn notice(hwnd: HWND, title: &str, text: &str) {
    let mut d = data(hwnd);
    d.uFlags = NIF_INFO;
    d.dwInfoFlags = NIIF_INFO;
    copy_text(&mut d.szInfoTitle, title);
    copy_text(&mut d.szInfo, text);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

pub fn remove(hwnd: HWND) {
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &data(hwnd));
    }
}

/// Shows the right-click menu at the mouse: Quit game… during a session, Play otherwise (`first_item`), then Open /
/// Exit. Returns what was chosen.
pub fn menu(hwnd: HWND, session: bool, play_enabled: bool) -> Option<u32> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let (first, label, enabled) = first_item(session, play_enabled);
        let flags = if enabled { MF_STRING } else { MF_STRING | MF_GRAYED };
        let label = wide(label);
        let _ = AppendMenuW(menu, flags, first as usize, PCWSTR(label.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN as usize, w!("Open"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT as usize, w!("Exit"));
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let _ = SetForegroundWindow(hwnd); // otherwise the menu does not close on a click elsewhere
        let chosen = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            at.x,
            at.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        if chosen.0 > 0 {
            Some(chosen.0 as u32)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_copied_with_a_terminating_zero_and_cut_to_fit() {
        let mut target = [0xFFFFu16; 8];
        copy_text(&mut target, "abc");
        assert_eq!(target[..4], [97, 98, 99, 0]);
        copy_text(&mut target, "abcdefghijkl");
        assert_eq!(target, [97, 98, 99, 100, 101, 102, 103, 0]); // seven characters and the zero
        copy_text(&mut target, "");
        assert_eq!(target[0], 0);
    }

    #[test]
    fn menu_ids_are_not_zero_and_differ() {
        // 0 is what the menu returns when nothing was chosen
        let ids = [MENU_PLAY, MENU_QUIT, MENU_OPEN, MENU_EXIT];
        assert!(ids.iter().all(|&id| id != 0));
        for (i, id) in ids.iter().enumerate() {
            assert!(!ids[i + 1..].contains(id), "{id}");
        }
    }

    #[test]
    fn during_a_session_the_menu_offers_quit_game_in_place_of_play() {
        assert_eq!(first_item(true, false), (MENU_QUIT, "Quit game…", true));
        assert_eq!(first_item(false, true), (MENU_PLAY, "Play", true));
        assert_eq!(first_item(false, false), (MENU_PLAY, "Play", false)); // Play's checks run: greyed
    }
}
