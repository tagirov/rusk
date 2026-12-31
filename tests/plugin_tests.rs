//! What the plugins add: the flags of `rusk list` that put tasks first (one
//! for each keyword), and the listing as JSON lines that goes with them.

mod common;

use common::Sandbox;
use std::process::Output;

fn stdout_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Runs `rusk <args>`, with `config` as the text of its config file.
fn rusk(sb: &Sandbox, config: &str, args: &[&str]) -> Output {
    let path = sb.path().join("cfg");
    std::fs::write(&path, config).unwrap();
    sb.cmd().env("RUSK_CONFIG", &path).args(args).output().unwrap()
}

/// What `rusk <args>` printed, which has to end well and without a warning.
fn printed(sb: &Sandbox, config: &str, args: &[&str]) -> String {
    let out = rusk(sb, config, args);
    assert!(out.status.success(), "{args:?}: {}", stderr_of(&out));
    assert_eq!(stderr_of(&out), "", "{args:?}");
    stdout_of(&out)
}

/// The ids of the tasks in the JSON lines `rusk <args> --json` prints.
fn ids(sb: &Sandbox, config: &str, args: &[&str]) -> Vec<u64> {
    let args = [args, &["--json"]].concat();
    printed(sb, config, &args)
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["id"].as_u64().unwrap())
        .collect()
}

/// The ids in the first column of the list as it is shown.
fn shown_ids(listing: &str) -> Vec<u64> {
    listing.lines().filter_map(|line| line.split_whitespace().nth(1)?.parse().ok()).collect()
}

const TASKS: &str = r#"[
    {"id":1,"text":"buy milk"},
    {"id":2,"text":"TODO: call mom","done":true,"done_on":"2026-12-30"},
    {"id":3,"text":"FIXME the door","date":"2026-12-01"},
    {"id":4,"text":"todo in lower case"},
    {"id":5,"text":"TODO water the plants\nand the TODO of the second line"},
    {"id":6,"text":"WIP."},
    {"id":7,"text":"read TODO lists"}
]"#;

