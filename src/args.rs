use clap::{Parser, Subcommand};

#[cfg(feature = "completions")]
use crate::completions::Shell;

pub const DATE_FORMAT_LONG_HELP: &str = "\
Date value for -d / --date (see `rusk add --help`):
  Absolute    DD-MM-YYYY, with -, / or . between the parts; leading zeros optional; a
              two-digit year is 20xx (1-3-25 = 1 March 2025). The month may be a name:
              DD-Mon-YY or DD-Mon-YYYY (11-jan-25, 1-sept-2026, 3-February-27).
              Years run from 1000 to 9999.
  Words       today, tomorrow.
  Relative    Offset from today's local date. Chain segments with no spaces.
              Suffixes: d=days, w=weeks, m=months, q=quarters (3 months), y=years.
              Examples: 2d, 2w, 5m, 3q, 2y, 10d5w, 12d2q1y. All months are added
              first, in one step, then the days: from the 31st, a shorter month ends
              the date at its last day (31-01 + 1m = 28-02).
  Clear       Pass _ for no date (e.g. -d _): it removes the date of a task being edited.
  Subcommand  Pass -h or --help as the date value for this command's help (e.g. -d -h).\n";

/// The part of `rusk edit --help` about the interactive editor.
const EDIT_TUI_LONG_HELP: &str = "\
Interactive edit (`rusk edit <id>`) uses the TUI: the due date (if any) is only the \
first whitespace-delimited token at the start of the first line of the task text \
(absolute, relative from today, leading `+` on a relative offset from the task's \
current due date — today if none — or `_` to clear). A valid date token is highlighted in color; \
see Ctrl+G / F1 in the editor for the full date syntax. \
One-shot date or text+date without opening the TUI: `rusk edit <id> -d <date>` (same \
relative rules as in the TUI; `_` clears). ";

/// The part of `rusk edit --help` for every build.
const EDIT_ONE_SHOT_LONG_HELP: &str = "\
`-d` / `--date` needs a value (a date, `+2w` relative to the task's current due date, or \
`_` to clear it) and may be given \
once. The ids are one comma-separated list (`1,2,3`); the first word after it that is not \
glued to it by a comma starts the text, so `rusk edit 3 1,000 units` edits task 3 only. \
When everything after the ids is numbers (`rusk edit 1,2 3`), nothing is changed: those \
read as more ids. Everything after `--` is text, word for word: that is where a text made \
of numbers goes, and any word that starts with `-` (`rusk edit 1 -- -x means exclude`); \
before `--`, such a word is an option, and `-h` prints this help without changing anything. \
For new tasks, use `rusk add -d`.\n";

/// `rusk edit --help` after the options.
fn edit_after_long_help() -> String {
    if cfg!(feature = "interactive") {
        format!("{EDIT_TUI_LONG_HELP}{EDIT_ONE_SHOT_LONG_HELP}")
    } else {
        EDIT_ONE_SHOT_LONG_HELP.to_string()
    }
}

/// What `rusk_db` / `RUSK_DB` can name in this build, as a sentence.
fn db_locations() -> String {
    let formats: Vec<&str> = [
        (true, ".csv"),
        (cfg!(feature = "fmt-markdown"), ".md"),
        (cfg!(feature = "fmt-todotxt"), ".txt"),
        (cfg!(feature = "fmt-ndjson"), ".ndjson"),
        (cfg!(feature = "fmt-ics"), ".ics"),
        (cfg!(feature = "backend-sqlite"), ".db/.sqlite"),
    ]
    .into_iter()
    .filter_map(|(built, ext)| built.then_some(ext))
    .collect();
    let mut kinds = vec![format!(
        "a file or directory path (JSON, or the format its extension names: {})",
        formats.join(", ")
    )];
    if cfg!(feature = "backend-http") {
        kinds.push("https://host (rusk serve API)".to_string());
    }
    if cfg!(feature = "backend-ssh") {
        kinds.push("user@host:/path (ssh)".to_string());
    }
    match kinds.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// One `NAME  description` entry of the environment list, the description
/// wrapped under its column.
fn env_entry(name: &str, description: &str) -> String {
    const COLUMN: usize = 20;
    const WIDTH: usize = 100;
    let lines = crate::cli::HandlerCLI::wrap_text_by_words(description, WIDTH - COLUMN);
    let mut entry = format!("  {name:<width$}", width = COLUMN - 2);
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            entry.push_str(&" ".repeat(COLUMN));
        }
        entry.push_str(line);
        entry.push('\n');
    }
    entry
}

