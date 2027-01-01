//! Crash-safe draft autosave for the interactive editor.
//!
//! A draft is what the editor had in its buffer when it stopped without
//! storing anything: Ctrl+C, a SIGTERM, a save the database refused, a
//! crash. It exists so that the next `rusk edit 1` can offer the text back,
//! and everything here follows from that one job:
//!
//! * one file per task, named after it and its database, so editing task 2
//!   cannot overwrite the draft of task 1, nor task 1 of another list;
//! * the file lives where only its owner can read it — next to the
//!   database, or, for a remote database, in a private directory of this
//!   user's, never in a `/tmp/rusk` everyone shares;
//! * it is pinned to the text it was started from, so a draft left over
//!   from a task that has since been deleted is not offered for the *new*
//!   task that reused its id; it is kept aside as `.old-1.draft` then, as
//!   the editor that opens writes and removes the file of its task;
//! * an editor writes and removes what is its own. Two may be open on one
//!   task, or two `rusk add`: the one that finds the file taken goes on in
//!   `.old-1.draft`, and the next edit offers both;
//! * it outlives the editor and is removed by whoever stored the text —
//!   the draft is the copy that survives a save that fails;
//! * a draft that cannot be read is kept as `.corrupt`, not deleted: the
//!   text inside it may still be readable by a human.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const AUTOSAVE_INTERVAL_MS: u64 = 3000;

/// Optional inputs the caller can plumb into the editor:
/// the colored first-line prompt, the autosave slot and the date base.
#[derive(Default)]
pub struct EditorExtras<'a> {
    /// Colored rendering of the first-line prompt (plain-width must match `prompt`).
    pub first_line_colored: Option<String>,
    /// Where autosave drafts go; `None` disables autosave.
    pub draft: Option<&'a mut Slot>,
    /// Task due date before edit: first-line tokens starting with `+` resolve relative to this.
    pub relative_date_base: Option<chrono::NaiveDate>,
}

/// The one draft file an editor session owns.
#[derive(Clone)]
pub struct Slot {
    pub path: PathBuf,
    /// `new-task`, or `task-<id>`.
    pub key: String,
    /// Identity of the text the draft was started from (see [`base_of`]).
    pub base: String,
    /// What the session has restored from the file or saved last. A file with
    /// another text is that of another editor. An empty text is a buffer the
    /// user cleared, an edit like any other.
    pub text: Option<String>,
}

impl Slot {
    /// Whether the draft in the file is this session's.
    pub fn is_own(&self) -> bool {
        load(&self.path).is_some_and(|draft| Some(draft.text) == self.text)
    }

    /// Whether `text` is safe in the file, where the next edit finds it: a
    /// draft that is pinned to another text is not offered.
    pub fn holds(&self, text: &str) -> bool {
        self.text.as_deref() == Some(text)
            && load(&self.path).is_some_and(|draft| draft.belongs_to(self) && draft.text == text)
    }
}

/// What a draft is pinned to: the stored task as the editor lays it out.
/// For `rusk add` there is no task yet, so every new-task draft shares the
/// empty base — a `-d` seed is not part of the identity, or the draft typed
/// before it could never be offered again.
pub fn base_of(text: &str) -> String {
    crate::revision::text_revision(text)
}

/// Periodic autosave tick. Call once per event-loop iteration; the function
/// rate-limits itself internally so it's safe to call on every tick.
pub(super) fn tick(slot: Option<&mut Slot>, lines: &[String], prefill: &str, state: &mut Autosave) {
    if state.last_attempt.elapsed() < Duration::from_millis(AUTOSAVE_INTERVAL_MS) {
        return;
    }
    state.last_attempt = Instant::now();
    if slot.as_ref().is_some_and(|slot| slot.text.as_ref() != Some(&lines.join("\n"))) {
        flush(slot, lines, prefill, state);
    }
}

