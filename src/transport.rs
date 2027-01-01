//! Process-based network transports shared by the remote database backends
//! and `rusk sync`: the system `ssh` and `curl` binaries do the wire work,
//! so the user's keys, agent, `~/.ssh/config` and proxy setup just work and
//! rusk needs no TLS or ssh dependencies.

use crate::backend::NotBegun;
use crate::bounded::read_at_most;
use anyhow::{Context, Result, bail};
use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// `s` as one word for the shell that reads it, whichever it is. A backslash is
/// put outside of the quotes, as a quote is: between them it is a backslash to
/// most shells, but fish reads `\\` there as one, and `\'` as a quote.
pub fn shell_quote(s: &str) -> String {
    let mut quoted = String::from("'");
    for c in s.chars() {
        match c {
            '\'' | '\\' => quoted.extend(['\'', '\\', c, '\'']),
            c => quoted.push(c),
        }
    }
    quoted.push('\'');
    quoted
}

/// The most a tool may bring back on its stdout — a remote database, or
/// whatever a hostile or broken remote sends in its place. A task list of
/// thousands of tasks is a few MB, and `rusk serve` takes half of this in
/// a request; reading more than this whole would take that much memory
/// before a parser even looks at it (SECURITY.md L1). What comes over the
/// limit is not read: the tool is stopped.
pub const MAX_REPLY_BYTES: u64 = 64 * 1024 * 1024;

/// What is kept of a tool's stderr as it is. `ssh -v` says a lot, and a
/// remote login shell may say anything at all; past this, only the lines
/// rusk asked the remote to say are kept (see [`remote_says_lines`]) and
/// the rest is read and dropped, so that the tool never waits on a full
/// pipe.
const KEPT_STDERR_BYTES: u64 = 1024 * 1024;

/// The most of a tool's stderr a message shows: the head and the tail of
/// it, where a tool's own words and the remote script's are, with the
/// middle cut out (review of R32: a remote shell that floods stderr made
/// the error a megabyte long, and the reason was at its end).
const SHOWN_STDERR_BYTES: usize = 8 * 1024;

/// curl's exit status for a response body over `--max-filesize`.
const CURL_TOO_LARGE: i32 = 63;

/// curl's exit statuses for an answer that did not come, or not whole: cut
/// short, timed out (while connecting, too), empty, a failure to send, a
/// failure to receive; over HTTP/2 the connection, or the one stream of it,
/// was closed, and over HTTP/3. The server may have done what it was asked to.
const CURL_LEFT_UNANSWERED: [i32; 8] = [18, CURL_TIMED_OUT, 52, 55, 56, 16, 92, 95];
const CURL_TIMED_OUT: i32 = 28;

/// Whether ssh ended without the exit status of the remote script: it reports
/// an error of its own as 255, and has no status when it was killed. The script
/// may have been through by then, unless ssh says that it never got so far.
fn ssh_left_unanswered(output: &Output) -> bool {
    const NOT_CONNECTED: [&str; 3] =
        ["ssh: connect to host ", "ssh: Could not resolve hostname ", "Host key verification failed"];
    let told = String::from_utf8_lossy(&output.stderr);
    let not_connected = told.lines().any(|line| {
        NOT_CONNECTED.iter().any(|start| line.starts_with(start)) || line.contains(": Permission denied (")
    });
    matches!(output.status.code(), None | Some(255)) && !not_connected
}

/// The tool's stderr for a message, trimmed, and cut down to its head and
/// tail when it goes on for longer than anyone reads.
fn stderr_of(output: &Output) -> String {
    let text = String::from_utf8_lossy(&output.stderr);
    let text = text.trim();
    if text.len() <= SHOWN_STDERR_BYTES {
        return text.to_string();
    }
    // On character boundaries (`floor_char_boundary` is past the MSRV).
    let half = SHOWN_STDERR_BYTES / 2;
    let boundary = |mut at: usize| {
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let head = boundary(half);
    let tail = boundary(text.len() - half);
    format!(
        "{}\n[... {} bytes left out ...]\n{}",
        text[..head].trim_end(),
        tail - head,
        text[tail..].trim_start()
    )
}

/// What a tool's stdout should hold, for the error when it holds too much.
#[derive(Clone, Copy)]
enum Answer {
    /// A task list, whichever way it is encoded.
    TaskList,
    /// Nothing: the remote script of a save prints only to stderr.
    Nothing,
}

/// The error for a tool that brought back more than `limit` bytes.
fn brought_back_too_much(tool: &str, limit: u64, answer: Answer) -> anyhow::Error {
    let shown = if limit >= 1 << 20 && limit.is_multiple_of(1 << 20) {
        format!("{} MiB", limit >> 20)
    } else {
        format!("{limit} bytes")
    };
    match answer {
        Answer::TaskList => {
            anyhow::anyhow!("{tool} brought back more than {shown}: that is no task list")
        }
        Answer::Nothing => {
            anyhow::anyhow!("{tool} brought back more than {shown} where nothing was expected")
        }
    }
}

/// The `rusk:` lines of what is left of a stream — the reason a remote
/// script gives for a failed save, or its warning, which come after
/// whatever else the remote shell had to say — up to a few of them, each
/// handed to `keep`; the rest is read and dropped.
fn remote_says_lines(reader: &mut impl Read, mut keep: impl FnMut(&[u8])) {
    // A line longer than this is not one of the script's.
    const LINE_BYTES: usize = 4096;
    const KEPT_BYTES: usize = 16 * 1024;
    let mut kept = 0;
    let mut line = Vec::new();
    let mut overlong = false;
    let mut chunk = [0u8; 8192];
    loop {
        let n = match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for &byte in &chunk[..n] {
            if byte == b'\n' {
                line.push(byte);
                if !overlong && line.starts_with(REMOTE_SAYS.as_bytes()) && kept + line.len() <= KEPT_BYTES {
                    kept += line.len();
                    keep(&line);
                }
                line.clear();
                overlong = false;
            } else if line.len() < LINE_BYTES {
                line.push(byte);
            } else {
                overlong = true;
            }
        }
    }
}

/// Reads what a tool complains about to its end. The first part is kept, of
/// the rest only what rusk asked the remote to say; each piece is handed to
/// `keep` as it comes.
fn read_complaints(stderr: &mut impl Read, mut keep: impl FnMut(&[u8])) {
    let mut chunk = [0u8; 8192];
    let mut first = stderr.by_ref().take(KEPT_STDERR_BYTES);
    loop {
        match first.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => keep(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
    remote_says_lines(stderr, keep);
}

/// What the work itself may take, once it was begun in time: `rusk serve`
/// waits for its database for so long only (`lock::until`), and whoever
/// sent it the request gives up this much later.
pub(crate) const FOR_THE_WORK: Duration = Duration::from_secs(10);

/// How long the pipes of a tool that has ended are waited for. All it said is
/// in them by then; what it started and left behind may hold them open.
const AFTER_ITS_END: Duration = Duration::from_secs(1);

/// How long a tool may take that is started now, where there is a deadline
/// (see `lock::until`). An error once that is past: nobody waits for the
/// answer any more, and a change made now would be made again.
fn time_for_the_work() -> Result<Option<Duration>> {
    match crate::lock::time_left() {
        Some(left) if left.is_zero() => Err(NotBegun::busy(
            "there was no more time for it; nothing was changed — try again".to_string(),
        )),
        left => Ok(left.map(|left| left + FOR_THE_WORK)),
    }
}

/// For a change that was sent and not answered. As the page says it: taken
/// for a failure, the change is made twice.
pub(crate) const MAY_HAVE_BEEN_MADE: &str =
    "; the change may still have gone through — check the list before repeating it";

/// A tool was stopped because it took longer than it had.
#[derive(Debug)]
struct TookTooLong {
    tool: String,
}

impl std::fmt::Display for TookTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} took too long and was stopped", self.tool)
    }
}

impl std::error::Error for TookTooLong {}

/// Runs the tool to completion and hands back what it said, up to
/// [`MAX_REPLY_BYTES`] of it. One that takes longer than `time` is stopped,
/// and that is a [`TookTooLong`].
fn spawn_tool(
    cmd: Command,
    stdin_data: Option<&[u8]>,
    tool: &str,
    answer: Answer,
    time: Option<Duration>,
) -> Result<Output> {
    spawn_tool_within(cmd, stdin_data, tool, answer, MAX_REPLY_BYTES, time)
}

/// [`spawn_tool`] with the limit of its own: a tool that brings back more
/// than `limit` bytes on its stdout is stopped where it is, and that is an
/// error — no answer that long is a task list, and holding it whole would
/// cost the memory (SECURITY.md L1).
///
/// The data goes into its stdin from a thread of its own, and its stdout and
/// stderr are read by one each. Writing from here instead would deadlock
/// against a tool that fills the pipe back before it has read its input
/// (`ssh -v` on a database of a few megabytes), and it would also hide the
/// ordinary failure: a tool that dies early — ssh that cannot connect, a
/// remote shell that cannot create the file — leaves the write with a broken
/// pipe, and reporting *that* buries the tool's own words about why it died.
/// So the write error is only worth raising when the tool itself was happy.
///
/// Once the tool has ended, its stdin and stderr are waited for no longer
/// than [`AFTER_ITS_END`]: what it started and left behind — the real ssh
/// under a wrapper script, a `ProxyCommand` — may hold them for as long as it
/// runs. So the threads are nobody's to wait for, have the data to themselves,
/// and hand over what they have as they go. Its stdout is read to the end, or
/// to the deadline: short of that, nobody can tell that the answer is whole.
fn spawn_tool_within(
    mut cmd: Command,
    stdin_data: Option<&[u8]>,
    tool: &str,
    answer: Answer,
    limit: u64,
    time: Option<Duration>,
) -> Result<Output> {
    cmd.stdin(if stdin_data.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            anyhow::anyhow!("`{tool}` not found in PATH (required for this database location)")
        } else {
            anyhow::anyhow!("failed to run {tool}: {e}")
        }
    })?;
    let until = time.map(|time| Instant::now() + time);
    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut stderr = child.stderr.take().expect("stderr piped");

    let wrote = stdin_data.map(|data| {
        let mut pipe = child.stdin.take().expect("stdin piped");
        let data = data.to_vec();
        let (tell, told) = mpsc::channel();
        std::thread::spawn(move || {
            let wrote = pipe.write_all(&data).and_then(|()| pipe.flush());
            // The EOF the remote `cat` waits for.
            drop(pipe);
            let _ = tell.send(wrote);
        });
        told
    });
    let (complain, complaints) = mpsc::channel();
    std::thread::spawn(move || {
        read_complaints(&mut stderr, |kept| {
            let _ = complain.send(kept.to_vec());
        });
    });
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        let read = read_at_most(&mut stdout, limit);
        // Nothing more is read from it: whatever still writes to it — the
        // real ssh under a wrapper script, which a kill of the wrapper
        // does not reach — meets a broken pipe and ends, instead of waiting
        // for a reader with the pipes of the tool held open (black-box of
        // R32: `rusk list` over the fake ssh of the tests never came back).
        drop(stdout);
        let _ = tell.send(read);
    });
    let left = |until: Instant| until.saturating_duration_since(Instant::now());
    let read = match until {
        Some(until) => told.recv_timeout(left(until)),
        None => told.recv().map_err(Into::into),
    };
    let too_much = matches!(read, Ok(Ok((_, true))));
    let ended = match read {
        Ok(Ok((_, false))) => wait_until(&mut child, until),
        _ => Ok(None),
    };
    if !matches!(ended, Ok(Some(_))) {
        // The rest is not wanted, and neither is the tool: it goes, and
        // with it whatever it was still sending or reading (a tool left to
        // fill a pipe nobody reads would never end).
        let _ = child.kill();
        let _ = child.wait();
    }
    if too_much {
        return Err(brought_back_too_much(tool, limit, answer));
    }
    let took_too_long = || TookTooLong { tool: tool.to_string() };
    let read = read.map_err(|_| took_too_long())?;
    let (stdout, _) = read.with_context(|| format!("failed to read what {tool} said"))?;
    let status = ended.with_context(|| format!("failed to wait for {tool}"))?.ok_or_else(took_too_long)?;

    let enough = Instant::now() + AFTER_ITS_END;
    let enough = until.map_or(enough, |until| until.min(enough));
    let mut stderr = Vec::new();
    while let Ok(kept) = complaints.recv_timeout(left(enough)) {
        stderr.extend(kept);
    }
    match wrote.map(|told| told.recv_timeout(left(enough))) {
        // Only when the tool itself was happy: one that died has already
        // said why on its stderr, and the write that then hit a closed pipe
        // would bury it.
        Some(Ok(Err(e))) if status.success() => {
            Err(anyhow::Error::new(e).context(format!("failed to stream data to {tool}")))
        }
        Some(Err(_)) if status.success() => bail!("failed to stream data to {tool}"),
        _ => Ok(Output { status, stdout, stderr }),
    }
}

