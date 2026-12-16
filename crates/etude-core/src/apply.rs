//! Apply and undo.
//!
//! Ordering rule for `apply()`: the journal is written before the first move,
//! and each entry is marked done only after its move succeeds. So the journal
//! never claims a move that did not happen, unless a power cut persists a
//! record without its move (see below). Each done record is ordered behind its
//! move with a barrier sync, and one full flush ends the run.
//!
//! A crash or power cut between a move succeeding and its progress frame
//! reaching disk leaves the entry reading as not done. Records persist as an
//! in-order prefix, so after a power cut every surviving move except the
//! newest has its record. `undo` recovers that one entry, and only that one,
//! because apply moves in order: the successor of the last recorded done is
//! the single place a loss can hide. A record may also persist without its
//! move; undo reconciles that too. On macOS the move itself is one atomic
//! syscall.
//!
//! `undo()` persists its own progress per entry and self-heals an entry whose
//! move landed but whose record did not. See its doc comment for exactly what
//! that promises and what it does not.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::journal::{
    CreatedDirectory, Entry, EntryState, Journal, Method, Sealer, TagChange, ValidatedDirectory,
    fingerprint,
};
use crate::plan::{BindingContext, BoundPlan, Plan};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::{identity_at, move_into_validated, open_checked_folder};
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod stage_notice;

const COPY_MISMATCH: &str = "cross-device copy size mismatch";

// Some filesystems have no directory fsync operation. File sync errors
// still propagate before publication. https://man7.org/linux/man-pages/man2/fsync.2.html
// https://github.com/torvalds/linux/blob/v6.14/fs/sync.c (vfs_fsync_range)
fn supported_directory_sync(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if directory_sync_unsupported(e.kind(), e.raw_os_error()) => Ok(()),
        other => other,
    }
}

/// Whether a failed folder sync means the filesystem has none. By kind, and
/// on macOS also by number: Darwin sys/errno.h ENOTSUP (45) has no kind of
/// its own in some Rust releases, as for the file flush below.
fn directory_sync_unsupported(kind: io::ErrorKind, raw: Option<i32>) -> bool {
    matches!(
        kind,
        io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
    ) || (cfg!(target_os = "macos") && raw == Some(45))
}

fn finish_copy(source_sync: io::Result<()>, mut outcome: MoveOutcome) -> MoveOutcome {
    if let Err(error) = supported_directory_sync(source_sync) {
        outcome.notices.push(format!(
            "The move finished, but syncing the source directory failed: {error}"
        ));
    }
    outcome
}

#[cfg(target_os = "macos")]
fn sync_file(file: &fs::File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // Rust uses F_FULLFSYNC without a fallback. Some filesystems implement only fsync.
    // https://github.com/rust-lang/rust/blob/0ef1bc386059596dada8fb65b50425aab2ea637a/library/std/src/sys/fs/unix.rs
    // https://github.com/apple-oss-distributions/xnu/blob/xnu-11215.81.4/bsd/man/man2/fcntl.2
    full_sync_or_fsync(file.sync_all(), || {
        unsafe extern "C" {
            fn fsync(fd: i32) -> i32;
        }
        loop {
            // SAFETY: the borrowed file owns this descriptor throughout the call.
            if unsafe { fsync(file.as_raw_fd()) } == 0 {
                return Ok(());
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    })
}

#[cfg(target_os = "macos")]
fn full_sync_or_fsync(
    result: io::Result<()>,
    fsync: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    match result {
        Err(e) if full_sync_unsupported(e.kind(), e.raw_os_error()) => fsync(),
        result => result,
    }
}

/// Whether a failed F_FULLFSYNC means the filesystem does not offer it.
/// Darwin sys/errno.h: EINVAL (22), ENOTTY (25) for an unsupported control
/// operation, and ENOTSUP (45). Matched by number as well as by kind: the
/// kind std gives 45 differs between Rust releases, and where it is not
/// `Unsupported` a copy to such a disk failed instead of falling back.
#[cfg(target_os = "macos")]
fn full_sync_unsupported(kind: io::ErrorKind, raw: Option<i32>) -> bool {
    matches!(
        kind,
        io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
    ) || matches!(raw, Some(22 | 25 | 45))
}

/// A Finder tag arrived on the original while it was copied to another
/// disk, and the copy could not be removed. The original keeps its tag.
const TAG_ARRIVED_DURING_COPY: &str = "a Finder tag was added to the original while it was copied to another disk, so the original was kept with its tag";

/// A copy to another disk came out a different size from the original. The
/// original is kept when this happens.
pub fn is_copy_mismatch(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.to_string() == COPY_MISMATCH)
}

/// A failed move left a copy or second name, or hit an occupied destination
/// whose identity could not be checked. Wraps the error that stopped the move.
#[derive(Debug)]
struct CopyLeftBehind {
    cause: io::Error,
    leaf: std::ffi::OsString,
    confirmed: bool,
}

impl std::fmt::Display for CopyLeftBehind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let detail = if self.confirmed {
            "a copy remains at the destination"
        } else {
            "the occupied destination could not be checked"
        };
        write!(f, "{}; {detail}", self.cause)
    }
}

impl std::error::Error for CopyLeftBehind {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

fn copy_left_behind(error: io::Error, leaf: &std::ffi::OsStr) -> io::Error {
    copy_left_error(error, leaf, true)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn copy_left_uncertain(error: io::Error, leaf: &std::ffi::OsStr) -> io::Error {
    copy_left_error(error, leaf, false)
}

fn copy_left_error(error: io::Error, leaf: &std::ffi::OsStr, confirmed: bool) -> io::Error {
    io::Error::new(
        error.kind(),
        CopyLeftBehind {
            cause: error,
            leaf: leaf.to_owned(),
            confirmed,
        },
    )
}

/// A hard link that found its own inode may be a replay or another process's
/// link. Keep both names, and mark it uncertain because another process may
/// have created that link. An unreadable destination also needs inspection.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn hard_link_collision(
    error: io::Error,
    leaf: &std::ffi::OsStr,
    source: (u64, u64),
    destination: io::Result<(u64, u64)>,
) -> io::Error {
    match destination {
        Ok(found) if found == source => copy_left_uncertain(error, leaf),
        Err(err) if !is_absent(&err) => copy_left_uncertain(error, leaf),
        _ => error,
    }
}

/// `error` as the rename or link that makes a move would return it: marked
/// when its reply may have been lost. For tests.
#[doc(hidden)]
pub fn reply_may_be_lost_for_tests(error: io::Error) -> io::Error {
    reply_may_be_lost(error)
}

/// A move error that says it left a copy under `leaf` in the destination's
/// folder, as a failed cross-volume move reports one. For tests.
#[doc(hidden)]
pub fn copy_left_behind_for_tests(error: io::Error, leaf: &std::ffi::OsStr) -> io::Error {
    copy_left_behind(error, leaf)
}

/// True when a failed move left a copy or second name, or its occupied
/// destination could not be checked.
pub fn is_copy_left_behind(error: &io::Error) -> bool {
    copy_left_details(error).is_some()
}

fn copy_left_details(error: &io::Error) -> Option<&CopyLeftBehind> {
    error.get_ref()?.downcast_ref()
}

/// Why a move that left a copy failed.
#[cfg(all(test, target_os = "macos"))]
fn copy_left_cause(error: &io::Error) -> Option<&io::Error> {
    Some(&copy_left_details(error)?.cause)
}

#[cfg(all(test, target_os = "macos"))]
fn left_copy_path(error: &io::Error, destination: &Path) -> Option<PathBuf> {
    Some(destination.with_file_name(&copy_left_details(error)?.leaf))
}

/// Why a move that left a copy failed, for the caller to print beside the
/// copy's path. The tag refusal says the item "was left in place"; with a copy
/// left too, it says only what is true of both.
fn left_copy_reason(error: io::Error) -> io::Error {
    let error = without_copy_left(error);
    if is_tagged_across_volumes(&error) {
        io::Error::new(error.kind(), TAG_ARRIVED_DURING_COPY)
    } else {
        error
    }
}

/// The error that stopped the move, without the copy-left marker.
fn without_copy_left(error: io::Error) -> io::Error {
    if !is_copy_left_behind(&error) {
        return error;
    }
    match error
        .into_inner()
        .map(|inner| inner.downcast::<CopyLeftBehind>())
    {
        Some(Ok(left)) => left.cause,
        _ => unreachable!("checked to be a CopyLeftBehind just above"),
    }
}

/// Two folder names that are one folder on the volume: see
/// [`ApplyError::DestinationSpelling`].
#[derive(Debug)]
pub struct SpellingClash {
    /// The plan's destination folder.
    pub folder: PathBuf,
    /// The other name it is one folder with.
    pub other: String,
    /// `other` is an entry already in the root; otherwise it is another
    /// folder of the same plan.
    pub on_disk: bool,
}

#[derive(Debug)]
pub enum ApplyError {
    Io(io::Error),
    Journal(crate::journal::JournalError),
    DestinationExists(PathBuf),
    DestinationCollision(PathBuf),
    DestinationIsSynced(PathBuf),
    /// A file sits where a destination folder has to be made.
    DestinationBlocked(PathBuf),
    /// A destination folder is a package or holds a project: one item, which
    /// takes no files. Found before anything moves.
    DestinationIsUnit(PathBuf),
    /// A destination folder already there takes no new entry from this user
    /// (no write or search permission, or a read-only volume). Found before
    /// anything moves.
    DestinationNotWritable(PathBuf),
    /// A folder was replaced or ceased to be a real directory after planning.
    DestinationDirectoryChanged(PathBuf),
    /// A destination folder of the plan is one folder with `other` on this
    /// volume, which ignores the difference in spelling: an entry already in
    /// the root (`on_disk`), or another folder of the same plan. Found before
    /// anything moves.
    DestinationSpelling(Box<SpellingClash>),
    /// The folder an item was to be moved out of is not the folder that was
    /// checked: it is gone, it is a link now, or it is another folder under
    /// the same name. Nothing was moved for that item.
    SourceDirectoryChanged(PathBuf),
    /// The item at a move's source, in the folder that was checked, is not the
    /// item that was checked a moment before. Nothing was moved for it.
    SourceItemChanged(PathBuf),
    /// The root or a destination folder carries the immutable flag, so no
    /// entry can be renamed into or out of it. Refused before any move.
    DestinationLocked(Box<(PathBuf, crate::scan::LockKind)>),
    /// The OS could not tell us a filename's normalized form, so whether two
    /// destinations collide is unknown. Refusing is the only honest answer:
    /// guessing "they don't" is the guess that moves files.
    CannotCompareNames(PathBuf),
    /// Injected by tests to prove the journal stays resumable.
    Injected(usize),
    StalePlan(io::Error),
}

/// Marks the `AlreadyExists` error raised when a folder this apply had to make
/// was made by someone else after the plan. Any other `AlreadyExists` at the
/// rename is a file that landed on the destination.
#[derive(Debug)]
struct FolderAppeared;

impl std::fmt::Display for FolderAppeared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a folder it needed to make appeared after the plan was made")
    }
}

impl std::error::Error for FolderAppeared {}

fn folder_appeared_error() -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, FolderAppeared)
}

/// True when `error` is a destination folder that appeared after planning, as
/// opposed to a file landing at a rename.
pub fn is_folder_appeared(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<FolderAppeared>())
}

/// An apply failure and the durable journal, if one had already been saved.
///
/// `durable_journal_id` is present once the sealed journal has been published
/// under its name, even if the folder sync that follows failed: the record
/// then reads refused. It is absent for failures before publication, for a
/// failed publication, for a record removed because its refusal could not be
/// written, and when no journal was requested.
#[derive(Debug)]
pub struct ApplyFailure {
    /// Per-item notices from moves completed before this report.
    pub move_notices: Box<[MoveNotice]>,
    pub error: ApplyError,
    pub durable_journal_id: Option<String>,
    /// Items that had left their original place, or files that had a tag
    /// written, when the apply stopped. Zero means the folder is as it was: any
    /// empty folder this attempt made has been removed again.
    pub moved: usize,
    /// Where a failed move left a copy or a second name, or found an occupied
    /// destination that it could not check.
    pub copy_left: Option<Box<Path>>,
    /// The destination was occupied and could not be checked for the copy.
    pub copy_left_uncertain: bool,
    /// Folders this apply created that are still there, still the folder it
    /// made, when it stopped after moving something. The journal records each
    /// one, so undo removes it once it is empty. Empty when nothing moved: a
    /// failure that moved nothing removes the folders it made.
    pub created_folders: Box<[PathBuf]>,
    /// The attempt took nothing from its place and its saved journal, if
    /// any, now reads refused. Only then can a vanished source be reported
    /// as a stale plan.
    nothing_taken: bool,
    /// The record was removed because its refusal could not be written. The
    /// ID is then absent although a record was published, and nothing may
    /// stand in for the journal error.
    record_removed: bool,
    /// The attempt's record, still locked as it was through the run, so no
    /// undo reads it before it says how the attempt ended. Released by
    /// [`ApplyFailure::released`] before the failure is returned.
    record_hold: Option<fs::File>,
}

impl ApplyFailure {
    /// Let go of the record once its last rewrite is done, before the
    /// failure is returned: a caller that keeps the failure while it undoes
    /// the record must not wait on its own hold.
    fn released(mut self) -> Self {
        self.record_hold = None;
        self
    }
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // The whole error, not e.kind(). kind() renders a Rust-internal
            // category -- "uncategorized error", "entity not found" -- while
            // the error itself renders what the OS actually said: "Operation
            // not permitted (os error 1)". The category names nothing a user
            // can search for and suggests nothing; the OS text does both.
            //
            // Found for real: apply on an exFAT volume reported "io error:
            // uncategorized error" during issue #21, which is why that issue
            // took a syscall-level reproduction to diagnose rather than
            // reading the message. Noted there as a secondary finding and
            // fixed here.
            //
            // On paths: an io::Error raised BY THE OS carries the errno and
            // its text, never the path operated on, so rendering it in full
            // does not weaken the "errors never contain paths unless
            // --explain" claim. Checked directly against a filename designed
            // to be obvious if it appeared.
            //
            // That is a fact about OS-raised errors, not about the type. A
            // review corrected an earlier version of this comment that said
            // io::Error can never hold a path: io::Error::other(msg) takes
            // arbitrary text and would happily carry one. Nothing in this
            // crate does that today -- every custom payload here is a fixed
            // string ("path contains a NUL byte", "cross-device copy size
            // mismatch") -- but the guarantee lives in what we construct,
            // not in what the type forbids. Anyone adding an
            // io::Error::other with a formatted path is the one who breaks
            // it, and an_io_error_names_the_os_reason_without_naming_the_path
            // is what should catch them.
            ApplyError::StalePlan(e) => write!(f, "refused: {e}; replan required"),
            ApplyError::Io(e) => write!(f, "io error: {e}"),
            ApplyError::Journal(e) => write!(f, "{e}"),
            ApplyError::DestinationExists(p) => {
                write!(f, "destination already exists: {}", crate::redact::path(p))
            }
            ApplyError::DestinationCollision(p) => write!(
                f,
                "two files in this plan would move to the same destination: {}",
                crate::redact::path(p)
            ),
            ApplyError::DestinationBlocked(p) => write!(
                f,
                "a file holds the name of a destination folder: {}",
                crate::redact::path(p)
            ),
            ApplyError::DestinationNotWritable(p) => write!(
                f,
                "sweep cannot add files to a destination folder: {}",
                crate::redact::path(p)
            ),
            ApplyError::DestinationIsUnit(p) => write!(
                f,
                "a destination folder is a package or a project folder, which is one item; files are not put inside it: {}",
                crate::redact::path(p)
            ),
            ApplyError::DestinationDirectoryChanged(p) => write!(
                f,
                "refused: destination folder identity changed or was unavailable: {}",
                crate::redact::path(p)
            ),
            ApplyError::DestinationSpelling(clash) => write!(
                f,
                "refused: the destination folder {} is one folder with {} here, where the two \
                 names differ only by spelling: {}; nothing moved",
                crate::redact::path(&clash.folder),
                if clash.on_disk {
                    "an existing folder"
                } else {
                    "another folder of this plan"
                },
                crate::shown_text(&clash.other)
            ),
            ApplyError::SourceDirectoryChanged(p) => write!(
                f,
                "refused: source folder identity changed or was unavailable: {}; nothing moved for this file",
                crate::redact::path(p)
            ),
            ApplyError::SourceItemChanged(p) => write!(
                f,
                "refused: source item identity changed or was unavailable: {}; nothing moved for this file",
                crate::redact::path(p)
            ),
            ApplyError::CannotCompareNames(p) => write!(
                f,
                "refused: cannot compare {} against the other destinations. The system \
                 would not normalise the name. A collision cannot be ruled out",
                crate::redact::path(p)
            ),
            ApplyError::DestinationIsSynced(p) => write!(
                f,
                "refused: destination {} is inside a cloud-synced folder",
                crate::redact::path(p)
            ),
            ApplyError::DestinationLocked(locked) => write!(
                f,
                "refused: folder {} is locked; nothing moved",
                crate::redact::path(&locked.0)
            ),
            ApplyError::Injected(n) => write!(f, "injected failure at move {n}"),
        }
    }
}

#[derive(Debug)]
pub struct MoveNotice {
    /// Zero-based index in the original plan and journal.
    pub index: usize,
    pub path: PathBuf,
    pub message: String,
}

#[derive(Debug)]
struct MoveOutcome {
    method: Method,
    notices: Vec<String>,
}

impl MoveOutcome {
    fn report_notices(self, notices: &mut Vec<MoveNotice>, index: usize, path: &Path) {
        notices.extend(self.notices.into_iter().map(|message| MoveNotice {
            index,
            path: path.to_owned(),
            message,
        }));
    }
}

impl From<Method> for MoveOutcome {
    fn from(method: Method) -> Self {
        Self {
            method,
            notices: Vec::new(),
        }
    }
}

#[derive(Debug, Default)]
pub struct ApplyReport {
    /// Per-item notices from moves completed before this report.
    pub move_notices: Vec<MoveNotice>,
    /// Items now at their destinations. An item that was tagged during its
    /// move and could not be returned is still counted here, because it is
    /// there; it is also counted in `tagged_not_returned`.
    pub moved: usize,
    /// Items left at their origins because they carry a Finder tag: tagged
    /// when checked at move time, or tagged during the move and moved back.
    /// A count only; no tag names and no paths.
    pub held_tagged: usize,
    /// Items left at their origins because they carried the immutable flag
    /// when checked just before their move. In a tag plan, files that were
    /// locked when checked and so received no tag. A count only.
    pub held_locked: usize,
    /// Tagged items that would have had to cross volumes, which would strip
    /// the tag. Left at their origins.
    pub held_cross_volume: usize,
    /// Items tagged during their move that could not be moved back (the
    /// origin was occupied, or the return failed). They stay at their
    /// destinations, and the journal says so.
    pub tagged_not_returned: usize,
    /// Held or stranded items whose journal record could not be written. The
    /// filesystem is the truth; undo reconciles from it. Apply stops at the
    /// first such failure.
    pub hold_record_failed: usize,
    /// Files that got their tag (a tag plan). Nothing moves in a tag plan, so
    /// `moved` stays zero.
    pub tagged: usize,
    /// Tag plan: files whose tag attribute could not be read or parsed, or
    /// could not hold one more tag. Their tag state is unknown, so nothing was
    /// written to them.
    pub tag_skipped_unreadable: usize,
    /// Tag plan: files that already carried the tag when apply looked.
    pub tag_skipped_present: usize,
    /// Tag plan: files whose tags changed between the journal being written
    /// and the write. Left as they were found.
    pub tag_skipped_changed: usize,
    pub journal_id: String,
    pub journal_path: Option<PathBuf>,
}

/// A monotonic update from an apply or undo walk. `completed` counts entries
/// whose filesystem step and required journal update have completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub completed: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressPhase {
    Planning,
    Advancing,
    Done,
    Error,
}

/// Counts contain no paths or payloads and distinguish moves from durable records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StructuredProgress {
    pub planned: usize,
    pub completed: usize,
    pub journalled: usize,
    pub phase: ProgressPhase,
}

/// Test hook. Production callers pass `None`.
pub type FailAt = Option<usize>;

/// A fault-injection callback: the entry index and the path involved.
#[doc(hidden)]
pub type FaultHook<'a> = &'a mut dyn FnMut(usize, &Path);

/// A fault-injection callback that optionally returns a synthetic I/O error
/// before a move executes (e.g. `EPERM` from a server-side lock on NFS/FUSE).
#[doc(hidden)]
pub type MoveErrorHook<'a> = &'a mut dyn FnMut(usize, &Path) -> Option<io::Error>;

/// Deterministic fault-injection points inside the move loop. Production
/// callers never supply one; `apply_with_faults_for_tests` is the only way in.
#[doc(hidden)]
#[derive(Default)]
pub struct ApplyFaults<'a> {
    /// Runs after the plan check and before this attempt's journal exists.
    pub after_validate: Option<FaultHook<'a>>,
    /// Runs when the run has stopped, before a failed attempt's cleanup and
    /// its record's rewrite.
    pub after_run: Option<FaultHook<'a>>,
    /// Runs after this attempt's journal is saved and before anything moves.
    pub after_journal: Option<FaultHook<'a>>,
    /// Runs after the move-time tag check and immediately before the rename.
    pub before_rename: Option<FaultHook<'a>>,
    /// Runs after the rename and before the destination's tag is re-read.
    pub after_rename: Option<FaultHook<'a>>,
    /// Force the link/unlink fallback even on a volume with atomic rename.
    pub force_link_unlink: bool,
    /// Runs after hard_link succeeds and before the source is removed.
    pub after_hard_link: Option<FaultHook<'a>>,
    /// If it returns `Some(err)`, fails move `i` with `err` instead of moving.
    pub inject_move_error: Option<MoveErrorHook<'a>>,
}

/// `apply` for an unbound plan with fault-injection points.
#[doc(hidden)]
pub fn apply_with_faults_for_tests(
    plan: &Plan,
    tool: &str,
    sealer: Option<&dyn Sealer>,
    mut faults: ApplyFaults<'_>,
) -> Result<ApplyReport, ApplyFailure> {
    apply_plan_with_structured_progress(plan, tool, sealer, None, |_| {}, &mut faults, |_| Ok(()))
        .map_err(ApplyFailure::released)
}

/// [`apply_with_faults_for_tests`], reporting progress.
#[doc(hidden)]
pub fn apply_with_faults_and_progress_for_tests(
    plan: &Plan,
    tool: &str,
    sealer: Option<&dyn Sealer>,
    mut faults: ApplyFaults<'_>,
    progress: impl FnMut(StructuredProgress),
) -> Result<ApplyReport, ApplyFailure> {
    apply_plan_with_structured_progress(plan, tool, sealer, None, progress, &mut faults, |_| Ok(()))
        .map_err(ApplyFailure::released)
}

/// The error a move returns when the item carries a Finder tag and would have
/// to cross volumes. The cross-volume copy requests data and POSIX stat only,
/// so the tag would be dropped; the item is left in place instead.
#[derive(Debug)]
struct TaggedAcrossVolumes;

impl std::fmt::Display for TaggedAcrossVolumes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "refused: a Finder-tagged item cannot cross volumes without losing its tag; it was left in place"
        )
    }
}

impl std::error::Error for TaggedAcrossVolumes {}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn tagged_across_volumes() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, TaggedAcrossVolumes)
}

/// Whether a move error is the named cross-volume refusal for a tagged item.
pub fn is_tagged_across_volumes(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<TaggedAcrossVolumes>())
}

/// Execute the accepted groups of `plan`.
///
/// Pass `sealer: None` for the privacy-maximal mode: nothing is recorded and
/// undo becomes impossible. The caller must have told the user so.
///
/// There is no plaintext journal path. Either it is sealed or it is absent.
pub fn apply(
    plan: &BoundPlan,
    context: &BindingContext,
    sealer: Option<&dyn Sealer>,
    fail_at: FailAt,
) -> Result<ApplyReport, ApplyError> {
    apply_with_outcome(plan, context, sealer, fail_at).map_err(|failure| failure.error)
}

/// `apply` with access to a journal id when a failure happens after the
/// durable journal was written.
pub fn apply_with_outcome(
    plan: &BoundPlan,
    context: &BindingContext,
    sealer: Option<&dyn Sealer>,
    fail_at: FailAt,
) -> Result<ApplyReport, ApplyFailure> {
    apply_with_progress_outcome(plan, context, sealer, fail_at, |_| {})
}

/// Execute the accepted groups and report each completed move to the caller.
/// The callback is deliberately output-agnostic; the CLI owns presentation.
pub fn apply_with_progress(
    bound: &BoundPlan,
    context: &BindingContext,
    sealer: Option<&dyn Sealer>,
    fail_at: FailAt,
    progress: impl FnMut(Progress),
) -> Result<ApplyReport, ApplyError> {
    apply_with_progress_outcome(bound, context, sealer, fail_at, progress)
        .map_err(|failure| failure.error)
}

/// `apply_with_progress` with access to a durable journal id on failure.
pub fn apply_with_progress_outcome(
    bound: &BoundPlan,
    context: &BindingContext,
    sealer: Option<&dyn Sealer>,
    fail_at: FailAt,
    mut progress: impl FnMut(Progress),
) -> Result<ApplyReport, ApplyFailure> {
    apply_bound_with_structured_progress_outcome(bound, context, sealer, fail_at, |event| {
        if event.phase == ProgressPhase::Advancing {
            progress(Progress {
                completed: event.completed,
                total: event.planned,
            });
        }
    })
}

/// Execute a bound plan and report structured progress. Binding validation
/// runs before any filesystem mutation; a live-plan conflict retains the
/// existing empty sealed journal behavior.
pub fn apply_bound_with_structured_progress(
    bound: &BoundPlan,
    context: &BindingContext,
    sealer: Option<&dyn Sealer>,
    fail_at: FailAt,
    progress: impl FnMut(StructuredProgress),
) -> Result<ApplyReport, ApplyError> {
    apply_bound_with_structured_progress_outcome(bound, context, sealer, fail_at, progress)
        .map_err(|failure| failure.error)
}

/// Execute a bound plan with structured progress and expose any journal id
/// that became durable before an error. Live-plan conflicts retain the
/// existing empty sealed journal behavior.
pub fn apply_bound_with_structured_progress_outcome(
    bound: &BoundPlan,
    context: &BindingContext,
    sealer: Option<&dyn Sealer>,
    fail_at: FailAt,
    progress: impl FnMut(StructuredProgress),
) -> Result<ApplyReport, ApplyFailure> {
    apply_bound_with_faults(
        bound,
        context,
        sealer,
        fail_at,
        progress,
        &mut ApplyFaults::default(),
    )
}

/// `apply_bound_with_structured_progress_outcome` with fault-injection points.
#[doc(hidden)]
pub fn apply_bound_with_faults_for_tests(
    bound: &BoundPlan,
    context: &BindingContext,
    sealer: Option<&dyn Sealer>,
    mut faults: ApplyFaults<'_>,
) -> Result<ApplyReport, ApplyFailure> {
    apply_bound_with_faults(bound, context, sealer, None, |_| {}, &mut faults)
}

fn apply_bound_with_faults(
    bound: &BoundPlan,
    context: &BindingContext,
    sealer: Option<&dyn Sealer>,
    fail_at: FailAt,
    progress: impl FnMut(StructuredProgress),
    faults: &mut ApplyFaults<'_>,
) -> Result<ApplyReport, ApplyFailure> {
    let result = apply_plan_with_structured_progress(
        &bound.plan,
        &context.tool,
        sealer,
        fail_at,
        progress,
        faults,
        |durable_journal_id| {
            if let Err(error) = bound.validate(context) {
                if bound.is_live() {
                    return Err(live_conflict(
                        bound,
                        context,
                        sealer,
                        error,
                        durable_journal_id,
                    ));
                }
                return Err(ApplyError::StalePlan(error));
            }
            Ok(())
        },
    );
    // A contender can change the folder after the check above and before this
    // attempt's journal exists. Look again, so that the loser of that race ends
    // the same way as one the check above caught. Unchanged contents keep the
    // original error, because the folder did not cause it.
    let result = match result {
        Err(mut failure)
            if bound.is_live()
                && failure.durable_journal_id.is_none()
                && !failure.record_removed
                && bound.contents_changed() =>
        {
            failure.error = live_conflict(
                bound,
                context,
                sealer,
                io::Error::other("planned tree changed; replan required"),
                &mut failure.durable_journal_id,
            );
            Err(failure)
        }
        // The contender made a group folder, or put a file at a destination,
        // after this attempt's journal was saved. Nothing moved, and the run
        // has already rewritten that journal as refused under its hold,
        // keeping any folder it made that is still there for undo to remove.
        // This only names the conflict; it does not write the record again.
        Err(mut failure)
            if failure.nothing_taken
                && failure.durable_journal_id.is_some()
                && matches!(&failure.error, ApplyError::Io(error)
                    if error.kind() == io::ErrorKind::AlreadyExists) =>
        {
            failure.error = beaten_to_a_destination(&failure.error);
            Err(failure)
        }
        // A contender moved a file this attempt was about to move. Nothing
        // left its place and the saved journal reads refused, so this ends
        // as a stale plan too, the same as a destination taken above.
        Err(mut failure)
            if failure.nothing_taken
                && matches!(&failure.error, ApplyError::Io(error)
                    if error.kind() == io::ErrorKind::NotFound) =>
        {
            failure.error = ApplyError::StalePlan(io::Error::other(
                "conflict: a file it was to move was moved after the plan was made; no moves from this attempt, existing journals remain recoverable",
            ));
            Err(failure)
        }
        other => other,
    };
    // Every rewrite of the record is done.
    result.map_err(ApplyFailure::released)
}

/// The stale-plan error for an attempt a contender beat to a destination
/// before any move.
fn beaten_to_a_destination(error: &ApplyError) -> ApplyError {
    let what = match error {
        ApplyError::Io(error) if is_folder_appeared(error) => {
            "a folder it needed appeared after the plan was made"
        }
        _ => "a file appeared at the destination after the plan was made",
    };
    ApplyError::StalePlan(io::Error::other(format!(
        "conflict: {what}; no moves from this attempt, existing journals remain recoverable"
    )))
}

/// Record a live attempt that a contender beat before it moved anything.
fn live_conflict(
    bound: &BoundPlan,
    context: &BindingContext,
    sealer: Option<&dyn Sealer>,
    error: io::Error,
    durable_journal_id: &mut Option<String>,
) -> ApplyError {
    if let Some(sl) = sealer {
        let id = journal_id(&bound.plan);
        let journal = Journal {
            id: id.clone(),
            tool: context.tool.clone(),
            root: bound.root.clone(),
            entries: Vec::new(),
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Default::default(),
        };
        if let Err(error) = journal.save_sealed(sl) {
            return ApplyError::Journal(error);
        }
        *durable_journal_id = Some(id);
    }
    ApplyError::StalePlan(io::Error::other(format!(
        "conflict: {error}; no moves from this attempt, existing journals remain recoverable"
    )))
}

pub fn record_refused_plan(
    plan: &Plan,
    context: &BindingContext,
    sealer: &dyn Sealer,
) -> Result<(), ApplyError> {
    record_refused_plan_with_id(plan, context, sealer).map(|_| ())
}

/// Like `record_refused_plan`, returning the id of its successfully saved
/// empty journal so callers can identify the refusal's recovery record.
pub fn record_refused_plan_with_id(
    plan: &Plan,
    context: &BindingContext,
    sealer: &dyn Sealer,
) -> Result<String, ApplyError> {
    let id = journal_id(plan);
    Journal {
        id: id.clone(),
        tool: context.tool.clone(),
        root: plan.root.clone(),
        entries: Vec::new(),
        created_directories: Vec::new(),
        validated_directories: Vec::new(),
        progress_tail_damaged: false,
        metadata: Default::default(),
    }
    .save_sealed(sealer)
    .map_err(ApplyError::Journal)?;
    Ok(id)
}

