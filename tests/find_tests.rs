//! Search in the interactive editor (`Ctrl+F`, `F3`), in a pseudo-terminal:
//! what the keys of a terminal do to the text, and what is on the screen.
//! The rules themselves (where a search starts, what the find line shows in
//! how much room, what a click does) are unit-tested in
//! `src/cli/editor/find.rs` and `view.rs`.
#![cfg(all(unix, feature = "interactive"))]

mod common;
use common::{CTRL_S, EDITOR_UP, PtyRun, PtyStep, Sandbox, in_editor, typed};

const CTRL_F: &[u8] = b"\x06";
const CTRL_C: &[u8] = b"\x03";
const ENTER: &[u8] = b"\r";
const ESC: &[u8] = b"\x1b";
const UP: &[u8] = b"\x1b[A";
const F3: &[u8] = b"\x1bOR";

/// For the tests that copy and paste. On macOS there is one clipboard for
/// all of them, and nothing in the environment takes it away.
static CLIPBOARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn text_of(sb: &Sandbox, id: u64) -> String {
    let db: serde_json::Value = serde_json::from_str(&sb.read_db()).expect("the database");
    let task = db.as_array().unwrap().iter().find(|t| t["id"] == id).expect("the task");
    task["text"].as_str().unwrap().to_string()
}

fn with_text(text: &str) -> Sandbox {
    Sandbox::with_db(&serde_json::json!([{ "id": 1, "text": text }]).to_string())
}

/// `keys` as steps of a run that also resizes the window.
fn steps<'a>(keys: &[&'a [u8]]) -> Vec<PtyStep<'a>> {
    typed(keys).into_iter().map(|(pause, key)| PtyStep::Keys(pause, key)).collect()
}

/// One screen: its rows without the blanks at the end, what is painted,
/// where the cursor stands and whether it is shown.
#[derive(Clone, Default)]
struct Frame {
    cells: Vec<Vec<(char, String)>>,
    cursor: (usize, usize),
    cursor_shown: bool,
}

impl Frame {
    fn row(&self, row: usize) -> String {
        let row = self.cells.get(row).map(Vec::as_slice).unwrap_or_default();
        row.iter().map(|(c, _)| *c).collect::<String>().trim_end().to_string()
    }

    fn text(&self) -> String {
        (0..self.cells.len()).map(|row| self.row(row) + "\n").collect()
    }

    /// The stretches of a row painted with exactly `style` (the SGR codes
    /// since the last reset).
    fn painted(&self, row: usize, style: &str) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut inside = false;
        for (c, painted) in &self.cells[row] {
            if painted == style {
                if !inside {
                    found.push(String::new());
                }
                found.last_mut().unwrap().push(*c);
            }
            inside = painted == style;
        }
        found
    }
}

/// The screens the editor drew, one per frame: as much of a terminal as it
/// needs (single-width characters only).
fn frames(run: &PtyRun) -> Vec<Frame> {
    const FRAME: &str = "\x1b[1;1H\x1b[J";
    let screen = String::from_utf8_lossy(&run.screen).into_owned();
    let screen = screen.split("\x1b[?1049l").next().unwrap();
    screen.split(FRAME).skip(1).map(draw).collect()
}

fn draw(output: &str) -> Frame {
    let mut frame = Frame::default();
    let (mut row, mut col) = (0usize, 0usize);
    let mut style = String::new();
    let mut chars = output.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            if frame.cells.len() <= row {
                frame.cells.resize(row + 1, Vec::new());
            }
            let cells = &mut frame.cells[row];
            if cells.len() <= col {
                cells.resize(col + 1, (' ', String::new()));
            }
            cells[col] = (c, style.clone());
            col += 1;
            continue;
        }
        match chars.next() {
            Some('[') => {
                let mut args = String::new();
                let end = loop {
                    match chars.next() {
                        Some(c) if c.is_ascii_alphabetic() => break c,
                        Some(c) => args.push(c),
                        None => return frame,
                    }
                };
                match end {
                    'H' => {
                        let (r, c) = args.split_once(';').unwrap();
                        (row, col) = (r.parse::<usize>().unwrap() - 1, c.parse::<usize>().unwrap() - 1);
                    }
                    'm' if args == "0" || args.is_empty() || args == "27" => style.clear(),
                    'm' => style = [style.as_str(), args.as_str()].join(";").trim_matches(';').to_string(),
                    'h' | 'l' if args == "?25" => frame.cursor_shown = end == 'h',
                    'K' if args == "2" => {
                        if let Some(cells) = frame.cells.get_mut(row) {
                            cells.clear();
                        }
                    }
                    _ => {}
                }
            }
            // OSC (a copy): up to its BEL.
            Some(']') => while chars.next().is_some_and(|c| c != '\x07') {},
            _ => {}
        }
        frame.cursor = (row, col);
    }
    frame.cursor = (row, col);
    frame
}

