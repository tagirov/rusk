use ascii::{AsciiStr, AsciiString};

use std::io::Error as IoError;
use std::io::Result as IoResult;
use std::io::{BufReader, BufWriter, ErrorKind, Read, Write};

use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::common::{HTTPVersion, Header, Method};
use crate::util::refined_tcp_stream::{timed_out, Pace};
use crate::util::RefinedTcpStream;
use crate::util::{SequentialReader, SequentialReaderBuilder, SequentialWriterBuilder};
use crate::{Request, StatusCode};

/// rusk: the most a request's head may take, the empty lines before it
/// included, and the most headers it may have. It is read before anything
/// is known of who sends it, and kept in memory whole: without a limit one
/// client could fill that (security review of rusk 1.0.0). A header takes
/// many times the memory of its bytes, hence the second number. Browsers
/// send `localhost` the cookies of everything that was ever served there,
/// hence not less.
pub(crate) const MAX_HEAD_BYTES: usize = 64 * 1024;
pub(crate) const MAX_HEADERS: usize = 100;

/// A ClientConnection is an object that will store a socket to a client
/// and return Request objects.
pub struct ClientConnection {
    // address of the client
    remote_addr: IoResult<Option<SocketAddr>>,

    // sequence of Readers to the stream, so that the data is not read in
    //  the wrong order
    source: SequentialReaderBuilder<BufReader<RefinedTcpStream>>,

    // sequence of Writers to the stream, to avoid writing response #2 before
    //  response #1
    sink: SequentialWriterBuilder<BufWriter<RefinedTcpStream>>,

    // Reader to read the next header from
    next_header_source: SequentialReader<BufReader<RefinedTcpStream>>,

    // set to true if we know that the previous request is the last one
    no_more_requests: bool,

    // true if the connection goes through SSL
    secure: bool,

    // rusk: how long a request's head may take from its first byte (see
    // `read`); None for ever
    head_timeout: Option<Duration>,

    // rusk: the pace a request's body has to keep (see `PacedBody`)
    body_pace: Option<Pace>,

    // rusk: set once a read or write of the connection waited its time
    // out: no further request is taken from it (see `RefinedTcpStream`)
    done_reading: Arc<AtomicBool>,

    // rusk: the requests taken from the connection so far (see
    // `Request::respond`)
    requests_taken: Arc<AtomicUsize>,

    // rusk: the request taken last asked for an upgrade (`Connection:
    // upgrade`): whether it was handed the connection is heard here, once
    // it has been answered, before the next request is read (see `next`)
    handed_over: Option<Receiver<bool>>,
}

/// Error that can happen when reading a request.
#[derive(Debug)]
enum ReadError {
    WrongRequestLine,
    WrongHeader(HTTPVersion),
    /// the client sent an unrecognized `Expect` header
    ExpectationFailed(HTTPVersion),
    /// rusk: the request is in an HTTP version the server does not speak
    VersionNotSupported,
    /// rusk: the head is larger than `MAX_HEAD_BYTES` or `MAX_HEADERS`, and
    /// the status that says so: 414 in the request line, 431 after it
    TooLarge(StatusCode, HTTPVersion),
    ReadIoError(IoError),
    /// rusk: nothing came for as long as the connection may stay idle
    Idle,
}

impl ClientConnection {
    /// Creates a new `ClientConnection` that takes ownership of the `TcpStream`.
    ///
    /// rusk: `head_timeout` is how long a request's head may take from
    /// its first byte, `min_rate` the pace its body has to keep (see
    /// `Limits`).
    pub fn new(
        write_socket: RefinedTcpStream,
        mut read_socket: RefinedTcpStream,
        head_timeout: Option<Duration>,
        min_rate: Option<u32>,
    ) -> ClientConnection {
        let remote_addr = read_socket.peer_addr();
        let secure = read_socket.secure();
        let done_reading = read_socket.done_reading();

        let mut source = SequentialReaderBuilder::new(BufReader::with_capacity(1024, read_socket));
        let first_header = source.next().unwrap();

        ClientConnection {
            source,
            sink: SequentialWriterBuilder::new(BufWriter::with_capacity(1024, write_socket)),
            remote_addr,
            next_header_source: first_header,
            no_more_requests: false,
            secure,
            head_timeout,
            body_pace: head_timeout.and_then(|timeout| min_rate.map(|rate| Pace::new(timeout, rate))),
            done_reading,
            requests_taken: Arc::new(AtomicUsize::new(0)),
            handed_over: None,
        }
    }