/// Report successful moves separately from durable journal acknowledgements.
pub fn apply_with_structured_progress(
    plan: &Plan,
    tool: &str,
    sealer: Option<&dyn Sealer>,
    fail_at: FailAt,
    progress: impl FnMut(StructuredProgress),
) -> Result<ApplyReport, ApplyError> {
    apply_with_structured_progress_outcome(plan, tool, sealer, fail_at, progress)
        .map_err(|failure| failure.error)
}

/// `apply_with_structured_progress` with access to the durable journal id on
/// failure.
pub fn apply_with_structured_progress_outcome(
    plan: &Plan,
    tool: &str,
    sealer: Option<&dyn Sealer>,
    fail_at: FailAt,
    progress: impl FnMut(StructuredProgress),
) -> Result<ApplyReport, ApplyFailure> {
    apply_plan_with_structured_progress(
        plan,
        tool,
        sealer,
        fail_at,
        progress,
        &mut ApplyFaults::default(),
        |_| Ok(()),
    )
    .map_err(ApplyFailure::released)
}

fn apply_plan_with_structured_progress(
    plan: &Plan,
    tool: &str,
    sealer: Option<&dyn Sealer>,
    fail_at: FailAt,
    mut progress: impl FnMut(StructuredProgress),
    faults: &mut ApplyFaults<'_>,
    validate: impl FnOnce(&mut Option<String>) -> Result<(), ApplyError>,
) -> Result<ApplyReport, ApplyFailure> {
    let mut event = StructuredProgress {
        planned: 0,
        completed: 0,
        journalled: 0,
        phase: ProgressPhase::Planning,
    };
    let mut move_notices = Vec::new();
    let mut durable_journal_id = None;
    let mut copy_left = None;
    let mut copy_left_uncertain = false;
    let mut created_directories = HashMap::new();
    // Set once any move of this attempt has completed, even one later put
    // back. A journal that ever held a done move is never emptied.
    let mut any_moved = false;
    // Set when a move failed in a way that does not prove the item stayed.
    // Such a journal keeps its entries, so undo can still find the item.
    let mut move_outcome_unknown = false;
    // The first entry this run may not have started: the entry being worked
    // on, or the one after it once its move has been tried, unless the move
    // failed in a way that proves the item stayed. A stopped run records it,
    // so undo infers no unrecorded move from there on.
    let mut stop_before = 0usize;
    // Set when the run stopped early without an error: a held, returned or
    // stranded item could not be recorded.
    let mut stopped_early = false;
    // An item put back at its origin whose return could not be recorded.
    let mut unrecorded_return = None;
    let mut nothing_taken = false;
    let mut record_removed = false;
    // The run's record stays locked past the run, through a failed attempt's
    // cleanup and the rewrite that says it was refused. An undo that read
    // it before then would find planned entries with their files moved by
    // whoever beat this attempt, and put those files back.
    let mut record_hold: Option<fs::File> = None;
    let mut result = (|| {
        validate(&mut durable_journal_id)?;
        if let Some(hook) = faults.after_validate.as_mut() {
            hook(0, &plan.root);
        }
        let mut eligibility = crate::scan::MemberEligibility::default();
        for group in &plan.groups {
            if let crate::plan::Signal::Tagged { entry, .. } = &group.signal {
                crate::tags::validate_entry(entry)
                    .map_err(|error| ApplyError::StalePlan(io::Error::other(error)))?;
            }
            for source in &group.members {
                if tool != "stash" || plan.applies_tags() {
                    eligibility
                        .check(&plan.root, source)
                        .map_err(ApplyError::StalePlan)?;
                }
            }
        }
        if plan.applies_tags() {
            return apply_tags(
                plan,
                tool,
                sealer,
                fail_at,
                &mut event,
                &mut progress,
                faults,
                &mut durable_journal_id,
                &mut record_hold,
                &mut record_removed,
            );
        }
        // Every entrypoint, including unbound selection plans, shares this
        // destination rule. Sources intentionally may come from other roots.
        let resolved_root = fs::canonicalize(&plan.root).map_err(ApplyError::Io)?;
        let root_fd = pin_root_dir(&resolved_root)?;
        for group in plan.groups.iter().filter(|group| group.accepted) {
            let _ = relative_destination_components(&group.name)?;
            let destination = plan.root.join(&group.name);
            ensure_destination_under_root(&destination, &resolved_root)?;
        }
        let id = journal_id(plan);
        let mut j = Journal {
            id: id.clone(),
            tool: tool.to_string(),
            root: plan.root.clone(),
            entries: Vec::new(),
            // A journal being written now has no tail to have lost.
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: plan.journal_metadata.clone(),
        };

        // A locked root, existing destination folder, or source parent refuses
        // renames (or on Linux +a lets files be created without being removed).
        // Check every required folder through pinned descriptors BEFORE
        // `folds_case(&plan.root)` writes its probe file and BEFORE any move.
        // Walking from `root_fd` with `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS`
        // / `O_NOFOLLOW` applies the same ancestor policy to every destination
        // path and refuses intermediate symlinks before any move or `mkdirat`.
        let mut checked_folders = HashSet::new();
        check_folder_fd_unlocked(root_fd.as_raw_fd(), &plan.root)?;
        checked_folders.insert(plan.root.clone());
        for g in plan.groups.iter().filter(|g| g.accepted) {
            let dest_dir = plan.root.join(&g.name);
            if crate::scan::is_synced(&dest_dir) && !plan.allow_sync {
                return Err(ApplyError::DestinationIsSynced(dest_dir));
            }
            check_destination_ancestors_under_root(
                root_fd.as_raw_fd(),
                plan,
                &g.name,
                &mut checked_folders,
            )?;
            for src in &g.members {
                // Removing a name from an immutable or append-only source parent
                // fails with EPERM (Linux fs/namei.c `may_delete`). Check every
                // source parent before moving anything.
                if let Some(parent) = src.parent()
                    && checked_folders.insert(parent.to_path_buf())
                {
                    check_folder_unlocked(parent)?;
                }
                // If an item's lock state cannot be verified or its probe errors
                // (e.g. a denied flag read or EIO), propagate before `folds_case`
                // and before moving earlier items rather than stopping partway.
                // `NotInspectable` (NFS/CIFS/FUSE without GETFLAGS) proceeds and
                // relies on move-time errors plus journal rollback.
                match crate::scan::check_lock_at(src).map_err(ApplyError::Io)? {
                    crate::scan::LockState::Unknown => {
                        return Err(ApplyError::Io(unknown_lock_error(src)));
                    }
                    crate::scan::LockState::Locked(_)
                    | crate::scan::LockState::Unlocked
                    | crate::scan::LockState::NotInspectable => {}
                }
            }
        }

        // Build the full entry list first, so the journal describes the whole
        // intended operation before any of it happens.
        // Ask the destination filesystem once, not once per file.
        let folds = folds_case(&plan.root);
        check_destination_spellings(plan, folds)?;
        let mut planned_destinations = HashSet::new();
        let existing_destinations: HashSet<PathBuf> = plan
            .groups
            .iter()
            .filter(|group| {
                matches!(
                    group.signal,
                    crate::plan::Signal::Mapped { created: false, .. }
                )
            })
            .map(|group| plan.root.join(&group.name))
            .collect();
        for g in plan.groups.iter().filter(|g| g.accepted) {
            let dest_dir = plan.root.join(&g.name);
            for src in &g.members {
                let Some(name) = src.file_name() else {
                    continue;
                };
                let dst = dest_dir.join(name);
                if dst.symlink_metadata().is_ok() {
                    return Err(ApplyError::DestinationExists(dst));
                }
                if !planned_destinations.insert(dedupe_key(&dst, folds)?) {
                    return Err(ApplyError::DestinationCollision(dst));
                }
                let (size, mtime_secs, inode, edge_hash) = if sealer.is_some() {
                    let md = crate::scan::observe_read("metadata", src.symlink_metadata())
                        .map_err(ApplyError::Io)?;
                    #[cfg(target_os = "linux")]
                    if md.is_file() {
                        use std::os::unix::fs::MetadataExt;
                        j.metadata
                            .original_modes
                            .insert(j.entries.len(), md.mode() & 0o7777);
                    }
                    crate::journal::fingerprint_metadata(src, &md).map_err(ApplyError::Io)?
                } else {
                    // Without a journal there is nowhere to retain this content
                    // fingerprint, so do not open the user's file just to discard it.
                    (0, 0, 0, 0)
                };
                j.entries.push(Entry {
                    from: src.clone(),
                    to: dst,
                    method: Method::Rename, // corrected below if cross-device
                    size,
                    mtime_secs,
                    inode,
                    edge_hash,
                    state: EntryState::Planned,
                    tag: None,
                });
            }
        }

        #[cfg(any(target_os = "linux", target_os = "macos"))]
        for stage in stage_notice::find(j.entries.iter().filter_map(|e| e.to.parent()), None) {
            eprintln!("{}", stage_notice::notice(&stage));
        }
        event.planned = j.entries.len();
        for entry in &j.entries {
            if let Some(parent) = entry.from.parent() {
                let identity = plan
                    .observed_directory_identity(parent)
                    .or_else(|| directory_identity(parent))
                    .ok_or_else(|| ApplyError::DestinationDirectoryChanged(parent.to_path_buf()))?;
                let guard = ValidatedDirectory {
                    path: parent.to_path_buf(),
                    device: identity.0,
                    inode: identity.1,
                };
                if !j.validated_directories.contains(&guard) {
                    j.validated_directories.push(guard);
                }
            }
        }
        if let Some(root_identity) = plan
            .observed_directory_identity(&plan.root)
            .or_else(|| directory_identity(&plan.root))
        {
            let root_guard = ValidatedDirectory {
                path: plan.root.clone(),
                device: root_identity.0,
                inode: root_identity.1,
            };
            if !j.validated_directories.contains(&root_guard) {
                j.validated_directories.push(root_guard);
            }
        }
        progress(event);
        if j.entries.is_empty() {
            return Ok(ApplyReport {
                moved: 0,
                journal_id: id,
                journal_path: None,
                ..Default::default()
            });
        }

        let mut progress_writer = if let Some(sl) = sealer {
            // Published locked, and held out here before anything else can
            // fail: a failure from here on still ends with the record
            // rewritten under this lock. The writer appends through a second
            // descriptor; a `flock` belongs to the open file both share.
            // <https://man7.org/linux/man-pages/man2/flock.2.html>
            let (file, folder) = j.publish_for_apply(sl).map_err(ApplyError::Journal)?;
            durable_journal_id = Some(id.clone());
            let held = record_hold.insert(file);
            let writer =
                crate::journal::RunWriter::new(held.try_clone().map_err(|error| {
                    ApplyError::Journal(crate::journal::JournalError::Io(error))
                })?);
            crate::journal::sync_record_folder(&folder).map_err(ApplyError::Journal)?;
            Some(writer)
        } else {
            None
        };
        if let Some(hook) = faults.after_journal.as_mut() {
            hook(0, &plan.root);
        }

        let mut moved = 0usize;
        let mut held_tagged = 0usize;
        let mut held_locked = 0usize;
        let mut held_cross_volume = 0usize;
        let mut tagged_not_returned = 0usize;
        let mut hold_record_failed = 0usize;
        for i in 0..j.entries.len() {
            stop_before = i;
            if fail_at == Some(i) {
                return Err(ApplyError::Injected(i));
            }
            let (from, to) = (j.entries[i].from.clone(), j.entries[i].to.clone());
            // The folder the item is in must still be the folder recorded
            // before the first move, before anything is read through its path.
            // A folder swapped since is named here, not reported as whatever
            // the next read through the new path happens to fail with. The
            // move itself checks the folder again through its descriptor.
            if let Some(parent) = from.parent()
                && !validated_directory_matches(&j, parent)
            {
                return Err(ApplyError::SourceDirectoryChanged(parent.to_path_buf()));
            }
            // The item as it is before the tag and lock checks read it by
            // path. The move is held to this identity, so a file put in its
            // place after those checks is refused, never moved unchecked.
            let checked_item = file_identity(&from);
            // Move-time tag check, before this item's folder is created: a
            // tag added after the scan holds the item unless the plan was
            // made with tagged items included. Only the attribute's presence
            // is asked. An answer other than yes or no stops the apply; the
            // moves so far are journalled.
            if !plan.include_tagged && crate::scan::has_finder_tag(&from).map_err(ApplyError::Io)? {
                j.entries[i].state = EntryState::Held;
                held_tagged += 1;
                if let Some(sl) = sealer {
                    j.record_held(i, sl).map_err(ApplyError::Journal)?;
                }
                continue;
            }
            // Move-time flag check: an item locked after the scan is held and
            // counted, whatever the plan's tag policy. An unknown lock state
            // stops the apply rather than moving an unverified item.
            // `NotInspectable` (NFS/CIFS/FUSE without GETFLAGS) proceeds; any
            // server-side EPERM stops cleanly with prior moves journalled.
            match crate::scan::check_lock_at(&from).map_err(ApplyError::Io)? {
                crate::scan::LockState::Locked(_) => {
                    j.entries[i].state = EntryState::Held;
                    held_locked += 1;
                    if let Some(sl) = sealer {
                        j.record_held(i, sl).map_err(ApplyError::Journal)?;
                    }
                    continue;
                }
                crate::scan::LockState::Unknown => {
                    return Err(ApplyError::Io(unknown_lock_error(&from)));
                }
                crate::scan::LockState::Unlocked | crate::scan::LockState::NotInspectable => {}
            }
            // The identity of the destination folder as checked here. The
            // move below is made into the folder with this identity, not into
            // whatever the path leads to by then.
            let mut checked_folder = None;
            if let Some(parent) = to.parent() {
                let observed_identity = plan.observed_directory_identity(parent);
                // Keep the existing named refusal for an observed folder
                // replaced since planning, before checking its resolution.
                if observed_identity.is_some_and(|identity| !directory_matches(parent, identity)) {
                    return Err(ApplyError::DestinationDirectoryChanged(
                        parent.to_path_buf(),
                    ));
                }
                ensure_destination_under_root(parent, &resolved_root)?;
                let existed_at_scan =
                    existing_destinations.contains(parent) || observed_identity.is_some();
                if !existed_at_scan && !created_directories.contains_key(parent) {
                    let rel = parent
                        .strip_prefix(&plan.root)
                        .map_err(|_| destination_outside_root())?;
                    let rel_str = rel.to_str().ok_or_else(destination_outside_root)?;
                    create_destination_dirs_under_root(
                        root_fd.as_raw_fd(),
                        &plan.root,
                        rel_str,
                        &mut j,
                        sealer,
                        &mut created_directories,
                    )?;
                }
                let expected =
                    observed_identity.or_else(|| created_directories.get(parent).copied());
                if !expected.is_some_and(|identity| directory_matches(parent, identity)) {
                    return Err(ApplyError::DestinationDirectoryChanged(
                        parent.to_path_buf(),
                    ));
                }
                checked_folder = expected;
            }
            if let Some(parent) = to.parent() {
                ensure_destination_under_root(parent, &resolved_root)?;
            }
            // The source as checked: its folder by the identity recorded
            // before the first move, and the item as it was before the tag
            // and lock checks. The move below takes the item out of that
            // folder only while both hold.
            let source = SourceCheck {
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                operation: &id,
                #[cfg(target_os = "linux")]
                permissions: linux::CopyPermissions::Forward(
                    j.metadata.original_modes.get(&i).copied(),
                ),
                path: &from,
                folder: from
                    .parent()
                    .and_then(|parent| validated_identity(&j, parent)),
                item: checked_item,
            };
            if let Some(hook) = faults.before_rename.as_mut() {
                hook(i, &from);
            }
            if tool != "stash"
                && let Err(error) = crate::scan::eligible_member(&from)
            {
                return Err(ineligible_member(
                    error,
                    &mut j,
                    sealer,
                    Some(&mut record_hold),
                ));
            }
            stop_before = i + 1;
            let result = if let Some(err) = faults
                .inject_move_error
                .as_mut()
                .and_then(|hook| hook(i, &from))
            {
                // As if the move's own rename had failed this way.
                Err(reply_may_be_lost(err))
            } else if faults.force_link_unlink {
                let after_link = || {
                    if let Some(hook) = faults.after_hard_link.as_mut() {
                        hook(i, &to);
                    }
                };
                #[cfg(target_os = "linux")]
                let result = linux::move_with_link(source, &to, checked_folder, after_link);
                #[cfg(not(target_os = "linux"))]
                let result = move_one_link_unlink_with(&from, &to, after_link).map(Into::into);
                result
            } else {
                move_into_validated(source, &to, checked_folder)
            };
            let outcome = match result {
                Ok(outcome) => outcome,
                Err(error) if is_copy_left_behind(&error) => {
                    let left = copy_left_details(&error).expect("copy-left error");
                    copy_left = Some(to.with_file_name(&left.leaf));
                    copy_left_uncertain = !left.confirmed;
                    // A copy left under its private stage name never reached
                    // the destination, unless the rename that publishes it
                    // lost its reply: otherwise the item stayed, so recovery
                    // stops before this entry.
                    // So does a second name that a link refused with EEXIST
                    // found there: that link did not make it (another apply's
                    // link may have), so undo must not take it for this move.
                    let refused_link = left.cause.kind() == io::ErrorKind::AlreadyExists;
                    if (copy_left.as_deref() != Some(to.as_path()) || refused_link)
                        && !move_outcome_may_be_hidden(&left.cause)
                    {
                        stop_before = i;
                    }
                    return Err(ApplyError::Io(left_copy_reason(error)));
                }
                // Both are refused before the rename: the item stayed.
                Err(error) if is_folder_changed(&error) => {
                    stop_before = i;
                    return Err(ApplyError::DestinationDirectoryChanged(
                        to.parent().unwrap_or(&to).to_path_buf(),
                    ));
                }
                Err(error) if source_change(&error).is_some() => {
                    stop_before = i;
                    return Err(source_error(&error, &from));
                }
                // A tagged item that would have to cross volumes stays put.
                // Nothing was copied, or the copy was removed.
                Err(error) if is_tagged_across_volumes(&error) => {
                    stop_before = i;
                    j.entries[i].state = EntryState::Held;
                    held_cross_volume += 1;
                    if let Some(sl) = sealer {
                        j.record_held(i, sl).map_err(ApplyError::Journal)?;
                    }
                    continue;
                }
                Err(error) => {
                    // A failed rename or link changed nothing, and every
                    // step after one that took effect either takes it back
                    // or comes back as copy-left, above. Only a reply that
                    // may have been lost (a network volume that timed out,
                    // say) can hide a move that took effect, so only then
                    // does the record keep this entry open for recovery.
                    if move_outcome_may_be_hidden(&error) {
                        move_outcome_unknown = true;
                    } else {
                        stop_before = i;
                    }
                    return Err(ApplyError::Io(error));
                }
            };
            let method = outcome.method;
            outcome.report_notices(&mut move_notices, i, &to);
            j.entries[i].method = method;
            j.entries[i].state = EntryState::Moved;
            any_moved = true;
            moved += 1;
            event.completed = moved;
            // Append a sealed done-record (index + corrected method). The base
            // journal was written before the loop; rewriting it here was O(n²).
            if let Some(sl) = sealer {
                progress_writer
                    .as_mut()
                    .expect("a sealed journal has an append handle")
                    .record_done(i, method, sl)
                    .map_err(ApplyError::Journal)?;
                event.journalled += 1;
            }
            if let Some(hook) = faults.after_rename.as_mut() {
                hook(i, &to);
            }
            // A tag can arrive between the check above and the rename. The
            // attribute travels with the inode, so read it at the destination.
            // The move is already journalled, so a failed read stops the
            // apply with this item undoable.
            if !plan.include_tagged && crate::scan::has_finder_tag(&to).map_err(ApplyError::Io)? {
                // Return it through the same exclusive rename. It never
                // replaces anything: an occupied origin refuses. It goes only
                // into the origin folder apply checked before the first move;
                // a folder that is no longer that one refuses too.
                let origin = from
                    .parent()
                    .and_then(|parent| validated_identity(&j, parent));
                let back = SourceCheck {
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    operation: &id,
                    #[cfg(target_os = "linux")]
                    permissions: linux::CopyPermissions::Restore(
                        j.metadata.original_modes.get(&i).copied(),
                    ),
                    path: &to,
                    folder: checked_folder,
                    item: file_identity(&to),
                };
                match move_into_validated(back, &from, origin) {
                    Ok(back) => {
                        back.report_notices(&mut move_notices, i, &from);
                        moved -= 1;
                        event.completed = moved;
                        held_tagged += 1;
                        j.entries[i].state = EntryState::Returned;
                        if let Some(sl) = sealer
                            && j.record_returned(i, sl).is_err()
                        {
                            // The file is home and the record is not. Undo
                            // finds the origin holding the recorded file and
                            // reconciles. Stop: the journal cannot be written.
                            hold_record_failed += 1;
                            stopped_early = true;
                            unrecorded_return = Some(i);
                            break;
                        }
                        continue;
                    }
                    Err(_) => {
                        tagged_not_returned += 1;
                        j.entries[i].state = EntryState::Stranded;
                        if let Some(sl) = sealer
                            && j.record_stranded(i, sl).is_err()
                        {
                            hold_record_failed += 1;
                            event.completed = moved;
                            event.phase = ProgressPhase::Advancing;
                            progress(event);
                            stopped_early = true;
                            break;
                        }
                    }
                }
            }
            event.completed = moved;
            event.phase = ProgressPhase::Advancing;
            progress(event);
        }

        if held_tagged > 0 || held_cross_volume > 0 {
            let mut directories = j.created_directories.clone();
            directories
                .sort_by_key(|directory| std::cmp::Reverse(directory.path.components().count()));
            for directory in directories {
                if created_directory_is_removable(&j, &directory)
                    && sealer.is_none_or(|sl| !created_directory_is_needed(&j, &directory, sl))
                {
                    let _ = fs::remove_dir(directory.path);
                }
            }
        }
        // Each record was only ordered behind its move. Make the finished
        // run durable once, before reporting it.
        if let Some(writer) = progress_writer.as_mut() {
            writer.finish().map_err(ApplyError::Journal)?;
        }
        Ok(ApplyReport {
            move_notices: std::mem::take(&mut move_notices),
            moved,
            held_tagged,
            held_locked,
            held_cross_volume,
            tagged_not_returned,
            hold_record_failed,
            journal_id: id,
            journal_path: sealer
                .map(|_| j.path())
                .transpose()
                .map_err(ApplyError::Journal)?,
            ..Default::default()
        })
    })();
    if let Some(hook) = faults.after_run.as_mut() {
        hook(0, &plan.root);
    }
    let moved = event.completed;
    if result.is_err() && moved == 0 {
        remove_folders_of_a_failed_attempt(
            plan,
            tool,
            durable_journal_id.as_deref(),
            sealer,
            &created_directories,
        );
        if !any_moved && !move_outcome_unknown && copy_left.is_none() && !plan.applies_tags() {
            match refuse_unmoved_attempt(
                plan,
                tool,
                sealer,
                durable_journal_id.as_deref(),
                &created_directories,
                &mut record_hold,
            ) {
                Ok(taken) => nothing_taken = taken,
                // Say the record could not be written, rather than the
                // conflict, which a caller would treat as a stale plan.
                Err(RefusalFailed { error, removed }) => {
                    if removed {
                        durable_journal_id = None;
                        record_removed = true;
                    }
                    result = Err(ApplyError::Journal(error));
                }
            }
        }
    }
    // A run that moved something and then stopped never started the entries
    // after `stop_before`. Unmarked, the first of them would get undo's crash
    // recovery, which would move back or remove a file another run or person
    // put at its destination. With the stop on record, undo leaves them all
    // where they are and reverses only the moves on record (and the one in
    // flight, if it took effect); the record still reads interrupted. A run
    // that moved nothing was rewritten as refused above instead.
    if (result.is_err() || stopped_early)
        && (any_moved || move_outcome_unknown || copy_left.is_some())
        && !plan.applies_tags()
        && record_hold.is_some()
        && let (Some(sl), Some(id)) = (sealer, durable_journal_id.as_deref())
        && let Err(error) = crate::journal::record_stopped_at(
            tool,
            id,
            sl,
            &mut record_hold,
            stop_before,
            unrecorded_return,
        )
    {
        // The record cannot say where the run stopped. Say so, rather than
        // the conflict or a finished report.
        result = Err(ApplyError::Journal(error));
    }
    // Only now is the outcome final: a stop that could not be recorded turns
    // a finished report into an error.
    event.phase = if result.is_ok() {
        ProgressPhase::Done
    } else {
        ProgressPhase::Error
    };
    progress(event);
    let mut created_folders: Vec<PathBuf> = if result.is_err() && moved > 0 {
        created_directories
            .iter()
            .filter(|(path, identity)| directory_matches(path, **identity))
            .map(|(path, _)| path.clone())
            .collect()
    } else {
        Vec::new()
    };
    created_folders.sort();
    result.map_err(|error| ApplyFailure {
        move_notices: move_notices.into(),
        error,
        durable_journal_id,
        moved,
        copy_left: copy_left.map(PathBuf::into_boxed_path),
        copy_left_uncertain,
        created_folders: created_folders.into(),
        nothing_taken,
        record_removed,
        record_hold,
    })
}

/// A failure that moved nothing leaves the folder as it found it, so that
/// "nothing was moved, so there is nothing to undo" stays true. Only a folder
/// this attempt made, still the same directory, still empty and not relied on by
/// another live operation, is removed. Anything else stays where it is.
fn remove_folders_of_a_failed_attempt(
    plan: &Plan,
    tool: &str,
    own_journal: Option<&str>,
    sealer: Option<&dyn Sealer>,
    created: &HashMap<PathBuf, (u64, u64)>,
) {
    let attempt = Journal {
        // Its own record must not count as another operation relying on the folder.
        id: own_journal.unwrap_or_default().to_string(),
        tool: tool.to_string(),
        root: plan.root.clone(),
        entries: Vec::new(),
        created_directories: Vec::new(),
        validated_directories: Vec::new(),
        progress_tail_damaged: false,
        metadata: Default::default(),
    };
    let mut folders: Vec<_> = created.iter().collect();
    folders.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    for (path, (device, inode)) in folders {
        let folder = CreatedDirectory {
            path: path.clone(),
            device: *device,
            inode: *inode,
        };
        if created_directory_is_removable(&attempt, &folder)
            && sealer.is_none_or(|sl| !created_directory_is_needed(&attempt, &folder, sl))
        {
            let _ = fs::remove_dir(path);
        }
    }
}

/// Empty the saved journal of an attempt that failed with no move done and no
/// copy left behind, before any move or at a move that failed because its
/// source was gone or its destination taken. A failure like that took nothing
/// from its place. Its entries all read planned, and once a contender
/// has moved those files their destinations are taken and their sources gone,
/// which is how a move without its record looks. Left as it was, the record
/// would read as interrupted and damaged. Emptied, it reads refused, as the
/// record of an attempt beaten before its journal was saved does. A folder
/// this attempt made that is still there, the same folder, stays in the
/// record, so that undo can still remove it once it is empty. If the rewrite
/// fails the record stays as it was, which undo still reads correctly.
/// Returns whether the attempt now has no record that reads otherwise, or
/// how a rewrite that kept failing ended.
fn refuse_unmoved_attempt(
    plan: &Plan,
    tool: &str,
    sealer: Option<&dyn Sealer>,
    own_journal: Option<&str>,
    created: &HashMap<PathBuf, (u64, u64)>,
    hold: &mut Option<fs::File>,
) -> Result<bool, RefusalFailed> {
    let (Some(sl), Some(id)) = (sealer, own_journal) else {
        return Ok(true);
    };
    let mut created_directories: Vec<CreatedDirectory> = created
        .iter()
        .filter(|(path, identity)| directory_matches(path, **identity))
        .map(|(path, (device, inode))| CreatedDirectory {
            path: path.clone(),
            device: *device,
            inode: *inode,
        })
        .collect();
    created_directories.sort_by(|a, b| a.path.cmp(&b.path));
    let refused = Journal {
        id: id.to_string(),
        tool: tool.to_string(),
        root: plan.root.clone(),
        entries: Vec::new(),
        created_directories,
        validated_directories: Vec::new(),
        progress_tail_damaged: false,
        metadata: Default::default(),
    };
    save_refusal(&refused, sl, hold)
}

fn remove_refused_record(path: &Path) -> io::Result<()> {
    #[cfg(test)]
    if crate::journal::test_hooks::REMOVAL_FAILS.with(|fails| fails.replace(false)) {
        return Err(io::Error::other("injected removal failure"));
    }
    fs::remove_file(path)
}

/// A refused attempt's record that could not be rewritten.
struct RefusalFailed {
    error: crate::journal::JournalError,
    /// The record was removed instead, so no ID should be reported.
    removed: bool,
}

/// Rewrite a refused attempt's record under the run's hold, trying again
/// after a failed write: the hold stays on the old record until a new one is
/// published, so a retry still finds it held. `Ok(false)`: there was no
/// hold and another run held the record.
///
/// If every attempt fails while this run holds the record, the record is
/// removed. Left as it was, its planned entries would let an undo move back
/// files that another run moved. Nothing replaces a held record's name, so
/// the name removed is this run's record. A folder it named stays where it
/// is, unrecorded; that is the lesser loss. If the name cannot be removed
/// either, as in a folder whose entries can no longer change, each planned
/// entry is marked held through the open record instead, so undo leaves
/// every item where it is.
fn save_refusal(
    refused: &Journal,
    sl: &dyn Sealer,
    hold: &mut Option<fs::File>,
) -> Result<bool, RefusalFailed> {
    let mut attempts = 0;
    loop {
        match refused.save_held_or_if_free(sl, hold) {
            Err(_) if attempts < 2 => attempts += 1,
            Err(error) => {
                let removed = hold.is_some()
                    && refused.path().is_ok_and(|path| {
                        remove_refused_record(&path).is_ok() && {
                            if let Some(folder) = path.parent() {
                                let _ = crate::journal::sync_record_folder(folder);
                            }
                            true
                        }
                    });
                if !removed && let Some(file) = hold.as_ref() {
                    let _ = crate::journal::retire_planned_through(
                        &refused.tool,
                        &refused.id,
                        sl,
                        file,
                    );
                }
                return Err(RefusalFailed { error, removed });
            }
            Ok(saved) => return Ok(saved),
        }
    }
}

