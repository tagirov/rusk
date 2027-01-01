//! Crash-safe file replacement: the one write path for every file rusk
//! keeps on disk — the database, its `.backup` and `.before_restore`
//! copies, `rusk gen -o`, the sync state and the editor draft.
//!
//! The new content goes to a temp file next to the destination, created
//! with `create_new` (O_EXCL) under a unique name. It gets the permissions
//! of the file it replaces, is fsynced and renamed over the destination;
//! the directory is fsynced last. So:
//!
//! - a reader, a crash or a full disk leaves the old content or the new
//!   one, never a truncated mix;
//! - concurrent writers never share a temp file;
//! - a symlink planted under a predictable name is never written through:
//!   O_EXCL refuses it, and the final rename replaces a link instead of
//!   following it;
//! - a private (0600) file stays private.
//!
//! A process killed between the create and the rename leaves a
//! `<name>.<16 hex digits>.tmp` file behind. It is never read; the next
//! successful write of the same file removes such leftovers once they are
//! an hour old.
//!
//! The database goes through the same steps one by one ([`Claim`]): its
//! temp file is also what keeps two writers from dropping each other's
//! changes, and one whose writer is stuck or dead is gone much sooner, see
//! [`crate::lock`].

use crate::revision::Fingerprint;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Where the permissions of a file rusk names itself come from. Unix only;
/// other platforms keep their default.
#[derive(Debug, Clone, Copy)]
pub enum Mode {
    /// The mode of the file being replaced; a file that did not exist gets
    /// the process default (0666 minus umask).
    Keep,
    /// Owner-only (0600): editor drafts.
    Private,
}

/// How the destination was replaced.
#[derive(Debug)]
pub enum Replaced {
    /// Temp file + rename: crash-safe.
    Atomically,
    /// The destination cannot be replaced by a rename (the payload says
    /// why) — a bind-mounted file, a filesystem without rename-over — so it
    /// was rewritten in place: complete, but not crash-safe.
    InPlace(io::Error),
    /// The destination is not a regular file (`/dev/stdout`, a FIFO, a
    /// process substitution): the data was written straight into it.
    /// Renaming a temp file over such a path would replace the device.
    Streamed,
}

/// Replaces a file rusk generates at a path the user chose: `rusk gen -o`.
///
/// A symlink of the user's own is followed and the mode of the replaced file
/// kept, as for the database (see [`Claim`]). But the content can be
/// generated again, so getting it there matters more than how: a file in a
/// directory that does not allow a temp file next to it (a page pre-created
/// for the user in a root-owned web root) is rewritten in place.
pub fn replace_output_file(path: &Path, data: &[u8]) -> io::Result<Replaced> {
    replace(path, Perms::Keep, Trust::UserNamed, &REAL, &mut |out| {
        io::Write::write_all(out, data)
    })
}

/// Replaces a file rusk names itself next to the database: `.sync`, the
/// editor draft.
///
/// Those names are predictable, so nothing already sitting there is
/// trusted: a symlink is replaced, never followed, and there is no in-place
/// fallback that could write through one.
pub fn replace_aux_file(path: &Path, data: &[u8], mode: Mode) -> io::Result<()> {
    let perms = match mode {
        Mode::Keep => Perms::Keep,
        Mode::Private => Perms::Private,
    };
    replace(path, perms, Trust::OwnName, &REAL, &mut |out| {
        io::Write::write_all(out, data)
    })
    .map(drop)
}

/// [`replace_aux_file`] with the content and the mode of `from`: a copy of
/// the database (`.backup`) is never more readable than the database.
pub fn copy_to_aux_file(from: &Path, to: &Path) -> io::Result<()> {
    // One open serves both the mode and the content: the path may be
    // swapped between two lookups.
    let (mut source, template, links) = open_to_copy(from)?;
    replace(to, Perms::Template(template), Trust::OwnName, &REAL, &mut |out| {
        refuse_foreign_symlinks(&links, out)?;
        io::copy(&mut source, out).map(drop)
    })
    .map(drop)
}

/// The database at `path`, to make a copy of it, with what the system says
/// about the open file and the links that led there. The copy goes next to
/// `path`: in a directory others can write to, a link put there since the
/// save has looked would hand them any file the user can read, a private
/// one in the mode it has inside a private directory (security review of
/// 1.0.0). So what the name leads to is followed again, and the links are
/// for [`refuse_foreign_symlinks`].
fn open_to_copy(path: &Path) -> io::Result<(File, fs::Metadata, Vec<fs::Metadata>)> {
    let (path, links) = resolve_symlink(path)?;
    let file = open_to_look(&path)?;
    let meta = regular(&file)?;
    Ok((file, meta, links))
}

/// What the system says about an open file that is to be a regular one.
fn regular(file: &File) -> io::Result<fs::Metadata> {
    let meta = file.metadata()?;
    if meta.is_file() {
        return Ok(meta);
    }
    Err(io::Error::new(io::ErrorKind::InvalidInput, "it is not a regular file"))
}

/// [`copy_to_aux_file`] for a copy made from the content rather than the
/// bytes of `like` (the image SQLite makes of a database): `data` with the
/// mode of `like`. The mode is looked up without opening `like` — closing a
/// descriptor of a SQLite file would drop the locks SQLite holds on it.
pub fn replace_aux_file_like(to: &Path, data: &[u8], like: &Path) -> io::Result<()> {
    let template = fs::metadata(like)?;
    replace(to, Perms::Template(template), Trust::OwnName, &REAL, &mut |out| {
        io::Write::write_all(out, data)
    })
    .map(drop)
}

/// Copies `from` to `to` only when nothing exists there yet: `create_new`
/// fails with `AlreadyExists` on a file and on a planted symlink alike, so
/// an earlier copy is never overwritten. The mode follows `from`; the copy
/// is fsynced before this returns, and removed again if it fails half-way.
pub fn copy_to_new_file(from: &Path, to: &Path) -> io::Result<()> {
    let (mut source, template, links) = open_to_copy(from)?;
    write_new_file(to, &template, &mut |out| {
        refuse_foreign_symlinks(&links, out)?;
        io::copy(&mut source, out).map(drop)
    })
}

/// [`copy_to_new_file`] for a copy made from the content of `like` (see
/// [`replace_aux_file_like`]).
pub fn write_new_file_like(to: &Path, data: &[u8], like: &Path) -> io::Result<()> {
    let template = fs::metadata(like)?;
    write_new_file(to, &template, &mut |out| io::Write::write_all(out, data))
}

fn write_new_file(to: &Path, template: &fs::Metadata, fill: Fill<'_>) -> io::Result<()> {
    let mut out = create_exclusive(to, PRIVATE)?;
    let written = fill(&mut out).and_then(|_| {
        apply_template(&out, template, parent_dir(to));
        out.sync_all()
    });
    drop(out);
    match written {
        Ok(()) => {
            sync_dir(parent_dir(to));
            Ok(())
        }
        Err(e) => {
            let _ = retry_if_refused(|| fs::remove_file(to));
            Err(e)
        }
    }
}

/// Whether the destination name can be trusted to be what the user meant.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Trust {
    /// The user named this path: follow their symlink, tolerate a
    /// destination that cannot be renamed over.
    UserNamed,
    /// rusk derived this name: whatever sits there may have been planted.
    OwnName,
}

/// Where the mode of the new file comes from (see [`Mode`]).
enum Perms {
    Keep,
    Private,
    /// An already fetched `fstat` of the file being copied.
    Template(fs::Metadata),
}

const PRIVATE: u32 = 0o600;
const UMASK_DEFAULT: u32 = 0o666;
const TEMP_NAME_ATTEMPTS: usize = 32;
/// No write takes anywhere near this long: a temp file this old belongs to
/// a process that died.
pub(crate) const STALE_TEMP_AGE: Duration = Duration::from_secs(60 * 60);

/// The steps tests need to control: the rename (to exercise the in-place
/// fallback), what is then written to in place (to hold it up half-way),
/// the temp name (to plant something exactly there) and the sync of the
/// directory (to see what is there by then).
struct Hooks {
    rename: fn(&Path, &Path) -> io::Result<()>,
    rewrite: fn(&Path) -> io::Result<File>,
    unique: fn() -> u64,
    sync_dir: fn(&Path),
}

const REAL: Hooks = Hooks {
    rename: rename_over,
    rewrite: |path| open_in_place(OpenOptions::new().write(true).create(true).truncate(true), path),
    unique,
    sync_dir,
};

type Fill<'a> = &'a mut dyn FnMut(&mut File) -> io::Result<()>;

fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    retry_if_refused(|| fs::rename(from, to))
}

/// Windows refuses to replace or remove a file that another process holds
/// open without delete sharing (an antivirus scan, an indexer, a reader).
/// That is momentary, so it is tried again briefly before giving up.
fn retry_if_refused(mut action: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let attempts = if cfg!(windows) { 10 } else { 1 };
    let mut result = action();
    for _ in 1..attempts {
        match &result {
            Err(e) if is_refusal(e) => {
                std::thread::sleep(Duration::from_millis(20));
                result = action();
            }
            _ => break,
        }
    }
    result
}

/// Which error it is depends on whether the file is the one to be replaced
/// or the one to be moved or removed. There is no `ErrorKind` for the
/// latter.
fn is_refusal(error: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    error.kind() == io::ErrorKind::PermissionDenied
        || matches!(error.raw_os_error(), Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION))
}

fn replace(
    path: &Path,
    perms: Perms,
    trust: Trust,
    hooks: &Hooks,
    fill: Fill<'_>,
) -> io::Result<Replaced> {
    if trust == Trust::UserNamed && is_special_file(path) {
        return stream_into(path, fill);
    }
    let place = Place::of(path, trust)?;
    let (dest, dir) = (&place.path, place.dir());

    let replaced = replaced_file_metadata(dest);
    // Never readable more widely than the final mode, not even while the
    // content is being written: only a brand-new `Keep` file is created
    // with the umask default it will end up with anyway.
    let (template, create_mode) = match perms {
        Perms::Keep if replaced.is_none() => (None, UMASK_DEFAULT),
        Perms::Keep => (replaced.clone(), PRIVATE),
        Perms::Template(template) => (Some(template), PRIVATE),
        Perms::Private => (None, PRIVATE),
    };

    // `file` is declared last, so it is closed before `temp` removes it.
    let created = create_temp(dir, &place.name, TEMP, create_mode, hooks.unique);
    let (mut temp, mut file, _) = match created {
        Ok(created) => created,
        Err(e)
            if trust == Trust::UserNamed
                && e.kind() == io::ErrorKind::PermissionDenied
                && replaced.is_some() =>
        {
            #[cfg(unix)]
            refuse_links_of_others(&place.links, effective_user())?;
            return rewrite_without_temp(dest, e, fill);
        }
        Err(e) => return Err(no_temp_file(dir, &e)),
    };
    refuse_foreign_symlinks(&place.links, &file)?;
    fill(&mut file)?;
    if let Some(template) = &template {
        apply_template(&file, template, dir);
    }
    file.sync_all()?;
    drop(file);

    match (hooks.rename)(temp.path(), dest) {
        Ok(()) => {
            temp.disarm();
            (hooks.sync_dir)(dir);
            remove_stale_temps(dir, &place.name, dest);
            Ok(Replaced::Atomically)
        }
        Err(rename_error)
            if trust == Trust::UserNamed && cannot_be_renamed_over(&rename_error) =>
        {
            rewrite_in_place(File::open(temp.path()), &mut temp, dest, rename_error, hooks)
        }
        Err(rename_error) => Err(rename_error),
    }
}

/// What is not a regular file has no content to replace: the data is written
/// straight into it.
fn stream_into(path: &Path, fill: Fill<'_>) -> io::Result<Replaced> {
    let mut out = OpenOptions::new().write(true).open(path)?;
    fill(&mut out)?;
    Ok(Replaced::Streamed)
}

/// Whether somebody is rewriting the database at `path` in place, or was
/// cut off at that: then it may hold no more than the beginning.
pub(crate) fn is_being_rewritten(path: &Path) -> bool {
    let path = followed(path);
    let Some(name) = path.file_name() else {
        return false;
    };
    let is_marker = |entry: fs::DirEntry| {
        parse_claim(&entry.file_name(), name).is_some_and(|file| file.part == Part::Marker)
            && entry.file_type().is_ok_and(|kind| kind.is_file())
    };
    fs::read_dir(parent_dir(&path)).is_ok_and(|mut entries| entries.any(|e| e.is_ok_and(is_marker)))
}