/// The last frame that shows `text`.
fn last_with<'a>(frames: &'a [Frame], text: &str) -> &'a Frame {
    frames.iter().rfind(|f| f.text().contains(text)).unwrap_or_else(|| {
        panic!("{text:?} was never shown; at last:\n{}", frames.last().map(Frame::text).unwrap_or_default())
    })
}

#[test]
fn a_match_is_replaced_by_what_is_typed_next() {
    let sb = with_text("buy milk\nand oat\nmilk, too");
    // The second match, over a line break.
    let keys: &[&[u8]] = &[CTRL_F, b"oat MILK", ESC, b"tea", CTRL_S];
    let Some(run) = in_editor(&sb, &["edit", "1"], keys, false) else {
        return;
    };
    assert_eq!(run.code, Some(0), "{}", run.after_editor());
    assert_eq!(text_of(&sb, 1), "buy milk\nand tea, too");
}

#[test]
fn a_search_is_no_change_and_leaves_no_question() {
    let sb = with_text("buy milk\nand milk");
    let before = sb.read_db();
    // One Esc for the find line, one for the editor.
    let Some(run) = in_editor(&sb, &["edit", "1"], &[CTRL_F, b"milk", ENTER, ESC, ESC], false) else {
        return;
    };
    assert_eq!(run.code, Some(0));
    assert!(!run.saw(b"Discard"), "it asked about changes");
    // Ctrl+S saves out of the find line.
    let Some(run) = in_editor(&sb, &["edit", "1"], &[CTRL_F, b"milk", CTRL_S], false) else {
        return;
    };
    assert_eq!(run.code, Some(0), "{}", run.after_editor());
    assert_eq!(sb.read_db(), before);
}

#[test]
fn the_find_line_takes_the_place_of_the_footer() {
    let sb = with_text("buy milk\nand oat milk");
    let keys: &[&[u8]] = &[CTRL_F, b"mil", b"k", ENTER, b"x", b"\x15", ESC, ESC];
    let Some(run) = in_editor(&sb, &["edit", "1"], keys, false) else {
        return;
    };
    let frames = frames(&run);
    let hint = "^S save · ^F find · ^G help · Esc cancel";
    let footer = (0..24).find(|&row| frames[0].row(row).contains(hint)).expect("the footer");
    let line = |text: &str| last_with(&frames, text).row(footer);

    // From the left edge of the text (column 4) at any length of the query,
    // the dirty dot in the margin past its right edge (column 76).
    assert_eq!(line("Find:  "), format!("{:77}○", "    Find:    Enter next · Esc close"));
    assert!(line("1/2").starts_with("    Find: milk   1/2   Enter next · Esc close"), "{}", line("1/2"));
    assert!(line("2/2").starts_with("    Find: milk   2/2   Enter next · Esc close"), "{}", line("2/2"));
    assert!(line("no matches").starts_with("    Find: milkx   no matches   Enter next"), "{}", line("no matches"));
    assert_eq!(last_with(&frames, "2/2").cursor, (footer, 4 + "Find: milk".len()));
    // The text does not move, and the footer comes back.
    for frame in &frames {
        assert_eq!((frame.row(5), frame.row(6)), ("    buy milk".to_string(), "    and oat milk".to_string()));
        assert!(!(frame.text().contains("Find:") && frame.text().contains("^S")), "{}", frame.text());
    }
    assert!(frames.last().unwrap().row(footer).contains(hint));
}

#[test]
fn the_matches_are_painted_and_the_current_one_is_the_selection() {
    const REVERSE: &str = "7";
    const FOUND: &str = "1;33"; // bold, the theme's yellow
    let sb = with_text("milk and milk\nmore milk");
    let steps = steps(&[CTRL_F, b"milk", ENTER, ESC, ESC]);
    for (no_color, others) in [("", vec!["milk"]), ("1", vec![])] {
        let env = [("RUSK_NO_COLOR", no_color), ("CLICOLOR_FORCE", "1")];
        let Some(run) = sb.in_pty_steps(&["edit", "1"], &env, EDITOR_UP, &steps, false) else {
            return;
        };
        let frames = frames(&run);
        let second = last_with(&frames, "2/3");
        // Without colors the current match is still to be seen.
        assert_eq!(second.painted(5, REVERSE), ["milk"], "{no_color:?}");
        assert_eq!(second.painted(5, FOUND), others, "{no_color:?}");
        assert_eq!(second.painted(6, FOUND), others, "{no_color:?}");
        // The line closed, only the selection is left.
        let closed = frames.last().unwrap();
        assert_eq!(closed.painted(5, REVERSE), ["milk"]);
        assert_eq!(closed.painted(5, FOUND), Vec::<String>::new());
        assert_eq!(closed.row(5), "    milk and milk");
    }
}

