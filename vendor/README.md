# Vendored dependencies

Cargo takes the crates here in place of the ones on crates.io
(`[patch.crates-io]` in `Cargo.toml`). Each holds a released version with a
change rusk cannot do without and upstream does not have.

## tiny_http 0.12.2

`tiny_http/` is the published crate `tiny_http-0.12.2.crate` (sha256
`22826deb6e42ee87fd85d2a0a786edcfe5038beadc483f9ad4b5c51dba37e215`, the
checksum crates.io gives): `src/`, the licenses and the README, with the manifest stripped of its dev-dependencies. The examples,
benches and integration tests are left out. MIT OR Apache-2.0.

Five changes, each marked `rusk:` in the code:

1. [Limits: timeout, pace, connections](#1-limits-timeout-pace-connections)
2. [Chunked bodies](#2-chunked-bodies)
3. [An answer says what becomes of the connection](#3-an-answer-says-what-becomes-of-the-connection)
4. [Upgrade requests](#4-upgrade-requests)
5. [The head of a request](#5-the-head-of-a-request)

Until 0.12.0 there were two more, which upstream has had since 0.12.1:
unread bodies are thrown away through a small buffer
(`src/util/equal_reader.rs`; the two tests rusk had for it stay), and every
connection of a burst is read (`src/util/task_pool.rs`). 0.12.2 closes
RUSTSEC-2026-0729 (CR and LF in headers) and RUSTSEC-2026-0730 (a body
without a certain end: any `Transfer-Encoding` was taken for `chunked`, and
a `Content-Length` next to it was ignored).

### 1. Limits: timeout, pace, connections

`src/lib.rs`, with `client.rs`, `connection.rs`,
`util/refined_tcp_stream.rs`, `util/sequential.rs` and the ssl wrappers.

- **Change.** `ServerConfig::limits`, a `Limits`: a timeout, a pace, and a
  limit on the connections open at once.
  - The socket waits the timeout on every read and write.
  - Under a request's head (from its first byte to the end of its headers)
    no read waits past a deadline of one timeout, whatever comes
    meanwhile, so a client that sends a byte at a time is cut off all the
    same (408). An idle keep-alive connection is closed without a word, as
    browsers expect.
  - A request's body (`PacedBody`) and the answers of a connection keep a
    pace (`Pace`): the time they spend waiting on the socket may come to
    one timeout and a second more per `min_rate` bytes moved. For answers
    that is counted by the writes that waited; what goes straight into the
    socket's buffer says nothing of the client. So a body that trickles in,
    or an answer taken a byte at a time, is cut off too, while a slow
    client that keeps moving never is.
  - A read or write that waited its time out ends the reading of the
    connection for both of its halves: every later read ends at once
    (EOF), the answer to the request still goes out, and no further
    request is taken from it, not even one read ahead into the buffer.
  - At the limit, accepting waits for a connection to close (the next
    waits in the backlog). With a limit, a connection's requests are read
    one at a time, the next after the answer to the one before (the
    channel HTTPS connections use anyway), so the limit bounds the requests
    in flight too.
  - `Server::num_connections`, `unimplemented!()` upstream, counts them.
  - A second handle on an accepted socket that cannot be had (no file
    descriptors left) is an error the server hears of (`Server::recv`), as
    of a failed accept. Upstream unwraps it, and the connection's thread
    panics.
  - A TLS handshake has the shorter of upstream's 30 seconds and the
    timeout, and the connection its own timeout again after it.
  - `Server::http` and friends keep the crate's behaviour
    (`Limits::default()`); rusk uses `Server::new`.
- **Upstream** has none of it: a connection costs a thread for as long as a
  client keeps it, a head or a body may take for ever, and the requests
  down one connection are queued as they come, a `Request` each.
- **Tests.** Eleven in `lib.rs`, one for `Pace` in
  `util/refined_tcp_stream.rs`.

### 2. Chunked bodies

`src/util/chunked_body.rs`, with `request.rs` and `client.rs`.

- **Change.** A chunked request body is a `ChunkedBody`:
  `chunked_transfer`'s `Decoder` (1.5.0, from crates.io, not vendored) with
  what it gets wrong about its source put right.
  - The decoder turns any failed read in a CRLF (after a chunk's size or
    data, at the end of the body) into a format error (`InvalidInput`,
    "Error while decoding chunks"), a read that timed out among them. So a
    chunked body that stopped there was a bad request, not a timeout. Now a
    body whose connection was cut off fails as timed out wherever it
    stopped.
  - The decoder takes a source that ends inside a chunk for the end of the
    body. That is an error now (`UnexpectedEof`), not a body cut short
    passed off as whole.
  - A body in the wrong format ends the reading of its connection, since
    where the next request starts is not known. Upstream read it from
    wherever the decoder stopped, inside the body: a request the client
    never sent on its own.
  - The rest of a body the request leaves unread is thrown away when it
    goes, as `EqualReader` does for one of a known length. Upstream left
    it, and read the next request from the middle of it (a `400`, and the
    end of the connection, mostly). It is thrown away for the last request
    of the connection too, as `EqualReader` does, so that the answer is not
    lost to the reset of a connection closed with bytes unread. A client
    that never finishes it holds the connection's thread for the timeout,
    or with no limits for as long as it likes, as it does with a
    `Content-Length`.
  - A chunk's size line, which the decoder keeps in memory until its end,
    may take 4 KiB, no more. (Review of R34: a client sent gigabytes of hex
    digits and the server kept them all. Reachable before R34 through any
    request whose body rusk reads, `POST /auth` among them, and through any
    chunked request, since the body is thrown away.)
  - The connection takes no request once its reading has ended, even one
    whose turn came after the check. `ClientConnection::read` looks again
    once the first byte of the head is there, which is when the turn comes:
    a body before it may have gone wrong or stopped while it was thrown
    away, after the connection's thread had passed the check and waited
    for its turn (a head read ahead into the buffer was taken then,
    nonsense answered 400). It looks once more after the head, for a write
    that timed out meanwhile.
- **Tests.** Six in `util/chunked_body.rs`, four in `lib.rs`.

### 3. An answer says what becomes of the connection

`src/response.rs`, with `request.rs` and `client.rs`.

- **Change.** An answer says what becomes of the connection, which
  `Response::add_header` does not let a server say (it drops a `Connection`
  header).
  - One after which the server closes the connection says so,
    `Connection: close` (RFC 9112 §9.6). That is:
    - the `400` to a request line or a header that makes no sense;
    - the `408` to a head that stalls;
    - the `417`;
    - the `505` to an HTTP version the server does not speak, answered
      once, before a request is built of it, and the connection ends with
      it;
    - the answer to a request that said it was the last
      (`Connection: close`, HTTP/1.0 without keep-alive);
    - the answer to a client waiting to be told to send its body
      (`Expect: 100-continue`) that is a final one instead: the client is
      not going to send the body, and nothing more is read from the
      connection;
    - the answer to the last request taken from a connection whose reading
      ended meanwhile (the `408` rusk gives a body that stops, the `400` to
      a chunked body it read and found in the wrong format; an answer sent
      before the body is thrown away cannot know what becomes of it).
      Without a limit on connections, where requests are taken as they
      come, the answer to an earlier one says nothing of a later one's
      body: the last request taken is answered after it, and says so
      (review of R34).
  - An answer on an HTTP/1.0 connection that goes on says that,
    `Connection: keep-alive` (RFC 9112 §9.3): such a client takes an answer
    without it for the last. Answers on an HTTP/1.1 connection that goes on
    are as they were.
  - An HTTP/0.9 request (`GET /path` with no version, and no headers to
    come) is answered before headers are waited for.
  - A minor version above the one spoken (`HTTP/1.2`) is served as HTTP/1.1
    (RFC 9112 §2.3).
  - Empty lines before a request line, which a client may send after a
    body, are ignored (RFC 9112 §2.2), a lone LF among them. Upstream
    answers a lone LF anywhere in the head with `400`, and so does rusk
    once the request line has begun.
- **Upstream** built the request of a version it does not speak, whose drop
  answered `500` first, and read on. It took an HTTP/0.9 request for
  nonsense (`400`), and served one that named the version
  (`GET / HTTP/0.9`), answering in a version the client knows nothing of.
  It knew five versions by name and answered the rest `400`. It answered
  empty lines before a request line with `400` and closed. On
  `Expect: 100-continue` it waited the body out when the request went, a
  timeout long, the client waiting for the `100` meanwhile
  (RFC 9110 §10.1.1).
- **Found on the way** (review of R35):
  - a head that makes no sense in a version the server does not speak is
    answered in one it does (`HTTP/1.1 400`, not `HTTP/2.0 400`);
  - an HTTP/1.0 client's `Expect` is ignored (RFC 9110 §10.1.1; upstream
    sent it a `100 Continue`);
  - a `1xx` or `204` answer says no `Content-Length` (RFC 9112 §6.2; the
    `100 Continue` said `0`).
- **Tests.** Nine in `lib.rs`; two there check the finds on the way.

### 4. Upgrade requests

`src/request.rs`.

- **Change.** A `Connection: upgrade` request's body is read within its
  headers (`Content-Length`, `Transfer-Encoding`), like any other. An
  upgrade is a proposal the server may not take up (curl proposes h2c on
  every request with `--http2`), and the answer to it is a usual one.
  - The reader is kept whole for a request without a body (the handshake)
    only, where `as_reader` gives nothing and `upgrade` hands the
    connection over as before. `upgrade` on a request with a body hands
    over a stream that reads the body and no more.
  - The connection goes on after the answer to an upgrade the server does
    not take up: the next request is read once the answer is out. The
    request tells its connection, on its way out (or the writer of
    `into_writer` on its), whether it took the connection with it; when it
    did (`upgrade`), nothing more is read.
  - Every `Connection` header is read for it, not the first alone (review
    of R36).
- **Upstream** kept the connection's reader whole for every such request,
  for `Request::upgrade`, so that `as_reader` read on past the body, to the
  timeout (a `POST` with its body whole was answered `408` a timeout later)
  or for ever. It ended the connection with every such request: curl, which
  proposes h2c on every request with `--http2`, got a connection per
  request.
- **Tests.** Two in `lib.rs`.

### 5. The head of a request

`src/client.rs`, with `common.rs`.

- **Change.** A head has a limit: 64 KiB (`MAX_HEAD_BYTES`) and 100 headers
  (`MAX_HEADERS`).
  - A request line that goes past it is answered `414`, anything after the
    request line `431`, and the connection ends, as its next request cannot be
    found.
  - A header line is read as it came, without its spaces cut. So one that
    starts with a space or a tab, a folded header (obsolete since RFC 7230), is
    nonsense and gets a `400` (RFC 9112 §5.2). Of a value only spaces and tabs
    are cut, not every kind of white space there is.
- **Upstream** keeps a head in memory until it ends, however long it is: with
  requests that need no token a client could fill the memory of the server. It
  took the rest of a folded header for a header of its own, where a proxy in
  front may take it for a part of the one before.
- **Tests.** Two in `lib.rs`.

### Updating

Unpack the new crate, apply the changes (`git diff` of the vendored tree
against the crate shows exactly what they are), run its unit tests with
`cargo test -p tiny_http --lib` (the doc-tests need dev-dependencies that
are not vendored), then rusk's. Drop the directory and the `[patch]` entry
once upstream has all five.
