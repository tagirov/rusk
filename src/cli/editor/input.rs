//! Event dispatch for the interactive editor. Each handler takes the mutable
//! editor pieces it needs and returns a high-level [`Action`] so the main
//! loop can centralize I/O, validation, and exit semantics.

use anyhow::Result;
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use super::clipboard::EditorClipboard;
use super::history::{History, OpKind};
use super::mouse::{self, ClickTracker};
use super::state::EditorState;
use super::text_ops;
use super::view;

/// The key of the Latin layout that a Cyrillic letter sits on, where that
/// is the same key in every layout that has the letter: `ы` is on the S key
/// in the Russian, Belarusian and Mongolian ones. Any other letter sits on
/// different keys in different layouts (`с` is on C in the Russian layout,
/// on S in the Serbian one), and a guess would run the wrong shortcut —
/// Ctrl+C, the abort, for a Serbian Ctrl+S (review of R30).
fn latin_key(c: char) -> Option<char> {
    matches!(c, 'ы' | 'Ы').then_some('s')
}

pub(super) enum Action {
    Continue,
    Save,
    Cancel,
    Abort,
    ShowHelp,
}

/// Slice of the outer editor state that the input dispatch needs to read.
/// `cols`/`rows` hold the terminal size read once per event, so all layout
/// math within one event sees the same geometry.
pub(super) struct EditorContext<'a> {
    pub prompt_width: usize,
    pub editor_row: u16,
    pub cols: u16,
    pub rows: u16,
    pub prefill_lines: &'a [String],
}

/// One edit, one undo step: the state before it goes on the undo stack only
/// when the text changed. A key that edits nothing — Backspace at the start,
/// Delete at the end, Ctrl+W on an empty line — left a step that undid
/// nothing, and a held Delete pushed the real history out of the stack
/// (REVIEW №116).
fn edit(
    state: &mut EditorState,
    history: &mut History,
    kind: OpKind,
    change: impl FnOnce(&mut EditorState),
) {
    let before = state.snapshot();
    change(state);
    if state.lines != before.lines {
        history.record(before, kind);
    } else {
        history.break_run();
    }
}

/// Whether a key pressed with these modifiers types its character. Shift only
/// picks the character; Ctrl, Alt, Super, Hyper or Meta make it a shortcut,
/// and a shortcut that is not bound does nothing to the text rather than
/// type the bare letter (REVIEW №46). Windows reports AltGr as Ctrl+Alt along
/// with the character it made (`@`, `€`), so there that pair types; a unix
/// terminal sends such a character without modifiers.
pub(super) fn types_text(modifiers: KeyModifiers) -> bool {
    let ctrl = modifiers.contains(KeyModifiers::CONTROL);
    let alt = modifiers.contains(KeyModifiers::ALT);
    let other = modifiers.intersects(KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META);
    match (ctrl, alt) {
        (false, false) => !other,
        (true, true) => cfg!(windows) && !other,
        _ => false,
    }
}

/// Shared frame of every movement arm: when shift is held, anchor the
/// selection (if not yet anchored) before moving. The selection survives
/// because the epilogue only clears it on non-shift moves.
fn selectable_move(
    state: &mut EditorState,
    history: &mut History,
    shift: bool,
    mv: impl FnOnce(&mut EditorState),
) {
    if shift {
        state.start_selection_if_needed();
    }
    mv(state);
    history.break_run();
}