/// Writes the buffer out now, whatever the interval says: the editor is
/// about to stop and this is the last chance to keep what is in it. What was
/// saved before may be gone: another rusk asks whether to restore it, and
/// removes it on a "no".
pub(super) fn flush(slot: Option<&mut Slot>, lines: &[String], prefill: &str, state: &mut Autosave) {
    let Some(slot) = slot else {
        return;
    };
    let joined = lines.join("\n");
    // Back to where it started: there is nothing unsaved to keep, and a
    // draft still lying around would be offered back as if there were.
    if joined == prefill {
        remove(slot);
        slot.text = Some(joined);
    } else if !slot.holds(&joined)
        && let Err(e) = write(slot, &joined)
    {
        state.error.get_or_insert_with(|| format!("{e:#}"));
    }
}

/// Autosave bookkeeping for one editor session.
pub(super) struct Autosave {
    last_attempt: Instant,
    /// What went wrong the first time a draft could not be written. Kept
    /// rather than printed: the terminal belongs to the editor, so the
    /// warning waits until it has been given back.
    pub(super) error: Option<String>,
}

impl Default for Autosave {
    fn default() -> Self {
        Self {
            last_attempt: Instant::now(),
            error: None,
        }
    }
}

/// Remove the session's draft. Called once the text is somewhere safer —
/// stored in the database, or deliberately discarded.
pub fn remove(slot: &Slot) {
    if slot.is_own() {
        let _ = std::fs::remove_file(&slot.path);
    }
}

/// Remove the drafts of a task that is deleted, whoever wrote them.
pub fn forget(slot: &Slot) {
    let _ = std::fs::remove_file(&slot.path);
    for saved in kept_beside(slot) {
        let _ = std::fs::remove_file(&saved.path);
    }
}

/// Where the drafts of a database live.
///
/// A local database keeps them beside itself (`local` is its directory).
/// A remote one has no directory on this machine, and the temp directory
/// is shared with every other user of it, so those go to a private
/// directory of this user's instead: `$XDG_RUNTIME_DIR/rusk` where there
/// is one (as `transport` takes it: an absolute path to a directory that
/// exists, and `rusk` can be made in it — review of R31), otherwise
/// `<temp>/rusk-<uid>` (see `crate::scratch`) — never a `/tmp/rusk`
/// everyone shares.
pub fn dir_for(local: Option<&Path>) -> Result<PathBuf> {
    if let Some(dir) = local {
        return Ok(dir.to_path_buf());
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && dir.is_dir());
    if let Some(runtime) = runtime {
        let dir = runtime.join("rusk");
        if crate::scratch::create_private_dir(&dir).is_ok() {
            return Ok(dir);
        }
    }
    crate::scratch::private_dir().context("no place for the drafts")
}

