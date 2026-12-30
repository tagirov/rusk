use std::io::Error as IoError;
use std::io::{self, Cursor, ErrorKind, Read, Write};

use std::fmt;
use std::net::SocketAddr;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use crate::util::{ChunkedBody, EqualReader, FusedReader};
use crate::{HTTPVersion, Header, Method, Response, StatusCode};

/// Represents an HTTP request made by a client.
///
/// A `Request` object is what is produced by the server, and is your what
/// your code must analyse and answer.
///
/// This object implements the `Send` trait, therefore you can dispatch your requests to
/// worker threads.
///
/// # Pipelining
///
/// If a client sends multiple requests in a row (without waiting for the response), then you will
/// get multiple `Request` objects simultaneously. This is called *requests pipelining*.
/// Tiny-http automatically reorders the responses so that you don't need to worry about the order
/// in which you call `respond` or `into_writer`.
///
/// This mechanic is disabled if:
///
///  - The body of a request is large enough (handling requires pipelining requires storing the
///    body of the request in a buffer ; if the body is too big, tiny-http will avoid doing that)
///  - A request sends a `Expect: 100-continue` header (which means that the client waits to
///    know whether its body will be processed before sending it)
///  - A request sends a `Connection: close` header, which indicates that this is the last
///    request that will be received on this connection
///  - A request sends a `Connection: upgrade` header (used for websockets): the next request
///    is read once this one has been answered without the connection being handed over
///    (rusk: as published, such a request was the last one on the connection)
///
/// # Automatic cleanup
///
/// If a `Request` object is destroyed without `into_writer` or `respond` being called,
/// an empty response with a 500 status code (internal server error) will automatically be
/// sent back to the client.
/// This means that if your code fails during the handling of a request, this "internal server
/// error" response will automatically be sent during the stack unwinding.
///
/// # Testing
///
/// If you want to build fake requests to test your server, use [`TestRequest`](crate::test::TestRequest).
pub struct Request {
    // where to read the body from
    data_reader: Option<Box<dyn Read + Send + 'static>>,

    // if this writer is empty, then the request has been answered
    response_writer: Option<Box<dyn Write + Send + 'static>>,

    remote_addr: Option<SocketAddr>,

    // true if HTTPS, false if HTTP
    secure: bool,

    method: Method,

    path: String,

    http_version: HTTPVersion,

    headers: Vec<Header>,

    body_length: Option<usize>,

    // true if a `100 Continue` response must be sent when `as_reader()` is called
    must_send_continue: bool,

    // If Some, a message must be sent after responding
    notify_when_responded: Option<Sender<()>>,

    // rusk: the connection's flag, set once nothing more is read from it
    // (see `RefinedTcpStream`, `ChunkedBody`); None for a request of no
    // connection (`TestRequest`)
    done_reading: Option<Arc<AtomicBool>>,

    // rusk: no request follows this one on its connection (see
    // `ClientConnection::next`)
    last: bool,

    // rusk: which request of its connection this is, and how many the
    // connection has taken so far (see `respond_impl`); None for a request
    // of no connection
    ordinal: usize,
    requests_taken: Option<Arc<AtomicUsize>>,

    // rusk: whether the request has a body to read — a `Content-Length`
    // above zero, or a `Transfer-Encoding` (see `respond_impl`)
    has_body: bool,

    // rusk: a `Connection: upgrade` request without a body keeps the
    // connection's reader whole for `upgrade()`; `as_reader()` gives it
    // `no_body` (see `new_request`)
    upgrade_handshake: bool,
    no_body: io::Empty,

    // rusk: a request that asked for an upgrade tells its connection, on
    // its way out, whether it was handed the connection (`upgrade()`) or
    // answered as usual, after which the connection goes on (see
    // `ClientConnection::next`); None for any other request
    hands_over: Option<Sender<bool>>,
}

struct NotifyOnDrop<R> {
    sender: Sender<()>,
    inner: R,
}