/// Writes `data` into a database that is no regular file (`/dev/stdout`, a
/// FIFO); `None` for one that is, or that is yet to be made.
pub(crate) fn write_into_special_file(path: &Path, data: &[u8]) -> Option<io::Result<Replaced>> {
    is_special_file(path).then(|| stream_into(path, &mut |out| io::Write::write_all(out, data)))
}

fn no_temp_file(dir: &Path, error: &io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("cannot create a temporary file in '{}' ({error})", dir.display()),
    )
}

/// Where a file that is about to be replaced really is.
#[derive(Debug)]
struct Place {
    path: PathBuf,
    name: OsString,
    /// The symlinks that were followed to it.
    links: Vec<fs::Metadata>,
}

impl Place {
    fn of(path: &Path, trust: Trust) -> io::Result<Self> {
        let (path, links) = if trust == Trust::UserNamed {
            resolve_symlink(path)?
        } else {
            (path.to_path_buf(), Vec::new())
        };
        let name = path.file_name().map(OsStr::to_os_string).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("'{}' has no file name", path.display()),
            )
        })?;
        Ok(Self { path, name, links })
    }

    fn dir(&self) -> &Path {
        parent_dir(&self.path)
    }
}

/// The save of a database, one step at a time: the temp file its new
/// content goes to, which at the same time tells every other writer that
/// somebody is at it (see [`crate::lock`]). Dropped, it is withdrawn.
///
/// A symlink of the user's own is followed, so the link survives and the
/// file it points to is replaced; a dangling link, or one that belongs to
/// another user, is an error. The mode of the replaced file is kept. Where
/// a rename cannot replace the destination (a bind-mounted file) it is
/// rewritten in place, see [`Replaced::InPlace`]; a failure that a rewrite
/// would hit as well (disk full, no temp file possible) is returned with
/// the old content untouched.
#[derive(Debug)]
pub(crate) struct Claim {
    // Declared first, so it is closed before `temp` removes the file.
    file: Option<File>,
    temp: TempFile,
    place: Place,
    id: u64,
    unlocked: bool,
    /// What the file holds, once it is written.
    content: Option<Fingerprint>,
    made: Instant,
    /// The file as it was then: `made` by the clock of the file system, and
    /// who this writer is.
    as_made: Option<fs::Metadata>,
    /// Earlier claims of this writer whose files could not be removed yet.
    left: Vec<(u64, TempFile)>,
}

/// Somebody else's [`Claim`], as the directory shows it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rival {
    /// The digits in its name. Of two writers waiting for each other, the
    /// one with the lower ones goes first.
    pub(crate) id: u64,
    /// Made without the writer lock of the database.
    pub(crate) unlocked: bool,
    /// Its writer is past the point where it could be stopped: it rewrites
    /// the database in place.
    pub(crate) in_place: bool,
    /// Its temp file was taken away, whatever is still to be seen of it.
    called_off: bool,
    /// When its file was last written to, by the clock of the file system.
    stamp: Option<SystemTime>,
}

/// What became of the rewrite in place of a writer that died during it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CutOff {
    /// The database lacked the end of it, and has it now.
    Completed,
    /// The database holds something else. What was being written is here.
    Kept(PathBuf),
    /// There was nothing left to do.
    Done,
}

impl Claim {
    /// `unlocked`: the writer does not hold the lock of the database.
    pub(crate) fn make(db_path: &Path, unlocked: bool) -> io::Result<Self> {
        Self::at(Place::of(db_path, Trust::UserNamed)?, unlocked, unique)
    }

    fn at(place: Place, unlocked: bool, unique: fn() -> u64) -> io::Result<Self> {
        // As in `replace`: only a brand-new database is created with the
        // umask default it will end up with anyway.
        let mode = match replaced_file_metadata(&place.path) {
            Some(_) => PRIVATE,
            None => UMASK_DEFAULT,
        };
        let suffix = if unlocked { UNLOCKED_TEMP } else { TEMP };
        let (temp, file, id) = create_temp(place.dir(), &place.name, suffix, mode, unique)
            .map_err(|e| no_temp_file(place.dir(), &e))?;
        refuse_foreign_symlinks(&place.links, &file)?;
        Ok(Self {
            as_made: file.metadata().ok(),
            made: Instant::now(),
            file: Some(file),
            temp,
            place,
            id,
            unlocked,
            content: None,
            left: Vec::new(),
        })
    }

    /// Takes this claim back and makes another one on the same database.
    pub(crate) fn renew(mut self) -> io::Result<Self> {
        self.withdraw();
        if self.temp.is_armed() {
            self.left.push((self.id, self.temp));
        }
        Ok(Self {
            left: self.left,
            ..Self::at(self.place, self.unlocked, unique)?
        })
    }

    /// Takes the claim back; what it knows about the place is kept for the
    /// next one, see [`renew`](Self::renew).
    pub(crate) fn withdraw(&mut self) {
        self.file = None;
        self.temp.remove();
    }

    pub(crate) fn is_withdrawn(&self) -> bool {
        self.file.is_none()
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn age(&self) -> Duration {
        self.made.elapsed()
    }

    /// The claims of other writers that are there now.
    pub(crate) fn rivals(&self) -> io::Result<Vec<Rival>> {
        let mut found: Vec<Rival> = Vec::new();
        let mut called_off: Vec<Rival> = Vec::new();
        let mut is_powerless = None;
        for entry in fs::read_dir(self.place.dir())? {
            let entry = entry?;
            let Some(file) = parse_claim(&entry.file_name(), &self.place.name) else {
                continue;
            };
            let ClaimFile { id, unlocked, part } = file;
            if id == self.id {
                continue;
            }
            if self.left.iter().any(|(left, _)| *left == id) {
                let _ = fs::remove_file(entry.path());
                continue;
            }
            if part == Part::CalledOff {
                called_off.push(Rival {
                    id,
                    unlocked,
                    in_place: false,
                    called_off: true,
                    stamp: None,
                });
                continue;
            }
            let in_place = part == Part::Marker;
            // DirEntry::metadata does not follow symlinks.
            let stamp = match entry.metadata() {
                Ok(meta) => {
                    let is_powerless = is_powerless.get_or_insert_with(|| self.powerless());
                    if !meta.is_file() || is_powerless(&meta) {
                        continue;
                    }
                    meta.modified().ok()
                }
                // Gone since it was listed. But there may be a marker since
                // then as well: `finds` tells.
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            // Two files of one writer: the claim, and the marker that goes
            // with a rewrite in place.
            match found.iter_mut().find(|rival| rival.id == id) {
                Some(rival) => {
                    rival.in_place |= in_place;
                    rival.stamp = rival.stamp.max(stamp);
                }
                None => found.push(Rival {
                    id,
                    unlocked,
                    in_place,
                    called_off: false,
                    stamp,
                }),
            }
        }
        for mut rival in called_off {
            if found.iter().any(|other| other.id == rival.id && other.in_place) {
                continue;
            }
            // The marker is older than this name, but a listing may have
            // missed it.
            if self.finds_marker_of(&mut rival) {
                found.retain(|other| other.id != rival.id);
                found.push(rival);
            } else {
                // Could not be removed when it was renamed.
                let _ = fs::remove_file(self.away_from(&rival));
            }
        }
        Ok(found)
    }

    /// Where a file can be replaced by its owner only (`/tmp`), the temp
    /// file of another user is no claim on a database of this one: they
    /// cannot put it in place. This user cannot remove it either, so taken
    /// seriously it would hold up every save for good.
    #[cfg(unix)]
    fn powerless(&self) -> impl Fn(&fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt;
        let owner_and_mode = |meta: fs::Metadata| (meta.uid(), meta.mode());
        let ours = self.as_made.as_ref().map(fs::Metadata::uid);
        let dir = fs::metadata(self.place.dir()).ok().map(owner_and_mode);
        let database = fs::metadata(&self.place.path).ok().map(owner_and_mode);
        move |theirs| match (ours, dir) {
            (Some(ours), Some(dir)) => cannot_replace(theirs.uid(), ours, dir, database),
            _ => false,
        }
    }

    #[cfg(not(unix))]
    fn powerless(&self) -> impl Fn(&fs::Metadata) -> bool {
        |_| false
    }

    /// Whether the rival is still at it.
    pub(crate) fn finds(&self, rival: &mut Rival) -> bool {
        // In this order: a writer that finds its temp file gone begins no
        // rewrite in place, whether or not it has made the marker by then.
        !(rival.called_off || is_gone(&self.temp_of(rival))) || self.finds_marker_of(rival)
    }

    /// Whether the rival is rewriting the database in place by now.
    fn finds_marker_of(&self, rival: &mut Rival) -> bool {
        let marker = self.marker_of(rival);
        let found = if is_gone(&marker) { None } else { self.look_at(&marker) };
        if !rival.in_place && let Some(stamp) = found {
            rival.stamp = stamp;
        }
        rival.in_place = found.is_some();
        rival.in_place
    }

    /// When the file at `path` was last written to, as far as that is known.
    /// `None` where there is no file, or none a writer of this database can
    /// have made: anybody may put something in a directory all can write to.
    fn look_at(&self, path: &Path) -> Option<Option<SystemTime>> {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                (meta.is_file() && !self.powerless()(&meta)).then(|| meta.modified().ok())
            }
            Err(e) => (e.kind() != io::ErrorKind::NotFound).then_some(None),
        }
    }

    /// How long ago the rival's file was written to. Both ends of that are
    /// taken from the clock that stamps the files: on a network disk it is
    /// not this machine's.
    pub(crate) fn age_of(&self, rival: &Rival) -> Duration {
        let made = self.as_made.as_ref().and_then(|meta| meta.modified().ok());
        let now = made.and_then(|made| made.checked_add(self.age()));
        match (now, rival.stamp) {
            (Some(now), Some(stamp)) => now.duration_since(stamp).unwrap_or_default(),
            _ => Duration::ZERO,
        }
    }

    /// Takes the rival's temp file away: the rename that was to put it in
    /// place fails, however late it comes, and so does the last look at it
    /// before a rewrite in place.
    ///
    /// A rival that is past that look cannot be stopped. It is `in_place`
    /// then, and its file is left alone: that is the only complete copy of
    /// what it writes, should it not get to the end.
    pub(crate) fn call_off(&self, rival: &mut Rival) -> io::Result<()> {
        self.call_off_with(rival, &REAL)
    }