    /// true if the connection is HTTPS
    pub fn secure(&self) -> bool {
        self.secure
    }

    /// rusk: until when the reads of the head may wait, all of them
    /// together (see `read`). The reader is this connection's by now: its
    /// first byte has been read.
    fn set_deadline(&mut self, deadline: Option<Instant>) {
        if let Some(reader) = self.next_header_source.reader_mut() {
            reader.get_mut().set_deadline(deadline);
        }
    }

    /// Reads the next line from self.next_header_source.
    ///
    /// Reads until `CRLF` is reached. The next read will start
    ///  at the first byte of the new line.
    ///
    /// rusk: `first` is the line's first byte when it has been read
    /// already (see `read`), `left` what the head may still take: a line
    /// that does not end within it is `None`.
    fn read_next_line(
        &mut self,
        first: Option<u8>,
        left: &mut usize,
    ) -> IoResult<Option<AsciiString>> {
        let mut buf = Vec::new();
        let mut prev_byte_was_cr = false;

        if let Some(byte) = first {
            prev_byte_was_cr = byte == b'\r';
            buf.push(byte);
            *left -= 1;
        }

        loop {
            if *left == 0 {
                return Ok(None);
            }
            let byte = self.next_header_source.by_ref().bytes().next();

            let byte = match byte {
                Some(b) => b?,
                None => return Err(IoError::new(ErrorKind::ConnectionAborted, "Unexpected EOF")),
            };
            *left -= 1;

            if byte == b'\n' && prev_byte_was_cr {
                buf.pop(); // removing the '\r'
                return AsciiString::from_ascii(buf)
                    .map(Some)
                    .map_err(|_| IoError::new(ErrorKind::InvalidInput, "Header is not in ASCII"));
            }

            prev_byte_was_cr = byte == b'\r';

            buf.push(byte);
        }
    }

