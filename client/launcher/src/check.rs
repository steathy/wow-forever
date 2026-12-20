//! The status line's checks: the server address, the portal name, the relay's two local ports, and a TLS handshake
//! to both server ports that Windows verifies for the portal name. The address rules are also Play's hard checks.

use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::ports::{self, Problem};
use crate::relay::resolve_ipv4;
use crate::PORTAL;

const TIMEOUT: Duration = Duration::from_secs(5);

pub const PORTS_MESSAGE: &str = "Login port and REST port must be 1-65535.";

// Windows' numbers for "the certificate chain does not end in a trusted root", as an i32 (what an error text shows).
const CERT_E_UNTRUSTEDROOT: i32 = 0x800B0109u32 as i32;
const CERT_E_CHAINING: i32 = 0x800B010Au32 as i32;
const SEC_E_UNTRUSTED_ROOT: i32 = 0x80090325u32 as i32;

fn loopback_message(server: &str) -> String {
    format!(
        "Server '{server}' is this PC's own (loopback) address: give the server's own address, the address of the \
         machine that runs the server."
    )
}

/// The server-address rules of play.ps1, in its order. Ok: the server's IPv4 addresses (never empty, none
/// loopback). Err: the message to show.
pub fn server_addresses(server: &str, resolve: &dyn Fn(&str) -> Vec<Ipv4Addr>) -> Result<Vec<Ipv4Addr>, String> {
    let server = server.trim();
    if server.is_empty() {
        return Err("Enter the server's address.".to_string());
    }
    if !server
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err(format!("Server '{server}' is not a host name or IPv4 address."));
    }
    if server.eq_ignore_ascii_case(PORTAL) {
        return Err(loopback_message(server));
    }
    let addresses = resolve(server);
    if addresses.is_empty() {
        return Err(format!("Server '{server}' does not resolve."));
    }
    if addresses.iter().any(|ip| ip.is_loopback()) {
        return Err(loopback_message(server));
    }
    Ok(addresses)
}

/// The portal name must resolve to 127.0.0.1 on this PC (the game contacts its portal only then).
pub fn portal_is_local(resolve: &dyn Fn(&str) -> Vec<Ipv4Addr>) -> Result<(), String> {
    let addresses = resolve(PORTAL);
    if addresses.contains(&Ipv4Addr::LOCALHOST) {
        return Ok(());
    }
    let now = if addresses.is_empty() {
        "it does not resolve".to_string()
    } else {
        format!(
            "it resolves to {}",
            addresses.iter().map(|ip| ip.to_string()).collect::<Vec<_>>().join(", ")
        )
    };
    Err(format!(
        "{PORTAL} must resolve to 127.0.0.1 on this PC (now {now}): the hosts file needs one line."
    ))
}

pub fn port_ok(port: u32) -> bool {
    (1..=65535).contains(&port)
}

/// Why a TLS probe failed, and whether trusting the CA is the fix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsFailure {
    pub untrusted_root: bool,
    pub reason: String,
}

/// The Windows error number in an error text: "... (os error -2146762487)".
pub fn os_error_code(text: &str) -> Option<i32> {
    const MARK: &str = "(os error ";
    let start = text.rfind(MARK)? + MARK.len();
    let end = start + text[start..].find(')')?;
    text[start..end].trim().parse().ok()
}

/// True when the failure text carries one of Windows' "untrusted root" numbers.
pub fn is_untrusted_root(reason: &str) -> bool {
    matches!(
        os_error_code(reason),
        Some(CERT_E_UNTRUSTEDROOT | CERT_E_CHAINING | SEC_E_UNTRUSTED_ROOT)
    )
}

/// Connects and completes a TLS handshake that Windows (SChannel) verifies for `name`: a chain to a trusted
/// root and a matching name, as check-server.ps1's `AuthenticateAsClient`.
pub fn tls_probe(address: SocketAddr, name: &str) -> Result<(), TlsFailure> {
    let stream = TcpStream::connect_timeout(&address, TIMEOUT).map_err(|e| failure(e.to_string()))?;
    handshake(stream, name)
}

