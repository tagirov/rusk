//! `rusk last`: when the database was last changed, and what is different
//! from the `.backup` beside it.

mod common;
use common::Sandbox;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const MINUTE: u64 = 60;
const DAY: u64 = 86_400;

fn backup_of(sb: &Sandbox) -> PathBuf {
    sb.db_dir().join("tasks.json.backup")
}

fn set_modified(path: &Path, time: SystemTime) {
    fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
}

fn ago(seconds: u64) -> SystemTime {
    SystemTime::now() - Duration::from_secs(seconds)
}

/// A date and time as `rusk last` and `rusk restore` print it.
fn printed(time: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(time).format("%d-%m-%Y %H:%M").to_string()
}

/// What `rusk <args>` prints; it has to succeed without a word on stderr.
fn said(sb: &Sandbox, args: &[&str]) -> String {
    let out = sb.cmd().args(args).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && stderr.is_empty(), "{args:?}: {stderr}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// What `rusk last` prints below the time.
fn changes(sb: &Sandbox) -> String {
    let said = said(sb, &["last"]);
    let (time, changes) = said.split_once('\n').unwrap();
    assert!(time.starts_with("Last change: ") && time.ends_with(')'), "{said}");
    changes.to_string()
}

/// A database that is as old as its backup.
fn with_backup(db: &str, backup: &str) -> Sandbox {
    let sb = Sandbox::with_db(db);
    fs::write(backup_of(&sb), backup).unwrap();
    sb
}

/// The files beside the database, with what they hold and when they changed.
fn files(sb: &Sandbox) -> Vec<(PathBuf, Vec<u8>, SystemTime)> {
    let mut files: Vec<_> = fs::read_dir(sb.db_dir())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|path| (path.clone(), fs::read(&path).unwrap(), fs::metadata(&path).unwrap().modified().unwrap()))
        .collect();
    files.sort();
    files
}

#[test]
fn the_time_of_the_last_change_is_told_with_its_age() {
    let sb = with_backup(r#"[{"id":1,"text":"one"}]"#, "[]");
    // Half a unit more: a slow run is still in the same one.
    for (age, words) in [(5 * MINUTE + 30, "5 minutes ago"), (3 * DAY + DAY / 2, "3 days ago")] {
        let time = ago(age);
        set_modified(&sb.db_path(), time);
        set_modified(&backup_of(&sb), time);
        assert_eq!(
            said(&sb, &["last"]),
            format!("Last change: {} ({words})\nAdded: 1\n    one\n", printed(time))
        );
    }
    // A clock that was set back: a time to come has no age.
    let time = SystemTime::now() + Duration::from_secs(DAY);
    set_modified(&sb.db_path(), time);
    set_modified(&backup_of(&sb), time);
    assert_eq!(said(&sb, &["last"]), format!("Last change: {}\nAdded: 1\n    one\n", printed(time)));
}

/// Each command, and what `rusk last` says after it.
#[test]
fn the_last_save_is_told_in_the_words_of_the_commands() {
    let sb = Sandbox::new();
    said(&sb, &["add", "pay the rent", "-d", "14-01-2099"]);
    assert_eq!(changes(&sb), "No backup to compare with\n");
    for (command, told) in [
        (&["add", "call", "mom", "-a", "1"][..], "Added: 2\n    call mom (1)\n"),
        (&["add", "fix it", "-d", "15-01-2099"], "Added: 3 (15-jan-99)\n    fix it\n"),
        (&["edit", "2", "call dad"], "Edited: 2\n    call dad (1)\n"),
        (&["edit", "1", "-d", "16-01-2099"], "Edited date: 1 (16-jan-99)\n    pay the rent\n"),
        (&["edit", "1", "-d", "_"], "Edited date: 1 (none)\n    pay the rent\n"),
        (&["edit", "2", "-a", "3,1"], "Edited dependencies: 2 (3, 1)\n    call dad\n"),
        (
            &["edit", "3", "fix it all", "-d", "_", "-a", "1"],
            "Edited: 3\nEdited date: 3 (none)\nEdited dependencies: 3 (1)\n    fix it all\n",
        ),
        (&["mark", "1"], "Marked done: 1\n    pay the rent\n"),
        (&["mark", "1", "-p"], "Priority set: 1\n    pay the rent\n"),
        (&["mark", "1", "-p"], "Priority removed: 1\n    pay the rent\n"),
        (&["mark", "1"], "Marked undone: 1\n    pay the rent\n"),
        (
            &["rm", "1", "-y"],
            "Removed: 1\n    pay the rent\nEdited dependencies: 2 (3)\n    call dad\n\
             Edited dependencies: 3 (none)\n    fix it all\n",
        ),
        // A command that changed nothing is no save.
        (
            &["edit", "2", "call dad"],
            "Removed: 1\n    pay the rent\nEdited dependencies: 2 (3)\n    call dad\n\
             Edited dependencies: 3 (none)\n    fix it all\n",
        ),
        (&["rm", "all", "-y"], "Removed: 2\n    call dad (3)\nRemoved: 3\n    fix it all\n"),
        // The ids start over: this is no edit of the task that had it.
        (&["add", "new"], "Added: 1\n    new\n"),
    ] {
        said(&sb, command);
        assert_eq!(changes(&sb), told, "{command:?}");
    }
}

/// `n` tasks as `rusk add --json` reads them, from id 1.
fn tasks(n: usize) -> String {
    let tasks: Vec<_> = (1..=n).map(|id| serde_json::json!({"id": id, "text": format!("task {id}")})).collect();
    serde_json::Value::from(tasks).to_string()
}

#[test]
fn more_than_five_changed_tasks_are_told_by_their_ids() {
    let sb = with_backup(&tasks(5), "[]");
    assert_eq!(changes(&sb).lines().count(), 10, "{}", changes(&sb));

    let sb = with_backup(&tasks(6), "[]");
    assert_eq!(changes(&sb), "Added: 1, 2, 3, 4, 5, 6\n");

    // One line for each thing that happened, also twice to one task.
    let edited = r#"[{"id":9,"text":"new"},{"id":1,"text":"other","priority":true},{"id":4,"text":"task 4","priority":true},
        {"id":3,"text":"other","date":"2099-01-01"},{"id":5,"text":"task 5"}]"#;
    let sb = with_backup(edited, &tasks(7));
    assert_eq!(
        changes(&sb),
        "Added: 9\nRemoved: 2, 6, 7\nEdited: 1, 3\nEdited date: 3\nPriority set: 1, 4\n"
    );
}

