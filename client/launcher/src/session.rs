//! One play session: the checks before it, the relay, the game start or attach, the key watcher, and the session's
//! own handle to its game (Quit).

use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

use crate::keys::{self, GameProcess, Memory, ProcessMemory, Scanner, TableState};
use crate::ports::{self, Problem};
use crate::relay::{Relay, RelayError, Route};
use crate::settings::{Display, Resolution, Settings};
use crate::wtf::{self, DisplayMode};
use crate::{check, detect};

/// No table known: scan this often.
const SCAN_EVERY: Duration = Duration::from_secs(3);
/// After each new relay connection (a login started): scan without the 3 s wait for this long.
const BURST: Duration = Duration::from_secs(20);
const PAUSE_IN_BURST_MS: u32 = 100;
const PAUSE_MS: u32 = 500;

/// What a session needs from the PC. The tests replace it: fixed name resolution, a stand-in for the game.
pub trait System {
    fn resolve_ipv4(&self, name: &str) -> Vec<Ipv4Addr>;
    /// The running copies of the game (on the real PC: of the chosen folder's Wow.exe).
    fn games(&self) -> Vec<GameProcess>;
    /// Starts `Wow.exe -config ForeverLauncher.wtf` in the game folder; the process id.
    fn launch(&self, game_dir: &Path) -> Result<u32, String>;
}

/// The PC itself, for the game of one folder. Only a Wow.exe started from that folder counts as the game: a retail
/// client (or another copy) that runs beside it is never offered for Attach, never gets the server key, and does not
/// stop a launch.
pub struct RealSystem {
    /// The folder that holds the chosen Wow.exe; `None` when the chosen folder holds none (then no game counts).
    game_dir: Option<PathBuf>,
}

impl RealSystem {
    /// For the request's game folder: the folder itself or its `_forever_` folder, whichever holds Wow.exe.
    pub fn new(game_dir: &Path) -> RealSystem {
        RealSystem {
            game_dir: detect::resolve_game_dir(game_dir),
        }
    }

    /// Of these running Wow.exe, the ones started from the chosen folder.
    fn chosen(&self, running: Vec<GameProcess>) -> Vec<GameProcess> {
        let Some(game_dir) = &self.game_dir else {
            return Vec::new();
        };
        running
            .into_iter()
            .filter(|game| detect::is_game_exe(&game.path, game_dir))
            .collect()
    }
}

impl System for RealSystem {
    fn resolve_ipv4(&self, name: &str) -> Vec<Ipv4Addr> {
        crate::relay::resolve_ipv4(name)
    }

    fn games(&self) -> Vec<GameProcess> {
        self.chosen(keys::find_games())
    }

    fn launch(&self, game_dir: &Path) -> Result<u32, String> {
        Command::new(game_dir.join("Wow.exe"))
            .args(["-config", "ForeverLauncher.wtf"])
            .current_dir(game_dir)
            .spawn()
            .map(|child| child.id())
            .map_err(|e| e.to_string())
    }
}

/// Everything one Play needs, fixed when Play is pressed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayRequest {
    pub game_dir: PathBuf,
    pub server: String,
    pub login_port: u32,
    pub rest_port: u32,
    pub mode: DisplayMode,
    pub key: [u8; 32],
    pub group: u32,
    /// The relay's local ports: 1119 and 8081. Tests use spare ports.
    pub local_login_port: u16,
    pub local_rest_port: u16,
}

impl PlayRequest {
    /// The request for the saved settings. `system_size` is the primary monitor's current mode, used when the
    /// resolution is "System". Err: a bad `public_key` or `region_group` in settings.ini.
    pub fn from_settings(settings: &Settings, system_size: (u32, u32)) -> Result<PlayRequest, String> {
        let size = match settings.resolution {
            Resolution::System => system_size,
            Resolution::Size(w, h) => (w, h),
        };
        let folder = PathBuf::from(settings.game_dir.trim());
        Ok(PlayRequest {
            game_dir: detect::resolve_game_dir(&folder).unwrap_or(folder),
            server: settings.server.trim().to_string(),
            login_port: settings.login_port,
            rest_port: settings.rest_port,
            mode: DisplayMode {
                fullscreen: settings.display == Display::Fullscreen,
                size,
            },
            key: settings.key()?,
            group: settings.group()?,
            local_login_port: crate::LOCAL_LOGIN_PORT,
            local_rest_port: crate::LOCAL_REST_PORT,
        })
    }
}

/// What Play does about the game: start it, or attach to the one that runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Launch,
    Attach(GameProcess),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    /// A hard check failed; the text says why.
    Check(String),
    /// The portal does not resolve to 127.0.0.1: the hosts fix is offered.
    Portal(String),
    /// More than one copy of the game runs.
    SeveralGames(usize),
    /// Relay ports on 127.0.0.1 that could not be opened, and why.
    Ports(Vec<Problem>),
    /// ForeverLauncher.wtf could not be written.
    Wtf(String),
    /// Wow.exe could not be started.
    Launch(String),
    /// The game process could not be opened: Windows' error number and text.
    Open { code: Option<i32>, text: String },
}

impl StartError {
    pub fn text(&self) -> String {
        match self {
            StartError::Check(message) | StartError::Portal(message) => message.clone(),
            StartError::SeveralGames(n) => format!("{n} copies of Wow.exe are running: close the others first."),
            StartError::Ports(problems) => ports::message(problems),
            StartError::Wtf(e) => format!(r"Could not write WTF\ForeverLauncher.wtf: {e}"),
            StartError::Launch(e) => format!("Could not start Wow.exe: {e}"),
            StartError::Open { code, text } => {
                let hint = if *code == Some(5) {
                    " The game probably runs as administrator: start the game and the launcher the same way. The game \
                     keeps running."
                } else {
                    ""
                };
                format!("Could not open the game process: {text}.{hint}")
            }
        }
    }
}

/// Spec section 5, step 1 and the decision of step 3: the hard checks, then Attach or launch. Nothing is
/// written and no port is opened here, so a refusal (or a declined Attach afterwards) leaves everything as it was.
pub fn preflight(req: &PlayRequest, system: &dyn System) -> Result<Decision, StartError> {
    let resolve = |name: &str| system.resolve_ipv4(name);
    check::server_addresses(&req.server, &resolve).map_err(StartError::Check)?;
    if !check::port_ok(req.login_port) || !check::port_ok(req.rest_port) {
        return Err(StartError::Check(check::PORTS_MESSAGE.to_string()));
    }
    check::portal_is_local(&resolve).map_err(StartError::Portal)?;
    let mut games = system.games();
    match games.len() {
        0 if detect::is_game_dir(&req.game_dir) => Ok(Decision::Launch),
        0 => Err(StartError::Check(format!(
            "Wow.exe was not found in '{}': choose the game folder with Browse or Detect.",
            req.game_dir.display()
        ))),
        1 => Ok(Decision::Attach(games.remove(0))),
        n => Err(StartError::SeveralGames(n)),
    }
}