#[test]
fn the_whole_list_comes_as_json_lines_too() {
    let sb = Sandbox::with_db(TASKS);
    assert_eq!(ids(&sb, "", &["list"]), [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(shown_ids(&printed(&sb, "", &["list"])), [1, 2, 3, 4, 5, 6, 7]);
    let list = printed(&sb, "", &["list", "--json"]);
    // As `rusk <IDS> --json` prints them, and `rusk --json` is the same list.
    assert_eq!(printed(&sb, "", &["1,2,3,4,5,6,7", "--json"]), list);
    assert_eq!(printed(&sb, "", &["--json"]), list);
    assert_eq!(printed(&sb, "", &["l", "--json"]), list);
    assert_eq!(printed(&sb, "compact = true\n", &["--json"]), list);
    // Colors that are forced on do not reach the data.
    let out = sb.cmd().env_remove("RUSK_NO_COLOR").env("CLICOLOR_FORCE", "1").args(["list", "--json"]).output().unwrap();
    assert_eq!(stdout_of(&out), list);

    for view in ["-c", "--compact", "--no-compact"] {
        let out = rusk(&sb, "", &["list", "--json", view]);
        assert_eq!(out.status.code(), Some(2), "{view}");
        assert!(stderr_of(&out).contains("cannot be used with"), "{view}: {}", stderr_of(&out));
    }

    let empty = Sandbox::with_db("[]");
    for args in [&["list", "--json"][..], &["--json"]] {
        assert_eq!(printed(&empty, "", args), "", "{args:?}");
    }
}

#[test]
#[cfg(feature = "keywords")]
fn a_keyword_is_a_flag_that_puts_its_tasks_first() {
    let sb = Sandbox::with_db(TASKS);
    assert_eq!(ids(&sb, "", &["list", "--todo"]), [2, 5, 1, 3, 4, 6, 7]);
    assert_eq!(ids(&sb, "", &["l", "--wip"]), [6, 1, 2, 3, 4, 5, 7]);
    // A keyword no task starts with moves nothing.
    assert_eq!(ids(&sb, "", &["list", "--plan"]), [1, 2, 3, 4, 5, 6, 7]);
    // Several, in the order of the command line; one given twice counts once.
    assert_eq!(ids(&sb, "", &["list", "--fixme", "--todo"]), [3, 2, 5, 1, 4, 6, 7]);
    assert_eq!(ids(&sb, "", &["list", "--todo", "--fixme"]), [2, 5, 3, 1, 4, 6, 7]);
    assert_eq!(ids(&sb, "", &["list", "--todo", "--todo"]), [2, 5, 1, 3, 4, 6, 7]);
    assert_eq!(ids(&sb, "", &["list", "--todo", "--fixme", "--todo"]), [2, 5, 3, 1, 4, 6, 7]);

    // The list as it is shown, in either view and with either way to ask.
    let first = [2, 5, 1, 3, 4, 6, 7];
    assert_eq!(shown_ids(&printed(&sb, "", &["list", "--todo"])), first);
    assert_eq!(shown_ids(&printed(&sb, "", &["list", "-c", "--todo"])), first);
    let compact = printed(&sb, "compact = true\n", &["list", "--todo"]);
    assert_eq!(shown_ids(&compact), first);
    assert!(!compact.contains("second line"), "{compact}");
}

#[test]
#[cfg(feature = "keywords")]
fn only_leaves_the_other_tasks_out() {
    let sb = Sandbox::with_db(TASKS);
    assert_eq!(ids(&sb, "", &["list", "--todo", "--only"]), [2, 5]);
    assert_eq!(ids(&sb, "", &["list", "-o", "--wip", "--todo"]), [6, 2, 5]);
    assert_eq!(shown_ids(&printed(&sb, "", &["list", "-co", "--todo"])), [2, 5]);

    // Not "No tasks": there are some.
    assert_eq!(printed(&sb, "", &["list", "--plan", "-o"]), "No matching tasks\n");
    assert_eq!(printed(&sb, "", &["list", "--plan", "-o", "--json"]), "");
}

/// Said before the database is read: this one cannot be.
#[test]
#[cfg(feature = "keywords")]
fn only_needs_a_flag_to_go_with() {
    let sb = Sandbox::with_db("no database at all");
    let out = rusk(&sb, "", &["list", "--only"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_of(&out).contains("`rusk list --todo --only`"), "{}", stderr_of(&out));
    // The example is a flag there is.
    let out = rusk(&sb, "keywords = BUG\n", &["list", "-o"]);
    assert!(stderr_of(&out).contains("`rusk list --bug --only`"), "{}", stderr_of(&out));
    let out = rusk(&sb, "keywords =\n", &["list", "-o"]);
    // Without a keyword there may still be a program: rusk has not looked.
    assert!(stderr_of(&out).contains("`rusk list --help` shows those there are"), "{}", stderr_of(&out));
}

/// A keyword may be any word: one named like a flag of `rusk list` must not
/// take that flag's place (`HELP` took the help away), nor two of them
/// collide.
#[test]
#[cfg(feature = "keywords")]
fn keywords_do_not_take_the_flags_of_the_command() {
    let sb = Sandbox::with_db(
        r#"[{"id":1,"text":"COMPACT a"},{"id":2,"text":"bug b"},{"id":3,"text":"СРОЧНО c"},{"id":4,"text":"BUG d"}]"#,
    );
    let config = "keywords = HELP VERSION COMPACT NO-COMPACT ONLY JSON FOR-COMPLETION FOR-COMPLETION-LINES \
                  FOR-COMPLETION-FLAGS BUG bug СРОЧНО $(touch) A/B\n";
    assert_eq!(
        printed(&sb, config, &["list", "--for-completion-flags"]),
        "--bug\n--срочно\n--only\n-o\n"
    );
    let help = printed(&sb, config, &["list", "--help"]);
    assert!(help.contains("Usage: rusk list") && help.contains("BUG or bug"), "{help}");
    assert_eq!(shown_ids(&printed(&sb, config, &["list", "--compact"])), [1, 2, 3, 4]);
    assert_eq!(ids(&sb, config, &["list", "--bug"]), [2, 4, 1, 3]);
    assert_eq!(ids(&sb, config, &["list", "--срочно", "-o"]), [3]);
}

/// A completion script asks at every Tab: the database, which may be a
/// remote one or none that can be read, is not looked at.
#[test]
#[cfg(feature = "keywords")]
fn the_flags_for_completion_need_no_database() {
    let sb = Sandbox::with_db("no database at all");
    let flags = printed(&sb, "", &["list", "--for-completion-flags"]);
    assert_eq!(flags, "--temp\n--info\n--fixme\n--wip\n--plan\n--todo\n--only\n-o\n");
    // Without a flag there is nothing `--only` could go with.
    assert_eq!(printed(&sb, "keywords =\n", &["l", "--for-completion-flags"]), "");
    assert!(!printed(&sb, "keywords =\n", &["list", "--help"]).contains("--only"));
}

#[test]
#[cfg(not(feature = "keywords"))]
fn without_the_keywords_a_flag_is_unknown() {
    let sb = Sandbox::with_db(TASKS);
    let out = rusk(&sb, "", &["list", "--todo"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr_of(&out).contains("unexpected argument '--todo'"), "{}", stderr_of(&out));
}
