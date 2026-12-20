//! The window: native Win32 controls, a GDI header and status line, the tray icon.
mod admin;
pub mod controls;
pub mod dialogs;
pub mod layout;
pub mod logic;
mod play;
pub mod startup;
pub mod tray;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, COLORREF, ERROR_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontIndirectW, CreateSolidBrush, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect,
    GetStockObject, GetSysColor, GetSysColorBrush, GetTextMetricsW, InvalidateRect, SelectObject, SetBkMode,
    SetTextColor, COLOR_3DFACE, COLOR_WINDOWTEXT, DRAW_TEXT_FORMAT, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, DT_WORDBREAK, HDC, HFONT, NULL_PEN, PAINTSTRUCT, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::{InitCommonControlsEx, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow, SystemParametersInfoForDpi};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW,
    GetAncestor, GetClientRect, GetMessageW, GetWindowLongPtrW, GetWindowThreadProcessId, IsDialogMessageW, KillTimer,
    LoadCursorW, LoadImageW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CW_USEDEFAULT,
    GA_ROOT, GWLP_USERDATA, HICON, IDC_ARROW, IDYES, IMAGE_ICON, LR_DEFAULTSIZE, LR_SHARED, MB_ICONERROR,
    MB_ICONINFORMATION, MB_ICONWARNING, MB_YESNO, MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, MSG, NONCLIENTMETRICSW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_HIDE, SW_SHOWNORMAL, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE,
    WM_COMMAND, WM_CREATE, WM_DESTROY, WM_DPICHANGED, WM_LBUTTONUP, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP,
    WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_CLIPCHILDREN, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};

use self::layout::{
    ID_BROWSE, ID_DETECT, ID_FULLSCREEN, ID_GAME, ID_LOGIN_PORT, ID_PLAY, ID_RESOLUTION, ID_REST_PORT, ID_SERVER,
    ID_STARTUP, ID_TRAY, ID_WINDOWED,
};
use self::logic::{CloseAction, Dot, StatusView};
use crate::check::{self, Sequencer, Status};
use crate::elevate::Outcome;
use crate::session::{Decision, Event, PlayGate, PlayRequest, Session, StartError};
use crate::settings::{Display, Resolution, Settings};
use crate::winutil::wide;
use crate::{detect, display, wtf};

const CLASS: PCWSTR = w!("WoWForeverLauncher.Window");
const TITLE: PCWSTR = w!("WoW Forever");
/// One launcher per Windows session.
const INSTANCE_MUTEX: PCWSTR = w!("Local\\WoWForeverLauncher.Instance");
/// A second start sends this registered message to the first one's window: "show yourself".
const SHOW_MESSAGE: PCWSTR = w!("WoWForeverLauncher.Show");
/// A worker thread put a note into the inbox.
const WM_APP_INBOX: u32 = WM_APP + 1;
/// The timer that saves typed text a moment after the last key.
const TIMER_EDIT: usize = 1;
/// The timer that retries the tray icon (`logic::tray_retry`).
const TIMER_TRAY: usize = 2;
const EDIT_DELAY_MS: u32 = 500;
/// SystemParametersInfo's SPI_GETNONCLIENTMETRICS.
const SPI_GETNONCLIENTMETRICS: u32 = 0x0029;
// Colours as COLORREF (0x00BBGGRR): the header band is the icon's dark blue (24, 32, 48).
const HEADER_BACK: u32 = 0x0030_2018;
const HEADER_TITLE: u32 = 0x00FF_FFFF;
const HEADER_VERSION: u32 = 0x00C8_BEB4;

/// A fixed-size window: caption, close and minimise, no resizing. Its painting never covers the controls.
fn window_style() -> WINDOW_STYLE {
    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN
}

/// What the worker threads tell the window.
pub(crate) enum Note {
    /// A status check's result, with the number of its request.
    Status { seq: u64, status: Status },
    /// Play's checks are done: the hard checks with the Attach/launch decision, and (if they passed) the status.
    Preflight {
        result: Result<Decision, StartError>,
        status: Option<Status>,
    },
    /// The key watcher reports.
    Session(Event),
    /// The elevated helper is done.
    Elevated { task: admin::HelperTask, outcome: Outcome },
}

