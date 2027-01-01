//! Storage backends: where the task database lives. The shape of `rusk_db`
//! (or the `RUSK_DB` environment variable) picks the backend:
//!
//! - `https://host[:port]` — the API of a running `rusk serve`
//!   (feature `backend-http`, token via `db_token` / `RUSK_DB_TOKEN`);
//! - `user@host:/path/tasks.json` — a file over ssh; the remote extension
//!   picks the format as usual (feature `backend-ssh`);
//! - a path ending in `.db` / `.sqlite` / `.sqlite3` — SQLite
//!   (feature `backend-sqlite`);
//! - any other path — a local file; the extension picks the format
//!   (see [`crate::codec`]). With `git_backend = true` every save is also
//!   committed to a git repository in the database directory
//!   (feature `backend-git`).
//!
//! Every backend implements the same whole-database `load`/`save` contract
//! the rest of rusk is built on; `.backup` copies and `rusk restore` work
//! for the local (file and SQLite) backends. Every local file — database,
//! `.backup`, `.before_restore` — is written through [`crate::atomic`].
//! Whatever a backend reads passes [`normalized`] before anything uses it:
//! every task has a text, an id of its own and dependencies only on other
//! tasks that exist, however the stored list was edited.
//!
//! Writers do not overwrite each other. A backend remembers what it loaded,
//! and [`Backend::save`] refuses to replace a database that has changed
//! since ([`StaleDatabase`]). [`Backend::update`] is the read-modify-write
//! built on that: the change is applied to the current state of the
//! database — under a writer lock locally, guarded by `If-Match` over http
//! — so commands running at the same time all take effect.

pub mod file;
#[cfg(feature = "backend-git")]
pub mod git;
#[cfg(feature = "backend-http")]
pub mod http;
#[cfg(feature = "backend-sqlite")]
pub mod sqlite;
#[cfg(feature = "backend-ssh")]
pub mod ssh;

use crate::atomic;
use crate::location::Location;
use crate::model::Task;
use file::Change;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Non-fatal warning on stderr (backup / atomic-write / git fallbacks), in
/// the theme warning color (yellow by default). It may quote a file, git or a
/// remote, so its control characters are escaped.
pub(crate) fn warn_yellow(msg: &str) {
    crate::errln!("{}", crate::config::theme().warning.paint(&crate::printable::escape(msg)));
}

/// What an error says first, to be quoted in a sentence. It may quote a cell of
/// a damaged file.
fn first_line_of(error: &anyhow::Error) -> String {
    let report = format!("{error:#}");
    let line = report.lines().next().unwrap_or_default().trim_end_matches('.');
    crate::printable::escape(line).into_owned()
}

/// Makes the records a backend read from `location` into a task list rusk
/// can hold ([`crate::model::normalize`]); what changes a task is reported
/// on stderr. Every read goes through here — loads, the re-reads of
/// `update`, `.backup` copies — so no code ever sees a list that breaks
/// the rules.
///
/// A warning is printed once per process: the same file read again (the
/// re-read of an `update`, `rusk serve` reading it for every request)
/// has nothing new to say until its content does.
pub(crate) fn normalized(mut tasks: Vec<Task>, location: &str) -> Result<Vec<Task>> {
    let repairs = crate::model::normalize(&mut tasks)?;
    for warning in repairs.warnings(location) {
        warn_once(&warning);
    }
    Ok(tasks)
}

/// What a `.backup` is read for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackupFor {
    /// `rusk restore`, which puts it in place of the database.
    Restoring,
    /// `rusk last`, which only looks at it.
    Comparing,
}

impl BackupFor {
    /// How the refusal of a file that is no backup ends.
    fn refusal(self) -> &'static str {
        match self {
            BackupFor::Restoring => "; refusing to replace the database with it",
            BackupFor::Comparing => "",
        }
    }

    /// [`normalized`], with a word about the repairs only for a backup that
    /// becomes the database: what is wrong in one that stays where it is
    /// needs no advice, the database has been saved since.
    fn normalized(self, mut tasks: Vec<Task>, location: &str) -> Result<Vec<Task>> {
        match self {
            BackupFor::Restoring => normalized(tasks, location),
            BackupFor::Comparing => {
                crate::model::normalize(&mut tasks)?;
                Ok(tasks)
            }
        }
    }
}

/// `git_backend = true` commits a file database on this machine; `what`
/// is not one, and is not committed — said rather than done in silence
/// (review of R22).
#[cfg_attr(
    not(any(feature = "backend-sqlite", feature = "backend-http", feature = "backend-ssh")),
    allow(dead_code)
)]
fn git_backend_does_not_apply(what: &str) {
    if crate::config::config().git_backend {
        warn_once(&format!(
            "Warning: git_backend = true commits a database file on this machine; {what} is \
             not committed"
        ));
    }
}

/// A warning about what was read, said once per process: the same file read
/// again (the re-read of an `update`, the second look before an ssh save,
/// `rusk serve` reading it for every request) has nothing new to say until
/// its content does.
pub(crate) fn warn_once(msg: &str) {
    static PRINTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let mut printed = PRINTED.lock().unwrap_or_else(|e| e.into_inner());
    if !printed.iter().any(|seen| seen == msg) {
        warn_yellow(msg);
        printed.push(msg.to_string());
    }
}

/// What a load found at a database location.
#[derive(Debug)]
pub struct Loaded {
    pub tasks: Vec<Task>,
    /// True when there is no database at the location at all: no local
    /// file, no remote file. A database that exists but cannot be read is
    /// an error and never gets here, so this really does mean "nothing was
    /// ever stored here". `rusk sync` needs the difference: a database
    /// nobody created is not one the user emptied, and must not empty the
    /// other side.
    pub missing: bool,
}

/// A write was refused because the database no longer holds what this
/// backend read: another process changed it in between, and replacing it
/// now would silently drop that change. Nothing was written.
#[derive(Debug)]
pub struct StaleDatabase {
    location: String,
}

impl StaleDatabase {
    pub(crate) fn at(location: impl std::fmt::Display) -> anyhow::Error {
        anyhow::Error::new(Self {
            location: location.to_string(),
        })
    }
}

impl std::fmt::Display for StaleDatabase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the database '{}' was changed by another process after it was read; \
             nothing was saved — run the command again",
            self.location
        )
    }
}

impl std::error::Error for StaleDatabase {}

/// Work that failed before it touched the database: its turn did not come
/// (see [`crate::lock`]), or there is no room for the new content.
#[derive(Debug)]
pub(crate) struct NotBegun {
    message: String,
    /// It was the turn that did not come: a moment later it may.
    #[cfg_attr(not(feature = "web"), allow(dead_code))]
    pub(crate) busy: bool,
}

impl NotBegun {
    fn because(error: &std::io::Error, message: String) -> anyhow::Error {
        let busy = error.kind() == std::io::ErrorKind::TimedOut;
        anyhow::Error::new(Self { message, busy })
    }