/// Apply a tag plan: add each tag to its files, in place.
///
/// Every file's tag attribute is read before anything is written, and the
/// journal records the bytes found and the bytes to be written for every file
/// before the first write. A tag is only ever added: the new attribute is the
/// old tag list plus the one tag, in the old order. A file whose tag state
/// cannot be read or parsed gets nothing. Nothing is moved, renamed, created
/// or deleted.
#[allow(clippy::too_many_arguments)]
fn apply_tags(
    plan: &Plan,
    tool: &str,
    sealer: Option<&dyn Sealer>,
    fail_at: FailAt,
    event: &mut StructuredProgress,
    progress: &mut impl FnMut(StructuredProgress),
    faults: &mut ApplyFaults<'_>,
    durable_journal_id: &mut Option<String>,
    record_hold: &mut Option<fs::File>,
    record_removed: &mut bool,
) -> Result<ApplyReport, ApplyError> {
    let Some(sl) = sealer else {
        return Err(ApplyError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "adding tags needs a journal, so that undo can restore the previous tags",
        )));
    };
    let id = journal_id(plan);
    let mut j = Journal {
        id: id.clone(),
        tool: tool.to_string(),
        root: plan.root.clone(),
        entries: Vec::new(),
        created_directories: Vec::new(),
        validated_directories: Vec::new(),
        progress_tail_damaged: false,
        metadata: Default::default(),
    };
    let mut report = ApplyReport::default();
    let mut seen = HashSet::new();
    for group in plan.groups.iter().filter(|group| group.accepted) {
        let crate::plan::Signal::Tagged { entry, .. } = &group.signal else {
            return Err(ApplyError::StalePlan(io::Error::other(
                "a tag plan holds a group that is not a tag; replan required",
            )));
        };
        for source in &group.members {
            if !seen.insert(source.clone()) {
                continue;
            }
            if !fs::symlink_metadata(source).is_ok_and(|metadata| metadata.is_file()) {
                report.tag_skipped_unreadable += 1;
                continue;
            }
            let Ok(previous) = crate::tags::read(source) else {
                report.tag_skipped_unreadable += 1;
                continue;
            };
            let mut list = match &previous {
                None => Vec::new(),
                Some(raw) => match crate::tags::decode(raw) {
                    Some(list) => list,
                    None => {
                        report.tag_skipped_unreadable += 1;
                        continue;
                    }
                },
            };
            if list.iter().any(|tag| {
                crate::tags::same_name(crate::tags::name_of(tag), crate::tags::name_of(entry))
            }) {
                report.tag_skipped_present += 1;
                continue;
            }
            list.push(entry.clone());
            let Some(written) = crate::tags::encode(&list) else {
                report.tag_skipped_unreadable += 1;
                continue;
            };
            let Ok((size, mtime_secs, inode)) = tag_file_identity(source) else {
                report.tag_skipped_unreadable += 1;
                continue;
            };
            j.entries.push(Entry {
                from: source.clone(),
                to: source.clone(),
                method: Method::Tag,
                size,
                mtime_secs,
                inode,
                edge_hash: 0,
                state: EntryState::Planned,
                tag: Some(TagChange { previous, written }),
            });
        }
    }
    event.planned = j.entries.len();
    progress(*event);
    report.journal_id = id.clone();
    if j.entries.is_empty() {
        return Ok(report);
    }
    // Journal first. Nothing has been written yet. Published locked and held
    // before anything else can fail, as on the move path, so a failure before
    // the first tag write ends with the record rewritten as refused under
    // this lock and never readable as planned work.
    let (file, folder) = j.publish_for_apply(sl).map_err(ApplyError::Journal)?;
    *durable_journal_id = Some(id);
    let held = record_hold.insert(file);
    let mut write_attempted = false;
    let result = (|| {
        let mut progress_writer = crate::journal::RunWriter::new(
            held.try_clone()
                .map_err(|error| ApplyError::Journal(crate::journal::JournalError::Io(error)))?,
        );
        crate::journal::sync_record_folder(&folder).map_err(ApplyError::Journal)?;
        tag_each(
            &mut j,
            &mut progress_writer,
            sl,
            fail_at,
            event,
            progress,
            faults,
            &mut report,
            &mut write_attempted,
        )?;
        progress_writer.finish().map_err(ApplyError::Journal)?;
        Ok(())
    })();
    if let Err(error) = result {
        if !write_attempted {
            // No file was given a tag, so this attempt changed nothing: its
            // record reads refused, as a move attempt that moved nothing does.
            j.entries.clear();
            if let Err(RefusalFailed { error, removed }) = save_refusal(&j, sl, record_hold) {
                if removed {
                    *durable_journal_id = None;
                    *record_removed = true;
                }
                return Err(ApplyError::Journal(error));
            }
        }
        return Err(error);
    }
    report.journal_path = Some(j.path().map_err(ApplyError::Journal)?);
    Ok(report)
}

/// Write each journalled tag in turn. `write_attempted` turns true just
/// before the first tag write, whether or not that write succeeds.
#[allow(clippy::too_many_arguments)]
fn tag_each(
    j: &mut Journal,
    progress_writer: &mut crate::journal::RunWriter<fs::File>,
    sl: &dyn Sealer,
    fail_at: FailAt,
    event: &mut StructuredProgress,
    progress: &mut impl FnMut(StructuredProgress),
    faults: &mut ApplyFaults<'_>,
    report: &mut ApplyReport,
    write_attempted: &mut bool,
) -> Result<(), ApplyError> {
    for i in 0..j.entries.len() {
        if fail_at == Some(i) {
            return Err(ApplyError::Injected(i));
        }
        let path = j.entries[i].from.clone();
        if let Some(hook) = faults.before_rename.as_mut() {
            hook(i, &path);
        }
        let change = j.entries[i]
            .tag
            .clone()
            .expect("a tag plan only journals tag entries");
        // A file locked since planning cannot take a tag; hold it and count it.
        if crate::scan::is_locked_at(&path).map_err(ApplyError::Io)? {
            j.entries[i].state = EntryState::Held;
            report.held_locked += 1;
            j.record_held(i, sl).map_err(ApplyError::Journal)?;
            continue;
        }
        // The file must still hold exactly what the journal says was found.
        let unchanged = crate::tags::read(&path).is_ok_and(|now| now == change.previous);
        if !unchanged {
            j.entries[i].state = EntryState::Held;
            report.tag_skipped_changed += 1;
            j.record_held(i, sl).map_err(ApplyError::Journal)?;
            continue;
        }
        // No sealer: the single refusal rewrite is `apply_tags`'s, under its
        // hold, once this returns.
        if let Err(error) = crate::scan::eligible_member(&path) {
            return Err(ineligible_member(error, j, None, None));
        }
        *write_attempted = true;
        crate::tags::write(&path, &change.written).map_err(ApplyError::Io)?;
        // Counted at once: a failed read-back below still leaves this file tagged.
        event.completed = report.tagged + 1;
        let landed = crate::tags::read(&path)
            .map_err(ApplyError::Io)?
            .is_some_and(|now| now == change.written);
        if !landed {
            return Err(ApplyError::Io(io::Error::other(
                "the tag was written but did not read back as written",
            )));
        }
        j.entries[i].state = EntryState::Moved;
        report.tagged += 1;
        event.completed = report.tagged;
        progress_writer
            .record_done(i, Method::Tag, sl)
            .map_err(ApplyError::Journal)?;
        event.journalled += 1;
        if let Some(hook) = faults.after_rename.as_mut() {
            hook(i, &path);
        }
        event.phase = ProgressPhase::Advancing;
        progress(*event);
    }
    Ok(())
}

/// A member that stopped being eligible while the apply was running.
///
/// Before anything changed, this is still a refusal: every entry is still
/// `Planned`, or `Held` where it was, and the folders this apply created for the first move are
/// still empty and come away again, as they do for a held item. The saved
/// journal is rewritten as the zero-entry record a refusal leaves, and the
/// caller replans. After the first move or tag write, or when a created
/// folder cannot be removed, it is not a refusal: the journal keeps what
/// happened, the error takes the path every other mid-apply failure takes,
/// and undo reverses the entries that moved.
/// `hold`: the run's kept hold on its record, on the move path. The tag path
/// passes no sealer: it rewrites the record under its own hold when this
/// returns.
fn ineligible_member(
    error: io::Error,
    j: &mut Journal,
    sealer: Option<&dyn Sealer>,
    hold: Option<&mut Option<fs::File>>,
) -> ApplyError {
    // A held entry was left where it was, so it changed nothing either.
    if j.entries
        .iter()
        .any(|entry| !matches!(entry.state, EntryState::Planned | EntryState::Held))
    {
        return ApplyError::Io(error);
    }
    let mut directories = j.created_directories.clone();
    directories.sort_by_key(|directory| std::cmp::Reverse(directory.path.components().count()));
    for directory in &directories {
        let removable = created_directory_is_removable(j, directory)
            && sealer.is_none_or(|sl| !created_directory_is_needed(j, directory, sl));
        if !removable || fs::remove_dir(&directory.path).is_err() {
            return ApplyError::Io(error);
        }
    }
    j.created_directories.clear();
    if let Some(sl) = sealer {
        j.entries.clear();
        // Under the run's kept hold where there is one, so the record is not
        // free between this rewrite and the run's end.
        let saved = match hold {
            Some(hold) if hold.is_some() => j.save_sealed_keeping(sl, hold),
            _ => j.save_sealed(sl),
        };
        if let Err(error) = saved {
            return ApplyError::Journal(error);
        }
    }
    ApplyError::StalePlan(error)
}

fn destination_outside_root() -> ApplyError {
    ApplyError::StalePlan(io::Error::new(
        io::ErrorKind::InvalidInput,
        "destination must stay inside the plan root; choose a relative group without parent or empty components",
    ))
}

// Resolve the closest existing ancestor before creating any missing folders.
// canonicalize follows symlinks in intermediate components; starts_with compares
// path components, so a sibling with the root's textual prefix is not accepted.
fn ensure_destination_under_root(destination: &Path, root: &Path) -> Result<(), ApplyError> {
    let mut ancestor = destination;
    loop {
        match fs::canonicalize(ancestor) {
            Ok(resolved) => {
                return if resolved.starts_with(root) {
                    Ok(())
                } else {
                    Err(destination_outside_root())
                };
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // A dangling symlink is an existing object, not a missing
                // folder we can safely place beneath a validated ancestor.
                if fs::symlink_metadata(ancestor).is_ok() {
                    return Err(destination_outside_root());
                }
                ancestor = ancestor.parent().ok_or_else(destination_outside_root)?;
            }
            Err(error) => return Err(ApplyError::Io(error)),
        }
    }
}

fn relative_destination_components(name: &str) -> Result<Vec<&str>, ApplyError> {
    if name.is_empty() || Path::new(name).is_absolute() || name.contains('\0') {
        return Err(destination_outside_root());
    }
    let mut parts = Vec::new();
    for part in name.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(destination_outside_root());
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return Err(destination_outside_root());
    }
    Ok(parts)
}

#[cfg(unix)]
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

#[cfg(unix)]
enum ChildOpenError {
    NotFound,
    SymlinkOrEscape,
    NotDirectory,
    Io(io::Error),
}

/// Pin the plan root directory into a descriptor so every destination ancestor
/// check and `mkdirat(2)` walks strictly beneath this pinned root inode.
#[cfg(unix)]
fn pin_root_dir(resolved_root: &Path) -> Result<OwnedFd, ApplyError> {
    use std::ffi::{CString, c_char, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;

    #[cfg(target_os = "linux")]
    const AT_FDCWD: c_int = -100;
    #[cfg(target_os = "macos")]
    const AT_FDCWD: c_int = -2;

    #[cfg(target_os = "linux")]
    let flags: c_int =
        crate::open_flags::O_PATH | crate::open_flags::O_DIRECTORY | crate::open_flags::O_CLOEXEC;
    #[cfg(target_os = "macos")]
    let flags: c_int = crate::open_flags::O_DIRECTORY | crate::open_flags::O_CLOEXEC;

    unsafe extern "C" {
        fn openat(dirfd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    }

    let c_root = CString::new(resolved_root.as_os_str().as_bytes())
        .map_err(|_| destination_outside_root())?;
    // SAFETY: `AT_FDCWD` is valid, `c_root` is NUL-terminated, and `O_CREAT` is unset.
    let fd = unsafe { openat(AT_FDCWD, c_root.as_ptr(), flags, 0 as c_uint) };
    if fd < 0 {
        return Err(ApplyError::Io(io::Error::last_os_error()));
    }
    // SAFETY: `openat` returned a fresh open descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Check whether `name` inside pinned `parent_fd` is a symlink without opening
/// it (safe against devices and FIFOs; POSIX `readlinkat(2)`).
#[cfg(unix)]
fn is_symlink_at(parent_fd: RawFd, name: &std::ffi::CStr) -> io::Result<Option<bool>> {
    use std::ffi::{c_char, c_int};

    #[cfg(target_os = "linux")]
    const EINVAL: i32 = 22;
    #[cfg(target_os = "macos")]
    const EINVAL: i32 = 22;
    #[cfg(target_os = "linux")]
    const ENOENT: i32 = 2;
    #[cfg(target_os = "macos")]
    const ENOENT: i32 = 2;

    unsafe extern "C" {
        fn readlinkat(dirfd: c_int, path: *const c_char, buf: *mut c_char, bufsiz: usize) -> isize;
    }

    let mut byte: c_char = 0;
    // SAFETY: `parent_fd` is a live directory fd, `name` is NUL-terminated,
    // and `&mut byte` is a 1-byte writable buffer.
    let n = unsafe { readlinkat(parent_fd, name.as_ptr(), &mut byte, 1) };
    if n >= 0 {
        return Ok(Some(true));
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        Some(EINVAL) => Ok(Some(false)),
        Some(ENOENT) => Ok(None),
        _ => Err(err),
    }
}

/// Open a single validated relative component directly beneath pinned
/// `parent_fd` as a directory without ever following symlinks or escaping the
/// pinned tree.
///
/// - **Linux**: calls `openat2(2)` (Linux >= 5.6; `include/uapi/linux/openat2.h`
///   v6.14 L18-33; `__NR_openat2 = 437` on all supported CPUs in
///   `scripts/syscall.tbl` v6.14 L380) with `O_PATH | O_DIRECTORY | O_CLOEXEC`
///   and `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS`. Falls back on `ENOSYS`
///   (kernel < 5.6) or `EPERM` (seccomp) to
///   `openat(parent_fd, name, O_PATH | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)`.
/// - **macOS**: calls `openat(parent_fd, name, O_SEARCH | O_NOFOLLOW | O_CLOEXEC)`.
///   Darwin returns `ENOTDIR` for symlinks under `O_DIRECTORY | O_NOFOLLOW`, so
///   `ENOTDIR` is disambiguated via `readlinkat(2)` on `parent_fd`.
#[cfg(unix)]
fn open_child_dir_nofollow(
    parent_fd: RawFd,
    name: &std::ffi::CStr,
) -> Result<OwnedFd, ChildOpenError> {
    use std::ffi::{c_char, c_int, c_uint};

    #[cfg(target_os = "linux")]
    const ENOENT: i32 = 2;
    #[cfg(target_os = "macos")]
    const ENOENT: i32 = 2;
    #[cfg(target_os = "linux")]
    const EXDEV: i32 = 18;
    #[cfg(target_os = "macos")]
    const EXDEV: i32 = 18;
    #[cfg(target_os = "linux")]
    const ENOTDIR: i32 = 20;
    #[cfg(target_os = "macos")]
    const ENOTDIR: i32 = 20;

    unsafe extern "C" {
        fn openat(dirfd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    }

    #[cfg(target_os = "linux")]
    let raw_result: Result<c_int, io::Error> = {
        use std::ffi::c_long;

        // `openat2(2)` (Linux 5.6+): syscall 437 across all supported Linux CPUs
        // (`scripts/syscall.tbl` v6.14 L380, `arch/*/syscalls/syscall*.tbl`).
        const NR_OPENAT2: c_long = 437;
        const RESOLVE_NO_SYMLINKS: u64 = 0x04;
        const RESOLVE_BENEATH: u64 = 0x08;
        const EPERM: i32 = 1;
        const ENOSYS: i32 = 38;

        #[repr(C)]
        struct OpenHow {
            flags: u64,
            mode: u64,
            resolve: u64,
        }

        unsafe extern "C" {
            fn syscall(number: c_long, ...) -> c_long;
        }

        let path_flags = crate::open_flags::O_PATH
            | crate::open_flags::O_DIRECTORY
            | crate::open_flags::O_CLOEXEC;
        let how = OpenHow {
            flags: path_flags as u64,
            mode: 0,
            resolve: RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS,
        };
        // SAFETY: `parent_fd` is live, `name` is NUL-terminated, `how` is a valid
        // UAPI `struct open_how` (24 bytes), and 6 `c_long` args satisfy musl.
        let rc = unsafe {
            syscall(
                NR_OPENAT2,
                parent_fd as c_long,
                name.as_ptr() as usize as c_long,
                (&how as *const OpenHow) as usize as c_long,
                core::mem::size_of::<OpenHow>() as c_long,
                0 as c_long,
                0 as c_long,
            )
        };
        if rc >= 0 {
            Ok(rc as c_int)
        } else {
            let err = io::Error::last_os_error();
            if matches!(err.raw_os_error(), Some(ENOSYS | EPERM)) {
                let fallback_flags = path_flags | crate::open_flags::O_NOFOLLOW;
                // SAFETY: `parent_fd` is live, `name` is NUL-terminated, `O_CREAT` unset.
                let fd = unsafe { openat(parent_fd, name.as_ptr(), fallback_flags, 0 as c_uint) };
                if fd >= 0 {
                    Ok(fd)
                } else {
                    Err(io::Error::last_os_error())
                }
            } else {
                Err(err)
            }
        }
    };

    #[cfg(target_os = "macos")]
    let raw_result: Result<c_int, io::Error> = {
        // A writable, searchable destination may deny listing (mode 0300).
        // https://github.com/apple-oss-distributions/xnu/blob/xnu-11417.101.15/bsd/sys/fcntl.h
        let flags: c_int =
            at::O_SEARCH | crate::open_flags::O_NOFOLLOW | crate::open_flags::O_CLOEXEC;
        // SAFETY: `parent_fd` is live, `name` is NUL-terminated, `O_CREAT` unset.
        let fd = unsafe { openat(parent_fd, name.as_ptr(), flags, 0 as c_uint) };
        if fd >= 0 {
            Ok(fd)
        } else {
            Err(io::Error::last_os_error())
        }
    };

    match raw_result {
        // SAFETY: syscall returned a fresh open descriptor.
        Ok(fd) => Ok(unsafe { OwnedFd::from_raw_fd(fd) }),
        Err(err) => match err.raw_os_error() {
            Some(ENOENT) => Err(ChildOpenError::NotFound),
            Some(code) if code == crate::open_flags::ELOOP || code == EXDEV => {
                Err(ChildOpenError::SymlinkOrEscape)
            }
            Some(ENOTDIR) => match is_symlink_at(parent_fd, name) {
                Ok(Some(true)) => Err(ChildOpenError::SymlinkOrEscape),
                Ok(Some(false)) => Err(ChildOpenError::NotDirectory),
                Ok(None) => Err(ChildOpenError::NotFound),
                Err(e) => Err(ChildOpenError::Io(e)),
            },
            _ => Err(ChildOpenError::Io(err)),
        },
    }
}

#[cfg(unix)]
fn mkdirat_fd(parent_fd: RawFd, name: &std::ffi::CStr) -> io::Result<()> {
    use std::ffi::{c_char, c_int};

    // Darwin SDK `sys/_types/_mode_t.h` defines `mode_t` as `u16`; Linux uses `u32`.
    #[cfg(target_os = "macos")]
    type ModeT = u16;
    #[cfg(not(target_os = "macos"))]
    type ModeT = u32;

    unsafe extern "C" {
        fn mkdirat(dirfd: c_int, path: *const c_char, mode: ModeT) -> c_int;
    }

    // SAFETY: `parent_fd` is a live directory fd and `name` is NUL-terminated.
    if unsafe { mkdirat(parent_fd, name.as_ptr(), 0o777 as ModeT) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(unix)]
fn fd_directory_identity(fd: RawFd) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: `fd` is open for the duration of this call.
    let dup = unsafe { BorrowedFd::borrow_raw(fd) }
        .try_clone_to_owned()
        .ok()?;
    let file = fs::File::from(dup);
    let metadata = file.metadata().ok()?;
    if !metadata.is_dir() {
        return None;
    }
    Some((metadata.dev(), metadata.ino()))
}

/// Walk every existing ancestor component of `rel_name` starting from the
/// pinned `root_fd` without following symlinks, lock-checking each pinned
/// ancestor descriptor. Refuses intermediate symlinks uniformly.
#[cfg(unix)]
fn check_destination_ancestors_under_root(
    root_fd: RawFd,
    plan: &Plan,
    rel_name: &str,
    checked_folders: &mut HashSet<PathBuf>,
) -> Result<(), ApplyError> {
    use std::ffi::CString;

    let components = relative_destination_components(rel_name)?;
    let mut cur_fd: Option<OwnedFd> = None;
    let mut current_path = plan.root.clone();

    for comp in components {
        current_path.push(comp);
        let comp_c = CString::new(comp).map_err(|_| destination_outside_root())?;
        let parent_fd = cur_fd.as_ref().map_or(root_fd, AsRawFd::as_raw_fd);
        match open_child_dir_nofollow(parent_fd, &comp_c) {
            Ok(next_fd) => {
                if checked_folders.insert(current_path.clone()) {
                    check_folder_fd_unlocked(next_fd.as_raw_fd(), &current_path)?;
                }
                cur_fd = Some(next_fd);
            }
            Err(ChildOpenError::NotFound) => {
                // Remaining components do not exist yet; nothing more to check.
                return Ok(());
            }
            Err(ChildOpenError::NotDirectory) => {
                // A non-symlink file holds this name; `create_destination_dirs_under_root`
                // will return `DestinationBlocked` with this path.
                return Ok(());
            }
            Err(ChildOpenError::SymlinkOrEscape) => {
                // Preserve the named refusal when an observed real directory
                // was replaced by a symlink since planning.
                if plan.observed_directory_identity(&current_path).is_some() {
                    return Err(ApplyError::DestinationDirectoryChanged(current_path));
                }
                return Err(destination_outside_root());
            }
            Err(ChildOpenError::Io(err)) => return Err(ApplyError::Io(err)),
        }
    }
    Ok(())
}

/// Create missing destination directories strictly beneath the pinned `root_fd`
/// using `openat2(RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS)` / `openat(O_NOFOLLOW)`
/// + `mkdirat(2)`, lock-checking every pinned ancestor descriptor along the walk.
#[cfg(unix)]
fn create_destination_dirs_under_root(
    root_fd: RawFd,
    root_path: &Path,
    rel_name: &str,
    journal: &mut Journal,
    sealer: Option<&dyn Sealer>,
    created_this_apply: &mut HashMap<PathBuf, (u64, u64)>,
) -> Result<(), ApplyError> {
    use std::ffi::CString;

    let components = relative_destination_components(rel_name)?;
    check_folder_fd_unlocked(root_fd, root_path)?;

    let mut cur_fd: Option<OwnedFd> = None;
    let mut current_path = root_path.to_path_buf();

    for (idx, comp) in components.iter().enumerate() {
        let is_last = idx + 1 == components.len();
        current_path.push(comp);
        let comp_c = CString::new(*comp).map_err(|_| destination_outside_root())?;
        let parent_fd = cur_fd.as_ref().map_or(root_fd, AsRawFd::as_raw_fd);

        match open_child_dir_nofollow(parent_fd, &comp_c) {
            Ok(next_fd) => {
                if is_last && !created_this_apply.contains_key(&current_path) {
                    return Err(ApplyError::Io(folder_appeared_error()));
                }
                check_folder_fd_unlocked(next_fd.as_raw_fd(), &current_path)?;
                cur_fd = Some(next_fd);
            }
            Err(ChildOpenError::SymlinkOrEscape) => {
                return Err(destination_outside_root());
            }
            Err(ChildOpenError::NotDirectory) => {
                return Err(ApplyError::DestinationBlocked(current_path));
            }
            Err(ChildOpenError::Io(err)) => return Err(ApplyError::Io(err)),
            Err(ChildOpenError::NotFound) => match mkdirat_fd(parent_fd, &comp_c) {
                Ok(()) => {
                    let next_fd = match open_child_dir_nofollow(parent_fd, &comp_c) {
                        Ok(fd) => fd,
                        Err(ChildOpenError::SymlinkOrEscape) => {
                            return Err(destination_outside_root());
                        }
                        Err(_) => {
                            return Err(ApplyError::DestinationDirectoryChanged(current_path));
                        }
                    };
                    let identity = fd_directory_identity(next_fd.as_raw_fd()).ok_or_else(|| {
                        ApplyError::DestinationDirectoryChanged(current_path.clone())
                    })?;
                    if let Some(sealer) = sealer {
                        journal
                            .record_created_dir(&current_path, identity.0, identity.1, sealer)
                            .map_err(ApplyError::Journal)?;
                    }
                    created_this_apply.insert(current_path.clone(), identity);
                    cur_fd = Some(next_fd);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(match open_child_dir_nofollow(parent_fd, &comp_c) {
                        Err(ChildOpenError::SymlinkOrEscape) => destination_outside_root(),
                        Err(ChildOpenError::NotDirectory) => {
                            ApplyError::DestinationBlocked(current_path)
                        }
                        Ok(_) => ApplyError::Io(folder_appeared_error()),
                        Err(ChildOpenError::Io(e)) => ApplyError::Io(e),
                        Err(ChildOpenError::NotFound) => {
                            ApplyError::DestinationDirectoryChanged(current_path)
                        }
                    });
                }
                Err(error) => return Err(ApplyError::Io(error)),
            },
        }
    }
    Ok(())
}

/// Refuse, before anything moves, a destination folder that the volume would
/// open as something spelled differently (an entry already in the root, or
/// another folder of this same plan), one whose name a file holds, and one
/// this user cannot add files to. Found only at its own move, each would stop
/// the apply with earlier groups already moved.
fn check_destination_spellings(plan: &Plan, folds: bool) -> Result<(), ApplyError> {
    let mut names: HashMap<String, &str> = HashMap::new();
    for group in plan.groups.iter().filter(|group| group.accepted) {
        // Nested names are not folded here: only sweep's single folder names
        // are chosen without looking at what the root already holds.
        if group.name.contains('/') {
            continue;
        }
        let destination = plan.root.join(&group.name);
        if let Some(other) =
            crate::plan::other_spelling(&plan.root, &group.name).map_err(ApplyError::Io)?
        {
            return Err(if directory_identity(&destination).is_some() {
                ApplyError::DestinationSpelling(Box::new(SpellingClash {
                    folder: destination,
                    other,
                    on_disk: true,
                }))
            } else {
                ApplyError::DestinationBlocked(plan.root.join(other))
            });
        }
        // A package or a project folder is one item. Sweep's own planning
        // never names one, so this folder became one after the plan was
        // made, or a person or another program named it.
        if crate::plan::is_unit_destination(&plan.root, &group.name) {
            return Err(ApplyError::DestinationIsUnit(destination));
        }
        // What already holds the name must be a folder. Met only at its own
        // group, a file or a link there would stop the apply with earlier
        // groups already moved.
        match fs::symlink_metadata(&destination) {
            Ok(found) if found.file_type().is_symlink() => return Err(destination_outside_root()),
            Ok(found) if !found.is_dir() => {
                return Err(ApplyError::DestinationBlocked(destination));
            }
            // A folder already there that this user cannot add a file to
            // (read-only, say mode 555, or on a read-only volume). Met only
            // at its own group, it would stop the apply with earlier groups
            // already moved.
            Ok(_) if !can_add_entries(&destination) => {
                return Err(ApplyError::DestinationNotWritable(destination));
            }
            Ok(_) => {}
            Err(error) if is_absent(&error) => {}
            Err(error) => return Err(ApplyError::Io(error)),
        }
        let key = dedupe_key(&destination, folds)?;
        if let Some(first) = names.insert(key, &group.name)
            && first != group.name
        {
            return Err(ApplyError::DestinationSpelling(Box::new(SpellingClash {
                folder: destination,
                other: first.to_owned(),
                on_disk: false,
            })));
        }
    }
    Ok(())
}

/// Whether this process may add an entry to the folder `dir`: write and
/// search permission, asked of the kernel with access(2), which applies the
/// mode bits, any ACL and a read-only mount (EROFS). See access(2) on Linux
/// (man7.org/linux/man-pages/man2/access.2.html) and on macOS. An error
/// other than a denial counts as yes: the move itself then reports it, as
/// before this check.
fn can_add_entries(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn access(path: *const std::ffi::c_char, mode: i32) -> i32;
    }
    // <unistd.h> on Linux and macOS: W_OK is 2 and X_OK is 1.
    const W_OK_X_OK: i32 = 2 | 1;
    let Ok(path) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
        return true;
    };
    // SAFETY: `path` is a valid NUL-terminated string for the whole call.
    if unsafe { access(path.as_ptr(), W_OK_X_OK) } == 0 {
        return true;
    }
    let error = io::Error::last_os_error();
    !(error.kind() == io::ErrorKind::PermissionDenied
        || error.kind() == io::ErrorKind::ReadOnlyFilesystem)
}

fn directory_identity(path: &Path) -> Option<(u64, u64)> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_dir() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

fn unknown_lock_error(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("cannot verify lock flags for {}", path.display()),
    )
}

fn check_folder_unlocked(dir: &Path) -> Result<(), ApplyError> {
    match crate::scan::check_lock_at(dir).map_err(ApplyError::Io)? {
        crate::scan::LockState::Locked(kind) => Err(ApplyError::DestinationLocked(Box::new((
            dir.to_path_buf(),
            kind,
        )))),
        crate::scan::LockState::Unknown => Err(ApplyError::Io(unknown_lock_error(dir))),
        crate::scan::LockState::Unlocked | crate::scan::LockState::NotInspectable => Ok(()),
    }
}

#[cfg(unix)]
fn check_folder_fd_unlocked(fd: RawFd, display_path: &Path) -> Result<(), ApplyError> {
    match crate::scan::check_lock_fd(fd).map_err(ApplyError::Io)? {
        crate::scan::LockState::Locked(kind) => Err(ApplyError::DestinationLocked(Box::new((
            display_path.to_path_buf(),
            kind,
        )))),
        crate::scan::LockState::Unknown => Err(ApplyError::Io(unknown_lock_error(display_path))),
        crate::scan::LockState::Unlocked | crate::scan::LockState::NotInspectable => Ok(()),
    }
}

fn directory_matches(path: &Path, expected: (u64, u64)) -> bool {
    directory_identity(path) == Some(expected)
}

/// Whether `dir` treats two names differing only in case as the same entry.
///
/// Asked, not assumed. The previous version lowercased every destination
/// unconditionally. That is right on APFS and wrong on ext4. On ext4,
/// `Report.pdf` and `report.pdf` are two genuinely different files. Folding
/// them made `apply` refuse a legal plan on the default filesystem of
/// every Linux machine. The macOS suite could not see it: APFS collapses those
/// two names into one directory entry, so the fixture only ever had one file.
///
/// Same mistake as trusting `$HOME` to say where home is. A property of the
/// machine you happen to be on is not a property of the world, and the fix is
/// to ask rather than to guess better.
///
/// When it cannot be determined (an unwritable directory, a probe that will
/// not create), the answer is "folds". That refuses more than necessary rather
/// than missing a real collision, and refusing is the direction this tool is
/// allowed to be wrong in.
fn folds_case(dir: &Path) -> bool {
    use std::process;
    let stem = format!(".etudes-case-probe-{}", process::id());
    let lower = dir.join(&stem);
    let upper = dir.join(stem.to_uppercase());

    // A probe that cannot be created tells us nothing, so assume folding.
    if fs::write(&lower, b"").is_err() {
        return true;
    }
    let folds = upper.exists();
    let _ = fs::remove_file(&lower);
    folds
}

/// `name` in one accent form, so a name typed composed and the same name
/// stored decomposed compare equal. macOS is asked for the composed form;
/// when it cannot answer, and on other systems, the name is returned as it
/// is, and only an exact match is a match.
pub fn accent_form(name: &str) -> String {
    #[cfg(target_os = "macos")]
    {
        macos_unicode::normalize_nfc(name).unwrap_or_else(|| name.to_owned())
    }
    #[cfg(not(target_os = "macos"))]
    {
        name.to_owned()
    }
}

/// Case- and composition-insensitive dedupe key for a planned destination
/// path. Issue #9.
///
/// `to_lowercase` folds ASCII case correctly (`Report.pdf` == `report.PDF`),
/// but it does not touch Unicode *normalization*. "café" typed as one
/// precomposed code point (NFC, U+00E9) and as `e` followed by a combining
/// acute accent (NFD, U+0065 U+0301) are different byte strings in Rust, but
/// APFS treats them as the exact same directory entry. The guard that used
/// plain `to_lowercase` saw two distinct destinations. It let the plan through,
/// moved the first file for real, then hit EEXIST on the second mid-run.
///
/// `etude-core` carries zero dependencies (see `Cargo.toml`), so this does
/// not pull in a Unicode-normalization crate. Instead, on macOS, it asks the
/// OS itself: `CFStringNormalize` from CoreFoundation, linked directly (the
/// same raw-FFI pattern `scan.rs` already uses for `getuid` and
/// `journal.rs` for `utimes`: no build.rs, no crates.io dependency, just a
/// framework the OS already ships). This uses the actual Unicode tables
/// macOS normalizes with. It is not a hand-rolled table that covers "the
/// common accented Latin cases" and quietly misses everything else. Hangul,
/// Vietnamese multi-diacritic stacks, and anything else CoreFoundation's NFC
/// implementation covers all go through the same call.
///
/// What this does NOT cover, stated plainly:
/// - **Non-UTF-8 paths.** Unreachable in practice, and the earlier version of
///   this note claimed otherwise. `dedupe_key` passes `to_string_lossy()`,
///   which has already replaced bad bytes with U+FFFD, so CoreFoundation never
///   sees invalid UTF-8. The branch stays because the function is callable
///   with other input. `CFStringCreateWithBytes` requires valid UTF-8
///   input; a path with invalid UTF-8 bytes falls back to plain
///   lowercasing of the lossy string, same as before this fix. Such a path
///   was already not resolvable to a clean human-readable name, so this
///   does not narrow anything that used to work.
/// - **Any HFS+-inherited normalization quirk.** Apple's older HFS+ format
///   documented (Tech Note TN1150) a non-standard decomposition that
///   excludes a handful of code points from full canonical decomposition.
///   `CFStringNormalize`'s NFC is the Unicode Consortium's standard
///   canonical form; this fix has been verified against the NFC/NFD Latin
///   case this issue actually reports (`café`), not against every such
///   legacy exception, if any still apply on APFS.
/// - **Non-macOS targets.** There is no CoreFoundation to call into off
///   Darwin. This falls back to the pre-fix plain-lowercase behavior. That
///   behavior is unchanged from before. It is not a regression, but also
///   not fixed there.
fn dedupe_key(path: &Path, folds_case: bool) -> Result<String, ApplyError> {
    let lossy = path.to_string_lossy();
    let cased = |s: String| if folds_case { s.to_lowercase() } else { s };
    #[cfg(target_os = "macos")]
    {
        // A review caught the first version falling back to plain lowercasing
        // when normalization failed. That is the pre-fix behaviour restored
        // silently. That is the exact partial apply this is meant to prevent,
        // made less likely rather than loud. If the OS cannot tell us the
        // normalized form, we do not know whether two destinations collide,
        // and guessing "they don't" is the answer that moves files.
        macos_unicode::normalize_nfc(&lossy)
            .map(cased)
            .ok_or_else(|| ApplyError::CannotCompareNames(path.to_path_buf()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(cased(lossy.into_owned()))
    }
}

/// The folder a move was about to land in is not the folder that was checked:
/// it is gone, it is a link now, or it is another folder under the same name.
/// Callers turn this into `ApplyError::DestinationDirectoryChanged`, naming
/// the folder they checked.
#[derive(Debug)]
struct FolderChanged;

impl std::fmt::Display for FolderChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the folder changed after it was checked; nothing was moved into it"
        )
    }
}

