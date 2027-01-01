use chrono::NaiveDate;
use rusk::Task;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn rusk_bin_name() -> String {
    format!("rusk{}", env::consts::EXE_SUFFIX)
}

fn push_unique(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.iter().any(|existing| existing == &path) {
        paths.push(path);
    }
}

fn push_profile_paths(paths: &mut Vec<PathBuf>, target_dir: &Path, profile: &str) {
    push_unique(
        paths,
        target_dir.join(profile).join(rusk_bin_name()),
    );
    if let Ok(triple) = env::var("HOST") {
        push_unique(
            paths,
            target_dir.join(triple).join(profile).join(rusk_bin_name()),
        );
    }
}

fn find_target_dir(path: &Path) -> Option<PathBuf> {
    let mut current = path.parent()?;
    loop {
        if current.file_name()?.to_str()? == "target" {
            return Some(current.to_path_buf());
        }
        current = current.parent()?;
    }
}

/// Candidate paths to the rusk binary, ordered from most to least reliable.
fn rusk_bin_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let bin_name = rusk_bin_name();

    if let Some(path) = env::var("CARGO_BIN_EXE_rusk")
        .ok()
        .filter(|value| !value.is_empty())
    {
        push_unique(&mut paths, PathBuf::from(path));
    }

    // Ripgrep-style lookup: integration tests live in target/{profile}/deps/.
    if let Ok(current_exe) = env::current_exe() {
        if let Some(parent) = current_exe.parent() {
            push_unique(&mut paths, parent.join(format!("../{bin_name}")));
        }
        if let Some(target_dir) = find_target_dir(&current_exe) {
            for profile in ["debug", "release"] {
                push_profile_paths(&mut paths, &target_dir, profile);
            }
        }
    }

    push_unique(
        &mut paths,
        PathBuf::from(env!("CARGO_BIN_EXE_rusk")),
    );

    if let Ok(manifest_dir) = env::var("CARGO_MANIFEST_DIR") {
        let target_dir = PathBuf::from(manifest_dir).join("target");
        for profile in ["debug", "release"] {
            push_profile_paths(&mut paths, &target_dir, profile);
        }
    }

    if let Ok(cwd) = env::current_dir() {
        let target_dir = cwd.join("target");
        for profile in ["debug", "release"] {
            push_profile_paths(&mut paths, &target_dir, profile);
        }
    }

    paths
}

/// Returns path to rusk binary for CLI integration tests.
#[allow(dead_code)]
pub fn rusk_bin_path() -> PathBuf {
    rusk_bin_candidates()
        .into_iter()
        .find(|path| path.exists())
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_rusk")))
}

/// Ensures rusk binary exists.
#[allow(dead_code)]
pub fn require_rusk_bin() -> anyhow::Result<PathBuf> {
    if let Some(path) = rusk_bin_candidates().into_iter().find(|candidate| candidate.exists()) {
        return Ok(path);
    }

    let expected = env!("CARGO_BIN_EXE_rusk");
    anyhow::bail!(
        "rusk binary not found (checked {} locations, expected {}). Run `cargo build` before integration tests.",
        rusk_bin_candidates().len(),
        expected
    )
}

#[allow(dead_code)]
pub fn create_test_task(id: u32, text: &str, done: bool) -> Task {
    Task {
        id,
        text: text.to_string(),
        date: None,
        done,
        done_on: None,
        priority: false, after: Vec::new(),
    }
}

#[allow(dead_code)]
pub fn create_test_task_with_date(id: u32, text: &str, done: bool, date: &str) -> Task {
    Task {
        id,
        text: text.to_string(),
        date: NaiveDate::parse_from_str(date, "%d-%m-%Y").ok(),
        done,
        done_on: None,
        priority: false, after: Vec::new(),
    }
}

#[allow(dead_code)]
pub fn create_test_task_with_priority(id: u32, text: &str, done: bool, priority: bool) -> Task {
    Task {
        id,
        text: text.to_string(),
        date: None,
        done,
        done_on: None,
        priority,
        after: Vec::new(),
    }
}

