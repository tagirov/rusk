use std::ops::Range;

use colored::*;

use super::HandlerCLI;
use crate::config::{ColorValue, theme};
use crate::model::Task;
use crate::search::Query;

/// Narrowest id column in `rusk list`, matching the "id" header.
const ID_COLUMN_MIN_WIDTH: usize = 2;
/// Everything in a list line except the id: `"  "`, the status marker, `" "`,
/// `"  "`, the 9-column date and `"  "`. Also the indent of wrapped lines.
const LIST_PREFIX_FIXED_WIDTH: usize = 17;
/// Rule under the list header for a two-digit id column.
const LIST_RULE_WIDTH: usize = 46;
/// Columns held by the short date (`14-sep-26`) in a list line; a date of
/// another century (`14-sep-1975`) widens the column.
const DATE_COLUMN_WIDTH: usize = 9;
/// Marks a task the compact view shows only the beginning of.
const SHORTENED: &str = "…";
/// Cells left free on either side of a task's text below a report or a
/// question.
pub(super) const TEXT_BLOCK_MARGIN: usize = 4;

/// A row of wrapped text: the byte ranges of the words (or of the pieces of
/// a word too long for a row) it shows, printed with one space between them.
type Row = Vec<Range<usize>>;

/// What a span of a task's text is painted as, apart from the text color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Highlight {
    /// The first word, in the color a plugin gives it (a keyword).
    Head(ColorValue),
    /// What the search found (`search_match`, bold).
    Match,
}

impl HandlerCLI {
    #[doc(hidden)]
    pub fn get_max_line_width() -> usize {
        #[cfg(feature = "interactive")]
        let raw = crossterm::terminal::size().map_or(0, |(width, _)| width);
        #[cfg(not(feature = "interactive"))]
        let raw = 0u16;
        Self::normalize_terminal_width(raw)
    }

    #[doc(hidden)]
    pub fn normalize_terminal_width(raw: u16) -> usize {
        const DEFAULT_WIDTH: usize = 80;
        let w = raw as usize;
        if w == 0 {
            DEFAULT_WIDTH
        } else {
            w.min(DEFAULT_WIDTH)
        }
    }

    /// A date as every message prints it: `D-mon-yy` (`7-jul-26`). A year
    /// outside 2000-2099 keeps all four digits, as two of them would name
    /// another century (REVIEW №18).
    fn short_date(date: chrono::NaiveDate) -> String {
        use chrono::Datelike;
        let year = if (2000..=2099).contains(&date.year()) {
            date.format("%y").to_string()
        } else {
            // Four digits, a year below 1000 read from a file too.
            format!("{:04}", date.year())
        };
        format!(
            "{}-{}-{year}",
            date.day(),
            date.format("%b").to_string().to_lowercase()
        )
    }

    /// [`short_date`](Self::short_date) in its color. An overdue date is in
    /// `date_overdue`, today's in `date_today`, a later one in
    /// `date_upcoming`; that of a done task is in `done_marker`, whenever it
    /// was due.
    pub(crate) fn colored_short_date(date: chrono::NaiveDate, done: bool) -> ColoredString {
        let today = chrono::Local::now().date_naive();
        let color = if done {
            theme().done_marker
        } else if date < today {
            theme().date_overdue
        } else if date == today {
            theme().date_today
        } else {
            theme().date_upcoming
        };
        color.paint(&Self::short_date(date))
    }

    /// The id of a task as the list shows it: an open one bold, red when it
    /// is overdue and else in the priority's color when it has one (the `p`
    /// before it still tells the priority of an overdue one); that of a done
    /// task gray like the rest of its row.
    fn colored_list_id(task: &Task) -> ColoredString {
        let theme = theme();
        let id = task.id.to_string();
        if task.done {
            return theme.done_marker.paint(&id);
        }
        let color = if task.date.is_some_and(|date| date < chrono::Local::now().date_naive()) {
            theme.date_overdue
        } else if task.priority {
            theme.priority_marker
        } else {
            theme.task_id
        };
        color.paint(&id).bold()
    }

    /// The theme color of a task's text: `task_done_text` for a done task
    /// when that is set, else `task_text`.
    pub(crate) fn task_text_color(done: bool) -> ColorValue {
        let theme = theme();
        if done && theme.task_done_text != ColorValue::Default {
            theme.task_done_text
        } else {
            theme.task_text
        }
    }

    /// Cells for a task's text below a report or a question, on a terminal
    /// `max_line_width` cells wide.
    pub(crate) fn text_block_width(max_line_width: usize) -> usize {
        max_line_width.saturating_sub(2 * TEXT_BLOCK_MARGIN)
    }

    /// The rows of a task's `text` below a report or a question, not
    /// indented yet, painted as the full view of the list paints them.
    /// `text` is the task's own: its control characters are escaped here, so
    /// a task cannot drive the terminal.
    pub(crate) fn text_block_rows(text: &str, done: bool, width: usize) -> Vec<String> {
        Self::paint_rows_in(&crate::printable::escape(text), width, None, Self::task_text_color(done), !done)
    }

