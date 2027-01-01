//! What the commands print, and in which colors: the rows of the list and
//! the reports of `add`, `edit`, `rm` and `mark`.

mod common;
use common::Sandbox;
#[cfg(all(unix, feature = "interactive"))]
use common::PtyStep;

fn stdout_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// `rusk <args>` with colors, though its output is a pipe.
fn colored(sb: &Sandbox, args: &[&str]) -> std::process::Command {
    let mut cmd = sb.cmd();
    cmd.env_remove("RUSK_NO_COLOR").env("CLICOLOR_FORCE", "1").args(args);
    cmd
}

/// What `rusk <args>` prints with colors on.
fn colored_out(sb: &Sandbox, args: &[&str]) -> String {
    let out = colored(sb, args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", stderr_of(&out));
    stdout_of(&out)
}

/// `text` in an escape sequence with these codes, as `colored` writes one.
fn sgr(codes: &str, text: &str) -> String {
    format!("\x1b[{codes}m{text}\x1b[0m")
}

fn dim(text: &str) -> String {
    sgr("2", text)
}

const RED: &str = "31";
const CYAN: &str = "36";
const ORANGE: &str = "38;2;255;165;0";

/// The row of the list that shows task `id`, colors and all.
fn row_of(listing: &str, id: &str) -> String {
    let shows = |line: &&str| {
        let plain = rusk::cli::HandlerCLI::strip_ansi_codes(line);
        plain.split_whitespace().nth(1) == Some(id)
    };
    listing.lines().find(shows).unwrap_or_else(|| panic!("no task {id}: {listing}")).to_string()
}

/// 1 is overdue, 2 a priority, 3 both, 4 neither, 5 a priority due far away;
/// 6 to 8 are done: overdue and with a keyword, a priority, with a date to
/// come.
const COLORS_DB: &str = r#"[
    {"id":1,"text":"late","date":"2020-01-01"},
    {"id":2,"text":"urgent","priority":true},
    {"id":3,"text":"late and urgent","date":"2020-01-01","priority":true},
    {"id":4,"text":"plain","after":[1,2]},
    {"id":5,"text":"urgent some day","date":"2099-01-01","priority":true},
    {"id":6,"text":"TEMP call mom","date":"2020-01-01","done":true,"after":[4,5]},
    {"id":7,"text":"was urgent","done":true,"priority":true},
    {"id":8,"text":"early","date":"2099-01-01","done":true}
]"#;

#[test]
fn the_id_of_an_open_task_tells_overdue_and_priority() {
    let sb = Sandbox::with_db(COLORS_DB);
    for args in [&["list"][..], &["list", "-c"], &["search", "l"], &["1,2,3,4,5"]] {
        let out = colored_out(&sb, args);
        let row = |id: &str| row_of(&out, id);
        let p = sgr(&format!("1;{ORANGE}"), "p");
        assert!(row("1").starts_with(&format!("  •  {}   {}  ", sgr("1;31", "1"), sgr(RED, "1-jan-20"))), "{out:?}");
        // Overdue wins; the `p` still tells the priority.
        assert!(row("3").starts_with(&format!("  {p}  {}   {}", sgr("1;31", "3"), sgr(RED, "1-jan-20"))), "{out:?}");
        assert!(row("4").starts_with(&format!("  •  {}  ", sgr("1", "4"))), "{out:?}");
        if args != ["search", "l"] {
            assert!(row("2").starts_with(&format!("  {p}  {}  ", sgr(&format!("1;{ORANGE}"), "2"))), "{out:?}");
            let far = format!("  {p}  {}   {}  ", sgr(&format!("1;{ORANGE}"), "5"), sgr(CYAN, "1-jan-99"));
            assert!(row("5").starts_with(&far), "{out:?}");
        }
    }
}