/// The window's mailbox: any thread posts a note; the window's thread handles it.
pub(crate) struct Inbox {
    hwnd: isize,
    notes: Mutex<VecDeque<Note>>,
}

impl Inbox {
    pub(crate) fn post(&self, note: Note) {
        self.notes.lock().unwrap().push_back(note);
        unsafe {
            let _ = PostMessageW(HWND(self.hwnd as *mut c_void), WM_APP_INBOX, WPARAM(0), LPARAM(0));
        }
    }

    fn take(&self) -> Option<Note> {
        self.notes.lock().unwrap().pop_front()
    }
}

/// The window's state. The window procedure only has `&App`, every change goes through a `Cell` or `RefCell`,
/// and the state lives until `run` returns: no handler can outlive it.
struct App {
    hwnd: HWND,
    icon: HICON,
    dpi: Cell<u32>,
    body_font: Cell<HFONT>,
    header_font: Cell<HFONT>,
    settings: RefCell<Settings>,
    settings_path: PathBuf,
    /// The header's right-hand text: the client version.
    version: RefCell<String>,
    /// The status line.
    view: RefCell<StatusView>,
    /// What each entry of the Resolution list means, by index.
    resolutions: RefCell<Vec<Resolution>>,
    /// True while the controls are being filled: their change notices are not edits.
    loading: Cell<bool>,
    sequence: Sequencer,
    inbox: Arc<Inbox>,
    /// Busy from the Play click until the session ends or its start fails.
    gate: PlayGate,
    /// The "keeps running in the tray" notice was shown in this run.
    notice_shown: Cell<bool>,
    /// Explorer's "the taskbar was created again" message: the tray icon must be added again.
    taskbar_created: u32,
    show_message: u32,
    /// The running session: the relay and the key watcher.
    session: RefCell<Option<Session>>,
    /// What Play was pressed with, while its checks run.
    pending: RefCell<Option<PlayRequest>>,
    /// The window was closed (X) during a game with the tray checkbox off: exit when the game ends.
    close_pending: Cell<bool>,
    /// An elevated helper runs (its UAC prompt may be open).
    helper_running: Cell<bool>,
    /// The last failed save that a message box told (see `logic::tell_save_error`).
    save_error: RefCell<Option<String>>,
    /// The window is being destroyed: its controls read blank from now on, so nothing is saved from them.
    closed: Cell<bool>,
    /// settings.ini exists but could not be read: the text that says so. Then nothing is saved in this run.
    read_error: Option<String>,
    /// Ticks of the tray icon's retry timer so far.
    tray_tries: Cell<u32>,
    /// The Trust CA dialog's own font after it moved to a monitor with another DPI (null until then).
    dialog_font: Cell<HFONT>,
}

/// The exe's icon (resource 1 of launcher.rc); none in a test build.
unsafe fn load_icon() -> HICON {
    let instance = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
    LoadImageW(
        instance,
        PCWSTR(1 as *const u16),
        IMAGE_ICON,
        0,
        0,
        LR_DEFAULTSIZE | LR_SHARED,
    )
    .map(|handle| HICON(handle.0))
    .unwrap_or_default()
}

/// The dialog font for this DPI, and a larger, heavier one for the header's title.
unsafe fn make_fonts(dpi: u32) -> (HFONT, HFONT) {
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    let target = &mut metrics as *mut NONCLIENTMETRICSW as *mut c_void;
    let _ = SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, metrics.cbSize, Some(target), 0, dpi);
    let body = CreateFontIndirectW(&metrics.lfMessageFont);
    let mut title = metrics.lfMessageFont;
    title.lfHeight = title.lfHeight * 8 / 5;
    title.lfWeight = 600;
    (body, CreateFontIndirectW(&title))
}

unsafe fn draw_text(hdc: HDC, text: &str, mut rect: RECT, format: DRAW_TEXT_FORMAT) {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    if !units.is_empty() {
        DrawTextW(hdc, &mut units, &mut rect, format);
    }
}