    /// The lines of a task's `text` below a report, wrapped to a terminal
    /// `max_line_width` cells wide, with `suffix` (styled by the caller)
    /// after the last one; a suffix that would push that line past the width
    /// gets lines of its own instead.
    pub(crate) fn text_block(text: &str, suffix: Option<&str>, done: bool, max_line_width: usize) -> String {
        let width = Self::text_block_width(max_line_width);
        let indent = " ".repeat(TEXT_BLOCK_MARGIN);
        let mut rows = Self::text_block_rows(text, done, width);
        if let Some(suffix) = suffix {
            let last = rows.last_mut().filter(|row| Self::display_width(row) + Self::display_width(suffix) <= width);
            match last {
                Some(row) => row.push_str(suffix),
                None => rows.extend(Self::note_alone(suffix, width, done)),
            }
        }
        rows.iter().map(|row| format!("{indent}{row}\n")).collect()
    }

    /// The dependency note on lines of its own ([`wrap_suffix_alone`]), gray
    /// still when the task is done.
    ///
    /// [`wrap_suffix_alone`]: Self::wrap_suffix_alone
    fn note_alone(note: &str, width: usize, done: bool) -> Vec<String> {
        let color = if done { theme().done_marker } else { ColorValue::Default };
        Self::wrap_suffix_alone(note, width).iter().map(|line| color.paint(line).to_string()).collect()
    }

    /// Width of styled text in terminal cells: ANSI codes take no cells.
    #[doc(hidden)]
    pub fn display_width(s: &str) -> usize {
        crate::width::width(&Self::strip_ansi_codes(s))
    }

    /// The dependency note `(1,2,…)` laid out on lines of its own, for when it
    /// does not fit after the task text. Its own line is no free pass past the
    /// width: a long list of ids is wrapped like any other text, at the commas
    /// so the ids stay readable. The styling of the ids is dropped — wrapping
    /// cannot carry ANSI codes through.
    #[doc(hidden)]
    pub fn wrap_suffix_alone(suffix: &str, width: usize) -> Vec<String> {
        let plain = Self::strip_ansi_codes(suffix);
        let plain = plain.trim_start();
        if crate::width::width(plain) <= width {
            return vec![plain.to_string()];
        }
        // Too long even on a line of its own: break it at the commas, where
        // an id stays readable, rather than through the digits.
        Self::wrap_text_by_words(&plain.replace(',', ", "), width)
    }

    /// `s` without the ANSI sequences rusk styles its own output with, so
    /// it can be measured. A sequence ends where the terminal ends it: a CSI
    /// (`ESC [`) at its final byte (`@`..`~`), an OSC (`ESC ]`) at BEL or
    /// ST, any other escape after one character. Task text is escaped before
    /// it is styled (`printable::escape`) and holds no ESC by then.
    #[doc(hidden)]
    pub fn strip_ansi_codes(s: &str) -> String {
        let mut result = String::with_capacity(s.len());
        let mut chars = s.chars().peekable();

        while let Some(ch) = chars.next() {
            if ch != '\x1b' {
                result.push(ch);
                continue;
            }
            match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.next_if_eq(&'\\').is_some() {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }

        result
    }

    /// Punctuation that ends a sentence or a clause, which the compact view
    /// cuts off the end of a line. Quotes and brackets are not in it: a
    /// closing one belongs to an opening one earlier in the line (REVIEW
    /// №122).
    fn is_trailing_sentence_punct(c: char) -> bool {
        matches!(
            c,
            '.' | ',' | ';' | ':' | '!' | '?' | '…'
                | '‐' | '‑' | '‒' | '–' | '—' | '―'
                | '‼' | '⁇' | '⁈' | '⁉'
                | '·'
                | '¿' | '¡'
                // CJK and fullwidth forms
                | '。' | '、' | '｡' | '､'
                | '\u{ff0c}' // Fullwidth comma
                | '\u{ff0e}' // Fullwidth full stop
                | '\u{ff1a}' // Fullwidth colon
                | '\u{ff1b}' // Fullwidth semicolon
                | '\u{ff01}' // Fullwidth exclamation mark
                | '\u{ff1f}' // Fullwidth question mark
                // Arabic
                | '\u{060c}' // Arabic comma
                | '\u{061b}' // Arabic semicolon
                | '\u{061f}' // Arabic question mark
                | '\u{06d4}' // Arabic full stop
                // Small and vertical forms
                | '\u{fe50}'..='\u{fe57}'
                | '\u{fe10}'..='\u{fe16}'
                | '\u{2e41}' // Reversed comma
        )
    }

    /// Trims whitespace and invisible trailing marks so punctuation before them is reachable.
    fn trim_end_display_noise(s: &str) -> &str {
        let mut end = s.len();
        while end > 0 {
            let slice = &s[..end];
            let Some(ch) = slice.chars().next_back() else {
                break;
            };
            if ch.is_whitespace()
                || matches!(
                    ch,
                    '\u{200b}' // ZWSP
                        | '\u{200c}' // ZWNJ
                        | '\u{200d}' // ZWJ
                        | '\u{2060}' // Word joiner
                        | '\u{feff}' // BOM / ZWNBSP
                )
            {
                end -= ch.len_utf8();
            } else {
                break;
            }
        }
        &s[..end]
    }

    /// Strips trailing sentence punctuation. Used for `list --compact`.
    #[doc(hidden)]
    pub fn trim_trailing_punctuation(s: &str) -> &str {
        let mut end = s.len();
        while end > 0 {
            let slice = &s[..end];
            let Some(ch) = slice.chars().next_back() else {
                break;
            };
            if Self::is_trailing_sentence_punct(ch) {
                end -= ch.len_utf8();
            } else {
                break;
            }
        }
        &s[..end]
    }

    /// Trims end whitespace, then repeatedly removes trailing punctuation and
    /// whitespace (e.g. `"a. "` → `"a"`). A line of nothing but punctuation
    /// (`...`) is left as it is rather than shown as nothing.
    #[doc(hidden)]
    pub fn trim_first_line_for_compact_list(s: &str) -> &str {
        let s = Self::trim_end_display_noise(s);
        let mut trimmed = s;
        loop {
            let next = Self::trim_trailing_punctuation(trimmed);
            let next = Self::trim_end_display_noise(next);
            if next.len() == trimmed.len() {
                break;
            }
            trimmed = next;
        }
        if trimmed.is_empty() { s } else { trimmed }
    }

    /// Rows of `text` laid out in `width` cells: each line of the text is
    /// broken between words, a word wider than a row is cut into pieces
    /// between grapheme clusters, and every line takes at least one row.
    /// Rows hold byte ranges of `text`, so what a search matched in `text`
    /// can be found again in them (see [`Self::paint_rows`]).
    fn wrap_rows(text: &str, width: usize) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut line_start = 0;
        for line in text.split('\n') {
            Self::wrap_line(line, line_start, width, &mut rows);
            line_start += line.len() + 1;
        }
        rows
    }