impl<R: Read> Read for NotifyOnDrop<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}
impl<R: Write> Write for NotifyOnDrop<R> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
impl<R> Drop for NotifyOnDrop<R> {
    fn drop(&mut self) {
        let _ = self.sender.send(());
    }
}

/// rusk: the writer of an upgrade request answered through `into_writer`:
/// says, when it goes (the answer is out), that the connection stays (see
/// `Request::hands_over`; review of R36: said before the answer was
/// written, so that the next request was read meanwhile).
struct KeptOnDrop<W> {
    sender: Sender<bool>,
    inner: W,
}

impl<W: Write> Write for KeptOnDrop<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
impl<W> Drop for KeptOnDrop<W> {
    fn drop(&mut self) {
        self.sender.send(false).ok();
    }
}

/// Error that can happen when building a `Request` object.
#[derive(Debug)]
pub enum RequestCreationError {
    /// The client sent an `Expect` header that was not recognized by tiny-http.
    ExpectationFailed,

    /// The `Transfer-Encoding` and `Content-Length` headers don't determine where the body ends,
    /// for example because the final transfer coding isn't `chunked` or both headers are present.
    InvalidFraming,

    /// Error while reading data from the socket during the creation of the `Request`.
    CreationIoError(IoError),
}

impl From<IoError> for RequestCreationError {
    fn from(err: IoError) -> RequestCreationError {
        RequestCreationError::CreationIoError(err)
    }
}