/// The status line's rectangle (dot and text) for this DPI.
fn status_rect(dpi: u32) -> RECT {
    let (x, y, w, h) = layout::STATUS_TEXT;
    RECT {
        left: layout::scale(layout::MARGIN, dpi),
        top: layout::scale(y, dpi),
        right: layout::scale(x + w, dpi),
        bottom: layout::scale(y + h, dpi),
    }
}

impl App {
    unsafe fn new(hwnd: HWND) -> App {
        let settings_path = Settings::default_path();
        let (settings, read_error) = Settings::load_reporting(&settings_path);
        App {
            hwnd,
            icon: load_icon(),
            dpi: Cell::new(96),
            body_font: Cell::new(HFONT::default()),
            header_font: Cell::new(HFONT::default()),
            settings: RefCell::new(settings),
            settings_path,
            version: RefCell::new(String::new()),
            view: RefCell::new(StatusView::new(Dot::Grey, "")),
            resolutions: RefCell::new(Vec::new()),
            loading: Cell::new(false),
            sequence: Sequencer::default(),
            inbox: Arc::new(Inbox {
                hwnd: hwnd.0 as isize,
                notes: Mutex::new(VecDeque::new()),
            }),
            gate: PlayGate::default(),
            notice_shown: Cell::new(false),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            show_message: RegisterWindowMessageW(SHOW_MESSAGE),
            session: RefCell::new(None),
            pending: RefCell::new(None),
            close_pending: Cell::new(false),
            helper_running: Cell::new(false),
            save_error: RefCell::new(None),
            closed: Cell::new(false),
            read_error: read_error.map(|e| logic::settings_unreadable(&e.to_string())),
            tray_tries: Cell::new(0),
            dialog_font: Cell::new(HFONT::default()),
        }
    }

    // ---- creation, DPI, painting ---------------------------------------------------------------------------

    unsafe fn on_create(&self) {
        for item in layout::ITEMS {
            controls::create(self.hwnd, item);
        }
        controls::limit_text(self.hwnd, ID_LOGIN_PORT, 5);
        controls::limit_text(self.hwnd, ID_REST_PORT, 5);
        self.apply_dpi(GetDpiForWindow(self.hwnd), None);
        // the tray icon first: a message box below never appears without it (a --tray start shows no window)
        self.add_tray_icon();
        startup::refresh(); // a moved exe updates the Windows-startup path
        let no_game_dir = self.settings.borrow().game_dir.is_empty();
        if no_game_dir {
            if let Some(found) = detect::find() {
                self.settings.borrow_mut().game_dir = found.display().to_string();
                self.save();
            }
        }
        self.fill_controls();
        self.refresh_version();
        if let Some(text) = &self.read_error {
            self.set_view(StatusView::new(Dot::Amber, text.clone()));
            self.message(text, MB_ICONWARNING);
        }
    }

    /// Adds the tray icon; if Windows refuses it, the retry timer tries again (`logic::tray_retry`).
    fn add_tray_icon(&self) {
        if !tray::add(self.hwnd, self.icon, logic::tray_tip(self.gate.is_busy())) {
            self.tray_tries.set(0);
            unsafe {
                SetTimer(self.hwnd, TIMER_TRAY, logic::TRAY_RETRY_MS, None);
            }
        }
    }