impl std::error::Error for FolderChanged {}

fn folder_changed() -> io::Error {
    io::Error::other(FolderChanged)
}

/// Whether a failed move may have taken effect without saying so: the rename
/// or link that makes the move (or publishes its copy) failed with an error
/// that can stand for a reply lost on the way back (EIO, a timeout, a dropped
/// or stale network connection). Those calls mark such an error with
/// [`reply_may_be_lost`]; nothing else does. Any other error from a move is a
/// refusal before it changed anything: the system's, or one of ours, or a
/// failed look at the source or a folder before the rename was asked for (an
/// EIO there is not a lost reply to a move). A step that fails after the item
/// reached the destination takes it back or reports the copy it left, so it
/// never comes here as a bare error.
pub(crate) fn move_outcome_may_be_hidden(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<ReplyMayBeLost>())
}

/// A rename or link that makes a move failed in a way that can hide whether it
/// took effect. Wraps the system's error, which it displays as is.
#[derive(Debug)]
struct ReplyMayBeLost(io::Error);

impl std::fmt::Display for ReplyMayBeLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for ReplyMayBeLost {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// `error` without the lost-reply mark: for a rollback that found its own
/// copy or stage still under the name it made and removed it, which shows the
/// rename or link never took that name.
pub(crate) fn rolled_back(error: io::Error) -> io::Error {
    if !move_outcome_may_be_hidden(&error) {
        return error;
    }
    match error
        .into_inner()
        .map(|inner| inner.downcast::<ReplyMayBeLost>())
    {
        Some(Ok(marked)) => marked.0,
        _ => unreachable!("checked to be a ReplyMayBeLost just above"),
    }
}

/// Mark an error from the rename or link that makes a move when it can stand
/// for a lost reply, so the run leaves that move open for recovery. Only those
/// calls use this.
pub(crate) fn reply_may_be_lost(error: io::Error) -> io::Error {
    if move_outcome_may_be_hidden(&error) || !lost_reply(&error) {
        return error;
    }
    io::Error::new(error.kind(), ReplyMayBeLost(error))
}

fn lost_reply(error: &io::Error) -> bool {
    use io::ErrorKind as K;
    if matches!(
        error.kind(),
        K::NotFound | K::AlreadyExists | K::PermissionDenied | K::ReadOnlyFilesystem
    ) {
        return false;
    }
    matches!(
        error.kind(),
        K::TimedOut
            | K::Interrupted
            | K::WouldBlock
            | K::NotConnected
            | K::ConnectionReset
            | K::ConnectionAborted
            | K::BrokenPipe
            | K::HostUnreachable
            | K::NetworkUnreachable
            | K::NetworkDown
            | K::StaleNetworkFileHandle
    ) || error
        .raw_os_error()
        .is_some_and(|code| code == libc_eio() || LOST_REPLY_ERRNOS.contains(&code))
}

/// Network errors with no `io::ErrorKind` of their own, which a network
/// filesystem can return for a request whose reply never came: ENETRESET,
/// ESHUTDOWN and EHOSTDOWN, and on Linux EREMOTEIO. The Linux SMB client,
/// for one, fails a request still pending at shutdown with EHOSTDOWN
/// (`cifs_sync_mid_result`, fs/smb/client/transport.c).
/// <https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/errno.h>
#[cfg(target_os = "linux")]
const LOST_REPLY_ERRNOS: [i32; 4] = [102, 108, 112, 121];
/// `.../MacOSX.sdk/usr/include/sys/errno.h`: ENETRESET 52, ESHUTDOWN 58,
/// EHOSTDOWN 64.
#[cfg(not(target_os = "linux"))]
const LOST_REPLY_ERRNOS: [i32; 3] = [52, 58, 64];

/// EIO, the same number on Linux and macOS
/// (<https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/errno-base.h>,
/// `.../MacOSX.sdk/usr/include/sys/errno.h`).
const fn libc_eio() -> i32 {
    5
}

fn is_folder_changed(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<FolderChanged>())
}

/// The source of a move was not what was checked. Callers turn this into
/// `ApplyError::SourceDirectoryChanged` or `ApplyError::SourceItemChanged`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceChanged {
    /// The folder the item is in: gone, a link now, or another folder.
    Folder,
    /// The item in that folder is not the item that was checked.
    Item,
}

impl std::fmt::Display for SourceChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SourceChanged::Folder => {
                "the folder the item is in changed after it was checked; nothing was moved out of it"
            }
            SourceChanged::Item => "the item changed after it was checked; it was not moved",
        })
    }
}

impl std::error::Error for SourceChanged {}

fn source_changed(change: SourceChanged) -> io::Error {
    io::Error::other(change)
}

fn source_change(error: &io::Error) -> Option<SourceChanged> {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<SourceChanged>())
        .copied()
}

/// What a move holds its source to. `folder` is the identity recorded for
/// the folder the item is in; `item` is the item's own device and inode as
/// it was last checked by path. `None` holds nothing.
#[derive(Debug, Clone, Copy)]
struct SourceCheck<'a> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    operation: &'a str,
    #[cfg(target_os = "linux")]
    permissions: linux::CopyPermissions,
    path: &'a Path,
    folder: Option<(u64, u64)>,
    item: Option<(u64, u64)>,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl<'a> SourceCheck<'a> {
    /// Hold nothing: the folder is opened by path, as `move_one` always has.
    fn unchecked(path: &'a Path) -> Self {
        Self {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            operation: "standalone",
            #[cfg(target_os = "linux")]
            permissions: linux::CopyPermissions::Forward(None),
            path,
            folder: None,
            item: None,
        }
    }
}

/// Move the item `source` names to `to`, holding the source folder, the item
/// and the destination folder to the identities given. On macOS both folders
/// are opened once and the move is made between the two descriptors, so a
/// path swapped after the check cannot redirect it. When `expected` is
/// `None` there is no recorded identity for the destination folder.
#[cfg(target_os = "macos")]
fn move_into_validated(
    source: SourceCheck<'_>,
    to: &Path,
    expected: Option<(u64, u64)>,
) -> io::Result<MoveOutcome> {
    move_into_validated_with(source, to, expected, rename_excl_at)
}

#[cfg(target_os = "macos")]
fn move_into_validated_with(
    source: SourceCheck<'_>,
    to: &Path,
    expected: Option<(u64, u64)>,
    rename: impl FnOnce(&fs::File, &std::ffi::OsStr, &fs::File, &std::ffi::OsStr) -> io::Result<()>,
) -> io::Result<MoveOutcome> {
    let (source_folder, source_leaf) = open_source(source)?;
    let (parent, leaf) = split_path(to)?;
    let folder = open_checked_folder(parent, expected)?;
    move_into_folder(source, &source_folder, source_leaf, &folder, leaf, rename)
}

/// Open the folder a move's source is in, held to its recorded identity the
/// same way as a destination folder, and check that the name in it is still
/// the item that was checked. Finder tags and the lock flag are still read
/// by path just before this (see `copy_unlink` and the apply loop): macOS has
/// no `getxattr` relative to a folder descriptor (`sys/xattr.h` declares only
/// `getxattr` by path and `fgetxattr` on an open file), and the lock check is
/// the scan's own `lstat` helper. A lock that arrives after that check still
/// makes the system refuse the rename, so it cannot move a locked item.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn open_source(source: SourceCheck<'_>) -> io::Result<(fs::File, &std::ffi::OsStr)> {
    let (parent, leaf) = split_path(source.path)?;
    let folder = open_checked_folder(parent, source.folder).map_err(|error| {
        if is_folder_changed(&error) {
            source_changed(SourceChanged::Folder)
        } else {
            error
        }
    })?;
    if let Some(item) = source.item
        && identity_at(&folder, leaf)? != item
    {
        return Err(source_changed(SourceChanged::Item));
    }
    Ok((folder, leaf))
}

/// On remaining platforms, the move is made by path. The
/// source folder and the item are checked by path just before the move, which
/// leaves the gap between that check and the move.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn move_into_validated(
    source: SourceCheck<'_>,
    to: &Path,
    expected: Option<(u64, u64)>,
) -> io::Result<MoveOutcome> {
    if let (Some(identity), Some(parent)) = (source.folder, source.path.parent())
        && !directory_matches(parent, identity)
    {
        return Err(source_changed(SourceChanged::Folder));
    }
    if let Some(item) = source.item
        && file_identity(source.path).is_some_and(|now| now != item)
    {
        return Err(source_changed(SourceChanged::Item));
    }
    match expected {
        Some(identity) => move_into_checked(source.path, to, identity),
        None => move_one(source.path, to),
    }
    .map(Into::into)
}

/// Bit values and declarations from the real SDK headers, not from memory:
/// - `.../MacOSX.sdk/usr/include/sys/stdio.h`: `RENAME_EXCL 0x00000004` and
///   `int renameatx_np(int, const char *, int, const char *, unsigned int)`.
/// - `.../MacOSX.sdk/usr/include/sys/fcntl.h`: `O_WRONLY 0x0001`,
///   `O_NOFOLLOW 0x00000100`, `O_CREAT 0x00000200`, `O_EXCL 0x00000800`,
///   `O_DIRECTORY 0x00100000`, `O_CLOEXEC 0x01000000`,
///   `O_EXEC 0x40000000`, `O_SEARCH (O_EXEC | O_DIRECTORY)`, and
///   `int openat(int, const char *, int, ...)`. `O_RDONLY` is `0x0000`.
/// - `.../MacOSX.sdk/usr/include/sys/stdio.h`: `int renameat(int, const char *,
///   int, const char *)`.
/// - `.../MacOSX.sdk/usr/include/sys/unistd.h`: `int linkat(int, const char *,
///   int, const char *, int)` and `int unlinkat(int, const char *, int)`.
/// - `.../MacOSX.sdk/usr/include/sys/stat.h`: `int fstatat(int, const char *,
///   struct stat *, int) __DARWIN_INODE64(fstatat)`, and the 64-bit-inode
///   `struct stat` begins `dev_t st_dev` (4 bytes), `mode_t st_mode`,
///   `nlink_t st_nlink` (2 bytes each), then `__darwin_ino64_t st_ino` at
///   byte 8. `sys/fcntl.h`: `AT_SYMLINK_NOFOLLOW 0x0020`. Checked with
///   `offsetof` and `sizeof` compiled for both arm64 and x86_64: `st_dev` at
///   0 (4 bytes), `st_mode` at 4 (2 bytes), `st_ino` at 8, 144 bytes in all.
/// - `.../MacOSX.sdk/usr/include/sys/_types/_s_ifmt.h` (from `sys/stat.h`):
///   `S_IFMT 0170000`, `S_IFREG 0100000`.
/// - `.../MacOSX.sdk/usr/include/sys/errno.h`: `ENOENT 2`, `EXDEV 18`,
///   `ENOTDIR 20`, `ENOTSUP 45`, `ELOOP 62`.
#[cfg(target_os = "macos")]
mod at {
    pub const RENAME_EXCL: core::ffi::c_uint = 0x0000_0004;
    pub const O_WRONLY: core::ffi::c_int = 0x0001;
    pub const O_NOFOLLOW: core::ffi::c_int = 0x0000_0100;
    pub const O_CREAT: core::ffi::c_int = 0x0000_0200;
    pub const O_EXCL: core::ffi::c_int = 0x0000_0800;
    pub const O_DIRECTORY: core::ffi::c_int = 0x0010_0000;
    pub const O_CLOEXEC: core::ffi::c_int = 0x0100_0000;
    pub const O_SEARCH: core::ffi::c_int = 0x4000_0000 | O_DIRECTORY;
    pub const O_RDONLY: core::ffi::c_int = 0x0000;
    pub const S_IFMT: u16 = 0o170000;
    pub const S_IFREG: u16 = 0o100000;
    pub const EEXIST: i32 = 17;
    pub const ENOENT: i32 = 2;
    pub const EXDEV: i32 = 18;
    pub const ENOTDIR: i32 = 20;
    pub const ENOTSUP: i32 = 45;
    pub const ELOOP: i32 = 62;
    pub const AT_SYMLINK_NOFOLLOW: core::ffi::c_int = 0x0020;

    unsafe extern "C" {
        pub fn renameatx_np(
            fromfd: core::ffi::c_int,
            from: *const core::ffi::c_char,
            tofd: core::ffi::c_int,
            to: *const core::ffi::c_char,
            flags: core::ffi::c_uint,
        ) -> core::ffi::c_int;
        pub fn renameat(
            fromfd: core::ffi::c_int,
            from: *const core::ffi::c_char,
            tofd: core::ffi::c_int,
            to: *const core::ffi::c_char,
        ) -> core::ffi::c_int;
        pub fn openat(
            fd: core::ffi::c_int,
            path: *const core::ffi::c_char,
            flags: core::ffi::c_int,
            ...
        ) -> core::ffi::c_int;
        pub fn linkat(
            fromfd: core::ffi::c_int,
            from: *const core::ffi::c_char,
            tofd: core::ffi::c_int,
            to: *const core::ffi::c_char,
            flags: core::ffi::c_int,
        ) -> core::ffi::c_int;
        pub fn unlinkat(
            fd: core::ffi::c_int,
            path: *const core::ffi::c_char,
            flags: core::ffi::c_int,
        ) -> core::ffi::c_int;
        // The 64-bit-inode `struct stat`. On x86_64 the header selects it
        // with the `$INODE64` suffix; on arm64 the plain name is that one.
        #[cfg_attr(target_arch = "x86_64", link_name = "fstatat$INODE64")]
        pub fn fstatat(
            fd: core::ffi::c_int,
            path: *const core::ffi::c_char,
            buf: *mut core::ffi::c_void,
            flags: core::ffi::c_int,
        ) -> core::ffi::c_int;
        pub fn fcopyfile(
            from_fd: core::ffi::c_int,
            to_fd: core::ffi::c_int,
            state: *mut core::ffi::c_void,
            flags: u32,
        ) -> core::ffi::c_int;
    }
}

#[cfg(target_os = "macos")]
fn c_path(path: &std::ffi::OsStr) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_bytes())
        .map_err(|_| io::Error::other("path contains a NUL byte"))
}

/// The folder and final name of a move's source or destination path.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn split_path(path: &Path) -> io::Result<(&Path, &std::ffi::OsStr)> {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(leaf)) if parent.as_os_str().is_empty() => Ok((Path::new("."), leaf)),
        (Some(parent), Some(leaf)) => Ok((parent, leaf)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path has no folder and name",
        )),
    }
}

/// Open a folder for use as the base of `*at` calls.
///
/// With an expected identity, the folder is opened without following a link
/// in its last component (`O_NOFOLLOW`), and the opened folder's own device
/// and inode (`fstat`) must equal the identity. A link anywhere in the path
/// leads to another folder, so it fails the identity check too. Everything
/// later is made relative to the returned descriptor, so a swap of the path
/// after this point cannot redirect the move. The folder is opened for search
/// only (`O_SEARCH`), so a folder you may write into but not list (mode 0300)
/// still takes a move, as a rename by path did. std adds `O_RDONLY`, which is
/// zero, for `read(true)`, and always adds `O_CLOEXEC`.
#[cfg(target_os = "macos")]
fn open_checked_folder(folder: &Path, expected: Option<(u64, u64)>) -> io::Result<fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let flags = at::O_SEARCH
        | if expected.is_some() {
            at::O_NOFOLLOW
        } else {
            0
        };
    let opened = fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags | at::O_CLOEXEC)
        .open(folder);
    let Some(expected) = expected else {
        return opened;
    };
    let opened = match opened {
        Ok(opened) => opened,
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(at::ELOOP | at::ENOTDIR | at::ENOENT)
            ) =>
        {
            return Err(folder_changed());
        }
        Err(error) => return Err(error),
    };
    let metadata = opened.metadata()?;
    if (metadata.dev(), metadata.ino()) != expected {
        return Err(folder_changed());
    }
    Ok(opened)
}

/// On remaining platforms the identity is checked by path just
/// before the move, which leaves the gap between that check and the move.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn move_into_checked(from: &Path, to: &Path, expected: (u64, u64)) -> io::Result<Method> {
    if let Some(parent) = to.parent()
        && !directory_matches(parent, expected)
    {
        return Err(folder_changed());
    }
    move_one(from, to)
}

/// One atomic, non-clobbering rename on macOS, into an opened folder.
///
/// `renameatx_np` with `RENAME_EXCL` is the whole point of issue #5's fix: the
/// previous strategy was `link` then `unlink`, two syscalls, and a signal
/// between them left one file reachable by both names. Undo then had to guess
/// whose hard link the extra name was — a question with no safe answer. One
/// syscall means there is no in-between state to interpret, and `RENAME_EXCL`
/// refuses an existing destination at the filesystem level, backing up the
/// plan-level collision check with one that cannot be raced.
///
/// The source is the name `from_leaf` inside the opened `from_folder`, and
/// the destination is the name `leaf` inside the opened `folder`, so the move
/// takes the item from the folder that was checked and lands it in the folder
/// that was checked, even if either path now leads elsewhere.
///
/// A future tidy-up replacing this with `fs::rename` would silently clobber on
/// collision and reopen nothing else — `fs::rename` overwrites. The test
/// `a_plain_rename_never_replaces_this` in apply_undo.rs fails on that tidy-up.
#[cfg(target_os = "macos")]
fn rename_excl_at(
    from_folder: &fs::File,
    from_leaf: &std::ffi::OsStr,
    folder: &fs::File,
    leaf: &std::ffi::OsStr,
) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let f = c_path(from_leaf)?;
    let t = c_path(leaf)?;
    // SAFETY: both pointers are valid NUL-terminated strings for the call,
    // and both folder descriptors are open for its duration.
    let rc = unsafe {
        at::renameatx_np(
            from_folder.as_raw_fd(),
            f.as_ptr(),
            folder.as_raw_fd(),
            t.as_ptr(),
            at::RENAME_EXCL,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(reply_may_be_lost(io::Error::last_os_error()))
    }
}

/// Remove the name `leaf` inside an opened folder: a copy this move made.
#[cfg(target_os = "macos")]
fn unlink_at(folder: &fs::File, leaf: &std::ffi::OsStr) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let name = c_path(leaf)?;
    // SAFETY: a valid NUL-terminated string and an open descriptor.
    if unsafe { at::unlinkat(folder.as_raw_fd(), name.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// A move failed with `error` after it made the copy or second name `leaf`
/// in `folder`, before the source was removed. Remove that name only while
/// the source still exists, so the item is never left with no copy at all.
/// If the name stays, say so in the error.
/// The name `leaf` in `folder` must still be the file this move made, given
/// by its device and inode; a file put there by anyone else is never removed.
#[cfg(target_os = "macos")]
fn undo_copy(
    error: io::Error,
    source_exists: bool,
    folder: &fs::File,
    leaf: &std::ffi::OsStr,
    made: Option<(u64, u64)>,
) -> io::Error {
    let now = identity_at(folder, leaf);
    let still_ours = made.is_some_and(|id| matches!(&now, Ok(found) if *found == id));
    if still_ours && source_exists && unlink_at(folder, leaf).is_ok() {
        return rolled_back(error);
    }
    // A name that cannot be looked at may still be the copy: say so rather
    // than report the item as never moved with nothing left behind.
    let unknown = match &now {
        Err(e) => !is_absent(e),
        Ok(_) => made.is_none(),
    };
    if still_ours {
        // Still under the name this move made: whatever was asked of that
        // name never took it, so no lost reply hides a move.
        copy_left_behind(rolled_back(error), leaf)
    } else if unknown {
        copy_left_uncertain(error, leaf)
    } else {
        error
    }
}

/// Device and inode of the name `leaf` inside an opened folder, not followed
/// if it is a link, as `MetadataExt::dev` and `ino` report them.
#[cfg(target_os = "macos")]
fn identity_at(folder: &fs::File, leaf: &std::ffi::OsStr) -> io::Result<(u64, u64)> {
    stat_at(folder, leaf).map(|stat| stat.identity())
}

/// What `fstatat` says about one name inside an opened folder.
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy)]
struct StatAt {
    dev: u64,
    ino: u64,
    mode: u16,
}

#[cfg(target_os = "macos")]
impl StatAt {
    fn identity(self) -> (u64, u64) {
        (self.dev, self.ino)
    }
    fn is_file(self) -> bool {
        self.mode & at::S_IFMT == at::S_IFREG
    }
}

