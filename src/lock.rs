//! Keeps the writers of a local file database apart.
//!
//! A save is "look at what is there, decide, replace the file". Two rusk
//! processes doing that at the same moment would both find the old content
//! in place, and the second rename would drop the first writer's change
//! without a trace.
//!
//! The **lock** makes them queue: the whole step runs under an exclusive
//! lock on a `<database>.lock` sibling. That file is empty and stays where
//! it is: removing it would race with the processes waiting on it. The lock
//! itself belongs to the open file and is released by the OS when the
//! holder exits, however it exits, so there is never a stale lock to clean
//! up. But not every save has it. Some network and FUSE filesystems cannot
//! lock, or lock for one machine only, and a holder that is stuck (a disk
//! that does not answer, a stopped process) is not waited for longer than
//! [`PATIENCE`].
//!
//! So what a save relies on is its **claim**: the temp file its new content
//! goes to ([`Claim`]), made with or without the lock.
//!
//! 1. Make the claim, a file with a name of its own next to the database.
//! 2. Look for the claims of others, and wait until those are gone. One
//!    that stays for too long is called off: its file is removed.
//! 3. Check that the database still holds what the change was made from;
//!    if not, start over from what it holds now.
//! 4. Rename the claim over the database.
//!
//! Of any two writers one makes its claim first, and the other, which looks
//! only after making its own, finds it there — unless it is gone already:
//! either renamed, and then step 3 sees the content it brought, or called
//! off, and then its rename has nothing to rename. That writer, however
//! long it was stuck, learns that it has replaced nothing and starts over.
//! No change is lost whatever takes how long: patience decides who goes
//! first and nothing else. All it takes is a filesystem that shows a writer
//! what the others have done to the directory before.
//!
//! One look is enough: whoever makes a claim after it finds this one, and
//! waits in turn. So a crowd does not hold up the writer that is next. Two
//! that made their claims at the same time find each other; then the one
//! whose name comes later makes way: it takes its claim back until the
//! other is done.
//!
//! Where the database cannot be renamed over, it is rewritten in place,
//! which nobody can call off half-way: a marker file says so, and the
//! others keep out, see [`Claim::put_in_place`]. If its writer dies during
//! that, the next one completes what it had begun ([`Claim::settle`]).
//!
//! Readers take no part in this: the atomic replace already shows them the
//! old content or the new one. (A file rewritten in place can be read
//! half-way. A writer reads when it is its turn; whoever cannot make sense
//! of what is there takes a turn as well, see `FileBackend::read`.)

use crate::atomic::{Claim, CutOff, Replaced, Rival, STALE_TEMP_AGE, followed, open_as_is, open_to_look};
use crate::backend::warn_yellow;
use std::cell::Cell;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Far longer than a save takes. A writer that needs more is stuck (a git
/// hook waiting for a passphrase holds the lock), and blocking every other
/// rusk command behind it forever would be worse than going ahead of it.
const PATIENCE: Duration = Duration::from_secs(10);
/// Of [`PATIENCE`], for a claim made under the lock this writer holds now:
/// whoever made it has let go of the lock, so most likely it was killed
/// during its save. (Or it is at work on another machine, where the lock
/// does not reach.)
const FOR_A_LEFTOVER: u32 = 5;
/// Of [`PATIENCE`], for all waiting taken together. A database that is
/// never free for so long is reported instead of waited for.
const IN_ALL: u32 = 6;
/// How often a save may be called off by others before it gives up.
const CALLED_OFF_LIMIT: u32 = 5;
/// Of [`PATIENCE`], the most [`WriterLock::respect`] grows to. Less than
/// [`IN_ALL`], or a dead writer's claim would outlast the wait for it.
const MOST_RESPECT: u32 = 4;
const LONGEST_NAP: Duration = Duration::from_millis(20);
/// A writer that waits makes its claim anew this often: to the others an
/// old one looks stuck. Less often where a look at the directory takes long
/// (a network disk): it has to live to see the others make way.
const CLAIM_LIFETIME: Duration = Duration::from_secs(1);
const LOOKS_IN_A_LIFETIME: u32 = 10;

/// The right to replace a database, until dropped.
#[derive(Debug)]
pub(crate) struct WriterLock {
    db_path: PathBuf,
    // Declared before the lock: whoever gets that next finds no claim left.
    claim: Option<Claim>,
    /// `None` where there is no lock to be had, see the module docs.
    lock: Option<File>,
    patience: Duration,
    /// See [`until`].
    deadline: Option<Instant>,
    /// Somebody else still had the lock at the deadline.
    missed: bool,
    waited: Duration,
    called_off: u32,
}

thread_local! {
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Does `work`. Where it would have to wait for another writer past
/// `deadline`, it fails instead, with an error of the kind `TimedOut` (see
/// [`WriterLock::claim`]).
///
/// For whoever answers a client that gives up some time: a change made
/// after that would be made a second time when the user repeats it. No
/// writer is overruled any sooner for it.
#[cfg_attr(not(feature = "web"), allow(dead_code))]
pub(crate) fn until<T>(deadline: Instant, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<Instant>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DEADLINE.set(self.0);
        }
    }
    let _restore = Restore(DEADLINE.replace(Some(deadline)));
    work()
}

/// What is left until the deadline of [`until`], and nothing once it is
/// past; `None` where there is none. For the backends that wait for
/// something else than this lock.
#[cfg_attr(
    not(any(feature = "backend-sqlite", feature = "backend-http", feature = "backend-ssh")),
    allow(dead_code)
)]
pub(crate) fn time_left() -> Option<Duration> {
    DEADLINE.get().map(|deadline| deadline.saturating_duration_since(Instant::now()))
}