    /// The turn did not come, for a reason that `message` tells.
    #[cfg_attr(
        not(any(feature = "backend-sqlite", feature = "backend-http", feature = "backend-ssh")),
        allow(dead_code)
    )]
    pub(crate) fn busy(message: String) -> anyhow::Error {
        anyhow::Error::new(Self { message, busy: true })
    }
}

impl std::fmt::Display for NotBegun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for NotBegun {}

/// A change to the task list for [`Backend::update`]. It may run more than
/// once (on a fresh list each time) when the first attempt loses against
/// another writer, so it must not have effects of its own.
pub type ChangeFn<'a, T> = &'a mut dyn FnMut(&mut Vec<Task>) -> Result<T>;

/// Runs `change` on a copy of `base`: the new list, what the change
/// returned, and whether there is anything to write.
fn apply<T>(base: &[Task], change: ChangeFn<'_, T>) -> Result<(Vec<Task>, T, bool)> {
    let mut tasks = base.to_vec();
    let value = change(&mut tasks)?;
    let changed = tasks != base;
    Ok((tasks, value, changed))
}

/// What [`Backend::update`] made of a change.
#[derive(Debug)]
pub struct Updated<T> {
    /// The task list with the change applied.
    pub tasks: Vec<Task>,
    /// What the change returned.
    pub value: T,
    /// Whether the database holds `tasks` now — as reading it gives them:
    /// a file that needed repairs when it was read (see [`normalized`])
    /// keeps its own form until something is written. False in one case
    /// only: the caller's list carried edits of its own, the change added
    /// nothing to them, so nothing was written and they are still in
    /// memory only.
    pub stored: bool,
}

/// One `.backup` sibling per save for the local backends: the content about
/// to be replaced. Called by the backend inside its write step — after the
/// staleness check, so a refused save leaves the backup alone, and with
/// writers locked out, so the copy is never taken mid-write. The copy
/// replaces the previous one atomically and is as private as the database;
/// a failure is a warning, never a reason to lose the save itself.
///
/// This is the byte copy of a file database; SQLite makes its own copy,
/// see [`refresh_backup_from_image`].
fn refresh_backup(path: &Path) {
    if !crate::config::config().backup {
        return;
    }
    // A zero-length database holds nothing to keep (what a crashed
    // in-place write or a full disk leaves behind looks like this),
    // while the backup already there may be the last good copy. There is
    // nothing to copy either when the file is not there yet — the first
    // save of a new database. Anything else, a file that cannot even be
    // looked at included, goes on to the copy, which says what went wrong.
    match std::fs::metadata(path) {
        Ok(meta) if meta.len() == 0 => return,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        _ => {}
    }
    if let Err(e) = atomic::copy_to_aux_file(path, &aux_path(path, "backup")) {
        warn_yellow(&format!("Warning: Failed to create backup: {e}"));
    }
}

/// [`refresh_backup`] for SQLite: the bytes of the main file are not the
/// database (what is committed in a WAL is missing from them), so the copy
/// is the image SQLite makes of it — `image` is called only when backups
/// are on.
#[cfg(feature = "backend-sqlite")]
fn refresh_backup_from_image(path: &Path, image: impl FnOnce() -> Result<Vec<u8>>) {
    if !crate::config::config().backup {
        return;
    }
    let written = image().and_then(|image| {
        atomic::replace_aux_file_like(&aux_path(path, "backup"), &image, path).map_err(Into::into)
    });
    if let Err(e) = written {
        warn_yellow(&format!("Warning: Failed to create backup: {e:#}"));
    }
}


#[derive(Debug)]
pub enum Backend {
    File(file::FileBackend),
    #[cfg(feature = "backend-sqlite")]
    Sqlite(sqlite::SqliteBackend),
    #[cfg(feature = "backend-http")]
    Http(http::HttpBackend),
    #[cfg(feature = "backend-ssh")]
    Ssh(ssh::SshBackend),
}

/// Whether the file name selects SQLite, read like every other format (see
/// [`crate::codec::format_extension`]).
pub(crate) fn is_sqlite_path(path: &Path) -> bool {
    ["db", "sqlite", "sqlite3"].contains(&crate::codec::format_extension(path).as_str())
}

impl Backend {
    /// Resolves the configured database location. Test and debug runs are
    /// pinned to a temp file, mirroring the config isolation in
    /// `config::load`. An empty `RUSK_DB` is not set, as an empty
    /// `rusk_db` is.
    pub fn resolve() -> Result<Self> {
        if crate::is_test_mode() || cfg!(debug_assertions) {
            // Below a directory of this user's own: the temp directory is
            // everybody's (REVIEW П3).
            let path = crate::scratch::private_dir()
                .context("no place for the debug database")?
                .join("debug")
                .join("tasks.json");
            Self::from_local_path(path)
        } else if let Some(value) = std::env::var_os("RUSK_DB").filter(|v| !v.is_empty()) {
            let location = Location::parse_os(&value).with_context(|| {
                format!("invalid RUSK_DB '{}'", crate::location::shown(&value.to_string_lossy()))
            })?;
            Self::at(location)
        } else if let Some(value) = &crate::config::config().rusk_db {
            // `rusk_db` from the config file; the RUSK_DB env var wins above.
            let location = Location::parse(value).with_context(|| {
                format!("invalid rusk_db '{}' in the config file", crate::location::shown(value))
            })?;
            Self::at(location)
        } else {
            Self::from_local_path(PathBuf::from(".rusk").join("tasks.json"))
        }
    }

    /// The backend for a `rusk_db` value (see [`crate::location`]).
    pub fn parse(value: &str) -> Result<Self> {
        Self::at(Location::parse(value)?)
    }

    /// The backend that serves a location.
    pub fn at(location: Location) -> Result<Self> {
        match location {
            Location::Local(path) => Self::from_local_path(path),
            #[cfg(feature = "backend-http")]
            Location::Http(url) => {
                git_backend_does_not_apply("a database behind `rusk serve`");
                let token = crate::config::env_or_config(
                    "RUSK_DB_TOKEN",
                    &crate::config::config().db_token,
                )?;
                Ok(Backend::Http(http::HttpBackend::new(&url, token)))
            }
            #[cfg(not(feature = "backend-http"))]
            Location::Http(url) => bail!(
                "'{}' is an http(s) database location; this rusk build \
                 does not include it — rebuild with `--features backend-http`",
                crate::location::shown(&url)
            ),
            #[cfg(feature = "backend-ssh")]
            Location::Ssh(ssh) => {
                git_backend_does_not_apply("a database over ssh");
                Ok(Backend::Ssh(ssh::SshBackend::new(&ssh)?))
            }
            #[cfg(not(feature = "backend-ssh"))]
            Location::Ssh(ssh) => bail!(
                "'{}:{}' is an ssh database location; this rusk build \
                 does not include it — rebuild with `--features backend-ssh`",
                ssh.host,
                ssh.path
            ),
        }
    }