    fn call_off_with(&self, rival: &mut Rival, hooks: &Hooks) -> io::Result<()> {
        if self.finds_marker_of(rival) {
            return Ok(());
        }
        let temp = self.temp_of(rival);
        // Windows, and any server that shares files the way it does, may go
        // on listing a removed file for as long as its writer has it open.
        // Under another name it is not taken for a claim meanwhile.
        let away = self.away_from(rival);
        let renamed = match (hooks.rename)(&temp, &away) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            renamed => renamed,
        };
        // Once more, now that it does not find the file any longer: whoever
        // did find it had made the marker before.
        if self.finds_marker_of(rival) {
            rival.called_off = renamed.is_ok();
            return Ok(());
        }
        let taken_away = match renamed {
            Ok(()) => {
                let _ = fs::remove_file(&away);
                Ok(())
            }
            // Not every filesystem renames a file that is open.
            Err(_) => fs::remove_file(&temp),
        };
        match taken_away {
            Err(e) if self.look_at(&temp).is_some() => Err(io::Error::new(
                e.kind(),
                format!(
                    "another save did not get finished, and its file '{}' cannot be removed ({e})",
                    temp.display()
                ),
            )),
            _ => {
                rival.called_off = true;
                Ok(())
            }
        }
    }

    /// The rival's temp file. It does not have to be there.
    fn temp_of(&self, rival: &Rival) -> PathBuf {
        let suffix = if rival.unlocked { UNLOCKED_TEMP } else { TEMP };
        self.place.dir().join(temp_name(&self.place.name, rival.id, suffix))
    }

    /// The name it gets when it is called off.
    fn away_from(&self, rival: &Rival) -> PathBuf {
        self.temp_of(rival).with_extension(CALLED_OFF_TEMP)
    }

    /// The marker beside it while it rewrites the database in place.
    pub(crate) fn marker_of(&self, rival: &Rival) -> PathBuf {
        self.temp_of(rival).with_extension(IN_PLACE_TEMP)
    }

    /// Where all is that a rival writes that is `in_place`: in its temp
    /// file, whichever of its two names that has by now. (Without a marker,
    /// a file that was called off may hold half of it.)
    pub(crate) fn copy_of(&self, rival: &Rival) -> PathBuf {
        let (temp, away) = (self.temp_of(rival), self.away_from(rival));
        // In this order: that is how it moves.
        if self.look_at(&temp).is_none() && self.look_at(&away).is_some() {
            away
        } else {
            temp
        }
    }

    /// Ends the rewrite in place of a rival that died during it. All it was
    /// writing is in its temp file, and the database holds the beginning of
    /// that, or nothing yet: it gets the rest. If it holds anything else
    /// (the rewrite had not begun, or somebody has repaired the file), it
    /// stays as it is and the temp file is kept.
    ///
    /// This writes to the database, so it takes the turn of this writer. And
    /// what it writes to is the very file it has compared: the writer may have
    /// waited for the marker to go, and whoever can make one can put a link to
    /// another file of the user's in place of the database meanwhile.
    pub(crate) fn settle(&self, rival: &Rival) -> io::Result<CutOff> {
        let copy = self.copy_of(rival);
        if self.look_at(&copy).is_none() {
            return Ok(CutOff::Done);
        }
        let all = open_to_look(&copy).and_then(|mut file| read_all(&mut file));
        let mut in_place = open_in_place(OpenOptions::new().read(true).write(true), &self.place.path);
        let begun = match &mut in_place {
            Ok(database) => read_all(database),
            // One that cannot be written to may still be complete.
            Err(_) => open_to_look(&self.place.path)
                .and_then(|mut database| regular(&database).and_then(|_| read_all(&mut database))),
        };
        let rest = match (&all, &begun) {
            // An empty list was to be saved: there is nothing to keep.
            (Ok(all), _) if all.is_empty() => Some(&all[..]),
            (Ok(all), Ok(begun)) => all.strip_prefix(&begun[..]),
            // Another user's perhaps, or no database there any more.
            _ => None,
        };
        let Some(rest) = rest else {
            let mut temp = TempFile {
                path: Some(self.temp_of(rival)),
            };
            return Ok(temp.keep().map_or(CutOff::Done, CutOff::Kept));
        };
        if !rest.is_empty() {
            // At its place, not "at the end": if the writer is alive after
            // all, both write the same bytes to the same place.
            let mut database = in_place?;
            let at = begun.as_ref().map_or(0, Vec::len) as u64;
            io::Seek::seek(&mut database, io::SeekFrom::Start(at))?;
            io::Write::write_all(&mut database, rest)?;
            database.sync_all()?;
        }
        let _ = retry_if_refused(|| fs::remove_file(&copy));
        Ok(if rest.is_empty() { CutOff::Done } else { CutOff::Completed })
    }

    /// Declares the rewrite in place of a dead rival over.
    pub(crate) fn remove_marker_of(&self, rival: &Rival) {
        let marker = self.marker_of(rival);
        let _ = retry_if_refused(|| fs::remove_file(&marker));
    }

    /// Writes the new content to the temp file, down to the disk. Done
    /// again (the database turned out to have changed), it replaces what
    /// was written the first time.
    pub(crate) fn write(&mut self, data: &[u8]) -> io::Result<()> {
        let file = self.file.as_mut().ok_or_else(withdrawn)?;
        if io::Seek::stream_position(file)? > 0 {
            file.set_len(0)?;
            io::Seek::rewind(file)?;
        }
        // Before the content: by now there may be a database that was not
        // there when the file was made, and a private one.
        if let Some(template) = replaced_file_metadata(&self.place.path) {
            apply_template(file, &template, self.place.dir());
        }
        io::Write::write_all(file, data)?;
        self.content = Some(Fingerprint::of(data));
        file.sync_all()
    }

    /// Replaces the database by what was [written](Self::write). `None`:
    /// this claim had been called off, and nothing was replaced.
    pub(crate) fn put_in_place(self) -> io::Result<Option<Replaced>> {
        self.put_in_place_with(&REAL)
    }

    fn put_in_place_with(mut self, hooks: &Hooks) -> io::Result<Option<Replaced>> {
        // Closed before the rename: some filesystems refuse to rename an open
        // file (a VirtualBox shared folder), others put it off.
        let written = self.file.take().and_then(|file| file.metadata().ok());
        let rename_error = match (hooks.rename)(self.temp.path(), &self.place.path) {
            Ok(()) => {
                self.temp.disarm();
                (hooks.sync_dir)(self.place.dir());
                return Ok(Some(Replaced::Atomically));
            }
            Err(e) => e,
        };
        if rename_error.kind() == io::ErrorKind::NotFound || !self.temp.is_there() {
            let replaced = written.is_some_and(|written| self.is_in_place(&written));
            return Ok(replaced.then_some(Replaced::Atomically));
        }
        if !cannot_be_renamed_over(&rename_error) {
            return Err(rename_error);
        }
        // A rename happens or fails, but from the first byte written in
        // place on there is no stopping. So the marker that says so comes
        // first, and only then a last look at the claim: whoever calls it
        // off looks for the marker again afterwards, and finds it.
        let temp = self.temp.path().to_path_buf();
        let marker_path = temp.with_extension(IN_PLACE_TEMP);
        let marker_file = create_exclusive(&marker_path, PRIVATE)
            .map_err(|e| no_temp_file(self.place.dir(), &e))?;
        let mut marker = TempFile {
            path: Some(marker_path),
        };
        // On the disk as well: after a power cut the database may hold the
        // beginning only, and it is the marker that tells the temp file with
        // all of it from what a dead writer has left behind. Often they are
        // not even on the same disk (a file mounted into a container).
        marker_file.sync_all()?;
        drop(marker_file);
        (hooks.sync_dir)(self.place.dir());
        // The last look and the opening of what is to be copied are one: in
        // between, the file could be taken away.
        let replaced = match open_to_look(&temp) {
            Ok(source) => {
                let dest = &self.place.path;
                rewrite_in_place(Ok(source), &mut self.temp, dest, rename_error, hooks).map(Some)
            }
            Err(_) => Ok(None),
        };
        let away = temp.with_extension(CALLED_OFF_TEMP);
        if self.temp.is_armed() {
            // Removed before the marker, which is what others go by, and
            // under both its names: whoever called it off too late has left
            // it here.
            self.temp.remove();
            let _ = retry_if_refused(|| fs::remove_file(&away));
        } else if temp.exists() || away.exists() {
            // To be kept, but it could not get another name. Without the
            // marker the next save would remove it; with it, that one
            // completes what is only begun here.
            marker.disarm();
        }
        replaced
    }

    /// Whether the file of this claim, `written`, is the database now. A
    /// rename that finds nothing to rename may be one that was done already:
    /// over a network the answer can get lost, and the question asked again.
    #[cfg(unix)]
    fn is_in_place(&self, written: &fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt;
        let same_file = fs::metadata(&self.place.path)
            .is_ok_and(|db| (db.dev(), db.ino()) == (written.dev(), written.ino()));
        // The number of a file that was removed goes to the next one made.
        same_file
            && fs::read(&self.place.path)
                .is_ok_and(|data| self.content == Some(Fingerprint::of(&data)))
    }

    #[cfg(not(unix))]
    fn is_in_place(&self, _written: &fs::Metadata) -> bool {
        false
    }
}

/// Opens a file to find out whether it is there: what a network disk tells
/// about one that is not opened may be old. If by now it is something else
/// (a link, a FIFO), it is not followed, and nobody is waited for.
pub(crate) fn open_to_look(path: &Path) -> io::Result<File> {
    open_as_is(OpenOptions::new().read(true), path)
}

/// Opens what is at `path` itself: no link is followed, and a FIFO is not
/// waited at.
pub(crate) fn open_as_is(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options.open(path)
}

/// Opens a file that is written to where it is. The links to it have been
/// followed by now (see [`Place`]), so one at `path` is none the user knows
/// of.
fn open_in_place(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    let file = open_as_is(options, path)?;
    regular(&file)?;
    Ok(file)
}

fn read_all(file: &mut impl io::Read) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    Ok(data)
}

/// Anything but a clear "not there" is a no.
fn is_gone(path: &Path) -> bool {
    open_to_look(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

fn withdrawn() -> io::Error {
    io::Error::other("the temporary file was given up")
}

/// See [`Claim::powerless`]. `dir` and `database` are owner and mode.
#[cfg(unix)]
fn cannot_replace(them: u32, us: u32, dir: (u32, u32), database: Option<(u32, u32)>) -> bool {
    const STICKY: u32 = 0o1000;
    let (dir_owner, dir_mode) = dir;
    dir_mode & STICKY != 0
        && ![us, 0, dir_owner].contains(&them)
        && database.is_none_or(|(owner, mode)| owner == us && mode & 0o022 == 0)
}

/// The rename failures that say "this destination cannot be replaced by a
/// rename" (a mount point, a filesystem that refuses to replace), as
/// opposed to "this write cannot succeed" (disk full, quota, I/O error):
/// for the latter an in-place rewrite would only truncate the old content
/// and then fail as well.
fn cannot_be_renamed_over(error: &io::Error) -> bool {
    use io::ErrorKind::*;
    matches!(
        error.kind(),
        ResourceBusy | CrossesDevices | PermissionDenied | Unsupported | AlreadyExists
    )
}

/// The fallback for destinations that cannot be renamed over. The complete
/// new content already sits in the temp file (`source`), so a failure
/// half-way leaves that file behind as the only full copy instead of
/// deleting it.
fn rewrite_in_place(
    source: io::Result<File>,
    temp: &mut TempFile,
    dest: &Path,
    rename_error: io::Error,
    hooks: &Hooks,
) -> io::Result<Replaced> {
    let opened = source.and_then(|source| Ok((source, (hooks.rewrite)(dest)?)));
    let (mut source, mut out) = match opened {
        Ok(files) => files,
        // Nothing was touched yet: report the rename, drop the temp file.
        Err(open_error) => {
            return Err(io::Error::new(
                rename_error.kind(),
                format!("{rename_error}; rewriting in place failed too: {open_error}"),
            ));
        }
    };
    match io::copy(&mut source, &mut out).and_then(|_| out.sync_all()) {
        Ok(()) => Ok(Replaced::InPlace(rename_error)),
        Err(copy_error) => {
            let kept = temp.keep().map_or_else(String::new, |kept| {
                format!(" — the complete new content was kept in '{}'", kept.display())
            });
            Err(io::Error::new(
                copy_error.kind(),
                format!("{rename_error}; rewriting in place failed half-way ({copy_error}){kept}"),
            ))
        }
    }
}

/// Generated output in a directory that allows no temp file next to it:
/// the existing file is rewritten directly, as a plain `fs::write` would.
fn rewrite_without_temp(dest: &Path, reason: io::Error, fill: Fill<'_>) -> io::Result<Replaced> {
    let mut out = open_in_place(OpenOptions::new().write(true).truncate(true), dest)?;
    fill(&mut out)?;
    out.sync_all()?;
    Ok(Replaced::InPlace(reason))
}

/// Something that exists but is neither a regular file nor a directory: a
/// character device, a FIFO, a socket. Checked through symlinks
/// (`/dev/stdout` is one).
pub(crate) fn is_special_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| !meta.is_file() && !meta.is_dir())
}

/// A symlinked destination is replaced where it really lives, so the link
/// stays a link (dotfiles, synced folders). Only an actual symlink is
/// resolved; every other path is used exactly as given. Returns what the
/// system says about the links themselves along with the target.
fn resolve_symlink(path: &Path) -> io::Result<(PathBuf, Vec<fs::Metadata>)> {
    match fs::symlink_metadata(path) {
        // Callers name the path in their own message.
        Ok(link) if link.file_type().is_symlink() => match fs::metadata(path) {
            Ok(_) => Ok(follow(path)),
            Err(e) => Err(io::Error::new(
                e.kind(),
                format!("it is a symbolic link whose target cannot be resolved ({e})"),
            )),
        },
        _ => Ok((path.to_path_buf(), Vec::new())),
    }
}