    /// Reads a request from the stream.
    /// Blocks until the header has been read.
    ///
    /// rusk: the request's first byte is waited for as long as the
    /// connection may stay idle — the socket's own timeout; nothing by
    /// then is `ReadError::Idle`. From that byte on, the head (request line
    /// and headers) has `head_timeout`: a deadline every read of it keeps,
    /// however slowly the bytes come; past it, the read fails as timed out.
    /// The body, read by whoever answers the request, has the socket's
    /// timeout again on every read, and a pace to keep (`PacedBody`).
    /// Nothing more is read once a read or write of the connection has
    /// waited its time out, or a body of it went wrong (`ChunkedBody`), not
    /// even a request read ahead into the buffer.
    fn read(&mut self) -> Result<Request, ReadError> {
        let cut_off = || {
            ReadError::ReadIoError(IoError::new(
                ErrorKind::ConnectionAborted,
                "the connection was cut off",
            ))
        };
        if self.done_reading.load(Ordering::Acquire) {
            return Err(cut_off());
        }
        let first = match self.next_header_source.by_ref().bytes().next() {
            Some(Ok(byte)) => byte,
            Some(Err(e)) if timed_out(&e) => return Err(ReadError::Idle),
            Some(Err(e)) => return Err(ReadError::ReadIoError(e)),
            None => {
                return Err(ReadError::ReadIoError(IoError::new(
                    ErrorKind::ConnectionAborted,
                    "Unexpected EOF",
                )))
            }
        };
        // rusk: the first byte comes with the head's turn, once the body
        // before it is done with — and that may have ended the connection
        // meanwhile (it stopped, or went wrong, while it was thrown away),
        // after the check above: what was read ahead into the buffer is
        // not a request then, whatever it looks like (R34: a head read
        // ahead was taken, or answered 400, then)
        if self.done_reading.load(Ordering::Acquire) {
            return Err(cut_off());
        }
        // A timeout too large to add to now is no deadline (review of R33:
        // `web_timeout = 18446744073709551615` panicked every connection).
        self.set_deadline(
            self.head_timeout
                .and_then(|timeout| Instant::now().checked_add(timeout)),
        );
        let head = self.read_head(first);
        self.set_deadline(None);
        let (method, path, version, headers) = head?;
        // rusk: and once more for a write that timed out while the head
        // was read (an answer sent ahead, without a limit on connections)
        if self.done_reading.load(Ordering::Acquire) {
            return Err(cut_off());
        }
        // rusk: a version the server does not speak is answered here, like
        // a head that makes no sense, before a request is built of it (see
        // `next`): built, and dropped unanswered, it answered 500 before
        // the 505 came, and took the rest of its body first (HTTP/0.9,
        // which has no headers, is answered before they are waited for:
        // see `read_head`)
        if version > HTTPVersion(1, 1) {
            return Err(ReadError::VersionNotSupported);
        }

        // building the writer for the request
        let writer = self.sink.next().unwrap();

        // follow-up for next potential request
        let mut data_source = self.source.next().unwrap();
        std::mem::swap(&mut self.next_header_source, &mut data_source);
        let data_source = PacedBody {
            source: data_source,
            pace: self.body_pace,
        };

        // building the next reader
        let remote_addr = match self.remote_addr.as_ref() {
            Ok(addr) => *addr,
            Err(e) => return Err(ReadError::ReadIoError(IoError::from(e.kind()))),
        };

        let request = crate::request::new_request(
            self.secure,
            method,
            path,
            version.clone(),
            headers,
            remote_addr,
            data_source,
            writer,
            Some(self.done_reading.clone()),
        )
        .map_err(|e| {
            use crate::request;
            match e {
                request::RequestCreationError::CreationIoError(e) => ReadError::ReadIoError(e),
                request::RequestCreationError::ExpectationFailed => {
                    ReadError::ExpectationFailed(version)
                }
                // answered with 400, then the connection is closed: we can't tell where the next
                // request would start
                request::RequestCreationError::InvalidFraming => ReadError::WrongHeader(version),
            }
        })?;

        // return the request
        Ok(request)
    }

    /// rusk: the request line and the headers, the first byte of the
    /// request line read already (see `read`).
    #[allow(clippy::type_complexity)]
    fn read_head(
        &mut self,
        first: u8,
    ) -> Result<(Method, String, HTTPVersion, Vec<Header>), ReadError> {
        // reading the request line
        // rusk: empty lines before it are ignored (RFC 9112 §2.2: a client
        // may send one after a body; review of R36: it was a `400`, and the
        // end of the connection); they are read under the head's deadline
        let mut left = MAX_HEAD_BYTES;
        let (method, path, version) = {
            let mut next_line = |first| {
                self.read_next_line(first, &mut left)
                    .map_err(ReadError::ReadIoError)?
                    .ok_or(ReadError::TooLarge(StatusCode(414), HTTPVersion(1, 1)))
            };
            let mut line = next_line(Some(first))?;
            while line.is_empty() {
                line = next_line(None)?;
            }

            // rusk: a LF alone before the request line is an empty line too,
            // and ignored (RFC 9112 §2.2 lets a server take it for the end
            // of a line); one inside the line is not
            let line = line.as_str().trim_start_matches('\n');
            if line.contains(&['\r', '\n'][..]) {
                return Err(ReadError::WrongRequestLine);
            }

            parse_request_line(line.trim())?
        };

        // rusk: an HTTP/0.9 request — `GET /path`, nothing else, and no
        // headers to come (RFC 1945 §4.1) — is answered here, before the
        // headers are waited for (a timeout long, for a `408`); the crate
        // as published took the request line for nonsense (`400`) — and
        // served one that named the version, `GET / HTTP/0.9`, answering
        // in a version the client knows nothing of. A minor version above
        // the one spoken, `HTTP/1.2`, is taken for the one spoken (RFC
        // 9112 §2.3; it used to be `400`). A major version not spoken is
        // answered once the head is read (see `read`).
        if version < HTTPVersion(1, 0) {
            return Err(ReadError::VersionNotSupported);
        }
        let version = match version {
            HTTPVersion(1, minor) if minor > 1 => HTTPVersion(1, 1),
            version => version,
        };

        // getting all headers
        let headers = {
            // rusk: what is wrong with them is answered in a version the
            // server speaks (it used to be `HTTP/2.0 400`; review of R35)
            let spoken = version.clone().min(HTTPVersion(1, 1));
            let too_large = || ReadError::TooLarge(StatusCode(431), spoken.clone());
            let mut headers = Vec::new();
            loop {
                let line = self
                    .read_next_line(None, &mut left)
                    .map_err(ReadError::ReadIoError)?
                    .ok_or_else(too_large)?;

                if line.is_empty() {
                    break;
                };
                if headers.len() == MAX_HEADERS {
                    return Err(too_large());
                }
                if has_bare_cr_or_lf(&line) {
                    return Err(ReadError::WrongHeader(spoken));
                }
                // rusk: as it is, not trimmed first: a line that starts with
                // a space goes on with the header before it (obs-fold, which
                // RFC 9112 §5.2 lets a server refuse). Taken for a header of
                // its own, ` Content-Length: 9` ended the request somewhere
                // else than for a proxy in front.
                headers.push(match FromStr::from_str(line.as_str()) {
                    // TODO: remove this conversion
                    Ok(h) => h,
                    _ => return Err(ReadError::WrongHeader(spoken)),
                });
            }

            headers
        };

        Ok((method, path, version, headers))
    }
}