/// The name of the directory of this user's own that rusk makes below a
/// temp directory: `rusk-<uid>` (see `src/scratch.rs`).
pub fn private_dir_name() -> String {
    #[cfg(unix)]
    // SAFETY: `geteuid` reads one process property and cannot fail.
    let user = unsafe { libc::geteuid() }.to_string();
    #[cfg(not(unix))]
    let user = env::var("USERNAME").unwrap_or_else(|_| "user".to_string());
    format!("rusk-{user}")
}

/// `git` in `dir`, and never in the repository the tests were started from:
/// git tells what it starts (a hook, `git rebase --exec`) which one that is,
/// with variables that count for more than `dir`.
#[allow(dead_code)]
pub fn git_in(dir: &Path) -> Command {
    let mut git = Command::new("git");
    for (var, _) in env::vars_os() {
        if var.to_string_lossy().starts_with("GIT_") {
            git.env_remove(var);
        }
    }
    git.arg("-C").arg(dir);
    git
}

/// Gives a shell that a test runs `home` for all it keeps to itself (xonsh
/// makes its directories and a history even for one command), and none of
/// the settings of a xonsh that `cargo test` was started from.
#[allow(dead_code)]
pub fn shell_at_home_in(command: &mut Command, home: &Path) {
    command.env("HOME", home);
    for (var, dir) in [
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_STATE_HOME", ".local/state"),
        ("XDG_CACHE_HOME", ".cache"),
    ] {
        command.env(var, home.join(dir));
    }
    for (var, _) in env::vars_os() {
        if var.to_string_lossy().starts_with("XONSH") {
            command.env_remove(var);
        }
    }
}

/// Private world for one test that spawns the `rusk` binary: its own temp
/// dir, database, HOME and config, so tests never share state with each
/// other, with a developer's debug runs or with a parallel `cargo test`.
///
/// Debug and test-mode binaries pin the database to
/// `$TMPDIR/rusk-<uid>/debug/tasks.json` and ignore `RUSK_DB`; release
/// binaries honor `RUSK_DB`. The sandbox points both at the same private
/// file. The child is forced into test mode (`RUST_TEST_THREADS`), so a
/// debug binary neither seeds its demo tasks into an empty database nor
/// prints the database location.
#[allow(dead_code)]
pub struct Sandbox {
    root: tempfile::TempDir,
}