/// `path` with a symbolic link (or a chain of them) followed to the file
/// it names, a relative target read against the directory of its link.
/// Anything that is no link is returned as given; so is a chain that does
/// not end (the write itself reports a loop of links).
///
/// The link is read, never resolved with `canonicalize`: that opens the
/// file and asks the OS for its name, and on Windows a database that
/// another writer is replacing at that very moment answers with the name
/// of its deleted-file holding area (`\\?\C:\$Extend\$Deleted\...`), where
/// neither a lock file nor a temp file can be made.
pub(crate) fn followed(path: &Path) -> PathBuf {
    follow(path).0
}

/// [`followed`], with every link on the way: the first may be the user's own
/// and lead to a directory where somebody else has put the next one.
fn follow(path: &Path) -> (PathBuf, Vec<fs::Metadata>) {
    const HOPS: usize = 40;
    let look = |path: &Path| fs::symlink_metadata(path).ok().filter(|meta| meta.file_type().is_symlink());
    let mut current = path.to_path_buf();
    let mut links = Vec::new();
    for _ in 0..HOPS {
        let Some(link) = look(&current) else {
            break;
        };
        let Ok(target) = fs::read_link(&current) else {
            break;
        };
        // What was read has to be what the link says whose owner counts.
        if !look(&current).is_some_and(|now| is_same_link(&link, &now)) {
            continue;
        }
        links.push(link);
        current = match current.parent() {
            Some(dir) if !target.is_absolute() && !dir.as_os_str().is_empty() => dir.join(target),
            _ => target,
        };
    }
    (current, links)
}

#[cfg(unix)]
fn is_same_link(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    let told = |meta: &fs::Metadata| (meta.dev(), meta.ino(), meta.uid(), meta.ctime(), meta.ctime_nsec());
    told(a) == told(b)
}

#[cfg(not(unix))]
fn is_same_link(_: &fs::Metadata, _: &fs::Metadata) -> bool {
    true
}

/// Links are followed only when they are the user's own (or root's): in a
/// directory other people can write to, anyone may have put a link to
/// `~/.ssh/authorized_keys` where the database used to be. The owner of
/// the temp file just created tells who "the user" is.
#[cfg(unix)]
fn refuse_foreign_symlinks(links: &[fs::Metadata], created_by_us: &File) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    if links.is_empty() {
        return Ok(());
    }
    refuse_links_of_others(links, created_by_us.metadata()?.uid())
}

#[cfg(not(unix))]
fn refuse_foreign_symlinks(_links: &[fs::Metadata], _created_by_us: &File) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn refuse_links_of_others(links: &[fs::Metadata], user: u32) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    if links.iter().all(|link| may_follow(link.uid(), user)) {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "it is a symbolic link that belongs to another user, or leads to one; refusing to follow it",
    ))
}

#[cfg(unix)]
fn may_follow(link_owner: u32, user: u32) -> bool {
    link_owner == user || link_owner == 0
}

/// The file behind `path`, for a writer that does not go through a
/// [`Claim`] (SQLite writes to the database itself): links are followed
/// under the same rule.
#[cfg(feature = "backend-sqlite")]
pub(crate) fn resolve_own_links(path: &Path) -> io::Result<PathBuf> {
    let (path, links) = resolve_symlink(path)?;
    #[cfg(unix)]
    refuse_links_of_others(&links, effective_user())?;
    #[cfg(not(unix))]
    let _ = links;
    Ok(path)
}

/// Whether `file`, which lies beside the database at `path` and is taken for
/// a part of it, is something the owner of the database would not have there:
/// no regular file, or one of somebody who may not change the database (see
/// [`cannot_replace`]).
#[cfg(feature = "backend-sqlite")]
pub(crate) fn is_planted(file: &fs::Metadata, path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let owner_and_mode = |meta: fs::Metadata| (meta.uid(), meta.mode());
        let database = fs::metadata(path).ok().map(owner_and_mode);
        if let Ok(dir) = fs::metadata(parent_dir(path)).map(owner_and_mode)
            && cannot_replace(file.uid(), effective_user(), dir, database)
        {
            return true;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    !file.is_file()
}

/// Opens the database behind `path` to empty it, if it is a regular file.
#[cfg(feature = "backend-sqlite")]
pub(crate) fn empty_in_place(path: &Path) -> io::Result<()> {
    open_in_place(OpenOptions::new().write(true).truncate(true), path)?.sync_all()
}

/// Who the user is where nothing has been created that would tell.
#[cfg(unix)]
fn effective_user() -> u32 {
    // SAFETY: `geteuid` reads one process property and cannot fail.
    unsafe { libc::geteuid() }
}

/// Metadata of the regular file about to be replaced, if there is one. The
/// entry is inspected without following it: the user's own links have been
/// followed by now (see [`Place`]), and one that was planted must not lend
/// its target's mode.
fn replaced_file_metadata(dest: &Path) -> Option<fs::Metadata> {
    fs::symlink_metadata(dest).ok().filter(|meta| meta.file_type().is_file())
}

pub(crate) fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn create_exclusive(path: &Path, mode: u32) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path)
}

fn create_temp(
    dir: &Path,
    name: &OsStr,
    suffix: &str,
    mode: u32,
    unique: fn() -> u64,
) -> io::Result<(TempFile, File, u64)> {
    for _ in 0..TEMP_NAME_ATTEMPTS {
        let id = unique();
        let path = dir.join(temp_name(name, id, suffix));
        match create_exclusive(&path, mode) {
            Ok(file) => return Ok((TempFile { path: Some(path) }, file, id)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "every candidate name is taken",
    ))
}

/// The temp file of a write, and of a database save under the writer lock.
const TEMP: &str = "tmp";
/// That of a database save without the lock.
const UNLOCKED_TEMP: &str = "unlocked.tmp";
/// What `tmp` turns into in the name of the marker that says a database is
/// being rewritten in place.
const IN_PLACE_TEMP: &str = "inplace.tmp";
/// What `tmp` turns into in the name of a claim that was called off.
const CALLED_OFF_TEMP: &str = "gone.tmp";

fn temp_extension(id: u64, suffix: &str) -> String {
    format!("{id:016x}.{suffix}")
}

/// What a save over ssh appends to the name of the database, for a rusk on
/// the remote to take its temp file for a [`Claim`] made without the lock.
#[cfg(any(feature = "backend-http", feature = "backend-ssh"))]
pub(crate) fn unlocked_temp_extension() -> String {
    temp_extension(unique(), UNLOCKED_TEMP)
}

fn temp_name(name: &OsStr, id: u64, suffix: &str) -> OsString {
    let mut temp_name = name.to_os_string();
    temp_name.push(".");
    temp_name.push(temp_extension(id, suffix));
    temp_name
}

/// Takes a [`temp_name`] of `name` apart into the digits and the suffix:
/// `<name>.<16 lowercase hex digits>.<suffix>`, which is nothing a user
/// would name a file of their own. Compared as bytes: not every name is
/// UTF-8.
fn parse_temp_name<'a>(candidate: &'a OsStr, name: &OsStr) -> Option<(u64, &'a str)> {
    let rest = candidate
        .as_encoded_bytes()
        .strip_prefix(name.as_encoded_bytes())?
        .strip_prefix(b".")?;
    let (hex, suffix) = std::str::from_utf8(rest).ok()?.split_once('.')?;
    let id = is_temp_id(hex).then(|| u64::from_str_radix(hex, 16).ok())??;
    Some((id, suffix))
}

fn is_temp_id(hex: &str) -> bool {
    hex.len() == 16 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_temp_name_of(candidate: &OsStr, name: &OsStr) -> bool {
    parse_temp_name(candidate, name).is_some_and(|(_, suffix)| suffix == TEMP)
}

/// What the name of a file says that belongs to a claim on a database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClaimFile {
    id: u64,
    /// The claim was made without the writer lock.
    unlocked: bool,
    part: Part,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// The claim itself: the temp file with the new content.
    Claim,
    /// The marker of a rewrite in place.
    Marker,
    /// The temp file of a claim that was called off.
    CalledOff,
}

/// Takes the name of a file apart that belongs to a claim on the database
/// `name`.
fn parse_claim(candidate: &OsStr, name: &OsStr) -> Option<ClaimFile> {
    let (id, suffix) = parse_temp_name(candidate, name)?;
    let (unlocked, suffix) = match suffix.strip_prefix("unlocked.") {
        Some(suffix) => (true, suffix),
        None => (false, suffix),
    };
    let part = match suffix {
        TEMP => Part::Claim,
        IN_PLACE_TEMP => Part::Marker,
        CALLED_OFF_TEMP => Part::CalledOff,
        _ => return None,
    };
    Some(ClaimFile { id, unlocked, part })
}

/// The id in the name of the directory that a save over ssh works in, next to
/// the database: `.rusk.<id>` (see `transport::ssh_write_command`).
fn parse_work_dir(candidate: &OsStr) -> Option<&str> {
    let id = candidate.to_str()?.strip_prefix(".rusk.")?;
    is_temp_id(id).then_some(id)
}

/// Removes such a directory, and what the save had in it of the database whose
/// `.backup` is called `name`. By its descriptor: whoever may write next to the
/// database can put a link to another directory in its place.
#[cfg(unix)]
fn remove_work_dir(path: &Path, id: &str, name: &OsStr) {
    use std::os::fd::AsRawFd;
    use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
    let Ok(dir) = options.open(path) else {
        return;
    };
    let database = name.as_bytes().strip_suffix(b".backup").unwrap_or(name.as_bytes());
    let temp = [database, format!(".{id}.{UNLOCKED_TEMP}").as_bytes()].concat();
    for file in [name.as_bytes(), &temp] {
        if let Ok(file) = std::ffi::CString::new(file) {
            // SAFETY: an open descriptor, and a string with its zero.
            unsafe { libc::unlinkat(dir.as_raw_fd(), file.as_ptr(), 0) };
        }
    }
    let _ = fs::remove_dir(path);
}

#[cfg(not(unix))]
fn remove_work_dir(_: &Path, _: &str, _: &OsStr) {}

/// Unique temp names are never reused, so what a killed process left
/// behind would stay forever. Best effort, and only files old enough that
/// no running write can still own them. Ages are measured against the
/// file just written, not the local clock: on a network filesystem the two
/// may disagree by more than the threshold.
fn remove_stale_temps(dir: &Path, name: &OsStr, just_written: &Path) {
    let now = fs::metadata(just_written)
        .and_then(|meta| meta.modified())
        .unwrap_or_else(|_| SystemTime::now());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let work_dir = parse_work_dir(&file_name);
        if work_dir.is_none() && !is_temp_name_of(&file_name, name) {
            continue;
        }
        // DirEntry::metadata does not follow symlinks.
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > STALE_TEMP_AGE);
        match work_dir {
            _ if !stale => {}
            Some(id) => remove_work_dir(&entry.path(), id, name),
            None => {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// Unpredictable enough that another local user cannot pre-create every
/// candidate name; uniqueness itself is guaranteed by `create_new`.
pub(crate) fn unique() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);

    // RandomState is seeded from the OS once per process.
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    hasher.write_u64(SEQUENCE.fetch_add(1, Ordering::Relaxed));
    if let Ok(now) = SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        hasher.write_u128(now.as_nanos());
    }
    hasher.finish()
}

/// Removes the temp file unless it was renamed away or deliberately kept.
#[derive(Debug)]
struct TempFile {
    path: Option<PathBuf>,
}

impl TempFile {
    fn path(&self) -> &Path {
        self.path.as_deref().expect("the temp path is set until consumed")
    }

    /// The rename moved the file: there is nothing left to remove.
    fn disarm(&mut self) {
        self.path = None;
    }

    /// Whether there may be something left to remove.
    fn is_armed(&self) -> bool {
        self.path.is_some()
    }

    /// Whether nobody has removed the file. It is opened to find out:
    /// Windows may still show a file that is on its way out.
    fn is_there(&self) -> bool {
        open_to_look(self.path()).is_ok()
    }

