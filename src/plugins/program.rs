//! Programs on PATH as plugins, the way git and cargo have them:
//! `rusk-<name>` is the command `rusk <name>`, `rusk-list-<name>` the flag
//! `rusk list --<name>`.
//!
//! PATH is searched only when the command line names something nobody else
//! knows, for that one file, and its directories are read only where all
//! programs are to be shown: it may hold network drives, and most runs of
//! rusk need no plugin.

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{Context, Result, anyhow, bail};

use super::{Flag, Plugin};
use crate::bounded::read_at_most;
use crate::printable::escape;
use crate::{Task, TaskId};

const COMMAND: &str = "rusk-";
/// What the name of a program for `rusk list` has after [`COMMAND`]: no
/// name of a command starts with it.
const LIST: &str = "list-";

/// The most a program may answer `rusk list` with: ids, one per line.
const MAX_ANSWER_BYTES: u64 = 1024 * 1024;

/// What a program is a plugin for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Command,
    ListFlag,
}

/// A program that is a plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub kind: Kind,
    /// The command, or the flag without its dashes.
    name: String,
    path: PathBuf,
}

/// What a command line needs to know of the programs on PATH.
#[derive(Debug, PartialEq, Eq)]
enum Wanted {
    /// All there are: the help of rusk itself shows them.
    All,
    /// All flags of `rusk list`: its help, or its completion.
    ListFlags,
    /// The words given as flags to `rusk list`; without one, nothing.
    Named(Vec<String>),
}

/// Reads the command line `args` as far as [`Wanted`] goes. clap reads it
/// only when the flags are known, so this looks at the words themselves:
/// neither rusk nor `rusk list` has an option that takes a value.
fn wanted(cmd: &clap::Command, args: &[OsString]) -> Wanted {
    let nothing = Wanted::Named(Vec::new());
    let is_list = |word: &str| cmd.find_subcommand(word).is_some_and(|sub| sub.get_name() == "list");
    let mut args = args.iter().skip(1).map(|arg| arg.to_string_lossy());
    loop {
        match args.next().as_deref() {
            Some("--help") => return Wanted::All,
            None | Some("--" | "-h") => return nothing,
            Some("help") => {
                return match args.next().as_deref() {
                    None => Wanted::All,
                    Some(word) if is_list(word) => Wanted::ListFlags,
                    Some(_) => nothing,
                };
            }
            Some(word) if is_list(word) => break,
            // An option of rusk itself, or the ids of `rusk <IDS>`.
            Some(word) if word.trim_start().starts_with(|c: char| c == '-' || c.is_ascii_digit()) => {}
            Some(_) => return nothing,
        }
    }
    let mut named = Vec::new();
    for arg in args.take_while(|arg| arg != "--") {
        match arg.strip_prefix("--") {
            Some("help" | "for-completion-flags") => return Wanted::ListFlags,
            Some(flag) => named.push(flag.split('=').next().unwrap_or(flag).to_string()),
            // `-h`, or `-ch`.
            None if arg.starts_with('-') && arg.contains('h') => return Wanted::ListFlags,
            None => {}
        }
    }
    Wanted::Named(named)
}

/// The programs on PATH that the command line `args` has to do with, commands
/// first: only those rusk does not hide by a command of its own, or by a flag
/// of `rusk list` that `is_taken` (asked in lower case, see
/// [`is_own_command`]).
pub(super) fn wanted_by(args: &[OsString], cmd: &clap::Command, is_taken: impl Fn(&str) -> bool) -> Vec<Program> {
    let wanted = wanted(cmd, args);
    let names: BTreeSet<(Kind, String)> = match &wanted {
        Wanted::Named(words) => words.iter().map(|word| (Kind::ListFlag, word.clone())).collect(),
        Wanted::All | Wanted::ListFlags => names(&directories(), &endings()),
    };
    let hidden = |kind: Kind, name: &str| match kind {
        Kind::Command => wanted != Wanted::All || is_own_command(cmd, name),
        Kind::ListFlag => is_taken(&name.to_ascii_lowercase()),
    };
    names
        .into_iter()
        .filter(|(kind, name)| !hidden(*kind, name))
        .filter_map(|(kind, name)| Program::find(kind, &name))
        .collect()
}

