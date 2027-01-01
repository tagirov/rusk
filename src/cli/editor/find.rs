//! Search in the text of the editor: the find line and F3.
//!
//! [`Find`] lives beside the editor's state for the whole session. While its
//! line is open every key, paste and click goes to it first; its methods
//! answer `None` for the few that are the editor's all the same (the wheel, a
//! click in the text). With the line closed only Ctrl+F and F3 are its own.
//!
//! The text is searched when the query changes, never for a frame: nothing
//! can change the text under an open line. What is found is
//! [`crate::search::Query`]'s over the whole text, so a phrase is found
//! across a line break as well.
//!
//! The current match is the ordinary selection, its cursor at the end. All
//! that sets it apart is the view, which follows the start of the match while
//! the line is open ([`super::view::render`]).

use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use std::ops::Range;

use super::clipboard::EditorClipboard;
use super::history::History;
use super::input::{self, Action, EditorContext};
use super::state::EditorState;
use super::text_ops;
use super::view;
use crate::search::Query;

/// A place in the text: the line and the byte offset in it.
pub(super) type Pos = (usize, usize);
/// A stretch of the text, its end excluded.
pub(super) type Span = (Pos, Pos);

/// The longest query, in characters. The time a search takes grows with the
/// query times the text, and it runs once per key.
const QUERY_LIMIT: usize = 1000;

const LABEL: &str = "Find: ";
const HINTS: &str = "Enter next · Esc close";
pub(super) const NO_MATCHES: &str = "no matches";
/// Blank cells between the fields of the find line.
pub(super) const GAP: usize = 3;

/// The search of one editor session.
#[derive(Default)]
pub(super) struct Find {
    line: Option<FindLine>,
    /// The last query a line was closed with: F3 looks for it, and the next
    /// line opens with it.
    last: String,
}

/// An open find line.
pub(super) struct FindLine {
    query: String,
    /// The query is the last one or the selection, not typed here: the first
    /// character typed replaces it.
    suggested: bool,
    matches: Vec<Span>,
    /// The match that is selected, an index into `matches`.
    current: Option<usize>,
    /// Where a changed query is looked for from: the start of the selection
    /// (or the cursor) as the line was opened, then of the match that was
    /// stepped to last.
    origin: Pos,
    before: Place,
}

/// What a search moves in the editor, kept to be put back.
struct Place {
    row: usize,
    col: usize,
    desired_col_cell: usize,
    anchor: Option<Pos>,
    view_top: usize,
    follow_cursor: bool,
}

impl Place {
    fn of(state: &EditorState) -> Self {
        Self {
            row: state.row,
            col: state.col,
            desired_col_cell: state.desired_col_cell,
            // An empty selection is none.
            anchor: state.selection_range().and(state.anchor),
            view_top: state.view_top,
            follow_cursor: state.follow_cursor,
        }
    }

    fn restore(&self, state: &mut EditorState) {
        state.row = self.row;
        state.col = self.col;
        state.desired_col_cell = self.desired_col_cell;
        state.anchor = self.anchor;
        state.view_top = self.view_top;
        state.follow_cursor = self.follow_cursor;
    }
}

/// Everything `query` matches in the text, in its order; the first match
/// from `around` on is among it (see [`Query::find_all_around`]).
fn find_in(lines: &[String], query: &str, around: Pos) -> Vec<Span> {
    let query = Query::new(query);
    if query.is_empty() {
        return Vec::new();
    }
    // Where each line starts in the joined text.
    let mut starts = Vec::with_capacity(lines.len());
    let mut at = 0;
    for line in lines {
        starts.push(at);
        at += line.len() + 1;
    }
    let pos = |at: usize| {
        let row = starts.partition_point(|start| *start <= at) - 1;
        (row, at - starts[row])
    };
    query
        .find_all_around(&lines.join("\n"), starts[around.0] + around.1)
        .into_iter()
        .map(|found| (pos(found.start), pos(found.end)))
        .collect()
}

/// The first match that starts at `at` or after it, else the first of all.
fn first_from(matches: &[Span], at: Pos) -> Option<usize> {
    let i = matches.partition_point(|found| found.0 < at);
    if i < matches.len() { Some(i) } else { (!matches.is_empty()).then_some(0) }
}

/// The last match that starts before `at`, else the last of all.
fn last_before(matches: &[Span], at: Pos) -> Option<usize> {
    let i = matches.partition_point(|found| found.0 < at);
    i.checked_sub(1).or_else(|| matches.len().checked_sub(1))
}