#[allow(dead_code)]
impl Sandbox {
    pub fn new() -> Self {
        let root = tempfile::tempdir().expect("failed to create a sandbox dir");
        // The user's own directory below the temp one, made as rusk makes
        // it: closed to others (rusk closes one of the user's that is not,
        // and refuses a link, a file or another user's under that name).
        let private = root.path().join(private_dir_name());
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(&private).unwrap();
        }
        #[cfg(not(unix))]
        std::fs::create_dir(&private).unwrap();
        std::fs::create_dir(private.join("debug")).unwrap();
        std::fs::create_dir_all(root.path().join("home")).unwrap();
        Self { root }
    }

    /// Sandbox with the given JSON as the database content.
    pub fn with_db(tasks_json: &str) -> Self {
        let sb = Self::new();
        sb.write_db(tasks_json);
        sb
    }

    pub fn path(&self) -> &Path {
        self.root.path()
    }

    /// The directory of the sandbox database: the one a debug binary is
    /// held to (`rusk-<uid>/debug` below the temp directory).
    pub fn db_dir(&self) -> PathBuf {
        self.root.path().join(private_dir_name()).join("debug")
    }

    pub fn db_path(&self) -> PathBuf {
        self.db_dir().join("tasks.json")
    }

    pub fn write_db(&self, tasks_json: &str) {
        std::fs::write(self.db_path(), tasks_json).unwrap();
    }

    /// Database content, empty string when the file does not exist.
    pub fn read_db(&self) -> String {
        std::fs::read_to_string(self.db_path()).unwrap_or_default()
    }

    /// `rusk` bound to this sandbox. The config system is disabled
    /// (`RUSK_CONFIG=""`) and colors are off; override per test as needed.
    pub fn cmd(&self) -> Command {
        let bin = require_rusk_bin().expect("rusk binary not found, run cargo build");
        let mut cmd = Command::new(bin);
        let home = self.root.path().join("home");
        cmd.env("TMPDIR", self.root.path())
            .env("TMP", self.root.path())
            .env("TEMP", self.root.path())
            .env("RUSK_DB", self.db_path())
            .env("RUSK_CONFIG", "")
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("RUST_TEST_THREADS", "1")
            .env("RUSK_NO_COLOR", "1")
            // Colors are the test's to turn on (CLICOLOR_FORCE), not the
            // environment's that `cargo test` happens to run in.
            .env_remove("NO_COLOR")
            .env_remove("CLICOLOR")
            .env_remove("CLICOLOR_FORCE")
            // Turned on, they are the theme's own; of a terminal that does
            // not say it has them (CI has none at all) they are the nearest
            // of the sixteen.
            .env("COLORTERM", "truecolor")
            .env_remove("RUSK_SYNC_REMOTE")
            .env_remove("RUSK_SYNC_TOKEN")
            .env_remove("RUSK_DB_TOKEN")
            // git_backend's git: the sandbox's home holds its configuration;
            // not the machine's, and no identity from the environment.
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("EMAIL")
            .env_remove("GIT_AUTHOR_NAME")
            .env_remove("GIT_AUTHOR_EMAIL")
            .env_remove("GIT_COMMITTER_NAME")
            .env_remove("GIT_COMMITTER_EMAIL")
            .current_dir(self.root.path());
        cmd
    }

    /// `cmd()` with a fake `ssh` first in PATH. The shim runs the remote
    /// command locally (`ssh <target> <command>` -> `sh -c <command>`), so
    /// an ssh location `user@host:/abs/path` addresses `/abs/path` on this
    /// machine. No sshd, no network.
    #[cfg(unix)]
    pub fn cmd_with_fake_ssh(&self) -> Command {
        self.cmd_with_ssh_shim("#!/bin/sh\nshift\nexec sh -c \"$1\"\n")
    }

    /// `cmd()` with an `ssh` of the caller's own first in PATH: a login
    /// shell that prints a banner, an ssh that cannot connect, anything a
    /// test needs the other side to be. The shim is written once per
    /// sandbox, so all calls of one test share it.
    #[cfg(unix)]
    pub fn cmd_with_ssh_shim(&self, script: &str) -> Command {
        use std::os::unix::fs::PermissionsExt;
        let bin_dir = self.root.path().join("fake-bin");
        let ssh = bin_dir.join("ssh");
        if !ssh.exists() {
            std::fs::create_dir_all(&bin_dir).unwrap();
            std::fs::write(&ssh, script).unwrap();
            std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        self.cmd_with_first_in_path(&bin_dir)
    }

    #[cfg(unix)]
    fn cmd_with_first_in_path(&self, dir: &Path) -> Command {
        let mut dirs = vec![dir.to_path_buf()];
        dirs.extend(env::var_os("PATH").iter().flat_map(env::split_paths));
        let mut cmd = self.cmd();
        cmd.env("PATH", env::join_paths(dirs).unwrap());
        cmd
    }

    /// Where [`cmd_with_programs`](Self::cmd_with_programs) finds its
    /// programs.
    pub fn programs_dir(&self) -> PathBuf {
        self.root.path().join("programs")
    }

    /// Puts the script `text` into [`programs_dir`](Self::programs_dir),
    /// ready to run. A shell writes it, not this process: a test on another
    /// thread that starts a program at that moment would take the open file
    /// along, and a script somebody has open for writing cannot be run
    /// ("Text file busy").
    #[cfg(unix)]
    pub fn add_program(&self, name: &str, text: &str) {
        use std::io::Write;
        let dir = self.programs_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let mut shell = Command::new("sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(dir.join(name))
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        shell.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
        assert!(shell.wait().unwrap().success(), "{name}");
    }

    /// `cmd()` with the programs of [`add_program`](Self::add_program) first
    /// in PATH.
    #[cfg(unix)]
    pub fn cmd_with_programs(&self) -> Command {
        self.cmd_with_first_in_path(&self.programs_dir())
    }
}

/// One step of a pty run (see [`Sandbox::in_pty_steps`]): after a pause in
/// milliseconds, keys typed, the terminal resized to rows × columns,
/// `rusk <args>` run to its end by a second process with the same database,
/// a signal sent (`"SIGTERM"`), or the terminal gone, as when its window is
/// closed (the last step).
#[cfg(unix)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub enum PtyStep<'a> {
    Keys(u64, &'a [u8]),
    Resize(u64, u16, u16),
    Run(u64, &'a [&'a str]),
    Signal(u64, &'a str),
    HangUp(u64),
}

/// What `rusk` did in a pseudo-terminal (see [`Sandbox::in_pty`]).
#[cfg(unix)]
#[allow(dead_code)]
pub struct PtyRun {
    /// Exit code; `None` when it did not exit in time and was killed.
    pub code: Option<i32>,
    /// Everything that was written to the terminal, escape sequences and all.
    pub screen: Vec<u8>,
}

#[cfg(unix)]
#[allow(dead_code)]
impl PtyRun {
    /// What was printed after the editor gave the screen back: what the
    /// user sees in the shell once it is over.
    pub fn after_editor(&self) -> String {
        const LEAVE: &[u8] = b"\x1b[?1049l";
        let tail = match self.screen.windows(LEAVE.len()).rposition(|w| w == LEAVE) {
            Some(at) => &self.screen[at + LEAVE.len()..],
            None => &self.screen[..],
        };
        String::from_utf8_lossy(tail).into_owned()
    }

    /// Whether the terminal was sent `bytes` at some point.
    pub fn saw(&self, bytes: &[u8]) -> bool {
        self.screen.windows(bytes.len()).any(|w| w == bytes)
    }
}

/// The editor has the screen (alternate screen entered).
#[cfg(unix)]
#[allow(dead_code)]
pub const EDITOR_UP: &[u8] = b"\x1b[?1049h";
#[cfg(unix)]
#[allow(dead_code)]
pub const CTRL_S: &[u8] = b"\x13";

/// The pauses in milliseconds before each of `keys`. A long one after a lone
/// Esc: read in one go with the key after it, it would be that key with Alt.
#[cfg(unix)]
#[allow(dead_code)]
pub fn typed<'a>(keys: &[&'a [u8]]) -> Vec<(u64, &'a [u8])> {
    let mut pause = 150;
    keys.iter()
        .map(|&key| (std::mem::replace(&mut pause, if key == b"\x1b" { 1000 } else { 150 }), key))
        .collect()
}