    fn wrap_line(line: &str, base: usize, width: usize, rows: &mut Vec<Row>) {
        let first_row = rows.len();
        let mut current: Row = Vec::new();
        let mut current_width = 0usize;

        // Split an over-long word into chunks that fit the width, cutting
        // only between grapheme clusters so a flag, a ZWJ sequence or a
        // letter with its accent stays whole. A cluster wider than the whole
        // width still gets a chunk of its own, so a zero (or narrow) width
        // cannot loop forever.
        let push_word_chunks = |rows: &mut Vec<Row>, start: usize, word: &str| {
            let mut offset = 0;
            while offset < word.len() {
                let take = crate::width::prefix_within(&word[offset..], width);
                let piece = start + offset..start + offset + take;
                rows.push(vec![piece]);
                offset += take;
            }
        };

        for (offset, word) in words(line) {
            let start = base + offset;
            let word_width = crate::width::width(word);

            if !current.is_empty() && current_width + 1 + word_width <= width {
                current.push(start..start + word.len());
                current_width += 1 + word_width;
                continue;
            }
            if !current.is_empty() {
                rows.push(std::mem::take(&mut current));
            }
            if word_width <= width {
                current.push(start..start + word.len());
                current_width = word_width;
            } else {
                push_word_chunks(rows, start, word);
                current_width = 0;
            }
        }

        if !current.is_empty() {
            rows.push(current);
        }
        if rows.len() == first_row {
            rows.push(Vec::new());
        }
    }

    /// `row` of `text` as printed: its pieces with one space between them.
    fn row_text(text: &str, row: &[Range<usize>]) -> String {
        let pieces: Vec<&str> = row.iter().map(|range| &text[range.clone()]).collect();
        pieces.join(" ")
    }

    #[doc(hidden)]
    pub fn wrap_text_by_words(text: &str, width: usize) -> Vec<String> {
        Self::wrap_rows(text, width)
            .iter()
            .map(|row| Self::row_text(text, row))
            .collect()
    }

    /// Rows of `text` wrapped to `width` as [`wrap_text_by_words`] lays them
    /// out, with whatever `query` finds in `text` painted in the theme's
    /// `search_match` color (bold). A match is found in the text as it is,
    /// so it is painted wherever its words land: across a row break, in both
    /// pieces of a word cut in two, and over the one space printed for a
    /// run of whitespace (REVIEW №36).
    ///
    /// [`wrap_text_by_words`]: Self::wrap_text_by_words
    #[doc(hidden)]
    pub fn paint_rows(text: &str, width: usize, query: Option<&Query>) -> Vec<String> {
        Self::paint_rows_in(text, width, query, ColorValue::Default, true)
    }

    /// [`paint_rows`](Self::paint_rows) with the rest of the text in
    /// `color` (nothing added for the terminal default) and, with
    /// `keywords`, the first word in the color a plugin gives it (see
    /// [`crate::plugins`]) — unless a match reaches into it: the match wins
    /// where they meet.
    pub(crate) fn paint_rows_in(
        text: &str,
        width: usize,
        query: Option<&Query>,
        color: ColorValue,
        keywords: bool,
    ) -> Vec<String> {
        let rows = Self::wrap_rows(text, width);
        let matches = query.map_or_else(Vec::new, |query| query.find_all(text));
        // In order and disjoint: the keyword is the first word, and it is
        // left out when a match (they are in order, too) begins inside it.
        let mut spans: Vec<(Range<usize>, Highlight)> = Vec::new();
        if keywords
            && let Some((head, color)) = crate::plugins::head(text)
            && matches.first().is_none_or(|m| m.start >= head.end)
        {
            spans.push((head, Highlight::Head(color)));
        }
        spans.extend(matches.into_iter().map(|m| (m, Highlight::Match)));
        rows.iter()
            .map(|row| {
                if spans.is_empty() {
                    color.paint(&Self::row_text(text, row)).to_string()
                } else {
                    Self::paint_row(text, row, &spans, color)
                }
            })
            .collect()
    }

