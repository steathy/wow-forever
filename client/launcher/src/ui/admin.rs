//! The button beside the status line: the hosts fix and Trust CA, each through one UAC prompt, and the dialog
//! that asks for the CA certificate and its fingerprint.
use std::ffi::c_void;
use std::path::Path;
use std::thread;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetSysColorBrush, COLOR_3DFACE};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, GetWindowRect, LoadCursorW, MessageBoxW,
    RegisterClassExW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, CREATESTRUCTW, GWLP_USERDATA, IDC_ARROW,
    MB_ICONWARNING, SW_SHOW, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_NCCREATE, WNDCLASSEXW, WS_CAPTION, WS_POPUP,
    WS_SYSMENU,
};

use super::layout::{self, Item, Kind, ID_FIX};
use super::logic::{Dot, Fix, StatusView};
use super::{controls, dialogs, App, Note};
use crate::elevate::{self, cacert, hosts, Outcome};
use crate::winutil::wide;

/// Which task the elevated helper was started for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HelperTask {
    Hosts,
    Ca,
}

impl App {
    /// The button beside the status line.
    pub(super) fn fix(&self) {
        let fix = self.view.borrow().fix; // copied out: no borrow may live across what follows
        match fix {
            Fix::Hosts => self.run_helper(HelperTask::Hosts, "--hosts-add".to_string()),
            Fix::Ca => unsafe { open_trust_dialog(self) },
            Fix::None => {}
        }
    }

    /// Runs this exe as administrator with one task (one UAC prompt), on a worker thread. The result arrives as
    /// a note.
    fn run_helper(&self, task: HelperTask, parameters: String) {
        if self.helper_running.replace(true) {
            return; // one prompt at a time
        }
        controls::enable(self.hwnd, ID_FIX, false);
        let inbox = self.inbox.clone();
        let owner = self.hwnd.0 as isize;
        thread::spawn(move || {
            let outcome = elevate::run_elevated(owner, &parameters);
            inbox.post(Note::Elevated { task, outcome });
        });
    }

    /// The elevated helper is done.
    pub(super) fn on_elevated(&self, task: HelperTask, outcome: Outcome) {
        self.helper_running.set(false);
        controls::enable(self.hwnd, ID_FIX, true);
        if outcome == Outcome::Exit(elevate::EXIT_OK) {
            self.request_status(); // the status check runs again: green, or the next thing to fix
            return;
        }
        let text = match task {
            HelperTask::Hosts => hosts::message(&outcome),
            HelperTask::Ca => cacert::message(&outcome),
        };
        let fix = self.view.borrow().fix; // the button stays: the fix can be tried again
        let dot = if outcome == Outcome::Cancelled {
            Dot::Amber
        } else {
            Dot::Red
        };
        self.set_view(StatusView { dot, text, fix });
    }
}

// ---- the Trust CA dialog: a small window over the main one, which waits meanwhile --------------------------

const DIALOG_CLASS: PCWSTR = w!("WoWForeverLauncher.TrustCa");
const DIALOG_TITLE: PCWSTR = w!("Trust CA");
const ID_FILE: i32 = 301;
const ID_FILE_BROWSE: i32 = 302;
const ID_FINGERPRINT: i32 = 303;
/// IDOK and IDCANCEL: also what the Enter and Esc keys send.
const ID_TRUST: i32 = 1;
const ID_CANCEL: i32 = 2;
/// The dialog's client area at 96 DPI.
const DIALOG_CLIENT: (i32, i32) = (560, 176);

const DIALOG_ITEMS: &[Item] = &[
    Item {
        id: 311,
        kind: Kind::Label,
        text: "CA certificate",
        rect: (16, 16, 96, 24),
    },
    Item {
        id: ID_FILE,
        kind: Kind::Edit,
        text: "",
        rect: (116, 16, 340, 24),
    },
    Item {
        id: ID_FILE_BROWSE,
        kind: Kind::Button,
        text: "Browse…",
        rect: (464, 16, 80, 24),
    },
    Item {
        id: 312,
        kind: Kind::Label,
        text: "SHA-256",
        rect: (16, 50, 96, 24),
    },
    Item {
        id: ID_FINGERPRINT,
        kind: Kind::Edit,
        text: "",
        rect: (116, 50, 428, 24),
    },
    Item {
        id: 313,
        kind: Kind::Label,
        text: "The file is forever_root_ca.crt; the fingerprint is the one gen-certs.sh printed.",
        rect: (16, 84, 528, 24),
    },
    Item {
        id: ID_TRUST,
        kind: Kind::Button,
        text: "Trust…",
        rect: (368, 128, 84, 32),
    },
    Item {
        id: ID_CANCEL,
        kind: Kind::Button,
        text: "Cancel",
        rect: (460, 128, 84, 32),
    },
];