/// `rusk <args>` in a pty, `keys` typed one by one once the editor is up.
/// `None` without a pty to be had (see [`Sandbox::in_pty`]).
#[cfg(unix)]
#[allow(dead_code)]
pub fn in_editor(sb: &Sandbox, args: &[&str], keys: &[&[u8]], kitty: bool) -> Option<PtyRun> {
    let run = sb.in_pty(args, EDITOR_UP, &typed(keys), kitty)?;
    assert!(run.code.is_some(), "the editor did not exit: {}", String::from_utf8_lossy(&run.screen));
    Some(run)
}

/// Drives a program in a pseudo-terminal: answers the queries a terminal
/// answers (device attributes; the kitty keyboard flags when asked to act
/// as kitty), waits for a marker on the screen, then types step by step.
#[cfg(unix)]
const PTY_DRIVER: &str = include_str!("pty_driver.py");

#[cfg(unix)]
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(unix)]
fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex from the pty driver"))
        .collect()
}

#[cfg(unix)]
#[allow(dead_code)]
impl Sandbox {
    /// Runs `rusk <args>` in an 80x24 pseudo-terminal with this sandbox's
    /// environment. Once `wait_for` is on the screen (`\x1b[?1049h` for the
    /// editor), each step's bytes are typed after its pause in
    /// milliseconds. `kitty` makes the terminal answer the kitty keyboard
    /// protocol's query. `None` when there is no python3 to drive the pty,
    /// or no pty to be had.
    pub fn in_pty(
        &self,
        args: &[&str],
        wait_for: &[u8],
        steps: &[(u64, &[u8])],
        kitty: bool,
    ) -> Option<PtyRun> {
        let steps: Vec<PtyStep> = steps.iter().map(|&(ms, keys)| PtyStep::Keys(ms, keys)).collect();
        self.in_pty_steps(args, &[], wait_for, &steps, kitty)
    }