/// The program that is the command `args[1]`, and its arguments: only there is
/// a word taken for one, and only when rusk has no command of that name.
/// `rusk help today` is `rusk today --help`, as with the commands of rusk.
pub fn command(cmd: &clap::Command, args: &[OsString]) -> Option<(Program, Vec<OsString>)> {
    let (name, args) = match args {
        [_, help, name] if help == "help" => (name, vec!["--help".into()]),
        [_, name, args @ ..] => (name, args.to_vec()),
        _ => return None,
    };
    let name = name.to_str().filter(|name| !is_own_command(cmd, name))?;
    Some((Program::find(Kind::Command, name)?, args))
}

/// Case is ignored: where the file system does so, `rusk-add` is found for
/// `rusk Add` too. `help` is a command clap adds only when it builds the
/// command line.
fn is_own_command(cmd: &clap::Command, name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "help" || cmd.find_subcommand(&name).is_some()
}

/// ASCII letters, digits, `-` and `_`, a letter first: what every shell and
/// every file system agrees about.
fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The directories programs are searched in.
fn directories() -> Vec<PathBuf> {
    std::env::var_os("PATH").map_or_else(Vec::new, |path| absolute_directories(&path))
}

/// The directories of `path` but for the relative ones (an empty one is the
/// current directory): what `rusk foo` runs must not depend on where it is
/// called.
fn absolute_directories(path: &OsStr) -> Vec<PathBuf> {
    std::env::split_paths(path).filter(|dir| dir.is_absolute()).collect()
}

/// What the file of a program has after its name: nothing.
#[cfg(not(windows))]
fn endings() -> Vec<String> {
    vec![String::new()]
}

/// What the file of a program has after its name (see [`endings_of`]).
#[cfg(windows)]
fn endings() -> Vec<String> {
    endings_of(std::env::var("PATHEXT").ok().as_deref())
}

/// The endings of programs on Windows, in the order `PATHEXT` gives them.
/// It names more (`.js`, `.py`) than Windows can start by itself.
#[cfg(any(windows, test))]
fn endings_of(pathext: Option<&str>) -> Vec<String> {
    const CAN_START: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];
    let listed: Vec<String> = pathext
        .unwrap_or_default()
        .split(';')
        .map(|ending| ending.trim().to_ascii_lowercase())
        .filter(|ending| CAN_START.contains(&ending.as_str()))
        .collect();
    if listed.is_empty() { CAN_START.map(String::from).to_vec() } else { listed }
}

/// The file of a plugin, without its ending.
fn file_name(kind: Kind, name: &str) -> String {
    match kind {
        Kind::Command => format!("{COMMAND}{name}"),
        Kind::ListFlag => format!("{COMMAND}{LIST}{name}"),
    }
}

/// The first file of `dirs` that is the program `stem` and may be run.
fn find(dirs: &[PathBuf], stem: &str, endings: &[String]) -> Option<PathBuf> {
    dirs.iter()
        .flat_map(|dir| endings.iter().map(move |ending| dir.join(format!("{stem}{ending}"))))
        .find(|file| may_be_run(file))
}

#[cfg(unix)]
fn may_be_run(file: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(name) = std::ffi::CString::new(file.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `name` ends in NUL and lives through the call.
    file.is_file() && unsafe { libc::access(name.as_ptr(), libc::X_OK) } == 0
}

#[cfg(not(unix))]
fn may_be_run(file: &Path) -> bool {
    file.is_file()
}

/// The plugins the files of `dirs` are named after. Whether they may be run,
/// and which of two is the first, [`find`] says. A directory that cannot be
/// read has none.
fn names(dirs: &[PathBuf], endings: &[String]) -> BTreeSet<(Kind, String)> {
    dirs.iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .filter_map(|entry| {
            let file = entry.ok()?.file_name();
            let (kind, name) = name_of(file.to_str()?, endings)?;
            Some((kind, name.to_string()))
        })
        .collect()
}

/// The command `foo` for the file `rusk-foo`, the flag `foo` for
/// `rusk-list-foo`, with one of `endings` after it. Case is ignored, as the
/// file systems of Windows and macOS do: where it counts, [`find`] does not
/// find the file again.
fn name_of<'a>(file: &'a str, endings: &[String]) -> Option<(Kind, &'a str)> {
    let rest = after(COMMAND, file)?;
    let name = endings.iter().find_map(|ending| {
        let at = rest.len().checked_sub(ending.len())?;
        rest.get(at..)?.eq_ignore_ascii_case(ending).then(|| &rest[..at])
    })?;
    let (kind, name) = match after(LIST, name) {
        Some(flag) => (Kind::ListFlag, flag),
        None => (Kind::Command, name),
    };
    is_name(name).then_some((kind, name))
}