    /// A local database: SQLite when the extension says so, a plain file
    /// otherwise.
    pub fn from_local_path(path: PathBuf) -> Result<Self> {
        if is_sqlite_path(&path) {
            #[cfg(feature = "backend-sqlite")]
            {
                git_backend_does_not_apply("a SQLite database");
                return Ok(Backend::Sqlite(sqlite::SqliteBackend::new(path)));
            }
            #[cfg(not(feature = "backend-sqlite"))]
            {
                if let Some(instead) = crate::codec::json_in_place_of_sqlite(&path) {
                    bail!("'{}' is not a SQLite database: {instead}", path.display());
                }
                bail!(
                    "'{}' is a SQLite database; this rusk build does not include \
                     it — rebuild with `--features backend-sqlite`",
                    path.display()
                );
            }
        }
        Ok(Backend::File(file::FileBackend::new(path)?))
    }

    pub fn load(&self) -> Result<Vec<Task>> {
        match self {
            Backend::File(b) => b.load(),
            #[cfg(feature = "backend-sqlite")]
            Backend::Sqlite(b) => b.load(),
            #[cfg(feature = "backend-http")]
            Backend::Http(b) => b.load(),
            #[cfg(feature = "backend-ssh")]
            Backend::Ssh(b) => b.load(),
        }
    }

    /// [`load`], plus whether there was a database to load at all. Only
    /// `rusk sync` has to know: for every other command a database that is
    /// not there yet simply holds no tasks.
    ///
    /// [`load`]: Self::load
    pub fn read(&self) -> Result<Loaded> {
        match self {
            Backend::File(b) => b.read(),
            #[cfg(feature = "backend-sqlite")]
            Backend::Sqlite(b) => b.read(),
            // A server that answers is a database; one that does not is an
            // error, never an absence.
            #[cfg(feature = "backend-http")]
            Backend::Http(b) => Ok(Loaded {
                tasks: b.load()?,
                missing: false,
            }),
            #[cfg(feature = "backend-ssh")]
            Backend::Ssh(b) => b.read(),
        }
    }

    /// Replaces the whole database with `tasks` — unless it has changed
    /// since this backend loaded it: then the list is based on content that
    /// is gone, nothing is written and the error is a [`StaleDatabase`].
    /// A backend that never loaded anything replaces unconditionally. The
    /// local backends keep the replaced content as `.backup`.
    pub fn save(&self, tasks: &[Task]) -> Result<()> {
        self.write(tasks, Change::Update)
    }

    fn write(&self, tasks: &[Task], change: Change) -> Result<()> {
        match self {
            Backend::File(b) => b.write(tasks, change),
            #[cfg(feature = "backend-sqlite")]
            Backend::Sqlite(b) => b.write(tasks, change),
            #[cfg(feature = "backend-http")]
            Backend::Http(b) => b.save(tasks),
            #[cfg(feature = "backend-ssh")]
            Backend::Ssh(b) => b.save(tasks),
        }
    }

    /// Read-modify-write as one step: `change` is applied to the current
    /// task list and the result is stored, with no other writer able to
    /// slip in between.
    ///
    /// `snapshot` is the list the caller holds from [`load`]; it is the
    /// base of the change while the database still is what it was loaded
    /// from. Otherwise the database is read again and `change` runs on
    /// that. A snapshot that carries edits of its own (`snapshot_is_clean`
    /// is false) cannot be swapped for a fresh read without losing them,
    /// so that case is a [`StaleDatabase`] error.
    ///
    /// Nothing is written when `change` fails or leaves the list as it was.
    ///
    /// [`load`]: Self::load
    pub fn update<T>(
        &self,
        snapshot: &[Task],
        snapshot_is_clean: bool,
        change: ChangeFn<'_, T>,
    ) -> Result<Updated<T>> {
        // A command that changes nothing must not leave a directory, a lock
        // file or an empty SQLite database where there was no database.
        // Only a location known to hold nothing counts; one that cannot
        // even be looked at goes to the backend, which reports why.
        if let Some(path) = self.local_path()
            && matches!(path.try_exists(), Ok(false))
        {
            let (tasks, value, changed) = apply(snapshot, change)?;
            if !changed {
                return Ok(Updated {
                    tasks,
                    value,
                    stored: snapshot_is_clean,
                });
            }
        }
        match self {
            Backend::File(b) => b.update(snapshot, snapshot_is_clean, change),
            #[cfg(feature = "backend-sqlite")]
            Backend::Sqlite(b) => b.update(snapshot, snapshot_is_clean, change),
            #[cfg(feature = "backend-http")]
            Backend::Http(b) => b.update(snapshot, snapshot_is_clean, change),
            #[cfg(feature = "backend-ssh")]
            Backend::Ssh(b) => b.update(snapshot, snapshot_is_clean, change),
        }
    }

    /// What this database holds once `tasks` are saved to it (see
    /// [`DbFormat::stored_form`](crate::codec::DbFormat::stored_form)).
    /// SQLite holds a list as it is; what a server holds, it says itself
    /// (see `HttpBackend::save_held`).
    pub fn stored_form(&self, tasks: &[Task]) -> Vec<Task> {
        match self {
            Backend::File(b) => b.format().stored_form(tasks),
            #[cfg(feature = "backend-sqlite")]
            Backend::Sqlite(_) => tasks.to_vec(),
            #[cfg(feature = "backend-http")]
            Backend::Http(_) => tasks.to_vec(),
            #[cfg(feature = "backend-ssh")]
            Backend::Ssh(b) => b.format().stored_form(tasks),
        }
    }

    /// Where the database lives, for messages and logs.
    pub fn describe(&self) -> String {
        match self {
            Backend::File(b) => b.path().display().to_string(),
            #[cfg(feature = "backend-sqlite")]
            Backend::Sqlite(b) => b.path().display().to_string(),
            #[cfg(feature = "backend-http")]
            Backend::Http(b) => b.describe(),
            #[cfg(feature = "backend-ssh")]
            Backend::Ssh(b) => b.describe(),
        }
    }

    /// The database file path for local backends; `None` for remote ones.
    pub fn local_path(&self) -> Option<&Path> {
        match self {
            Backend::File(b) => Some(b.path()),
            #[cfg(feature = "backend-sqlite")]
            Backend::Sqlite(b) => Some(b.path()),
            #[cfg(any(feature = "backend-http", feature = "backend-ssh"))]
            _ => None,
        }
    }

    /// Reads the `.backup` sibling the strict way (see the backends'
    /// `load_backup`): the file is not modified, and one that is not a task
    /// database is an error rather than "zero tasks".
    fn load_backup(&self, path: PathBuf, purpose: BackupFor) -> Result<BackupContent> {
        match self {
            Backend::File(_) => {
                let (tasks, raw) = file::FileBackend::new(path)?.load_backup(purpose)?;
                Ok(BackupContent {
                    tasks,
                    raw: Some(raw.into_bytes()),
                })
            }
            #[cfg(feature = "backend-sqlite")]
            Backend::Sqlite(_) => {
                let backup = sqlite::SqliteBackend::new(path);
                let tasks = match purpose {
                    BackupFor::Restoring => backup.load_backup()?,
                    BackupFor::Comparing => backup.peek_backup()?,
                };
                Ok(BackupContent { tasks, raw: None })
            }
            #[cfg(any(feature = "backend-http", feature = "backend-ssh"))]
            _ => bail!("remote databases have no local backup"),
        }
    }