impl Iterator for ClientConnection {
    type Item = Request;

    /// Blocks until the next Request is available.
    /// Returns None when no new Requests will come from the client.
    fn next(&mut self) -> Option<Request> {
        use crate::Response;

        // the client sent a "connection: close" header in this previous request
        //  or is using HTTP 1.0, meaning that no new request will come
        if self.no_more_requests {
            return None;
        }

        // rusk: the request before asked for an upgrade: nothing is read
        // until it has been answered, and nothing more if the connection
        // went with the answer (`Request::upgrade`): what the client sends
        // then is the upgraded protocol's, not a request. One answered as
        // usual — an upgrade the server did not take up — is a request
        // like any other, and the connection goes on; the crate as
        // published ended it (curl, which proposes h2c on every request
        // with `--http2`, opened a connection for each). A `Request` that
        // went without a word (it cannot) is taken for handed over.
        if let Some(decision) = self.handed_over.take() {
            match decision.recv() {
                Ok(false) => (),
                Ok(true) | Err(_) => return None,
            }
        }

        // rusk: the answers after which the connection ends say so
        // (`Response::closing`)
        loop {
            let rq = match self.read() {
                Err(ReadError::WrongRequestLine) => {
                    let writer = self.sink.next().unwrap();
                    let response = Response::new_empty(StatusCode(400)).closing();
                    response
                        .raw_print(writer, HTTPVersion(1, 1), &[], false, None)
                        .ok();
                    return None; // we don't know where the next request would start,
                                 // se we have to close
                }

                Err(ReadError::WrongHeader(ver)) => {
                    let writer = self.sink.next().unwrap();
                    let response = Response::new_empty(StatusCode(400)).closing();
                    response.raw_print(writer, ver, &[], false, None).ok();
                    return None; // we don't know where the next request would start,
                                 // se we have to close
                }

                // rusk: the head is larger than it may be; written out at
                // once: the rest of it is not read
                Err(ReadError::TooLarge(status, ver)) => {
                    let mut writer = self.sink.next().unwrap();
                    let response = Response::new_empty(status).closing();
                    response
                        .raw_print(writer.by_ref(), ver, &[], false, None)
                        .ok();
                    writer.flush().ok();
                    return None;
                }

                Err(ReadError::ReadIoError(ref err)) if timed_out(err) => {
                    // request timeout
                    // rusk: the head took longer than its deadline, or one
                    // of its reads waited the socket's timeout out (see
                    // `read`); written out at once: the connection ends here
                    let mut writer = self.sink.next().unwrap();
                    let response = Response::new_empty(StatusCode(408)).closing();
                    response
                        .raw_print(writer.by_ref(), HTTPVersion(1, 1), &[], false, None)
                        .ok();
                    writer.flush().ok();
                    return None; // closing the connection
                }

                // rusk: nothing came for as long as the connection may stay
                // idle: closed without a word, as browsers expect of a
                // keep-alive connection
                Err(ReadError::Idle) => return None,

                Err(ReadError::ExpectationFailed(ver)) => {
                    let writer = self.sink.next().unwrap();
                    let response = Response::new_empty(StatusCode(417)).closing();
                    response.raw_print(writer, ver, &[], true, None).ok();
                    return None; // TODO: should be recoverable, but needs handling in case of body
                }

                // rusk: 505, once, and the connection ends with it (it
                // used to go on, reading whatever the client speaks as
                // requests); written out at once
                Err(ReadError::VersionNotSupported) => {
                    let mut writer = self.sink.next().unwrap();
                    let response = Response::from_string(
                        "This server only supports HTTP versions 1.0 and 1.1".to_owned(),
                    )
                    .with_status_code(StatusCode(505))
                    .closing();
                    response
                        .raw_print(writer.by_ref(), HTTPVersion(1, 1), &[], false, None)
                        .ok();
                    writer.flush().ok();
                    return None;
                }

                Err(ReadError::ReadIoError(_)) => return None,

                Ok(rq) => rq,
            };

            // rusk: one more request taken from the connection (see
            // `Request::respond`); the HTTP version has been checked by
            // `read`
            let ordinal = self.requests_taken.fetch_add(1, Ordering::AcqRel) + 1;

            // updating the status of the connection
            // rusk: from every `Connection` header, not the first alone
            // (review of R36: `Connection: keep-alive` and a second
            // `Connection: Upgrade` was no upgrade request)
            let connection_header = rq
                .headers()
                .iter()
                .filter(|h| h.field.equiv("Connection"))
                .map(|h| h.value.as_str())
                .collect::<Vec<_>>();

            let lowercase = match connection_header.is_empty() {
                true => None,
                false => Some(connection_header.join(",").to_ascii_lowercase()),
            };

            // rusk: `upgrade` does not end the connection by itself any
            // more (see above)
            match lowercase {
                Some(ref val) if val.contains("close") => self.no_more_requests = true,
                Some(ref val)
                    if !val.contains("keep-alive") && *rq.http_version() == HTTPVersion(1, 0) =>
                {
                    self.no_more_requests = true
                }
                None if *rq.http_version() == HTTPVersion(1, 0) => self.no_more_requests = true,
                _ => (),
            };

            // rusk: a request that asks for an upgrade says, on its way
            // out, whether it took the connection with it
            let hands_over = match lowercase {
                Some(ref val) if val.contains("upgrade") => {
                    let (sender, receiver) = channel();
                    self.handed_over = Some(receiver);
                    Some(sender)
                }
                _ => None,
            };

            // returning the request
            // rusk: its answer says what becomes of the connection
            return Some(rq.on_connection(
                ordinal,
                self.requests_taken.clone(),
                self.no_more_requests,
                hands_over,
            ));
        }
    }
}