/// The parts of the visual row `range` of the line `buf_idx` that lie in a
/// match, as byte ranges of the row. `matches` are in the order of the text.
pub(super) fn matches_in_row(matches: &[Span], buf_idx: usize, range: &Range<usize>) -> Vec<Range<usize>> {
    let first = matches.partition_point(|found| found.1 <= (buf_idx, range.start));
    matches[first..]
        .iter()
        .take_while(|found| found.0 < (buf_idx, range.end))
        .filter_map(|&(start, end)| {
            let from = if start.0 < buf_idx { range.start } else { start.1.max(range.start) };
            let to = if end.0 > buf_idx { range.end } else { end.1.min(range.end) };
            (from < to).then(|| from - range.start..to - range.start)
        })
        .collect()
}

/// Makes a match the selection, its cursor at the end.
fn select(state: &mut EditorState, (start, end): Span, vw: usize) {
    state.anchor = Some(start);
    state.goto(end.0, end.1, vw);
    state.follow_cursor = true;
}

/// The frame follows the cursor, the end of the match that is selected: the
/// start is brought into view with it.
fn bring_into_view(found: Span, state: &mut EditorState, vw: usize, ctx: &EditorContext<'_>) {
    state.follow_cursor = true;
    state.view_top = view::settle_on_match(
        state.view_top,
        &view::compute_visuals(&state.lines, vw),
        &state.lines,
        found,
        view::vertical_layout(ctx.cols, ctx.rows).2,
    );
}

/// `query` cut to [`QUERY_LIMIT`], not inside a grapheme cluster.
fn cap(query: &mut String) {
    if let Some((at, _)) = query.char_indices().nth(QUERY_LIMIT) {
        query.truncate(crate::width::cluster_start(query, at));
    }
}

/// The find line of a frame, cut to the room there is. The fields it has no
/// room for are empty.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Layout<'a> {
    pub label: &'static str,
    /// The query, or the tail of it that fits. The cursor stands behind it.
    pub query: &'a str,
    /// `2/5` or [`NO_MATCHES`].
    pub status: String,
    pub hints: &'static str,
}

impl Layout<'_> {
    /// Cells from the start of the line to the cursor.
    pub fn cursor(&self) -> usize {
        crate::width::width(self.label) + crate::width::width(self.query)
    }

    /// Cells the line takes, the one the cursor stands on included.
    fn width(&self) -> usize {
        let behind: usize = [self.status.as_str(), self.hints]
            .iter()
            .filter(|field| !field.is_empty())
            .map(|field| GAP + crate::width::width(field))
            .sum();
        self.cursor() + behind.max(1)
    }
}

fn lay_out(query: &str, status: String, room: usize) -> Layout<'_> {
    let mut line = Layout {
        label: LABEL,
        query,
        status,
        hints: HINTS,
    };
    if line.width() > room {
        line.hints = "";
    }
    if line.width() > room {
        line.status.clear();
    }
    if line.width() > room {
        line.label = "";
    }
    if line.width() > room {
        let tail = crate::width::suffix_within(query, room.saturating_sub(1));
        line.query = &query[tail..];
    }
    line
}

impl FindLine {
    pub fn matches(&self) -> &[Span] {
        &self.matches
    }

    pub fn current(&self) -> Option<Span> {
        self.current.map(|i| self.matches[i])
    }

    pub fn is_suggested(&self) -> bool {
        self.suggested
    }

    /// Nothing to look for: an empty query, or one of spaces.
    fn is_blank(&self) -> bool {
        self.query.trim().is_empty()
    }

    /// The line in `room` cells.
    pub fn layout(&self, room: usize) -> Layout<'_> {
        let status = match self.current {
            _ if self.is_blank() => String::new(),
            Some(i) => format!("{}/{}", i + 1, self.matches.len()),
            None => NO_MATCHES.to_string(),
        };
        lay_out(&self.query, status, room)
    }

    /// Looks for the query as it is now. Without a match the editor is back
    /// where it was when the line was opened.
    fn search(&mut self, state: &mut EditorState, vw: usize) {
        self.matches = find_in(&state.lines, &self.query, self.origin);
        self.current = first_from(&self.matches, self.origin);
        match self.current() {
            Some(found) => select(state, found, vw),
            None => self.before.restore(state),
        }
    }

    fn step(&mut self, back: bool, state: &mut EditorState, vw: usize) {
        let Some(i) = self.current else { return };
        let n = self.matches.len();
        let i = if back { (i + n - 1) % n } else { (i + 1) % n };
        self.current = Some(i);
        self.origin = self.matches[i].0;
        select(state, self.matches[i], vw);
    }

    fn insert(&mut self, text: &str, state: &mut EditorState, vw: usize) {
        if self.suggested {
            self.query.clear();
        }
        self.suggested = false;
        self.query.push_str(text);
        cap(&mut self.query);
        self.search(state, vw);
    }

    /// Text from a clipboard: cleaned as the editor cleans it, in one line.
    fn paste(&mut self, pasted: &str, state: &mut EditorState, vw: usize) {
        let text = text_ops::clean_input(pasted).replace("\r\n", " ").replace(['\r', '\n'], " ");
        if !text.is_empty() {
            self.insert(&text, state, vw);
        }
    }

    fn cut_to(&mut self, len: usize, state: &mut EditorState, vw: usize) {
        self.suggested = false;
        if len < self.query.len() {
            self.query.truncate(len);
            self.search(state, vw);
        }
    }
}