/// Builds a new request.
///
/// After the request line and headers have been read from the socket, a new `Request` object
/// is built.
///
/// You must pass a `Read` that will allow the `Request` object to read from the incoming data.
/// It is the responsibility of the `Request` to read only the data of the request and not further.
///
/// The `Write` object will be used by the `Request` to write the response.
///
/// rusk: `done_reading` is the flag of the connection the request came
/// by (see `RefinedTcpStream`), `None` for a request of none.
#[allow(clippy::too_many_arguments)]
pub fn new_request<R, W>(
    secure: bool,
    method: Method,
    path: String,
    version: HTTPVersion,
    headers: Vec<Header>,
    remote_addr: Option<SocketAddr>,
    mut source_data: R,
    writer: W,
    done_reading: Option<Arc<AtomicBool>>,
) -> Result<Request, RequestCreationError>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    // Work out where the body ends. A proxy in front of us must agree with us on this, or a
    // client can hide a second request inside the body of the first (CVE-2026-66752), so requests
    // whose framing is ambiguous are rejected, as RFC 9112 section 6 requires.
    let (has_transfer_encoding, content_length) = body_framing(&version, &headers)?;

    // true if the client sent a `Expect: 100-continue` header
    // rusk: an HTTP/1.0 client's expectation is ignored (RFC 9110
    // §10.1.1): it sends its body whatever comes, and a `100 Continue` is
    // nothing it knows (review of R35: it was sent one)
    let expects_continue = if version < HTTPVersion(1, 1) {
        false
    } else {
        match headers
            .iter()
            .find(|h: &&Header| h.field.equiv("Expect"))
            .map(|h| h.value.as_str())
        {
            None => false,
            Some(v) if v.eq_ignore_ascii_case("100-continue") => true,
            _ => return Err(RequestCreationError::ExpectationFailed),
        }
    };

    // true if the client sent a `Connection: upgrade` header
    // rusk: in any of its `Connection` headers (review of R36: only the
    // first was looked at; `ClientConnection::next` reads them the same way)
    let connection_upgrade = headers
        .iter()
        .filter(|h: &&Header| h.field.equiv("Connection"))
        .any(|h| h.value.as_str().to_ascii_lowercase().contains("upgrade"));

    // rusk: whether there is a body to read
    let has_body = has_transfer_encoding || content_length.is_some_and(|len| len > 0);

    // rusk: a `Connection: upgrade` request's body is framed by its headers
    // like any other: an upgrade is a proposal the server may not take up
    // (curl proposes h2c on every request with `--http2`), and the answer
    // to it is a usual one — after which the connection goes on, the next
    // request read once the answer is out (`ClientConnection::next` waits
    // to hear whether the connection was handed over, `hands_over`). The
    // crate as published kept the connection's reader whole for every such
    // request, for `upgrade()`, so that `as_reader()` read on past the
    // body, to the timeout (a `POST` with `Connection: upgrade` was 408
    // with its body whole) — or for ever. The reader is kept whole for a
    // request without a body (the handshake) only, where `as_reader()` has
    // nothing to give anyway; `upgrade()` on a request with a body hands
    // over a stream that reads the body and no more.
    let upgrade_handshake = connection_upgrade && !has_body;

    // we wrap `source_data` around a reading whose nature depends on the transfer-encoding and
    // content-length headers
    let reader = if upgrade_handshake {
        // the handshake of an upgrade: keeping the whole reader
        Box::new(source_data) as Box<dyn Read + Send + 'static>
    } else if let Some(content_length) = content_length {
        if content_length == 0 {
            Box::new(io::empty()) as Box<dyn Read + Send + 'static>
        } else if content_length <= 1024 && !expects_continue {
            // if the content-length is small enough, we just read everything into a buffer

            let mut buffer = vec![0; content_length];
            let mut offset = 0;

            while offset != content_length {
                let read = source_data.read(&mut buffer[offset..])?;
                if read == 0 {
                    // the socket returned EOF, but we were before the expected content-length
                    // aborting
                    let info = "Connection has been closed before we received enough data";
                    let err = IoError::new(ErrorKind::ConnectionAborted, info);
                    return Err(RequestCreationError::CreationIoError(err));
                }

                offset += read;
            }

            Box::new(Cursor::new(buffer)) as Box<dyn Read + Send + 'static>
        } else {
            let (data_reader, _) = EqualReader::new(source_data, content_length); // TODO:
            Box::new(FusedReader::new(data_reader)) as Box<dyn Read + Send + 'static>
        }
    } else if has_transfer_encoding {
        // `body_framing` checked that the final transfer coding is chunked
        // rusk: the decoder, with what it gets wrong put right (see
        // `ChunkedBody`)
        Box::new(ChunkedBody::new(source_data, done_reading.clone()))
            as Box<dyn Read + Send + 'static>
    } else {
        // if we have neither a Content-Length nor a Transfer-Encoding,
        // assuming that we have no data
        // TODO: could also be multipart/byteranges
        Box::new(io::empty()) as Box<dyn Read + Send + 'static>
    };

    Ok(Request {
        data_reader: Some(reader),
        response_writer: Some(Box::new(writer) as Box<dyn Write + Send + 'static>),
        remote_addr,
        secure,
        method,
        path,
        http_version: version,
        headers,
        body_length: content_length,
        must_send_continue: expects_continue,
        notify_when_responded: None,
        done_reading,
        last: false,
        ordinal: 0,
        requests_taken: None,
        has_body,
        upgrade_handshake,
        no_body: io::empty(),
        hands_over: None,
    })
}

/// Reads the `Transfer-Encoding` and `Content-Length` headers of a request.
///
/// Returns whether the body is chunked, and its length if it has a `Content-Length`. Fails if the
/// headers don't determine where the body ends without ambiguity.
fn body_framing(
    version: &HTTPVersion,
    headers: &[Header],
) -> Result<(bool, Option<usize>), RequestCreationError> {
    let has_transfer_encoding = headers.iter().any(|h| h.field.equiv("Transfer-Encoding"));
    // Several `Transfer-Encoding` lines together form one list of codings.
    let chunked_is_last = headers
        .iter()
        .filter(|h| h.field.equiv("Transfer-Encoding"))
        .flat_map(|h| h.value.as_str().split(','))
        .map(str::trim)
        .rfind(|coding| !coding.is_empty())
        .map_or(false, |coding| coding.eq_ignore_ascii_case("chunked"));

    let mut content_lengths = headers
        .iter()
        .filter(|h| h.field.equiv("Content-Length"))
        .map(|h| h.value.as_str());
    let content_length = match content_lengths.next() {
        None => None,
        Some(first) => {
            // `Content-Length` is 1*DIGIT (RFC 9110 section 8.6). Repeating the same value is
            // allowed, but different values, a list or a value that is out of range make the
            // length of the body ambiguous.
            let length = if first.bytes().all(|b| b.is_ascii_digit()) {
                first.parse::<usize>().ok()
            } else {
                None
            };
            if length.is_none() || content_lengths.any(|other| other != first) {
                return Err(RequestCreationError::InvalidFraming);
            }
            length
        }
    };

    if has_transfer_encoding {
        // RFC 9112 section 6.1: the length of the body can only be determined if chunked is the
        // final coding. HTTP/1.0 has no transfer codings, so its framing is treated as faulty.
        // Section 6.3 allows rejecting a request that has both `Transfer-Encoding` and
        // `Content-Length`, which is safer than ignoring one of them.
        if !chunked_is_last || *version < (1, 1) || content_length.is_some() {
            return Err(RequestCreationError::InvalidFraming);
        }
    }

    Ok((has_transfer_encoding, content_length))
}