    /// A tick of the tray icon's retry timer.
    fn retry_tray(&self) {
        let tip = logic::tray_tip(self.gate.is_busy());
        let added = tray::exists(self.hwnd, tip) || tray::add(self.hwnd, self.icon, tip);
        let tries = self.tray_tries.get() + 1;
        self.tray_tries.set(tries);
        let step = logic::tray_retry(added, tries);
        if step != logic::TrayRetry::Again {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_TRAY);
            }
        }
        if step == logic::TrayRetry::GiveUp {
            self.reveal(); // never neither an icon nor a window
        }
    }

    /// Fonts, control positions and the window's size for this DPI. `suggested`: the rectangle Windows proposes
    /// when the window moves to a monitor with another DPI (only its top-left corner is used).
    unsafe fn apply_dpi(&self, dpi: u32, suggested: Option<&RECT>) {
        self.dpi.set(dpi);
        let (old_body, old_header) = (self.body_font.get(), self.header_font.get());
        let (body, header) = make_fonts(dpi);
        self.body_font.set(body);
        self.header_font.set(header);
        for item in layout::ITEMS {
            controls::place(self.hwnd, item, dpi, body);
        }
        if !old_body.0.is_null() {
            let _ = DeleteObject(old_body);
            let _ = DeleteObject(old_header);
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: layout::scale(layout::CLIENT.0, dpi),
            bottom: layout::scale(layout::CLIENT.1, dpi),
        };
        let _ = AdjustWindowRectExForDpi(&mut rect, window_style(), false, WINDOW_EX_STYLE(0), dpi);
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        match suggested {
            Some(at) => {
                let _ = SetWindowPos(self.hwnd, None, at.left, at.top, width, height, flags);
            }
            None => {
                let _ = SetWindowPos(self.hwnd, None, 0, 0, width, height, flags | SWP_NOMOVE);
            }
        }
        self.invalidate(None);
    }

    fn invalidate(&self, rect: Option<RECT>) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, rect.as_ref().map(|r| r as *const RECT), true);
        }
    }

    /// GDI paints two things: the header band (title, client version) and the status line (dot, text).
    unsafe fn paint(&self) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(self.hwnd, &mut ps);
        let dpi = self.dpi.get();
        let scale = |value: i32| layout::scale(value, dpi);
        let mut client = RECT::default();
        let _ = GetClientRect(self.hwnd, &mut client);

        let header = RECT {
            left: 0,
            top: 0,
            right: client.right,
            bottom: scale(layout::HEADER_HEIGHT),
        };
        let band = CreateSolidBrush(COLORREF(HEADER_BACK));
        FillRect(hdc, &header, band);
        let _ = DeleteObject(band);
        SetBkMode(hdc, TRANSPARENT);
        let previous_font = SelectObject(hdc, self.header_font.get());
        SetTextColor(hdc, COLORREF(HEADER_TITLE));
        let title = RECT {
            left: scale(layout::MARGIN),
            right: client.right / 2,
            ..header
        };
        draw_text(
            hdc,
            "WoW Forever",
            title,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
        );
        SelectObject(hdc, self.body_font.get());
        SetTextColor(hdc, COLORREF(HEADER_VERSION));
        let version = RECT {
            left: client.right / 2,
            right: client.right - scale(layout::MARGIN),
            ..header
        };
        let version_text = self.version.borrow().clone();
        draw_text(
            hdc,
            &version_text,
            version,
            DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX,
        );

        let view = self.view.borrow().clone();
        let (x, y, w, h) = layout::STATUS_DOT;
        let dot = CreateSolidBrush(COLORREF(logic::dot_color(view.dot)));
        let previous_brush = SelectObject(hdc, dot);
        let previous_pen = SelectObject(hdc, GetStockObject(NULL_PEN));
        let _ = Ellipse(hdc, scale(x), scale(y), scale(x + w), scale(y + h));
        SelectObject(hdc, previous_pen);
        SelectObject(hdc, previous_brush);
        let _ = DeleteObject(dot);
        SetTextColor(hdc, COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
        // the first line's vertical centre is the dot's at every DPI: the line height is measured on this DC, with
        // the status text's font (the body font) selected; a long message wraps to a second line below
        let mut metrics = TEXTMETRICW::default();
        let measured = GetTextMetricsW(hdc, &mut metrics).as_bool() && metrics.tmHeight > 0;
        let line_height = if measured { metrics.tmHeight } else { scale(16) }; // the dialog font's usual line
        let (x, y, w, h) = layout::STATUS_TEXT;
        let text = RECT {
            left: scale(x),
            top: layout::text_top(dpi, line_height),
            right: scale(x + w),
            bottom: scale(y + h),
        };
        draw_text(hdc, &view.text, text, DT_WORDBREAK | DT_NOPREFIX);

        SelectObject(hdc, previous_font);
        let _ = EndPaint(self.hwnd, &ps);
    }

    // ---- settings and controls -----------------------------------------------------------------------------

    /// Puts the saved settings into the controls.
    fn fill_controls(&self) {
        self.loading.set(true);
        let hwnd = self.hwnd;
        let settings = self.settings.borrow().clone();
        controls::set_text(hwnd, ID_GAME, &settings.game_dir);
        controls::set_text(hwnd, ID_SERVER, &settings.server);
        controls::set_text(hwnd, ID_LOGIN_PORT, &settings.login_port.to_string());
        controls::set_text(hwnd, ID_REST_PORT, &settings.rest_port.to_string());
        controls::set_checked(hwnd, ID_WINDOWED, settings.display == Display::Windowed);
        controls::set_checked(hwnd, ID_FULLSCREEN, settings.display == Display::Fullscreen);
        controls::set_checked(hwnd, ID_TRAY, settings.tray_on_close);
        controls::set_checked(hwnd, ID_STARTUP, startup::is_enabled()); // the registry is this checkbox's state
        let (labels, values, selected) =
            logic::resolution_items(display::current(), &display::modes(), settings.resolution);
        controls::combo_fill(hwnd, ID_RESOLUTION, &labels, selected);
        *self.resolutions.borrow_mut() = values;
        self.update_enabled();
        self.loading.set(false);
    }

    /// The settings as the controls show them now (the optional keys stay as they were loaded).
    fn read_controls(&self) -> Settings {
        let hwnd = self.hwnd;
        let mut settings = self.settings.borrow().clone();
        settings.game_dir = controls::text(hwnd, ID_GAME).trim().to_string();
        settings.server = controls::text(hwnd, ID_SERVER).trim().to_string();
        settings.login_port = controls::text(hwnd, ID_LOGIN_PORT).trim().parse().unwrap_or(0);
        settings.rest_port = controls::text(hwnd, ID_REST_PORT).trim().parse().unwrap_or(0);
        settings.display = if controls::checked(hwnd, ID_FULLSCREEN) {
            Display::Fullscreen
        } else {
            Display::Windowed
        };
        let chosen = controls::combo_selected(hwnd, ID_RESOLUTION)
            .and_then(|index| self.resolutions.borrow().get(index).copied());
        if let Some(resolution) = chosen {
            settings.resolution = resolution;
        }
        settings.tray_on_close = controls::checked(hwnd, ID_TRAY);
        settings
    }

    /// Every change is saved at once. A changed server or port asks for a new status check.
    fn commit_edits(&self) {
        if self.closed.get() {
            // the controls of a destroyed window read blank: saving them would wipe settings.ini
            return;
        }
        let old = self.settings.borrow().clone();
        let new = self.read_controls();
        if new == old {
            return;
        }
        *self.settings.borrow_mut() = new.clone();
        self.save();
        if new.game_dir != old.game_dir {
            self.refresh_version();
        }
        if new.display != old.display {
            self.update_enabled();
        }
        if (&new.server, new.login_port, new.rest_port) != (&old.server, old.login_port, old.rest_port) {
            self.request_status();
        }
    }

    /// Saves typed text that still waits for its timer.
    fn flush_edits(&self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_EDIT);
        }
        self.commit_edits();
    }

    /// A failed save shows on the status line and, once per distinct failure, in a message box: the next status
    /// check overwrites the status line at once.
    fn save(&self) {
        if let Some(text) = &self.read_error {
            // settings.ini could not be read: the defaults must never be saved over it
            self.set_view(StatusView::new(Dot::Amber, text.clone()));
            return;
        }
        let result = self.settings.borrow().save(&self.settings_path);
        let error = result.err().map(|e| format!("The settings could not be saved: {e}"));
        let tell = logic::tell_save_error(&mut self.save_error.borrow_mut(), error.as_deref());
        // both borrows ended with their statements: the message box runs its own message loop (rule 2 of Task 13)
        if let Some(text) = error {
            self.set_view(StatusView::new(Dot::Amber, text.clone()));
            if tell {
                self.message(&text, MB_ICONWARNING);
            }
        }
    }

    /// The header shows the client version of the chosen game folder.
    fn refresh_version(&self) {
        let folder = PathBuf::from(self.settings.borrow().game_dir.clone());
        let text = match detect::resolve_game_dir(&folder) {
            Some(game_dir) => match detect::client_version(&game_dir) {
                Some(version) => format!("Client {version}"),
                None => "Client found".to_string(),
            },
            None => "Game folder not set".to_string(),
        };
        *self.version.borrow_mut() = text;
        self.invalidate(None);
    }

    /// The Resolution list is greyed while Full screen is chosen and the client ignores its resolution setting.
    fn update_enabled(&self) {
        let fullscreen = self.settings.borrow().display == Display::Fullscreen;
        controls::enable(
            self.hwnd,
            ID_RESOLUTION,
            logic::resolution_enabled(fullscreen, wtf::FULLSCREEN_RESOLUTION),
        );
    }

    /// The status row's button, whatever its label, is off while Play's checks or a session run (the play gate is
    /// busy) and while the elevated helper runs (its UAC prompt may be open).
    fn update_button(&self) {
        let on = !self.gate.is_busy() && !self.helper_running.get();
        controls::enable(self.hwnd, ID_PLAY, on);
    }

    fn browse(&self) {
        let Some(picked) = dialogs::pick(self.hwnd, dialogs::Pick::Folder) else {
            return;
        };
        match detect::resolve_game_dir(&picked) {
            Some(game_dir) => self.set_game_dir(&game_dir),
            None => {
                self.message(
                    "Wow.exe was not found in that folder or in its _forever_ folder.",
                    MB_ICONWARNING,
                );
            }
        }
    }

    fn detect(&self) {
        match detect::find() {
            Some(game_dir) => self.set_game_dir(&game_dir),
            None => {
                let text = "The game was not found. Choose the folder that holds Wow.exe with Browse \
                            (World of Warcraft\\_forever_).";
                self.message(text, MB_ICONINFORMATION);
            }
        }
    }

    fn set_game_dir(&self, game_dir: &Path) {
        controls::set_text(self.hwnd, ID_GAME, &game_dir.display().to_string());
        self.flush_edits();
    }

    /// A message box over the window.
    fn message(&self, text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
        let text = wide(text);
        unsafe { MessageBoxW(self.hwnd, PCWSTR(text.as_ptr()), TITLE, style) }
    }

    // ---- the status line -----------------------------------------------------------------------------------

    /// Shows a status. The view's fix is also the button's: its label says what a click does (`press`).
    fn set_view(&self, view: StatusView) {
        controls::set_text(self.hwnd, ID_PLAY, logic::button_label(view.fix));
        *self.view.borrow_mut() = view;
        self.invalidate(Some(status_rect(self.dpi.get())));
    }

    /// Starts a status check on a background thread. Its result is shown only if no newer check was asked for.
    fn request_status(&self) {
        if self.gate.is_busy() {
            return; // the status line shows the session
        }
        let (server, login_port, rest_port) = {
            let settings = self.settings.borrow();
            (settings.server.clone(), settings.login_port, settings.rest_port)
        };
        let seq = self.sequence.next();
        self.set_view(StatusView::new(Dot::Grey, logic::CHECKING));
        let inbox = self.inbox.clone();
        thread::spawn(move || {
            let status = check::run(&server, login_port, rest_port);
            inbox.post(Note::Status { seq, status });
        });
    }

    fn on_note(&self, note: Note) {
        match note {
            Note::Status { seq, status } => {
                // a result older than the latest request is dropped; so is any result once Play has begun
                if self.sequence.is_current(seq) && !self.gate.is_busy() {
                    self.set_view(logic::view_of_check(&status, self.read_error.as_deref()));
                }
            }
            Note::Preflight { result, status } => self.on_preflight(result, status),
            Note::Session(event) => self.on_session_event(event),
            Note::Elevated { task, outcome } => self.on_elevated(task, outcome),
        }
    }

    // ---- commands, tray, closing ---------------------------------------------------------------------------

    fn on_command(&self, id: i32, code: u32) {
        if self.loading.get() {
            return;
        }
        match (id, code) {
            (ID_GAME | ID_SERVER | ID_LOGIN_PORT | ID_REST_PORT, controls::EN_CHANGE) => unsafe {
                SetTimer(self.hwnd, TIMER_EDIT, EDIT_DELAY_MS, None); // restarts with every key
            },
            (ID_WINDOWED | ID_FULLSCREEN | ID_TRAY, controls::BN_CLICKED)
            | (ID_RESOLUTION, controls::CBN_SELCHANGE) => self.commit_edits(),
            (ID_STARTUP, controls::BN_CLICKED) => {
                startup::set_enabled(controls::checked(self.hwnd, ID_STARTUP));
                controls::set_checked(self.hwnd, ID_STARTUP, startup::is_enabled());
                // show what the registry says
            }
            (ID_BROWSE, controls::BN_CLICKED) => self.browse(),
            (ID_DETECT, controls::BN_CLICKED) => self.detect(),
            (ID_PLAY, controls::BN_CLICKED) => self.press(),
            _ => {}
        }
    }

    /// The status row's button: Play, or the fix that the status line names ("Fix hosts…", "Trust CA…"), as its
    /// label says. The tray menu's Play calls `play` itself.
    fn press(&self) {
        let fix = self.view.borrow().fix; // copied out: no borrow may live across what follows (rule 2 of Task 13)
        if logic::button_plays(fix) {
            self.play();
        } else {
            self.fix();
        }
    }

    /// Makes the window visible and brings it to the front, without touching the status line.
    fn reveal(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNORMAL); // also restores a minimised window
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    /// Opens the window (from the tray, or for a second start) and checks the status.
    fn show(&self) {
        self.reveal();
        self.request_status();
    }

    /// The tray icon was clicked; `mouse_message` says how.
    fn on_tray(&self, mouse_message: u32) {
        match mouse_message {
            WM_LBUTTONUP => self.show(),
            WM_RBUTTONUP => match tray::menu(self.hwnd, !self.gate.is_busy()) {
                Some(tray::MENU_PLAY) => self.play(),
                Some(tray::MENU_OPEN) => self.show(),
                Some(tray::MENU_EXIT) => self.exit(),
                _ => {}
            },
            _ => {}
        }
    }

    /// The close button (X): hide to the tray or exit, by the rule in `logic::on_close`. "The game runs" means that a
    /// session exists. While Play's checks run (the gate is busy, no session yet) nothing would keep running behind a
    /// hidden window, so the tray checkbox decides. If the window goes, the checks' worker later posts its result to
    /// a destroyed window (the inbox is its own, shared): nobody handles it, so no session starts after the exit.
    fn on_close(&self) {
        self.flush_edits();
        let tray_on_close = self.settings.borrow().tray_on_close;
        let game_running = self.session.borrow().is_some();
        match logic::on_close(game_running, tray_on_close, self.notice_shown.get()) {
            CloseAction::Exit => self.exit(),
            CloseAction::Hide {
                notice,
                exit_when_game_ends,
            } => {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.close_pending.set(exit_when_game_ends); // the latest close decides
                if notice {
                    self.notice_shown.set(true);
                    let text = "The login relay and the key watcher stay in the tray while the game runs.";
                    tray::notice(self.hwnd, "WoW Forever keeps running", text);
                }
            }
        }
    }

    /// Ends the launcher. While the game runs it asks first: the relay and the key watcher stop with it.
    /// `DestroyWindow` is the last thing done here, and nothing else destroys the main window (rule 3 of Task 13).
    /// After it, calls on the controls do nothing, which is harmless, with one exception: the controls read blank,
    /// and saving them would wipe settings.ini. So `closed` is set just before it, and `commit_edits` (the only way
    /// the controls are saved) does nothing from then on, also in a handler that returns from a message box later.
    fn exit(&self) {
        let game_running = self.session.borrow().is_some();
        if game_running && self.message(logic::EXIT_QUESTION, MB_YESNO | MB_ICONWARNING) != IDYES {
            return;
        }
        self.flush_edits();
        self.closed.set(true);
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    fn on_destroy(&self) {
        let session = self.session.borrow_mut().take();
        drop(session); // stops the relay and the key watcher; the game keeps running
        tray::remove(self.hwnd);
        unsafe {
            let _ = DeleteObject(self.body_font.get());
            let _ = DeleteObject(self.header_font.get());
            let dialog_font = self.dialog_font.get(); // an owned Trust CA dialog is destroyed with the window
            if !dialog_font.0.is_null() {
                let _ = DeleteObject(dialog_font);
            }
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if message == WM_NCCREATE {
        let app = Box::into_raw(Box::new(App::new(hwnd)));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as isize);
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const App;
    if pointer.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let app = &*pointer;
    match message {
        WM_CREATE => app.on_create(),
        WM_COMMAND => app.on_command((wparam.0 & 0xFFFF) as i32, ((wparam.0 >> 16) & 0xFFFF) as u32),
        WM_TIMER if wparam.0 == TIMER_EDIT => app.flush_edits(),
        WM_TIMER if wparam.0 == TIMER_TRAY => app.retry_tray(),
        WM_PAINT => app.paint(),
        WM_DPICHANGED => {
            let suggested = *(lparam.0 as *const RECT);
            app.apply_dpi(((wparam.0 >> 16) & 0xFFFF) as u32, Some(&suggested));
        }
        WM_APP_INBOX => {
            while let Some(note) = app.inbox.take() {
                app.on_note(note);
            }
        }
        tray::CALLBACK => app.on_tray((lparam.0 & 0xFFFF) as u32),
        WM_CLOSE => app.on_close(),
        WM_DESTROY => {
            app.on_destroy();
            PostQuitMessage(0);
        }
        WM_NCDESTROY => {
            // The state is not freed here: a handler that is still running goes on using it (the inbox loop, or
            // a handler that waits in a message box). `run` frees it after the message loop.
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        other if other == app.taskbar_created => app.add_tray_icon(),
        other if other == app.show_message => app.show(),
        _ => return DefWindowProcW(hwnd, message, wparam, lparam),
    }
    LRESULT(0)
}

/// A second start: bring the first launcher's window forward.
unsafe fn show_first_instance() {
    if let Ok(first) = FindWindowW(CLASS, PCWSTR::null()) {
        let mut process = 0u32;
        GetWindowThreadProcessId(first, Some(&mut process));
        let _ = AllowSetForegroundWindow(process);
        let _ = PostMessageW(first, RegisterWindowMessageW(SHOW_MESSAGE), WPARAM(0), LPARAM(0));
    }
}

/// The release exe has no console and aborts on a panic: say why first.
fn set_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let text = wide(&format!("The launcher has to close.\n\n{info}"));
        unsafe {
            MessageBoxW(None, PCWSTR(text.as_ptr()), w!("WoW Forever Launcher"), MB_ICONERROR);
        }
    }));
}