/// The TLS check of one server port: the addresses in order, as the relay connects; the first that accepts a TCP
/// connection decides, and its result names it ("198.51.100.10:1119: ..."). If none accepts, the failure lists every
/// address with its error, joined by "; ".
pub fn tls_probe_any(addresses: &[SocketAddr], name: &str) -> Result<(), TlsFailure> {
    let mut refused = Vec::new();
    for &address in addresses {
        match TcpStream::connect_timeout(&address, TIMEOUT) {
            Ok(stream) => {
                return handshake(stream, name).map_err(|f| TlsFailure {
                    untrusted_root: f.untrusted_root,
                    reason: format!("{address}: {}", f.reason),
                })
            }
            Err(e) => refused.push(format!("{address}: {e}")),
        }
    }
    Err(failure(refused.join("; ")))
}

fn failure(reason: String) -> TlsFailure {
    TlsFailure {
        untrusted_root: is_untrusted_root(&reason),
        reason,
    }
}

/// The TLS handshake on a connected stream, verified by Windows for `name`.
fn handshake(stream: TcpStream, name: &str) -> Result<(), TlsFailure> {
    let _ = stream.set_read_timeout(Some(TIMEOUT));
    let _ = stream.set_write_timeout(Some(TIMEOUT));
    let connector = native_tls::TlsConnector::new().map_err(|e| failure(e.to_string()))?;
    match connector.connect(name, stream) {
        Ok(_) => Ok(()),
        Err(native_tls::HandshakeError::Failure(e)) => Err(failure(e.to_string())),
        Err(native_tls::HandshakeError::WouldBlock(_)) => Err(failure("the TLS handshake timed out".to_string())),
    }
}

/// What the status line shows: the first failing check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// The portal resolves to 127.0.0.1 and both server ports present a certificate Windows trusts for it.
    Ready,
    /// No server address entered yet.
    NoServer,
    /// The server address or a port cannot be used; the text says why.
    BadServer(String),
    /// The portal name does not resolve to 127.0.0.1: the hosts fix is offered.
    NeedHosts(String),
    /// The relay's local ports cannot be opened: who holds them, or why not.
    Ports(Vec<Problem>),
    /// The server's certificate does not chain to a root this PC trusts: Trust CA is offered.
    NeedCa(String),
    /// The server did not answer, or its certificate is wrong in another way.
    Unreachable(String),
}

impl Status {
    pub fn text(&self) -> String {
        match self {
            Status::Ready => "Ready: the portal points at this PC and the server's certificate is trusted.".to_string(),
            Status::NoServer => "Enter the server's address.".to_string(),
            Status::BadServer(message) | Status::NeedHosts(message) => message.clone(),
            Status::Ports(problems) => ports::message(problems),
            Status::NeedCa(detail) => format!("The server's certificate is not trusted on this PC ({detail})."),
            Status::Unreachable(detail) => format!("Server not reachable: {detail}"),
        }
    }

    /// The TLS checks are advisory at Play ("Play anyway?"); every other failure stops Play.
    pub fn is_advisory(&self) -> bool {
        matches!(self, Status::NeedCa(_) | Status::Unreachable(_))
    }
}

/// Runs the checks in order and returns the first failure. Blocks for up to about 20 s when the server does not
/// answer: call it on a background thread.
pub fn run(server: &str, login_port: u32, rest_port: u32) -> Status {
    let local = [crate::LOCAL_LOGIN_PORT, crate::LOCAL_REST_PORT];
    run_with(server, login_port, rest_port, &local, &|name: &str| resolve_ipv4(name))
}

