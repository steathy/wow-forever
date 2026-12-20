//! The login relay: 127.0.0.1:<local port> -> server:<port>. Plain threads, two per connection.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::ports::{self, Problem};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const BUFFER: usize = 65536;
/// The listeners do not block: each accept loop looks for a connection, and for the stop flag, this often.
const ACCEPT_POLL: Duration = Duration::from_millis(100);

/// One relayed port: 127.0.0.1:`local_port` -> `server`:`server_port`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub local_port: u16,
    pub server: String,
    pub server_port: u16,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RelayError {
    /// These local ports could not be bound (every port was tried); the ports that were bound are released again.
    Ports(Vec<Problem>),
}

struct Shared {
    stop: AtomicBool,
    connections: AtomicU32,
    last_error: Mutex<String>,
    allow_loopback: bool,
}

pub struct Relay {
    shared: Arc<Shared>,
    ports: Vec<u16>,
    threads: Vec<JoinHandle<()>>,
}

/// The IPv4 addresses of a host name or address; empty when it does not resolve.
pub fn resolve_ipv4(name: &str) -> Vec<Ipv4Addr> {
    match (name, 0u16).to_socket_addrs() {
        Ok(addresses) => addresses
            .filter_map(|a| match a {
                SocketAddr::V4(v4) => Some(*v4.ip()),
                SocketAddr::V6(_) => None,
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

impl Relay {
    /// Binds every local port first; if any cannot be bound, the ones that were bound are released again and every
    /// problem is reported.
    pub fn start(routes: &[Route]) -> Result<Relay, RelayError> {
        Relay::start_with(routes, false)
    }

    /// `allow_loopback` is for this crate's tests only: their servers are on 127.0.0.1, which a real relay
    /// refuses as a target (it would forward to its own listener).
    pub(crate) fn start_with(routes: &[Route], allow_loopback: bool) -> Result<Relay, RelayError> {
        let mut listeners = Vec::new();
        let mut failed = Vec::new();
        {
            // one bind of these ports at a time in this process (`ports::LOCAL_BINDS`); classified after it
            let _binds = ports::LOCAL_BINDS.lock().unwrap_or_else(PoisonError::into_inner);
            for route in routes {
                let bound = TcpListener::bind((Ipv4Addr::LOCALHOST, route.local_port))
                    .and_then(|listener| listener.set_nonblocking(true).map(|()| listener));
                match bound {
                    Ok(listener) => listeners.push(listener),
                    Err(e) => failed.push((route.local_port, e)),
                }
            }
        }
        if !failed.is_empty() {
            let problems = failed
                .iter()
                .map(|(port, e)| ports::classify(*port, e, &ports::RealLookup))
                .collect();
            return Err(RelayError::Ports(problems)); // dropping `listeners` frees the ports that were bound
        }
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            connections: AtomicU32::new(0),
            last_error: Mutex::new(String::new()),
            allow_loopback,
        });
        let mut ports = Vec::new();
        let mut threads = Vec::new();
        for (listener, route) in listeners.into_iter().zip(routes.iter().cloned()) {
            ports.push(listener.local_addr().map(|a| a.port()).unwrap_or(route.local_port));
            let shared = shared.clone();
            threads.push(thread::spawn(move || accept_loop(listener, route, shared)));
        }
        Ok(Relay { shared, ports, threads })
    }

    /// Connections accepted so far.
    pub fn connections(&self) -> u32 {
        self.shared.connections.load(Ordering::SeqCst)
    }

    /// `"<server port>: <reason>"` of the latest connection to the server that failed, or empty.
    pub fn last_error(&self) -> String {
        self.shared.last_error.lock().unwrap().clone()
    }

    /// The local ports in use (the real ones, when a route asked for port 0).
    pub fn ports(&self) -> &[u16] {
        &self.ports
    }

    /// Stops listening and returns when the local ports are free (within about `ACCEPT_POLL`): each accept loop sees
    /// the stop flag on its next look and drops its listener. Connections in progress end on their own.
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop();
    }
}

fn accept_loop(listener: TcpListener, route: Route, shared: Arc<Shared>) {
    while !shared.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((client, _)) => {
                // an accepted socket inherits the listener's non-blocking mode: the pipe's copies block
                if client.set_nonblocking(false).is_err() {
                    continue;
                }
                shared.connections.fetch_add(1, Ordering::SeqCst);
                let (route, shared) = (route.clone(), shared.clone());
                thread::spawn(move || pipe(client, route, shared));
            }
            Err(_) => thread::sleep(ACCEPT_POLL), // no connection waiting (or a passing error): look again soon
        }
    }
    // returning drops the listener: the port is free
}