/// Root `--help` tail (after subcommands/options). It names only what this
/// build has (REVIEW №142): a distro build without the editor, SQLite, ssh,
/// sync or completions (`--no-default-features`) does not offer them.
fn root_after_long_help() -> String {
    let mut help = String::from(
        "Running `rusk` without a COMMAND is equivalent to `rusk list`. Use `rusk list -c` / \
         `--compact` for a compact single-line view.\n\n\
         With task IDS instead of a COMMAND, rusk shows those tasks (`rusk 3`, `rusk 1,2`), and \
         says which ids no task has. With --json it prints them as JSON lines, one task per \
         line, which `rusk add --json` reads: that copies tasks into another database, e.g. \
         `rusk 3 --json | RUSK_DB=~/work.json rusk add --json`. `rusk --json` prints all of them, \
         as `rusk list --json` does.\n\n",
    );
    help.push_str(if cfg!(feature = "interactive") {
        "Due dates: `rusk add -d ...` for new tasks, `rusk add` with no text for the TUI, or the \
         interactive editor (`rusk edit <id>`) — first line at the start, see `rusk edit --help` \
         and EDITOR.md. Pass `_` to clear where `-d` is supported. See `rusk add --help` for \
         date syntax.\n\n"
    } else {
        "Due dates: `rusk add -d ...` for new tasks, `rusk edit <id> -d ...` for existing ones. \
         Pass `_` to clear where `-d` is supported. See `rusk add --help` for date syntax.\n\n"
    });
    help.push_str(
        "Configuration file (theme colors, defaults, web and sync settings; see CONFIG.md): \
         auto-created at ~/.config/rusk/cfg (Linux) or the platform config dir. Environment \
         variables win over config values.\n\nEnvironment:\n",
    );
    help.push_str(&env_entry(
        "RUSK_DB",
        &format!(
            "Optional database location: {}. Without it and without `rusk_db` in the config the \
             tasks are in .rusk/tasks.json of the current directory.",
            db_locations()
        ),
    ));
    if cfg!(feature = "backend-http") {
        help.push_str(&env_entry("RUSK_DB_TOKEN", "Optional Bearer token for http(s) database locations."));
        help.push_str(&env_entry(
            "RUSK_CURL_CONFIG",
            "Optional curl config file (`curl -K`) for http(s) locations and sync remotes, e.g. a \
             client certificate; ~/.curlrc is not read.",
        ));
    }
    help.push_str(&env_entry(
        "RUSK_CONFIG",
        "Optional path to the configuration file; empty value disables the config.",
    ));
    help.push_str(&env_entry(
        "RUSK_NO_COLOR",
        "Disable ANSI colors when set to any non-empty value; NO_COLOR and `no_color = true` in \
         the config do the same, and nothing turns them back on then. Otherwise CLICOLOR_FORCE \
         turns colors on (into a pipe as well), CLICOLOR=0 or TERM=dumb off.",
    ));
    if cfg!(feature = "sync") {
        help.push_str(&env_entry(
            "RUSK_SYNC_REMOTE",
            "Optional `rusk sync` remote (overrides sync_remote from the config).",
        ));
        help.push_str(&env_entry("RUSK_SYNC_TOKEN", "Optional Bearer token for http(s) sync remotes."));
    }
    if cfg!(feature = "completions") {
        help.push_str(
            "\nShell tab completion:\n  rusk completions install <shell> [<shell> ...]\n  \
             rusk completions show <shell>\n",
        );
    }
    help
}