    /// The database file, for a command that needs one on this machine. A
    /// remote database is an error: both kinds do keep a `.backup`, and it
    /// says where, instead of sending the user to look for a copy that may
    /// not exist here; `over_ssh` and `over_http` say what to do there.
    fn local_file(&self, command: &str, over_ssh: &str, over_http: &str) -> Result<&Path> {
        if let Some(path) = self.local_path() {
            return Ok(path);
        }
        #[cfg(feature = "backend-ssh")]
        if let Backend::Ssh(b) = self {
            bail!(
                "`rusk {command}` needs a local database; the database is at {} — \
                 the previous content is kept on the remote as '{}.backup', {over_ssh}",
                self.describe(),
                b.remote_path()
            );
        }
        let _ = over_ssh;
        bail!(
            "`rusk {command}` needs a local database; the database is at {} — \
             `rusk serve` keeps the backup next to the database it serves, {over_http}",
            self.describe()
        );
    }

    /// The database and its `.backup` side by side, for `rusk last`; `None`
    /// when there is no database yet. Local backends only. Nothing is
    /// restored or written, and nothing is locked for it.
    pub(crate) fn last_save(&self) -> Result<Option<LastSave>> {
        let db_path = self.local_file("last", "run `rusk last` there", "run `rusk last` on that machine")?;
        if !exists(db_path, "database file")? {
            return Ok(None);
        }
        let backup_path = aux_path(db_path, "backup");
        // Before anything is opened: SQLite may tidy up its files on the way.
        let at = self.changed_at(db_path);
        let saved = modified(&backup_path);
        // The backup first: a save in between replaces both, and then this
        // tells its changes together with those of the save before. The other
        // way round it would find the two equal. (They are, for the moment
        // between the two writes of a save, and after one that failed there.)
        let before = match exists(&backup_path, "backup") {
            Ok(false) => PreviousState::NoBackup,
            there => match there.and_then(|_| self.peek_backup(backup_path)) {
                Ok(tasks) => PreviousState::Backup {
                    tasks,
                    saved,
                    same_save: crate::config::config().backup
                        && at.zip(saved).is_some_and(|(at, saved)| are_one_save(at, saved)),
                },
                Err(error) => {
                    let cause = format!("{error:#}");
                    PreviousState::Unreadable(cause.lines().next().unwrap_or_default().to_string())
                }
            },
        };
        let tasks = match self {
            #[cfg(feature = "backend-sqlite")]
            Backend::Sqlite(b) => b.peek()?,
            _ => self.load()?,
        };
        Ok(Some(LastSave { at, tasks, before }))
    }

    /// The tasks of the `.backup` for `rusk last`. One of no bytes is none,
    /// as for `rusk restore`.
    fn peek_backup(&self, path: PathBuf) -> Result<Vec<Task>> {
        if is_zero_length(&path) {
            bail!("the file '{}' is empty (zero bytes)", path.display());
        }
        Ok(self.load_backup(path, BackupFor::Comparing)?.tasks)
    }

    /// When the database changed last. What SQLite has committed may be in
    /// the `-wal` beside the file only.
    fn changed_at(&self, db_path: &Path) -> Option<SystemTime> {
        let file = modified(db_path);
        #[cfg(feature = "backend-sqlite")]
        if let Backend::Sqlite(_) = self {
            return file.max(sqlite::filled_wal(db_path).and_then(|wal| modified(&wal)));
        }
        file
    }