impl Request {
    /// Returns true if the request was made through HTTPS.
    #[inline]
    pub fn secure(&self) -> bool {
        self.secure
    }

    /// Returns the method requested by the client (eg. `GET`, `POST`, etc.).
    #[inline]
    pub fn method(&self) -> &Method {
        &self.method
    }

    /// Returns the resource requested by the client.
    #[inline]
    pub fn url(&self) -> &str {
        &self.path
    }

    /// Returns a list of all headers sent by the client.
    #[inline]
    pub fn headers(&self) -> &[Header] {
        &self.headers
    }

    /// Returns the HTTP version of the request.
    #[inline]
    pub fn http_version(&self) -> &HTTPVersion {
        &self.http_version
    }

    /// Returns the length of the body in bytes.
    ///
    /// Returns `None` if the length is unknown.
    #[inline]
    pub fn body_length(&self) -> Option<usize> {
        self.body_length
    }

    /// Returns the address of the client that sent this request.
    ///
    /// The address is always `Some` for TCP listeners, but always `None` for UNIX listeners
    /// (as the remote address of a UNIX client is almost always unnamed).
    ///
    /// Note that this is gathered from the socket. If you receive the request from a proxy,
    /// this function will return the address of the proxy and not the address of the actual
    /// user.
    #[inline]
    pub fn remote_addr(&self) -> Option<&SocketAddr> {
        self.remote_addr.as_ref()
    }

    /// Sends a response with a `Connection: upgrade` header, then turns the `Request` into a `Stream`.
    ///
    /// The main purpose of this function is to support websockets.
    /// If you detect that the request wants to use some kind of protocol upgrade, you can
    ///  call this function to obtain full control of the socket stream.
    ///
    /// If you call this on a non-websocket request, tiny-http will wait until this `Stream` object
    ///  is destroyed before continuing to read or write on the socket. Therefore you should always
    ///  destroy it as soon as possible.
    pub fn upgrade<R: Read>(
        mut self,
        protocol: &str,
        response: Response<R>,
    ) -> Box<dyn ReadWrite + Send> {
        use crate::util::CustomStream;

        response
            .raw_print(
                self.response_writer.as_mut().unwrap().by_ref(),
                self.http_version.clone(),
                &self.headers,
                false,
                Some(protocol),
            )
            .ok(); // TODO: unused result

        self.response_writer.as_mut().unwrap().flush().ok(); // TODO: unused result

        // rusk: the connection goes with the stream (see `hands_over`)
        if let Some(sender) = self.hands_over.take() {
            sender.send(true).ok();
        }

        let stream = CustomStream::new(self.extract_reader_impl(), self.extract_writer_impl());
        if let Some(sender) = self.notify_when_responded.take() {
            let stream = NotifyOnDrop {
                sender,
                inner: stream,
            };
            Box::new(stream) as Box<dyn ReadWrite + Send>
        } else {
            Box::new(stream) as Box<dyn ReadWrite + Send>
        }
    }