/// How the tool ended; `None` when it has not by `until`.
fn wait_until(child: &mut Child, until: Option<Instant>) -> std::io::Result<Option<ExitStatus>> {
    let Some(until) = until else {
        return child.wait().map(Some);
    };
    let mut pause = Duration::from_millis(1);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        std::thread::sleep(pause.min(left));
        pause = (pause * 2).min(Duration::from_millis(50));
    }
}

/// The exit status the remote shell is told to use for "there is no such
/// path". A status, not a marker in the output: whatever the remote login
/// shell may print of its own (a banner, an `echo` in an rc file) cannot
/// turn a missing file into an empty one or the other way round.
const NO_SUCH_PATH: i32 = 9;

/// A fence printed right before and right after the file content, so that
/// whatever the remote login shell says of its own — a banner, an `echo` in
/// an rc file, a "Last login" line — stays out of the database. It is
/// unpredictable per call, and the content is taken between the *first* and
/// the *last* fence, so a file that happens to contain one is still read
/// whole.
fn fence() -> String {
    format!("--rusk-{:016x}--", crate::atomic::unique())
}

/// The bytes between the first and the last `fence`, or what to say when
/// the fence is not there at all.
fn between_fences(raw: &[u8], fence: &str) -> Result<Vec<u8>> {
    let mark = fence.as_bytes();
    let (Some(start), Some(end)) = (find(raw, mark), rfind(raw, mark)) else {
        bail!(
            "the remote answered with something that is not the file: {}",
            preview(raw)
        );
    };
    let (from, to) = (start + mark.len(), end);
    if to < from {
        bail!("the remote answered with a truncated file: {}", preview(raw));
    }
    Ok(raw[from..to].to_vec())
}

/// The head of what came back, for an error message.
fn preview(raw: &[u8]) -> String {
    let text: String = String::from_utf8_lossy(raw)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(120)
        .collect();
    let text = text.trim().to_string();
    if text.is_empty() {
        "nothing at all".to_string()
    } else {
        format!("'{text}'")
    }
}

/// Reads a remote file over ssh. `None` means there is nothing at that
/// path — the database is yet to be created.
///
/// Only that is `None`. Anything that exists but cannot be read
/// (permissions, a directory, I/O errors) makes `cat` fail and surfaces as
/// an error: reading it as an empty database would let the next save
/// overwrite the real data.
///
/// Where there is a deadline (see `lock::until`), a remote that does not
/// answer in time is an error that says so (`NotBegun`).
pub fn ssh_read_file(target: &str, path: &str) -> Result<Option<Vec<u8>>> {
    let time = time_for_the_work()?;
    let fence = fence();
    let mut cmd = Command::new("ssh");
    cmd.arg(target).arg(ssh_read_command(path, &fence));
    let output = spawn_tool(cmd, None, "ssh", Answer::TaskList, time).map_err(|e| {
        if e.is::<TookTooLong>() { NotBegun::busy(format!("{e}; nothing was changed")) } else { e }
    })?;
    if output.status.code() == Some(NO_SUCH_PATH) {
        return Ok(None);
    }
    if !output.status.success() {
        bail!("ssh failed ({}): {}", output.status, stderr_of(&output));
    }
    Ok(Some(between_fences(&output.stdout, &fence)?))
}

/// The remote line, run through `sh -c` so that the login shell on the
/// other side — which may be fish, csh or anything else — only has to pass
/// one string on, and the script itself is plain POSIX sh.
///
/// `cat` answers whenever there is something to read or something to
/// complain about; only three cases end as "nothing is there":
///
/// - the path holds nothing and its directory can be searched, so the
///   answer "not there" is one the remote could actually give;
/// - the directory does not exist either (a save creates it);
/// - never a symbolic link whose target is gone: `-e` follows the link and
///   says no while the link is right there, and a save would replace it.
fn ssh_read_command(path: &str, fence: &str) -> String {
    // The path goes as an argument of the script, not inside it: that
    // leaves one level of quoting for the login shell to undo, which
    // `shell_quote` writes so that every shell reads it alike.
    format!(
        "sh -c 'if test -e \"$1\" || test -L \"$1\" || \
         {{ test -d \"$2\" && test ! -x \"$2\"; }}; then \
         printf %s \"$3\"; cat -- \"$1\" && printf %s \"$3\"; \
         else exit {NO_SUCH_PATH}; fi' rusk {} {} {}",
        shell_quote(path),
        shell_quote(parent_dir(path)),
        shell_quote(fence)
    )
}

/// The directory part of a remote path, as the remote shell sees it.
fn parent_dir(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some(("", _)) => "/",
        Some((dir, _)) => dir,
        None => ".",
    }
}

/// Prefix of the remote script's own complaints, so that what rusk asked it
/// to say is told apart from whatever else the remote shell prints.
const REMOTE_SAYS: &str = "rusk:";

/// The exit status of the remote script when its temp file was taken away.
const OVERTAKEN: i32 = 24;

/// What came of a write over ssh that did not fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum Written {
    Replaced,
    /// It took so long that a rusk on the remote went ahead of it (see
    /// `lock`), and nothing was replaced.
    Overtaken,
}

/// Writes a remote file over ssh atomically: stream to a temp sibling of
/// its own, check that all of it arrived, then `mv` into place. Parent
/// directories are created as needed; with `backup`, the content about to
/// be replaced is kept as a `.backup` sibling first, as it is locally.
///
/// Nothing is replaced unless the remote file has exactly the byte count
/// that was sent: a transfer that ends early — rusk killed mid-stream, the
/// remote disk full — leaves the previous database where it was, and the
/// temp file is removed. (Corruption that keeps the length is ssh's own
/// business: every byte it carries is under a MAC.)
///
/// Past the deadline (see `lock::until`) it is not even begun, and one that
/// goes on for too long after it is stopped.
pub fn ssh_write_file(target: &str, path: &str, data: &[u8], backup: bool) -> Result<Written> {
    let time = time_for_the_work()?;
    let mut cmd = Command::new("ssh");
    cmd.arg(target)
        .arg(ssh_write_command(path, data.len(), backup));
    let output = spawn_tool(cmd, Some(data), "ssh", Answer::Nothing, time).map_err(|e| {
        if e.is::<TookTooLong>() { anyhow::anyhow!("{e}{MAY_HAVE_BEEN_MADE}") } else { e }
    })?;
    if output.status.code() == Some(OVERTAKEN) {
        return Ok(Written::Overtaken);
    }
    if !output.status.success() {
        let failed = format!("ssh failed ({}): {}", output.status, stderr_of(&output));
        if ssh_left_unanswered(&output) {
            // "Connection to host closed by remote host."
            bail!("{}{MAY_HAVE_BEEN_MADE}", failed.trim_end_matches(['.', ':', ' ']));
        }
        bail!("{failed}");
    }
    // The write went through, but something rusk asked the remote to
    // attempt on the side did not (a `.backup` it could not copy).
    for line in String::from_utf8_lossy(&output.stderr).lines() {
        if let Some(message) = line.trim().strip_prefix(REMOTE_SAYS) {
            crate::backend::warn_once(&format!("Warning:{message}"));
        }
    }
    Ok(Written::Replaced)
}