#[test]
fn the_find_line_paints_a_query_to_be_replaced_and_a_miss() {
    const REVERSE: &str = "7";
    const WARNING: &str = "33"; // the theme's yellow
    let sb = with_text("milk and milk");
    // Opened again the line offers the last query, which the `x` replaces.
    let steps = steps(&[CTRL_F, b"milk", ESC, CTRL_F, b"x", ESC, ESC]);
    let env = [("RUSK_NO_COLOR", ""), ("CLICOLOR_FORCE", "1")];
    let Some(run) = sb.in_pty_steps(&["edit", "1"], &env, EDITOR_UP, &steps, false) else {
        return;
    };
    let frames = frames(&run);
    let painted = |frame: &Frame, style| {
        let row = (0..frame.cells.len()).find(|&row| frame.row(row).contains("Find:")).unwrap();
        frame.painted(row, style)
    };
    let searched: Vec<&Frame> = frames.iter().filter(|f| f.text().contains("Find: milk   1/2")).collect();
    assert_eq!(painted(searched[0], REVERSE), Vec::<String>::new(), "a typed query");
    assert_eq!(painted(searched[searched.len() - 1], REVERSE), ["milk"], "an offered one");
    assert_eq!(painted(searched[0], WARNING), Vec::<String>::new());
    let missed = last_with(&frames, "Find: x   no matches");
    assert_eq!(painted(missed, REVERSE), Vec::<String>::new());
    assert_eq!(painted(missed, WARNING), ["no matches"]);
}

/// The wheel takes the text's cursor out of the window, and it is hidden.
#[test]
fn the_find_line_shows_the_cursor_the_wheel_had_hidden() {
    let sb = with_text(&["filler"; 60].join("\n"));
    const CTRL_HOME: &[u8] = b"\x1b[1;5H";
    const WHEEL_DOWN: &[u8] = b"\x1b[<65;10;10M";
    let Some(run) = in_editor(&sb, &["edit", "1"], &[CTRL_HOME, WHEEL_DOWN, CTRL_F, ESC, ESC], false) else {
        return;
    };
    let frames = frames(&run);
    let opened = frames.iter().position(|f| f.text().contains("Find:")).expect("the find line");
    assert!(!frames[opened - 1].cursor_shown, "the wheel left the cursor in view");
    assert!(frames[opened].cursor_shown);
}

#[test]
fn a_window_of_one_row_shows_the_find_line_alone() {
    let sb = with_text("buy milk\nand oat milk");
    let mut steps = steps(&[b"", CTRL_F, b"oat", ESC, b"rice", CTRL_S]);
    steps[0] = PtyStep::Resize(150, 1, 60);
    let Some(run) = sb.in_pty_steps(&["edit", "1"], &[], EDITOR_UP, &steps, false) else {
        return;
    };
    assert_eq!(run.code, Some(0), "{}", run.after_editor());
    let frames = frames(&run);
    let found = last_with(&frames, "1/1");
    assert_eq!(found.text(), format!("{:57}○\n", "    Find: oat   1/1   Enter next · Esc close"));
    assert_eq!(found.cursor, (0, 13));
    assert_eq!(frames.last().unwrap().text(), "    and rice milk\n");
    assert_eq!(text_of(&sb, 1), "buy milk\nand rice milk");
}

/// The cursor is at the end of a match: on the row after it when it ends on a
/// soft wrap, on its last row when it goes over a line break. In a window
/// with one row of text that row is not the one to show.
#[test]
fn the_view_shows_where_a_match_starts() {
    let mut lines = vec!["filler"; 30];
    lines[8] = "buy";
    lines[9] = "milk";
    // 20 columns leave 12 for the text: "aaaa bbbbbbb" / " cc".
    lines[20] = "aaaa bbbbbbb cc";
    let sb = with_text(&lines.join("\n"));
    let mut steps = steps(&[b"", CTRL_F, b"bbbbbbb", b"\x15", b"buy milk", UP, ESC, ESC]);
    steps[0] = PtyStep::Resize(150, 5, 20);
    let Some(run) = sb.in_pty_steps(&["edit", "1"], &[], EDITOR_UP, &steps, false) else {
        return;
    };
    let frames = frames(&run);
    // No room for the label beside either query.
    for (query, first_row) in [("    bbbbbbb ", "aaaa bbbbbbb"), ("    buy milk ", "buy")] {
        let shown = last_with(&frames, query);
        assert_eq!((shown.row(1).trim_start(), shown.row(4)), (first_row, format!("{query:17}○")));
    }
}