/// A key press by the name the shortcuts know it by.
pub(super) struct KeyPress {
    pub code: KeyCode,
    pub modifiers: KeyModifiers,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// The press `ev` is, for the shortcuts of the text and of the find line
/// alike; `None` for the release of a key.
pub(super) fn key_press(ev: KeyEvent) -> Option<KeyPress> {
    if ev.kind != KeyEventKind::Press {
        return None;
    }
    let KeyEvent {
        code, modifiers, ..
    } = ev;
    let shift = modifiers.contains(KeyModifiers::SHIFT);
    let ctrl = modifiers.contains(KeyModifiers::CONTROL);
    let alt = modifiers.contains(KeyModifiers::ALT);
    // Under Ctrl a letter is its key, whatever its case: Windows puts Caps
    // Lock in the case (Ctrl+S arrives as `S`), and a terminal that reports
    // Ctrl+Shift+K may send the capital along with the Shift.
    // Under Ctrl a Cyrillic letter that sits on one key in every layout is
    // that key: Ctrl+ы is Ctrl+S, the save — where the terminal reports the
    // Ctrl with the letter at all (REVIEW section 4; see EDITOR.md). Not
    // with Alt as well: that is how Windows reports AltGr, which types.
    let code = match code {
        KeyCode::Char(c) if ctrl && c.is_ascii_uppercase() => KeyCode::Char(c.to_ascii_lowercase()),
        KeyCode::Char(c) if ctrl && !alt => KeyCode::Char(latin_key(c).unwrap_or(c)),
        code => code,
    };
    Some(KeyPress { code, modifiers, shift, ctrl, alt })
}

pub(super) fn handle_key(
    ev: KeyEvent,
    state: &mut EditorState,
    history: &mut History,
    clipboard: &mut EditorClipboard,
    ctx: &EditorContext<'_>,
) -> Result<Action> {
    let Some(KeyPress { code, modifiers, shift, ctrl, alt }) = key_press(ev) else {
        return Ok(Action::Continue);
    };
    // A key is about the text at the cursor: the view goes back to it.
    state.follow_cursor = true;
    let vw = view::editor_text_layout(ctx.cols as usize, ctx.prompt_width).0;

    // Set by arms that create a selection without shift (Ctrl+A) so the
    // epilogue below does not immediately clear it.
    let mut selection_consumed = false;

    match (code, ctrl, alt) {
        // ── Clipboard ───────────────────────────────────────────────────────
        (KeyCode::Char('c'), true, _) => {
            if let Some(text) = state.selection_text() {
                clipboard.copy(&text);
                history.break_run();
                // Copying is not a move: what was selected stays selected,
                // so the next character replaces it the way it would in any
                // other editor — and a second Ctrl+C is still a copy, not
                // the abort that used to throw the text away.
                selection_consumed = true;
            } else {
                return Ok(Action::Abort);
            }
        }
        (KeyCode::Char('x'), true, _) => {
            if let Some(text) = state.selection_text() {
                clipboard.copy(&text);
                edit(state, history, OpKind::Other, |s| {
                    s.delete_selection();
                    s.recompute_desired(vw);
                });
            }
        }
        (KeyCode::Char('v'), true, _) => {
            let pasted = clipboard.paste();
            // Nothing left once cleaned: no edit, no undo step, and the
            // selection is not replaced by nothing.
            if !text_ops::clean_input(&pasted).is_empty() {
                edit(state, history, OpKind::Other, |s| s.insert_str(&pasted, vw));
            }
        }

        // ── Undo / redo ─────────────────────────────────────────────────────
        (KeyCode::Char('z'), true, _) => {
            if let Some(s) = history.undo(state.snapshot()) {
                state.restore(s, vw);
            }
        }
        (KeyCode::Char('y'), true, _) => {
            if let Some(s) = history.redo(state.snapshot()) {
                state.restore(s, vw);
            }
        }

        // ── Select all ──────────────────────────────────────────────────────
        (KeyCode::Char('a'), true, _) => {
            state.select_all(vw);
            history.break_run();
            selection_consumed = true;
        }

        // ── Save / help / reset ─────────────────────────────────────────────
        (KeyCode::Char('s'), true, _) => return Ok(Action::Save),
        (KeyCode::Char('g'), true, _) | (KeyCode::F(1), _, _) => {
            history.break_run();
            return Ok(Action::ShowHelp);
        }
        (KeyCode::Char('r'), true, _) => {
            edit(state, history, OpKind::Other, |s| s.reset_to_prefill(ctx.prefill_lines, vw));
        }
        (KeyCode::Esc, _, _) => return Ok(Action::Cancel),

        // ── Structural editing ──────────────────────────────────────────────
        (KeyCode::Enter, _, _) => edit(state, history, OpKind::Other, |s| s.insert_newline(vw)),
        (KeyCode::Tab, _, _) => edit(state, history, OpKind::Other, |s| s.insert_tab(vw)),

        // ── Word movement ───────────────────────────────────────────────────
        (KeyCode::Left, true, _) => selectable_move(state, history, shift, |s| s.word_left(vw)),
        (KeyCode::Right, true, _) => selectable_move(state, history, shift, |s| s.word_right(vw)),

        // ── Character movement ──────────────────────────────────────────────
        (KeyCode::Left, _, _) => selectable_move(state, history, shift, |s| s.move_left(vw)),
        (KeyCode::Right, _, _) => selectable_move(state, history, shift, |s| s.move_right(vw)),

        // ── Vertical movement ───────────────────────────────────────────────
        (KeyCode::Up, true, _) => selectable_move(state, history, shift, |s| s.soft_up_n(5, vw)),
        (KeyCode::Down, true, _) => {
            selectable_move(state, history, shift, |s| s.soft_down_n(5, vw));
        }
        (KeyCode::Up, _, _) => selectable_move(state, history, shift, |s| s.soft_up(vw)),
        (KeyCode::Down, _, _) => selectable_move(state, history, shift, |s| s.soft_down(vw)),

        // ── Page / buffer jumps ─────────────────────────────────────────────
        (KeyCode::PageUp | KeyCode::Home, true, _) => {
            selectable_move(state, history, shift, |s| s.goto_buffer_start());
        }
        (KeyCode::PageDown | KeyCode::End, true, _) => {
            selectable_move(state, history, shift, |s| s.goto_buffer_end(vw));
        }
        // A page turns the view and the cursor together, so the cursor
        // keeps its place on the screen instead of dragging the view behind.
        (KeyCode::PageUp, _, _) => {
            let (_, page, vlen) =
                view::layout_metrics_for_buffer(&state.lines, ctx.prompt_width, ctx.cols, ctx.rows);
            selectable_move(state, history, shift, |s| {
                s.soft_up_n(page, vw);
                s.scroll_view(-(page as isize), vlen.saturating_sub(page));
            });
        }
        (KeyCode::PageDown, _, _) => {
            let (_, page, vlen) =
                view::layout_metrics_for_buffer(&state.lines, ctx.prompt_width, ctx.cols, ctx.rows);
            selectable_move(state, history, shift, |s| {
                s.soft_down_n(page, vw);
                s.scroll_view(page as isize, vlen.saturating_sub(page));
            });
        }
        (KeyCode::Home, _, _) => selectable_move(state, history, shift, |s| s.smart_home(vw)),
        (KeyCode::End, _, _) => selectable_move(state, history, shift, |s| s.goto_line_end(vw)),

        // ── Delete-word / line-kill ─────────────────────────────────────────
        // Ctrl+H is the legacy BS byte that many terminals send for Ctrl+Backspace.
        (KeyCode::Char('w'), true, _)
        | (KeyCode::Char('h'), true, _)
        | (KeyCode::Backspace, true, _) => {
            edit(state, history, OpKind::Other, |s| s.delete_word_left(vw));
        }
        (KeyCode::Delete, true, _) => {
            edit(state, history, OpKind::Other, |s| s.delete_word_right(vw));
        }
        // Ctrl+Shift+K deletes the line, where the terminal tells it from
        // Ctrl+K by reporting the Shift (kitty sends CSI 107;6u, and so do
        // others in their CSI u mode — with a capital `K` too, which is no
        // letter to type any more, REVIEW №47); elsewhere the key sends the
        // byte of Ctrl+K and kills to the end of the line. Caps Lock alone
        // is no Shift. With a selection, Ctrl+K and Ctrl+U delete it, as
        // Backspace and Ctrl+W do, and Ctrl+Shift+K every line it touches
        // (REVIEW section 4: the selection was dropped and the line killed).
        (KeyCode::Char('k'), true, _) => {
            edit(state, history, OpKind::Other, |s| {
                if shift {
                    s.delete_selected_lines(vw);
                } else {
                    s.kill_or_delete_selection(true, vw);
                }
            });
        }
        (KeyCode::Char('u'), true, _) => {
            edit(state, history, OpKind::Other, |s| s.kill_or_delete_selection(false, vw));
        }

        // ── Character-level editing ─────────────────────────────────────────
        (KeyCode::Backspace, _, _) => {
            let kind = if state.anchor.is_some() {
                OpKind::Other
            } else {
                OpKind::Backspace
            };
            edit(state, history, kind, |s| s.backspace(vw));
        }
        (KeyCode::Delete, _, _) => {
            let kind = if state.anchor.is_some() {
                OpKind::Other
            } else {
                OpKind::DeleteChar
            };
            edit(state, history, kind, |s| s.delete(vw));
        }
        // A shortcut nothing is bound to: nothing happens to the text.
        (KeyCode::Char(_), _, _) if !types_text(modifiers) => history.break_run(),
        // Any other control character a terminal reports as one has no place
        // in the buffer (`insert_char` drops it): no undo step for nothing.
        (KeyCode::Char(ch), _, _)
            if crate::printable::is_control(ch) && !matches!(ch, '\t' | '\n' | '\r') =>
        {
            history.break_run();
        }
        (KeyCode::Char(ch), _, _) => {
            // A terminal that reports Tab or a line break as a character
            // gets the key's own undo step too, not one coalesced with the
            // typing around it.
            let kind = if ch.is_control() {
                OpKind::Other
            } else {
                OpKind::InsertChar
            };
            edit(state, history, kind, |s| s.insert_char(ch, vw));
        }

        _ => history.break_run(),
    }

    if !shift && !selection_consumed {
        state.clear_selection();
    }

    Ok(Action::Continue)
}

/// Map a mouse event at screen `(column, mrow)` to buffer `(row, byte_col)`
/// using the same layout as the current render. `reach` is how far past the
/// visible rows the event may land (see [`mouse::Reach`]).
fn screen_to_buffer_pos(
    state: &EditorState,
    ctx: &EditorContext<'_>,
    vw: usize,
    content_left: usize,
    column: u16,
    mrow: u16,
    reach: mouse::Reach,
) -> (usize, usize) {
    let visuals = view::compute_visuals(&state.lines, vw);
    mouse::ScreenToBuffer {
        lines: &state.lines,
        visuals: &visuals,
        screen_x: column,
        screen_y: mrow,
        editor_row: ctx.editor_row,
        view_top: state.view_top,
        available_text: view::vertical_layout(ctx.cols, ctx.rows).2,
        prompt_width: ctx.prompt_width,
        content_left,
        reach,
    }
    .resolve()
}

pub(super) fn handle_mouse(
    ev: MouseEvent,
    state: &mut EditorState,
    history: &mut History,
    clipboard: &mut EditorClipboard,
    click_tracker: &mut ClickTracker,
    ctx: &EditorContext<'_>,
) -> Result<Action> {
    let MouseEvent {
        kind,
        column,
        row: mrow,
        modifiers,
    } = ev;
    let shift = modifiers.contains(KeyModifiers::SHIFT);
    let (vw, content_left) = view::editor_text_layout(ctx.cols as usize, ctx.prompt_width);
    let at = |state: &EditorState, reach| {
        screen_to_buffer_pos(state, ctx, vw, content_left, column, mrow, reach)
    };

    match kind {
        // A click, a drag or a paste puts the cursor under the pointer and
        // the view follows it again (the wheel alone leaves it behind).
        MouseEventKind::Down(MouseButton::Left) => {
            state.follow_cursor = true;
            let clicks = click_tracker.click(column, mrow);
            let (r, c) = at(state, mouse::Reach::Visible);
            match clicks {
                2 => {
                    let (ws, we) = text_ops::word_bounds(&state.lines[r], c);
                    state.anchor = Some((r, ws));
                    state.row = r;
                    state.col = we;
                }
                3 => {
                    state.anchor = Some((r, 0));
                    state.row = r;
                    state.col = state.lines[r].len();
                }
                _ => {
                    if shift {
                        state.start_selection_if_needed();
                        state.row = r;
                        state.col = c;
                    } else {
                        state.row = r;
                        state.col = c;
                        state.anchor = Some((r, c));
                    }
                }
            }
            state.recompute_desired(vw);
            history.break_run();
        }
        MouseEventKind::Down(MouseButton::Middle) => {
            let pasted = clipboard.paste();
            // Nothing left once cleaned: no edit, no undo step, and the
            // selection is not replaced by nothing.
            if !text_ops::clean_input(&pasted).is_empty() {
                state.follow_cursor = true;
                let (r, c) = at(state, mouse::Reach::Visible);
                edit(state, history, OpKind::Other, |s| {
                    s.row = r;
                    s.col = c;
                    s.anchor = None;
                    s.insert_str(&pasted, vw);
                });
            }
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            // Dragging past an edge selects one row beyond it; the view
            // follows the cursor there, so it scrolls a row per event.
            let (r, c) = at(state, mouse::Reach::OneBeyond);
            state.follow_cursor = true;
            state.goto(r, c, vw);
            history.break_run();
        }
        MouseEventKind::Up(MouseButton::Left)
            if state.anchor == Some((state.row, state.col)) =>
        {
            state.anchor = None;
        }
        // The wheel scrolls the view and nothing else: the cursor and the
        // selection stay put, even out of sight, until a key brings the view
        // back to them.
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            const WHEEL_ROWS: isize = 3;
            let (_, av, vlen) =
                view::layout_metrics_for_buffer(&state.lines, ctx.prompt_width, ctx.cols, ctx.rows);
            if vlen > av {
                let delta = if matches!(kind, MouseEventKind::ScrollUp) {
                    -WHEEL_ROWS
                } else {
                    WHEEL_ROWS
                };
                state.follow_cursor = false;
                state.scroll_view(delta, vlen - av);
                history.break_run();
            }
        }
        _ => {}
    }
    Ok(Action::Continue)
}