    /// Allows to read the body of the request.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # extern crate rustc_serialize;
    /// # extern crate tiny_http;
    /// # use rustc_serialize::json::Json;
    /// # use std::io::Read;
    /// # fn get_content_type(_: &tiny_http::Request) -> &'static str { "" }
    /// # fn main() {
    /// # let server = tiny_http::Server::http("0.0.0.0:0").unwrap();
    /// let mut request = server.recv().unwrap();
    ///
    /// if get_content_type(&request) == "application/json" {
    ///     let mut content = String::new();
    ///     request.as_reader().read_to_string(&mut content).unwrap();
    ///     let json: Json = content.parse().unwrap();
    /// }
    /// # }
    /// ```
    ///
    /// If the client sent a `Expect: 100-continue` header with the request, calling this
    ///  function will send back a `100 Continue` response.
    #[inline]
    pub fn as_reader(&mut self) -> &mut dyn Read {
        if self.must_send_continue {
            let msg = Response::new_empty(StatusCode(100));
            msg.raw_print(
                self.response_writer.as_mut().unwrap().by_ref(),
                self.http_version.clone(),
                &self.headers,
                true,
                None,
            )
            .ok();
            self.response_writer.as_mut().unwrap().flush().ok();
            self.must_send_continue = false;
        }

        // rusk: see `new_request`
        if self.upgrade_handshake {
            return &mut self.no_body;
        }

        self.data_reader.as_mut().unwrap()
    }

