//! The undo journal.
//!
//! # Encryption
//!
//! The journal is sealed by a [`Sealer`] supplied by the caller. `etude-core`
//! deliberately does not know how. Keeping the engine dependency-free makes
//! the no-network claim cheap to check. The cipher lives in `etude-keep` and
//! is injected here.
//!
//! There is no plaintext fallback. If sealing is unavailable the journal is not
//! written and the caller is told, because silently degrading to plaintext is
//! exactly the failure a privacy tool must not have.
//!
//! # Ordering
//!
//! The journal is written *before* the first move and each entry is marked
//! complete only after its move succeeds. A crash therefore leaves a journal
//! describing exactly what happened, never more.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
#[cfg(any(test, not(unix)))]
use std::time::UNIX_EPOCH;

/// How a file got to its destination. Undo reverses each differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// One same-device move. On macOS this is a single atomic renamex_np
    /// with RENAME_EXCL; on filesystems without it, link then unlink.
    /// Reversed the same way.
    Rename,
    /// copy → verify → unlink across devices. Reversed the same way.
    CopyUnlink,
    /// Finder tags added in place. Nothing moved: `from` and `to` are the same
    /// path, and the entry's [`TagChange`] says what to put back.
    Tag,
    /// Something the tool made that was not there before: a file unpack
    /// extracted, or an archive pack published. `from` is what it was made
    /// from and is never touched; `to` is the new item. Undo removes `to`,
    /// and only while it is still exactly what was made (see `output`).
    Create,
}

impl Method {
    fn tag(self) -> &'static str {
        match self {
            Method::Rename => "rename",
            Method::CopyUnlink => "copy",
            Method::Tag => "tag",
            Method::Create => "create",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        match s {
            "rename" => Some(Method::Rename),
            "copy" => Some(Method::CopyUnlink),
            "tag" => Some(Method::Tag),
            "create" => Some(Method::Create),
            _ => None,
        }
    }
}

/// What a tag-adding apply did to one file's tag attribute, as raw bytes.
///
/// `previous` is the attribute exactly as found (`None` when the file had
/// none) and is what undo puts back. `written` is the attribute exactly as
/// apply wrote it; undo acts only while the file still holds those bytes, so a
/// tag someone else changed in between is never overwritten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagChange {
    pub previous: Option<Vec<u8>>,
    pub written: Vec<u8>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok())
        .collect()
}

/// One recorded move, with the facts undo needs to verify before reversing.
#[derive(Debug, Clone)]
pub struct Entry {
    pub from: PathBuf,
    pub to: PathBuf,
    pub method: Method,
    /// Recorded at apply time, checked at undo time.
    pub size: u64,
    pub mtime_secs: i64,
    pub inode: u64,
    /// FNV-1a over the first and last 4 KiB. Change detection, **not**
    /// integrity. It defeats accident, not an adversary.
    pub edge_hash: u64,
    /// Where this entry stands. See [`EntryState`] — a bool used to carry
    /// three meanings and two of them shared a value.
    pub state: EntryState,
    /// Set only for a tag-adding entry ([`Method::Tag`]).
    pub tag: Option<TagChange>,
}

/// What has physically happened to one entry's file.
///
/// This was a `done: bool` until issue #7 needed undo to record its own
/// progress. Then `false` meant both "apply never moved this" and "undo
/// already moved it back" — the same value for opposite situations, and the
/// crash-recovery added for issue #5 reads the first not-yet-moved entry as
/// apply's crash point. With one bool, a resumed undo made that index mean
/// undo's progress boundary instead, and two correct features quietly
/// disagreed about what the field said.
///
/// On disk the base frame gains one value: `Reversed` writes `2` where
/// `Moved` writes `1` and `Planned` writes `0`. Journals written before this
/// only ever held 0 or 1 and load unchanged. An older binary reading a newer
/// journal tests `== "1"`, so it reads a 2 as not-moved — true, since the
/// file is at its origin; it loses only the knowledge that undo put it there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryState {
    /// Apply has not moved this file yet.
    Planned,
    /// Apply moved it. It is at the destination.
    Moved,
    /// Undo moved it back. It is at the origin, and undo is finished with it.
    Reversed,
    /// Apply left it where it was: it carried a Finder tag at move time, or
    /// would have crossed volumes and lost the tag. It never moved.
    Held,
    /// Apply moved it, found a tag that appeared during the move, and moved it
    /// straight back. It is at the origin and there is nothing to undo.
    Returned,
    /// Apply moved it, found a tag that appeared during the move, and could
    /// not move it back (the origin was occupied, or the return failed). It is
    /// at the destination, so undo treats it as moved.
    Stranded,
    /// Garbage collection permanently removed the held copy after its expiration.
    Purged,
    /// Garbage collection removed one or more files inside a held directory
    /// before hitting an error; surviving contents remain in holding.
    PartlyPurged,
}

impl Entry {
    /// Whether the file is at its destination. The old `done` bit, kept as a
    /// question rather than a field so the two not-at-destination cases stay
    /// distinguishable.
    #[must_use]
    pub fn is_moved(&self) -> bool {
        matches!(self.state, EntryState::Moved | EntryState::Stranded)
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct CreatedDirectory {
    pub path: PathBuf,
    pub device: u64,
    pub inode: u64,
}

/// A directory whose identity was validated before a journalled move.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ValidatedDirectory {
    pub path: PathBuf,
    pub device: u64,
    pub inode: u64,
}

#[derive(Debug, Default)]
pub struct Journal {
    pub id: String,
    /// Which tool wrote this. Journals are namespaced by tool because the
    /// etudes share one state directory: without it, `sweep undo` after a
    /// `stash` reverses the stash. Found the moment stash became real.
    pub tool: String,
    pub root: PathBuf,
    pub entries: Vec<Entry>,
    /// Destination directories this operation created, with their filesystem identity.
    pub created_directories: Vec<CreatedDirectory>,
    /// Directory identities captured before apply so undo can verify the
    /// folders it will move files back into. Older journals have no guards.
    pub validated_directories: Vec<ValidatedDirectory>,
    /// Set at load time when the progress records end mid-frame: a crash
    /// between a length prefix and its body leaves bytes describing a record
    /// that was never written. The frames before it are individually sealed
    /// and stay usable; this lets a caller say the tail was lost rather than
    /// imply the journal was whole.
    ///
    /// Not encoded: it describes the bytes that were on disk at load time,
    /// and `encode` writes a fresh base frame with no progress records.
    pub progress_tail_damaged: bool,
    /// Caller-supplied facts about the operation, sealed in the base frame.
    /// Journals written before this load with the default (nothing set).
    pub metadata: Metadata,
}

/// Optional facts recorded with an operation, inside the sealed base frame.
///
/// Each is one line of its own kind (`reason`, `expires`). Older readers skip
/// line kinds they do not know, so a journal carrying these still loads there,
/// and journals written before these existed load here with nothing set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Metadata {
    /// Why the caller made this operation, in their words. Bounded and free of
    /// control characters; see [`valid_reason`].
    pub reason: Option<String>,
    /// Unix seconds after which the caller agreed the held items may be
    /// purged by an explicit garbage collection. `None` means never.
    pub expires_at: Option<u64>,
    /// For entries a tool created ([`Method::Create`]): the SHA-256 of each
    /// one as it was made, and the device it is on. Empty for every other
    /// kind of record.
    pub created: Vec<CreatedDigest>,
    /// Original permissions by move index, before a mount can mask them.
    pub original_modes: std::collections::BTreeMap<usize, u32>,
    /// The index of the first entry an apply never started, written when it
    /// stopped with an error after moving something. Undo infers no
    /// unrecorded move at or after it: whatever sits at those destinations
    /// was put there by someone else.
    pub stopped_before: Option<usize>,
}

/// The whole-content identity of one created entry, by its index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedDigest {
    pub index: usize,
    /// SHA-256 of a regular file's bytes, or of a symlink's target text.
    pub sha256: [u8; 32],
    pub device: u64,
}

/// The longest reason accepted, in bytes.
pub const MAX_REASON_BYTES: usize = 256;

/// A reason must be non-empty after trimming, at most [`MAX_REASON_BYTES`]
/// bytes, and contain no control characters.
pub fn valid_reason(text: &str) -> Result<(), &'static str> {
    if text.trim().is_empty() {
        return Err("the reason is empty");
    }
    if text.len() > MAX_REASON_BYTES {
        return Err("the reason is longer than 256 bytes");
    }
    if text.chars().any(char::is_control) {
        return Err("the reason contains a control character");
    }
    Ok(())
}

/// Path-free, read-only counts for an operation status lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalState {
    /// No entries: the apply was refused before it moved anything.
    Refused,
    Completed,
    Interrupted,
    Reversed,
    PartlyReversed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalSummary {
    pub id: String,
    pub tool: String,
    pub state: JournalState,
    pub planned: usize,
    pub moved: usize,
    pub reversed: usize,
}

impl Journal {
    /// Summarize decrypted state without exposing paths or changing the journal.
    pub fn summary(&self) -> JournalSummary {
        let planned = self
            .entries
            .iter()
            .filter(|entry| entry.state == EntryState::Planned)
            .count();
        let moved = self.entries.iter().filter(|entry| entry.is_moved()).count();
        let reversed = self
            .entries
            .iter()
            .filter(|entry| entry.state == EntryState::Reversed)
            .count();
        let partly_purged = self
            .entries
            .iter()
            .filter(|entry| entry.state == EntryState::PartlyPurged)
            .count();
        // Entries that were planned and never moved have nothing to put
        // back. Once nothing is still moved and something was reversed, the
        // operation is reversed; "partly" means some entries are still moved.
        // The only records written with no entries are for an apply refused
        // before it moved anything (see `apply::record_refused_plan_with_id`
        // and the stale live-plan path). An apply with nothing to move
        // returns before it writes a journal at all.
        let state = if self.entries.is_empty() {
            JournalState::Refused
        } else if reversed > 0 && moved == 0 && partly_purged == 0 {
            JournalState::Reversed
        } else if reversed > 0 {
            JournalState::PartlyReversed
        } else if planned == 0 {
            JournalState::Completed
        } else {
            JournalState::Interrupted
        };
        JournalSummary {
            id: self.id.clone(),
            tool: self.tool.clone(),
            state,
            planned,
            moved,
            reversed,
        }
    }
}

/// Supplied by the caller so `etude-core` need not depend on a cipher.
pub trait Sealer {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str>;
    fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str>;
}

#[derive(Debug)]
pub enum JournalError {
    Io(io::Error),
    Malformed(&'static str),
    NotFound,
    Seal(&'static str),
    /// Two or more records carry the same modification time, so the order of
    /// those records is unknown. Every id that shares its time with another,
    /// sorted. Nothing decides which of them is newer.
    SameTime(Vec<String>),
    /// An entry named like a record is not a regular file: a folder, a link
    /// or something else. Its path. It cannot establish a place in history.
    NotARecordFile(PathBuf),
}

impl std::fmt::Display for JournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // The OS text, not the Rust category. See ApplyError::Io.
            JournalError::Io(e) => write!(f, "journal io: {e}"),
            JournalError::Malformed(w) => write!(f, "journal malformed: {w}"),
            JournalError::NotFound => write!(f, "no journal found"),
            JournalError::Seal(m) => write!(f, "journal seal: {m}"),
            JournalError::SameTime(ids) => {
                write!(
                    f,
                    "journal modification times are the same: {}",
                    ids.join(", ")
                )
            }
            JournalError::NotARecordFile(path) => {
                write!(f, "journal is not a regular file: {}", path.display())
            }
        }
    }
}

/// Where journals live.
///
/// - On macOS: `~/Library/Application Support/etudes` per Apple's
///   `FileManager.SearchPathDirectory.applicationSupportDirectory`
///   (`NSApplicationSupportDirectory` + `NSUserDomainMask`, developer.apple.com).
///   `XDG_STATE_HOME` is ignored on macOS (issue #23).
/// - On Linux: `$XDG_STATE_HOME/etudes`, defaulting to `$HOME/.local/state/etudes`
///   when `XDG_STATE_HOME` is unset, empty, or relative, per the XDG Base
///   Directory Specification v0.8
///   (<https://specifications.freedesktop.org/basedir/0.8/>). The spec places
///   persistent per-machine application state including "actions history" and
///   "undo history" under `$XDG_STATE_HOME` rather than `$XDG_DATA_HOME`.
///   If a prior Linux build left state at `~/Library/Application Support/etudes`
///   and the XDG location does not exist yet, that existing folder is kept so
///   undo history is never silently orphaned, and a one-time notice prints the
///   command to move it.
/// - On every platform, `ETUDE_STATE_DIR` overrides everything.
pub fn state_dir() -> Result<PathBuf, MissingStateFolder> {
    if let Some(dir) = std::env::var_os("ETUDE_STATE_DIR").filter(|dir| !dir.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    #[cfg(target_os = "linux")]
    {
        let xdg = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute());
        let Some(home) = home else {
            return xdg
                .map(|path| path.join("etudes"))
                .ok_or(MissingStateFolder);
        };
        let (chosen, legacy) = resolve_linux_state_dir(&home, xdg.as_deref());
        if let Some((old, new)) = legacy {
            static NOTICED: std::sync::Once = std::sync::Once::new();
            NOTICED.call_once(|| {
                eprintln!("{}", legacy_linux_state_notice(&old, &new));
            });
        }
        Ok(chosen)
    }
    #[cfg(not(target_os = "linux"))]
    {
        home.map(|p| p.join("Library/Application Support/etudes"))
            .ok_or(MissingStateFolder)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MissingStateFolder;

impl From<MissingStateFolder> for JournalError {
    fn from(error: MissingStateFolder) -> Self {
        Self::Io(error.into())
    }
}

impl std::fmt::Display for MissingStateFolder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "no state folder is configured. Set ETUDE_STATE_DIR to a folder for your undo records.",
        )
    }
}

impl std::error::Error for MissingStateFolder {}

impl From<MissingStateFolder> for io::Error {
    fn from(error: MissingStateFolder) -> Self {
        Self::new(io::ErrorKind::InvalidInput, error)
    }
}

/// Serialize state-folder updates. Local writers retain the released directory
/// lock. Linux NFS requires a writable regular file for the exclusive lock.
pub fn lock_state_folder(_path: &Path, folder: &fs::File) -> io::Result<fs::File> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        // https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/magic.h
        if crate::linux_iflags::fstatfs_type(folder.as_raw_fd())? == 0x6969 {
            return lock_state_file(_path);
        }
    }
    let lock = folder.try_clone()?;
    lock.lock()?;
    Ok(lock)
}

#[cfg(any(target_os = "linux", test))]
fn lock_state_file(directory: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    // Leave the name in place so every waiter locks the same inode.
    // https://man7.org/linux/man-pages/man2/flock.2.html
    // https://man7.org/linux/man-pages/man5/nfs.5.html
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(crate::open_flags::NOFOLLOW_NONBLOCK)
        .open(directory.join(".sweep-state.lock"))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("the state lock must be a regular file"));
    }
    file.lock()?;
    Ok(file)
}

/// Lock the record at `path` once it is free. A child process another test
/// starts shares this process's open files, and so their locks, until it
/// execs, so a lock can outlast its drop by that moment.
/// <https://man7.org/linux/man-pages/man2/flock.2.html>
#[cfg(test)]
pub(crate) fn lock_when_free(path: &Path) -> fs::File {
    for _ in 0..500 {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .expect("open the record");
        if file.try_lock().is_ok() {
            return file;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("{} stayed locked", path.display());
}

/// Hold the record file at `path` for a run that reads and rewrites it: an
/// exclusive `flock` on the file there, taken again on the new file when a
/// save replaced it while this run waited. `on_wait` runs once, before the
/// first wait. Never follows a link or opens a FIFO.
/// <https://man7.org/linux/man-pages/man2/flock.2.html>
pub fn hold_record_path(path: &Path, mut on_wait: impl FnMut()) -> io::Result<fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut waited = false;
    // Each turn follows one save by the other run, so a few are plenty.
    for _ in 0..100 {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(crate::open_flags::NOFOLLOW_NONBLOCK)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => {
                if !waited {
                    waited = true;
                    on_wait();
                }
                file.lock()?;
            }
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
        let held = file.metadata()?;
        let current = fs::symlink_metadata(path)?;
        if !held.is_file() || !current.is_file() {
            return Err(io::Error::other("the undo record is not a regular file"));
        }
        if (held.dev(), held.ino()) == (current.dev(), current.ino()) {
            return Ok(file);
        }
    }
    Err(io::Error::other("the undo record kept changing"))
}

/// Resolve the Linux state directory per the XDG Base Directory Specification
/// v0.8 (<https://specifications.freedesktop.org/basedir/0.8/>):
/// - `$XDG_STATE_HOME` is used only when set, non-empty, and an absolute path
///   ("All paths set in these environment variables must be absolute. If an
///   implementation encounters a relative path in any of these variables it
///   should consider the path invalid and ignore it.").
/// - Otherwise `$HOME/.local/state` is used.
/// - If the old Linux source-build path `$HOME/Library/Application Support/etudes`
///   exists and the XDG path does not, keep using the old path and return
///   `Some((old, new))` so the caller can tell the user once how to move it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn resolve_linux_state_dir(
    home: &Path,
    xdg_state_home: Option<&Path>,
) -> (PathBuf, Option<(PathBuf, PathBuf)>) {
    let base = xdg_state_home
        .filter(|v| v.is_absolute())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/state"));
    let xdg = base.join("etudes");
    let legacy = home.join("Library/Application Support/etudes");
    if legacy != xdg && !xdg.exists() && legacy.exists() {
        (legacy.clone(), Some((legacy, xdg)))
    } else {
        (xdg, None)
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn shell_quote_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    format!("'{}'", text.replace('\'', "'\\''"))
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn legacy_linux_state_notice(old: &Path, new: &Path) -> String {
    let parent = new.parent().unwrap_or(new);
    format!(
        "etudes: using existing state folder {} (Linux default is now {}).\n\
         \x20       To move it: mkdir -p -- {} && mv -- {} {}",
        old.display(),
        new.display(),
        shell_quote_path(parent),
        shell_quote_path(old),
        shell_quote_path(new),
    )
}

/// Where journals lived on macOS before issue #23. Only ever read by
/// `migrate_legacy_state_dir`, and only to move what is there forward once.
#[cfg(not(target_os = "linux"))]
fn legacy_state_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(".local/state/etudes"))
}

/// One-time macOS migration from the old XDG-style location to Application
/// Support (issue #23). On Linux, `~/.local/state/etudes` is the standard XDG
/// location and any prior `~/Library/Application Support/etudes` folder is
/// kept in place by `state_dir()` with a one-time notice instead of being
/// moved automatically (which could fail across mounts or mutate state during
/// read-only commands).
///
/// Only runs on macOS when nothing has already overridden `state_dir()`.
pub fn migrate_legacy_state_dir() {
    #[cfg(not(target_os = "linux"))]
    {
        if std::env::var_os("ETUDE_STATE_DIR").is_some() {
            return;
        }
        let Some(old) = legacy_state_dir() else {
            return;
        };
        let Ok(new) = state_dir() else { return };
        if new.exists() || !old.exists() {
            return;
        }
        if let Some(parent) = new.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::rename(&old, &new);
    }
}

fn esc(p: &Path) -> String {
    // Tabs and newlines are legal in filenames, so both must be escaped or the
    // line format is ambiguous. The fixture tree contains a tab on purpose.
    p.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
}

fn unesc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            Some(other) => out.push(other),
            None => break,
        }
    }
    out
}

/// Validate an exact batch selector before consulting state or constructing a path.
pub fn validate_id(id: &str) -> Result<(), JournalError> {
    if valid_journal_id(id) {
        Ok(())
    } else {
        Err(JournalError::Malformed("invalid journal id"))
    }
}

/// Filename-safe legacy and current IDs; no separators, traversal or unbounded names.
pub fn valid_journal_id(id: &str) -> bool {
    valid_component(id, 128)
}

