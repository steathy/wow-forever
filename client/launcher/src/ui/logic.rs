//! What the window shows: the status line for a check result, a failed start and a session event; what the
//! close button does; when a failed save is told; the Resolution list. No window is needed for any of it.

use crate::check::Status;
use crate::elevate::{self, Outcome};
use crate::keys::GameProcess;
use crate::session::{Event, StartError};
use crate::settings::Resolution;

/// The status line's dot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dot {
    Grey,
    Green,
    Amber,
    Red,
}

/// What the status row's one button offers besides Play (`button_label`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    /// Nothing to fix: the button plays.
    None,
    /// "Fix hosts…": the hosts line, through one UAC prompt.
    Hosts,
    /// "Trust CA…": the certificate dialog, then one UAC prompt.
    Ca,
}

/// Everything the status line shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusView {
    pub dot: Dot,
    pub text: String,
    pub fix: Fix,
}

impl StatusView {
    /// A status without a fix: the button plays.
    pub fn new(dot: Dot, text: impl Into<String>) -> StatusView {
        StatusView {
            dot,
            text: text.into(),
            fix: Fix::None,
        }
    }
}

/// The status row's one button follows the status line's fix: with a wrong portal, or a server CA that is not
/// trusted, Play cannot log in anyway, so the button offers the fix instead. Its label:
pub fn button_label(fix: Fix) -> &'static str {
    match fix {
        Fix::None => "Play",
        Fix::Hosts => "Fix hosts…",
        Fix::Ca => "Trust CA…",
    }
}

/// What a click on it does: Play when nothing needs fixing, the fix otherwise. The tray menu's Play always plays.
pub fn button_plays(fix: Fix) -> bool {
    fix == Fix::None
}

/// Shown while a check runs.
pub const CHECKING: &str = "Checking…";

/// What a status text that does not fit in its two lines ends with.
pub const DETAILS: &str = "… (click for details)";

/// What the status line paints, and whether the text was cut: the whole text when it fits; otherwise a start of it,
/// cut at a space (or inside a word that is longer than the box), followed by `DETAILS`. `fits` measures a candidate
/// exactly as it would be painted. The cut is found by halving, as if a longer start never fitted where a shorter one
/// does not; word wrap does not promise that (`DETAILS` is glued to the last word), so the start may not be the
/// longest that fits, but only a candidate that was measured as fitting is ever returned.
pub fn fit_status(text: &str, fits: &dyn Fn(&str) -> bool) -> (String, bool) {
    if text.is_empty() || fits(text) {
        return (text.to_string(), false);
    }
    let with = |end: usize| format!("{}{DETAILS}", text[..end].trim_end());
    // the last of these cut positions (rising) at which the start, with DETAILS, still fits
    let longest = |cuts: &[usize]| -> Option<usize> {
        let (mut fitting, mut too_long) = (0usize, cuts.len()); // cuts[..fitting] fit, cuts[too_long..] do not
        while fitting < too_long {
            let middle = (fitting + too_long) / 2;
            if fits(&with(cuts[middle])) {
                fitting = middle + 1;
            } else {
                too_long = middle;
            }
        }
        fitting.checked_sub(1).map(|i| cuts[i])
    };
    let spaces: Vec<usize> = text
        .char_indices()
        .filter(|&(i, c)| i > 0 && c.is_whitespace())
        .map(|(i, _)| i)
        .collect();
    if let Some(end) = longest(&spaces) {
        return (with(end), true);
    }
    let characters: Vec<usize> = text.char_indices().map(|(i, _)| i).filter(|&i| i > 0).collect();
    match longest(&characters) {
        Some(end) => (with(end), true),
        None => (DETAILS.to_string(), true),
    }
}

/// The message box with a status line's whole text warns for a red or amber dot, and informs otherwise.
pub fn details_warn(dot: Dot) -> bool {
    matches!(dot, Dot::Red | Dot::Amber)
}

pub fn view_of_status(status: &Status) -> StatusView {
    let (dot, fix) = match status {
        Status::Ready => (Dot::Green, Fix::None),
        Status::NoServer => (Dot::Grey, Fix::None),
        Status::BadServer(_) | Status::Ports(_) | Status::Unreachable(_) => (Dot::Red, Fix::None),
        Status::NeedHosts(_) => (Dot::Red, Fix::Hosts),
        Status::NeedCa(_) => (Dot::Red, Fix::Ca),
    };
    StatusView {
        dot,
        text: status.text(),
        fix,
    }
}

