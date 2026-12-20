//! Why the launcher cannot listen on 127.0.0.1 at a port, and who holds it. The relay's binds and the status
//! line's check both report through this module: every port is checked, the owner is named when Windows names it,
//! and a reservation is reported only when netsh shows the excluded range (a denied bind alone proves none).

use std::io::{self, Read};
use std::net::{Ipv4Addr, TcpListener};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
    TCP_TABLE_OWNER_PID_LISTENER,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};

/// Winsock's "address already in use".
pub const WSAEADDRINUSE: i32 = 10048;
/// Winsock's "access denied": an exclusive socket of another program, or an excluded port range.
pub const WSAEACCES: i32 = 10013;
/// `CreateProcess` flag: the console program (netsh) gets no window.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// The process id Windows itself (the System process) has.
const SYSTEM_PID: u32 = 4;
/// How long netsh may take: it can run on the window's thread (a port taken between Play's check and its bind),
/// and a status check waits for it.
const NETSH_TIMEOUT: Duration = Duration::from_secs(5);

/// Held while this process binds the relay's ports, for a probe or for the relay: two binds of one port at once (a
/// status check still running beside a newer one, or Play's own check) would make the second fail, and the launcher
/// would blame itself. Only the binds are under it; `classify` (which may wait for netsh) runs after.
pub(crate) static LOCAL_BINDS: Mutex<()> = Mutex::new(());

/// The program that listens on a port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub pid: u32,
    /// The exe's file name, or empty when the process could not be found any more.
    pub name: String,
}

/// An excluded port range, as netsh lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Excluded {
    pub start: u16,
    pub end: u16,
    /// Marked `*` by netsh: an administrator added it (otherwise Windows did, for Hyper-V, WSL or Docker).
    pub administered: bool,
}

/// Why one port could not be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// A program listens on it.
    InUse { port: u16, owner: Owner },
    /// It lies in an excluded range that netsh shows.
    Reserved { port: u16, range: Excluded },
    /// "In use" or "access denied", but neither a listener nor a range was found. `error`: Windows' text.
    Unidentified { port: u16, error: String },
    /// Any other bind error. `error`: Windows' text.
    Failed { port: u16, error: String },
}

impl Problem {
    pub fn port(&self) -> u16 {
        match self {
            Problem::InUse { port, .. }
            | Problem::Reserved { port, .. }
            | Problem::Unidentified { port, .. }
            | Problem::Failed { port, .. } => *port,
        }
    }
}

/// What `classify` asks about the PC. The tests stand in for it.
pub trait Lookup {
    /// The program that listens on the port (127.0.0.1, 0.0.0.0 or a dual-stack `::`).
    fn owner(&self, port: u16) -> Option<Owner>;
    /// The excluded range that contains the port.
    fn excluded(&self, port: u16) -> Option<Excluded>;
}

/// The PC itself: Windows' TCP tables and netsh.
pub struct RealLookup;

impl Lookup for RealLookup {
    fn owner(&self, port: u16) -> Option<Owner> {
        owner_of(port)
    }

    fn excluded(&self, port: u16) -> Option<Excluded> {
        excluded_of(port)
    }
}

/// Turns a failed bind into a `Problem`: an owner if one listens; for "access denied" without one, a range if netsh
/// shows one; otherwise the error as Windows gave it.
pub fn classify(port: u16, error: &io::Error, lookup: &dyn Lookup) -> Problem {
    match error.raw_os_error() {
        Some(code @ (WSAEADDRINUSE | WSAEACCES)) => {
            if let Some(owner) = lookup.owner(port) {
                return Problem::InUse { port, owner };
            }
            if code == WSAEACCES {
                if let Some(range) = lookup.excluded(port) {
                    return Problem::Reserved { port, range };
                }
            }
            Problem::Unidentified {
                port,
                error: error.to_string(),
            }
        }
        _ => Problem::Failed {
            port,
            error: error.to_string(),
        },
    }
}

