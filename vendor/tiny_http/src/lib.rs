//! # Simple usage
//!
//! ## Creating the server
//!
//! The easiest way to create a server is to call `Server::http()`.
//!
//! The `http()` function returns an `IoResult<Server>` which will return an error
//! in the case where the server creation fails (for example if the listening port is already
//! occupied).
//!
//! ```no_run
//! let server = tiny_http::Server::http("0.0.0.0:0").unwrap();
//! ```
//!
//! A newly-created `Server` will immediately start listening for incoming connections and HTTP
//! requests.
//!
//! ## Receiving requests
//!
//! Calling `server.recv()` will block until the next request is available.
//! This function returns an `IoResult<Request>`, so you need to handle the possible errors.
//!
//! ```no_run
//! # let server = tiny_http::Server::http("0.0.0.0:0").unwrap();
//!
//! loop {
//!     // blocks until the next request is received
//!     let request = match server.recv() {
//!         Ok(rq) => rq,
//!         Err(e) => { println!("error: {}", e); break }
//!     };
//!
//!     // do something with the request
//!     // ...
//! }
//! ```
//!
//! In a real-case scenario, you will probably want to spawn multiple worker tasks and call
//! `server.recv()` on all of them. Like this:
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use std::thread;
//! # let server = tiny_http::Server::http("0.0.0.0:0").unwrap();
//! let server = Arc::new(server);
//! let mut guards = Vec::with_capacity(4);
//!
//! for _ in (0 .. 4) {
//!     let server = server.clone();
//!
//!     let guard = thread::spawn(move || {
//!         loop {
//!             let rq = server.recv().unwrap();
//!
//!             // ...
//!         }
//!     });
//!
//!     guards.push(guard);
//! }
//! ```
//!
//! If you don't want to block, you can call `server.try_recv()` instead.
//!
//! ## Handling requests
//!
//! The `Request` object returned by `server.recv()` contains informations about the client's request.
//! The most useful methods are probably `request.method()` and `request.url()` which return
//! the requested method (`GET`, `POST`, etc.) and url.
//!
//! To handle a request, you need to create a `Response` object. See the docs of this object for
//! more infos. Here is an example of creating a `Response` from a file:
//!
//! ```no_run
//! # use std::fs::File;
//! # use std::path::Path;
//! let response = tiny_http::Response::from_file(File::open(&Path::new("image.png")).unwrap());
//! ```
//!
//! All that remains to do is call `request.respond()`:
//!
//! ```no_run
//! # use std::fs::File;
//! # use std::path::Path;
//! # let server = tiny_http::Server::http("0.0.0.0:0").unwrap();
//! # let request = server.recv().unwrap();
//! # let response = tiny_http::Response::from_file(File::open(&Path::new("image.png")).unwrap());
//! let _ = request.respond(response);
//! ```
#![forbid(unsafe_code)]
#![deny(rust_2018_idioms)]
#![allow(clippy::match_like_matches_macro)]

#[cfg(any(
    feature = "ssl-openssl",
    feature = "ssl-rustls",
    feature = "ssl-native-tls"
))]
use zeroize::Zeroizing;

use std::error::Error;
use std::io::Error as IoError;
use std::io::ErrorKind as IoErrorKind;
use std::io::Result as IoResult;
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use client::ClientConnection;
use connection::Connection;
use util::MessagesQueue;

pub use common::{HTTPVersion, Header, HeaderField, Method, StatusCode};
pub use connection::{ConfigListenAddr, ListenAddr, Listener};
pub use request::{ReadWrite, Request};
pub use response::{Response, ResponseBox};
pub use test::TestRequest;

mod client;
mod common;
mod connection;
mod log;
mod request;
mod response;
mod ssl;
mod test;
mod util;

/// How long a new connection may take to complete its TLS handshake.
#[cfg(any(
    feature = "ssl-openssl",
    feature = "ssl-rustls",
    feature = "ssl-native-tls"
))]
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// The main class of this library.
///
/// Destroying this object will immediately close the listening socket and the reading
///  part of all the client's connections. Requests that have already been returned by
///  the `recv()` function will not close and the responses will be transferred to the client.
pub struct Server {
    // should be false as long as the server exists
    // when set to true, all the subtasks will close within a few hundreds ms
    close: Arc<AtomicBool>,

    // queue for messages received by child threads
    messages: Arc<MessagesQueue<Message>>,

    // result of TcpListener::local_addr()
    listening_addr: ListenAddr,

    // rusk: the connections open right now (see `Limits`)
    connections: Arc<Connections>,
}

/// rusk: what the server lets its connections take of it. The crate as
/// published (`Limits::default()`) lets them take anything: a connection
/// costs a thread for as long as the client keeps it open, a request's
/// head or body may take for ever to arrive, and a client may open as many
/// connections as the server has file descriptors, and send as many
/// requests down one of them as it likes without waiting for an answer —
/// each of them a `Request` in the queue.
#[derive(Debug, Clone, Default)]
pub struct Limits {
    /// How long a connection may wait: idle, for the next request; for the
    /// rest of a request's head (request line and headers) after its first
    /// byte, however slowly the bytes come; and, in a request's body or in
    /// an answer, for the socket to move at all. A connection that waits
    /// longer is closed: with `408 Request Timeout` when part of a head had
    /// come, without a word when it was idle, and — a body or an answer —
    /// with the read or write failing as timed out for whoever holds the
    /// `Request`, after which every read of it ends (EOF), and the answer
    /// says that the connection ends (`Connection: close`). `None`: for
    /// ever.
    pub timeout: Option<Duration>,

    /// Connections open at once. At the limit, the next one is accepted
    /// when one closes (it waits in the listening socket's backlog
    /// meanwhile). With a limit, a connection's requests are also read one
    /// at a time — the next after the answer to the one before has been
    /// sent — so the limit bounds the requests in flight too. `None`: no
    /// limit, and the requests of a connection are read as they come
    /// (pipelining).
    pub max_connections: Option<usize>,

    /// Bytes a second a request's body, and the answers of a connection,
    /// have to keep up once they have waited one `timeout` (with a timeout
    /// only): the time their reads or writes spend waiting on the socket
    /// may come to one timeout, and a second more for every `min_rate`
    /// bytes moved. Without it, a client that sends a byte of a body, or
    /// takes a byte of an answer, now and then — each well within the
    /// timeout — holds its connection for ever. `None`: no pace.
    pub min_rate: Option<u32>,
}

/// rusk: the connections open at once, and the places for more (see
/// `Limits::max_connections`).
struct Connections {
    open: Mutex<usize>,
    closed: Condvar,
}

/// rusk: one open connection's place in the count, given back when the
/// connection's task ends.
struct ConnectionSlot(Arc<Connections>);

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        *self.0.open.lock().unwrap() -= 1;
        self.0.closed.notify_one();
    }
}

impl Connections {
    fn new() -> Arc<Connections> {
        Arc::new(Connections {
            open: Mutex::new(0),
            closed: Condvar::new(),
        })
    }

    /// Waits for room for one more connection: below `max` (when there is
    /// one), as soon as another closes; `false` when the server closes
    /// meanwhile.
    fn wait_for_room(&self, max: Option<usize>, close: &AtomicBool) -> bool {
        let mut open = self.open.lock().unwrap();
        while max.is_some_and(|max| *open >= max) {
            if close.load(Relaxed) {
                return false;
            }
            open = self
                .closed
                .wait_timeout(open, Duration::from_millis(100))
                .unwrap()
                .0;
        }
        true
    }

    /// One more connection's place in the count.
    fn enter(self: &Arc<Self>) -> ConnectionSlot {
        *self.open.lock().unwrap() += 1;
        ConnectionSlot(self.clone())
    }
}

enum Message {
    Error(IoError),
    NewRequest(Request),
}

impl From<IoError> for Message {
    fn from(e: IoError) -> Message {
        Message::Error(e)
    }
}

impl From<Request> for Message {
    fn from(rq: Request) -> Message {
        Message::NewRequest(rq)
    }
}

// this trait is to make sure that Server implements Share and Send
#[doc(hidden)]
trait MustBeShareDummy: Sync + Send {}
#[doc(hidden)]
impl MustBeShareDummy for Server {}

pub struct IncomingRequests<'a> {
    server: &'a Server,
}

/// Represents the parameters required to create a server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// The addresses to try to listen to.
    pub addr: ConfigListenAddr,

    /// If `Some`, then the server will use SSL to encode the communications.
    pub ssl: Option<SslConfig>,

    /// rusk: what the connections may take of the server (see `Limits`).
    pub limits: Limits,
}

/// Configuration of the server for SSL.
#[derive(Debug, Clone)]
pub struct SslConfig {
    /// Contains the public certificate to send to clients.
    pub certificate: Vec<u8>,
    /// Contains the ultra-secret private key used to decode communications.
    pub private_key: Vec<u8>,
}

impl Server {
    /// Shortcut for a simple server on a specific address.
    #[inline]
    pub fn http<A>(addr: A) -> Result<Server, Box<dyn Error + Send + Sync + 'static>>
    where
        A: ToSocketAddrs,
    {
        Server::new(ServerConfig {
            addr: ConfigListenAddr::from_socket_addrs(addr)?,
            ssl: None,
            limits: Limits::default(),
        })
    }