impl Find {
    /// The open line, for the frame.
    pub fn line(&self) -> Option<&FindLine> {
        self.line.as_ref()
    }

    /// A key: what it did, or `None` when it is the editor's.
    pub fn handle_key(
        &mut self,
        ev: KeyEvent,
        state: &mut EditorState,
        history: &mut History,
        clipboard: &mut EditorClipboard,
        ctx: &EditorContext<'_>,
    ) -> Option<Action> {
        let key = input::key_press(ev)?;
        let vw = view::editor_text_layout(ctx.cols as usize, ctx.prompt_width).0;

        let Some(line) = &mut self.line else {
            match (key.code, key.ctrl) {
                (KeyCode::Char('f'), true) => self.open(self.suggestion(state), state, history, vw),
                (KeyCode::F(3), _) => self.again(key.shift, state, history, ctx),
                _ => return None,
            }
            return Some(Action::Continue);
        };

        let query = line.query.as_str();
        match (key.code, key.ctrl) {
            (KeyCode::Esc, _) | (KeyCode::Char('c'), true) => {
                if let Some(line) = self.close() {
                    match line.current {
                        // The wheel may have left the match out of sight.
                        Some(i) => bring_into_view(line.matches[i], state, vw, ctx),
                        None => line.before.restore(state),
                    }
                }
            }
            (KeyCode::Char('s'), true) => {
                self.close();
                return Some(Action::Save);
            }
            // Shift+Enter and Shift+F3, where the terminal reports the Shift.
            (KeyCode::Up, _) => line.step(true, state, vw),
            (KeyCode::Enter | KeyCode::F(3), _) => line.step(key.shift, state, vw),
            (KeyCode::Down, _) | (KeyCode::Char('f'), true) => line.step(false, state, vw),
            (KeyCode::Char('w' | 'h') | KeyCode::Backspace, true) => {
                line.cut_to(text_ops::jump_prev_word(query, query.len()), state, vw);
            }
            (KeyCode::Backspace, _) => {
                line.cut_to(crate::width::cluster_start(query, query.len().saturating_sub(1)), state, vw);
            }
            (KeyCode::Char('u'), true) => line.cut_to(0, state, vw),
            (KeyCode::Char('v'), true) => line.paste(&clipboard.paste(), state, vw),
            (KeyCode::Char(c), _) if input::types_text(key.modifiers) && !c.is_control() => {
                line.insert(c.encode_utf8(&mut [0; 4]), state, vw);
            }
            _ => {}
        }
        Some(Action::Continue)
    }

    /// The mouse over an open line: `None` for what is the editor's.
    pub fn handle_mouse(
        &mut self,
        ev: &MouseEvent,
        state: &mut EditorState,
        clipboard: &mut EditorClipboard,
        ctx: &EditorContext<'_>,
    ) -> Option<Action> {
        let line = self.line.as_mut()?;
        match ev.kind {
            // The view scrolls under the open line.
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => return None,
            MouseEventKind::Down(MouseButton::Left) => {
                let size = (ctx.cols, ctx.rows);
                if ev.row != view::footer_row_for_state(&state.lines, state.view_top, ctx.prompt_width, size) {
                    // The view stays as it is: the click is where it points.
                    self.close();
                    return None;
                }
            }
            MouseEventKind::Down(MouseButton::Middle) => {
                let vw = view::editor_text_layout(ctx.cols as usize, ctx.prompt_width).0;
                line.paste(&clipboard.paste(), state, vw);
            }
            _ => {}
        }
        Some(Action::Continue)
    }

    /// A bracketed paste: `None` when no line is open.
    pub fn handle_paste(
        &mut self,
        pasted: &str,
        state: &mut EditorState,
        ctx: &EditorContext<'_>,
    ) -> Option<Action> {
        let vw = view::editor_text_layout(ctx.cols as usize, ctx.prompt_width).0;
        self.line.as_mut()?.paste(pasted, state, vw);
        Some(Action::Continue)
    }

    /// The query to open with: the selection when it lies within one line,
    /// else the last one.
    fn suggestion(&self, state: &EditorState) -> String {
        let mut query = match state.selection_range() {
            Some((start, end)) if start.0 == end.0 => state.lines[start.0][start.1..end.1].to_string(),
            _ => String::new(),
        };
        if query.trim().is_empty() {
            query.clone_from(&self.last);
        }
        cap(&mut query);
        query
    }

