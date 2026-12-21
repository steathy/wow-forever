//! The Play flow: the checks on a worker thread, the questions, the session, what the session reports (the window
//! hides at the first key written and comes back when the game ends), and Quit game.
use std::sync::Arc;
use std::thread;

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    IsWindowVisible, PostMessageW, ShowWindow, IDYES, MB_ICONQUESTION, MB_ICONWARNING, MB_YESNO, SW_HIDE, SW_SHOW,
    WM_CLOSE,
};

use super::layout::{
    ID_BROWSE, ID_DETECT, ID_FULLSCREEN, ID_GAME, ID_LOGIN_PORT, ID_PLAY, ID_QUIT, ID_RESOLUTION, ID_REST_PORT,
    ID_SERVER, ID_WINDOWED,
};
use super::logic::{self, Dot, StatusView};
use super::{controls, tray, App, Note};
use crate::check::{self, Status};
use crate::display;
use crate::session::{self, Decision, Event, PlayRequest, RealSystem, Session, StartError};

impl App {
    /// The button when it says "Play" (`press`), and Play in the tray menu.
    pub(super) fn play(&self) {
        if !self.gate.try_begin() {
            return; // one session at a time: a second click does nothing
        }
        self.flush_edits();
        let settings = self.settings.borrow().clone();
        let req = match PlayRequest::from_settings(&settings, display::current()) {
            Ok(req) => req,
            Err(text) => {
                self.play_ended(StatusView::new(Dot::Red, text));
                return;
            }
        };
        self.set_running(true);
        let _ = self.sequence.next(); // a status check that is still running must not overwrite what follows
        self.set_view(StatusView::new(Dot::Grey, logic::CHECKING));
        *self.pending.borrow_mut() = Some(req.clone());
        let inbox = self.inbox.clone();
        thread::spawn(move || {
            // the hard checks and the Attach/launch decision: nothing is written, no port is opened. Only a Wow.exe
            // of the chosen folder counts as the game.
            let result = session::preflight(&req, &RealSystem::new(&req.game_dir));
            // the TLS checks are advisory and run only when the hard checks passed
            let status = if result.is_ok() {
                Some(check::run(&req.server, req.login_port, req.rest_port))
            } else {
                None
            };
            inbox.post(Note::Preflight { result, status });
        });
    }

    /// The checks are done: the questions, then the session.
    pub(super) fn on_preflight(&self, result: Result<Decision, StartError>, status: Option<Status>) {
        let Some(req) = self.pending.borrow_mut().take() else {
            return;
        };
        let decision = match result {
            Ok(decision) => decision,
            Err(error) => {
                self.play_ended(logic::view_of_start_error(&error));
                return;
            }
        };
        // Play's own check found the relay's ports taken: said before any question (the bind still checks again)
        if let Some(view) = status.as_ref().and_then(logic::play_stopper) {
            self.play_ended(view);
            return;
        }
        if let Some(status) = status.filter(Status::is_advisory) {
            self.reveal();
            if self.message(&logic::advisory_question(&status), MB_YESNO | MB_ICONWARNING) != IDYES {
                self.play_ended(logic::view_of_status(&status));
                return;
            }
        }
        if let Decision::Attach(game) = &decision {
            self.reveal();
            if self.message(&logic::attach_question(game), MB_YESNO | MB_ICONQUESTION) != IDYES {
                self.play_ended(StatusView::new(
                    Dot::Grey,
                    "Nothing was changed: the running game was not attached.",
                ));
                return;
            }
        }
        // bind both relay ports, then (launch only) write the WTF and start the game, then the key watcher
        let inbox = self.inbox.clone();
        let on_event = Box::new(move |event: Event| inbox.post(Note::Session(event)));
        match session::start(&req, &decision, &RealSystem::new(&req.game_dir), on_event) {
            Ok(session) => {
                let text = logic::running_text(session.pid());
                *self.session.borrow_mut() = Some(session);
                self.first_key_seen.set(false); // the new session's one chance to hide is still to come
                self.show_quit(true);
                self.set_view(StatusView::new(Dot::Amber, text));
                tray::set_tip(self.hwnd, logic::tray_tip(true));
            }
            Err(error) => self.play_ended(logic::view_of_start_error(&error)),
        }
    }

    /// Play did not lead to a session: Play is possible again, and the window says why.
    fn play_ended(&self, view: StatusView) {
        *self.pending.borrow_mut() = None;
        self.gate.finish();
        self.set_running(false);
        self.show_quit(false);
        self.set_view(view);
        if !self.is_visible() {
            self.reveal(); // Play came from the tray menu: the reason must be seen
        }
    }