/// Binds each port on 127.0.0.1 and releases it at once; a problem for every port that could not be bound.
pub fn probe(ports: &[u16]) -> Vec<Problem> {
    probe_with(ports, &RealLookup)
}

pub fn probe_with(ports: &[u16], lookup: &dyn Lookup) -> Vec<Problem> {
    let failed: Vec<(u16, io::Error)> = {
        let _binds = LOCAL_BINDS.lock().unwrap_or_else(PoisonError::into_inner);
        ports
            .iter()
            .filter_map(|&port| match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
                Ok(_) => None, // dropped at once: the port is free again
                Err(e) => Some((port, e)),
            })
            .collect()
    };
    failed.iter().map(|(port, e)| classify(*port, e, lookup)).collect()
}

/// The program listening on the port, from Windows' TCP tables (`pick_listener` says which row counts). A socket
/// that is only bound, not listening, is in neither table.
pub fn owner_of(port: u16) -> Option<Owner> {
    let v4: Vec<(Ipv4Addr, u16, u32)> = tcp_table(AF_INET.0 as u32)
        .map(|buf| {
            rows_v4(&buf)
                .iter()
                .map(|row| {
                    let address = Ipv4Addr::from(u32::from_be(row.dwLocalAddr));
                    (address, u16::from_be(row.dwLocalPort as u16), row.dwOwningPid)
                })
                .collect()
        })
        .unwrap_or_default();
    let v6: Vec<([u8; 16], u16, u32)> = tcp_table(AF_INET6.0 as u32)
        .map(|buf| {
            rows_v6(&buf)
                .iter()
                .map(|row| (row.ucLocalAddr, u16::from_be(row.dwLocalPort as u16), row.dwOwningPid))
                .collect()
        })
        .unwrap_or_default();
    let pid = pick_listener(&v4, &v6, port)?;
    let name = crate::keys::process_names()
        .into_iter()
        .find(|(id, _)| *id == pid)
        .map(|(_, name)| name)
        .unwrap_or_default();
    Some(Owner { pid, name })
}

/// Of the listeners (address, port, pid), the one that blocks a bind of 127.0.0.1:`port`: one on 127.0.0.1 itself
/// first (Windows lets a program bind 127.0.0.1 beside another program's wildcard listener, so a wildcard listener
/// is not the cause while an exact one is there; Windows lists the rows in no promised order), then one on 0.0.0.0,
/// then a dual-stack one on `::`.
pub fn pick_listener(v4: &[(Ipv4Addr, u16, u32)], v6: &[([u8; 16], u16, u32)], port: u16) -> Option<u32> {
    let on = |address: Ipv4Addr| {
        v4.iter()
            .find(|(a, p, _)| *p == port && *a == address)
            .map(|(_, _, pid)| *pid)
    };
    on(Ipv4Addr::LOCALHOST)
        .or_else(|| on(Ipv4Addr::UNSPECIFIED))
        .or_else(|| {
            v6.iter()
                .find(|(a, p, _)| *p == port && *a == [0u8; 16])
                .map(|(_, _, pid)| *pid)
        })
}