    fn open(&mut self, query: String, state: &mut EditorState, history: &mut History, vw: usize) {
        history.break_run();
        let mut line = FindLine {
            suggested: !query.is_empty(),
            query,
            matches: Vec::new(),
            current: None,
            origin: state.selection_range().map_or((state.row, state.col), |(start, _)| start),
            before: Place::of(state),
        };
        line.search(state, vw);
        self.line = Some(line);
    }

    /// Takes the line away. Its query is the last one from now on.
    fn close(&mut self) -> Option<FindLine> {
        let line = self.line.take()?;
        if !line.is_blank() {
            self.last.clone_from(&line.query);
        }
        Some(line)
    }

    /// F3 with the line closed: the next match of the last query, or the one
    /// before. With nothing to go to the line opens: to ask for a query, or
    /// to say that this one has no matches.
    fn again(&mut self, back: bool, state: &mut EditorState, history: &mut History, ctx: &EditorContext<'_>) {
        let vw = view::editor_text_layout(ctx.cols as usize, ctx.prompt_width).0;
        let cursor = (state.row, state.col);
        let (start, end) = state.selection_range().unwrap_or((cursor, cursor));
        let matches = find_in(&state.lines, &self.last, if back { (0, 0) } else { end });
        let found = if back { last_before(&matches, start) } else { first_from(&matches, end) };
        let Some(i) = found else {
            let query = if self.last.is_empty() { self.suggestion(state) } else { self.last.clone() };
            return self.open(query, state, history, vw);
        };
        history.break_run();
        select(state, matches[i], vw);
        bring_into_view(matches[i], state, vw, ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    const NONE: KeyModifiers = KeyModifiers::NONE;
    const CTRL: KeyModifiers = KeyModifiers::CONTROL;
    const SHIFT: KeyModifiers = KeyModifiers::SHIFT;

    /// The editor on a text, without a terminal: events go where the loop of
    /// `run_editor` sends them.
    struct Session {
        state: EditorState,
        find: Find,
        history: History,
        clipboard: EditorClipboard,
        size: (u16, u16),
    }

    impl Session {
        /// On `text`, the cursor at its start.
        fn on(text: &str) -> Self {
            let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
            Self {
                state: EditorState::from_prefill(&lines, true, 72),
                find: Find::default(),
                history: History::new(),
                clipboard: EditorClipboard::detached(),
                size: (80, 24),
            }
        }

        fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) -> Action {
            let ctx = context(self.size);
            let ev = KeyEvent::new(code, modifiers);
            let Self { state, find, history, clipboard, .. } = self;
            find.handle_key(ev, state, history, clipboard, &ctx)
                .unwrap_or_else(|| input::handle_key(ev, state, history, clipboard, &ctx).unwrap())
        }

        fn keys(&mut self, codes: &[KeyCode]) -> &mut Self {
            for &code in codes {
                self.press(code, NONE);
            }
            self
        }

        fn ctrl(&mut self, c: char) -> &mut Self {
            self.press(KeyCode::Char(c), CTRL);
            self
        }

        fn typed(&mut self, text: &str) -> &mut Self {
            for c in text.chars() {
                self.press(KeyCode::Char(c), NONE);
            }
            self
        }

        fn paste(&mut self, text: &str) -> bool {
            let ctx = context(self.size);
            self.find.handle_paste(text, &mut self.state, &ctx).is_some()
        }

        /// Whether the find line kept the event to itself.
        fn mouse(&mut self, kind: MouseEventKind, column: u16, row: u16) -> bool {
            let ctx = context(self.size);
            let ev = MouseEvent { kind, column, row, modifiers: NONE };
            self.find.handle_mouse(&ev, &mut self.state, &mut self.clipboard, &ctx).is_some()
        }

        fn query(&self) -> &str {
            &self.find.line().expect("the find line is open").query
        }

        /// The find line as it is drawn in `room` cells.
        fn shown(&self, room: usize) -> String {
            drawn(&self.find.line().expect("the find line is open").layout(room))
        }

        fn selected(&self) -> Option<Span> {
            self.state.selection_range()
        }

        fn place(&self) -> (Pos, Option<Pos>, usize, bool, usize) {
            let s = &self.state;
            ((s.row, s.col), s.anchor, s.view_top, s.follow_cursor, s.desired_col_cell)
        }
    }

    fn context(size: (u16, u16)) -> EditorContext<'static> {
        EditorContext {
            prompt_width: 4,
            editor_row: view::vertical_layout(size.0, size.1).0,
            cols: size.0,
            rows: size.1,
            prefill_lines: &[],
        }
    }