    /// Turns the `Request` into a writer.
    ///
    /// The writer has a raw access to the stream to the user.
    /// This function is useful for things like CGI.
    ///
    /// Note that the destruction of the `Writer` object may trigger
    /// some events. For exemple if a client has sent multiple requests and the requests
    /// have been processed in parallel, the destruction of a writer will trigger
    /// the writing of the next response.
    /// Therefore you should always destroy the `Writer` as soon as possible.
    #[inline]
    pub fn into_writer(mut self) -> Box<dyn Write + Send + 'static> {
        let writer = self.extract_writer_impl();
        // rusk: an upgrade request says that the connection stays once the
        // answer is out — when this writer goes (see `hands_over`)
        let writer = match self.hands_over.take() {
            Some(sender) => Box::new(KeptOnDrop {
                sender,
                inner: writer,
            }) as Box<dyn Write + Send + 'static>,
            None => writer,
        };
        if let Some(sender) = self.notify_when_responded.take() {
            let writer = NotifyOnDrop {
                sender,
                inner: writer,
            };
            Box::new(writer) as Box<dyn Write + Send + 'static>
        } else {
            writer
        }
    }

    /// Extract the response `Writer` object from the Request, dropping this `Writer` has the same side effects
    /// as the object returned by `into_writer` above.
    ///
    /// This may only be called once on a single request.
    fn extract_writer_impl(&mut self) -> Box<dyn Write + Send + 'static> {
        use std::mem;

        assert!(self.response_writer.is_some());

        let mut writer = None;
        mem::swap(&mut self.response_writer, &mut writer);
        writer.unwrap()
    }

    /// Extract the body `Reader` object from the Request.
    ///
    /// This may only be called once on a single request.
    fn extract_reader_impl(&mut self) -> Box<dyn Read + Send + 'static> {
        use std::mem;

        assert!(self.data_reader.is_some());

        let mut reader = None;
        mem::swap(&mut self.data_reader, &mut reader);
        reader.unwrap()
    }

    /// Sends a response to this request.
    #[inline]
    pub fn respond<R>(mut self, response: Response<R>) -> Result<(), IoError>
    where
        R: Read,
    {
        let res = self.respond_impl(response);
        if let Some(sender) = self.notify_when_responded.take() {
            sender.send(()).unwrap();
        }
        res
    }

    fn respond_impl<R>(&mut self, response: Response<R>) -> Result<(), IoError>
    where
        R: Read,
    {
        let mut writer = self.extract_writer_impl();

        let do_not_send_body = self.method == Method::Head;

        // rusk: a client waiting to be told to send its body (`Expect:
        // 100-continue`) that gets a final answer instead is not going to
        // send it (RFC 9110 §10.1.1): the answer says that the connection
        // ends, and nothing more is read from it — the rest of the body used
        // to be waited for when the request went, a timeout long (for ever
        // without one), with the client waiting for the 100 all the while.
        let waits_to_send = self.must_send_continue && self.has_body;
        if waits_to_send {
            if let Some(flag) = &self.done_reading {
                flag.store(true, Ordering::Release);
            }
        }

        // rusk: an answer after which the connection ends says so
        // (RFC 9112 §9.6): the client asked for that, or the connection
        // was cut off, or its reading had to end, while the request was
        // handled — a body that stopped coming (the 408 of whoever
        // answers), or went wrong — and no request has been taken from the
        // connection since: one taken ahead (pipelining) is answered after
        // this one, and the last of them says so (review of R34: an answer
        // said close for a later request's body). An answer on an HTTP/1.0
        // connection that goes on says so too (`Connection: keep-alive`):
        // such a client takes the answer for the last without it.
        let cut_off = self
            .done_reading
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire));
        let last_taken = self
            .requests_taken
            .as_ref()
            .is_none_or(|taken| taken.load(Ordering::Acquire) == self.ordinal);
        let ends = self.last || waits_to_send || (cut_off && last_taken);
        let response = if ends {
            response.closing()
        } else if self.http_version == HTTPVersion(1, 0) {
            response.keeping_alive()
        } else {
            response
        };

        Self::ignore_client_closing_errors(response.raw_print(
            writer.by_ref(),
            self.http_version.clone(),
            &self.headers,
            do_not_send_body,
            None,
        ))?;

        Self::ignore_client_closing_errors(writer.flush())
    }

    fn ignore_client_closing_errors(result: io::Result<()>) -> io::Result<()> {
        result.or_else(|err| match err.kind() {
            ErrorKind::BrokenPipe => Ok(()),
            ErrorKind::ConnectionAborted => Ok(()),
            ErrorKind::ConnectionRefused => Ok(()),
            ErrorKind::ConnectionReset => Ok(()),
            _ => Err(err),
        })
    }

    pub(crate) fn with_notify_sender(mut self, sender: Sender<()>) -> Self {
        self.notify_when_responded = Some(sender);
        self
    }

    /// rusk: the request's place on its connection — the `ordinal`th taken
    /// from it, `taken` counting them — and whether no request follows it
    /// (the client said `Connection: close`, or is HTTP/1.0 without
    /// keep-alive): its answer says what becomes of the connection (see
    /// `respond_impl`). A request that asked for an upgrade gets
    /// `hands_over`, to say whether it took the connection (see the field).
    pub(crate) fn on_connection(
        mut self,
        ordinal: usize,
        taken: Arc<AtomicUsize>,
        last: bool,
        hands_over: Option<Sender<bool>>,
    ) -> Self {
        self.ordinal = ordinal;
        self.requests_taken = Some(taken);
        self.last = last;
        self.hands_over = hands_over;
        self
    }
}

impl fmt::Debug for Request {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> Result<(), fmt::Error> {
        write!(
            formatter,
            "Request({} {} from {:?})",
            self.method, self.path, self.remote_addr
        )
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        if self.response_writer.is_some() {
            let response = Response::empty(500);
            let _ = self.respond_impl(response); // ignoring any potential error
            if let Some(sender) = self.notify_when_responded.take() {
                let _ = sender.send(());
            }
        }
        // rusk: answered as usual (`respond`, or the 500 above) — the
        // connection stays, and goes on (see `hands_over`; `upgrade` has
        // said otherwise by now, and `into_writer` says it with its writer)
        if let Some(sender) = self.hands_over.take() {
            sender.send(false).ok();
        }
    }
}

/// Dummy trait that regroups the `Read` and `Write` traits.
///
/// Automatically implemented on all types that implement both `Read` and `Write`.
pub trait ReadWrite: Read + Write {}
impl<T> ReadWrite for T where T: Read + Write {}