/// A status from Play's own check that ends Play before its questions: the relay's ports cannot be opened (Play's
/// preflight already refused every other non-advisory status). `None`: Play goes on.
pub fn play_stopper(status: &Status) -> Option<StatusView> {
    match status {
        Status::Ports(_) => Some(view_of_status(status)),
        _ => None,
    }
}

/// The status line after a fix's helper did not simply succeed. `text`: the helper's message; `fix`: the button's
/// fix before. A cancelled prompt is amber and the fix can be tried again; code 13 (hosts fixed, DNS cache not
/// emptied) is amber and the button plays (Play checks the portal again; a second elevated edit would only risk the
/// backup); any other failure is red and keeps the fix.
pub fn view_of_helper(outcome: &Outcome, text: String, fix: Fix) -> StatusView {
    match outcome {
        Outcome::Cancelled => StatusView {
            dot: Dot::Amber,
            text,
            fix,
        },
        Outcome::Exit(code) if elevate::split_code(*code).0 == elevate::EXIT_HOSTS_NO_FLUSH => StatusView {
            dot: Dot::Amber,
            text,
            fix: Fix::None,
        },
        _ => StatusView {
            dot: Dot::Red,
            text,
            fix,
        },
    }
}

/// Where a helper result that is not a plain success is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelperRoute {
    pub status_line: bool,
    pub message_box: bool,
}

/// During a session the status line belongs to the session, and a hidden window's line is replaced by a status
/// check as soon as the window is opened: then the result goes to a message box. A cancelled prompt needs no box
/// (the user just answered it).
pub fn helper_route(outcome: &Outcome, session_busy: bool, window_visible: bool) -> HelperRoute {
    let cancelled = *outcome == Outcome::Cancelled;
    HelperRoute {
        status_line: !session_busy,
        message_box: !cancelled && (session_busy || !window_visible),
    }
}

/// The message box when the Trust CA window cannot be created. `error`: Windows' text.
pub fn dialog_failed(error: &str) -> String {
    format!("The Trust CA window could not be opened: {error}.")
}

pub fn view_of_start_error(error: &StartError) -> StatusView {
    let fix = if matches!(error, StartError::Portal(_)) {
        Fix::Hosts
    } else {
        Fix::None
    };
    StatusView {
        dot: Dot::Red,
        text: error.text(),
        fix,
    }
}

/// The status line while a session runs (spec section 5, step 6).
pub fn view_of_event(event: &Event, server: &str) -> StatusView {
    match event {
        Event::Connected => StatusView::new(Dot::Amber, "The game connected through the relay."),
        Event::RelayError(e) => StatusView::new(Dot::Red, format!("Relay: could not reach {server} on port {e}")),
        Event::KeyWritten => StatusView::new(
            Dot::Green,
            "Server key written. If the first login fails, log in again without closing the game.",
        ),
        Event::KeyRewritten => StatusView::new(Dot::Green, "The game put its own key back: server key written again."),
        Event::WriteFailed { code, text } => {
            let hint = if *code == Some(5) {
                " Does the game run as administrator?"
            } else {
                ""
            };
            StatusView::new(
                Dot::Red,
                format!("Could not write the server key into the game: {text}.{hint}"),
            )
        }
        Event::SeveralTables(n) => {
            StatusView::new(Dot::Amber, format!("{n} key tables found: waiting for one key table."))
        }
        Event::Ended => StatusView::new(Dot::Grey, "The game was closed."),
    }
}

/// Whether the window hides to the tray on this session event. The first `KeyWritten` of a session is its one
/// chance, whatever happens then: it hides a window that is visible while the tray icon exists. A window that was
/// hidden then (Play from the tray menu) and opened later stays open on a later `KeyWritten` (a game that rebuilds
/// its key table gets the key again), and without a tray icon the window never hides. `first_key_seen`: a
/// `KeyWritten` came before in this session.
pub fn hides_on(event: &Event, first_key_seen: bool, visible: bool, tray_icon: bool) -> bool {
    *event == Event::KeyWritten && !first_key_seen && visible && tray_icon
}