    fn drawn(line: &Layout<'_>) -> String {
        let mut out = format!("{}{}", line.label, line.query);
        for field in [line.status.as_str(), line.hints] {
            if !field.is_empty() {
                out.push_str(&" ".repeat(GAP));
                out.push_str(field);
            }
        }
        out
    }

    const F3: KeyCode = KeyCode::F(3);
    const ENTER: KeyCode = KeyCode::Enter;
    const ESC: KeyCode = KeyCode::Esc;

    #[test]
    fn a_phrase_is_found_across_a_line_break() {
        let lines: Vec<String> = ["buy", "", "Oat milk", "buy oat"].map(String::from).to_vec();
        assert_eq!(find_in(&lines, "buy oat", (0, 0)), [((0, 0), (2, 3)), ((3, 0), (3, 7))]);
        assert_eq!(find_in(&lines, "k b", (0, 0)), [((2, 7), (3, 1))]);
        assert_eq!(find_in(&lines, "oat", (0, 0)), [((2, 0), (2, 3)), ((3, 4), (3, 7))]);
        assert_eq!(find_in(&lines, "  ", (0, 0)), []);
        assert_eq!(find_in(&[String::new()], "a", (0, 0)), []);
    }

    #[test]
    fn typing_selects_the_first_match_from_the_cursor_on() {
        let mut s = Session::on("milk mint\nmint milk");
        s.keys(&[KeyCode::Right]).ctrl('f').typed("mi");
        assert_eq!(s.selected(), Some(((0, 5), (0, 7))));
        s.typed("l");
        assert_eq!(s.selected(), Some(((1, 5), (1, 8))));
        // Past the last one it starts over.
        s.ctrl('u').typed("milk m");
        assert_eq!(s.selected(), Some(((0, 0), (0, 6))));
    }

    #[test]
    fn next_and_previous_go_round_and_typing_goes_on_from_there() {
        let mut s = Session::on("a1 a2 a3 a4");
        s.ctrl('f').typed("a");
        let at = |s: &Session| s.selected().unwrap().0.1;
        assert_eq!(at(&s), 0);
        for (key, modifiers, col) in [
            (ENTER, NONE, 3),
            (KeyCode::Down, NONE, 6),
            (KeyCode::Char('f'), CTRL, 9),
            (F3, NONE, 0),
            (KeyCode::Up, NONE, 9),
            (ENTER, SHIFT, 6),
            (F3, SHIFT, 3),
        ] {
            s.press(key, modifiers);
            assert_eq!(at(&s), col, "{key:?} {modifiers:?}");
        }
        assert_eq!(s.shown(72), "Find: a   2/4   Enter next · Esc close");
        // One letter more does not go back to where the line was opened.
        s.typed("2");
        assert_eq!(at(&s), 3);
        s.press(KeyCode::Backspace, NONE);
        assert_eq!(at(&s), 3);
        assert_eq!(s.shown(72), "Find: a   2/4   Enter next · Esc close");
    }

    #[test]
    fn without_a_match_the_editor_is_where_it_was() {
        let mut s = Session::on(&["one milk", "two", "three milk"].repeat(20).join("\n"));
        // A selection made backwards, the view scrolled away by the wheel.
        s.state.goto(10, 3, 72);
        s.state.anchor = Some((12, 1));
        s.state.view_top = 30;
        s.state.follow_cursor = false;
        let before = s.place();
        s.ctrl('f');
        assert_eq!(s.place(), before, "opening the line moves nothing");
        assert_eq!(s.shown(72), "Find:    Enter next · Esc close");
        s.typed("milk");
        assert_eq!(s.selected(), Some(((11, 6), (11, 10))));
        s.keys(&[ENTER]).typed("x");
        assert_eq!(s.place(), before);
        assert_eq!(s.shown(72), "Find: milkx   no matches   Enter next · Esc close");
        // Nothing to go to.
        s.keys(&[ENTER, KeyCode::Up, F3]);
        assert_eq!(s.place(), before);
        // The typo undone, the search is where it was.
        s.keys(&[KeyCode::Backspace]);
        assert_eq!(s.selected(), Some(((12, 4), (12, 8))));
        s.ctrl('u');
        assert_eq!(s.place(), before);
        s.typed("zzz").state.view_top = 0; // the wheel, with the line open
        s.keys(&[ESC]);
        assert_eq!(s.place(), before);
        assert!(s.find.line().is_none());
    }

