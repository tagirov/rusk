//! Waiting for the terminal: the editor and the questions hear of a key here.

use std::time::Duration;

use anyhow::Result;
use crossterm::event::{self, Event};

/// What came of a wait.
pub(super) enum Came {
    Event(Event),
    Nothing,
    /// The terminal is gone: its window was closed, the connection dropped.
    #[cfg_attr(not(unix), allow(dead_code))]
    HangUp,
}

/// The next event of the terminal, waited for no longer than `timeout`.
///
/// The wait is rusk's own. A read of a terminal that is gone gives no bytes,
/// each time and at once, and crossterm reads on until it has an event: it
/// would never come back. A SIGHUP ends most programs before they see that.
/// None comes when the shell was told to ignore it (`trap '' HUP`), or when
/// the terminal is not the one the program was started from.
pub(super) fn next(timeout: Duration) -> Result<Came> {
    // First what is there: crossterm may have read more than it has given out.
    for wait in [Duration::ZERO, timeout] {
        let Some(left) = wait_for_terminal(wait) else {
            return Ok(Came::HangUp);
        };
        if event::poll(left)? {
            return Ok(Came::Event(event::read()?));
        }
    }
    Ok(Came::Nothing)
}

/// Waits for something to come from the terminal. How long crossterm may wait
/// for it then, or `None` if the terminal is gone.
#[cfg(unix)]
fn wait_for_terminal(timeout: Duration) -> Option<Duration> {
    let mut stdin = libc::pollfd { fd: libc::STDIN_FILENO, events: libc::POLLIN, revents: 0 };
    let millis = timeout.as_millis().try_into().unwrap_or(libc::c_int::MAX);
    // SAFETY: one descriptor, as said.
    let ready = unsafe { libc::poll(&mut stdin, 1, millis) };
    if stdin.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
        return None;
    }
    let interrupted = ready < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted;
    if ready == 0 || interrupted {
        // Nothing, or a signal: that of a new window size is for crossterm.
        return Some(Duration::ZERO);
    }
    // Keys, which crossterm has at once; what it has left unread of a long
    // input comes with the next key only. Or this cannot be told here: not
    // every system polls every terminal.
    Some(timeout)
}

#[cfg(not(unix))]
fn wait_for_terminal(timeout: Duration) -> Option<Duration> {
    Some(timeout)
}