/// When a record was made, read from its id. Legacy ids hold no time, and the
/// file's modified time changes each time the record is saved.
pub fn creation_time(id: &str) -> Option<u128> {
    let parts: Vec<_> = id.split('-').collect();
    if !valid_journal_id(id)
        || parts
            .iter()
            .take(3)
            .any(|part| part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    if parts.len() != 4
        || parts[3].is_empty()
        || !parts[3].bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    parts[1].parse::<u32>().ok()?;
    parts[2].parse::<u64>().ok()?;
    parts[0].parse().ok()
}

fn valid_component(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// An existing journal opened once for a sequence of progress records.
/// Each call seals one frame, writes its prefix and body together, and syncs
/// before returning. Never buffer records across filesystem operations.
pub(crate) struct ProgressWriter<W = fs::File> {
    file: W,
}

pub(crate) trait DurableWrite: Write {
    fn sync_all(&mut self) -> io::Result<()>;

    /// Order everything written so far before anything written after, without
    /// forcing it to stable storage. Recovery needs order, not durability, per
    /// frame: records persist as an in-order prefix, so after a power cut
    /// every surviving move except the newest has its record. The newest move
    /// may lack one, or a record may persist without its move; undo
    /// reconciles both. A finished run is flushed once with `sync_all`.
    fn barrier(&mut self) -> io::Result<()> {
        self.sync_all()
    }
}

impl DurableWrite for fs::File {
    fn sync_all(&mut self) -> io::Result<()> {
        fs::File::sync_all(self)
    }

    /// `sync_all` is F_FULLFSYNC on macOS, which flushes the drive cache:
    /// about 4 ms per frame, measured at 10,000 files as most of a minute
    /// (issue #12). F_BARRIERFSYNC orders the same writes for about 0.5 ms.
    #[cfg(target_os = "macos")]
    fn barrier(&mut self) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        const F_BARRIERFSYNC: std::ffi::c_int = 85;
        unsafe extern "C" {
            fn fcntl(fd: std::ffi::c_int, cmd: std::ffi::c_int, ...) -> std::ffi::c_int;
        }
        #[cfg(test)]
        let refused = test_hooks::BARRIER_REFUSED.get();
        #[cfg(not(test))]
        let refused = false;
        if !refused && unsafe { fcntl(self.as_raw_fd(), F_BARRIERFSYNC) } == 0 {
            return Ok(());
        }
        #[cfg(test)]
        test_hooks::BARRIER_FALLBACKS.set(test_hooks::BARRIER_FALLBACKS.get() + 1);
        // A filesystem without barriers (SMB, some FUSE mounts) refuses the
        // call. The full sync it falls back to is slower and still correct.
        fs::File::sync_all(self)
    }
}

impl<W: DurableWrite> ProgressWriter<W> {
    fn append(&mut self, payload: &[u8], sealer: &dyn Sealer) -> Result<(), JournalError> {
        let sealed = sealer.seal(payload).map_err(JournalError::Seal)?;
        let len = u32::try_from(sealed.len())
            .map_err(|_| JournalError::Malformed("progress record too large"))?;
        let mut frame = Vec::with_capacity(4 + sealed.len());
        frame.extend_from_slice(&len.to_le_bytes());
        frame.extend_from_slice(&sealed);
        self.file.write_all(&frame).map_err(JournalError::Io)?;
        // The base save already synced the directory entry. Each progress
        // frame must be ordered before the caller starts its next move.
        self.file.barrier().map_err(JournalError::Io)
    }

    /// Make every frame written so far durable. A run calls this once, before
    /// it reports success, so a finished run survives a power cut.
    pub(crate) fn finish(&mut self) -> Result<(), JournalError> {
        #[cfg(test)]
        test_hooks::FINISHES.set(test_hooks::FINISHES.get() + 1);
        self.file.sync_all().map_err(JournalError::Io)
    }

    pub(crate) fn record_done(
        &mut self,
        index: usize,
        method: Method,
        sealer: &dyn Sealer,
    ) -> Result<(), JournalError> {
        self.append(
            format!("done\t{index}\t{}\n", method.tag()).as_bytes(),
            sealer,
        )
    }
}

impl ProgressWriter<fs::File> {
    /// Append one complete progress frame, rolling back any partial trailing
    /// bytes if `write_all` fails (e.g. `EFBIG` under `RLIMIT_FSIZE` or `ENOSPC`)
    /// so the journal stays on a clean frame boundary.
    fn append_or_rollback(
        &mut self,
        payload: &[u8],
        sealer: &dyn Sealer,
    ) -> Result<(), JournalError> {
        let sealed = sealer.seal(payload).map_err(JournalError::Seal)?;
        let len = u32::try_from(sealed.len())
            .map_err(|_| JournalError::Malformed("progress record too large"))?;
        let mut frame = Vec::with_capacity(4 + sealed.len());
        frame.extend_from_slice(&len.to_le_bytes());
        frame.extend_from_slice(&sealed);
        let prev_len = self.file.metadata().map_err(JournalError::Io)?.len();
        if let Err(err) = self.file.write_all(&frame) {
            self.file.set_len(prev_len).map_err(JournalError::Io)?;
            return Err(JournalError::Io(err));
        }
        self.file.barrier().map_err(JournalError::Io)
    }
}

/// The progress writer of one apply. Every frame it, or any other writer,
/// added to the journal is made durable once when the run ends, whichever way
/// it ends: by [`RunWriter::finish`] on success, which reports a failed flush,
/// or on drop when an error return leaves the run early.
pub(crate) struct RunWriter<W: DurableWrite = fs::File> {
    writer: ProgressWriter<W>,
    finished: bool,
}

impl<W: DurableWrite> RunWriter<W> {
    pub(crate) fn record_done(
        &mut self,
        index: usize,
        method: Method,
        sealer: &dyn Sealer,
    ) -> Result<(), JournalError> {
        self.writer.record_done(index, method, sealer)
    }

    /// Flush the run once, before it reports success.
    pub(crate) fn finish(&mut self) -> Result<(), JournalError> {
        self.finished = true;
        self.writer.finish()
    }
}

impl RunWriter<fs::File> {
    /// A run writer appending through `file`, a descriptor for the record
    /// [`Journal::publish_for_apply`] published.
    pub(crate) fn new(file: fs::File) -> Self {
        RunWriter {
            writer: ProgressWriter { file },
            finished: false,
        }
    }
}

impl<W: DurableWrite> Drop for RunWriter<W> {
    fn drop(&mut self) {
        // An error return. The run already has an error to report; a failed
        // flush here cannot replace it.
        if !self.finished {
            let _ = self.writer.finish();
        }
    }
}

/// Test-only switches and counters for the journal's durable writes.
#[cfg(test)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) mod test_hooks {
    use std::cell::Cell;
    thread_local! {
        /// Make `F_BARRIERFSYNC` count as refused, as on a volume without it.
        pub(crate) static BARRIER_REFUSED: Cell<bool> = const { Cell::new(false) };
        /// How often a refused barrier fell back to a full sync.
        pub(crate) static BARRIER_FALLBACKS: Cell<usize> = const { Cell::new(0) };
        /// How often a writer made its frames durable with a full sync.
        pub(crate) static FINISHES: Cell<usize> = const { Cell::new(0) };
        /// How often a record was published without a lock.
        pub(crate) static UNLOCKED_PUBLISHES: Cell<usize> = const { Cell::new(0) };
        /// Make the next removal of a refused record fail, as in a folder
        /// that no longer allows its entries to change.
        pub(crate) static REMOVAL_FAILS: Cell<bool> = const { Cell::new(false) };
    }
}

/// Mark every entry still planned in this run's record as held, appending
/// through `held`, the open descriptor this run still holds. For a record
/// that could be neither rewritten nor removed: the name may be fixed in
/// place, but the open file still takes frames. A held entry tells undo the
/// item never left, so it cannot move back a file another run moved there.
/// Nothing has moved, so the planned entries follow the done-and-held
/// prefix in order, as held frames must.
pub(crate) fn retire_planned_through(
    tool: &str,
    id: &str,
    sealer: &dyn Sealer,
    held: &fs::File,
) -> Result<(), JournalError> {
    let journal = load_for_append(tool, id, sealer, held)?;
    let mut writer = ProgressWriter {
        file: held.try_clone().map_err(JournalError::Io)?,
    };
    for (index, entry) in journal.entries.iter().enumerate() {
        if entry.state == EntryState::Planned {
            writer.append(format!("held\t{index}\n").as_bytes(), sealer)?;
        }
    }
    writer.finish()
}

/// The length of a framed record up to the end of its last whole frame: the
/// base frame, then each progress frame whose length prefix and body are
/// both there. `None` if the base frame itself is cut short.
fn intact_frames_end(raw: &[u8]) -> Option<usize> {
    let frame_end = |offset: usize| {
        let prefix = raw.get(offset..offset + 4)?;
        let len = u32::from_le_bytes(prefix.try_into().ok()?) as usize;
        let end = offset.checked_add(4)?.checked_add(len)?;
        (end <= raw.len()).then_some(end)
    };
    let mut offset = frame_end(0)?;
    while let Some(end) = frame_end(offset) {
        offset = end;
    }
    Some(offset)
}