    /// Removes the file. One that cannot be removed now is tried again when
    /// this is dropped.
    fn remove(&mut self) {
        let Some(path) = &self.path else {
            return;
        };
        match retry_if_refused(|| fs::remove_file(path)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {}
            _ => self.disarm(),
        }
    }

    /// Leaves the content on disk and returns where, if it still is there.
    /// It moves to an `.unsaved` name: under its temp name, or the one it
    /// got when it was called off, the next successful write would sweep it
    /// away as a leftover.
    fn keep(&mut self) -> Option<PathBuf> {
        let temp = self.path.take().expect("the temp path is set until consumed");
        let unsaved = temp.with_extension("unsaved");
        let away = temp.with_extension(CALLED_OFF_TEMP);
        // In this order: that is how it moves.
        for path in [temp, away] {
            match rename_over(&path, &unsaved) {
                Ok(()) => return Some(unsaved),
                Err(_) if path.exists() => return Some(path),
                Err(_) => {}
            }
        }
        None
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        self.remove();
    }
}

/// Gives `file` the mode of `template`. Best effort: the file was created
/// owner-only, so a filesystem that cannot chmod (FAT, some network
/// mounts) leaves it too strict, never too open.
///
/// Owner and group follow the template only when the directory belongs to
/// the same user as the template — root saving a user's database in that
/// user's own directory must not take the file away from them. Anywhere
/// else the owner of whatever sat at the path proves nothing, and the new
/// file stays with the user who wrote it.
#[cfg(unix)]
fn apply_template(file: &File, template: &fs::Metadata, dir: &Path) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, fchown};

    let their_own_directory = fs::metadata(dir).is_ok_and(|dir| dir.uid() == template.uid());
    if their_own_directory && let Ok(own) = file.metadata() {
        // Owner before mode (chown may clear mode bits). Only root can give
        // a file away, and a group needs membership: failing is normal.
        if (own.uid() != template.uid() || own.gid() != template.gid())
            && fchown(file, Some(template.uid()), Some(template.gid())).is_err()
            && own.gid() != template.gid()
        {
            let _ = fchown(file, None, Some(template.gid()));
        }
    }
    // Permission bits only: a data file never inherits setuid/setgid/sticky.
    let _ = file.set_permissions(fs::Permissions::from_mode(template.mode() & 0o777));
}

#[cfg(not(unix))]
fn apply_template(_file: &File, _template: &fs::Metadata, _dir: &Path) {}