/// rusk: a request's body, read at its pace (see `Pace`): every read may
/// wait what the pace has left, no longer — past that, it fails as timed
/// out and the connection's reading ends. The pace counts the time spent
/// in reads, not between them: a body read late (`Expect: 100-continue`,
/// a server busy elsewhere) loses nothing by it. What the request leaves
/// unread and tiny_http throws away (`EqualReader`) keeps the same pace.
/// The deadline goes with the body: it is cleared before the reader passes
/// on to the next request's head.
struct PacedBody {
    source: SequentialReader<BufReader<RefinedTcpStream>>,
    pace: Option<Pace>,
}

impl Read for PacedBody {
    fn read(&mut self, buf: &mut [u8]) -> IoResult<usize> {
        let mut pace = match self.pace {
            None => return self.source.read(buf),
            Some(pace) => pace,
        };
        let started = Instant::now();
        let deadline = started.checked_add(pace.left());
        if let Some(reader) = self.source.reader_mut() {
            reader.get_mut().set_deadline(deadline);
        }
        let result = self.source.read(buf);
        pace.account(started.elapsed(), *result.as_ref().unwrap_or(&0));
        self.pace = Some(pace);
        result
    }
}

impl Drop for PacedBody {
    fn drop(&mut self) {
        if let Some(reader) = self.source.reader_mut() {
            reader.get_mut().set_deadline(None);
        }
    }
}