/// Record that this run stopped before entry `index`: no entry from there on
/// was started. Appended through the record this run holds, tried three
/// times; if the open file will not take it, the record is published again
/// with the stop in its base, under the same hold, also three times. The
/// error is the last one if neither worked.
///
/// `returned` is an item this run put back at its origin without recording
/// it; it is recorded first, so undo does not take a file put at its
/// destination since for this run's move. A stop is never put before an entry
/// the record already shows done or held: a frame can reach the file although
/// its write reported failure.
pub(crate) fn record_stopped_at(
    tool: &str,
    id: &str,
    sealer: &dyn Sealer,
    hold: &mut Option<fs::File>,
    index: usize,
    returned: Option<usize>,
) -> Result<(), JournalError> {
    let stop_in = |journal: &Journal| {
        let recorded = journal
            .entries
            .iter()
            .position(|entry| entry.state == EntryState::Planned)
            .unwrap_or(journal.entries.len());
        index.max(recorded)
    };
    let still_moved = |journal: &Journal| {
        returned.filter(|&at| {
            journal
                .entries
                .get(at)
                .is_some_and(|entry| entry.state == EntryState::Moved)
        })
    };
    let mut last = JournalError::Malformed("the record is not held");
    for _ in 0..3 {
        let Some(held) = hold.as_ref() else { break };
        let appended = load_for_append(tool, id, sealer, held).and_then(|journal| {
            let mut writer = ProgressWriter {
                file: held.try_clone().map_err(JournalError::Io)?,
            };
            if let Some(at) = still_moved(&journal) {
                writer.append(format!("returned\t{at}\n").as_bytes(), sealer)?;
            }
            let stop = stop_in(&journal);
            writer.append(format!("stopped\t{stop}\n").as_bytes(), sealer)?;
            writer.finish()
        });
        match appended {
            Ok(()) => return Ok(()),
            Err(error) => last = error,
        }
    }
    for _ in 0..3 {
        if hold.is_none() {
            break;
        }
        let rewritten = Journal::load_sealed_exact(tool, id, sealer).and_then(|mut journal| {
            if let Some(at) = still_moved(&journal) {
                journal.entries[at].state = EntryState::Returned;
            }
            journal.metadata.stopped_before = Some(stop_in(&journal));
            journal.save_sealed_keeping(sealer, hold)
        });
        match rewritten {
            Ok(()) => return Ok(()),
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// Load this run's own record to append to it through `held`. A frame cut
/// short at the end would swallow the frames written after it, so the
/// record is first cut back to its last whole frame. The name is this run's
/// while it holds the record, so the bytes read through it are the open
/// file's.
fn load_for_append(
    tool: &str,
    id: &str,
    sealer: &dyn Sealer,
    held: &fs::File,
) -> Result<Journal, JournalError> {
    let journal = Journal::load_sealed_exact(tool, id, sealer)?;
    if journal.progress_tail_damaged {
        let raw = fs::read(journal.path()?).map_err(JournalError::Io)?;
        let end = intact_frames_end(&raw).ok_or(JournalError::Malformed(
            "journal damaged: base record cut short",
        ))?;
        held.set_len(end as u64).map_err(JournalError::Io)?;
    }
    Ok(journal)
}

fn append_progress(
    journal: &Journal,
    payload: &[u8],
    sealer: &dyn Sealer,
) -> Result<(), JournalError> {
    journal.progress_writer()?.append(payload, sealer)
}

fn append_progress_clean(
    journal: &Journal,
    payload: &[u8],
    sealer: &dyn Sealer,
) -> Result<(), JournalError> {
    journal
        .progress_writer()?
        .append_or_rollback(payload, sealer)
}

impl Journal {
    fn path_in(&self, store: &Path) -> PathBuf {
        store.join(format!("{}-{}.journal", self.tool, self.id))
    }

    pub fn path(&self) -> Result<PathBuf, JournalError> {
        Ok(self.path_in(&state_dir()?))
    }

    /// Serialise. Line-oriented so a truncated write loses at most one entry.
    pub fn encode(&self) -> String {
        let mut s = String::new();
        // A stop older readers would skip, and then infer moves past it:
        // a header they refuse.
        if self.metadata.stopped_before.is_some() {
            s.push_str("sweep-journal 4\n");
            s.push_str(&format!("identity\t{}\t{}\n", self.tool, self.id));
        } else if self.entries.iter().any(|entry| {
            entry.method == Method::Tag
                || matches!(
                    entry.state,
                    EntryState::Held
                        | EntryState::Returned
                        | EntryState::Stranded
                        | EntryState::Purged
                        | EntryState::PartlyPurged
                )
        }) {
            s.push_str("sweep-journal 3\n");
            s.push_str(&format!("identity\t{}\t{}\n", self.tool, self.id));
        } else if matches!(self.tool.as_str(), "stash" | "unpack" | "pack") {
            s.push_str("sweep-journal 2\n");
            s.push_str(&format!("identity\t{}\t{}\n", self.tool, self.id));
        } else {
            s.push_str("sweep-journal 1\n");
        }
        s.push_str(&format!("root\t{}\n", esc(&self.root)));
        if let Some(reason) = &self.metadata.reason {
            s.push_str(&format!("reason\t{}\n", esc(Path::new(reason))));
        }
        if let Some(expires_at) = self.metadata.expires_at {
            s.push_str(&format!("expires\t{expires_at}\n"));
        }
        for (index, mode) in &self.metadata.original_modes {
            s.push_str(&format!("mode\t{index}\t{mode:o}\n"));
        }
        if let Some(index) = self.metadata.stopped_before {
            s.push_str(&format!("stopped\t{index}\n"));
        }
        for digest in &self.metadata.created {
            s.push_str(&format!(
                "digest\t{}\t{}\t{}\n",
                digest.index,
                hex(&digest.sha256),
                digest.device
            ));
        }
        for directory in &self.created_directories {
            s.push_str(&format!(
                "dir\t{}\t{}\t{}\n",
                esc(&directory.path),
                directory.device,
                directory.inode
            ));
        }
        for directory in &self.validated_directories {
            s.push_str(&format!(
                "guard\t{}\t{}\t{}\n",
                esc(&directory.path),
                directory.device,
                directory.inode
            ));
        }
        for (index, e) in self.entries.iter().enumerate() {
            s.push_str(&format!(
                "mv\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                esc(&e.from),
                esc(&e.to),
                e.method.tag(),
                e.size,
                e.mtime_secs.max(0),
                e.inode,
                e.edge_hash,
                match e.state {
                    EntryState::Planned => 0,
                    EntryState::Moved => 1,
                    // 2, so a reversal survives save_sealed. A review caught
                    // this encoding as 0 and reloading as Planned, which put
                    // an entry undo had already finished back in reach of
                    // apply's crash recovery — the exact collapse the three
                    // states exist to prevent.
                    //
                    // Readable by older binaries in the useful direction:
                    // their check is `== "1"`, so a 2 reads as not-moved, and
                    // the file really is at its origin. They lose only the
                    // knowledge that undo was what put it there.
                    EntryState::Reversed => 2,
                    // Written only if a journal that holds these states is
                    // saved whole. Apply records them as progress frames.
                    EntryState::Held => 3,
                    EntryState::Returned => 4,
                    EntryState::Stranded => 5,
                    EntryState::Purged => 6,
                    EntryState::PartlyPurged => 7,
                }
            ));
            // Tag entries append two fields. Journals without tag entries are
            // encoded exactly as before. Tag methods require header 3 so
            // readers without tag support refuse before reading entries.
            if let Some(change) = &e.tag {
                s.pop();
                s.push_str(&format!(
                    "\t{}\t{}\n",
                    change.previous.as_deref().map_or("-".to_string(), hex),
                    hex(&change.written)
                ));
            }
            if e.mtime_secs < 0 {
                s.push_str(&format!("mtime\t{index}\t{}\n", e.mtime_secs));
            }
        }
        s
    }

    pub fn decode(text: &str) -> Result<Journal, JournalError> {
        let mut j = Journal::default();
        let mut lines = text.lines();
        match lines.next() {
            Some("sweep-journal 1") => {}
            Some("sweep-journal 2" | "sweep-journal 3" | "sweep-journal 4") => {
                let fields: Vec<_> = lines
                    .next()
                    .ok_or(JournalError::Malformed("missing journal identity"))?
                    .split('\t')
                    .collect();
                if fields.len() != 3 || fields[0] != "identity" || !valid_component(fields[1], 64) {
                    return Err(JournalError::Malformed("invalid journal identity"));
                }
                validate_id(fields[2])?;
                j.tool = fields[1].to_string();
                j.id = fields[2].to_string();
            }
            _ => return Err(JournalError::Malformed("unsupported journal header")),
        }
        for line in lines {
            let f: Vec<&str> = line.split('\t').collect();
            match f.first().copied() {
                Some("root") => {
                    j.root = PathBuf::from(unesc(f.get(1).copied().unwrap_or_default()))
                }
                Some("reason") if f.len() == 2 => {
                    let reason = unesc(f[1]);
                    valid_reason(&reason).map_err(|_| JournalError::Malformed("reason"))?;
                    j.metadata.reason = Some(reason);
                }
                Some("expires") if f.len() == 2 => {
                    j.metadata.expires_at = Some(
                        f[1].parse()
                            .map_err(|_| JournalError::Malformed("expiry"))?,
                    );
                }
                Some("mtime") => {
                    let ["mtime", index, seconds] = f.as_slice() else {
                        return Err(JournalError::Malformed("signed mtime"));
                    };
                    let entry = index
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| j.entries.get_mut(i))
                        .filter(|e| e.mtime_secs == 0)
                        .ok_or(JournalError::Malformed("mtime index"))?;
                    entry.mtime_secs = seconds
                        .parse::<i64>()
                        .ok()
                        .filter(|s| *s < 0)
                        .ok_or(JournalError::Malformed("signed mtime"))?;
                }
                Some("stopped") if f.len() == 2 => {
                    j.metadata.stopped_before = Some(
                        f[1].parse()
                            .map_err(|_| JournalError::Malformed("stopped index"))?,
                    );
                }
                Some("mode") => {
                    let ["mode", index, mode] = f.as_slice() else {
                        return Err(JournalError::Malformed("original mode"));
                    };
                    let index = index
                        .parse()
                        .map_err(|_| JournalError::Malformed("mode index"))?;
                    let mode = u32::from_str_radix(mode, 8)
                        .ok()
                        .filter(|m| *m <= 0o7777)
                        .ok_or(JournalError::Malformed("original mode"))?;
                    if j.metadata.original_modes.insert(index, mode).is_some() {
                        return Err(JournalError::Malformed("duplicate mode"));
                    }
                }
                Some("digest") if f.len() == 4 => {
                    let sha256: [u8; 32] = unhex(f[2])
                        .and_then(|bytes| bytes.try_into().ok())
                        .ok_or(JournalError::Malformed("created digest"))?;
                    j.metadata.created.push(CreatedDigest {
                        index: f[1]
                            .parse()
                            .map_err(|_| JournalError::Malformed("created digest index"))?,
                        sha256,
                        device: f[3]
                            .parse()
                            .map_err(|_| JournalError::Malformed("created digest device"))?,
                    });
                }
                Some("dir") if f.len() == 4 => {
                    j.created_directories.push(CreatedDirectory {
                        path: PathBuf::from(unesc(f[1])),
                        device: f[2]
                            .parse()
                            .map_err(|_| JournalError::Malformed("directory device"))?,
                        inode: f[3]
                            .parse()
                            .map_err(|_| JournalError::Malformed("directory inode"))?,
                    });
                }
                Some("guard") if f.len() == 4 => {
                    j.validated_directories.push(ValidatedDirectory {
                        path: PathBuf::from(unesc(f[1])),
                        device: f[2]
                            .parse()
                            .map_err(|_| JournalError::Malformed("directory guard device"))?,
                        inode: f[3]
                            .parse()
                            .map_err(|_| JournalError::Malformed("directory guard inode"))?,
                    });
                }
                Some("mv") => {
                    if f.len() < 9 {
                        return Err(JournalError::Malformed("short mv record"));
                    }
                    let method =
                        Method::parse(f[3]).ok_or(JournalError::Malformed("unknown method"))?;
                    let tag = if method == Method::Tag {
                        if f.len() < 11 {
                            return Err(JournalError::Malformed("short tag record"));
                        }
                        Some(TagChange {
                            previous: if f[9] == "-" {
                                None
                            } else {
                                Some(unhex(f[9]).ok_or(JournalError::Malformed("tag bytes"))?)
                            },
                            written: unhex(f[10]).ok_or(JournalError::Malformed("tag bytes"))?,
                        })
                    } else {
                        None
                    };
                    j.entries.push(Entry {
                        tag,
                        from: PathBuf::from(unesc(f[1])),
                        to: PathBuf::from(unesc(f[2])),
                        method,
                        size: f[4].parse().map_err(|_| JournalError::Malformed("size"))?,
                        mtime_secs: f[5].parse().map_err(|_| JournalError::Malformed("mtime"))?,
                        inode: f[6].parse().map_err(|_| JournalError::Malformed("inode"))?,
                        edge_hash: f[7].parse().map_err(|_| JournalError::Malformed("hash"))?,
                        // 0 covers both Planned and Reversed: the file is at
                        // its origin either way, and which of the two is
                        // reconstructed from the progress frames below.
                        state: match f[8] {
                            "1" => EntryState::Moved,
                            "2" => EntryState::Reversed,
                            "3" => EntryState::Held,
                            "4" => EntryState::Returned,
                            "5" => EntryState::Stranded,
                            "6" => EntryState::Purged,
                            "7" => EntryState::PartlyPurged,
                            // Anything else is Planned. Journals written
                            // before this only ever wrote 0 or 1.
                            _ => EntryState::Planned,
                        },
                    });
                }
                _ => {}
            }
        }
        if j.metadata
            .stopped_before
            .is_some_and(|index| index > j.entries.len())
        {
            return Err(JournalError::Malformed("stopped index"));
        }
        Ok(j)
    }

    /// Persist, sealed. Written once before the first move (and whenever the
    /// caller wants a full rewrite). On disk the sealed blob is length-framed
    /// so [`Self::record_done`] can append progress frames to the same file.
    /// Rewriting the whole journal after every move was O(n²).
    pub fn save_sealed(&self, sealer: &dyn Sealer) -> Result<(), JournalError> {
        self.save_base(sealer, false).map(drop)
    }

    /// Rewrite the journal as [`Self::save_sealed`] does, but publish the new
    /// file already locked and return the locked descriptor. An undo that
    /// rewrites the record it holds must keep it held: its hold is a `flock`
    /// on the file it opened, and the rename publishes a different file at
    /// the path, which another undo could otherwise lock at once. A lock
    /// belongs to the open file description, so it stays with the file the
    /// old name no longer reaches (<https://man7.org/linux/man-pages/man2/flock.2.html>,
    /// <https://man7.org/linux/man-pages/man2/rename.2.html>). Keep the
    /// returned file open until the undo is finished.
    pub fn save_sealed_held(&self, sealer: &dyn Sealer) -> Result<fs::File, JournalError> {
        self.save_base(sealer, true)
    }

    /// [`Self::save_sealed_held`] for a caller that may already hold a
    /// rewrite: the new file is locked before it is published, and only then
    /// is the hold on the file it replaced let go, so the record at the path
    /// is never free. If nothing was published the old hold is kept; once the
    /// rename is done the new file is held even if syncing its folder fails.
    pub fn save_sealed_keeping(
        &self,
        sealer: &dyn Sealer,
        hold: &mut Option<fs::File>,
    ) -> Result<(), JournalError> {
        let (file, dir) = self.publish_base(sealer, true)?;
        *hold = Some(file);
        sync_dir(&dir)
    }

    /// Rewrite the record only if no other run holds it: take its lock without
    /// waiting, check it is still the file at the path, and publish the new
    /// file locked before letting go. A held record is left as it was and
    /// `Ok(false)` says so; the run holding it owns its contents now. A record
    /// that is not there is written as by [`Self::save_sealed`], and so is one
    /// on a volume that cannot lock, as before locks were taken.
    pub fn save_sealed_if_free(&self, sealer: &dyn Sealer) -> Result<bool, JournalError> {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let path = self.path()?;
        let current = match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(crate::open_flags::NOFOLLOW_NONBLOCK)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return self.save_sealed(sealer).map(|()| true);
            }
            Err(error) => return Err(JournalError::Io(error)),
        };
        match current.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Ok(false),
            Err(fs::TryLockError::Error(_)) => return self.save_sealed(sealer).map(|()| true),
        }
        let held = current.metadata().map_err(JournalError::Io)?;
        let now = fs::symlink_metadata(&path).map_err(JournalError::Io)?;
        if !held.is_file() || (held.dev(), held.ino()) != (now.dev(), now.ino()) {
            // Replaced since it was opened: another run wrote it.
            return Ok(false);
        }
        self.save_sealed_held(sealer).map(|_published| true)
    }

    /// Rewrite the record under `hold` when this run still holds it, as
    /// [`Self::save_sealed_keeping`]; with no hold, only if it is free, as
    /// [`Self::save_sealed_if_free`]. `Ok(false)`: another run held it, and
    /// it was left as it was.
    pub fn save_held_or_if_free(
        &self,
        sealer: &dyn Sealer,
        hold: &mut Option<fs::File>,
    ) -> Result<bool, JournalError> {
        if hold.is_some() {
            self.save_sealed_keeping(sealer, hold).map(|()| true)
        } else {
            self.save_sealed_if_free(sealer)
        }
    }

    /// Append one sealed "entry i finished via method" frame to the journal
    /// file. Apply walks entries in index order, so an in-order prefix of
    /// these frames is exactly the done-prefix of the entry list.
    pub fn record_done(
        &self,
        index: usize,
        method: Method,
        sealer: &dyn Sealer,
    ) -> Result<(), JournalError> {
        self.progress_writer()?.record_done(index, method, sealer)
    }

    /// Open only an existing base journal; never create a missing journal.
    /// The caller must drop this handle before replacing the journal by save.
    pub(crate) fn progress_writer(&self) -> Result<ProgressWriter, JournalError> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .append(true)
            .custom_flags(crate::open_flags::NOFOLLOW_NONBLOCK)
            .open(self.path()?)
            .map_err(JournalError::Io)?;
        if !file.metadata().map_err(JournalError::Io)?.is_file() {
            return Err(JournalError::Malformed("journal must be a regular file"));
        }
        Ok(ProgressWriter { file })
    }

    /// Publish the base for an apply run, already locked, and return the
    /// locked file and the folder still to be synced (see
    /// [`sync_record_folder`]). Apply takes the file into its hold before
    /// anything else can fail, so a run that fails after this point still
    /// ends with its record rewritten under that lock.
    pub(crate) fn publish_for_apply(
        &self,
        sealer: &dyn Sealer,
    ) -> Result<(fs::File, PathBuf), JournalError> {
        self.publish_base(sealer, true)
    }

    /// Make the progress frames appended by one-off writers durable. Undo calls
    /// this once when it finishes, as apply calls [`ProgressWriter::finish`].
    pub fn sync_progress(&self) -> Result<(), JournalError> {
        self.progress_writer()?.finish()
    }

    /// Verify the journal file can be opened in append mode without writing bytes
    /// (catches macOS `deny append` ACLs that still allow read/write opens).
    pub fn check_progress_appendable(&self) -> Result<(), JournalError> {
        self.progress_writer().map(|_| ())
    }

    /// Append one sealed "entry i was held and never moved" frame. It takes
    /// the place of a done frame in apply's in-order stream, so the stream of
    /// done frames stays a gap-free prefix.
    pub fn record_held(&self, index: usize, sealer: &dyn Sealer) -> Result<(), JournalError> {
        append_progress(self, format!("held\t{index}\n").as_bytes(), sealer)
    }

    /// Append one sealed "entry i was moved and straight back" frame. Written
    /// after the entry's done frame.
    pub fn record_returned(&self, index: usize, sealer: &dyn Sealer) -> Result<(), JournalError> {
        append_progress(self, format!("returned\t{index}\n").as_bytes(), sealer)
    }

    /// Append one sealed "entry i is tagged and could not be returned" frame.
    /// Written after the entry's done frame; the entry stays reversible.
    pub fn record_stranded(&self, index: usize, sealer: &dyn Sealer) -> Result<(), JournalError> {
        append_progress(self, format!("stranded\t{index}\n").as_bytes(), sealer)
    }

    /// Record a destination directory created by this apply operation.
    /// The no-follow identity lets undo remove only the same still-empty folder.
    pub fn record_created_dir(
        &mut self,
        path: &Path,
        device: u64,
        inode: u64,
        sealer: &dyn Sealer,
    ) -> Result<(), JournalError> {
        let metadata = fs::symlink_metadata(path).map_err(JournalError::Io)?;
        if !metadata.is_dir() {
            return Err(JournalError::Malformed(
                "created destination is not a directory",
            ));
        }
        #[cfg(unix)]
        let current_identity = {
            use std::os::unix::fs::MetadataExt;
            (metadata.dev(), metadata.ino())
        };
        #[cfg(not(unix))]
        let current_identity = (0, 0);
        if current_identity != (device, inode) {
            return Err(JournalError::Malformed(
                "created destination changed before it was recorded",
            ));
        }
        let record = CreatedDirectory {
            path: path.to_path_buf(),
            device,
            inode,
        };
        let payload = format!("created-dir\t{}\t{device}\t{inode}\n", esc(path));
        append_progress(self, payload.as_bytes(), sealer)?;
        if !self.created_directories.contains(&record) {
            self.created_directories.push(record);
        }
        Ok(())
    }

    /// Append one sealed "entry i has been reversed" frame.
    ///
    /// Undo's counterpart to [`Self::record_done`]. Undo walks entries in
    /// reverse index order, so a suffix of these frames with strictly
    /// decreasing indices is exactly what undo has already put back on disk.
    /// Without it a killed undo leaves the journal claiming every entry is
    /// still at its destination when some are already home, so the next run
    /// walks them all again and the journal never converges to "nothing left
    /// to undo".
    pub fn record_undone(&self, index: usize, sealer: &dyn Sealer) -> Result<(), JournalError> {
        append_progress(self, format!("undone\t{index}\n").as_bytes(), sealer)
    }

    pub fn record_purged(&self, index: usize, sealer: &dyn Sealer) -> Result<(), JournalError> {
        append_progress_clean(self, format!("purged\t{index}\n").as_bytes(), sealer)
    }

    /// Append one sealed frame recording that GC is purging or removed some files
    /// inside held item `index`.
    pub fn record_partly_purged(
        &self,
        index: usize,
        sealer: &dyn Sealer,
    ) -> Result<(), JournalError> {
        append_progress_clean(self, format!("partly_purged\t{index}\n").as_bytes(), sealer)
    }

    /// Append one sealed frame reverting a write-ahead `partly_purged` marker
    /// when deletion failed before removing any entry.
    pub fn record_purge_reverted(
        &self,
        index: usize,
        sealer: &dyn Sealer,
    ) -> Result<(), JournalError> {
        append_progress_clean(
            self,
            format!("purge_reverted\t{index}\n").as_bytes(),
            sealer,
        )
    }

    /// Load and unseal. `id` is the bare id; `tool` selects the namespace.
    ///
    /// On-disk layout is length-framed: a required base frame (sealed encode
    /// of all entries), then zero or more sealed progress frames appended by
    /// [`Self::record_done`].
    ///
    /// A progress frame is only ever appended *after* the move it describes
    /// has already succeeded (see `apply`'s ordering rule), so a partially
    /// written trailing frame is not "work that never happened". It is
    /// proof the write was interrupted after the real move, not evidence the
    /// move didn't occur. Silently discarding it would misreport a completed
    /// move as pending, which strands a file: `undo` would see an entry that
    /// is not moved and skip a file that is in fact sitting at its
    /// destination.
    ///
    /// A damaged tail therefore stops the replay and sets
    /// `progress_tail_damaged`, keeping every complete frame before it. It
    /// used to refuse the whole load; that traded one stranding for a larger
    /// one, since voiding 143 intact records over a 4-byte tail strands every
    /// file they describe. The entry whose record was cut stays Planned, and
    /// undo recovers it by looking at the filesystem.
    ///
    /// A *clean* end of file (the boundary between two intact frames,
    /// including "no progress written yet") is not damage and loads normally
    /// -- which is why undo cannot rely on this flag alone, and counts
    /// moved-but-unrecorded entries on disk as well.
    ///
    /// Journals written before length-framing (a single unframed sealed blob)
    /// are still accepted. Framed parse is tried first; any failure falls back
    /// to opening the whole file as one sealed blob (the pre-framing format).
    pub fn load_sealed(tool: &str, id: &str, sealer: &dyn Sealer) -> Result<Journal, JournalError> {
        Self::load_sealed_exact(tool, id, sealer)
    }

    /// Load one identity directly without timestamp discovery or unrelated journals.
    pub fn load_sealed_exact(
        tool: &str,
        id: &str,
        sealer: &dyn Sealer,
    ) -> Result<Journal, JournalError> {
        validate_id(id)?;
        if !valid_component(tool, 64) {
            return Err(JournalError::Malformed("invalid journal tool"));
        }
        let path = state_dir()?.join(format!("{tool}-{id}.journal"));
        let metadata =
            crate::scan::observe_read("metadata", fs::symlink_metadata(&path)).map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    JournalError::NotFound
                } else {
                    JournalError::Io(e)
                }
            })?;
        JournalCandidate {
            path,
            metadata,
            id: id.to_string(),
        }
        .load(tool, sealer)
    }

    /// Read only the sealed base frame of `tool-{id}.journal` to recover its `root`
    /// without failing when another writer is appending progress lines to its tail.
    /// Falls back to decoding a legacy pre-framing single-blob journal.
    pub fn peek_sealed_root(tool: &str, id: &str, sealer: &dyn Sealer) -> Option<PathBuf> {
        use std::io::{Seek, SeekFrom};
        const MAX_BASE_FRAME_BYTES: usize = 64 * 1024 * 1024;
        validate_id(id).ok()?;
        if !valid_component(tool, 64) {
            return None;
        }
        let path = state_dir().ok()?.join(format!("{tool}-{id}.journal"));
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(crate::open_flags::NOFOLLOW_NONBLOCK);
        }
        let mut file = crate::scan::observe_read("file_open", options.open(&path)).ok()?;
        let meta = crate::scan::observe_read("metadata", file.metadata()).ok()?;
        if !meta.is_file() {
            return None;
        }
        let decode_blob = |blob: &[u8]| -> Option<PathBuf> {
            let plain = sealer.open(blob).ok()?;
            let text = String::from_utf8(plain).ok()?;
            let mut j = Journal::decode(&text).ok()?;
            j.bind_requested_identity(tool, id).ok()?;
            Some(j.root)
        };
        let mut len_buf = [0u8; 4];
        if file.read_exact(&mut len_buf).is_ok() {
            let base_len = u32::from_le_bytes(len_buf) as usize;
            if base_len > 0 && base_len <= MAX_BASE_FRAME_BYTES {
                let mut frame = vec![0u8; base_len];
                if file.read_exact(&mut frame).is_ok()
                    && let Some(root) = decode_blob(&frame)
                {
                    return Some(root);
                }
            }
        }
        // Fallback for legacy pre-framing single-blob journals.
        file.seek(SeekFrom::Start(0)).ok()?;
        let mut raw = Vec::new();
        file.take((MAX_BASE_FRAME_BYTES + 1) as u64)
            .read_to_end(&mut raw)
            .ok()?;
        if raw.is_empty() || raw.len() > MAX_BASE_FRAME_BYTES {
            return None;
        }
        decode_blob(&raw)
    }

    fn decode_sealed(
        tool: &str,
        id: &str,
        raw: &[u8],
        sealer: &dyn Sealer,
    ) -> Result<Journal, JournalError> {
        // Current format: 4-byte LE length + sealed base (+ optional progress).
        if raw.len() >= 4 {
            let base_len = u32::from_le_bytes(raw[0..4].try_into().unwrap()) as usize;
            if 4 + base_len <= raw.len()
                && let Ok(plain) = sealer.open(&raw[4..4 + base_len])
                && let Ok(text) = String::from_utf8(plain)
                && let Ok(mut j) = Journal::decode(&text)
            {
                j.bind_requested_identity(tool, id)?;
                j.apply_progress(&raw[4 + base_len..], sealer)?;
                return Ok(j);
            }
        }

        // Legacy: whole file is one unframed sealed blob (no progress frames).
        let plain = sealer.open(raw).map_err(JournalError::Seal)?;
        let text = String::from_utf8(plain).map_err(|_| JournalError::Malformed("not utf-8"))?;
        let mut j = Journal::decode(&text)?;
        j.bind_requested_identity(tool, id)?;
        Ok(j)
    }

    fn bind_requested_identity(&mut self, tool: &str, id: &str) -> Result<(), JournalError> {
        if (!self.id.is_empty() || !self.tool.is_empty()) && (self.id != id || self.tool != tool) {
            return Err(JournalError::Malformed(
                "journal identity does not match selector",
            ));
        }
        self.id = id.to_string();
        self.tool = tool.to_string();
        Ok(())
    }

    /// Replay length-framed progress records that follow the base frame.
    ///
    /// Every record here was written by a completed move (ordering rule in
    /// `apply`), so a frame that is COMPLETE but fails to authenticate is
    /// refused rather than dropped: that is alteration, and dropping it would
    /// silently downgrade a finished move to "not done" and strand the file.
    ///
    /// A frame that is merely CUT SHORT is different. It was never finished
    /// being written, so it records nothing, and the entry it would have
    /// described is left Planned for undo's successor-entry recovery. Replay
    /// stops there and `progress_tail_damaged` is set; the complete frames
    /// before it are each sealed independently and stay usable.
    fn apply_progress(&mut self, raw: &[u8], sealer: &dyn Sealer) -> Result<(), JournalError> {
        let mut offset = 0usize;
        // Two cursors, because two writers append here. Apply counts up from
        // 0; undo counts down from the last entry it reversed. The first
        // undone frame may land at any index — undo starts at the highest
        // entry that was actually moved — so the cursor is set on first sight
        // and strict from then on.
        let mut expected_done = 0usize;
        let mut expected_undone: Option<usize> = None;
        while offset < raw.len() {
            if offset + 4 > raw.len() {
                // A partial length prefix: nothing readable, and nothing
                // before it is affected. See the note on the body check.
                self.progress_tail_damaged = true;
                return Ok(());
            }
            let len = u32::from_le_bytes(raw[offset..offset + 4].try_into().unwrap()) as usize;
            offset += 4;
            if offset + len > raw.len() {
                // TRUNCATION, which is not the same as damage. This
                // distinction is the fix.
                //
                // Refusing the whole journal here was deliberate, and the
                // reasoning went: dropping a frame downgrades a finished
                // move to "not done", so undo skips the file and strands it
                // without a word.
                //
                // But a truncated tail is not a finished move being dropped.
                // It is a record that never finished being written. Apply
                // appends one sealed frame per completed move, so a partial
                // frame means the crash landed inside that write: the entry
                // it would have described is still Planned, and undo's
                // successor-entry recovery covers exactly that entry.
                //
                // Every earlier frame was sealed and authenticated on its
                // own, so a whole, authentic frame is trustworthy whatever
                // follows it. Voiding 143 of them over 4 trailing bytes
                // strands every file they describe. A CI artifact showed
                // exactly that, and a controlled repeat confirmed it: the
                // same journal restored 100 files with the 4 bytes removed
                // and stranded all 100 with them present.
                //
                // A COMPLETE frame that fails to authenticate is a different
                // fact -- alteration, not an interrupted write -- and is
                // still refused, below.
                self.progress_tail_damaged = true;
                return Ok(());
            }
            let sealed = &raw[offset..offset + len];
            offset += len;
            let plain = sealer.open(sealed).map_err(|_| {
                JournalError::Malformed("journal damaged: progress record failed to authenticate")
            })?;
            let text = std::str::from_utf8(&plain).map_err(|_| {
                JournalError::Malformed("journal damaged: progress record not utf-8")
            })?;
            let text = text.trim_end_matches('\n');
            let f: Vec<&str> = text.split('\t').collect();
            match f.first().copied() {
                Some("created-dir") if f.len() == 4 => {
                    let directory = CreatedDirectory {
                        path: PathBuf::from(unesc(f[1])),
                        device: f[2]
                            .parse()
                            .map_err(|_| JournalError::Malformed("created directory device"))?,
                        inode: f[3]
                            .parse()
                            .map_err(|_| JournalError::Malformed("created directory inode"))?,
                    };
                    if !self.created_directories.contains(&directory) {
                        self.created_directories.push(directory);
                    }
                }
                // Apply's frames, written 0..n as it walks forward.
                Some("done") if f.len() == 3 => {
                    let index: usize = f[1].parse().map_err(|_| {
                        JournalError::Malformed("journal damaged: progress record index")
                    })?;
                    let method = Method::parse(f[2]).ok_or(JournalError::Malformed(
                        "journal damaged: progress record method",
                    ))?;
                    if index != expected_done || index >= self.entries.len() {
                        return Err(JournalError::Malformed(
                            "journal damaged: progress record out of order",
                        ));
                    }
                    self.entries[index].state = EntryState::Moved;
                    self.entries[index].method = method;
                    expected_done += 1;
                }
                // Apply's last frame when it stopped after a move: the
                // entries from this index on never started. It is the entry
                // after the last one recorded, or the one after that when
                // that entry's move may have taken effect unrecorded.
                Some("stopped") if f.len() == 2 => {
                    let index: usize = f[1].parse().map_err(|_| {
                        JournalError::Malformed("journal damaged: progress record index")
                    })?;
                    if !(expected_done..=expected_done + 1).contains(&index)
                        || index > self.entries.len()
                    {
                        return Err(JournalError::Malformed(
                            "journal damaged: progress record out of order",
                        ));
                    }
                    self.metadata.stopped_before = Some(index);
                }
                // Apply's frames for an entry it did not leave moved. `held`
                // stands in for the done frame; `returned` and `stranded`
                // follow the done frame of an entry that moved.
                Some("held") if f.len() == 2 => {
                    let index: usize = f[1].parse().map_err(|_| {
                        JournalError::Malformed("journal damaged: progress record index")
                    })?;
                    if index != expected_done
                        || index >= self.entries.len()
                        || self.entries[index].state != EntryState::Planned
                    {
                        return Err(JournalError::Malformed(
                            "journal damaged: progress record out of order",
                        ));
                    }
                    self.entries[index].state = EntryState::Held;
                    expected_done += 1;
                }
                Some(kind @ ("returned" | "stranded")) if f.len() == 2 => {
                    let index: usize = f[1].parse().map_err(|_| {
                        JournalError::Malformed("journal damaged: progress record index")
                    })?;
                    if index >= self.entries.len() || self.entries[index].state != EntryState::Moved
                    {
                        return Err(JournalError::Malformed(
                            "journal damaged: a return for an entry that was not moved",
                        ));
                    }
                    self.entries[index].state = if kind == "returned" {
                        EntryState::Returned
                    } else {
                        EntryState::Stranded
                    };
                }
                // Undo's frames, written n-1..0 as it walks back. Its own
                // cursor, counting down, so an out-of-order frame of either
                // kind is still caught rather than trusted.
                Some("purged") if f.len() == 2 => {
                    let index: usize = f[1].parse().map_err(|_| {
                        JournalError::Malformed("journal damaged: progress record index")
                    })?;
                    if index >= self.entries.len()
                        || (!self.entries[index].is_moved()
                            && self.entries[index].state != EntryState::PartlyPurged)
                    {
                        return Err(JournalError::Malformed(
                            "journal damaged: progress record index",
                        ));
                    }
                    self.entries[index].state = EntryState::Purged;
                }
                Some("partly_purged") if f.len() == 2 => {
                    let index: usize = f[1].parse().map_err(|_| {
                        JournalError::Malformed("journal damaged: progress record index")
                    })?;
                    if index >= self.entries.len() || !self.entries[index].is_moved() {
                        return Err(JournalError::Malformed(
                            "journal damaged: progress record index",
                        ));
                    }
                    self.entries[index].state = EntryState::PartlyPurged;
                }
                Some("purge_reverted") if f.len() == 2 => {
                    let index: usize = f[1].parse().map_err(|_| {
                        JournalError::Malformed("journal damaged: progress record index")
                    })?;
                    if index >= self.entries.len()
                        || self.entries[index].state != EntryState::PartlyPurged
                    {
                        return Err(JournalError::Malformed(
                            "journal damaged: progress record index",
                        ));
                    }
                    self.entries[index].state = EntryState::Moved;
                }
                Some("undone") if f.len() == 2 => {
                    let index: usize = f[1].parse().map_err(|_| {
                        JournalError::Malformed("journal damaged: progress record index")
                    })?;
                    // Strictly decreasing, with holes allowed. Undo walks
                    // backwards but writes no frame for an entry it skips as
                    // changed or missing, so 2 then 0 is a normal stream. A
                    // review caught the first version demanding index - 1
                    // exactly, which would have failed to load a journal from
                    // any run where a skip sat between two reversals — the
                    // runs where these frames matter most.
                    //
                    // Duplicates and replays are still caught by the check
                    // below that the entry is currently Moved.
                    if index >= self.entries.len() || expected_undone.is_some_and(|e| index >= e) {
                        return Err(JournalError::Malformed(
                            "journal damaged: progress record out of order",
                        ));
                    }
                    // Undo can only reverse what apply moved. An undone frame
                    // for an entry that is not currently Moved means the
                    // stream is inconsistent — replayed out of order, or two
                    // undone frames for one entry — and a review asked for it
                    // to be caught rather than absorbed.
                    // A Planned tag entry is settled without changing tags:
                    // without a done record, ownership of its bytes is unknown.
                    // Its reversal frame records that safe settlement.
                    let entry = &self.entries[index];
                    let settled_tag_plan =
                        entry.tag.is_some() && entry.state == EntryState::Planned;
                    if !entry.is_moved() && !settled_tag_plan {
                        return Err(JournalError::Malformed(
                            "journal damaged: a reversal for an entry that was not moved",
                        ));
                    }
                    // Reversed, not Planned. The file is at its origin either
                    // way, but only Reversed says undo already handled it, and
                    // apply's crash recovery keys off the first Planned entry.
                    self.entries[index].state = EntryState::Reversed;
                    expected_undone = Some(index);
                }
                _ => {
                    return Err(JournalError::Malformed(
                        "journal damaged: progress record has the wrong shape",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Most recent sealed journal **written by `tool`**, by modification time.
    pub fn latest_sealed(tool: &str, sealer: &dyn Sealer) -> Result<Journal, JournalError> {
        candidates_by_recency(tool)?
            .into_iter()
            .next()
            .ok_or(JournalError::NotFound)?
            .load(tool, sealer)
    }

    fn save_base(&self, sealer: &dyn Sealer, lock: bool) -> Result<fs::File, JournalError> {
        let (file, dir) = self.publish_base(sealer, lock)?;
        // fsyncing the file's data does not make the rename durable: the
        // directory entry that makes the new name visible is separate on-disk
        // state. Without syncing the parent, a crash right after rename can
        // leave the entry pointing at the old file (or nothing) even though
        // the new bytes are safely on disk.
        sync_dir(&dir)?;
        Ok(file)
    }

    /// Write the sealed base to a temporary file, locked first when `lock`,
    /// and rename it over the record. Returns the published file and the
    /// folder whose entry still has to be synced: a caller that keeps the
    /// lock takes the file before that sync can fail.
    fn publish_base(
        &self,
        sealer: &dyn Sealer,
        lock: bool,
    ) -> Result<(fs::File, PathBuf), JournalError> {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(test)]
        if !lock {
            test_hooks::UNLOCKED_PUBLISHES.set(test_hooks::UNLOCKED_PUBLISHES.get() + 1);
        }
        let bytes = sealer
            .seal(self.encode().as_bytes())
            .map_err(JournalError::Seal)?;
        let dir = state_dir()?;
        fs::create_dir_all(&dir).map_err(JournalError::Io)?;
        // 0700, not 0600: a directory needs the execute bit to be entered, so
        // 0600 makes it impossible to create the journal inside it.
        restrict_dir(&dir);
        let p = self.path_in(&dir);
        // Write to a temp file in the same directory, then rename: a crash
        // mid-write cannot leave a half-parsed journal. The rename also
        // atomically discards any previously-appended progress frames. There
        // is no separate truncate step, so a crash cannot pair a new base with
        // stale progress that would over-claim on the next load.
        let tmp = p.with_extension("journal.tmp");
        let len =
            u32::try_from(bytes.len()).map_err(|_| JournalError::Malformed("journal too large"))?;
        let mut file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(crate::open_flags::NOFOLLOW_NONBLOCK)
            .open(&tmp)
            .map_err(JournalError::Io)?;
        if !file.metadata().map_err(JournalError::Io)?.is_file() {
            return Err(JournalError::Malformed(
                "temporary journal must be a regular file",
            ));
        }
        let written = (|| {
            // NFS emulates flock with a whole-file record lock. LOCK_EX
            // requires a writable descriptor. Lock before publishing the name.
            // https://man7.org/linux/man-pages/man2/flock.2.html
            // https://man7.org/linux/man-pages/man5/nfs.5.html
            if lock {
                file.lock()?;
            }
            file.set_len(0)?;
            restrict(&tmp);
            file.write_all(&len.to_le_bytes())?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&tmp, &p)
        })();
        if let Err(error) = written {
            let _ = fs::remove_file(&tmp);
            return Err(JournalError::Io(error));
        }
        let parent = p.parent().map_or(dir, Path::to_path_buf);
        Ok((file, parent))
    }

    pub fn forget(&self) -> Result<(), JournalError> {
        fs::remove_file(self.path()?).map_err(JournalError::Io)
    }
}

/// Whether a record could be saved in the journal store right now: the state
/// folder is made as a save would make it, and one empty file is created in
/// it and removed.
///
/// For a tool whose record is written after its work (unpack, pack), this is
/// asked before the work, so a store that cannot be written refuses with
/// nothing done. It cannot promise the later save: the disk can still fill.
pub fn store_writable() -> Result<(), JournalError> {
    let dir = state_dir()?;
    fs::create_dir_all(&dir).map_err(JournalError::Io)?;
    restrict_dir(&dir);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    // Not a `.journal` name, so nothing that lists records ever sees it.
    let probe = dir.join(format!("store-check-{}-{nanos}.tmp", std::process::id()));
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(JournalError::Io)?;
    fs::remove_file(&probe).map_err(JournalError::Io)
}

/// Journals older than this are dropped by the next run that opens records.
///
/// A journal is an index of the user's filenames. Even sealed, keeping it
/// forever means keeping the exposure forever, and undo is only useful for as
/// long as the user remembers what they ran.
///
/// The exceptions are records that are still the only way back. A stash record
/// describes files that sit in a hidden holding folder until they are popped;
/// dropping it by age leaves them there with nothing that can bring them back.
/// So a stash record is kept for as long as its stash is outstanding, and
/// expires like any other record once nothing is held: [`TTL_DAYS`] after the
/// pop that finished it (a pop rewrites the record, which resets its age).
/// And a record that does not open with the current key is kept: only the
/// right key can tell what it holds, and the person may still find that key.
pub const TTL_DAYS: u64 = 30;

/// Tools whose records hold files that are not yet back where they came
/// from. [`prune_expired`] never drops these by age; [`prune_finished`] drops
/// them only after unsealing one and seeing that nothing is still held.
pub const KEPT_UNTIL_FINISHED: &[&str] = &["stash"];

fn ttl_cutoff() -> Option<SystemTime> {
    SystemTime::now().checked_sub(std::time::Duration::from_secs(TTL_DAYS * 86_400))
}

/// The tool a `{tool}-{id}.journal` filename belongs to, from its name alone.
fn kept_until_finished(file_name: &str) -> bool {
    file_name
        .strip_suffix(".journal")
        .and_then(|stem| stem.split_once('-'))
        .is_some_and(|(tool, _)| KEPT_UNTIL_FINISHED.contains(&tool))
}

/// Records past [`TTL_DAYS`] that [`prune_expired`] would consider, by name and
/// modified time only.
fn expired_candidates() -> Vec<(String, JournalCandidate)> {
    let Some(cutoff) = ttl_cutoff() else {
        return Vec::new();
    };
    let Ok(rd) = crate::scan::observe_read(
        "directory_enumeration",
        state_dir().map_err(io::Error::from).and_then(fs::read_dir),
    ) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if kept_until_finished(&name) {
            continue;
        }
        let Some((tool, id)) = name
            .strip_suffix(".journal")
            .and_then(|stem| stem.split_once('-'))
        else {
            continue;
        };
        let Ok(md) = fs::symlink_metadata(e.path()) else {
            continue;
        };
        if md.is_file() && md.modified().is_ok_and(|t| t < cutoff) {
            found.push((
                tool.to_string(),
                JournalCandidate {
                    path: e.path(),
                    metadata: md,
                    id: id.to_string(),
                },
            ));
        }
    }
    found
}

/// Delete records older than [`TTL_DAYS`] that open with `sealer`. Returns how
/// many were removed.
///
/// Called by the runs that already hold the key for their own work (in sweep:
/// an apply or an undo with a journal), so a record past 30 days is dropped by
/// the next run that opens records. Nothing reads the key just to prune.
/// Failure is not fatal: a journal that cannot be removed is a housekeeping
/// problem, not a reason to refuse the user's actual request.
///
/// Records of a tool in [`KEPT_UNTIL_FINISHED`] are skipped: whether a stash
/// still holds files is a question for [`prune_finished`].
///
/// A record that does not open with this key (another key, altered, damaged)
/// is kept, however old. When undo cannot open a record it tells the person to
/// keep it, because the right key opens it again; deleting it by age would make
/// that advice false and leave the files where the apply put them with no way
/// back. Kept, it exposes nothing to anyone without that key. `sweep forget`
/// still removes it.
pub fn prune_expired(sealer: &dyn Sealer) -> usize {
    let mut removed = 0;
    for (tool, candidate) in expired_candidates() {
        if candidate.load(&tool, sealer).is_err() {
            continue;
        }
        let unchanged = fs::symlink_metadata(&candidate.path)
            .is_ok_and(|now| same_journal(&candidate.metadata, &now));
        if unchanged && fs::remove_file(&candidate.path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Whether a record has nothing left to bring back: no item is still at its
/// destination, the progress tail is whole, and no planned item is on disk at
/// its destination with an unrecorded move, and no move left open that undo
/// still has to settle. The same test `stash pop` uses before it says a stash
/// was already popped. Asks the file system for metadata and may fingerprint
/// open moves whose destination exists or cannot be read.
///
pub fn is_finished(j: &Journal) -> bool {
    !j.progress_tail_damaged
        && !j
            .entries
            .iter()
            .any(|entry| entry.is_moved() || entry.state == EntryState::PartlyPurged)
        && crate::apply::unrecorded_moves(j) == 0
        && !crate::apply::has_missing_open_move(j)
        && !crate::apply::has_interrupted_stage(j)
        && !crate::apply::open_entry_to_settle(j)
        && !crate::apply::has_unreadable_destination(j)
}

/// Delete `tool`'s records older than [`TTL_DAYS`] that are finished (see
/// [`is_finished`]). Returns how many were removed.
///
/// For a tool in [`KEPT_UNTIL_FINISHED`], whose records [`prune_expired`]
/// keeps. A record that cannot be read (another key, damaged, changed after
/// discovery) is kept: an unreadable record cannot show that its files are
/// back, and deleting it would make that permanent. A record is removed only if
/// it is still the same file that was read.
pub fn prune_finished(tool: &str, sealer: &dyn Sealer) -> usize {
    let Some(cutoff) = ttl_cutoff() else {
        return 0;
    };
    let Ok(candidates) = candidates_with_times(tool) else {
        return 0;
    };
    let mut removed = 0;
    for (modified, candidate) in candidates {
        if modified >= cutoff {
            continue;
        }
        let Ok(journal) = candidate.load(tool, sealer) else {
            continue;
        };
        if !is_finished(&journal) {
            continue;
        }
        let unchanged = fs::symlink_metadata(&candidate.path)
            .is_ok_and(|now| same_journal(&candidate.metadata, &now));
        if unchanged && fs::remove_file(&candidate.path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Newest journal id written by `tool`, by modification time.
pub fn latest_id(tool: &str) -> Result<String, JournalError> {
    ids_by_recency(tool)?
        .into_iter()
        .next()
        .ok_or(JournalError::NotFound)
}

/// Discovery records the exact regular file whose timestamp establishes order.
/// Loading validates that identity on the opened descriptor and again after
/// reading; a replaced path or changed file cannot supply different history.
pub struct JournalCandidate {
    path: PathBuf,
    metadata: fs::Metadata,
    pub id: String,
}

fn same_journal(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.is_file()
            && b.is_file()
            && a.dev() == b.dev()
            && a.ino() == b.ino()
            && a.len() == b.len()
            && a.mtime() == b.mtime()
            && a.mtime_nsec() == b.mtime_nsec()
            && a.ctime() == b.ctime()
            && a.ctime_nsec() == b.ctime_nsec()
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        false
    }
}

impl JournalCandidate {
    pub fn load(&self, tool: &str, sealer: &dyn Sealer) -> Result<Journal, JournalError> {
        let changed = || JournalError::Malformed("journal changed after discovery");
        if !self.metadata.is_file() {
            return Err(changed());
        }
        let mut options = fs::OpenOptions::new();
        options.read(true);
        // Do not follow a replacement symlink or block on a replacement FIFO.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(crate::open_flags::NOFOLLOW_NONBLOCK);
        }
        let mut file = crate::scan::observe_read("file_open", options.open(&self.path))
            .map_err(JournalError::Io)?;
        if !same_journal(
            &self.metadata,
            &crate::scan::observe_read("metadata", file.metadata()).map_err(JournalError::Io)?,
        ) {
            return Err(changed());
        }
        let mut raw = Vec::new();
        crate::scan::observe_read("journal_bytes", file.read_to_end(&mut raw))
            .map_err(JournalError::Io)?;
        if !same_journal(
            &self.metadata,
            &crate::scan::observe_read("metadata", file.metadata()).map_err(JournalError::Io)?,
        ) || !same_journal(
            &self.metadata,
            &crate::scan::observe_read("metadata", fs::symlink_metadata(&self.path))
                .map_err(JournalError::Io)?,
        ) {
            return Err(changed());
        }
        let decoded = Journal::decode_sealed(tool, &self.id, &raw, sealer);
        if decoded.is_ok() {
            crate::scan::verify_read("journal_bytes");
        }
        decoded
    }
}

/// Every id for journals written by `tool`, newest-first by modification time.
/// `latest_id` only ever returns the single most recent one; pop needs to search
/// across all of them to find the journal for a specific folder, not just the
/// newest.
pub fn ids_by_recency(tool: &str) -> Result<Vec<String>, JournalError> {
    Ok(candidates_by_recency(tool)?
        .into_iter()
        .map(|candidate| candidate.id)
        .collect())
}

pub fn candidates_by_recency(tool: &str) -> Result<Vec<JournalCandidate>, JournalError> {
    let listed = candidates_with_ties(tool)?;
    let mut tied: Vec<String> = listed
        .iter()
        .filter(|(_, same_time_as)| !same_time_as.is_empty())
        .map(|(candidate, _)| candidate.id.clone())
        .collect();
    if !tied.is_empty() {
        tied.sort();
        return Err(JournalError::SameTime(tied));
    }
    Ok(listed.into_iter().map(|(candidate, _)| candidate).collect())
}

/// Every record of `tool`, newest first by modification time, each with the
/// ids of the other records that carry exactly its time. Records with the same
/// time are listed in id order, and that order says nothing about which one is
/// newer. Use it only where the order is shown, never where it chooses.
pub fn candidates_with_ties(
    tool: &str,
) -> Result<Vec<(JournalCandidate, Vec<String>)>, JournalError> {
    let mut journals = candidates_with_times(tool)?;
    journals.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.id.cmp(&y.id)));
    // Sorted by time, so the records that share a time sit side by side.
    let mut groups: Vec<Vec<String>> = Vec::new();
    for (index, (time, candidate)) in journals.iter().enumerate() {
        match groups.last_mut() {
            Some(group) if index > 0 && journals[index - 1].0 == *time => {
                group.push(candidate.id.clone())
            }
            _ => groups.push(vec![candidate.id.clone()]),
        }
    }
    let mut listed = Vec::with_capacity(journals.len());
    let mut journals = journals.into_iter();
    for group in groups {
        for _ in 0..group.len() {
            let (_, candidate) = journals.next().expect("one candidate per id");
            let same_time_as = group
                .iter()
                .filter(|id| **id != candidate.id)
                .cloned()
                .collect();
            listed.push((candidate, same_time_as));
        }
    }
    Ok(listed)
}

/// Inventory exact candidates without imposing mutable timestamp order or ties.
pub fn candidates_unordered(tool: &str) -> Result<Vec<JournalCandidate>, JournalError> {
    Ok(candidates_with_times(tool)?
        .into_iter()
        .map(|(_, candidate)| candidate)
        .collect())
}

/// Inventory journals across tool namespaces without relying on recency.
pub fn all_candidates_unordered() -> Result<Vec<(String, JournalCandidate)>, JournalError> {
    all_candidates_unordered_as("directory_enumeration")
}

/// [`all_candidates_unordered`], with the listing of the state folder counted
/// under `category` in the read receipt.
pub fn all_candidates_unordered_as(
    category: &'static str,
) -> Result<Vec<(String, JournalCandidate)>, JournalError> {
    let dir = state_dir()?;
    let entries = crate::scan::observe_read(category, fs::read_dir(dir)).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            JournalError::NotFound
        } else {
            JournalError::Io(error)
        }
    })?;
    let mut tools = std::collections::BTreeSet::new();
    for entry in entries {
        let entry = entry.map_err(JournalError::Io)?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or(JournalError::Malformed("invalid journal filename"))?;
        if let Some(stem) = name.strip_suffix(".journal") {
            let (tool, _) = stem
                .split_once('-')
                .ok_or(JournalError::Malformed("invalid journal filename"))?;
            tools.insert(tool.to_string());
        }
    }
    let mut result = Vec::new();
    for tool in tools {
        for candidate in candidates_unordered_as(&tool, category)? {
            result.push((tool.clone(), candidate));
        }
    }
    Ok(result)
}

/// [`candidates_unordered`], with the listing of the state folder counted
/// under `category` in the read receipt. For a caller whose receipt must tell
/// a look at the journal store apart from a scan of a person's folder.
pub fn candidates_unordered_as(
    tool: &str,
    category: &'static str,
) -> Result<Vec<JournalCandidate>, JournalError> {
    Ok(candidates_with_times_as(tool, category)?
        .into_iter()
        .map(|(_, candidate)| candidate)
        .collect())
}

fn candidates_with_times(tool: &str) -> Result<Vec<(SystemTime, JournalCandidate)>, JournalError> {
    candidates_with_times_as(tool, "directory_enumeration")
}

fn candidates_with_times_as(
    tool: &str,
    category: &'static str,
) -> Result<Vec<(SystemTime, JournalCandidate)>, JournalError> {
    let prefix = format!("{tool}-");
    let dir = state_dir()?;
    let mut journals = Vec::new();
    let entries = crate::scan::observe_read(category, fs::read_dir(&dir)).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            JournalError::NotFound
        } else {
            JournalError::Io(e)
        }
    })?;
    for e in entries {
        let e = e.map_err(JournalError::Io)?;
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(".journal") else {
            continue;
        };
        let Some(id) = stem.strip_prefix(&prefix) else {
            continue;
        };
        // A symlink, directory, or missing metadata cannot establish a
        // journal's position in history. Never silently omit that barrier.
        let md = crate::scan::observe_read("metadata", fs::symlink_metadata(e.path()))
            .map_err(JournalError::Io)?;
        if !md.is_file() {
            return Err(JournalError::NotARecordFile(e.path()));
        }
        let t = md.modified().map_err(JournalError::Io)?;
        journals.push((
            t,
            JournalCandidate {
                path: e.path(),
                metadata: md,
                id: id.to_string(),
            },
        ));
    }
    if journals.is_empty() {
        return Err(JournalError::NotFound);
    }
    Ok(journals)
}