/// `start` refuses to launch: a game was started while Play's questions were open.
pub const STARTED_MEANWHILE: &str = "Wow.exe was started in the meantime: press Play again to attach to it.";
/// `start` refuses to attach: the game exited while Play's questions were open.
pub const GAME_GONE: &str = "The game is no longer running: press Play again.";

/// Spec section 5, steps 3 to 5: look at the running games again (Play's questions may have stayed open since
/// `preflight`), then bind both relay ports, then (launch only) write the WTF and start the game, open the process,
/// start the watcher. Every failure releases the relay before it returns. `on_event` is called on the watcher's
/// thread.
pub fn start(
    req: &PlayRequest,
    decision: &Decision,
    system: &dyn System,
    on_event: Box<dyn Fn(Event) + Send>,
) -> Result<Session, StartError> {
    // `start` is public: the server ports get the preflight's rule again, so that the conversion below never wraps
    if !check::port_ok(req.login_port) || !check::port_ok(req.rest_port) {
        return Err(StartError::Check(check::PORTS_MESSAGE.to_string()));
    }
    // Play's questions may stay open for any time after `preflight`: look at the running games again, by the same
    // rule, before anything is bound or written. Launch only when none runs; attach only to the game that runs.
    let games = system.games();
    if games.len() > 1 {
        return Err(StartError::SeveralGames(games.len()));
    }
    match decision {
        Decision::Launch if !games.is_empty() => return Err(StartError::Check(STARTED_MEANWHILE.to_string())),
        Decision::Attach(game) if !games.iter().any(|running| running.pid == game.pid) => {
            return Err(StartError::Check(GAME_GONE.to_string()));
        }
        _ => {}
    }
    let server = req.server.trim().to_string();
    let routes = [
        Route {
            local_port: req.local_login_port,
            server: server.clone(),
            server_port: req.login_port as u16, // 1-65535: checked at the top
        },
        Route {
            local_port: req.local_rest_port,
            server,
            server_port: req.rest_port as u16,
        },
    ];
    let mut relay = match Relay::start(&routes) {
        Ok(relay) => relay,
        Err(RelayError::Ports(problems)) => return Err(StartError::Ports(problems)),
    };
    let pid = match decision {
        // the running game owns ForeverLauncher.wtf: it is never written for Attach
        Decision::Attach(game) => game.pid,
        Decision::Launch => {
            if let Err(e) = wtf::write_launcher_wtf(&req.game_dir, crate::PORTAL, req.mode) {
                relay.stop();
                return Err(StartError::Wtf(e.to_string()));
            }
            match system.launch(&req.game_dir) {
                Ok(pid) => pid,
                Err(e) => {
                    relay.stop();
                    return Err(StartError::Launch(e));
                }
            }
        }
    };
    let game = match ProcessMemory::open(pid) {
        Ok(game) => game,
        Err(e) => {
            relay.stop();
            return Err(StartError::Open {
                code: e.raw_os_error(),
                text: e.to_string(),
            });
        }
    };
    // the session's own handle, for Quit: opened while the watcher's handle is open, so the id still names this game
    let own = Arc::new(Game::open(pid));
    let stop = Arc::new(AtomicBool::new(false));
    let (key, group, stop_flag) = (req.key, req.group, stop.clone());
    let thread = thread::spawn(move || watch(game, relay, key, group, stop_flag, on_event));
    Ok(Session {
        pid,
        game: own,
        stop,
        thread: Some(thread),
    })
}

/// What `Game::terminate` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quit {
    /// Windows was asked to end the game; the watcher reports `Event::Ended` when it has.
    Closed,
    /// The game had already exited: nothing was done.
    AlreadyEnded,
}

/// The session's own handle to its game, with only the rights Quit needs: end it, and see whether it has exited.
/// The watcher closes its handle before it posts `Ended`, so a process id alone could name another process by then;
/// this handle keeps naming the game while anyone holds it.
pub struct Game {
    /// The handle, or Windows' error number when it refused the handle at session start.
    handle: Result<HANDLE, i32>,
}

/// Shared, so that Quit can hold the confirmed game's handle through its question: `Arc::ptr_eq` tells whether the
/// session still holds the same one.
pub type GameHandle = Arc<Game>;

// The handle is only a number that the process owns; it may be used from any thread.
unsafe impl Send for Game {}
unsafe impl Sync for Game {}

impl Game {
    fn open(pid: u32) -> Game {
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) };
        Game {
            handle: handle.map_err(|e| crate::winutil::win32_code(e.code().0)),
        }
    }

    /// Ends the game (exit code 1), unless it has already exited. Windows refuses to end a process that has ended
    /// or is ending (a second `TerminateProcess` right after a first, or a game in its own exit): a refusal after
    /// which the game has exited, or exits within `ENDING_WAIT_MS`, is `AlreadyEnded` too. Otherwise Windows' error,
    /// also the one it gave for the handle at session start.
    pub fn terminate(&self) -> io::Result<Quit> {
        let handle = self.handle.map_err(io::Error::from_raw_os_error)?;
        if has_ended(handle) {
            return Ok(Quit::AlreadyEnded);
        }
        match unsafe { TerminateProcess(handle, 1) } {
            Ok(()) => Ok(Quit::Closed),
            Err(_) if ended_within(handle, ENDING_WAIT_MS) => Ok(Quit::AlreadyEnded),
            Err(e) => Err(crate::winutil::io_error(&e)),
        }
    }
}

/// How long a refused `TerminateProcess` waits for the game to end: a process that is ending refuses it before its
/// handle is signalled.
const ENDING_WAIT_MS: u32 = 1000;

/// The process's handle is signalled: it has exited.
fn has_ended(handle: HANDLE) -> bool {
    ended_within(handle, 0)
}

/// The process's handle is signalled within `ms` milliseconds.
fn ended_within(handle: HANDLE, ms: u32) -> bool {
    unsafe { WaitForSingleObject(handle, ms) == WAIT_OBJECT_0 }
}

impl Drop for Game {
    fn drop(&mut self) {
        if let Ok(handle) = self.handle {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
    }
}

/// What the watcher reports; the window turns each into the status line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The game connected through the relay (the first connection).
    Connected,
    /// The relay could not reach the server: "<port>: <reason>".
    RelayError(String),
    /// Exactly one table was found and now holds the server key.
    KeyWritten,
    /// The game had put its own key back; the server key was written again.
    KeyRewritten,
    /// The key could not be written into the game: Windows' error number (if any) and the reason's text.
    WriteFailed { code: Option<i32>, text: String },
    /// This many tables exist and none is remembered: nothing is written.
    SeveralTables(usize),
    /// The game exited: the relay is stopped and the watcher's handle is closed (the session's own handle stays until
    /// the session is dropped).
    Ended,
}