const RM_LONG_ABOUT: &str = if cfg!(feature = "interactive") {
    "Delete tasks by ID, or by a word: `rusk rm done` deletes the completed tasks, `rusk rm all` \
every task, open or done. --older and --newer narrow either down: with `done` to the day the tasks \
were marked done, with `all` to their due date (the one day an open task has). Each takes an age \
(7d, 2w, 1m, 1y; units d, w, m, q, y, combinable: 1m2w), counted back from today, or a date as -d \
takes one (25-10-2026, 25-oct-26, today): --older keeps to that day and earlier, --newer to that \
day and later, both together make a range. A task without the day the bounds go by — done before \
rusk recorded that day, or ticked off in a file by hand; with `all`, one without a due date — is \
kept and counted; the word alone deletes it with the rest. Each deletion is confirmed on the \
terminal first; --yes deletes without asking, which is how a script deletes (there is no terminal \
to ask on).\n\n\
Examples:\n  \
rusk rm 3\n  \
rusk rm 1,2,3\n  \
rusk rm 3 --yes                   # no question asked\n  \
rusk rm done\n  \
rusk rm done --older 7d           # done a week ago or earlier\n  \
rusk rm done --older 30-09-2026   # done in September or earlier\n  \
rusk rm done --newer 1m --older 2w\n  \
rusk rm all                       # every task: a clean slate\n  \
rusk rm all --older 1y            # due a year ago or earlier, done or not"
} else {
    "Delete tasks by ID, or by a word: `rusk rm done` deletes the completed tasks, `rusk rm all` \
every task, open or done. --older and --newer narrow either down: with `done` to the day the tasks \
were marked done, with `all` to their due date (the one day an open task has). Each takes an age \
(7d, 2w, 1m, 1y; units d, w, m, q, y, combinable: 1m2w), counted back from today, or a date as -d \
takes one (25-10-2026, 25-oct-26, today): --older keeps to that day and earlier, --newer to that \
day and later, both together make a range. A task without the day the bounds go by — done before \
rusk recorded that day, or ticked off in a file by hand; with `all`, one without a due date — is \
kept and counted; the word alone deletes it with the rest. This build has no terminal UI and \
deletes without asking; --yes is accepted, so a script runs the same with any build.\n\n\
Examples:\n  \
rusk rm 3\n  \
rusk rm 1,2,3\n  \
rusk rm done\n  \
rusk rm done --older 7d           # done a week ago or earlier\n  \
rusk rm done --older 30-09-2026   # done in September or earlier\n  \
rusk rm done --newer 1m --older 2w\n  \
rusk rm all                       # every task: a clean slate\n  \
rusk rm all --older 1y            # due a year ago or earlier, done or not"
};

const DEL_YES_HELP: &str = if cfg!(feature = "interactive") {
    "Delete without asking for confirmation (needed where there is no terminal to ask on, e.g. in a script)"
} else {
    "Delete without asking for confirmation (this build never asks)"
};

/// `rusk add`: the editor is there only in a build with it (REVIEW №141).
const ADD_ABOUT: &str = if cfg!(feature = "interactive") {
    "Add a new task (without TEXT opens the interactive editor)"
} else {
    "Add a new task"
};

const ADD_LONG_ABOUT: &str = if cfg!(feature = "interactive") {
    "Add a new task. With TEXT: one-shot. Without TEXT: opens the interactive \
editor (set or clear a due date on the first line). Optional `-d` pre-seeds the first line \
when there is no TEXT. Optional `-a` lists tasks this one depends on: they are shown after \
the text, e.g. `text (19,22)` — the task should be done no earlier than them (an ordering \
hint for agents and tooling; `rusk mark` itself is never blocked).\n\n\
With --json: the tasks come from standard input, one JSON object per line, as \
`rusk <IDS> --json` prints them, each a new task with an id of this database's own; text, due \
date, priority and done (with its day) come along. A dependency on a task that comes along too \
points at that task's new id; one on a task that stays behind is dropped, and said. A line that \
is not a task adds nothing at all.\n\n\
Examples:\n  \
rusk add buy groceries\n  \
rusk add report -d 31-12-2025\n  \
rusk add deploy -a 19,22          # depends on tasks 19 and 22\n  \
rusk add                          # interactive editor\n  \
rusk add -d 2w                    # editor with the date pre-seeded\n  \
rusk 3 --json | RUSK_DB=~/work.json rusk add --json   # task 3, copied into ~/work.json"
} else {
    "Add a new task. Optional `-d` sets its due date. Optional `-a` lists tasks this one \
depends on: they are shown after the text, e.g. `text (19,22)` — the task should be done no \
earlier than them (an ordering hint for agents and tooling; `rusk mark` itself is never \
blocked).\n\n\
With --json: the tasks come from standard input, one JSON object per line, as \
`rusk <IDS> --json` prints them, each a new task with an id of this database's own; text, due \
date, priority and done (with its day) come along. A dependency on a task that comes along too \
points at that task's new id; one on a task that stays behind is dropped, and said. A line that \
is not a task adds nothing at all.\n\n\
Examples:\n  \
rusk add buy groceries\n  \
rusk add report -d 31-12-2025\n  \
rusk add deploy -a 19,22          # depends on tasks 19 and 22\n  \
rusk 3 --json | RUSK_DB=~/work.json rusk add --json   # task 3, copied into ~/work.json"
};

