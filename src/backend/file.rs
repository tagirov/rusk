//! The default backend: a local file, whole database per save, replaced
//! atomically (see [`crate::atomic`]: unique temp sibling, fsync, rename;
//! mode, owner and a symlinked database path survive the save). The file
//! extension picks the format (see [`crate::codec`]). With the
//! `backend-git` feature and `git_backend = true` every save is also
//! committed to a git repository in the database directory.
//!
//! Writers never overwrite each other's work. They go one at a time
//! ([`crate::lock`]), and each compares the file with what this backend
//! last read or wrote ([`Seen`]) before it replaces it: a plain [`save`] of
//! a list based on older content is refused, an [`update`] reads the file
//! again and applies its change to that.
//!
//! [`save`]: FileBackend::save
//! [`update`]: FileBackend::update

use super::{BackupFor, ChangeFn, NotBegun, StaleDatabase, Updated, warn_yellow};
use crate::atomic::{self, Replaced};
use crate::codec::DbFormat;
use crate::lock::{self, WriterLock};
use crate::model::Task;
use crate::revision::{Fingerprint, Seen};
use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// What is being read: decides how a file that does not parse is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    Database,
    /// The database at first sight. What makes no sense then is looked at
    /// again before anything is said about it, see [`FileBackend::read`].
    FirstLook,
    /// The `.backup` copy.
    Backup(BackupFor),
}

impl Reading {
    /// What the file is called in a message.
    fn what(self) -> &'static str {
        match self {
            Reading::Database | Reading::FirstLook => "database file",
            Reading::Backup(_) => "backup",
        }
    }
}

/// Why the database file is being written.
#[derive(Debug, Clone, Copy)]
pub(super) enum Change {
    /// A regular save.
    Update,
    /// `rusk restore` putting the `.backup` state back.
    Restore,
}

/// How often [`FileBackend::update`] starts over when the database keeps
/// changing under it. Other rusk processes keep out while it saves; this
/// is for programs that do not know of the arrangement, and for a save so
/// slow that the others went ahead of it.
const UPDATE_ATTEMPTS: u32 = 5;

#[derive(Debug)]
pub struct FileBackend {
    path: PathBuf,
    format: DbFormat,
    #[cfg(feature = "backend-git")]
    git: bool,
    /// What the last load, or our own last write, left at `path`.
    seen: Mutex<Seen>,
}