    #[test]
    fn a_closed_line_leaves_the_match_selected() {
        for (key, modifiers) in [(ESC, NONE), (KeyCode::Char('c'), CTRL)] {
            let mut s = Session::on("buy milk\nbuy oat milk");
            s.ctrl('f').typed("BUY  oat");
            assert!(matches!(s.press(key, modifiers), Action::Continue));
            assert!(s.find.line().is_none());
            assert_eq!(s.selected(), Some(((1, 0), (1, 7))));
            assert_eq!((s.state.row, s.state.col), (1, 7));
            s.typed("X");
            assert_eq!(s.state.joined(), "buy milk\nX milk");
            // Nothing but the X is there to undo.
            s.ctrl('z');
            assert_eq!(s.state.joined(), "buy milk\nbuy oat milk");
            assert!(s.history.undo(s.state.snapshot()).is_none());
        }
        // Esc once more is the editor's.
        let mut s = Session::on("a");
        s.ctrl('f').typed("a").keys(&[ESC]);
        assert!(matches!(s.press(ESC, NONE), Action::Cancel));
    }

    /// What was typed before a search and after it are two steps to undo.
    #[test]
    fn a_search_ends_the_undo_step() {
        // The find line, closed again without a match.
        let mut s = Session::on("");
        s.typed("ab").ctrl('f').keys(&[ESC]).typed("c");
        assert_eq!(s.state.joined(), "abc");
        s.ctrl('z');
        assert_eq!(s.state.joined(), "ab");

        // F3 with the line closed.
        let mut s = Session::on("milk");
        s.ctrl('f').typed("milk").keys(&[ESC, KeyCode::Home]).typed("ab").keys(&[F3]).typed("c");
        assert_eq!(s.state.joined(), "abc");
        s.ctrl('z');
        assert_eq!(s.state.joined(), "abmilk");
    }

    /// All of it, from its first line to its last.
    #[test]
    fn a_closed_line_brings_the_match_back_into_view() {
        let mut lines = vec!["x"; 60];
        lines[20] = "buy";
        lines[21] = "milk";
        let mut s = Session::on(&lines.join("\n"));
        s.ctrl('f').typed("buy milk").state.follow_cursor = false; // the wheel
        s.state.view_top = 46;
        s.keys(&[ESC]);
        assert!(s.state.follow_cursor);
        assert_eq!(s.state.view_top, 20);
    }

    #[test]
    fn a_save_closes_the_line_and_saves() {
        for c in ['s', 'S', 'ы'] {
            let mut s = Session::on("milk");
            s.ctrl('f').typed("m");
            assert!(matches!(s.press(KeyCode::Char(c), CTRL), Action::Save), "{c}");
            assert!(s.find.line().is_none());
        }
    }

    #[test]
    fn the_line_opens_with_the_last_query_which_typing_replaces() {
        let mut s = Session::on("milk tea milk tea");
        s.ctrl('f').typed("milk").keys(&[ESC, KeyCode::Home]).ctrl('f');
        assert_eq!(s.query(), "milk");
        assert_eq!(s.selected(), Some(((0, 0), (0, 4))));
        s.typed("t").typed("ea");
        assert_eq!(s.query(), "tea");
        // A paste replaces it as well, Backspace corrects it.
        s.keys(&[ESC, KeyCode::Home]).ctrl('f');
        assert!(s.paste("milk t"));
        assert_eq!(s.query(), "milk t");
        s.keys(&[ESC, KeyCode::Home]).ctrl('f').keys(&[KeyCode::Backspace]).typed("t");
        assert_eq!(s.query(), "milk t");
        // A line closed empty does not forget it.
        s.ctrl('u').keys(&[ESC]).ctrl('f');
        assert_eq!(s.query(), "milk t");
    }

    #[test]
    fn a_selection_within_one_line_is_the_query() {
        let mut s = Session::on("tea milk\ntea milk");
        s.state.goto(0, 8, 72);
        s.state.anchor = Some((0, 4));
        s.ctrl('f');
        // The selected word itself is the first match, not the next one.
        assert_eq!((s.query(), s.selected()), ("milk", Some(((0, 4), (0, 8)))));
        assert_eq!(s.shown(72), "Find: milk   1/2   Enter next · Esc close");
        s.keys(&[ESC]);
        // One over a line break is not, nor are blanks: the last query is.
        for (anchor, cursor) in [((0, 0), (1, 1)), ((0, 3), (0, 4))] {
            s.state.goto(cursor.0, cursor.1, 72);
            s.state.anchor = Some(anchor);
            s.ctrl('f');
            assert_eq!(s.query(), "milk");
            assert_eq!(s.selected(), Some(((0, 4), (0, 8))), "looked for from the start of the selection");
            s.keys(&[ESC]);
        }
        // Nor is one that reaches into the selection.
        let mut s = Session::on("ababa x");
        s.state.goto(0, 5, 72);
        s.state.anchor = Some((0, 2));
        s.ctrl('f');
        assert_eq!((s.query(), s.selected()), ("aba", Some(((0, 2), (0, 5)))));
        assert_eq!(s.shown(72), "Find: aba   1/1   Enter next · Esc close");
        s.keys(&[ESC]).typed("Z");
        assert_eq!(s.state.joined(), "abZ x");
    }

