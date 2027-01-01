//! Low-level terminal control: enter/leave alt-screen, raw-mode teardown,
//! help overlay, and the "discard changes?" confirmation popup.

use anyhow::{Context, Result};
use colored::*;
use crossterm::{
    ExecutableCommand, QueueableCommand,
    cursor::{Hide, MoveTo, Show},
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
        MouseEventKind,
    },
    style::Print,
    terminal::{
        Clear, ClearType, DisableLineWrap, EnableLineWrap, EnterAlternateScreen,
        LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    },
};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::cli::events::{self, Came};
use crate::config::theme;

struct ShowCursorOnDrop;
impl Drop for ShowCursorOnDrop {
    fn drop(&mut self) {
        let _ = std::io::stdout().execute(Show);
    }
}

/// Whether the terminal is currently the editor's: raw mode on, alternate
/// screen up, mouse reported. Read by the panic hook, which has no other
/// way to know, and cleared by whoever puts the terminal back.
static IN_EDITOR: AtomicBool = AtomicBool::new(false);

/// Puts the terminal back the way it was found. Safe to call when it
/// already is: the flag says whether there is anything to undo, so a second
/// call (a panic during teardown, a Drop after an explicit `finish`) writes
/// nothing.
fn restore(stdout: &mut io::Stdout) {
    if !IN_EDITOR.swap(false, Ordering::SeqCst) {
        return;
    }
    stdout.queue(EnableLineWrap).ok();
    stdout.queue(DisableMouseCapture).ok();
    stdout.queue(DisableBracketedPaste).ok();
    stdout.queue(LeaveAlternateScreen).ok();
    stdout.queue(Show).ok();
    stdout.flush().ok();
    disable_raw_mode().ok();
}

/// The terminal, for as long as the editor has it.
///
/// Teardown is not a line at the end of the happy path. A `?` on a render,
/// a panic on a cursor that landed inside a character, a SIGTERM from the
/// window that was closed — each of them used to leave the shell the user
/// comes back to in raw mode, inside the alternate screen, reporting mouse
/// clicks as garbage. The guard owns all three answers: `Drop` for the
/// error paths, a panic hook for the panics (it has to run *before* the
/// message is printed, or the message is printed onto the screen that is
/// about to be torn down), and, on unix, a signal handler that turns a
/// SIGTERM into one more pass through the editor's own loop.
pub(super) struct TerminalGuard {
    #[cfg(unix)]
    signals: signals::Restore,
}

impl TerminalGuard {
    /// Enter the alternate screen + raw mode with mouse capture and no line wrap.
    pub(super) fn enter(stdout: &mut io::Stdout) -> Result<Self> {
        install_panic_hook();
        #[cfg(unix)]
        let signals = signals::watch();
        enable_raw_mode().context("Failed to enable raw mode")?;
        IN_EDITOR.store(true, Ordering::SeqCst);
        let guard = Self {
            #[cfg(unix)]
            signals,
        };
        stdout.queue(EnterAlternateScreen)?;
        stdout.queue(EnableBracketedPaste)?;
        stdout.queue(EnableMouseCapture)?;
        stdout.queue(DisableLineWrap)?;
        stdout.queue(Clear(ClearType::All))?;
        stdout.flush().ok();
        Ok(guard)
    }

    /// Leave the alternate screen and restore normal terminal state. The
    /// guard has nothing left to do afterwards.
    pub(super) fn finish(&mut self, stdout: &mut io::Stdout) {
        #[cfg(unix)]
        self.signals.give_stdin_back();
        restore(stdout);
        #[cfg(unix)]
        self.signals.undo();
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.finish(&mut io::stdout());
    }
}

/// Chains a hook in front of the one already there, once per process. It
/// only acts while [`IN_EDITOR`] says the terminal is the editor's, so it
/// costs nothing to leave installed for the rest of the run.
fn install_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore(&mut io::stdout());
            previous(info);
        }));
    });
}

/// A signal that asked the editor to stop, if one arrived. Taken, not
/// peeked: the caller is the one that acts on it.
#[cfg(unix)]
pub(super) fn caught_signal() -> Option<i32> {
    signals::taken()
}