impl FileBackend {
    pub fn new(path: PathBuf) -> Result<Self> {
        let format = DbFormat::from_path(&path)?;
        Ok(Self {
            path,
            format,
            #[cfg(feature = "backend-git")]
            git: crate::config::config().git_backend,
            seen: Mutex::new(Seen::Unchecked),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn format(&self) -> DbFormat {
        self.format
    }

    fn seen(&self) -> Seen {
        *self.seen.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_seen(&self, seen: Seen) {
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = seen;
    }

    pub fn load(&self) -> Result<Vec<Task>> {
        Ok(self.read()?.tasks)
    }

    pub(super) fn read(&self) -> Result<super::Loaded> {
        let (tasks, seen) = if atomic::is_special_file(&self.path) {
            // What comes out of a device or a FIFO is there once.
            self.read_current()?
        } else {
            self.read_as(Reading::FirstLook).or_else(|_| self.read_again())?
        };
        self.set_seen(seen);
        Ok(super::Loaded {
            tasks,
            missing: seen == Seen::Missing,
        })
    }

    /// Reads a file that made no sense once more. One that is rewritten in
    /// place may have been read half-way: while a writer was at it, or after
    /// one was cut off. A turn among the writers ends both.
    fn read_again(&self) -> Result<(Vec<Task>, Seen)> {
        let _turn = if atomic::is_being_rewritten(&self.path) {
            Some(self.turn("read")?)
        } else {
            None
        };
        self.read_current()
    }

    /// [`load`](Self::load) for a writer whose turn it is: whatever the
    /// file holds, there is nobody to wait for but this very writer.
    pub(super) fn load_in_turn(&self, _turn: &WriterLock) -> Result<Vec<Task>> {
        let (tasks, seen) = self.read_current()?;
        self.set_seen(seen);
        Ok(tasks)
    }

    /// The tasks in the file right now, with the identity of the content
    /// they were decoded from.
    fn read_current(&self) -> Result<(Vec<Task>, Seen)> {
        self.read_as(Reading::Database)
    }

    fn read_as(&self, reading: Reading) -> Result<(Vec<Task>, Seen)> {
        let Some(data) = self.read_text(reading)? else {
            return Ok((Vec::new(), Seen::Missing));
        };
        let tasks = self.records(&data, reading)?;
        Ok((tasks, Seen::Content(Fingerprint::of(data.as_bytes()))))
    }

    /// The bytes of the database file, or `None` when there is no database
    /// file at all.
    ///
    /// Only "nothing exists at that path" is `None`. A file that exists but
    /// cannot be read — no permission on it or on its directory, a
    /// directory in its place, an I/O error — is an error, and so is a
    /// symbolic link pointing nowhere: read as an empty database, any of
    /// them would have the next save replace data that is still there.
    fn read_file(&self, reading: Reading) -> Result<Option<Vec<u8>>> {
        match fs::read(&self.path) {
            Ok(data) => Ok(Some(data)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match fs::symlink_metadata(&self.path) {
                    // Nothing there at all: the database is yet to be made.
                    Err(_) => Ok(None),
                    // The link is there, its target is not (an unmounted
                    // disk, a moved file). Saving through it would create
                    // the target — somewhere the user no longer means.
                    Ok(_) => Err(super::dangling_link(&self.path, reading.what())),
                }
            }
            Err(e) => Err(anyhow::Error::new(e).context(self.not_read(reading))),
        }
    }

    /// The file as text, or `None` when there is no file. Every format is
    /// text; bytes that are no UTF-8 are as unreadable as a damaged file.
    fn read_text(&self, reading: Reading) -> Result<Option<String>> {
        self.read_file(reading)?
            .map(|bytes| {
                String::from_utf8(bytes).map_err(|e| {
                    anyhow::anyhow!("not valid UTF-8: {}", e.utf8_error())
                        .context(self.not_read(reading))
                })
            })
            .transpose()
    }

    /// True when the file holds what `seen` stands for. A backend that never
    /// read it has nothing to compare with, and what is not a regular file
    /// has no content to compare: a device or a FIFO is written into as it
    /// is (a directory in that place fails the read before anything gets
    /// here).
    fn holds(&self, seen: Seen) -> Result<bool> {
        if seen == Seen::Unchecked {
            return Ok(true);
        }
        if atomic::is_special_file(&self.path) {
            return Ok(true);
        }
        // Exactly what `load` sees, errors included: a database that cannot
        // be read must not be replaced on the assumption that it is gone.
        let now = match self.read_file(Reading::Database)? {
            None => Seen::Missing,
            Some(data) => Seen::Content(Fingerprint::of(&data)),
        };
        Ok(now == seen)
    }

    /// Creates the database directory, takes the writer lock and waits until
    /// it is this writer's turn. Looking at the current content, deciding
    /// and replacing it all have to happen while the returned guard lives.
    pub(super) fn lock(&self) -> Result<WriterLock> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "Failed to create the directory '{}' for the database file",
                    parent.display()
                )
            })?;
        }
        self.turn("write")
    }

    /// `action` is what the turn is for, as in [`failed_to`](Self::failed_to).
    fn turn(&self, action: &str) -> Result<WriterLock> {
        let mut lock = lock::acquire(&self.path);
        match lock.claim() {
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                Err(NotBegun::because(&e, format!("{}: {e}", self.failed_to(action))))
            }
            // Any other reason why there is no turn to be had is for the
            // save to report: there may be nothing to save.
            _ => Ok(lock),
        }
    }

    /// Reads a `.backup` copy: the tasks plus the raw content they were
    /// decoded from. Stricter than [`load`]: a file that is not a task list
    /// at all decodes to zero tasks in the lenient formats, and must not
    /// replace a database.
    ///
    /// [`load`]: Self::load
    pub(super) fn load_backup(&self, purpose: BackupFor) -> Result<(Vec<Task>, String)> {
        let reading = Reading::Backup(purpose);
        let Some(data) = self.read_text(reading)? else {
            bail!("No backup file found at '{}'", self.path.display());
        };
        let tasks = self.records(&data, reading)?;
        Ok((tasks, data))
    }

    /// The tasks in `data`, made to follow the rules (see
    /// [`super::normalized`]). Content that decodes to no record at all
    /// without being an empty database of its format is something else than
    /// a task list — an empty file where the format writes `[]`, a page of
    /// prose, half a write that never finished: a warning for the database,
    /// a refusal for a backup. (Records that are no tasks — an item without
    /// text — still show the file is a task list.)
    fn records(&self, data: &str, reading: Reading) -> Result<Vec<Task>> {
        let records = self.decode(data, reading)?;
        if records.is_empty() && !self.format.is_empty_database(data) {
            match reading {
                Reading::FirstLook => bail!("no tasks were recognized"),
                Reading::Database => super::warn_once(&format!(
                    "Warning: no tasks were recognized in '{}', and it is not an empty {} \
                     database either; the next save will overwrite its content",
                    self.path.display(),
                    self.format.name()
                )),
                Reading::Backup(purpose) => bail!(
                    "no tasks were recognized in the backup '{}', and it is not an empty {} \
                     database either{}",
                    self.path.display(),
                    self.format.name(),
                    purpose.refusal()
                ),
            }
        }
        let location = self.path.display().to_string();
        match reading {
            Reading::Backup(purpose) => purpose.normalized(records, &location),
            Reading::Database | Reading::FirstLook => super::normalized(records, &location),
        }
    }

    /// Context for a failure to read; the cause follows it in the chain.
    fn not_read(&self, reading: Reading) -> String {
        format!("Failed to read the {} '{}'", reading.what(), self.path.display())
    }

    /// Context for an I/O failure of the database; the cause follows it.
    fn failed_to(&self, action: &str) -> String {
        format!("Failed to {action} the database file '{}'", self.path.display())
    }

    fn decode(&self, data: &str, reading: Reading) -> Result<Vec<Task>> {
        self.format.decode(data).map_err(|e| {
            // JSON gets the detailed corruption report with line context;
            // it is the default format and the one hand-edited most. (An
            // NDJSON error is a serde_json error too, but its position is
            // counted within one line, not within the file. And a backup
            // that fails during `rusk restore` must not be answered with
            // "restore from backup".)
            if self.format == DbFormat::Json
                && !matches!(reading, Reading::Backup(_))
                && let Some(decode_err) = e.downcast_ref::<serde_json::Error>()
            {
                // serde_json stops at the first thing that is not a task
                // list — the `{` of an object, before it has seen whether
                // the object is well-formed — and calls that a wrong value.
                // Whether the file is JSON at all is asked on its own, of
                // what the decoder read: the file after a BOM.
                let syntax_err = match decode_err.classify() {
                    serde_json::error::Category::Data => {
                        serde_json::from_str::<serde::de::IgnoredAny>(crate::codec::content(data))
                            .err()
                    }
                    _ => None,
                };
                let json_err = syntax_err.as_ref().unwrap_or(decode_err);
                let context_line = json_error_line_context(data, json_err)
                    .map(|c| format!(" Context: {c}"))
                    .unwrap_or_default();
                // Well-formed JSON with a value rusk does not take (a date
                // that is no day, text where a number goes): every task is
                // still there, and deleting the file is the last thing to
                // suggest (review of R25).
                if json_err.classify() == serde_json::error::Category::Data {
                    return anyhow::anyhow!(
                        "Failed to parse the database file at '{}'. The file is well-formed \
                        JSON, but a value in it is not one rusk can read.\n\
                        JSON parsing error: {}{}\n\
                        \n\
                        To fix this issue, correct that value in the file (a date is \
                        written YYYY-MM-DD), or bring the last backup back with `rusk restore`.",
                        self.path.display(),
                        json_err,
                        context_line
                    );
                }
                anyhow::anyhow!(
                    "Failed to parse the database file at '{}'. The file appears to be corrupted.\n\
                    JSON parsing error: {}{}\n\
                    \n\
                    To fix this issue, you can:\n\
                    1. Bring the last backup back: rusk restore\n\
                    2. Or correct the file in a text editor\n\
                    3. Delete the corrupted file: rm '{}'; the next `rusk add` makes a new one",
                    self.path.display(),
                    json_err,
                    context_line,
                    self.path.display()
                )
            } else {
                // `{:#}`: a decoder names the place ("NDJSON line 2"), the
                // cause under it says what is wrong there.
                anyhow::anyhow!(
                    "Failed to parse the {} {} at '{}': {e:#}",
                    self.format.name(),
                    reading.what(),
                    self.path.display()
                )
            }
        })
    }

    /// Replaces the database with `tasks`, unless it has changed since this
    /// backend read it: that is a [`StaleDatabase`] error and nothing is
    /// written.
    pub fn save(&self, tasks: &[Task]) -> Result<()> {
        self.write(tasks, Change::Update)
    }

    pub(super) fn write(&self, tasks: &[Task], change: Change) -> Result<()> {
        let mut lock = self.lock()?;
        let data = self.encode(tasks)?;
        self.write_raw(&mut lock, data.as_bytes(), tasks.len(), change)
    }

    /// `tasks` in the file's format, as the content that replaces what the
    /// file holds now: iCalendar keeps the UIDs and stamps of the tasks
    /// there (see [`DbFormat::encode_replacing`]). The caller holds the
    /// writer lock. A file that cannot be read has nothing to keep; whether
    /// it may be replaced is for the write to decide.
    fn encode(&self, tasks: &[Task]) -> Result<String> {
        let previous = if self.format.keeps_identities() {
            self.read_text(Reading::Database).ok().flatten()
        } else {
            None
        };
        self.format.encode_replacing(tasks, previous.as_deref())
    }

    /// Applies `change` to the task list and stores the result as one step
    /// under the writer lock. `snapshot` is reused while the file still
    /// holds what it was loaded from; otherwise the file is read again and
    /// the change applies to that — unless the snapshot carries edits of
    /// its own (`snapshot_is_clean` is false), which a fresh read would
    /// drop. The same goes for a file that changes while the result is on
    /// its way into it. Nothing is written when `change` fails or changes
    /// nothing.
    pub(super) fn update<T>(
        &self,
        snapshot: &[Task],
        snapshot_is_clean: bool,
        change: ChangeFn<'_, T>,
    ) -> Result<Updated<T>> {
        let mut lock = self.lock()?;
        let mut attempt = 1;
        loop {
            let seen = self.seen();
            let reread = if self.holds(seen)? {
                None
            } else if snapshot_is_clean {
                Some(self.read_current()?)
            } else {
                return Err(StaleDatabase::at(self.path.display()));
            };
            let base = reread.as_ref().map_or(snapshot, |(tasks, _)| tasks);
            let (tasks, value, changed) = super::apply(base, change)?;
            // What this backend has seen moves only together with the list
            // the caller gets back: after a failure both stay as they were.
            let stored = changed || reread.is_some() || snapshot_is_clean;
            if changed {
                let expected = reread.as_ref().map_or(seen, |(_, seen)| *seen);
                let data = self.encode(&tasks)?;
                match self.replace(&mut lock, data.as_bytes(), expected, tasks.len(), Change::Update)
                {
                    Err(e)
                        if e.is::<StaleDatabase>()
                            && snapshot_is_clean
                            && attempt < UPDATE_ATTEMPTS =>
                    {
                        attempt += 1;
                        continue;
                    }
                    replaced => replaced?,
                }
            } else if let Some((_, seen)) = reread {
                self.set_seen(seen);
            }
            return Ok(Updated {
                tasks,
                value,
                stored,
            });
        }
    }

    /// Replaces the database file with `data` as it is, unless the file has
    /// changed since this backend read it. `rusk restore` puts the backup
    /// back byte for byte this way: whatever the format does not model
    /// (prose around a Markdown list, foreign iCalendar components) comes
    /// back too. `lock` is what [`lock`](Self::lock) returned.
    pub(super) fn write_raw(
        &self,
        lock: &mut WriterLock,
        data: &[u8],
        task_count: usize,
        change: Change,
    ) -> Result<()> {
        self.replace(lock, data, self.seen(), task_count, change)
    }

    /// The write itself: replaces the file with `data`, made from the
    /// content `expected` stands for — if the file holds anything else, that
    /// is a [`StaleDatabase`] error and nothing is written. A regular save
    /// keeps the content it replaces as `.backup` first. `change` also names
    /// the git commit: a restore is committed under its own message, so it
    /// can be told apart — and reverted — in the history.
    fn replace(
        &self,
        lock: &mut WriterLock,
        data: &[u8],
        expected: Seen,
        task_count: usize,
        change: Change,
    ) -> Result<()> {
        let report = |e: &std::io::Error| format!("{}: {e}", self.failed_to("write"));
        let not_begun = |e| NotBegun::because(&e, report(&e));
        let failed = |e| anyhow::anyhow!(report(&e));
        let still_expected = || match self.holds(expected)? {
            true => Ok(()),
            false => Err(StaleDatabase::at(self.path.display())),
        };
        let replaced = match atomic::write_into_special_file(&self.path, data) {
            Some(streamed) => streamed.map_err(failed)?,
            // More than one round only when others lost patience with this
            // save, see `WriterLock::put_in_place`.
            None => loop {
                let claim = lock.claim().map_err(not_begun)?;
                still_expected()?;
                if matches!(change, Change::Update) {
                    super::refresh_backup(&self.path);
                }
                claim.write(data).map_err(not_begun)?;
                // Once more, as late as possible: an editor or a sync client
                // does not ask whether anybody else is at the file.
                still_expected()?;
                if let Some(replaced) = lock.put_in_place().map_err(failed)? {
                    break replaced;
                }
            },
        };
        if let Replaced::InPlace(reason) = replaced {
            warn_yellow(&format!(
                "Warning: '{}' could not be replaced atomically ({reason}); \
                 it was rewritten in place instead",
                self.path.display()
            ));
        }
        self.set_seen(Seen::Content(Fingerprint::of(data)));

        #[cfg(feature = "backend-git")]
        if self.git {
            super::git::commit_db(&self.path, task_count, change);
        }
        #[cfg(not(feature = "backend-git"))]
        let _ = (task_count, change);

        Ok(())
    }
}