/// Opens the dialog and disables the main window until it closes.
unsafe fn open_trust_dialog(app: &App) {
    let instance = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(dialog_proc),
        hInstance: instance,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        hbrBackground: GetSysColorBrush(COLOR_3DFACE),
        lpszClassName: DIALOG_CLASS,
        ..Default::default()
    };
    RegisterClassExW(&class); // fails harmlessly when the class exists from an earlier opening

    let dpi = app.dpi.get();
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
    let mut size = RECT {
        left: 0,
        top: 0,
        right: layout::scale(DIALOG_CLIENT.0, dpi),
        bottom: layout::scale(DIALOG_CLIENT.1, dpi),
    };
    let _ = AdjustWindowRectExForDpi(&mut size, style, false, WINDOW_EX_STYLE(0), dpi);
    let mut owner = RECT::default();
    let _ = GetWindowRect(app.hwnd, &mut owner);
    let created = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        DIALOG_CLASS,
        DIALOG_TITLE,
        style,
        owner.left + layout::scale(24, dpi),
        owner.top + layout::scale(64, dpi),
        size.right - size.left,
        size.bottom - size.top,
        app.hwnd, // the owner: the dialog stays above it
        None,
        instance,
        Some(app as *const App as *const c_void),
    );
    let Ok(dialog) = created else { return };
    for item in DIALOG_ITEMS {
        controls::create(dialog, item);
        controls::place(dialog, item, dpi, app.body_font.get());
    }
    let _ = EnableWindow(app.hwnd, false);
    let _ = ShowWindow(dialog, SW_SHOW);
    let _ = SetFocus(controls::get(dialog, ID_FILE));
}

/// Closes the dialog. The main window is enabled first, so that it gets the focus back.
unsafe fn close_trust_dialog(app: &App, dialog: HWND) {
    let _ = EnableWindow(app.hwnd, true);
    let _ = SetForegroundWindow(app.hwnd);
    let _ = DestroyWindow(dialog);
}

/// "Trust…": the checks of trust-ca.ps1 first here, without administrator rights; only a certificate that
/// passes goes to the elevated helper, which checks the file again and imports the bytes it checked.
unsafe fn trust(app: &App, dialog: HWND) {
    let file = controls::text(dialog, ID_FILE).trim().trim_matches('"').to_string();
    let fingerprint = cacert::normalize_fingerprint(&controls::text(dialog, ID_FINGERPRINT));
    if let Err(error) = cacert::check_file(Path::new(&file), &fingerprint) {
        let text = wide(&cacert::error_text(&error));
        MessageBoxW(dialog, PCWSTR(text.as_ptr()), DIALOG_TITLE, MB_ICONWARNING);
        return;
    }
    close_trust_dialog(app, dialog);
    // the fingerprint passed the check: it is 64 hex characters and needs no quoting
    app.run_helper(
        HelperTask::Ca,
        format!("--trust-ca {} {}", elevate::quote_arg(&file), fingerprint),
    );
}

unsafe extern "system" fn dialog_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if message == WM_NCCREATE {
        let create = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    // the main window owns the dialog and outlives it, so the pointer to its state stays valid
    let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const App;
    if pointer.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let app = &*pointer;
    match message {
        WM_COMMAND => match ((wparam.0 & 0xFFFF) as i32, ((wparam.0 >> 16) & 0xFFFF) as u32) {
            (ID_FILE_BROWSE, controls::BN_CLICKED) => {
                if let Some(file) = dialogs::pick(hwnd, dialogs::Pick::Certificate) {
                    controls::set_text(hwnd, ID_FILE, &file.display().to_string());
                }
            }
            (ID_TRUST, controls::BN_CLICKED) => trust(app, hwnd),
            (ID_CANCEL, controls::BN_CLICKED) => close_trust_dialog(app, hwnd),
            _ => {}
        },
        WM_CLOSE => close_trust_dialog(app, hwnd),
        _ => return DefWindowProcW(hwnd, message, wparam, lparam),
    }
    LRESULT(0)
}