/// `run` with the relay's local ports and the name resolution given (the tests use spare ports and a fixed table).
pub fn run_with(
    server: &str,
    login_port: u32,
    rest_port: u32,
    local_ports: &[u16],
    resolve: &dyn Fn(&str) -> Vec<Ipv4Addr>,
) -> Status {
    let server = server.trim();
    if server.is_empty() {
        return Status::NoServer;
    }
    let addresses = match server_addresses(server, resolve) {
        Ok(addresses) => addresses,
        Err(message) => return Status::BadServer(message),
    };
    if !port_ok(login_port) || !port_ok(rest_port) {
        return Status::BadServer(PORTS_MESSAGE.to_string());
    }
    if let Err(message) = portal_is_local(resolve) {
        return Status::NeedHosts(message);
    }
    let problems = ports::probe(local_ports);
    if !problems.is_empty() {
        return Status::Ports(problems);
    }
    for port in [login_port, rest_port] {
        let targets: Vec<SocketAddr> = addresses
            .iter()
            .map(|&ip| SocketAddr::from((ip, port as u16)))
            .collect();
        if let Err(failure) = tls_probe_any(&targets, PORTAL) {
            return if failure.untrusted_root {
                Status::NeedCa(failure.reason)
            } else {
                Status::Unreachable(failure.reason)
            };
        }
    }
    Status::Ready
}

/// Numbers the status requests. A result is shown only if no newer request was made since, so a slow old check
/// never overwrites a newer one.
#[derive(Default)]
pub struct Sequencer {
    latest: AtomicU64,
}