    fn paint_row(
        text: &str,
        row: &[Range<usize>],
        spans: &[(Range<usize>, Highlight)],
        color: ColorValue,
    ) -> String {
        // Runs of the row, each wholly inside one span or wholly outside:
        // neighbors in the same state are merged, so a phrase is painted as
        // one span.
        let mut runs: Vec<(String, Option<Highlight>)> = Vec::new();
        let mut push = |piece: &str, lit: Option<Highlight>| match runs.last_mut() {
            Some((run, run_lit)) if *run_lit == lit => run.push_str(piece),
            _ => runs.push((piece.to_string(), lit)),
        };
        // The spans are in order and do not overlap: the first one that
        // ends after `at` is the one `at` is in, or else the next to come.
        // Looked up by bisection, so painting takes time in proportion to
        // the text, however many matches it holds.
        let from = |at: usize| spans.partition_point(|(m, _)| m.end <= at);
        for (i, range) in row.iter().enumerate() {
            if i > 0 {
                // The space stands for the whitespace between two words: lit
                // when a span runs on across it.
                let gap = row[i - 1].end..range.start;
                let lit = spans
                    .get(from(gap.start))
                    .filter(|(m, _)| m.start < gap.start && gap.end < m.end)
                    .map(|(_, highlight)| *highlight);
                push(" ", lit);
            }
            let mut at = range.start;
            while at < range.end {
                // Up to the next boundary of a span, or the end of the piece.
                let (lit, next) = match spans.get(from(at)) {
                    Some((m, highlight)) if m.start <= at => (Some(*highlight), m.end),
                    Some((m, _)) => (None, m.start),
                    None => (None, range.end),
                };
                let next = next.min(range.end);
                push(&text[at..next], lit);
                at = next;
            }
        }
        runs.into_iter()
            .map(|(run, lit)| match lit {
                Some(Highlight::Match) => theme().search_match.paint(&run).bold().to_string(),
                Some(Highlight::Head(color)) => color.paint(&run).to_string(),
                None => color.paint(&run).to_string(),
            })
            .collect()
    }

    /// The one row the compact view shows of `text` (escaped) in `width`
    /// cells: the first row of its first line, trailing sentence punctuation
    /// cut. When that is not the whole task — the line goes on in further
    /// rows, or more lines follow — it ends in `…`, and the row is made one
    /// cell narrower to keep room for it (REVIEW №169).
    #[doc(hidden)]
    pub fn compact_row(text: &str, width: usize) -> String {
        let (row, shortened) = Self::compact_row_parts(text, width);
        if shortened { format!("{row}{SHORTENED}") } else { row }
    }

    /// [`compact_row`](Self::compact_row) without its `…`, and whether it
    /// takes one: the list colors a leading keyword of the row first.
    fn compact_row_parts(text: &str, width: usize) -> (String, bool) {
        let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
        let first = Self::trim_first_line_for_compact_list(first);
        let rows = Self::wrap_text_by_words(first, width);
        let shortened = rows.len() > 1 || !rest.trim().is_empty();
        if !shortened {
            return (rows.into_iter().next().unwrap_or_default(), false);
        }
        let rows = Self::wrap_text_by_words(first, width.saturating_sub(1));
        let row = rows.first().map_or("", |row| Self::trim_first_line_for_compact_list(row));
        (row.to_string(), true)
    }