/// The remote line for a write. POSIX sh, path as an argument (see
/// [`ssh_read_command`]), and every step that can go wrong says so on
/// stderr instead of leaving a status to guess from:
///
/// - a symbolic link is followed one level, so a remote `tasks.json` that
///   points somewhere stays a link, as it does locally;
/// - a directory in place of the database is named, not silently filled
///   with a `tasks.json/tasks.json.tmp`;
/// - the temp file carries a per-call suffix, so two writers never share
///   one, and it is removed whenever it is not renamed away. Its name is
///   the one rusk on the remote gives to a save without the lock (see
///   `lock`): it waits for this one to end, or takes the file away if
///   that takes too long, and the status says so ([`OVERTAKEN`]);
/// - a link in place of the database is followed only when it belongs to the
///   login or to root (see `atomic::refuse_foreign_symlink`): the login may
///   be root, and the directory that of somebody who would like another file
///   replaced;
/// - whoever may write to the directory can put a link to any other file, or
///   to a device, in place of the temp file at any moment, and `set -C` opens
///   what is no regular file. So it is made in a directory of its own that
///   nobody else can write to (`enter`), gets its owner and mode there, and
///   only then moves to where the others look for it. From there on it is
///   written to by its descriptor. The moves name the directory they go to,
///   `..`: a link in place of the file is replaced then, not followed;
/// - a mount that knows no owners or modes has no such directory, and under a
///   default ACL, for which Linux ignores the umask, the new one may not be
///   one. There the file has to be a regular one before a byte goes into it
///   (`safe`), and gets its mode by the name Linux has for an open file, or
///   not at all;
/// - the file takes the mode of the database it replaces before there is
///   anything in it to read, and the owner and the group in the directory of
///   that very owner (see `atomic::apply_template`): a root login must not
///   take the database away from its user. `ls` tells what they are, `stat`
///   being different everywhere. Best effort, and what fails leaves the file
///   too strict;
/// - the `.backup` copy is made in the same way, and not of a database that
///   holds nothing, as locally. Nor of anything but the database (`same`): a
///   link put in its place since it was looked at would give the owner of the
///   directory any file the login can read. Best effort: it is not worth
///   losing a save.
fn ssh_write_command(path: &str, len: usize, backup: bool) -> String {
    // One line on purpose: csh and tcsh do not allow a literal newline
    // inside quotes, and the login shell on the other side is whatever the
    // remote account was given. `--` before every path, so a database
    // called `-odd.json` is a name and not an option.
    const SCRIPT: &str = concat!(
        "mkdir -p -- \"$2\" || exit 1; ",
        // GNU `ls` counts a size in units of a BLOCK_SIZE.
        "unset CDPATH BLOCK_SIZE LS_BLOCK_SIZE; me=$(id -u); dst=$1; only=; ",
        // Two looks at one link, so that it is the one `readlink` has read.
        "fourth() { printf %s \"$4\"; }; ",
        "if test -L \"$dst\"; then ",
        "seen=$(ls -ldni -- \"$dst\" 2>/dev/null); ",
        "link=$(readlink -- \"$dst\" 2>/dev/null); ",
        "test \"$seen\" = \"$(ls -ldni -- \"$dst\" 2>/dev/null)\" || seen=; ",
        "case $(fourth $seen) in 0|\"$me\") ;; *) ",
        "echo \"rusk: $dst is a symbolic link that belongs to another user; refusing to write through it\" >&2; ",
        "exit 25 ;; esac; ",
        "if test -n \"$link\"; then ",
        "case $link in /*) dst=$link ;; ",
        "*) case $dst in */*) dst=${dst%/*}/$link ;; *) dst=$link ;; esac ;; esac; ",
        "fi; fi; ",
        "if test -d \"$dst\"; then ",
        "echo \"rusk: $dst is a directory on the remote, not a task file\" >&2; exit 20; fi; ",
        "look() { set -- $(ls -ldniL -- \"$1\" 2>/dev/null); ",
        "is=\"$1 $4 $5 $6\"; mode=$2; uid=$4; gid=$5; size=$6; }; ",
        "bits() { printf %s \"$mode\" | cut -c \"$1\" | tr st xx | tr -dc rwx; }; ",
        // `mine DIR`: nobody but the login can change what is in it.
        "mine() { look \"$1\"; case $uid:$mode in \"$me\":d????-??-*) ;; *) false ;; esac; }; ",
        // `enter DATABASE NEW`: into a new directory next to the database, where
        // the file NEW is to be made; `file` is the name it can be changed by.
        // (Not `mkdir -m`, which sets the mode of a directory that is there by then:
        // a mount that shows the files of another user refuses that, and that of
        // busybox takes the directory's group from it, and so from the file.)
        "work=.rusk.${4%%.*}; ",
        "enter() { case $1 in */*) cd -P -- \"${1%/*}/\" ;; esac && ",
        "(umask 077; mkdir -- \"$work\") && cd -P -- \"$work\" && test -d \"../$work\" && ",
        "name=${1##*/} && new=$2 && ",
        "if mine .; then file=./$new; else file=/proc/self/fd/0; fi; }; ",
        "safe() { test \"$file\" = \"./$new\" || test -f /proc/self/fd/3 || test -f /dev/fd/3 || ",
        "test \"$me\" != 0; }; ",
        // `like OTHER..`: the new file, open as descriptor 3, gets what the first
        // of these has that is a file, and the file `only` if that is set.
        "like() { look ..; own=$uid; ",
        "for other in \"$@\"; do look \"$other\"; case $mode:$only in -*:|-*:\"$is\") ",
        "if test \"$uid\" = \"$own\"; then ",
        "chown -- \"$uid:$gid\" \"$file\" 2>/dev/null 0>&3 || ",
        "chgrp -- \"$gid\" \"$file\" 2>/dev/null 0>&3; fi; ",
        "chmod -- \"u=$(bits 2-4),g=$(bits 5-7),o=$(bits 8-10)\" \"$file\" 2>/dev/null 0>&3; ",
        "return 0 ;; esac; done; }; ",
        // The shell leaves the directory before that goes: Solaris does not remove
        // the one a shell is in, and ksh93 may not find the way out of it then.
        "tmp=$dst.$4; ",
        "(set -C; if test -e \"$dst\"; then umask 077; fi; ",
        "enter \"$dst\" \"${tmp##*/}\" && { { safe && like \"../$name\" && ",
        "mv -f -- \"$new\" .. && cd -P .. && { rmdir -- \"$work\" 2>/dev/null; cat >&3; }; ",
        "} 3> \"$new\" || { rm -f -- \"$new\"; cd -P .. && rmdir -- \"$work\" 2>/dev/null; false; }; }) || { ",
        "echo \"rusk: cannot write $tmp on the remote\" >&2; rm -f -- \"$tmp\"; exit 21; }; ",
        "test -e \"$tmp\" || exit 24; ",
        // (Not `wc -c`: the file may have the mode of one that the login cannot read.)
        "look \"$tmp\"; got=$size; ",
        "if test -z \"$got\" || test \"$got\" != \"$3\"; then ",
        "rm -f -- \"$tmp\"; ",
        "echo \"rusk: only $got of $3 bytes reached $dst; it was left as it was\" >&2; ",
        "exit 22; fi; ",
        // `same`: descriptor 0 is the file that `$dst` names, as one look at the
        // name tells: a link that was put there and taken away again does not help.
        // (The database of the login may be behind a second link of its own.)
        // Without a name for the descriptor nothing is known, and the copy is for
        // the login only, see below.
        "what() { case $2 in l*) case $4 in 0|\"$me\") printf link ;; esac ;; ",
        "-*) printf %s \"$1 $4 $5 $6\" ;; esac; }; ",
        "same() { open=$(what $(ls -ldniL -- /proc/self/fd/0 2>/dev/null)); ",
        "test -n \"$open\" || open=$(what $(ls -ldniL -- /dev/fd/0 2>/dev/null)); ",
        "there=$(what $(ls -ldni -- \"$dst\" 2>/dev/null)); ",
        "test -n \"$there\" && { test -z \"$open\" || test \"$there\" = link || ",
        "test \"$there\" = \"$open\"; }; }; ",
        "if test -n \"$5\" && test -f \"$1\" && test -s \"$1\"; then ",
        // What it holds and its mode are those of one open file, descriptor 0: a
        // name could stand for another one a moment later. But macOS shows that
        // without the rights it was not opened for, and so its name comes first, if
        // the look that tells the mode tells that it is the same file. Without a
        // name for the descriptor, the copy is for the login only, unless the
        // directory is the login's own.
        // (Not `cp`: that of busybox does not write to a file there already.)
        "(set -C; umask 077; same && enter \"$1\" \"${1##*/}.backup\" && { { safe && cat >&3 && ",
        "if test -n \"$open\" || mine ..; then only=$open; ",
        "like \"../$name\" /proc/self/fd/0 /dev/fd/0; fi && mv -f -- \"$new\" ..; ",
        "} 3> \"$new\" || { rm -f -- \"$new\"; false; }; }; ",
        "kept=$?; cd -P .. && rmdir -- \"$work\"; exit $kept) 2>/dev/null < \"$1\" || ",
        "echo \"rusk: could not keep $1.backup on the remote\" >&2; fi; ",
        "{ test ! -d \"$dst\" && mv -- \"$tmp\" \"$dst\"; } || { test -e \"$tmp\" || exit 24; ",
        "echo \"rusk: cannot put $tmp in place of $dst\" >&2; rm -f -- \"$tmp\"; exit 23; }",
    );

    format!(
        "sh -c {} rusk {} {} {len} {} {}",
        shell_quote(SCRIPT),
        shell_quote(path),
        shell_quote(parent_dir(path)),
        crate::atomic::unlocked_temp_extension(),
        shell_quote(if backup { "1" } else { "" }),
    )
}

/// What one curl call brought back. Any HTTP status is a response; only a
/// failed transfer (DNS, connect, TLS, timeout) is an error.
#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    /// The `ETag` header, without quotes and weakness prefix.
    pub etag: Option<String>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Whether the server says that it has changed nothing, for want of time
    /// (see [`crate::NOTHING_CHANGED`]).
    pub fn nothing_changed(&self) -> bool {
        self.status == 503
            && serde_json::from_slice::<serde_json::Value>(&self.body)
                .is_ok_and(|value| value.get(crate::NOTHING_CHANGED) == Some(&true.into()))
    }

    /// For error messages: the `error` field of a rusk API reply, or the
    /// start of whatever else the server said.
    pub fn error_text(&self) -> String {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&self.body)
            && let Some(message) = value.get("error").and_then(|e| e.as_str())
        {
            return message.to_string();
        }
        let text = String::from_utf8_lossy(&self.body);
        text.trim().chars().take(200).collect()
    }
}

/// A header that curl reads from a file (`-H @file`) instead of from its
/// command line, which every local user can read in `ps` or
/// `/proc/<pid>/cmdline` (REVIEW №103). The file is created new and
/// readable by its owner only, and removed again when this is dropped. (Not
/// curl's config on its standard input: that holds the request body, and a
/// config line of 10 MiB is curl's limit.)
struct HeaderFile(std::path::PathBuf);

/// A header file older than this was left by a process that ended while
/// curl ran (Ctrl+C), and goes with the next request.
const STALE_HEADER_FILE: std::time::Duration = std::time::Duration::from_secs(600);

impl HeaderFile {
    /// A file of these header lines.
    fn new(headers: &[String]) -> Result<Self> {
        if headers.iter().any(|header| header.contains(['\r', '\n'])) {
            bail!("a token for the http location must not contain a line break");
        }
        let dir = Self::dir();
        Self::sweep(&dir);
        let path = dir.join(format!("rusk-header-{:016x}", crate::atomic::unique()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&path)
            .with_context(|| format!("failed to create '{}' for curl", path.display()))?;
        let created = Self(path);
        let text: String = headers.iter().map(|header| format!("{header}\n")).collect();
        file.write_all(text.as_bytes())
            .with_context(|| format!("failed to write '{}' for curl", created.0.display()))?;
        Ok(created)
    }

    /// Where it goes: the user's runtime directory, private to the user
    /// and in memory on most systems, when there is one; else the temp
    /// directory (review of R21: a temp directory that cannot be written
    /// failed every request with a token).
    fn dir() -> std::path::PathBuf {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .filter(|dir| dir.is_absolute() && dir.is_dir())
            .unwrap_or_else(std::env::temp_dir)
    }

    /// Removes the header files a process that ended while curl ran left in
    /// `dir` (review of R21); another user's, in a shared temp directory,
    /// are not ours to remove and stay.
    fn sweep(dir: &std::path::Path) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if !entry.file_name().to_string_lossy().starts_with("rusk-header-") {
                continue;
            }
            let stale = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age > STALE_HEADER_FILE);
            if stale {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// The `-H` argument that names it.
    fn arg(&self) -> std::ffi::OsString {
        let mut arg = std::ffi::OsString::from("@");
        arg.push(&self.0);
        arg
    }
}

impl Drop for HeaderFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Who a request comes from.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Auth {
    /// `db_token` / `sync_token`: the `web_token` of a `rusk serve`.
    pub token: Option<String>,
    /// `user:password` from the URL, percent-decoded: for a reverse proxy
    /// in front of the server that asks for basic authentication.
    pub basic: Option<Vec<u8>>,
}

impl Auth {
    /// The headers that say it. The credentials go in `Authorization`, and
    /// the token too when it is alone; with both, the token goes in the
    /// session cookie `rusk serve` takes as well, since a request has one
    /// `Authorization` (review of R28: the token replaced the credentials,
    /// and the proxy refused the request).
    fn headers(&self) -> Vec<String> {
        let mut headers = Vec::new();
        if let Some(credentials) = &self.basic {
            headers.push(format!("Authorization: Basic {}", crate::base64::encode(credentials)));
        }
        match (&self.token, &self.basic) {
            (Some(token), None) => headers.push(format!("Authorization: Bearer {token}")),
            (Some(token), Some(_)) => headers.push(format!("Cookie: rusk_token={token}")),
            (None, _) => {}
        }
        headers
    }
}

/// Never printed: `{:?}` of a backend must not show a secret.
impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Auth")
            .field("token", &self.token.as_ref().map(|_| ".."))
            .field("basic", &self.basic.as_ref().map(|_| ".."))
            .finish()
    }
}