    #[test]
    fn f3_goes_from_match_to_match_with_the_line_closed() {
        let mut s = Session::on("milk tea milk tea milk");
        s.ctrl('f').typed("milk").keys(&[ESC]);
        let at = |s: &Session| s.selected().unwrap().0.1;
        for (modifiers, col) in [(NONE, 9), (NONE, 18), (NONE, 0), (SHIFT, 18), (SHIFT, 9)] {
            s.press(F3, modifiers);
            assert_eq!(at(&s), col);
            assert!(s.find.line().is_none());
        }
        // From the cursor when nothing is selected.
        s.state.goto(0, 7, 72);
        s.state.clear_selection();
        s.press(F3, SHIFT);
        assert_eq!(at(&s), 0);
        // The text may have changed since.
        s.typed("X").keys(&[F3]);
        assert_eq!((at(&s), s.state.joined().as_str()), (6, "X tea milk tea milk"));
        // What starts at the cursor comes next, be it a part of an earlier match.
        let mut s = Session::on("milkmilkmilk");
        s.ctrl('f').typed("milkmilk").keys(&[ESC]);
        s.state.goto(0, 4, 72);
        s.state.clear_selection();
        for (modifiers, col) in [(NONE, 4), (SHIFT, 0)] {
            s.press(F3, modifiers);
            assert_eq!(at(&s), col);
        }
    }

    #[test]
    fn f3_with_nothing_to_go_to_opens_the_line() {
        let mut s = Session::on("milk tea");
        s.keys(&[F3]);
        assert_eq!(s.query(), "");
        s.typed("milk").keys(&[ESC]).typed("oat");
        let before = s.place();
        // The query it looked for, not what is selected.
        s.state.anchor = Some((0, 0));
        s.press(F3, SHIFT);
        assert_eq!(s.shown(72), "Find: milk   no matches   Enter next · Esc close");
        s.keys(&[ESC]);
        s.state.clear_selection();
        assert_eq!(s.place(), before);
    }

    /// A match over a line break that Shift+F3 finds above the view is shown
    /// from its start, though the frame follows the cursor at its end.
    #[test]
    fn f3_shows_the_start_of_a_match() {
        let mut lines = vec!["x"; 60];
        lines[20] = "buy";
        lines[21] = "milk";
        let mut s = Session::on(&lines.join("\n"));
        s.ctrl('f').typed("buy milk").keys(&[ESC, KeyCode::Down]);
        s.state.goto(59, 0, 72);
        s.state.clear_selection();
        s.state.view_top = 46;
        s.press(F3, SHIFT);
        assert_eq!(s.selected(), Some(((20, 0), (21, 4))));
        assert_eq!(s.state.view_top, 20);
    }

    #[test]
    fn the_query_is_edited_by_clusters_and_words() {
        let mut s = Session::on("x");
        s.ctrl('f').typed("two words e\u{301}");
        s.keys(&[KeyCode::Backspace]);
        assert_eq!(s.query(), "two words ");
        s.ctrl('w');
        assert_eq!(s.query(), "two ");
        s.typed("a b").ctrl('h');
        assert_eq!(s.query(), "two a ");
        s.press(KeyCode::Backspace, CTRL);
        assert_eq!(s.query(), "two ");
        s.typed("👨\u{200d}👩\u{200d}👧").keys(&[KeyCode::Backspace]);
        assert_eq!(s.query(), "two ");
        s.ctrl('u').keys(&[KeyCode::Backspace]).ctrl('w');
        assert_eq!(s.query(), "");
        // Keys that have no meaning here do nothing, to the text neither.
        s.typed("q").keys(&[KeyCode::Left, KeyCode::Home, KeyCode::Tab, KeyCode::Delete, KeyCode::PageUp]);
        s.ctrl('k').ctrl('x').ctrl('z').ctrl('r').ctrl('a').press(KeyCode::Char('b'), KeyModifiers::ALT);
        assert_eq!((s.query(), s.state.joined().as_str()), ("q", "x"));
    }

    #[test]
    fn a_pasted_query_is_one_clean_line_of_bounded_length() {
        let mut s = Session::on("oat milk\nand more");
        assert!(!s.paste("no line is open"));
        s.ctrl('f');
        assert!(s.paste("milk\r\nand\x1b[31m\tm"));
        assert_eq!(s.query(), "milk and[31m    m");
        s.ctrl('u');
        assert!(s.paste("\x07"));
        assert_eq!(s.query(), "");
        s.paste("milk\nand");
        assert_eq!(s.selected(), Some(((0, 4), (1, 3))));

        s.ctrl('u').paste(&"a".repeat(5000));
        assert_eq!(s.query().chars().count(), QUERY_LIMIT);
        s.typed("b");
        assert_eq!(s.query().chars().count(), QUERY_LIMIT);
        // Not cut inside a cluster.
        s.ctrl('u').paste(&format!("{}e\u{301}", "a".repeat(QUERY_LIMIT - 1)));
        assert_eq!(s.query(), "a".repeat(QUERY_LIMIT - 1));
    }