    /// Replaces the database with its `.backup` sibling and returns the
    /// restored tasks. Local backends only.
    ///
    /// Nothing is lost at any step, whatever fails or crashes in between:
    /// the backup is validated without being modified; the current database
    /// file is first copied byte for byte to a `.before_restore` name that
    /// never overwrites an earlier copy; only then is the database replaced
    /// — a file atomically by the very bytes of the backup (and, with
    /// `git_backend`, as a commit of its own), SQLite inside a transaction.
    /// The `.backup` itself is left as it is.
    pub fn restore_from_backup(&self) -> Result<Vec<Task>> {
        let db_path =
            self.local_file("restore", "copy it over the database there", "restore it on that machine")?;
        let backup_path = aux_path(db_path, "backup");
        // "Not there" and "cannot be looked at" are different answers: an
        // unreadable directory must not be reported as a missing backup.
        if !exists(&backup_path, "backup")? {
            bail!("No backup file found at '{}'", backup_path.display());
        }
        // Writers stay out from the look at the current database to its
        // replacement: what gets replaced is exactly what was kept as
        // `.before_restore`. (SQLite guards its own write, see `sqlite`.)
        let mut lock = match self {
            Backend::File(b) => Some(b.lock().context("Failed to restore from backup")?),
            #[cfg(any(
                feature = "backend-sqlite",
                feature = "backend-http",
                feature = "backend-ssh"
            ))]
            _ => None,
        };

        // rusk never writes a zero-length backup (see `refresh_backup`), and
        // for the formats whose empty database is an empty file it could
        // not be told from the leftover of an interrupted copy.
        if is_zero_length(&backup_path) {
            bail!(
                "The backup file '{}' is empty (zero bytes); there is nothing to restore from",
                backup_path.display()
            );
        }
        // Nothing has been touched yet, and the report says so (REVIEW
        // №101): the cause first, like the other refusals of a restore.
        let backup = self.load_backup(backup_path.clone(), BackupFor::Restoring).map_err(|e| {
            anyhow::anyhow!("{e:#}; nothing was restored, the database is unchanged")
        })?;
        let saved = modified(&backup_path);
        let backup_label = match saved {
            Some(time) => format!("{} (saved {})", backup_path.display(), local_time(time)),
            None => backup_path.display().to_string(),
        };

        let mut kept_now: Option<PathBuf> = None;
        // Set when a file SQLite rejects was emptied to make room: from
        // then on the kept copy is the only one.
        #[cfg_attr(not(feature = "backend-sqlite"), allow(unused_mut))]
        let mut emptied = false;
        if exists(db_path, "database file")? {
            let current = match (self, &lock) {
                (Backend::File(b), Some(turn)) => b.load_in_turn(turn),
                _ => self.load(),
            };
            if self.holds_the_backup_already(db_path, &backup_path, &backup, &current) {
                crate::outln!(
                    "The database already matches the backup ({} tasks); nothing to restore",
                    backup.tasks.len()
                )?;
                crate::outln!("Backup file: {backup_label}")?;
                return Ok(backup.tasks);
            }
            if let Some(warning) = stale_backup_warning(saved, modified(db_path)) {
                warn_yellow(&warning);
            }

            // Keep a copy of whatever is about to be replaced. A database
            // that no longer parses matters most: its raw bytes may still
            // hold tasks the backup does not have. SQLite copies a file it
            // can read itself, like its `.backup`.
            let kept = self.engine_copy(&current).and_then(|image| {
                let kept = keep_before_restore(db_path, image.as_deref())?;
                Ok((kept, image.is_none()))
            });
            let (kept, raw) = kept.map_err(|e| {
                anyhow::anyhow!(
                    "Failed to keep a copy of the current database ({e:#}); nothing was restored"
                )
            })?;
            kept_now = Some(kept.clone());
            match &current {
                // Said on the way, and the way goes on whether or not
                // anybody reads it: an output that fails must not leave a
                // restore half done.
                Ok(_) => {
                    crate::outln!("Current database backed up to: {}", kept.display()).ok();
                }
                // Why, in one line: a damaged file is not the only reason,
                // and the full report ends in advice to do what is being
                // done.
                Err(error) => {
                    crate::outln!(
                        "Current database cannot be read ({}); {} saved to: {}",
                        first_line_of(error),
                        if raw { "raw copy" } else { "a copy" },
                        kept.display()
                    )
                    .ok();
                }
            }
            #[cfg(feature = "backend-sqlite")]
            if let (Backend::Sqlite(b), Err(error)) = (self, &current) {
                emptied = b.reset_if_rejected_by_sqlite(error, &kept)?;
            }
        }

        let replaced = match (self, &backup.raw, &mut lock) {
            (Backend::File(b), Some(raw), Some(lock)) => {
                b.write_raw(lock, raw, backup.tasks.len(), Change::Restore)
            }
            _ => self.write(&backup.tasks, Change::Restore),
        };
        if let Err(e) = replaced {
            // Refused before anything was written (another process got in
            // after the copy was taken, or holds the database locked): the
            // database still holds all the copy does, and keeping it would
            // stack up one more with every retry.
            if !emptied
                && self.untouched_by(&e)
                && let Some(kept) = &kept_now
                && std::fs::remove_file(kept).is_ok()
            {
                // Its path has just been printed.
                crate::outln!("The database was not touched; the copy was removed again").ok();
            }
            return Err(e.context("Failed to restore from backup"));
        }

        crate::outln!(
            "Successfully restored {} tasks from backup",
            backup.tasks.len()
        )?;
        crate::outln!("Backup file: {backup_label}")?;

        Ok(backup.tasks)
    }

    /// The copy of the database its engine makes, where it makes one: SQLite
    /// for a file it can read (see [`refresh_backup_from_image`] and
    /// `SqliteBackend::image`), whether or not rusk could make tasks of its
    /// rows. `None` where the bytes of the file are the copy to keep: file
    /// databases, and a file SQLite rejects.
    fn engine_copy(&self, current: &Result<Vec<Task>>) -> Result<Option<Vec<u8>>> {
        match (self, current) {
            #[cfg(feature = "backend-sqlite")]
            (Backend::Sqlite(_), Err(error)) if sqlite::rejected(error) => Ok(None),
            #[cfg(feature = "backend-sqlite")]
            (Backend::Sqlite(b), _) => b.image(),
            _ => Ok(None),
        }
    }

    /// Whether a failed write is known to have left the database as it was:
    /// refused as stale, or over before anything was written — or, for
    /// SQLite, any failure at all, its write being one transaction.
    fn untouched_by(&self, error: &anyhow::Error) -> bool {
        match self {
            #[cfg(feature = "backend-sqlite")]
            Backend::Sqlite(_) => true,
            _ => error.is::<StaleDatabase>() || error.is::<NotBegun>(),
        }
    }

    /// A file database is restored byte for byte, so it matches when the
    /// bytes do. The bytes of a SQLite file say little (they differ after
    /// every save, and with a WAL they are not even the whole database):
    /// there the tasks are compared.
    fn holds_the_backup_already(
        &self,
        db_path: &Path,
        backup_path: &Path,
        backup: &BackupContent,
        current: &Result<Vec<Task>>,
    ) -> bool {
        if backup.raw.is_some() {
            same_content(db_path, backup_path)
        } else {
            current.as_ref().is_ok_and(|tasks| *tasks == backup.tasks)
        }
    }
}

/// A validated `.backup`: its tasks and, for file databases, the exact
/// bytes they were decoded from.
struct BackupContent {
    tasks: Vec<Task>,
    raw: Option<Vec<u8>>,
}

/// The database beside the state its last save replaced (see
/// [`Backend::last_save`]).
#[derive(Debug)]
pub(crate) struct LastSave {
    /// When the database changed last, where the filesystem says it.
    pub(crate) at: Option<SystemTime>,
    pub(crate) tasks: Vec<Task>,
    pub(crate) before: PreviousState,
}

/// What the `.backup` tells of the state before the last save.
#[derive(Debug)]
pub(crate) enum PreviousState {
    NoBackup,
    /// Why it cannot be read, in one line.
    Unreadable(String),
    Backup {
        tasks: Vec<Task>,
        saved: Option<SystemTime>,
        /// Made by the save that made the database what it is; otherwise the
        /// database has changed since, no telling how often.
        same_save: bool,
    },
}

/// Copies the current database — its bytes, or `image` when there is one —
/// to `<db>.before_restore`, or to the first free `<db>.before_restore.N`:
/// a second `rusk restore` must not destroy the state the first one saved.
fn keep_before_restore(db_path: &Path, image: Option<&[u8]>) -> std::io::Result<PathBuf> {
    const MAX_COPIES: u32 = 10_000;
    let base = aux_path(db_path, "before_restore");
    for n in 0..MAX_COPIES {
        let candidate = if n == 0 {
            base.clone()
        } else {
            aux_path(&base, &n.to_string())
        };
        let written = match image {
            Some(image) => atomic::write_new_file_like(&candidate, image, db_path),
            None => atomic::copy_to_new_file(db_path, &candidate),
        };
        match written {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!(
            "{MAX_COPIES} copies named '{}' already exist; remove the old ones",
            base.display()
        ),
    ))
}

/// Whether there is a file at `path` — asked so that "no" really means
/// "nothing is there". `Path::exists` answers no to a directory nobody may
/// look into and to an I/O error alike, and a database that cannot be
/// reached is not a database that is gone. Nor is a symbolic link whose
/// target is gone: `try_exists` follows the link and reports the target,
/// while the link itself is there and a save would replace it. `what` the
/// file is, "database file" or "backup", is for the message about such a link.
fn exists(path: &Path, what: &str) -> Result<bool> {
    let there = path
        .try_exists()
        .with_context(|| format!("Failed to look at '{}'", path.display()))?;
    if !there && std::fs::symlink_metadata(path).is_ok() {
        return Err(dangling_link(path, what));
    }
    Ok(there)
}

/// One wording for the link that points nowhere, wherever it turns up.
pub(crate) fn dangling_link(path: &Path, what: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "The {what} '{}' is a symbolic link that points to nothing \
         (is the target's filesystem mounted?)",
        path.display()
    )
}

/// True when both files are readable and byte-identical.
fn same_content(a: &Path, b: &Path) -> bool {
    let same_size = match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.len() == b.len(),
        _ => false,
    };
    same_size
        && match (std::fs::read(a), std::fs::read(b)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
}