/// `fstatat(folder, leaf, AT_SYMLINK_NOFOLLOW)`: a link is not followed.
#[cfg(target_os = "macos")]
fn stat_at(folder: &fs::File, leaf: &std::ffi::OsStr) -> io::Result<StatAt> {
    use std::os::fd::AsRawFd;
    let name = c_path(leaf)?;
    // Larger than the 144-byte `struct stat`, and 8-byte aligned.
    let mut buf = [0u64; 32];
    // SAFETY: a valid NUL-terminated string, an open descriptor, and a
    // buffer larger than the structure the call fills.
    let rc = unsafe {
        at::fstatat(
            folder.as_raw_fd(),
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            at::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // st_dev is a signed 32-bit dev_t in the first four bytes; std widens it
    // the same way. st_mode is the u16 at byte 4. st_ino is the u64 at byte 8.
    let head = buf[0].to_ne_bytes();
    let dev = i32::from_ne_bytes(head[..4].try_into().expect("4 bytes"));
    let mode = u16::from_ne_bytes(head[4..6].try_into().expect("2 bytes"));
    Ok(StatAt {
        dev: dev as u64,
        ino: buf[1],
        mode,
    })
}

/// Test-only window onto `move_one`, so the no-clobber promise its comment
/// makes can be asserted from an integration test without making the real
/// function public API.
#[doc(hidden)]
pub fn move_one_for_tests(from: &Path, to: &Path) -> io::Result<Method> {
    move_one(from, to)
}

/// A minimal, explicit cross-device copy on macOS: data and POSIX stat
/// (mode, mtime), with an exclusive destination. Deliberately not `fs::copy`.
///
/// `fs::copy`'s own documentation states its macOS mapping to
/// `fcopyfile`/`fclonefileat` is an implementation detail that "may change
/// in the future" (doc.rust-lang.org/std/fs/fn.copy.html) -- not a
/// contract. In practice it requests `COPYFILE_ALL`, which also copies the
/// source's extended attributes such as Finder tags and comments. The flags
/// here omit XATTR and ACL. Darwin handles quarantine separately and may
/// apply it even with those flags omitted.
/// https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man3/copyfile.3.html
/// https://github.com/apple-oss-distributions/copyfile/blob/main/copyfile.c
///
/// This does not, and per issue #20 cannot, avoid every side effect on a
/// destination that cannot store extended attributes (exFAT, FAT32):
/// verified directly against a real exFAT volume that macOS's own
/// quarantine/provenance subsystem tags files written by a non-Apple-signed
/// process with `com.apple.provenance` independent of which copyfile()
/// flags are requested, and that the OS represents that tag as a `._`
/// AppleDouble sidecar file on a filesystem that cannot hold it natively.
/// No flag combination suppressed it in that test, including a raw
/// read-then-write with no `copyfile()` call at all. What this DOES
/// guarantee, and what undo depends on: mtime survives the copy, so the
/// fingerprint recorded at plan time still matches at undo time.
///
/// Source for the flags: `man copyfile`, and the exact bit values, taken
/// from the real SDK header rather than assumed --
/// `.../MacOSX.sdk/usr/include/copyfile.h`:
/// `COPYFILE_STAT (1<<1)`, `COPYFILE_DATA (1<<3)`, and `COPYFILE_EXCL
/// (1<<17)`, which fails if the destination already exists. That last flag is
/// essential on APFS when two different Unicode spellings resolve to one
/// directory entry. The copy is made with `fcopyfile` into a file this move
/// creates with exclusive openat at a temporary name. renameatx_np(RENAME_EXCL)
/// then publishes the synced file and refuses any existing destination.
// Module-level, not local to copy_data_and_stat, so a unit test can bind to
// the actual production value instead of redeclaring its own copy that
// could silently drift from what the real call site requests. A review
// caught an earlier version of the test doing exactly that -- asserting
// against local constants of the same name, which would stay green even if
// the real call site changed.
// ACL and XATTR are unused outside the test that proves they are NOT
// requested -- that absence is the point, so #[allow(dead_code)] rather
// than deleting them, which would silently drop the thing being asserted.
#[cfg(target_os = "macos")]
#[allow(dead_code)]
const COPYFILE_ACL: u32 = 1 << 0;
#[cfg(target_os = "macos")]
const COPYFILE_STAT: u32 = 1 << 1;
#[cfg(target_os = "macos")]
#[allow(dead_code)]
const COPYFILE_XATTR: u32 = 1 << 2;
#[cfg(target_os = "macos")]
const COPYFILE_DATA: u32 = 1 << 3;
#[cfg(target_os = "macos")]
const COPYFILE_EXCL: u32 = 1 << 17;
/// What copy_data_and_stat actually requests. Read by the function AND by
/// the test that checks it excludes XATTR/ACL, so the two cannot drift.
#[cfg(target_os = "macos")]
const COPY_DATA_AND_STAT_FLAGS: u32 = COPYFILE_STAT | COPYFILE_DATA | COPYFILE_EXCL;

/// Copy the name `from_leaf` inside the opened `from_folder` into a new file
/// named `leaf` inside the opened `folder`, and return the open source and the
/// open copy. The source is opened relative to its folder, without following
/// a link. A failed copy removes the file it created.
#[cfg(target_os = "macos")]
fn copy_data_and_stat(
    operation: &str,
    from_folder: &fs::File,
    from_leaf: &std::ffi::OsStr,
    folder: &fs::File,
    leaf: &std::ffi::OsStr,
) -> io::Result<(fs::File, fs::File)> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let source_name = c_path(from_leaf)?;
    // SAFETY: a valid NUL-terminated string and an open descriptor.
    let source_fd = unsafe {
        at::openat(
            from_folder.as_raw_fd(),
            source_name.as_ptr(),
            at::O_RDONLY | at::O_NOFOLLOW | at::O_CLOEXEC,
        )
    };
    if source_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new descriptor that nothing else owns.
    let source = unsafe { fs::File::from_raw_fd(source_fd) };
    let (stage, copy) = reserve_copy_stage(folder, leaf, operation)?;
    use std::os::unix::fs::MetadataExt;
    // Empty files on Apple FAT filesystems can acquire a different file ID
    // on their first write. Sample the open file at publication or rollback.
    // https://github.com/apple-oss-distributions/msdosfs/blob/msdosfs-788.100.31/msdos_appex/FATVolume.m#L94-L119
    // https://github.com/sqlite/sqlite/blob/version-3.49.1/src/os_unix.c#L6455-L6460
    let made = || copy.metadata().map(|m| (m.dev(), m.ino()));
    let outcome = (|| {
        // Short-name aliases and filesystem collation can identify two
        // spellings as one entry. Check before writing any source bytes.
        match identity_at(folder, leaf) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
            Ok(_) => return Err(io::Error::from_raw_os_error(at::EEXIST)),
        }
        #[cfg(test)]
        let state = MAC_COPY_STATE.get();
        #[cfg(not(test))]
        let state = std::ptr::null_mut();
        // Apple's copyfile(3) copies between the two open descriptors.
        // https://github.com/apple-oss-distributions/copyfile/blob/copyfile-224/copyfile.3
        let rc = unsafe {
            at::fcopyfile(
                source.as_raw_fd(),
                copy.as_raw_fd(),
                state,
                COPY_DATA_AND_STAT_FLAGS,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        if source.metadata()?.len() != copy.metadata()?.len() {
            return Err(io::Error::other(COPY_MISMATCH));
        }
        sync_file(&copy)?;
        if identity_at(folder, &stage)? != made()? {
            return Err(io::Error::other("the staging name changed during the move"));
        }
        // renameatx_np(RENAME_EXCL) atomically publishes the complete copy.
        // https://github.com/apple-oss-distributions/xnu/blob/xnu-11215.81.4/bsd/man/man2/rename.2
        match rename_excl_at(folder, &stage, folder, leaf) {
            Err(e) if e.raw_os_error() == Some(at::ENOTSUP) => {
                rename_if_absent(folder, &stage, folder, leaf)
            }
            result => result,
        }
    })();
    let outcome = match outcome {
        Ok(()) => Ok((source, copy)),
        Err(e) => Err(undo_copy(
            e,
            source.metadata().is_ok_and(|m| m.nlink() > 0),
            folder,
            &stage,
            made().ok(),
        )),
    };
    crate::scan::observe_read("cross_device_bytes", outcome)
}

#[cfg(target_os = "macos")]
fn reserve_copy_stage(
    folder: &fs::File,
    final_name: &std::ffi::OsStr,
    operation: &str,
) -> io::Result<(std::ffi::OsString, fs::File)> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..128 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let stage = std::ffi::OsString::from(format!(".etude-stage-{operation}-{n}"));
        if stage.as_bytes().eq_ignore_ascii_case(final_name.as_bytes()) {
            continue;
        }
        let name = c_path(&stage)?;
        // openat(O_EXCL) reserves a fresh private inode inside the pinned folder.
        let fd = unsafe {
            at::openat(
                folder.as_raw_fd(),
                name.as_ptr(),
                at::O_CREAT | at::O_EXCL | at::O_WRONLY | at::O_NOFOLLOW | at::O_CLOEXEC,
                0o600 as core::ffi::c_uint,
            )
        };
        if fd >= 0 {
            return Ok((stage, unsafe { fs::File::from_raw_fd(fd) }));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
    Err(io::Error::other(
        "could not reserve a copy staging name after 128 attempts",
    ))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn move_one(from: &Path, to: &Path) -> io::Result<Method> {
    move_into_validated(SourceCheck::unchecked(from), to, None).map(|outcome| outcome.method)
}

/// The rename operation is injected only in unit tests, allowing the EXDEV
/// branch to be exercised against a real normalization-aware destination
/// without depending on a mount race to produce a particular errno ordering.
/// Both folders are opened by path with no identity to hold them to.
#[cfg(all(test, target_os = "macos"))]
fn move_one_macos_with(
    from: &Path,
    to: &Path,
    rename: impl FnOnce(&fs::File, &std::ffi::OsStr, &fs::File, &std::ffi::OsStr) -> io::Result<()>,
) -> io::Result<Method> {
    move_into_validated_with(SourceCheck::unchecked(from), to, None, rename)
        .map(|outcome| outcome.method)
}

/// Move between two opened folders. `from` is the source's path, used only
/// for the Finder tag check, which macOS can make only by path.
#[cfg(target_os = "macos")]
fn move_into_folder(
    source: SourceCheck<'_>,
    from_folder: &fs::File,
    from_leaf: &std::ffi::OsStr,
    folder: &fs::File,
    leaf: &std::ffi::OsStr,
    rename: impl FnOnce(&fs::File, &std::ffi::OsStr, &fs::File, &std::ffi::OsStr) -> io::Result<()>,
) -> io::Result<MoveOutcome> {
    match rename(from_folder, from_leaf, folder, leaf) {
        // One syscall, no crash window, refuses to clobber. See rename_excl_at.
        Ok(()) => Ok(Method::Rename.into()),
        // EXDEV: cross-device, copy exclusively, verify, then unlink source.
        Err(e) if e.raw_os_error() == Some(at::EXDEV) => {
            copy_unlink(source, from_folder, from_leaf, folder, leaf)
        }
        // ENOTSUP: a filesystem without renameatx_np. Fall back to
        // link+unlink, which keeps the old crash window on that volume only;
        // undo's successor-entry recovery covers it.
        Err(e) if e.raw_os_error() == Some(at::ENOTSUP) => {
            link_unlink_at(from_folder, from_leaf, folder, leaf).map(Into::into)
        }
        Err(e) => Err(e),
    }
}

/// `move_one_link_unlink`, made between two opened folders.
#[cfg(target_os = "macos")]
fn link_unlink_at(
    from_folder: &fs::File,
    from_leaf: &std::ffi::OsStr,
    folder: &fs::File,
    leaf: &std::ffi::OsStr,
) -> io::Result<Method> {
    use std::os::fd::AsRawFd;
    let f = c_path(from_leaf)?;
    let t = c_path(leaf)?;
    let metadata = crate::scan::observe_read("metadata", stat_at(from_folder, from_leaf))?;
    if metadata.is_file() {
        // SAFETY: valid NUL-terminated strings and open descriptors.
        let rc = unsafe {
            at::linkat(
                from_folder.as_raw_fd(),
                f.as_ptr(),
                folder.as_raw_fd(),
                t.as_ptr(),
                0,
            )
        };
        let failed = (rc != 0).then(io::Error::last_os_error);
        // A link whose reply was lost can be sent again by a network client
        // and then find its own name; another process may have made that
        // name too. Either way the destination is a second name for the
        // source: keep both names, and say the second one was left.
        // https://man7.org/linux/man-pages/man2/link.2.html (BUGS: NFS)
        if failed.is_none() {
            if let Err(error) = unlink_at(from_folder, from_leaf) {
                // The new name is a second name for the source. Remove it
                // only while the source still has its own.
                let linked = metadata.identity();
                let source_exists =
                    identity_at(from_folder, from_leaf).is_ok_and(|now| now == linked);
                return Err(undo_copy(error, source_exists, folder, leaf, Some(linked)));
            }
            return Ok(Method::Rename);
        }
        let error = failed.unwrap_or_else(io::Error::last_os_error);
        if error.kind() == io::ErrorKind::AlreadyExists {
            return Err(hard_link_collision(
                error,
                leaf,
                metadata.identity(),
                identity_at(folder, leaf),
            ));
        }
        // EXDEV, or ENOTSUP from a filesystem with no hard links at all
        // (exFAT, issue #21): fall through to a plain rename.
        if !matches!(error.raw_os_error(), Some(at::EXDEV | at::ENOTSUP)) {
            return Err(reply_may_be_lost(error));
        }
    }
    rename_if_absent(from_folder, from_leaf, folder, leaf).map(|()| Method::Rename)
}

/// Used only on filesystems without exclusive rename. Destination writers
/// are outside the move threat model. lstat through the pinned directory
/// rejects even a dangling symlink before the atomic rename.
#[cfg(target_os = "macos")]
fn rename_if_absent(
    from_folder: &fs::File,
    from_leaf: &std::ffi::OsStr,
    folder: &fs::File,
    leaf: &std::ffi::OsStr,
) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    match identity_at(folder, leaf) {
        Ok(_) => return Err(io::Error::from_raw_os_error(at::EEXIST)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let f = c_path(from_leaf)?;
    let t = c_path(leaf)?;
    // SAFETY: valid NUL-terminated strings and open descriptors.
    let rc = unsafe {
        at::renameat(
            from_folder.as_raw_fd(),
            f.as_ptr(),
            folder.as_raw_fd(),
            t.as_ptr(),
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(reply_may_be_lost(io::Error::last_os_error()))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn move_one(from: &Path, to: &Path) -> io::Result<Method> {
    if crate::scan::observe_read("metadata", fs::symlink_metadata(from))?
        .file_type()
        .is_file()
    {
        return move_one_link_unlink(from, to);
    }

    match fs::rename(from, to) {
        Ok(()) => Ok(Method::Rename),
        Err(e) if e.raw_os_error() == Some(18) => {
            // EXDEV: cross-device. rename(2) cannot do this, so copy, verify
            // the copy landed intact, and only then unlink the source.
            let source_identity = file_identity(from);
            crate::scan::observe_read("cross_device_bytes", fs::copy(from, to))?;
            // The copy exists and the source has not been removed: every
            // failure removes the copy while the source is still there.
            let checked = (|| {
                let src_md = crate::scan::observe_read("metadata", fs::metadata(from))?;
                let dst_md = crate::scan::observe_read("metadata", fs::metadata(to))?;
                if src_md.len() != dst_md.len() {
                    return Err(io::Error::other(COPY_MISMATCH));
                }
                crate::scan::verify_read("cross_device_bytes");
                fs::remove_file(from)
            })();
            match checked {
                Ok(()) => Ok(Method::CopyUnlink),
                // Only while the source is still the file that was copied.
                Err(error)
                    if source_identity.is_some()
                        && file_identity(from) == source_identity
                        && fs::remove_file(to).is_ok() =>
                {
                    Err(error)
                }
                Err(error) => Err(copy_left_behind(
                    error,
                    to.file_name().unwrap_or(to.as_os_str()),
                )),
            }
        }
        Err(e) => Err(e),
    }
}

/// Device and inode of `path`, not followed if it is a link.
fn file_identity(path: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::symlink_metadata(path).ok().map(|m| (m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Copy after an EXDEV result, refusing an already occupied destination, then
/// remove the source only after the copied size has been checked. The source
/// is read and removed through its opened folder, and the copy is created
/// inside the opened destination folder, never through either path. Only the
/// Finder tag check uses the path `from`: macOS reads that attribute by path.
#[cfg(target_os = "macos")]
fn copy_unlink(
    checked_source: SourceCheck<'_>,
    from_folder: &fs::File,
    from_leaf: &std::ffi::OsStr,
    folder: &fs::File,
    leaf: &std::ffi::OsStr,
) -> io::Result<MoveOutcome> {
    // The copy below requests data and POSIX stat only, so a Finder tag would
    // not reach the destination. A tagged item is refused before anything is
    // copied, and asked again before the source is unlinked in case a tag
    // arrived during the copy.
    let from = checked_source.path;
    if crate::scan::has_finder_tag(from)? {
        return Err(tagged_across_volumes());
    }
    // Only a regular file is copied. Anything else keeps the rename's own
    // cross-device error, and nothing is created.
    let original = crate::scan::observe_read("metadata", stat_at(from_folder, from_leaf))?;
    if !original.is_file() {
        return Err(io::Error::from_raw_os_error(at::EXDEV));
    }
    let original = original.identity();
    let (source, copy) = copy_data_and_stat(
        checked_source.operation,
        from_folder,
        from_leaf,
        folder,
        leaf,
    )?;
    let made = {
        use std::os::unix::fs::MetadataExt;
        copy.metadata().map(|m| (m.dev(), m.ino()))
    };
    // From here the copy exists and the source has not been removed. Every
    // failure removes the copy, so a failed move leaves nothing behind.
    let checked = (|| {
        use std::os::unix::fs::MetadataExt;
        // Persist the published name before removing the source.
        supported_directory_sync(sync_file(folder))?;
        #[cfg(test)]
        COPY_MADE.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook(from);
            }
        });
        // The file that was opened and copied must be the item checked, and
        // its name in the source folder must still be that file.
        let opened = source.metadata()?;
        let now = crate::scan::observe_read("metadata", stat_at(from_folder, from_leaf))?;
        if (opened.dev(), opened.ino()) != original || now.identity() != original {
            return Err(source_changed(SourceChanged::Item));
        }
        let dst_md = crate::scan::observe_read("metadata", copy.metadata())?;
        if opened.len() != dst_md.len() {
            return Err(io::Error::other(COPY_MISMATCH));
        }
        crate::scan::verify_read("cross_device_bytes");
        #[cfg(test)]
        AFTER_COPY.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook(from);
            }
        });
        if crate::scan::has_finder_tag(from)? {
            return Err(tagged_across_volumes());
        }
        // A gap remains inside the checked folder: the name can be replaced
        // between this fstatat and the unlinkat below, which then removes it.
        if identity_at(from_folder, from_leaf)? != original {
            return Err(source_changed(SourceChanged::Item));
        }
        let made_id = match &made {
            Ok(id) => *id,
            Err(err) => return Err(io::Error::new(err.kind(), err.to_string())),
        };
        if identity_at(folder, leaf)? != made_id {
            return Err(io::Error::other("the destination changed during the move"));
        }
        unlink_at(from_folder, from_leaf)
    })();
    match checked {
        // Source removal succeeded. Record the move and any durability notice.
        // https://github.com/apple-oss-distributions/xnu/blob/xnu-11215.81.4/bsd/man/man2/fsync.2
        Ok(()) => Ok(finish_copy(
            sync_file(from_folder),
            Method::CopyUnlink.into(),
        )),
        Err(error) => {
            // The source still exists while its file has a name anywhere,
            // even if it was moved aside. A source deleted outright leaves
            // the copy as the only one, so the copy stays.
            use std::os::unix::fs::MetadataExt;
            let source_exists = source.metadata().is_ok_and(|now| now.nlink() > 0);
            Err(undo_copy(error, source_exists, folder, leaf, made.ok()))
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
type CopyHook = Box<dyn FnOnce(&Path)>;
#[cfg(all(test, target_os = "macos"))]
thread_local! {
    static MAC_COPY_STATE: std::cell::Cell<*mut core::ffi::c_void> = const { std::cell::Cell::new(std::ptr::null_mut()) };
    static AFTER_COPY: std::cell::RefCell<Option<CopyHook>> =
        const { std::cell::RefCell::new(None) };
    /// Runs once the copy exists, before the source is read again.
    static COPY_MADE: std::cell::RefCell<Option<CopyHook>> =
        const { std::cell::RefCell::new(None) };
}

/// The pre-#5 strategy for targets other than macOS and Linux; on macOS the fallback for
/// filesystems without `renameatx_np` is `link_unlink_at`. Two syscalls, so a
/// crash between them leaves one file under two names; undo's
/// successor-entry recovery is what makes that survivable.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn move_one_link_unlink(from: &Path, to: &Path) -> io::Result<Method> {
    move_one_link_unlink_with(from, to, || {})
}

/// A link-then-unlink move made the name `to` and could not remove `from`.
/// Remove `to` only while `from` is still the same file, so the item always
/// keeps one name. If `to` stays, say so in the error.
#[cfg(not(target_os = "linux"))]
fn remove_second_name(error: io::Error, from: &Path, to: &Path) -> io::Error {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let same = match (fs::symlink_metadata(from), fs::symlink_metadata(to)) {
            (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
            _ => false,
        };
        if same && fs::remove_file(to).is_ok() {
            return error;
        }
    }
    copy_left_behind(error, to.file_name().unwrap_or(to.as_os_str()))
}

#[cfg(not(target_os = "linux"))]
fn move_one_link_unlink_with(
    from: &Path,
    to: &Path,
    after_hard_link: impl FnOnce(),
) -> io::Result<Method> {
    if crate::scan::observe_read("metadata", fs::symlink_metadata(from))?
        .file_type()
        .is_file()
    {
        match fs::hard_link(from, to) {
            Ok(()) => {
                after_hard_link();
                if let Err(error) = fs::remove_file(from) {
                    return Err(remove_second_name(error, from, to));
                }
                return Ok(Method::Rename);
            }
            Err(e) if e.raw_os_error() == Some(18) => {}
            // ENOTSUP (45): the filesystem has no hard-link concept at all.
            // Verified directly against a real exFAT volume -- exFAT
            // returns exactly this, not EXDEV, and this branch was missing
            // it while move_one's OTHER call site already handled it
            // (issue #21). Without this, apply failed outright rather than
            // falling back to a plain rename on any exFAT or FAT32
            // destination -- not cosmetic junk, a hard failure.
            Err(e) if e.raw_os_error() == Some(45) => {}
            Err(e) => return Err(e),
        }
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(Method::Rename),
        Err(e) => Err(e),
    }
}

#[derive(Debug, Default)]
#[must_use = "check `error`: undo() no longer returns a Result, so a failed \
              partial restore is silent unless this field is inspected"]
pub struct UndoReport {
    /// The record this undo rewrote, still locked. The caller's own hold is on
    /// the file the rewrite replaced, so it keeps this until its last write
    /// to the record, which it makes with [`Journal::save_sealed_keeping`].
    pub record_hold: Option<fs::File>,
    /// Per-item notices from moves completed before this report.
    pub move_notices: Vec<MoveNotice>,
    pub restored: usize,
    /// Entries a previous, killed undo had already put back. Counted rather
    /// than re-walked: issue #7 was that these looked identical to entries
    /// never moved, so every resumed run reported the same work forever.
    pub already_reversed: usize,
    /// Entries a killed undo had moved home without recording, found by the
    /// origin matching the journal's fingerprint. Distinct from `healed`,
    /// which is one file that was reachable by two names — these are files
    /// already where they belong, with only the record missing.
    pub reconciled: Vec<PathBuf>,
    /// Entries skipped because the file changed after apply. Never forced.
    pub skipped_changed: Vec<PathBuf>,
    /// Entries left where apply put them because another file is at the
    /// original place. The file itself did not change.
    pub skipped_occupied: Vec<PathBuf>,
    /// The original places that are taken, in step with `skipped_occupied`.
    pub skipped_occupied_origins: Vec<PathBuf>,
    /// Entries whose destination no longer exists.
    pub skipped_missing: Vec<PathBuf>,
    /// Open entries past the first that still sit at their destinations with
    /// unrecorded moves, left untouched without blaming them as changed.
    pub skipped_unrecorded: Vec<PathBuf>,
    /// Half-moves collapsed: a crash between the link and the unlink left one
    /// file reachable by two names, and undo removed the extra name. Reported
    /// separately from `restored` because nothing was moved, something was
    /// tidied, and a user deserves to know the difference. See `reconciled`
    /// for the other shape, where the file was already home.
    pub healed: Vec<PathBuf>,
    /// Set when a move failed and undo stopped early. `restored` and the
    /// `skipped_*` lists above still describe everything that happened
    /// *before* the failure. They are never discarded just because the walk
    /// did not finish. Each reversal is already on disk by the time this is
    /// set, appended as it happened, so a caller that gives up here still
    /// leaves a journal that agrees with the filesystem.
    pub error: Option<ApplyError>,
    /// Set when the journal lost more than its final in-flight record, and
    /// undo therefore did nothing at all.
    ///
    /// A crash between a move and its record loses exactly one record: apply
    /// moves then appends, so only the entry it was working on can be missing.
    /// Undo's successor-entry recovery covers precisely that entry.
    ///
    /// A journal missing MORE than that was not left by a crash mid-write. Its
    /// remaining entries read Planned while their files sit at their
    /// destinations, and recovery reaches only the first of them -- so
    /// proceeding would restore a few, strand the rest, and exit 0. That is a
    /// silent half-restore, which is worse than the refusal it would replace.
    ///
    /// Holds how many entries look moved-but-unrecorded, because the number is
    /// the evidence: one is a crash, several is a damaged file.
    pub unrecorded_moves: usize,
    /// Tag journals: files whose previous tags were put back.
    pub tags_restored: usize,
    /// Empty created folders retained for another live or unreadable journal.
    pub directories_left_for_journals: usize,
    /// Tag journals: files undo left alone, each with the reason. A file whose
    /// tags are not what apply wrote is never overwritten.
    pub tags_refused: Vec<(PathBuf, TagRefusal)>,
}

/// Why undo left a file's tags as they were.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagRefusal {
    /// The file's tags are no longer what apply wrote: someone changed them
    /// since. Restoring would overwrite that change.
    Changed,
    /// The file's tags could not be read, so nothing can be said about them.
    Unreadable,
}

/// Whether two paths are the same file on disk, by device AND inode.
///
/// Inode alone is not identity: numbers are only unique within a filesystem,
/// so two files on different volumes can share one. `scan` already pairs them
/// and a review caught this not doing so.
#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (
        crate::scan::observe_read("metadata", fs::symlink_metadata(a)),
        crate::scan::observe_read("metadata", fs::symlink_metadata(b)),
    ) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_file(_a: &Path, _b: &Path) -> bool {
    false
}

fn recovery_mtime_matches(path: &Path, recorded: i64, actual: i64) -> bool {
    if crate::journal::mtime_matches(recorded, actual) {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        linux::copy_mtime_matches(path, recorded, actual)
    }
    #[cfg(target_os = "macos")]
    {
        // Apple's FAT mtime uses a two-second field. Check the volume type
        // only on a mismatch that rounding could explain.
        // https://github.com/apple-oss-distributions/msdosfs/blob/msdosfs-788.100.31/msdosfs.kextproj/msdosfs.kmodproj/msdosfs_conv.c#L141-L145
        actual == (recorded & !1) && is_macos_msdos(path)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = path;
        false
    }
}

#[cfg(target_os = "macos")]
fn is_macos_msdos(path: &Path) -> bool {
    // Darwin's 64-bit statfs has 72 bytes before f_fstypename[16] and
    // 2080 after it (two MAXPATHLEN names, flags and seven reserved words).
    // https://github.com/apple-oss-distributions/xnu/blob/xnu-11215.81.4/bsd/sys/mount.h
    #[repr(C)]
    struct StatFs {
        prefix: [u64; 9],
        name: [u8; 16],
        tail: [u8; 2080],
    }
    unsafe extern "C" {
        #[cfg_attr(target_arch = "x86_64", link_name = "statfs$INODE64")]
        fn statfs(path: *const core::ffi::c_char, buf: *mut StatFs) -> i32;
    }
    let Ok(name) = c_path(path.as_os_str()) else {
        return false;
    };
    let mut buf = std::mem::MaybeUninit::<StatFs>::zeroed();
    // SAFETY: name is terminated and statfs initializes the buffer on success.
    unsafe {
        statfs(name.as_ptr(), buf.as_mut_ptr()) == 0 && (*buf.as_ptr()).name.starts_with(b"msdos\0")
    }
}

/// Reverse a journal, verifying each file before touching it.
///
/// A file that changed since apply is **reported and skipped**, never
/// overwritten.
///
/// Always returns a report, even when a move fails partway through: this
/// never discards what it already did.
///
/// Progress is persisted per entry via `record_undone`, mirroring what
/// `apply()` does with `record_done`, so a killed run resumes where it
/// stopped instead of walking everything again. That is why the sealer is
/// required rather than optional: an undo that cannot write its progress is
/// the exact defect issue #7 filed, and passing `None` used to reintroduce it
/// silently — including in this crate's own crash-safety example.
///
/// Saving the whole journal afterwards is still worthwhile (it rewrites the
/// base frame and drops the accumulated progress records), but it is no
/// longer what makes the on-disk state correct.
/// Entries that say "not moved" while the file sits at the destination.
///
/// The journal cannot answer this and the filesystem can. A file truncated on
/// a frame boundary is byte-identical to one that stopped there, so a journal
/// missing every record looks exactly like an apply that never moved anything
/// -- and the difference is visible only on disk.
///
/// Exactly one is the signature of a crash between a move and its record:
/// apply moves then appends, so only the entry in flight can be missing.
/// Several means records were lost.
///
/// Public because the CLIs must ask BEFORE deciding there is nothing to
/// reverse. Without it, a journal cut back to its base frame reports "already
/// restored" while every file is still at its destination -- which is not a
/// half-restore but a plain untruth, and it exits 1 as though all were well.
pub fn unrecorded_moves(j: &Journal) -> usize {
    unrecorded_entries(j).count()
}

/// Whether a planned entry's destination is taken while its origin is gone,
/// past a recorded stop too. For choosing which record to undo first only:
/// another apply's move into a place this one planned is what puts that
/// other record ahead (see [`next_undo_journal`]), even where this record
/// says it never started that entry.
pub fn has_contended_destinations(j: &Journal) -> bool {
    j.entries.iter().any(|e| {
        e.state == EntryState::Planned
            && e.tag.is_none()
            && e.to.symlink_metadata().is_ok()
            && e.from.symlink_metadata().is_err()
    })
}

/// Whether an entry's destination is gone, not merely unreadable, and the
/// recorded item is at its origin: the move never took effect.
fn stayed_at_origin(e: &Entry) -> bool {
    e.tag.is_none()
        && e.to.symlink_metadata().is_err_and(|err| is_absent(&err))
        && recorded_at_origin(e)
}

fn recorded_at_origin(e: &Entry) -> bool {
    fingerprint(&e.from).is_ok_and(|(size, mtime, ino, hash)| {
        ino == e.inode
            && size == e.size
            && recovery_mtime_matches(&e.from, e.mtime_secs, mtime)
            && hash == e.edge_hash
    })
}

enum UnrecordedDestination {
    Mismatch,
    Matches { recorded_inode: Option<u64> },
}

fn unrecorded_move_crossed_volume(j: &Journal, e: &Entry, dst_md: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Some(from_parent) = e.from.parent() else {
            return false;
        };
        let lookup_parent = if from_parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            from_parent
        };
        let from_dev = j
            .validated_directories
            .iter()
            .find(|guard| guard.path == from_parent)
            .map(|guard| guard.device)
            .or_else(|| fs::symlink_metadata(lookup_parent).ok().map(|md| md.dev()));
        let Some(from_dev) = from_dev else {
            return false;
        };
        #[cfg(not(target_os = "linux"))]
        {
            dst_md.dev() != from_dev
        }
        #[cfg(target_os = "linux")]
        {
            dst_md.dev() != from_dev
                || linux::path_mount_id(lookup_parent)
                    .zip(linux::path_mount_id(&e.to))
                    .is_some_and(|(src_mnt, dst_mnt)| src_mnt != dst_mnt)
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (j, e, dst_md);
        true
    }
}

fn match_unrecorded_destination(j: &Journal, e: &Entry) -> io::Result<UnrecordedDestination> {
    if e.tag.is_some() {
        return Ok(UnrecordedDestination::Mismatch);
    }
    let md = crate::scan::observe_read("metadata", fs::symlink_metadata(&e.to))?;
    let (size, mtime, ino, hash) = crate::journal::fingerprint_metadata(&e.to, &md)?;
    // Only regular files copied across volumes can legitimately acquire a new
    // inode. Same-volume moves, symlinks, and directories must keep `e.inode`.
    let allow_new_inode = md.is_file() && unrecorded_move_crossed_volume(j, e, &md);
    if (allow_new_inode || ino == e.inode)
        && size == e.size
        && recovery_mtime_matches(&e.to, e.mtime_secs, mtime)
        && hash == e.edge_hash
    {
        Ok(UnrecordedDestination::Matches {
            recorded_inode: (!allow_new_inode).then_some(e.inode),
        })
    } else {
        Ok(UnrecordedDestination::Mismatch)
    }
}

fn first_open_entry(j: &Journal) -> Option<usize> {
    j.entries
        .iter()
        .position(|e| e.state == EntryState::Planned)
        .filter(|&i| j.metadata.stopped_before.is_none_or(|stopped| i < stopped))
}

fn is_open_move(j: &Journal, i: usize, e: &Entry) -> bool {
    e.state == EntryState::Planned
        && e.tag.is_none()
        && j.metadata.stopped_before.is_none_or(|stopped| i < stopped)
}

/// Any planned entry before `stopped_before`, including interrupted tag writes.
fn is_open_entry(j: &Journal, i: usize, e: &Entry) -> bool {
    e.state == EntryState::Planned && j.metadata.stopped_before.is_none_or(|stopped| i < stopped)
}

/// Whether undo can settle the first open entry in place and retire the
/// entries after it.
pub fn open_entry_to_settle(j: &Journal) -> bool {
    first_open_entry(j).is_some_and(|i| {
        !has_later_unrecorded_move(j, i) && {
            let e = &j.entries[i];
            stayed_at_origin(e) || keep_both_names(e)
        }
    })
}

/// Whether an open entry the run may have started (before any recorded stop)
/// has a destination that cannot be looked at (a folder that lost search
/// permission, an I/O error). Its file may be there, so the record is not
/// finished, and undo stops on it rather than pass it over.
pub fn has_unreadable_destination(j: &Journal) -> bool {
    let first_open = first_open_entry(j);
    j.entries
        .iter()
        .enumerate()
        .any(|(i, e)| unreadable_open_destination(j, first_open, i, e).is_some())
}

/// The first open move may have been interrupted. A later one whose recorded
/// origin is no longer intact might also have moved if the journal lost its
/// records.
fn unreadable_open_destination(
    j: &Journal,
    first_open: Option<usize>,
    i: usize,
    e: &Entry,
) -> Option<io::Error> {
    let first = first_open?;
    if !is_open_move(j, i, e) || i < first {
        return None;
    }
    e.to.symlink_metadata()
        .err()
        .filter(|err| !is_absent(err) && (i == first || !recorded_at_origin(e)))
        .map(|err| {
            io::Error::new(
                err.kind(),
                format!(
                    "cannot look at {}, where a move may have left a file: {err}",
                    crate::quoted_path(&e.to)
                ),
            )
        })
}

/// A lookup that proves nothing is at the path: no such entry, or a parent
/// on the way that is not a folder.
pub(crate) fn is_absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Whether the entry's origin and destination are two names for one file:
/// the same file, with more than one link, under two different entries (a
/// different folder or a different name). The same entry reached by both
/// paths, through a folder swapped since, is one name, and removing it would
/// remove the file.
fn two_names(e: &Entry) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let folder = |path: &Path| {
            path.parent()
                .and_then(|parent| fs::metadata(parent).ok())
                .map(|md| (md.dev(), md.ino()))
        };
        if !same_file(&e.to, &e.from) {
            return false;
        }
        let (to_folder, from_folder) = (folder(&e.to), folder(&e.from));
        e.to.symlink_metadata().is_ok_and(|to| to.nlink() >= 2)
            && to_folder.is_some()
            && from_folder.is_some()
            && (to_folder != from_folder || e.to.file_name() != e.from.file_name())
    }
    #[cfg(not(unix))]
    {
        let _ = e;
        false
    }
}

fn same_directory_entry(e: &Entry) -> bool {
    same_file(&e.to, &e.from) && !two_names(e)
}

/// The same inode has two names, or a Linux copy may have been interrupted
/// with the original still at its recorded path.
fn keep_both_names(e: &Entry) -> bool {
    e.tag.is_none()
        && recorded_at_origin(e)
        && (two_names(e)
            || (cfg!(target_os = "linux")
                && e.to.symlink_metadata().is_ok_and(|md| md.is_file())
                && e.from.symlink_metadata().is_ok_and(|md| md.is_file())
                && !same_file(&e.to, &e.from)))
}

/// Both paths exist and do not refer to the same directory entry, and the
/// recorded item is no longer intact at its origin.
fn occupied_unrecorded_origin(e: &Entry) -> bool {
    !same_directory_entry(e) && !recorded_at_origin(e)
}

fn is_unrecorded_entry(j: &Journal, i: usize, e: &Entry) -> bool {
    is_open_move(j, i, e)
        && e.to.symlink_metadata().is_ok()
        && (e.from.symlink_metadata().is_err() || occupied_unrecorded_origin(e))
}

fn is_missing_open_move(j: &Journal, i: usize, e: &Entry) -> bool {
    is_open_move(j, i, e)
        && e.to.symlink_metadata().is_err_and(|err| is_absent(&err))
        && !recorded_at_origin(e)
}

/// Whether any open move the apply may have started is missing from both its
/// destination and its origin (for instance when the holding folder itself was
/// moved aside). Such a record is not finished and must not be marked settled.
pub fn has_missing_open_move(j: &Journal) -> bool {
    first_open_entry(j).is_some_and(|first| {
        j.entries
            .iter()
            .enumerate()
            .skip(first)
            .any(|(i, e)| is_missing_open_move(j, i, e))
    })
}

fn has_later_unrecorded_move(j: &Journal, first_open: usize) -> bool {
    j.entries
        .iter()
        .enumerate()
        .skip(first_open + 1)
        .any(|(i, e)| is_unrecorded_entry(j, i, e))
}

fn unrecorded_entries(j: &Journal) -> impl Iterator<Item = &Entry> {
    j.entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| is_unrecorded_entry(j, i, e).then_some(e))
}

/// How many moved items are not as apply left them: the file is gone from its
/// destination, its original place is taken, or its size or modified time
/// differ. This asks the file system for metadata only and reads no contents,
/// so `status` can report it. Tag entries write in place and are not counted.
pub fn items_not_as_left(j: &Journal) -> usize {
    j.entries
        .iter()
        .filter(|e| e.is_moved() && e.tag.is_none())
        .filter(|e| match fs::symlink_metadata(&e.to) {
            Err(_) => true,
            Ok(metadata) => {
                e.from.symlink_metadata().is_ok()
                    || metadata.len() != e.size
                    || !recovery_mtime_matches(
                        &e.to,
                        e.mtime_secs,
                        crate::journal::mtime_seconds(&metadata),
                    )
            }
        })
        .count()
}