    /// [`in_pty`](Self::in_pty) with variables of its own in the
    /// environment (`TERM`, say) and steps that may resize the terminal.
    pub fn in_pty_steps(
        &self,
        args: &[&str],
        env: &[(&str, &str)],
        wait_for: &[u8],
        steps: &[PtyStep],
        kitty: bool,
    ) -> Option<PtyRun> {
        let bin = require_rusk_bin().expect("rusk binary not found, run cargo build");
        let mut argv = vec![bin.to_str().unwrap()];
        argv.extend(args);
        self.program_in_pty(&argv, env, wait_for, steps, kitty)
    }

    /// [`in_pty_steps`](Self::in_pty_steps) for a program that is not
    /// `rusk` (a shell that completes for it), given by its path, in the
    /// same environment.
    pub fn program_in_pty(
        &self,
        argv: &[&str],
        env: &[(&str, &str)],
        wait_for: &[u8],
        steps: &[PtyStep],
        kitty: bool,
    ) -> Option<PtyRun> {
        let spec = serde_json::json!({
            "argv": argv,
            "steps": steps
                .iter()
                .map(|step| match step {
                    PtyStep::Keys(ms, bytes) => serde_json::json!([ms, hex(bytes)]),
                    PtyStep::Resize(ms, rows, cols) => serde_json::json!([ms, "", rows, cols]),
                    PtyStep::Run(ms, args) => {
                        let mut argv = vec![rusk_bin_path().display().to_string()];
                        argv.extend(args.iter().map(|arg| arg.to_string()));
                        serde_json::json!([ms, "", argv])
                    }
                    PtyStep::Signal(ms, name) => serde_json::json!([ms, "", name]),
                    PtyStep::HangUp(ms) => serde_json::json!([ms, "", "hang up"]),
                })
                .collect::<Vec<_>>(),
            "wait_for": hex(wait_for),
            "kitty": kitty,
            "timeout_ms": 20000,
        });
        let template = self.cmd();
        let mut python = Command::new("python3");
        for (key, value) in template.get_envs() {
            match value {
                Some(value) => python.env(key, value),
                None => python.env_remove(key),
            };
        }
        // The editor's clipboard would reach the desktop's own: a test that
        // copies must not overwrite what the developer copied. (On macOS it
        // does: there is no variable to take away.)
        python.env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY");
        // The terminal is the driver's, whatever the developer's is (a
        // `TERM=dumb` of Emacs' `M-x compile` keeps the editor from
        // starting, review of R30); a test may name another below.
        python.env("TERM", "xterm-256color");
        for (key, value) in env {
            python.env(key, value);
        }
        let out = match python
            .current_dir(self.path())
            .arg("-c")
            .arg(PTY_DRIVER)
            .arg(spec.to_string())
            .stdin(std::process::Stdio::null())
            .output()
        {
            Ok(out) => out,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => panic!("cannot run the pty driver: {e}"),
        };
        assert!(out.status.success(), "the pty driver failed: {}", String::from_utf8_lossy(&out.stderr));
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("the pty driver's report");
        if report["no_pty"].as_bool() == Some(true) {
            return None;
        }
        let screen = unhex(report["output"].as_str().unwrap_or_default());
        let code = if report["timed_out"].as_bool().unwrap_or(true) {
            None
        } else {
            report["code"].as_i64().map(|c| c as i32)
        };
        Some(PtyRun { code, screen })
    }
}