#[test]
fn of_many_ids_the_first_twenty_are_named() {
    let sb = with_backup("[]", &tasks(400));
    let twenty: Vec<String> = (1..=20).map(|id| id.to_string()).collect();
    assert_eq!(changes(&sb), format!("Removed: {} … (400 in all)\n", twenty.join(", ")));
}

#[test]
fn after_a_restore_nothing_differs() {
    let sb = Sandbox::with_db(&tasks(2));
    said(&sb, &["rm", "2", "-y"]);
    said(&sb, &["restore"]);
    let saved = ago(3 * DAY);
    set_modified(&backup_of(&sb), saved);
    // Whenever the backup is from: there is nothing to say of that time.
    assert_eq!(changes(&sb), format!("Nothing differs from the backup of {}\n", printed(saved)));
}

#[test]
fn a_backup_that_is_not_of_the_last_save_is_named_with_its_time() {
    let sb = with_backup(&tasks(1), "[]");
    let now = SystemTime::now();
    let changed = "Added: 1\n    task 1\n";
    for (database, backup, same_save) in [(0, 3, true), (3, 0, true), (0, 10, false), (10, 0, false)] {
        let saved = now - Duration::from_secs(backup);
        set_modified(&sb.db_path(), now - Duration::from_secs(database));
        set_modified(&backup_of(&sb), saved);
        let since = if same_save { String::new() } else { format!("Since the backup of {}:\n", printed(saved)) };
        assert_eq!(changes(&sb), format!("{since}{changed}"), "{database} {backup}");
    }

    // No save refreshes it, so its time says nothing.
    let config = sb.path().join("cfg");
    fs::write(&config, "backup = false\n").unwrap();
    set_modified(&backup_of(&sb), now);
    set_modified(&sb.db_path(), now);
    let out = sb.cmd().env("RUSK_CONFIG", &config).arg("last").output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(&format!("\nSince the backup of {}:\nAdded: 1\n", printed(now))), "{stdout}");
}