/// When the file was written last, if that can be told: some filesystems
/// keep a time that is in no calendar (`touch -d @99999999999999`).
fn modified(path: &Path) -> Option<SystemTime> {
    const SOME_MILLENNIA: Duration = Duration::from_secs(5_000 * 365 * 86_400);
    let time = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    let from_1970 = time.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_else(|e| e.duration());
    (from_1970 < SOME_MILLENNIA).then_some(time)
}

/// A device or a FIFO counts: it has no length, and must not be read as a
/// backup. A directory, which some filesystems give none either, is for the
/// read to report.
fn is_zero_length(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.len() == 0 && !meta.is_dir())
}

/// A date and time as the messages about a database and its backup give it.
pub(crate) fn local_time(time: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(time)
        .format("%d-%m-%Y %H:%M")
        .to_string()
}

/// How long ago `time` was, in words. Nothing for a time still to come: a
/// clock that was set back, a file from another machine.
pub(crate) fn ago(time: SystemTime) -> Option<String> {
    age(time, SystemTime::now())
}

fn age(time: SystemTime, now: SystemTime) -> Option<String> {
    let age = now.duration_since(time).ok()?;
    Some(match age.as_secs() {
        0 => "just now".to_string(),
        _ => format!("{} ago", describe_duration(age)),
    })
}

/// Whether the database and its `.backup`, by their times, are of one save:
/// it refreshes the backup moments before it replaces the database. The
/// limit is short, for the two mistakes are not alike. Two saves taken for
/// one make `rusk last` tell of the last save what the one before it did; a
/// save on a slow disk taken for two makes it name the time of the backup,
/// and that is right in any case.
fn are_one_save(database: SystemTime, backup: SystemTime) -> bool {
    const APART: Duration = Duration::from_secs(5);
    database.duration_since(backup).unwrap_or_else(|e| e.duration()) <= APART
}

/// A save refreshes `.backup` moments before it replaces the database, so
/// the two are normally the same age. A backup that is clearly older means
/// the database was changed without it being refreshed (`backup = false`,
/// a hand edit): restoring goes back further than "one save".
fn stale_backup_warning(backup: Option<SystemTime>, database: Option<SystemTime>) -> Option<String> {
    const SAME_SAVE: Duration = Duration::from_secs(60);
    let backups_disabled = !crate::config::config().backup;
    let saved = backup.map(local_time);
    let lag = match (backup, database) {
        (Some(backup), Some(database)) => database.duration_since(backup).ok(),
        _ => None,
    }
    .filter(|lag| *lag > SAME_SAVE);

    match (backups_disabled, lag) {
        (false, None) => None,
        (true, _) => Some(format!(
            "Warning: backups are disabled (`backup = false`), so this one is not refreshed \
             on save{}; changes made since then are not in it",
            saved.map(|s| format!(": it was saved {s}")).unwrap_or_default()
        )),
        (false, Some(lag)) => Some(format!(
            "Warning: the backup is {} older than the database{}; \
             changes made since then are not in it",
            describe_duration(lag),
            saved.map(|s| format!(" (saved {s})")).unwrap_or_default()
        )),
    }
}

fn describe_duration(duration: Duration) -> String {
    let secs = duration.as_secs();
    let (count, unit) = match secs {
        0..120 => (secs, "second"),
        120..7_200 => (secs / 60, "minute"),
        7_200..172_800 => (secs / 3_600, "hour"),
        _ => (secs / 86_400, "day"),
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

/// Auxiliary sibling of the database file: the suffix is appended to the
/// whole name — `tasks.json` + `backup` → `tasks.json.backup`, `tasks.csv`
/// → `tasks.csv.backup` — so the base format stays recognizable, and an
/// extensionless `tasks` gets `tasks.backup` instead of sharing the
/// siblings of a `tasks.json` next to it.
pub(crate) fn aux_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".");
    name.push(suffix);
    PathBuf::from(name)
}

/// What `candidate` is to the database file `db`, when it is the database
/// itself or one of the files rusk and SQLite keep beside it (`.backup`,
/// `.sync`, …) — under any name for it: a relative path, a detour through
/// `..`, a symbolic or hard link. `rusk gen -o` writes a page, and over one
/// of those it would replace it without a backup.
pub fn database_file_role(db: &Path, candidate: &Path) -> Option<&'static str> {
    let target = real_path(candidate)?;
    // The database under a name of its own.
    if let (Ok(a), Ok(b)) = (std::fs::metadata(&target), std::fs::metadata(db))
        && same_file(&a, &b)
    {
        return Some("the database");
    }
    // Its siblings go beside the path it is named by, and beside the file
    // a link names.
    let bases = [named_path(db), real_path(db)];
    bases.into_iter().flatten().find_map(|base| {
        if target.parent() != base.parent() {
            return None;
        }
        let rest = target.file_name()?.to_str()?.strip_prefix(base.file_name()?.to_str()?)?;
        match rest {
            "" => Some("the database"),
            ".backup" => Some("the database's backup"),
            ".sync" => Some("the database's sync state"),
            ".lock" => Some("the database's lock file"),
            "-journal" | "-wal" | "-shm" => Some("a file SQLite keeps beside the database"),
            ".before_restore" => Some("a copy `rusk restore` kept"),
            _ => match rest.strip_prefix(".before_restore.") {
                Some(n) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
                    Some("a copy `rusk restore` kept")
                }
                _ => None,
            },
        }
    })
}

/// The file `path` names wherever links and `..` lead, whether or not it
/// exists yet.
fn real_path(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok().or_else(|| named_path(path))
}

/// `path` with its directory resolved and its own name as it is: a link
/// stays the link.
fn named_path(path: &Path) -> Option<PathBuf> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    Some(std::fs::canonicalize(dir).ok()?.join(path.file_name()?))
}

#[cfg(unix)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