/// What `name` has after `prefix`, whose case does not count.
fn after<'a>(prefix: &str, name: &'a str) -> Option<&'a str> {
    let (start, rest) = name.split_at_checked(prefix.len())?;
    start.eq_ignore_ascii_case(prefix).then_some(rest)
}

impl Program {
    /// The first on PATH.
    fn find(kind: Kind, name: &str) -> Option<Self> {
        if !is_name(name) || (kind == Kind::Command && after(LIST, name).is_some()) {
            return None;
        }
        let path = find(&directories(), &file_name(kind, name), &endings())?;
        Some(Self { kind, name: name.to_string(), path })
    }

    /// What it adds to rusk, and where it is: for the help.
    pub fn described(&self) -> (String, String) {
        let typed = match self.kind {
            Kind::Command => self.name.clone(),
            Kind::ListFlag => format!("list --{}", self.name),
        };
        (typed, self.shown_path())
    }

    fn shown_path(&self) -> String {
        escape(&self.path.display().to_string()).into_owned()
    }

    /// The program about to be started, with what it may want to know of
    /// this rusk: where it is, and that the user turned colors off.
    fn start(&self) -> Command {
        let mut cmd = Command::new(&self.path);
        if let Ok(rusk) = std::env::current_exe() {
            cmd.env("RUSK", rusk);
        }
        if crate::output::colors().off_by_user {
            cmd.env("NO_COLOR", "1");
        }
        // cmd.exe, which runs a `.cmd`, looks for the program it names (the
        // `python` of a wrapper) in the current directory before PATH. What a
        // plugin runs does not depend on where the user is, see `find`.
        #[cfg(windows)]
        cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
        cmd
    }

    /// Runs the command with `args` in the place of this process: comes back
    /// with an error only.
    pub fn run(&self, args: &[OsString]) -> Result<Infallible> {
        let mut cmd = self.start();
        cmd.args(args);
        hand_over(cmd).map_err(|error| self.cannot_run(&error))
    }

    fn cannot_run(&self, error: &std::io::Error) -> anyhow::Error {
        anyhow!("cannot run {}: {error}{}", self.path.display(), hint(error))
    }

    /// What it answers to all `tasks` as JSON lines.
    ///
    /// They are written from a thread of its own, or a program that answers
    /// before it has read them all would wait for rusk while rusk waits for
    /// it. That it stops reading is no error: it need not read them. The
    /// thread is not waited for: something the program left running may hold
    /// the pipe.
    fn ask(&self, tasks: String) -> Result<Vec<u8>> {
        let mut child = self
            .start()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| self.cannot_run(&error))?;
        let mut stdin = child.stdin.take().expect("stdin piped");
        let mut stdout = child.stdout.take().expect("stdout piped");
        std::thread::spawn(move || stdin.write_all(tasks.as_bytes()));
        let read = read_at_most(&mut stdout, MAX_ANSWER_BYTES);
        drop(stdout);
        if !matches!(read, Ok((_, false))) {
            let _ = child.kill();
        }
        let who = file_name(self.kind, &self.name);
        let status = child.wait().with_context(|| format!("failed to wait for {who}"))?;
        let (answer, too_much) = read.with_context(|| format!("failed to read what {who} printed"))?;
        if too_much {
            bail!("{who} printed more than 1 MiB, which is no list of task ids; nothing was listed");
        }
        if !status.success() {
            bail!("{who} failed ({}); nothing was listed", how_it_ended(status));
        }
        Ok(answer)
    }
}

/// A flag of `rusk list`.
impl Plugin for Program {
    fn flags(&self) -> Vec<Flag> {
        vec![Flag {
            name: self.name.clone(),
            help: format!("The tasks {} picks first", self.shown_path()),
        }]
    }

    fn pick(&self, _flag: &str, tasks: &[Task]) -> Result<Vec<TaskId>> {
        let tasks = crate::printable::escape_json(crate::codec::ndjson::encode(tasks)?);
        ids(&self.ask(tasks)?, &file_name(self.kind, &self.name))
    }