pub(super) fn handle_paste(
    pasted: String,
    state: &mut EditorState,
    history: &mut History,
    ctx: &EditorContext<'_>,
) -> Result<Action> {
    let vw = view::editor_text_layout(ctx.cols as usize, ctx.prompt_width).0;
    if text_ops::clean_input(&pasted).is_empty() {
        return Ok(Action::Continue);
    }
    state.follow_cursor = true;
    edit(state, history, OpKind::Other, |s| s.insert_str(&pasted, vw));
    Ok(Action::Continue)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// REVIEW section 4: Ctrl+ы is Ctrl+S. Review of R30: no other Cyrillic
    /// letter is one key in every layout (`с` is C in the Russian layout, S
    /// in the Serbian one; `і` is S in the Ukrainian, B in the Belarusian).
    #[test]
    fn only_an_unambiguous_cyrillic_letter_is_a_key() {
        assert_eq!(latin_key('ы'), Some('s'));
        assert_eq!(latin_key('Ы'), Some('s'));
        for other in ['с', 'к', 'я', 'і', 'ў', 's', 'é', '1'] {
            assert_eq!(latin_key(other), None, "{other}");
        }
    }

    /// The editor after `keys` on a buffer of `text` with the cursor at
    /// `col` of its only line.
    struct Keys {
        state: EditorState,
        history: History,
        clipboard: EditorClipboard,
    }

    impl Keys {
        fn on(text: &str, col: usize) -> Self {
            let mut state = EditorState::from_prefill(&[text.to_string()], true, 60);
            state.col = col;
            Self {
                state,
                history: History::new(),
                clipboard: EditorClipboard::detached(),
            }
        }

        fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) -> &mut Self {
            let ctx = EditorContext {
                prompt_width: 4,
                editor_row: 0,
                cols: 80,
                rows: 24,
                prefill_lines: &[],
            };
            let ev = KeyEvent::new(code, modifiers);
            handle_key(ev, &mut self.state, &mut self.history, &mut self.clipboard, &ctx).unwrap();
            self
        }

        fn press_action(&mut self, code: KeyCode, modifiers: KeyModifiers) -> Action {
            let ctx = EditorContext {
                prompt_width: 4,
                editor_row: 0,
                cols: 80,
                rows: 24,
                prefill_lines: &[],
            };
            let ev = KeyEvent::new(code, modifiers);
            handle_key(ev, &mut self.state, &mut self.history, &mut self.clipboard, &ctx).unwrap()
        }

        fn char(&mut self, c: char) -> &mut Self {
            self.press(KeyCode::Char(c), KeyModifiers::NONE)
        }

        fn text(&self) -> String {
            self.state.joined()
        }
    }

    const CTRL: KeyModifiers = KeyModifiers::CONTROL;

    /// REVIEW №46: an unbound Ctrl+letter, Alt+letter or Ctrl+Space typed
    /// its bare character.
    #[test]
    fn an_unbound_shortcut_types_nothing() {
        let mut k = Keys::on("ab", 2);
        k.press(KeyCode::Char('e'), CTRL)
            .press(KeyCode::Char('d'), CTRL)
            .press(KeyCode::Char('b'), KeyModifiers::ALT)
            .press(KeyCode::Char(' '), CTRL)
            .press(KeyCode::Char('q'), KeyModifiers::ALT | KeyModifiers::SHIFT);
        assert_eq!(k.text(), "ab");
        // Shift alone picks the character.
        k.press(KeyCode::Char('C'), KeyModifiers::SHIFT);
        assert_eq!(k.text(), "abC");
        // AltGr on Windows is Ctrl+Alt with the character it made.
        k.press(KeyCode::Char('@'), CTRL | KeyModifiers::ALT);
        assert_eq!(k.text(), if cfg!(windows) { "abC@" } else { "abC" });
    }

    /// REVIEW №47: Ctrl+Shift+K reported with the capital letter typed a
    /// `K`; reported with Shift it deletes the line, and plain Ctrl+K kills
    /// to the end of the line — a capital without Shift (Caps Lock on
    /// Windows) too.
    #[test]
    fn ctrl_shift_k_deletes_the_line_however_it_is_reported() {
        for (code, modifiers) in [
            (KeyCode::Char('k'), CTRL | KeyModifiers::SHIFT),
            (KeyCode::Char('K'), CTRL | KeyModifiers::SHIFT),
        ] {
            let mut k = Keys::on("hello world", 3);
            k.press(KeyCode::Enter, KeyModifiers::NONE);
            k.state.row = 0;
            k.state.col = 3;
            k.press(code, modifiers);
            assert_eq!(k.text(), "lo world", "{code:?} {modifiers:?}");
        }
        for code in [KeyCode::Char('k'), KeyCode::Char('K')] {
            let mut k = Keys::on("hello world", 3);
            k.press(code, CTRL);
            assert_eq!(k.text(), "hel", "{code:?}");
        }
    }

    /// Review of R24: with Caps Lock on, Windows reports Ctrl+Z as `Z`; the
    /// shortcuts are the keys, not their case.
    #[test]
    fn a_shortcut_is_its_key_in_either_case() {
        let mut k = Keys::on("", 0);
        k.char('a').char('b');
        k.press(KeyCode::Char('Z'), CTRL);
        assert_eq!(k.text(), "");
        let ctx_save = Keys::on("x", 1).press_action(KeyCode::Char('S'), CTRL);
        assert!(matches!(ctx_save, Action::Save));
        // Super and friends make a shortcut too.
        let mut k = Keys::on("ab", 2);
        k.press(KeyCode::Char('a'), KeyModifiers::SUPER);
        assert_eq!(k.text(), "ab");
    }

    /// REVIEW №116: a key that changed nothing still pushed an undo step,
    /// so Ctrl+Z undid nothing, and a held Delete at the end pushed the
    /// real history out.
    #[test]
    fn only_a_real_edit_is_a_step_to_undo() {
        let mut k = Keys::on("", 0);
        k.char('a').char('b');
        k.press(KeyCode::Left, KeyModifiers::NONE).press(KeyCode::Left, KeyModifiers::NONE);
        k.press(KeyCode::Backspace, KeyModifiers::NONE);
        k.press(KeyCode::Char('w'), CTRL);
        k.press(KeyCode::Char('z'), CTRL);
        assert_eq!(k.text(), "", "Ctrl+Z undoes the typing, not a Backspace that did nothing");

        let mut k = Keys::on("", 0);
        k.char('a').char('b').char('c');
        for _ in 0..205 {
            k.press(KeyCode::Delete, KeyModifiers::NONE);
        }
        k.press(KeyCode::Char('z'), CTRL);
        assert_eq!(k.text(), "");
    }
}