    /// Shortcut for an HTTPS server on a specific address.
    #[cfg(any(
        feature = "ssl-openssl",
        feature = "ssl-rustls",
        feature = "ssl-native-tls"
    ))]
    #[inline]
    pub fn https<A>(
        addr: A,
        config: SslConfig,
    ) -> Result<Server, Box<dyn Error + Send + Sync + 'static>>
    where
        A: ToSocketAddrs,
    {
        Server::new(ServerConfig {
            addr: ConfigListenAddr::from_socket_addrs(addr)?,
            ssl: Some(config),
            limits: Limits::default(),
        })
    }

    #[cfg(unix)]
    #[inline]
    /// Shortcut for a UNIX socket server at a specific path
    pub fn http_unix(
        path: &std::path::Path,
    ) -> Result<Server, Box<dyn Error + Send + Sync + 'static>> {
        Server::new(ServerConfig {
            addr: ConfigListenAddr::unix_from_path(path),
            ssl: None,
            limits: Limits::default(),
        })
    }

    /// Builds a new server that listens on the specified address.
    pub fn new(config: ServerConfig) -> Result<Server, Box<dyn Error + Send + Sync + 'static>> {
        let listener = config.addr.bind()?;
        Self::from_listener_within(listener, config.ssl, config.limits)
    }

    /// Builds a new server using the specified TCP listener.
    ///
    /// This is useful if you've constructed TcpListener using some less usual method
    /// such as from systemd. For other cases, you probably want the `new()` function.
    pub fn from_listener<L: Into<Listener>>(
        listener: L,
        ssl_config: Option<SslConfig>,
    ) -> Result<Server, Box<dyn Error + Send + Sync + 'static>> {
        Self::from_listener_within(listener, ssl_config, Limits::default())
    }

    /// rusk: `from_listener`, within `limits` (see `Limits`).
    pub fn from_listener_within<L: Into<Listener>>(
        listener: L,
        ssl_config: Option<SslConfig>,
        limits: Limits,
    ) -> Result<Server, Box<dyn Error + Send + Sync + 'static>> {
        let listener = listener.into();
        // building the "close" variable
        let close_trigger = Arc::new(AtomicBool::new(false));

        // building the TcpListener
        let (server, local_addr) = {
            let local_addr = listener.local_addr()?;
            log::debug!("Server listening on {}", local_addr);
            (listener, local_addr)
        };

        // building the SSL capabilities
        #[cfg(any(
            all(feature = "ssl-openssl", feature = "ssl-rustls"),
            all(feature = "ssl-openssl", feature = "ssl-native-tls"),
            all(feature = "ssl-native-tls", feature = "ssl-rustls"),
        ))]
        compile_error!(
            "Only one feature from 'ssl-openssl', 'ssl-rustls', 'ssl-native-tls' can be enabled at the same time"
        );
        #[cfg(not(any(
            feature = "ssl-openssl",
            feature = "ssl-rustls",
            feature = "ssl-native-tls"
        )))]
        type SslContext = ();
        #[cfg(any(
            feature = "ssl-openssl",
            feature = "ssl-rustls",
            feature = "ssl-native-tls"
        ))]
        type SslContext = crate::ssl::SslContextImpl;
        let ssl: Option<SslContext> = {
            match ssl_config {
                #[cfg(any(
                    feature = "ssl-openssl",
                    feature = "ssl-rustls",
                    feature = "ssl-native-tls"
                ))]
                Some(config) => Some(SslContext::from_pem(
                    config.certificate,
                    Zeroizing::new(config.private_key),
                )?),
                #[cfg(not(any(
                    feature = "ssl-openssl",
                    feature = "ssl-rustls",
                    feature = "ssl-native-tls"
                )))]
                Some(_) => return Err(
                    "Building a server with SSL requires enabling the `ssl` feature in tiny-http"
                        .into(),
                ),
                None => None,
            }
        };

        // creating a task where server.accept() is continuously called
        // and ClientConnection objects are pushed in the messages queue
        let messages = MessagesQueue::with_capacity(8);

        // rusk: the connections open at once
        let connections = Connections::new();

        let inside_close_trigger = close_trigger.clone();
        let inside_messages = messages.clone();
        let inside_connections = connections.clone();
        // shared with the per-connection tasks, which perform the TLS handshake
        let ssl = ssl.map(Arc::new);
        thread::spawn(move || {
            // a tasks pool is used to dispatch the connections into threads
            let tasks_pool = util::TaskPool::new();

            log::debug!("Running accept thread");
            while !inside_close_trigger.load(Relaxed) {
                // rusk: at the limit, the next connection waits in the
                // backlog until one closes
                if !inside_connections.wait_for_room(limits.max_connections, &inside_close_trigger) {
                    break;
                }
                match server.accept() {
                    Ok((sock, _)) => {
                        let slot = inside_connections.enter();
                        // rusk: the timeouts, before anything is read from
                        // the connection
                        if let Err(e) = sock
                            .set_read_timeout(limits.timeout)
                            .and_then(|_| sock.set_write_timeout(limits.timeout))
                        {
                            log::error!("Error limiting a new client: {}", e);
                            continue;
                        }
                        let messages = inside_messages.clone();
                        let ssl = ssl.clone();
                        let limits = limits.clone();
                        let mut sock = Some(sock);
                        // rusk: with a limit on the connections, a
                        // connection's requests are read one at a time
                        // (see `Limits::max_connections`)
                        let one_at_a_time = limits.max_connections.is_some();
                        let mut slot = Some(slot);
                        tasks_pool.spawn(Box::new(move || {
                            // rusk: the connection's place in the count,
                            // given back when this task ends
                            let _slot = slot.take();
                            let sock = match sock.take() {
                                Some(sock) => sock,
                                None => return,
                            };

                            use util::RefinedTcpStream;
                            let halves = match ssl.as_deref() {
                                None => RefinedTcpStream::new(sock, limits.timeout, limits.min_rate),
                                #[cfg(any(
                                    feature = "ssl-openssl",
                                    feature = "ssl-rustls",
                                    feature = "ssl-native-tls"
                                ))]
                                Some(ssl) => {
                                    // The handshake blocks until the peer speaks, so it must
                                    // not run in the accept thread: a peer that connects and
                                    // stays silent would stop the server from accepting anyone
                                    // else. The timeout keeps such a peer from holding this
                                    // thread forever.
                                    let timeouts = match sock.try_clone() {
                                        Ok(timeouts) => timeouts,
                                        Err(_) => return,
                                    };
                                    // rusk: the shorter of the two timeouts
                                    let handshake = limits
                                        .timeout
                                        .map_or(TLS_HANDSHAKE_TIMEOUT, |t| t.min(TLS_HANDSHAKE_TIMEOUT));
                                    if timeouts.set_timeouts(Some(handshake)).is_err() {
                                        return;
                                    }

                                    // if an error occurs, we just close the socket
                                    let sock = match ssl.accept(sock) {
                                        Ok(s) => s,
                                        Err(_) => return,
                                    };

                                    // rusk: back to the connection's own
                                    if timeouts.set_timeouts(limits.timeout).is_err() {
                                        return;
                                    }

                                    RefinedTcpStream::new(sock, limits.timeout, limits.min_rate)
                                }
                                #[cfg(not(any(
                                    feature = "ssl-openssl",
                                    feature = "ssl-rustls",
                                    feature = "ssl-native-tls"
                                )))]
                                Some(_ssl) => unreachable!(),
                            };

                            // rusk: a second handle on the socket takes a
                            // file descriptor, and there may be none left:
                            // the server hears of it, as of a failed accept
                            // (upstream unwraps it, and the thread panics)
                            let (read_closable, write_closable) = match halves {
                                Ok(halves) => halves,
                                Err(e) => {
                                    log::error!("Error splitting a new client: {}", e);
                                    messages.push(e.into());
                                    return;
                                }
                            };

                            let client = ClientConnection::new(
                                write_closable,
                                read_closable,
                                limits.timeout,
                                limits.min_rate,
                            );

                            // Synchronization is needed for HTTPS requests to avoid a deadlock
                            if client.secure() || one_at_a_time {
                                let (sender, receiver) = mpsc::channel();
                                for rq in client {
                                    messages.push(rq.with_notify_sender(sender.clone()).into());
                                    receiver.recv().unwrap();
                                }
                            } else {
                                for rq in client {
                                    messages.push(rq.into());
                                }
                            }
                        }));
                    }

                    Err(e) => {
                        if e.kind() == IoErrorKind::ConnectionAborted {
                            // A non-fatal error.  Log it, and try to accept
                            // a new connection.
                            log::warn!("Error accepting new client: {}", e);
                        } else {
                            log::error!("Error accepting new client: {}", e);
                            inside_messages.push(e.into());
                            break;
                        }
                    }
                }
            }
            log::debug!("Terminating accept thread");
        });

        // result
        Ok(Server {
            messages,
            close: close_trigger,
            listening_addr: local_addr,
            connections,
        })
    }

    /// Returns an iterator for all the incoming requests.
    ///
    /// The iterator will return `None` if the server socket is shutdown.
    #[inline]
    pub fn incoming_requests(&self) -> IncomingRequests<'_> {
        IncomingRequests { server: self }
    }

    /// Returns the address the server is listening to.
    #[inline]
    pub fn server_addr(&self) -> ListenAddr {
        self.listening_addr.clone()
    }

    /// Returns the number of clients currently connected to the server.
    ///
    /// rusk: counted (the crate as published had `unimplemented!()`): the
    /// connections accepted and not yet done with, whether or not one of
    /// their requests is being answered.
    pub fn num_connections(&self) -> usize {
        *self.connections.open.lock().unwrap()
    }

    /// Blocks until an HTTP request has been submitted and returns it.
    pub fn recv(&self) -> IoResult<Request> {
        match self.messages.pop() {
            Some(Message::Error(err)) => Err(err),
            Some(Message::NewRequest(rq)) => Ok(rq),
            None => Err(IoError::new(IoErrorKind::Other, "thread unblocked")),
        }
    }

    /// Same as `recv()` but doesn't block longer than timeout
    pub fn recv_timeout(&self, timeout: Duration) -> IoResult<Option<Request>> {
        match self.messages.pop_timeout(timeout) {
            Some(Message::Error(err)) => Err(err),
            Some(Message::NewRequest(rq)) => Ok(Some(rq)),
            None => Ok(None),
        }
    }

    /// Same as `recv()` but doesn't block.
    pub fn try_recv(&self) -> IoResult<Option<Request>> {
        match self.messages.try_pop() {
            Some(Message::Error(err)) => Err(err),
            Some(Message::NewRequest(rq)) => Ok(Some(rq)),
            None => Ok(None),
        }
    }

    /// Unblock thread stuck in recv() or incoming_requests().
    /// If there are several such threads, only one is unblocked.
    /// This method allows graceful shutdown of server.
    pub fn unblock(&self) {
        self.messages.unblock();
    }
}