/// What tells the drafts of a database from those of the others that keep
/// theirs in the same directory: its file name, or a hash of it where that
/// leaves no room for the rest (a name has 255 bytes at the most, a temp file
/// adds to it as well); for a remote one a hash of its address.
pub fn name_of(db: &crate::backend::Backend) -> String {
    let Some(path) = db.local_path() else {
        return crate::revision::text_revision(&db.describe());
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if name.len() > 150 { crate::revision::text_revision(&name) } else { name.into_owned() }
}

/// One file per task of a database (see [`name_of`]):
/// `editor-tasks.json-task-3.draft`. The key is rusk's own (`new-task`,
/// `task-<id>`), but it is spelled out defensively anyway — a draft file name
/// is never allowed to reach outside its directory.
pub fn path_for(dir: &Path, db: &str, key: &str) -> PathBuf {
    let safe: String = key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    dir.join(format!("editor-{db}-{safe}.draft"))
}

/// What a draft file holds.
#[derive(serde::Serialize, serde::Deserialize)]
struct Draft {
    key: String,
    #[serde(default)]
    base: String,
    text: String,
    #[serde(default)]
    timestamp: String,
}

impl Draft {
    /// Whether it is this task's, and the task's text still what the draft was
    /// typed against: the id may have been reused, or the task edited elsewhere.
    fn belongs_to(&self, slot: &Slot) -> bool {
        self.key == slot.key && self.base == slot.base
    }

    fn saved(self, path: PathBuf) -> Saved {
        let saved_at = chrono::DateTime::parse_from_rfc3339(&self.timestamp)
            .ok()
            .map(|t| t.with_timezone(&chrono::Local));
        Saved { path, text: self.text, saved_at }
    }
}

/// The most a draft file may hold. Nobody types that much, but the name of
/// the file is easy to guess, and it is read into memory.
const MAX_DRAFT_BYTES: u64 = 64 * 1024 * 1024;

/// What is in the draft file at `path`. Whoever may write to the directory
/// can put a link or a FIFO there, and the editor reads the file before each
/// write to it: waiting for somebody at the other end, it would take no more
/// keys and lose the text. So what is no regular file is no draft either,
/// and the text goes into one beside it (see [`write`]).
fn read_file(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut file = crate::atomic::open_to_look(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    match crate::bounded::read_at_most(&mut file, MAX_DRAFT_BYTES)? {
        (raw, false) => Ok(raw),
        (_, true) => Err(std::io::Error::other("too large for a draft")),
    }
}

fn load(path: &Path) -> Option<Draft> {
    serde_json::from_slice(&read_file(path).ok()?).ok()
}

/// Saves `text` as the session's draft: in the file of the task or, where that
/// holds another one, in a file beside it, which is the session's from then on.
pub fn write(slot: &mut Slot, text: &str) -> Result<()> {
    if slot.path.symlink_metadata().is_ok() && !slot.is_own() {
        slot.path = free_beside(&slot.path);
    }
    if let Some(parent) = slot.path.parent() {
        // What fails here fails the write below, which says so.
        let _ = crate::scratch::create_private_dir(parent);
    }
    let payload = Draft {
        key: slot.key.clone(),
        base: slot.base.clone(),
        text: text.to_string(),
        timestamp: chrono::Local::now().to_rfc3339(),
    };
    let data = serde_json::to_vec_pretty(&payload)?;
    if data.len() as u64 > MAX_DRAFT_BYTES {
        // It could not be read back, see `read_file`.
        anyhow::bail!("the text is too long to keep a draft of it");
    }
    // Atomic and owner-only: an autosave interrupted half-way must not
    // destroy the previous draft, and the text is as private as it gets.
    crate::atomic::replace_aux_file(&slot.path, &data, crate::atomic::Mode::Private)
    .with_context(|| format!("Failed to write the draft at {}", slot.path.display()))?;
    slot.text = Some(payload.text);
    Ok(())
}

/// A draft worth offering back.
pub struct Saved {
    pub path: PathBuf,
    pub text: String,
    pub saved_at: Option<chrono::DateTime<chrono::Local>>,
}

impl Saved {
    /// "3 minutes ago", for the restore prompt. `None` when the draft
    /// carries no readable timestamp, or one that is still to come.
    pub fn age(&self) -> Option<String> {
        crate::backend::ago(self.saved_at?.into())
    }

    /// The first line, shortened, for the restore prompt.
    pub fn preview(&self) -> String {
        let text = crate::printable::escape(&self.text);
        let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        let line = line.trim();
        let short: String = line.chars().take(40).collect();
        if short.chars().count() < line.chars().count() {
            format!("{short}…")
        } else {
            short
        }
    }
}

/// Reads the drafts that belong to `slot`: the one in its file, and those of
/// editors that found it taken.
///
/// Any other in the file is not thrown away, but moved out of the way and said
/// so: one that cannot be parsed, as the text inside may still be readable, and
/// one that was typed against another text.
pub fn read(slot: &Slot) -> Vec<Saved> {
    take_over_unnamed(slot);
    let mut found = Vec::new();
    if let Ok(raw) = read_file(&slot.path) {
        match serde_json::from_slice::<Draft>(&raw) {
            Ok(draft) if draft.belongs_to(slot) => found.push(draft.saved(slot.path.clone())),
            Ok(_) => keep_aside(
                &slot.path,
                &free_beside(&slot.path),
                "was typed against another text than the task has now",
            ),
            Err(_) => keep_aside(&slot.path, &slot.path.with_extension("draft.corrupt"), "could not be read"),
        }
    }
    found.extend(kept_beside(slot));
    found
}

/// A name beside that of a draft which is not in use: `.old-1.draft`.
fn free_beside(path: &Path) -> PathBuf {
    (1..)
        .map(|n| path.with_extension(format!("old-{n}.draft")))
        .find(|path| path.symlink_metadata().is_err())
        .expect("there are more numbers than files")
}

/// The drafts under such names that belong to `slot`.
fn kept_beside(slot: &Slot) -> Vec<Saved> {
    let start = slot.path.with_extension("old-");
    let start = start.file_name().unwrap_or_default().to_string_lossy();
    let mut paths: Vec<PathBuf> = std::fs::read_dir(crate::atomic::parent_dir(&slot.path))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(&*start) && name.ends_with(".draft")
        })
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    let drafts = paths.into_iter().filter_map(|path| Some((load(&path)?, path)));
    drafts.filter(|(draft, _)| draft.belongs_to(slot)).map(|(draft, path)| draft.saved(path)).collect()
}