/// The folders holding files a damaged record no longer lists as moved, so the
/// person can find them. Each is a folder apply made or chose.
pub fn unrecorded_move_folders(j: &Journal) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = unrecorded_entries(j)
        .filter_map(|e| e.to.parent().map(Path::to_path_buf))
        .collect();
    folders.sort();
    folders.dedup();
    folders
}

/// The origin folders corresponding to unrecorded moves in `j`.
pub fn unrecorded_move_origin_folders(j: &Journal) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = unrecorded_entries(j)
        .filter_map(|e| e.from.parent().map(Path::to_path_buf))
        .collect();
    folders.sort();
    folders.dedup();
    folders
}

/// Recorded `(from, to)` path pairs for entries that appear moved on disk
/// without a completed move frame in `j`.
pub fn unrecorded_move_pairs(j: &Journal) -> Vec<(PathBuf, PathBuf)> {
    unrecorded_entries(j)
        .map(|e| (e.from.clone(), e.to.clone()))
        .collect()
}

/// Whether every unrecorded move still has an absent origin, an intact
/// recorded origin folder, and matches what apply recorded at its destination,
/// making plain manual move-back safe.
pub fn unrecorded_moves_match_for_manual_restore(j: &Journal) -> bool {
    unrecorded_entries(j).all(|e| {
        e.from.symlink_metadata().is_err_and(|err| is_absent(&err))
            && e.from
                .parent()
                .is_some_and(|parent| validated_directory_matches(j, parent))
            && matches!(
                match_unrecorded_destination(j, e),
                Ok(UnrecordedDestination::Matches { .. })
            )
    })
}

/// Check the held item before either restoring or purging it. Inodes survive
/// renames and non-regular moves; only a cross-volume regular-file copy gets
/// its own inode and may round the mtime.
pub fn held_item_matches(entry: &Entry) -> io::Result<bool> {
    let md = crate::scan::observe_read("metadata", fs::symlink_metadata(&entry.to))?;
    let (size, mtime, inode, hash) = crate::journal::fingerprint_metadata(&entry.to, &md)?;
    Ok(size == entry.size
        && recovery_mtime_matches(&entry.to, entry.mtime_secs, mtime)
        && hash == entry.edge_hash
        && ((md.is_file() && entry.method != Method::Rename) || inode == entry.inode))
}

/// An unpublished stage is identified only for reporting. Its name cannot authorize deletion.
pub fn has_interrupted_stage(j: &Journal) -> bool {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        !stage_notice::for_journal(j).is_empty()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = j;
        false
    }
}

/// Whether a journal still needs undo, including unrecorded crash recovery.
///
/// A folder apply created counts as work while undo could still remove it:
/// recorded as created, still the same directory, and empty now. An undo
/// killed after its last file restore leaves exactly that state, and without
/// this a second undo said "nothing to undo" and never finished. A folder
/// that holds something, was replaced, or was never recorded as created is
/// not work: undo leaves it, so counting it would make undo unfinishable.
pub fn has_undo_work(j: &Journal, sealer: &dyn Sealer) -> bool {
    j.progress_tail_damaged
        || j.entries
            .iter()
            .any(|entry| entry.is_moved() || entry.state == EntryState::PartlyPurged)
        || open_entry_to_settle(j)
        || has_unreadable_destination(j)
        || unrecorded_moves(j) > 0
        || has_missing_open_move(j)
        || has_interrupted_stage(j)
        || j.entries
            .iter()
            .any(|entry| entry.method == Method::Tag && entry.state == EntryState::Planned)
        || has_folder_to_remove(j, sealer)
}

/// Whether the current journal still has moved or open entries referencing a
/// directory it created, so retry can still verify its identity.
fn created_directory_needed_by_self(j: &Journal, directory: &CreatedDirectory) -> bool {
    j.entries.iter().enumerate().any(|(i, entry)| {
        (entry.is_moved() || entry.state == EntryState::PartlyPurged || is_open_move(j, i, entry))
            && (entry.to.starts_with(&directory.path) || entry.from.starts_with(&directory.path))
    })
}

/// Whether undo would remove an empty folder this record's apply made.
pub fn has_folder_to_remove(j: &Journal, sealer: &dyn Sealer) -> bool {
    j.created_directories.iter().any(|directory| {
        created_directory_is_removable(j, directory)
            && !created_directory_needed_by_self(j, directory)
            && !created_directory_is_needed(j, directory, sealer)
    })
}

/// Whether undo may remove this folder: the journal records that apply
/// created it, it is still the same real directory (not a link or a
/// replacement), and nothing is in it. The journal's root is never removed.
fn created_directory_is_removable(j: &Journal, directory: &CreatedDirectory) -> bool {
    if directory.path == j.root {
        return false;
    }
    let Ok(metadata) = fs::symlink_metadata(&directory.path) else {
        return false;
    };
    #[cfg(unix)]
    let same_directory = {
        use std::os::unix::fs::MetadataExt;
        metadata.is_dir() && metadata.dev() == directory.device && metadata.ino() == directory.inode
    };
    #[cfg(not(unix))]
    // Without a stable directory identity, retaining the folder is safer
    // than claiming it still identifies as the operation-created object.
    let same_directory = {
        let _ = metadata;
        false
    };
    same_directory
        && fs::read_dir(&directory.path).is_ok_and(|mut entries| entries.next().is_none())
}

/// Resolve `path` to its canonical target, or canonicalize its deepest existing
/// ancestor and re-attach missing trailing components (e.g. across macOS `/var`
/// vs `/private/var` after a file or parent directory has been moved away).
fn canonicalize_or_ancestor(path: &Path) -> Option<PathBuf> {
    if let Ok(canon) = fs::canonicalize(path) {
        return Some(canon);
    }
    let mut current = path;
    let mut tail = Vec::new();
    while let Some(name) = current.file_name() {
        tail.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            break;
        };
        current = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        if let Ok(mut canon) = fs::canonicalize(current) {
            for part in tail.into_iter().rev() {
                canon.push(part);
            }
            return Some(canon);
        }
        if current == Path::new(".") {
            break;
        }
    }
    None
}

struct PathMatcher<'a> {
    path: &'a Path,
    canonical: Option<PathBuf>,
}

impl<'a> PathMatcher<'a> {
    fn new(path: &'a Path) -> Self {
        Self {
            path,
            canonical: canonicalize_or_ancestor(path),
        }
    }

    fn target_under_self(&self, target: &Path) -> bool {
        if target.starts_with(self.path)
            || self
                .canonical
                .as_deref()
                .is_some_and(|canon| target.starts_with(canon))
        {
            return true;
        }
        canonicalize_or_ancestor(target).is_some_and(|canon_target| {
            canon_target.starts_with(self.path)
                || self
                    .canonical
                    .as_deref()
                    .is_some_and(|canon| canon_target.starts_with(canon))
        })
    }

    fn self_under(&self, ancestor: &Path) -> bool {
        if self.path.starts_with(ancestor)
            || self
                .canonical
                .as_deref()
                .is_some_and(|canon| canon.starts_with(ancestor))
        {
            return true;
        }
        canonicalize_or_ancestor(ancestor).is_some_and(|canon_anc| {
            self.path.starts_with(&canon_anc)
                || self
                    .canonical
                    .as_deref()
                    .is_some_and(|canon| canon.starts_with(&canon_anc))
        })
    }

    fn same_path(&self, target: &Path) -> bool {
        if target == self.path
            || self
                .canonical
                .as_deref()
                .is_some_and(|canon| target == canon)
        {
            return true;
        }
        canonicalize_or_ancestor(target).is_some_and(|canon_target| {
            canon_target == self.path
                || self
                    .canonical
                    .as_deref()
                    .is_some_and(|canon| canon_target == canon)
        })
    }
}

/// Other live undo records that may still depend on directories remaining intact.
#[derive(Debug, Default)]
pub struct OtherLiveJournals {
    journals: Vec<Journal>,
    unreadable: bool,
}

impl OtherLiveJournals {
    /// Load every other live journal in the state store using the default
    /// `"directory_enumeration"` read-receipt category.
    pub fn load_excluding(tool: &str, id: &str, sealer: &dyn Sealer) -> Self {
        Self::load_excluding_as(tool, id, sealer, "directory_enumeration")
    }

    /// Load every other live journal in the state store, recording directory
    /// listings under `category`.
    pub fn load_excluding_as(
        tool: &str,
        id: &str,
        sealer: &dyn Sealer,
        category: &'static str,
    ) -> Self {
        let histories = match crate::journal::all_candidates_unordered_as(category) {
            Ok(histories) => histories,
            Err(crate::journal::JournalError::NotFound) => return Self::default(),
            Err(_) => {
                return Self {
                    journals: Vec::new(),
                    unreadable: true,
                };
            }
        };
        let mut loaded = Self::default();
        for (other_tool, candidate) in histories {
            if other_tool == tool && candidate.id == id {
                continue;
            }
            match candidate.load(&other_tool, sealer) {
                Ok(other) => {
                    if other.entries.iter().enumerate().any(|(i, entry)| {
                        entry.is_moved()
                            || entry.state == EntryState::PartlyPurged
                            || is_open_entry(&other, i, entry)
                    }) {
                        loaded.journals.push(other);
                    }
                }
                Err(_) => {
                    loaded.unreadable = true;
                }
            }
        }
        loaded
    }

    /// Whether the state store or any other candidate journal could not be read.
    pub fn has_unreadable(&self) -> bool {
        self.unreadable
    }

    /// Whether any loaded live journal (or an unreadable record) still depends on directory `path`.
    pub fn needs(&self, path: &Path, device: u64, inode: u64) -> bool {
        if self.unreadable {
            return true;
        }
        let matcher = PathMatcher::new(path);
        let path_absent = std::fs::symlink_metadata(path).is_err();
        let matches_recorded_dir = |target_path: &Path, target_id: (u64, u64)| {
            target_id == (device, inode)
                || (!matcher.same_path(target_path) && matcher.target_under_self(target_path))
                || (matcher.same_path(target_path) && path_absent)
        };
        self.journals.iter().any(|other| {
            other
                .validated_directories
                .iter()
                .any(|guard| matches_recorded_dir(&guard.path, (guard.device, guard.inode)))
                || other.created_directories.iter().any(|created| {
                    matches_recorded_dir(&created.path, (created.device, created.inode))
                })
                || other.entries.iter().enumerate().any(|(i, entry)| {
                    let inode_compatible = entry.inode == 0 || inode == 0 || entry.inode == inode;
                    (entry.is_moved()
                        || entry.state == EntryState::PartlyPurged
                        || is_open_entry(other, i, entry))
                        && ((entry.method != Method::Create
                            && ((!matcher.same_path(&entry.from)
                                && matcher.target_under_self(&entry.from))
                                || (matcher.same_path(&entry.from)
                                    && (inode_compatible || path_absent))
                                || (entry.tag.is_none()
                                    && !matcher.same_path(&entry.from)
                                    && matcher.self_under(&entry.from)
                                    && (path_absent
                                        || entry.state == crate::journal::EntryState::Planned))))
                            || matcher.target_under_self(&entry.to))
                })
                || (!crate::output::is_output_record(other)
                    && if matcher.same_path(&other.root) {
                        other
                            .validated_directories
                            .iter()
                            .find(|d| matcher.same_path(&d.path))
                            .is_none_or(|d| (d.device, d.inode) == (device, inode) || path_absent)
                    } else {
                        matcher.target_under_self(&other.root)
                    })
        })
    }

    /// Whether any loaded live journal (or an unreadable record) still depends on file `path`.
    pub fn needs_file(&self, path: &Path, device: Option<u64>, inode: Option<u64>) -> bool {
        if self.unreadable {
            return true;
        }
        let matcher = PathMatcher::new(path);
        let inode_compatible = |entry: &Entry| match inode.filter(|&ino| ino != 0) {
            Some(ino) if entry.inode != 0 => entry.inode == ino,
            _ => true,
        };
        let target_matches_identity = |target: &Path| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let (Some(dev), Some(ino)) = (device, inode.filter(|&ino| ino != 0)) else {
                    return false;
                };
                fs::symlink_metadata(target)
                    .is_ok_and(|meta| meta.dev() == dev && meta.ino() == ino)
            }
            #[cfg(not(unix))]
            {
                let _ = (target, device, inode);
                false
            }
        };
        self.journals.iter().any(|other| {
            other.entries.iter().enumerate().any(|(i, entry)| {
                entry.method != Method::Create
                    && (entry.is_moved()
                        || entry.state == EntryState::PartlyPurged
                        || is_open_entry(other, i, entry))
                    && ((matcher.same_path(&entry.from) && inode_compatible(entry))
                        || (matcher.same_path(&entry.to)
                            && (entry.method == Method::CopyUnlink || inode_compatible(entry)))
                        || (entry.tag.is_none()
                            && !matcher.same_path(&entry.from)
                            && matcher.self_under(&entry.from)
                            && (fs::symlink_metadata(path).is_err()
                                || entry.state == EntryState::Planned))
                        || target_matches_identity(&entry.to))
            })
        })
    }
}

/// Retain directories needed by another live or unreadable operation.
pub fn directory_needed_by_other_journals(
    exclude_tool: &str,
    exclude_id: &str,
    path: &Path,
    device: u64,
    inode: u64,
    sealer: &dyn Sealer,
    category: &'static str,
) -> bool {
    OtherLiveJournals::load_excluding_as(exclude_tool, exclude_id, sealer, category)
        .needs(path, device, inode)
}

/// Retain created files needed by another live or unreadable operation.
pub fn file_needed_by_other_journals(
    exclude_tool: &str,
    exclude_id: &str,
    path: &Path,
    device: Option<u64>,
    inode: Option<u64>,
    sealer: &dyn Sealer,
    category: &'static str,
) -> bool {
    OtherLiveJournals::load_excluding_as(exclude_tool, exclude_id, sealer, category)
        .needs_file(path, device, inode)
}

/// Retain directories needed by another live operation. Unreadable history
/// cannot establish that removing a directory is safe.
fn created_directory_is_needed(
    j: &Journal,
    directory: &CreatedDirectory,
    sealer: &dyn Sealer,
) -> bool {
    directory_needed_by_other_journals(
        &j.tool,
        &j.id,
        &directory.path,
        directory.device,
        directory.inode,
        sealer,
        "directory_enumeration",
    )
}

/// Select from newest-first journals, restoring a recorded owner before a
/// contending plan that would otherwise mistake its files for lost records.
/// This only changes order: undo's missing-record and fingerprint checks still
/// run unchanged. Every apparent unrecorded move must have a matching live
/// Moved record before we bypass the newest journal. Partial evidence, stale
/// records, different paths, and dependency cycles preserve the original order.
pub fn next_undo_journal(journals: &[Journal], sealer: &dyn Sealer) -> Option<usize> {
    let first = journals.iter().position(|j| has_undo_work(j, sealer))?;
    let mut current = first;
    let mut visited = HashSet::new();
    while visited.insert(current) {
        let j = &journals[current];
        let mut owners = Vec::new();
        for planned in j.entries.iter().filter(|e| {
            e.state == EntryState::Planned
                && e.to.symlink_metadata().is_ok()
                && e.from.symlink_metadata().is_err()
        }) {
            let owner = journals.iter().enumerate().find_map(|(index, other)| {
                if index == current || other.tool != j.tool || other.root != j.root {
                    return None;
                }
                other
                    .entries
                    .iter()
                    .any(|recorded| {
                        recorded.is_moved()
                            && recorded.from == planned.from
                            && recorded.to == planned.to
                            && recorded.size == planned.size
                            && recorded.mtime_secs == planned.mtime_secs
                            && recorded.edge_hash == planned.edge_hash
                            && recorded.inode == planned.inode
                            && held_item_matches(recorded).unwrap_or(false)
                    })
                    .then_some(index)
            });
            let Some(owner) = owner else {
                // A real missing record remains a refusal in the selected
                // journal. Do not silently route around damage.
                return Some(current);
            };
            owners.push(owner);
        }
        let Some(owner) = owners.into_iter().min() else {
            return Some(current);
        };
        current = owner;
    }
    // Conflicting histories are not sufficient evidence to reorder.
    Some(first)
}

pub fn undo(j: &mut Journal, sealer: &dyn Sealer) -> UndoReport {
    undo_with_progress(j, sealer, |_| {})
}

/// Reverse a journal and report each fully examined entry. Existing callers
/// that need no progress signal continue to use [`undo`].
pub fn undo_with_progress(
    j: &mut Journal,
    sealer: &dyn Sealer,
    mut progress: impl FnMut(Progress),
) -> UndoReport {
    undo_selected_with_progress(j, sealer, None, None, |event| {
        if event.phase == ProgressPhase::Advancing {
            progress(Progress {
                completed: event.completed,
                total: event.planned,
            });
        }
    })
}

/// Reverse a journal with structured progress: `completed` counts entries
/// fully examined and `journalled` the reversals made durable by this run.
pub fn undo_with_structured_progress(
    j: &mut Journal,
    sealer: &dyn Sealer,
    progress: impl FnMut(StructuredProgress),
) -> UndoReport {
    undo_selected_with_progress(j, sealer, None, None, progress)
}

/// [`undo`] with a fault hook that runs after an entry's folder checks and
/// immediately before its file is moved back. Production callers never use it.
#[doc(hidden)]
pub fn undo_with_faults_for_tests(
    j: &mut Journal,
    sealer: &dyn Sealer,
    before_move: FaultHook<'_>,
) -> UndoReport {
    undo_selected_with_progress(j, sealer, None, Some(before_move), |_| {})
}

/// Reverse one journal entry, preserving every other entry's durable state.
/// The index is the entry's stable position in the sealed journal, not a path.
/// Returns `Err(len)` when the requested index is outside the journal.
///
/// Like [`undo`], this verifies the recorded fingerprint before touching the
/// destination and persists the reversal before returning. The ordinary undo
/// progress stream already supports holes, so selective reversals remain
/// replayable alongside later whole-operation restores.
pub fn undo_entry(j: &mut Journal, index: usize, sealer: &dyn Sealer) -> Result<UndoReport, usize> {
    undo_entry_with_structured_progress(j, index, sealer, |_| {})
}

/// [`undo_entry`] with structured progress.
pub fn undo_entry_with_structured_progress(
    j: &mut Journal,
    index: usize,
    sealer: &dyn Sealer,
    progress: impl FnMut(StructuredProgress),
) -> Result<UndoReport, usize> {
    if index >= j.entries.len() {
        return Err(j.entries.len());
    }
    Ok(undo_selected_with_progress(
        j,
        sealer,
        Some(index),
        None,
        progress,
    ))
}

fn undo_selected_with_progress(
    j: &mut Journal,
    sealer: &dyn Sealer,
    selected: Option<usize>,
    mut before_move: Option<FaultHook<'_>>,
    mut progress: impl FnMut(StructuredProgress),
) -> UndoReport {
    let mut r = UndoReport::default();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let stages = stage_notice::for_journal(j);

    // Apply can be interrupted between moving the first open item and
    // appending its done frame.
    let first_open = first_open_entry(j);
    let has_later_unrecorded = first_open.is_some_and(|first| has_later_unrecorded_move(j, first));

    // How many entries say "not moved" while the file is sitting at the
    // destination anyway? Exactly one is the signature of a crash between a
    // move and its record, and recovery below handles it. More than one means
    // the journal lost records it should have had, and the filesystem is the
    // only thing that can say so -- the bytes cannot, since a file truncated
    // on a frame boundary is indistinguishable from one that stopped there.
    //
    // Refuse before touching anything. Restoring the reachable ones and
    // leaving the rest is the half-restore this check exists to prevent; it
    // was measured at 3 restored and 17 stranded with exit 0.
    let unrecorded = unrecorded_entries(j).count();
    if unrecorded > 1 {
        r.unrecorded_moves = unrecorded;
        progress(StructuredProgress {
            planned: 0,
            completed: 0,
            journalled: 0,
            phase: ProgressPhase::Error,
        });
        return r;
    }

    // Reverse order, so nested destinations empty before their parents.
    let total = selected.map_or(j.entries.len(), |_| 1);
    let mut event = StructuredProgress {
        planned: total,
        completed: 0,
        journalled: 0,
        phase: ProgressPhase::Planning,
    };
    progress(event);
    event.phase = ProgressPhase::Advancing;
    macro_rules! advance {
        () => {{
            event.completed += 1;
            progress(event);
        }};
    }
    // Open entries past the first, with a file at the destination, that this
    // pass left alone, and open entries missing from both origin and destination.
    let mut passed_over = Vec::new();
    let mut missing_open = Vec::new();
    for i in (0..j.entries.len()).rev() {
        // Settling the first open entry also retires the suffix, even
        // when this undo targets only that first entry.
        if (selected.is_none_or(|selected| selected == i) || selected == first_open)
            && let Some(err) = unreadable_open_destination(j, first_open, i, &j.entries[i])
        {
            r.error = Some(ApplyError::Io(err));
            break;
        }
        if selected == first_open
            && first_open.is_some_and(|first| i > first)
            && is_unrecorded_entry(j, i, &j.entries[i])
        {
            passed_over.push(i);
        }
        if selected.is_some_and(|selected| selected != i) {
            continue;
        }
        let e = j.entries[i].clone();
        if e.tag.is_some() {
            undo_tag_entry(j, i, &e, sealer, &mut r);
            if r.error.is_some() {
                break;
            }
            if e.state != EntryState::Reversed && j.entries[i].state == EntryState::Reversed {
                event.journalled += 1;
            }
            advance!();
            continue;
        }
        if !e.is_moved() {
            if e.state == EntryState::PartlyPurged {
                r.skipped_changed.push(e.to.clone());
                advance!();
                continue;
            }
            // Held, returned, and GC-purged entries have nothing at the
            // destination to put back and no recovery to infer.
            if matches!(
                e.state,
                EntryState::Held | EntryState::Returned | EntryState::Purged
            ) {
                advance!();
                continue;
            }
            // Only the successor entry gets recovery. Everything past it never
            // started, and no inference is applied there — which is what keeps
            // a user's own hard links out of reach.
            if e.state == EntryState::Reversed {
                // Undo already put this one back, on an earlier run that was
                // killed before it finished. Nothing to do, and crucially no
                // recovery inference either: the file is home and the journal
                // says so.
                r.already_reversed += 1;
                advance!();
                continue;
            }
            if Some(i) == first_open && !has_later_unrecorded && keep_both_names(&e) {
                // Even identical files or two links to one inode can be an
                // EEXIST collision, or a link another process made. The
                // journal authorizes neither removal.
                let from = crate::quoted_path(&e.from);
                let to = crate::quoted_path(&e.to);
                eprintln!(
                    "A copy may have been left at {to}. The original is still at {from}. If they match and you want to remove the copy, run rm -- {to}"
                );
                r.move_notices.push(MoveNotice {
                    index: i,
                    path: e.to.clone(),
                    message: "Possible interrupted copy. Both files were kept.".to_owned(),
                });
                // Retire only later entries still proven intact at their origins.
                j.entries[i].state = EntryState::Held;
                for later in &mut j.entries[i + 1..] {
                    if later.state == EntryState::Planned && stayed_at_origin(later) {
                        later.state = EntryState::Held;
                    }
                }
                if let Err(err) = j.save_sealed_keeping(sealer, &mut r.record_hold) {
                    r.error = Some(ApplyError::Journal(err));
                    break;
                }
                event.journalled += 1;
                advance!();
                continue;
            }
            // The run is on record as never starting this entry: nothing of
            // it to check or restore, wherever its folders have gone since.
            if j.metadata
                .stopped_before
                .is_some_and(|stopped| i >= stopped)
            {
                advance!();
                continue;
            }
            if let Some(parent) = e.from.parent()
                && !validated_directory_matches(j, parent)
                && (e.to.symlink_metadata().is_ok() || e.from.symlink_metadata().is_err())
            {
                r.error = Some(ApplyError::DestinationDirectoryChanged(
                    parent.to_path_buf(),
                ));
                break;
            }
            if Some(i) != first_open {
                // A file at this destination with its origin gone or replaced
                // reads as an unrecorded move, but only the first open entry
                // can be one. Leave it, and say so after this pass (unless
                // settling the first open entry retires it), so the undo does
                // not report success and leave the record to be chosen again.
                if is_unrecorded_entry(j, i, &e) {
                    passed_over.push(i);
                } else if is_missing_open_move(j, i, &e) {
                    missing_open.push(i);
                }
                advance!();
                continue;
            }
            // Set once undo knows where this entry's file is: `Some(true)`
            // when it moved the file back, `Some(false)` when the move never
            // took effect. The entry is then retired, below.
            let mut settled = None;
            let destination_present = e.to.symlink_metadata().is_ok();
            let origin_present = destination_present && e.from.symlink_metadata().is_ok();
            if destination_present && !origin_present {
                // Issue #14's shape: the move landed and the crash beat the
                // done record. The fingerprint must still match what apply
                // recorded, or this is not the file sweep moved.
                match match_unrecorded_destination(j, &e) {
                    Ok(UnrecordedDestination::Matches { recorded_inode }) => {
                        let source = match moved_source(j, &e.to, recorded_inode) {
                            Ok(source) => source,
                            Err(err) => {
                                r.error = Some(err);
                                break;
                            }
                        };
                        if let Some(parent) = e.from.parent() {
                            if !validated_directory_matches(j, parent) {
                                r.error = Some(ApplyError::DestinationDirectoryChanged(
                                    parent.to_path_buf(),
                                ));
                                break;
                            }
                            if let Err(err) = fs::create_dir_all(parent) {
                                r.error = Some(ApplyError::Io(err));
                                break;
                            }
                            if !validated_directory_matches(j, parent) {
                                r.error = Some(ApplyError::DestinationDirectoryChanged(
                                    parent.to_path_buf(),
                                ));
                                break;
                            }
                        }
                        if let Some(hook) = before_move.as_mut() {
                            hook(i, &e.from);
                        }
                        match move_back(j, i, &e, source) {
                            Ok(outcome) => {
                                outcome.report_notices(&mut r.move_notices, i, &e.from);
                                r.restored += 1;
                                settled = Some(true);
                            }
                            Err(err) => {
                                r.error = Some(err);
                                break;
                            }
                        }
                    }
                    Ok(UnrecordedDestination::Mismatch) => {
                        // Something is at the destination, but not the file
                        // apply recorded: leave it, and say so.
                        r.skipped_changed.push(e.to.clone());
                    }
                    Err(err) if is_absent(&err) => {
                        r.skipped_missing.push(e.to.clone());
                    }
                    Err(err) => {
                        r.error = Some(ApplyError::Io(io::Error::new(
                            err.kind(),
                            format!(
                                "cannot read {}, where a move may have left a file: {err}",
                                crate::quoted_path(&e.to)
                            ),
                        )));
                        break;
                    }
                }
            } else if destination_present {
                if !same_directory_entry(&e) && occupied_unrecorded_origin(&e) {
                    match match_unrecorded_destination(j, &e) {
                        Ok(UnrecordedDestination::Matches { .. }) => {
                            r.skipped_occupied.push(e.to.clone());
                            r.skipped_occupied_origins.push(e.from.clone());
                        }
                        Ok(UnrecordedDestination::Mismatch) => {
                            r.skipped_changed.push(e.to.clone());
                        }
                        Err(err) if is_absent(&err) => {}
                        Err(err) => {
                            r.error = Some(ApplyError::Io(io::Error::new(
                                err.kind(),
                                format!(
                                    "cannot read {}, where a move may have left a file: {err}",
                                    crate::quoted_path(&e.to)
                                ),
                            )));
                            break;
                        }
                    }
                }
            } else if !has_later_unrecorded && stayed_at_origin(&e) {
                // The move never took effect.
                settled = Some(false);
            }
            // Nothing settled because the destination could not be looked
            // at, though it could a moment ago: stop on it, not pass it by.
            if settled.is_none()
                && let Some(err) = unreadable_open_destination(j, first_open, i, &e)
            {
                r.error = Some(ApplyError::Io(err));
                break;
            }
            if settled.is_none() && is_missing_open_move(j, i, &e) {
                r.skipped_missing.push(e.to.clone());
            }
            // The file is home. Record that, and retire only later entries
            // still proven intact at their origins.
            if let Some(put_back) = settled {
                j.entries[i].state = if put_back {
                    EntryState::Reversed
                } else {
                    EntryState::Held
                };
                for later in &mut j.entries[i + 1..] {
                    if later.state == EntryState::Planned && stayed_at_origin(later) {
                        later.state = EntryState::Held;
                    }
                }
                if let Err(err) = j.save_sealed_keeping(sealer, &mut r.record_hold) {
                    r.error = Some(ApplyError::Journal(err));
                    break;
                }
                event.journalled += 1;
            }
            advance!();
            continue;
        }
        if let Some(parent) = e.from.parent()
            && !validated_directory_matches(j, parent)
            && (e.to.symlink_metadata().is_ok() || e.from.symlink_metadata().is_err())
        {
            r.error = Some(ApplyError::DestinationDirectoryChanged(
                parent.to_path_buf(),
            ));
            break;
        }
        // A destination that cannot be looked at is not one that is gone: the
        // moved file may still be there. Stop rather than write it off.
        let gone = match e.to.symlink_metadata() {
            Ok(_) => false,
            Err(err) if is_absent(&err) => true,
            Err(err) => {
                r.error = Some(ApplyError::Io(err));
                break;
            }
        };
        if gone {
            // The destination is gone and the entry still says Moved. That is
            // consistent with a killed undo having moved the file home in the
            // gap between the move and its record — but consistent is not
            // proof, and a review caught the first version of this treating it
            // as proof.
            //
            // Healing on absence alone can abandon a live file: if anything at
            // all sits at the origin, the entry gets written off and every
            // later run says nothing is left to undo while the file is still
            // at its destination. So the origin has to BE the file the journal
            // describes, checked the way the restore path checks a destination.
            //
            // Cross-device undo copies rather than renames and legitimately
            // acquires a new inode; same-volume renames still require the
            // recorded inode. Size, mtime and the edge hash survive either path.
            let is_the_file = e
                .from
                .symlink_metadata()
                .ok()
                .and_then(|md| {
                    crate::journal::fingerprint_metadata(&e.from, &md)
                        .ok()
                        .map(|fp| (md, fp))
                })
                .is_some_and(|(md, (size, mtime, inode, hash))| {
                    ((md.is_file() && e.method != Method::Rename) || inode == e.inode)
                        && size == e.size
                        && (recovery_mtime_matches(&e.from, e.mtime_secs, mtime)
                            || (e.method == Method::CopyUnlink
                                && e.to.parent().is_some_and(|dir| {
                                    recovery_mtime_matches(dir, e.mtime_secs, mtime)
                                })))
                        && hash == e.edge_hash
                });
            if is_the_file {
                j.entries[i].state = EntryState::Reversed;
                if let Err(err) = j.record_undone(i, sealer) {
                    r.error = Some(ApplyError::Journal(err));
                    break;
                }
                event.journalled += 1;
                r.reconciled.push(e.from.clone());
                advance!();
                continue;
            }
            r.skipped_missing.push(e.to.clone());
            advance!();
            continue;
        }
        match held_item_matches(&e) {
            Ok(true) => {}
            Ok(false) => {
                r.skipped_changed.push(e.to.clone());
                advance!();
                continue;
            }
            Err(err) if is_absent(&err) => {
                r.skipped_missing.push(e.to.clone());
                advance!();
                continue;
            }
            Err(err) => {
                r.error = Some(ApplyError::Io(io::Error::new(
                    err.kind(),
                    format!(
                        "cannot read {}, where a move left a file: {err}",
                        crate::quoted_path(&e.to)
                    ),
                )));
                break;
            }
        }
        if e.from.symlink_metadata().is_ok() {
            // Something is at the origin. A review talked me out of treating a
            // same-inode pair here as a half-move to collapse: at this point
            // the entry says the move COMPLETED, so both names existing is far
            // more likely a hard link the user made themselves than a crash,
            // and deleting one would remove a name they meant to have.
            //
            // The crash case leaves `done` false and is handled above. This
            // stays a refusal.
            r.skipped_occupied.push(e.to.clone());
            r.skipped_occupied_origins.push(e.from.clone());
            advance!();
            continue;
        }
        let recorded = (e.method == Method::Rename).then_some(e.inode);
        let source = match moved_source(j, &e.to, recorded) {
            Ok(source) => source,
            Err(err) => {
                r.error = Some(err);
                break;
            }
        };
        if let Some(parent) = e.from.parent() {
            if !validated_directory_matches(j, parent) {
                r.error = Some(ApplyError::DestinationDirectoryChanged(
                    parent.to_path_buf(),
                ));
                break;
            }
            if let Err(err) = fs::create_dir_all(parent) {
                r.error = Some(ApplyError::Io(err));
                break;
            }
            if !validated_directory_matches(j, parent) {
                r.error = Some(ApplyError::DestinationDirectoryChanged(
                    parent.to_path_buf(),
                ));
                break;
            }
        }
        if let Some(hook) = before_move.as_mut() {
            hook(i, &e.from);
        }
        match move_back(j, i, &e, source) {
            Ok(outcome) => {
                outcome.report_notices(&mut r.move_notices, i, &e.from);
                j.entries[i].state = EntryState::Reversed;
                r.restored += 1;
                // Persist it now, not at the end. Issue #7: a kill here used
                // to leave the journal claiming every entry was still at its
                // destination, so the next run walked them all again and the
                // count never converged.
                if let Err(err) = j.record_undone(i, sealer) {
                    r.error = Some(ApplyError::Journal(err));
                    break;
                }
                event.journalled += 1;
            }
            Err(err) => {
                r.error = Some(err);
                break;
            }
        }
        advance!();
    }
    for i in passed_over {
        if j.entries[i].state == EntryState::Planned {
            r.skipped_unrecorded.push(j.entries[i].to.clone());
        }
    }
    for i in missing_open {
        if j.entries[i].state == EntryState::Planned {
            r.skipped_missing.push(j.entries[i].to.clone());
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if !stages.is_empty() {
        let message = stages
            .iter()
            .map(|p| stage_notice::notice(p))
            .collect::<Vec<_>>()
            .join("\n");
        if r.error.is_none() {
            r.error = Some(ApplyError::Io(io::Error::other(format!(
                "{message}\nManual verification is required"
            ))));
        } else {
            eprintln!("{message}");
        }
    }
    event.phase = if r.error.is_some() {
        ProgressPhase::Error
    } else {
        ProgressPhase::Done
    };
    progress(event);

    // Remove only destination directories this operation recorded creating,
    // and only while the same real directory is still present and empty.
    let mut dirs = j.created_directories.clone();
    dirs.sort_by_key(|directory| std::cmp::Reverse(directory.path.components().count()));
    for directory in dirs {
        if created_directory_is_removable(j, &directory) {
            if created_directory_is_needed(j, &directory, sealer) {
                r.directories_left_for_journals += 1;
            } else if !created_directory_needed_by_self(j, &directory) {
                let _ = fs::remove_dir(&directory.path);
            }
        }
    }

    // Undo records were only ordered behind their moves; make them durable
    // once, so a finished undo survives a power cut.
    if let Err(error) = j.sync_progress()
        && r.error.is_none()
    {
        r.error = Some(ApplyError::Journal(error));
    }
    r
}

fn tag_file_identity(path: &Path) -> io::Result<(u64, i64, u64)> {
    let metadata = crate::scan::observe_read("metadata", fs::symlink_metadata(path))?;
    if !metadata.is_file() {
        return Err(io::Error::other("tag target is not a regular file"));
    }
    let mtime = crate::journal::mtime_seconds(&metadata);
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt;
        metadata.ino()
    };
    #[cfg(not(unix))]
    let inode = 0;
    Ok((metadata.len(), mtime, inode))
}

/// Put one file's previous tags back, only if its tags are still what apply
/// wrote.
///
/// A file whose tags were changed by someone else since is left alone and
/// reported: restoring would overwrite their change. Without a completed
/// write record, tags are retained because equal bytes do not prove ownership.
fn undo_tag_entry(
    j: &mut Journal,
    index: usize,
    entry: &Entry,
    sealer: &dyn Sealer,
    report: &mut UndoReport,
) {
    let change = entry
        .tag
        .as_ref()
        .expect("only tag entries are handled here");
    match entry.state {
        EntryState::Held | EntryState::Returned | EntryState::Purged | EntryState::PartlyPurged => {
            return;
        }
        EntryState::Reversed => {
            report.already_reversed += 1;
            return;
        }
        EntryState::Planned => {
            // Tags that still read as they did before were never written, so
            // there is nothing to leave behind. Anything else may be apply's
            // write: equal bytes cannot distinguish it from a later manual tag.
            if !crate::tags::read(&entry.from).is_ok_and(|now| now == change.previous) {
                report.skipped_changed.push(entry.from.clone());
            }
            j.entries[index].state = EntryState::Reversed;
            if let Err(error) = j.record_undone(index, sealer) {
                report.error = Some(ApplyError::Journal(error));
            }
            return;
        }
        _ => {}
    }
    // Zero identity fields identify older tag journals, which retain their
    // original byte-comparison behavior.
    if (entry.inode != 0 || entry.size != 0 || entry.mtime_secs != 0 || entry.edge_hash != 0)
        && !tag_file_identity(&entry.from)
            .is_ok_and(|identity| identity == (entry.size, entry.mtime_secs, entry.inode))
    {
        report.skipped_changed.push(entry.from.clone());
        return;
    }
    let current = match crate::tags::read(&entry.from) {
        Ok(current) => current,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            report.skipped_missing.push(entry.from.clone());
            return;
        }
        Err(_) => {
            report
                .tags_refused
                .push((entry.from.clone(), TagRefusal::Unreadable));
            return;
        }
    };
    if current.as_deref() == Some(change.written.as_slice()) {
        let restored = match &change.previous {
            Some(bytes) => crate::tags::write(&entry.from, bytes),
            None => crate::tags::remove(&entry.from),
        };
        if let Err(error) = restored {
            report.error = Some(ApplyError::Io(error));
            return;
        }
        let exact = crate::tags::read(&entry.from).is_ok_and(|now| now == change.previous);
        if !exact {
            report.error = Some(ApplyError::Io(io::Error::other(
                "the previous tags were written but did not read back as recorded",
            )));
            return;
        }
        j.entries[index].state = EntryState::Reversed;
        report.tags_restored += 1;
        if let Err(error) = j.record_undone(index, sealer) {
            report.error = Some(ApplyError::Journal(error));
        }
    } else if current == change.previous {
        // Nothing of apply's is there. For an entry apply recorded as done,
        // someone put the tags back already: agree with the disk. For the
        // in-flight entry, the write never landed.
        if entry.state == EntryState::Moved {
            j.entries[index].state = EntryState::Reversed;
            report.reconciled.push(entry.from.clone());
            if let Err(error) = j.record_undone(index, sealer) {
                report.error = Some(ApplyError::Journal(error));
            }
        }
    } else {
        report
            .tags_refused
            .push((entry.from.clone(), TagRefusal::Changed));
    }
}

