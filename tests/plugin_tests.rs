//! What the plugins add: the flags of `rusk list` that put tasks first (one
//! for each keyword, one for each program `rusk-list-<name>` on PATH), the
//! programs that are commands (`rusk-<name>`), and the listing as JSON lines
//! that goes with them.

mod common;

use common::Sandbox;
use std::process::Output;

fn stdout_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Runs `rusk <args>`, with `config` as the text of its config file. PATH is
/// empty: the plugins of whoever runs the tests are not theirs.
fn rusk(sb: &Sandbox, config: &str, args: &[&str]) -> Output {
    let path = sb.path().join("cfg");
    std::fs::write(&path, config).unwrap();
    sb.cmd().env("RUSK_CONFIG", &path).env("PATH", "").args(args).output().unwrap()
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
    // An alias may hold them already, and any other switch of the list.
    assert_eq!(ids(&sb, "", &["list", "--json", "--todo", "-o", "--only", "-oo"]), [2, 5]);
    assert_eq!(shown_ids(&printed(&sb, "", &["list", "-c", "--todo", "-co"])), [2, 5]);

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
    assert!(help.contains(" list [OPTIONS]") && help.contains("BUG or bug"), "{help}");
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

#[cfg(all(unix, feature = "plugins"))]
mod programs {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    /// Prints its arguments, one per line, and ends with 7.
    const ARGS: &str = "#!/bin/sh\nfor arg in \"$@\"; do printf '<%s>\\n' \"$arg\"; done\nexit 7\n";

    /// Runs `rusk <args>` with the sandbox's programs on PATH.
    fn run(sb: &Sandbox, args: &[&str]) -> Output {
        sb.cmd_with_programs().args(args).output().unwrap()
    }

    /// The same with nothing else on PATH: for a word that is to be unknown,
    /// and for the help. Whoever runs this may have plugins too.
    fn run_alone(sb: &Sandbox, args: &[&str]) -> Output {
        sb.cmd().env("PATH", sb.programs_dir()).args(args).output().unwrap()
    }

    /// The ids `rusk <args> --json` prints, with the programs on PATH.
    fn ids(sb: &Sandbox, args: &[&str]) -> Vec<u64> {
        let out = run(sb, &[args, &["--json"]].concat());
        assert!(out.status.success(), "{args:?}: {}", stderr_of(&out));
        stdout_of(&out)
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["id"].as_u64().unwrap())
            .collect()
    }

    /// The one error `rusk <args>` ends with, and nothing listed.
    fn error(sb: &Sandbox, args: &[&str]) -> String {
        let out = run(sb, args);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {}", stderr_of(&out));
        assert_eq!(stdout_of(&out), "", "{args:?}");
        stderr_of(&out)
    }

    /// The arguments are the program's as they were typed, clap's own
    /// `--help` and `--` among them, and one that is no UTF-8.
    #[test]
    fn a_program_is_a_command_with_its_own_arguments() {
        // Not a database rusk could read: it is not opened for a program.
        let sb = Sandbox::with_db("no database at all");
        sb.add_program("rusk-args", ARGS);
        let out = sb
            .cmd_with_programs()
            .args(["args", "--help", "-h", "--", "two words", "", "--json"])
            .arg(OsStr::from_bytes(b"\xff"))
            .output()
            .unwrap();
        assert_eq!(out.stdout, b"<--help>\n<-h>\n<-->\n<two words>\n<>\n<--json>\n<\xff>\n");
        assert_eq!(out.status.code(), Some(7));
        assert_eq!(stderr_of(&out), "");
    }

    /// `rusk --json args` is no way to call it: the options in front would be
    /// lost in silence.
    #[test]
    fn a_program_is_a_command_only_as_the_first_word() {
        let sb = Sandbox::with_db(TASKS);
        sb.add_program("rusk-args", ARGS);
        for line in [&["--json", "args"][..], &["--help", "args"], &["--", "args"], &["help", "args", "x"]] {
            let out = run(&sb, line);
            assert_eq!(out.status.code(), Some(2), "{line:?}: {}", stdout_of(&out));
            assert!(stderr_of(&out).contains("unrecognized subcommand 'args'"), "{line:?}: {}", stderr_of(&out));
        }
        assert_eq!(run_alone(&sb, &["arg"]).status.code(), Some(2));
        // But for `help`, as with the commands of rusk.
        assert_eq!(stdout_of(&run(&sb, &["help", "args"])), "<--help>\n");
        assert_eq!(run_alone(&sb, &["help", "arg"]).status.code(), Some(2));
    }

    #[test]
    fn the_commands_of_rusk_itself_win() {
        let sb = Sandbox::with_db(TASKS);
        for name in ["rusk-list", "rusk-l", "rusk-help", "rusk-list-todo", "rusk-list-compact", "rusk-list-help"] {
            sb.add_program(name, ARGS);
        }
        for line in [&["list"][..], &["l"], &["help"], &["list", "--compact"], &["list", "--help"]] {
            let out = run(&sb, line);
            assert!(out.status.success(), "{line:?}: {}", stderr_of(&out));
            assert_eq!(stderr_of(&out), "", "{line:?}");
        }
        #[cfg(feature = "keywords")]
        assert_eq!(ids(&sb, &["list", "--todo", "-o"]), [2, 5]);
        // Nor in another case, which some file systems ignore.
        let other = Sandbox::with_db(TASKS);
        for name in ["rusk-Add", "rusk-List-Due"] {
            other.add_program(name, ARGS);
        }
        for word in ["Add", "List-Due"] {
            assert_eq!(run_alone(&other, &[word]).status.code(), Some(2), "{word}");
        }
        let help = stdout_of(&run_alone(&other, &["--help"]));
        assert!(!help.contains("rusk-Add") && !help.contains("  List-Due"), "{help}");
        // A program for the list is no command, and none of these is shown.
        assert_eq!(run(&sb, &["list-compact"]).status.code(), Some(2));
        let help = stdout_of(&run(&sb, &["--help"]));
        let dir = sb.programs_dir().display().to_string();
        assert_eq!(help.contains(&dir), cfg!(not(feature = "keywords")), "{help}");
    }

    /// A program finds the rusk that called it in `RUSK`, and with it the
    /// same tasks; a warning about the config comes once.
    #[test]
    fn a_program_calls_the_rusk_that_called_it() {
        let sb = Sandbox::with_db(TASKS);
        let config = sb.path().join("cfg");
        std::fs::write(&config, "no_color = true\nno such line\n").unwrap();
        sb.add_program("rusk-first", "#!/bin/sh\n\"$RUSK\" 1 --json\necho \"NO_COLOR=$NO_COLOR\"\n");
        let first = || {
            let mut cmd = sb.cmd_with_programs();
            cmd.env_remove("RUSK_NO_COLOR").arg("first");
            cmd
        };
        let out = first().env("RUSK_CONFIG", &config).output().unwrap();
        let printed = stdout_of(&out);
        assert!(printed.contains("\"text\":\"buy milk\""), "{printed}{}", stderr_of(&out));
        assert!(printed.ends_with("NO_COLOR=1\n"), "{printed}");
        assert_eq!(stderr_of(&out).matches("cfg:2:").count(), 1, "{}", stderr_of(&out));
        // Colors that are off because the output is no terminal are not the
        // user's word.
        assert!(stdout_of(&first().output().unwrap()).ends_with("NO_COLOR=\n"));
    }

    /// A PATH may have the current directory in it: what `rusk foo` runs
    /// must not depend on where it is called.
    #[test]
    fn a_program_is_searched_in_the_absolute_directories_of_path_in_order() {
        let sb = Sandbox::with_db(TASKS);
        sb.add_program("rusk-here", "#!/bin/sh\necho first\n");
        let here = sb.programs_dir();
        let second = sb.path().join("second");
        std::fs::create_dir_all(second.join("rusk-dir")).unwrap();
        std::fs::write(second.join("rusk-here"), "not to be run").unwrap();
        let with_path = |path: &str, args: &[&str]| {
            sb.cmd().current_dir(&here).env("PATH", path).args(args).output().unwrap()
        };
        let (here, second) = (here.display(), second.display());
        for path in ["", ".", ":", "./", "../programs"] {
            assert_eq!(with_path(path, &["here"]).status.code(), Some(2), "{path:?}");
        }
        // Not a file that may not be run, nor a directory; one that is not
        // there is passed over.
        let path = format!("/no/such/directory:{second}:{here}");
        assert_eq!(stdout_of(&with_path(&path, &["here"])), "first\n");
        assert_eq!(with_path(&path, &["dir"]).status.code(), Some(2));
        // Of two that may be run the first is taken, and is the one shown.
        std::fs::create_dir(sb.path().join("third")).unwrap();
        sb.add_program("../third/rusk-here", "#!/bin/sh\necho third\n");
        let third = sb.path().join("third");
        let third = third.display();
        assert_eq!(stdout_of(&with_path(&format!("{here}:{third}"), &["here"])), "first\n");
        let path = format!("{third}:{here}");
        assert_eq!(stdout_of(&with_path(&path, &["here"])), "third\n");
        let help = stdout_of(&with_path(&path, &["--help"]));
        assert!(help.contains(&format!("  here  {third}/rusk-here\n")), "{help}");
        assert!(!help.contains(&format!("{here}/rusk-here")), "{help}");
    }

    #[test]
    fn a_program_puts_the_tasks_it_names_first() {
        let sb = Sandbox::with_db(TASKS);
        // With a CR, blanks, a repetition and ids no task has.
        sb.add_program("rusk-list-mine", "#!/bin/sh\nprintf '6\\r\\n\\n 3 \\n6\\n77\\n99999999999999\\n'\n");
        sb.add_program("rusk-list-none", "#!/bin/sh\nexit 0\n");
        assert_eq!(ids(&sb, &["list", "--mine"]), [6, 3, 1, 2, 4, 5, 7]);
        assert_eq!(ids(&sb, &["l", "-o", "--mine"]), [6, 3]);
        assert_eq!(shown_ids(&stdout_of(&run(&sb, &["list", "-c", "--mine"]))), [6, 3, 1, 2, 4, 5, 7]);
        assert_eq!(ids(&sb, &["list", "--none"]), [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(stdout_of(&run(&sb, &["list", "--none", "-o"])), "No matching tasks\n");
        #[cfg(feature = "keywords")]
        {
            assert_eq!(ids(&sb, &["list", "--fixme", "--mine", "-o"]), [3, 6]);
            assert_eq!(ids(&sb, &["list", "--mine", "--todo", "-o"]), [6, 3, 2, 5]);
        }
        // A flag nobody has is unknown as before. Only `rusk-list-mines` was
        // looked for: had the directories been read, clap would know of
        // `--mine` and point to it.
        let out = run_alone(&sb, &["list", "--mines"]);
        assert_eq!(out.status.code(), Some(2));
        let said = stderr_of(&out);
        assert!(said.contains("unexpected argument '--mines'") && !said.contains("'--mine'"), "{said}");
    }

    #[test]
    fn a_program_is_given_the_tasks_as_the_list_prints_them() {
        // With control characters that JSON lets stand in a string.
        let sb = Sandbox::with_db("[{\"id\":1,\"text\":\"DEL \x7f, CSI \u{9b}, NEL \u{85}\"}]");
        let seen = sb.path().join("seen");
        sb.add_program("rusk-list-save", &format!("#!/bin/sh\ncat > '{}'\n", seen.display()));
        let list = stdout_of(&run(&sb, &["list", "--json"]));
        assert!(run(&sb, &["list", "--save", "--only"]).status.success());
        assert_eq!(std::fs::read_to_string(&seen).unwrap(), list);
    }

    /// A list program has `$RUSK` as well. The list showed the tasks as they
    /// were before it: task 1 not done, and the removed task 2 by an id that
    /// was a new task's by then.
    #[test]
    fn what_a_program_changes_is_in_the_list() {
        let sb = Sandbox::with_db(r#"[{"id":1,"text":"one"},{"id":2,"text":"two"},{"id":3,"text":"three"}]"#);
        sb.add_program(
            "rusk-list-finish",
            "#!/bin/sh\n{ \"$RUSK\" mark 1; \"$RUSK\" rm 2 -y; \"$RUSK\" add new; } > /dev/null\necho 3\n",
        );
        // The next program is given what the one before it has left.
        sb.add_program("rusk-list-two", "#!/bin/sh\ngrep '\"id\":2,' | grep -q new && echo 2\nexit 0\n");
        let out = run(&sb, &["list", "--finish", "--two", "--json"]);
        assert!(out.status.success(), "{}", stderr_of(&out));
        let listed: Vec<(u64, String, bool)> = stdout_of(&out)
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .map(|task| (task["id"].as_u64().unwrap(), task["text"].as_str().unwrap().into(), task["done"] == true))
            .collect();
        assert_eq!(listed, [(3, "three".into(), false), (2, "new".into(), false), (1, "one".into(), true)]);
    }

    /// More tasks than a pipe holds: a program that ends without reading them
    /// closes the pipe while rusk still writes.
    #[test]
    fn a_program_need_not_read_the_tasks() {
        let tasks: Vec<String> =
            (1..=2000).map(|id| format!("{{\"id\":{id},\"text\":\"{}\"}}", "x".repeat(100))).collect();
        let sb = Sandbox::with_db(&format!("[{}]", tasks.join(",")));
        sb.add_program("rusk-list-last", "#!/bin/sh\necho 2000\n");
        // And one that answers with a lot before it reads.
        sb.add_program("rusk-list-all", "#!/bin/sh\nseq 2000 -1 1\nseq 1 60000\ncat > /dev/null\n");
        assert_eq!(ids(&sb, &["list", "--last", "-o"]), [2000]);
        assert_eq!(ids(&sb, &["list", "--all"]), (1..=2000).rev().collect::<Vec<u64>>());
    }

    #[test]
    fn a_program_that_fails_lists_nothing() {
        let sb = Sandbox::with_db(TASKS);
        sb.add_program("rusk-list-fails", "#!/bin/sh\necho 1\necho 'its own words' >&2\nexit 3\n");
        let said = error(&sb, &["list", "--fails"]);
        assert!(said.contains("rusk-list-fails failed (exit status 3); nothing was listed"), "{said}");
        assert!(said.contains("its own words"), "{said}");
        sb.add_program("rusk-list-killed", "#!/bin/sh\nkill -9 $$\n");
        let said = error(&sb, &["list", "--killed"]);
        assert!(said.contains("rusk-list-killed failed (killed by signal 9); nothing was listed"), "{said}");

        sb.add_program("rusk-list-talks", "#!/bin/sh\nprintf '1\\n\\033[2Jtwo tasks\\n'\n");
        let said = error(&sb, &["list", "--talks", "--json"]);
        assert!(
            said.contains("rusk-list-talks printed \"\\x1b[2Jtwo tasks\", which is no task id; nothing was listed"),
            "{said}"
        );
        // It does not end when nobody reads on: it is stopped, not waited for.
        let ended = sb.path().join("ended");
        let script = format!(
            "#!/bin/sh\ntrap '' PIPE\nyes 1 2>/dev/null | head -c 2000000 2>/dev/null\nsleep 5 2>/dev/null\ntouch '{}'\n",
            ended.display()
        );
        sb.add_program("rusk-list-endless", &script);
        let said = error(&sb, &["list", "--endless"]);
        assert!(said.contains("rusk-list-endless printed more than 1 MiB"), "{said}");
        assert!(!ended.exists());
    }

    /// The system's words for a missing interpreter are "No such file or
    /// directory", of a file that is there.
    #[test]
    fn a_program_that_cannot_be_started_is_named() {
        let sb = Sandbox::with_db(TASKS);
        for (name, line) in [("rusk-lost", &["lost"][..]), ("rusk-list-lost", &["list", "--lost"])] {
            sb.add_program(name, "#!/no/such/interpreter\n");
            let said = error(&sb, line);
            let path = sb.programs_dir().join(name);
            assert!(said.contains(&format!("Error: cannot run {}: ", path.display())), "{said}");
            assert!(said.contains("`#!`"), "{said}");
        }
    }

    #[test]
    fn the_help_shows_the_programs_and_starts_none() {
        let sb = Sandbox::with_db("no database at all");
        let started = sb.path().join("started");
        let script = format!("#!/bin/sh\ntouch '{}'\n", started.display());
        for name in ["rusk-report", "rusk-list-mine", "rusk-odd.name"] {
            sb.add_program(name, &script);
        }
        let dir = sb.programs_dir().display().to_string();
        let run = run_alone;
        for line in [&["--help"][..], &["help"]] {
            let help = stdout_of(&run(&sb, line));
            assert!(help.contains(&format!("  report       {dir}/rusk-report\n")), "{help}");
            assert!(help.contains(&format!("  list --mine  {dir}/rusk-list-mine\n")), "{help}");
            assert!(!help.contains("odd.name"), "{help}");
        }
        for line in [&["list", "--help"][..], &["l", "-h"], &["help", "list"]] {
            let help = stdout_of(&run(&sb, line));
            assert!(help.contains("--mine") && help.contains(&format!("{dir}/rusk-list-mine")), "{help}");
            assert!(help.contains("--only") && !help.contains("rusk-report"), "{help}");
        }
        let flags = run(&sb, &["list", "--for-completion-flags"]);
        assert!(stdout_of(&flags).ends_with("--mine\n--only\n-o\n"), "{}", stdout_of(&flags));
        assert_eq!(stderr_of(&flags), "");
        // The short help and that of another command have no use for them.
        for line in [&["-h"][..], &["add", "--help"]] {
            assert!(!stdout_of(&run(&sb, line)).contains(&dir), "{line:?}");
        }
        assert!(!started.exists());
    }
}

#[test]
#[cfg(all(unix, not(feature = "plugins")))]
fn without_the_feature_a_program_is_not_looked_for() {
    let sb = Sandbox::with_db(TASKS);
    sb.add_program("rusk-foo", "#!/bin/sh\necho foo\n");
    sb.add_program("rusk-list-foo", "#!/bin/sh\necho 1\n");
    for line in [&["foo"][..], &["list", "--foo"]] {
        assert_eq!(sb.cmd_with_programs().args(line).output().unwrap().status.code(), Some(2), "{line:?}");
    }
    assert!(!stdout_of(&sb.cmd_with_programs().arg("--help").output().unwrap()).contains("rusk-foo"));
}

#[test]
#[cfg(not(feature = "keywords"))]
fn without_the_keywords_a_flag_is_unknown() {
    let sb = Sandbox::with_db(TASKS);
    let out = rusk(&sb, "", &["list", "--todo"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr_of(&out).contains("unexpected argument '--todo'"), "{}", stderr_of(&out));
}