/// Whether the window comes back when the game ends: only when the auto-hide hid it and it is still hidden. The tray
/// rule wins: with X pressed during the game (`close_pending`) the launcher exits instead.
pub fn comes_back(auto_hidden: bool, visible: bool, close_pending: bool) -> bool {
    auto_hidden && !visible && !close_pending
}

/// Quit game asks first (Yes/No).
pub const QUIT_QUESTION: &str = "Force the game to close? Windows ends it at once, as if it crashed.";

/// The message box when Windows refuses to end the game: Windows' number (if any) and text; the hint only for access
/// denied.
pub fn quit_failed(code: Option<i32>, text: &str) -> String {
    let hint = if code == Some(5) {
        " The game probably runs as administrator: close it in the game."
    } else {
        ""
    };
    format!("The game could not be closed: {text}.{hint}")
}

/// The status line right after a session started.
pub fn running_text(pid: u32) -> String {
    format!(
        "Game running (process {pid}). Log in: the login goes through the launcher, and the server key is written \
         when you press Log in."
    )
}

/// The advisory checks are red: the reason, and the question.
pub fn advisory_question(status: &Status) -> String {
    format!("{}\n\nPlay anyway?", status.text())
}

/// One game is running already: which one, and what attaching does.
pub fn attach_question(game: &GameProcess) -> String {
    let which = if game.path.is_empty() {
        format!("process {}", game.pid)
    } else {
        format!("process {}, {}", game.pid, game.path)
    };
    format!(
        "The game is already running ({which}).\n\nAttach to it? The launcher then runs the login relay and writes \
         the server key for that game. The game's settings file is not changed."
    )
}

/// Exit from the tray while the game runs.
pub const EXIT_QUESTION: &str = "The game is still running.\n\nIf the launcher exits, the login relay and the key \
                                 watcher stop. The game keeps running, but you cannot log in again until the launcher \
                                 runs again and attaches to it.\n\nExit the launcher?";

/// Whether a failed save is told in a message box. The status line alone is not enough: the next status check
/// overwrites it at once. Each failure is told once: the edit timer saves after every pause in typing, and the same
/// error again stays quiet. `told` is the last failure told, `error` this save's (`None`: it worked, which forgets
/// the last one, so a later failure is told again).
pub fn tell_save_error(told: &mut Option<String>, error: Option<&str>) -> bool {
    match error {
        None => {
            *told = None;
            false
        }
        Some(text) if told.as_deref() == Some(text) => false,
        Some(text) => {
            *told = Some(text.to_string());
            true
        }
    }
}