fn is_past(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|deadline| Instant::now() >= deadline)
}

/// Waits for the writer lock of the database at `db_path`. The directory
/// of the database must exist.
pub(crate) fn acquire(db_path: &Path) -> WriterLock {
    acquire_within(db_path, PATIENCE)
}

fn acquire_within(db_path: &Path, patience: Duration) -> WriterLock {
    let deadline = DEADLINE.get();
    let lock = lock_within(db_path, patience, deadline);
    WriterLock {
        db_path: db_path.to_path_buf(),
        claim: None,
        missed: lock.is_err(),
        lock: lock.unwrap_or_default(),
        patience,
        deadline,
        waited: Duration::ZERO,
        called_off: 0,
    }
}

/// `None` where there is no lock to be had. An error when somebody else
/// still has it at the `deadline`.
fn lock_within(
    db_path: &Path,
    patience: Duration,
    deadline: Option<Instant>,
) -> io::Result<Option<File>> {
    let path = lock_path(db_path);
    let file = match open(&path, db_path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => {
            warn_yellow(&format!(
                "Warning: '{}' is a symbolic link and will not be used as a lock; \
                 saving without the writer lock",
                path.display()
            ));
            return Ok(None);
        }
        // A directory that takes no new file: the write itself reports it.
        Err(_) => return Ok(None),
    };

    let started = Instant::now();
    let mut nap = Duration::from_millis(1);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) if started.elapsed() < patience => {
                if is_past(deadline) {
                    return Err(no_more_time());
                }
                std::thread::sleep(nap);
                nap = (nap * 2).min(LONGEST_NAP);
            }
            Err(TryLockError::WouldBlock) => {
                warn_yellow(&format!(
                    "Warning: another process has been holding '{}' for more than {} s; \
                     saving without waiting any longer",
                    path.display(),
                    patience.as_secs()
                ));
                return Ok(None);
            }
            // No lock support here (some network and FUSE filesystems).
            Err(TryLockError::Error(_)) => return Ok(None),
        }
    }
}

impl WriterLock {
    /// The claim of this writer, once those before it are gone. From here
    /// on nobody replaces the database — or if somebody does, having lost
    /// patience with this writer, [`put_in_place`](Self::put_in_place)
    /// tells.
    ///
    /// An error of the kind `TimedOut` says that another save is in the way
    /// and stays there, or that there is no time to wait for it (see
    /// [`until`]); the database may be half written then. Any other one says
    /// why this writer cannot make a claim.
    pub(crate) fn claim(&mut self) -> io::Result<&mut Claim> {
        let claim = match self.claim.take() {
            Some(claim) => claim,
            None if self.missed => return Err(no_more_time()),
            None => {
                let started = Instant::now();
                let claim = Claim::make(&self.db_path, self.lock.is_none())?;
                let next = self.wait_for_those_before(claim, started);
                self.waited += started.elapsed();
                next?
            }
        };
        Ok(self.claim.insert(claim))
    }