    /// It is given the rusk that called it (`$RUSK`).
    fn may_change_tasks(&self) -> bool {
        true
    }
}

/// The ids in the answer of `who`, one per line. One no task has is left to
/// `plugins::order` to pass over, and one too large to be an id is none.
fn ids(answer: &[u8], who: &str) -> Result<Vec<TaskId>> {
    let mut ids = Vec::new();
    for line in String::from_utf8_lossy(answer).lines().map(str::trim).filter(|line| !line.is_empty()) {
        if !line.bytes().all(|b| b.is_ascii_digit()) {
            bail!("{who} printed \"{}\", which is no task id; nothing was listed", beginning(line));
        }
        ids.extend(line.parse::<TaskId>().ok());
    }
    Ok(ids)
}

/// `line` as an error quotes it: in one line, whatever is in it.
fn beginning(line: &str) -> String {
    const SHOWN_CHARS: usize = 40;
    let line = line.replace('\r', "\\r");
    let line = escape(&line);
    let mut shown: String = line.chars().take(SHOWN_CHARS).collect();
    if shown.len() < line.len() {
        shown.push('…');
    }
    shown
}

fn how_it_ended(status: ExitStatus) -> String {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return format!("killed by signal {signal}");
    }
    status.code().map_or_else(|| status.to_string(), |code| format!("exit status {code}"))
}

/// What to look at when the system's own words for `error` mislead: a file
/// that is there is "not found" when its interpreter is not.
fn hint(error: &std::io::Error) -> &'static str {
    #[cfg(unix)]
    {
        if error.kind() == std::io::ErrorKind::NotFound {
            return "; is the interpreter its first line names after `#!` installed?";
        }
        if error.raw_os_error() == Some(libc::ENOEXEC) {
            return "; a script begins with `#!` and the path of its interpreter";
        }
    }
    #[cfg(windows)]
    if error.kind() == std::io::ErrorKind::InvalidInput {
        return "; one of them cannot be passed on safely (a line break?)";
    }
    let _ = error;
    ""
}

#[cfg(unix)]
fn hand_over(mut cmd: Command) -> std::io::Result<Infallible> {
    Err(std::os::unix::process::CommandExt::exec(&mut cmd))
}