    /// `tasks` as `rusk list` prints them to a terminal `max_line_width`
    /// cells wide: a header, a row per task line, and the text wrapped under
    /// its column. `query` paints what it finds (search); `compact` shows one
    /// row per task.
    pub(crate) fn format_task_list(
        tasks: &[&Task],
        compact: bool,
        query: Option<&Query>,
        max_line_width: usize,
    ) -> String {
        if tasks.is_empty() {
            return format!("{}\n", theme().warning.paint("No tasks"));
        }

        // The id column is as wide as the widest id on screen (never narrower
        // than the two digits the header needs), so three- and four-digit ids
        // keep the date and the text where the header promises them and the
        // continuation indent below matches the first line.
        let id_width = tasks
            .iter()
            .map(|t| t.id.to_string().len())
            .max()
            .unwrap_or(ID_COLUMN_MIN_WIDTH)
            .max(ID_COLUMN_MIN_WIDTH);
        let id_pad = " ".repeat(id_width - ID_COLUMN_MIN_WIDTH);
        // So is the date column as wide as the widest date: one of another
        // century shows all four digits of its year (REVIEW №18), and the
        // text after it must not move.
        let date_width = tasks
            .iter()
            .filter_map(|t| t.date)
            .map(|d| Self::short_date(d).chars().count())
            .max()
            .unwrap_or(DATE_COLUMN_WIDTH)
            .max(DATE_COLUMN_WIDTH);
        let date_pad = " ".repeat(date_width - DATE_COLUMN_WIDTH);

        let mut out = format!(
            "\n  #  {}{}    {}{}       {}\n",
            id_pad,
            theme().list_header.paint("id"),
            date_pad,
            theme().list_header.paint("date"),
            theme().list_header.paint("task")
        );
        let rule = (LIST_RULE_WIDTH + id_width - ID_COLUMN_MIN_WIDTH + date_width - DATE_COLUMN_WIDTH)
            .min(max_line_width.saturating_sub(2));
        out.push_str(&format!("  {}\n", "─".repeat(rule)));

        // "  " + status + " " + id + "  " + date + "  "
        let prefix_width = LIST_PREFIX_FIXED_WIDTH + id_width + date_width - DATE_COLUMN_WIDTH;
        let indent = " ".repeat(prefix_width);
        let available_width = max_line_width
            .saturating_sub(prefix_width)
            .saturating_sub(4);

        for task in tasks {
            let status = if task.done {
                theme().done_marker.paint("✔")
            } else if task.priority {
                theme().priority_marker.paint("p").bold()
            } else {
                "•".normal()
            };

            let date_colored = task
                .date
                .map(|d| Self::colored_short_date(d, task.done))
                .unwrap_or_else(|| "".normal());

            // Escaped before anything measures or highlights it: the text is
            // data, and a control character in it must not reach the terminal.
            let shown = crate::printable::escape(&task.text);

            // Dependencies land right after the text (ids bold, parens not):
            // on the single shown line in compact mode, otherwise after the
            // last line. Compact mode shows one line only, so the note takes
            // its room out of the wrap budget instead of running past the
            // terminal width.
            let after_note = Self::after_suffix(task).map(|s| format!(" {s}"));
            let after_width = after_note.as_deref().map_or(0, Self::display_width);
            // A note worth more than half the line would leave a stub of a
            // task instead of a compact line: then it goes below, like in the
            // full view, rather than eating the text.
            let wrap_width = if compact && after_width * 2 <= available_width {
                available_width - after_width
            } else {
                available_width
            };
            // The text in its theme color, a keyword at its head in the
            // keyword color; the compact row gets its `…` after. A done
            // task's keyword asks for nothing any more: it is painted as the
            // rest of its text.
            let color = Self::task_text_color(task.done);
            let rows = if compact {
                let (row, shortened) = Self::compact_row_parts(&shown, wrap_width);
                let mark = if shortened { color.paint(SHORTENED).to_string() } else { String::new() };
                // Asked of the whole text: the row begins with its first
                // word, or with as much of a long one as fits.
                let head = if task.done { None } else { crate::plugins::head(&shown) };
                let head = head.map(|(at, color)| (0..at.len().min(row.len()), color));
                vec![format!("{}{mark}", Self::paint_head(&row, head, color))]
            } else {
                Self::paint_rows_in(&shown, wrap_width, query, color, !task.done)
            };

            // A note that does not fit after the text gets a line of its own.
            let last_row = rows.len() - 1;
            let note_fits = Self::display_width(&rows[last_row]) + after_width <= available_width;
            let note_on = |i: usize| -> &str {
                match &after_note {
                    Some(s) if note_fits && i == last_row => s.as_str(),
                    _ => "",
                }
            };

            // Columns are padded by hand: a styled cell carries invisible
            // escape bytes, which `{:>width$}` would count as characters.
            let id = Self::colored_list_id(task);
            let id_lead = " ".repeat(id_width - id.chars().count());
            let date_txt = date_colored.to_string();
            let date_lead = " ".repeat(date_width.saturating_sub(Self::display_width(&date_txt)));

            out.push_str(&format!(
                "  {} {}{}  {}{}  {}{}\n",
                status,
                id_lead,
                id,
                date_lead,
                date_txt,
                rows[0],
                note_on(0)
            ));
            for (i, row) in rows.iter().enumerate().skip(1) {
                out.push_str(&format!("{indent}{row}{}\n", note_on(i)));
            }

            if let Some(note) = &after_note
                && !note_fits
            {
                for line in Self::note_alone(note, available_width, task.done) {
                    out.push_str(&format!("{indent}{line}\n"));
                }
            }
        }

        out.push_str("\n\n");
        out
    }

    /// Colors the keyword `line` starts with (see [`crate::plugins`]) with
    /// the `keyword` theme color.
    #[doc(hidden)]
    pub fn highlight_keywords(line: &str) -> std::borrow::Cow<'_, str> {
        Self::paint_head(line, crate::plugins::head(line), ColorValue::Default)
    }

    /// `line` in `color` (nothing added for the terminal default), but for
    /// the range `head` gives a color of its own.
    fn paint_head(
        line: &str,
        head: Option<(Range<usize>, ColorValue)>,
        color: ColorValue,
    ) -> std::borrow::Cow<'_, str> {
        let Some((head, head_color)) = head else {
            return if color == ColorValue::Default || line.is_empty() {
                std::borrow::Cow::Borrowed(line)
            } else {
                std::borrow::Cow::Owned(color.paint(line).to_string())
            };
        };
        let pieces = [(&line[..head.start], color), (&line[head.clone()], head_color), (&line[head.end..], color)];
        pieces
            .into_iter()
            .filter(|(piece, _)| !piece.is_empty())
            .map(|(piece, color)| color.paint(piece).to_string())
            .collect()
    }
}