/// Without device and inode numbers only the names tell (see
/// [`database_file_role`]).
#[cfg(not(unix))]
fn same_file(_: &std::fs::Metadata, _: &std::fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `rusk restore` quotes what is wrong with the database it replaces: a
    /// cell of it could set the window title.
    #[test]
    fn what_an_error_says_first_is_text_only() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tasks.csv");
        std::fs::write(&db, "id,text,date,done,priority\n1,one,\x1b]0;OWNED\x07x,false,false\n").unwrap();
        let error = Backend::parse(db.to_str().unwrap()).unwrap().load().unwrap_err();
        assert!(format!("{error:#}").contains('\x1b'), "{error:#}");
        let quoted = first_line_of(&error);
        assert!(quoted.contains(r"\x1b]0;OWNED\x07x") && !quoted.contains(char::is_control), "{quoted}");
        assert_eq!(first_line_of(&anyhow::anyhow!("no such file.\nTry this")), "no such file");
    }

    #[test]
    fn the_files_of_a_database_are_known_by_any_name() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tasks.json");
        std::fs::write(&db, "[]").unwrap();
        let role = |name: &str| database_file_role(&db, &dir.path().join(name));
        assert_eq!(role("tasks.json"), Some("the database"));
        assert_eq!(role("tasks.json.backup"), Some("the database's backup"));
        assert_eq!(role("tasks.json.sync"), Some("the database's sync state"));
        assert_eq!(role("tasks.json.before_restore.2"), Some("a copy `rusk restore` kept"));
        assert_eq!(role("tasks.json.before_restore_notes.html"), None);
        assert_eq!(role("tasks.json.before_restore."), None);
        // Windows resolves `..` by the name alone, a missing directory too.
        #[cfg(unix)]
        assert_eq!(role("sub/../tasks.json"), None, "no such directory");
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        assert_eq!(role("sub/../tasks.json"), Some("the database"));
        assert_eq!(role("tasks.json.html"), None);
        assert_eq!(role("index.html"), None);
        assert_eq!(role("sub/tasks.json"), None);
        #[cfg(unix)]
        {
            std::fs::hard_link(&db, dir.path().join("hard.html")).unwrap();
            assert_eq!(role("hard.html"), Some("the database"));
            // A database named through a link keeps its siblings beside
            // the link and beside the file.
            let linked = dir.path().join("sub").join("link.json");
            std::os::unix::fs::symlink(&db, &linked).unwrap();
            let role = |path: &Path| database_file_role(&linked, path);
            assert_eq!(role(&dir.path().join("sub/link.json.backup")), Some("the database's backup"));
            assert_eq!(role(&dir.path().join("tasks.json.backup")), Some("the database's backup"));
        }
    }

    #[test]
    fn local_paths_stay_local() {
        let b = Backend::parse("/tmp/some/tasks.json").unwrap();
        assert!(matches!(b, Backend::File(_)));
        assert_eq!(b.local_path(), Some(Path::new("/tmp/some/tasks.json")));

        // A trailing slash means a directory: tasks.json is appended.
        let b = Backend::parse("/tmp/some/dir/").unwrap();
        assert_eq!(b.describe(), "/tmp/some/dir/tasks.json");
    }

    #[test]
    fn the_last_extension_selects_sqlite() {
        for name in ["/a/tasks.db", "/a/t.SQLite", "/a/t.sqlite3", "/a/tasks.db.before_restore.2"] {
            assert!(is_sqlite_path(Path::new(name)), "{name}");
        }
        for name in ["/a/tasks.db.json", "/a/tasks.dbx", "/a/db", "/a/tasks.sqlite.md"] {
            assert!(!is_sqlite_path(Path::new(name)), "{name}");
        }
    }

    /// `rusk last` and `rusk restore` say where a remote database keeps its
    /// backup, each in its own name, and contact nobody for it.
    #[cfg(all(feature = "backend-ssh", feature = "backend-http"))]
    #[test]
    fn the_backup_of_a_remote_database_is_there() {
        for (location, kept) in [
            ("alex@vps:/srv/tasks.json", "kept on the remote as '/srv/tasks.json.backup'"),
            ("https://tasks.example.com", "`rusk serve` keeps the backup"),
        ] {
            let b = Backend::parse(location).unwrap();
            for (command, error) in [
                ("last", b.last_save().map(|_| ()).unwrap_err()),
                ("restore", b.restore_from_backup().map(|_| ()).unwrap_err()),
            ] {
                let error = error.to_string();
                let start = format!("`rusk {command}` needs a local database; the database is at {location} — ");
                assert!(error.starts_with(&start) && error.contains(kept), "{error}");
            }
        }
    }

    /// Reading the two for `rusk last` leaves both as they are: no `-wal` or
    /// `-shm` beside a backup in WAL mode, and what a crash left in the WAL of
    /// the database stays there, with its time, which is the last change's.
    #[cfg(feature = "backend-sqlite")]
    #[test]
    fn looking_at_the_last_save_moves_no_wal() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tasks.db");
        let backend = Backend::from_local_path(db.clone()).unwrap();
        let task = |id, text: &str| Task {
            id,
            text: text.into(),
            date: None,
            done: false,
            done_on: None,
            priority: false,
            after: Vec::new(),
        };
        assert!(backend.last_save().unwrap().is_none());
        backend.save(&[task(1, "one")]).unwrap();
        assert!(matches!(backend.last_save().unwrap().unwrap().before, PreviousState::NoBackup));
        backend.save(&[task(1, "one"), task(2, "two")]).unwrap();
        drop(backend);

        let wal_mode = |path: &Path| {
            let conn = rusqlite::Connection::open(path).unwrap();
            conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;").unwrap();
            conn
        };
        drop(wal_mode(&aux_path(&db, "backup")));
        let conn = wal_mode(&db);
        conn.execute("UPDATE tasks SET text = 'three' WHERE id = 2", []).unwrap();
        // Copied while the connection lives: closing it empties the WAL.
        let left = dir.path().join("left.db");
        for (from, to) in [("tasks.db", "left.db"), ("tasks.db-wal", "left.db-wal"), ("tasks.db.backup", "left.db.backup")] {
            std::fs::copy(dir.path().join(from), dir.path().join(to)).unwrap();
        }
        let long_ago = SystemTime::now() - Duration::from_secs(3 * 86_400);
        let committed = long_ago + Duration::from_secs(3_600);
        let set_modified = |name: &str, time| {
            std::fs::File::options().write(true).open(dir.path().join(name)).unwrap().set_modified(time).unwrap();
        };
        set_modified("left.db", long_ago);
        set_modified("left.db-wal", committed);

        for _ in 0..2 {
            let last = Backend::from_local_path(left.clone()).unwrap().last_save().unwrap().unwrap();
            assert_eq!(last.at.map(local_time), Some(local_time(committed)));
            assert_eq!(last.tasks, [task(1, "one"), task(2, "three")]);
            let PreviousState::Backup { tasks, same_save: false, .. } = last.before else {
                panic!("{:?}", last.before);
            };
            assert_eq!(tasks, [task(1, "one")]);
            for sidecar in ["left.db.backup-wal", "left.db.backup-shm", "left.db.backup-journal"] {
                assert!(!dir.path().join(sidecar).exists(), "{sidecar}");
            }
        }

        // Nor when the tasks cannot be read.
        conn.execute("UPDATE tasks SET date = 'no day' WHERE id = 2", []).unwrap();
        for (from, to) in [("tasks.db", "left.db"), ("tasks.db-wal", "left.db-wal")] {
            std::fs::copy(dir.path().join(from), dir.path().join(to)).unwrap();
        }
        set_modified("left.db", long_ago);
        set_modified("left.db-wal", committed);
        for _ in 0..2 {
            let error = Backend::from_local_path(left.clone()).unwrap().last_save().map(|_| ()).unwrap_err();
            assert!(format!("{error:#}").contains("no day"), "{error:#}");
            let times = [&left, &dir.path().join("left.db-wal")].map(|path| modified(path).map(local_time));
            assert_eq!(times, [long_ago, committed].map(|time| Some(local_time(time))));
        }
    }

    /// The state between the two saves is compared with, not the one before.
    /// (Markdown, todo.txt and NDJSON have nothing to copy for an empty list,
    /// see `refresh_backup`.)
    #[test]
    fn the_save_after_an_emptied_list_is_told_alone() {
        let dir = tempfile::tempdir().unwrap();
        let names = [
            Some("tasks.json"),
            Some("tasks.csv"),
            cfg!(feature = "fmt-ics").then_some("tasks.ics"),
            cfg!(feature = "backend-sqlite").then_some("tasks.db"),
        ];
        for name in names.into_iter().flatten() {
            let backend = Backend::from_local_path(dir.path().join(name)).unwrap();
            let task = Task {
                id: 1,
                text: "one".into(),
                date: None,
                done: false,
                done_on: None,
                priority: false,
                after: Vec::new(),
            };
            for tasks in [&[task.clone()][..], &[], &[Task { text: "new".into(), ..task.clone() }]] {
                backend.save(tasks).unwrap();
            }
            let PreviousState::Backup { tasks, .. } = backend.last_save().unwrap().unwrap().before else {
                panic!("{name}");
            };
            assert_eq!(tasks, [], "{name}");
        }
    }

    /// `rusk last` and `rusk restore` panicked on it.
    #[test]
    fn a_time_that_is_in_no_calendar_is_not_told() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        std::fs::write(&path, "[]").unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        for seconds in [99_999_999_999_999, 8_300_000_000_000, i64::MAX as u64] {
            let Some(time) = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds)) else {
                continue;
            };
            // Some filesystems refuse it, others keep the nearest they have.
            let kept = file.set_modified(time).is_ok() && file.metadata().unwrap().modified().unwrap() == time;
            let told = modified(&path).map(local_time);
            assert!(!kept || told.is_none(), "{told:?}");
        }
    }

    /// Where an empty list is an empty file, the backup stays that of the
    /// save before: seconds later it is no longer taken for that of the last
    /// one.
    #[test]
    fn a_backup_from_before_an_emptied_list_is_told_by_its_time() {
        let dir = tempfile::tempdir().unwrap();
        let names = [
            cfg!(feature = "fmt-markdown").then_some("tasks.md"),
            cfg!(feature = "fmt-todotxt").then_some("tasks.txt"),
            cfg!(feature = "fmt-ndjson").then_some("tasks.ndjson"),
        ];
        for name in names.into_iter().flatten() {
            let path = dir.path().join(name);
            let backend = Backend::from_local_path(path.clone()).unwrap();
            let task = |text: &str| Task {
                id: 1,
                text: text.into(),
                date: None,
                done: false,
                done_on: None,
                priority: false,
                after: Vec::new(),
            };
            backend.save(&[task("one")]).unwrap();
            backend.save(&[]).unwrap();
            let emptied = SystemTime::now() - Duration::from_secs(10);
            let backup = std::fs::File::options().write(true).open(aux_path(&path, "backup")).unwrap();
            backup.set_modified(emptied).unwrap();
            backend.save(&[task("new")]).unwrap();
            let PreviousState::Backup { tasks, same_save: false, saved } = backend.last_save().unwrap().unwrap().before
            else {
                panic!("{name}");
            };
            assert_eq!((tasks, saved.map(local_time)), (vec![task("one")], Some(local_time(emptied))), "{name}");
        }
    }

    #[cfg(feature = "backend-ssh")]
    #[test]
    fn ssh_location() {
        let b = Backend::parse("alex@vps:/srv/tasks/tasks.md");
        #[cfg(feature = "fmt-markdown")]
        {
            let b = b.unwrap();
            assert!(matches!(b, Backend::Ssh(_)));
            assert_eq!(b.describe(), "alex@vps:/srv/tasks/tasks.md");
            assert_eq!(b.local_path(), None);
        }
        #[cfg(not(feature = "fmt-markdown"))]
        assert!(b.is_err());
    }

    #[cfg(feature = "backend-http")]
    #[test]
    fn http_location() {
        let b = Backend::parse("https://tasks.example.com/").unwrap();
        assert!(matches!(b, Backend::Http(_)));
        assert_eq!(b.describe(), "https://tasks.example.com");
        assert_eq!(b.local_path(), None);
    }

    #[cfg(feature = "backend-sqlite")]
    #[test]
    fn sqlite_location() {
        for name in ["/a/tasks.db", "/a/tasks.sqlite", "/a/Tasks.SQLITE3"] {
            let b = Backend::parse(name).unwrap();
            assert!(matches!(b, Backend::Sqlite(_)), "{name}");
        }
    }

    #[cfg(not(feature = "backend-sqlite"))]
    #[test]
    fn sqlite_location_errors_without_the_feature() {
        let err = Backend::parse("/a/tasks.db").unwrap_err().to_string();
        assert!(err.contains("backend-sqlite"), "{err}");
    }

    #[test]
    fn aux_paths_keep_the_base_extension() {
        assert_eq!(
            aux_path(Path::new("/a/tasks.csv"), "backup"),
            PathBuf::from("/a/tasks.csv.backup")
        );
        assert_eq!(
            aux_path(Path::new("/a/tasks.json"), "sync"),
            PathBuf::from("/a/tasks.json.sync")
        );
        // No extension: no borrowed `json`, so `tasks` and `tasks.json` in
        // one directory never share a sibling.
        assert_eq!(
            aux_path(Path::new("/a/tasks"), "backup"),
            PathBuf::from("/a/tasks.backup")
        );
        assert_eq!(
            aux_path(Path::new("/a/tasks.json.before_restore"), "2"),
            PathBuf::from("/a/tasks.json.before_restore.2")
        );
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(describe_duration(Duration::from_secs(1)), "1 second");
        assert_eq!(describe_duration(Duration::from_secs(90)), "90 seconds");
        assert_eq!(describe_duration(Duration::from_secs(3_600)), "60 minutes");
        assert_eq!(describe_duration(Duration::from_secs(7_200)), "2 hours");
        assert_eq!(describe_duration(Duration::from_secs(86_400 * 3)), "3 days");
    }

    #[test]
    fn an_age_is_told_of_the_past_only() {
        let now = SystemTime::now();
        assert_eq!(age(now, now).as_deref(), Some("just now"));
        assert_eq!(age(now - Duration::from_secs(1), now).as_deref(), Some("1 second ago"));
        assert_eq!(age(now - Duration::from_secs(119), now).as_deref(), Some("119 seconds ago"));
        assert_eq!(age(now - Duration::from_secs(120), now).as_deref(), Some("2 minutes ago"));
        assert_eq!(age(now + Duration::from_secs(1), now), None);
    }

    #[test]
    fn a_backup_as_old_as_the_database_is_not_stale() {
        let now = SystemTime::now();
        let earlier = |secs| now - Duration::from_secs(secs);
        assert_eq!(stale_backup_warning(Some(earlier(5)), Some(now)), None);
        assert_eq!(stale_backup_warning(None, Some(now)), None);
        // A backup newer than the database (hand-copied) is not stale either.
        assert_eq!(stale_backup_warning(Some(now), Some(earlier(600))), None);

        let warning = stale_backup_warning(Some(earlier(3 * 86_400)), Some(now)).unwrap();
        assert!(warning.contains("3 days older"), "{warning}");
    }
}