impl Iterator for IncomingRequests<'_> {
    type Item = Request;
    fn next(&mut self) -> Option<Request> {
        self.server.recv().ok()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.close.store(true, Relaxed);
        // Connect briefly to ourselves to unblock the accept thread
        let maybe_stream = match &self.listening_addr {
            ListenAddr::IP(addr) => TcpStream::connect(addr).map(Connection::from),
            #[cfg(unix)]
            ListenAddr::Unix(addr) => {
                // TODO: use connect_addr when its stabilized.
                let path = addr.as_pathname().unwrap();
                std::os::unix::net::UnixStream::connect(path).map(Connection::from)
            }
        };
        if let Ok(stream) = maybe_stream {
            let _ = stream.shutdown(Shutdown::Both);
        }

        #[cfg(unix)]
        if let ListenAddr::Unix(addr) = &self.listening_addr {
            if let Some(path) = addr.as_pathname() {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// rusk: what `Limits` does to a connection (see `Limits`). The bounds on
/// time are loose on purpose (review of R33): a machine under load, or
/// Windows with its clock ticks, runs a little early or late.
#[cfg(test)]
mod limits {
    use super::{ConfigListenAddr, HTTPVersion, Limits, Response, Server, ServerConfig};
    use crate::client::{MAX_HEADERS, MAX_HEAD_BYTES};
    use crate::util::refined_tcp_stream::timed_out;
    use std::io::{ErrorKind, Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::thread;
    use std::time::{Duration, Instant};

    const TIMEOUT: Duration = Duration::from_millis(500);

    fn serve_within(limits: Limits) -> (Server, SocketAddr) {
        let server = Server::new(ServerConfig {
            addr: ConfigListenAddr::from_socket_addrs("127.0.0.1:0").unwrap(),
            ssl: None,
            limits,
        })
        .unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        (server, addr)
    }

    fn timeout_only() -> Limits {
        Limits {
            timeout: Some(TIMEOUT),
            ..Limits::default()
        }
    }

    fn client(addr: SocketAddr) -> TcpStream {
        let stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream
    }

    /// What the server sends until it closes the connection (or resets it:
    /// then what came before the reset).
    fn rest_of(stream: &mut TcpStream) -> String {
        let mut buf = Vec::new();
        let _ = stream.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    }

    /// Whether the head of an answer (`answer` up to its blank line) has
    /// the header line `line`.
    fn head_says(answer: &str, line: &str) -> bool {
        answer
            .split("\r\n\r\n")
            .next()
            .unwrap()
            .lines()
            .any(|l| l.eq_ignore_ascii_case(line))
    }

    /// Whether the answer says that the connection ends after it.
    fn says_close(answer: &str) -> bool {
        head_says(answer, "Connection: close")
    }

    /// Whether the answer says that the connection goes on (HTTP/1.0).
    fn says_keep_alive(answer: &str) -> bool {
        head_says(answer, "Connection: keep-alive")
    }

    /// What the server sends until `text` ends it, on a connection that
    /// stays open.
    fn up_to(stream: &mut TcpStream, text: &str) -> String {
        let mut got = Vec::new();
        let mut chunk = [0; 4096];
        while !String::from_utf8_lossy(&got).ends_with(text) {
            let n = stream.read(&mut chunk).unwrap();
            assert!(n > 0, "the connection closed before {:?} came", text);
            got.extend_from_slice(&chunk[..n]);
        }
        String::from_utf8_lossy(&got).into_owned()
    }

    /// The server's next request, which has to be there.
    fn next_request(server: &Server) -> super::Request {
        server
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .expect("no request came")
    }

    /// About one timeout: not before it, and well before a client that is
    /// never cut off would be done.
    fn assert_in_time(took: Duration) {
        assert!(
            took >= TIMEOUT - Duration::from_millis(50) && took < TIMEOUT * 6,
            "took {:?}",
            took
        );
    }

    fn assert_no_connection_left(server: &Server) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while server.num_connections() != 0 {
            assert!(Instant::now() < deadline, "a connection is still open");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// A connection that stays idle for the timeout is closed without a
    /// word — a new one, and one that has been answered (keep-alive)
    /// alike.
    #[test]
    fn an_idle_connection_is_closed_without_a_word() {
        let (server, addr) = serve_within(timeout_only());
        let mut idle = client(addr);
        let started = Instant::now();
        assert_eq!(rest_of(&mut idle), "");
        assert_in_time(started.elapsed());

        let mut http = client(addr);
        http.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        next_request(&server)
            .respond(Response::from_string("hi"))
            .unwrap();
        let started = Instant::now();
        let answer = rest_of(&mut http);
        assert!(
            answer.starts_with("HTTP/1.1 200") && answer.ends_with("\r\n\r\nhi"),
            "{}",
            answer
        );
        assert_in_time(started.elapsed());
        assert_no_connection_left(&server);
    }

    /// A head that stops half-way is answered 408 at the timeout, and the
    /// connection ends; no request reaches the server.
    #[test]
    fn a_head_that_stalls_is_408() {
        let (server, addr) = serve_within(timeout_only());
        let mut slow = client(addr);
        slow.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n").unwrap();
        let started = Instant::now();
        let answer = rest_of(&mut slow);
        assert!(answer.starts_with("HTTP/1.1 408"), "{}", answer);
        assert!(says_close(&answer), "{}", answer);
        assert_in_time(started.elapsed());
        assert!(server
            .recv_timeout(Duration::from_millis(100))
            .unwrap()
            .is_none());
        assert_no_connection_left(&server);
    }

    /// A head takes no more than `MAX_HEAD_BYTES`, and has no more than
    /// `MAX_HEADERS`: one without an end is answered and the connection
    /// ends, long before the timeout; the largest allowed is served.
    /// (Security review of rusk 1.0.0: one client could fill the memory,
    /// before anything was known of it.)
    #[test]
    fn a_head_without_an_end_is_refused() {
        let (server, addr) = serve_within(Limits {
            timeout: Some(Duration::from_secs(30)),
            ..Limits::default()
        });
        // Up to the last byte that is read: nothing is left that would reset
        // the connection under the answer.
        let filled = |start: &str, end: &str| {
            let fill = MAX_HEAD_BYTES - start.len() - end.len();
            format!("{}{}{}", start, "a".repeat(fill), end)
        };
        let headers = |n: usize| format!("GET /many HTTP/1.1\r\n{}", "a:\r\n".repeat(n));
        for (sent, status) in [
            (filled("GET /", ""), "HTTP/1.1 414"),
            (filled("GET / HTTP/1.1\r\nX: ", ""), "HTTP/1.1 431"),
            (filled("GET / HTTP/1.0\r\n", ""), "HTTP/1.0 431"),
            ("\r\n".repeat(MAX_HEAD_BYTES / 2), "HTTP/1.1 414"),
            (headers(MAX_HEADERS + 1), "HTTP/1.1 431"),
        ] {
            let mut http = client(addr);
            http.write_all(sent.as_bytes()).unwrap();
            let answer = rest_of(&mut http);
            assert!(
                answer.starts_with(status) && says_close(&answer),
                "{:?}...: {}",
                &sent[..20],
                answer
            );
        }
        assert!(server
            .recv_timeout(Duration::from_millis(100))
            .unwrap()
            .is_none());

        // Each head of a connection has all of it again.
        let mut http = client(addr);
        for sent in [
            filled("GET / HTTP/1.1\r\nX: ", "\r\n\r\n"),
            headers(MAX_HEADERS) + "\r\n",
            filled("GET /", " HTTP/1.1\r\n\r\n"),
        ] {
            http.write_all(sent.as_bytes()).unwrap();
            next_request(&server)
                .respond(Response::from_string("hi"))
                .unwrap();
            assert!(up_to(&mut http, "hi").starts_with("HTTP/1.1 200"));
        }
        drop(http);
        assert_no_connection_left(&server);
    }

    /// A line that starts with a space goes on with the header before it
    /// (obs-fold), and around a value only spaces and tabs are allowed:
    /// what a proxy in front may have taken for part of another header is
    /// no header here (RFC 9112 §5.2; the crate as published trimmed the
    /// line first, and ` Content-Length: 9` counted).
    #[test]
    fn a_folded_header_is_no_header_of_its_own() {
        let (server, addr) = serve_within(timeout_only());
        for line in [
            " Transfer-Encoding: chunked",
            "\tContent-Length: 3",
            "\x0bContent-Length: 3",
            "Transfer-Encoding: \x0cchunked",
            "Transfer-Encoding: chunked\x0b",
            " ",
        ] {
            let mut http = client(addr);
            write!(http, "POST / HTTP/1.1\r\nHost: x\r\nX-Note: a\r\n{}\r\n\r\n", line).unwrap();
            let answer = rest_of(&mut http);
            assert!(
                answer.starts_with("HTTP/1.1 400") && says_close(&answer),
                "{:?}: {}",
                line,
                answer
            );
        }
        assert!(server
            .recv_timeout(Duration::from_millis(100))
            .unwrap()
            .is_none());

        let mut http = client(addr);
        http.write_all(b"GET / HTTP/1.1\r\nX-Empty:\r\nX-Note: \t a b \t\r\n\r\n")
            .unwrap();
        let request = next_request(&server);
        let values: Vec<_> = request.headers().iter().map(|h| h.value.as_str()).collect();
        assert_eq!(values, ["", "a b"]);
        request.respond(Response::from_string("hi")).unwrap();
        up_to(&mut http, "hi");
        drop(http);
        assert_no_connection_left(&server);
    }

    /// A head that comes a byte at a time, each well within the timeout,
    /// is cut off at the deadline all the same: the timeout is for the
    /// head as a whole, not for each of its bytes.
    #[test]
    fn a_head_that_trickles_in_is_cut_at_its_deadline() {
        let (server, addr) = serve_within(timeout_only());
        let mut slow = client(addr);
        let started = Instant::now();
        let writer = {
            let mut slow = slow.try_clone().unwrap();
            thread::spawn(move || {
                for byte in b"GET / HTTP/1.1\r\nHost: x\r\nX-Slow: y\r\n".iter().cycle() {
                    if slow.write_all(&[*byte]).is_err() || started.elapsed() > TIMEOUT * 12 {
                        break;
                    }
                    thread::sleep(TIMEOUT / 8);
                }
            })
        };
        // The 408 may be lost to the reset of a connection closed with
        // bytes unread; what is certain is when the connection ends.
        let answer = rest_of(&mut slow);
        let took = started.elapsed();
        assert!(
            took >= TIMEOUT - Duration::from_millis(50) && took < TIMEOUT * 8,
            "took {:?}: {}",
            took,
            answer
        );
        writer.join().unwrap();
        assert!(server
            .recv_timeout(Duration::from_millis(100))
            .unwrap()
            .is_none());
        assert_no_connection_left(&server);
    }

    /// A body that stops coming fails its reader as timed out, after which
    /// the reader gives nothing more; the answer still goes out, and the
    /// connection ends with it.
    #[test]
    fn a_body_that_stalls_fails_its_reader_and_ends_the_connection() {
        let (server, addr) = serve_within(timeout_only());
        let mut http = client(addr);
        http.write_all(b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 2000\r\n\r\nabc")
            .unwrap();
        let mut request = next_request(&server);
        let started = Instant::now();
        let mut body = Vec::new();
        let err = request.as_reader().read_to_end(&mut body).unwrap_err();
        assert!(timed_out(&err), "{:?}", err);
        assert_in_time(started.elapsed());
        assert_eq!(body, b"abc");
        assert_eq!(request.as_reader().read(&mut [0; 8]).unwrap(), 0);
        request.respond(Response::empty(408)).unwrap();
        let answer = rest_of(&mut http);
        assert!(answer.starts_with("HTTP/1.1 408"), "{}", answer);
        assert!(says_close(&answer), "{}", answer);
        assert_no_connection_left(&server);
    }

    /// R34: a chunked body that stops fails its reader as timed out
    /// wherever it stops — in a CRLF after a chunk's size or data, or at
    /// its end, too, where `chunked_transfer` took the timeout for a
    /// format error — and the answer says that the connection ends.
    #[test]
    fn a_chunked_body_that_stops_anywhere_times_out() {
        let (server, addr) = serve_within(timeout_only());
        let head = "POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n";
        let stops = [
            "5",
            "5;ext",
            "5\r",
            "5\r\nhel",
            "5\r\nhello",
            "5\r\nhello\r",
            "5\r\nhello\r\n0\r\n",
            "5\r\nhello\r\n0\r\n\r",
        ];
        for stop in stops.iter() {
            let mut http = client(addr);
            http.write_all(format!("{}{}", head, stop).as_bytes())
                .unwrap();
            let mut request = next_request(&server);
            let started = Instant::now();
            let err = request
                .as_reader()
                .read_to_end(&mut Vec::new())
                .unwrap_err();
            assert!(timed_out(&err), "{:?}: {:?}", stop, err);
            assert_in_time(started.elapsed());
            request.respond(Response::empty(408)).unwrap();
            let answer = rest_of(&mut http);
            assert!(
                answer.starts_with("HTTP/1.1 408") && says_close(&answer),
                "{:?}: {}",
                stop,
                answer
            );
        }
        assert_no_connection_left(&server);
    }

    /// R34: a chunked body in the wrong format is a format error still,
    /// and the connection ends with the answer, which says so: where the
    /// next request starts is not known. It used to be read from where the
    /// decoder stopped — here, a request nobody sent.
    #[test]
    fn a_chunked_body_in_the_wrong_format_ends_the_connection() {
        let (server, addr) = serve_within(timeout_only());
        let mut http = client(addr);
        http.write_all(
            b"POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n\
              5\r\nhelloXYGET /2 HTTP/1.1\r\nHost: x\r\n\r\n",
        )
        .unwrap();
        let mut request = next_request(&server);
        let err = request
            .as_reader()
            .read_to_end(&mut Vec::new())
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput, "{:?}", err);
        request.respond(Response::empty(400)).unwrap();
        let started = Instant::now();
        let answer = rest_of(&mut http);
        assert!(
            answer.starts_with("HTTP/1.1 400") && says_close(&answer),
            "{}",
            answer
        );
        assert!(started.elapsed() < TIMEOUT, "took {:?}", started.elapsed());
        assert!(
            server
                .recv_timeout(Duration::from_millis(100))
                .unwrap()
                .is_none(),
            "a request was read from the body"
        );
        assert_no_connection_left(&server);
    }

    /// R34: the rest of a chunked body the request left unread is thrown
    /// away, and the next request is read from where it starts — it used
    /// to be read from the middle of the body. With a limit on connections
    /// and without.
    #[test]
    fn a_chunked_body_left_unread_keeps_the_connection_in_step() {
        let one_at_a_time = Limits {
            max_connections: Some(8),
            ..timeout_only()
        };
        for limits in [timeout_only(), one_at_a_time].iter() {
            let (server, addr) = serve_within(limits.clone());
            let mut http = client(addr);
            http.write_all(
                b"POST /1 HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n\
                  5\r\nhello\r\n3;x=y\r\nabc\r\n0\r\n\r\n\
                  GET /2 HTTP/1.1\r\nHost: x\r\n\r\n",
            )
            .unwrap();
            let first = next_request(&server);
            assert_eq!(first.url(), "/1");
            first.respond(Response::from_string("one")).unwrap();
            let second = next_request(&server);
            assert_eq!(second.url(), "/2");
            second.respond(Response::from_string("two")).unwrap();
            let mut answers = Vec::new();
            let mut chunk = [0; 4096];
            while !String::from_utf8_lossy(&answers).ends_with("two") {
                let n = http.read(&mut chunk).unwrap();
                assert!(n > 0, "the connection closed before both answers came");
                answers.extend_from_slice(&chunk[..n]);
            }
            let answers = String::from_utf8_lossy(&answers);
            assert_eq!(answers.matches("HTTP/1.1 200").count(), 2, "{}", answers);
        }
    }

    /// Review of R34: a body left unread that goes wrong while it is
    /// thrown away — after the answer, when the connection's thread waits
    /// for the next head's turn already — ends the connection, and what
    /// came after it is no request, whatever it looks like: it used to be
    /// answered 400 (nonsense) or taken (a head). With a limit on
    /// connections and without.
    #[test]
    fn what_follows_a_body_that_went_wrong_while_thrown_away_is_no_request() {
        let one_at_a_time = Limits {
            max_connections: Some(8),
            ..timeout_only()
        };
        for limits in [timeout_only(), one_at_a_time].iter() {
            for rest in ["zz\r\nNONSENSE\r\n\r\n", "XYGET /2 HTTP/1.1\r\nHost: x\r\n\r\n"] {
                let (server, addr) = serve_within(limits.clone());
                let mut http = client(addr);
                http.write_all(
                    b"POST /1 HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n",
                )
                .unwrap();
                let first = next_request(&server);
                assert_eq!(first.url(), "/1");
                first.respond(Response::from_string("one")).unwrap();
                let mut answer = [0; 256];
                let n = http.read(&mut answer).unwrap();
                assert!(String::from_utf8_lossy(&answer[..n]).starts_with("HTTP/1.1 200"));
                http.write_all(rest.as_bytes()).unwrap();
                let rest_of_it = rest_of(&mut http);
                assert_eq!(rest_of_it, "", "{:?}: {}", rest, rest_of_it);
                assert!(
                    server
                        .recv_timeout(Duration::from_millis(100))
                        .unwrap()
                        .is_none(),
                    "{:?}: a request was read from the body",
                    rest
                );
                assert_no_connection_left(&server);
            }
        }
    }

    /// R34: an answer after which the connection ends says so
    /// (`Connection: close`, RFC 9112 §9.6): the 408 of a head that
    /// stalls, the 400 of a request line or a header that makes no sense,
    /// the 417 of an expectation nobody meets, the answer to a request
    /// that said it was the last — `Connection: close`, HTTP/1.0. An answer
    /// on a connection that goes on does not, with a limit on connections
    /// (one request at a time) and without (pipelining).
    #[test]
    fn an_answer_after_which_the_connection_ends_says_so() {
        let one_at_a_time = Limits {
            max_connections: Some(8),
            ..timeout_only()
        };
        let (server, addr) = serve_within(one_at_a_time.clone());
        let refused = [
            ("GET / HTTP/1.1\r\nHost: x\r\n", "HTTP/1.1 408"),
            ("NONSENSE\r\n\r\n", "HTTP/1.1 400"),
            ("GET / HTTP/1.1\r\nno header\r\n\r\n", "HTTP/1.1 400"),
            ("GET / HTTP/1.1\r\nHost: x\r\nExpect: much\r\n\r\n", "HTTP/1.1 417"),
        ];
        for (sent, status) in refused.iter() {
            let mut http = client(addr);
            http.write_all(sent.as_bytes()).unwrap();
            let answer = rest_of(&mut http);
            assert!(
                answer.starts_with(status) && says_close(&answer),
                "{:?}: {}",
                sent,
                answer
            );
        }
        let last = [
            "GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
            "GET / HTTP/1.0\r\n\r\n",
        ];
        for sent in last.iter() {
            let mut http = client(addr);
            http.write_all(sent.as_bytes()).unwrap();
            next_request(&server)
                .respond(Response::from_string("hi"))
                .unwrap();
            let answer = rest_of(&mut http);
            assert!(
                says_close(&answer) && answer.ends_with("hi"),
                "{:?}: {}",
                sent,
                answer
            );
        }
        drop(server);

        for limits in [timeout_only(), one_at_a_time].iter() {
            let (server, addr) = serve_within(limits.clone());
            let mut http = client(addr);
            http.write_all(
                b"GET /1 HTTP/1.1\r\nHost: x\r\n\r\n\
                  GET /2 HTTP/1.1\r\nHost: x\r\nConnection: keep-alive\r\n\r\n",
            )
            .unwrap();
            for (path, text) in [("/1", "one"), ("/2", "two")].iter() {
                let request = next_request(&server);
                assert_eq!(request.url(), *path);
                request.respond(Response::from_string(*text)).unwrap();
            }
            let mut answers = Vec::new();
            let mut chunk = [0; 4096];
            while !String::from_utf8_lossy(&answers).ends_with("two") {
                let n = http.read(&mut chunk).unwrap();
                assert!(n > 0, "the connection closed before both answers came");
                answers.extend_from_slice(&chunk[..n]);
            }
            let answers = String::from_utf8_lossy(&answers);
            assert!(!answers.contains("Connection"), "{}", answers);
            // The connection goes on.
            http.write_all(b"GET /3 HTTP/1.1\r\nHost: x\r\n\r\n")
                .unwrap();
            let request = next_request(&server);
            assert_eq!(request.url(), "/3");
            request.respond(Response::from_string("three")).unwrap();
            let mut answer = Vec::new();
            while !String::from_utf8_lossy(&answer).ends_with("three") {
                let n = http.read(&mut chunk).unwrap();
                assert!(n > 0, "the connection closed");
                answer.extend_from_slice(&chunk[..n]);
            }
        }
    }

    /// A body that comes a few bytes at a time, each well within the
    /// timeout, is cut off once it has waited more than its pace allows;
    /// one that keeps the pace goes through, however long it takes.
    #[test]
    fn a_body_keeps_its_pace_or_is_cut_off() {
        let (server, addr) = serve_within(Limits {
            timeout: Some(TIMEOUT),
            max_connections: None,
            min_rate: Some(1000),
        });

        let mut slow = client(addr);
        slow.write_all(b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 100000\r\n\r\n")
            .unwrap();
        let mut request = next_request(&server);
        let started = Instant::now();
        let writer = {
            let mut slow = slow.try_clone().unwrap();
            thread::spawn(move || {
                // Ten bytes every TIMEOUT / 5: 100 bytes a second, a
                // tenth of the pace.
                while started.elapsed() < TIMEOUT * 12 {
                    if slow.write_all(b"0123456789").is_err() {
                        break;
                    }
                    thread::sleep(TIMEOUT / 5);
                }
            })
        };
        let mut body = Vec::new();
        let err = request.as_reader().read_to_end(&mut body).unwrap_err();
        assert!(timed_out(&err), "{:?}", err);
        let took = started.elapsed();
        assert!(
            took >= TIMEOUT - Duration::from_millis(50) && took < TIMEOUT * 8,
            "took {:?}",
            took
        );
        request.respond(Response::empty(408)).unwrap();
        drop(slow);
        writer.join().unwrap();

        // 4 KB every TIMEOUT / 5: 40 kB a second, over four timeouts.
        let mut steady = client(addr);
        steady
            .write_all(b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 81920\r\n\r\n")
            .unwrap();
        let mut request = next_request(&server);
        let writer = {
            let mut steady = steady.try_clone().unwrap();
            thread::spawn(move || {
                for _ in 0..20 {
                    steady.write_all(&[b'x'; 4096]).unwrap();
                    thread::sleep(TIMEOUT / 5);
                }
            })
        };
        let mut body = Vec::new();
        request.as_reader().read_to_end(&mut body).unwrap();
        assert_eq!(body.len(), 81920);
        writer.join().unwrap();
        request.respond(Response::from_string("ok")).unwrap();
        let mut answer = [0; 64];
        let n = steady.read(&mut answer).unwrap();
        assert!(String::from_utf8_lossy(&answer[..n]).starts_with("HTTP/1.1 200"));
    }

    /// An answer the client takes nothing of for the timeout fails as
    /// timed out, and the connection ends.
    #[test]
    fn an_answer_nobody_takes_fails_in_time() {
        let (server, addr) = serve_within(timeout_only());
        let mut http = client(addr);
        http.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let request = next_request(&server);
        let started = Instant::now();
        let err = request
            .respond(Response::from_data(vec![b'x'; 64 << 20]))
            .unwrap_err();
        assert!(timed_out(&err), "{:?}", err);
        // A write that moved a little before it waited its timeout out is
        // followed by one more that waits it whole.
        let took = started.elapsed();
        assert!(
            took >= TIMEOUT - Duration::from_millis(50) && took < TIMEOUT * 8,
            "took {:?}",
            took
        );
        assert_no_connection_left(&server);
        drop(http);
    }

    /// An answer taken steadily but too slowly — the client never stalls
    /// long enough for a write to time out — fails once it has waited more
    /// than its pace allows.
    #[test]
    fn an_answer_taken_too_slowly_is_cut_off() {
        let (server, addr) = serve_within(Limits {
            timeout: Some(TIMEOUT),
            max_connections: None,
            min_rate: Some(1 << 20),
        });
        let mut http = client(addr);
        http.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let request = next_request(&server);
        let started = Instant::now();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let mut http = http.try_clone().unwrap();
            let stop = stop.clone();
            thread::spawn(move || {
                // 64 KiB every TIMEOUT / 5: 640 KiB a second, under the
                // pace of 1 MiB.
                let mut chunk = vec![0; 64 << 10];
                while started.elapsed() < TIMEOUT * 20 && !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    match http.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => thread::sleep(TIMEOUT / 5),
                    }
                }
            })
        };
        let err = request
            .respond(Response::from_data(vec![b'x'; 64 << 20]))
            .unwrap_err();
        assert!(timed_out(&err), "{:?}", err);
        assert!(started.elapsed() < TIMEOUT * 12, "took {:?}", started.elapsed());
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        reader.join().unwrap();
        drop(http);
        assert_no_connection_left(&server);
    }

    /// Review of R33: once a write has timed out, the requests the client
    /// sent ahead are not taken any more — they used to be, and answered
    /// into a dead socket, every one of them.
    #[test]
    fn after_a_write_timeout_no_request_is_taken() {
        let (server, addr) = serve_within(Limits {
            timeout: Some(TIMEOUT),
            max_connections: Some(8),
            min_rate: None,
        });
        let mut http = client(addr);
        http.write_all(&b"GET / HTTP/1.1\r\nHost: x\r\n\r\n".repeat(50))
            .unwrap();
        let request = next_request(&server);
        let err = request
            .respond(Response::from_data(vec![b'x'; 64 << 20]))
            .unwrap_err();
        assert!(timed_out(&err), "{:?}", err);
        assert!(
            server
                .recv_timeout(Duration::from_millis(500))
                .unwrap()
                .is_none(),
            "a request was taken after the write timed out"
        );
        assert_no_connection_left(&server);
        drop(http);
    }

    /// Review of R33: a timeout too large to add to the clock (the config
    /// takes any number of seconds) panicked the thread of every
    /// connection; it is no deadline.
    #[test]
    fn a_timeout_too_large_for_the_clock_is_no_deadline() {
        let (server, addr) = serve_within(Limits {
            timeout: Some(Duration::MAX),
            max_connections: Some(8),
            min_rate: Some(1024),
        });
        let mut http = client(addr);
        http.write_all(b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 2000\r\n\r\n")
            .unwrap();
        http.write_all(&[b'x'; 2000]).unwrap();
        let mut request = next_request(&server);
        let mut body = Vec::new();
        request.as_reader().read_to_end(&mut body).unwrap();
        assert_eq!(body.len(), 2000);
        request.respond(Response::from_string("ok")).unwrap();
        let mut answer = [0; 64];
        let n = http.read(&mut answer).unwrap();
        assert!(String::from_utf8_lossy(&answer[..n]).starts_with("HTTP/1.1 200"));
    }

    /// At the limit, the next connection is not read until one of the open
    /// ones closes; it is neither refused nor lost.
    #[test]
    fn at_the_limit_the_next_connection_waits_for_one_to_close() {
        let (server, addr) = serve_within(Limits {
            max_connections: Some(2),
            ..Limits::default()
        });
        let first = client(addr);
        let second = client(addr);
        let deadline = Instant::now() + Duration::from_secs(10);
        while server.num_connections() != 2 {
            assert!(Instant::now() < deadline, "the first two were not counted");
            thread::sleep(Duration::from_millis(20));
        }
        let mut third = client(addr);
        third
            .write_all(b"GET /third HTTP/1.1\r\nHost: x\r\n\r\n")
            .unwrap();
        assert!(
            server
                .recv_timeout(Duration::from_millis(300))
                .unwrap()
                .is_none(),
            "the third connection was read over the limit"
        );
        assert_eq!(server.num_connections(), 2);
        drop(first);
        let request = next_request(&server);
        assert_eq!(request.url(), "/third");
        request.respond(Response::from_string("ok")).unwrap();
        let mut answer = [0; 64];
        let n = third.read(&mut answer).unwrap();
        assert!(String::from_utf8_lossy(&answer[..n]).starts_with("HTTP/1.1 200"));
        drop(second);
        drop(third);
        assert_no_connection_left(&server);
    }

    /// With a limit on connections, a connection's requests are read one
    /// at a time, the next after the answer to the one before; without
    /// one, as they come (pipelining, as published).
    #[test]
    fn with_a_limit_a_connections_requests_are_read_one_at_a_time() {
        let two = b"GET /1 HTTP/1.1\r\nHost: x\r\n\r\nGET /2 HTTP/1.1\r\nHost: x\r\n\r\n";

        let (server, addr) = serve_within(Limits {
            max_connections: Some(8),
            ..Limits::default()
        });
        let mut http = client(addr);
        http.write_all(two).unwrap();
        let first = next_request(&server);
        assert_eq!(first.url(), "/1");
        assert!(
            server
                .recv_timeout(Duration::from_millis(300))
                .unwrap()
                .is_none(),
            "the second request was read before the first was answered"
        );
        first.respond(Response::from_string("one")).unwrap();
        let second = next_request(&server);
        assert_eq!(second.url(), "/2");
        second.respond(Response::from_string("two")).unwrap();
        let mut answers = Vec::new();
        let mut chunk = [0; 4096];
        while !String::from_utf8_lossy(&answers).ends_with("two") {
            let n = http.read(&mut chunk).unwrap();
            assert!(n > 0, "the connection closed before both answers came");
            answers.extend_from_slice(&chunk[..n]);
        }
        let answers = String::from_utf8_lossy(&answers);
        assert!(answers.find("one").unwrap() < answers.find("two").unwrap());
        drop(http);
        drop(server);

        let (server, addr) = serve_within(Limits::default());
        let mut http = client(addr);
        http.write_all(two).unwrap();
        let first = next_request(&server);
        assert_eq!(first.url(), "/1");
        let second = next_request(&server);
        assert_eq!(second.url(), "/2");
        drop((first, second));
    }

    /// R35: a `Connection: upgrade` request's body is read within its
    /// headers, like any other — the crate as published gave the socket
    /// whole, so that reading the body read on to the timeout — and the
    /// connection goes on after the answer (R36; it used to end). The
    /// handshake, an upgrade request without a body, reads nothing, and
    /// `upgrade()` still hands the connection over whole.
    #[test]
    fn an_upgrade_requests_body_is_read_within_its_headers() {
        let (server, addr) = serve_within(timeout_only());
        let bodies = [
            ("a known length", "Content-Length: 5\r\n", "hello"),
            ("chunked", "Transfer-Encoding: chunked\r\n", "5\r\nhello\r\n0\r\n\r\n"),
        ];
        for (what, framing, sent) in bodies.iter() {
            let mut http = client(addr);
            http.write_all(
                format!(
                    "POST / HTTP/1.1\r\nHost: x\r\nConnection: Upgrade, HTTP2-Settings\r\n\
                     Upgrade: h2c\r\n{}\r\n{}",
                    framing, sent
                )
                .as_bytes(),
            )
            .unwrap();
            let mut request = next_request(&server);
            let started = Instant::now();
            let mut body = Vec::new();
            request.as_reader().read_to_end(&mut body).unwrap();
            assert_eq!(body, b"hello", "{}", what);
            assert!(started.elapsed() < TIMEOUT, "{}: took {:?}", what, started.elapsed());
            request.respond(Response::from_string("hi")).unwrap();
            let answer = up_to(&mut http, "hi");
            assert!(
                answer.starts_with("HTTP/1.1 200") && !says_close(&answer),
                "{}: {}",
                what,
                answer
            );
            // R36: the connection goes on, in step
            http.write_all(b"GET /next HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            let request = next_request(&server);
            assert_eq!(request.url(), "/next", "{}", what);
            request.respond(Response::from_string("next")).unwrap();
            assert!(up_to(&mut http, "next").starts_with("HTTP/1.1 200"), "{}", what);
        }

        let mut http = client(addr);
        http.write_all(b"GET /echo HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: echo\r\n\r\n")
            .unwrap();
        let mut request = next_request(&server);
        assert_eq!(request.as_reader().read(&mut [0; 8]).unwrap(), 0);
        let mut stream = request.upgrade("echo", Response::empty(101));
        http.write_all(b"ping").unwrap();
        let mut got = [0; 4];
        stream.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"ping");
        stream.write_all(b"pong").unwrap();
        stream.flush().unwrap();
        drop(stream);
        let answer = rest_of(&mut http);
        assert!(
            answer.starts_with("HTTP/1.1 101") && answer.ends_with("pong"),
            "{}",
            answer
        );

        // `upgrade()` on a request with a body hands over a stream that
        // reads the body and no more.
        let mut http = client(addr);
        http.write_all(b"POST /up HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: echo\r\nContent-Length: 5\r\n\r\nhello")
            .unwrap();
        let request = next_request(&server);
        let mut stream = request.upgrade("echo", Response::empty(101));
        let mut body = Vec::new();
        stream.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"hello");
        drop(stream);
        assert!(rest_of(&mut http).starts_with("HTTP/1.1 101"));
        assert_no_connection_left(&server);
    }

    /// R36: an upgrade the server does not take up — the request answered
    /// as usual, by `respond`, `into_writer`, or the 500 of a request
    /// dropped unanswered — leaves the connection open: the next request is
    /// read once the answer is out, not before (the connection might have
    /// gone with it), with a limit on connections and without one. The
    /// crate as published ended the connection with every such request
    /// (curl, which proposes h2c on every request with `--http2`, opened a
    /// connection for each). One taken up (`upgrade()`) takes the
    /// connection with it: what the client sends then is no request.
    #[test]
    fn an_upgrade_not_taken_up_leaves_the_connection_open() {
        let handshake = "GET /up HTTP/1.1\r\nHost: x\r\nConnection: Upgrade, HTTP2-Settings\r\n\
                         Upgrade: h2c\r\nHTTP2-Settings: AAMAAABkAAQCAAAAAAIAAAAA\r\n\r\n";
        let next = "GET /next HTTP/1.1\r\nHost: x\r\n\r\n";
        let limited = Limits {
            max_connections: Some(8),
            ..Limits::default()
        };
        for limits in [Limits::default(), limited] {
            let what = format!("{:?}", limits.max_connections);
            let (server, addr) = serve_within(limits);

            // Pipelined: the next request waits for the answer to the
            // upgrade request, then comes.
            let mut http = client(addr);
            http.write_all(format!("{}{}", handshake, next).as_bytes())
                .unwrap();
            let first = next_request(&server);
            assert_eq!(first.url(), "/up", "{}", what);
            assert!(
                server
                    .recv_timeout(Duration::from_millis(300))
                    .unwrap()
                    .is_none(),
                "{}: the next request was read before the upgrade request was answered",
                what
            );
            first.respond(Response::from_string("one")).unwrap();
            let second = next_request(&server);
            assert_eq!(second.url(), "/next", "{}", what);
            second.respond(Response::from_string("two")).unwrap();
            let answers = up_to(&mut http, "two");
            let (one, two) = answers.split_once("one").unwrap();
            assert!(
                one.starts_with("HTTP/1.1 200") && !says_close(one),
                "{}: {}",
                what,
                answers
            );
            assert!(two.starts_with("HTTP/1.1 200"), "{}: {}", what, answers);
            // And one more, later, on the same connection.
            http.write_all(next.as_bytes()).unwrap();
            next_request(&server)
                .respond(Response::from_string("three"))
                .unwrap();
            assert!(up_to(&mut http, "three").starts_with("HTTP/1.1 200"), "{}", what);
            drop(http);

            // Dropped unanswered, or answered through `into_writer`: the
            // connection goes on all the same.
            let mut http = client(addr);
            http.write_all(handshake.as_bytes()).unwrap();
            drop(next_request(&server));
            let answer = up_to(&mut http, "\r\n\r\n");
            assert!(
                answer.starts_with("HTTP/1.1 500") && !says_close(&answer),
                "{}: {}",
                what,
                answer
            );
            // (review of R36: the writer said "kept" as soon as it was
            // made, and the next request was read before the answer was
            // written)
            http.write_all(format!("{}{}", handshake, next).as_bytes())
                .unwrap();
            let mut writer = next_request(&server).into_writer();
            assert!(
                server
                    .recv_timeout(Duration::from_millis(300))
                    .unwrap()
                    .is_none(),
                "{}: the next request was read before the writer went",
                what
            );
            writer
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nraw")
                .unwrap();
            writer.flush().unwrap();
            drop(writer);
            assert!(up_to(&mut http, "raw").starts_with("HTTP/1.1 200"), "{}", what);
            let request = next_request(&server);
            assert_eq!(request.url(), "/next", "{}", what);
            request.respond(Response::from_string("four")).unwrap();
            assert!(up_to(&mut http, "four").starts_with("HTTP/1.1 200"), "{}", what);
            drop(http);

            // An upgrade asked for in a second `Connection` header is one
            // (review of R36: the first header alone was looked at).
            let mut http = client(addr);
            http.write_all(
                format!(
                    "GET /up HTTP/1.1\r\nHost: x\r\nConnection: keep-alive\r\n\
                     Connection: Upgrade\r\nUpgrade: h2c\r\n\r\n{}",
                    next
                )
                .as_bytes(),
            )
            .unwrap();
            let first = next_request(&server);
            assert!(
                server
                    .recv_timeout(Duration::from_millis(300))
                    .unwrap()
                    .is_none(),
                "{}: the next request was read before the upgrade request was answered",
                what
            );
            first.respond(Response::from_string("five")).unwrap();
            let request = next_request(&server);
            assert_eq!(request.url(), "/next", "{}", what);
            request.respond(Response::from_string("six")).unwrap();
            assert!(up_to(&mut http, "six").contains("five"), "{}", what);
            drop(http);

            // Taken up: what comes after the handshake is the upgraded
            // protocol's, not a request.
            let mut http = client(addr);
            http.write_all(format!("{}{}", handshake, next).as_bytes())
                .unwrap();
            let mut stream = next_request(&server).upgrade("h2c", Response::empty(101));
            assert!(
                server
                    .recv_timeout(Duration::from_millis(300))
                    .unwrap()
                    .is_none(),
                "{}: what the client sent after the upgrade was taken for a request",
                what
            );
            let mut got = vec![0; next.len()];
            stream.read_exact(&mut got).unwrap();
            assert_eq!(got, next.as_bytes(), "{}", what);
            drop(stream);
            assert!(rest_of(&mut http).starts_with("HTTP/1.1 101"), "{}", what);
            assert_no_connection_left(&server);
        }
    }

    /// Review of R36 (older than it): an empty line before the request
    /// line — a client may send one after a body — was a `400`, and the
    /// end of the connection. It is ignored (RFC 9112 §2.2), any number of
    /// them. (A bare LF before the request line was whitespace of it
    /// already — the line is trimmed — and still is.)
    #[test]
    fn empty_lines_before_the_request_line_are_ignored() {
        let (server, addr) = serve_within(timeout_only());
        let mut http = client(addr);
        http.write_all(b"\r\n\r\nGET /1 HTTP/1.1\r\nHost: x\r\n\r\n")
            .unwrap();
        let request = next_request(&server);
        assert_eq!(request.url(), "/1");
        request.respond(Response::from_string("one")).unwrap();
        let answer = up_to(&mut http, "one");
        assert!(
            answer.starts_with("HTTP/1.1 200") && !says_close(&answer),
            "{}",
            answer
        );
        http.write_all(b"POST /2 HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\nhi\r\n")
            .unwrap();
        let mut request = next_request(&server);
        assert_eq!(request.url(), "/2");
        let mut body = String::new();
        request.as_reader().read_to_string(&mut body).unwrap();
        assert_eq!(body, "hi");
        request.respond(Response::from_string("two")).unwrap();
        assert!(up_to(&mut http, "two").starts_with("HTTP/1.1 200"));
        http.write_all(b"GET /3 HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let request = next_request(&server);
        assert_eq!(request.url(), "/3");
        request.respond(Response::from_string("three")).unwrap();
        assert!(up_to(&mut http, "three").starts_with("HTTP/1.1 200"));
        drop(http);

        let mut http = client(addr);
        http.write_all(b"\nGET /1 HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let request = next_request(&server);
        assert_eq!(request.url(), "/1");
        request.respond(Response::from_string("one")).unwrap();
        assert!(up_to(&mut http, "one").starts_with("HTTP/1.1 200"));
        drop(http);
        assert_no_connection_left(&server);
    }

    /// R36: an HTTP/0.9 request — `GET /path` and nothing else, no headers
    /// to come — is answered 505 at once, and the connection ends with it:
    /// the crate as published took the request line for nonsense (400),
    /// and served one that named the version (`GET / HTTP/0.9`) in a
    /// version the client knows nothing of, on a connection that stayed
    /// open. A minor version above the one spoken is taken for it (RFC
    /// 9112 §2.3): `HTTP/1.2` is served as HTTP/1.1, where it used to be
    /// 400; a major version not spoken is 505 whatever the minor; and what
    /// is no version at all is 400.
    #[test]
    fn an_http_0_9_request_is_answered_505_at_once() {
        let (server, addr) = serve_within(timeout_only());
        for sent in [
            "GET /\r\n",
            "GET / HTTP/0.9\r\nHost: x\r\n\r\n",
            "GET / HTTP/0.0\r\n",
        ] {
            let mut http = client(addr);
            let started = Instant::now();
            http.write_all(sent.as_bytes()).unwrap();
            let answer = rest_of(&mut http);
            assert!(
                started.elapsed() < TIMEOUT / 2,
                "{:?}: took {:?}",
                sent,
                started.elapsed()
            );
            assert_eq!(answer.matches("HTTP/1.").count(), 1, "{:?}: {}", sent, answer);
            assert!(
                answer.starts_with("HTTP/1.1 505") && says_close(&answer),
                "{:?}: {}",
                sent,
                answer
            );
            assert!(
                server
                    .recv_timeout(Duration::from_millis(100))
                    .unwrap()
                    .is_none(),
                "{:?}: a request came",
                sent
            );
        }

        let mut http = client(addr);
        http.write_all(b"GET /minor HTTP/1.2\r\nHost: x\r\n\r\n").unwrap();
        let request = next_request(&server);
        assert_eq!(*request.http_version(), HTTPVersion(1, 1));
        request.respond(Response::from_string("hi")).unwrap();
        let answer = up_to(&mut http, "hi");
        assert!(
            answer.starts_with("HTTP/1.1 200") && !says_close(&answer),
            "{}",
            answer
        );
        drop(http);

        for (sent, status) in [
            ("GET / HTTP/2.5\r\nHost: x\r\n\r\n", "505"),
            ("GET / HTTP/1.x\r\nHost: x\r\n\r\n", "400"),
            ("GET / HTTP/10.0\r\n\r\n", "400"),
            ("GET / http/1.1\r\n\r\n", "400"),
            ("POST /\r\n", "400"),
        ] {
            let mut http = client(addr);
            http.write_all(sent.as_bytes()).unwrap();
            let answer = rest_of(&mut http);
            assert!(
                answer.starts_with(&format!("HTTP/1.1 {}", status)) && says_close(&answer),
                "{:?}: {}",
                sent,
                answer
            );
        }
        assert_no_connection_left(&server);
    }

    /// R35: an HTTP/1.0 client that asked to keep the connection is told
    /// that it is kept (`Connection: keep-alive`, RFC 9112 §9.3) — without
    /// it, such a client takes every answer for the last; one that did not
    /// ask is told that the connection ends.
    #[test]
    fn an_http_1_0_connection_that_goes_on_says_so() {
        let (server, addr) = serve_within(timeout_only());
        let mut http = client(addr);
        http.write_all(b"GET /1 HTTP/1.0\r\nHost: x\r\nConnection: keep-alive\r\n\r\n")
            .unwrap();
        next_request(&server)
            .respond(Response::from_string("one"))
            .unwrap();
        let answer = up_to(&mut http, "one");
        assert!(
            answer.starts_with("HTTP/1.0 200") && says_keep_alive(&answer) && !says_close(&answer),
            "{}",
            answer
        );
        // A HEAD says so too, with the length and without the body.
        http.write_all(b"HEAD /h HTTP/1.0\r\nHost: x\r\nConnection: keep-alive\r\n\r\n")
            .unwrap();
        next_request(&server)
            .respond(Response::from_string("head"))
            .unwrap();
        let answer = up_to(&mut http, "\r\n\r\n");
        assert!(
            answer.starts_with("HTTP/1.0 200")
                && says_keep_alive(&answer)
                && head_says(&answer, "Content-Length: 4"),
            "{}",
            answer
        );
        http.write_all(b"GET /2 HTTP/1.0\r\nHost: x\r\n\r\n").unwrap();
        let request = next_request(&server);
        assert_eq!(request.url(), "/2");
        request.respond(Response::from_string("two")).unwrap();
        let answer = rest_of(&mut http);
        assert!(
            answer.starts_with("HTTP/1.0 200")
                && says_close(&answer)
                && !says_keep_alive(&answer)
                && answer.ends_with("two"),
            "{}",
            answer
        );
        assert_no_connection_left(&server);

        // An HTTP/1.1 answer says neither on a connection that goes on.
        let mut http = client(addr);
        http.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        next_request(&server)
            .respond(Response::from_string("hi"))
            .unwrap();
        let answer = up_to(&mut http, "hi");
        assert!(!answer.to_ascii_lowercase().contains("connection:"), "{}", answer);
    }

    /// R35: a request in an HTTP version the server does not speak is
    /// answered 505 once — the request, dropped unanswered, used to answer
    /// 500 first — and the connection ends with it, which the answer says.
    #[test]
    fn an_http_version_not_spoken_is_answered_505_once() {
        let (server, addr) = serve_within(timeout_only());
        for sent in ["GET / HTTP/2.0\r\nHost: x\r\n\r\n", "PRI * HTTP/2.0\r\n\r\n"] {
            let mut http = client(addr);
            http.write_all(sent.as_bytes()).unwrap();
            let answer = rest_of(&mut http);
            assert_eq!(answer.matches("HTTP/1.").count(), 1, "{:?}: {}", sent, answer);
            assert!(
                answer.starts_with("HTTP/1.1 505") && says_close(&answer),
                "{:?}: {}",
                sent,
                answer
            );
            assert!(
                server
                    .recv_timeout(Duration::from_millis(100))
                    .unwrap()
                    .is_none(),
                "{:?}: a request came",
                sent
            );
        }
        // Review of R35: a head that makes no sense in such a version is
        // answered in one the server speaks (it used to be `HTTP/2.0 400`).
        let mut http = client(addr);
        http.write_all(b"GET / HTTP/2.0\r\nno header\r\n\r\n").unwrap();
        let answer = rest_of(&mut http);
        assert!(
            answer.starts_with("HTTP/1.1 400") && says_close(&answer),
            "{}",
            answer
        );
        assert_no_connection_left(&server);
    }

    /// R35: a client waiting to be told to send its body (`Expect:
    /// 100-continue`) that gets a final answer instead — without a 100 —
    /// is told that the connection ends, and it does at once: the body it
    /// was never told to send used to be waited for, a timeout long, when
    /// the request went. One told to send it (the request reads the body)
    /// sends it, and the connection goes on.
    #[test]
    fn a_final_answer_to_a_client_waiting_to_send_ends_the_connection() {
        let (server, addr) = serve_within(timeout_only());
        for framing in ["Transfer-Encoding: chunked", "Content-Length: 5000"] {
            let mut http = client(addr);
            http.write_all(
                format!("POST / HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\n{}\r\n\r\n", framing)
                    .as_bytes(),
            )
            .unwrap();
            let request = next_request(&server);
            request.respond(Response::empty(415)).unwrap();
            let started = Instant::now();
            let answer = rest_of(&mut http);
            assert!(
                started.elapsed() < TIMEOUT / 2,
                "{}: took {:?}",
                framing,
                started.elapsed()
            );
            assert!(
                answer.starts_with("HTTP/1.1 415")
                    && says_close(&answer)
                    && !answer.contains("100 Continue"),
                "{}: {}",
                framing,
                answer
            );
            assert_no_connection_left(&server);
        }

        let mut http = client(addr);
        http.write_all(b"POST / HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: 5\r\n\r\n")
            .unwrap();
        let mut request = next_request(&server);
        request.as_reader();
        let interim = up_to(&mut http, "\r\n\r\n");
        // Review of R35: a 1xx has no body, and says no length of it.
        assert!(
            interim.starts_with("HTTP/1.1 100") && !interim.to_ascii_lowercase().contains("content-length"),
            "{}",
            interim
        );
        http.write_all(b"hello").unwrap();
        let mut body = Vec::new();
        request.as_reader().read_to_end(&mut body).unwrap();
        assert_eq!(body, b"hello");
        request.respond(Response::from_string("ok")).unwrap();
        let answer = up_to(&mut http, "ok");
        assert!(!answer.to_ascii_lowercase().contains("connection:"), "{}", answer);
        http.write_all(b"GET /next HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        assert_eq!(next_request(&server).url(), "/next");
        drop(http);

        // A request dropped unanswered (500) is one of those final answers.
        let mut http = client(addr);
        http.write_all(b"POST / HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: 5000\r\n\r\n")
            .unwrap();
        drop(next_request(&server));
        let started = Instant::now();
        let answer = rest_of(&mut http);
        assert!(started.elapsed() < TIMEOUT / 2, "took {:?}", started.elapsed());
        assert!(
            answer.starts_with("HTTP/1.1 500") && says_close(&answer),
            "{}",
            answer
        );

        // A request sent ahead of it (pipelining) is neither taken nor
        // answered: the client was told that the connection ends.
        let mut http = client(addr);
        http.write_all(
            b"POST / HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nTransfer-Encoding: chunked\r\n\r\n\
              GET /behind HTTP/1.1\r\nHost: x\r\n\r\n",
        )
        .unwrap();
        next_request(&server)
            .respond(Response::empty(415))
            .unwrap();
        let answer = rest_of(&mut http);
        assert_eq!(answer.matches("HTTP/1.").count(), 1, "{}", answer);
        assert!(says_close(&answer), "{}", answer);
        assert!(
            server
                .recv_timeout(Duration::from_millis(100))
                .unwrap()
                .is_none(),
            "the request behind was taken"
        );

        // Review of R35: an HTTP/1.0 client's expectation is ignored — it
        // sends the body whatever comes, and knows no 100.
        let mut http = client(addr);
        http.write_all(b"POST / HTTP/1.0\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: 5\r\n\r\nhello")
            .unwrap();
        let mut request = next_request(&server);
        let mut body = Vec::new();
        request.as_reader().read_to_end(&mut body).unwrap();
        assert_eq!(body, b"hello");
        request.respond(Response::from_string("ok")).unwrap();
        let answer = rest_of(&mut http);
        assert_eq!(answer.matches("HTTP/1.").count(), 1, "{}", answer);
        assert!(answer.starts_with("HTTP/1.0 200") && answer.ends_with("ok"), "{}", answer);
        assert_no_connection_left(&server);
    }

    /// Review of R34: an answer written after a later request's body — one
    /// taken ahead, without a limit on connections — ended the reading of
    /// the connection said `Connection: close`, though the later request
    /// is answered after it: a client takes a request answered after a
    /// close for one never sent, and sends it again. The answer to the last
    /// request taken says so, and no other.
    #[test]
    fn an_answer_ahead_of_a_broken_body_does_not_say_close() {
        let (server, addr) = serve_within(timeout_only());
        let mut http = client(addr);
        http.write_all(
            b"GET /1 HTTP/1.1\r\nHost: x\r\n\r\n\
              POST /2 HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
        )
        .unwrap();
        let first = next_request(&server);
        assert_eq!(first.url(), "/1");
        let mut second = next_request(&server);
        assert_eq!(second.url(), "/2");
        let err = second
            .as_reader()
            .read_to_end(&mut Vec::new())
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput, "{:?}", err);
        first.respond(Response::from_string("one")).unwrap();
        second.respond(Response::empty(400)).unwrap();
        let answers = rest_of(&mut http);
        let answers: Vec<&str> = answers.split("HTTP/1.1 ").skip(1).collect();
        assert_eq!(answers.len(), 2, "{:?}", answers);
        assert!(
            answers[0].starts_with("200") && !says_close(answers[0]),
            "{}",
            answers[0]
        );
        assert!(
            answers[1].starts_with("400") && says_close(answers[1]),
            "{}",
            answers[1]
        );
        assert_no_connection_left(&server);
    }

    /// Review of R35: a `Content-Length` that is no number, or two that
    /// differ, is a bad request (RFC 9112 §6.3), and the connection ends
    /// with the answer: the crate as published took it for a request
    /// without a body, and read the body as the next request. Two that
    /// agree are one.
    #[test]
    fn a_content_length_that_is_no_number_is_a_bad_request() {
        let (server, addr) = serve_within(timeout_only());
        let bad = [
            "Content-Length: 1e6",
            "Content-Length: +5",
            "Content-Length: -1",
            "Content-Length: 5, 6",
            "Content-Length: 99999999999999999999999",
            "Content-Length: 5\r\nContent-Length: 6",
        ];
        for headers in bad.iter() {
            let mut http = client(addr);
            http.write_all(format!("POST / HTTP/1.1\r\nHost: x\r\n{}\r\n\r\n", headers).as_bytes())
                .unwrap();
            let answer = rest_of(&mut http);
            assert!(
                answer.starts_with("HTTP/1.1 400") && says_close(&answer),
                "{:?}: {}",
                headers,
                answer
            );
            assert!(
                server
                    .recv_timeout(Duration::from_millis(100))
                    .unwrap()
                    .is_none(),
                "{:?}: a request came",
                headers
            );
        }
        let mut http = client(addr);
        http.write_all(b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\nhello")
            .unwrap();
        let mut request = next_request(&server);
        let mut body = Vec::new();
        request.as_reader().read_to_end(&mut body).unwrap();
        assert_eq!(body, b"hello");
        request.respond(Response::from_string("ok")).unwrap();
        assert!(up_to(&mut http, "ok").starts_with("HTTP/1.1 200"));
        assert_no_connection_left(&server);
    }

    /// Review of R35: a 204 has no body, and says no length of it (RFC
    /// 9112 §6.2); a 200 without one says `Content-Length: 0`, as before.
    #[test]
    fn an_answer_without_a_body_says_no_length_of_it() {
        let (server, addr) = serve_within(timeout_only());
        let mut http = client(addr);
        http.write_all(b"DELETE /1 HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        next_request(&server)
            .respond(Response::empty(204))
            .unwrap();
        let answer = up_to(&mut http, "\r\n\r\n");
        assert!(
            answer.starts_with("HTTP/1.1 204") && !answer.to_ascii_lowercase().contains("content-length"),
            "{}",
            answer
        );
        http.write_all(b"GET /2 HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        next_request(&server)
            .respond(Response::empty(200))
            .unwrap();
        let answer = up_to(&mut http, "\r\n\r\n");
        assert!(
            answer.starts_with("HTTP/1.1 200") && head_says(&answer, "Content-Length: 0"),
            "{}",
            answer
        );
    }
}