/// The identity apply recorded for a folder before it moved anything.
fn validated_identity(journal: &Journal, path: &Path) -> Option<(u64, u64)> {
    journal
        .validated_directories
        .iter()
        .find(|directory| directory.path == path)
        .map(|directory| (directory.device, directory.inode))
}

/// The named refusal for a source that changed: its folder, or the item in it.
fn source_error(error: &io::Error, from: &Path) -> ApplyError {
    match source_change(error) {
        Some(SourceChanged::Item) => ApplyError::SourceItemChanged(from.to_path_buf()),
        _ => ApplyError::SourceDirectoryChanged(from.parent().unwrap_or(from).to_path_buf()),
    }
}

/// What undo holds a moved item to on its way back, taken after the item was
/// checked by path and before it moves. The folder it was moved into is held
/// to the identity apply recorded when it made that folder; a folder that
/// already existed is held to its identity now, as no earlier one is
/// recorded. A folder that is not a real folder now refuses. The item is held
/// to `recorded_inode`, the inode the journal recorded, when the move kept it
/// (a rename); a cross-disk copy has a new inode that the journal does not
/// hold, so that item is held to its identity now.
fn moved_source<'a>(
    journal: &'a Journal,
    moved: &'a Path,
    recorded_inode: Option<u64>,
) -> Result<SourceCheck<'a>, ApplyError> {
    let parent = moved.parent().unwrap_or(moved);
    let folder = journal
        .created_directories
        .iter()
        .find(|directory| directory.path == parent)
        .map(|directory| (directory.device, directory.inode))
        .or_else(|| directory_identity(parent))
        .ok_or_else(|| ApplyError::SourceDirectoryChanged(parent.to_path_buf()))?;
    let now = file_identity(moved);
    let item = match recorded_inode.filter(|inode| *inode != 0) {
        Some(inode) => match now {
            Some((device, current)) if current == inode => Some((device, inode)),
            _ => return Err(ApplyError::SourceItemChanged(moved.to_path_buf())),
        },
        None => now,
    };
    Ok(SourceCheck {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        operation: &journal.id,
        #[cfg(target_os = "linux")]
        permissions: linux::CopyPermissions::Restore(None),
        path: moved,
        folder: Some(folder),
        item,
    })
}

/// Move an entry's file back into the folder it came from, made into the
/// folder whose identity apply recorded, not into whatever its path leads to.
/// The file is taken from the folder `source` holds, not from whatever the
/// moved path leads to. A folder that is no longer the checked one, on either
/// side, is the named folder-changed refusal.
fn move_back(
    journal: &Journal,
    _index: usize,
    entry: &Entry,
    source: SourceCheck<'_>,
) -> Result<MoveOutcome, ApplyError> {
    let origin = entry
        .from
        .parent()
        .and_then(|parent| validated_identity(journal, parent));
    #[cfg(target_os = "linux")]
    let source = SourceCheck {
        permissions: linux::CopyPermissions::Restore(
            journal.metadata.original_modes.get(&_index).copied(),
        ),
        ..source
    };
    move_into_validated(source, &entry.from, origin).map_err(|error| {
        if is_folder_changed(&error) {
            ApplyError::DestinationDirectoryChanged(
                entry.from.parent().unwrap_or(&entry.from).to_path_buf(),
            )
        } else if source_change(&error).is_some() {
            source_error(&error, &entry.to)
        } else {
            ApplyError::Io(error)
        }
    })
}

fn validated_directory_matches(journal: &Journal, path: &Path) -> bool {
    journal
        .validated_directories
        .iter()
        .find(|directory| directory.path == path)
        .is_some_and(|directory| directory_matches(path, (directory.device, directory.inode)))
}

// The counter makes same-process collisions impossible (monotonic, never
// repeats). pid + nanos only make cross-process collisions astronomically
// unlikely. Not impossible: pid reuse after wraparound with a repeated or
// backward-stepping clock reading remains a theoretical residual risk.
fn journal_id(plan: &Plan) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in plan.root.to_string_lossy().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("{nanos}-{pid}-{n}-{h:x}")
}

/// Raw FFI into CoreFoundation, linked directly with no crates.io
/// dependency (same pattern as the `getuid`/`utimes` calls elsewhere in this
/// crate). Used only to ask macOS to normalize a string to NFC. See the
/// doc comment on `dedupe_key` above for why.
#[cfg(target_os = "macos")]
mod macos_unicode {
    use std::ffi::{CStr, c_void};
    use std::os::raw::{c_char, c_uchar};

    type CFIndex = isize;
    type CFStringRef = *const c_void;
    type CFMutableStringRef = *mut c_void;
    type CFAllocatorRef = *const c_void;
    type CFStringEncoding = u32;
    type CFStringNormalizationForm = i32;
    type Boolean = c_uchar;