/// One `GetExtendedTcpTable` listener table, in a buffer of `u32` (the rows need 4-byte alignment).
fn tcp_table(family: u32) -> Option<Vec<u32>> {
    let mut size = 0u32;
    // without a buffer, Windows answers with the size it needs
    let status = unsafe { GetExtendedTcpTable(None, &mut size, false, family, TCP_TABLE_OWNER_PID_LISTENER, 0) };
    if status != ERROR_INSUFFICIENT_BUFFER.0 {
        return None;
    }
    for _ in 0..4 {
        let mut buf = vec![0u32; size as usize / 4 + 1];
        let status = unsafe {
            GetExtendedTcpTable(
                Some(buf.as_mut_ptr().cast()),
                &mut size,
                false,
                family,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if status == NO_ERROR.0 {
            return Some(buf);
        }
        if status != ERROR_INSUFFICIENT_BUFFER.0 {
            return None;
        }
        // the table grew between the calls: asked again with the new size
    }
    None
}

fn rows_v4(buf: &[u32]) -> &[MIB_TCPROW_OWNER_PID] {
    let table = buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
    unsafe { std::slice::from_raw_parts((*table).table.as_ptr(), (*table).dwNumEntries as usize) }
}

fn rows_v6(buf: &[u32]) -> &[MIB_TCP6ROW_OWNER_PID] {
    let table = buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID;
    unsafe { std::slice::from_raw_parts((*table).table.as_ptr(), (*table).dwNumEntries as usize) }
}

/// The excluded range that contains the port, from `netsh int ipv4 show excludedportrange protocol=tcp` (run
/// hidden, from System32). `None` when netsh cannot be run, has not answered after 5 s (`NETSH_TIMEOUT`), or lists
/// no such range.
pub fn excluded_of(port: u16) -> Option<Excluded> {
    let netsh = crate::winutil::system_directory().join("netsh.exe");
    let output = output_within(
        Command::new(netsh)
            .args(["int", "ipv4", "show", "excludedportrange", "protocol=tcp"])
            .creation_flags(CREATE_NO_WINDOW),
        NETSH_TIMEOUT,
    )?;
    containing(&parse_excluded(&String::from_utf8_lossy(&output)), port)
}

/// The range that contains the port; both of its ends belong to it.
fn containing(ranges: &[Excluded], port: u16) -> Option<Excluded> {
    ranges
        .iter()
        .copied()
        .find(|range| range.start <= port && port <= range.end)
}

/// What the command writes to its standard output (its input and errors go nowhere), or `None` when it cannot be
/// started or its output has not ended within `limit`: then it is stopped.
fn output_within(command: &mut Command, limit: Duration) -> Option<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (sender, receiver) = mpsc::channel();
    // the reading thread ends when the output does: at the command's end, or when it is stopped
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        let _ = sender.send(bytes);
    });
    match receiver.recv_timeout(limit) {
        Ok(bytes) => {
            let _ = child.wait();
            Some(bytes)
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

/// The ranges of netsh's table. Only its numbers are read (the headings are in the language of Windows): a data line
/// is two port numbers, optionally followed by `*`.
pub fn parse_excluded(text: &str) -> Vec<Excluded> {
    text.lines()
        .filter_map(|line| {
            let tokens: Vec<&str> = line.split_whitespace().collect();
            let (start, end, administered) = match tokens.as_slice() {
                [start, end] => (start, end, false),
                [start, end, "*"] => (start, end, true),
                _ => return None,
            };
            let (start, end) = (start.parse::<u16>().ok()?, end.parse::<u16>().ok()?);
            (start <= end).then_some(Excluded {
                start,
                end,
                administered,
            })
        })
        .collect()
}

/// "1119", "1119 and 8081", "1, 2 and 3".
fn port_list(ports: &[u16]) -> String {
    let texts: Vec<String> = ports.iter().map(u16::to_string).collect();
    match texts.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

/// "Port 1119 on 127.0.0.1" / "Ports 1119 and 8081 on 127.0.0.1".
fn subject(ports: &[u16]) -> String {
    if ports.len() == 1 {
        format!("Port {} on 127.0.0.1", ports[0])
    } else {
        format!("Ports {} on 127.0.0.1", port_list(ports))
    }
}

/// "is" for one port, "are" for more.
fn be(ports: &[u16]) -> &'static str {
    if ports.len() == 1 {
        "is"
    } else {
        "are"
    }
}

fn who(owner: &Owner) -> String {
    if owner.name.is_empty() {
        format!("a program with pid {}", owner.pid)
    } else {
        format!("{} (pid {})", owner.name, owner.pid)
    }
}

/// What the status line and Play say about the problems: one sentence for the programs that listen (ports with the
/// same owner grouped), one for Windows, one for this launcher, one per excluded range, and one per port for the
/// rest; the sentences in the order of their first port. The programs' sentence ends with "then press Play": it
/// serves the status line before any Play and Play's start error alike.
pub fn message(problems: &[Problem]) -> String {
    let me = std::process::id();
    let mut sentences: Vec<(u16, String)> = Vec::new();

    // programs that listen: one sentence, owners in the order the problems name them (port order, when the problems
    // are in port order)
    let mut owners: Vec<(&Owner, Vec<u16>)> = Vec::new();
    let mut system: Vec<u16> = Vec::new();
    let mut mine: Vec<u16> = Vec::new();
    for problem in problems {
        if let Problem::InUse { port, owner } = problem {
            if owner.pid == SYSTEM_PID {
                system.push(*port);
            } else if owner.pid == me {
                mine.push(*port);
            } else if let Some((_, ports)) = owners.iter_mut().find(|(o, _)| o.pid == owner.pid) {
                ports.push(*port);
            } else {
                owners.push((owner, vec![*port]));
            }
        }
    }
    if let Some(((first, first_ports), rest)) = owners.split_first() {
        let mut text = format!("{} {} in use by {}", subject(first_ports), be(first_ports), who(first));
        for (owner, ports) in rest {
            let word = if ports.len() == 1 { "port" } else { "ports" };
            text.push_str(&format!(", {word} {} by {}", port_list(ports), who(owner)));
        }
        let them = if owners.len() == 1 { "it" } else { "them" };
        text.push_str(&format!(": close {them}, then press Play."));
        sentences.push((first_ports[0], text));
    }
    if !system.is_empty() {
        sentences.push((
            system[0],
            format!(
                "{} {} in use by Windows (System, pid 4), usually a service registered with HTTP.sys: \
                 `netsh http show servicestate` shows which.",
                subject(&system),
                be(&system)
            ),
        ));
    }
    if !mine.is_empty() {
        sentences.push((
            mine[0],
            format!(
                "{} {} still held by this launcher (pid {me}): restart the launcher.",
                subject(&mine),
                be(&mine)
            ),
        ));
    }

    // excluded ranges: one sentence per range
    let mut ranges: Vec<(Excluded, Vec<u16>)> = Vec::new();
    for problem in problems {
        if let Problem::Reserved { port, range } = problem {
            match ranges.iter_mut().find(|(r, _)| r == range) {
                Some((_, ports)) => ports.push(*port),
                None => ranges.push((*range, vec![*port])),
            }
        }
    }
    for (range, ports) in &ranges {
        let single = range.start == range.end;
        let text = if range.administered {
            let span = if single {
                format!("port {}", range.start)
            } else {
                format!(
                    "ports {}–{}, which include {},",
                    range.start,
                    range.end,
                    port_list(ports)
                )
            };
            format!(
                "An administrator excluded {span} from use: `netsh int ipv4 delete excludedportrange protocol=tcp \
                 startport={} numberofports={}` as administrator removes the exclusion.",
                range.start,
                u32::from(range.end) - u32::from(range.start) + 1
            )
        } else {
            let span = if single {
                format!("port {}", range.start)
            } else {
                format!(
                    "ports {}–{}, which include {}",
                    range.start,
                    range.end,
                    port_list(ports)
                )
            };
            format!(
                "Windows reserves {span} (a dynamic excluded port range, often from Hyper-V, WSL or Docker): \
                 restarting the winnat service as administrator (`net stop winnat`, `net start winnat`) usually \
                 frees it."
            )
        };
        sentences.push((ports[0], text));
    }

    // the rest: one sentence per port
    for problem in problems {
        match problem {
            Problem::Unidentified { port, error } => sentences.push((
                *port,
                format!(
                    "Port {port} on 127.0.0.1 could not be opened: {error}. The launcher could not tell which program \
                     holds it: `Get-NetTCPConnection -LocalPort {port}` in PowerShell shows it, also before that \
                     program listens."
                ),
            )),
            Problem::Failed { port, error } => {
                sentences.push((*port, format!("Port {port} on 127.0.0.1 could not be opened: {error}.")))
            }
            _ => {}
        }
    }

    sentences.sort_by_key(|(port, _)| *port);
    sentences
        .into_iter()
        .map(|(_, text)| text)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use windows::Win32::Networking::WinSock::{
        bind, closesocket, getsockname, listen, setsockopt, socket, IPPROTO_IPV6, IPPROTO_TCP, IPV6_V6ONLY, SOCKADDR,
        SOCKADDR_IN6, SOCKET, SOCK_STREAM, SOL_SOCKET, SO_EXCLUSIVEADDRUSE,
    };

    /// The PC as a test describes it.
    struct Fake {
        owner: Option<Owner>,
        range: Option<Excluded>,
    }

    impl Lookup for Fake {
        fn owner(&self, _port: u16) -> Option<Owner> {
            self.owner.clone()
        }

        fn excluded(&self, _port: u16) -> Option<Excluded> {
            self.range
        }
    }

    fn os(code: i32) -> io::Error {
        io::Error::from_raw_os_error(code)
    }

    fn owner(pid: u32, name: &str) -> Owner {
        Owner { pid, name: name.into() }
    }

    const DYNAMIC: Excluded = Excluded {
        start: 8030,
        end: 8129,
        administered: false,
    };

    #[test]
    fn a_listener_is_named_for_in_use_and_for_access_denied() {
        let karrz = Fake {
            owner: Some(owner(4321, "KarrzLauncher.exe")),
            range: Some(DYNAMIC),
        };
        for code in [WSAEADDRINUSE, WSAEACCES] {
            assert_eq!(
                classify(1119, &os(code), &karrz),
                Problem::InUse {
                    port: 1119,
                    owner: owner(4321, "KarrzLauncher.exe")
                }
            );
        }
    }

    #[test]
    fn a_range_counts_only_for_access_denied_and_only_when_netsh_shows_it() {
        let ranged = Fake {
            owner: None,
            range: Some(DYNAMIC),
        };
        assert_eq!(
            classify(8081, &os(WSAEACCES), &ranged),
            Problem::Reserved {
                port: 8081,
                range: DYNAMIC
            }
        );
        // "in use" never means a range
        assert!(matches!(
            classify(8081, &os(WSAEADDRINUSE), &ranged),
            Problem::Unidentified { .. }
        ));
        // access denied, no listener and no range: not a reservation (an exclusive socket that is only bound)
        let nothing = Fake {
            owner: None,
            range: None,
        };
        match classify(8081, &os(WSAEACCES), &nothing) {
            Problem::Unidentified { port, error } => {
                assert_eq!(port, 8081);
                assert!(error.ends_with("(os error 10013)"), "{error}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn other_errors_are_reported_as_windows_gives_them() {
        let nothing = Fake {
            owner: Some(owner(10, "A.exe")),
            range: Some(DYNAMIC),
        };
        match classify(1119, &os(10049), &nothing) {
            Problem::Failed { port, error } => {
                assert_eq!(port, 1119);
                assert!(error.ends_with("(os error 10049)"), "{error}");
            }
            other => panic!("{other:?}"),
        }
    }

    fn in_use(port: u16, pid: u32, name: &str) -> Problem {
        Problem::InUse {
            port,
            owner: owner(pid, name),
        }
    }

    #[test]
    fn programs_that_listen_are_named_grouped_and_counted() {
        assert_eq!(
            message(&[in_use(1119, 4321, "KarrzLauncher.exe")]),
            "Port 1119 on 127.0.0.1 is in use by KarrzLauncher.exe (pid 4321): close it, then press Play."
        );
        assert_eq!(
            message(&[
                in_use(1119, 4321, "KarrzLauncher.exe"),
                in_use(8081, 4321, "KarrzLauncher.exe")
            ]),
            "Ports 1119 and 8081 on 127.0.0.1 are in use by KarrzLauncher.exe (pid 4321): close it, then press Play."
        );
        assert_eq!(
            message(&[in_use(1119, 10, "A.exe"), in_use(8081, 20, "B.exe")]),
            "Port 1119 on 127.0.0.1 is in use by A.exe (pid 10), port 8081 by B.exe (pid 20): close them, then press \
             Play."
        );
        assert_eq!(
            message(&[in_use(1119, 10, "")]),
            "Port 1119 on 127.0.0.1 is in use by a program with pid 10: close it, then press Play."
        );
    }

    #[test]
    fn windows_and_this_launcher_get_their_own_sentences() {
        assert_eq!(
            message(&[in_use(8081, 4, "System")]),
            "Port 8081 on 127.0.0.1 is in use by Windows (System, pid 4), usually a service registered with HTTP.sys: \
             `netsh http show servicestate` shows which."
        );
        let me = std::process::id();
        assert_eq!(
            message(&[
                in_use(1119, me, "WoWForeverLauncher.exe"),
                in_use(8081, me, "WoWForeverLauncher.exe")
            ]),
            format!(
                "Ports 1119 and 8081 on 127.0.0.1 are still held by this launcher (pid {me}): restart the launcher."
            )
        );
    }

    #[test]
    fn ranges_are_named_with_what_frees_them() {
        assert_eq!(
            message(&[Problem::Reserved {
                port: 8081,
                range: DYNAMIC
            }]),
            "Windows reserves ports 8030–8129, which include 8081 (a dynamic excluded port range, often from Hyper-V, \
             WSL or Docker): restarting the winnat service as administrator (`net stop winnat`, `net start winnat`) \
             usually frees it."
        );
        let one = Excluded {
            start: 8081,
            end: 8081,
            administered: true,
        };
        assert_eq!(
            message(&[Problem::Reserved { port: 8081, range: one }]),
            "An administrator excluded port 8081 from use: `netsh int ipv4 delete excludedportrange protocol=tcp \
             startport=8081 numberofports=1` as administrator removes the exclusion."
        );
        let wide = Excluded {
            start: 8000,
            end: 8099,
            administered: true,
        };
        assert_eq!(
            message(&[Problem::Reserved {
                port: 8081,
                range: wide
            }]),
            "An administrator excluded ports 8000–8099, which include 8081, from use: `netsh int ipv4 delete \
             excludedportrange protocol=tcp startport=8000 numberofports=100` as administrator removes the exclusion."
        );
    }

    #[test]
    fn unknown_causes_get_windows_text_and_no_remedy() {
        let text = message(&[Problem::Unidentified {
            port: 1119,
            error: "Access is denied. (os error 10013)".into(),
        }]);
        assert_eq!(
            text,
            "Port 1119 on 127.0.0.1 could not be opened: Access is denied. (os error 10013). The launcher could not \
             tell which program holds it: `Get-NetTCPConnection -LocalPort 1119` in PowerShell shows it, also before \
             that program listens."
        );
        assert!(!text.contains("winnat") && !text.contains("excludedportrange"));
        assert_eq!(
            message(&[Problem::Failed {
                port: 8081,
                error: "Something else. (os error 10049)".into()
            }]),
            "Port 8081 on 127.0.0.1 could not be opened: Something else. (os error 10049)."
        );
    }

    #[test]
    fn several_kinds_follow_the_port_order() {
        let text = message(&[
            Problem::Failed {
                port: 1119,
                error: "X. (os error 1)".into(),
            },
            in_use(8081, 20, "B.exe"),
        ]);
        assert_eq!(
            text,
            "Port 1119 on 127.0.0.1 could not be opened: X. (os error 1). Port 8081 on 127.0.0.1 is in use by B.exe \
             (pid 20): close it, then press Play."
        );
        assert_eq!(message(&[]), "");
    }

    #[test]
    fn netsh_tables_are_read_by_their_numbers_only() {
        let english = "\r\nProtocol tcp Port Exclusion Ranges\r\n\r\nStart Port    End Port\r\n----------    \
                       --------\r\n      1119        1119     *\r\n      8030        8129\r\n\r\n* - Administered port \
                       exclusions.\r\n";
        assert_eq!(
            parse_excluded(english),
            vec![
                Excluded {
                    start: 1119,
                    end: 1119,
                    administered: true
                },
                DYNAMIC
            ]
        );
        let chinese =
            "协议 tcp 端口排除范围\r\n\r\n开始端口    结束端口\r\n----------    --------\r\n     50000       \
                       50059\r\n\r\n* - 管理的端口排除。\r\n";
        assert_eq!(
            parse_excluded(chinese),
            vec![Excluded {
                start: 50000,
                end: 50059,
                administered: false
            }]
        );
        assert_eq!(parse_excluded(""), vec![]);
        assert_eq!(
            parse_excluded("  9000  8000\r\n  1  2  3\r\n  70000  70001\r\n"),
            vec![]
        ); // reversed, 3 numbers, too big
    }

    #[test]
    fn the_range_that_contains_the_port_is_found_with_both_ends_included() {
        let low = Excluded {
            start: 1000,
            end: 1099,
            administered: true,
        };
        let ranges = [low, DYNAMIC];
        for outside in [999, 1100, 1119, 8029, 8130] {
            assert_eq!(containing(&ranges, outside), None, "{outside}");
        }
        assert_eq!(containing(&ranges, 8030), Some(DYNAMIC)); // the first port
        assert_eq!(containing(&ranges, 8129), Some(DYNAMIC)); // the last port
        assert_eq!(containing(&ranges, 1000), Some(low));
        assert_eq!(containing(&ranges, 1099), Some(low));
        assert_eq!(containing(&ranges, 1050), Some(low)); // the right one of two
        assert_eq!(containing(&ranges, 8081), Some(DYNAMIC));
        assert_eq!(containing(&[], 8081), None);
    }

    #[test]
    fn a_quick_command_gives_its_output() {
        let cmd = crate::winutil::system_directory().join("cmd.exe");
        let output = output_within(Command::new(cmd).args(["/c", "echo", "1119", "8081"]), NETSH_TIMEOUT);
        let text = String::from_utf8_lossy(output.as_deref().expect("cmd.exe ran"));
        assert!(text.contains("1119 8081"), "{text}");
    }

    #[test]
    fn a_command_that_outlasts_the_limit_is_stopped_and_gives_nothing() {
        // ping waits a second between its 30 echoes: about 29 s, unless it is stopped
        let ping = crate::winutil::system_directory().join("PING.EXE");
        let began = std::time::Instant::now();
        let output = output_within(
            Command::new(ping).args(["-n", "30", "127.0.0.1"]),
            Duration::from_millis(200),
        );
        assert_eq!(output, None);
        assert!(began.elapsed() < Duration::from_secs(3), "{:?}", began.elapsed());
    }

    #[test]
    fn the_exact_loopback_listener_is_named_before_a_wildcard_one() {
        let (any, loopback) = (Ipv4Addr::UNSPECIFIED, Ipv4Addr::LOCALHOST);
        // the wildcard row comes first, as Windows may list it: the loopback listener is the one that blocks
        let v4 = [(any, 1119, 10), (loopback, 1119, 20), (loopback, 8081, 30)];
        assert_eq!(pick_listener(&v4, &[], 1119), Some(20));
        assert_eq!(pick_listener(&v4, &[], 8081), Some(30));
        assert_eq!(pick_listener(&[(any, 1119, 10)], &[], 1119), Some(10));
        let dual = [([0u8; 16], 1119, 40)];
        assert_eq!(pick_listener(&[], &dual, 1119), Some(40));
        assert_eq!(pick_listener(&[(any, 1119, 10)], &dual, 1119), Some(10)); // IPv4 first
        let elsewhere = [(Ipv4Addr::new(198, 51, 100, 10), 1119, 50)];
        assert_eq!(pick_listener(&elsewhere, &[], 1119), None); // a listener on another address does not block
        assert_eq!(pick_listener(&v4, &[], 2000), None);
    }

    #[test]
    fn a_port_this_process_listens_on_is_named_after_this_process() {
        let held = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = held.local_addr().unwrap().port();
        let me = owner_of(port).expect("the test's own listener");
        assert_eq!(me.pid, std::process::id());
        let exe = std::env::current_exe().unwrap();
        assert!(
            exe.file_name()
                .unwrap()
                .to_string_lossy()
                .eq_ignore_ascii_case(&me.name),
            "{}",
            me.name
        );
        assert_eq!(
            probe(&[port]),
            vec![Problem::InUse {
                port,
                owner: me.clone()
            }]
        );
    }

    /// An exclusive dual-stack socket on `[::]`, as the review built it, listening or only bound; on a port Windows
    /// picks (port 0), so that no other test can take the port first. Returns the socket and its port.
    fn exclusive_dual_stack(listening: bool) -> (SOCKET, u16) {
        let _ = crate::testutil::free_port(); // the standard library starts Winsock for the calls below
        unsafe {
            let s = socket(AF_INET6.0 as i32, SOCK_STREAM, IPPROTO_TCP.0).expect("socket");
            let off = 0u32.to_ne_bytes();
            let on = 1u32.to_ne_bytes();
            assert_eq!(setsockopt(s, IPPROTO_IPV6.0, IPV6_V6ONLY, Some(&off)), 0);
            assert_eq!(setsockopt(s, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, Some(&on)), 0);
            let mut address = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                ..Default::default()
            };
            let mut size = std::mem::size_of::<SOCKADDR_IN6>() as i32;
            assert_eq!(bind(s, &address as *const SOCKADDR_IN6 as *const SOCKADDR, size), 0);
            if listening {
                assert_eq!(listen(s, 1), 0);
            }
            assert_eq!(
                getsockname(s, &mut address as *mut SOCKADDR_IN6 as *mut SOCKADDR, &mut size),
                0
            );
            (s, u16::from_be(address.sin6_port))
        }
    }

    #[test]
    fn an_exclusive_dual_stack_listener_is_named_but_a_socket_that_is_only_bound_is_not() {
        let (listener, port) = exclusive_dual_stack(true);
        assert_eq!(
            probe(&[port]),
            vec![Problem::InUse {
                port,
                owner: owner_of(port).expect("listed in the TCP tables")
            }]
        );
        assert_eq!(owner_of(port).map(|o| o.pid), Some(std::process::id())); // the owner is this test, not any row
        unsafe { closesocket(listener) };

        let (bound, port) = exclusive_dual_stack(false);
        match probe(&[port]).as_slice() {
            [Problem::Unidentified { port: p, error }] => {
                assert_eq!(*p, port);
                assert!(error.ends_with("(os error 10013)"), "{error}");
            }
            other => panic!("{other:?}"),
        }
        unsafe { closesocket(bound) };
    }

    #[test]
    fn two_probes_of_the_same_port_at_once_never_see_each_others_bind() {
        // a status check that still runs beside a newer one, or beside Play's own check
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port(); // free again at once
        let start = std::sync::Arc::new(std::sync::Barrier::new(2));
        let probes: Vec<_> = (0..2)
            .map(|_| {
                let start = start.clone();
                std::thread::spawn(move || {
                    start.wait();
                    (0..200).flat_map(|_| probe(&[port])).collect::<Vec<_>>()
                })
            })
            .collect();
        for probes in probes {
            assert_eq!(probes.join().unwrap(), vec![]);
        }
    }
}