/// The launcher in window mode. `start_hidden`: only the tray icon (Windows startup); nothing runs until Play.
pub fn run(start_hidden: bool) -> i32 {
    unsafe {
        let _instance = CreateMutexW(None, false, INSTANCE_MUTEX); // kept until the process ends
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if !start_hidden {
                show_first_instance();
            }
            return 0;
        }
        set_panic_hook();
        let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES,
        });
        let instance = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let icon = load_icon();
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hIcon: icon,
            hIconSm: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: GetSysColorBrush(COLOR_3DFACE),
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return 1;
        }
        // the size is set for the monitor's DPI when the window is created (App::apply_dpi)
        let created = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            TITLE,
            window_style(),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            layout::CLIENT.0,
            layout::CLIENT.1,
            None,
            None,
            instance,
            None,
        );
        let Ok(hwnd) = created else { return 1 };
        let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App; // made when the window was created
        if !start_hidden {
            let _ = PostMessageW(hwnd, RegisterWindowMessageW(SHOW_MESSAGE), WPARAM(0), LPARAM(0));
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            // Tab, Shift+Tab and the arrow keys move between the controls of the window the message is for
            let root = GetAncestor(message.hwnd, GA_ROOT);
            if !root.0.is_null() && IsDialogMessageW(root, &message).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        // the message loop has ended, so no handler runs any more: now the window's state can go
        if !app.is_null() {
            drop(Box::from_raw(app));
        }
        0
    }
}