// ETUDE_STATE_DIR is process-global; serialize tests that touch it.
#[cfg(test)]
pub(crate) static STATE_DIR_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
static SYNC_DIR_CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
thread_local! {
    /// Makes this thread's next folder sync fail, after the rename it follows.
    static SYNC_DIR_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(unix)]
fn restrict(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o600));
}
#[cfg(unix)]
fn restrict_dir(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o700));
}
/// Make a published record's name durable: sync the folder holding it.
pub(crate) fn sync_record_folder(dir: &Path) -> Result<(), JournalError> {
    sync_dir(dir)
}
#[cfg(unix)]
fn sync_dir(dir: &Path) -> Result<(), JournalError> {
    #[cfg(test)]
    SYNC_DIR_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    #[cfg(test)]
    if SYNC_DIR_FAILS.with(|fails| fails.replace(false)) {
        return Err(JournalError::Io(io::Error::other(
            "injected folder sync failure",
        )));
    }
    let d =
        crate::scan::observe_read("file_open", fs::File::open(dir)).map_err(JournalError::Io)?;
    d.sync_all().map_err(JournalError::Io)
}
#[cfg(not(unix))]
fn restrict(_p: &Path) {}
#[cfg(not(unix))]
fn restrict_dir(_p: &Path) {}
#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> Result<(), JournalError> {
    Ok(())
}

pub fn mtime_seconds(md: &fs::Metadata) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        md.mtime()
    }
    #[cfg(not(unix))]
    {
        md.modified()
            .ok()
            .map_or(0, |time| match time.duration_since(UNIX_EPOCH) {
                Ok(d) => d.as_secs() as i64,
                Err(e) => {
                    -(e.duration().as_secs() as i64) - i64::from(e.duration().subsec_nanos() != 0)
                }
            })
    }
}

// Older fingerprints mapped every pre-epoch time to zero. Inode, size
// and content checks still apply when recovering those entries.
pub fn mtime_matches(recorded: i64, actual: i64) -> bool {
    recorded == actual || (recorded == 0 && actual < 0)
}

/// Facts about a file, captured at apply time and re-checked at undo time.
///
/// Package directories (`.app`, `.photoslibrary`) are moved as single units, so
/// this must accept a directory. There is nothing to hash. Opening a directory
/// fails. The edge hash is then 0. Identity rests on inode and mtime instead.
/// Found by
/// stash, which moves everything including packages; sweep would have hit the
/// same panic the first time a `.app` landed in a group.
pub fn fingerprint(p: &Path) -> io::Result<(u64, i64, u64, u64)> {
    let md = crate::scan::observe_read("metadata", fs::symlink_metadata(p))?;
    fingerprint_metadata(p, &md)
}

pub(crate) fn fingerprint_metadata(
    p: &Path,
    md: &fs::Metadata,
) -> io::Result<(u64, i64, u64, u64)> {
    // symlink_metadata, not metadata: a symlink must be identified by the LINK,
    // never by its target. Following it makes the link's fingerprint change
    // whenever the target does. stash found this with a link pointing at the
    // folder being emptied. It reported the link as modified and refused to
    // restore it.
    let size = md.len();
    // Neither a directory nor a symlink can be opened for hashing.
    let opaque = md.is_dir() || md.file_type().is_symlink();
    let mtime = mtime_seconds(md);
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt;
        md.ino()
    };
    #[cfg(not(unix))]
    let inode = 0u64;
    let hash = if opaque { 0 } else { edge_hash(p, size)? };
    Ok((size, mtime, inode, hash))
}

fn open_for_fingerprint(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use crate::open_flags::NOFOLLOW_NONBLOCK;
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(target_os = "linux")]
        {
            // An unprivileged non-owner may read a file yet get EPERM for
            // O_NOATIME. Keep the symlink and FIFO guards on the retry.
            // https://man7.org/linux/man-pages/man2/open.2.html
            // https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/errno-base.h
            match options
                .custom_flags(NOFOLLOW_NONBLOCK | crate::open_flags::O_NOATIME)
                .open(path)
            {
                Err(e) if e.raw_os_error() == Some(1) => {}
                result => return result,
            }
        }
        options.custom_flags(NOFOLLOW_NONBLOCK);
    }
    options.open(path)
}

