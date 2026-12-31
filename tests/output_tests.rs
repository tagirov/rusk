//! What the commands print, and in which colors: the rows of the list and
//! the reports of `add`, `edit`, `rm` and `mark`.

mod common;
use common::Sandbox;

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

/// An open task's keyword and dependencies look as they did.
#[test]
fn an_open_task_keeps_its_keyword_and_its_bold_dependencies() {
    let sb = Sandbox::with_db(r#"[{"id":1,"text":"TEMP flag","after":[2,3]},{"id":2,"text":"a"},{"id":3,"text":"b"}]"#);
    for args in [&["list"][..], &["list", "-c"], &["1"]] {
        let row = row_of(&colored_out(&sb, args), "1");
        assert!(row.ends_with(&format!("{} flag ({})", sgr("33", "TEMP"), sgr("1", "2,3"))), "{args:?}: {row:?}");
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