/// The key watcher's state: one `step` is one round of play.ps1's watch loop.
pub struct Watcher {
    key: [u8; 32],
    group: u32,
    scanner: Scanner,
    /// The key table that holds the server key.
    table: Option<u64>,
    next_scan: Option<Instant>,
    burst_until: Option<Instant>,
    connections: u32,
    relay_error: String,
    write_fail_said: bool,
    several_said: bool,
}

impl Watcher {
    pub fn new(key: [u8; 32], group: u32) -> Watcher {
        Watcher::with_scanner(key, group, Scanner::new())
    }

    /// With a scanner of another chunk size, for tests.
    pub fn with_scanner(key: [u8; 32], group: u32, scanner: Scanner) -> Watcher {
        Watcher {
            key,
            group,
            scanner,
            table: None,
            next_scan: None,
            burst_until: None,
            connections: 0,
            relay_error: String::new(),
            write_fail_said: false,
            several_said: false,
        }
    }

    /// One round. `connections` and `relay_error` are the relay's counters now. Returns the pause before the
    /// next round in milliseconds.
    pub fn step(
        &mut self,
        now: Instant,
        memory: &dyn Memory,
        connections: u32,
        relay_error: &str,
        emit: &dyn Fn(Event),
    ) -> u32 {
        if connections != self.connections {
            if self.connections == 0 {
                emit(Event::Connected);
            }
            self.connections = connections;
            self.burst_until = Some(now + BURST); // a login started: look for the key table without the 3 s wait
        }
        if !relay_error.is_empty() && relay_error != self.relay_error {
            self.relay_error = relay_error.to_string();
            emit(Event::RelayError(self.relay_error.clone()));
        }
        let burst = self.burst_until.map_or(false, |until| now < until);
        if let Some(table) = self.table {
            // guard the table: write the key again if the game put its own key back; look again if it is gone
            match keys::state(memory, table, self.group, &self.key) {
                TableState::Invalid => {
                    self.table = None;
                    return 0;
                }
                TableState::Original => match keys::write(memory, table, self.group, &self.key) {
                    Ok(()) => emit(Event::KeyRewritten),
                    Err(e) => self.write_failed(emit, &e),
                },
                TableState::Patched => {}
            }
        } else if burst || self.next_scan.map_or(true, |at| now >= at) {
            // No table yet: look during a login without waiting, otherwise every 3 s. Write only when exactly one
            // table exists: writing into the other table the game builds while the world loads crashed it.
            self.next_scan = Some(now + SCAN_EVERY);
            let found = self.scanner.find(memory);
            if found.len() == 1 {
                // The scan read that table a while ago (a scan of the whole game takes time): look at it once more
                // right before the first write, so that the key never goes where the game no longer keeps a table.
                match keys::state(memory, found[0], self.group, &self.key) {
                    TableState::Original => match keys::write(memory, found[0], self.group, &self.key) {
                        Ok(()) => {
                            self.table = Some(found[0]);
                            emit(Event::KeyWritten);
                        }
                        Err(e) => self.write_failed(emit, &e),
                    },
                    TableState::Patched => {
                        // it holds the server key already (an earlier session wrote it): guard it, write nothing
                        self.table = Some(found[0]);
                        emit(Event::KeyWritten);
                    }
                    TableState::Invalid => self.next_scan = None, // moved or gone: the next round scans again
                }
            } else if found.len() > 1 && !self.several_said {
                self.several_said = true;
                emit(Event::SeveralTables(found.len()));
            }
        }
        if burst && self.table.is_none() {
            PAUSE_IN_BURST_MS
        } else {
            PAUSE_MS
        }
    }

    fn write_failed(&mut self, emit: &dyn Fn(Event), error: &std::io::Error) {
        if !self.write_fail_said {
            self.write_fail_said = true;
            emit(Event::WriteFailed {
                code: error.raw_os_error(),
                text: error.to_string(),
            });
        }
    }
}

/// The watcher thread: rounds until the game exits or the session is stopped.
fn watch(
    game: ProcessMemory,
    mut relay: Relay,
    key: [u8; 32],
    group: u32,
    stop: Arc<AtomicBool>,
    emit: Box<dyn Fn(Event) + Send>,
) {
    let mut watcher = Watcher::new(key, group);
    let mut pause = 0;
    loop {
        // the pause is a wait on the game's process: it returns at once when the game exits
        if game.wait_exit(pause) {
            relay.stop();
            drop(game);
            emit(Event::Ended);
            return;
        }
        if stop.load(Ordering::SeqCst) {
            relay.stop();
            return;
        }
        pause = watcher.step(Instant::now(), &game, relay.connections(), &relay.last_error(), &*emit);
    }
}

/// A running session: the relay, the watcher thread, and the session's own handle to its game.
pub struct Session {
    pid: u32,
    game: GameHandle,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    /// The game's process id.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The session's handle to its game (shared: the same one for the session's whole life).
    pub fn game(&self) -> GameHandle {
        self.game.clone()
    }

    /// Stops the relay and the key watcher and waits for them (at most one watcher round). The game keeps
    /// running; no new login is possible until a launcher attaches to it again.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

/// One session at a time: Play is refused from the click until the session ends or its start fails.
#[derive(Default)]
pub struct PlayGate {
    busy: AtomicBool,
}

impl PlayGate {
    /// True for the one caller that may go on with Play.
    pub fn try_begin(&self) -> bool {
        !self.busy.swap(true, Ordering::SeqCst)
    }

    /// The session ended, or its start failed or was declined.
    pub fn finish(&self) {
        self.busy.store(false, Ordering::SeqCst);
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::Region;
    use crate::testutil::{fill_table, hex, test_key, two_free_ports, FakeMemory, StandIn, TempDir};
    use std::cell::RefCell;
    use std::fs;
    use std::net::TcpListener;
    use std::sync::atomic::AtomicU32;
    use std::sync::mpsc::{self, Receiver};
    use std::sync::Mutex;

    // ---- the watcher's rules, without a process ------------------------------------------------------------

    struct Rounds {
        watcher: Watcher,
        events: RefCell<Vec<Event>>,
        start: Instant,
    }

    impl Rounds {
        fn new() -> Rounds {
            let watcher = Watcher::with_scanner(test_key(), 8, Scanner::with_chunk(4096));
            Rounds {
                watcher,
                events: RefCell::new(Vec::new()),
                start: Instant::now(),
            }
        }

        /// One round `ms` milliseconds after the start: the pause it asks for and what it said.
        fn step(&mut self, ms: u64, memory: &FakeMemory, connections: u32, relay_error: &str) -> (u32, Vec<Event>) {
            let events = &self.events;
            let now = self.start + Duration::from_millis(ms);
            let pause = self
                .watcher
                .step(now, memory, connections, relay_error, &|e| events.borrow_mut().push(e));
            (pause, self.events.borrow_mut().drain(..).collect())
        }
    }

    const KEY_AT: usize = 7 * 40 + 4; // record 8's key, from the start of a table

    /// Memory in which the game changes something the moment a scan has walked past the last region: between the
    /// scan and the first write.
    struct ChangesAfterScan<'a> {
        memory: &'a FakeMemory,
        change: RefCell<Option<Box<dyn FnOnce(&FakeMemory) + 'a>>>,
    }