/// One connection: this thread copies server -> client, a second one client -> server.
fn pipe(client: TcpStream, route: Route, shared: Arc<Shared>) {
    let server = match connect(&route, shared.allow_loopback) {
        Ok(server) => server,
        Err(e) => {
            *shared.last_error.lock().unwrap() = format!("{}: {}", route.server_port, e);
            return; // dropping `client` closes it
        }
    };
    let _ = client.set_nodelay(true);
    let _ = server.set_nodelay(true);
    let (Ok(client_reader), Ok(server_reader)) = (client.try_clone(), server.try_clone()) else {
        return;
    };
    let up = thread::spawn(move || copy(client_reader, server));
    copy(server_reader, client);
    let _ = up.join();
}

fn connect(route: &Route, allow_loopback: bool) -> io::Result<TcpStream> {
    let addresses = resolve_ipv4(&route.server);
    if addresses.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the server name does not resolve",
        ));
    }
    if !allow_loopback && addresses.iter().any(|ip| ip.is_loopback()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the server address is this PC's loopback address",
        ));
    }
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no address");
    for ip in addresses {
        match TcpStream::connect_timeout(&SocketAddr::from((ip, route.server_port)), CONNECT_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Copies until the reading side ends or fails, then passes the end on (half-close): the sending side of `to`
/// is shut down, while the other direction keeps running. Both sockets close when both copies have returned.
fn copy(mut from: TcpStream, mut to: TcpStream) {
    let mut buf = vec![0u8; BUFFER];
    loop {
        match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let _ = to.shutdown(Shutdown::Write);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::free_port;
    use std::time::Instant;

    /// A server on 127.0.0.1 that runs `serve` for every connection; returns its port.
    fn server(serve: fn(TcpStream)) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                thread::spawn(move || serve(stream));
            }
        });
        port
    }

    fn echo(mut stream: TcpStream) {
        let mut buf = [0u8; 1024];
        loop {
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if stream.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            }
        }
    }

    /// Reads until the client ends its side, then answers with the number of bytes it got.
    fn count_then_answer(mut stream: TcpStream) {
        let mut all = Vec::new();
        let _ = stream.read_to_end(&mut all);
        let _ = stream.write_all(format!("got {}", all.len()).as_bytes());
    }

    fn greet_and_close(mut stream: TcpStream) {
        let _ = stream.write_all(b"bye");
    }

    /// A relay from a spare port to a test server on 127.0.0.1 (which the real `start` refuses).
    fn relay_to(server_port: u16) -> Relay {
        Relay::start_with(
            &[Route {
                local_port: 0,
                server: "127.0.0.1".into(),
                server_port,
            }],
            true,
        )
        .unwrap()
    }

    fn connect(relay: &Relay) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", relay.ports()[0])).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        stream
    }

    fn wait_until(what: impl Fn() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if what() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn is_free(port: u16) -> bool {
        TcpListener::bind(("127.0.0.1", port)).is_ok()
    }

    #[test]
    fn data_goes_both_ways_and_connections_are_counted() {
        let relay = relay_to(server(echo));
        assert_eq!(relay.connections(), 0);
        let mut a = connect(&relay);
        a.write_all(b"hello").unwrap();
        let mut buf = [0u8; 5];
        a.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"hello");
        let mut b = connect(&relay);
        b.write_all(b"again").unwrap();
        b.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"again");
        assert_eq!(relay.connections(), 2);
        assert_eq!(relay.last_error(), "");
    }

    #[test]
    fn the_clients_end_of_data_reaches_the_server_and_the_answer_still_comes_back() {
        let relay = relay_to(server(count_then_answer));
        let mut client = connect(&relay);
        client.write_all(b"hello").unwrap();
        client.shutdown(Shutdown::Write).unwrap(); // half-close
        let mut answer = String::new();
        client.read_to_string(&mut answer).unwrap();
        assert_eq!(answer, "got 5");
    }

    #[test]
    fn the_servers_close_reaches_the_client() {
        let relay = relay_to(server(greet_and_close));
        let mut client = connect(&relay);
        let mut all = Vec::new();
        client.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"bye");
    }

    #[test]
    fn a_busy_port_releases_the_ports_bound_before_it_and_a_retry_works() {
        let blocker = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let busy = blocker.local_addr().unwrap().port();
        let first = free_port();
        let routes = [
            Route {
                local_port: first,
                server: "198.51.100.10".into(),
                server_port: 1119,
            },
            Route {
                local_port: busy,
                server: "198.51.100.10".into(),
                server_port: 8081,
            },
        ];
        match Relay::start(&routes).err() {
            Some(RelayError::Ports(problems)) => match problems.as_slice() {
                [Problem::InUse { port, owner }] => {
                    assert_eq!(*port, busy);
                    assert_eq!(owner.pid, std::process::id()); // the blocker is this test's own listener
                }
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
        assert!(is_free(first));
        drop(blocker);
        let mut relay = Relay::start(&routes).unwrap();
        assert_eq!(relay.ports(), [first, busy]);
        assert!(!is_free(first) && !is_free(busy));
        relay.stop();
        assert!(is_free(first) && is_free(busy));
    }

    #[test]
    fn every_busy_port_is_reported_and_none_stays_bound() {
        let (a, b) = (
            TcpListener::bind(("127.0.0.1", 0)).unwrap(),
            TcpListener::bind(("127.0.0.1", 0)).unwrap(),
        );
        let (pa, pb) = (a.local_addr().unwrap().port(), b.local_addr().unwrap().port());
        let free = free_port();
        let route = |local_port| Route {
            local_port,
            server: "198.51.100.10".into(),
            server_port: 1119,
        };
        match Relay::start(&[route(pa), route(free), route(pb)]).err() {
            Some(RelayError::Ports(problems)) => {
                assert_eq!(problems.iter().map(Problem::port).collect::<Vec<_>>(), vec![pa, pb]);
            }
            other => panic!("{other:?}"),
        }
        assert!(is_free(free));
    }

    #[test]
    fn stop_frees_the_ports_at_once_even_with_a_connection_open() {
        let mut relay = relay_to(server(echo));
        let port = relay.ports()[0];
        let client = connect(&relay);
        assert!(wait_until(|| relay.connections() == 1));
        let began = Instant::now();
        relay.stop();
        assert!(began.elapsed() < Duration::from_secs(1), "{:?}", began.elapsed());
        assert!(is_free(port));
        drop(client);
    }

    #[test]
    fn stop_frees_the_port_and_is_not_counted_as_a_connection() {
        let mut relay = relay_to(server(echo));
        let port = relay.ports()[0];
        relay.stop();
        relay.stop(); // twice is fine
        assert_eq!(relay.connections(), 0);
        assert!(is_free(port));
    }

    #[test]
    fn dropping_a_relay_stops_it() {
        let relay = relay_to(server(echo));
        let port = relay.ports()[0];
        drop(relay);
        assert!(is_free(port));
    }

    #[test]
    fn a_loopback_server_is_refused() {
        let echo_port = server(echo);
        let relay = Relay::start(&[Route {
            local_port: 0,
            server: "127.0.0.1".into(),
            server_port: echo_port,
        }])
        .unwrap();
        let mut client = connect(&relay);
        let _ = client.write_all(b"hello");
        let mut buf = [0u8; 5];
        assert_eq!(client.read(&mut buf).unwrap_or(0), 0); // closed, nothing echoed
        assert!(
            wait_until(|| relay.last_error().contains("loopback")),
            "{}",
            relay.last_error()
        );
        assert!(relay.last_error().starts_with(&format!("{echo_port}: ")));
    }

    #[test]
    fn a_server_that_cannot_be_reached_is_remembered_with_its_port() {
        let closed = free_port();
        let relay = relay_to(closed);
        let mut client = connect(&relay);
        let mut buf = [0u8; 1];
        assert_eq!(client.read(&mut buf).unwrap_or(0), 0);
        assert!(
            wait_until(|| relay.last_error().starts_with(&format!("{closed}: "))),
            "{}",
            relay.last_error()
        );
        assert_eq!(relay.connections(), 1); // counted when accepted, as play.ps1 does
    }

    #[test]
    fn names_resolve_to_ipv4_addresses() {
        assert_eq!(resolve_ipv4("198.51.100.10"), vec![Ipv4Addr::new(198, 51, 100, 10)]);
        assert_eq!(resolve_ipv4("localhost"), vec![Ipv4Addr::LOCALHOST]);
        assert!(resolve_ipv4("no-such-host.invalid").is_empty());
    }
}