/// The dot's colour as a COLORREF (0x00BBGGRR).
pub fn dot_color(dot: Dot) -> u32 {
    match dot {
        Dot::Grey => 0x008C8C8C,
        Dot::Green => 0x003C9600,
        Dot::Amber => 0x000096DC,
        Dot::Red => 0x002828C8,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAction {
    /// Close the window and end the launcher.
    Exit,
    /// Hide to the tray. `notice`: tell the user that the relay and the key watcher keep running.
    /// `exit_when_game_ends`: the user wanted to close, so the launcher exits when the game does.
    Hide { notice: bool, exit_when_game_ends: bool },
}

/// What the close button (X) does. While the game runs the window always hides; otherwise the tray checkbox
/// decides.
pub fn on_close(game_running: bool, tray_on_close: bool, notice_shown: bool) -> CloseAction {
    if game_running {
        CloseAction::Hide {
            notice: !notice_shown,
            exit_when_game_ends: !tray_on_close,
        }
    } else if tray_on_close {
        CloseAction::Hide {
            notice: false,
            exit_when_game_ends: false,
        }
    } else {
        CloseAction::Exit
    }
}

/// The Resolution list: "System (W×H)" first, then the monitor's modes; a saved size the monitor no longer
/// offers is kept at the end. Returns the labels, their values, and the index of the saved one.
pub fn resolution_items(
    current: (u32, u32),
    modes: &[(u32, u32)],
    saved: Resolution,
) -> (Vec<String>, Vec<Resolution>, usize) {
    let mut labels = vec![format!("System ({}×{})", current.0, current.1)];
    let mut values = vec![Resolution::System];
    for &(w, h) in modes {
        labels.push(format!("{w}×{h}"));
        values.push(Resolution::Size(w, h));
    }
    if let Resolution::Size(w, h) = saved {
        if !values.contains(&saved) {
            labels.push(format!("{w}×{h}"));
            values.push(saved);
        }
    }
    let selected = values.iter().position(|value| *value == saved).unwrap_or(0);
    (labels, values, selected)
}

/// The Resolution list is greyed while Full screen is chosen and the client ignores GxFullscreenResolution.
pub fn resolution_enabled(fullscreen: bool, fullscreen_resolution: bool) -> bool {
    !fullscreen || fullscreen_resolution
}

/// The status line and the message box when settings.ini exists but cannot be read. `error`: Windows' text.
pub fn settings_unreadable(error: &str) -> String {
    format!(
        "settings.ini could not be read: {error}. The defaults are shown and nothing is saved until the launcher is \
         restarted with a readable file."
    )
}

/// The status line for a status check's result. While settings.ini could not be read and no server is entered (the
/// defaults are shown), the warning about the file stays instead of "Enter the server's address.": the window
/// shows it after the file's message box, and the status check that follows at once must not take it away.
pub fn view_of_check(status: &Status, read_error: Option<&str>) -> StatusView {
    match (status, read_error) {
        (Status::NoServer, Some(text)) => StatusView::new(Dot::Amber, text),
        _ => view_of_status(status),
    }
}

/// How long the tray icon is retried when Windows refuses it (at logon the notification area may not be ready yet):
/// every 2 s, 60 times. Then the window is shown instead, so that the launcher never runs with neither.
pub const TRAY_RETRY_MS: u32 = 2000;
pub const TRAY_TRIES: u32 = 60;

/// One tick of the tray icon's retry timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayRetry {
    /// The icon is there: stop the timer.
    Done,
    /// Not yet: try again on the next tick.
    Again,
    /// Still refused after `TRAY_TRIES` tries: stop, and show the window.
    GiveUp,
}

/// `added`: the icon is there after this tick's try; `tries`: the ticks so far, this one included.
pub fn tray_retry(added: bool, tries: u32) -> TrayRetry {
    if added {
        TrayRetry::Done
    } else if tries >= TRAY_TRIES {
        TrayRetry::GiveUp
    } else {
        TrayRetry::Again
    }
}

/// The tray icon's tooltip.
pub fn tray_tip(game_running: bool) -> &'static str {
    if game_running {
        "WoW Forever Launcher: the game is running"
    } else {
        "WoW Forever Launcher"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_result_becomes_a_dot_a_text_and_its_fix() {
        assert_eq!(view_of_status(&Status::Ready).dot, Dot::Green);
        assert_eq!(view_of_status(&Status::Ready).fix, Fix::None);
        assert_eq!(
            view_of_status(&Status::NoServer),
            StatusView::new(Dot::Grey, "Enter the server's address.")
        );
        assert_eq!(
            view_of_status(&Status::BadServer("why".into())),
            StatusView::new(Dot::Red, "why")
        );
        assert_eq!(
            view_of_status(&Status::NeedHosts("why".into())),
            StatusView {
                dot: Dot::Red,
                text: "why".into(),
                fix: Fix::Hosts
            }
        );
        let ca = view_of_status(&Status::NeedCa("198.51.100.10:1119: x".into()));
        assert_eq!((ca.dot, ca.fix), (Dot::Red, Fix::Ca));
        assert!(ca.text.contains("not trusted on this PC"));
        let down = view_of_status(&Status::Unreachable("198.51.100.10:1119: refused".into()));
        assert_eq!((down.dot, down.fix), (Dot::Red, Fix::None));
        assert!(down.text.starts_with("Server not reachable: "));
    }

    #[test]
    fn a_failed_start_is_red_and_only_the_portal_offers_the_hosts_fix() {
        let portal = view_of_start_error(&StartError::Portal("why".into()));
        assert_eq!(
            portal,
            StatusView {
                dot: Dot::Red,
                text: "why".into(),
                fix: Fix::Hosts
            }
        );
        for error in [
            StartError::Check("why".into()),
            StartError::SeveralGames(2),
            StartError::Ports(vec![crate::ports::Problem::Failed {
                port: 1119,
                error: "x".into(),
            }]),
            StartError::Open {
                code: Some(5),
                text: "x".into(),
            },
        ] {
            let view = view_of_start_error(&error);
            assert_eq!((view.dot, view.fix), (Dot::Red, Fix::None), "{error:?}");
            assert_eq!(view.text, error.text());
        }
    }

    #[test]
    fn taken_ports_are_red_and_end_play_before_its_questions() {
        let taken = Status::Ports(vec![crate::ports::Problem::Failed {
            port: 1119,
            error: "x".into(),
        }]);
        let view = view_of_status(&taken);
        assert_eq!((view.dot, view.fix), (Dot::Red, Fix::None));
        assert_eq!(view.text, taken.text());
        assert_eq!(play_stopper(&taken), Some(view));
        for goes_on in [
            Status::Ready,
            Status::NeedCa("x".into()),
            Status::Unreachable("x".into()),
        ] {
            assert_eq!(play_stopper(&goes_on), None, "{goes_on:?}");
        }
    }

    #[test]
    fn after_a_helper_the_dot_and_the_button_say_what_is_left() {
        let text = || "why".to_string();
        assert_eq!(
            view_of_helper(&Outcome::Cancelled, text(), Fix::Hosts),
            StatusView {
                dot: Dot::Amber,
                text: text(),
                fix: Fix::Hosts
            }
        );
        // hosts fixed, DNS cache not emptied: the button plays, no second elevated edit
        assert_eq!(
            view_of_helper(&Outcome::Exit(elevate::EXIT_HOSTS_NO_FLUSH), text(), Fix::Hosts),
            StatusView {
                dot: Dot::Amber,
                text: text(),
                fix: Fix::None
            }
        );
        let failed = elevate::exit_code(elevate::EXIT_HOSTS_WRITE, Some(5));
        assert_eq!(
            view_of_helper(&Outcome::Exit(failed), text(), Fix::Hosts),
            StatusView {
                dot: Dot::Red,
                text: text(),
                fix: Fix::Hosts
            }
        );
        assert_eq!(
            view_of_helper(&Outcome::Failed("x".into()), text(), Fix::Ca).fix,
            Fix::Ca
        );
    }

    #[test]
    fn an_unreadable_settings_file_is_said_with_windows_text() {
        assert_eq!(
            settings_unreadable("Access is denied. (os error 5)"),
            "settings.ini could not be read: Access is denied. (os error 5). The defaults are shown and nothing is \
             saved until the launcher is restarted with a readable file."
        );
    }

    #[test]
    fn the_unreadable_settings_warning_stays_while_no_server_is_entered() {
        let text = settings_unreadable("Access is denied. (os error 5)");
        assert_eq!(
            view_of_check(&Status::NoServer, Some(&text)),
            StatusView::new(Dot::Amber, text.clone())
        );
        assert_eq!(
            view_of_check(&Status::NoServer, None),
            view_of_status(&Status::NoServer)
        );
        // a server entered: the check's own result, as usual
        assert_eq!(
            view_of_check(&Status::Ready, Some(&text)),
            view_of_status(&Status::Ready)
        );
        let hosts = Status::NeedHosts("why".into());
        assert_eq!(view_of_check(&hosts, Some(&text)), view_of_status(&hosts));
    }

    #[test]
    fn the_tray_icon_is_retried_for_two_minutes_then_the_window_shows() {
        assert_eq!(tray_retry(true, 1), TrayRetry::Done);
        assert_eq!(tray_retry(false, 1), TrayRetry::Again);
        assert_eq!(tray_retry(false, TRAY_TRIES - 1), TrayRetry::Again);
        assert_eq!(tray_retry(false, TRAY_TRIES), TrayRetry::GiveUp);
        assert_eq!(tray_retry(true, TRAY_TRIES), TrayRetry::Done);
        assert_eq!(TRAY_RETRY_MS * TRAY_TRIES, 120_000);
    }

    #[test]
    fn a_helper_failure_goes_to_a_box_when_the_status_line_would_lose_it() {
        let failed = Outcome::Exit(elevate::exit_code(elevate::EXIT_HOSTS_WRITE, Some(5)));
        let route = |outcome: &Outcome, busy: bool, visible: bool| {
            let r = helper_route(outcome, busy, visible);
            (r.status_line, r.message_box)
        };
        assert_eq!(route(&failed, false, true), (true, false)); // the usual case: the status line
        assert_eq!(route(&failed, true, true), (false, true)); // a session holds the line: a box
        assert_eq!(route(&failed, false, false), (true, true)); // hidden: reopening would replace the line
        assert_eq!(route(&failed, true, false), (false, true));
        assert_eq!(route(&Outcome::Failed("x".into()), false, false), (true, true));
        assert_eq!(route(&Outcome::Cancelled, false, false), (true, false)); // no box for a cancelled prompt
        assert_eq!(route(&Outcome::Cancelled, true, true), (false, false));
        assert_eq!(
            dialog_failed("Not enough memory. (os error 8)"),
            "The Trust CA window could not be opened: Not enough memory. (os error 8)."
        );
    }

    #[test]
    fn a_text_that_fits_is_painted_whole() {
        let fits = |s: &str| s.chars().count() <= 30;
        assert_eq!(fit_status("short", &fits), ("short".to_string(), false));
        assert_eq!(fit_status("", &fits), (String::new(), false));
    }

    #[test]
    fn a_long_text_is_cut_at_a_space_and_says_how_to_see_the_rest() {
        let fits = |s: &str| s.chars().count() <= 30; // DETAILS takes 21 characters: 9 are left for the text
        assert_eq!(
            fit_status("alpha beta gamma delta epsilon zeta eta theta", &fits),
            ("alpha… (click for details)".to_string(), true)
        );
        let wider = |s: &str| s.chars().count() <= 40;
        assert_eq!(
            fit_status("alpha beta gamma delta epsilon zeta eta theta", &wider),
            ("alpha beta gamma… (click for details)".to_string(), true)
        );
    }

    #[test]
    fn a_word_longer_than_the_box_is_cut_inside() {
        let fits = |s: &str| s.chars().count() <= 30;
        assert_eq!(
            fit_status("abcdefghijklmnopqrstuvwxyz0123456789", &fits),
            ("abcdefghi… (click for details)".to_string(), true)
        );
        assert_eq!(
            fit_status("abcdefghijklmnopqrstuvwxyz0123456789", &|_: &str| false),
            (DETAILS.to_string(), true)
        );
    }

    #[test]
    fn the_details_box_warns_for_red_and_amber() {
        assert!(details_warn(Dot::Red) && details_warn(Dot::Amber));
        assert!(!details_warn(Dot::Green) && !details_warn(Dot::Grey));
    }

    #[test]
    fn the_button_plays_when_nothing_needs_fixing() {
        assert_eq!(button_label(Fix::None), "Play");
        assert!(button_plays(Fix::None));
    }

    #[test]
    fn the_button_fixes_the_hosts_line_when_the_portal_is_wrong() {
        assert_eq!(button_label(Fix::Hosts), "Fix hosts…");
        assert!(!button_plays(Fix::Hosts));
    }

    #[test]
    fn the_button_trusts_the_ca_when_the_servers_ca_is_not_trusted() {
        assert_eq!(button_label(Fix::Ca), "Trust CA…");
        assert!(!button_plays(Fix::Ca));
    }

    #[test]
    fn the_status_line_follows_the_session() {
        let server = "198.51.100.10";
        let view = |event: Event| view_of_event(&event, server);
        assert_eq!(
            view(Event::Connected),
            StatusView::new(Dot::Amber, "The game connected through the relay.")
        );
        assert_eq!(view(Event::KeyWritten).dot, Dot::Green);
        assert!(view(Event::KeyWritten).text.contains("Server key written"));
        assert!(view(Event::KeyWritten)
            .text
            .contains("If the first login fails, log in again"));
        assert_eq!(view(Event::KeyRewritten).dot, Dot::Green);
        assert!(view(Event::KeyRewritten).text.contains("put its own key back"));
        let denied = Event::WriteFailed {
            code: Some(5),
            text: "Access is denied. (os error 5)".into(),
        };
        assert_eq!(
            view(denied),
            StatusView::new(
                Dot::Red,
                "Could not write the server key into the game: Access is denied. (os error 5). Does the game run as \
                 administrator?"
            )
        );
        let partial = Event::WriteFailed {
            code: Some(299),
            text: "Only part of a request was completed. (os error 299)".into(),
        };
        assert_eq!(
            view(partial).text,
            "Could not write the server key into the game: Only part of a request was completed. (os error 299)."
        );
        assert_eq!(
            view(Event::SeveralTables(2)),
            StatusView::new(Dot::Amber, "2 key tables found: waiting for one key table.")
        );
        assert_eq!(
            view(Event::RelayError("1119: refused".into())),
            StatusView::new(Dot::Red, "Relay: could not reach 198.51.100.10 on port 1119: refused")
        );
        assert_eq!(view(Event::Ended), StatusView::new(Dot::Grey, "The game was closed."));
        assert!(running_text(4242).contains("process 4242") && running_text(4242).contains("Log in"));
    }

    #[test]
    fn only_the_first_key_written_hides_a_visible_window_with_a_tray_icon() {
        let events = [
            Event::Connected,
            Event::RelayError("1119: refused".into()),
            Event::KeyWritten,
            Event::KeyRewritten,
            Event::WriteFailed {
                code: Some(5),
                text: "x".into(),
            },
            Event::SeveralTables(2),
            Event::Ended,
        ];
        let mut hiding = Vec::new();
        for event in &events {
            for first_key_seen in [false, true] {
                for visible in [false, true] {
                    for tray_icon in [false, true] {
                        if hides_on(event, first_key_seen, visible, tray_icon) {
                            hiding.push((event.clone(), first_key_seen, visible, tray_icon));
                        }
                    }
                }
            }
        }
        assert_eq!(hiding, vec![(Event::KeyWritten, false, true, true)]);
    }

    #[test]
    fn a_window_opened_after_the_first_key_written_stays_open() {
        // the review's case: Play from the tray menu (hidden), the first KeyWritten, the window opened, then the game
        // rebuilds its key table and the key is written again
        let mut first_key_seen = false;
        for (event, visible) in [
            (Event::KeyWritten, false),
            (Event::KeyRewritten, true),
            (Event::KeyWritten, true),
        ] {
            assert!(!hides_on(&event, first_key_seen, visible, true), "{event:?}");
            first_key_seen |= event == Event::KeyWritten; // as the window does: hidden or not
        }
        // no tray icon at the first KeyWritten: nothing hides then, and the chance is spent
        assert!(!hides_on(&Event::KeyWritten, false, true, false));
        assert!(!hides_on(&Event::KeyWritten, true, true, true));
    }

    #[test]
    fn the_window_comes_back_only_from_the_auto_hide_and_never_against_x() {
        let mut back = Vec::new();
        for auto_hidden in [false, true] {
            for visible in [false, true] {
                for close_pending in [false, true] {
                    if comes_back(auto_hidden, visible, close_pending) {
                        back.push((auto_hidden, visible, close_pending));
                    }
                }
            }
        }
        assert_eq!(back, vec![(true, false, false)]);
    }

    #[test]
    fn quit_asks_first_and_a_refusal_gives_windows_text() {
        assert_eq!(
            QUIT_QUESTION,
            "Force the game to close? Windows ends it at once, as if it crashed."
        );
        let denied = std::io::Error::from_raw_os_error(5);
        assert_eq!(
            quit_failed(denied.raw_os_error(), &denied.to_string()),
            format!(
                "The game could not be closed: {denied}. The game probably runs as administrator: close it in the game."
            )
        );
        let gone = std::io::Error::from_raw_os_error(87);
        assert_eq!(
            quit_failed(gone.raw_os_error(), &gone.to_string()),
            format!("The game could not be closed: {gone}.")
        );
        assert!(quit_failed(None, "x").ends_with(": x.")); // no number: no hint
    }

    #[test]
    fn dots_have_four_different_colours() {
        let mut colours = vec![
            dot_color(Dot::Grey),
            dot_color(Dot::Green),
            dot_color(Dot::Amber),
            dot_color(Dot::Red),
        ];
        colours.dedup();
        assert_eq!(colours.len(), 4);
        assert_eq!(dot_color(Dot::Red), 0x002828C8); // COLORREF is 0x00BBGGRR: red 200, green 40, blue 40
    }

    #[test]
    fn the_close_button_follows_the_game_and_the_tray_checkbox() {
        // no game: the checkbox decides
        assert_eq!(on_close(false, false, false), CloseAction::Exit);
        assert_eq!(
            on_close(false, true, false),
            CloseAction::Hide {
                notice: false,
                exit_when_game_ends: false
            }
        );
        // a game runs: always hide; the first time with a notice
        assert_eq!(
            on_close(true, true, false),
            CloseAction::Hide {
                notice: true,
                exit_when_game_ends: false
            }
        );
        assert_eq!(
            on_close(true, true, true),
            CloseAction::Hide {
                notice: false,
                exit_when_game_ends: false
            }
        );
        // a game runs and the checkbox is off: hide now, exit when the game ends (the tray rule)
        assert_eq!(
            on_close(true, false, false),
            CloseAction::Hide {
                notice: true,
                exit_when_game_ends: true
            }
        );
        assert_eq!(
            on_close(true, false, true),
            CloseAction::Hide {
                notice: false,
                exit_when_game_ends: true
            }
        );
    }

    #[test]
    fn the_resolution_list_starts_with_system_and_selects_the_saved_one() {
        let modes = [(2560, 1440), (1920, 1080)];
        let (labels, values, selected) = resolution_items((2560, 1440), &modes, Resolution::System);
        assert_eq!(labels, vec!["System (2560×1440)", "2560×1440", "1920×1080"]);
        assert_eq!(
            values,
            vec![
                Resolution::System,
                Resolution::Size(2560, 1440),
                Resolution::Size(1920, 1080)
            ]
        );
        assert_eq!(selected, 0);
        assert_eq!(
            resolution_items((2560, 1440), &modes, Resolution::Size(1920, 1080)).2,
            2
        );
    }

    #[test]
    fn a_saved_resolution_the_monitor_no_longer_offers_stays_in_the_list() {
        let (labels, values, selected) = resolution_items((1920, 1080), &[(1920, 1080)], Resolution::Size(1600, 900));
        assert_eq!(labels, vec!["System (1920×1080)", "1920×1080", "1600×900"]);
        assert_eq!(values[2], Resolution::Size(1600, 900));
        assert_eq!(selected, 2);
    }

    #[test]
    fn the_resolution_list_is_greyed_only_for_full_screen_without_its_setting() {
        assert!(resolution_enabled(false, true) && resolution_enabled(false, false) && resolution_enabled(true, true));
        assert!(!resolution_enabled(true, false));
    }

    #[test]
    fn the_tray_tip_says_when_the_game_runs() {
        assert_eq!(tray_tip(false), "WoW Forever Launcher");
        assert!(tray_tip(true).contains("the game is running"));
        assert!(tray_tip(true).len() < 128 && CHECKING.starts_with("Checking"));
    }

    #[test]
    fn a_failed_save_is_told_once_per_distinct_failure() {
        let mut told = None;
        assert!(tell_save_error(&mut told, Some("access denied"))); // the first failure
        assert!(!tell_save_error(&mut told, Some("access denied"))); // the same again: quiet
        assert!(tell_save_error(&mut told, Some("disk full"))); // a different one
        assert!(!tell_save_error(&mut told, None)); // a save that works: forgotten
        assert!(tell_save_error(&mut told, Some("disk full"))); // so the same failure is told again
    }

    #[test]
    fn the_questions_say_what_happens() {
        let advisory = advisory_question(&Status::Unreachable("198.51.100.10:1119: timed out".into()));
        assert!(advisory.starts_with("Server not reachable: 198.51.100.10:1119: timed out"));
        assert!(advisory.ends_with("Play anyway?"));

        let with_path = attach_question(&GameProcess {
            pid: 4242,
            path: r"C:\Games\_forever_\Wow.exe".into(),
        });
        assert!(with_path.contains(r"process 4242, C:\Games\_forever_\Wow.exe"));
        assert!(with_path.contains("Attach to it?") && with_path.contains("settings file is not changed"));
        let without_path = attach_question(&GameProcess {
            pid: 4242,
            path: String::new(),
        });
        assert!(without_path.contains("(process 4242)"));

        assert!(EXIT_QUESTION.contains("The game is still running") && EXIT_QUESTION.ends_with("Exit the launcher?"));
        assert!(EXIT_QUESTION.contains("cannot log in again until the launcher runs again and attaches"));
    }
}