/// An older rusk left a draft without the database in its name. The one that
/// belongs to `slot` gets its name now. Any other stays as it is: it may be
/// that of another database in the directory.
fn take_over_unnamed(slot: &Slot) {
    let unnamed = slot.path.with_file_name(format!("editor-{}.draft", slot.key));
    if load(&unnamed).is_some_and(|draft| draft.belongs_to(slot)) && !slot.path.exists() {
        let _ = std::fs::rename(&unnamed, &slot.path);
    }
}

fn keep_aside(path: &Path, kept: &Path, why: &str) {
    let path_shown = path.display();
    let message = match std::fs::rename(path, kept) {
        Ok(()) => format!("Warning: the draft at {path_shown} {why}; it was kept as {}", kept.display()),
        Err(e) => format!("Warning: the draft at {path_shown} {why}, and could not be moved aside: {e}"),
    };
    crate::backend::warn_once(&message);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(dir: &Path, key: &str, base: &str) -> Slot {
        Slot {
            path: path_for(dir, "tasks.json", key),
            key: key.to_string(),
            base: base_of(base),
            text: None,
        }
    }

    fn texts(slot: &Slot) -> Vec<String> {
        read(slot).into_iter().map(|saved| saved.text).collect()
    }

    fn lines(text: &str) -> Vec<String> {
        text.split('\n').map(String::from).collect()
    }

    #[test]
    fn roundtrip_by_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut three = slot(dir.path(), "task-3", "hello");
        write(&mut three, "first line\nsecond line").unwrap();

        assert_eq!(texts(&three), ["first line\nsecond line"]);
        // REVIEW №48: another task is another file, so neither can take
        // the other's place.
        let mut four = slot(dir.path(), "task-4", "hello");
        assert!(texts(&four).is_empty());
        write(&mut four, "task four").unwrap();
        assert_eq!(texts(&three), ["first line\nsecond line"]);
        assert_ne!(three.path, four.path);
    }

    /// The name of a draft is easy to guess, and the directory may be one that
    /// others can write to. The editor waited at a FIFO there, with the text
    /// unsaved and no key taken any more, and read all that a link led to
    /// (security review of 1.0.0).
    #[test]
    #[cfg(unix)]
    fn what_is_no_regular_file_is_no_draft_and_holds_nothing_up() {
        type Plant = fn(&Path);
        let plants: [Plant; 3] = [
            |path| crate::atomic::tests::make_fifo(path),
            |path| std::os::unix::fs::symlink("/dev/zero", path).unwrap(),
            |path| std::fs::create_dir(path).unwrap(),
        ];
        for plant in plants {
            let dir = tempfile::tempdir().unwrap();
            let mut three = slot(dir.path(), "task-3", "hello");
            let planted = three.path.clone();
            plant(&planted);
            assert!(texts(&three).is_empty());
            assert!(!three.holds("typed"));
            write(&mut three, "typed").unwrap();
            assert!(three.holds("typed"));
            assert_ne!(three.path, planted);
            assert_eq!(texts(&slot(dir.path(), "task-3", "hello")), ["typed"]);
            remove(&three);
            assert!(texts(&slot(dir.path(), "task-3", "hello")).is_empty());
            assert!(planted.symlink_metadata().is_ok());
        }
    }

    /// Two editors open on one task, or two `rusk add`, had one draft between
    /// them: each wrote over the other's and removed it, and said that its own
    /// text was kept.
    #[test]
    fn two_editors_have_two_drafts() {
        let dir = tempfile::tempdir().unwrap();
        let opened = || (slot(dir.path(), "task-1", "milk"), Autosave::default());
        let ((mut a, mut saves_a), (mut b, mut saves_b)) = (opened(), opened());
        let asked = || texts(&slot(dir.path(), "task-1", "milk"));

        flush(Some(&mut a), &lines("milk and bread"), "milk", &mut saves_a);
        // The other one is opened, and has nothing typed in it yet.
        flush(Some(&mut b), &lines("milk"), "milk", &mut saves_b);
        remove(&b);
        assert_eq!(asked(), ["milk and bread"]);
        flush(Some(&mut b), &lines("oat milk"), "milk", &mut saves_b);
        flush(Some(&mut a), &lines("milk and bread\nand salt"), "milk", &mut saves_a);
        flush(Some(&mut b), &lines("oat milk, two"), "milk", &mut saves_b);
        assert_eq!(asked(), ["milk and bread\nand salt", "oat milk, two"]);
        assert!(a.holds("milk and bread\nand salt") && b.holds("oat milk, two"));

        // Neither takes the other's with it, whichever is stored first.
        remove(&b);
        assert_eq!(asked(), ["milk and bread\nand salt"]);
        flush(Some(&mut b), &lines("oat milk, three"), "milk", &mut saves_b);
        remove(&a);
        assert_eq!(asked(), ["oat milk, three"]);
        assert!(!a.is_own() && b.is_own());

        // Of a task that is deleted nothing is left.
        flush(Some(&mut a), &lines("milk and bread"), "milk", &mut saves_a);
        forget(&slot(dir.path(), "task-1", "milk"));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(saves_a.error.is_none() && saves_b.error.is_none());
    }

    /// The draft of an open editor may be thrown away by another rusk. When the
    /// editor is left, its text is kept all the same, typed on or not.
    #[test]
    fn a_draft_that_was_removed_is_saved_again_at_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let (mut slot, mut state) = (slot(dir.path(), "task-1", "milk"), Autosave::default());
        let typed = lines("milk and bread");
        flush(Some(&mut slot), &typed, "milk", &mut state);
        for saved in read(&slot) {
            remove(&Slot { path: saved.path, text: Some(saved.text), ..slot.clone() });
        }
        // Nothing new was typed: no reason to ask about it again just yet.
        state.last_attempt = Instant::now().checked_sub(Duration::from_secs(60)).unwrap();
        tick(Some(&mut slot), &typed, "milk", &mut state);
        assert!(texts(&slot).is_empty());

        flush(Some(&mut slot), &typed, "milk", &mut state);
        assert_eq!(texts(&slot), ["milk and bread"]);
    }

    /// REVIEW №186: a draft belongs to the text it was typed against. The
    /// id alone is not enough — it can be freed and handed to a new task.
    #[test]
    fn a_draft_is_not_offered_for_a_task_that_replaced_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut old = slot(dir.path(), "task-1", "old task about the dentist");
        let reused = slot(dir.path(), "task-1", "brand new unrelated task");
        for n in 1..=2 {
            let typed = format!("draft {n} about the dentist");
            write(&mut old, &typed).unwrap();
            assert!(texts(&reused).is_empty());
            // ...nor left where the editor of the new task writes and removes
            // its own, whatever is kept there already.
            assert!(!old.path.exists());
            let kept = dir.path().join(format!("editor-tasks.json-task-1.old-{n}.draft"));
            assert!(std::fs::read_to_string(&kept).unwrap().contains(&typed), "{}", kept.display());
        }
        // They are offered again with the text they were typed against.
        write(&mut old, "draft 3").unwrap();
        assert_eq!(texts(&old), ["draft 3", "draft 1 about the dentist", "draft 2 about the dentist"]);
    }

    /// REVIEW №188: a draft that does not parse keeps its text under a
    /// `.corrupt` name instead of being deleted.
    #[test]
    fn an_unreadable_draft_is_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let slot = slot(dir.path(), "new-task", "");
        // The second is no UTF-8 at its end.
        for broken in [&b"{\n  \"key\": \"new-task\",\n  \"text\": \"important"[..], b"{\"text\": \"important\xff"] {
            std::fs::write(&slot.path, broken).unwrap();
            assert!(texts(&slot).is_empty());
            assert!(!slot.path.exists());
            let kept = std::fs::read(dir.path().join("editor-tasks.json-new-task.draft.corrupt")).unwrap();
            assert_eq!(kept, broken);
        }
    }

    /// Two lists in one directory, or on two servers, had one file for the
    /// drafts of their task 1: each editor wrote over and removed the other's.
    #[test]
    fn every_database_has_drafts_of_its_own() {
        let name = |db: &str| name_of(&crate::backend::Backend::parse(db).unwrap());
        assert_eq!(name("/lists/work.json"), "work.json");
        assert_eq!(name("/lists/"), "tasks.json");
        assert_ne!(name("/lists/home.json"), name("/lists/work.json"));
        let long = |end: &str| name(&format!("/lists/{}{end}.json", "x".repeat(200)));
        assert_ne!(long("1"), long("2"));
        assert!(long("1").len() < 20, "{}", long("1"));
        #[cfg(feature = "backend-ssh")]
        {
            let (one, two) = (name("me@one:/srv/tasks.json"), name("me@two:/srv/tasks.json"));
            assert_ne!(one, two);
            assert!(one.bytes().all(|b| b.is_ascii_hexdigit()), "{one}");
        }
    }

    /// A draft that an older rusk has left is offered by its database, and left
    /// alone by another one of the directory.
    #[test]
    fn a_draft_without_a_database_in_its_name_finds_its_task() {
        let dir = tempfile::tempdir().unwrap();
        let mine = slot(dir.path(), "task-1", "quarterly report");
        let unnamed = dir.path().join("editor-task-1.draft");
        write(&mut Slot { path: unnamed.clone(), ..mine.clone() }, "typed").unwrap();

        let other = Slot { path: path_for(dir.path(), "home.json", "task-1"), ..slot(dir.path(), "task-1", "plants") };
        assert!(texts(&other).is_empty());
        assert!(unnamed.exists() && !other.path.exists());

        assert_eq!(texts(&mine), ["typed"]);
        assert!(!unnamed.exists() && mine.path.exists());
    }

    /// REVIEW №160: a buffer the user cleared is an edit, not "nothing
    /// written yet" — `Ctrl+C` before the first autosave must still keep it.
    #[test]
    fn an_emptied_buffer_is_kept_like_any_other_edit() {
        let dir = tempfile::tempdir().unwrap();
        let mut slot = slot(dir.path(), "task-1", "alpha beta");

        flush(Some(&mut slot), &[String::new()], "alpha beta", &mut Autosave::default());

        assert_eq!(texts(&slot), [""]);
    }

    /// REVIEW №119: a buffer brought back to the task's own text has
    /// nothing unsaved in it, so the draft goes.
    #[test]
    fn a_buffer_back_at_its_prefill_removes_the_draft() {
        let dir = tempfile::tempdir().unwrap();
        let mut slot = slot(dir.path(), "task-1", "hello world");
        let mut state = Autosave::default();

        flush(Some(&mut slot), &["abchello world".to_string()], "hello world", &mut state);
        assert!(slot.path.exists());

        flush(Some(&mut slot), &["hello world".to_string()], "hello world", &mut state);
        assert!(!slot.path.exists());
        assert!(state.error.is_none());
    }

    /// REVIEW №120: a draft that cannot be written is remembered, so the
    /// editor can say so once it has the terminal back.
    #[test]
    #[cfg(unix)]
    fn a_draft_that_cannot_be_written_is_remembered() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
        let mut state = Autosave::default();

        flush(Some(&mut slot(&locked, "task-1", "hello")), &["typed".to_string()], "hello", &mut state);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

        if std::fs::File::create(locked.join("probe")).is_ok() {
            eprintln!("skipping: running as a user that ignores file modes (root?)");
            return;
        }
        let error = state.error.expect("the failed write was not remembered");
        assert!(error.contains("draft"), "{error}");
    }

    /// REVIEW №188: an autosave replaces the previous draft atomically (a
    /// write that dies half-way cannot destroy it), leaves no temp file
    /// behind, and the draft is readable by its owner only.
    #[test]
    #[cfg(unix)]
    fn autosave_replaces_the_previous_draft_atomically_and_privately() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mut slot = slot(dir.path(), "new-task", "");
        write(&mut slot, "previous draft").unwrap();
        let witness = dir.path().join("witness");
        std::fs::hard_link(&slot.path, &witness).unwrap();

        write(&mut slot, "current draft").unwrap();

        assert_eq!(texts(&slot), ["current draft"]);
        assert!(
            std::fs::read_to_string(&witness).unwrap().contains("previous draft"),
            "the previous draft was truncated and rewritten in place"
        );
        let mode = std::fs::metadata(&slot.path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "draft mode is {mode:o}");

        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["editor-tasks.json-new-task.draft", "witness"]);
    }

    /// REVIEW №48: the drafts of a remote database go somewhere only this
    /// user can look into, never a `/tmp/rusk` shared with everyone.
    #[test]
    #[cfg(unix)]
    fn remote_drafts_live_in_a_private_directory() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let runtime = temp.path().join("run");
        std::fs::create_dir(&runtime).unwrap();
        // SAFETY: single-threaded test, and the variable is read back at once.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &runtime) };
        let dir = dir_for(None).unwrap();
        // A runtime directory that is not there (a stale variable) is none
        // (review of R31): the fallback below serves instead.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", temp.path().join("gone")) };
        let without = dir_for(None).unwrap();
        unsafe { std::env::remove_var("XDG_RUNTIME_DIR") };

        assert_eq!(dir, runtime.join("rusk"));
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "draft directory mode is {mode:o}");
        assert!(!without.starts_with(temp.path()), "{}", without.display());

        // Without a runtime directory the fallback is this user's own.
        let fallback = dir_for(None).unwrap();
        assert_eq!(fallback, without);
        assert!(
            fallback.file_name().unwrap().to_string_lossy().starts_with("rusk-"),
            "{}",
            fallback.display()
        );
        // A local database keeps its drafts beside itself.
        assert_eq!(dir_for(Some(Path::new("/db"))).unwrap(), Path::new("/db"));
    }

    #[test]
    fn a_key_never_names_a_file_outside_its_directory() {
        let path = path_for(Path::new("/drafts"), "tasks.json", "../../etc/passwd");
        assert_eq!(path.parent().unwrap(), Path::new("/drafts"));
    }

    #[test]
    fn the_prompt_shows_how_old_the_draft_is_and_what_is_in_it() {
        let fresh = Saved {
            path: PathBuf::new(),
            text: "  a fairly long first line that will not fit into the prompt\nmore".to_string(),
            saved_at: Some(chrono::Local::now() - chrono::Duration::minutes(5)),
        };
        assert_eq!(fresh.age().as_deref(), Some("5 minutes ago"));
        assert_eq!(fresh.preview(), "a fairly long first line that will not f…");
        let aged = |seconds| Saved {
            path: PathBuf::new(),
            text: String::new(),
            saved_at: Some(chrono::Local::now() - chrono::Duration::seconds(seconds)),
        };
        let age = aged(90).age().unwrap();
        assert!(age.ends_with(" seconds ago"), "{age}");
        assert_eq!(aged(-3_600).age(), None);

        let undated = Saved { path: PathBuf::new(), text: "short".to_string(), saved_at: None };
        assert_eq!(undated.age(), None);
        assert_eq!(undated.preview(), "short");
    }
}