/// Returns true if a line contains a CR or LF. Lines end at CRLF, so any CR or LF left in a line
/// is a bare one. RFC 9112 section 2.2 does not allow these inside a request line or header
/// line, and keeping them would pass them on to the application (CVE-2026-66753).
fn has_bare_cr_or_lf(line: &AsciiStr) -> bool {
    line.as_bytes().iter().any(|&b| b == b'\r' || b == b'\n')
}

/// Parses a "HTTP/1.1" string.
///
/// rusk: any `HTTP/<digit>.<digit>` (RFC 9112 §2.3), so that a version the
/// server does not speak is answered as such (`505`, see
/// `ClientConnection::read_head`); the crate as published knew five by
/// name and took the rest for nonsense (`400`).
fn parse_http_version(version: &str) -> Result<HTTPVersion, ReadError> {
    let digits = version
        .strip_prefix("HTTP/")
        .map(str::as_bytes)
        .filter(|rest| rest.len() == 3 && rest[1] == b'.');
    match digits {
        Some([major, _, minor]) if major.is_ascii_digit() && minor.is_ascii_digit() => {
            Ok(HTTPVersion(major - b'0', minor - b'0'))
        }
        _ => Err(ReadError::WrongRequestLine),
    }
}

/// Parses the request line of the request.
/// eg. GET / HTTP/1.1
///
/// rusk: `GET /path` with no version is an HTTP/0.9 request (RFC 1945
/// §4.1), `HTTPVersion(0, 9)`; the crate as published took it for
/// nonsense.
fn parse_request_line(line: &str) -> Result<(Method, String, HTTPVersion), ReadError> {
    let mut parts = line.split(' ');

    let method: Option<Method> = parts.next().and_then(|w| w.parse().ok());
    let path = parts.next().map(ToOwned::to_owned);
    let version = match parts.next() {
        Some(w) => parse_http_version(w).ok(),
        None if method == Some(Method::Get) && path.is_some() => Some(HTTPVersion(0, 9)),
        None => None,
    };

    method
        .and_then(|method| Some((method, path?, version?)))
        .ok_or(ReadError::WrongRequestLine)
}

#[cfg(test)]
mod test {
    #[test]
    fn test_parse_request_line() {
        let (method, path, ver) = super::parse_request_line("GET /hello HTTP/1.1").unwrap();

        assert!(method == crate::Method::Get);
        assert!(path == "/hello");
        assert!(ver == crate::common::HTTPVersion(1, 1));

        assert!(super::parse_request_line("qsd qsd qsd").is_err());

        // rusk: HTTP/0.9, and any `HTTP/<digit>.<digit>`
        let (method, path, ver) = super::parse_request_line("GET /hello").unwrap();
        assert!(method == crate::Method::Get);
        assert!(path == "/hello");
        assert!(ver == crate::common::HTTPVersion(0, 9));
        assert!(super::parse_request_line("POST /hello").is_err());
        assert!(super::parse_request_line("GET").is_err());
        for (text, (major, minor)) in [
            ("HTTP/0.9", (0, 9)),
            ("HTTP/1.0", (1, 0)),
            ("HTTP/1.7", (1, 7)),
            ("HTTP/2.0", (2, 0)),
            ("HTTP/9.9", (9, 9)),
        ] {
            let (_, _, ver) = super::parse_request_line(&format!("GET / {}", text)).unwrap();
            assert!(ver == crate::common::HTTPVersion(major, minor), "{}", text);
        }
        for text in ["HTTP/1", "HTTP/1.", "HTTP/1.x", "HTTP/10.0", "HTTP/1.10", "http/1.1", "HTTP/1.1x"] {
            assert!(super::parse_request_line(&format!("GET / {}", text)).is_err(), "{}", text);
        }
    }
}