/// The words of `line` (runs of non-whitespace) with their byte offsets.
fn words(line: &str) -> impl Iterator<Item = (usize, &str)> {
    line.split(char::is_whitespace)
        .scan(0usize, |offset, word| {
            let start = *offset;
            *offset += word.len();
            // The separator after it: one whitespace char (its length).
            if let Some(sep) = line[*offset..].chars().next() {
                *offset += sep.len_utf8();
            }
            Some((start, word))
        })
        .filter(|(_, word)| !word.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str, width: usize) -> Vec<String> {
        HandlerCLI::wrap_text_by_words(text, width)
    }

    #[test]
    fn words_come_with_their_offsets() {
        let line = " a  bb\tc ";
        let found: Vec<(usize, &str)> = words(line).collect();
        assert_eq!(found, [(1, "a"), (4, "bb"), (7, "c")]);
        for (offset, word) in found {
            assert_eq!(&line[offset..offset + word.len()], word);
        }
        assert_eq!(words("é ü").collect::<Vec<_>>(), [(0, "é"), (3, "ü")]);
        assert_eq!(words("").count(), 0);
    }

    #[test]
    fn rows_are_ranges_of_the_text() {
        let text = "one  two\nthree four five\n\nsix";
        let wrapped = HandlerCLI::wrap_rows(text, 10);
        let shown: Vec<Vec<&str>> = wrapped
            .iter()
            .map(|row| row.iter().map(|r| &text[r.clone()]).collect())
            .collect();
        assert_eq!(
            shown,
            [vec!["one", "two"], vec!["three", "four"], vec!["five"], vec![], vec!["six"]]
        );
        assert_eq!(rows(text, 10), ["one two", "three four", "five", "", "six"]);
    }

    #[test]
    fn a_long_word_is_cut_between_clusters_into_rows_of_its_own() {
        assert_eq!(rows("ab abcdefgh cd", 4), ["ab", "abcd", "efgh", "cd"]);
        let text = format!("x {}", "日本".repeat(3));
        // Two cells a character: three fit in a row of 7.
        assert_eq!(rows(&text, 7), ["x", "日本日", "本日本"]);
        // A zero width cannot loop forever.
        assert_eq!(rows("abc", 0), ["a", "b", "c"]);
    }

    /// REVIEW №124: widths in cells, not in chars.
    #[test]
    fn rows_are_measured_in_cells() {
        for text in ["日本語のテキスト ".repeat(9), "🍎🍎🍎 ".repeat(20), "e\u{301}".repeat(40)] {
            for row in rows(&text, 20) {
                assert!(crate::width::width(&row) <= 20, "{row:?}");
            }
        }
    }

    #[test]
    fn a_match_is_painted_wherever_its_words_land() {
        let _colors = crate::cli::tests::force_colors();
        let text = format!("{} alpha beta gamma", "x".repeat(10));
        let query = Query::new("ALPHA  beta");
        let painted = HandlerCLI::paint_rows(&text, 16, Some(&query));
        let lit = |row: &str| -> String {
            let styled = theme().search_match.paint("\u{1}").bold().to_string();
            let (open, close) = styled.split_once('\u{1}').unwrap();
            row.split(open)
                .skip(1)
                .map(|part| part.split(close).next().unwrap().to_string())
                .collect::<Vec<_>>()
                .join("|")
        };
        // "xxxxxxxxxx alpha" fills the first row; "beta gamma" the second.
        assert_eq!(painted.iter().map(|r| lit(r)).collect::<Vec<_>>(), ["alpha", "beta"]);

        // One space printed for a run: lit as part of the phrase.
        let text = "double  space alpha  beta here";
        let painted = HandlerCLI::paint_rows(text, 80, Some(&Query::new("alpha beta")));
        assert_eq!(lit(&painted[0]), "alpha beta");
        assert_eq!(HandlerCLI::strip_ansi_codes(&painted[0]), "double space alpha beta here");

        // A word cut in two: both pieces carry their part of the match.
        let text = format!("{}needle{}", "a".repeat(8), "b".repeat(4));
        let painted = HandlerCLI::paint_rows(&text, 10, Some(&Query::new("needle")));
        assert_eq!(painted.iter().map(|r| lit(r)).collect::<Vec<_>>(), ["ne", "edle"]);

        // Every match of a row, and nothing painted without one.
        let painted = HandlerCLI::paint_rows("foo bar Foo", 80, Some(&Query::new("foo")));
        assert_eq!(lit(&painted[0]), "foo|Foo");
        assert_eq!(HandlerCLI::paint_rows("foo bar", 80, Some(&Query::new("baz"))), ["foo bar"]);
    }

    /// The task text takes its theme color around what is painted on its
    /// own: a search match and a leading keyword.
    #[test]
    #[cfg(feature = "keywords")]
    fn the_text_color_frames_matches_and_keywords() {
        let _colors = crate::cli::tests::force_colors();
        let color = ColorValue::Rgb(1, 2, 3);
        let plain = |s: &str| color.paint(s).to_string();
        let keyword = |s: &str| theme().keyword.paint(s).to_string();
        let lit = |s: &str| theme().search_match.paint(s).bold().to_string();
        assert_eq!(HandlerCLI::paint_rows_in("foo bar", 80, None, color, true), [plain("foo bar")]);
        let painted = HandlerCLI::paint_rows_in("foo bar baz", 80, Some(&Query::new("bar")), color, true);
        assert_eq!(painted, [format!("{}{}{}", plain("foo "), lit("bar"), plain(" baz"))]);
        // A leading keyword keeps its own color; a match reaching into it wins.
        let painted = HandlerCLI::paint_rows_in("TEMP fix", 80, None, color, true);
        assert_eq!(painted, [format!("{}{}", keyword("TEMP"), plain(" fix"))]);
        let painted = HandlerCLI::paint_rows_in("TEMP fix", 80, Some(&Query::new("TE")), color, true);
        assert_eq!(painted, [format!("{}{}", lit("TE"), plain("MP fix"))]);
        let painted = HandlerCLI::paint_rows_in("TEMP fix", 80, Some(&Query::new("fix")), color, true);
        assert_eq!(painted, [format!("{}{}{}", keyword("TEMP"), plain(" "), lit("fix"))]);
        // The terminal default adds nothing around the text.
        assert_eq!(HandlerCLI::paint_rows("TEMP fix", 80, None), [format!("{} fix", keyword("TEMP"))]);
        assert_eq!(HandlerCLI::paint_rows("TEMP", 80, None), [keyword("TEMP")]);
        // Asked not to, it paints none (the text of a done task).
        let painted = HandlerCLI::paint_rows_in("TEMP fix", 80, None, color, false);
        assert_eq!(painted, [plain("TEMP fix")]);
        // The compact row goes the same way.
        let compact = |line| HandlerCLI::paint_head(line, crate::plugins::head(line), color);
        assert_eq!(compact("TEMP fix"), format!("{}{}", keyword("TEMP"), plain(" fix")));
        assert_eq!(compact("TEMP"), keyword("TEMP"));
        assert_eq!(compact("fix"), plain("fix"));
        assert_eq!(HandlerCLI::highlight_keywords("fix"), "fix");
    }

    /// REVIEW section 4: every piece of a row looked through all the
    /// matches, so a text with many took time quadratic in their number (a
    /// word of 2 000 000 `h`s searched for `hh`: over a minute).
    #[test]
    fn many_matches_are_painted_in_time() {
        let _colors = crate::cli::tests::force_colors();
        let text = "h".repeat(200_000);
        let started = std::time::Instant::now();
        let painted = HandlerCLI::paint_rows(&text, 80, Some(&Query::new("hh")));
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
        assert_eq!(painted.len(), 2_500);
        // The matches tile the word: each row is one painted run.
        let styled = theme().search_match.paint(&"h".repeat(80)).bold().to_string();
        assert!(painted.iter().all(|row| *row == styled));
    }

    /// The text below a report reads as in the list: in the task's color,
    /// never bold, an open task's keyword painted, control characters
    /// escaped.
    #[test]
    fn a_text_block_is_painted_as_the_list_paints_it() {
        let _colors = crate::cli::tests::force_colors();
        let keyword = match cfg!(feature = "keywords") {
            true => theme().keyword.paint("TEMP").to_string(),
            false => "TEMP".to_string(),
        };
        assert_eq!(HandlerCLI::text_block("TEMP a\x1bb", Some(" (2)"), false, 80), format!("    {keyword} a\\x1bb (2)\n"));
        assert_eq!(HandlerCLI::text_block("TEMP a\nb", None, true, 80), "    \x1b[2mTEMP a\x1b[0m\n    \x1b[2mb\x1b[0m\n");
    }

    /// Wrapped to the terminal with the margin on either side, however
    /// narrow it is; a note without room after the text goes below it.
    #[test]
    fn a_text_block_fits_the_terminal() {
        let block = |text: &str, note, width| {
            HandlerCLI::strip_ansi_codes(&HandlerCLI::text_block(text, note, false, width))
        };
        assert_eq!(block("one two three", Some(" (1,2)"), 21), "    one two three\n    (1,2)\n");
        assert_eq!(block("one two three", Some(" (1,2)"), 27), "    one two three (1,2)\n");
        assert_eq!(block("one two", Some(" (11,12,13)"), 14), "    one\n    two\n    (11,\n    12,\n    13)\n");
        // No room at all: a character to a row, and no endless loop.
        assert_eq!(block("ab", None, 5), "    a\n    b\n");
        assert_eq!(block("", None, 80), "    \n");
    }

    /// REVIEW №122: quotes are not sentence punctuation; CJK ends are.
    #[test]
    fn the_compact_line_loses_sentence_ends_only() {
        for (text, shown) in [
            ("Read the book \"Dune\"", "Read the book \"Dune\""),
            ("Read «Le Petit Prince».", "Read «Le Petit Prince»"),
            ("He said 'go'.", "He said 'go'"),
            ("...", "..."),
            ("!? ", "!?"),
            ("Buy milk.", "Buy milk"),
            ("牛乳を買う。", "牛乳を買う"),
            ("本当に？", "本当に"),
            ("注意：", "注意"),
            ("سلام،", "سلام"),
            ("wait — ", "wait"),
        ] {
            assert_eq!(HandlerCLI::trim_first_line_for_compact_list(text), shown, "{text:?}");
        }
    }

    /// REVIEW №169: a compact line that is not the whole task says so.
    #[test]
    fn a_shortened_compact_line_ends_in_an_ellipsis() {
        assert_eq!(HandlerCLI::compact_row("whole.", 20), "whole");
        assert_eq!(HandlerCLI::compact_row("short first\nsecond", 20), "short first…");
        assert_eq!(HandlerCLI::compact_row("Step one:\nstep two", 20), "Step one…");
        // Blank lines after the text are no hidden text.
        assert_eq!(HandlerCLI::compact_row("done\n  \n", 20), "done");
        let long = "one two three four five six";
        let row = HandlerCLI::compact_row(long, 12);
        assert_eq!(row, "one two…");
        assert!(crate::width::width(&row) <= 12);
        // The mark takes a cell of its own even when the row is full.
        assert_eq!(HandlerCLI::compact_row("abcdefgh ij", 8), "abcdefg…");
        assert_eq!(HandlerCLI::compact_row("one, two", 5), "one…");
    }

    /// Review of R19: `FIXME…` is no keyword, so the `…` of a shortened
    /// compact row took the keyword's color away.
    #[test]
    #[cfg(feature = "keywords")]
    fn a_shortened_compact_row_keeps_its_keyword_color() {
        let _colors = crate::cli::tests::force_colors();
        let tasks = [task(1, "FIXME\ncheck the logs")];
        let refs: Vec<&Task> = tasks.iter().collect();
        let listing = HandlerCLI::format_task_list(&refs, true, None, 80);
        let keyword = theme().keyword.paint("FIXME").to_string();
        assert!(listing.contains(&format!("{keyword}…")), "{listing:?}");
    }

    /// The compact view painted the keyword of `WIP.`, the full one did not:
    /// each had a rule of its own for what a keyword is.
    #[test]
    #[cfg(feature = "keywords")]
    fn both_views_paint_the_same_keywords() {
        let _colors = crate::cli::tests::force_colors();
        let keyword = |word: &str| theme().keyword.paint(word).to_string();
        // (the text, its keyword, the width of the terminal)
        let cases = [
            ("WIP.", Some("WIP"), 80),
            ("TODO: buy milk.", Some("TODO"), 80),
            ("PLAN the trip", Some("PLAN"), 80),
            ("TEMPO", None, 80),
            ("buy milk TODO", None, 80),
            // Cut to the width of the column, the word is still no keyword.
            ("TEMPORARY", None, 28),
            ("  INFO indented by hand", Some("INFO"), 80),
        ];
        // No other cell of these rows has the color.
        let yellow = keyword("|").split('|').next().unwrap().to_string();
        for (text, word, width) in cases {
            for compact in [false, true] {
                let mut one = task(1, text);
                let listing = HandlerCLI::format_task_list(&[&one], compact, None, width);
                let painted = listing.matches(&yellow).count();
                assert_eq!(painted, usize::from(word.is_some()), "{text:?}, compact: {compact}\n{listing:?}");
                assert!(word.is_none_or(|word| listing.contains(&keyword(word))), "{text:?}\n{listing:?}");
                one.done = true;
                let listing = HandlerCLI::format_task_list(&[&one], compact, None, width);
                assert!(!listing.contains(&yellow), "done, {text:?}, compact: {compact}\n{listing:?}");
            }
        }
    }

    #[test]
    fn dates_are_printed_the_way_the_list_prints_them() {
        let shown = |y, m, d| HandlerCLI::short_date(chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap());
        assert_eq!(shown(2027, 1, 1), "1-jan-27");
        assert_eq!(shown(2025, 6, 15), "15-jun-25");
        assert_eq!(shown(2024, 12, 31), "31-dec-24");
        // Another century keeps its four digits.
        assert_eq!(shown(1975, 5, 4), "4-may-1975");
        assert_eq!(shown(100, 1, 1), "1-jan-0100");
    }

    /// Review of R25: a date of another century is wider than the date
    /// column, and pushed its text out of line with the others.
    #[test]
    fn a_wide_date_widens_its_column_not_the_row() {
        let mut old = task(1, "old one");
        old.date = chrono::NaiveDate::from_ymd_opt(1975, 12, 24);
        let mut new = task(2, "new one");
        new.date = chrono::NaiveDate::from_ymd_opt(2027, 1, 1);
        let plain = task(3, "no date\nsecond line");
        let refs = [&old, &new, &plain];
        let listing = HandlerCLI::strip_ansi_codes(&HandlerCLI::format_task_list(&refs, false, None, 80));
        let column = |needle: &str| {
            let line = listing.lines().find(|l| l.contains(needle)).unwrap();
            line[..line.find(needle).unwrap()].chars().count()
        };
        let at = column("old one");
        assert_eq!(column("new one"), at, "{listing}");
        assert_eq!(column("no date"), at, "{listing}");
        assert_eq!(column("second line"), at, "{listing}");
        // The header's `task` moves with the text.
        assert_eq!(column("task") - at, 3, "{listing}");
        let usual = [&new, &plain];
        let listing = HandlerCLI::strip_ansi_codes(&HandlerCLI::format_task_list(&usual, false, None, 80));
        let at = |needle: &str| {
            let line = listing.lines().find(|l| l.contains(needle)).unwrap();
            line[..line.find(needle).unwrap()].chars().count()
        };
        assert_eq!(at("task") - at("new one"), 3, "{listing}");
    }

    fn task(id: crate::model::TaskId, text: &str) -> Task {
        Task {
            id,
            text: text.to_string(),
            date: None,
            done: false,
            done_on: None,
            priority: false,
            after: Vec::new(),
        }
    }

    /// REVIEW №124: ids past two digits keep the columns lined up, and the
    /// continuation rows start under the text.
    #[test]
    fn the_list_lines_up_under_its_header() {
        let tasks = [task(7, "short"), task(1234, &"word ".repeat(30))];
        let refs: Vec<&Task> = tasks.iter().collect();
        let listing = HandlerCLI::strip_ansi_codes(&HandlerCLI::format_task_list(&refs, false, None, 60));
        // Header, rule, "short", the first and a further row of the long one.
        let lines: Vec<&str> = listing.lines().filter(|l| !l.trim().is_empty()).collect();
        let text_column = |line: &str| line.chars().position(char::is_alphabetic).unwrap();
        assert_eq!(text_column(lines[2]), text_column(lines[3]), "{listing}");
        assert_eq!(text_column(lines[3]), text_column(lines[4]), "{listing}");
        assert!(lines[2].contains("   7  "), "the id is right-aligned: {listing}");
        for line in &lines {
            assert!(crate::width::width(line) <= 60, "{line:?}");
        }
    }
}