/// How long curl waits for a connection, and for a transfer that moves no
/// data, before it gives up. A slow transfer that keeps moving is not cut
/// off: a database of 1 MiB takes long over a poor line (REVIEW section 4).
/// `rusk serve` answers sooner than that (see `TURN_WITHIN` in
/// `web::server`).
pub(crate) const STALL_SECONDS: &str = "30";

/// The longest a transfer may take however it moves: a server that sends a
/// byte a second, or never stops sending, does not hold rusk — or a
/// `rusk serve` whose database it is — forever (review of R28).
const MOST_SECONDS: &str = "600";

/// The same for curl where no more than `time` is left. Whole seconds: curl
/// before 7.87 reads a number as the locale writes it, and refuses `30.000`
/// where the decimal point is a comma. Never 0, which means no limit.
fn max_time(time: Option<Duration>) -> String {
    time.map_or(MOST_SECONDS.to_string(), |time| time.as_secs().max(1).to_string())
}

/// One curl call. `method` of `None` is a plain GET; a JSON `body` is sent
/// with the right Content-Type; `auth` becomes the `Authorization` header,
/// handed to curl in a file; `if_match` makes the request conditional on
/// the server still holding that `ETag`.
///
/// curl reads no `~/.curlrc` (`-q`): an `-o`, `-L` or `--fail-with-body`
/// there would change what rusk reads back. A proxy comes from the
/// environment as curl reads it there (`https_proxy`, `ALL_PROXY`,
/// `NO_PROXY`), a CA bundle from `CURL_CA_BUNDLE` / `SSL_CERT_FILE`, and
/// what else a `~/.curlrc` did — a client certificate, `resolve` — from a
/// config file named in `RUSK_CURL_CONFIG` (review of R28).
///
/// A response over [`MAX_REPLY_BYTES`] is refused: by curl before the
/// transfer when the server announces the length (`--max-filesize`; since
/// curl 8.4 during it as well), and by rusk as it reads what curl brings
/// back, whatever the server announced.
///
/// Past the deadline (see `lock::until`) nothing is sent. Before it, curl
/// has as long as there is somebody to wait for the answer, and the server
/// is told how long the request may wait there (`crate::WAIT_HEADER`).
pub fn http_request(
    url: &str,
    method: Option<&str>,
    auth: &Auth,
    json_body: Option<&[u8]>,
    if_match: Option<&str>,
) -> Result<HttpResponse> {
    let time = time_for_the_work()?;
    let mut cmd = Command::new("curl");
    // `-q` works only as the first argument. The user's config comes next,
    // so that the options rusk needs, after it, win over it.
    cmd.arg("-q");
    if let Some(config) = std::env::var_os("RUSK_CURL_CONFIG").filter(|v| !v.is_empty()) {
        cmd.arg("-K").arg(config);
    }
    // `-i` puts the response headers in front of the body: the status and
    // the ETag are needed, and `-f` would hide both behind an exit code.
    // `-g`: a URL is an address, never a curl glob pattern (`[…]`, `{…}`).
    cmd.args(["-sS", "-i", "-g", "--connect-timeout", STALL_SECONDS]);
    cmd.args(["--speed-limit", "1", "--speed-time", STALL_SECONDS]);
    cmd.args(["--max-time", &max_time(time)]);
    cmd.args(["--max-filesize", &MAX_REPLY_BYTES.to_string()]);
    if let Some(method) = method {
        cmd.args(["-X", method]);
    }
    if json_body.is_some() {
        cmd.args(["-H", "Content-Type: application/json", "--data-binary", "@-"]);
    }
    // Kept until curl is done with it.
    let headers = auth.headers();
    let auth_file = (!headers.is_empty()).then(|| HeaderFile::new(&headers)).transpose()?;
    if let Some(file) = &auth_file {
        cmd.arg("-H").arg(file.arg());
    }
    // This server's id, then those of the servers the request it answers
    // came through (see `crate::SERVE_VIA`).
    if let Some(id) = crate::SERVE_ID.get() {
        let via = crate::SERVE_VIA.with(|via| via.borrow().clone());
        let chain = std::iter::once(id.as_str()).chain(via.iter().map(String::as_str));
        cmd.args(["-H", &format!("{}: {}", crate::SERVE_ID_HEADER, chain.collect::<Vec<_>>().join(", "))]);
    }
    if let Some(left) = crate::lock::time_left() {
        cmd.args(["-H", &format!("{}: {}", crate::WAIT_HEADER, left.as_millis())]);
    }
    if let Some(etag) = if_match {
        cmd.args(["-H", &format!("If-Match: \"{etag}\"")]);
    }
    cmd.arg(url);
    // It stops by itself in time.
    let output = spawn_tool(cmd, json_body, "curl", Answer::TaskList, None)?;
    if output.status.code() == Some(CURL_TOO_LARGE) {
        return Err(brought_back_too_much("curl", MAX_REPLY_BYTES, Answer::TaskList));
    }
    if !output.status.success() {
        let unanswered = output.status.code().is_some_and(|code| CURL_LEFT_UNANSWERED.contains(&code));
        let failed = format!("curl failed ({}): {}", output.status, stderr_of(&output));
        if method.is_some() && unanswered {
            bail!("{failed}{MAY_HAVE_BEEN_MADE}");
        }
        if time.is_some() && output.status.code() == Some(CURL_TIMED_OUT) {
            return Err(NotBegun::busy(format!("{failed}; nothing was changed")));
        }
        bail!("{failed}");
    }
    parse_http_output(&output.stdout)
}