#[cfg(test)]
mod tests {
    use super::{body_framing, Request, RequestCreationError};
    use crate::common::{HTTPVersion, Header};

    fn framing(version: (u8, u8), headers: &[&str]) -> Option<(bool, Option<usize>)> {
        let headers: Vec<Header> = headers.iter().map(|h| h.parse().unwrap()).collect();
        match body_framing(&HTTPVersion::from(version), &headers) {
            Ok(framing) => Some(framing),
            Err(RequestCreationError::InvalidFraming) => None,
            Err(e) => panic!("unexpected error: {:?}", e),
        }
    }

    // CVE-2026-66752: the value of Transfer-Encoding was ignored, so a request could be framed
    // differently by tiny-http and by a proxy in front of it.
    #[test]
    fn transfer_encoding_must_end_with_chunked() {
        assert_eq!(
            framing((1, 1), &["Transfer-Encoding: chunked"]),
            Some((true, None))
        );
        assert_eq!(
            framing((1, 1), &["Transfer-Encoding: Chunked"]),
            Some((true, None))
        );
        assert_eq!(
            framing((1, 1), &["Transfer-Encoding: gzip, chunked"]),
            Some((true, None))
        );
        assert_eq!(
            framing(
                (1, 1),
                &["Transfer-Encoding: gzip", "Transfer-Encoding: chunked"]
            ),
            Some((true, None))
        );

        assert_eq!(framing((1, 1), &["Transfer-Encoding: identity"]), None);
        assert_eq!(
            framing((1, 1), &["Transfer-Encoding: chunked, identity"]),
            None
        );
        assert_eq!(
            framing((1, 1), &["Transfer-Encoding: chunked;foo=bar"]),
            None
        );
        assert_eq!(
            framing(
                (1, 1),
                &["Transfer-Encoding: chunked", "Transfer-Encoding: gzip"]
            ),
            None
        );
        assert_eq!(
            framing((1, 1), &["Transfer-Encoding: chunked, ,"]),
            Some((true, None))
        );
        assert_eq!(framing((1, 1), &["Transfer-Encoding: ,"]), None);
        assert_eq!(framing((1, 1), &["Transfer-Encoding:"]), None);
    }

    #[test]
    fn transfer_encoding_rejected_with_content_length_or_http_1_0() {
        assert_eq!(
            framing((1, 1), &["Transfer-Encoding: chunked", "Content-Length: 5"]),
            None
        );
        assert_eq!(
            framing((1, 1), &["Content-Length: 5", "Transfer-Encoding: chunked"]),
            None
        );
        assert_eq!(framing((1, 0), &["Transfer-Encoding: chunked"]), None);
    }

    #[test]
    fn content_length_must_be_unambiguous() {
        assert_eq!(framing((1, 1), &[]), Some((false, None)));
        assert_eq!(
            framing((1, 1), &["Content-Length: 5"]),
            Some((false, Some(5)))
        );
        assert_eq!(
            framing((1, 0), &["Content-Length: 0"]),
            Some((false, Some(0)))
        );
        assert_eq!(
            framing((1, 1), &["Content-Length: 5", "Content-Length: 5"]),
            Some((false, Some(5)))
        );

        assert_eq!(
            framing((1, 1), &["Content-Length: 5", "Content-Length: 6"]),
            None
        );
        assert_eq!(framing((1, 1), &["Content-Length: 5, 5"]), None);
        assert_eq!(framing((1, 1), &["Content-Length: +5"]), None);
        assert_eq!(framing((1, 1), &["Content-Length: -1"]), None);
        assert_eq!(framing((1, 1), &["Content-Length: abc"]), None);
        assert_eq!(framing((1, 1), &["Content-Length: "]), None);
        assert_eq!(
            framing((1, 1), &["Content-Length: 99999999999999999999999"]),
            None
        );
    }

    #[test]
    fn must_be_send() {
        #![allow(dead_code)]
        fn f<T: Send>(_: &T) {}
        fn bar(rq: &Request) {
            f(rq);
        }
    }
}