#[cfg(not(unix))]
pub(super) fn caught_signal() -> Option<i32> {
    None
}

/// Whether such a signal is waiting, without taking it.
#[cfg(unix)]
fn signal_pending() -> bool {
    signals::pending()
}

#[cfg(not(unix))]
fn signal_pending() -> bool {
    false
}

/// The next event, waited for no longer than `timeout`. A terminal that is gone
/// counts as a SIGHUP, whether that one is sent or not.
pub(super) fn next_event(timeout: std::time::Duration) -> Result<Option<Event>> {
    Ok(match events::next(timeout)? {
        Came::Event(event) => Some(event),
        Came::Nothing => None,
        Came::HangUp => {
            #[cfg(unix)]
            signals::catch(libc::SIGHUP);
            None
        }
    })
}

/// The next event — but never past a terminating signal. The editor's own
/// loop is the one place that acts on those (it has the buffer to write
/// out), so an overlay that would otherwise sit in `read()` forever hands
/// control back to it instead. `None` means "a signal is waiting".
///
/// Without this the overlays were worse than before the guard existed: the
/// handler had already replaced the default disposition, so a SIGTERM with
/// the help screen up set a flag nobody read and the process could no
/// longer be killed by anything but SIGKILL.
fn read_event() -> Result<Option<Event>> {
    loop {
        if signal_pending() {
            return Ok(None);
        }
        if let Some(event) = next_event(std::time::Duration::from_millis(200))? {
            return Ok(Some(event));
        }
    }
}

/// The exit a terminating signal asks for, once the editor has put the
/// terminal back and saved what it could.
pub(super) fn exit_after_signal(signum: i32, note: Option<&str>) -> ! {
    if let Some(note) = note {
        crate::errln!("{note}");
    }
    std::process::exit(128 + signum)
}

/// SIGTERM, SIGHUP and SIGQUIT, caught only while the editor is running.
///
/// The handler says which one it was and puts a pipe with nothing in it in
/// the place of stdin. Everything that matters (putting the terminal back,
/// writing the draft) needs allocation and locks, which no signal handler may
/// take: that is for the editor's loop, which wakes up at least twice a
/// second.
///
/// The pipe is there so that it does wake up. A read of a terminal that is
/// gone (its window closed, the connection dropped) gives no bytes, each time
/// and at once, and crossterm reads on until it has an event or is told that
/// there is nothing to read for now. The editor ran on without a terminal, a
/// processor to itself, deaf to a SIGTERM too, and what had been typed last
/// was in no draft. (`events::next` does not let crossterm read such a
/// terminal, but one can go in the middle of a read.)
#[cfg(unix)]
mod signals {
    use std::io::{PipeReader, PipeWriter};
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

    static CAUGHT: AtomicI32 = AtomicI32::new(0);
    /// The descriptor of [`Stdin::silence`]; -1 when there is none.
    static SILENCE: AtomicI32 = AtomicI32::new(-1);
    /// Whether a signal has put that pipe in the place of stdin.
    static SILENCED: AtomicBool = AtomicBool::new(false);