#[test]
fn a_database_that_is_not_there_is_not_made() {
    let sb = Sandbox::new();
    fs::remove_dir(sb.db_dir()).unwrap();
    assert_eq!(said(&sb, &["last"]), format!("No database yet: {}\n", sb.db_path().display()));
    assert!(!sb.db_dir().exists());
}

#[test]
fn a_backup_that_cannot_be_read_does_not_hide_the_time() {
    let sb = with_backup(&tasks(1), "no JSON");
    let unreadable = "The backup cannot be read: ";
    for (content, cause) in [("no JSON", "Failed to parse the JSON backup at "), ("", "the file "), ("{}", "Failed to ")] {
        fs::write(backup_of(&sb), content).unwrap();
        let told = changes(&sb);
        assert!(told.starts_with(&format!("{unreadable}{cause}")) && told.lines().count() == 1, "{told}");
        // Nobody asked to put it in place of anything.
        assert!(told.contains("tasks.json.backup") && !told.contains("refusing"), "{told}");
    }

    // Nothing that can be opened: it is still the backup that is named.
    fs::remove_file(backup_of(&sb)).unwrap();
    fs::create_dir(backup_of(&sb)).unwrap();
    let told = changes(&sb);
    assert!(told.starts_with(&format!("{unreadable}Failed to read the backup '")), "{told}");
    #[cfg(unix)]
    {
        fs::remove_dir(backup_of(&sb)).unwrap();
        std::os::unix::fs::symlink("nowhere", backup_of(&sb)).unwrap();
        let told = changes(&sb);
        assert!(told.starts_with(&format!("{unreadable}The backup '")), "{told}");
        assert!(told.contains("is a symbolic link that points to nothing"), "{told}");
    }
}

#[test]
fn a_database_that_cannot_be_read_is_an_error() {
    let sb = with_backup("[{", &tasks(1));
    let out = sb.cmd().arg("last").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Error: Failed to parse the database file at"), "{stderr}");
}

/// Not even a debug run, which puts sample tasks into an empty database.
#[test]
fn asking_changes_no_file() {
    for (db, backup) in [("[]", Some(tasks(1))), ("[]", None), (tasks(2).as_str(), Some("broken".to_string()))] {
        let sb = Sandbox::with_db(db);
        if let Some(backup) = backup {
            fs::write(backup_of(&sb), backup).unwrap();
        }
        let before = files(&sb);
        let out = sb.cmd().env_remove("RUST_TEST_THREADS").arg("last").output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(files(&sb), before);
    }
}

/// What rusk mends when it reads a file is told of the database, not of a
/// backup that stays where it is.
#[test]
fn the_repairs_of_a_backup_are_not_worth_a_warning() {
    let sb = with_backup(&tasks(2), r#"[{"id":1,"text":"task 1"},{"id":1,"text":"task 2"}]"#);
    assert_eq!(changes(&sb), "Nothing differs from the backup of ".to_string() + &printed_time(&backup_of(&sb)) + "\n");
}

fn printed_time(path: &Path) -> String {
    printed(fs::metadata(path).unwrap().modified().unwrap())
}

/// The ids and the number are bold, what frames the answer is cyan or dim,
/// and "Removed" has the color it has after `rusk rm`.
#[test]
fn the_colors_are_those_of_the_reports() {
    let colored = |sb: &Sandbox| {
        let out = sb.cmd().env_remove("RUSK_NO_COLOR").env("CLICOLOR_FORCE", "1").arg("last").output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let sgr = |codes: &str, text: &str| format!("\x1b[{codes}m{text}\x1b[0m");

    let sb = with_backup("[]", r#"[{"id":7,"text":"gone","done":true}]"#);
    let time = ago(3 * DAY + DAY / 2);
    set_modified(&sb.db_path(), time);
    let told = colored(&sb);
    let expected = [
        format!("{} {} {}\n", sgr("36", "Last change:"), printed(time), sgr("2", "(3 days ago)")),
        format!("{}\n", sgr("36", &format!("Since the backup of {}:", printed_time(&backup_of(&sb))))),
        format!("{} {}\n", sgr("38;2;255;165;0", "Removed:"), sgr("1", "7")),
        format!("    {}\n", sgr("2", "gone")),
    ];
    assert_eq!(told, expected.concat());

    let sb = Sandbox::with_db("[]");
    assert!(colored(&sb).ends_with(&format!("\n{}\n", sgr("2", "No backup to compare with"))));
}