/// Byte offset (0-based) of the first character of each 1-based line in `s`.
fn line_starts(s: &str) -> Vec<usize> {
    let mut v = vec![0];
    for (i, c) in s.char_indices() {
        if c == '\n' {
            v.push(i + 1);
        }
    }
    v
}

fn line_byte_end(data: &str, starts: &[usize], one_based_line: usize) -> Option<usize> {
    if one_based_line < 1 || one_based_line > starts.len() {
        return None;
    }
    let s = if one_based_line < starts.len() {
        starts[one_based_line]
    } else {
        data.len()
    };
    Some(s)
}

fn error_byte_in_file(data: &str, line: usize, column: usize) -> Option<usize> {
    if line < 1 {
        return None;
    }
    let starts = line_starts(data);
    if line > starts.len() {
        return None;
    }
    let line0 = line - 1;
    let line_start = starts[line0];
    let after_line = if line0 + 1 < starts.len() {
        starts[line0 + 1]
    } else {
        data.len()
    };
    let line_len = after_line - line_start;
    let col0 = column.saturating_sub(1);
    if col0 > line_len {
        return None;
    }
    Some(line_start + col0)
}

/// A line of the file as the error report shows it: at most
/// `CLIP` characters — around the error's `column` (1-based, in bytes, as
/// serde counts) or from the start — with `…` where it was cut. A minified
/// database is one line, and the report held all of it (REVIEW №174).
fn clip_line(line: &str, column: Option<usize>) -> String {
    const CLIP: usize = 80;
    let line = line.trim_end();
    let count = line.chars().count();
    // A line a little longer is shown whole: cutting it would hide as much
    // as the `…` takes.
    if count <= CLIP + 8 {
        return line.to_string();
    }
    let at = column.map_or(0, |column| {
        line.char_indices()
            .take_while(|&(byte, _)| byte < column.saturating_sub(1))
            .count()
    });
    let start = at.saturating_sub(CLIP / 2).min(count - CLIP);
    let shown: String = line.chars().skip(start).take(CLIP).collect();
    let before = if start > 0 { "…" } else { "" };
    let after = if start + CLIP < count { "…" } else { "" };
    format!("{before}{shown}{after}")
}