const ADD_TEXT_HELP: &str = if cfg!(feature = "interactive") {
    "Task text (one or more words). Omit to open the full-screen multi-line editor (requires a TTY; see EDITOR.md)"
} else {
    "Task text (one or more words)"
};

const EDIT_ABOUT: &str = if cfg!(feature = "interactive") {
    "Edit tasks by ID (without new text opens the interactive editor)"
} else {
    "Edit tasks by ID: new text, due date or dependencies"
};

const EDIT_LONG_ABOUT: &str = if cfg!(feature = "interactive") {
    "Edit tasks by ID. Without new text, opens the interactive editor (set or \
clear a due date on the first line). With text, sets task text in one shot. Optional `-d <date>` \
(non-TUI) sets the due date; optional `-a <ids>` (non-TUI) sets the dependency list (`_` clears it). \
Everything after `--` is text, word for word (words that start with `-`, a text of numbers).\n\n\
Examples:\n  \
rusk e 1                          # interactive editor\n  \
rusk e 1 -d 2w\n  \
rusk e 3 new text -d 15-06-2025\n  \
rusk e 1 -d _                     # clear the due date\n  \
rusk e 1 -a 19,22                 # depends on tasks 19 and 22\n  \
rusk e 1 -a _                     # clear the dependency list\n  \
rusk e 1 -- -x means exclude      # a text with words that start with a dash"
} else {
    "Edit tasks by ID: with text, sets the task text. Optional `-d <date>` sets the due date; \
optional `-a <ids>` sets the dependency list (`_` clears either). Everything after `--` is text, \
word for word (words that start with `-`, a text of numbers).\n\n\
Examples:\n  \
rusk e 1 -d 2w\n  \
rusk e 3 new text -d 15-06-2025\n  \
rusk e 1 -d _                     # clear the due date\n  \
rusk e 1 -a 19,22                 # depends on tasks 19 and 22\n  \
rusk e 1 -a _                     # clear the dependency list\n  \
rusk e 1 -- -x means exclude      # a text with words that start with a dash"
};

const EDIT_TEXT_HELP: &str = if cfg!(feature = "interactive") {
    "New text (the words after the IDS). Without text, opens the interactive editor. Words after `--` are text as they are"
} else {
    "New text (the words after the IDS). Words after `--` are text as they are"
};

/// `$editor` is a sentence about the editor, for a build that has one.
macro_rules! last_long_about {
    ($editor:literal) => {
        concat!(
            "Show when the database was last changed, and what the last save changed: the \
tasks as they are now against the backup (<database>.backup) that every save keeps. Up to five \
tasks are shown with their text, more of them as a list of ids. A save is what one command stored",
            $editor,
            ". When the backup is not of the last save (`backup = false`, or the file was edited by hand \
since), it says what time the changes count from. Nothing is changed, and \
nothing restored: `rusk restore` does that. Local databases only: for an ssh or http(s) database \
it says where the backup is.\n\n\
Examples:\n  \
rusk last"
        )
    };
}

const LAST_LONG_ABOUT: &str = if cfg!(feature = "interactive") {
    last_long_about!(": in the editor (`rusk edit 1,2,3`) each task is a save of its own")
} else {
    last_long_about!("")
};

