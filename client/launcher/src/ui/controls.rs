//! Creating and reading the native controls. All functions take the parent window and the control's id.
use std::ffi::c_void;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::HFONT;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, GetDlgItem, GetWindowTextW, SendMessageW, SetWindowPos, SetWindowTextW, HMENU, SWP_NOACTIVATE,
    SWP_NOZORDER, WINDOW_EX_STYLE, WINDOW_STYLE, WM_SETFONT, WS_CHILD, WS_VISIBLE,
};

use super::layout::{self, Item, Kind};
use crate::winutil::wide;

// Styles, messages and notification codes, with the values of the Windows SDK headers.
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_GROUP: u32 = 0x0002_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const WS_EX_CLIENTEDGE: u32 = 0x0000_0200;
const SS_NOPREFIX: u32 = 0x0080;
const SS_CENTERIMAGE: u32 = 0x0200;
const ES_AUTOHSCROLL: u32 = 0x0080;
const ES_NUMBER: u32 = 0x2000;
const BS_AUTOCHECKBOX: u32 = 0x0003;
const BS_AUTORADIOBUTTON: u32 = 0x0009;
const BS_OWNERDRAW: u32 = 0x000B;
const CBS_DROPDOWNLIST: u32 = 0x0003;
const EM_SETLIMITTEXT: u32 = 0x00C5;
const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
const CB_ADDSTRING: u32 = 0x0143;
const CB_GETCURSEL: u32 = 0x0147;
const CB_RESETCONTENT: u32 = 0x014B;
const CB_SETCURSEL: u32 = 0x014E;
/// WM_COMMAND notification codes: a button was clicked, an edit field's text changed, a list's selection changed.
pub const BN_CLICKED: u32 = 0;
pub const EN_CHANGE: u32 = 0x0300;
pub const CBN_SELCHANGE: u32 = 1;
/// How far a drop-down list may open, at 96 DPI.
const COMBO_DROP: i32 = 240;

/// Creates one child control, without a position yet (`place` gives it one). Every control but the second
/// radio button starts a group, so the two radio buttons form one. An owner-drawn button starts hidden (Quit game
/// shows in Play's place while a session runs).
pub unsafe fn create(parent: HWND, item: &Item) -> HWND {
    let (class, style, ex_style) = match item.kind {
        Kind::Label => (w!("STATIC"), SS_NOPREFIX | SS_CENTERIMAGE | WS_GROUP, 0),
        Kind::Edit => (w!("EDIT"), ES_AUTOHSCROLL | WS_TABSTOP | WS_GROUP, WS_EX_CLIENTEDGE),
        Kind::Number => (
            w!("EDIT"),
            ES_AUTOHSCROLL | ES_NUMBER | WS_TABSTOP | WS_GROUP,
            WS_EX_CLIENTEDGE,
        ),
        Kind::Button => (w!("BUTTON"), WS_TABSTOP | WS_GROUP, 0),
        Kind::FirstRadio => (w!("BUTTON"), BS_AUTORADIOBUTTON | WS_TABSTOP | WS_GROUP, 0),
        Kind::Radio => (w!("BUTTON"), BS_AUTORADIOBUTTON, 0),
        Kind::Check => (w!("BUTTON"), BS_AUTOCHECKBOX | WS_TABSTOP | WS_GROUP, 0),
        Kind::Combo => (w!("COMBOBOX"), CBS_DROPDOWNLIST | WS_VSCROLL | WS_TABSTOP | WS_GROUP, 0),
        Kind::OwnerDrawn => (w!("BUTTON"), BS_OWNERDRAW | WS_TABSTOP | WS_GROUP, 0),
    };
    let visible = if item.kind == Kind::OwnerDrawn { 0 } else { WS_VISIBLE.0 };
    let text = wide(item.text);
    CreateWindowExW(
        WINDOW_EX_STYLE(ex_style),
        class,
        PCWSTR(text.as_ptr()),
        WINDOW_STYLE(style | WS_CHILD.0 | visible),
        0,
        0,
        0,
        0,
        parent,
        HMENU(item.id as isize as *mut c_void), // a child window's "menu" is its id
        None,
        None,
    )
    .unwrap_or_default()
}

/// Gives a control its font and moves it to its rectangle for this DPI.
pub unsafe fn place(parent: HWND, item: &Item, dpi: u32, font: HFONT) {
    let control = get(parent, item.id);
    SendMessageW(control, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    let (x, y, w, h) = item.rect;
    let h = if item.kind == Kind::Combo { h + COMBO_DROP } else { h }; // a list's height includes its open part
    let scale = |value: i32| layout::scale(value, dpi);
    let _ = SetWindowPos(
        control,
        None,
        scale(x),
        scale(y),
        scale(w),
        scale(h),
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
}

pub fn get(parent: HWND, id: i32) -> HWND {
    unsafe { GetDlgItem(parent, id).unwrap_or_default() }
}

pub fn text(parent: HWND, id: i32) -> String {
    let mut buf = [0u16; 2048];
    let len = unsafe { GetWindowTextW(get(parent, id), &mut buf) };
    String::from_utf16_lossy(&buf[..len.max(0) as usize])
}

pub fn set_text(parent: HWND, id: i32, text: &str) {
    let text = wide(text);
    unsafe {
        let _ = SetWindowTextW(get(parent, id), PCWSTR(text.as_ptr()));
    }
}

/// Whether a checkbox or radio button is ticked.
pub fn checked(parent: HWND, id: i32) -> bool {
    unsafe { SendMessageW(get(parent, id), BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1 }
}

pub fn set_checked(parent: HWND, id: i32, on: bool) {
    unsafe {
        SendMessageW(get(parent, id), BM_SETCHECK, WPARAM(on as usize), LPARAM(0));
    }
}

pub fn enable(parent: HWND, id: i32, on: bool) {
    unsafe {
        let _ = EnableWindow(get(parent, id), on);
    }
}

/// The most characters an edit field takes.
pub fn limit_text(parent: HWND, id: i32, characters: usize) {
    unsafe {
        SendMessageW(get(parent, id), EM_SETLIMITTEXT, WPARAM(characters), LPARAM(0));
    }
}

/// Replaces a drop-down list's entries and selects one.
pub fn combo_fill(parent: HWND, id: i32, labels: &[String], selected: usize) {
    let combo = get(parent, id);
    unsafe {
        SendMessageW(combo, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
        for label in labels {
            let label = wide(label);
            SendMessageW(combo, CB_ADDSTRING, WPARAM(0), LPARAM(label.as_ptr() as isize));
        }
        SendMessageW(combo, CB_SETCURSEL, WPARAM(selected), LPARAM(0));
    }
}

/// The selected entry's index.
pub fn combo_selected(parent: HWND, id: i32) -> Option<usize> {
    let index = unsafe { SendMessageW(get(parent, id), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 };
    usize::try_from(index).ok() // CB_ERR (-1) when nothing is selected
}