impl Sequencer {
    /// The number of a new request; it is now the latest.
    pub fn next(&self) -> u64 {
        self.latest.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Whether a result with this number may still be shown.
    pub fn is_current(&self, number: u64) -> bool {
        self.latest.load(Ordering::SeqCst) == number
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::free_port;
    use std::io::Write;
    use std::net::TcpListener;

    /// Names from a fixed table, so the tests do not depend on this PC's hosts file or DNS.
    fn resolver(name: &str) -> Vec<Ipv4Addr> {
        match name.to_ascii_lowercase().as_str() {
            "localhost" | "trinity.actual.battle.net" => vec![Ipv4Addr::LOCALHOST],
            "nas.example" => vec![Ipv4Addr::new(198, 51, 100, 10)],
            "mixed.example" => vec![Ipv4Addr::new(198, 51, 100, 10), Ipv4Addr::new(127, 0, 0, 5)],
            other => other.parse().map(|ip| vec![ip]).unwrap_or_default(),
        }
    }

    #[test]
    fn a_server_on_another_machine_is_accepted() {
        let address = vec![Ipv4Addr::new(198, 51, 100, 10)];
        assert_eq!(server_addresses("198.51.100.10", &resolver), Ok(address.clone()));
        assert_eq!(server_addresses(" nas.example ", &resolver), Ok(address));
    }

    #[test]
    fn loopback_servers_are_refused_with_what_to_enter() {
        for server in [
            "localhost",
            "127.0.0.1",
            "127.0.0.2",
            "Trinity.Actual.Battle.Net",
            "mixed.example",
        ] {
            let message = server_addresses(server, &resolver).unwrap_err();
            assert!(message.contains("give the server's own address"), "{server}: {message}");
        }
        // the portal name is refused by name, also on a PC whose hosts file does not have it yet
        let nothing = |_: &str| Vec::<Ipv4Addr>::new();
        assert!(server_addresses("trinity.actual.battle.net", &nothing)
            .unwrap_err()
            .contains("give the server's own address"));
    }

    #[test]
    fn other_unusable_servers_are_refused() {
        assert!(server_addresses("", &resolver)
            .unwrap_err()
            .contains("Enter the server's address"));
        assert!(server_addresses("   ", &resolver)
            .unwrap_err()
            .contains("Enter the server's address"));
        for server in [
            "nas example",
            "198.51.100.10:1119",
            "::1",
            "nas_1",
            "http://nas.example",
        ] {
            let message = server_addresses(server, &resolver).unwrap_err();
            assert!(
                message.contains("is not a host name or IPv4 address"),
                "{server}: {message}"
            );
        }
        assert!(server_addresses("unknown.example", &resolver)
            .unwrap_err()
            .contains("does not resolve"));
    }

    #[test]
    fn the_portal_must_resolve_to_this_pc() {
        assert_eq!(portal_is_local(&resolver), Ok(()));
        let nothing = |_: &str| Vec::<Ipv4Addr>::new();
        assert!(portal_is_local(&nothing).unwrap_err().contains("does not resolve"));
        let elsewhere = |_: &str| vec![Ipv4Addr::new(198, 51, 100, 10)];
        let message = portal_is_local(&elsewhere).unwrap_err();
        assert!(
            message.contains("must resolve to 127.0.0.1") && message.contains("198.51.100.10"),
            "{message}"
        );
    }

    #[test]
    fn ports_are_1_to_65535() {
        assert!(port_ok(1) && port_ok(1119) && port_ok(65535));
        assert!(!port_ok(0) && !port_ok(65536) && !port_ok(99999));
    }

    #[test]
    fn the_windows_error_number_is_read_from_an_error_text() {
        assert_eq!(
            os_error_code("The chain ended in an untrusted root. (os error -2146762487)"),
            Some(-2146762487)
        );
        assert_eq!(
            os_error_code("No connection could be made (os error 10061)"),
            Some(10061)
        );
        assert_eq!(os_error_code("the TLS handshake timed out"), None);
        assert_eq!(os_error_code("(os error x)"), None);
    }

    #[test]
    fn only_an_untrusted_root_offers_trust_ca() {
        assert!(is_untrusted_root("text (os error -2146762487)")); // CERT_E_UNTRUSTEDROOT 0x800B0109
        assert!(is_untrusted_root("text (os error -2146893019)")); // SEC_E_UNTRUSTED_ROOT 0x80090325
        assert!(is_untrusted_root("text (os error -2146762486)")); // CERT_E_CHAINING 0x800B010A
        assert!(!is_untrusted_root("text (os error -2146762481)")); // CERT_E_CN_NO_MATCH 0x800B010F
        assert!(!is_untrusted_root("text (os error 10061)"));
        assert!(!is_untrusted_root("no number"));
    }

    #[test]
    fn a_closed_port_is_a_failure_that_trust_ca_cannot_fix() {
        let closed = SocketAddr::from(([127, 0, 0, 1], free_port()));
        let failure = tls_probe(closed, crate::PORTAL).unwrap_err();
        assert!(!failure.untrusted_root);
        assert!(!failure.reason.is_empty());
    }

    #[test]
    fn a_server_that_does_not_speak_tls_is_a_failure() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.write_all(b"hello, this is not TLS\r\n");
            }
        });
        let failure = tls_probe(address, crate::PORTAL).unwrap_err();
        assert!(!failure.untrusted_root, "{}", failure.reason);
    }

    #[test]
    fn the_first_address_that_answers_decides_and_a_refusal_lists_every_address() {
        // 0.0.0.0 cannot be connected to: it fails at once (a closed port on 127.0.0.1 takes Windows about 2 s)
        let closed = SocketAddr::from(([0, 0, 0, 0], 1119));
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let talking = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.write_all(b"hello, this is not TLS\r\n");
            }
        });
        let decided = tls_probe_any(&[closed, talking], crate::PORTAL).unwrap_err();
        assert!(
            decided.reason.starts_with(&format!("{talking}: ")),
            "{}",
            decided.reason
        );
        assert!(!decided.reason.contains(&closed.to_string()), "{}", decided.reason);

        let other_closed = SocketAddr::from(([0, 0, 0, 0], 8081));
        let refused = tls_probe_any(&[closed, other_closed], crate::PORTAL).unwrap_err();
        assert!(!refused.untrusted_root);
        let parts: Vec<&str> = refused.reason.split("; ").collect();
        assert_eq!(parts.len(), 2, "{}", refused.reason);
        assert!(parts[0].starts_with(&format!("{closed}: ")), "{}", refused.reason);
        assert!(parts[1].starts_with(&format!("{other_closed}: ")), "{}", refused.reason);
    }

    #[test]
    fn taken_local_ports_are_reported_after_the_portal_and_before_any_server_connection() {
        let resolve = |name: &str| match name {
            "trinity.actual.battle.net" => vec![Ipv4Addr::LOCALHOST],
            _ => vec![Ipv4Addr::new(198, 51, 100, 10)], // never connected to: the port check comes first
        };
        let (a, b) = (
            TcpListener::bind(("127.0.0.1", 0)).unwrap(),
            TcpListener::bind(("127.0.0.1", 0)).unwrap(),
        );
        let local = [a.local_addr().unwrap().port(), b.local_addr().unwrap().port()];
        let began = std::time::Instant::now();
        match run_with("198.51.100.10", 1119, 8081, &local, &resolve) {
            Status::Ports(problems) => {
                assert_eq!(problems.iter().map(Problem::port).collect::<Vec<_>>(), local.to_vec());
            }
            other => panic!("{other:?}"),
        }
        assert!(began.elapsed() < std::time::Duration::from_secs(4)); // no TLS probe ran (it would wait 5 s)
                                                                      // the portal comes first
        let elsewhere = |_: &str| vec![Ipv4Addr::new(198, 51, 100, 10)];
        assert!(matches!(
            run_with("198.51.100.10", 1119, 8081, &local, &elsewhere),
            Status::NeedHosts(_)
        ));
    }

    #[test]
    fn servers_that_cannot_be_used_give_their_status_without_any_connection() {
        assert_eq!(run("", 1119, 8081), Status::NoServer);
        assert_eq!(run("  ", 1119, 8081), Status::NoServer);
        assert!(
            matches!(run("localhost", 1119, 8081), Status::BadServer(m) if m.contains("give the server's own address"))
        );
        assert_eq!(
            run("198.51.100.10", 0, 8081),
            Status::BadServer(PORTS_MESSAGE.to_string())
        );
        assert_eq!(
            run("198.51.100.10", 1119, 65536),
            Status::BadServer(PORTS_MESSAGE.to_string())
        );
    }

    #[test]
    fn requests_are_numbered_and_an_older_result_is_dropped() {
        let sequence = Sequencer::default();
        let first = sequence.next();
        assert!(sequence.is_current(first));
        let second = sequence.next();
        assert!(second > first);
        assert!(!sequence.is_current(first)); // the slow old check arrives late: dropped
        assert!(sequence.is_current(second));
        assert!(!sequence.is_current(second + 1));
    }

    #[test]
    fn status_texts_and_which_ones_play_may_override() {
        assert!(Status::Ready.text().starts_with("Ready"));
        assert_eq!(Status::NoServer.text(), "Enter the server's address.");
        assert_eq!(Status::BadServer("why".into()).text(), "why");
        assert_eq!(Status::NeedHosts("why".into()).text(), "why");
        assert!(Status::NeedCa("198.51.100.10:1119: x".into())
            .text()
            .contains("not trusted on this PC"));
        assert!(Status::Unreachable("198.51.100.10:1119: x".into())
            .text()
            .starts_with("Server not reachable: 198.51.100.10:1119: x"));
        assert!(Status::NeedCa(String::new()).is_advisory() && Status::Unreachable(String::new()).is_advisory());
        assert!(!Status::Ready.is_advisory() && !Status::NoServer.is_advisory());
        assert!(!Status::BadServer(String::new()).is_advisory() && !Status::NeedHosts(String::new()).is_advisory());
        let taken = vec![Problem::Failed {
            port: 1119,
            error: "x".into(),
        }];
        assert_eq!(Status::Ports(taken.clone()).text(), ports::message(&taken));
        assert!(!Status::Ports(taken).is_advisory());
    }
}