    impl<'a> ChangesAfterScan<'a> {
        fn new(memory: &'a FakeMemory, change: impl FnOnce(&FakeMemory) + 'a) -> ChangesAfterScan<'a> {
            ChangesAfterScan {
                memory,
                change: RefCell::new(Some(Box::new(change))),
            }
        }
    }

    impl Memory for ChangesAfterScan<'_> {
        fn region(&self, address: u64) -> Option<Region> {
            let region = self.memory.region(address);
            if region.is_none() {
                if let Some(change) = self.change.borrow_mut().take() {
                    change(self.memory);
                }
            }
            region
        }

        fn read(&self, address: u64, buf: &mut [u8]) -> Option<usize> {
            self.memory.read(address, buf)
        }

        fn write(&self, address: u64, data: &[u8]) -> std::io::Result<()> {
            self.memory.write(address, data)
        }
    }

    impl Rounds {
        /// As `step`, in any memory, without a relay connection.
        fn step_in(&mut self, ms: u64, memory: &dyn Memory) -> (u32, Vec<Event>) {
            let events = &self.events;
            let now = self.start + Duration::from_millis(ms);
            let pause = self.watcher.step(now, memory, 0, "", &|e| events.borrow_mut().push(e));
            (pause, self.events.borrow_mut().drain(..).collect())
        }
    }

    #[test]
    fn a_table_that_moves_between_the_scan_and_the_first_write_gets_nothing_there() {
        let memory = FakeMemory::new(8192);
        memory.put_table(1000);
        let moving = ChangesAfterScan::new(&memory, |memory| {
            memory.clear(1000, 480); // the game freed the table the scan found
            memory.put_table(2000); // and built it again elsewhere
        });
        let mut rounds = Rounds::new();
        assert_eq!(rounds.step_in(0, &moving), (500, vec![])); // not written, not remembered
        assert!(memory.bytes(1000, 480).iter().all(|&b| b == 0)); // not one byte went into the freed table
        assert_eq!(rounds.step_in(500, &moving), (500, vec![Event::KeyWritten])); // scanned again, not after 3 s
        assert_eq!(memory.bytes(2000 + KEY_AT, 32), test_key());
    }

    #[test]
    fn a_table_that_already_holds_the_server_key_is_guarded_without_a_write() {
        // an earlier session (or another launcher) wrote the key: it is not written again
        let memory = FakeMemory::new(8192);
        memory.put_table(1000);
        assert!(memory
            .write(memory.base() + (1000 + KEY_AT) as u64, &test_key())
            .is_ok());
        memory.set_writable(false); // a write now would fail, and be said
        let mut rounds = Rounds::new();
        assert_eq!(rounds.step(0, &memory, 0, ""), (500, vec![Event::KeyWritten]));
        assert_eq!(rounds.step(500, &memory, 0, ""), (500, vec![])); // remembered and guarded
        memory.set_writable(true);
        memory.put_table(1000); // the game puts its own key back
        assert_eq!(rounds.step(1000, &memory, 0, ""), (500, vec![Event::KeyRewritten]));
        assert_eq!(memory.bytes(1000 + KEY_AT, 32), test_key());
    }

    #[test]
    fn one_table_gets_the_key_and_is_then_guarded() {
        let memory = FakeMemory::new(8192);
        memory.put_table(1000);
        let mut rounds = Rounds::new();
        assert_eq!(rounds.step(0, &memory, 0, ""), (500, vec![Event::KeyWritten]));
        assert_eq!(memory.bytes(1000 + KEY_AT, 32), test_key());
        assert_eq!(rounds.step(500, &memory, 0, ""), (500, vec![])); // guarded: nothing to do
        memory.put_table(1000); // the game puts its own key back
        assert_eq!(rounds.step(1000, &memory, 0, ""), (500, vec![Event::KeyRewritten]));
        assert_eq!(memory.bytes(1000 + KEY_AT, 32), test_key());
    }

    #[test]
    fn two_tables_get_nothing_and_it_is_said_once() {
        let memory = FakeMemory::new(8192);
        memory.put_table(1000);
        memory.put_table(3000);
        let before = memory.bytes(0, 8192);
        let mut rounds = Rounds::new();
        assert_eq!(rounds.step(0, &memory, 0, ""), (500, vec![Event::SeveralTables(2)]));
        assert_eq!(rounds.step(3000, &memory, 0, ""), (500, vec![])); // scanned again, not said again
        assert_eq!(memory.bytes(0, 8192), before); // nothing was written
        memory.clear(3000, 480); // one of them goes away
        assert_eq!(rounds.step(6000, &memory, 0, ""), (500, vec![Event::KeyWritten]));
        assert_eq!(memory.bytes(1000 + KEY_AT, 32), test_key());
    }

    #[test]
    fn without_a_login_the_scan_runs_every_three_seconds() {
        let memory = FakeMemory::new(8192);
        let mut rounds = Rounds::new();
        assert_eq!(rounds.step(0, &memory, 0, ""), (500, vec![])); // the first scan finds nothing
        memory.put_table(1000);
        assert_eq!(rounds.step(500, &memory, 0, ""), (500, vec![])); // no scan yet
        assert_eq!(rounds.step(2999, &memory, 0, ""), (500, vec![]));
        assert_eq!(rounds.step(3000, &memory, 0, ""), (500, vec![Event::KeyWritten]));
    }

    #[test]
    fn a_new_relay_connection_starts_fast_scans() {
        let memory = FakeMemory::new(8192);
        let mut rounds = Rounds::new();
        assert_eq!(rounds.step(0, &memory, 0, ""), (500, vec![]));
        assert_eq!(rounds.step(500, &memory, 1, ""), (100, vec![Event::Connected])); // a login started
        memory.put_table(1000);
        assert_eq!(rounds.step(600, &memory, 1, ""), (500, vec![Event::KeyWritten]));
        // found after 100 ms, not 3 s
    }

    #[test]
    fn the_fast_scans_last_twenty_seconds_after_each_new_connection() {
        let memory = FakeMemory::new(8192);
        let mut rounds = Rounds::new();
        assert_eq!(rounds.step(0, &memory, 1, ""), (100, vec![Event::Connected]));
        assert_eq!(rounds.step(19_900, &memory, 1, ""), (100, vec![]));
        assert_eq!(rounds.step(20_000, &memory, 1, ""), (500, vec![])); // over
        assert_eq!(rounds.step(20_500, &memory, 2, ""), (100, vec![])); // a new connection: again, said once
        assert_eq!(rounds.step(40_400, &memory, 2, ""), (100, vec![]));
        assert_eq!(rounds.step(40_500, &memory, 2, ""), (500, vec![]));
    }

    #[test]
    fn a_table_that_is_gone_is_forgotten_and_looked_for_again() {
        let memory = FakeMemory::new(8192);
        memory.put_table(1000);
        let mut rounds = Rounds::new();
        assert_eq!(rounds.step(0, &memory, 0, ""), (500, vec![Event::KeyWritten]));
        memory.clear(1000, 480); // the game freed the table
        memory.put_table(2000); // and built a new one elsewhere
        assert_eq!(rounds.step(500, &memory, 0, ""), (0, vec![])); // forgotten: the next round follows at once
        assert_eq!(rounds.step(500, &memory, 0, ""), (500, vec![])); // but the 3 s since the last scan are not over
        assert_eq!(rounds.step(3000, &memory, 0, ""), (500, vec![Event::KeyWritten]));
        assert_eq!(memory.bytes(2000 + KEY_AT, 32), test_key());
    }

    #[test]
    fn a_failed_write_is_said_once() {
        let memory = FakeMemory::new(8192);
        memory.put_table(1000);
        memory.set_writable(false);
        let mut rounds = Rounds::new();
        let denied = Event::WriteFailed {
            code: Some(5),
            text: std::io::Error::from_raw_os_error(5).to_string(),
        };
        assert_eq!(rounds.step(0, &memory, 0, ""), (500, vec![denied]));
        assert_eq!(rounds.step(3000, &memory, 0, ""), (500, vec![]));
        memory.set_writable(true);
        assert_eq!(rounds.step(6000, &memory, 0, ""), (500, vec![Event::KeyWritten]));
    }

    #[test]
    fn relay_errors_are_said_when_they_change() {
        let memory = FakeMemory::new(8192);
        let mut rounds = Rounds::new();
        let (_, said) = rounds.step(0, &memory, 1, "1119: refused");
        assert_eq!(said, vec![Event::Connected, Event::RelayError("1119: refused".into())]);
        assert_eq!(rounds.step(100, &memory, 1, "1119: refused").1, vec![]);
        assert_eq!(
            rounds.step(200, &memory, 1, "8081: timed out").1,
            vec![Event::RelayError("8081: timed out".into())]
        );
    }

    // ---- preflight and start, with a stand-in for the PC and for the game ----------------------------------

    /// The PC as the session sees it: fixed name resolution, a list of running games, and a game start that
    /// starts the stand-in process instead.
    struct FakeSystem {
        portal_is_local: bool,
        games: Vec<GameProcess>,
        launch_tables: usize,
        launch_fails: bool,
        launched: AtomicU32,
        standins: Mutex<Vec<StandIn>>,
    }

    impl FakeSystem {
        fn new() -> FakeSystem {
            FakeSystem {
                portal_is_local: true,
                games: Vec::new(),
                launch_tables: 1,
                launch_fails: false,
                launched: AtomicU32::new(0),
                standins: Mutex::new(Vec::new()),
            }
        }

        fn launched(&self) -> u32 {
            self.launched.load(Ordering::SeqCst)
        }

        /// Waits until the launched stand-in reads exactly these keys in record 8 of its tables.
        fn wait_for_keys(&self, want: Vec<String>) -> bool {
            self.standins.lock().unwrap()[0].wait_for(|keys| keys == want.as_slice())
        }
    }

    impl System for FakeSystem {
        fn resolve_ipv4(&self, name: &str) -> Vec<Ipv4Addr> {
            if name.eq_ignore_ascii_case(crate::PORTAL) {
                return if self.portal_is_local {
                    vec![Ipv4Addr::LOCALHOST]
                } else {
                    Vec::new()
                };
            }
            if name == "localhost" {
                return vec![Ipv4Addr::LOCALHOST];
            }
            name.parse().map(|ip| vec![ip]).unwrap_or_default()
        }

        fn games(&self) -> Vec<GameProcess> {
            self.games.clone()
        }

        fn launch(&self, _game_dir: &Path) -> Result<u32, String> {
            if self.launch_fails {
                return Err("no game here".to_string());
            }
            self.launched.fetch_add(1, Ordering::SeqCst);
            let standin = StandIn::start(self.launch_tables);
            let pid = standin.pid();
            self.standins.lock().unwrap().push(standin);
            Ok(pid)
        }
    }

    /// A game folder with a Wow.exe file in it (never started: the fake system starts the stand-in).
    fn game_dir() -> TempDir {
        let dir = TempDir::new();
        fs::write(dir.path().join("Wow.exe"), b"stand-in").unwrap();
        dir
    }

    fn request(game_dir: &Path) -> PlayRequest {
        let (local_login_port, local_rest_port) = two_free_ports(); // never 1119 and 8081 in tests
        PlayRequest {
            game_dir: game_dir.to_path_buf(),
            server: "198.51.100.10".into(),
            login_port: 1119,
            rest_port: 8081,
            mode: DisplayMode {
                fullscreen: false,
                size: (1280, 720),
            },
            key: test_key(),
            group: 8,
            local_login_port,
            local_rest_port,
        }
    }

    fn is_free(port: u16) -> bool {
        TcpListener::bind(("127.0.0.1", port)).is_ok()
    }

    fn ports_are_free(req: &PlayRequest) -> bool {
        is_free(req.local_login_port) && is_free(req.local_rest_port)
    }

    fn events() -> (Box<dyn Fn(Event) + Send>, Receiver<Event>) {
        let (sender, receiver) = mpsc::channel();
        (
            Box::new(move |event| {
                let _ = sender.send(event);
            }),
            receiver,
        )
    }

    fn wait_event(receiver: &Receiver<Event>, want: Event) -> bool {
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            match receiver.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(event) if event == want => return true,
                Ok(_) => continue,
                Err(_) => return false,
            }
        }
    }

    /// The key a fresh fake table holds in record 8, as hex.
    fn original_key() -> String {
        let mut table = vec![0u8; 480];
        fill_table(&mut table, 0);
        hex(&table[KEY_AT..KEY_AT + 32])
    }

    #[test]
    fn loopback_servers_are_refused_before_any_port_opens() {
        let dir = game_dir();
        let system = FakeSystem::new();
        for server in ["localhost", "127.0.0.1", "127.0.0.2", crate::PORTAL] {
            let mut req = request(dir.path());
            req.server = server.to_string();
            match preflight(&req, &system) {
                Err(StartError::Check(text)) => {
                    assert!(text.contains("give the server's own address"), "{server}: {text}")
                }
                other => panic!("{server}: {other:?}"),
            }
            assert!(ports_are_free(&req), "{server}");
            assert!(!dir.path().join("WTF").exists(), "{server}");
        }
        assert_eq!(system.launched(), 0);
    }

    #[test]
    fn ports_outside_1_to_65535_are_refused() {
        let dir = game_dir();
        let system = FakeSystem::new();
        for (login_port, rest_port) in [(0, 8081), (65536, 8081), (1119, 0), (1119, 70000)] {
            let mut req = request(dir.path());
            (req.login_port, req.rest_port) = (login_port, rest_port);
            assert_eq!(
                preflight(&req, &system),
                Err(StartError::Check(check::PORTS_MESSAGE.to_string()))
            );
            assert!(ports_are_free(&req));
        }
    }

    #[test]
    fn the_portal_must_point_at_this_pc() {
        let dir = game_dir();
        let mut system = FakeSystem::new();
        system.portal_is_local = false;
        let req = request(dir.path());
        assert!(
            matches!(preflight(&req, &system), Err(StartError::Portal(text)) if text.contains("must resolve to 127.0.0.1"))
        );
        assert!(ports_are_free(&req));
    }

    #[test]
    fn more_than_one_game_stops_play() {
        let dir = game_dir();
        let mut system = FakeSystem::new();
        system.games = vec![
            GameProcess {
                pid: 11,
                path: String::new(),
            },
            GameProcess {
                pid: 12,
                path: String::new(),
            },
        ];
        let req = request(dir.path());
        assert_eq!(preflight(&req, &system), Err(StartError::SeveralGames(2)));
        assert!(ports_are_free(&req));
    }

    #[test]
    fn launching_needs_wow_exe_and_attaching_does_not() {
        let empty = TempDir::new();
        let req = request(empty.path());
        assert!(
            matches!(preflight(&req, &FakeSystem::new()), Err(StartError::Check(text)) if text.contains("Wow.exe"))
        );
        let mut system = FakeSystem::new();
        system.games = vec![GameProcess {
            pid: 4242,
            path: r"C:\Games\Wow.exe".into(),
        }];
        assert_eq!(preflight(&req, &system), Ok(Decision::Attach(system.games[0].clone())));
        assert_eq!(
            preflight(&request(game_dir().path()), &FakeSystem::new()),
            Ok(Decision::Launch)
        );
    }

    #[test]
    fn a_request_is_built_from_the_settings() {
        let mut settings = Settings::default();
        settings.server = " 198.51.100.10 ".into();
        settings.game_dir = r"C:\no such folder".into();
        let req = PlayRequest::from_settings(&settings, (2560, 1440)).unwrap();
        assert_eq!(req.server, "198.51.100.10");
        assert_eq!(req.game_dir, PathBuf::from(r"C:\no such folder"));
        assert_eq!((req.login_port, req.rest_port), (1119, 8081));
        assert_eq!((req.local_login_port, req.local_rest_port), (1119, 8081));
        assert_eq!(
            req.mode,
            DisplayMode {
                fullscreen: false,
                size: (2560, 1440)
            }
        ); // "System"
        assert_eq!((req.key[0], req.key[31], req.group), (0x02, 0x69, 8));

        settings.display = Display::Fullscreen;
        settings.resolution = Resolution::Size(1920, 1080);
        let req = PlayRequest::from_settings(&settings, (2560, 1440)).unwrap();
        assert_eq!(
            req.mode,
            DisplayMode {
                fullscreen: true,
                size: (1920, 1080)
            }
        );

        let game = game_dir();
        let inner = game.path().join("_forever_");
        fs::create_dir_all(&inner).unwrap();
        fs::write(inner.join("Wow.exe"), b"stand-in").unwrap();
        fs::remove_file(game.path().join("Wow.exe")).unwrap();
        settings.game_dir = game.path().display().to_string(); // the World of Warcraft folder
        assert_eq!(
            PlayRequest::from_settings(&settings, (2560, 1440)).unwrap().game_dir,
            inner
        );

        settings.public_key = Some("12".into());
        assert!(PlayRequest::from_settings(&settings, (2560, 1440))
            .unwrap_err()
            .contains("public_key"));
        settings.public_key = None;
        settings.region_group = Some("13".into());
        assert!(PlayRequest::from_settings(&settings, (2560, 1440))
            .unwrap_err()
            .contains("region_group"));
    }

    #[test]
    fn attach_declined_or_accepted_never_writes_the_wtf() {
        let dir = game_dir();
        let wtf = dir.path().join("WTF").join("ForeverLauncher.wtf");
        fs::create_dir_all(wtf.parent().unwrap()).unwrap();
        fs::write(&wtf, "SET portal \"the running game's\"\r\n").unwrap();
        let mut game = StandIn::start(1); // the game that is already running
        let mut system = FakeSystem::new();
        system.games = vec![GameProcess {
            pid: game.pid(),
            path: String::new(),
        }];
        let req = request(dir.path());

        // one game runs: Attach is offered. Declining means that nothing more is called: nothing has changed.
        let decision = preflight(&req, &system).unwrap();
        assert_eq!(decision, Decision::Attach(system.games[0].clone()));
        assert_eq!(
            fs::read_to_string(&wtf).unwrap(),
            "SET portal \"the running game's\"\r\n"
        );
        assert!(ports_are_free(&req));

        // accepted: relay and key for the running game; its settings file stays as it is
        let (emit, said) = events();
        let mut session = start(&req, &decision, &system, emit).unwrap();
        assert_eq!(session.pid(), game.pid());
        assert!(!is_free(req.local_login_port) && !is_free(req.local_rest_port));
        assert!(wait_event(&said, Event::KeyWritten));
        assert!(
            game.wait_for(|keys| keys.len() == 1 && keys[0] == hex(&test_key())),
            "{:?}",
            game.keys()
        );
        assert_eq!(
            fs::read_to_string(&wtf).unwrap(),
            "SET portal \"the running game's\"\r\n"
        );
        assert_eq!(system.launched(), 0);

        // the game exits: the session ends by itself and the ports are free again
        game.kill();
        assert!(wait_event(&said, Event::Ended));
        assert!(ports_are_free(&req));
        session.stop();
    }

    #[test]
    fn a_busy_second_port_changes_nothing_and_a_retry_works() {
        let dir = game_dir();
        let system = FakeSystem::new();
        let req = request(dir.path());
        let decision = preflight(&req, &system).unwrap();
        assert_eq!(decision, Decision::Launch);

        let blocker = TcpListener::bind(("127.0.0.1", req.local_rest_port)).unwrap(); // another relay has it
        let (emit, _said) = events();
        match start(&req, &decision, &system, emit).err() {
            Some(StartError::Ports(problems)) => match problems.as_slice() {
                [Problem::InUse { port, owner }] => {
                    assert_eq!(*port, req.local_rest_port);
                    assert_eq!(owner.pid, std::process::id()); // the blocker is this test's own listener
                }
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
        assert!(is_free(req.local_login_port)); // the first port was released again
        assert!(!dir.path().join("WTF").exists()); // nothing written
        assert_eq!(system.launched(), 0); // nothing started

        drop(blocker);
        let (emit, said) = events();
        let mut session = start(&req, &decision, &system, emit).unwrap();
        let text = fs::read_to_string(dir.path().join("WTF").join("ForeverLauncher.wtf")).unwrap();
        assert!(text.contains("SET portal \"trinity.actual.battle.net\"\r\n"), "{text}");
        assert!(
            text.contains("SET gxMaximize \"0\"\r\n") && text.contains("SET GxWindowedResolution \"1280x720\"\r\n"),
            "{text}"
        );
        assert_eq!(system.launched(), 1);
        assert!(wait_event(&said, Event::KeyWritten));
        assert!(system.wait_for_keys(vec![hex(&test_key())])); // the stand-in itself reads the server key
        session.stop(); // the launcher stops the session: relay down, the game keeps running
        assert!(ports_are_free(&req));
    }

    #[test]
    fn start_refuses_server_ports_outside_1_to_65535() {
        let dir = game_dir();
        let system = FakeSystem::new();
        for (login_port, rest_port) in [(70000, 8081), (1119, 0), (65536, 65536)] {
            let mut req = request(dir.path());
            req.login_port = login_port;
            req.rest_port = rest_port;
            let (emit, _said) = events();
            assert_eq!(
                start(&req, &Decision::Launch, &system, emit).err(),
                Some(StartError::Check(check::PORTS_MESSAGE.to_string())),
                "{login_port} {rest_port}"
            );
            assert!(ports_are_free(&req)); // nothing was bound
        }
        assert_eq!(system.launched(), 0);
    }

    #[test]
    fn two_play_requests_start_one_session() {
        let gate = PlayGate::default();
        assert!(!gate.is_busy());
        assert!(gate.try_begin()); // the first click
        assert!(!gate.try_begin()); // the second click is refused
        assert!(gate.is_busy());

        let dir = game_dir();
        let system = FakeSystem::new();
        let req = request(dir.path());
        let (emit, _said) = events();
        let mut session = start(&req, &Decision::Launch, &system, emit).unwrap();
        // even past the gate a second start cannot run beside the first: the relay ports are taken
        let (emit, _said2) = events();
        match start(&req, &Decision::Launch, &system, emit).err() {
            Some(StartError::Ports(problems)) => {
                let ports: Vec<u16> = problems.iter().map(Problem::port).collect();
                assert_eq!(ports, vec![req.local_login_port, req.local_rest_port]);
                // both are reported
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(system.launched(), 1);

        session.stop();
        gate.finish();
        assert!(!gate.is_busy());
        assert!(gate.try_begin()); // after the session, Play works again
    }

    #[test]
    fn of_many_clicks_at_once_exactly_one_begins() {
        let gate = Arc::new(PlayGate::default());
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let gate = gate.clone();
                thread::spawn(move || gate.try_begin())
            })
            .collect();
        let begun = threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|&won| won)
            .count();
        assert_eq!(begun, 1);
    }

    #[test]
    fn a_game_that_does_not_start_releases_the_relay() {
        let dir = game_dir();
        let mut system = FakeSystem::new();
        system.launch_fails = true;
        let req = request(dir.path());
        let (emit, _said) = events();
        assert_eq!(
            start(&req, &Decision::Launch, &system, emit).err(),
            Some(StartError::Launch("no game here".into()))
        );
        assert!(ports_are_free(&req));
    }

    #[test]
    fn a_game_that_cannot_be_opened_releases_the_relay() {
        let dir = game_dir();
        let mut system = FakeSystem::new();
        system.games = vec![GameProcess {
            pid: 0xFFFF_FFF0,
            path: String::new(),
        }]; // listed as running, but no such process can be opened
        let req = request(dir.path());
        let gone = Decision::Attach(system.games[0].clone());
        let (emit, _said) = events();
        match start(&req, &gone, &system, emit).err() {
            Some(StartError::Open { code, text }) => {
                assert!(code.is_some(), "{text}"); // Windows says why (the process has ended)
                assert!(text.contains("(os error"), "{text}");
            }
            other => panic!("{other:?}"),
        }
        assert!(ports_are_free(&req));
    }

    #[test]
    fn a_game_started_while_the_questions_are_open_stops_the_launch() {
        let dir = game_dir();
        let wtf = dir.path().join("WTF").join("ForeverLauncher.wtf");
        fs::create_dir_all(wtf.parent().unwrap()).unwrap();
        fs::write(&wtf, "SET portal \"the old one\"\r\n").unwrap();
        let mut system = FakeSystem::new();
        let req = request(dir.path());
        let decision = preflight(&req, &system).unwrap();
        assert_eq!(decision, Decision::Launch);

        // "Play anyway?" is open, and the game is started meanwhile: one copy, then two
        let game = |pid| GameProcess {
            pid,
            path: String::new(),
        };
        for (games, refused) in [
            (vec![game(4242)], StartError::Check(STARTED_MEANWHILE.to_string())),
            (vec![game(4242), game(4243)], StartError::SeveralGames(2)),
        ] {
            system.games = games;
            let (emit, _said) = events();
            assert_eq!(start(&req, &decision, &system, emit).err(), Some(refused));
            // nothing changed: no port opened, the WTF as it was, no game started
            assert!(ports_are_free(&req));
            assert_eq!(fs::read_to_string(&wtf).unwrap(), "SET portal \"the old one\"\r\n");
            assert_eq!(system.launched(), 0);
        }
    }

    #[test]
    fn a_game_that_exits_while_the_questions_are_open_is_not_attached() {
        let dir = game_dir();
        let mut game = StandIn::start(1);
        let mut system = FakeSystem::new();
        system.games = vec![GameProcess {
            pid: game.pid(),
            path: String::new(),
        }];
        let req = request(dir.path());
        let decision = preflight(&req, &system).unwrap();
        assert_eq!(decision, Decision::Attach(system.games[0].clone()));

        // "Attach?" is open, and a second copy is started: the refusal of `preflight`
        let other = GameProcess {
            pid: 0xFFFF_FFF0,
            path: String::new(),
        };
        system.games.push(other.clone());
        let (emit, _said) = events();
        assert_eq!(
            start(&req, &decision, &system, emit).err(),
            Some(StartError::SeveralGames(2))
        );
        assert!(ports_are_free(&req));

        // "Attach?" is open, and the game exits (and perhaps another copy is started)
        game.kill();
        for games in [vec![], vec![other]] {
            system.games = games;
            let (emit, _said) = events();
            assert_eq!(
                start(&req, &decision, &system, emit).err(),
                Some(StartError::Check(GAME_GONE.to_string()))
            );
            assert!(ports_are_free(&req));
        }
        assert!(!dir.path().join("WTF").exists());
        assert_eq!(system.launched(), 0);
    }

    #[test]
    fn quit_ends_a_running_game_and_the_session_ends_once() {
        let dir = game_dir();
        let system = FakeSystem::new();
        let req = request(dir.path());
        let (emit, said) = events();
        let mut session = start(&req, &Decision::Launch, &system, emit).unwrap();
        assert!(wait_event(&said, Event::KeyWritten));
        let game = session.game();
        assert!(Arc::ptr_eq(&game, &session.game())); // one handle for the session's whole life
        assert_eq!(game.terminate().unwrap(), Quit::Closed);
        assert!(wait_event(&said, Event::Ended)); // the watcher saw the end
        assert!(ports_are_free(&req));
        assert_eq!(system.standins.lock().unwrap()[0].exit_code(), Some(1));
        assert_eq!(game.terminate().unwrap(), Quit::AlreadyEnded); // never closed twice
        session.stop(); // the watcher has returned: nothing more comes
        assert!(said.try_iter().all(|event| event != Event::Ended)); // Ended once
    }

    #[test]
    fn a_second_quit_while_the_game_is_ending_is_not_a_refusal() {
        // TerminateProcess is asynchronous: right after a first one, a second is refused (access denied) before the
        // handle is signalled; that is the game ending, not an error
        let dir = game_dir();
        let system = FakeSystem::new();
        let req = request(dir.path());
        let (emit, said) = events();
        let mut session = start(&req, &Decision::Launch, &system, emit).unwrap();
        assert!(wait_event(&said, Event::KeyWritten));
        let game = session.game();
        assert_eq!(game.terminate().unwrap(), Quit::Closed);
        assert_eq!(game.terminate().unwrap(), Quit::AlreadyEnded); // before Ended is handled: never an error
        assert!(wait_event(&said, Event::Ended));
        session.stop();
    }

    #[test]
    fn a_game_that_exits_before_the_answer_is_left_to_the_watcher() {
        // the review's case: Quit takes the session's handle and asks; the game exits before the answer, and its
        // Ended is not handled yet
        let dir = game_dir();
        let system = FakeSystem::new();
        let req = request(dir.path());
        let (emit, said) = events();
        let mut session = start(&req, &Decision::Launch, &system, emit).unwrap();
        let game = session.game(); // taken before the question
        system.standins.lock().unwrap()[0].kill(); // the game exits while the question is open
        assert_eq!(game.terminate().unwrap(), Quit::AlreadyEnded); // no close attempt, no error
        assert!(wait_event(&said, Event::Ended));
        assert!(ports_are_free(&req));
        session.stop();
        assert!(said.try_iter().all(|event| event != Event::Ended)); // one Ended
    }

    #[test]
    fn a_game_handle_that_windows_refuses_is_kept_as_its_error() {
        let refused = Game::open(0xFFFF_FFF0); // no such process
        let error = refused.terminate().unwrap_err();
        assert!(error.raw_os_error().is_some(), "{error}"); // Windows says why
        assert_eq!(error.raw_os_error(), Some(87), "{error}"); // ERROR_INVALID_PARAMETER, not a raw HRESULT
        assert!(error.to_string().contains("(os error"), "{error}");
        // the same error each time
        assert_eq!(refused.terminate().unwrap_err().raw_os_error(), error.raw_os_error());
    }

    #[test]
    fn a_game_with_two_tables_gets_no_key() {
        let dir = game_dir();
        let mut system = FakeSystem::new();
        system.launch_tables = 2;
        let req = request(dir.path());
        let (emit, said) = events();
        let mut session = start(&req, &Decision::Launch, &system, emit).unwrap();
        assert!(wait_event(&said, Event::SeveralTables(2)));
        thread::sleep(Duration::from_millis(700)); // one more round of the watcher
        assert!(system.wait_for_keys(vec![original_key(), original_key()])); // nothing was written
        session.stop();
    }

    #[test]
    fn only_the_wow_exe_of_the_chosen_folder_counts_as_the_game() {
        // the real system lists every running Wow.exe: a retail game beside the chosen client is not the game
        let temp = TempDir::new();
        let wow = temp.path().join("World of Warcraft");
        for flavor in ["_retail_", "_forever_"] {
            fs::create_dir_all(wow.join(flavor)).unwrap();
            fs::write(wow.join(flavor).join("Wow.exe"), b"stand-in").unwrap();
        }
        let game = |pid, path: PathBuf| GameProcess {
            pid,
            path: path.display().to_string(),
        };
        let running = vec![
            game(11, wow.join("_retail_").join("Wow.exe")),
            game(12, wow.join("_forever_").join("Wow.exe")),
            GameProcess {
                pid: 13,
                path: String::new(), // its path could not be read
            },
        ];
        let forever = vec![running[1].clone()];
        // the World of Warcraft folder resolves to its _forever_ folder, as Play's request does
        assert_eq!(RealSystem::new(&wow).chosen(running.clone()), forever);
        assert_eq!(RealSystem::new(&wow.join("_forever_")).chosen(running.clone()), forever);
        // no folder chosen, or one without Wow.exe: no running game is the game
        assert_eq!(RealSystem::new(Path::new("")).chosen(running.clone()), vec![]);
        assert_eq!(RealSystem::new(&temp.path().join("missing")).chosen(running), vec![]);
    }

    #[test]
    fn start_errors_say_what_to_do() {
        assert_eq!(StartError::Check("why".into()).text(), "why");
        assert_eq!(StartError::Portal("why".into()).text(), "why");
        assert!(StartError::SeveralGames(2).text().contains("2 copies of Wow.exe"));
        let karrz = vec![Problem::InUse {
            port: 8081,
            owner: ports::Owner {
                pid: 4321,
                name: "KarrzLauncher.exe".into(),
            },
        }];
        assert_eq!(StartError::Ports(karrz.clone()).text(), ports::message(&karrz));
        assert!(StartError::Ports(karrz)
            .text()
            .starts_with("Port 8081 on 127.0.0.1 is in use by KarrzLauncher.exe (pid 4321)"));
        assert!(StartError::Wtf("denied".into())
            .text()
            .contains("ForeverLauncher.wtf: denied"));
        assert!(StartError::Launch("denied".into()).text().contains("Wow.exe: denied"));
        let denied = StartError::Open {
            code: Some(5),
            text: "Access is denied. (os error 5)".into(),
        };
        assert_eq!(
            denied.text(),
            "Could not open the game process: Access is denied. (os error 5). The game probably runs as \
             administrator: start the game and the launcher the same way. The game keeps running."
        );
        let gone = StartError::Open {
            code: Some(87),
            text: "The parameter is incorrect. (os error 87)".into(),
        };
        assert_eq!(
            gone.text(),
            "Could not open the game process: The parameter is incorrect. (os error 87)."
        );
    }
}