/// Splits `curl -i` output. Interim responses come first, each with a
/// header block of its own (`100 Continue`, a proxy's `200 Connection
/// established`); the first block that is neither belongs to the response,
/// and everything after it is the body — whatever the body looks like.
fn parse_http_output(raw: &[u8]) -> Result<HttpResponse> {
    let mut rest = raw;
    loop {
        if !rest.starts_with(b"HTTP/") {
            bail!("curl returned no HTTP response headers");
        }
        // The blank line that ends the block, whichever line ending comes
        // first.
        let (end, skip) = [(find(rest, b"\r\n\r\n"), 4), (find(rest, b"\n\n"), 2)]
            .into_iter()
            .filter_map(|(at, skip)| at.map(|at| (at, skip)))
            .min()
            .unwrap_or((rest.len(), 0));
        let head = String::from_utf8_lossy(&rest[..end]);
        rest = &rest[end + skip..];

        let mut lines = head.lines();
        let status_line = lines.next().unwrap_or_default();
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .context("curl returned a malformed HTTP status line")?;
        let interim = (100..200).contains(&status)
            || status_line
                .to_ascii_lowercase()
                .ends_with("connection established");
        if interim && rest.starts_with(b"HTTP/") {
            continue;
        }
        let etag = lines.find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("etag")
                .then(|| crate::revision::clean_etag(value))
        });
        return Ok(HttpResponse {
            status,
            etag,
            body: rest.to_vec(),
        });
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn rfind(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[allow(unused_imports)]
    use std::path::Path;

    /// `shell` may name a shell that takes the script as an argument of its
    /// own (`busybox sh -c …`), so the command line is split, not assumed.
    #[cfg(unix)]
    fn shell_command(shell: &str, script: &str) -> Command {
        let mut words = shell.split_whitespace();
        let mut cmd = Command::new(words.next().unwrap());
        cmd.args(words).arg("-c").arg(script);
        cmd
    }

    #[cfg(unix)]
    fn run_in(shell: &str, script: &str) -> std::io::Result<std::process::Output> {
        shell_command(shell, script).output()
    }

    /// The POSIX shells there are here.
    #[cfg(unix)]
    fn shells() -> Vec<&'static str> {
        let shells: Vec<&str> = ["sh", "bash", "dash", "zsh", "ksh", "mksh", "ash", "busybox sh"]
            .into_iter()
            .filter(|shell| run_in(shell, "exit 0").is_ok_and(|o| o.status.success()))
            .collect();
        assert!(!shells.is_empty(), "no POSIX shell to test with");
        shells
    }

    #[cfg(unix)]
    fn spawn_in(shell: &str, script: &str) -> std::io::Result<std::process::Child> {
        shell_command(shell, script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    }

    /// A path where nothing is answers with its own exit status; everything
    /// else that goes wrong is `cat`'s failure and must stay one. Run for
    /// real, against every shape a remote path can have — the script is
    /// what the remote executes, and a string comparison would not notice
    /// it doing something else.
    #[test]
    #[cfg(unix)]
    fn read_command_tells_a_path_that_holds_nothing_from_a_failing_cat() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name).display().to_string();
        std::fs::write(dir.path().join("tasks.json"), "[]").unwrap();
        std::os::unix::fs::symlink(dir.path().join("gone.json"), dir.path().join("dangling.json"))
            .unwrap();
        std::fs::create_dir(dir.path().join("a dir")).unwrap();

        let run = |path: &str| {
            let fence = fence();
            let out = Command::new("sh")
                .arg("-c")
                .arg(ssh_read_command(path, &fence))
                .output()
                .unwrap();
            let content = between_fences(&out.stdout, &fence)
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                .unwrap_or_default();
            (out.status.code(), content)
        };

        assert_eq!(run(&at("tasks.json")), (Some(0), "[]".to_string()));
        // Nothing there, and a directory that could have held it.
        assert_eq!(run(&at("none.json")).0, Some(NO_SUCH_PATH));
        assert_eq!(run(&at("with spaces/none.json")).0, Some(NO_SUCH_PATH));
        assert_eq!(run("relative.json").0, Some(NO_SUCH_PATH));
        // Something is there, and `cat` says what is wrong with it.
        assert_eq!(run(&at("dangling.json")).0, Some(1));
        assert_eq!(run(&at("a dir")).0, Some(1));
        // A quote in the path survives the trip through two shells.
        std::fs::write(dir.path().join("it's here.json"), "[1]").unwrap();
        assert_eq!(run(&at("it's here.json")), (Some(0), "[1]".to_string()));

        let cmd = ssh_read_command("/srv/tasks.json", "--fence--");
        assert!(cmd.starts_with("sh -c "), "{cmd}");
        assert!(!cmd.contains("|| true"));
    }

    /// REVIEW №181: whatever the remote login shell prints of its own — a
    /// banner, an `echo` in an rc file — is not the database. Run for real:
    /// a shell that talks before and after the command, and a file that
    /// contains the fence itself.
    #[test]
    #[cfg(unix)]
    fn a_chatty_remote_shell_stays_out_of_the_file_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.txt");
        let fence = fence();
        std::fs::write(&path, format!("real task\n{fence} in the text\nsecond")).unwrap();

        let out = Command::new("sh")
            .arg("-c")
            .arg(format!(
                "echo 'Welcome to vps!'; {}; echo 'Bye'",
                ssh_read_command(&path.display().to_string(), &fence)
            ))
            .output()
            .unwrap();

        let content = between_fences(&out.stdout, &fence).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&content),
            format!("real task\n{fence} in the text\nsecond")
        );
    }

    /// A remote that never ran the script at all (no `sh`, a shell that
    /// rejected the line) is an error that shows what did come back — not
    /// an empty database.
    #[test]
    fn a_missing_fence_is_an_error_that_shows_what_came_back() {
        let err = between_fences(b"Welcome to vps!\r\n", "--fence--").unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("Welcome to vps!"), "{text}");
        assert!(between_fences(b"", "--fence--").is_err());
        assert_eq!(between_fences(b"--fence--[]--fence--", "--fence--").unwrap(), b"[]");
        // A file that is empty, and one that is nothing but a fence.
        assert_eq!(between_fences(b"--fence----fence--", "--fence--").unwrap(), b"");
        assert_eq!(
            between_fences(b"--fence----fence----fence--", "--fence--").unwrap(),
            b"--fence--"
        );
    }

    /// REVIEW №25, №53, №180, and the ssh half of №19: what the write
    /// script does, run for real under every shell that could be the login
    /// shell on the other side. A string comparison would not notice it
    /// doing something else.
    #[test]
    #[cfg(unix)]
    fn the_write_script_replaces_only_what_it_wrote_whole() {
        use std::os::unix::fs::PermissionsExt;

        // REVIEW №25: a remote path that starts with a dash is a name, not
        // an option — `mv`/`rm`/`cp` used to refuse it and leave a temp
        // file behind on every single save.
        let dashes = tempfile::tempdir().unwrap();
        let odd = dashes.path().join("-odd.json").display().to_string();
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(ssh_write_command(&odd, 3, true))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"[1]").unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", stderr_of(&out));
        assert_eq!(std::fs::read_to_string(&odd).unwrap(), "[1]");
        let leftovers: Vec<_> = std::fs::read_dir(dashes.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let fence = fence();
        let read = Command::new("sh")
            .arg("-c")
            .arg(ssh_read_command(&odd, &fence))
            .output()
            .unwrap();
        assert_eq!(between_fences(&read.stdout, &fence).unwrap(), b"[1]");

        for shell in shells() {
            let dir = tempfile::tempdir().unwrap();
            let at = |name: &str| dir.path().join(name).display().to_string();
            let write = |path: &str, data: &str, backup: bool| {
                let mut child = spawn_in(shell, &ssh_write_command(path, data.len(), backup))
                    .unwrap();
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(data.as_bytes())
                    .unwrap();
                child.wait_with_output().unwrap()
            };

            // A new database, in a directory that is not there yet.
            let fresh = at("deep/nested/tasks.json");
            assert!(write(&fresh, "[1]", true).status.success(), "{shell}");
            assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "[1]");

            // A save keeps what it replaces, and leaves no temp behind.
            assert!(write(&fresh, "[2]", true).status.success(), "{shell}");
            assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "[2]");
            assert_eq!(
                std::fs::read_to_string(format!("{fresh}.backup")).unwrap(),
                "[1]"
            );
            let mut left: Vec<_> = std::fs::read_dir(dir.path().join("deep/nested"))
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            left.sort();
            assert_eq!(left, ["tasks.json", "tasks.json.backup"], "{shell}");

            // A file that holds nothing is no list to go back to: an empty one
            // in Markdown, or what a full disk has left.
            std::fs::write(&fresh, "").unwrap();
            assert!(write(&fresh, "[3]", true).status.success(), "{shell}");
            assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "[3]");
            let backup = std::fs::read_to_string(format!("{fresh}.backup")).unwrap();
            assert_eq!(backup, "[1]", "{shell}");

            // Without the backup flag, no copy is made.
            let plain = at("plain.json");
            write(&plain, "[1]", false);
            write(&plain, "[2]", false);
            assert!(!Path::new(&format!("{plain}.backup")).exists(), "{shell}");

            // REVIEW №53: a stream that ends early replaces nothing, says
            // how much arrived, and takes its temp file with it.
            let short = at("short.json");
            std::fs::write(&short, "[1]").unwrap();
            // Announce 99 bytes and send three: what a rusk killed
            // mid-stream leaves the remote `cat` with.
            let mut child = spawn_in(shell, &ssh_write_command(&short, 99, false)).unwrap();
            child.stdin.take().unwrap().write_all(b"[9]").unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(!out.status.success(), "{shell}");
            assert!(stderr_of(&out).contains("of 99 bytes"), "{shell}: {:?}", stderr_of(&out));
            assert_eq!(std::fs::read_to_string(&short).unwrap(), "[1]");
            let leftovers: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".tmp"))
                .collect();
            assert!(leftovers.is_empty(), "{shell}: {leftovers:?}");

            // Taken for a stuck one by a rusk on the remote, which removed
            // its temp file while the data was on its way.
            let slow = at("slow.json");
            std::fs::write(&slow, "[1]").unwrap();
            let mut child = spawn_in(shell, &ssh_write_command(&slow, 3, false)).unwrap();
            std::fs::remove_file(temp_file_in(dir.path())).unwrap();
            child.stdin.take().unwrap().write_all(b"[9]").unwrap();
            let out = child.wait_with_output().unwrap();
            assert_eq!(out.status.code(), Some(OVERTAKEN), "{shell}: {}", stderr_of(&out));
            assert_eq!(std::fs::read_to_string(&slow).unwrap(), "[1]");

            // REVIEW №25: a directory in place of the database is named.
            let isdir = at("isdir.json");
            std::fs::create_dir(&isdir).unwrap();
            let out = write(&isdir, "[1]", false);
            assert!(!out.status.success(), "{shell}");
            assert!(stderr_of(&out).contains("is a directory"), "{shell}");
            assert_eq!(std::fs::read_dir(&isdir).unwrap().count(), 0, "{shell}");

            // REVIEW №19 (the ssh half): a symbolic link is followed, not
            // replaced — relative and absolute alike.
            for (link, target) in [("rel.json", "target.json"), ("abs.json", &at("target.json"))] {
                std::fs::write(at("target.json"), "[0]").unwrap();
                let link = at(link);
                let _ = std::fs::remove_file(&link);
                std::os::unix::fs::symlink(target, &link).unwrap();
                assert!(write(&link, "[7]", false).status.success(), "{shell}");
                assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink(), "{shell}");
                assert_eq!(std::fs::read_to_string(at("target.json")).unwrap(), "[7]");
            }

            // A destination nobody may write to fails, and says so.
            let locked = dir.path().join("locked");
            std::fs::create_dir(&locked).unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
            let out = write(&locked.join("t.json").display().to_string(), "[1]", false);
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
            if !out.status.success() {
                assert!(!stderr_of(&out).is_empty(), "{shell}");
            }
        }
    }

    /// The temp file in `dir`, once there is one.
    #[cfg(unix)]
    fn temp_file_in(dir: &Path) -> std::path::PathBuf {
        let started = std::time::Instant::now();
        loop {
            let temp = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|path| path.extension().is_some_and(|ext| ext == "tmp"));
            if let Some(temp) = temp {
                return temp;
            }
            assert!(started.elapsed().as_secs() < 20, "no temp file was made");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// The database stays as private as it was, as it does in a local save,
    /// and so does what is on its way there. (A new file has the mode that
    /// the umask gives it: a save turned 0600 into 0644.)
    #[test]
    #[cfg(unix)]
    fn the_write_script_keeps_the_mode_of_the_database() {
        use std::os::unix::fs::PermissionsExt;
        let mode_of = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        for (shell, system) in shells().into_iter().flat_map(|shell| SYSTEMS.map(|s| (shell, s))) {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("tasks.json");
            let write = |path: &Path| {
                let command = write_command_on(system, path, true);
                let mut child = spawn_in(shell, &command).unwrap();
                let on_its_way = mode_of(&temp_file_in(path.parent().unwrap()));
                child.stdin.take().unwrap().write_all(b"[2]").unwrap();
                let out = child.wait_with_output().unwrap();
                assert!(out.status.success(), "{shell}: {}", stderr_of(&out));
                // Nothing went wrong that is not worth losing a save.
                assert_eq!(stderr_of(&out), "", "{shell}");
                assert_eq!(std::fs::read_to_string(path).unwrap(), "[2]");
                on_its_way
            };

            // A new database gets what any new file gets.
            let any = dir.path().join("any");
            std::fs::write(&any, "").unwrap();
            write(&db);
            assert_eq!(mode_of(&db), mode_of(&any), "{shell}");

            // The last one for what `ls` makes of the bits above those a
            // data file has. (Not every system lets everybody set them.)
            for mode in [0o600, 0o640, 0o666, 0o444, 0o7674] {
                let set = std::fs::set_permissions(&db, std::fs::Permissions::from_mode(mode));
                assert!(set.is_ok() || mode > 0o777, "{mode:o}: {set:?}");
                let before = mode_of(&db) & 0o777;
                let on_its_way = write(&db);
                assert_eq!(mode_of(&db), before, "{shell}: {mode:o} became {:o}", mode_of(&db));
                assert_eq!(on_its_way & 0o777, before, "{shell}: {on_its_way:o}");
                let backup = mode_of(&dir.path().join("tasks.json.backup"));
                assert_eq!(backup & 0o777, before, "{shell}: {backup:o}");
            }

            // The mode of a link says nothing (0777), whether it is the one
            // that is followed or the next.
            let (first, second) = (dir.path().join("first.json"), dir.path().join("second.json"));
            std::os::unix::fs::symlink("second.json", &first).unwrap();
            std::os::unix::fs::symlink("tasks.json", &second).unwrap();
            std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o600)).unwrap();
            write(&first);
            assert_eq!(mode_of(&first), 0o600, "{shell}");
            assert!(std::fs::symlink_metadata(&first).unwrap().is_symlink(), "{shell}");
        }
    }

    /// `rusk sync push --force` replaces a file that does not read at all, one
    /// that the login may not read too: the new one has its mode, and what
    /// has arrived was counted by reading it.
    #[test]
    #[cfg(unix)]
    fn the_write_script_replaces_what_it_cannot_read() {
        use std::os::unix::fs::PermissionsExt;
        for (shell, mode) in shells().into_iter().flat_map(|shell| [0o000, 0o200].map(|m| (shell, m))) {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("tasks.json");
            std::fs::write(&db, "[1]").unwrap();
            std::fs::set_permissions(&db, std::fs::Permissions::from_mode(mode)).unwrap();
            let save = |len: usize| {
                let command = ssh_write_command(&db.display().to_string(), len, false);
                let mut child = shell_command(shell, &command)
                    .env("BLOCK_SIZE", "1M")
                    .stdin(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                let _ = child.stdin.take().unwrap().write_all(b"[2]");
                child.wait_with_output().unwrap()
            };
            let out = save(99);
            assert!(stderr_of(&out).contains("only 3 of 99 bytes"), "{shell}: {}", stderr_of(&out));
            let out = save(3);
            assert!(out.status.success(), "{shell}, {mode:o}: {}", stderr_of(&out));
            assert_eq!(std::fs::metadata(&db).unwrap().permissions().mode() & 0o777, mode, "{shell}");
            std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(std::fs::read_to_string(&db).unwrap(), "[2]", "{shell}, {mode:o}");
            assert_eq!(crate::atomic::tests::names_in(dir.path()), ["tasks.json"], "{shell}");
        }
    }

    /// What the write script tells apart: a system that has a name for an
    /// open file, as Linux does, and one that has none.
    #[cfg(unix)]
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum System {
        AsItIs,
        WithoutProc,
        /// An open file is shown without the rights it was not opened for.
        LikeMacOs,
    }

    #[cfg(unix)]
    const SYSTEMS: [System; 3] = [System::AsItIs, System::WithoutProc, System::LikeMacOs];

    /// The command that writes three bytes.
    #[cfg(unix)]
    fn write_command_on(system: System, path: &Path, backup: bool) -> String {
        let command = ssh_write_command(&path.display().to_string(), 3, backup);
        assert!(command.contains("/proc/self/fd/") && command.contains("/dev/fd/"));
        match system {
            System::AsItIs => command,
            System::WithoutProc => {
                command.replace("/proc/self/fd/", "/no/such/fd/").replace("/dev/fd/", "/no/such/fd/")
            }
            System::LikeMacOs => {
                let ls = "ls() { case $* in */dev/fd/0) command ls \"$@\" | tr w - ;; *) command ls \"$@\" ;; esac; }; ";
                let start = "sh -c '";
                assert!(command.starts_with(start));
                command.replacen(start, &format!("{start}{ls}"), 1).replace("/proc/self/fd/", "/no/such/fd/")
            }
        }
    }

    /// Whoever may write to the directory of the database can put a link in
    /// place of any file there, and the login may be root: the file behind
    /// the link must keep its mode (and its owner) and what it holds.
    #[test]
    #[cfg(unix)]
    fn the_write_script_does_not_reach_through_a_planted_link() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let set_mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        for (shell, system) in shells().into_iter().flat_map(|shell| SYSTEMS.map(|s| (shell, s))) {
            let elsewhere = tempfile::tempdir().unwrap();
            let victim = elsewhere.path().join("shadow");
            std::fs::write(&victim, "[v]").unwrap();
            set_mode(&victim, 0o600);
            let is_untouched = |when: &str| {
                let mode = std::fs::metadata(&victim).unwrap().permissions().mode() & 0o7777;
                assert_eq!(mode, 0o600, "{shell}, {system:?}, {when}: {mode:o}");
                assert_eq!(std::fs::read_to_string(&victim).unwrap(), "[v]", "{shell}, {when}");
            };
            let dir = tempfile::tempdir().unwrap();
            // Everybody's.
            set_mode(dir.path(), 0o777);
            let db = dir.path().join("tasks.json");
            std::fs::write(&db, "[1]").unwrap();
            set_mode(&db, 0o666);

            // In place of the temp file, while the data is on its way.
            let mut child = spawn_in(shell, &write_command_on(system, &db, false)).unwrap();
            let temp = temp_file_in(dir.path());
            std::fs::remove_file(&temp).unwrap();
            symlink(&victim, &temp).unwrap();
            child.stdin.take().unwrap().write_all(b"[2]").unwrap();
            child.wait_with_output().unwrap();
            is_untouched("a swapped temp file");

            // Before it is made: `ps` shows its name.
            let _ = std::fs::remove_file(&db);
            std::fs::write(&db, "[1]").unwrap();
            let command = write_command_on(system, &db, false);
            let at = command.rfind(".unlocked.tmp").unwrap();
            let temp = format!("tasks.json.{}.unlocked.tmp", &command[at - 16..at]);
            symlink(&victim, dir.path().join(&temp)).unwrap();
            let mut child = spawn_in(shell, &command).unwrap();
            let _ = child.stdin.take().unwrap().write_all(b"[2]");
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "{shell}: {}", stderr_of(&out));
            is_untouched("a planted temp file");
            assert_eq!(std::fs::read_to_string(&db).unwrap(), "[2]", "{shell}");
            std::fs::write(&db, "[1]").unwrap();

            // In place of the `.backup`, which is replaced.
            let backup = dir.path().join("tasks.json.backup");
            symlink(&victim, &backup).unwrap();
            let mut child = spawn_in(shell, &write_command_on(system, &db, true)).unwrap();
            child.stdin.take().unwrap().write_all(b"[2]").unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "{shell}: {}", stderr_of(&out));
            is_untouched("a planted backup");
            assert!(!std::fs::symlink_metadata(&backup).unwrap().is_symlink(), "{shell}");
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), "[1]", "{shell}");
            assert_eq!(std::fs::read_to_string(&db).unwrap(), "[2]", "{shell}");
            assert_eq!(crate::atomic::tests::names_in(dir.path()).len(), 2, "{shell}");
        }
    }

    /// What is no regular file is not written into: `set -C` opens it. Here
    /// a FIFO, which would hold up the save until somebody reads it.
    #[test]
    #[cfg(unix)]
    fn the_write_script_does_not_open_a_planted_fifo() {
        use std::os::unix::fs::symlink;
        for system in SYSTEMS {
            let elsewhere = tempfile::tempdir().unwrap();
            let fifo = elsewhere.path().join("fifo");
            crate::atomic::tests::make_fifo(&fifo);
            // A reader, so that whoever opens it to write does not wait.
            let mut reader = {
                use std::os::unix::fs::OpenOptionsExt;
                let mut options = std::fs::OpenOptions::new();
                options.read(true).custom_flags(libc::O_NONBLOCK).open(&fifo).unwrap()
            };
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("tasks.json");
            std::fs::write(&db, "[1]").unwrap();
            let command = write_command_on(system, &db, true);
            let at = command.rfind(".unlocked.tmp").unwrap();
            let id = &command[at - 16..at];
            for name in [format!("tasks.json.{id}.unlocked.tmp"), "tasks.json.backup".to_string()] {
                symlink(&fifo, dir.path().join(name)).unwrap();
            }
            let mut child = spawn_in("sh", &command).unwrap();
            child.stdin.take().unwrap().write_all(b"[2]").unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "{system:?}: {}", stderr_of(&out));
            assert_eq!(stderr_of(&out), "", "{system:?}");
            let mut got = Vec::new();
            let _ = reader.read_to_end(&mut got);
            assert!(got.is_empty(), "{system:?}: {got:?}");
            assert_eq!(std::fs::read_to_string(&db).unwrap(), "[2]");
            assert_eq!(std::fs::read_to_string(dir.path().join("tasks.json.backup")).unwrap(), "[1]");
            assert_eq!(crate::atomic::tests::names_in(dir.path()).len(), 2, "{system:?}");
        }
    }

    /// A link in place of the database that somebody else has put there is
    /// not followed. (Nobody can make a link of another user's here, so it
    /// is the login that is told to be another one.)
    #[test]
    #[cfg(unix)]
    fn the_write_script_follows_no_link_of_another_user() {
        use std::os::unix::fs::{MetadataExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("shadow");
        std::fs::write(&victim, "[v]").unwrap();
        let db = dir.path().join("tasks.json");
        symlink(&victim, &db).unwrap();
        if std::fs::symlink_metadata(&db).unwrap().uid() == 0 {
            eprintln!("skipping: running as root, whose links are followed");
            return;
        }
        for shell in shells() {
            let command = write_command_on(System::AsItIs, &db, true);
            let as_another = command.replace("me=$(id -u)", "me=4294967");
            assert_ne!(command, as_another);
            let mut child = spawn_in(shell, &as_another).unwrap();
            let _ = child.stdin.take().unwrap().write_all(b"[2]");
            let out = child.wait_with_output().unwrap();
            assert_eq!(out.status.code(), Some(25), "{shell}: {}", stderr_of(&out));
            assert!(stderr_of(&out).contains("belongs to another user"), "{}", stderr_of(&out));
            assert_eq!(std::fs::read_to_string(&victim).unwrap(), "[v]", "{shell}");
            assert_eq!(crate::atomic::tests::names_in(dir.path()).len(), 2, "{shell}");
        }
    }

    /// Nor is the `.backup` copied from behind one that was put there after
    /// the script had looked at the database, while the data was on its way:
    /// it would be in a directory of whoever did that, in the mode of a file
    /// that only its own directory kept private. What was read has to be the
    /// database by its name too. (The login is told to be another one, as
    /// above.)
    #[test]
    #[cfg(unix)]
    fn the_backup_is_no_copy_of_what_was_swapped_in() {
        use std::os::unix::fs::{MetadataExt, symlink};
        if tempfile::tempdir().unwrap().path().metadata().unwrap().uid() == 0 {
            eprintln!("skipping: running as root, whose links are followed");
            return;
        }
        for (shell, system) in shells().into_iter().flat_map(|shell| SYSTEMS.map(|s| (shell, s))) {
            let elsewhere = tempfile::tempdir().unwrap();
            let victim = elsewhere.path().join("notes");
            std::fs::write(&victim, "[v]").unwrap();
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("tasks.json");
            let backup = dir.path().join("tasks.json.backup");
            std::fs::write(&backup, "[0]").unwrap();
            let command = write_command_on(system, &db, true).replace("me=$(id -u)", "me=4294967");
            let save = |swapped: bool| {
                std::fs::write(&db, "[1]").unwrap();
                let mut child = spawn_in(shell, &command).unwrap();
                temp_file_in(dir.path());
                if swapped {
                    std::fs::remove_file(&db).unwrap();
                    symlink(&victim, &db).unwrap();
                }
                child.stdin.take().unwrap().write_all(b"[2]").unwrap();
                let out = child.wait_with_output().unwrap();
                assert!(out.status.success(), "{shell}, {system:?}: {}", stderr_of(&out));
                assert_eq!(std::fs::read_to_string(&db).unwrap(), "[2]", "{shell}, {system:?}");
                assert_eq!(crate::atomic::tests::names_in(dir.path()).len(), 2, "{shell}, {system:?}");
                stderr_of(&out)
            };
            let said = save(true);
            assert!(said.contains("could not keep"), "{shell}, {system:?}: {said}");
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), "[0]", "{shell}, {system:?}");
            assert_eq!(std::fs::read_to_string(&victim).unwrap(), "[v]", "{shell}, {system:?}");

            assert_eq!(save(false), "", "{shell}, {system:?}");
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), "[1]", "{shell}, {system:?}");
        }
    }

    /// A mount that knows no owners or modes shows no directory as the
    /// login's own: a save works there as well.
    #[test]
    #[cfg(unix)]
    fn the_write_script_works_where_no_directory_is_private() {
        use std::os::unix::fs::MetadataExt;
        for system in SYSTEMS {
            let dir = tempfile::tempdir().unwrap();
            if dir.path().metadata().unwrap().uid() == 0 {
                eprintln!("skipping: running as root, who is refused where nothing tells what file is open");
                return;
            }
            let db = dir.path().join("tasks.json");
            std::fs::write(&db, "[1]").unwrap();
            let command = write_command_on(system, &db, true);
            let nowhere = command.replace("d????-??-*", "nothing");
            assert_ne!(command, nowhere);
            let mut child = spawn_in("sh", &nowhere).unwrap();
            child.stdin.take().unwrap().write_all(b"[2]").unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "{system:?}: {}", stderr_of(&out));
            assert_eq!(stderr_of(&out), "", "{system:?}");
            assert_eq!(std::fs::read_to_string(&db).unwrap(), "[2]");
            assert_eq!(std::fs::read_to_string(dir.path().join("tasks.json.backup")).unwrap(), "[1]");
            assert_eq!(crate::atomic::tests::names_in(dir.path()).len(), 2, "{system:?}");
        }
    }

    /// Where the files are shown as another user's (NTFS, vfat, a share) nobody
    /// can set a mode, and Solaris does not remove the directory a shell is in.
    /// Every save failed on the first, and left a directory on both.
    #[test]
    #[cfg(unix)]
    fn the_write_script_asks_the_system_for_no_more_than_it_gives() {
        use std::os::unix::fs::PermissionsExt;
        let tools = tempfile::tempdir().unwrap();
        for (name, script) in [
            ("mkdir", "case $1 in -m) shift 2; mkdir \"$@\"; echo no mode >&2; exit 1 ;; esac; exec mkdir \"$@\""),
            ("chmod", "echo no mode >&2; exit 1"),
            (
                "rmdir",
                "for dir; do :; done; test \"$(cd -P -- \"$dir\" && pwd -P)\" != \"$(pwd -P)\" || exit 1; \
                 exec rmdir \"$@\"",
            ),
        ] {
            let path = tools.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\nPATH=${{PATH#*:}}\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = format!("{}:{}", tools.path().display(), std::env::var("PATH").unwrap());
        for (shell, system) in shells().into_iter().flat_map(|shell| SYSTEMS.map(|s| (shell, s))) {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("tasks.json");
            std::fs::write(&db, "[1]").unwrap();
            let mut child = shell_command(shell, &write_command_on(system, &db, true))
                .env("PATH", &path)
                .stdin(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let _ = child.stdin.take().unwrap().write_all(b"[2]");
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "{shell}, {system:?}: {}", stderr_of(&out));
            assert_eq!(stderr_of(&out), "", "{shell}, {system:?}");
            assert_eq!(std::fs::read_to_string(&db).unwrap(), "[2]");
            let names = crate::atomic::tests::names_in(dir.path());
            assert_eq!(names, ["tasks.json", "tasks.json.backup"], "{shell}, {system:?}");
        }
    }

    /// A directory nobody may search cannot say whether the file is there,
    /// so `cat` gets to fail instead of the read passing as "not there".
    #[test]
    #[cfg(unix)]
    fn a_directory_that_cannot_be_searched_is_no_missing_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        let path = locked.join("tasks.json").display().to_string();
        std::fs::write(locked.join("tasks.json"), "[]").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable_anyway = std::fs::read(locked.join("tasks.json")).is_ok();

        let out = Command::new("sh")
            .arg("-c")
            .arg(ssh_read_command(&path, "--fence--"))
            .output()
            .unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

        if readable_anyway {
            eprintln!("skipping: running as a user that ignores file modes (root?)");
            return;
        }
        assert_eq!(out.status.code(), Some(1), "must not answer 'not there'");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("ermission"),
            "{:?}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// REVIEW №103: the Bearer token was on curl's command line, readable
    /// by every local user; it goes in a private file now.
    #[test]
    fn a_header_file_is_private_and_goes_away() {
        let file = HeaderFile::new(&["Authorization: Bearer s3cret".to_string()]).unwrap();
        let path = file.0.clone();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Authorization: Bearer s3cret\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{mode:o}");
        }
        assert!(file.arg().to_string_lossy().starts_with('@'));
        drop(file);
        assert!(!path.exists());
        assert!(HeaderFile::new(&["Authorization: Bearer a\nX-Evil: 1".to_string()]).is_err());
    }

    /// Review of R28: a token and the URL's credentials together — a proxy
    /// that asks for basic authentication in front of a server with a
    /// token — both reach where they are asked for.
    #[test]
    fn a_token_and_credentials_go_together() {
        let auth = |token: Option<&str>, basic: Option<&[u8]>| Auth {
            token: token.map(str::to_string),
            basic: basic.map(<[u8]>::to_vec),
        };
        assert_eq!(auth(Some("t"), None).headers(), ["Authorization: Bearer t"]);
        assert_eq!(auth(None, Some(b"u:p")).headers(), ["Authorization: Basic dTpw"]);
        assert_eq!(
            auth(Some("t"), Some(b"u:p")).headers(),
            ["Authorization: Basic dTpw", "Cookie: rusk_token=t"]
        );
        assert!(auth(None, None).headers().is_empty());
        let shown = format!("{:?}", auth(Some("t0ken"), Some(b"u:pw")));
        assert!(!shown.contains("t0ken") && !shown.contains("pw"), "{shown}");
    }

    /// Review of R21: a Ctrl+C while curl ran left the file with the token.
    #[test]
    fn a_header_file_left_behind_goes_with_the_next_request() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("rusk-header-0000000000000001");
        let fresh = dir.path().join("rusk-header-0000000000000002");
        let other = dir.path().join("notes.txt");
        for path in [&old, &fresh, &other] {
            std::fs::write(path, "Authorization: Bearer s3cret\n").unwrap();
        }
        let long_ago = std::time::SystemTime::now() - 2 * STALE_HEADER_FILE;
        for path in [&old, &other] {
            std::fs::File::options().write(true).open(path).unwrap().set_modified(long_ago).unwrap();
        }
        HeaderFile::sweep(dir.path());
        assert!(!old.exists());
        assert!(fresh.exists() && other.exists());
    }

    /// The request was sent and no answer came: a save may have been made,
    /// and whoever takes it for failed makes it twice.
    #[test]
    fn a_change_that_got_no_answer_may_have_been_made() {
        if Command::new("curl").arg("--version").output().is_err() {
            eprintln!("skipping: no curl");
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api/tasks", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut client in listener.incoming().flatten() {
                let (mut request, mut chunk) = (Vec::new(), [0; 1024]);
                // To the end of the head, or of the body.
                while !request.ends_with(b"\r\n\r\n") && !request.ends_with(b"[]") {
                    match client.read(&mut chunk) {
                        Ok(n) if n > 0 => request.extend_from_slice(&chunk[..n]),
                        _ => break,
                    }
                }
            }
        });
        let error = |method, body| {
            http_request(&url, method, &Auth::default(), body, None).unwrap_err().to_string()
        };
        let put = error(Some("PUT"), Some(&b"[]"[..]));
        assert!(put.contains("curl failed") && put.contains("may still have gone through"), "{put}");
        let get = error(None, None);
        assert!(get.contains("curl failed") && !get.contains("gone through"), "{get}");
    }

    /// A request to `rusk serve` that has had its time sends nothing to the
    /// database behind it: the client would make the change again.
    #[test]
    fn nothing_is_sent_past_the_deadline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/api/tasks", listener.local_addr().unwrap());
        crate::lock::until(std::time::Instant::now(), || {
            let auth = Auth::default();
            let errors = [
                http_request(&url, None, &auth, None, None).unwrap_err(),
                http_request(&url, Some("PUT"), &auth, Some(b"[]"), None).unwrap_err(),
                ssh_read_file("nobody@host.invalid", "/tasks.json").unwrap_err(),
                ssh_write_file("nobody@host.invalid", "/tasks.json", b"[]", true).unwrap_err(),
            ];
            for error in errors {
                assert!(error.downcast_ref::<NotBegun>().is_some_and(|e| e.busy), "{error:#}");
            }
        });
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }

    /// Nothing but digits, in every locale, and no 0.
    #[test]
    fn curl_is_told_whole_seconds() {
        assert_eq!(max_time(None), MOST_SECONDS);
        for (left, told) in [(30_000, "30"), (29_999, "29"), (10, "1")] {
            assert_eq!(max_time(Some(Duration::from_millis(left))), told);
        }
    }

    /// The server behind a `rusk serve` is told what is left of the time.
    #[test]
    fn a_request_says_how_long_it_may_wait() {
        if Command::new("curl").arg("--version").output().is_err() {
            eprintln!("skipping: no curl");
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api/tasks", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            [(); 2].map(|()| {
                let (mut client, _) = listener.accept().unwrap();
                let (mut request, mut chunk) = (Vec::new(), [0; 1024]);
                while !request.ends_with(b"\r\n\r\n") {
                    let n = client.read(&mut chunk).unwrap();
                    assert!(n > 0, "a request that ends early");
                    request.extend_from_slice(&chunk[..n]);
                }
                client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]").unwrap();
                String::from_utf8(request).unwrap()
            })
        });
        let get = || http_request(&url, None, &Auth::default(), None, None).unwrap();
        crate::lock::until(std::time::Instant::now() + Duration::from_secs(15), get);
        get();
        let [within, without] = server.join().unwrap();
        let wait = within.lines().find_map(|line| line.strip_prefix("X-Rusk-Wait: ")).unwrap();
        assert!((5_000..=15_000).contains(&wait.parse::<u32>().unwrap()), "{wait}");
        assert!(!without.contains(crate::WAIT_HEADER), "{without}");
    }

    /// A tool that does not end in the time it has is stopped, and neither
    /// what it left behind nor data it never took is waited for.
    #[test]
    #[cfg(unix)]
    fn a_tool_that_takes_too_long_is_stopped() {
        let data = vec![b'x'; 1 << 20];
        for script in ["exec sleep 30", "sleep 30; true"] {
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(script);
            let started = std::time::Instant::now();
            let time = Some(Duration::from_millis(100));
            let error = spawn_tool(cmd, Some(&data), "ssh", Answer::Nothing, time).unwrap_err();
            assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
            assert!(error.is::<TookTooLong>(), "{error:#}");
        }
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("cat; echo done");
        let time = Some(Duration::from_secs(20));
        let out = spawn_tool(cmd, Some(b"[1] "), "sh", Answer::TaskList, time).unwrap();
        assert_eq!(out.stdout, b"[1] done\n");
    }

    /// A wrapper script may leave something behind that holds the pipes it was
    /// given. It was waited for until it ended, by a server with a deadline too.
    #[test]
    #[cfg(unix)]
    fn what_a_tool_leaves_behind_is_not_waited_for() {
        let data = vec![b'x'; 1 << 20];
        let run = |script: &str, stdin: Option<&[u8]>, time: Option<u64>| {
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(script);
            let started = Instant::now();
            let out = spawn_tool(cmd, stdin, "ssh", Answer::TaskList, time.map(Duration::from_millis));
            assert!(started.elapsed() < Duration::from_secs(10), "{script}: {:?}", started.elapsed());
            out
        };
        let kill = |pid: &[u8]| {
            let pid = String::from_utf8_lossy(pid).trim().parse().unwrap();
            // SAFETY: a `sleep` that the script above has started.
            assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
        };
        // Its stderr, with a deadline and without one: what it said is there.
        for time in [None, Some(20_000)] {
            let out = run("sleep 30 >/dev/null & echo said >&2; echo $!", None, time).unwrap();
            kill(&out.stdout);
            assert!(out.status.success());
            assert_eq!(out.stderr, b"said\n");
        }
        // Its stdin, which nobody reads to the end. (By another name: dash gives
        // what runs in the background /dev/null for descriptor 0 first.)
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let script = format!("exec 3<&0; sleep 30 <&3 >/dev/null 2>&1 & echo $! > '{}'", pid.display());
        let error = run(&script, Some(&data), None).unwrap_err();
        kill(&std::fs::read(&pid).unwrap());
        assert_eq!(format!("{error:#}"), "failed to stream data to ssh");
        // And a tool that has nothing more to say, but does not end.
        let error = run("echo done; exec >&- sleep 30", None, Some(300)).unwrap_err();
        assert!(error.is::<TookTooLong>(), "{error:#}");
    }

    #[test]
    fn curl_output_is_split_into_status_etag_and_body() {
        let res = parse_http_output(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"0123abcd\"\r\n\r\n[]",
        )
        .unwrap();
        assert_eq!((res.status, res.etag.as_deref()), (200, Some("0123abcd")));
        assert_eq!(res.body, b"[]");
        assert!(res.is_success());

        // Interim responses come first; HTTP/2 has no reason phrase; header
        // names are case-insensitive and a proxy may weaken the tag.
        let res = parse_http_output(
            b"HTTP/1.1 100 Continue\r\n\r\nHTTP/2 412 \r\netag: W/\"ff\"\r\n\r\n{\"error\":\"changed\"}",
        )
        .unwrap();
        assert_eq!((res.status, res.etag.as_deref()), (412, Some("ff")));
        assert_eq!(res.error_text(), "changed");
        assert!(!res.is_success());

        // No body, no ETag.
        let res = parse_http_output(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        assert_eq!((res.status, res.etag, res.body.len()), (204, None, 0));

        assert!(parse_http_output(b"").is_err());
        assert!(parse_http_output(b"<html>not http</html>").is_err());

        // A proxy tunnel announces itself before the response.
        let res = parse_http_output(
            b"HTTP/1.1 200 Connection established\r\n\r\nHTTP/1.1 200 OK\r\nETag: \"aa\"\r\n\r\n[]",
        )
        .unwrap();
        assert_eq!((res.status, res.etag.as_deref(), res.body.as_slice()), (200, Some("aa"), &b"[]"[..]));

        // The body is never read as headers, whatever it looks like...
        let res = parse_http_output(
            b"HTTP/1.1 200 OK\r\nETag: \"real\"\r\n\r\nHTTP/1.1 200 OK\r\nETag: \"evil\"\r\n\r\n[]",
        )
        .unwrap();
        assert_eq!(res.etag.as_deref(), Some("real"));
        assert!(res.body.starts_with(b"HTTP/1.1 200 OK"));
        // ...and bare line feeds end a header block as well as CRLF does.
        let res = parse_http_output(b"HTTP/1.0 200 OK\nETag: \"lf\"\n\nline\r\n\r\nmore").unwrap();
        assert_eq!(res.etag.as_deref(), Some("lf"));
        assert_eq!(res.body, b"line\r\n\r\nmore");
    }

    #[test]
    fn shell_quoting() {
        assert_eq!(shell_quote("/plain/path"), "'/plain/path'");
        assert_eq!(shell_quote("with'quote"), r"'with'\''quote'");
        assert_eq!(shell_quote(r"back\slash"), r"'back'\\'slash'");
    }

    /// Whatever shell the login has on the remote, the script gets each path as
    /// it is. Two backslashes were one to fish: it was another file, in silence.
    #[test]
    #[cfg(unix)]
    fn every_login_shell_reads_what_was_quoted() {
        let texts = [
            r"/two\\back.json", r"ends\", r"dir\/t.json", r"\'", r"it\\'s", "it's", r"\n\t", r"\\\\", "'", "''", "",
            "a  b ", "$HOME `id` $(id)", "*?[a-z]{1,2}~", "\"#;&|<>()", "-n", "%s %%", "список 日本",
        ];
        let more = ["fish", "tcsh", "csh", "yash"];
        let more = more.into_iter().filter(|shell| run_in(shell, "exit 0").is_ok_and(|o| o.status.success()));
        for shell in shells().into_iter().chain(more) {
            for text in texts {
                let line = format!("sh -c 'printf %s \"$1\"' rusk {}", shell_quote(text));
                let out = run_in(shell, &line).unwrap();
                assert_eq!(String::from_utf8_lossy(&out.stdout), text, "{shell}: {line}");
            }
        }
    }

    /// SECURITY.md L1: a tool that brings back more than the limit is
    /// stopped where it is — one that never stops on its own, too — and
    /// what it did bring back is not taken for a task list; up to the
    /// limit, it is taken whole.
    #[test]
    #[cfg(unix)]
    fn a_tool_that_brings_back_too_much_is_stopped() {
        let command = |script: &str| {
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(script);
            cmd
        };
        let started = std::time::Instant::now();
        let err =
            spawn_tool_within(command("cat /dev/zero"), None, "cat", Answer::TaskList, 4096, None).unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
        assert_eq!(format!("{err:#}"), "cat brought back more than 4096 bytes: that is no task list");
        assert_eq!(
            format!("{:#}", brought_back_too_much("ssh", MAX_REPLY_BYTES, Answer::TaskList)),
            "ssh brought back more than 64 MiB: that is no task list"
        );
        // A save expects no answer at all (review of R32).
        assert_eq!(
            format!("{:#}", brought_back_too_much("ssh", MAX_REPLY_BYTES, Answer::Nothing)),
            "ssh brought back more than 64 MiB where nothing was expected"
        );

        let out =
            spawn_tool_within(command("head -c 4096 /dev/zero"), None, "head", Answer::TaskList, 4096, None)
                .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout.len(), 4096);
        let err =
            spawn_tool_within(command("head -c 4097 /dev/zero"), None, "head", Answer::TaskList, 4096, None)
                .unwrap_err();
        assert!(format!("{err:#}").contains("more than 4096 bytes"), "{err:#}");

        // A wrapper script around the tool (`; true` keeps the shell from
        // exec-ing the command in its place): the kill reaches the
        // wrapper alone, and the tool under it, left with the pipes,
        // ends on the broken pipe rather than holding the wait for the
        // wrapper's stderr (black-box of R32: `rusk list` never came back
        // over the fake ssh of the tests).
        let started = std::time::Instant::now();
        let err = spawn_tool_within(command("cat /dev/zero; true"), None, "wrapped", Answer::Nothing, 4096, None)
            .unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
        assert!(format!("{err:#}").contains("wrapped brought back more than"), "{err:#}");

        // A leftover that holds stderr without writing anything (a
        // `ProxyCommand` that ignores its closed stdin) does not hold the
        // error either (review of R32).
        let started = std::time::Instant::now();
        let err = spawn_tool_within(
            command("sleep 30 & cat /dev/zero; true"),
            None,
            "wrapped",
            Answer::TaskList,
            4096,
            None,
        )
        .unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
        assert!(format!("{err:#}").contains("wrapped brought back more than"), "{err:#}");

        // Sent data goes in, and the tool's answer comes back as it did.
        let out = spawn_tool_within(command("cat"), Some(b"[1]"), "cat", Answer::TaskList, 4096, None).unwrap();
        assert_eq!(out.stdout, b"[1]");
    }

    /// What a tool says on stderr is kept as it is up to a point, and read
    /// to the end past it — a remote shell that talks without end does not
    /// hold the tool on a full pipe, and the answer arrives — keeping only
    /// what rusk asked the remote to say, which comes last: the reason of
    /// a failed save survives the noise (review of R32), and the message
    /// shows the head and the tail of it, not the megabyte between.
    #[test]
    #[cfg(unix)]
    fn a_tools_complaints_are_kept_up_to_a_point() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(
            "yes complaint | head -c 3000000 >&2; echo 'rusk: the reason' >&2; \
             echo 'not ours' >&2; echo 'rusk: and a warning' >&2; echo answer",
        );
        let out = spawn_tool_within(cmd, None, "sh", Answer::TaskList, 4096, None).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"answer\n");
        let kept = b"rusk: the reason\nrusk: and a warning\n";
        assert_eq!(out.stderr.len() as u64, KEPT_STDERR_BYTES + kept.len() as u64);
        assert!(out.stderr.starts_with(b"complaint\n"));
        assert!(out.stderr.ends_with(kept));
        let shown = stderr_of(&out);
        assert!(shown.len() < SHOWN_STDERR_BYTES + 100, "{}", shown.len());
        assert!(shown.starts_with("complaint\n"), "{shown}");
        assert!(shown.contains("bytes left out"), "{shown}");
        assert!(shown.ends_with("rusk: the reason\nrusk: and a warning"), "{shown}");

        // Short complaints are shown whole; a line too long to be the
        // script's is not kept, and neither is more than a few of them.
        let short = Output {
            status: out.status,
            stdout: Vec::new(),
            stderr: b"  Connection refused\n".to_vec(),
        };
        assert_eq!(stderr_of(&short), "Connection refused");
        let mut noise = format!("rusk: {}\n", "x".repeat(5000)).into_bytes();
        for i in 0..2000 {
            noise.extend_from_slice(format!("rusk: line {i}\n").as_bytes());
        }
        let mut lines = Vec::new();
        remote_says_lines(&mut noise.as_slice(), |line| lines.extend_from_slice(line));
        assert!(lines.starts_with(b"rusk: line 0\n"));
        assert!(lines.len() <= 16 * 1024, "{}", lines.len());
    }
}