    fn wait_for_those_before(&self, mut claim: Claim, started: Instant) -> io::Result<Claim> {
        let goes_first = |claim: &Claim, before: &[Rival]| {
            before.iter().all(|rival| claim.id() < rival.id)
        };
        // By name, and by whether it was rewriting the database in place.
        let mut first_seen: HashMap<(u64, bool), Instant> = HashMap::new();
        // Those that are out of the way for good. A directory listing may
        // go on showing them.
        let mut settled: Vec<u64> = Vec::new();
        // Of these, the ones that left the database half written.
        let mut cut_off: Vec<Rival> = Vec::new();
        loop {
            let started_to_look = Instant::now();
            let mut before = match claim.rivals() {
                Ok(rivals) => rivals,
                // A directory that can be written to but not read. Whoever
                // goes by the lock is kept out by that.
                Err(_) if self.lock.is_some() => return Ok(claim),
                Err(e) => {
                    return Err(io::Error::new(
                        e.kind(),
                        format!("cannot look for other writers in its directory ({e})"),
                    ));
                }
            };
            before.retain(|rival| !settled.contains(&rival.id));
            if before.is_empty() {
                self.complete(&claim, &cut_off)?;
                return Ok(claim);
            }
            let looked = Instant::now();
            let lifetime = CLAIM_LIFETIME
                .max((looked - started_to_look) * LOOKS_IN_A_LIFETIME)
                .min(self.patience / 2);
            let mut nap = Duration::from_millis(1);
            loop {
                if !goes_first(&claim, &before) {
                    claim.withdraw();
                }
                for rival in &mut before {
                    let as_seen = (rival.id, rival.in_place);
                    let since = *first_seen.entry(as_seen).or_insert_with(Instant::now);
                    let watched = since.elapsed();
                    if watched.max(claim.age_of(rival)) < self.respect_for(&claim, rival) {
                        continue;
                    }
                    if self.overrule(&claim, rival, watched)? {
                        settled.push(rival.id);
                        if rival.in_place {
                            cut_off.push(*rival);
                        }
                    }
                }
                let waited = self.waited + started.elapsed();
                if waited > self.patience * IN_ALL {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!(
                            "other processes have been saving it for {} s without a pause; \
                             nothing was saved — run the command again",
                            waited.as_secs()
                        ),
                    ));
                }
                if is_past(self.deadline) {
                    return Err(no_more_time());
                }
                std::thread::sleep(nap);
                nap = (nap * 2).min(LONGEST_NAP);

                before.retain_mut(|rival| {
                    let there = !settled.contains(&rival.id) && claim.finds(rival);
                    if !there {
                        settled.push(rival.id);
                    }
                    there
                });
                if before.is_empty() && !claim.is_withdrawn() {
                    self.complete(&claim, &cut_off)?;
                    return Ok(claim);
                }
                let made_way = claim.is_withdrawn() && goes_first(&claim, &before);
                if made_way || looked.elapsed() > lifetime {
                    break;
                }
            }
            claim = claim.renew()?;
        }
    }

    /// Nobody is at it any more: it was made under the lock that this writer
    /// holds now, or longer ago than any save takes.
    fn is_leftover(&self, claim: &Claim, rival: &Rival) -> bool {
        (self.lock.is_some() && !rival.unlocked) || claim.age_of(rival) > STALE_TEMP_AGE
    }

    /// How long another writer's claim is respected: `patience`, doubled
    /// each time this writer is called off itself. Two that take longer
    /// than that for one save would keep calling each other off.
    fn respect(&self) -> Duration {
        self.patience * (1 << self.called_off).min(MOST_RESPECT)
    }

    fn respect_for(&self, claim: &Claim, rival: &Rival) -> Duration {
        if self.is_leftover(claim, rival) && !rival.in_place {
            self.respect() / FOR_A_LEFTOVER
        } else {
            self.respect()
        }
    }

    /// Ends the claim of a writer that took too long; `watched` is how much
    /// of that was spent here, waiting for it. True when nothing more is to
    /// come of it, whatever is still to be seen in the directory.
    fn overrule(&self, claim: &Claim, rival: &mut Rival, watched: Duration) -> io::Result<bool> {
        let is_leftover = self.is_leftover(claim, rival);
        if rival.in_place {
            // Once it has begun to rewrite the database, only the lock tells
            // whether it still is at it, or a very long time.
            return if is_leftover { Ok(true) } else { Err(still_rewriting(claim, rival)) };
        }
        match claim.call_off(rival) {
            // Another user's, in a directory where everybody removes
            // only their own files.
            Err(_) if is_leftover => return Ok(true),
            called_off => called_off?,
        }
        if rival.in_place {
            // It has begun since the directory was listed, and is not over
            // with this: to be judged as what it is.
            return Ok(false);
        }
        // Its age may be known better than from watching it, so the
        // wait can have been a little shorter than the patience.
        if watched >= self.patience / 2 {
            warn_yellow(&format!(
                "Warning: another process has been saving '{}' for more than {} s; \
                 saving without waiting any longer",
                self.db_path.display(),
                watched.max(claim.age_of(rival)).as_secs()
            ));
        }
        Ok(false)
    }

    /// Completes what was `cut_off` in the middle of the database. Done when
    /// it is this writer's turn: two at once could get in each other's way.
    fn complete(&self, claim: &Claim, cut_off: &[Rival]) -> io::Result<()> {
        for rival in cut_off {
            let done = match claim.settle(rival) {
                Ok(CutOff::Done) => None,
                Ok(CutOff::Completed) => Some("it has been completed".to_string()),
                Ok(CutOff::Kept(kept)) => {
                    Some(format!("what it was writing was kept in '{}'", kept.display()))
                }
                Err(e) => {
                    let content = claim.copy_of(rival);
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!(
                            "an earlier save was cut off while it rewrote it in place, and \
                             cannot be completed from '{}' ({e})",
                            content.display()
                        ),
                    ));
                }
            };
            if let Some(done) = done {
                warn_yellow(&format!(
                    "Warning: an earlier save of '{}' was cut off while it rewrote the file \
                     in place; {done}",
                    self.db_path.display()
                ));
            }
            // Another user's may have to stay, in a directory where
            // everybody removes only their own files.
            claim.remove_marker_of(rival);
        }
        Ok(())
    }

    /// Replaces the database by the content written to the claim. `None`:
    /// another writer has called this one off, nothing was replaced, and
    /// the save has to be done again, from the look at the database on.
    pub(crate) fn put_in_place(&mut self) -> io::Result<Option<Replaced>> {
        let Some(claim) = self.claim.take() else {
            return Ok(None);
        };
        let replaced = claim.put_in_place()?;
        if replaced.is_none() {
            self.called_off += 1;
            if self.called_off >= CALLED_OFF_LIMIT {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "it took so long that other processes went ahead each time; \
                     nothing was saved — run the command again",
                ));
            }
        }
        Ok(replaced)
    }
}

fn no_more_time() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "other processes are saving it, and there was no more time to wait for them; \
         nothing was saved — try again",
    )
}

fn still_rewriting(claim: &Claim, rival: &Rival) -> io::Error {
    let (content, marker) = (claim.copy_of(rival), claim.marker_of(rival));
    let check = if content.exists() {
        format!(
            "compare the database with '{}', which has all it was writing",
            content.display()
        )
    } else {
        "check the database".to_string()
    };
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!(
            "another process began to rewrite it in place and has not finished; \
             nothing was saved. If that process is gone, {check}, and remove '{}'",
            marker.display()
        ),
    )
}

/// The database is replaced where it really lives (a symlinked path is
/// followed, see [`Claim`]), so that is where the writers have to meet.
fn lock_path(db_path: &Path) -> PathBuf {
    crate::backend::aux_path(&followed(db_path), "lock")
}