    /// What the key watcher reports; the status line follows the session.
    pub(super) fn on_session_event(&self, event: Event) {
        let no_session = self.session.borrow().is_none();
        if no_session {
            return; // a late report of a session that was stopped
        }
        let server = self.settings.borrow().server.clone();
        self.set_view(logic::view_of_event(&event, &server));
        if event == Event::KeyWritten {
            // the session's one chance to hide, whether the window hides now or not
            let first_key_seen = self.first_key_seen.replace(true);
            let tray_icon = tray::exists(self.hwnd, logic::tray_tip(true));
            if logic::hides_on(&event, first_key_seen, self.is_visible(), tray_icon) {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.auto_hidden.set(true);
                if !self.notice_shown.get() {
                    self.notice_keeps_running();
                }
            }
        }
        if event != Event::Ended {
            return;
        }
        // the game exited: the watcher has stopped the relay and closed its handle; the session's own goes with it
        let ended = self.session.borrow_mut().take();
        drop(ended); // waits for the watcher thread, which is returning
        self.gate.finish();
        self.set_running(false);
        self.show_quit(false);
        tray::set_tip(self.hwnd, logic::tray_tip(false));
        // The tray rule first: the window was closed (X) during the game with the tray checkbox off and is still
        // hidden, so it closes now, by the close button's own rule. The close is posted, never done here: this
        // handler runs inside the inbox loop, which goes on after it returns. Otherwise a window that the auto-hide
        // hid, and that is still hidden, comes back (with "The game was closed.").
        let close_pending = self.close_pending.replace(false);
        let auto_hidden = self.auto_hidden.replace(false); // it ends with the session
        let visible = self.is_visible();
        if close_pending && !visible {
            unsafe {
                let _ = PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        } else if logic::comes_back(auto_hidden, visible, close_pending) {
            self.reveal();
        }
    }

    /// The status row shows the red Quit game button while a session runs and Play otherwise; the keyboard focus
    /// moves with it.
    fn show_quit(&self, quit: bool) {
        let (shown, hidden) = if quit { (ID_QUIT, ID_PLAY) } else { (ID_PLAY, ID_QUIT) };
        let (shown, hidden) = (controls::get(self.hwnd, shown), controls::get(self.hwnd, hidden));
        unsafe {
            let _ = ShowWindow(shown, SW_SHOW);
            if GetFocus() == hidden {
                let _ = SetFocus(shown);
            }
            let _ = ShowWindow(hidden, SW_HIDE);
        }
    }

    /// Quit game (the button, or Quit game… in the tray menu): asks first, then ends only the game the user
    /// confirmed. The session's handle is taken before the question; after Yes it is used only while the session
    /// still holds it, and `terminate` leaves a game alone that has exited meanwhile. The watcher's `Ended` does the
    /// rest (the relay stops, "The game was closed.", Play returns).
    pub(super) fn quit_game(&self) {
        let game = self.session.borrow().as_ref().map(Session::game);
        let Some(game) = game else {
            return;
        };
        // no borrow lives on into the message box's own message loop (rule 2 of Task 13)
        if self.message(logic::QUIT_QUESTION, MB_YESNO | MB_ICONWARNING) != IDYES {
            return;
        }
        let same = self
            .session
            .borrow()
            .as_ref()
            .map_or(false, |session| Arc::ptr_eq(&session.game(), &game));
        if !same {
            return; // the session ended while the box was open (and perhaps another started)
        }
        if let Err(error) = game.terminate() {
            let text = logic::quit_failed(error.raw_os_error(), &error.to_string());
            self.message(&text, MB_ICONWARNING);
        }
    }

    /// While a session starts or runs, what it was started with cannot be changed, and Play is off. Called right
    /// after the play gate changes, so the button's rule (`update_button`) sees the same state.
    pub(super) fn set_running(&self, running: bool) {
        for id in [
            ID_GAME,
            ID_BROWSE,
            ID_DETECT,
            ID_SERVER,
            ID_LOGIN_PORT,
            ID_REST_PORT,
            ID_WINDOWED,
            ID_FULLSCREEN,
            ID_RESOLUTION,
        ] {
            controls::enable(self.hwnd, id, !running);
        }
        self.update_button(); // also off while the elevated helper runs
        if !running {
            self.update_enabled(); // the Resolution list has its own rule
        }
    }

    fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }
}