/// Makes the rename itself durable. Best effort: some filesystems cannot
/// fsync a directory, and the file content is already safe either way.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[cfg(unix)]
    pub(crate) fn make_fifo(path: &Path) {
        use std::os::unix::ffi::OsStrExt;
        let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path, and nothing else is passed.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
    }

    /// More than a FIFO takes in at once: whoever writes this fails when the
    /// reader goes away after the beginning. (After all of it nothing need
    /// fail: whether a FIFO can be synced is different everywhere.)
    #[cfg(unix)]
    static TOO_MUCH_FOR_A_FIFO: [u8; 1 << 20] = [b'n'; 1 << 20];

    /// A rewrite in place that goes into a FIFO, which [`open_in_place`] would
    /// not open: it waits for a reader, and fails when that is gone.
    #[cfg(unix)]
    const REFUSED_BUT_FOR_A_FIFO: Hooks = Hooks {
        rename: refused_rename,
        rewrite: |path| OpenOptions::new().write(true).open(path),
        ..REAL
    };

    /// See [`TOO_MUCH_FOR_A_FIFO`].
    #[cfg(unix)]
    fn read_the_beginning(fifo: &Path) {
        let mut beginning = [0; 10];
        io::Read::read_exact(&mut File::open(fifo).unwrap(), &mut beginning).unwrap();
        assert_eq!(beginning, [b'n'; 10]);
    }

    /// Lets a writer go that waits at the FIFO for a reader, should the test
    /// fail before there is one: the test would never end.
    #[cfg(unix)]
    struct NobodyIsLeftWaitingAt<'a>(&'a Path);

    #[cfg(unix)]
    impl Drop for NobodyIsLeftWaitingAt<'_> {
        fn drop(&mut self) {
            if std::thread::panicking() {
                // Not waited for: the writer may not be there yet, or be gone.
                let fifo = self.0.to_path_buf();
                std::thread::spawn(move || fs::read(fifo));
            }
        }
    }

    pub(crate) fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// `replace` with a byte payload.
    fn replace_with(
        path: &Path,
        perms: Perms,
        trust: Trust,
        hooks: &Hooks,
        data: &[u8],
    ) -> io::Result<Replaced> {
        replace(path, perms, trust, hooks, &mut |out| {
            io::Write::write_all(out, data)
        })
    }

    /// A save of the database, all steps in a row and nobody else there.
    fn save(path: &Path, data: &[u8]) -> io::Result<Replaced> {
        save_with(path, &REAL, data)
    }

    fn save_with(path: &Path, hooks: &Hooks, data: &[u8]) -> io::Result<Replaced> {
        let mut claim = Claim::at(Place::of(path, Trust::UserNamed)?, false, hooks.unique)?;
        claim.write(data)?;
        let replaced = claim.put_in_place_with(hooks)?;
        Ok(replaced.expect("nobody called it off"))
    }

    #[test]
    fn creates_and_replaces_without_leaving_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");

        assert!(matches!(
            save(&path, b"one").unwrap(),
            Replaced::Atomically
        ));
        assert_eq!(fs::read(&path).unwrap(), b"one");

        save(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(names_in(dir.path()), ["tasks.json"]);
    }

    #[test]
    fn a_bare_relative_file_name_has_a_usable_parent() {
        assert_eq!(parent_dir(Path::new("tasks.json")), Path::new("."));
        assert_eq!(parent_dir(Path::new("db/tasks.json")), Path::new("db"));
    }

    #[test]
    fn a_failed_write_keeps_the_old_content_and_removes_the_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        fs::write(&path, "old").unwrap();

        let result = replace(&path, Perms::Keep, Trust::UserNamed, &REAL, &mut |out| {
            io::Write::write_all(out, b"half of the new cont")?;
            Err(io::Error::other("disk full"))
        });

        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(names_in(dir.path()), ["tasks.json"]);
    }

    /// The replaced file is a new inode: whoever still holds the old one
    /// (a hard link here, an open reader in real life) keeps the old,
    /// complete content.
    #[test]
    #[cfg(unix)]
    fn the_old_file_is_never_rewritten_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let witness = dir.path().join("witness");
        fs::write(&path, "old").unwrap();
        fs::hard_link(&path, &witness).unwrap();

        save(&path, b"new").unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(fs::read_to_string(&witness).unwrap(), "old");
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    fn chmod(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// None of the modes is the 0600 the temp file is created with, so
    /// each of them has to be applied to come out right.
    #[test]
    #[cfg(unix)]
    fn keep_preserves_the_mode_of_the_replaced_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        for mode in [0o640, 0o664, 0o444] {
            let _ = fs::remove_file(&path);
            fs::write(&path, "old").unwrap();
            chmod(&path, mode);
            save(&path, b"new").unwrap();
            assert_eq!(mode_of(&path), mode, "mode {mode:o} was not kept");
            assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        }
    }

    #[test]
    #[cfg(unix)]
    fn private_files_and_copies_as_private_as_their_source() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tasks.json");
        fs::write(&db, "db").unwrap();
        chmod(&db, 0o640);

        let draft = dir.path().join("editor.draft");
        fs::write(&draft, "older draft").unwrap();
        chmod(&draft, 0o644);
        replace_aux_file(&draft, b"draft", Mode::Private).unwrap();
        assert_eq!(mode_of(&draft), 0o600);

        // A stale read-only copy does not stop the next one (rename does
        // not need write access to the file it replaces).
        let backup = dir.path().join("tasks.json.backup");
        fs::write(&backup, "stale").unwrap();
        chmod(&backup, 0o444);
        copy_to_aux_file(&db, &backup).unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), "db");
        assert_eq!(mode_of(&backup), 0o640);

        // A copy made from the content (a SQLite image) takes the mode too.
        chmod(&backup, 0o644);
        replace_aux_file_like(&backup, b"image", &db).unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), "image");
        assert_eq!(mode_of(&backup), 0o640);
        let kept = dir.path().join("tasks.json.before_restore");
        write_new_file_like(&kept, b"image", &db).unwrap();
        assert_eq!(mode_of(&kept), 0o640);
        let err = write_new_file_like(&kept, b"later", &db).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&kept).unwrap(), "image");
    }

    #[test]
    #[cfg(unix)]
    fn a_user_symlink_is_followed_and_survives() {
        let dir = tempfile::tempdir().unwrap();
        let real_dir = dir.path().join("real");
        fs::create_dir(&real_dir).unwrap();
        let real = real_dir.join("tasks.json");
        let link = dir.path().join("tasks.json");
        fs::write(&real, "old").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        save(&link, b"new").unwrap();

        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "new");
        assert_eq!(names_in(&real_dir), ["tasks.json"]);
    }

    /// Whose link it is cannot be staged without a second account; the
    /// rule itself can be pinned.
    #[test]
    #[cfg(unix)]
    fn only_the_users_own_links_and_roots_are_followed() {
        assert!(may_follow(1000, 1000));
        assert!(may_follow(0, 1000));
        assert!(!may_follow(1001, 1000));
        // Not even root writes through a link somebody else planted.
        assert!(!may_follow(1000, 0));
    }

    #[test]
    #[cfg(unix)]
    fn a_dangling_user_symlink_is_an_error_and_stays_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("tasks.json");
        std::os::unix::fs::symlink(dir.path().join("unmounted/tasks.json"), &link).unwrap();

        let err = save(&link, b"new").unwrap_err();

        assert!(err.to_string().contains("symbolic link"), "{err}");
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(names_in(dir.path()), ["tasks.json"]);
    }

    #[test]
    #[cfg(unix)]
    fn a_planted_symlink_at_an_own_name_is_replaced_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim.txt");
        let backup = dir.path().join("tasks.json.backup");
        fs::write(&victim, "do not touch").unwrap();
        chmod(&victim, 0o604);
        std::os::unix::fs::symlink(&victim, &backup).unwrap();

        replace_aux_file(&backup, b"backup", Mode::Keep).unwrap();

        assert_eq!(fs::read_to_string(&victim).unwrap(), "do not touch");
        assert!(fs::symlink_metadata(&backup).unwrap().file_type().is_file());
        assert_eq!(fs::read_to_string(&backup).unwrap(), "backup");
        // The victim's mode was not borrowed through the link either.
        assert_ne!(mode_of(&backup), 0o604);
    }

    #[cfg(unix)]
    fn planted_then_free() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static CALLS: AtomicU64 = AtomicU64::new(0);
        if CALLS.fetch_add(1, Ordering::Relaxed) == 0 {
            0xaaaa
        } else {
            0xbbbb
        }
    }

    /// The temp file is opened with O_EXCL: something already sitting at
    /// the chosen name — a symlink to a victim here — is never opened, let
    /// alone truncated; another name is picked.
    #[test]
    #[cfg(unix)]
    fn a_symlink_planted_at_the_temp_name_itself_is_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let victim = dir.path().join("victim.txt");
        let planted = dir.path().join("tasks.json.000000000000aaaa.tmp");
        fs::write(&victim, "do not touch").unwrap();
        std::os::unix::fs::symlink(&victim, &planted).unwrap();
        let hooks = Hooks {
            unique: planted_then_free,
            ..REAL
        };

        save_with(&path, &hooks, b"new").unwrap();

        assert_eq!(fs::read_to_string(&victim).unwrap(), "do not touch");
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert!(fs::symlink_metadata(&planted).unwrap().file_type().is_symlink());
    }

    #[test]
    fn copy_to_new_file_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("tasks.json");
        let to = dir.path().join("tasks.json.before_restore");
        fs::write(&from, "current").unwrap();

        copy_to_new_file(&from, &to).unwrap();
        assert_eq!(fs::read_to_string(&to).unwrap(), "current");

        fs::write(&from, "later").unwrap();
        let err = copy_to_new_file(&from, &to).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&to).unwrap(), "current");
    }

    #[test]
    #[cfg(unix)]
    fn copy_to_new_file_refuses_a_planted_symlink_and_copies_the_mode() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("tasks.json");
        let victim = dir.path().join("victim.txt");
        let planted = dir.path().join("tasks.json.before_restore");
        fs::write(&from, "current").unwrap();
        chmod(&from, 0o640);
        fs::write(&victim, "do not touch").unwrap();
        std::os::unix::fs::symlink(&victim, &planted).unwrap();

        let err = copy_to_new_file(&from, &planted).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&victim).unwrap(), "do not touch");

        let free = dir.path().join("tasks.json.before_restore.1");
        copy_to_new_file(&from, &free).unwrap();
        assert_eq!(mode_of(&free), 0o640);
    }

    #[test]
    fn temp_names_are_recognized_strictly() {
        let name = OsStr::new("tasks.json");
        let is_temp = |candidate: &str| is_temp_name_of(OsStr::new(candidate), name);
        assert!(is_temp("tasks.json.0123456789abcdef.tmp"));
        assert!(!is_temp("tasks.json.tmp"));
        assert!(!is_temp("tasks.json.0123456789ABCDEF.tmp"));
        assert!(!is_temp("tasks.json.0123456789abcde.tmp"));
        assert!(!is_temp("tasks.json.0123456789abcdef.unsaved"));
        assert!(!is_temp("tasks.json.backup.0123456789abcdef.tmp"));
        assert!(!is_temp("other.json.0123456789abcdef.tmp"));
    }

    #[test]
    fn leftovers_of_a_killed_writer_are_removed_once_stale() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json.backup");
        let stale = dir.path().join("tasks.json.backup.00000000000000aa.tmp");
        let fresh = dir.path().join("tasks.json.backup.00000000000000bb.tmp");
        // The database's own are claims: they are for its next save.
        let foreign = dir.path().join("tasks.json.00000000000000cc.tmp");
        for leftover in [&stale, &fresh, &foreign] {
            fs::write(leftover, "half a backup").unwrap();
        }
        let long_ago = SystemTime::now() - 2 * STALE_TEMP_AGE;
        for old in [&stale, &foreign] {
            File::options()
                .write(true)
                .open(old)
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }

        replace_aux_file(&path, b"new", Mode::Keep).unwrap();

        assert_eq!(
            names_in(dir.path()),
            [
                "tasks.json.00000000000000cc.tmp",
                "tasks.json.backup",
                "tasks.json.backup.00000000000000bb.tmp"
            ]
        );
    }

    /// What a save over ssh works in, when it is killed: a directory with its
    /// temp file or the `.backup` in it. Nothing else in there is rusk's.
    #[test]
    #[cfg(unix)]
    fn the_directory_of_a_killed_save_over_ssh_is_removed_once_stale() {
        let dir = tempfile::tempdir().unwrap();
        let long_ago = SystemTime::now() - 2 * STALE_TEMP_AGE;
        let make = |name: &str, files: &[&str], old: bool| {
            let work = dir.path().join(name);
            fs::create_dir(&work).unwrap();
            for file in files {
                fs::write(work.join(file), "half a list").unwrap();
            }
            if old {
                File::open(&work).unwrap().set_modified(long_ago).unwrap();
            }
        };
        let temp = "tasks.json.00000000000000aa.unlocked.tmp";
        make(".rusk.00000000000000aa", &["tasks.json.backup", temp], true);
        make(".rusk.00000000000000bb", &["tasks.json.backup"], false);
        make(".rusk.00000000000000cc", &["tasks.json.backup", "other.json.backup"], true);
        make(".rusk.notes", &["tasks.json.backup"], true);
        // A link in its place: what it points at is not touched.
        make("elsewhere", &["tasks.json.backup"], true);
        std::os::unix::fs::symlink("elsewhere", dir.path().join(".rusk.00000000000000dd")).unwrap();
        remove_work_dir(&dir.path().join(".rusk.00000000000000dd"), "00000000000000dd", OsStr::new("tasks.json.backup"));

        replace_aux_file(&dir.path().join("tasks.json.backup"), b"new", Mode::Keep).unwrap();

        assert_eq!(
            names_in(dir.path()),
            [
                ".rusk.00000000000000bb",
                ".rusk.00000000000000cc",
                ".rusk.00000000000000dd",
                ".rusk.notes",
                "elsewhere",
                "tasks.json.backup"
            ]
        );
        assert_eq!(names_in(&dir.path().join(".rusk.00000000000000cc")), ["other.json.backup"]);
        assert_eq!(names_in(&dir.path().join("elsewhere")), ["tasks.json.backup"]);
    }

    /// The only complete copy of a save that failed half-way must outlive
    /// the sweep of stale temp files.
    #[test]
    fn a_kept_copy_does_not_look_like_a_leftover() {
        let dir = tempfile::tempdir().unwrap();
        let (mut temp, file, _) =
            create_temp(dir.path(), OsStr::new("tasks.json"), TEMP, PRIVATE, unique).unwrap();
        drop(file);

        let kept = temp.keep().unwrap();
        drop(temp);

        assert!(kept.exists());
        let kept_name = kept.file_name().unwrap();
        assert!(kept_name.to_string_lossy().ends_with(".unsaved"), "{kept_name:?}");
        assert!(parse_temp_name(kept_name, OsStr::new("tasks.json")).is_some_and(|(_, suffix)| {
            suffix == "unsaved"
        }));
        assert!(!is_temp_name_of(kept_name, OsStr::new("tasks.json")));
        assert!(parse_claim(kept_name, OsStr::new("tasks.json")).is_none());
    }

    /// As root the temp file could be created in `/dev`, and the rename
    /// would turn `/dev/null` into a regular file.
    #[test]
    #[cfg(unix)]
    fn a_device_is_written_into_not_replaced() {
        use std::os::unix::fs::FileTypeExt;
        let device = Path::new("/dev/null");

        let outcome = write_into_special_file(device, b"discarded").unwrap().unwrap();

        assert!(matches!(outcome, Replaced::Streamed));
        assert!(fs::metadata(device).unwrap().file_type().is_char_device());
    }

    /// What renaming over a bind-mounted file answers (EBUSY).
    fn refused_rename(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::ResourceBusy, "rename refused"))
    }

    fn disk_full_rename(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::StorageFull, "no space left"))
    }

    const REFUSED: Hooks = Hooks {
        rename: refused_rename,
        ..REAL
    };

    /// Truncating the old content to then fail the same way would turn a
    /// failed save into a destroyed database.
    #[test]
    fn a_rename_that_failed_for_lack_of_space_never_falls_back_to_truncating() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        fs::write(&path, "old").unwrap();
        let hooks = Hooks {
            rename: disk_full_rename,
            ..REAL
        };

        let result = save_with(&path, &hooks, b"new");

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::StorageFull);
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(names_in(dir.path()), ["tasks.json"]);
    }

    #[test]
    fn a_user_file_that_cannot_be_renamed_over_is_rewritten_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        fs::write(&path, "old and longer than the new content").unwrap();

        let outcome = save_with(&path, &REFUSED, b"new").unwrap();

        assert!(matches!(outcome, Replaced::InPlace(_)));
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(names_in(dir.path()), ["tasks.json"]);
    }

    #[cfg(unix)]
    fn rename_refused_and_a_link_put_there(_: &Path, to: &Path) -> io::Result<()> {
        fs::remove_file(to)?;
        std::os::unix::fs::symlink("victim", to)?;
        refused_rename(to, to)
    }

    /// Security review of 1.0.0: in a directory others can write to, the
    /// database can turn into a link to another file of the user's between
    /// the look at it and a write in place.
    #[test]
    #[cfg(unix)]
    fn nothing_is_rewritten_in_place_behind_a_link_put_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let victim = dir.path().join("victim");
        fs::write(&path, "old").unwrap();
        fs::write(&victim, "do not touch").unwrap();
        let hooks = Hooks {
            rename: rename_refused_and_a_link_put_there,
            ..REAL
        };

        let err = save_with(&path, &hooks, b"new").unwrap_err();

        assert!(err.to_string().contains("rewriting in place failed too"), "{err}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "do not touch");
        assert_eq!(names_in(dir.path()), ["tasks.json", "victim"]);
    }

    /// The first link of a chain may be the user's own and the next one not:
    /// every one of them counts (security review of 1.0.0). Another user's
    /// cannot be made here, so it is the user who is told to be another one.
    #[test]
    #[cfg(unix)]
    fn every_link_on_the_way_has_to_be_the_users_own() {
        use std::os::unix::fs::{MetadataExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::write(at("tasks.json"), "[1]").unwrap();
        symlink("tasks.json", at("second")).unwrap();
        symlink("second", at("first")).unwrap();

        let (path, links) = resolve_symlink(&at("first")).unwrap();
        assert_eq!(path, at("tasks.json"));
        let inodes: Vec<u64> = links.iter().map(|link| link.ino()).collect();
        let inode = |name: &str| fs::symlink_metadata(at(name)).unwrap().ino();
        assert_eq!(inodes, [inode("first"), inode("second")]);

        let us = links[0].uid();
        refuse_links_of_others(&links, us).unwrap();
        let err = refuse_links_of_others(&links, us + 1);
        assert!(us == 0 || err.unwrap_err().to_string().contains("another user"));
        refuse_links_of_others(&[], us + 1).unwrap();
        assert!(resolve_symlink(&at("tasks.json")).unwrap().1.is_empty());

        // A copy of the database is made through them as well, and of nothing
        // but a regular file.
        copy_to_aux_file(&at("first"), &at("backup")).unwrap();
        assert_eq!(fs::read_to_string(at("backup")).unwrap(), "[1]");
        fs::remove_file(at("tasks.json")).unwrap();
        make_fifo(&at("tasks.json"));
        for copied in [copy_to_aux_file(&at("first"), &at("backup")), copy_to_new_file(&at("first"), &at("new"))] {
            assert!(copied.unwrap_err().to_string().contains("not a regular file"));
        }
        assert_eq!(names_in(dir.path()), ["backup", "first", "second", "tasks.json"]);
    }

    #[test]
    fn an_own_name_is_never_rewritten_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json.backup");
        fs::write(&path, "old").unwrap();

        let result = replace_with(&path, Perms::Keep, Trust::OwnName, &REFUSED, b"new");

        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(names_in(dir.path()), ["tasks.json.backup"]);
    }

    /// `rusk gen -o` into a page pre-created for the user inside a
    /// directory they cannot write to: no temp file is possible, and the
    /// page is regenerated anyway, so it is rewritten. The database in the
    /// same spot is not: that write is refused before anything is touched.
    #[test]
    #[cfg(unix)]
    fn only_generated_output_is_rewritten_where_no_temp_file_is_possible() {
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("www");
        fs::create_dir(&locked).unwrap();
        let page = locked.join("index.html");
        let db = locked.join("tasks.json");
        fs::write(&page, "previous page, longer than the next").unwrap();
        fs::write(&db, "old").unwrap();
        chmod(&locked, 0o555);
        if File::create(locked.join("probe")).is_ok() {
            chmod(&locked, 0o755);
            eprintln!("skipping: running as a user that ignores directory modes (root?)");
            return;
        }

        let page_outcome = replace_output_file(&page, b"next page");
        let db_outcome = save(&db, b"new");
        chmod(&locked, 0o755);

        assert!(matches!(page_outcome.unwrap(), Replaced::InPlace(_)));
        assert_eq!(fs::read_to_string(&page).unwrap(), "next page");
        let err = db_outcome.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("temporary file"), "{err}");
        assert_eq!(fs::read_to_string(&db).unwrap(), "old");
    }

    fn claim_on(path: &Path) -> Claim {
        Claim::make(path, true).unwrap()
    }

    #[test]
    fn claims_are_told_from_other_files_by_their_names() {
        let name = OsStr::new("tasks.json");
        let claim = |candidate: &str| parse_claim(OsStr::new(candidate), name);
        for (suffix, part) in [
            ("tmp", Part::Claim),
            ("inplace.tmp", Part::Marker),
            ("gone.tmp", Part::CalledOff),
        ] {
            for (unlocked, without_the_lock) in [(false, ""), (true, "unlocked.")] {
                let file = format!("tasks.json.0123456789abcdef.{without_the_lock}{suffix}");
                let id = 0x0123456789abcdef;
                assert_eq!(claim(&file), Some(ClaimFile { id, unlocked, part }), "{file}");
            }
        }
        // The temp file of a save over ssh.
        #[cfg(any(feature = "backend-http", feature = "backend-ssh"))]
        {
            let over_ssh = claim(&format!("tasks.json.{}", unlocked_temp_extension())).unwrap();
            assert!(over_ssh.unlocked && over_ssh.part == Part::Claim, "{over_ssh:?}");
        }
        for other in [
            "tasks.json",
            "tasks.json.tmp",
            "tasks.json.unlocked.tmp",
            "tasks.json.0123456789abcdef.unsaved",
            "tasks.json.0123456789abcdef.gone.unlocked.tmp",
            "tasks.json.backup.0123456789abcdef.tmp",
            "other.json.0123456789abcdef.tmp",
        ] {
            assert_eq!(claim(other), None, "{other}");
        }
    }

    /// Not every file name is text.
    #[test]
    #[cfg(unix)]
    fn a_name_that_is_no_utf8_has_claims_too() {
        use std::os::unix::ffi::OsStrExt;
        let name = OsStr::from_bytes(b"t\xffsks.json");
        let temp = OsStr::from_bytes(b"t\xffsks.json.0123456789abcdef.tmp");
        assert!(is_temp_name_of(temp, name));
        assert!(parse_claim(temp, name).is_some());
        assert!(parse_claim(temp, OsStr::new("tasks.json")).is_none());
    }

    /// What the whole protocol of `crate::lock` stands on: a writer whose
    /// claim is gone replaces nothing, and is told so.
    #[test]
    fn a_claim_that_was_called_off_replaces_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        fs::write(&path, "old").unwrap();
        let mut stuck = claim_on(&path);
        stuck.write(b"from the stuck one").unwrap();
        assert!(names_in(dir.path())[1].ends_with(".unlocked.tmp"));

        let mut next = claim_on(&path);
        let mut rivals = next.rivals().unwrap();
        assert_eq!(rivals.len(), 1);
        assert_eq!(rivals[0].id, stuck.id());
        assert!(rivals[0].unlocked && !rivals[0].in_place);
        assert!(next.finds(&mut rivals[0]));
        next.call_off(&mut rivals[0]).unwrap();
        assert!(!next.finds(&mut rivals[0]));
        assert!(next.rivals().unwrap().is_empty());
        // Twice does no harm: another waiting writer may have been faster.
        next.call_off(&mut rivals[0]).unwrap();

        assert!(stuck.put_in_place().unwrap().is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        next.write(b"from the next one").unwrap();
        assert!(matches!(next.put_in_place().unwrap(), Some(Replaced::Atomically)));
        assert_eq!(fs::read_to_string(&path).unwrap(), "from the next one");
        assert_eq!(names_in(dir.path()), ["tasks.json"]);
    }

    /// Beside the claim of a dead writer, something else has the name that
    /// the marker of a rewrite in place would have. It is not waited for,
    /// and least of all by opening it.
    #[test]
    #[cfg(unix)]
    fn what_is_no_marker_is_not_taken_for_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let mut dead = claim_on(&path);
        dead.write(b"never saved").unwrap();
        make_fifo(&dead.temp.path().with_extension(IN_PLACE_TEMP));

        let (done, outcome) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let next = claim_on(&path);
            let mut rival = next.rivals().unwrap().remove(0);
            next.call_off(&mut rival).unwrap();
            done.send((rival.in_place, next.finds(&mut rival))).unwrap();
        });
        let outcome = outcome.recv_timeout(Duration::from_secs(20));
        assert_eq!(outcome.expect("still waiting for somebody at the FIFO"), (false, false));
        assert!(dead.put_in_place().unwrap().is_none());
    }

    /// Renamed out of the way and not removed (the server of a network disk
    /// refused, or the process was killed in between), it is no claim, and
    /// goes with the next look at the directory.
    #[test]
    fn what_is_left_of_a_claim_that_was_called_off_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "tasks.json.0123456789abcdef.gone.tmp",
            "tasks.json.0123456789abcdef.unlocked.gone.tmp",
            "notes.json.0123456789abcdef.gone.tmp",
        ] {
            fs::write(dir.path().join(name), "").unwrap();
        }
        let claim = claim_on(&dir.path().join("tasks.json"));
        assert!(claim.rivals().unwrap().is_empty());
        drop(claim);
        assert_eq!(names_in(dir.path()), ["notes.json.0123456789abcdef.gone.tmp"]);
    }

    /// Unless its writer was past the last look at it: then that file is
    /// all there is of the new content, should the writer die.
    #[test]
    fn what_was_called_off_too_late_is_not_removed() {
        let dir = tempfile::tempdir().unwrap();
        let left = [
            "tasks.json.0123456789abcdef.unlocked.gone.tmp",
            "tasks.json.0123456789abcdef.unlocked.inplace.tmp",
        ];
        for name in left {
            fs::write(dir.path().join(name), "").unwrap();
        }
        let claim = claim_on(&dir.path().join("tasks.json"));
        let mut rivals = claim.rivals().unwrap();
        assert!(matches!(rivals[..], [Rival { in_place: true, .. }]), "{rivals:?}");
        assert!(claim.finds(&mut rivals[0]));
        assert_eq!(claim.copy_of(&rivals[0]), dir.path().join(left[0]));
        // Its writer is done, and could not remove this one.
        fs::remove_file(dir.path().join(left[1])).unwrap();
        assert!(!claim.finds(&mut rivals[0]));
        assert!(claim.rivals().unwrap().is_empty());
        drop(claim);
        assert_eq!(names_in(dir.path()), [""; 0]);
    }

    /// A claim taken back whose file could not be removed (somebody has it
    /// open, on Windows) is not taken for another writer's, and goes as soon
    /// as it can.
    #[test]
    fn a_writer_does_not_wait_for_a_claim_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let claim = claim_on(&path);
        let (id, first) = (claim.id(), claim.temp.path().to_path_buf());
        let mut claim = claim.renew().unwrap();
        assert!(!first.exists() && claim.left.is_empty());

        fs::write(&first, "").unwrap();
        let temp = TempFile {
            path: Some(first.clone()),
        };
        claim.left.push((id, temp));
        assert!(claim.rivals().unwrap().is_empty());
        assert!(!first.exists());
    }

    /// Opened the way an antivirus does it: whoever wants to remove or
    /// rename the file is refused until it is closed again.
    #[cfg(windows)]
    fn held_open(path: &Path) -> File {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path).unwrap()
    }

    /// What is held open for a moment only is removed all the same, and what
    /// stays open for longer is remembered.
    #[test]
    #[cfg(windows)]
    fn a_file_somebody_has_open_is_removed_later() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let mut claim = claim_on(&path);
        claim.file = None;
        let first = claim.temp.path().to_path_buf();
        let held = held_open(&first);
        assert!(is_refusal(&fs::remove_file(&first).unwrap_err()));
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                drop(held);
            });
            claim.withdraw();
        });
        assert!(!first.exists() && !claim.temp.is_armed());

        let mut claim = claim_on(&path);
        claim.file = None;
        let first = claim.temp.path().to_path_buf();
        let held = held_open(&first);
        let claim = claim.renew().unwrap();
        assert!(first.exists() && claim.rivals().unwrap().is_empty());
        drop(held);
        assert!(claim.rivals().unwrap().is_empty());
        assert!(!first.exists());
    }

    /// The database changed after the content was written, so the save is
    /// worked out once more under the same claim. (Written after the first
    /// one, the second content left a file with both: found on two sshfs
    /// mounts of one directory.)
    #[test]
    fn content_written_again_replaces_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let mut claim = claim_on(&path);
        claim.write(b"the first and longer content").unwrap();
        claim.write(b"the second").unwrap();
        claim.put_in_place().unwrap().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "the second");
    }

    /// Called off after the rename was refused, before the first byte was
    /// written in place: the old content must stay.
    #[test]
    fn a_claim_called_off_before_the_rewrite_in_place_replaces_nothing() {
        fn refused_and_called_off(from: &Path, _: &Path) -> io::Result<()> {
            fs::remove_file(from)?;
            Err(io::ErrorKind::ResourceBusy.into())
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        fs::write(&path, "old").unwrap();
        let mut claim = claim_on(&path);
        claim.write(b"new").unwrap();
        let hooks = Hooks {
            rename: refused_and_called_off,
            ..REAL
        };

        assert!(claim.put_in_place_with(&hooks).unwrap().is_none());

        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(names_in(dir.path()), ["tasks.json"]);
    }

    /// What is in the files of `dir`, by name.
    fn contents_of(dir: &Path) -> Vec<(String, String)> {
        let content = |name: &String| fs::read_to_string(dir.join(name)).unwrap();
        names_in(dir).into_iter().map(|name| (name.clone(), content(&name))).collect()
    }

    /// The power may go at any moment from the first byte on that is gone
    /// from the database. By then the complete content and the marker that
    /// says what it is are on the disk, and their names as well.
    #[test]
    fn a_rewrite_in_place_waits_for_its_marker_to_reach_the_disk() {
        use std::cell::RefCell;
        thread_local! {
            static AT_THE_SYNC: RefCell<Vec<Vec<(String, String)>>> = const { RefCell::new(Vec::new()) };
        }
        fn look(dir: &Path) {
            AT_THE_SYNC.with_borrow_mut(|seen| seen.push(contents_of(dir)));
        }
        fn first_name() -> u64 {
            0xaa
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        fs::write(&path, "old").unwrap();
        let hooks = Hooks {
            unique: first_name,
            sync_dir: look,
            ..REFUSED
        };

        save_with(&path, &hooks, b"new").unwrap();

        let file = |name: &str, content: &str| (name.to_string(), content.to_string());
        let before_the_rewrite = [
            file("tasks.json", "old"),
            file("tasks.json.00000000000000aa.inplace.tmp", ""),
            file("tasks.json.00000000000000aa.tmp", "new"),
        ];
        assert_eq!(AT_THE_SYNC.take(), [before_the_rewrite]);
        assert_eq!(contents_of(dir.path()), [file("tasks.json", "new")]);
    }

    /// Whoever calls a claim off finds no marker, and has the file only when
    /// there is one: its writer may be rewriting the database by now. The
    /// file stays, whether or not it could be renamed.
    #[test]
    fn a_claim_that_gets_its_marker_while_it_is_called_off_keeps_its_file() {
        fn marked_and_renamed(from: &Path, to: &Path) -> io::Result<()> {
            fs::write(from.with_extension(IN_PLACE_TEMP), "")?;
            fs::rename(from, to)
        }
        fn marked_and_refused(from: &Path, to: &Path) -> io::Result<()> {
            fs::write(from.with_extension(IN_PLACE_TEMP), "")?;
            refused_rename(from, to)
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let next = claim_on(&path);
        for (rename, suffix) in [
            (marked_and_renamed as fn(&Path, &Path) -> io::Result<()>, CALLED_OFF_TEMP),
            (marked_and_refused, TEMP),
        ] {
            let mut late = claim_on(&path);
            late.write(b"new").unwrap();
            // As it is by the time the marker is made. (Removed while it is
            // open, a file may stay in sight on Windows.)
            late.file = None;
            let temp = late.temp.path().to_path_buf();
            let mut rival = next.rivals().unwrap().remove(0);
            next.call_off_with(&mut rival, &Hooks { rename, ..REAL }).unwrap();
            assert!(rival.in_place && next.finds(&mut rival));
            assert_eq!(next.copy_of(&rival), temp.with_extension(suffix));
            assert_eq!(fs::read_to_string(next.copy_of(&rival)).unwrap(), "new");
            // With the marker in sight it is left alone from the start.
            next.call_off(&mut rival).unwrap();
            assert_eq!(next.copy_of(&rival), temp.with_extension(suffix));

            // Its writer is done.
            for left in [suffix, IN_PLACE_TEMP] {
                fs::remove_file(temp.with_extension(left)).unwrap();
            }
            assert!(!next.finds(&mut rival));
        }

        // Not every filesystem renames a file that is open. That does not
        // make its writer any less late.
        let late = claim_on(&path);
        let mut rival = next.rivals().unwrap().remove(0);
        next.call_off_with(&mut rival, &REFUSED).unwrap();
        assert!(!rival.in_place && !next.finds(&mut rival));
        assert!(late.put_in_place().unwrap().is_none());
    }

    /// Takes a claim away as [`Claim::call_off`] does when the marker is
    /// made right after it was looked for.
    fn take_away(temp: &Path) -> PathBuf {
        let away = temp.with_extension(CALLED_OFF_TEMP);
        fs::rename(temp, &away).unwrap();
        away
    }

    /// Called off between the marker and the last look. The writer gives
    /// way, and until it has done so the other one waits: it cannot tell
    /// whether that look was before or after.
    #[test]
    fn a_claim_called_off_after_the_marker_was_made_replaces_nothing() {
        fn called_off(dir: &Path) {
            let next = claim_on(&dir.join("tasks.json"));
            let mut rivals = next.rivals().unwrap();
            take_away(&next.temp_of(&rivals[0]));
            assert!(next.finds(&mut rivals[0]) && rivals[0].in_place);
            let rivals = next.rivals().unwrap();
            assert!(matches!(rivals[..], [Rival { in_place: true, .. }]), "{rivals:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        fs::write(&path, "old").unwrap();
        let mut claim = claim_on(&path);
        claim.write(b"new").unwrap();
        let hooks = Hooks {
            sync_dir: called_off,
            ..REFUSED
        };

        assert!(claim.put_in_place_with(&hooks).unwrap().is_none());

        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(names_in(dir.path()), ["tasks.json"]);
    }

    /// Called off when it was past its last look: it goes on, and the only
    /// complete copy of what it writes stays until it is done, or for good
    /// if it fails.
    #[test]
    #[cfg(unix)]
    fn a_rewrite_in_place_that_is_called_off_too_late_keeps_its_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        make_fifo(&path);
        let mut claim = claim_on(&path);
        claim.write(&TOO_MUCH_FOR_A_FIFO).unwrap();
        let temp = claim.temp.path().to_path_buf();
        let marker = temp.with_extension(IN_PLACE_TEMP);

        std::thread::scope(|scope| {
            let _guard = NobodyIsLeftWaitingAt(&path);
            // It opens its copy, then the FIFO, and waits for a reader.
            let writer = scope.spawn(move || claim.put_in_place_with(&REFUSED_BUT_FOR_A_FIFO));
            let deadline = Instant::now() + Duration::from_secs(10);
            while !marker.exists() || !is_open(&temp) {
                assert!(Instant::now() < deadline, "{:?}", names_in(dir.path()));
                std::thread::sleep(Duration::from_millis(1));
            }
            let away = take_away(&temp);
            let next = claim_on(&path);
            for _ in 0..2 {
                let mut rivals = next.rivals().unwrap();
                assert!(matches!(rivals[..], [Rival { in_place: true, .. }]), "{rivals:?}");
                next.call_off(&mut rivals[0]).unwrap();
                assert!(next.finds(&mut rivals[0]));
                assert_eq!(next.copy_of(&rivals[0]), away);
                assert!(fs::read(&away).unwrap() == TOO_MUCH_FOR_A_FIFO);
            }

            read_the_beginning(&path);
            let error = writer.join().unwrap().unwrap_err().to_string();
            let kept = temp.with_extension("unsaved");
            assert!(error.contains(kept.to_str().unwrap()), "{error}");
            assert!(fs::read(&kept).unwrap() == TOO_MUCH_FOR_A_FIFO);
            assert!(next.rivals().unwrap().is_empty(), "{:?}", names_in(dir.path()));
        });
    }

    /// Whether some descriptor of this process has the file open.
    #[cfg(target_os = "linux")]
    fn is_open(path: &Path) -> bool {
        let Ok(path) = fs::canonicalize(path) else {
            return false;
        };
        let mut open = fs::read_dir("/proc/self/fd").unwrap().flatten();
        open.any(|fd| fs::read_link(fd.path()).is_ok_and(|at| at == path))
    }

    /// Elsewhere there is only the time it takes.
    #[cfg(all(unix, not(target_os = "linux")))]
    fn is_open(_: &Path) -> bool {
        std::thread::sleep(Duration::from_millis(200));
        true
    }

    /// A copy that is to be kept but cannot get another name would be taken
    /// for what a dead writer left behind, were it not for the marker.
    #[test]
    #[cfg(unix)]
    fn a_copy_that_keeps_its_name_keeps_its_marker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        make_fifo(&path);
        let mut claim = claim_on(&path);
        claim.write(&TOO_MUCH_FOR_A_FIFO).unwrap();
        let temp = claim.temp.path().to_path_buf();
        fs::create_dir(temp.with_extension("unsaved")).unwrap();

        std::thread::scope(|scope| {
            let _guard = NobodyIsLeftWaitingAt(&path);
            let writer = scope.spawn(move || claim.put_in_place_with(&REFUSED_BUT_FOR_A_FIFO));
            read_the_beginning(&path);
            let error = writer.join().unwrap().unwrap_err().to_string();
            assert!(error.contains(temp.to_str().unwrap()), "{error}");
        });
        assert!(fs::read(&temp).unwrap() == TOO_MUCH_FOR_A_FIFO);
        let next = claim_on(&path);
        let rivals = next.rivals().unwrap();
        assert!(matches!(rivals[..], [Rival { in_place: true, .. }]), "{rivals:?}");
    }

    /// The rewrite in place cannot be called off, so it is announced before
    /// the first byte. A FIFO holds the writer right there: its open waits
    /// for a reader.
    #[test]
    #[cfg(unix)]
    fn a_rewrite_in_place_is_announced_before_it_begins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        make_fifo(&path);
        let mut claim = claim_on(&path);
        claim.write(&TOO_MUCH_FOR_A_FIFO).unwrap();

        std::thread::scope(|scope| {
            let _guard = NobodyIsLeftWaitingAt(&path);
            let writer = scope.spawn(move || claim.put_in_place_with(&REFUSED_BUT_FOR_A_FIFO));
            let watcher = claim_on(&path);
            let deadline = Instant::now() + Duration::from_secs(10);
            while !watcher.rivals().unwrap().iter().any(|rival| rival.in_place) {
                assert!(Instant::now() < deadline, "{:?}", names_in(dir.path()));
                std::thread::sleep(Duration::from_millis(1));
            }
            read_the_beginning(&path);
            let outcome = writer.join().unwrap();
            assert!(outcome.unwrap_err().to_string().contains(".unsaved"));
            assert!(watcher.rivals().unwrap().is_empty(), "{:?}", names_in(dir.path()));
        });
    }

    /// Over a network the answer to a rename can get lost; asked again, the
    /// server finds nothing to rename. Doing the save again would add the
    /// task twice.
    #[test]
    #[cfg(unix)]
    fn a_rename_that_went_through_unnoticed_counts() {
        fn answer_lost(from: &Path, to: &Path) -> io::Result<()> {
            fs::rename(from, to)?;
            fs::rename(from, to)
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        fs::write(&path, "old").unwrap();
        let hooks = Hooks {
            rename: answer_lost,
            ..REAL
        };

        assert!(matches!(save_with(&path, &hooks, b"new").unwrap(), Replaced::Atomically));

        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(names_in(dir.path()), ["tasks.json"]);
    }

    /// Called off, and the number of its file given to the one of the writer
    /// that went ahead (ext4 does that at once).
    #[test]
    #[cfg(unix)]
    fn another_file_with_the_same_number_is_not_taken_for_this_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let mut claim = claim_on(&path);
        claim.write(b"ours").unwrap();
        fs::hard_link(claim.temp.path(), &path).unwrap();
        let written = claim.file.as_ref().unwrap().metadata().unwrap();
        assert!(claim.is_in_place(&written));
        fs::write(&path, "theirs").unwrap();
        assert!(!claim.is_in_place(&written));
        fs::remove_file(&path).unwrap();
        fs::write(&path, "ours").unwrap();
        assert!(!claim.is_in_place(&written));
    }

    /// Some filesystems refuse to rename a file that is open.
    #[test]
    #[cfg(target_os = "linux")]
    fn the_claim_is_closed_before_it_is_renamed() {
        fn only_if_closed(from: &Path, to: &Path) -> io::Result<()> {
            let from = fs::canonicalize(from)?;
            for fd in fs::read_dir("/proc/self/fd")?.flatten() {
                assert_ne!(fs::read_link(fd.path()).ok().as_ref(), Some(&from), "still open");
            }
            fs::rename(from, to)
        }
        let dir = tempfile::tempdir().unwrap();
        let hooks = Hooks {
            rename: only_if_closed,
            ..REAL
        };
        save_with(&dir.path().join("tasks.json"), &hooks, b"new").unwrap();
    }

    /// A database made private while the claim was waiting: the content
    /// must not be readable more widely, not even on its way.
    #[test]
    #[cfg(unix)]
    fn a_claim_takes_the_mode_the_database_has_when_it_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let mut claim = claim_on(&path);
        fs::write(&path, "old").unwrap();
        chmod(&path, 0o600);

        claim.write(b"new").unwrap();
        assert_eq!(mode_of(claim.temp.path()), 0o600);
        claim.put_in_place().unwrap().unwrap();
        assert_eq!(mode_of(&path), 0o600);
    }

    /// The age of a claim goes by the clock that stamps the files; a stamp
    /// from the future is no age at all.
    #[test]
    fn the_age_of_a_claim_is_taken_from_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let old = dir.path().join("tasks.json.00000000000000aa.tmp");
        let early = dir.path().join("tasks.json.00000000000000bb.tmp");
        let now = SystemTime::now();
        let hour = Duration::from_secs(3600);
        for (file, stamp) in [(&old, now - hour), (&early, now + hour)] {
            File::create(file).unwrap().set_modified(stamp).unwrap();
        }
        let claim = claim_on(&path);
        for rival in claim.rivals().unwrap() {
            let age = claim.age_of(&rival);
            match rival.id {
                0xaa => assert!(age > hour / 2 && age < 2 * hour, "{age:?}"),
                _ => assert_eq!(age, Duration::ZERO),
            }
        }
    }

    /// Whose files they are cannot be staged without a second account; the
    /// rule itself can be pinned. In `/tmp` anybody can leave a file named
    /// like a claim, and only its owner can remove it.
    #[test]
    #[cfg(unix)]
    fn a_claim_that_cannot_replace_the_database_is_none() {
        const US: u32 = 1000;
        const THEM: u32 = 1001;
        let sticky = (0, 0o41777);
        let ours = Some((US, 0o100600));
        assert!(cannot_replace(THEM, US, sticky, ours));
        assert!(cannot_replace(THEM, US, sticky, None));
        // This user's own, root's, and those of the directory's owner count.
        assert!(!cannot_replace(US, US, sticky, ours));
        assert!(!cannot_replace(0, US, sticky, ours));
        assert!(!cannot_replace(THEM, US, (THEM, 0o41777), ours));
        // A database everybody writes to, or that belongs to them.
        assert!(!cannot_replace(THEM, US, sticky, Some((US, 0o100666))));
        assert!(!cannot_replace(THEM, US, sticky, Some((THEM, 0o100600))));
        // A shared directory without the sticky bit.
        assert!(!cannot_replace(THEM, US, (US, 0o42775), ours));
    }

    /// Writers racing on one destination: every write succeeds, the file is
    /// always one complete payload, no temp file is shared or left behind.
    #[test]
    fn concurrent_writers_do_not_interfere() {
        const WRITERS: usize = 8;
        const ROUNDS: usize = 25;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let payload = |writer: usize| format!("{writer}").repeat(4096);

        std::thread::scope(|scope| {
            for writer in 0..WRITERS {
                let path = &path;
                scope.spawn(move || {
                    for _ in 0..ROUNDS {
                        save(path, payload(writer).as_bytes()).unwrap();
                    }
                });
            }
            let path = &path;
            scope.spawn(move || {
                for _ in 0..ROUNDS * 4 {
                    if let Ok(seen) = fs::read_to_string(path) {
                        assert!(
                            (0..WRITERS).any(|writer| seen == payload(writer)),
                            "a reader saw a partial file ({} bytes)",
                            seen.len()
                        );
                    }
                }
            });
        });

        let last = fs::read_to_string(&path).unwrap();
        assert!((0..WRITERS).any(|writer| last == payload(writer)));
        assert_eq!(names_in(dir.path()), ["tasks.json"]);
    }
}