fn open(path: &Path, db_path: &Path) -> io::Result<File> {
    // A name rusk derives itself: whatever sits there may have been
    // planted, and a link must not get some other file locked.
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the lock path is a symbolic link",
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    // A new lock file is as private as the database: whoever can open it
    // can hold the lock and make every save wait out its patience.
    #[cfg(unix)]
    if let Ok(db) = fs::metadata(db_path) {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(db.permissions().mode() & 0o666);
    }
    #[cfg(not(unix))]
    let _ = db_path;
    let file = match open_as_is(&mut options, path) {
        // Another user's lock file next to a shared database: being able
        // to read it is enough to lock it.
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => open_to_look(path)?,
        other => other?,
    };
    // A FIFO above all: nobody is at its other end.
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the lock path is not a regular file"));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_writer_waits_until_the_first_is_done() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tasks.json");

        let first = acquire(&db);
        assert!(first.lock.is_some());
        assert!(dir.path().join("tasks.json.lock").exists());

        // Held elsewhere: the wait runs out and the caller goes on unlocked.
        let impatient = acquire_within(&db, Duration::from_millis(30));
        assert!(impatient.lock.is_none());

        // Released on drop: the next writer gets it. Not necessarily at
        // once: a process another test thread is starting holds a copy of
        // every descriptor of this one from its fork to its exec, the lock
        // with it (seen once under a full `cargo test`).
        drop(first);
        assert!(acquire_within(&db, Duration::from_secs(5)).lock.is_some());
    }

    #[test]
    fn a_waiting_writer_gets_the_lock_as_soon_as_it_is_free() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tasks.json");
        let first = acquire(&db);

        let waiter = {
            let db = db.clone();
            std::thread::spawn(move || acquire(&db).lock.is_some())
        };
        std::thread::sleep(Duration::from_millis(50));
        drop(first);
        assert!(waiter.join().unwrap());
    }

    #[test]
    fn a_missing_directory_means_no_lock_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("no-such-dir").join("tasks.json");
        assert!(acquire(&db).lock.is_none());
    }

    /// The lock file is named after the database as given, not after a
    /// resolved form of the path: resolving opens the file (see
    /// `lock_path`).
    #[test]
    fn the_lock_sits_next_to_the_database_as_named() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("tasks.json"), "[]").unwrap();
        let roundabout = dir.path().join("sub").join("..").join("tasks.json");
        assert_eq!(
            lock_path(&roundabout),
            dir.path().join("sub").join("..").join("tasks.json.lock")
        );
        assert!(acquire(&roundabout).lock.is_some());
        assert!(dir.path().join("tasks.json.lock").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_chain_of_relative_links_leads_to_the_real_file() {
        let dir = tempfile::tempdir().unwrap();
        let real_dir = dir.path().join("dotfiles");
        let link_dir = dir.path().join("links");
        fs::create_dir(&real_dir).unwrap();
        fs::create_dir(&link_dir).unwrap();
        fs::write(real_dir.join("tasks.json"), "[]").unwrap();
        // tasks.json -> links/first -> ../dotfiles/tasks.json
        std::os::unix::fs::symlink("../dotfiles/tasks.json", link_dir.join("first")).unwrap();
        let link = dir.path().join("tasks.json");
        std::os::unix::fs::symlink("links/first", &link).unwrap();

        let through_links = acquire(&link);
        assert!(through_links.lock.is_some());
        assert!(real_dir.join("tasks.json.lock").exists());
        assert!(!dir.path().join("tasks.json.lock").exists());
        assert!(!link_dir.join("first.lock").exists());
        let direct = acquire_within(&real_dir.join("tasks.json"), Duration::ZERO);
        assert!(direct.lock.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn writers_of_a_symlinked_database_meet_at_the_real_file() {
        let dir = tempfile::tempdir().unwrap();
        let real_dir = dir.path().join("dotfiles");
        fs::create_dir(&real_dir).unwrap();
        fs::write(real_dir.join("tasks.json"), "[]").unwrap();
        let link = dir.path().join("tasks.json");
        std::os::unix::fs::symlink(real_dir.join("tasks.json"), &link).unwrap();

        let through_link = acquire(&link);
        assert!(through_link.lock.is_some());
        assert!(real_dir.join("tasks.json.lock").exists());
        assert!(!dir.path().join("tasks.json.lock").exists());
        let direct = acquire_within(&real_dir.join("tasks.json"), Duration::ZERO);
        assert!(direct.lock.is_none());
    }

    /// A FIFO in place of the lock file was opened for reading where it could
    /// not be opened for both, and waited at for ever (security review of
    /// 1.0.0).
    #[cfg(unix)]
    #[test]
    fn nobody_waits_at_a_fifo_in_place_of_the_lock_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tasks.json");
        let fifo = dir.path().join("tasks.json.lock");
        crate::atomic::tests::make_fifo(&fifo);
        for mode in [0o666, 0o444] {
            fs::set_permissions(&fifo, fs::Permissions::from_mode(mode)).unwrap();
            let started = Instant::now();
            let mut lock = acquire(&db);
            assert!(lock.lock.is_none(), "{mode:o}");
            lock.claim().unwrap();
            assert!(started.elapsed() < PATIENCE / 2, "{:?}", started.elapsed());
        }
    }

    /// Security review of 1.0.0: what was cut off is completed in the file
    /// that was compared with it, never in one a link leads to that has taken
    /// its place since the database was found.
    #[cfg(unix)]
    #[test]
    fn what_was_cut_off_is_not_completed_behind_a_link() {
        let dir = tempfile::tempdir().unwrap();
        cut_off(dir.path(), "half", MINUTE, "00000000000000aa");
        let db = dir.path().join("tasks.json");
        let victim = dir.path().join("profile");
        fs::write(&victim, "half").unwrap();
        // As `WriterLock::complete` does, once its turn has come.
        let claim = Claim::make(&db, false).unwrap();
        let rival = claim.rivals().unwrap().into_iter().next().unwrap();
        fs::remove_file(&db).unwrap();
        std::os::unix::fs::symlink(&victim, &db).unwrap();
        let settled = claim.settle(&rival).unwrap();
        assert!(matches!(settled, CutOff::Kept(_)), "{settled:?}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "half");
        let kept = dir.path().join("tasks.json.00000000000000aa.unsaved");
        assert_eq!(fs::read_to_string(kept).unwrap(), "half and half");
    }

    #[cfg(unix)]
    #[test]
    fn the_lock_file_of_a_private_database_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tasks.json");
        fs::write(&db, "[]").unwrap();
        fs::set_permissions(&db, fs::Permissions::from_mode(0o600)).unwrap();

        assert!(acquire(&db).lock.is_some());
        let lock = fs::metadata(dir.path().join("tasks.json.lock")).unwrap();
        assert_eq!(lock.permissions().mode() & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_planted_symlink_is_not_locked_through() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tasks.json");
        let victim = dir.path().join("victim");
        fs::write(&victim, "keep").unwrap();
        std::os::unix::fs::symlink(&victim, dir.path().join("tasks.json.lock")).unwrap();

        assert!(acquire(&db).lock.is_none());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
    }

    /// A directory where the lock file goes: there is no lock to be had, as
    /// on a filesystem that has none.
    fn without_locks(dir: &Path) -> PathBuf {
        fs::create_dir(dir.join("tasks.json.lock")).unwrap();
        dir.join("tasks.json")
    }

    fn leave(dir: &Path, name: &str, age: Duration) -> PathBuf {
        let path = dir.join(name);
        let file = File::create(&path).unwrap();
        file.set_modified(std::time::SystemTime::now() - age).unwrap();
        path
    }

    fn save(writer: &mut WriterLock, data: &[u8]) -> io::Result<Option<Replaced>> {
        writer.claim()?.write(data)?;
        writer.put_in_place()
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names = crate::atomic::tests::names_in(dir);
        names.retain(|name| name != "tasks.json.lock");
        names
    }

    const SHORT: Duration = Duration::from_millis(200);
    /// The clock that stamps files goes in steps of some milliseconds.
    const NEARLY_SHORT: Duration = Duration::from_millis(180);
    const HOUR: Duration = Duration::from_secs(3600);

    /// Read, add one, write, from several threads that have no lock: the
    /// smallest program that loses updates.
    #[test]
    fn without_a_lock_the_claims_alone_keep_writers_apart() {
        const WRITERS: usize = 6;
        const ROUNDS: usize = 15;
        let dir = tempfile::tempdir().unwrap();
        let db = without_locks(dir.path());
        fs::write(&db, "0").unwrap();

        std::thread::scope(|scope| {
            for _ in 0..WRITERS {
                scope.spawn(|| {
                    for _ in 0..ROUNDS {
                        let mut writer = acquire(&db);
                        assert!(writer.lock.is_none());
                        writer.claim().unwrap();
                        let count: usize = fs::read_to_string(&db).unwrap().parse().unwrap();
                        let next = (count + 1).to_string();
                        assert!(save(&mut writer, next.as_bytes()).unwrap().is_some());
                    }
                });
            }
        });

        assert_eq!(fs::read_to_string(&db).unwrap(), (WRITERS * ROUNDS).to_string());
        assert_eq!(names_in(dir.path()), ["tasks.json"]);
    }

    /// The writer that is stuck learns that others went ahead, whether or
    /// not it has the lock.
    #[test]
    fn a_stuck_writer_is_not_waited_for_and_finds_out() {
        for with_lock in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let db = if with_lock {
                dir.path().join("tasks.json")
            } else {
                without_locks(dir.path())
            };
            let mut stuck = acquire(&db);
            assert_eq!(stuck.lock.is_some(), with_lock);
            let started = Instant::now();
            stuck.claim().unwrap().write(b"stuck").unwrap();

            let mut next = acquire_within(&db, SHORT);
            assert!(save(&mut next, b"next").unwrap().is_some());
            assert!(started.elapsed() >= NEARLY_SHORT, "{:?}", started.elapsed());
            drop(next);

            assert!(stuck.put_in_place().unwrap().is_none());
            assert_eq!(fs::read_to_string(&db).unwrap(), "next");
            // Once more, and with more patience for the others.
            assert_eq!(stuck.respect(), 2 * PATIENCE);
            assert!(save(&mut stuck, b"stuck, again").unwrap().is_some());
            assert_eq!(fs::read_to_string(&db).unwrap(), "stuck, again");
            assert_eq!(names_in(dir.path()), ["tasks.json"]);
        }
    }

    /// A file that is removed may stay in sight for as long as its writer
    /// has it open (network disks that work the way Windows does).
    #[test]
    fn a_claim_that_was_called_off_is_not_waited_for_again() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let db = without_locks(dir.path());
        let name = "tasks.json.00000000000000aa.unlocked.tmp";
        leave(dir.path(), name, HOUR);
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    let again = leave(dir.path(), "again", HOUR);
                    // Windows may refuse it while the file is being looked at.
                    let _ = fs::rename(again, dir.path().join(name));
                }
            });
            let started = Instant::now();
            let saved = save(&mut acquire(&db), b"new").map(|replaced| replaced.is_some());
            done.store(true, Ordering::Relaxed);
            assert!(saved.unwrap());
            assert!(started.elapsed() < PATIENCE / 2, "{:?}", started.elapsed());
        });
    }

    /// What a killed writer leaves behind is out of the way at once when it
    /// is old, and soon when it is not.
    #[test]
    fn leftovers_do_not_hold_up_the_next_save() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tasks.json");
        leave(dir.path(), "tasks.json.00000000000000aa.tmp", HOUR);
        leave(dir.path(), "tasks.json.00000000000000bb.unlocked.tmp", HOUR);
        leave(dir.path(), "tasks.json.00000000000000cc.inplace.tmp", HOUR);
        let other = leave(dir.path(), "notes.json.00000000000000dd.tmp", HOUR);

        let mut writer = acquire(&db);
        let started = Instant::now();
        writer.claim().unwrap();
        assert!(started.elapsed() < PATIENCE / FOR_A_LEFTOVER, "{:?}", started.elapsed());
        assert_eq!(names_in(dir.path()).len(), 2, "{:?}", names_in(dir.path()));
        assert!(other.exists());
        drop(writer);

        // Just now, by a writer that had the lock this one has.
        let started = Instant::now();
        leave(dir.path(), "tasks.json.00000000000000ee.tmp", Duration::ZERO);
        let mut writer = acquire_within(&db, FOR_A_LEFTOVER * SHORT);
        writer.claim().unwrap();
        assert!(started.elapsed() >= NEARLY_SHORT, "{:?}", started.elapsed());
        assert!(started.elapsed() < FOR_A_LEFTOVER * SHORT, "{:?}", started.elapsed());
    }

    /// The claims in `dir`, but for the one with the digits `not`.
    fn claims_in(dir: &Path, not: &str) -> Vec<String> {
        let mut names = names_in(dir);
        names.retain(|name| name.ends_with(".tmp") && !name.contains(not));
        names
    }

    /// Two that find each other: the one whose name comes first stays, and
    /// is never taken for a stuck one, however long that takes...
    #[test]
    fn a_waiting_writer_keeps_its_claim_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let db = without_locks(dir.path());
        let last = "ffffffffffffffff";
        let other = leave(dir.path(), &format!("tasks.json.{last}.unlocked.tmp"), Duration::ZERO);
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| acquire(&db).claim().map(|_| ()));
            let mut seen: Vec<String> = Vec::new();
            let watched = Instant::now();
            while watched.elapsed() < 5 * CLAIM_LIFETIME / 2 {
                for name in claims_in(dir.path(), last) {
                    let modified = fs::metadata(dir.path().join(&name)).and_then(|m| m.modified());
                    let age = modified.map(|at| at.elapsed().unwrap_or_default());
                    assert!(age.is_ok_and(|age| age < PATIENCE / 2) || !dir.path().join(&name).exists());
                    if !seen.contains(&name) {
                        seen.push(name);
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(seen.len() > 1, "{seen:?}");
            fs::remove_file(other).unwrap();
            waiter.join().unwrap().unwrap();
        });
    }

    /// ... and the other makes way: the first one could not go ahead while
    /// it is there.
    #[test]
    fn of_two_writers_that_wait_for_each_other_one_makes_way() {
        let dir = tempfile::tempdir().unwrap();
        let db = without_locks(dir.path());
        let first = "0000000000000000";
        let other = leave(dir.path(), &format!("tasks.json.{first}.unlocked.tmp"), Duration::ZERO);
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| acquire(&db).claim().map(|_| ()));
            let (mut there, mut away) = (0, 0);
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(5));
                match claims_in(dir.path(), first).len() {
                    0 => away += 1,
                    _ => there += 1,
                }
            }
            assert!(there < away, "{there} times there, {away} times away");
            assert!(!waiter.is_finished());
            fs::remove_file(other).unwrap();
            waiter.join().unwrap().unwrap();
        });
    }

    /// Whoever comes after its look at the directory does not hold up a
    /// writer: a crowd would never let anybody through.
    #[test]
    fn only_those_that_were_there_before_are_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let db = without_locks(dir.path());
        let last = "ffffffffffffffff";
        let other = leave(dir.path(), &format!("tasks.json.{last}.unlocked.tmp"), Duration::ZERO);
        std::thread::scope(|scope| {
            let started = Instant::now();
            let waiter = scope.spawn(|| save(&mut acquire(&db), b"new").map(|_| ()));
            while claims_in(dir.path(), last).is_empty() {
                std::thread::sleep(Duration::from_millis(1));
            }
            // Time for its look, but not for it to make another claim.
            std::thread::sleep(4 * CLAIM_LIFETIME / 10);
            leave(dir.path(), "tasks.json.fffffffffffffffe.unlocked.tmp", Duration::ZERO);
            fs::remove_file(other).unwrap();
            waiter.join().unwrap().unwrap();
            assert!(started.elapsed() < PATIENCE / 2, "{:?}", started.elapsed());
        });
        assert_eq!(fs::read_to_string(&db).unwrap(), "new");
    }

    const MINUTE: Duration = Duration::from_secs(60);

    /// Leaves in `dir` what a save has made that was cut off `age` ago while
    /// it rewrote the database in place, `begun` being as far as it got.
    fn cut_off(dir: &Path, begun: &str, age: Duration, digits: &str) {
        fs::write(dir.join("tasks.json"), begun).unwrap();
        let content = leave(dir, &format!("tasks.json.{digits}.tmp"), age);
        let mut content = OpenOptions::new().write(true).open(content).unwrap();
        io::Write::write_all(&mut content, b"half and half").unwrap();
        content.set_modified(std::time::SystemTime::now() - age).unwrap();
        leave(dir, &format!("tasks.json.{digits}.inplace.tmp"), age);
    }

    /// Cut off while it rewrote the database in place, a save leaves the
    /// only complete copy of what it was writing. With the lock in hand the
    /// next writer knows that it is over, and completes it.
    #[test]
    fn a_rewrite_in_place_that_was_cut_off_is_completed() {
        let kept = "tasks.json.00000000000000aa.unsaved";
        for (begun, then, left) in [
            ("", "half and half", None),
            ("half and", "half and half", None),
            ("half and half", "half and half", None),
            // Not begun, or repaired by hand.
            ("something else", "something else", Some(kept)),
            ("half and half and more", "half and half and more", Some(kept)),
        ] {
            let dir = tempfile::tempdir().unwrap();
            cut_off(dir.path(), begun, MINUTE, "00000000000000aa");
            let db = dir.path().join("tasks.json");
            acquire(&db).claim().unwrap();
            assert_eq!(fs::read_to_string(&db).unwrap(), then, "{begun:?}");
            let names: Vec<&str> = ["tasks.json"].into_iter().chain(left).collect();
            assert_eq!(names_in(dir.path()), names, "{begun:?}");
            if left.is_some() {
                assert_eq!(fs::read_to_string(dir.path().join(kept)).unwrap(), "half and half");
            }
        }

        // Called off by a writer that was too late to stop it, the copy has
        // another name.
        let dir = tempfile::tempdir().unwrap();
        cut_off(dir.path(), "half", MINUTE, "00000000000000aa");
        let copy = dir.path().join("tasks.json.00000000000000aa.tmp");
        fs::rename(&copy, copy.with_extension("gone.tmp")).unwrap();
        let db = dir.path().join("tasks.json");
        acquire(&db).claim().unwrap();
        assert_eq!(fs::read_to_string(&db).unwrap(), "half and half");
        assert_eq!(names_in(dir.path()), ["tasks.json"]);

        // The lock may not reach everybody: one that began just now is
        // given the time it takes.
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        cut_off(dir.path(), "half", Duration::ZERO, "00000000000000aa");
        let db = dir.path().join("tasks.json");
        acquire_within(&db, SHORT).claim().unwrap();
        assert!(started.elapsed() >= NEARLY_SHORT, "{:?}", started.elapsed());
        assert_eq!(fs::read_to_string(&db).unwrap(), "half and half");
    }

    /// Completing it is a change to the database like any other, and waits
    /// for its turn.
    #[test]
    fn what_was_cut_off_is_completed_after_those_before() {
        let dir = tempfile::tempdir().unwrap();
        cut_off(dir.path(), "half", MINUTE, "00000000000000aa");
        // Digits on either side of whatever this writer gets.
        for digits in ["0000000000000000", "ffffffffffffffff"] {
            leave(dir.path(), &format!("tasks.json.{digits}.unlocked.tmp"), Duration::ZERO);
        }
        let db = dir.path().join("tasks.json");
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| acquire(&db).claim().map(|_| ()));
            for digits in ["0000000000000000", "ffffffffffffffff"] {
                std::thread::sleep(SHORT);
                assert_eq!(fs::read_to_string(&db).unwrap(), "half");
                let other = dir.path().join(format!("tasks.json.{digits}.unlocked.tmp"));
                fs::remove_file(other).unwrap();
            }
            waiter.join().unwrap().unwrap();
        });
        assert_eq!(fs::read_to_string(&db).unwrap(), "half and half");
        assert_eq!(names_in(dir.path()), ["tasks.json"]);
    }

    /// Without the lock there is no telling whether it is over. Nothing is
    /// done to a database somebody may still be writing to, for an hour.
    #[test]
    fn without_the_lock_a_rewrite_in_place_is_over_when_it_is_old() {
        let digits = "00000000000000aa.unlocked";
        let content = format!("tasks.json.{digits}.tmp");
        let marker = format!("tasks.json.{digits}.inplace.tmp");
        let dir = tempfile::tempdir().unwrap();
        let db = without_locks(dir.path());
        cut_off(dir.path(), "half", 50 * MINUTE, digits);
        let error = acquire(&db).claim().map(|_| ()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let error = error.to_string();
        assert!(error.contains(&content) && error.contains(&marker), "{error}");
        assert_eq!(names_in(dir.path()), ["tasks.json", &marker, &content]);
        assert_eq!(fs::read_to_string(&db).unwrap(), "half");

        // Called off too late, the content has another name.
        let away = format!("tasks.json.{digits}.gone.tmp");
        fs::rename(dir.path().join(&content), dir.path().join(&away)).unwrap();
        let error = acquire(&db).claim().map(|_| ()).unwrap_err().to_string();
        assert!(error.contains(&away) && error.contains(&marker), "{error}");
        assert!(dir.path().join(&away).exists());

        fs::remove_file(dir.path().join(&away)).unwrap();
        let error = acquire(&db).claim().map(|_| ()).unwrap_err().to_string();
        assert!(!error.contains(&content) && !error.contains(&away), "{error}");
        assert!(error.contains(&marker), "{error}");

        cut_off(dir.path(), "half", HOUR + MINUTE, digits);
        acquire(&db).claim().unwrap();
        assert_eq!(fs::read_to_string(&db).unwrap(), "half and half");
        assert_eq!(names_in(dir.path()), ["tasks.json"]);
    }

    /// The copy is not given up before the database has all of it.
    #[cfg(unix)]
    #[test]
    fn a_rewrite_in_place_that_cannot_be_completed_keeps_its_copy() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        cut_off(dir.path(), "half", MINUTE, "00000000000000aa");
        let db = dir.path().join("tasks.json");
        fs::set_permissions(&db, fs::Permissions::from_mode(0o400)).unwrap();
        if OpenOptions::new().write(true).open(&db).is_ok() {
            eprintln!("skipping: running as a user that ignores file modes (root?)");
            return;
        }
        let before = names_in(dir.path());
        let error = acquire(&db).claim().map(|_| ()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("tasks.json.00000000000000aa.tmp"), "{error}");
        assert_eq!(names_in(dir.path()), before);
        assert_eq!(fs::read_to_string(&db).unwrap(), "half");

        // A copy that cannot be read (another user's) is no empty one.
        fs::set_permissions(&db, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&db, "").unwrap();
        let copy = dir.path().join("tasks.json.00000000000000aa.tmp");
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o000)).unwrap();
        acquire(&db).claim().unwrap();
        assert_eq!(names_in(dir.path()), ["tasks.json", "tasks.json.00000000000000aa.unsaved"]);
    }

    /// Called off too late: it was past its last look at its claim, and
    /// rewrites the database. That takes as long as it takes.
    #[test]
    fn a_rewrite_in_place_that_began_meanwhile_is_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let db = without_locks(dir.path());
        let name = "tasks.json.00000000000000aa.unlocked";
        let claim = leave(dir.path(), &format!("{name}.tmp"), Duration::ZERO);
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| acquire_within(&db, 10 * SHORT).claim().map(|_| ()));
            std::thread::sleep(5 * SHORT);
            let marker = leave(dir.path(), &format!("{name}.inplace.tmp"), Duration::ZERO);
            fs::remove_file(claim).unwrap();
            // Past the patience there was left for the claim.
            std::thread::sleep(6 * SHORT);
            fs::remove_file(marker).unwrap();
            waiter.join().unwrap().unwrap();
        });
    }

    /// Whatever goes on around it, a save ends: all the waiting it does is
    /// taken together.
    #[test]
    fn waiting_has_an_end() {
        let dir = tempfile::tempdir().unwrap();
        let db = without_locks(dir.path());
        let mut writer = acquire_within(&db, SHORT);
        leave(dir.path(), "tasks.json.00000000000000aa.unlocked.tmp", Duration::ZERO);
        writer.claim().unwrap();
        assert!(writer.waited >= NEARLY_SHORT, "{:?}", writer.waited);
        drop(writer);

        let mut writer = acquire(&db);
        writer.waited = IN_ALL * PATIENCE;
        leave(dir.path(), "tasks.json.00000000000000bb.unlocked.tmp", Duration::ZERO);
        let error = writer.claim().map(|_| ()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("nothing was saved"), "{error}");
        assert_eq!(names_in(dir.path()), ["tasks.json.00000000000000bb.unlocked.tmp"]);
    }

    /// Somebody has to answer by then: whether it is the lock another writer
    /// has or its claim, it is not waited for any longer, nothing is saved,
    /// and the other writer goes on undisturbed.
    #[test]
    fn at_the_deadline_the_waiting_ends_without_a_save() {
        for with_lock in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let db = if with_lock {
                dir.path().join("tasks.json")
            } else {
                without_locks(dir.path())
            };
            let mut other = acquire(&db);
            other.claim().unwrap().write(b"theirs").unwrap();
            let theirs = names_in(dir.path());

            let started = Instant::now();
            let error = until(started + SHORT, || {
                let mut writer = acquire(&db);
                assert_eq!(writer.missed, with_lock);
                save(&mut writer, b"ours").map(|_| ())
            })
            .unwrap_err();
            assert!(started.elapsed() >= SHORT, "{:?}", started.elapsed());
            assert!(started.elapsed() < PATIENCE / 2, "{:?}", started.elapsed());
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            assert!(error.to_string().contains("nothing was saved"), "{error}");
            assert_eq!(names_in(dir.path()), theirs);
            assert!(other.put_in_place().unwrap().is_some());
            assert_eq!(fs::read_to_string(&db).unwrap(), "theirs");
        }
    }

    /// It is about the waiting: where there is nobody to wait for, a save
    /// that comes late goes through. And it holds for the work it was set
    /// for, no longer.
    #[test]
    fn a_deadline_that_has_passed_stops_nobody_who_need_not_wait() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tasks.json");
        let passed = Instant::now();
        until(passed, || {
            assert!(save(&mut acquire(&db), b"new").unwrap().is_some());
            until(passed + HOUR, || assert_eq!(acquire(&db).deadline, Some(passed + HOUR)));
            assert_eq!(acquire(&db).deadline, Some(passed));
        });
        assert_eq!(fs::read_to_string(&db).unwrap(), "new");
        assert_eq!(acquire(&db).deadline, None);
    }

    /// Two that cannot keep up with each other's patience do not go on for
    /// ever either.
    #[test]
    fn a_writer_that_is_always_called_off_gives_up() {
        let dir = tempfile::tempdir().unwrap();
        let db = without_locks(dir.path());
        let mut writer = acquire(&db);
        for round in 1..=CALLED_OFF_LIMIT {
            writer.claim().unwrap().write(b"late").unwrap();
            for name in names_in(dir.path()) {
                fs::remove_file(dir.path().join(name)).unwrap();
            }
            let outcome = writer.put_in_place();
            if round < CALLED_OFF_LIMIT {
                assert!(outcome.unwrap().is_none());
            } else {
                assert!(outcome.unwrap_err().to_string().contains("nothing was saved"));
            }
        }
        assert!(!db.exists());
    }

    /// A directory that can be written to but not listed. With the lock the
    /// others are known to be out; without it there is no telling.
    #[cfg(unix)]
    #[test]
    fn without_the_lock_a_directory_that_cannot_be_read_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let locked = tempfile::tempdir().unwrap();
        let unlocked = tempfile::tempdir().unwrap();
        let with_lock = locked.path().join("tasks.json");
        let without_lock = without_locks(unlocked.path());
        let chmod = |mode| {
            for dir in [&locked, &unlocked] {
                fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode)).unwrap();
            }
        };
        chmod(0o300);
        let readable = fs::read_dir(locked.path()).is_ok();
        let first = save(&mut acquire(&with_lock), b"new").map(|replaced| replaced.is_some());
        let second = save(&mut acquire(&without_lock), b"new").map(|_| ());
        chmod(0o700);
        if readable {
            eprintln!("skipping: running as a user that ignores directory modes (root?)");
            return;
        }
        assert!(first.unwrap());
        let error = second.unwrap_err().to_string();
        assert!(error.contains("other writers"), "{error}");
        assert_eq!(names_in(unlocked.path()), [""; 0]);
    }
}