    const WATCHED: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT];

    pub(super) extern "C" fn catch(signum: libc::c_int) {
        CAUGHT.store(signum, Ordering::Relaxed);
        let silence = SILENCE.load(Ordering::Relaxed);
        if silence >= 0 {
            // SAFETY: a signal handler may call `dup2`, and the pipe is open
            // for as long as `SILENCE` names it.
            unsafe { libc::dup2(silence, libc::STDIN_FILENO) };
            SILENCED.store(true, Ordering::Relaxed);
        }
    }

    /// Stdin as the editor found it, and what a signal puts in its place.
    struct Stdin {
        own: OwnedFd,
        /// A pipe nobody writes to, read without waiting.
        silence: PipeReader,
        /// Closed, it would be the end of the pipe that is read.
        _open: PipeWriter,
    }

    impl Stdin {
        fn new() -> std::io::Result<Self> {
            use std::os::fd::AsFd;
            let own = std::io::stdin().as_fd().try_clone_to_owned()?;
            let (silence, _open) = std::io::pipe()?;
            // SAFETY: a flag of a descriptor that lives here.
            if unsafe { libc::fcntl(silence.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(Self { own, silence, _open })
        }
    }

    /// What was in place before the editor took over.
    pub(super) struct Restore {
        handlers: [libc::sighandler_t; WATCHED.len()],
        /// `None` when there are no descriptors to be had. The signals are
        /// heard then for as long as there is a terminal.
        stdin: Option<Stdin>,
    }

    impl Drop for Restore {
        fn drop(&mut self) {
            self.undo();
        }
    }

    impl Restore {
        /// Stdin is the terminal again, for whoever has to put that one
        /// back in order.
        ///
        /// Left alone when no signal has taken it. On macOS and the BSDs a
        /// `dup2` onto stdin, of the very same terminal too, ends what kqueue
        /// watches there, and crossterm asks kqueue once in a process: the
        /// next editor (`rusk edit 1,2`) got no key any more.
        pub(super) fn give_stdin_back(&self) {
            if let Some(stdin) = &self.stdin
                && SILENCED.swap(false, Ordering::Relaxed)
            {
                // SAFETY: both descriptors are open.
                unsafe { libc::dup2(stdin.own.as_raw_fd(), libc::STDIN_FILENO) };
            }
        }

        pub(super) fn undo(&mut self) {
            for (signum, previous) in WATCHED.iter().zip(self.handlers) {
                // SAFETY: putting back exactly what `signal` handed out.
                unsafe { libc::signal(*signum, previous) };
            }
            // Again: a second signal may have taken it since, and now there
            // is no handler left to do that.
            self.give_stdin_back();
            SILENCE.store(-1, Ordering::Relaxed);
            self.stdin = None;
            // One that came after the editor's loop had its last look, when
            // the text was in the draft already or given up. It was for rusk,
            // not for this editor: dropped here, it let the next one open.
            if let Some(signum) = taken() {
                // SAFETY: what answers it is what did before the editor.
                unsafe { libc::raise(signum) };
            }
        }
    }

    pub(super) fn watch() -> Restore {
        CAUGHT.store(0, Ordering::Relaxed);
        let stdin = Stdin::new().ok();
        SILENCE.store(stdin.as_ref().map_or(-1, |stdin| stdin.silence.as_raw_fd()), Ordering::Relaxed);
        let handler = catch as extern "C" fn(libc::c_int) as libc::sighandler_t;
        let mut previous = [libc::SIG_DFL; WATCHED.len()];
        for (slot, signum) in previous.iter_mut().zip(WATCHED) {
            // SAFETY: the handler does only what a signal handler may.
            *slot = unsafe { libc::signal(signum, handler) };
        }
        Restore { handlers: previous, stdin }
    }

    pub(super) fn taken() -> Option<i32> {
        match CAUGHT.swap(0, Ordering::Relaxed) {
            0 => None,
            signum => Some(signum),
        }
    }

    pub(super) fn pending() -> bool {
        CAUGHT.load(Ordering::Relaxed) != 0
    }
}

/// A single row in the help overlay body.
enum HelpRow {
    Section(&'static str),
    Pair(&'static str, &'static str),
    Note(&'static str),
    Blank,
}

const HELP_TITLE: &str = "Rusk Interactive Editor";
const HELP_HINT: &str = "press any key to return";
/// The hint where not all of it fits: these keys do not return.
const HELP_HINT_SCROLL: &str = "↑ ↓ PageUp PageDown Home End scroll, any other key returns";

const HELP_ROWS: &[HelpRow] = &[
    HelpRow::Section("Navigation"),
    HelpRow::Pair("← / →", "move by character"),
    HelpRow::Pair("Ctrl+← / Ctrl+→", "jump by word"),
    HelpRow::Pair("↑ / ↓", "move by visual row"),
    HelpRow::Pair("Ctrl+↑ / Ctrl+↓", "move by 5 visual rows"),
    HelpRow::Pair("Home / End", "smart line start / line end"),
    HelpRow::Pair("Ctrl+Home / Ctrl+End", "buffer start / buffer end"),
    HelpRow::Pair("PageUp / PageDown", "scroll one page"),
    HelpRow::Pair("Ctrl+PageUp / Ctrl+PageDown", "buffer start / buffer end"),
    HelpRow::Blank,
    HelpRow::Section("Selection"),
    HelpRow::Pair("Shift + <movement>", "extend selection"),
    HelpRow::Pair("Ctrl+A", "select all"),
    HelpRow::Blank,
    HelpRow::Section("Search"),
    HelpRow::Pair("Ctrl+F", "find; with a selection, what is selected"),
    HelpRow::Pair("Enter or ↓ / ↑", "next / previous match in the find line"),
    HelpRow::Pair("Esc", "close the find line on the match"),
    HelpRow::Pair("F3", "next match of the last search"),
    HelpRow::Pair("Shift+F3", "previous match (if the terminal tells it apart)"),
    HelpRow::Blank,
    HelpRow::Section("Editing"),
    HelpRow::Pair("Enter", "insert newline"),
    HelpRow::Pair("Tab", "insert four spaces"),
    HelpRow::Pair("Backspace / Delete", "delete char or selection"),
    HelpRow::Pair("Ctrl+W, Ctrl+Backspace", "delete word to the left"),
    HelpRow::Pair("Ctrl+Delete", "delete word to the right"),
    HelpRow::Pair("Ctrl+K", "kill to end of line / selection"),
    HelpRow::Pair("Ctrl+Shift+K", "delete lines (if the terminal tells it apart)"),
    HelpRow::Pair("Ctrl+U", "kill to beginning of line / selection"),
    HelpRow::Pair("Ctrl+R", "restore original text"),
    HelpRow::Blank,
    HelpRow::Section("Clipboard & History"),
    HelpRow::Pair("Ctrl+C / Ctrl+X / Ctrl+V", "copy / cut / paste"),
    HelpRow::Pair("Ctrl+Z / Ctrl+Y", "undo / redo"),
    HelpRow::Blank,
    HelpRow::Section("Mouse"),
    HelpRow::Pair("Click / drag", "move cursor / extend selection"),
    HelpRow::Pair("Double-click", "select word"),
    HelpRow::Pair("Triple-click", "select line"),
    HelpRow::Pair("Shift + click", "extend selection (if the terminal passes it on)"),
    HelpRow::Pair("Middle-click", "paste where you click"),
    HelpRow::Pair("Wheel", "scroll view"),
    HelpRow::Blank,
    HelpRow::Section("Session"),
    HelpRow::Pair("Ctrl+S", "save and exit"),
    HelpRow::Pair("Esc", "cancel / skip (confirms when dirty)"),
    HelpRow::Pair("Ctrl+C", "quit when nothing is selected, and keep a draft"),
    HelpRow::Pair("Ctrl+G / F1", "show this help"),
    HelpRow::Blank,
    HelpRow::Section("Due date — first token of the first line"),
    HelpRow::Pair("DD-MM-YYYY", "absolute (also `/` or `.`; yy = 20yy)"),
    HelpRow::Pair("", "years run from 1000 to 9999"),
    HelpRow::Pair("11-jan-25", "month by name (short or long)"),
    HelpRow::Pair("today / tomorrow", "plain words work too"),
    HelpRow::Pair("2d 2w 3m 1q 1y", "relative from today (combine: 10d5w)"),
    HelpRow::Pair(
        "+2w, +10d5w",
        "relative to current due date (today if none)",
    ),
    HelpRow::Pair("_ 2d fix", "no date; the text is `2d fix`"),
    HelpRow::Pair("5-1-2027 _ 2d fix", "a `_` after the date keeps `2d` text"),
    HelpRow::Note("Recognized tokens are colored: green = today/future, red = past."),
];

fn pad_right_chars(s: &str, width: usize) -> String {
    let count = s.chars().count();
    if count >= width {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + (width - count));
    out.push_str(s);
    for _ in 0..(width - count) {
        out.push(' ');
    }
    out
}

/// Render the in-editor help overlay, wait for a key or click to dismiss it,
/// and then clear the screen so the caller can re-render the editor.
pub(super) fn show_help(stdout: &mut io::Stdout) -> Result<()> {
    /// title + rule + blank + blank before hint + hint
    const CHROME: usize = 5;
    /// Indent applied to every body row so sections visually group the pairs.
    const BODY_INDENT: usize = 2;

    /// Shared overflow/scroll geometry: (max_body, visible_body, max_scroll).
    fn help_scroll_geometry(term_rows: usize, body_len: usize) -> (usize, usize, usize) {
        let max_body = term_rows.saturating_sub(CHROME);
        let overflow = body_len > max_body;
        let visible_body = if overflow { max_body } else { body_len };
        let max_scroll = if overflow && visible_body > 0 {
            body_len.saturating_sub(visible_body)
        } else {
            0
        };
        (max_body, visible_body, max_scroll)
    }

    let body = HELP_ROWS;

    let key_col = body
        .iter()
        .filter_map(|r| match r {
            HelpRow::Pair(k, _) => Some(k.chars().count()),
            _ => None,
        })
        .max()
        .unwrap_or(0);

    let row_visible_width = |r: &HelpRow| -> usize {
        match r {
            HelpRow::Section(s) => s.chars().count(),
            HelpRow::Pair(_, d) => BODY_INDENT + key_col + 2 + d.chars().count(),
            HelpRow::Note(n) => BODY_INDENT + n.chars().count(),
            HelpRow::Blank => 0,
        }
    };
    let body_width = body.iter().map(row_visible_width).max().unwrap_or(0);

    let mut body_scroll: usize = 0;
    let _show_cursor = ShowCursorOnDrop;
    stdout.queue(Hide)?;
    stdout.flush().ok();

    let paint = |stdout: &mut io::Stdout, body_scroll: &mut usize| -> Result<()> {
        let (term_cols_u16, term_rows_u16) = super::view::term_size();
        let term_cols = term_cols_u16 as usize;
        let term_rows = term_rows_u16 as usize;

        let (max_body, visible_body, max_scroll) = help_scroll_geometry(term_rows, body.len());
        let overflow = body.len() > max_body;
        *body_scroll = (*body_scroll).min(max_scroll);

        let start_row = if overflow {
            0
        } else {
            let block_height = CHROME + body.len();
            term_rows.saturating_sub(block_height) / 2
        };
        let body_start_col = term_cols.saturating_sub(body_width) / 2;

        stdout.queue(Clear(ClearType::All))?;

        let title_col = term_cols.saturating_sub(HELP_TITLE.chars().count()) / 2;
        stdout.queue(MoveTo(title_col as u16, start_row as u16))?;
        stdout.queue(Print(theme().editor_help.paint(HELP_TITLE).bold()))?;

        // Thin underline beneath the title, as wide as the body block.
        let rule_width = body_width.max(HELP_TITLE.chars().count());
        let rule: String = "─".repeat(rule_width);
        let rule_col = term_cols.saturating_sub(rule_width) / 2;
        stdout.queue(MoveTo(rule_col as u16, (start_row + 1) as u16))?;
        stdout.queue(Print(theme().hint.paint(&rule).dimmed()))?;

        let first = if overflow { *body_scroll } else { 0 };
        let n = if overflow {
            (body.len().saturating_sub(first)).min(visible_body)
        } else {
            body.len()
        };

        for (i, row) in body.iter().skip(first).take(n).enumerate() {
            let y = (start_row + 3 + i) as u16;
            match row {
                HelpRow::Section(s) => {
                    stdout.queue(MoveTo(body_start_col as u16, y))?;
                    stdout.queue(Print(theme().info.paint(s).bold()))?;
                }
                HelpRow::Pair(k, d) => {
                    stdout.queue(MoveTo(body_start_col as u16, y))?;
                    stdout.queue(Print(" ".repeat(BODY_INDENT)))?;
                    let padded = pad_right_chars(k, key_col);
                    stdout.queue(Print(theme().editor_help.paint(&padded).bold()))?;
                    stdout.queue(Print("  "))?;
                    stdout.queue(Print(d.normal()))?;
                }
                HelpRow::Note(text) => {
                    stdout.queue(MoveTo(body_start_col as u16, y))?;
                    stdout.queue(Print(" ".repeat(BODY_INDENT)))?;
                    stdout.queue(Print(theme().hint.paint(text).dimmed().italic()))?;
                }
                HelpRow::Blank => {}
            }
        }

        let last_body_row = if n == 0 {
            start_row + 2
        } else {
            start_row + 3 + (n - 1)
        };
        // At least one blank line between the last help line and the hint.
        let hint_row = last_body_row + 2;
        let hint = if overflow { HELP_HINT_SCROLL } else { HELP_HINT };
        let hint_col = term_cols.saturating_sub(hint.chars().count()) / 2;
        stdout.queue(MoveTo(hint_col as u16, hint_row as u16))?;
        stdout.queue(Print(theme().hint.paint(hint).dimmed().italic()))?;
        stdout.flush().ok();
        Ok(())
    };

    paint(stdout, &mut body_scroll)?;

    // Dismiss on any key Press or left mouse button Down; redraw on resize.
    // When content overflows, Up/Down/PageUp/PageDown/Home/End/scroll wheel move the view.
    // Drain queued follow-up events so they never reach the editor loop.
    loop {
        let (_, term_rows_u16) = super::view::term_size();
        let term_rows = term_rows_u16 as usize;
        let (max_body, visible_body, max_scroll) = help_scroll_geometry(term_rows, body.len());
        let page_step = visible_body.max(1);

        let Some(event) = read_event()? else {
            break;
        };
        match event {
            Event::Resize(_, _) => {
                body_scroll = body_scroll.min(max_scroll);
                paint(stdout, &mut body_scroll)?;
            }
            Event::Key(KeyEvent {
                code,
                kind: KeyEventKind::Press,
                ..
            }) if body.len() > max_body => {
                let new_scroll = match code {
                    KeyCode::Up => body_scroll.saturating_sub(1),
                    KeyCode::Down => body_scroll + 1,
                    KeyCode::PageUp => body_scroll.saturating_sub(page_step),
                    KeyCode::PageDown => body_scroll + page_step,
                    KeyCode::Home => 0,
                    KeyCode::End => max_scroll,
                    _ => break,
                };
                body_scroll = new_scroll.min(max_scroll);
                paint(stdout, &mut body_scroll)?;
            }
            Event::Key(KeyEvent {
                kind: KeyEventKind::Press,
                ..
            }) => break,
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                ..
            }) => break,
            Event::Mouse(MouseEvent {
                kind: kind @ (MouseEventKind::ScrollUp | MouseEventKind::ScrollDown),
                ..
            }) if body.len() > max_body => {
                let new_scroll = if kind == MouseEventKind::ScrollUp {
                    body_scroll.saturating_sub(3)
                } else {
                    body_scroll + 3
                };
                body_scroll = new_scroll.min(max_scroll);
                paint(stdout, &mut body_scroll)?;
            }
            _ => {}
        }
    }
    while next_event(std::time::Duration::ZERO)?.is_some() {}

    stdout.queue(Clear(ClearType::All))?;
    stdout.flush().ok();
    Ok(())
}

/// What the "Discard changes?" overlay came back with.
#[derive(PartialEq)]
pub(super) enum Discard {
    Yes,
    No,
    /// Ctrl+C: the same abort as in the editor itself, and it takes the
    /// same way out — the buffer is kept as a draft, the terminal is put
    /// back by the guard.
    Abort,
    /// The window changed size while the question was up: the editor is
    /// drawn again for the new size, and the question asked again (REVIEW
    /// section 4: it stayed where the old size had put it, out of sight
    /// after a shrink).
    Resized,
}

/// Overlay "Discard changes? [y/N]". When `dialog_row` is `Some(r)`, the prompt is on row `r`
/// (in the space between the footer and the window bottom). When `None`, it is shown on the last
/// row, replacing the footer.
pub(super) fn confirm_discard(stdout: &mut io::Stdout, dialog_row: Option<u16>) -> Result<Discard> {
    let _show_cursor = ShowCursorOnDrop;
    stdout.queue(Hide)?;
    stdout.flush().ok();
    let (cols_u16, rows_u16) = super::view::term_size();
    let cols = cols_u16 as usize;
    let last = rows_u16.saturating_sub(1);
    // Same style as the CLI confirmation prompts: accent question, dimmed hint.
    let prompt_plain = " Discard changes? [y/N] ";
    let row = dialog_row.unwrap_or(last);
    let col = cols.saturating_sub(prompt_plain.chars().count()) / 2;
    stdout.queue(MoveTo(0, row))?;
    stdout.queue(Clear(ClearType::CurrentLine))?;
    stdout.queue(MoveTo(col as u16, row))?;
    stdout.queue(Print(theme().accent.paint(" Discard changes? ")))?;
    stdout.queue(Print(theme().hint.paint("[y/N] ").dimmed()))?;
    stdout.flush().ok();
    loop {
        let Some(event) = read_event()? else {
            // A terminating signal: do not answer for the user. The loop
            // takes it over on the next pass and keeps the buffer.
            return Ok(Discard::No);
        };
        match event {
            Event::Resize(..) => return Ok(Discard::Resized),
            Event::Key(KeyEvent {
                code,
                kind,
                modifiers,
                ..
            }) => {
                if kind != KeyEventKind::Press {
                    continue;
                }
                // Ctrl+Y is redo, and neither it nor Alt+Y is the `y` that
                // discards (REVIEW section 4).
                return Ok(match (code, modifiers) {
                    (KeyCode::Char('y' | 'Y'), m) if super::super::dialogs::is_bare(m) => {
                        Discard::Yes
                    }
                    (KeyCode::Char('c'), KeyModifiers::CONTROL) => Discard::Abort,
                    _ => Discard::No,
                });
            }
            _ => {}
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::signals;
    use std::os::fd::AsFd;
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{Mutex, MutexGuard};

    /// The signals and stdin are those of the whole process.
    fn alone() -> MutexGuard<'static, ()> {
        static ALONE: Mutex<()> = Mutex::new(());
        ALONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// What stdin is at the moment.
    fn stdin_is() -> (u64, u64) {
        let file = std::fs::File::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
        let meta = file.metadata().unwrap();
        (meta.dev(), meta.ino())
    }

    /// On macOS and the BSDs the second editor of `rusk edit 1,2` got no key
    /// once stdin had been replaced, if only by itself. `dup2` leaves a trace
    /// that shows anywhere: it clears the close-on-exec flag.
    #[test]
    fn stdin_is_left_alone_when_no_signal_came() {
        let _alone = alone();
        // SAFETY: a flag of stdin, which is open.
        assert_eq!(unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_SETFD, libc::FD_CLOEXEC) }, 0);
        let mut restore = signals::watch();
        restore.give_stdin_back();
        restore.undo();
        drop(restore);
        // SAFETY: as above.
        let flags = unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_GETFD) };
        // SAFETY: as above.
        unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_SETFD, 0) };
        assert_eq!(flags, libc::FD_CLOEXEC);
    }

    /// A signal may come when the editor has had its last look and puts the
    /// terminal back: whoever handled it before the editor hears of it then,
    /// and stdin is what it was.
    #[test]
    fn a_signal_the_editor_did_not_take_is_not_lost() {
        static HEARD: AtomicI32 = AtomicI32::new(0);
        extern "C" fn hear(signum: libc::c_int) {
            HEARD.store(signum, Ordering::Relaxed);
        }
        let _alone = alone();
        let hear = hear as extern "C" fn(libc::c_int) as libc::sighandler_t;
        // SAFETY: a handler that only stores a number.
        let before = unsafe { libc::signal(libc::SIGQUIT, hear) };
        let stdin = stdin_is();

        let mut restore = signals::watch();
        // SAFETY: caught, by the handler `watch` has set.
        unsafe { libc::raise(libc::SIGQUIT) };
        assert!(signals::pending());
        assert_ne!(stdin_is(), stdin, "the pipe is in the place of stdin");
        assert_eq!(HEARD.load(Ordering::Relaxed), 0);
        restore.undo();

        assert_eq!(HEARD.load(Ordering::Relaxed), libc::SIGQUIT);
        assert_eq!(stdin_is(), stdin);
        assert!(!signals::pending());
        // SAFETY: putting back what `signal` handed out.
        unsafe { libc::signal(libc::SIGQUIT, before) };
    }
}