/// FNV-1a over the first and last 4 KiB.
///
/// This detects accidental change: an edit, a replacement, a different file at
/// the same path. It is **not** an integrity check and must never be described
/// as one: an adversary can trivially preserve it.
pub fn edge_hash(p: &Path, size: u64) -> io::Result<u64> {
    const EDGE: u64 = 4096;
    let mut f = crate::scan::observe_read("file_open", open_for_fingerprint(p))?;
    if !f.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "only regular files can be fingerprinted by content",
        ));
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let feed = |buf: &[u8], h: &mut u64| {
        for b in buf {
            *h ^= *b as u64;
            *h = h.wrapping_mul(0x100_0000_01b3);
        }
    };

    let head_len = size.min(EDGE) as usize;
    let mut head = vec![0u8; head_len];
    crate::scan::observe_read("fingerprint_bytes", f.read_exact(&mut head))?;
    feed(&head, &mut h);

    if size > EDGE {
        let tail_len = EDGE.min(size - EDGE) as usize;
        f.seek(SeekFrom::End(-(tail_len as i64)))?;
        let mut tail = vec![0u8; tail_len];
        crate::scan::observe_read("fingerprint_bytes", f.read_exact(&mut tail))?;
        feed(&tail, &mut h);
    }
    // Length is part of the identity, so truncation alone changes the hash.
    feed(&size.to_le_bytes(), &mut h);
    Ok(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn a_link_or_fifo_substituted_before_hashing_is_refused() {
        let root = std::env::temp_dir().join(format!("etudes-edge-open-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let target = root.join("target");
        fs::write(&target, b"x").unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(
            edge_hash(&link, 1).unwrap_err().raw_os_error(),
            Some(crate::open_flags::ELOOP)
        );
        let fifo = root.join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(edge_hash(&fifo, 0)).unwrap());
        let result = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("fingerprinting blocked on a FIFO");
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        fs::remove_dir_all(root).unwrap();
    }

    #[derive(Default)]
    struct AppendProbe {
        bytes: Vec<u8>,
        events: Vec<&'static str>,
        fail_write: bool,
        fail_sync: bool,
    }
    impl Write for AppendProbe {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.events.push("write");
            if self.fail_write {
                return Err(io::Error::other("injected write failure"));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            panic!("progress must sync, not flush")
        }
    }
    impl DurableWrite for AppendProbe {
        fn sync_all(&mut self) -> io::Result<()> {
            self.events.push("sync");
            if self.fail_sync {
                return Err(io::Error::other("injected sync failure"));
            }
            Ok(())
        }
        fn barrier(&mut self) -> io::Result<()> {
            self.events.push("barrier");
            if self.fail_sync {
                return Err(io::Error::other("injected barrier failure"));
            }
            Ok(())
        }
    }
    /// The real barrier is accepted on a regular file on the local volume,
    /// so the fast path runs, and what was written before it reads back.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_barrier_is_accepted_on_a_local_file() {
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_file(&self.0);
            }
        }
        let path = std::env::temp_dir().join(format!("etudes_barrier_{}", std::process::id()));
        let _cleanup = Cleanup(path.clone());
        let mut file = fs::File::create(&path).expect("create");
        file.write_all(b"record").expect("write");
        DurableWrite::barrier(&mut file).expect("barrier");
        assert_eq!(fs::read(&path).expect("read"), b"record");
    }
    struct FrameSeal;
    impl FrameSeal {
        fn tag(plain: &[u8]) -> [u8; 8] {
            plain
                .iter()
                .fold(0x746573742d6b6579u64, |tag, byte| {
                    tag.rotate_left(5).wrapping_add(u64::from(*byte))
                })
                .to_le_bytes()
        }
    }
    impl Sealer for FrameSeal {
        fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, &'static str> {
            let mut sealed = Self::tag(plain).to_vec();
            sealed.extend_from_slice(plain);
            Ok(sealed)
        }
        fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
            let plain = sealed.get(8..).ok_or("short frame")?;
            if sealed[..8] != Self::tag(plain) {
                return Err("changed frame");
            }
            Ok(plain.to_vec())
        }
    }

    #[test]
    fn append_writes_one_frame_then_orders_it_before_returning() {
        let mut writer = ProgressWriter {
            file: AppendProbe::default(),
        };
        for i in 0..3 {
            writer.record_done(i, Method::Rename, &FrameSeal).unwrap();
            // Returning permits the next rename; the barrier must already be over.
            writer.file.events.push("next move");
        }
        writer.finish().unwrap();
        let mut expected = ["write", "barrier", "next move"].repeat(3);
        expected.push("sync");
        assert_eq!(writer.file.events, expected);
    }

    #[test]
    fn append_propagates_write_and_sync_errors() {
        for (fail_write, fail_sync, events) in [
            (true, false, vec!["write"]),
            (false, true, vec!["write", "barrier"]),
        ] {
            let mut writer = ProgressWriter {
                file: AppendProbe {
                    fail_write,
                    fail_sync,
                    ..Default::default()
                },
            };
            assert!(matches!(
                writer.record_done(0, Method::Rename, &FrameSeal),
                Err(JournalError::Io(_))
            ));
            assert_eq!(writer.file.events, events);
        }
    }

    #[test]
    fn append_handle_matches_old_two_write_bytes_on_disk() {
        let dir = std::env::temp_dir().join(format!("etude-append-golden-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let old_path = dir.join("old");
        let new_path = dir.join("new");
        let mut j = golden_journal("sweep");
        for entry in &mut j.entries {
            entry.state = EntryState::Planned;
        }
        let base = FrameSeal.seal(j.encode().as_bytes()).unwrap();
        let mut initial = (base.len() as u32).to_le_bytes().to_vec();
        initial.extend(base);
        for path in [&old_path, &new_path] {
            fs::write(path, &initial).unwrap();
        }
        let mut writer = ProgressWriter {
            file: fs::OpenOptions::new().append(true).open(&new_path).unwrap(),
        };
        // Freeze the former path here, independently of the new helper.
        for (i, method) in [
            (0, Method::Rename),
            (1, Method::CopyUnlink),
            (2, Method::Tag),
        ] {
            let sealed = FrameSeal
                .seal(format!("done\t{i}\t{}\n", method.tag()).as_bytes())
                .unwrap();
            let mut old = fs::OpenOptions::new().append(true).open(&old_path).unwrap();
            old.write_all(&(sealed.len() as u32).to_le_bytes()).unwrap();
            old.write_all(&sealed).unwrap();
            old.sync_all().unwrap();
            writer.record_done(i, method, &FrameSeal).unwrap();
        }
        drop(writer);
        assert_eq!(fs::read(old_path).unwrap(), fs::read(new_path).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn append_handle_frames_authenticate_individually_and_reject_reordering() {
        let mut writer = ProgressWriter {
            file: AppendProbe::default(),
        };
        for i in 0..3 {
            writer.record_done(i, Method::Rename, &FrameSeal).unwrap();
        }
        let raw = writer.file.bytes;
        let mut frames = Vec::new();
        let mut offset = 0;
        while offset < raw.len() {
            let len = u32::from_le_bytes(raw[offset..offset + 4].try_into().unwrap()) as usize;
            frames.push(raw[offset..offset + 4 + len].to_vec());
            offset += 4 + len;
        }
        let planned = || {
            let mut j = golden_journal("sweep");
            for entry in &mut j.entries {
                entry.state = EntryState::Planned;
            }
            j
        };
        let mut j = planned();
        j.apply_progress(&raw, &FrameSeal).unwrap();
        assert!(j.entries[..3].iter().all(Entry::is_moved));
        for frame in &frames {
            FrameSeal.open(&frame[4..]).unwrap();
        }
        for index in 0..frames.len() {
            let mut corrupt = frames.clone();
            corrupt[index][4] ^= 1;
            assert!(
                planned()
                    .apply_progress(&corrupt.concat(), &FrameSeal)
                    .is_err()
            );
        }
        for order in [[1, 0, 2], [0, 0, 2], [0, 2, 1]] {
            let reordered: Vec<_> = order.iter().flat_map(|&i| frames[i].clone()).collect();
            assert!(planned().apply_progress(&reordered, &FrameSeal).is_err());
        }
        // Both a partial prefix and a partial sealed body retain the prefix.
        for missing in [1, frames[2].len() - 2] {
            let mut j = planned();
            j.apply_progress(&raw[..raw.len() - missing], &FrameSeal)
                .unwrap();
            assert!(j.progress_tail_damaged);
            assert!(j.entries[..2].iter().all(Entry::is_moved));
            assert_eq!(j.entries[2].state, EntryState::Planned);
        }
    }

    fn golden_journal(tool: &str) -> Journal {
        let states = [
            EntryState::Planned,
            EntryState::Moved,
            EntryState::Reversed,
            EntryState::Held,
            EntryState::Returned,
            EntryState::Stranded,
        ];
        Journal {
            id: "golden-id".into(),
            tool: tool.into(),
            root: PathBuf::from("/golden/root"),
            entries: states
                .into_iter()
                .enumerate()
                .map(|(i, state)| Entry {
                    from: PathBuf::from(format!("/golden/root/f{i}.txt")),
                    to: PathBuf::from(format!("/golden/root/Group/f{i}.txt")),
                    method: if i % 2 == 0 {
                        Method::Rename
                    } else {
                        Method::CopyUnlink
                    },
                    size: 10 + i as u64,
                    mtime_secs: 1000 + i as i64,
                    inode: 77 + i as u64,
                    edge_hash: 9000 + i as u64,
                    state,
                    tag: None,
                })
                .collect(),
            created_directories: vec![CreatedDirectory {
                path: PathBuf::from("/golden/root/Group"),
                device: 5,
                inode: 6,
            }],
            validated_directories: vec![ValidatedDirectory {
                path: PathBuf::from("/golden/root"),
                device: 5,
                inode: 4,
            }],
            progress_tail_damaged: false,
            metadata: Default::default(),
        }
    }

    /// Historical bytes retain their decoded states. Basic move journals keep
    /// their original encoding; newer states require a refusing header.
    /// The historical digests also pin every original field and separator.
    #[test]
    fn historical_journals_load_and_basic_journals_keep_their_bytes() {
        for (tool, length, digest) in [
            (
                "sweep",
                522,
                "d5f76d76ca13b338b52a0e343619e667c1a737cfbeb7dea476a7440586f38774",
            ),
            (
                "stash",
                547,
                "4ea85b2760ddf885700c375fe7a3917b3132a2d5328e553bc0832324b18e6b4e",
            ),
        ] {
            let mut journal = golden_journal(tool);
            let mut text = if tool == "stash" {
                "sweep-journal 2\nidentity\tstash\tgolden-id\n".to_string()
            } else {
                "sweep-journal 1\n".to_string()
            };
            text.push_str(
                "root\t/golden/root\ndir\t/golden/root/Group\t5\t6\nguard\t/golden/root\t5\t4\n",
            );
            for i in 0..6 {
                text.push_str(&format!("mv\t/golden/root/f{i}.txt\t/golden/root/Group/f{i}.txt\t{}\t{}\t{}\t{}\t{}\t{i}\n",
                    if i % 2 == 0 { "rename" } else { "copy" }, 10+i, 1000+i, 77+i, 9000+i));
            }
            assert_eq!(text.len(), length, "{tool}");
            assert_eq!(
                crate::plan::binding_digest(text.as_bytes()),
                digest,
                "{tool}"
            );
            // And it still loads to the same journal.
            let loaded = Journal::decode(&text).expect("an earlier journal loads");
            assert_eq!(loaded.entries.len(), 6);
            assert!(loaded.entries.iter().all(|e| e.tag.is_none()));
            assert!(loaded.encode().starts_with("sweep-journal 3\n"));
            journal.entries.truncate(3);
            let basic = text
                .lines()
                .take(text.lines().count() - 3)
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
            assert_eq!(journal.encode(), basic);
            assert_eq!(Journal::decode(&basic).unwrap().encode(), basic);
        }
    }

    #[test]
    fn new_base_features_require_a_header_older_readers_refuse() {
        for state in [EntryState::Held, EntryState::Returned, EntryState::Stranded] {
            let mut journal = golden_journal("sweep");
            journal.entries.truncate(1);
            journal.entries[0].state = state;
            assert!(journal.encode().starts_with("sweep-journal 3\n"));
        }
        let mut journal = golden_journal("sweep");
        journal.entries.truncate(1);
        journal.entries[0].method = Method::Tag;
        journal.entries[0].tag = Some(TagChange {
            previous: None,
            written: vec![1],
        });
        assert!(journal.encode().starts_with("sweep-journal 3\n"));
    }

    /// A 0.5 reader skips an unknown base line, so it would skip the stop and
    /// infer moves past it. A stop therefore comes with a header it refuses.
    #[test]
    fn a_stop_requires_a_header_older_readers_refuse() {
        for tool in ["sweep", "stash"] {
            let mut journal = golden_journal(tool);
            journal.metadata.stopped_before = Some(1);
            let text = journal.encode();
            assert!(text.starts_with("sweep-journal 4\n"), "{text}");
            let loaded = Journal::decode(&text).unwrap();
            assert_eq!(loaded.metadata.stopped_before, Some(1));
            assert_eq!(loaded.tool, tool);
            assert_eq!(loaded.encode(), text);
        }
        let mut journal = golden_journal("sweep");
        journal.metadata.stopped_before = Some(journal.entries.len() + 1);
        assert!(Journal::decode(&journal.encode()).is_err());
    }

    #[test]
    fn a_tag_entry_round_trips_with_its_previous_and_written_bytes() {
        let mut journal = golden_journal("sweep");
        journal.entries.truncate(2);
        for (i, entry) in journal.entries.iter_mut().enumerate() {
            entry.method = Method::Tag;
            entry.to = entry.from.clone();
            entry.tag = Some(TagChange {
                previous: if i == 0 {
                    None
                } else {
                    Some(vec![0, 1, 254, 255])
                },
                written: vec![0x62, 0x70, 0x6c, 0x69, 0x73, 0x74, i as u8],
            });
        }
        let text = journal.encode();
        let loaded = Journal::decode(&text).expect("loads");
        assert_eq!(loaded.entries[0].tag, journal.entries[0].tag);
        assert_eq!(loaded.entries[1].tag, journal.entries[1].tag);
        assert_eq!(loaded.entries[0].method, Method::Tag);
        assert_eq!(loaded.encode(), text);
        // A tag record that lost its fields is refused, not read as a move.
        let short = text.lines().map(|l| {
            if l.starts_with("mv\t") {
                l.split('\t').take(9).collect::<Vec<_>>().join("\t")
            } else {
                l.to_string()
            }
        });
        let short: Vec<String> = short.collect();
        assert!(Journal::decode(&short.join("\n")).is_err());
    }

    /// A real folder of three files and a throwaway state folder, for the
    /// tests that run a whole apply against the journal's durable writes.
    struct RunScene {
        dir: std::path::PathBuf,
        sources: Vec<std::path::PathBuf>,
        _env: RestoreEnvVar,
    }

    impl RunScene {
        fn new(name: &str, ext: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("etudes_run_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("root")).unwrap();
            let env = RestoreEnvVar::set("ETUDE_STATE_DIR", dir.join("state"));
            let root = dir.join("root").canonicalize().unwrap();
            let sources = (0..3)
                .map(|i| {
                    let path = root.join(format!("file{i}.{ext}"));
                    fs::write(&path, format!("payload {i}")).unwrap();
                    path
                })
                .collect();
            Self {
                dir,
                sources,
                _env: env,
            }
        }

        fn move_plan(&self) -> crate::plan::Plan {
            let root = self.dir.join("root").canonicalize().unwrap();
            let scan = crate::scan::scan(
                &root,
                &crate::scan::ScanConfig {
                    grace: None,
                    ..Default::default()
                },
            )
            .unwrap();
            crate::plan::Plan::with_groups(
                &scan,
                vec![crate::plan::Group {
                    name: "Collected".into(),
                    signal: crate::plan::Signal::Collected { count: 3 },
                    members: self.sources.clone(),
                    accepted: true,
                }],
            )
        }

        // Only the macOS tag-apply test uses it; Finder tags exist only there.
        #[cfg(target_os = "macos")]
        fn tag_plan(&self) -> crate::plan::Plan {
            let mut plan = self.move_plan();
            plan.adds_tags = true;
            plan.groups[0].name = "Work".into();
            plan.groups[0].signal = crate::plan::Signal::Tagged {
                ext: "pdf".into(),
                new: true,
                entry: "Work".into(),
            };
            plan
        }
    }

    impl Drop for RunScene {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    struct PlainSeal;
    impl Sealer for PlainSeal {
        fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, &'static str> {
            Ok(plain.to_vec())
        }
        fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
            Ok(sealed.to_vec())
        }
    }

    /// A move apply that stops with an error after it wrote a record still
    /// makes its records durable once, and once more for the frame that
    /// records where it stopped.
    #[test]
    fn a_failed_apply_flushes_its_records_once() {
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("flush_move", "txt");
        let before = test_hooks::FINISHES.get();
        let error = crate::apply::apply_with_structured_progress(
            &scene.move_plan(),
            "flushtest",
            Some(&PlainSeal),
            Some(1),
            |_| {},
        )
        .expect_err("the injected failure stops the apply");
        assert!(matches!(error, crate::apply::ApplyError::Injected(1)));
        assert_eq!(
            test_hooks::FINISHES.get() - before,
            2,
            "one flush on the error path, and one for the stop frame"
        );
        let id = candidates_by_recency("flushtest").unwrap().remove(0);
        let mut journal = id.load("flushtest", &PlainSeal).unwrap();
        assert_eq!(journal.entries[0].state, EntryState::Moved);
        let undo = crate::apply::undo(&mut journal, &PlainSeal);
        assert!(undo.error.is_none(), "{:?}", undo.error);
        assert_eq!(undo.restored, 1);
    }

    /// A run whose record is published but whose folder sync then fails has
    /// moved nothing. Apply holds the record from the moment it is published,
    /// so the failure still ends with the record rewritten as refused, never
    /// left planned for an undo to act on.
    #[test]
    fn a_run_whose_first_folder_sync_fails_leaves_its_record_refused() {
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("first_sync", "txt");
        SYNC_DIR_FAILS.with(|fails| fails.set(true));
        let failure = crate::apply::apply_with_structured_progress_outcome(
            &scene.move_plan(),
            "firstsync",
            Some(&PlainSeal),
            None,
            |_| {},
        )
        .expect_err("the injected sync failure stops the apply");
        assert!(
            matches!(failure.error, crate::apply::ApplyError::Journal(_)),
            "{:?}",
            failure.error
        );
        assert_eq!(failure.moved, 0);
        let id = failure
            .durable_journal_id
            .clone()
            .expect("the record was published");
        let journal = Journal::load_sealed("firstsync", &id, &PlainSeal).unwrap();
        assert_eq!(journal.summary().state, JournalState::Refused);
        assert!(journal.entries.is_empty());
        // Released before the failure was returned: a caller that keeps the
        // failure can still take the record, as an undo would.
        drop(lock_when_free(&journal.path().unwrap()));
        drop(failure);
    }

    /// The same through the bound-plan wrapper the CLIs use, which must also
    /// release the hold before it returns the failure.
    #[test]
    fn a_bound_run_whose_first_folder_sync_fails_leaves_its_record_refused_and_free() {
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("first_sync_bound", "txt");
        let context = crate::plan::BindingContext::new("firstsyncbound", "0", "p", "c");
        let bound = crate::plan::BoundPlan::from_plan(scene.move_plan(), context.clone()).unwrap();
        SYNC_DIR_FAILS.with(|fails| fails.set(true));
        let failure = crate::apply::apply_bound_with_faults_for_tests(
            &bound,
            &context,
            Some(&PlainSeal),
            Default::default(),
        )
        .expect_err("the injected sync failure stops the apply");
        assert!(
            matches!(failure.error, crate::apply::ApplyError::Journal(_)),
            "{:?}",
            failure.error
        );
        assert_eq!(failure.moved, 0);
        let id = failure
            .durable_journal_id
            .clone()
            .expect("the record was published");
        let journal = Journal::load_sealed("firstsyncbound", &id, &PlainSeal).unwrap();
        assert_eq!(journal.summary().state, JournalState::Refused);
        assert!(journal.entries.is_empty());
        drop(lock_when_free(&journal.path().unwrap()));
        drop(failure);
    }

    /// A destination taken at the first rename makes the run rewrite its
    /// record as refused. A failed rewrite is tried again under the hold, so
    /// the record still ends refused and keeps the folder this run made.
    #[test]
    fn a_failed_refusal_rewrite_is_tried_again_under_the_hold() {
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("refusal_retry", "txt");
        let plan = scene.move_plan();
        let folder = plan.root.join("Collected");
        let taken = folder.join(scene.sources[0].file_name().unwrap());
        let context = crate::plan::BindingContext::new("refusalretry", "0", "p", "c");
        let bound = crate::plan::BoundPlan::from_plan(plan, context.clone()).unwrap();
        let mut take = |index: usize, _: &Path| {
            if index == 0 {
                fs::write(&taken, b"another file").unwrap();
                // The refusal rewrite's folder sync is the next one.
                SYNC_DIR_FAILS.with(|fails| fails.set(true));
            }
        };
        let failure = crate::apply::apply_bound_with_faults_for_tests(
            &bound,
            &context,
            Some(&PlainSeal),
            crate::apply::ApplyFaults {
                before_rename: Some(&mut take),
                ..Default::default()
            },
        )
        .expect_err("the beaten apply must not succeed");
        assert!(
            matches!(failure.error, crate::apply::ApplyError::StalePlan(_)),
            "{:?}",
            failure.error
        );
        assert!(!SYNC_DIR_FAILS.with(|fails| fails.get()), "the sync failed");
        let id = failure.durable_journal_id.clone().unwrap();
        drop(failure);
        let journal = Journal::load_sealed("refusalretry", &id, &PlainSeal).unwrap();
        assert_eq!(journal.summary().state, JournalState::Refused);
        assert_eq!(journal.created_directories.len(), 1);
    }

    /// A tag member that stops being eligible before the first write ends
    /// the run with one refusal rewrite, under the run's hold: the record is
    /// never published unlocked.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_ineligible_first_tag_member_is_refused_under_the_hold() {
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("tag_ineligible", "pdf");
        let saved = scene.dir.join("saved.pdf");
        let mut swap = |index: usize, path: &Path| {
            if index == 0 {
                fs::rename(path, &saved).unwrap();
                std::os::unix::fs::symlink(&saved, path).unwrap();
            }
        };
        let before = test_hooks::UNLOCKED_PUBLISHES.get();
        let failure = crate::apply::apply_with_faults_for_tests(
            &scene.tag_plan(),
            "tagineligible",
            Some(&PlainSeal),
            crate::apply::ApplyFaults {
                before_rename: Some(&mut swap),
                ..Default::default()
            },
        )
        .expect_err("the ineligible member stops the apply");
        assert!(
            matches!(failure.error, crate::apply::ApplyError::StalePlan(_)),
            "{:?}",
            failure.error
        );
        assert_eq!(
            test_hooks::UNLOCKED_PUBLISHES.get() - before,
            0,
            "the record was published unlocked"
        );
        let id = failure.durable_journal_id.clone().unwrap();
        drop(failure);
        let journal = Journal::load_sealed("tagineligible", &id, &PlainSeal).unwrap();
        assert_eq!(journal.summary().state, JournalState::Refused);
        assert!(journal.entries.is_empty());
    }

    /// When the refusal cannot be written at all, the record is removed while
    /// this run still holds it. Left planned, an undo of it would move back a
    /// file that another run moved.
    #[test]
    fn a_refusal_that_cannot_be_written_removes_the_held_record() {
        // Fails as many seals as it is told to, then seals again: every
        // try of the refusal fails, and anything after it would succeed.
        struct SwitchSeal(std::sync::atomic::AtomicUsize);
        impl Sealer for SwitchSeal {
            fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, &'static str> {
                use std::sync::atomic::Ordering::SeqCst;
                // One thread seals here, so a load and a store are enough.
                let left = self.0.load(SeqCst);
                if left > 0 {
                    self.0.store(left - 1, SeqCst);
                    Err("injected seal failure")
                } else {
                    Ok(plain.to_vec())
                }
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("refusal_unwritable", "txt");
        let plan = scene.move_plan();
        let folder = plan.root.join("Collected");
        let won = folder.join(scene.sources[0].file_name().unwrap());
        let seal = SwitchSeal(std::sync::atomic::AtomicUsize::new(0));
        let mut winner = |index: usize, path: &Path| {
            if index == 0 {
                // Another run moves the file first; the three tries of the
                // refusal that follows all fail.
                fs::rename(path, &won).unwrap();
                seal.0.store(3, std::sync::atomic::Ordering::SeqCst);
            }
        };
        let failure = crate::apply::apply_with_faults_for_tests(
            &plan,
            "refusalunwritable",
            Some(&seal),
            crate::apply::ApplyFaults {
                before_rename: Some(&mut winner),
                ..Default::default()
            },
        )
        .expect_err("the beaten apply must not succeed");
        assert!(
            matches!(failure.error, crate::apply::ApplyError::Journal(_)),
            "{:?}",
            failure.error
        );
        assert_eq!(failure.moved, 0);
        assert_eq!(
            failure.durable_journal_id, None,
            "a removed record has no ID"
        );
        drop(failure);
        assert!(
            match ids_by_recency("refusalunwritable") {
                Ok(ids) => ids.is_empty(),
                Err(error) => matches!(error, JournalError::NotFound),
            },
            "a planned record was left for undo"
        );
        assert!(won.is_file(), "the winner's file left its place");
    }

    /// When the record can be neither rewritten nor removed, as in a folder
    /// whose entries can no longer change, the open record still takes
    /// frames: every planned entry is marked held, and undo moves nothing.
    #[test]
    fn a_record_that_can_be_neither_rewritten_nor_removed_marks_its_entries_held() {
        // Fails as many seals as it is told to, then seals again: every
        // try of the refusal fails, and anything after it would succeed.
        struct SwitchSeal(std::sync::atomic::AtomicUsize);
        impl Sealer for SwitchSeal {
            fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, &'static str> {
                use std::sync::atomic::Ordering::SeqCst;
                // One thread seals here, so a load and a store are enough.
                let left = self.0.load(SeqCst);
                if left > 0 {
                    self.0.store(left - 1, SeqCst);
                    Err("injected seal failure")
                } else {
                    Ok(plain.to_vec())
                }
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("refusal_fixed_name", "txt");
        let plan = scene.move_plan();
        let folder = plan.root.join("Collected");
        let won = folder.join(scene.sources[0].file_name().unwrap());
        let seal = SwitchSeal(std::sync::atomic::AtomicUsize::new(0));
        let mut winner = |index: usize, path: &Path| {
            if index == 0 {
                // Another run moves the file first; the three tries of the
                // refusal that follows all fail.
                fs::rename(path, &won).unwrap();
                seal.0.store(3, std::sync::atomic::Ordering::SeqCst);
                test_hooks::REMOVAL_FAILS.with(|fails| fails.set(true));
            }
        };
        let failure = crate::apply::apply_with_faults_for_tests(
            &plan,
            "refusalfixedname",
            Some(&seal),
            crate::apply::ApplyFaults {
                before_rename: Some(&mut winner),
                ..Default::default()
            },
        )
        .expect_err("the beaten apply must not succeed");
        assert!(
            matches!(failure.error, crate::apply::ApplyError::Journal(_)),
            "{:?}",
            failure.error
        );
        assert_eq!(failure.moved, 0);
        let id = failure
            .durable_journal_id
            .clone()
            .expect("a record that could not be removed keeps its ID");
        drop(failure);
        let mut journal = Journal::load_sealed("refusalfixedname", &id, &seal).unwrap();
        let states: Vec<EntryState> = journal.entries.iter().map(|e| e.state).collect();
        let undo = crate::apply::undo(&mut journal, &seal);
        assert_eq!(undo.restored, 0, "undo moved a file this run never moved");
        assert!(
            states.iter().all(|state| *state == EntryState::Held),
            "{states:?}"
        );
        assert!(won.is_file(), "the winner's file left its place");
    }

    /// The same with a frame cut short at the end of the record: the held
    /// frames must not land behind it, where a reader cannot reach them.
    /// A held frame can reach the record although its write reported failure.
    /// The stop then goes after it, never before an entry already recorded,
    /// or the record would read out of order and nothing in it could be
    /// undone.
    #[test]
    fn a_stop_goes_after_a_frame_that_reached_the_record() {
        struct Plain;
        impl Sealer for Plain {
            fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plain.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("stop_after_landed_frame", "txt");
        let plan = scene.move_plan();
        let mut land_held = |index: usize, _: &Path| {
            if index == 1 {
                let record = fs::read_dir(scene.dir.join("state"))
                    .unwrap()
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .find(|path| path.extension().is_some_and(|ext| ext == "journal"))
                    .unwrap();
                let body = b"held\t1\n";
                let mut frame = (body.len() as u32).to_le_bytes().to_vec();
                frame.extend_from_slice(body);
                fs::OpenOptions::new()
                    .append(true)
                    .open(record)
                    .unwrap()
                    .write_all(&frame)
                    .unwrap();
            }
        };
        let mut refuse = |index: usize, _: &Path| {
            (index == 1).then(|| std::io::Error::from(std::io::ErrorKind::AlreadyExists))
        };
        let failure = crate::apply::apply_with_faults_for_tests(
            &plan,
            "stopafterlanded",
            Some(&Plain),
            crate::apply::ApplyFaults {
                before_rename: Some(&mut land_held),
                inject_move_error: Some(&mut refuse),
                ..Default::default()
            },
        )
        .expect_err("the second move is refused");
        assert_eq!(failure.moved, 1);
        let id = failure
            .durable_journal_id
            .clone()
            .expect("a durable record");
        drop(failure);
        let mut journal = Journal::load_sealed("stopafterlanded", &id, &Plain)
            .expect("the record reads in order");
        assert_eq!(journal.metadata.stopped_before, Some(2));
        let undone = crate::apply::undo(&mut journal, &Plain);
        assert!(undone.error.is_none(), "{:?}", undone.error);
        assert_eq!(undone.restored, 1);
    }

    #[test]
    fn a_torn_tail_is_cut_back_before_the_held_frames() {
        // Fails as many seals as it is told to, then seals again: every
        // try of the refusal fails, and anything after it would succeed.
        struct SwitchSeal(std::sync::atomic::AtomicUsize);
        impl Sealer for SwitchSeal {
            fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, &'static str> {
                use std::sync::atomic::Ordering::SeqCst;
                // One thread seals here, so a load and a store are enough.
                let left = self.0.load(SeqCst);
                if left > 0 {
                    self.0.store(left - 1, SeqCst);
                    Err("injected seal failure")
                } else {
                    Ok(plain.to_vec())
                }
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("refusal_torn_tail", "txt");
        let plan = scene.move_plan();
        let folder = plan.root.join("Collected");
        let won = folder.join(scene.sources[0].file_name().unwrap());
        let seal = SwitchSeal(std::sync::atomic::AtomicUsize::new(0));
        let mut winner = |index: usize, path: &Path| {
            if index == 0 {
                // Another run moves the file first; the three tries of the
                // refusal that follows all fail.
                fs::rename(path, &won).unwrap();
                seal.0.store(3, std::sync::atomic::Ordering::SeqCst);
                test_hooks::REMOVAL_FAILS.with(|fails| fails.set(true));
                // A frame cut short: two bytes of a length prefix.
                let record = fs::read_dir(scene.dir.join("state"))
                    .unwrap()
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .find(|path| path.extension().is_some_and(|ext| ext == "journal"))
                    .unwrap();
                fs::OpenOptions::new()
                    .append(true)
                    .open(record)
                    .unwrap()
                    .write_all(&[0x30, 0x00])
                    .unwrap();
            }
        };
        let failure = crate::apply::apply_with_faults_for_tests(
            &plan,
            "refusaltorntail",
            Some(&seal),
            crate::apply::ApplyFaults {
                before_rename: Some(&mut winner),
                ..Default::default()
            },
        )
        .expect_err("the beaten apply must not succeed");
        assert!(
            matches!(failure.error, crate::apply::ApplyError::Journal(_)),
            "{:?}",
            failure.error
        );
        assert_eq!(failure.moved, 0);
        let id = failure
            .durable_journal_id
            .clone()
            .expect("a record that could not be removed keeps its ID");
        drop(failure);
        let mut journal = Journal::load_sealed("refusaltorntail", &id, &seal).unwrap();
        let states: Vec<EntryState> = journal.entries.iter().map(|e| e.state).collect();
        let undo = crate::apply::undo(&mut journal, &seal);
        assert_eq!(undo.restored, 0, "undo moved a file this run never moved");
        assert!(
            states.iter().all(|state| *state == EntryState::Held),
            "{states:?}"
        );
        assert!(won.is_file(), "the winner's file left its place");
    }

    /// The same through a live bound plan: the folder did change, but the
    /// wrapper must not take the missing ID for a failure before publication
    /// and report a stale plan in place of the journal error.
    #[test]
    fn a_live_apply_whose_refusal_cannot_be_written_reports_the_journal_error() {
        // Fails as many seals as it is told to, then seals again: every
        // try of the refusal fails, and anything after it would succeed.
        struct SwitchSeal(std::sync::atomic::AtomicUsize);
        impl Sealer for SwitchSeal {
            fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, &'static str> {
                use std::sync::atomic::Ordering::SeqCst;
                // One thread seals here, so a load and a store are enough.
                let left = self.0.load(SeqCst);
                if left > 0 {
                    self.0.store(left - 1, SeqCst);
                    Err("injected seal failure")
                } else {
                    Ok(plain.to_vec())
                }
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("refusal_unwritable_live", "txt");
        let plan = scene.move_plan();
        let folder = plan.root.join("Collected");
        let won = folder.join(scene.sources[0].file_name().unwrap());
        let seal = SwitchSeal(std::sync::atomic::AtomicUsize::new(0));
        let mut winner = |index: usize, path: &Path| {
            if index == 0 {
                // Another run moves the file first; the three tries of the
                // refusal that follows all fail.
                fs::rename(path, &won).unwrap();
                seal.0.store(3, std::sync::atomic::Ordering::SeqCst);
            }
        };
        let context = crate::plan::BindingContext::new("refusalunwritablelive", "0", "p", "c");
        let bound = crate::plan::BoundPlan::from_live_plan(plan, context.clone()).unwrap();
        let failure = crate::apply::apply_bound_with_faults_for_tests(
            &bound,
            &context,
            Some(&seal),
            crate::apply::ApplyFaults {
                before_rename: Some(&mut winner),
                ..Default::default()
            },
        )
        .expect_err("the beaten apply must not succeed");
        assert!(
            matches!(failure.error, crate::apply::ApplyError::Journal(_)),
            "{:?}",
            failure.error
        );
        assert_eq!(failure.moved, 0);
        assert_eq!(
            failure.durable_journal_id, None,
            "a removed record has no ID"
        );
        drop(failure);
        assert!(
            match ids_by_recency("refusalunwritablelive") {
                Ok(ids) => ids.is_empty(),
                Err(error) => matches!(error, JournalError::NotFound),
            },
            "a planned record was left for undo"
        );
        assert!(won.is_file(), "the winner's file left its place");
    }

    /// A held tag entry changed nothing, so a later member that stops being
    /// eligible before any write still ends the run as a refusal.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_held_tag_entry_before_an_ineligible_member_is_still_a_refusal() {
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("tag_held_ineligible", "pdf");
        let saved = scene.dir.join("saved.pdf");
        let mut change = |index: usize, path: &Path| match index {
            // Another tag on the first file since planning: it is held.
            0 => crate::tags::write(path, &crate::tags::encode(&["Elsewhere".into()]).unwrap())
                .unwrap(),
            1 => {
                fs::rename(path, &saved).unwrap();
                std::os::unix::fs::symlink(&saved, path).unwrap();
            }
            _ => {}
        };
        let failure = crate::apply::apply_with_faults_for_tests(
            &scene.tag_plan(),
            "tagheldineligible",
            Some(&PlainSeal),
            crate::apply::ApplyFaults {
                before_rename: Some(&mut change),
                ..Default::default()
            },
        )
        .expect_err("the ineligible member stops the apply");
        assert!(
            matches!(failure.error, crate::apply::ApplyError::StalePlan(_)),
            "{:?}",
            failure.error
        );
        let id = failure.durable_journal_id.clone().unwrap();
        drop(failure);
        let journal = Journal::load_sealed("tagheldineligible", &id, &PlainSeal).unwrap();
        assert_eq!(journal.summary().state, JournalState::Refused);
    }

    /// The same on the tag path: published and held before the folder sync,
    /// so the record reads refused, with its ID returned, before any tag is
    /// written; and released when the failure is returned.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_tag_run_whose_first_folder_sync_fails_leaves_its_record_refused() {
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("first_sync_tag", "pdf");
        SYNC_DIR_FAILS.with(|fails| fails.set(true));
        let failure = crate::apply::apply_with_structured_progress_outcome(
            &scene.tag_plan(),
            "firstsynctag",
            Some(&PlainSeal),
            None,
            |_| {},
        )
        .expect_err("the injected sync failure stops the apply");
        assert!(
            matches!(failure.error, crate::apply::ApplyError::Journal(_)),
            "{:?}",
            failure.error
        );
        assert_eq!(failure.moved, 0);
        let id = failure
            .durable_journal_id
            .clone()
            .expect("the record was published");
        let journal = Journal::load_sealed("firstsynctag", &id, &PlainSeal).unwrap();
        assert_eq!(journal.summary().state, JournalState::Refused);
        assert!(journal.entries.is_empty());
        drop(lock_when_free(&journal.path().unwrap()));
        drop(failure);
    }

    /// The same for a tag apply.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_failed_tag_apply_flushes_its_records_once() {
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("flush_tag", "pdf");
        let before = test_hooks::FINISHES.get();
        let error = crate::apply::apply_with_structured_progress(
            &scene.tag_plan(),
            "flushtag",
            Some(&PlainSeal),
            Some(1),
            |_| {},
        )
        .expect_err("the injected failure stops the apply");
        assert!(matches!(error, crate::apply::ApplyError::Injected(1)));
        assert_eq!(
            test_hooks::FINISHES.get() - before,
            1,
            "one flush on the error path"
        );
        let id = candidates_by_recency("flushtag").unwrap().remove(0);
        let mut journal = id.load("flushtag", &PlainSeal).unwrap();
        assert_eq!(journal.entries[0].state, EntryState::Moved);
        let undo = crate::apply::undo(&mut journal, &PlainSeal);
        assert!(undo.error.is_none(), "{:?}", undo.error);
    }

    /// A volume that refuses `F_BARRIERFSYNC` gets a full sync instead. The
    /// records still reach the file and the run succeeds.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_refused_barrier_falls_back_and_the_records_still_land() {
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = RunScene::new("barrier_refused", "txt");
        test_hooks::BARRIER_REFUSED.set(true);
        let before = test_hooks::BARRIER_FALLBACKS.get();
        let result = crate::apply::apply_with_structured_progress(
            &scene.move_plan(),
            "barriertest",
            Some(&PlainSeal),
            None,
            |_| {},
        );
        test_hooks::BARRIER_REFUSED.set(false);
        let report = result.expect("the run succeeds on the fallback");
        assert_eq!(report.moved, 3);
        assert!(
            test_hooks::BARRIER_FALLBACKS.get() - before >= 3,
            "every record took the fallback"
        );
        let mut journal = Journal::load_sealed("barriertest", &report.journal_id, &PlainSeal)
            .expect("journal reloads");
        assert!(journal.entries.iter().all(|e| e.state == EntryState::Moved));
        let undo = crate::apply::undo(&mut journal, &PlainSeal);
        assert!(undo.error.is_none(), "{:?}", undo.error);
        assert_eq!(undo.restored, 3);
        for (i, source) in scene.sources.iter().enumerate() {
            assert_eq!(fs::read(source).unwrap(), format!("payload {i}").as_bytes());
        }
    }

    /// A record with no entries is written only when an apply is refused
    /// before it moves anything. Nothing was planned into it and nothing
    /// moved, so calling it `Completed` would tell a caller the work was done.
    #[test]
    fn a_record_with_no_entries_is_refused_not_completed() {
        let summary = Journal {
            id: "durable-id".into(),
            tool: "sweep".into(),
            ..Journal::default()
        }
        .summary();
        assert_eq!(summary.state, JournalState::Refused);
        assert_eq!(
            (summary.planned, summary.moved, summary.reversed),
            (0, 0, 0)
        );
    }

    /// An apply cut short leaves entries that were planned and never moved.
    /// Undoing it reverses everything that did move, so nothing is left to
    /// put back: that is `Reversed`. "Partly" is only for entries still moved.
    #[test]
    fn undoing_an_interrupted_apply_is_reversed_not_partly_reversed() {
        let entry = |state| Entry {
            from: PathBuf::from("/private/source/name"),
            to: PathBuf::from("/private/destination/name"),
            method: Method::Rename,
            size: 1,
            mtime_secs: 1,
            inode: 1,
            edge_hash: 1,
            state,

            tag: None,
        };
        let summarize = |states: &[EntryState]| {
            Journal {
                id: "durable-id".into(),
                tool: "sweep".into(),
                entries: states.iter().copied().map(entry).collect(),
                ..Journal::default()
            }
            .summary()
        };

        let undone = summarize(&[
            EntryState::Reversed,
            EntryState::Planned,
            EntryState::Planned,
        ]);
        assert_eq!(undone.state, JournalState::Reversed);
        assert_eq!((undone.planned, undone.moved, undone.reversed), (2, 0, 1));

        let still_moved =
            summarize(&[EntryState::Reversed, EntryState::Moved, EntryState::Planned]);
        assert_eq!(still_moved.state, JournalState::PartlyReversed);
        assert_eq!(
            (still_moved.planned, still_moved.moved, still_moved.reversed),
            (1, 1, 1)
        );
    }

    #[test]
    fn journal_summary_reports_path_free_states_and_exact_entry_counts() {
        let entry = |state| Entry {
            from: PathBuf::from("/private/source/name"),
            to: PathBuf::from("/private/destination/name"),
            method: Method::Rename,
            size: 1,
            mtime_secs: 1,
            inode: 1,
            edge_hash: 1,
            state,

            tag: None,
        };
        let summarize = |states: &[EntryState]| {
            Journal {
                id: "durable-id".into(),
                tool: "sweep".into(),
                entries: states.iter().copied().map(entry).collect(),
                ..Journal::default()
            }
            .summary()
        };

        let completed = summarize(&[EntryState::Moved, EntryState::Moved]);
        assert_eq!(completed.state, JournalState::Completed);
        assert_eq!(
            (completed.planned, completed.moved, completed.reversed),
            (0, 2, 0)
        );

        let interrupted = summarize(&[EntryState::Planned, EntryState::Moved]);
        assert_eq!(interrupted.state, JournalState::Interrupted);
        assert_eq!(
            (interrupted.planned, interrupted.moved, interrupted.reversed),
            (1, 1, 0)
        );

        let reversed = summarize(&[EntryState::Reversed, EntryState::Reversed]);
        assert_eq!(reversed.state, JournalState::Reversed);
        assert_eq!(
            (reversed.planned, reversed.moved, reversed.reversed),
            (0, 0, 2)
        );

        let partly_reversed = summarize(&[EntryState::Reversed, EntryState::Moved]);
        assert_eq!(partly_reversed.state, JournalState::PartlyReversed);
        assert_eq!(
            (
                partly_reversed.planned,
                partly_reversed.moved,
                partly_reversed.reversed
            ),
            (0, 1, 1)
        );
        assert_eq!(
            (completed.id.as_str(), completed.tool.as_str()),
            ("durable-id", "sweep")
        );
    }

    #[test]
    #[cfg(unix)]
    fn discovery_binds_the_file_subsequently_read() {
        use std::os::unix::fs::symlink;
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("journal_identity_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _env = RestoreEnvVar::set("ETUDE_STATE_DIR", &dir);
        struct Identity;
        impl Sealer for Identity {
            fn seal(&self, p: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(p.to_vec())
            }
            fn open(&self, p: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(p.to_vec())
            }
        }
        let journal = Journal {
            id: "identity".into(),
            tool: "test".into(),
            root: dir.join("root"),
            ..Journal::default()
        };
        for fault in [
            "unchanged",
            "replace",
            "rewrite",
            "symlink",
            "missing",
            "fifo",
        ] {
            let path = journal.path().unwrap();
            let _ = fs::remove_file(&path);
            journal.save_sealed(&Identity).unwrap();
            let candidate = candidates_by_recency("test").unwrap().remove(0);
            let bytes = fs::read(&path).unwrap();
            match fault {
                "replace" => {
                    let replacement = dir.join("replacement");
                    fs::write(&replacement, &bytes).unwrap();
                    fs::rename(replacement, &path).unwrap();
                }
                "rewrite" => {
                    // Same length and valid framing: metadata must detect it,
                    // rather than relying on a later decode error. The
                    // rewrite's time is set a second on, so the test does not
                    // depend on the file clock advancing during a short sleep.
                    fs::write(&path, &bytes).unwrap();
                    let later = fs::metadata(&path).unwrap().modified().unwrap()
                        + std::time::Duration::from_secs(1);
                    fs::File::options()
                        .write(true)
                        .open(&path)
                        .unwrap()
                        .set_modified(later)
                        .unwrap();
                }
                "symlink" => {
                    let target = dir.join("target");
                    fs::write(&target, &bytes).unwrap();
                    fs::remove_file(&path).unwrap();
                    symlink(target, &path).unwrap();
                }
                "missing" => fs::remove_file(&path).unwrap(),
                "fifo" => {
                    fs::remove_file(&path).unwrap();
                    assert!(
                        std::process::Command::new("mkfifo")
                            .arg(&path)
                            .status()
                            .unwrap()
                            .success()
                    );
                }
                _ => {}
            }
            let result = candidate.load("test", &Identity);
            if fault == "unchanged" {
                assert_eq!(result.unwrap().root, journal.root);
            } else {
                assert!(result.is_err(), "{fault} must refuse before decoding");
            }
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn expired_journals_are_pruned_and_fresh_ones_are_kept() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("sweep_ttl_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &dir) };

        for id in ["old", "new"] {
            Journal {
                id: id.into(),
                tool: "sweep".into(),
                ..Journal::default()
            }
            .save_sealed(&MarkSeal(1))
            .expect("write");
        }
        let old = dir.join("sweep-old.journal");
        let new = dir.join("sweep-new.journal");

        // Backdate one past the TTL. filetime is not in the dependency tree, so
        // this uses the libc utimes we already link.
        let past = (TTL_DAYS + 5) * 86_400;
        set_mtime_secs_ago(&old, past);

        let removed = prune_expired(&MarkSeal(1));

        assert_eq!(removed, 1, "prune removed {removed} journals, expected 1");
        assert!(!old.exists(), "an expired journal survived");
        assert!(new.exists(), "a fresh journal was destroyed");

        let _ = fs::remove_dir_all(&dir);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
    }

    /// A sealer that only opens what it sealed: a different `mark` stands in
    /// for a different key.
    struct MarkSeal(u8);
    impl Sealer for MarkSeal {
        fn seal(&self, p: &[u8]) -> Result<Vec<u8>, &'static str> {
            let mut v = vec![self.0];
            v.extend_from_slice(p);
            Ok(v)
        }
        fn open(&self, p: &[u8]) -> Result<Vec<u8>, &'static str> {
            match p.split_first() {
                Some((m, rest)) if *m == self.0 => Ok(rest.to_vec()),
                _ => Err("wrong key"),
            }
        }
    }

    /// One aged record per case, in a fresh state directory. Each entry's
    /// destination is under `dir`, so `unrecorded_moves` asks a real disk.
    fn aged_record(dir: &Path, tool: &str, id: &str, states: &[EntryState]) -> PathBuf {
        let journal = Journal {
            id: id.into(),
            tool: tool.into(),
            root: dir.join("root"),
            entries: states
                .iter()
                .enumerate()
                .map(|(i, state)| Entry {
                    from: dir.join(format!("root/{id}-{i}")),
                    to: dir.join(format!("root/.stash-0/{id}-{i}")),
                    method: Method::Rename,
                    size: 1,
                    mtime_secs: 1,
                    inode: 1,
                    edge_hash: 1,
                    state: *state,
                    tag: None,
                })
                .collect(),
            ..Journal::default()
        };
        journal.save_sealed(&MarkSeal(1)).expect("save");
        let path = journal.path().unwrap();
        set_mtime_secs_ago(&path, (TTL_DAYS + 5) * 86_400);
        path
    }

    /// Records that share a modification time are named by id, and only those:
    /// a record with its own time is not called tied. The listing that shows
    /// the order marks each tie; the one that chooses refuses.
    #[test]
    fn same_time_records_are_named_and_the_choosing_listing_refuses() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("same_time_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let _env = RestoreEnvVar::set("ETUDE_STATE_DIR", &dir);
        let at = |id: &str, secs: u64| {
            let path = dir.join(format!("tied-{id}.journal"));
            fs::write(&path, b"listing reads names and times only").unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_times(
                    fs::FileTimes::new()
                        .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(secs)),
                )
                .unwrap();
        };
        at("newest", 300);
        at("b", 200);
        at("a", 200);
        at("c", 200);
        at("oldest", 100);
        match candidates_by_recency("tied") {
            Err(JournalError::SameTime(ids)) => assert_eq!(ids, ["a", "b", "c"]),
            other => panic!("expected the tie, got {:?}", other.map(|c| c.len())),
        }
        let listed: Vec<(String, Vec<String>)> = candidates_with_ties("tied")
            .unwrap()
            .into_iter()
            .map(|(candidate, same)| (candidate.id, same))
            .collect();
        let expected: Vec<(String, Vec<String>)> = [
            ("newest", vec![]),
            ("a", vec!["b", "c"]),
            ("b", vec!["a", "c"]),
            ("c", vec!["a", "b"]),
            ("oldest", vec![]),
        ]
        .into_iter()
        .map(|(id, same)| (id.to_owned(), same.into_iter().map(str::to_owned).collect()))
        .collect();
        assert_eq!(listed, expected);
        // One time apart is enough: the order is known again.
        at("b", 201);
        at("c", 199);
        let ids: Vec<String> = candidates_by_recency("tied")
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["newest", "b", "a", "c", "oldest"]);
        let text = JournalError::SameTime(vec!["a".into(), "b".into()]).to_string();
        assert!(text.contains("a, b"), "{text}");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A folder named like a record is its own error, carrying its path, and
    /// never the tie: they need different steps.
    #[test]
    fn an_entry_that_is_not_a_file_is_named_by_path() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("not_a_record_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("odd-folder.journal")).expect("mkdir");
        let _env = RestoreEnvVar::set("ETUDE_STATE_DIR", &dir);
        for listed in [
            candidates_by_recency("odd").map(|_| ()),
            candidates_with_ties("odd").map(|_| ()),
            candidates_unordered("odd").map(|_| ()),
        ] {
            match listed {
                Err(JournalError::NotARecordFile(path)) => {
                    assert_eq!(path, dir.join("odd-folder.journal"))
                }
                other => panic!("expected the folder to be named, got {other:?}"),
            }
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The bug: sweep's age prune deleted a stash record whose files were still
    /// in the holding folder, so `stash pop` could no longer bring them back.
    #[test]
    fn age_prune_keeps_stash_records_and_drops_old_sweep_records() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("stash_ttl_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let _env = RestoreEnvVar::set("ETUDE_STATE_DIR", &dir);

        let held = aged_record(&dir, "stash", "held", &[EntryState::Moved]);
        let popped = aged_record(&dir, "stash", "popped", &[EntryState::Reversed]);
        let swept = aged_record(&dir, "sweep", "old", &[EntryState::Moved]);

        assert_eq!(prune_expired(&MarkSeal(1)), 1);
        assert!(
            held.exists(),
            "an outstanding stash record was dropped by age"
        );
        assert!(
            popped.exists(),
            "the age prune leaves even a popped stash to stash"
        );
        assert!(!swept.exists(), "an old sweep record survived its 30 days");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finished_prune_drops_only_old_popped_stash_records_it_can_open() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("stash_done_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let _env = RestoreEnvVar::set("ETUDE_STATE_DIR", &dir);

        let held = aged_record(&dir, "stash", "held", &[EntryState::Moved]);
        let partly = aged_record(
            &dir,
            "stash",
            "partly",
            &[EntryState::Reversed, EntryState::Stranded],
        );
        let popped = aged_record(
            &dir,
            "stash",
            "popped",
            &[EntryState::Reversed, EntryState::Held, EntryState::Returned],
        );
        let refused = aged_record(&dir, "stash", "refused", &[]);
        // Every entry reads Planned, but the file sits at its destination and
        // not at its origin: a move whose record was lost. Still held.
        let unrecorded = aged_record(&dir, "stash", "unrecorded", &[EntryState::Planned]);
        fs::create_dir_all(dir.join("root/.stash-0")).unwrap();
        fs::write(dir.join("root/.stash-0/unrecorded-0"), b"x").unwrap();
        let fresh_popped = dir.join("stash-fresh.journal");
        Journal {
            id: "fresh".into(),
            tool: "stash".into(),
            ..Journal::default()
        }
        .save_sealed(&MarkSeal(1))
        .unwrap();
        // Written with another key: this run cannot show its files are back.
        let other_key = Journal {
            id: "otherkey".into(),
            tool: "stash".into(),
            ..Journal::default()
        };
        other_key.save_sealed(&MarkSeal(2)).unwrap();
        set_mtime_secs_ago(&other_key.path().unwrap(), (TTL_DAYS + 5) * 86_400);
        let swept = aged_record(&dir, "sweep", "popped", &[EntryState::Reversed]);

        assert_eq!(prune_finished("stash", &MarkSeal(1)), 2);
        assert!(held.exists(), "an outstanding stash was dropped");
        assert!(partly.exists(), "a partly popped stash was dropped");
        assert!(
            unrecorded.exists(),
            "a stash with an unrecorded move was dropped"
        );
        assert!(
            other_key.path().unwrap().exists(),
            "an unreadable stash record was dropped"
        );
        assert!(
            fresh_popped.exists(),
            "a popped stash under 30 days old was dropped"
        );
        assert!(!popped.exists(), "an old popped stash record survived");
        assert!(
            !refused.exists(),
            "an old record that moved nothing survived"
        );
        assert!(swept.exists(), "prune_finished reached outside its tool");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `sweep undo` on a record the key cannot open says "Keep that record".
    /// The age prune used to delete it 30 days after its last write anyway.
    #[test]
    fn age_prune_keeps_old_records_that_do_not_open() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("sweep_unopened_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let _env = RestoreEnvVar::set("ETUDE_STATE_DIR", &dir);

        let opens = aged_record(&dir, "sweep", "opens", &[EntryState::Moved]);
        let other_key = Journal {
            id: "otherkey".into(),
            tool: "sweep".into(),
            ..Journal::default()
        };
        other_key.save_sealed(&MarkSeal(2)).unwrap();
        set_mtime_secs_ago(&other_key.path().unwrap(), (TTL_DAYS + 5) * 86_400);
        let altered = dir.join("sweep-altered.journal");
        fs::write(&altered, b"\x05\0\0\0garbage").unwrap();
        set_mtime_secs_ago(&altered, (TTL_DAYS + 5) * 86_400);

        assert_eq!(prune_expired(&MarkSeal(1)), 1);
        assert!(!opens.exists(), "an old record that opens survived");
        assert!(
            other_key.path().unwrap().exists(),
            "a record under another key was dropped by age"
        );
        assert!(altered.exists(), "a damaged record was dropped by age");
        fs::remove_dir_all(&dir).unwrap();
    }

    fn set_mtime_secs_ago(p: &Path, secs: u64) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs() as i64;
        let t = now - secs as i64;
        let times = [TimeVal { sec: t, usec: 0 }, TimeVal { sec: t, usec: 0 }];
        let c = std::ffi::CString::new(p.to_string_lossy().as_bytes()).expect("path");
        // SAFETY: valid path pointer and a two-element timeval array, as utimes requires.
        unsafe { utimes(c.as_ptr(), times.as_ptr()) };
    }

    #[repr(C)]
    struct TimeVal {
        sec: i64,
        usec: i64,
    }
    unsafe extern "C" {
        fn utimes(path: *const std::ffi::c_char, times: *const TimeVal) -> i32;
    }

    /// Smoke test: proves write_bytes actually calls sync_dir after rename.
    /// Not a full crash-consistency proof.
    #[test]
    fn a_saved_journal_leaves_its_directory_fsyncable() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("sweep_dirsync_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &dir) };

        struct Identity;
        impl Sealer for Identity {
            fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plaintext.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }

        let j = Journal {
            id: "dirsync".into(),
            tool: "test".into(),
            root: PathBuf::from("/tmp/root"),
            entries: vec![],
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Default::default(),
        };
        #[cfg(unix)]
        let before = SYNC_DIR_CALLS.load(std::sync::atomic::Ordering::SeqCst);
        j.save_sealed(&Identity).expect("save_sealed");
        assert!(
            j.path().unwrap().exists(),
            "journal file missing after save"
        );
        #[cfg(unix)]
        {
            let after = SYNC_DIR_CALLS.load(std::sync::atomic::Ordering::SeqCst);
            assert_eq!(
                after - before,
                1,
                "write_bytes must call sync_dir exactly once"
            );
        }

        let _ = fs::remove_dir_all(&dir);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
    }

    #[test]
    fn round_trips_names_containing_tabs_and_newlines() {
        // The fixture tree contains a tab in a filename on purpose.
        let j = Journal {
            id: "t".into(),
            tool: "test".into(),
            root: PathBuf::from("/tmp/root"),
            entries: vec![Entry {
                from: PathBuf::from("/tmp/root/weird\tname.txt"),
                to: PathBuf::from("/tmp/root/g/weird\tname.txt"),
                method: Method::Rename,
                size: 12,
                mtime_secs: 99,
                inode: 7,
                edge_hash: 1234,
                state: EntryState::Moved,

                tag: None,
            }],
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Default::default(),
        };
        let back = Journal::decode(&j.encode()).expect("decode");
        assert_eq!(back.entries[0].from, j.entries[0].from);
        assert_eq!(back.entries[0].to, j.entries[0].to);
        assert!(back.entries[0].is_moved());
    }

    /// The three tag outcomes are progress frames on top of the base journal,
    /// so a journal written before them loads unchanged and a stream that uses
    /// them replays to the right states. Out-of-order frames are refused like
    /// every other progress frame.
    #[test]
    fn held_returned_and_stranded_frames_replay_and_are_checked() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("sweep_tag_frames_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &dir) };

        struct Identity;
        impl Sealer for Identity {
            fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plaintext.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }
        let entry = |name: &str| Entry {
            from: PathBuf::from(format!("/tmp/root/{name}")),
            to: PathBuf::from(format!("/tmp/root/G/{name}")),
            method: Method::Rename,
            size: 1,
            mtime_secs: 0,
            inode: 1,
            edge_hash: 0,
            state: EntryState::Planned,

            tag: None,
        };
        let journal = |id: &str| Journal {
            id: id.into(),
            tool: "test".into(),
            root: PathBuf::from("/tmp/root"),
            entries: vec![entry("a"), entry("b"), entry("c"), entry("d")],
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Default::default(),
        };

        // a: held, b: moved then returned, c: moved then stranded, d: moved.
        let j = journal("frames");
        j.save_sealed(&Identity).unwrap();
        j.record_held(0, &Identity).unwrap();
        j.record_done(1, Method::Rename, &Identity).unwrap();
        j.record_returned(1, &Identity).unwrap();
        j.record_done(2, Method::Rename, &Identity).unwrap();
        j.record_stranded(2, &Identity).unwrap();
        j.record_done(3, Method::Rename, &Identity).unwrap();
        let back = Journal::load_sealed("test", "frames", &Identity).expect("reload");
        let states: Vec<_> = back.entries.iter().map(|e| e.state).collect();
        assert_eq!(
            states,
            [
                EntryState::Held,
                EntryState::Returned,
                EntryState::Stranded,
                EntryState::Moved
            ]
        );
        assert!(!back.entries[0].is_moved() && !back.entries[1].is_moved());
        assert!(back.entries[2].is_moved() && back.entries[3].is_moved());
        let summary = back.summary();
        assert_eq!(
            (summary.planned, summary.moved, summary.reversed),
            (0, 2, 0)
        );

        // Saving the whole journal keeps the states.
        back.save_sealed(&Identity).unwrap();
        let again = Journal::load_sealed("test", "frames", &Identity).expect("reload whole");
        let states: Vec<_> = again.entries.iter().map(|e| e.state).collect();
        assert_eq!(
            states,
            [
                EntryState::Held,
                EntryState::Returned,
                EntryState::Stranded,
                EntryState::Moved
            ]
        );

        // A held frame must take the place of the next done frame.
        let skipped = journal("held_out_of_order");
        skipped.save_sealed(&Identity).unwrap();
        skipped.record_held(2, &Identity).unwrap();
        assert!(Journal::load_sealed("test", "held_out_of_order", &Identity).is_err());

        // A return needs a move before it.
        let unmoved = journal("return_unmoved");
        unmoved.save_sealed(&Identity).unwrap();
        unmoved.record_returned(0, &Identity).unwrap();
        assert!(Journal::load_sealed("test", "return_unmoved", &Identity).is_err());

        // A stranded item is still reversible by undo's own frame.
        let undone = journal("stranded_then_undone");
        undone.save_sealed(&Identity).unwrap();
        undone.record_done(0, Method::Rename, &Identity).unwrap();
        undone.record_stranded(0, &Identity).unwrap();
        undone.record_undone(0, &Identity).unwrap();
        let back = Journal::load_sealed("test", "stranded_then_undone", &Identity).unwrap();
        assert_eq!(back.entries[0].state, EntryState::Reversed);

        let _ = fs::remove_dir_all(&dir);
    }

    /// Appended progress frames must carry the corrected method, not just the
    /// done bit. Otherwise undo's inode check picks the Rename path for a
    /// CopyUnlink entry after reload.
    #[test]
    fn record_done_preserves_copy_unlink_method_across_reload() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir =
            std::env::temp_dir().join(format!("sweep_progress_method_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &dir) };

        struct Identity;
        impl Sealer for Identity {
            fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plaintext.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }

        let j = Journal {
            id: "method".into(),
            tool: "test".into(),
            root: PathBuf::from("/tmp/root"),
            entries: vec![Entry {
                from: PathBuf::from("/tmp/root/a"),
                to: PathBuf::from("/tmp/root/b"),
                method: Method::Rename, // as apply seeds it before move_one corrects
                size: 1,
                mtime_secs: 0,
                inode: 1,
                edge_hash: 0,
                state: EntryState::Planned,

                tag: None,
            }],
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Default::default(),
        };
        j.save_sealed(&Identity).expect("base journal");
        j.record_done(0, Method::CopyUnlink, &Identity)
            .expect("record_done");

        let back = Journal::load_sealed("test", "method", &Identity).expect("reload");
        assert!(
            back.entries[0].is_moved(),
            "done bit lost on progress reload"
        );
        assert_eq!(
            back.entries[0].method,
            Method::CopyUnlink,
            "method correction lost on progress reload"
        );

        let _ = fs::remove_dir_all(&dir);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
    }

    /// A full `save_sealed` replaces the whole file (base + any appended
    /// progress). Stale progress must not resurrect a done bit the base
    /// explicitly cleared, e.g. after undo flips an entry back to not-done.
    /// Apply's refusal rewrites go through `save_sealed_if_free`: a record
    /// another run holds is left exactly as it was, and a free one is written.
    #[cfg(unix)]
    #[test]
    fn a_save_if_free_leaves_a_held_record_alone() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("sweep_if_free_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let _env = RestoreEnvVar::set("ETUDE_STATE_DIR", &dir);
        struct Identity;
        impl Sealer for Identity {
            fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plaintext.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }
        let held = Journal {
            id: "if-free".into(),
            tool: "test".into(),
            root: PathBuf::from("/tmp/held"),
            ..Journal::default()
        };
        held.save_sealed(&Identity).expect("first save");
        let record = held.path().expect("record path");
        let before = fs::read(&record).expect("read record");
        let rewrite = Journal {
            root: PathBuf::from("/tmp/rewritten"),
            ..Journal {
                id: "if-free".into(),
                tool: "test".into(),
                ..Journal::default()
            }
        };

        let hold = hold_record_path(&record, || panic!("nothing else holds it")).expect("hold");
        assert!(!rewrite.save_sealed_if_free(&Identity).expect("checked"));
        assert_eq!(fs::read(&record).expect("read record"), before);
        drop(hold);
        // Free once the hold is gone, after any child that shared it execs.
        let written = (0..500).any(|_| {
            let written = rewrite.save_sealed_if_free(&Identity).expect("written");
            if !written {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            written
        });
        assert!(written, "a free record was not rewritten");
        assert_ne!(fs::read(&record).expect("read record"), before);
        drop(lock_when_free(&record));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A save that keeps the record held publishes the new file locked and
    /// takes it into the hold before the folder sync, so a sync that fails
    /// after the rename still leaves the record at the path held.
    #[cfg(unix)]
    #[test]
    fn a_kept_save_holds_the_published_record_when_the_folder_sync_fails() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("sweep_kept_sync_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let _env = RestoreEnvVar::set("ETUDE_STATE_DIR", &dir);
        struct Identity;
        impl Sealer for Identity {
            fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plaintext.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }
        let j = Journal {
            id: "kept-sync".into(),
            tool: "test".into(),
            root: PathBuf::from("/tmp/root"),
            ..Journal::default()
        };
        j.save_sealed(&Identity).expect("first save");
        let record = j.path().expect("record path");
        let first = fs::metadata(&record).expect("stat first");

        let mut hold = None;
        SYNC_DIR_FAILS.with(|fails| fails.set(true));
        let saved = j.save_sealed_keeping(&Identity, &mut hold);
        assert!(saved.is_err(), "the injected sync failure is reported");
        let held = hold.expect("the published record is held");
        let published = fs::metadata(&record).expect("stat published");
        use std::os::unix::fs::MetadataExt;
        assert_ne!(first.ino(), published.ino(), "the rename happened");
        assert_eq!(held.metadata().expect("stat held").ino(), published.ino());
        let other = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&record)
            .expect("open the record");
        assert!(
            matches!(other.try_lock(), Err(fs::TryLockError::WouldBlock)),
            "the record came free when its folder sync failed"
        );
        drop(held);
        drop(other);
        drop(lock_when_free(&record));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_sealed_discards_prior_progress_frames() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir =
            std::env::temp_dir().join(format!("sweep_progress_discard_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &dir) };

        struct Identity;
        impl Sealer for Identity {
            fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plaintext.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }

        let mut j = Journal {
            id: "discard".into(),
            tool: "test".into(),
            root: PathBuf::from("/tmp/root"),
            entries: vec![Entry {
                from: PathBuf::from("/tmp/root/a"),
                to: PathBuf::from("/tmp/root/b"),
                method: Method::Rename,
                size: 1,
                mtime_secs: 0,
                inode: 1,
                edge_hash: 0,
                state: EntryState::Planned,

                tag: None,
            }],
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Default::default(),
        };
        j.save_sealed(&Identity).expect("base");
        j.record_done(0, Method::Rename, &Identity)
            .expect("progress");

        // Simulate undo: entry is no longer done; caller persists via save_sealed.
        // Undo reverses, which is Reversed — not Planned. Planned would say
        // apply never moved it, which is a different situation entirely.
        j.entries[0].state = EntryState::Reversed;
        j.save_sealed(&Identity).expect("re-save after undo");

        let back = Journal::load_sealed("test", "discard", &Identity).expect("reload");
        assert!(
            !back.entries[0].is_moved(),
            "stale progress resurrected a cleared done bit"
        );

        let _ = fs::remove_dir_all(&dir);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
    }

    /// The defect in issue #3: a journal cut off mid-way through its last
    /// progress frame (exactly what a crash leaves behind, since the move
    /// for that entry already succeeded before the frame write started)
    /// must be refused outright, not half-loaded with the interrupted
    /// entry silently downgraded to "not done". A silent downgrade is worse
    /// than a refusal: `undo` would see `done: false`, skip the file, and
    /// leave it stranded at its destination without a word.
    #[test]
    fn a_torn_tail_keeps_the_complete_frames_and_says_it_was_torn() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("sweep_progress_trunc_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &dir) };

        struct Identity;
        impl Sealer for Identity {
            fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plaintext.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }

        let j = Journal {
            id: "trunc".into(),
            tool: "test".into(),
            root: PathBuf::from("/tmp/root"),
            entries: vec![
                Entry {
                    from: PathBuf::from("/tmp/root/a"),
                    to: PathBuf::from("/tmp/root/g/a"),
                    method: Method::Rename,
                    size: 1,
                    mtime_secs: 0,
                    inode: 1,
                    edge_hash: 0,
                    state: EntryState::Planned,

                    tag: None,
                },
                Entry {
                    from: PathBuf::from("/tmp/root/b"),
                    to: PathBuf::from("/tmp/root/g/b"),
                    method: Method::Rename,
                    size: 1,
                    mtime_secs: 0,
                    inode: 2,
                    edge_hash: 0,
                    state: EntryState::Planned,

                    tag: None,
                },
            ],
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Default::default(),
        };
        j.save_sealed(&Identity).expect("base journal");
        // Both moves genuinely completed on disk. record_done is only ever
        // called after move_one returns Ok (see apply's ordering rule).
        // Both progress frames were fully appended and fsynced here.
        j.record_done(0, Method::Rename, &Identity)
            .expect("record entry 0 done");
        j.record_done(1, Method::Rename, &Identity)
            .expect("record entry 1 done");

        // Simulate a crash that cut the file mid-write of the *last* frame:
        // chop a few trailing bytes off, landing inside entry 1's frame
        // rather than on a frame boundary. Entry 0's frame is untouched and
        // fully intact.
        let full = fs::read(j.path().unwrap()).expect("read journal");
        assert!(
            full.len() > 4,
            "test setup: journal too short to truncate meaningfully"
        );
        let truncated = &full[..full.len() - 3];
        fs::write(j.path().unwrap(), truncated).expect("write truncated journal");

        // The property: no move that completed on disk may end up invisible
        // to undo. There are two ways to honour it, and the code changed
        // from the first to the second.
        //
        // Refusing the whole journal honours it loudly and expensively: no
        // entry is downgraded, but nothing is recovered either, and every
        // file the complete frames describe stays at its destination. A CI
        // artifact showed 143 complete frames voided by a 4-byte tail.
        //
        // Replaying the complete frames and stopping at the tear honours it
        // too, and this is why: apply moves a file and only then appends its
        // frame, so a partial frame means that entry's move happened and was
        // not recorded. That entry is left Planned -- and it is necessarily
        // the FIRST Planned entry, since every earlier one has a complete
        // frame. undo's successor-entry recovery covers exactly the first
        // Planned entry. So the file is not skipped; it is recovered by the
        // path built for it. `apply_undo.rs` proves that end to end against
        // real files, because this test has no filesystem to check.
        //
        // What must never happen is a silent downgrade, so the loss of the
        // tail has to be visible on the journal itself.
        let loaded = Journal::load_sealed("test", "trunc", &Identity)
            .expect("a torn tail must not void the whole journal");

        assert!(
            loaded.entries[0].is_moved(),
            "entry 0's frame was complete and sealed. Dropping it strands a file \
             that undo could have restored, which is what voiding the journal did"
        );
        assert_eq!(
            loaded.entries[1].state,
            EntryState::Planned,
            "entry 1's frame was cut mid-write, so nothing durable says it moved"
        );
        assert!(
            loaded.progress_tail_damaged,
            "a journal that lost its tail must say so. Loading it as though it \
             were whole is the silent downgrade this test exists to prevent"
        );

        let _ = fs::remove_dir_all(&dir);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
    }

    /// A clean end of file (the file ends exactly on a frame boundary, as it
    /// does after a normal save with no progress yet, or after a crash that
    /// landed cleanly on a frame boundary before a later move ever started)
    /// is not damage and must still load normally. Only a torn frame is
    /// refused.
    #[test]
    fn clean_end_of_progress_frames_is_not_treated_as_damage() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("sweep_progress_clean_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &dir) };

        struct Identity;
        impl Sealer for Identity {
            fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plaintext.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }

        let j = Journal {
            id: "clean".into(),
            tool: "test".into(),
            root: PathBuf::from("/tmp/root"),
            entries: vec![
                Entry {
                    from: PathBuf::from("/tmp/root/a"),
                    to: PathBuf::from("/tmp/root/g/a"),
                    method: Method::Rename,
                    size: 1,
                    mtime_secs: 0,
                    inode: 1,
                    edge_hash: 0,
                    state: EntryState::Planned,

                    tag: None,
                },
                Entry {
                    from: PathBuf::from("/tmp/root/b"),
                    to: PathBuf::from("/tmp/root/g/b"),
                    method: Method::Rename,
                    size: 1,
                    mtime_secs: 0,
                    inode: 2,
                    edge_hash: 0,
                    state: EntryState::Planned,

                    tag: None,
                },
            ],
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Default::default(),
        };
        j.save_sealed(&Identity).expect("base journal");
        j.record_done(0, Method::Rename, &Identity)
            .expect("record entry 0 done");
        // Entry 1 was never even attempted. A crash landed cleanly between
        // the two moves. No bytes for it exist at all, so this is not a
        // torn frame.

        let back = Journal::load_sealed("test", "clean", &Identity).expect("clean load");
        assert!(
            back.entries[0].is_moved(),
            "entry 0's completed move was lost"
        );
        assert!(
            !back.entries[1].is_moved(),
            "entry 1 was reported done despite never being recorded"
        );

        let _ = fs::remove_dir_all(&dir);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
    }

    /// Journals written before length-framing must still load after upgrade.
    /// Otherwise in-flight undo breaks until TTL prunes them.
    #[test]
    fn load_sealed_reads_legacy_unframed_journals() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("sweep_legacy_journal_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &dir) };

        struct Identity;
        impl Sealer for Identity {
            fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plaintext.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }

        let j = Journal {
            id: "legacy".into(),
            tool: "test".into(),
            root: PathBuf::from("/tmp/root"),
            entries: vec![
                Entry {
                    from: PathBuf::from("/tmp/root/a"),
                    to: PathBuf::from("/tmp/root/b"),
                    method: Method::Rename,
                    size: 12,
                    mtime_secs: 99,
                    inode: 7,
                    edge_hash: 1234,
                    state: EntryState::Moved,

                    tag: None,
                },
                Entry {
                    from: PathBuf::from("/tmp/root/c"),
                    to: PathBuf::from("/tmp/root/d"),
                    method: Method::CopyUnlink,
                    size: 3,
                    mtime_secs: 1,
                    inode: 2,
                    edge_hash: 5,
                    state: EntryState::Planned,

                    tag: None,
                },
            ],
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Default::default(),
        };
        // Pre-framing write_bytes: sealed blob only, no length prefix.
        let sealed = Identity.seal(j.encode().as_bytes()).expect("seal legacy");
        fs::write(j.path().unwrap(), sealed).expect("write legacy journal");

        let back = Journal::load_sealed("test", "legacy", &Identity).expect("load legacy");
        assert_eq!(back.entries.len(), 2);
        assert_eq!(back.entries[0].from, j.entries[0].from);
        assert_eq!(back.entries[0].to, j.entries[0].to);
        assert!(back.entries[0].is_moved(), "done entry lost on legacy load");
        assert_eq!(back.entries[1].method, Method::CopyUnlink);
        assert!(
            !back.entries[1].is_moved(),
            "not-done entry flipped on legacy load"
        );

        let _ = fs::remove_dir_all(&dir);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
    }

    #[test]
    fn state_file_lock_stays_on_one_writable_regular_file() {
        let dir = std::env::temp_dir().join(format!("etude-state-lock-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let first = lock_state_file(&dir).unwrap();
        let name = dir.join(".sweep-state.lock");
        let second = fs::File::options().write(true).open(&name).unwrap();
        assert!(matches!(
            second.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(first);
        drop(second);
        drop(lock_when_free(&name));
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn state_paths_preserve_non_unicode_and_require_a_configured_location() {
        use std::os::unix::ffi::OsStringExt;
        const CHILD: &str = "ETUDE_STATE_PATH_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let test = "journal::tests::state_paths_preserve_non_unicode_and_require_a_configured_location";
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test])
                .env("ETUDE_JOURNAL_KEY", "34".repeat(32))
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "{}",
                String::from_utf8_lossy(&child.stderr)
            );
            assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
            return;
        }
        let _lock = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let raw = PathBuf::from(std::ffi::OsString::from_vec(b"/state-\xff".to_vec()));
        let _home = RestoreEnvVar::unset("HOME");
        let _xdg = RestoreEnvVar::unset("XDG_STATE_HOME");
        let _state = RestoreEnvVar::unset("ETUDE_STATE_DIR");
        assert!(
            state_dir()
                .unwrap_err()
                .to_string()
                .contains("ETUDE_STATE_DIR")
        );
        {
            let _override = RestoreEnvVar::set("ETUDE_STATE_DIR", &raw);
            assert_eq!(state_dir().unwrap(), raw);
        }
        #[cfg(target_os = "linux")]
        {
            let _xdg = RestoreEnvVar::set("XDG_STATE_HOME", &raw);
            assert_eq!(state_dir().unwrap(), raw.join("etudes"));
        }
        let _home = RestoreEnvVar::set("HOME", &raw);
        assert!(state_dir().unwrap().starts_with(raw));
    }

    /// Issue #23's contract: the un-overridden default is the macOS
    /// convention, not the old XDG path. Testing HOME directly rather than
    /// spawning the real binary -- an earlier attempt at this hung a live
    /// shell on a real keychain prompt, because overriding HOME while a real
    /// binary still calls /usr/bin/security is a system-level operation, not
    /// a contained one. state_dir() only reads an env var; nothing here
    /// touches the keychain.
    ///
    /// Restores whatever HOME was before it, rather than blindly removing
    /// it. A review pointed out that env vars are process-global and cargo
    /// runs tests on multiple threads in one process; STATE_DIR_LOCK
    /// serializes these tests against each other, but not against some
    /// unrelated test elsewhere in the crate reading HOME at the exact
    /// moment one of these had removed it. Restoring what was actually
    /// there closes that gap instead of assuming HOME is unset to begin
    /// with, which on a real machine it never is.
    struct RestoreEnvVar {
        name: &'static str,
        prior: Option<std::ffi::OsString>,
    }
    impl RestoreEnvVar {
        fn set(name: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
            let prior = std::env::var_os(name);
            unsafe { std::env::set_var(name, value) };
            Self { name, prior }
        }
        fn unset(name: &'static str) -> Self {
            let prior = std::env::var_os(name);
            unsafe { std::env::remove_var(name) };
            Self { name, prior }
        }
    }
    impl Drop for RestoreEnvVar {
        fn drop(&mut self) {
            match self.prior.take() {
                Some(v) => unsafe { std::env::set_var(self.name, v) },
                None => unsafe { std::env::remove_var(self.name) },
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn the_default_state_dir_is_application_support_not_xdg() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _override = RestoreEnvVar::unset("ETUDE_STATE_DIR");
        let fake_home = std::env::temp_dir().join(format!("etudes_home_{}", std::process::id()));
        let _home = RestoreEnvVar::set("HOME", &fake_home);

        let got = state_dir().unwrap();

        assert_eq!(
            got,
            fake_home.join("Library/Application Support/etudes"),
            "the un-overridden default must be the macOS convention, got {got:?}"
        );
    }

    /// On macOS, XDG_STATE_HOME is ignored so a shell profile setting it
    /// does not move journals away from ~/Library/Application Support/etudes.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn xdg_state_home_is_no_longer_read() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _override = RestoreEnvVar::unset("ETUDE_STATE_DIR");
        let fake_home =
            std::env::temp_dir().join(format!("etudes_home_xdg_{}", std::process::id()));
        let _home = RestoreEnvVar::set("HOME", &fake_home);
        let _xdg = RestoreEnvVar::set("XDG_STATE_HOME", "/somewhere/that/must/be/ignored");

        let got = state_dir().unwrap();

        assert_eq!(
            got,
            fake_home.join("Library/Application Support/etudes"),
            "XDG_STATE_HOME must not affect the macOS default, got {got:?}"
        );
    }

    #[test]
    fn linux_xdg_state_home_rules_and_legacy_fallback() {
        let fake_home =
            std::env::temp_dir().join(format!("etudes_linux_xdg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&fake_home);
        fs::create_dir_all(&fake_home).unwrap();

        // Unset, empty, or relative XDG_STATE_HOME falls back to $HOME/.local/state/etudes.
        let default_expected = fake_home.join(".local/state/etudes");
        for value in [None, Some(""), Some("relative/state"), Some("./state")] {
            let (chosen, notice) = resolve_linux_state_dir(&fake_home, value.map(Path::new));
            assert_eq!(chosen, default_expected, "value={value:?}");
            assert!(notice.is_none(), "value={value:?}");
        }

        // Absolute XDG_STATE_HOME is honored.
        let custom_xdg = fake_home.join("custom-state");
        let (chosen, notice) = resolve_linux_state_dir(&fake_home, Some(&custom_xdg));
        assert_eq!(chosen, custom_xdg.join("etudes"));
        assert!(notice.is_none());

        // Existing legacy ~/Library/Application Support/etudes is kept when XDG does not exist.
        let legacy = fake_home.join("Library/Application Support/etudes");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("sweep-old.journal"), b"legacy").unwrap();
        let (chosen, notice) = resolve_linux_state_dir(&fake_home, None);
        assert_eq!(chosen, legacy);
        let (old, new) = notice.expect("fallback must produce a move notice");
        assert_eq!(old, legacy);
        assert_eq!(new, default_expected);
        let msg = legacy_linux_state_notice(&old, &new);
        assert!(msg.contains("mkdir -p -- "), "{msg}");
        assert!(msg.contains("mv -- "), "{msg}");
        assert!(msg.contains("Library/Application Support/etudes"), "{msg}");

        // Once the new XDG directory exists, the XDG path wins with no notice.
        fs::create_dir_all(&default_expected).unwrap();
        let (chosen, notice) = resolve_linux_state_dir(&fake_home, None);
        assert_eq!(chosen, default_expected);
        assert!(notice.is_none());

        let _ = fs::remove_dir_all(&fake_home);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_state_dir_uses_xdg_and_keeps_existing_legacy_state() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _override = RestoreEnvVar::unset("ETUDE_STATE_DIR");
        let fake_home =
            std::env::temp_dir().join(format!("etudes_linux_home_{}", std::process::id()));
        let _ = fs::remove_dir_all(&fake_home);
        fs::create_dir_all(&fake_home).unwrap();
        let _home = RestoreEnvVar::set("HOME", &fake_home);

        // Default: $HOME/.local/state/etudes when XDG_STATE_HOME is unset.
        let _xdg = RestoreEnvVar::unset("XDG_STATE_HOME");
        assert_eq!(state_dir().unwrap(), fake_home.join(".local/state/etudes"));

        // Explicit absolute XDG_STATE_HOME wins over default.
        let xdg_dir = fake_home.join("xdg");
        let _xdg2 = RestoreEnvVar::set("XDG_STATE_HOME", &xdg_dir);
        assert_eq!(state_dir().unwrap(), xdg_dir.join("etudes"));

        // Relative XDG_STATE_HOME is ignored per XDG Base Directory Spec.
        let _xdg3 = RestoreEnvVar::set("XDG_STATE_HOME", "not/absolute");
        assert_eq!(state_dir().unwrap(), fake_home.join(".local/state/etudes"));
        drop(_xdg3);
        drop(_xdg2);

        // Existing legacy ~/Library/Application Support/etudes is kept and not migrated.
        let legacy = fake_home.join("Library/Application Support/etudes");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("sweep-keep.journal"), b"keep").unwrap();
        migrate_legacy_state_dir();
        assert_eq!(state_dir().unwrap(), legacy);
        assert!(legacy.join("sweep-keep.journal").exists());

        let _ = fs::remove_dir_all(&fake_home);
    }

    /// ETUDE_STATE_DIR still wins over everything -- the override this test
    /// suite itself depends on throughout, unrelated to which OS convention
    /// the un-overridden default follows.
    #[test]
    fn etude_state_dir_still_overrides_the_default() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let explicit = std::env::temp_dir().join(format!("etudes_explicit_{}", std::process::id()));
        let _override = RestoreEnvVar::set("ETUDE_STATE_DIR", &explicit);

        let got = state_dir().unwrap();

        assert_eq!(got, explicit, "an explicit override must still win");
    }

    /// The macOS migration itself: an old journal at the legacy path must still be
    /// reachable after the default moves, not silently orphaned. One
    /// fs::rename of the whole directory, checked by reading the journal
    /// back from its NEW location afterward -- not just checking that a
    /// path no longer exists, which would pass even if the migration lost
    /// the file rather than moving it.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn a_legacy_journal_is_migrated_forward_and_still_readable() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _override = RestoreEnvVar::unset("ETUDE_STATE_DIR");
        let fake_home = std::env::temp_dir().join(format!("etudes_migrate_{}", std::process::id()));
        let _ = fs::remove_dir_all(&fake_home);
        let legacy = fake_home.join(".local/state/etudes");
        fs::create_dir_all(&legacy).expect("mkdir legacy");
        fs::write(legacy.join("sweep-old-id.journal"), b"legacy content").expect("write");
        let _home = RestoreEnvVar::set("HOME", &fake_home);

        migrate_legacy_state_dir();

        let new_path = fake_home
            .join("Library/Application Support/etudes")
            .join("sweep-old-id.journal");
        let content = fs::read(&new_path);
        let _ = fs::remove_dir_all(&fake_home);

        assert_eq!(
            content.expect("migrated journal must be readable at the new path"),
            b"legacy content",
            "the migrated file's content must be intact, not just present"
        );
    }

    /// A caller with an explicit ETUDE_STATE_DIR is not migrated. They have
    /// their own idea of where state lives; moving a directory they never
    /// asked about would be a surprise in the other direction.
    #[test]
    fn migration_does_not_run_when_etude_state_dir_is_set() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let fake_home =
            std::env::temp_dir().join(format!("etudes_nomigrate_{}", std::process::id()));
        let _ = fs::remove_dir_all(&fake_home);
        let legacy = fake_home.join(".local/state/etudes");
        fs::create_dir_all(&legacy).expect("mkdir legacy");
        fs::write(legacy.join("sweep-old-id.journal"), b"legacy content").expect("write");
        let _home = RestoreEnvVar::set("HOME", &fake_home);
        let explicit = std::env::temp_dir().join(format!("etudes_override_{}", std::process::id()));
        let _override = RestoreEnvVar::set("ETUDE_STATE_DIR", &explicit);

        migrate_legacy_state_dir();

        let legacy_still_there = legacy.join("sweep-old-id.journal").exists();
        let _ = fs::remove_dir_all(&fake_home);

        assert!(
            legacy_still_there,
            "an explicit ETUDE_STATE_DIR must leave the legacy directory untouched"
        );
    }

    #[test]
    fn purged_entries_round_trip_and_replay_from_progress_frames() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("journal_purged_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _env = RestoreEnvVar::set("ETUDE_STATE_DIR", &dir);

        struct Identity;
        impl Sealer for Identity {
            fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plaintext.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }

        let entry = |name: &str, state| Entry {
            from: PathBuf::from(format!("/r/{name}")),
            to: PathBuf::from(format!("/r/h/{name}")),
            method: Method::Rename,
            size: 1,
            mtime_secs: 1,
            inode: 1,
            edge_hash: 1,
            state,
            tag: None,
        };
        let j = Journal {
            id: "purged-test".into(),
            tool: "stash".into(),
            root: PathBuf::from("/r"),
            entries: vec![
                entry("a", EntryState::Planned),
                entry("b", EntryState::Planned),
                entry("c", EntryState::Planned),
            ],
            ..Journal::default()
        };
        j.save_sealed(&Identity).unwrap();
        j.record_done(0, Method::Rename, &Identity).unwrap();
        j.record_done(1, Method::Rename, &Identity).unwrap();
        j.record_done(2, Method::Rename, &Identity).unwrap();
        j.record_purged(0, &Identity).unwrap();
        j.record_undone(2, &Identity).unwrap();

        let back = Journal::load_sealed("stash", "purged-test", &Identity).unwrap();
        assert_eq!(back.entries[0].state, EntryState::Purged);
        assert_eq!(back.entries[1].state, EntryState::Moved);
        assert_eq!(back.entries[2].state, EntryState::Reversed);
        assert!(!back.entries[0].is_moved());

        // Saving whole keeps EntryState::Purged and encodes it cleanly.
        let encoded = back.encode();
        assert!(encoded.starts_with("sweep-journal 3\n"));
        let decoded = Journal::decode(&encoded).unwrap();
        assert_eq!(decoded.entries[0].state, EntryState::Purged);

        // Purging an entry that was not moved (Planned or already Purged) is rejected.
        back.save_sealed(&Identity).unwrap();
        back.record_purged(0, &Identity).unwrap();
        assert!(Journal::load_sealed("stash", "purged-test", &Identity).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_partly_purged_round_trips_and_marks_journal_unfinished() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir =
            std::env::temp_dir().join(format!("journal_partly_purged_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _env = RestoreEnvVar::set("ETUDE_STATE_DIR", &dir);

        struct Identity;
        impl Sealer for Identity {
            fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plaintext.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }

        let entry = |name: &str, state| Entry {
            from: PathBuf::from(format!("/r/{name}")),
            to: PathBuf::from(format!("/r/h/{name}")),
            method: Method::Rename,
            size: 1,
            mtime_secs: 1,
            inode: 1,
            edge_hash: 1,
            state,
            tag: None,
        };
        let j = Journal {
            id: "partly-purged-test".into(),
            tool: "stash".into(),
            root: PathBuf::from("/r"),
            entries: vec![
                entry("dir", EntryState::Planned),
                entry("sibling", EntryState::Planned),
            ],
            ..Journal::default()
        };
        j.save_sealed(&Identity).unwrap();
        j.record_done(0, Method::Rename, &Identity).unwrap();
        j.record_done(1, Method::Rename, &Identity).unwrap();
        j.record_partly_purged(0, &Identity).unwrap();
        j.record_undone(1, &Identity).unwrap();

        let back = Journal::load_sealed("stash", "partly-purged-test", &Identity).unwrap();
        assert_eq!(back.entries[0].state, EntryState::PartlyPurged);
        assert_eq!(back.entries[1].state, EntryState::Reversed);
        assert!(!back.entries[0].is_moved());
        assert!(!is_finished(&back));
        assert_eq!(back.summary().state, JournalState::PartlyReversed);
        assert_eq!(
            Journal::peek_sealed_root("stash", "partly-purged-test", &Identity),
            Some(PathBuf::from("/r"))
        );

        let encoded = back.encode();
        assert!(encoded.starts_with("sweep-journal 3\n"));
        let decoded = Journal::decode(&encoded).unwrap();
        assert_eq!(decoded.entries[0].state, EntryState::PartlyPurged);
        assert!(!is_finished(&decoded));

        // Write-ahead transitions: PartlyPurged -> Moved (purge_reverted),
        // then PartlyPurged -> Purged (completed deletion).
        j.record_purge_reverted(0, &Identity).unwrap();
        let reverted = Journal::load_sealed("stash", "partly-purged-test", &Identity).unwrap();
        assert_eq!(reverted.entries[0].state, EntryState::Moved);
        assert!(reverted.entries[0].is_moved());
        assert!(!is_finished(&reverted));

        j.record_partly_purged(0, &Identity).unwrap();
        j.record_purged(0, &Identity).unwrap();
        let finished = Journal::load_sealed("stash", "partly-purged-test", &Identity).unwrap();
        assert_eq!(finished.entries[0].state, EntryState::Purged);
        assert!(is_finished(&finished));

        // Legacy pre-framing single-blob journal fallback in peek_sealed_root.
        let legacy = Journal {
            id: "legacy-peek-test".into(),
            tool: "stash".into(),
            root: PathBuf::from("/legacy-root"),
            entries: vec![entry("a", EntryState::Moved)],
            ..Journal::default()
        };
        let legacy_path = dir.join("stash-legacy-peek-test.journal");
        fs::write(
            &legacy_path,
            Identity.seal(legacy.encode().as_bytes()).unwrap(),
        )
        .unwrap();
        assert_eq!(
            Journal::peek_sealed_root("stash", "legacy-peek-test", &Identity),
            Some(PathBuf::from("/legacy-root"))
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_candidates_unordered_as_separates_read_receipt_category() {
        let _guard = STATE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("journal_scan_cat_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _env = RestoreEnvVar::set("ETUDE_STATE_DIR", &dir);

        struct Identity;
        impl Sealer for Identity {
            fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plaintext.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }

        let j = Journal {
            id: "one".into(),
            tool: "stash".into(),
            root: PathBuf::from("/r"),
            ..Journal::default()
        };
        j.save_sealed(&Identity).unwrap();

        crate::scan::reset_receipt();
        let found = all_candidates_unordered_as("journal_store_enumeration").unwrap();
        assert_eq!(found.len(), 1);
        let receipt = crate::scan::receipt_json();
        assert!(
            !receipt.contains("\"directory_enumeration\""),
            "unexpected directory_enumeration in {receipt}"
        );
        assert!(
            receipt.contains("\"journal_store_enumeration\""),
            "expected journal_store_enumeration in {receipt}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod metadata_tests {
    use super::*;

    fn stash_journal(metadata: Metadata) -> Journal {
        Journal {
            id: "1-2-3-ab".into(),
            tool: "stash".into(),
            root: PathBuf::from("/tmp/root"),
            entries: vec![Entry {
                from: PathBuf::from("/tmp/root/a.txt"),
                to: PathBuf::from("/tmp/root/.stash-0-x/a.txt"),
                method: Method::Rename,
                size: 3,
                mtime_secs: 1,
                inode: 2,
                edge_hash: 4,
                state: EntryState::Moved,
                tag: None,
            }],
            metadata,
            ..Journal::default()
        }
    }

    #[test]
    fn reason_and_expiry_round_trip_through_the_base_frame() {
        let metadata = Metadata {
            reason: Some("demo at 3pm \\ with a backslash".into()),
            expires_at: Some(1_900_000_000),
            ..Metadata::default()
        };
        let text = stash_journal(metadata.clone()).encode();
        assert!(text.contains("\nreason\t"), "{text}");
        assert!(text.contains("\nexpires\t1900000000\n"), "{text}");
        let back = Journal::decode(&text).unwrap();
        assert_eq!(back.metadata, metadata);
        assert_eq!(back.entries.len(), 1);
    }

    #[test]
    fn pre_epoch_time_uses_the_released_zero_field_and_a_signed_extension() {
        let mut j = stash_journal(Default::default());
        j.entries[0].mtime_secs = -63_158_400;
        let encoded = j.encode();
        let mv = encoded
            .lines()
            .find(|line| line.starts_with("mv\t"))
            .unwrap();
        assert_eq!(mv.split('\t').nth(5), Some("0"));
        assert_eq!(
            Journal::decode(&encoded).unwrap().entries[0].mtime_secs,
            -63_158_400
        );
        let legacy = encoded
            .lines()
            .filter(|l| !l.starts_with("mtime\t"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(Journal::decode(&legacy).unwrap().entries[0].mtime_secs, 0);
    }

    #[test]
    fn original_mode_is_a_base_line_skipped_by_the_released_reader() {
        let mut j = stash_journal(Default::default());
        let released = j.encode();
        j.metadata.original_modes.insert(0, 0o600);
        let encoded = j.encode();
        assert_eq!(
            Journal::decode(&encoded).unwrap().metadata.original_modes[&0],
            0o600
        );
        // stash-v0.5.5 Journal::decode dispatches on the first field and its
        // wildcard arm ignores the entire unknown line. All known lines,
        // including the header and the move's field count, must be identical.
        let mut known = String::new();
        assert!(encoded.lines().any(|line| line == "mode\t0\t600"));
        for line in encoded.lines() {
            if matches!(
                line.split('\t').next(),
                Some(
                    "sweep-journal 2"
                        | "identity"
                        | "root"
                        | "mv"
                        | "dir"
                        | "guard"
                        | "reason"
                        | "expires"
                        | "digest"
                )
            ) {
                known.push_str(line);
                known.push('\n');
            }
        }
        assert_eq!(known, released);
    }

    #[test]
    fn a_journal_without_metadata_encodes_exactly_as_before_and_loads_with_none() {
        let text = stash_journal(Metadata::default()).encode();
        assert!(!text.contains("reason\t") && !text.contains("expires\t"));
        assert_eq!(
            Journal::decode(&text).unwrap().metadata,
            Metadata::default()
        );
        // A v1 journal, as written before metadata existed.
        let v1 = "sweep-journal 1\nroot\t/r\nmv\t/r/a\t/r/G/a\trename\t1\t1\t1\t1\t1\n";
        assert_eq!(Journal::decode(v1).unwrap().metadata, Metadata::default());
    }

    #[test]
    fn a_damaged_metadata_line_refuses_the_journal() {
        let good = stash_journal(Metadata {
            reason: None,
            expires_at: Some(5),
            ..Metadata::default()
        })
        .encode();
        let bad = good.replace("expires\t5", "expires\tsoon");
        assert!(Journal::decode(&bad).is_err());
        let control = good.replace("expires\t5", "reason\tbell\u{7}");
        assert!(Journal::decode(&control).is_err());
    }

    #[test]
    fn reasons_are_bounded_and_free_of_control_characters() {
        assert!(valid_reason("screen share").is_ok());
        assert!(valid_reason("").is_err());
        assert!(valid_reason("   ").is_err());
        assert!(valid_reason("tab\there").is_err());
        assert!(valid_reason(&"x".repeat(MAX_REASON_BYTES)).is_ok());
        assert!(valid_reason(&"x".repeat(MAX_REASON_BYTES + 1)).is_err());
    }
}