fn json_error_line_context(data: &str, e: &serde_json::Error) -> Option<String> {
    let n = e.line();
    if n == 0 {
        return None;
    }
    let lines: Vec<_> = data.lines().collect();
    let i = n - 1;
    if i >= lines.len() {
        return None;
    }
    let starts = line_starts(data);
    let first = i.saturating_sub(1) + 1;
    let last = (i + 2).min(lines.len());
    let range_str = if first <= last {
        match (
            starts.get(first - 1).copied(),
            line_byte_end(data, &starts, last),
        ) {
            (Some(a), Some(b)) if a <= b => format!("context file bytes {a}..{b}"),
            _ => String::new(),
        }
    } else {
        String::new()
    };

    let err_str = error_byte_in_file(data, n, e.column())
        .map(|b| format!("(error at byte {b})"))
        .unwrap_or_default();

    let ctx = (i.saturating_sub(1)..(i + 2).min(lines.len()))
        .map(|j| format!("{}: {}", j + 1, clip_line(lines[j], (j == i).then(|| e.column()))))
        .collect::<Vec<_>>()
        .join(" | ");

    let parts = [err_str.as_str(), range_str.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if parts.is_empty() {
        Some(ctx)
    } else {
        Some(format!("{parts}: {ctx}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// REVIEW №174: a minified database put the whole file in the report.
    #[test]
    fn a_long_line_is_clipped_around_the_error() {
        let minified = format!("[{}]", r#"{"id":1,"text":"x"},"#.repeat(1000));
        let e = serde_json::from_str::<Vec<Task>>(&minified).unwrap_err();
        let context = json_error_line_context(&minified, &e).unwrap();
        assert!(context.len() < 300, "{context}");
        assert!(context.contains(": …") && context.ends_with(r#""text":"x"},]"#), "{context}");

        assert_eq!(clip_line("short line  ", Some(3)), "short line");
        // The error at the Ω: byte 51, column 52.
        let line = "a".repeat(50) + "Ω" + &"b".repeat(100);
        let clipped = clip_line(&line, Some(52));
        assert!(clipped.starts_with("…a") && clipped.ends_with("b…"), "{clipped}");
        assert!(clipped.contains('Ω'));
        assert_eq!(clipped.chars().count(), 82);
        // A neighbor line shows its start.
        assert!(clip_line(&line, None).starts_with("aaaa") && clip_line(&line, None).ends_with('…'));
    }

    fn task(id: crate::model::TaskId, text: &str) -> Task {
        serde_json::from_value(serde_json::json!({ "id": id, "text": text })).unwrap()
    }

    fn texts(tasks: &[Task]) -> Vec<&str> {
        tasks.iter().map(|task| task.text.as_str()).collect()
    }

    /// A file that is rewritten in place holds a part of the tasks for a
    /// moment, or none. "There is no such task" is no answer then, and
    /// "this is no task list" neither: both wait until it is whole.
    #[test]
    fn half_a_file_is_not_taken_for_all_of_it() {
        let list = |tasks: &[Task]| serde_json::to_string(tasks).unwrap();
        let all = list(&[task(1, "task 1"), task(2, "task 2")]);
        // In most formats the first half of a list is a list as well. Of the
        // JSON one stands in for them that has the first task only.
        for begun in [list(&[task(1, "task 1")]), all[..all.len() / 2].to_string()] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("tasks.json");
            fs::create_dir(dir.path().join("tasks.json.lock")).unwrap();
            fs::write(&path, &begun).unwrap();
            let marker = dir.path().join("tasks.json.00000000000000aa.unlocked.inplace.tmp");
            fs::write(&marker, "").unwrap();

            std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    fs::write(&path, &all).unwrap();
                    fs::remove_file(&marker).unwrap();
                });
                let backend = FileBackend::new(path.clone()).unwrap();
                let snapshot = backend.load().unwrap();
                let updated = backend
                    .update(&snapshot, true, &mut |tasks: &mut Vec<Task>| {
                        Ok(tasks.iter().any(|task| task.id == 2))
                    })
                    .unwrap();
                assert!(updated.value, "{begun:?}");
                assert_eq!(texts(&updated.tasks), ["task 1", "task 2"]);
            });
        }
    }

    /// What comes out of a FIFO (`<(...)` in a shell) is there once. A second
    /// look at it would wait for somebody to write into it, for ever.
    #[test]
    #[cfg(unix)]
    fn a_stream_is_looked_at_once() {
        for (data, tasks) in [("no task list", None), ("", Some(0)), ("[]", Some(0))] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("tasks.json");
            atomic::tests::make_fifo(&path);
            let (done, outcome) = std::sync::mpsc::channel();
            let reader = path.clone();
            std::thread::spawn(move || {
                let loaded = FileBackend::new(reader).unwrap().load();
                done.send(loaded.map(|tasks| tasks.len()).map_err(|e| format!("{e:#}"))).unwrap();
            });
            fs::write(&path, data).unwrap();
            let loaded = outcome.recv_timeout(std::time::Duration::from_secs(20));
            let loaded = loaded.expect("still waiting for more to come");
            if let Err(error) = &loaded {
                assert!(error.contains("JSON parsing error"), "{error}");
            }
            assert_eq!(loaded.ok(), tasks, "{data:?}");
        }
    }

    /// Somebody who knows nothing of locks and claims (an editor, a sync
    /// client) saves the file while a change to it is being worked out:
    /// the change is made again, on what is there now — every time.
    #[test]
    fn a_change_is_made_again_when_the_file_changes_under_it() {
        for (interruptions, with_lock) in [(1, true), (2, true), (1, false)] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("tasks.json");
            if !with_lock {
                fs::create_dir(dir.path().join("tasks.json.lock")).unwrap();
            }
            let backend = FileBackend::new(path.clone()).unwrap();
            backend.save(&[task(1, "first")]).unwrap();
            let snapshot = backend.load().unwrap();
            let mut runs = 0;

            let updated = backend
                .update(&snapshot, true, &mut |tasks: &mut Vec<Task>| {
                    runs += 1;
                    if runs <= interruptions {
                        let mut theirs = tasks.clone();
                        theirs.push(task(10 + runs, "theirs"));
                        fs::write(&path, serde_json::to_string(&theirs)?)?;
                    }
                    tasks.push(task(20, "ours"));
                    Ok(())
                })
                .unwrap();

            assert_eq!(runs, interruptions + 1);
            let stored = backend.load().unwrap();
            let theirs = vec!["theirs"; interruptions as usize];
            assert_eq!(texts(&stored), [&["first"][..], &theirs, &["ours"]].concat());
            assert_eq!(stored, updated.tasks);
        }
    }

    /// ... but not for ever, and never over what it has not seen.
    #[test]
    fn a_file_that_never_stops_changing_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let backend = FileBackend::new(path.clone()).unwrap();
        backend.save(&[task(1, "first")]).unwrap();
        let backup = fs::read(dir.path().join("tasks.json.backup")).ok();
        let snapshot = backend.load().unwrap();
        let mut runs = 0;

        let refused = backend
            .update(&snapshot, true, &mut |tasks: &mut Vec<Task>| {
                runs += 1;
                fs::write(&path, format!(r#"[{{"id":1,"text":"version {runs}"}}]"#))?;
                tasks.push(task(20, "ours"));
                Ok(())
            })
            .unwrap_err();

        assert!(refused.is::<StaleDatabase>(), "{refused:#}");
        assert_eq!(runs, UPDATE_ATTEMPTS);
        assert_eq!(texts(&backend.load().unwrap()), [format!("version {runs}")]);
        assert_eq!(fs::read(dir.path().join("tasks.json.backup")).ok(), backup);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2, "the database and its lock");
    }
}