const LIST_LONG_ABOUT: &str = if cfg!(feature = "keywords") {
    "List all tasks with status, ID, date, and text. Running `rusk` without a subcommand does the \
same. Use -c for a compact single-line view.\n\n\
A keyword that tasks start with (TODO, FIXME: `keywords` in the config) is a flag as well: it puts \
those tasks first. Of several flags the first given comes first.\n\n\
Examples, with the default keywords:\n  \
rusk list -c\n  \
rusk list --todo                  # the tasks that start with TODO first, then the others\n  \
rusk list --todo -o               # only those\n  \
rusk list --fixme --todo          # FIXME, then TODO, then the others\n  \
rusk list --json                  # JSON lines, for scripts"
} else {
    "List all tasks with status, ID, date, and text. Running `rusk` without a subcommand does the \
same. Use -c for a compact single-line view.\n\n\
Examples:\n  \
rusk list -c\n  \
rusk list --json                  # JSON lines, for scripts"
};

#[derive(Parser)]
#[command(
    version,
    about,
    args_conflicts_with_subcommands = true,
    override_usage = "rusk [COMMAND]\n       rusk [--json] [IDS]",
    after_help = "Without COMMAND, lists all tasks (same as `rusk list`). Use `rusk list -c` for a compact single-line view. With task IDS instead, shows those tasks: `rusk 3`, `rusk 1,2`.\n\nFor details on flags, dates, and environment variables run `rusk --help` or `rusk <COMMAND> --help`.",
    after_long_help = root_after_long_help()
)]
pub struct Cli {
    #[arg(
        value_name = "IDS",
        help = "Show the tasks with these IDs: one comma-separated list, e.g. 1,2,3"
    )]
    pub ids: Vec<String>,
    #[arg(
        long,
        help = "Print the tasks (without IDS all of them) as JSON lines, for `rusk add --json` to read (a copy into another database)"
    )]
    pub json: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    #[command(
        visible_alias = "a",
        about = ADD_ABOUT,
        long_about = ADD_LONG_ABOUT,
        after_long_help = DATE_FORMAT_LONG_HELP
    )]
    Add {
        #[arg(value_name = "TEXT", help = ADD_TEXT_HELP)]
        text: Vec<String>,
        #[arg(
            short,
            long,
            value_name = "DATE",
            allow_hyphen_values = true,
            help = "Due date: DD-MM-YYYY (slashes/dots ok, 1-7-25 ok), today/tomorrow, or relative from today (2d, 3q, 10d5w, …). See `rusk add --help` for full syntax. Pass `-d -h` for this command's help"
        )]
        date: Option<String>,
        #[arg(
            short = 'a',
            long,
            value_name = "IDS",
            allow_hyphen_values = true,
            help = "Tasks this one depends on, comma-separated (e.g. 19,22): shown after the text; an ordering hint for agents, manual marking is not restricted"
        )]
        after: Option<String>,
        #[arg(
            long,
            conflicts_with_all = ["text", "date", "after"],
            help = "Add the tasks read from standard input as JSON lines, one task per line, as `rusk <IDS> --json` prints them: a copy from another database"
        )]
        json: bool,
    },
    #[command(
        about = "Delete tasks by ID, the completed ones with `rm done`, or every task with `rm all`",
        long_about = RM_LONG_ABOUT,
        override_usage = "rusk rm [--yes] <IDS>\n       rusk rm [--yes] [--older <AGE|DATE>] [--newer <AGE|DATE>] done\n       rusk rm [--yes] [--older <AGE|DATE>] [--newer <AGE|DATE>] all"
    )]
    Rm {
        #[arg(
            value_name = "IDS|done|all",
            help = "Task IDs, one comma-separated list (e.g. 1,2,3); the word `done`: the completed tasks; or the word `all`: every task, open or done"
        )]
        what: Vec<String>,
        #[arg(
            long,
            value_name = "AGE|DATE",
            help = "With `done`: only the tasks completed this long ago or earlier (7d, 2w, 1m, 1y; combinable: 1m2w), or on this date or earlier (25-10-2026, 25-oct-26, today); with `all`: the tasks due that long ago or earlier"
        )]
        older: Option<String>,
        #[arg(
            long,
            value_name = "AGE|DATE",
            help = "With `done`: only the tasks completed this long ago or later, or on this date or later; with `all`: the tasks due that long ago or later; with --older, a range"
        )]
        newer: Option<String>,
        #[arg(short, long, help = DEL_YES_HELP)]
        yes: bool,
    },
    #[command(
        visible_alias = "m",
        about = "Mark tasks as done/undone, or toggle priority with -p",
        long_about = "Toggle task completion by ID, or priority with -p (a `p` instead of `•`, in the \
`priority_marker` color of the config: orange by default). It says what it changed (`Marked done`, \
`Marked undone`, `Priority set`, `Priority removed`), with the ID and the text.\n\n\
Examples:\n  \
rusk mark 3\n  \
rusk mark 1,2,3\n  \
rusk mark 1 -p"
    )]
    Mark {
        #[arg(
            short,
            long,
            help = "Toggle the priority flag instead of the done flag. Priority is preserved across done/undone toggles"
        )]
        priority: bool,
        #[arg(
            value_name = "IDS",
            help = "Task IDs: one comma-separated list, e.g. 1,2,3"
        )]
        ids: Vec<String>,
    },
    #[command(
        visible_alias = "e",
        about = EDIT_ABOUT,
        long_about = EDIT_LONG_ABOUT,
        override_usage = "rusk edit [OPTIONS] <IDS> [TEXT]... [-- <TEXT>...]",
        after_long_help = edit_after_long_help()
    )]
    Edit {
        #[arg(
            value_name = "IDS",
            help = "Task IDs: one comma-separated list, e.g. 1,2,3"
        )]
        ids: Option<String>,
        #[arg(value_name = "TEXT", help = EDIT_TEXT_HELP)]
        text: Vec<String>,
        /// The words after `--`: text, never ids or options.
        #[arg(last = true, value_name = "TEXT", hide = true)]
        verbatim: Vec<String>,
        #[arg(
            short,
            long,
            value_name = "DATE",
            allow_hyphen_values = true,
            help = "New due date: DD-MM-YYYY, today/tomorrow, relative from today (2d, 3q, 10d5w, …), `+2w` relative from the task's current date, or `_` to clear it. See `rusk add --help` for the syntax. Pass `-d -h` for this command's help"
        )]
        date: Option<String>,
        #[arg(
            short = 'a',
            long,
            value_name = "IDS",
            allow_hyphen_values = true,
            help = "New dependency list, comma-separated (e.g. 19,22), or `_` to clear it"
        )]
        after: Option<String>,
    },
    #[command(
        visible_alias = "l",
        about = "List all tasks (same as running `rusk` without a command)",
        long_about = LIST_LONG_ABOUT
    )]
    List {
        /// The listing the completion scripts of rusk 0.7.3 and before read
        /// (a text's further lines unmarked, so ambiguous), kept as it was
        /// for scripts installed then; the current ones read
        /// `--for-completion-lines`.
        #[arg(long, hide = true, default_value_t = false)]
        for_completion: bool,
        /// What the completion scripts read: one line per task, the text
        /// escaped (see `handlers::completion_line`).
        #[arg(long, hide = true, default_value_t = false)]
        for_completion_lines: bool,
        #[arg(
            short = 'c',
            long,
            overrides_with_all = ["compact", "no_compact"],
            help = "Compact view: one row per task, its first line with trailing punctuation cut; `…` marks a task that goes on"
        )]
        compact: bool,
        #[arg(
            long,
            overrides_with_all = ["compact", "no_compact"],
            help = "Full view for this run, even with `compact = true` in the config"
        )]
        no_compact: bool,
        #[arg(
            long,
            overrides_with = "json",
            conflicts_with_all = ["compact", "no_compact"],
            help = "Print the tasks as JSON lines, one task per line, as `rusk <IDS> --json` does"
        )]
        json: bool,
        /// The flags the plugins add are not here: they are known at run
        /// time only (see `plugins::extend`).
        #[cfg(any(feature = "keywords", feature = "plugins"))]
        #[arg(
            short = 'o',
            long,
            help_heading = crate::plugins::HELP_HEADING,
            display_order = 1000,
            overrides_with = "only",
            help = "Only the tasks these flags pick, without the others"
        )]
        only: bool,
        /// What the completion scripts read: the flags of the plugins, one
        /// per line.
        #[cfg(any(feature = "keywords", feature = "plugins"))]
        #[arg(long, hide = true)]
        for_completion_flags: bool,
    },
    #[command(
        visible_alias = "s",
        about = "Search tasks by text (case-insensitive) and highlight matches",
        long_about = "Search tasks whose text contains the given words (case-insensitive) and \
print them in the usual list format with matches highlighted. Multiple words are treated as \
one phrase. With --id, print only the IDs of matching tasks (one per line, no colors).\n\n\
Examples:\n  \
rusk search protein\n  \
rusk s buy groceries\n  \
rusk s --id protein"
    )]
    Search {
        #[arg(
            required = true,
            value_name = "QUERY",
            help = "Text to search for (one or more words, matched as a phrase)"
        )]
        query: Vec<String>,
        #[arg(long, help = "Print only the IDs of matching tasks, one per line")]
        id: bool,
    },
    #[command(
        about = "Show when the database was last changed, and what the last save changed",
        long_about = LAST_LONG_ABOUT
    )]
    Last,
    #[command(
        visible_alias = "r",
        about = "Restore task database from the automatic backup (<database>.backup)",
        long_about = "Restore the task database from the automatic backup (<database>.backup) that \
every save keeps beside it. Nothing is lost on the way: the backup is checked first (an empty \
file, or one that is not a task list, is refused and the database is left as it is); the current \
database is copied byte for byte to <database>.before_restore — or .before_restore.1, .2, … so \
that an earlier copy is never overwritten; only then is the backup put in place of the database, \
atomically (with git_backend as a commit of its own; SQLite inside a transaction). The backup \
itself stays. It says when the backup was saved, and warns when it is much older than the \
database. Local databases only: for an ssh or http(s) database it says where the backup is.\n\n\
Examples:\n  \
rusk restore\n  \
rusk r"
    )]
    Restore,
    #[cfg(feature = "web")]
    #[command(
        visible_alias = "g",
        about = "Generate a read-only HTML page with all tasks",
        long_about = "Generate a self-contained read-only HTML page with all tasks \
(mobile-first, themed from the config). The page is written atomically, so a web server never \
sees it half done, and never over the database or a file rusk keeps beside it (.backup, …).\n\n\
Examples:\n  \
rusk gen\n  \
rusk gen -o /var/www/tasks/index.html\n  \
rusk gen -o -                     # write to stdout"
    )]
    Gen {
        #[arg(
            short,
            long,
            value_name = "PATH",
            default_value = "index.html",
            help = "Output file path; pass `-` to write to stdout"
        )]
        output: String,
    },
    #[cfg(feature = "web")]
    #[command(
        about = "Serve the web UI with full task editing",
        long_about = "Serve the web UI with full task editing (mobile-first). Binds \
127.0.0.1:7272 by default; host/port/token come from the config (web_host, web_port, \
web_token), and so does web_timeout: how long a connection may wait before it is closed \
(60 s; 0 turns this and the limit of 256 connections off).\n\n\
Examples:\n  \
rusk serve\n  \
rusk serve --port 8080\n  \
rusk serve --host 0.0.0.0"
    )]
    Serve {
        #[arg(
            long,
            value_name = "HOST",
            help = "Bind address (overrides web_host from the config; non-loopback requires web_token)"
        )]
        host: Option<String>,
        #[arg(
            long,
            value_name = "PORT",
            help = "Port (overrides web_port from the config; 0 picks a free port)"
        )]
        port: Option<u16>,
    },
    #[cfg(feature = "sync")]
    #[command(
        about = "Synchronize the task database with a remote",
        long_about = "Synchronize the task database with a remote: `sync_remote` in the config \
is either user@host:/path/tasks.json (ssh) or https://host (rusk serve API). Without a \
subcommand, fast-forwards in whichever direction changed and refuses when both sides \
changed. Before the first sync, a side that holds no tasks gets the other side's; two \
sides that hold different tasks are for you to choose between with --force.\n\n\
Examples:\n  \
rusk sync\n  \
rusk sync push\n  \
rusk sync pull --force"
    )]
    Sync {
        #[command(subcommand)]
        direction: Option<SyncDirection>,
    },
    #[cfg(feature = "completions")]
    #[command(
        visible_alias = "c",
        about = "Manage shell completions (bash, zsh, fish, nu, powershell, elvish, xonsh)",
        long_about = "Manage shell completions (bash, zsh, fish, nu, powershell, elvish, xonsh).\n\n\
Examples:\n  \
rusk completions install bash\n  \
rusk completions install fish nu\n  \
rusk completions show zsh"
    )]
    Completions {
        #[command(subcommand)]
        action: CompletionAction,
    },
}