    #[test]
    fn a_click_in_the_text_closes_the_line_and_one_on_the_line_does_not() {
        const CLICK: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
        // 80x24: the text starts on row 5, the footer is on row 20; one row:
        // the line has the only one.
        for (size, row) in [((80, 24), 20), ((80, 1), 0)] {
            let mut s = Session::on("milk tea");
            s.size = size;
            s.ctrl('f').typed("tea");
            assert!(s.mouse(CLICK, 10, row));
            assert!(s.mouse(MouseEventKind::Drag(MouseButton::Left), 10, row));
            assert!(s.mouse(MouseEventKind::Up(MouseButton::Left), 10, row));
            assert_eq!((s.query(), s.selected()), ("tea", Some(((0, 5), (0, 8)))));
            // The wheel is the view's, and closes nothing.
            assert!(!s.mouse(MouseEventKind::ScrollDown, 10, row));
            assert!(s.find.line().is_some());
        }
        let mut s = Session::on("milk tea");
        s.ctrl('f').typed("tea");
        assert!(!s.mouse(CLICK, 10, 5));
        assert!(s.find.line().is_none());
        // It was a search all the same.
        s.keys(&[KeyCode::Home, F3]);
        assert_eq!(s.selected(), Some(((0, 5), (0, 8))));
    }

    #[test]
    fn the_matches_of_a_row_are_cut_to_it() {
        let matches = [((0, 2), (0, 4)), ((0, 6), (2, 1)), ((2, 1), (2, 3)), ((4, 0), (4, 9))];
        let row = |buf_idx, from, to| -> Vec<(usize, usize)> {
            let parts = matches_in_row(&matches, buf_idx, &(from..to));
            parts.into_iter().map(|part| (part.start, part.end)).collect()
        };
        assert_eq!(row(0, 0, 7), [(2, 4), (6, 7)]);
        assert_eq!(row(0, 7, 12), [(0, 5)]);
        assert_eq!(row(1, 0, 5), [(0, 5)]);
        assert_eq!(row(1, 0, 0), []); // an empty line
        assert_eq!(row(2, 0, 5), [(0, 1), (1, 3)]);
        assert_eq!(row(3, 0, 5), []);
        // One soft wrap ends a match, the next row begins with its rest.
        assert_eq!(row(4, 0, 4), [(0, 4)]);
        assert_eq!(row(4, 4, 9), [(0, 5)]);
        assert_eq!(row(4, 9, 12), []);
        assert_eq!(matches_in_row(&[], 0, &(0..5)), []);
    }

    /// The hints go first, then the counter, then the label; then the query
    /// shows its tail. The cursor always has a cell of its own.
    #[test]
    fn the_find_line_shortens_to_the_room_it_has() {
        let line = |query: &'static str, room| drawn(&lay_out(query, "2/5".to_string(), room));
        assert_eq!(line("milk", 41), "Find: milk   2/5   Enter next · Esc close");
        assert_eq!(line("milk", 40), "Find: milk   2/5");
        assert_eq!(line("milk", 16), "Find: milk   2/5");
        assert_eq!(line("milk", 15), "Find: milk");
        assert_eq!(line("milk", 11), "Find: milk");
        assert_eq!(line("milk", 10), "milk");
        assert_eq!(line("milk", 5), "milk");
        assert_eq!(line("milk", 4), "ilk");
        assert_eq!(line("milk", 1), "");
        assert_eq!(line("日本語", 6), "本語");
        assert_eq!(line("日本語", 5), "本語");
        assert_eq!(line("日本語", 4), "語");

        let long = "a query of 日本語 and e\u{301}, longer than the line 👨\u{200d}👩\u{200d}👧 is wide, by far";
        for query in ["", "milk", long] {
            for status in ["", "12/345", NO_MATCHES] {
                let mut fields = usize::MAX;
                for room in (0..=80).rev() {
                    let line = lay_out(query, status.to_string(), room);
                    assert!(room == 0 || line.width() <= room, "{room}: {line:?}");
                    assert!(room == 0 || line.cursor() < room, "{room}: {line:?}");
                    assert!(query.ends_with(line.query));
                    // A field that went does not come back in less room.
                    let left = [line.hints, line.status.as_str(), line.label].iter().filter(|f| !f.is_empty()).count();
                    assert!(left <= fields, "{room}: {line:?}");
                    assert!(line.query == query || left == 0, "{room}: {line:?}");
                    fields = left;
                }
            }
        }
    }
}