#[test]
fn a_paste_and_a_click_reach_the_find_line_first() {
    let sb = with_text("buy milk\nand oat milk");
    let keys: &[&[u8]] = &[
        CTRL_F,
        b"\x1b[200~oat\nmilk\x1b[201~",
        // A click on the find line (row 20), then one on the `m` of `buy milk`.
        b"\x1b[<0;12;21M\x1b[<0;12;21m",
        b"\x7f",
        b"\x1b[<0;9;6M\x1b[<0;9;6m",
        b"no ",
        CTRL_S,
    ];
    let Some(run) = in_editor(&sb, &["edit", "1"], keys, false) else {
        return;
    };
    let frames = frames(&run);
    last_with(&frames, "Find: oat milk   1/1");
    last_with(&frames, "Find: oat mil   1/1");
    assert_eq!(text_of(&sb, 1), "buy no milk\nand oat milk");
}

/// Here and not in a unit test, which would paste the developer's clipboard.
#[test]
fn ctrl_v_and_the_middle_button_paste_into_the_query() {
    let _alone = CLIPBOARD.lock();
    let sb = with_text("buy oat milk");
    let before = sb.read_db();
    // Copied in the text; the `x` replaces the query that is offered.
    let keys: &[&[u8]] = &[
        CTRL_F, b"oat", CTRL_C, CTRL_C, CTRL_F, b"x", b"\x16", b"y",
        b"\x1b[<1;12;6M\x1b[<1;12;6m", CTRL_S,
    ];
    let Some(run) = in_editor(&sb, &["edit", "1"], keys, false) else {
        return;
    };
    let frames = frames(&run);
    last_with(&frames, "Find: xoat   no matches");
    last_with(&frames, "Find: xoatyoat   no matches");
    assert_eq!(sb.read_db(), before, "a paste went into the text");
}

#[test]
fn f3_opens_the_line_and_then_goes_on_without_it() {
    let sb = with_text("milk, milk, milk");
    // F3 asks for a query the first time, then it goes to the next match.
    let keys: &[&[u8]] = &[F3, b"milk", CTRL_C, F3, b"tea", CTRL_S];
    let Some(run) = in_editor(&sb, &["edit", "1"], keys, false) else {
        return;
    };
    last_with(&frames(&run), "Find: milk   1/3");
    assert_eq!(text_of(&sb, 1), "milk, tea, milk");
}

/// kitty reports the Shift of Enter and F3; the editor asks no terminal for
/// it. xterm's own Shift+F3 reads as a cursor report and never arrives.
#[test]
fn shift_goes_back_where_the_terminal_reports_it() {
    let sb = with_text("one x, two x, three x");
    let keys: &[&[u8]] = &[CTRL_F, b"x", b"\x1b[13;2u", CTRL_C, b"\x1b[13;2~", b"Y", CTRL_S];
    let Some(run) = in_editor(&sb, &["edit", "1"], keys, true) else {
        return;
    };
    last_with(&frames(&run), "3/3");
    assert_eq!(text_of(&sb, 1), "one x, two Y, three x");
    assert!(!run.saw(b"\x1b[?u") && !run.saw(b"\x1b[>"), "the keyboard protocol was touched");
}

#[test]
fn ctrl_c_closes_the_line_and_then_copies_the_match() {
    let _alone = CLIPBOARD.lock();
    let sb = with_text("buy milk");
    let keys: &[&[u8]] = &[CTRL_F, b"milk", CTRL_C, CTRL_C, b"\x1b[H", b"\x16", CTRL_S];
    let Some(run) = in_editor(&sb, &["edit", "1"], keys, false) else {
        return;
    };
    assert_eq!(run.code, Some(0), "{}", run.after_editor());
    assert!(run.saw(b"\x1b]52;c;bWlsaw=="), "nothing was copied");
    assert_eq!(text_of(&sb, 1), "milkbuy milk");
}

/// The line is part of the editor's own loop: a resize draws it anew.
#[test]
fn a_resize_keeps_the_find_line_open() {
    let sb = with_text("buy milk\nand oat milk");
    let mut steps = steps(&[CTRL_F, b"oat milk", b"", b"", CTRL_C, b"tea", CTRL_S]);
    steps[2] = PtyStep::Resize(150, 10, 30);
    steps[3] = PtyStep::Resize(1000, 10, 9);
    let Some(run) = sb.in_pty_steps(&["edit", "1"], &[], EDITOR_UP, &steps, false) else {
        return;
    };
    let frames = frames(&run);
    let narrow = last_with(&frames, "    Find: oat milk   1/1");
    assert_eq!(narrow.cursor.1, 18, "{}", narrow.text());
    // Nine columns leave one for the text: the cursor has it.
    let narrowest = frames.iter().rfind(|f| f.row(f.cursor.0) == "      ○").expect("the narrowest find line");
    assert_eq!(narrowest.cursor.1, 4);
    assert_eq!(text_of(&sb, 1), "buy milk\nand tea");
}