#[cfg(not(unix))]
fn hand_over(mut cmd: Command) -> std::io::Result<Infallible> {
    crate::windows_console::leave_ctrl_c_to_the_program();
    let status = cmd.status()?;
    std::process::exit(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rusk() -> clap::Command {
        clap::Command::new("rusk")
            .subcommand(clap::Command::new("list").visible_alias("l"))
            .subcommand(clap::Command::new("add").visible_alias("a"))
    }

    fn line(words: &str) -> Vec<OsString> {
        std::iter::once("rusk").chain(words.split_whitespace()).map(OsString::from).collect()
    }

    #[test]
    fn path_is_read_for_what_the_command_line_needs() {
        let named = |words: &[&str]| Wanted::Named(words.iter().map(|w| w.to_string()).collect());
        for (words, expected) in [
            ("", named(&[])),
            ("add --help", named(&[])),
            ("add list --foo", named(&[])),
            ("foo --help", named(&[])),
            ("-h", named(&[])),
            ("--json", named(&[])),
            ("3 --json", named(&[])),
            ("-- --help", named(&[])),
            ("help add", named(&[])),
            ("help foo", named(&[])),
            ("--help", Wanted::All),
            ("--help list", Wanted::All),
            ("--json --help", Wanted::All),
            ("1,2 --help", Wanted::All),
            ("help", Wanted::All),
            ("help list", Wanted::ListFlags),
            ("help l", Wanted::ListFlags),
            ("list --help", Wanted::ListFlags),
            ("l -h", Wanted::ListFlags),
            ("list --foo -ch", Wanted::ListFlags),
            ("list --for-completion-flags", Wanted::ListFlags),
            ("list", named(&[])),
            ("list -c -o", named(&[])),
            ("list --foo -c --bar=1 --todo", named(&["foo", "bar", "todo"])),
            ("list --foo -- --bar --help", named(&["foo"])),
        ] {
            assert_eq!(wanted(&rusk(), &line(words)), expected, "rusk {words}");
        }
    }

    #[test]
    fn a_name_is_plain_ascii_and_starts_with_a_letter() {
        for name in ["foo", "Foo2", "a-b_c", "x"] {
            assert!(is_name(name), "{name:?}");
        }
        for name in ["", "2do", "-foo", "_foo", "foo.sh", "foo bar", "a/b", "../x", "срочно", "a\n"] {
            assert!(!is_name(name), "{name:?}");
        }
    }

    #[test]
    fn the_name_of_a_program_is_what_follows_rusk() {
        let bare = [String::new()];
        assert_eq!(name_of("rusk-foo", &bare), Some((Kind::Command, "foo")));
        assert_eq!(name_of("rusk-list-foo", &bare), Some((Kind::ListFlag, "foo")));
        assert_eq!(name_of("rusk-list", &bare), Some((Kind::Command, "list")));
        for file in ["rusk", "rusk-", "rusk-list-", "rusk-foo.sh", "rusk-foo~", "rust-foo", "xrusk-foo", "ру", "русский"] {
            assert_eq!(name_of(file, &bare), None, "{file:?}");
        }
        let windows = endings_of(None);
        assert_eq!(name_of("rusk-foo.exe", &windows), Some((Kind::Command, "foo")));
        assert_eq!(name_of("Rusk-Foo.CMD", &windows), Some((Kind::Command, "Foo")));
        assert_eq!(name_of("Rusk-List-Due.cmd", &windows), Some((Kind::ListFlag, "Due")));
        assert_eq!(name_of("RUSK-LIST-DUE.EXE", &windows), Some((Kind::ListFlag, "DUE")));
        for file in ["rusk-foo", "rusk-foo.py", "rusk-.exe", "rusk-foo.sh.exe", "rusk.exe"] {
            assert_eq!(name_of(file, &windows), None, "{file:?}");
        }
    }

    #[test]
    fn the_commands_of_rusk_are_its_own_in_any_case() {
        for name in ["add", "Add", "ADD", "a", "L", "List", "help", "HELP"] {
            assert!(is_own_command(&rusk(), name), "{name:?}");
        }
        assert!(!is_own_command(&rusk(), "Adder"));
    }

    #[test]
    fn windows_starts_what_it_can_in_the_order_of_pathext() {
        assert_eq!(endings_of(Some(".COM;.EXE;.BAT;.CMD;.VBS;.JS;.PY")), [".com", ".exe", ".bat", ".cmd"]);
        assert_eq!(endings_of(Some(".PY; .CMD ;.EXE")), [".cmd", ".exe"]);
        for none in [None, Some(""), Some(".PY")] {
            assert_eq!(endings_of(none), [".com", ".exe", ".bat", ".cmd"], "{none:?}");
        }
    }

    #[test]
    fn relative_directories_are_not_searched() {
        let root = std::env::temp_dir();
        assert!(root.is_absolute());
        let path = std::env::join_paths([Path::new(""), Path::new("."), Path::new("bin"), &root]).unwrap();
        assert_eq!(absolute_directories(&path), [root]);
    }

    #[test]
    fn an_answer_is_ids_and_nothing_else() {
        let read = |answer: &str| ids(answer.as_bytes(), "rusk-list-foo").map_err(|e| e.to_string());
        assert_eq!(read(""), Ok(vec![]));
        assert_eq!(read("3\n1\n"), Ok(vec![3, 1]));
        assert_eq!(read("\r\n  3 \r\n\r\n1"), Ok(vec![3, 1]));
        // No task can have such an id.
        assert_eq!(read("99999999999999999999\n2\n"), Ok(vec![2]));
        for (answer, quoted) in [
            ("1\nabc\n", "\"abc\""),
            ("1 2\n", "\"1 2\""),
            ("-1\n", "\"-1\""),
            ("+1\n", "\"+1\""),
            ("\x1b[31m1\n", "\"\\x1b[31m1\""),
            ("1\r2\n", "\"1\\r2\""),
        ] {
            let error = read(answer).unwrap_err();
            assert_eq!(error, format!("rusk-list-foo printed {quoted}, which is no task id; nothing was listed"));
        }
        assert!(ids(b"\xff\n", "rusk-list-foo").is_err());
        let error = read(&"x".repeat(5000)).unwrap_err();
        assert!(error.contains(&format!("\"{}…\"", "x".repeat(40))), "{error}");
    }
}