#[cfg(feature = "sync")]
#[derive(Subcommand, Clone, Copy)]
pub enum SyncDirection {
    #[command(about = "Upload local tasks to the remote (refuses when the remote has something new)")]
    Push {
        #[arg(long, help = "Replace the remote with the local tasks, whatever it holds")]
        force: bool,
    },
    #[command(about = "Replace the local database with the remote tasks (refuses when the local one has something new)")]
    Pull {
        #[arg(long, help = "Replace the local tasks with the remote ones, whatever they are")]
        force: bool,
    },
}

#[cfg(feature = "completions")]
#[derive(Subcommand)]
pub enum CompletionAction {
    #[command(
        about = "Install completions for one or more shells (bash, zsh, fish, nu, powershell, elvish, xonsh)"
    )]
    Install {
        #[arg(value_enum, required = true, num_args = 1.., value_name = "SHELL", help = "One or more target shells")]
        shells: Vec<Shell>,
    },
    #[command(about = "Print completion script to stdout (for manual installation)")]
    Show {
        #[arg(value_enum, value_name = "SHELL", help = "Target shell")]
        shell: Shell,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    /// The manual page knows the command line of this build: every command
    /// with its alias, every long option, every variable of the environment.
    #[test]
    fn the_manual_page_has_every_command_and_option() {
        let page = include_str!("../man/rusk.1").replace("\\-", "-");
        // The words of a line, its markup and punctuation aside.
        let words = |line: &str| -> Vec<String> {
            let word = |c: char| c.is_alphanumeric() || "-_$%+".contains(c);
            let line = line.replace("\\fB", " ").replace("\\fI", " ").replace("\\fR", " ");
            line.split(|c| !word(c)).filter(|w| !w.is_empty()).map(str::to_string).collect()
        };
        let lines: Vec<Vec<String>> = page.lines().map(words).collect();
        let has = |all: &[&str]| lines.iter().any(|line| all.iter().all(|word| line.iter().any(|w| w == word)));

        fn walk(command: &clap::Command, path: &str, has: &dyn Fn(&[&str]) -> bool) {
            for option in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
                let Some(long) = option.get_long() else {
                    continue;
                };
                let long = format!("--{long}");
                let short = option.get_short().map(|short| format!("-{short}"));
                let names: Vec<&str> = std::iter::once(long.as_str()).chain(short.as_deref()).collect();
                assert!(has(&names), "{path} {names:?} is not in man/rusk.1");
            }
            for sub in command.get_subcommands().filter(|sub| !sub.is_hide_set()) {
                let names: Vec<&str> = std::iter::once(sub.get_name()).chain(sub.get_visible_aliases()).collect();
                assert!(has(&names), "{path} {names:?} is not in man/rusk.1");
                walk(sub, &format!("{path} {}", sub.get_name()), has);
            }
        }
        let mut command = Cli::command();
        command.build();
        walk(&command, "rusk", &has);

        let help = root_after_long_help();
        let variables = help.split(|c: char| !(c.is_ascii_uppercase() || c == '_')).filter(|word| {
            word.starts_with("RUSK_") || word.contains("COLOR")
        });
        for variable in variables {
            assert!(has(&[variable]), "{variable} is not in man/rusk.1");
        }
    }
}