/// A task due today is not overdue yet.
#[test]
fn a_task_due_today_has_no_red_id() {
    let today = chrono::Local::now().date_naive().format("%Y-%m-%d");
    let sb = Sandbox::with_db(&format!(r#"[{{"id":1,"text":"now","date":"{today}"}}]"#));
    let row = row_of(&colored_out(&sb, &["list"]), "1");
    assert!(row.contains(&sgr("1", "1")) && !row.contains("31m"), "{row:?}");
}

#[test]
fn a_done_task_is_gray_throughout() {
    let sb = Sandbox::with_db(COLORS_DB);
    let long = format!("  {}  {}   {}  {} {}", dim("✔"), dim("6"), dim("1-jan-20"), dim("TEMP call mom"), dim("(4,5)"));
    for args in [&["list"][..], &["list", "-c"], &["6"]] {
        assert_eq!(row_of(&colored_out(&sb, args), "6"), long, "{args:?}");
    }
    let out = colored_out(&sb, &["list"]);
    assert_eq!(row_of(&out, "7"), format!("  {}  {}             {}", dim("✔"), dim("7"), dim("was urgent")));
    assert_eq!(row_of(&out, "8"), format!("  {}  {}   {}  {}", dim("✔"), dim("8"), dim("1-jan-99"), dim("early")));

    // What the search found is what it is there to show.
    let found = row_of(&colored_out(&sb, &["search", "call"]), "6");
    let text = format!("{}{}{}", dim("TEMP "), sgr("1;33", "call"), dim(" mom"));
    assert_eq!(found, long.replace(&dim("TEMP call mom"), &text));
}

/// `word`, a keyword at the start of an open task's text, in a build that
/// has them.
fn keyword(word: &str) -> String {
    if cfg!(feature = "keywords") { sgr("33", word) } else { word.to_string() }
}

/// An open task's keyword and dependencies look as they did.
#[test]
fn an_open_task_keeps_its_keyword_and_its_bold_dependencies() {
    let sb = Sandbox::with_db(r#"[{"id":1,"text":"TEMP flag","after":[2,3]},{"id":2,"text":"a"},{"id":3,"text":"b"}]"#);
    for args in [&["list"][..], &["list", "-c"], &["1"]] {
        let row = row_of(&colored_out(&sb, args), "1");
        assert!(row.ends_with(&format!("{} flag ({})", keyword("TEMP"), sgr("1", "2,3"))), "{args:?}: {row:?}");
    }
}

/// The note of a done task that has no room after the text keeps its gray
/// on the lines of its own.
#[test]
fn a_done_task_with_many_dependencies_is_gray_to_the_last_line() {
    let ids: Vec<String> = (2..60).map(|id| id.to_string()).collect();
    let others: String = ids.iter().map(|id| format!(r#",{{"id":{id},"text":"t"}}"#)).collect();
    let db = format!(r#"[{{"id":1,"text":"last","done":true,"after":[{}]}}{others}]"#, ids.join(","));
    let sb = Sandbox::with_db(&db);
    let out = colored_out(&sb, &["1"]);
    let note: Vec<&str> = out.lines().skip_while(|l| !l.contains("last")).skip(1).filter(|l| !l.is_empty()).collect();
    assert!(note.len() > 1, "{out:?}");
    for line in note {
        let line = line.trim_start();
        assert!(line.starts_with("\x1b[2m") && line.ends_with("\x1b[0m"), "{line:?}");
    }
}

/// `done_marker` colors all of the row but the text, which has a key of its
/// own; `date_overdue` and `priority_marker` color the ids too.
#[test]
fn the_theme_keys_reach_the_row() {
    let sb = Sandbox::with_db(COLORS_DB);
    let config = sb.path().join("cfg");
    std::fs::write(
        &config,
        "done_marker = green\ntask_done_text = blue\ndate_overdue = magenta\npriority_marker = cyan\n",
    )
    .unwrap();
    let out = colored(&sb, &["list"]).env("RUSK_CONFIG", &config).output().unwrap();
    let out = stdout_of(&out);
    let green = |s: &str| sgr("32", s);
    let done = format!(
        "  {}  {}   {}  {} {}",
        green("✔"),
        green("6"),
        green("1-jan-20"),
        sgr("34", "TEMP call mom"),
        green("(4,5)")
    );
    assert_eq!(row_of(&out, "6"), done);
    assert!(row_of(&out, "1").contains(&sgr("1;35", "1")), "{out:?}");
    assert!(row_of(&out, "2").contains(&sgr("1;36", "2")), "{out:?}");
}

// ---------------------------------------------------------------------------
// The reports
// ---------------------------------------------------------------------------

const GREEN: &str = "32";
const YELLOW: &str = "33";

fn bold(text: &str) -> String {
    sgr("1", text)
}

/// The id is the one thing in bold; the text below is painted as in the
/// list, a done task's as a done one.
#[test]
fn add_reports_the_id_the_date_and_the_text() {
    let sb = Sandbox::new();
    let added = |id: &str| format!("{} {}", sgr(GREEN, "Added:"), bold(id));
    assert_eq!(colored_out(&sb, &["add", "buy milk"]), format!("{}\n    buy milk\n", added("1")));
    assert_eq!(
        colored_out(&sb, &["add", "TEMP call", "-d", "1-1-2099", "-a", "1"]),
        format!("{} ({})\n    {} call ({})\n", added("2"), sgr(CYAN, "1-jan-99"), keyword("TEMP"), bold("1"))
    );
    assert_eq!(
        colored_out(&sb, &["add", "late", "-d", "1-1-2020"]),
        format!("{} ({})\n    late\n", added("3"), sgr(RED, "1-jan-20"))
    );
    // Without colors, the same words.
    let out = sb.cmd().args(["add", "x", "-d", "1-1-2099", "-a", "2,1"]).output().unwrap();
    assert_eq!(stdout_of(&out), "Added: 4 (1-jan-99)\n    x (2,1)\n");
}

/// Turned off either way, neither the line nor the text below it is painted.
#[test]
fn without_colors_a_report_has_no_escape_codes() {
    for (name, value) in [("NO_COLOR", "1"), ("CLICOLOR_FORCE", "0")] {
        let sb = Sandbox::with_db(COLORS_DB);
        let mark = sb.cmd().env_remove("RUSK_NO_COLOR").env(name, value).args(["mark", "6,1,9"]).output().unwrap();
        assert_eq!(
            stdout_of(&mark),
            "Marked undone: 6\n    TEMP call mom (4,5)\nMarked done: 1\n    late\nNot found: 9\n",
            "{name}"
        );
    }
}

/// Copies are reported one by one like `rusk add`'s; one that is done is
/// gray below its line, and a dependency that stayed behind is named.
#[test]
fn a_done_copy_is_reported_in_gray() {
    use std::io::Write;
    let sb = Sandbox::new();
    let mut child = colored(&sb, &["add", "--json"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let copies = r#"{"id":7,"text":"open"}
{"id":8,"text":"TEMP over","date":"2020-01-01","done":true,"after":[7,9,10]}
"#;
    child.stdin.take().unwrap().write_all(copies.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", stderr_of(&out));
    let added = |id: &str| format!("{} {}", sgr(GREEN, "Added:"), bold(id));
    let lost = format!(
        "{}{}{}{}, {}{}",
        dim("Task "),
        bold("2"),
        dim(" no longer depends on "),
        bold("9"),
        bold("10"),
        dim(": not among the copied tasks")
    );
    assert_eq!(
        stdout_of(&out),
        format!("{}\n    open\n{} ({})\n    {} {}\n{lost}\n", added("1"), added("2"), dim("1-jan-20"), dim("TEMP over"), dim("(1)"))
    );
}

#[test]
fn mark_reports_a_line_and_the_text_for_every_task() {
    let sb = Sandbox::with_db(r#"[{"id":1,"text":"one"},{"id":2,"text":"two","done":true}]"#);
    assert_eq!(
        colored_out(&sb, &["mark", "2,9,1,10"]),
        format!(
            "{} {}\n    two\n{} {}\n    {}\n{} {}, {}\n",
            sgr(GREEN, "Marked undone:"),
            bold("2"),
            sgr(GREEN, "Marked done:"),
            bold("1"),
            dim("one"),
            sgr(YELLOW, "Not found:"),
            bold("9"),
            bold("10")
        )
    );
    let out = sb.cmd().args(["mark", "-p", "1,2"]).output().unwrap();
    assert_eq!(stdout_of(&out), "Priority set: 1\n    one\nPriority set: 2\n    two\n");
    let out = sb.cmd().args(["mark", "-p", "2"]).output().unwrap();
    assert_eq!(stdout_of(&out), "Priority removed: 2\n    two\n");
}

#[test]
fn rm_reports_how_many_then_who_lost_a_dependency_then_what_was_not_there() {
    let sb = Sandbox::with_db(
        r#"[{"id":1,"text":"a"},{"id":2,"text":"b"},{"id":3,"text":"c","after":[1,2]},{"id":4,"text":"d","done":true}]"#,
    );
    assert_eq!(
        colored_out(&sb, &["rm", "9,1,2,10", "-y"]),
        format!(
            "{}{}{}\n{}{}{}{}, {}\n{} {}, {}\n",
            sgr(ORANGE, "Removed "),
            bold("2"),
            sgr(ORANGE, " task(s)"),
            dim("Task "),
            bold("3"),
            dim(" no longer depends on "),
            bold("1"),
            bold("2"),
            sgr(YELLOW, "Not found:"),
            bold("9"),
            bold("10")
        )
    );
    let out = sb.cmd().args(["rm", "done", "--older", "7d", "-y"]).output().unwrap();
    let kept = "Kept 1 done task(s) with no day on record (done before rusk recorded it, or ticked off in a file by \
                hand); `rusk rm done` without --older/--newer removes them too\n";
    assert_eq!(stdout_of(&out), format!("No done tasks older than 7d to remove\n{kept}"));
    let out = sb.cmd().args(["rm", "done", "-y"]).output().unwrap();
    assert_eq!(stdout_of(&out), "Removed 1 done task(s)\n");
}

/// The ids no task has are the same line everywhere, on standard error when
/// standard output is the data.
#[test]
fn the_ids_no_task_has_are_named_one_way() {
    let sb = Sandbox::with_db(r#"[{"id":1,"text":"a"}]"#);
    let said = format!("{} {}, {}\n", sgr(YELLOW, "Not found:"), bold("9"), bold("10"));
    for args in [&["9,10"][..], &["mark", "9,10"], &["rm", "9,10"], &["edit", "9,10", "x"]] {
        assert_eq!(colored_out(&sb, args), said, "{args:?}");
    }
    let out = colored(&sb, &["9,1,10", "--json"]).output().unwrap();
    assert_eq!(stderr_of(&out), said);
    assert!(stdout_of(&out).starts_with(r#"{"id":1,"#), "{}", stdout_of(&out));
}

/// A line for every kind of change, with the tasks it holds for; the new
/// text once, and no list after it.
#[test]
fn edit_reports_each_kind_of_change_with_its_tasks() {
    let sb = Sandbox::with_db(
        r#"[{"id":1,"text":"one"},{"id":2,"text":"same","date":"2099-01-01"},
            {"id":3,"text":"three","date":"2099-01-01","after":[5]},{"id":4,"text":"same","date":"2099-01-01","after":[5]},
            {"id":5,"text":"five"}]"#,
    );
    assert_eq!(
        colored_out(&sb, &["edit", "4,9,3,1,2", "same", "-d", "1-1-2099", "-a", "5"]),
        format!(
            "{edited} {}, {}\n    same\n{date} {}\n{deps} {}, {}\n{unchanged} {}\n{missing} {}\n",
            bold("3"),
            bold("1"),
            bold("1"),
            bold("1"),
            bold("2"),
            bold("4"),
            bold("9"),
            edited = sgr(GREEN, "Edited:"),
            date = sgr(GREEN, "Edited date:"),
            deps = sgr(GREEN, "Edited dependencies:"),
            unchanged = dim("Unchanged:"),
            missing = sgr(YELLOW, "Not found:"),
        )
    );
}

/// Set, moved by an offset of each task's own, cleared: the ids and nothing
/// more.
#[test]
fn a_date_is_edited_quietly() {
    let sb = Sandbox::with_db(r#"[{"id":1,"text":"one"},{"id":2,"text":"two","date":"2099-01-01"}]"#);
    let edit = |args: &[&str]| {
        let out = sb.cmd().arg("edit").args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", stderr_of(&out));
        stdout_of(&out)
    };
    assert_eq!(edit(&["1,2", "-d", "+2w"]), "Edited date: 1, 2\n");
    assert_eq!(edit(&["2,1", "-d", "1-1-2098"]), "Edited date: 2, 1\n");
    assert_eq!(edit(&["1", "-d", "_"]), "Edited date: 1\n");
    assert_eq!(edit(&["1,2", "-d", "_"]), "Edited date: 2\nUnchanged: 1\n");
    assert_eq!(edit(&["1", "uno", "-d", "1-1-2098"]), "Edited: 1\n    uno\nEdited date: 1\n");
    assert_eq!(edit(&["1", "-a", "2"]), "Edited dependencies: 1\n");
    assert_eq!(edit(&["1", "-a", "_"]), "Edited dependencies: 1\n");
}

/// One text for several tasks is a done one's only when all of them are
/// done.
#[test]
fn the_new_text_is_gray_when_every_task_of_the_line_is_done() {
    let sb = Sandbox::with_db(r#"[{"id":1,"text":"a","done":true},{"id":2,"text":"b","done":true},{"id":3,"text":"c"}]"#);
    let edited = sgr(GREEN, "Edited:");
    assert_eq!(
        colored_out(&sb, &["edit", "1,2", "TEMP x"]),
        format!("{edited} {}, {}\n    {}\n", bold("1"), bold("2"), dim("TEMP x"))
    );
    assert_eq!(
        colored_out(&sb, &["edit", "1,3", "TEMP y"]),
        format!("{edited} {}, {}\n    {} y\n", bold("1"), bold("3"), keyword("TEMP"))
    );
}

// ---------------------------------------------------------------------------
// The questions, in a pseudo-terminal
// ---------------------------------------------------------------------------

#[cfg(all(unix, feature = "interactive"))]
const THREE_DB: &str = r#"[{"id":1,"text":"alpha"},{"id":2,"text":"beta"},{"id":3,"text":"gamma","after":[2]}]"#;

/// The screen of `rusk <args>` in a pty, the keys typed one per question,
/// with the exit code; `None` without a pty.
#[cfg(all(unix, feature = "interactive"))]
fn answered(sb: &Sandbox, args: &[&str], keys: &[&[u8]]) -> Option<(String, i32)> {
    let steps: Vec<(u64, &[u8])> = keys.iter().map(|key| (400, *key)).collect();
    let run = sb.in_pty(args, b"y/N", &steps, false)?;
    let screen = String::from_utf8_lossy(&run.screen).replace("\r\n", "\n");
    let code = run.code.unwrap_or_else(|| panic!("{args:?} did not exit: {screen}"));
    Some((screen, code))
}

/// Every question first, then one line for the tasks that stay, then what
/// was removed. A no is echoed as a yes is.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn rm_says_after_the_last_question_what_was_not_deleted() {
    let sb = Sandbox::with_db(THREE_DB);
    let Some((screen, code)) = answered(&sb, &["rm", "1,9,2,3"], &[b"n", b"y", b"\r"]) else {
        return;
    };
    assert_eq!(code, 0);
    assert_eq!(
        screen,
        "Delete: 1\n    alpha [y/N]: n\n\
         Delete: 2 (task 3 depends on it)\n    beta [y/N]: y\n\
         Delete: 3\n    gamma [y/N]: n\n\
         Canceled deletion: 1, 3\n\
         Removed 1 task(s)\n\
         Task 3 no longer depends on 2\n\
         Not found: 9\n"
    );
}

/// Where the answer has no room after the text, it is read at the right edge
/// of a line of its own.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn the_answer_to_a_long_question_has_a_line_of_its_own() {
    // The text has 72 of the 80 columns, the answer needs 8 of them.
    for (len, tail) in [(64, " [y/N]: n".to_string()), (65, format!("\n{} [y/N]: n", " ".repeat(68)))] {
        let text = "x".repeat(len);
        let db = format!(r#"[{{"id":1,"text":"{text}"}}]"#);
        let sb = Sandbox::with_db(&db);
        let Some((screen, code)) = answered(&sb, &["rm", "1"], &[b"n"]) else {
            return;
        };
        assert_eq!(screen, format!("Delete: 1\n    {text}{tail}\nCanceled deletion: 1\n"));
        assert_eq!((code, sb.read_db()), (0, db));
    }
}

/// Another process was faster with one of the tasks: this command removed
/// the other one only, and says so.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn a_task_deleted_behind_the_question_is_not_counted() {
    let sb = Sandbox::with_db(THREE_DB);
    let steps = [
        PtyStep::Run(100, &["rm", "1", "-y"]),
        PtyStep::Keys(400, b"y"),
        PtyStep::Keys(400, b"y"),
    ];
    let Some(run) = sb.in_pty_steps(&["rm", "1,3"], &[], b"y/N", &steps, false) else {
        return;
    };
    assert_eq!(
        String::from_utf8_lossy(&run.screen).replace("\r\n", "\n"),
        "Delete: 1\n    alpha [y/N]: y\n\
         Delete: 3\n    gamma [y/N]: y\n\
         Removed 1 task(s)\n\
         Already removed by another process: 1\n"
    );
    assert_eq!(run.code, Some(0));
}

/// Left at the second question, the first one's yes is not carried out
/// either: the line names every task that was to be deleted.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn leaving_a_delete_question_deletes_nothing_and_says_so() {
    for (key, exit) in [(b"\x04", 0), (b"\x03", 130)] {
        let sb = Sandbox::with_db(THREE_DB);
        let Some((screen, code)) = answered(&sb, &["rm", "1,9,2,3"], &[b"y", key]) else {
            return;
        };
        assert_eq!(code, exit, "{screen}");
        assert!(
            screen.ends_with("    beta [y/N]: \nCanceled deletion: 1, 2, 3\nNot found: 9\n"),
            "{screen:?}"
        );
        assert_eq!(sb.read_db(), THREE_DB);
    }
}

#[test]
#[cfg(all(unix, feature = "interactive"))]
fn the_question_of_rm_all_is_canceled_without_ids() {
    let sb = Sandbox::with_db(THREE_DB);
    for (key, echo, exit) in [(b"n", "n", 0), (b"\x04", "", 0), (b"\x03", "", 130)] {
        let Some((screen, code)) = answered(&sb, &["rm", "all"], &[key]) else {
            return;
        };
        assert_eq!(code, exit, "{screen}");
        assert_eq!(screen, format!("Delete all tasks (3)? [y/N]: {echo}\nCanceled deletion\n"));
    }
    assert_eq!(sb.read_db(), THREE_DB);
}

/// The question is asked in the theme's colors, the id and the ids of the
/// tasks that depend on it bold, the text painted as in the list.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn the_delete_question_is_painted_like_a_report() {
    let sb = Sandbox::with_db(
        r#"[{"id":1,"text":"over","done":true},{"id":2,"text":"b","after":[1]},{"id":3,"text":"c","after":[1]}]"#,
    );
    let steps = [PtyStep::Keys(400, b"n")];
    let Some(run) = sb.in_pty_steps(&["rm", "1"], &[("RUSK_NO_COLOR", "")], b"y/N", &steps, false) else {
        return;
    };
    let note = format!("({}{}, {}{})", sgr(YELLOW, "tasks "), bold("2"), bold("3"), sgr(YELLOW, " depend on it"));
    assert_eq!(
        String::from_utf8_lossy(&run.screen).replace("\r\n", "\n"),
        format!(
            "{} {} {note}\n    {} {} n\n{} {}\n",
            sgr(ORANGE, "Delete:"),
            bold("1"),
            dim("over"),
            dim("[y/N]:"),
            dim("Canceled deletion:"),
            bold("1")
        )
    );
}

// ---------------------------------------------------------------------------
// The editor's reports, in a pseudo-terminal
// ---------------------------------------------------------------------------

/// The screen of `rusk edit <ids>` without what the editors painted on
/// their own: what the user sees in the shell. The keys are typed 400 ms
/// apart. With the exit code; `None` without a pty.
#[cfg(all(unix, feature = "interactive"))]
fn edited(sb: &Sandbox, ids: &str, keys: &[&[u8]]) -> Option<(String, i32)> {
    let steps: Vec<PtyStep> = keys.iter().map(|key| PtyStep::Keys(400, key)).collect();
    edited_in_steps(sb, ids, &steps)
}

#[cfg(all(unix, feature = "interactive"))]
fn edited_in_steps(sb: &Sandbox, ids: &str, steps: &[PtyStep]) -> Option<(String, i32)> {
    let run = sb.in_pty_steps(&["edit", ids], &[], b"\x1b[?1049h", steps, false)?;
    let screen = String::from_utf8_lossy(&run.screen).replace("\r\n", "\n");
    let code = run.code.unwrap_or_else(|| panic!("rusk edit {ids} did not exit: {screen}"));
    let mut shell = String::new();
    for (n, part) in screen.split("\x1b[?1049h").enumerate() {
        let after = if n == 0 { part } else { part.split_once("\x1b[?1049l").map_or("", |(_, after)| after) };
        shell.push_str(after);
    }
    Some((rusk::cli::HandlerCLI::strip_ansi_codes(&shell), code))
}

#[cfg(all(unix, feature = "interactive"))]
const CTRL_S: &[u8] = b"\x13";
#[cfg(all(unix, feature = "interactive"))]
const ESC: &[u8] = b"\x1b";
#[cfg(all(unix, feature = "interactive"))]
const CTRL_C: &[u8] = b"\x03";

#[cfg(all(unix, feature = "interactive"))]
const DATED_DB: &str = r#"[{"id":1,"text":"alpha"},{"id":2,"text":"beta","date":"2099-01-01"},{"id":3,"text":"gamma"}]"#;

/// `rusk edit 1` ends as `rusk add` does, with the text, not with the list.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn the_editor_reports_what_it_changed_and_no_list() {
    let sb = Sandbox::with_db(DATED_DB);
    for (ids, keys, said) in [
        ("1", &[&b"X"[..], CTRL_S][..], "Edited: 1\n    Xalpha\n"),
        ("1", &[CTRL_S], "Unchanged: 1\n"),
        ("1", &[b"1-1-2099 ", CTRL_S], "Edited date: 1\n"),
        // The date and the space after it, then a letter.
        ("2", &[b"\x1b[3~\x1b[3~\x1b[3~\x1b[3~\x1b[3~\x1b[3~\x1b[3~\x1b[3~\x1b[3~\x1b[3~\x1b[3~", b"X", CTRL_S], "Edited: 2\n    Xbeta\nEdited date: 2\n"),
        ("3", &[ESC], ""),
        ("3", &[CTRL_C], "\n"),
    ] {
        let Some((screen, code)) = edited(&sb, ids, keys) else {
            return;
        };
        assert_eq!(screen, said, "{ids}: {keys:?}");
        assert_eq!(code, if keys == [CTRL_C] { 130 } else { 0 });
    }
}

/// Each task of several gets its line when its editor closes, the last one
/// too; an id no task has gets it before the first editor opens, so that
/// leaving the command early does not lose it.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn the_editor_accounts_for_every_id_of_several() {
    let sb = Sandbox::with_db(DATED_DB);
    for (ids, keys, said, exit) in [
        ("1,9,2,3", &[&b"X"[..], CTRL_S, CTRL_S, ESC][..], "Not found: 9\nEdited: 1\n    Xalpha\nUnchanged: 2\nSkipped: 3\n", 0),
        ("1,2", &[ESC, ESC], "Skipped: 1\nSkipped: 2\n", 0),
        ("9,1", &[ESC], "Not found: 9\nSkipped: 1\n", 0),
        ("1,9,2", &[CTRL_S, CTRL_C], "Not found: 9\nUnchanged: 1\n\n", 130),
    ] {
        let Some((screen, code)) = edited(&sb, ids, keys) else {
            return;
        };
        assert_eq!(screen, said, "{ids}");
        assert_eq!(code, exit, "{ids}");
    }
    // Nothing to open an editor for.
    let Some(run) = sb.in_pty(&["edit", "8,9"], b"Not found", &[], false) else {
        return;
    };
    assert_eq!(String::from_utf8_lossy(&run.screen), "Not found: 8, 9\r\n");
}

/// A task that goes while an earlier editor is open was there when the
/// command began: it is not reported as an id no task has.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn a_task_deleted_behind_the_editor_is_said_to_be_gone() {
    let sb = Sandbox::with_db(DATED_DB);
    let steps = [
        PtyStep::Run(100, &["rm", "2", "-y"]),
        PtyStep::Keys(400, b"X"),
        PtyStep::Keys(400, CTRL_S),
        PtyStep::Keys(400, CTRL_S),
    ];
    let Some((screen, code)) = edited_in_steps(&sb, "1,2,3", &steps) else {
        return;
    };
    assert_eq!(screen, "Edited: 1\n    Xalpha\nAlready removed by another process: 2\nUnchanged: 3\n");
    assert_eq!(code, 0);
}

/// The next editor opens on the database as it is then, whatever became of
/// the task before: a save is not the only thing that reads it again.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn the_next_editor_opens_on_what_the_database_holds_by_then() {
    for (key, first) in [(CTRL_S, "Unchanged: 1\n"), (ESC, "Skipped: 1\n")] {
        let sb = Sandbox::with_db(DATED_DB);
        let steps = [PtyStep::Run(100, &["rm", "2", "-y"]), PtyStep::Keys(400, key), PtyStep::Keys(400, CTRL_S)];
        let Some((screen, code)) = edited_in_steps(&sb, "1,2,3", &steps) else {
            return;
        };
        assert_eq!(screen, format!("{first}Already removed by another process: 2\nUnchanged: 3\n"));
        assert_eq!(code, 0);

        // Another task has the id by now.
        let sb = Sandbox::with_db(DATED_DB);
        let steps = [
            PtyStep::Run(100, &["rm", "2", "-y"]),
            PtyStep::Run(100, &["add", "brand new"]),
            PtyStep::Keys(400, key),
            PtyStep::Keys(400, b"X"),
            PtyStep::Keys(400, CTRL_S),
        ];
        let Some((screen, code)) = edited_in_steps(&sb, "1,2", &steps) else {
            return;
        };
        assert_eq!(screen, format!("{first}Edited: 2\n    Xbrand new\n"));
        assert_eq!(code, 0);
    }
}

/// A save that is refused, as the task has changed by then, names the command
/// that offers the text again. That one did not: the draft was pinned to the
/// task as it had been, and `Esc` deleted it.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn the_text_of_a_refused_edit_is_offered_again() {
    let sb = Sandbox::with_db(THREE_DB);
    let steps = [
        PtyStep::Keys(400, b"typed "),
        PtyStep::Run(100, &["edit", "1", "changed", "-d", "01-01-2030"]),
        PtyStep::Keys(400, CTRL_S),
    ];
    let Some((screen, code)) = edited_in_steps(&sb, "1", &steps) else {
        return;
    };
    assert!(screen.contains("changed by another process"), "{screen}");
    assert!(screen.contains("run `rusk edit 1` to restore it"), "{screen}");
    assert_eq!(code, 1);
    let Some(run) = sb.in_pty(&["edit", "1"], b"y/N", &[(100, b"y"), (600, CTRL_S)], false) else {
        return;
    };
    assert!(run.saw("“typed alpha”)?".as_bytes()), "{}", String::from_utf8_lossy(&run.screen));
    let said = rusk::cli::HandlerCLI::strip_ansi_codes(&run.after_editor()).replace("\r\n", "\n");
    assert_eq!(said, "Edited: 1\n    typed alpha\nEdited date: 1\n");
    assert!(!sb.db_dir().join("editor-tasks.json-task-1.draft").exists());
}

/// There is no command to run again for a task that is gone: the report
/// carries the text.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn the_text_of_an_edit_whose_task_is_gone_is_printed() {
    let sb = Sandbox::with_db(THREE_DB);
    let steps = [
        PtyStep::Keys(400, b"typed "),
        PtyStep::Run(100, &["rm", "1", "-y"]),
        PtyStep::Keys(400, CTRL_S),
    ];
    let Some((screen, code)) = edited_in_steps(&sb, "1", &steps) else {
        return;
    };
    assert!(screen.contains("deleted by another process"), "{screen}");
    assert!(screen.trim_end().ends_with("Here is your text:\ntyped alpha"), "{screen}");
    assert!(!screen.contains("rusk edit 1"), "{screen}");
    assert_eq!(code, 1);
}

/// A draft of the text the task had before is not offered, and not deleted
/// either by the editor that opens on the task.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn a_draft_of_an_earlier_text_is_kept_aside() {
    let sb = Sandbox::with_db(THREE_DB);
    let Some(run) = sb.in_pty(&["edit", "1"], b"\x1b[?1049h", &[(400, b"typed "), (400, b"\x03")], false) else {
        return;
    };
    assert_eq!(run.code, Some(130), "{}", String::from_utf8_lossy(&run.screen));
    sb.cmd().args(["edit", "1", "-d", "01-01-2030"]).output().unwrap();
    let run = sb.in_pty(&["edit", "1"], b"\x1b[?1049h", &[(400, ESC)], false).unwrap();
    let kept = sb.db_dir().join("editor-tasks.json-task-1.old-1.draft");
    assert!(std::fs::read_to_string(&kept).unwrap().contains("typed alpha"));
    let said = String::from_utf8_lossy(&run.screen).replace("\r\n", "\n");
    assert!(said.contains("another text than the task has now"), "{said}");
    assert!(said.contains("editor-tasks.json-task-1.old-1.draft"), "{said}");
    assert!(!sb.db_dir().join("editor-tasks.json-task-1.draft").exists());
}

/// A buffer that differs from the task by nothing that is stored leaves no
/// draft: the next `rusk edit` would offer the text the task has.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn an_unchanged_task_keeps_no_draft() {
    let sb = Sandbox::with_db(DATED_DB);
    // End and a space; the five letters deleted.
    for keys in [&[&b"\x1b[F "[..], CTRL_S][..], &[b"\x1b[3~\x1b[3~\x1b[3~\x1b[3~\x1b[3~", CTRL_S]] {
        let Some((screen, code)) = edited(&sb, "1", keys) else {
            return;
        };
        assert_eq!((screen.as_str(), code), ("Unchanged: 1\n", 0));
        assert!(!sb.db_dir().join("editor-tasks.json-task-1.draft").exists(), "{keys:?}");
        assert_eq!(sb.read_db(), DATED_DB);
    }
}

/// Nor does an editor for a new task that was saved without a word in it:
/// the next `rusk add` would offer an empty text.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn a_new_task_without_a_text_keeps_no_draft() {
    let erase: &[u8] = &[0x7f; 11];
    let refused = "\r\nError: Task text cannot be empty\r\n\r\n";
    for (args, keys, answer) in [
        (&["add"][..], &b"  "[..], ("", Some(0))),
        (&["add", "-d", "01-01-2027"], erase, ("", Some(0))),
        // Nor for a date without a text.
        (&["add"], b"01-01-2027 ", (refused, Some(1))),
    ] {
        let sb = Sandbox::new();
        let steps: &[(u64, &[u8])] = &[(400, keys), (400, CTRL_S)];
        let Some(run) = sb.in_pty(args, b"\x1b[?1049h", steps, false) else {
            return;
        };
        let said = rusk::cli::HandlerCLI::strip_ansi_codes(&run.after_editor());
        assert_eq!((said.as_str(), run.code), answer, "{args:?}");
        assert!(!sb.db_dir().join("editor-tasks.json-new-task.draft").exists(), "{args:?}");
        assert!(!sb.db_path().exists(), "{args:?}");
    }
}

/// The question about a draft shows the answer it got, as the others do.
#[test]
#[cfg(all(unix, feature = "interactive"))]
fn a_declined_draft_is_echoed() {
    let sb = Sandbox::new();
    let draft = serde_json::json!({
        "key": "new-task",
        "base": rusk::revision::text_revision(""),
        "text": "left behind",
        "timestamp": "2026-09-27T10:00:00+00:00",
    });
    std::fs::write(sb.db_dir().join("editor-tasks.json-new-task.draft"), draft.to_string()).unwrap();
    let steps: &[(u64, &[u8])] = &[(400, b"x"), (800, b"new"), (400, CTRL_S)];
    let Some(run) = sb.in_pty(&["add"], b"y/N", steps, false) else {
        return;
    };
    assert!(run.saw(b"[y/N]: n\r\n"), "{}", String::from_utf8_lossy(&run.screen));
    assert!(run.after_editor().ends_with("Added: 1\r\n    new\r\n"), "{:?}", run.after_editor());
}