    const K_CF_STRING_ENCODING_UTF8: CFStringEncoding = 0x0800_0100;
    const K_CF_STRING_NORMALIZATION_FORM_C: CFStringNormalizationForm = 2;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithBytes(
            alloc: CFAllocatorRef,
            bytes: *const c_uchar,
            num_bytes: CFIndex,
            encoding: CFStringEncoding,
            is_external_representation: Boolean,
        ) -> CFStringRef;
        fn CFStringCreateMutableCopy(
            alloc: CFAllocatorRef,
            max_length: CFIndex,
            the_string: CFStringRef,
        ) -> CFMutableStringRef;
        fn CFStringNormalize(the_string: CFMutableStringRef, the_form: CFStringNormalizationForm);
        fn CFStringGetLength(the_string: CFStringRef) -> CFIndex;
        fn CFStringGetMaximumSizeForEncoding(
            length: CFIndex,
            encoding: CFStringEncoding,
        ) -> CFIndex;
        fn CFStringGetCString(
            the_string: CFStringRef,
            buffer: *mut c_char,
            buffer_size: CFIndex,
            encoding: CFStringEncoding,
        ) -> Boolean;
        fn CFRelease(cf: *const c_void);
    }

    /// Returns `s` normalized to NFC via CoreFoundation, or `None` if any
    /// step of the FFI round-trip fails (caller falls back to un-normalized
    /// lowercasing, see `dedupe_key`).
    pub fn normalize_nfc(s: &str) -> Option<String> {
        // SAFETY: all CF calls below are given valid pointers of the type
        // each function expects, and every non-null CFTypeRef we create is
        // released exactly once on every path (including early returns).
        unsafe {
            let bytes = s.as_bytes();
            let immutable = CFStringCreateWithBytes(
                std::ptr::null(),
                bytes.as_ptr(),
                bytes.len() as CFIndex,
                K_CF_STRING_ENCODING_UTF8,
                0,
            );
            if immutable.is_null() {
                return None;
            }
            let mutable = CFStringCreateMutableCopy(std::ptr::null(), 0, immutable);
            CFRelease(immutable);
            if mutable.is_null() {
                return None;
            }

            CFStringNormalize(mutable, K_CF_STRING_NORMALIZATION_FORM_C);

            let len = CFStringGetLength(mutable as CFStringRef);
            let max_size = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
            if max_size <= 0 {
                CFRelease(mutable as *const c_void);
                return None;
            }
            // Allocate before the call, but note the release below is the only
            // one on this path: a review pointed out that allocating while
            // still holding `mutable` leaks it if the allocation unwinds.
            // try_reserve would be the belt-and-braces answer; keeping the
            // window to a single Vec::new is the cheap one.
            let mut buf: Vec<u8> = Vec::new();
            if buf.try_reserve_exact(max_size as usize).is_err() {
                CFRelease(mutable as *const c_void);
                return None;
            }
            buf.resize(max_size as usize, 0);
            let ok = CFStringGetCString(
                mutable as CFStringRef,
                buf.as_mut_ptr() as *mut c_char,
                max_size,
                K_CF_STRING_ENCODING_UTF8,
            );
            CFRelease(mutable as *const c_void);
            if ok == 0 {
                return None;
            }
            let cstr = CStr::from_ptr(buf.as_ptr() as *const c_char);
            Some(cstr.to_string_lossy().into_owned())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::normalize_nfc;

        #[test]
        fn nfd_cafe_normalizes_to_nfc_cafe() {
            let nfc_name = "caf\u{00e9}"; // single precomposed U+00E9
            let nfd_name = "cafe\u{0301}"; // e + combining acute U+0301
            assert_ne!(nfc_name.as_bytes(), nfd_name.as_bytes());
            assert_eq!(normalize_nfc(nfd_name).as_deref(), Some(nfc_name));
            assert_eq!(normalize_nfc(nfc_name).as_deref(), Some(nfc_name));
        }

        #[test]
        fn plain_ascii_round_trips() {
            assert_eq!(normalize_nfc("Report.pdf").as_deref(), Some("Report.pdf"));
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_unreadable_link_collision_is_uncertain() {
        use std::{ffi::OsStr, io};
        let leaf = OsStr::new("occupied");
        let error = super::hard_link_collision(
            io::Error::from_raw_os_error(17),
            leaf,
            (1, 2),
            Err(io::Error::from_raw_os_error(13)),
        );
        let detail = super::copy_left_details(&error).expect("the occupied path is reported");
        assert!(!detail.confirmed);
        assert_eq!(detail.leaf, leaf);
        assert_eq!(detail.cause.kind(), io::ErrorKind::AlreadyExists);
        assert!(!super::move_outcome_may_be_hidden(&detail.cause));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_same_inode_link_collision_is_uncertain() {
        use std::{ffi::OsStr, io};
        let leaf = OsStr::new("occupied");
        let error =
            super::hard_link_collision(io::Error::from_raw_os_error(17), leaf, (1, 2), Ok((1, 2)));
        let detail = super::copy_left_details(&error).expect("the occupied path is reported");
        assert!(!detail.confirmed);
        assert_eq!(detail.leaf, leaf);
        assert_eq!(detail.cause.kind(), io::ErrorKind::AlreadyExists);
        assert!(!super::move_outcome_may_be_hidden(&detail.cause));
    }

    #[test]
    fn a_copy_mismatch_is_told_apart_from_other_failures() {
        assert!(super::is_copy_mismatch(&std::io::Error::other(
            super::COPY_MISMATCH
        )));
        assert!(!super::is_copy_mismatch(&std::io::Error::other("other")));
        assert!(!super::is_copy_mismatch(
            &std::io::Error::from_raw_os_error(28)
        ));
    }

    /// A folder you may write into but not list (mode 0300) took a rename by
    /// path. The move into the opened folder must still accept it, so the
    /// folder is opened for search only, not for reading.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_move_into_a_write_only_folder_still_succeeds() {
        use std::os::unix::fs::PermissionsExt;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ =
                    fs::set_permissions(self.0.join("dropbox"), fs::Permissions::from_mode(0o700));
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!("etudes_write_only_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _cleanup = Cleanup(dir.clone());
        let dropbox = dir.join("dropbox");
        fs::create_dir_all(&dropbox).expect("folder");
        let source = dir.join("a.txt");
        fs::write(&source, b"payload").expect("write");
        fs::set_permissions(&dropbox, fs::Permissions::from_mode(0o300)).expect("chmod");
        let method = move_one_for_tests(&source, &dropbox.join("a.txt"));
        fs::set_permissions(&dropbox, fs::Permissions::from_mode(0o700)).expect("chmod back");
        assert!(matches!(method, Ok(Method::Rename)), "{method:?}");
        assert!(!source.exists());
        assert_eq!(fs::read(dropbox.join("a.txt")).expect("moved"), b"payload");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_unsupported_full_sync_is_known_by_its_number_whatever_its_kind() {
        // Some Rust releases give ENOTSUP (45) no kind of its own.
        for errno in [22, 25, at::ENOTSUP] {
            assert!(
                full_sync_unsupported(io::ErrorKind::Other, Some(errno)),
                "{errno}"
            );
        }
        assert!(!full_sync_unsupported(io::ErrorKind::Other, Some(5)));
        assert!(!full_sync_unsupported(io::ErrorKind::Other, None));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unsupported_full_sync_falls_back_and_preserves_the_fsync_error() {
        for errno in [22, 25, at::ENOTSUP] {
            let fallback = || Err(io::Error::from_raw_os_error(5));
            assert_eq!(
                full_sync_or_fsync(Err(io::Error::from_raw_os_error(errno)), fallback)
                    .unwrap_err()
                    .raw_os_error(),
                Some(5)
            );
        }
        assert!(
            full_sync_or_fsync(Err(io::Error::from_raw_os_error(5)), || panic!(
                "unexpected fallback"
            ))
            .is_err()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_unsupported_directory_sync_is_known_by_its_number_whatever_its_kind() {
        assert!(directory_sync_unsupported(
            io::ErrorKind::Other,
            Some(at::ENOTSUP)
        ));
        assert!(!directory_sync_unsupported(io::ErrorKind::Other, Some(5)));
        assert!(!directory_sync_unsupported(io::ErrorKind::Other, None));
    }

    #[test]
    fn an_unsupported_directory_sync_finishes_the_move() {
        for kind in [io::ErrorKind::InvalidInput, io::ErrorKind::Unsupported] {
            let outcome = finish_copy(Err(kind.into()), Method::CopyUnlink.into());
            assert_eq!(outcome.method, Method::CopyUnlink);
            assert!(outcome.notices.is_empty());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn killed_cross_volume_copy_leaves_only_a_partial_stage() {
        use std::os::unix::process::ExitStatusExt;
        if let Some(root) = std::env::var_os("ETUDE_PARTIAL_MAC_COPY") {
            use core::ffi::{c_char, c_int, c_void};
            unsafe extern "C" {
                fn copyfile_state_alloc() -> *mut c_void;
                fn copyfile_state_set(state: *mut c_void, flag: u32, value: *const c_void)
                -> c_int;
                fn raise(signal: c_int) -> c_int;
            }
            // Apple's copyfile(3) invokes COPYFILE_COPY_DATA / COPYFILE_PROGRESS
            // after a successful write. The parent checks the real partial bytes.
            // https://github.com/apple-oss-distributions/copyfile/blob/copyfile-224/copyfile.3
            extern "C" fn on_write(
                what: c_int,
                stage: c_int,
                _: *mut c_void,
                _: *const c_char,
                _: *const c_char,
                _: *mut c_void,
            ) -> c_int {
                if (what, stage) == (4, 4) {
                    unsafe { raise(9) };
                }
                0
            }
            let state = unsafe { copyfile_state_alloc() };
            assert!(!state.is_null());
            let block_size = 4096_u32;
            // COPYFILE_STATE_STATUS_CB takes the callback itself. COPYFILE_STATE_BSIZE
            // takes a uint32_t pointer. Both outlive fcopyfile in this child.
            // https://github.com/apple-oss-distributions/copyfile/blob/copyfile-224/copyfile.c#L4029-L4049
            assert_eq!(
                unsafe { copyfile_state_set(state, 6, on_write as *const c_void) },
                0
            );
            assert_eq!(
                unsafe { copyfile_state_set(state, 13, (&raw const block_size).cast()) },
                0
            );
            MAC_COPY_STATE.set(state);
            let root = PathBuf::from(root);
            move_into_validated_with(
                SourceCheck {
                    operation: "test-killed-move",
                    ..SourceCheck::unchecked(&root.join("from/item.dat"))
                },
                &root.join("to/item.dat"),
                None,
                exdev,
            )
            .unwrap();
            panic!("copy was not interrupted");
        }
        let m = FailedMove::new("killed-copy");
        let data = vec![0x5a; 1024 * 1024];
        fs::write(&m.source, &data).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "apply::tests::killed_cross_volume_copy_leaves_only_a_partial_stage",
            ])
            .env("ETUDE_JOURNAL_KEY", "34".repeat(32))
            .env("ETUDE_PARTIAL_MAC_COPY", &m.dir)
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(9));
        assert_eq!(fs::read(&m.source).unwrap(), data);
        assert_eq!(
            m.destination.symlink_metadata().unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let stages: Vec<_> = fs::read_dir(m.dir.join("to"))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(stages.len(), 1);
        assert!(
            stages[0]
                .file_name()
                .to_string_lossy()
                .starts_with(".etude-stage-")
        );
        let (device, inode) = file_identity(&m.dir.join("to")).unwrap();
        let journal = Journal {
            id: "test-killed-move".into(),
            created_directories: vec![CreatedDirectory {
                path: m.dir.join("to"),
                device,
                inode,
            }],
            ..Journal::default()
        };
        assert!(has_interrupted_stage(&journal));
        assert_eq!(stage_notice::for_journal(&journal), [stages[0].path()]);
        let partial = fs::read(stages[0].path()).unwrap();
        assert!(partial.starts_with(&data[..4096]));
        assert_ne!(partial, data);
    }

    /// A real process dies at the fallback seam, leaving the successor of a
    /// durable move under two names. Undo must still restore the durable move,
    /// and keeps both names of the cut-off one.
    #[cfg(unix)]
    #[test]
    fn killed_link_unlink_successor_recovers_one_copy() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::{Command, Stdio};

        struct TestSeal;
        impl Sealer for TestSeal {
            fn seal(&self, bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(bytes.to_vec())
            }
            fn open(&self, bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(bytes.to_vec())
            }
        }
        if let Ok(mode) = std::env::var("ETUDE_LINK_SEAM_CHILD") {
            let root = PathBuf::from(std::env::var_os("ETUDE_LINK_SEAM_ROOT").unwrap());
            if mode == "apply" {
                let scan = crate::scan::scan(
                    &root,
                    &crate::scan::ScanConfig {
                        grace: None,
                        ..Default::default()
                    },
                )
                .unwrap();
                let plan = Plan::with_groups(
                    &scan,
                    vec![crate::plan::Group {
                        name: "Collected".into(),
                        signal: crate::plan::Signal::Collected { count: 3 },
                        members: (0..3).map(|i| root.join(format!("file-{i}.txt"))).collect(),
                        accepted: true,
                    }],
                );
                let mut kill = |index: usize, destination: &Path| {
                    assert!(destination.is_file());
                    if index == 1 {
                        unsafe extern "C" {
                            fn kill(pid: i32, signal: i32) -> i32;
                        }
                        // SAFETY: sends SIGKILL to this disposable test process.
                        assert_eq!(unsafe { kill(std::process::id() as i32, 9) }, 0);
                        unreachable!("SIGKILL returned");
                    }
                };
                let _ = apply_with_faults_for_tests(
                    &plan,
                    "seamtest",
                    Some(&TestSeal),
                    ApplyFaults {
                        force_link_unlink: true,
                        after_hard_link: Some(&mut kill),
                        ..Default::default()
                    },
                );
                panic!("the link/unlink seam was not reached");
            }
            let mut journal = crate::journal::candidates_by_recency("seamtest")
                .unwrap()
                .remove(0)
                .load("seamtest", &TestSeal)
                .unwrap();
            assert_eq!(journal.entries[0].state, EntryState::Moved);
            assert_eq!(journal.entries[1].state, EntryState::Planned);
            assert_eq!(journal.entries[2].state, EntryState::Planned);
            assert!(!root.join("file-0.txt").exists());
            assert!(same_file(
                &root.join("file-1.txt"),
                &root.join("Collected/file-1.txt")
            ));
            assert!(!root.join("Collected/file-2.txt").exists());
            let report = undo(&mut journal, &TestSeal);
            assert!(report.error.is_none(), "{:?}", report.error);
            assert_eq!(report.restored, 1);
            // Two names for one file, but the journal cannot say this run
            // made the second (another process may have): both are kept and
            // the second is named.
            assert!(report.healed.is_empty());
            assert_eq!(report.move_notices[0].index, 1);
            assert!(root.join("Collected/file-1.txt").is_file());
            for i in 0..3 {
                assert_eq!(
                    fs::read(root.join(format!("file-{i}.txt"))).unwrap(),
                    format!("bytes-{i}").as_bytes()
                );
            }
            assert_eq!(fs::read_dir(&root).unwrap().count(), 4);
            // Undo settled the cut-off move: home again, so held.
            assert_eq!(journal.entries[1].state, EntryState::Held);
            let again = undo(&mut journal, &TestSeal);
            assert!(again.error.is_none());
            assert_eq!(again.restored, 0);
            assert!(again.healed.is_empty());
            return;
        }

        let output = Command::new("mktemp")
            .args(["-d", "-t", "etudes-link-seam.XXXXXX"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success());
        let fixture = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim())
            .canonicalize()
            .unwrap();
        let root = fixture.join("Desktop");
        fs::create_dir(&root).unwrap();
        for i in 0..3 {
            fs::write(root.join(format!("file-{i}.txt")), format!("bytes-{i}")).unwrap();
        }
        let key = Command::new("python3")
            .args(["-c", "import secrets;print(secrets.token_hex(32))"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(key.status.success());
        for mode in ["apply", "recover"] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "apply::tests::killed_link_unlink_successor_recovers_one_copy",
                    "--nocapture",
                ])
                .env("ETUDE_LINK_SEAM_CHILD", mode)
                .env("ETUDE_LINK_SEAM_ROOT", &root)
                .env("ETUDE_STATE_DIR", fixture.join("state"))
                .env(
                    "ETUDE_JOURNAL_KEY",
                    String::from_utf8(key.stdout.clone()).unwrap().trim(),
                )
                .stdin(Stdio::null())
                .output()
                .unwrap();
            if mode == "apply" {
                assert_eq!(
                    output.status.signal(),
                    Some(9),
                    "{}",
                    String::from_utf8_lossy(&output.stdout)
                );
            } else {
                assert!(
                    output.status.success(),
                    "{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        }
        fs::remove_dir_all(fixture).unwrap();
    }

    /// Two claims at once, because the fix for one could break the other.
    ///
    /// An io error must render what the OS said, not Rust's internal
    /// category: "uncategorized error" is what apply reported on an exFAT
    /// volume during issue #21, and it names nothing a user can act on or
    /// search for.
    ///
    /// And it must still not carry the path. `sweep --quiet` promising it
    /// never prints a filename, and the readme promising errors carry no
    /// paths without --explain, both depend on that -- so the test that
    /// proves the message got MORE informative also proves it did not get
    /// more revealing.
    /// Two different files on ONE volume are not the same file.
    ///
    /// Identity is device AND inode together, because either alone is
    /// ambiguous: every file on a volume shares its device, and inode numbers
    /// repeat across volumes. Undo asks this question before deleting one of
    /// two names it believes point at a single file, so a false yes deletes a
    /// file nobody asked it to touch.
    ///
    /// Mutation testing found the gap: accepting either half instead of both
    /// left the whole suite green.
    #[cfg(unix)]
    #[test]
    fn two_files_on_one_volume_are_not_the_same_file() {
        use super::same_file;
        let dir = std::env::temp_dir().join(format!("etudes-samefile-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let a = dir.join("a");
        let b = dir.join("b");
        fs::write(&a, b"a").expect("write a");
        fs::write(&b, b"b").expect("write b");

        assert!(
            !same_file(&a, &b),
            "two distinct files on the same volume were reported as one file"
        );
        assert!(same_file(&a, &a), "a file is not itself");

        // A hard link IS the same file: the true case must still hold, or the
        // test above could pass by always answering no.
        let link = dir.join("a-link");
        fs::hard_link(&a, &link).expect("hard link");
        assert!(
            same_file(&a, &link),
            "a hard link to a file was not recognised as that file"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_io_error_names_the_os_reason_without_naming_the_path() {
        let secret = std::path::Path::new("/nonexistent/TAX_RETURN_2024_SSN.pdf");
        let io_err = fs::metadata(secret).expect_err("this path must not exist");
        let rendered = format!("{}", ApplyError::Io(io_err));

        assert!(
            rendered.contains("os error"),
            "the OS's own reason must survive into the message, got: {rendered}"
        );
        assert!(
            !rendered.contains("TAX_RETURN"),
            "an error must never carry the path it failed on, got: {rendered}"
        );
    }

    /// The narrower, deterministic half of issue #20's claim: that
    /// copy_data_and_stat does not request COPYFILE_XATTR (1<<2) or
    /// COPYFILE_ACL (1<<0). A review asked for this, correctly noting that
    /// the OS-level AppleDouble behaviour itself is not something a unit
    /// test can pin down -- it depends on macOS's own provenance-tracking
    /// state for the calling process, verified only against a real exFAT
    /// volume in the stress scenarios. What a unit test CAN pin down, and
    /// should, is that this crate is not the one asking for xattrs or ACLs
    /// to be copied. If a later edit adds COPYFILE_XATTR back to "fix"
    /// something, this is what should turn red first.
    #[cfg(target_os = "macos")]
    #[test]
    fn copy_data_and_stat_does_not_request_xattr_or_acl() {
        // Binds to COPY_DATA_AND_STAT_FLAGS, the actual value the real
        // function passes to copyfile() -- not a redeclared local copy. A
        // review caught the first version of this test asserting against
        // its own constants of the same name, which could not have gone red
        // if the real call site changed. If a later edit adds
        // COPYFILE_XATTR back to COPY_DATA_AND_STAT_FLAGS to "fix"
        // something, this is what turns red first.
        assert_eq!(
            COPY_DATA_AND_STAT_FLAGS & COPYFILE_XATTR,
            0,
            "must not request COPYFILE_XATTR"
        );
        assert_eq!(
            COPY_DATA_AND_STAT_FLAGS & COPYFILE_ACL,
            0,
            "must not request COPYFILE_ACL"
        );
        assert_ne!(
            COPY_DATA_AND_STAT_FLAGS & COPYFILE_STAT,
            0,
            "must request COPYFILE_STAT (mtime)"
        );
        assert_ne!(
            COPY_DATA_AND_STAT_FLAGS & COPYFILE_DATA,
            0,
            "must request COPYFILE_DATA"
        );
        assert_ne!(
            COPY_DATA_AND_STAT_FLAGS & COPYFILE_EXCL,
            0,
            "must refuse an existing or normalization-equivalent destination"
        );
    }

    /// Force the production EXDEV branch while keeping the filesystem real.
    /// On APFS, NFC and NFD spellings resolve to the same destination entry;
    /// the exclusive copy must preserve both that entry and the source.
    #[cfg(target_os = "macos")]
    #[test]
    fn exdev_copy_fallback_refuses_nfd_collision_without_clobbering() {
        use std::os::unix::ffi::OsStrExt;

        let dir = std::env::temp_dir().join(format!("etudes_nfc_nfd_exdev_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let source_dir = dir.join("source-volume-entry");
        let destination_dir = dir.join("destination-directory");
        fs::create_dir_all(&source_dir).expect("source directory");
        fs::create_dir_all(&destination_dir).expect("destination directory");

        let nfc = "invoice_caf\u{00e9}.pdf";
        let nfd = "invoice_cafe\u{0301}.pdf";
        assert_ne!(nfc.as_bytes(), nfd.as_bytes());
        let source = source_dir.join(nfd);
        let destination = destination_dir.join(nfc);
        let equivalent_destination = destination_dir.join(nfd);
        fs::write(&source, b"source original\n").expect("write source");
        fs::write(&destination, b"destination original\n").expect("write destination");

        assert_ne!(
            destination.as_os_str().as_bytes(),
            equivalent_destination.as_os_str().as_bytes()
        );
        assert!(
            equivalent_destination.exists(),
            "test filesystem must resolve NFC/NFD names to one entry"
        );
        assert_eq!(
            fs::read(&equivalent_destination).expect("read equivalent destination"),
            b"destination original\n",
            "the alternate spelling must identify the pre-existing file"
        );

        // The device error is injected at the rename boundary. Everything
        // after it, including exclusive publication, is production code.
        let error = move_one_macos_with(&source, &destination, |_, _, _, _| {
            Err(io::Error::from_raw_os_error(18))
        })
        .expect_err("EXDEV fallback must refuse the existing destination");
        assert_eq!(error.raw_os_error(), Some(17), "expected EEXIST");
        assert_eq!(
            fs::read(&source).expect("source survives"),
            b"source original\n"
        );
        assert_eq!(
            fs::read(&destination).expect("destination survives"),
            b"destination original\n"
        );
        assert_eq!(
            fs::read_dir(&destination_dir)
                .expect("list destination directory")
                .count(),
            1,
            "the failed copy must not create a second entry"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    fn set_tag_for_test(path: &Path) {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        unsafe extern "C" {
            fn setxattr(
                path: *const core::ffi::c_char,
                name: *const core::ffi::c_char,
                value: *const core::ffi::c_void,
                size: usize,
                position: u32,
                options: i32,
            ) -> i32;
        }
        let path = CString::new(path.as_os_str().as_bytes()).expect("path has no NUL");
        // SAFETY: valid C strings and a byte slice that outlives the call.
        let rc = unsafe {
            setxattr(
                path.as_ptr(),
                c"com.apple.metadata:_kMDItemUserTags".as_ptr(),
                b"opaque".as_ptr().cast(),
                6,
                0,
                0,
            )
        };
        assert_eq!(rc, 0, "could not set the test tag");
    }

    /// The cross-volume copy is made into the folder that was opened, not
    /// through its path. Here the folder's path is swapped for a link to a
    /// folder outside after it was opened and before the copy: the copy must
    /// land in the original folder, with its data and mtime, and nothing may
    /// appear outside.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_cross_volume_copy_lands_in_the_opened_folder_when_its_path_is_swapped() {
        use std::os::unix::fs::symlink;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!("etudes_exdev_swap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _cleanup = Cleanup(dir.clone());
        let checked = dir.join("checked");
        let outside = dir.join("outside");
        let displaced = dir.join("displaced");
        fs::create_dir_all(&checked).expect("checked folder");
        fs::create_dir_all(&outside).expect("outside folder");
        let source = dir.join("source.dat");
        fs::write(&source, b"payload").expect("write");
        let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800);
        fs::File::options()
            .write(true)
            .open(&source)
            .and_then(|f| f.set_modified(past))
            .expect("set mtime");
        let destination = checked.join("moved.dat");

        let method = move_one_macos_with(&source, &destination, |_, _, _, _| {
            fs::rename(&checked, &displaced).expect("move the checked folder aside");
            symlink(&outside, &checked).expect("install outside link");
            Err(io::Error::from_raw_os_error(18))
        })
        .expect("the copy proceeds");

        assert_eq!(
            fs::read_dir(&outside).expect("list outside").count(),
            0,
            "the copy went through the swapped path"
        );
        assert_eq!(method, Method::CopyUnlink);
        let landed = displaced.join("moved.dat");
        assert_eq!(fs::read(&landed).expect("copy landed"), b"payload");
        assert_eq!(
            fs::metadata(&landed)
                .and_then(|m| m.modified())
                .expect("mtime"),
            past
        );
        assert!(!source.exists(), "the source was removed after the copy");
    }

    /// The cross-volume copy reads and removes the source through the folder
    /// that was opened and checked, not through its path. Here the source
    /// folder's path is swapped for a link to a folder outside, holding a file
    /// of the same name, after it was opened and before the copy: the copy must
    /// be of the checked item, the outside file must stay as it was, and the
    /// checked item must be the one removed. The link-then-unlink fallback,
    /// for a volume without `renameatx_np`, is held to the same.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_cross_volume_copy_reads_the_opened_source_folder_when_its_path_is_swapped() {
        source_folder_swapped_during_a_fallback(18, Method::CopyUnlink);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_link_fallback_takes_the_item_from_the_opened_source_folder_when_its_path_is_swapped() {
        source_folder_swapped_during_a_fallback(45, Method::Rename);
    }

    #[cfg(target_os = "macos")]
    fn source_folder_swapped_during_a_fallback(errno: i32, expected: Method) {
        use std::os::unix::fs::{MetadataExt, symlink};
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!(
            "etudes_fallback_source_swap_{errno}_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let _cleanup = Cleanup(dir.clone());
        let from_folder = dir.join("from");
        let outside = dir.join("outside");
        let displaced = dir.join("displaced");
        let to_folder = dir.join("to");
        for folder in [&from_folder, &outside, &to_folder] {
            fs::create_dir_all(folder).expect("folder");
        }
        let source = from_folder.join("item.dat");
        fs::write(&source, b"payload").expect("write");
        fs::write(outside.join("item.dat"), b"outside bytes").expect("write outside");
        let folder_md = fs::symlink_metadata(&from_folder).expect("lstat folder");
        let item_md = fs::symlink_metadata(&source).expect("lstat item");
        let check = SourceCheck {
            operation: "standalone",
            path: &source,
            folder: Some((folder_md.dev(), folder_md.ino())),
            item: Some((item_md.dev(), item_md.ino())),
        };

        let method =
            move_into_validated_with(check, &to_folder.join("item.dat"), None, |_, _, _, _| {
                fs::rename(&from_folder, &displaced).expect("move the source folder aside");
                symlink(&outside, &from_folder).expect("install outside link");
                Err(io::Error::from_raw_os_error(errno))
            })
            .expect("the fallback proceeds");

        assert_eq!(method.method, expected);
        assert_eq!(
            fs::read(to_folder.join("item.dat")).expect("item landed"),
            b"payload",
            "the item was taken through the swapped path"
        );
        assert_eq!(
            fs::read(outside.join("item.dat")).expect("outside file stays"),
            b"outside bytes"
        );
        assert!(
            !displaced.join("item.dat").exists(),
            "the checked item left its folder"
        );
    }

    /// Undo holds a renamed item to the inode the journal recorded, not to
    /// whatever is at the moved path when undo looks: a file put in its place
    /// after the fingerprint check is refused, and the recorded one is held.
    #[cfg(unix)]
    #[test]
    fn undo_holds_a_renamed_item_to_its_recorded_inode() {
        use std::os::unix::fs::MetadataExt;
        let dir = std::env::temp_dir().join(format!("etudes_moved_source_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let moved = dir.join("item.dat");
        fs::write(&moved, b"payload").expect("write");
        let now = fs::symlink_metadata(&moved).expect("lstat");
        let journal = Journal {
            id: "moved-source".into(),
            tool: "test".into(),
            root: dir.clone(),
            entries: Vec::new(),
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Default::default(),
        };
        let held = moved_source(&journal, &moved, Some(now.ino())).expect("the recorded item");
        assert_eq!(held.item, Some((now.dev(), now.ino())));
        let refused = moved_source(&journal, &moved, Some(now.ino() + 1))
            .expect_err("another inode must refuse");
        assert!(
            matches!(refused, ApplyError::SourceItemChanged(ref item) if *item == moved),
            "{refused:?}"
        );
        // A cross-disk copy has no recorded inode; the item as it is now.
        let copied = moved_source(&journal, &moved, None).expect("no recorded inode");
        assert_eq!(copied.item, Some((now.dev(), now.ino())));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A tagged item whose move would be cross-volume is refused by name,
    /// before anything is copied: the copy requests data and stat only, so
    /// the tag would be dropped. The source keeps its tag and the destination
    /// is never created.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_tagged_item_is_refused_before_a_cross_volume_copy() {
        let dir = std::env::temp_dir().join(format!("etudes_tag_exdev_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let source = dir.join("tagged.dat");
        let destination = dir.join("moved.dat");
        fs::write(&source, b"payload").expect("write");
        set_tag_for_test(&source);

        let error = move_one_macos_with(&source, &destination, |_, _, _, _| {
            Err(io::Error::from_raw_os_error(18))
        })
        .expect_err("a tagged item must not cross volumes");
        assert!(is_tagged_across_volumes(&error), "got {error}");
        assert!(
            !error.to_string().contains("tagged.dat"),
            "no path in {error}"
        );
        assert_eq!(fs::read(&source).expect("source survives"), b"payload");
        assert!(crate::scan::has_finder_tag(&source).unwrap(), "tag kept");
        assert!(!destination.exists(), "nothing was copied");

        // The same injected EXDEV on an untagged file still copies and
        // unlinks, so the refusal is about the tag and not the path.
        let plain = dir.join("plain.dat");
        let plain_destination = dir.join("plain-moved.dat");
        fs::write(&plain, b"payload").expect("write");
        let method = move_one_macos_with(&plain, &plain_destination, |_, _, _, _| {
            Err(io::Error::from_raw_os_error(18))
        })
        .expect("an untagged cross-volume move proceeds");
        assert_eq!(method, Method::CopyUnlink);
        assert!(!plain.exists() && plain_destination.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    /// A tag that arrives while the copy runs is caught before the source is
    /// unlinked: the copy is removed and the tagged source stays.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_tag_that_arrives_during_a_cross_volume_copy_keeps_the_source() {
        let dir =
            std::env::temp_dir().join(format!("etudes_tag_during_copy_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let source = dir.join("source.dat");
        let destination = dir.join("destination.dat");
        fs::write(&source, b"payload").expect("write");
        AFTER_COPY.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(set_tag_for_test));
        });
        let error = move_one_macos_with(&source, &destination, |_, _, _, _| {
            Err(io::Error::from_raw_os_error(18))
        })
        .expect_err("the late tag must stop the unlink");
        assert!(is_tagged_across_volumes(&error));
        assert_eq!(fs::read(&source).expect("source survives"), b"payload");
        assert!(crate::scan::has_finder_tag(&source).unwrap());
        assert!(!destination.exists(), "the copy was removed");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A source folder and a destination folder for one failed move, with
    /// write permission put back on both before they are removed.
    #[cfg(target_os = "macos")]
    struct FailedMove {
        dir: PathBuf,
        source: PathBuf,
        destination: PathBuf,
        parked: PathBuf,
    }

    #[cfg(target_os = "macos")]
    impl FailedMove {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("etudes_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("from")).expect("source folder");
            fs::create_dir_all(dir.join("to")).expect("destination folder");
            let source = dir.join("from/item.dat");
            fs::write(&source, b"payload").expect("write");
            Self {
                destination: dir.join("to/item.dat"),
                parked: dir.join("parked.dat"),
                source,
                dir,
            }
        }
        fn lock(&self, folder: &str) {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(self.dir.join(folder), fs::Permissions::from_mode(0o555))
                .expect("chmod");
        }
        fn destination_names(&self) -> usize {
            fs::read_dir(self.dir.join("to")).expect("list").count()
        }
    }

    #[cfg(target_os = "macos")]
    impl Drop for FailedMove {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            for folder in ["from", "to"] {
                let _ =
                    fs::set_permissions(self.dir.join(folder), fs::Permissions::from_mode(0o755));
            }
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[cfg(target_os = "macos")]
    fn exdev(
        _: &fs::File,
        _: &std::ffi::OsStr,
        _: &fs::File,
        _: &std::ffi::OsStr,
    ) -> io::Result<()> {
        Err(io::Error::from_raw_os_error(18))
    }

    #[cfg(target_os = "macos")]
    fn enotsup(
        _: &fs::File,
        _: &std::ffi::OsStr,
        _: &fs::File,
        _: &std::ffi::OsStr,
    ) -> io::Result<()> {
        Err(io::Error::from_raw_os_error(45))
    }

    /// A link that finds the source's own file at the destination (its
    /// earlier reply lost, or another process's link) keeps both names and
    /// says the second one was left; it does not take that name for a move.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_link_that_finds_its_own_file_keeps_both_names() {
        let m = FailedMove::new("link_replayed");
        fs::hard_link(&m.source, &m.destination).expect("the earlier link");
        let error = move_one_macos_with(&m.source, &m.destination, enotsup)
            .expect_err("a second name is not a move");
        assert_eq!(
            left_copy_path(&error, &m.destination),
            Some(m.destination.clone())
        );
        assert_eq!(fs::read(&m.source).expect("source kept"), b"payload");
        assert_eq!(
            fs::read(&m.destination).expect("second name kept"),
            b"payload"
        );
        // Another file at the destination is still a collision.
        let other = FailedMove::new("link_collides");
        fs::write(&other.destination, b"other").expect("another file");
        let error = move_one_macos_with(&other.source, &other.destination, enotsup)
            .expect_err("a taken name is refused");
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&other.source).expect("kept"), b"payload");
    }

    /// Only the rename or link that makes a move marks an error as a reply
    /// that may have been lost. The same errno from a look before the move,
    /// unmarked, is a refusal; a refusal errno is never marked.
    #[test]
    fn only_a_marked_lost_reply_leaves_a_move_open() {
        let eio = || io::Error::from_raw_os_error(5);
        assert!(!move_outcome_may_be_hidden(&eio()));
        assert!(!move_outcome_may_be_hidden(&io::Error::from(
            io::ErrorKind::TimedOut
        )));
        let marked = reply_may_be_lost(eio());
        assert!(move_outcome_may_be_hidden(&marked));
        assert_eq!(marked.to_string(), eio().to_string());
        let twice = reply_may_be_lost(marked);
        assert!(move_outcome_may_be_hidden(&twice));
        assert_eq!(twice.to_string(), eio().to_string(), "marked once");
        for refused in [2, 13, 17, 22, 30] {
            let error = reply_may_be_lost(io::Error::from_raw_os_error(refused));
            assert!(!move_outcome_may_be_hidden(&error), "{refused}");
            assert_eq!(error.raw_os_error(), Some(refused));
        }
    }

    /// The source is read again after the cross-volume copy lands. When that
    /// read fails, the copy is removed: the source still exists (here it was
    /// moved aside), so the copy was only a second copy.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_failed_source_read_after_a_cross_volume_copy_removes_the_copy() {
        let m = FailedMove::new("copy_source_read");
        let (source, parked) = (m.source.clone(), m.parked.clone());
        COPY_MADE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_| {
                fs::rename(&source, &parked).expect("move the source aside")
            }));
        });
        let error = move_one_macos_with(&m.source, &m.destination, exdev)
            .expect_err("the source read must fail");
        assert_eq!(error.raw_os_error(), Some(2), "{error}");
        assert!(!is_copy_left_behind(&error));
        assert_eq!(m.destination_names(), 0, "the copy was removed");
        assert_eq!(fs::read(&m.parked).expect("source kept"), b"payload");
    }

    /// The source's tag is read again before it is removed. When that read
    /// fails, the copy is removed and the source is kept.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_failed_tag_read_after_a_cross_volume_copy_removes_the_copy() {
        let m = FailedMove::new("copy_tag_read");
        let parked = m.parked.clone();
        AFTER_COPY.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |source: &Path| {
                fs::rename(source, &parked).expect("move the source aside")
            }));
        });
        let error = move_one_macos_with(&m.source, &m.destination, exdev)
            .expect_err("the tag read must fail");
        assert_eq!(error.raw_os_error(), Some(2), "{error}");
        assert!(!is_copy_left_behind(&error));
        assert_eq!(m.destination_names(), 0, "the copy was removed");
        assert_eq!(fs::read(&m.parked).expect("source kept"), b"payload");
    }

    /// The source's folder refuses the removal. The copy is removed, so the
    /// item is only where it started.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_failed_source_removal_after_a_cross_volume_copy_removes_the_copy() {
        let m = FailedMove::new("copy_source_removal");
        m.lock("from");
        let error = move_one_macos_with(&m.source, &m.destination, exdev)
            .expect_err("the source removal must fail");
        assert_eq!(error.raw_os_error(), Some(13), "{error}");
        assert!(!is_copy_left_behind(&error));
        assert_eq!(m.destination_names(), 0, "the copy was removed");
        assert_eq!(fs::read(&m.source).expect("source kept"), b"payload");
    }

    /// The same for the link-then-unlink fallback: the second name is removed.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_failed_source_removal_after_a_link_removes_the_link() {
        let m = FailedMove::new("link_source_removal");
        m.lock("from");
        let error = move_one_macos_with(&m.source, &m.destination, enotsup)
            .expect_err("the source removal must fail");
        assert_eq!(error.raw_os_error(), Some(13), "{error}");
        assert!(!is_copy_left_behind(&error));
        assert_eq!(m.destination_names(), 0, "the second name was removed");
        assert_eq!(fs::read(&m.source).expect("source kept"), b"payload");
    }

    /// When the copy cannot be removed either, the error says a copy was left,
    /// and keeps the original reason for the failure.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_copy_that_cannot_be_removed_is_reported() {
        let m = FailedMove::new("copy_left");
        m.lock("from");
        let to = m.dir.join("to");
        COPY_MADE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_| {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&to, fs::Permissions::from_mode(0o555)).expect("chmod")
            }));
        });
        let error = move_one_macos_with(&m.source, &m.destination, exdev)
            .expect_err("the source removal must fail");
        assert!(is_copy_left_behind(&error), "{error}");
        assert_eq!(without_copy_left(error).raw_os_error(), Some(13));
        assert_eq!(fs::read(&m.source).expect("source kept"), b"payload");
        assert_eq!(fs::read(&m.destination).expect("copy left"), b"payload");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unpublished_copy_reports_the_existing_stage_name() {
        let m = FailedMove::new("left-stage");
        let parent = m.destination.parent().unwrap();
        let folder = fs::File::open(parent).unwrap();
        let (name, _copy) =
            reserve_copy_stage(&folder, m.destination.file_name().unwrap(), "test").unwrap();
        let stage = parent.join(&name);
        let error = undo_copy(
            io::Error::other("copy interrupted"),
            false,
            &folder,
            &name,
            file_identity(&stage),
        );
        assert_eq!(left_copy_path(&error, &m.destination), Some(stage.clone()));
        assert!(stage.is_file());
        assert!(!m.destination.exists());
    }

    /// The rename publishing a stage lost its reply, and rollback found its
    /// own stage still there and removed it: the rename never took the
    /// stage, so the move is a refusal, not one left open.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_stage_rolled_back_clears_the_lost_reply() {
        let m = FailedMove::new("stage-rolled-back");
        let parent = m.destination.parent().unwrap();
        let folder = fs::File::open(parent).unwrap();
        let (name, _copy) =
            reserve_copy_stage(&folder, m.destination.file_name().unwrap(), "test").unwrap();
        let stage = parent.join(&name);
        let error = undo_copy(
            reply_may_be_lost(io::Error::from_raw_os_error(5)),
            true,
            &folder,
            &name,
            file_identity(&stage),
        );
        assert!(!is_copy_left_behind(&error), "{error}");
        assert!(!move_outcome_may_be_hidden(&error), "{error}");
        assert_eq!(error.raw_os_error(), Some(5));
        assert!(!stage.exists());

        // Still ours but kept (the source is gone, so the copy stays): the
        // copy is reported, and its cause is no longer a lost reply.
        let (name, _copy) =
            reserve_copy_stage(&folder, m.destination.file_name().unwrap(), "test").unwrap();
        let stage = parent.join(&name);
        let error = undo_copy(
            reply_may_be_lost(io::Error::from_raw_os_error(5)),
            false,
            &folder,
            &name,
            file_identity(&stage),
        );
        assert_eq!(left_copy_path(&error, &m.destination), Some(stage.clone()));
        assert!(!copy_left_cause(&error).is_some_and(move_outcome_may_be_hidden));
        assert!(stage.is_file());
    }

    /// A source deleted by someone else after the copy landed leaves the copy
    /// as the only one. It is kept, never removed, and reported.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_copy_is_kept_when_the_source_is_gone() {
        let m = FailedMove::new("copy_only_one");
        COPY_MADE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(|source: &Path| {
                fs::remove_file(source).expect("delete")
            }));
        });
        let error = move_one_macos_with(&m.source, &m.destination, exdev)
            .expect_err("the source read must fail");
        assert!(is_copy_left_behind(&error), "{error}");
        assert_eq!(fs::read(&m.destination).expect("copy kept"), b"payload");
    }

    /// `identity_at` reads the same device and inode that std reports, so
    /// the hand-declared `struct stat` layout is the real one.
    #[cfg(target_os = "macos")]
    #[test]
    fn identity_at_agrees_with_std() {
        use std::os::unix::fs::MetadataExt;
        let m = FailedMove::new("identity_at");
        let folder = fs::File::open(m.dir.join("from")).expect("open folder");
        let std = fs::symlink_metadata(&m.source).expect("lstat");
        assert_eq!(
            identity_at(&folder, std::ffi::OsStr::new("item.dat")).expect("fstatat"),
            (std.dev(), std.ino())
        );
        std::os::unix::fs::symlink("item.dat", m.dir.join("from/link")).expect("symlink");
        let link = fs::symlink_metadata(m.dir.join("from/link")).expect("lstat link");
        assert_eq!(
            identity_at(&folder, std::ffi::OsStr::new("link")).expect("fstatat link"),
            (link.dev(), link.ino()),
            "a link is not followed"
        );
    }

    /// The copy was replaced by someone else's file before the cleanup. That
    /// file is never removed or suggested for manual removal.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_replaced_copy_is_not_removed() {
        let m = FailedMove::new("copy_replaced");
        m.lock("from");
        let (destination, aside) = (m.destination.clone(), m.dir.join("to/aside.dat"));
        COPY_MADE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_| {
                fs::rename(&destination, &aside).expect("move the copy aside");
                fs::write(&destination, b"someone else's").expect("replace");
            }));
        });
        let error = move_one_macos_with(&m.source, &m.destination, exdev)
            .expect_err("the source removal must fail");
        assert!(!is_copy_left_behind(&error), "{error}");
        assert_eq!(fs::read(&m.destination).unwrap(), b"someone else's");
        assert_eq!(fs::read(&m.source).expect("source kept"), b"payload");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_cross_volume_copy_refuses_source_unlink_if_destination_vanished() {
        let m = FailedMove::new("copy_dst_vanished");
        let destination = m.destination.clone();
        AFTER_COPY.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_| {
                fs::remove_file(&destination).expect("remove published copy");
            }));
        });
        let error = move_one_macos_with(&m.source, &m.destination, exdev)
            .expect_err("a vanished published copy must stop source unlink");
        assert!(!is_copy_left_behind(&error), "{error}");
        assert_eq!(m.destination_names(), 0);
        assert_eq!(fs::read(&m.source).expect("source kept"), b"payload");
    }

    /// A tag that arrived during the copy, with the copy left behind, is not
    /// described as "left in place": the reason names only the original.
    #[test]
    fn a_left_copy_after_a_late_tag_does_not_say_left_in_place() {
        let reason = left_copy_reason(copy_left_behind(tagged_across_volumes(), "item".as_ref()));
        assert!(!reason.to_string().contains("left in place"), "{reason}");
        assert!(reason.to_string().contains("original was kept"), "{reason}");
        let plain = left_copy_reason(copy_left_behind(
            io::Error::from_raw_os_error(13),
            "item".as_ref(),
        ));
        assert_eq!(plain.raw_os_error(), Some(13));
    }

    /// Issue #20's contract: data and mtime survive, and nothing else is
    /// asked for. Same-device is enough to prove data, mtime and the
    /// no-clobber-required shape; the exFAT sidecar behaviour itself needs a
    /// real foreign filesystem and lives in
    /// stress/scenarios/60-cross-device-copy-and-mtime.sh (and the
    /// same-device fallback in
    /// stress/scenarios/60-exfat-same-device-rename-fallback.sh), which
    /// this module cannot build (macOS's hdiutil is a process, not a
    /// syscall this crate should be spawning from a unit test).
    #[cfg(target_os = "macos")]
    #[test]
    fn copy_data_and_stat_preserves_data_and_mtime() {
        let dir = std::env::temp_dir().join(format!("etudes_copyflags_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let from = dir.join("src.txt");
        let to = dir.join("dst.txt");
        fs::write(&from, b"hello").expect("write");

        // Backdate the source so "the destination just happened to get a
        // fresh timestamp" cannot pass this test by accident.
        let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800);
        let f = fs::File::open(&from).expect("open");
        f.set_modified(past).expect("set mtime");
        drop(f);

        let folder = fs::File::open(&dir).expect("open folder");
        drop(
            copy_data_and_stat(
                "test",
                &folder,
                from.file_name().unwrap(),
                &folder,
                to.file_name().unwrap(),
            )
            .expect("copy"),
        );

        assert_eq!(
            fs::read(&to).expect("read dst"),
            b"hello",
            "data must survive"
        );
        let dst_mtime = fs::metadata(&to)
            .expect("stat dst")
            .modified()
            .expect("mtime");
        assert_eq!(
            dst_mtime, past,
            "mtime must survive: undo's fingerprint check compares the \
             mtime recorded at plan time against the destination at undo \
             time, and a copy that resets it would make every cross-device \
             move look changed and never restore"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_probe_agrees_with_the_filesystem_it_is_asked_about() {
        // The first version of this test asserted the probe returns true,
        // because "the default macOS volume folds case". That is a property of
        // the machine it was written on. It failed on the ubuntu job. That is
        // precisely the bug this probe exists to fix, committed into the
        // test for that fix. Worth leaving the note.
        //
        // The property is not "folds" or "does not fold". It is that the probe
        // agrees with the filesystem in front of it, on whatever machine that
        // is.
        let dir = std::env::temp_dir().join(format!("etudes_case_probe_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");

        // Observe the truth independently, with different names than the probe
        // uses, so this is a second opinion rather than the same call twice.
        fs::write(dir.join("witness-lower"), b"").expect("write");
        let actually_folds = dir.join("WITNESS-LOWER").exists();
        fs::remove_file(dir.join("witness-lower")).expect("cleanup");

        assert_eq!(
            folds_case(&dir),
            actually_folds,
            "the probe disagreed with the filesystem it was asked about"
        );

        // And it must not leave its probe behind.
        let leftovers: Vec<_> = fs::read_dir(&dir).unwrap().flatten().collect();
        assert!(
            leftovers.is_empty(),
            "the probe left files behind: {:?}",
            leftovers.iter().map(|e| e.file_name()).collect::<Vec<_>>()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unwritable_directory_is_treated_as_folding() {
        // Cannot ask, so assume the answer that refuses more rather than the
        // one that might miss a real collision.
        assert!(
            folds_case(std::path::Path::new("/nonexistent-etudes-probe-dir")),
            "an unaskable directory must fall back to folding"
        );
    }
    use super::*;

    #[test]
    fn journal_id_is_unique_across_tight_loop() {
        // Tight loop finishes well under one second; under seconds+hash-only
        // ids this fails every time, proving the counter (not wall-clock luck).
        let plan = Plan::display_only(PathBuf::from("/tmp/journal_id_test_root"), Vec::new());
        const N: usize = 200;
        let mut ids = HashSet::with_capacity(N);
        for _ in 0..N {
            assert!(ids.insert(journal_id(&plan)));
        }
        assert_eq!(ids.len(), N);
    }

    #[cfg(unix)]
    #[test]
    fn create_destination_dirs_under_root_never_follows_intermediate_symlink() {
        let base = std::env::temp_dir().join(format!(
            "etude-mkdirat-nosym-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("root");
        let outside = base.join("outside");
        let inside = root.join("real");
        fs::create_dir_all(&inside).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link_out")).unwrap();
        std::os::unix::fs::symlink(&inside, root.join("link_in")).unwrap();

        let resolved_root = fs::canonicalize(&root).unwrap();
        let root_fd = pin_root_dir(&resolved_root).unwrap();
        let mut journal = Journal {
            id: "unit".into(),
            tool: "test".into(),
            root: resolved_root.clone(),
            entries: Vec::new(),
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Default::default(),
        };
        let mut created = HashMap::new();

        for rel in ["link_out/escaped", "link_in/nested"] {
            let err = create_destination_dirs_under_root(
                root_fd.as_raw_fd(),
                &resolved_root,
                rel,
                &mut journal,
                None,
                &mut created,
            )
            .expect_err("intermediate symlink must be refused by descriptor walk");
            assert!(
                matches!(err, ApplyError::StalePlan(ref e) if e.to_string().contains("destination must stay inside the plan root")),
                "{rel}: {err:?}"
            );
        }
        assert!(!outside.join("escaped").exists());
        assert!(!inside.join("nested").exists());

        // Direct path beneath real directory succeeds via pinned fd + mkdirat.
        create_destination_dirs_under_root(
            root_fd.as_raw_fd(),
            &resolved_root,
            "real/child/leaf",
            &mut journal,
            None,
            &mut created,
        )
        .expect("direct descriptor walk must create nested dirs");
        assert!(inside.join("child/leaf").is_dir());
        assert!(created.contains_key(&resolved_root.join("real/child")));
        assert!(created.contains_key(&resolved_root.join("real/child/leaf")));

        let _ = fs::remove_dir_all(&base);
    }
}
