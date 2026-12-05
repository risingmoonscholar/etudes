//! Undo records for things a tool made: the folder `unpack` published and the
//! archive `pack` published.
//!
//! Sweep and stash move what already exists, and their undo moves it back.
//! Unpack and pack create something new from a source they never touch, so
//! undoing them means deleting what was made. That is only safe while it is
//! still exactly what was made, so the record keeps, for every created item,
//! its device, inode, size, modified time, edge hash and the SHA-256 of its
//! whole content, and [`undo`] deletes nothing unless every item that is
//! still there matches and nothing else has appeared beside them.
//!
//! The rule: **undo never deletes bytes it did not record.** A changed file,
//! a replaced file, or a file the tool did not make stops the whole undo
//! before anything is removed. An item that is already gone holds nothing to
//! lose and does not stop it.
//!
//! One record holds one entry per created item, a folder before what is
//! inside it, so walking the entries backwards removes a folder's contents
//! before the folder. Folders are also listed in `created_directories` with
//! their identity; that is how an entry is known to be a folder.

use crate::journal::{
    self, CreatedDigest, CreatedDirectory, Entry, EntryState, Journal, JournalError, Metadata,
    Method, Sealer,
};
use crate::sha256::Sha256;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// The most paths named in one [`Changed`] report.
pub const MAX_EXAMPLES: usize = 5;

/// What was written to the journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub id: String,
    pub files: usize,
    pub directories: usize,
}

#[derive(Debug)]
pub enum RecordError {
    /// The created item could not be read back.
    Io(io::Error),
    /// The record could not be sealed or saved.
    Journal(JournalError),
    /// The tree holds something a record cannot describe.
    Unsupported(&'static str),
}

impl std::fmt::Display for RecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Journal(error) => write!(f, "{error}"),
            Self::Unsupported(what) => f.write_str(what),
        }
    }
}

fn new_id(seed: &Path) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in seed.to_string_lossy().as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("{nanos}-{}-{n}-{h:x}", std::process::id())
}

/// SHA-256 of a regular file's bytes, opened without following a link.
fn file_digest(path: &Path) -> io::Result<[u8; 32]> {
    use crate::open_flags::O_NOFOLLOW;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buffer[..n]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(hasher.finish())
}

/// The content identity of a file or link: a file's bytes, a link's target.
fn digest(path: &Path, metadata: &fs::Metadata) -> io::Result<[u8; 32]> {
    if metadata.file_type().is_symlink() {
        use std::os::unix::ffi::OsStrExt;
        let target = fs::read_link(path)?;
        let mut hasher = Sha256::new();
        hasher.update(target.as_os_str().as_bytes());
        Ok(hasher.finish())
    } else {
        file_digest(path)
    }
}

/// Set a path's permission bits without following a link.
#[cfg(target_os = "macos")]
fn set_mode_nofollow(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    const AT_FDCWD: core::ffi::c_int = -2;
    const AT_SYMLINK_NOFOLLOW: core::ffi::c_int = 0x20;
    unsafe extern "C" {
        fn fchmodat(
            fd: core::ffi::c_int,
            path: *const core::ffi::c_char,
            mode: u16,
            flag: core::ffi::c_int,
        ) -> core::ffi::c_int;
    }
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path holds a NUL byte"))?;
    // SAFETY: `path` is a valid NUL-terminated string for the whole call.
    if unsafe { fchmodat(AT_FDCWD, path.as_ptr(), mode as u16, AT_SYMLINK_NOFOLLOW) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
struct PinnedMode {
    file: fs::File,
    original: u32,
    changed: bool,
}

#[cfg(target_os = "linux")]
impl PinnedMode {
    fn set(&self, mode: u32) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::PermissionsExt;
        // fchmod on O_PATH returns EBADF. fchmodat with AT_EMPTY_PATH
        // changes that very inode, even if its name is replaced.
        // https://man7.org/linux/man-pages/man2/open.2.html
        // https://man7.org/linux/man-pages/man2/fchmodat.2.html
        // https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/fcntl.h
        unsafe extern "C" {
            fn fchmodat(fd: i32, path: *const std::ffi::c_char, mode: u32, flags: i32) -> i32;
        }
        let fd = self.file.as_raw_fd();
        // SAFETY: the descriptor is live and the empty C string is static.
        if unsafe { fchmodat(fd, c"".as_ptr(), mode, 0x1000) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if !matches!(
            error.kind(),
            io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
        ) {
            return Err(error);
        }
        // Older kernels/libcs lack empty-path chmod. Use the descriptor
        // path just as libc does for no-follow chmod, after checking fstat.
        // https://github.com/bminor/glibc/blob/master/sysdeps/unix/sysv/linux/fchmodat.c
        // https://github.com/ifduyue/musl/blob/v1.2.5/src/stat/fchmodat.c
        fs::set_permissions(
            format!("/proc/self/fd/{fd}"),
            fs::Permissions::from_mode(mode),
        )
    }

    fn restore(&mut self) -> io::Result<()> {
        self.set(self.original)?;
        self.changed = false;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
impl Drop for PinnedMode {
    fn drop(&mut self) {
        if self.changed {
            let _ = self.restore();
        }
    }
}

/// Run `read` on `path`. An archive can hold a file whose mode gives even
/// its owner no read permission; reading such a file back fails, and then
/// nothing could show it unchanged. So when `read` is denied and `path` is a
/// regular file without the owner-read bit, the bit is added, `read` runs
/// again, and the file's mode is put back exactly. Only this user gains
/// access, and only for that long. Anything else that denies the read (an
/// ACL, another owner) is reported as the denial it is.
fn reading<T>(path: &Path, read: impl Fn() -> io::Result<T>) -> io::Result<T> {
    let denied = match read() {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => error,
        other => return other,
    };
    #[cfg(target_os = "macos")]
    {
        const OWNER_READ: u32 = 0o400;
        let before = fs::symlink_metadata(path)?;
        let mode = before.mode() & 0o7777;
        if !before.is_file() || mode & OWNER_READ != 0 {
            return Err(denied);
        }
        if set_mode_nofollow(path, mode | OWNER_READ).is_err() {
            return Err(denied);
        }
        let outcome = read();
        // Put the mode back on the same file, whatever the read said. If the
        // name now holds something else, that is not ours to change.
        let after = fs::symlink_metadata(path)?;
        if after.dev() != before.dev() || after.ino() != before.ino() {
            return Err(io::Error::other(
                "an item was replaced while it was being read",
            ));
        }
        set_mode_nofollow(path, mode)?;
        outcome
    }
    #[cfg(target_os = "linux")]
    {
        use crate::open_flags::{O_NOFOLLOW, open_path};
        let file = open_path(path, O_NOFOLLOW)?;
        let before = file.metadata()?;
        let original = before.mode() & 0o7777;
        if !before.is_file() || original & 0o400 != 0 {
            return Err(denied);
        }
        if original & 0o2000 != 0 {
            // chmod can silently strip SGID for a group outside ours. Keep
            // the file untouched unless both chmod calls can retain the bit.
            // https://man7.org/linux/man-pages/man2/fchmod.2.html
            // https://man7.org/linux/man-pages/man5/proc_pid_status.5.html
            let status = fs::read_to_string("/proc/thread-self/status")?;
            if !crate::linux_permissions::in_file_group(&status, before.gid()) {
                return Err(denied);
            }
        }
        let mut mode = PinnedMode {
            file,
            original,
            changed: false,
        };
        mode.set(original | 0o400)?;
        mode.changed = true;
        let outcome = read();
        mode.restore()?;
        let after = fs::symlink_metadata(path)?;
        if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
            return Err(io::Error::other(
                "an item was replaced while it was being read",
            ));
        }
        outcome
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Err(denied)
}

/// Every path under `dir`, a folder before its contents, in name order.
/// Nothing is followed.
fn walk(dir: &Path, out: &mut Vec<(PathBuf, fs::Metadata)>) -> io::Result<()> {
    let mut names: Vec<_> = fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<_>>()?;
    names.sort();
    for name in names {
        let path = dir.join(name);
        let metadata = fs::symlink_metadata(&path)?;
        let is_dir = metadata.is_dir();
        out.push((path.clone(), metadata));
        if is_dir {
            walk(&path, out)?;
        }
    }
    Ok(())
}

struct Builder {
    journal: Journal,
    files: usize,
    directories: usize,
}

impl Builder {
    fn new(tool: &str, root: &Path) -> Self {
        Self {
            journal: Journal {
                id: new_id(root),
                tool: tool.to_owned(),
                root: root.to_path_buf(),
                metadata: Metadata::default(),
                ..Journal::default()
            },
            files: 0,
            directories: 0,
        }
    }

    fn push(
        &mut self,
        source: &Path,
        path: &Path,
        metadata: &fs::Metadata,
        known: Option<[u8; 32]>,
    ) -> Result<(), RecordError> {
        self.push_at(source, path, path, metadata, known)
    }

    fn push_at(
        &mut self,
        source: &Path,
        read_path: &Path,
        record_path: &Path,
        metadata: &fs::Metadata,
        known: Option<[u8; 32]>,
    ) -> Result<(), RecordError> {
        let kind = metadata.file_type();
        let index = self.journal.entries.len();
        let ((size, mtime_secs, inode, edge_hash), read_back) = reading(read_path, || {
            let fingerprint = journal::fingerprint(read_path)?;
            let read_back = if known.is_none() && (kind.is_file() || kind.is_symlink()) {
                Some(digest(read_path, metadata)?)
            } else {
                None
            };
            Ok((fingerprint, read_back))
        })
        .map_err(RecordError::Io)?;
        if inode != metadata.ino() {
            return Err(RecordError::Unsupported(
                "an item changed while it was being recorded",
            ));
        }
        if kind.is_dir() {
            self.journal.created_directories.push(CreatedDirectory {
                path: record_path.to_path_buf(),
                device: metadata.dev(),
                inode,
            });
            self.directories += 1;
        } else if kind.is_file() || kind.is_symlink() {
            let sha256 = known
                .or(read_back)
                .expect("a file or link without a given digest was read back above");
            self.journal.metadata.created.push(CreatedDigest {
                index,
                sha256,
                device: metadata.dev(),
            });
            self.files += 1;
        } else {
            return Err(RecordError::Unsupported(
                "the output holds something that is not a file, folder or link",
            ));
        }
        self.journal.entries.push(Entry {
            from: source.to_path_buf(),
            to: record_path.to_path_buf(),
            method: Method::Create,
            size,
            mtime_secs,
            inode,
            edge_hash,
            state: EntryState::Moved,
            tag: None,
        });
        Ok(())
    }

    fn save(self, sealer: &dyn Sealer) -> Result<Recorded, RecordError> {
        self.journal
            .save_sealed(sealer)
            .map_err(RecordError::Journal)?;
        Ok(Recorded {
            id: self.journal.id,
            files: self.files,
            directories: self.directories,
        })
    }
}

/// Prepared created-tree undo record built from a staging folder prior to
/// atomic publication at its final destination.
pub struct StagedTree {
    builder: Builder,
}

impl StagedTree {
    /// Seal and persist this undo record after publication has succeeded.
    pub fn save(self, sealer: &dyn Sealer) -> Result<Recorded, RecordError> {
        self.builder.save(sealer)
    }
}

/// Inspect and digest `staging_root` before it is published at `published_root`,
/// producing an undo record bound to the final published paths.
pub fn prepare_tree(
    tool: &str,
    source: &Path,
    staging_root: &Path,
    published_root: &Path,
) -> Result<StagedTree, RecordError> {
    let metadata = fs::symlink_metadata(staging_root).map_err(RecordError::Io)?;
    if !metadata.is_dir() {
        return Err(RecordError::Unsupported("the output is not a folder"));
    }
    let mut found = Vec::new();
    walk(staging_root, &mut found).map_err(RecordError::Io)?;
    let mut builder = Builder::new(tool, published_root);
    builder.push_at(source, staging_root, published_root, &metadata, None)?;
    for (path, metadata) in &found {
        let relative = path
            .strip_prefix(staging_root)
            .map_err(|_| RecordError::Unsupported("unexpected path in staging folder"))?;
        let record_path = published_root.join(relative);
        builder.push_at(source, path, &record_path, metadata, None)?;
    }
    Ok(StagedTree { builder })
}

/// Record a folder `tool` just published at `root`, made from `source`:
/// the folder, and everything inside it.
pub fn record_tree(
    tool: &str,
    source: &Path,
    root: &Path,
    sealer: &dyn Sealer,
) -> Result<Recorded, RecordError> {
    prepare_tree(tool, source, root, root)?.save(sealer)
}

/// Record files `tool` just published, made from `source`. A digest the
/// caller already computed while writing is taken as given; `None` reads the
/// file back.
pub fn record_files(
    tool: &str,
    source: &Path,
    files: &[(&Path, Option<[u8; 32]>)],
    sealer: &dyn Sealer,
) -> Result<Recorded, RecordError> {
    let Some((first, _)) = files.first() else {
        return Err(RecordError::Unsupported("there is no output to record"));
    };
    let root = first.parent().unwrap_or(first);
    let mut builder = Builder::new(tool, root);
    for (path, known) in files {
        let metadata = fs::symlink_metadata(path).map_err(RecordError::Io)?;
        if !metadata.is_file() {
            return Err(RecordError::Unsupported("the output is not a regular file"));
        }
        builder.push(source, path, &metadata, *known)?;
    }
    builder.save(sealer)
}

/// Whether `journal` describes created output, which [`undo`] can reverse.
pub fn is_output_record(journal: &Journal) -> bool {
    !journal.entries.is_empty()
        && journal
            .entries
            .iter()
            .all(|entry| entry.method == Method::Create)
}

/// Why nothing was removed: what is no longer as it was made. Paths are the
/// first [`MAX_EXAMPLES`] of each kind; the counts are complete.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Changed {
    /// Items whose content or identity differs from the record.
    pub modified: usize,
    /// Items inside a created folder that the tool did not make.
    pub added: usize,
    pub modified_examples: Vec<PathBuf>,
    pub added_examples: Vec<PathBuf>,
}

impl Changed {
    fn any(&self) -> bool {
        self.modified + self.added > 0
    }
}

/// What an undo did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Removed {
    pub files: usize,
    pub directories: usize,
    /// Recorded items that were already gone; nothing was deleted for them.
    pub already_gone: usize,
}

#[derive(Debug)]
pub enum Outcome {
    /// Everything recorded is gone.
    Removed(Removed),
    /// Nothing recorded is left to remove.
    NothingToDo,
    /// Something differs from the record. Nothing was removed.
    Changed(Changed),
    /// Removal stopped part way: an item changed after it was checked, or
    /// could not be deleted. What was removed is recorded as reversed.
    Incomplete { removed: Removed, why: String },
}

fn is_directory_entry(journal: &Journal, entry: &Entry) -> Option<(u64, u64)> {
    journal
        .created_directories
        .iter()
        .find(|directory| directory.path == entry.to)
        .map(|directory| (directory.device, directory.inode))
}

/// Whether the item at `entry.to` is still what the record describes, by
/// metadata alone. `Ok(None)` means it is gone.
fn same_item(
    entry: &Entry,
    directory: Option<(u64, u64)>,
    device: Option<u64>,
) -> io::Result<Option<bool>> {
    let metadata = match fs::symlink_metadata(&entry.to) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if let Some((device, inode)) = directory {
        return Ok(Some(
            metadata.is_dir() && metadata.dev() == device && metadata.ino() == inode,
        ));
    }
    let kind = metadata.file_type();
    Ok(Some(
        (kind.is_file() || kind.is_symlink())
            && device == Some(metadata.dev())
            && metadata.ino() == entry.inode
            && metadata.len() == entry.size
            && journal::mtime_matches(entry.mtime_secs, metadata.mtime()),
    ))
}

/// Compare everything still recorded as made with what is on disk. Reads
/// every remaining file in full. Changes nothing, except that a file whose
/// own mode denies its owner the read has that bit added while it is read
/// and its mode put back after (see [`reading`]).
pub fn check(journal: &Journal) -> io::Result<Changed> {
    let mut changed = Changed::default();
    let digests: HashMap<usize, &CreatedDigest> = journal
        .metadata
        .created
        .iter()
        .map(|digest| (digest.index, digest))
        .collect();
    let expected: HashSet<&Path> = journal
        .entries
        .iter()
        .filter(|entry| entry.is_moved())
        .map(|entry| entry.to.as_path())
        .collect();
    let modified = |path: &Path, changed: &mut Changed| {
        changed.modified += 1;
        if changed.modified_examples.len() < MAX_EXAMPLES {
            changed.modified_examples.push(path.to_path_buf());
        }
    };
    for (index, entry) in journal.entries.iter().enumerate() {
        if !entry.is_moved() {
            continue;
        }
        let directory = is_directory_entry(journal, entry);
        let recorded = digests.get(&index);
        match same_item(entry, directory, recorded.map(|digest| digest.device))? {
            None => continue,
            Some(false) => {
                modified(&entry.to, &mut changed);
                continue;
            }
            Some(true) => {}
        }
        if directory.is_some() {
            // Anything in a created folder that the record does not hold was
            // put there by someone else, and is theirs.
            let mut names: Vec<_> = fs::read_dir(&entry.to)?
                .map(|child| child.map(|child| child.path()))
                .collect::<io::Result<_>>()?;
            names.sort();
            for child in names {
                if !expected.contains(child.as_path()) {
                    changed.added += 1;
                    if changed.added_examples.len() < MAX_EXAMPLES {
                        changed.added_examples.push(child);
                    }
                }
            }
            continue;
        }
        let Some(recorded) = recorded else {
            // No content identity on record: it cannot be shown unchanged.
            modified(&entry.to, &mut changed);
            continue;
        };
        let metadata = fs::symlink_metadata(&entry.to)?;
        let unchanged = reading(&entry.to, || {
            Ok((metadata.file_type().is_symlink()
                || journal::edge_hash(&entry.to, entry.size)? == entry.edge_hash)
                && digest(&entry.to, &metadata)? == recorded.sha256)
        })?;
        if !unchanged {
            modified(&entry.to, &mut changed);
        }
    }
    Ok(changed)
}

/// Remove what `journal` records as made, if all of it that is still there is
/// unchanged and nothing has been added beside it. Otherwise remove nothing.
pub fn undo(journal: &mut Journal, sealer: &dyn Sealer) -> Result<Outcome, JournalError> {
    undo_held(journal, sealer, &mut None)
}

/// [`undo`] for a run that holds the record (see
/// [`crate::journal::hold_record_path`]): its last rewrite is published locked
/// into `hold`, so the record is never free while this run still writes it.
pub fn undo_held(
    journal: &mut Journal,
    sealer: &dyn Sealer,
    hold: &mut Option<fs::File>,
) -> Result<Outcome, JournalError> {
    if !is_output_record(journal) {
        return Err(JournalError::Malformed(
            "this record does not describe created output",
        ));
    }
    if !journal.entries.iter().any(Entry::is_moved) {
        return Ok(Outcome::NothingToDo);
    }
    let changed = check(journal).map_err(JournalError::Io)?;
    if changed.any() {
        return Ok(Outcome::Changed(changed));
    }
    let devices: HashMap<usize, u64> = journal
        .metadata
        .created
        .iter()
        .map(|digest| (digest.index, digest.device))
        .collect();
    if journal.entries.iter().any(Entry::is_moved) {
        let others =
            crate::apply::OtherLiveJournals::load_excluding(&journal.tool, &journal.id, sealer);
        for (index, entry) in journal.entries.iter().enumerate() {
            if !entry.is_moved() {
                continue;
            }
            if let Some((dev, ino)) = is_directory_entry(journal, entry) {
                if others.needs(&entry.to, dev, ino) {
                    return Ok(Outcome::Incomplete {
                        removed: Removed::default(),
                        why: "a folder is needed by another live or unreadable undo record"
                            .to_owned(),
                    });
                }
            } else if others.needs_file(
                &entry.to,
                devices.get(&index).copied(),
                (entry.inode != 0).then_some(entry.inode),
            ) {
                return Ok(Outcome::Incomplete {
                    removed: Removed::default(),
                    why: "an item is needed by another live or unreadable undo record".to_owned(),
                });
            }
        }
    }
    let mut removed = Removed::default();
    let mut stopped = None;
    for index in (0..journal.entries.len()).rev() {
        if !journal.entries[index].is_moved() {
            continue;
        }
        let entry = journal.entries[index].clone();
        let directory = is_directory_entry(journal, &entry);
        let item_needed = || {
            if let Some((dev, ino)) = directory {
                crate::apply::directory_needed_by_other_journals(
                    &journal.tool,
                    &journal.id,
                    &entry.to,
                    dev,
                    ino,
                    sealer,
                    "directory_enumeration",
                )
                .then(|| "a folder is needed by another live or unreadable undo record".to_owned())
            } else {
                crate::apply::file_needed_by_other_journals(
                    &journal.tool,
                    &journal.id,
                    &entry.to,
                    devices.get(&index).copied(),
                    (entry.inode != 0).then_some(entry.inode),
                    sealer,
                    "directory_enumeration",
                )
                .then(|| "an item is needed by another live or unreadable undo record".to_owned())
            }
        };
        // Looked at once more, immediately before the delete: the check above
        // read every file, and that takes time.
        let step = match same_item(&entry, directory, devices.get(&index).copied()) {
            Ok(None) => {
                if let Some(why) = item_needed() {
                    Err(why)
                } else {
                    removed.already_gone += 1;
                    Ok(())
                }
            }
            Ok(Some(false)) => Err("an item changed while undo was working".to_owned()),
            Ok(Some(true)) => {
                if let Some(why) = item_needed() {
                    Err(why)
                } else {
                    let result = if directory.is_some() {
                        fs::remove_dir(&entry.to)
                    } else {
                        fs::remove_file(&entry.to)
                    };
                    match result {
                        Ok(()) if directory.is_some() => {
                            removed.directories += 1;
                            Ok(())
                        }
                        Ok(()) => {
                            removed.files += 1;
                            Ok(())
                        }
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            if let Some(why) = item_needed() {
                                Err(why)
                            } else {
                                removed.already_gone += 1;
                                Ok(())
                            }
                        }
                        Err(error) => Err(error.to_string()),
                    }
                }
            }
            Err(error) => Err(error.to_string()),
        };
        if let Err(why) = step {
            stopped = Some(why);
            break;
        }
        journal.record_undone(index, sealer)?;
        journal.entries[index].state = EntryState::Reversed;
    }
    // One whole rewrite, so the record reads the same however many runs it
    // took to finish.
    journal.save_sealed_keeping(sealer, hold)?;
    Ok(match stopped {
        Some(why) => Outcome::Incomplete { removed, why },
        None => Outcome::Removed(removed),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Plain;
    impl Sealer for Plain {
        fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
            Ok(plaintext.iter().map(|byte| byte ^ 0x5a).collect())
        }
        fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
            Ok(sealed.iter().map(|byte| byte ^ 0x5a).collect())
        }
    }

    struct Fixture {
        dir: PathBuf,
        _guard: std::sync::MutexGuard<'static, ()>,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let guard = journal::STATE_DIR_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let dir = std::env::temp_dir().join(format!(
                "etude-output-{tag}-{}-{}",
                std::process::id(),
                new_id(Path::new(tag))
            ));
            fs::create_dir_all(dir.join("state")).unwrap();
            let dir = dir.canonicalize().unwrap();
            // SAFETY: every test that reads the state folder holds this lock.
            unsafe { std::env::set_var("ETUDE_STATE_DIR", dir.join("state")) };
            Self { dir, _guard: guard }
        }

        fn tree(&self) -> PathBuf {
            let root = self.dir.join("out");
            fs::create_dir_all(root.join("sub/deep")).unwrap();
            fs::create_dir_all(root.join("empty")).unwrap();
            fs::write(root.join("a.txt"), b"alpha").unwrap();
            fs::write(root.join("sub/b.bin"), vec![7u8; 20_000]).unwrap();
            fs::write(root.join("sub/deep/c"), b"").unwrap();
            std::os::unix::fs::symlink("a.txt", root.join("link")).unwrap();
            root
        }

        fn load(&self, id: &str) -> Journal {
            Journal::load_sealed("unpack", id, &Plain).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_read_restores_the_pinned_inode_after_its_name_is_replaced() {
        use std::cell::Cell;
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new("pinned-mode");
        let path = f.dir.join("file");
        let moved = f.dir.join("original");
        let other = f.dir.join("other");
        fs::write(&path, b"original").unwrap();
        fs::write(&other, b"other").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o640)).unwrap();
        let retry = Cell::new(false);
        let result = reading(&path, || {
            if !retry.replace(true) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            assert_eq!(path.metadata()?.mode() & 0o7777, 0o400);
            fs::rename(&path, &moved)?;
            std::os::unix::fs::symlink(&other, &path)?;
            Err::<(), _>(io::Error::other("read failed"))
        });
        assert!(result.is_err());
        assert_eq!(moved.metadata().unwrap().mode() & 0o7777, 0);
        assert_eq!(other.metadata().unwrap().mode() & 0o7777, 0o640);
    }

    #[test]
    fn an_unchanged_tree_is_removed_whole_and_the_record_reads_reversed() {
        let f = Fixture::new("whole");
        let root = f.tree();
        let source = f.dir.join("in.zip");
        fs::write(&source, b"archive").unwrap();
        let recorded = record_tree("unpack", &source, &root, &Plain).unwrap();
        assert_eq!((recorded.files, recorded.directories), (4, 4));
        let mut journal = f.load(&recorded.id);
        assert!(is_output_record(&journal));
        assert_eq!(journal.summary().state, journal::JournalState::Completed);
        assert!(!journal::is_finished(&journal));
        let Outcome::Removed(removed) = undo(&mut journal, &Plain).unwrap() else {
            panic!("an unchanged tree must be removed");
        };
        assert_eq!(
            (removed.files, removed.directories, removed.already_gone),
            (4, 4, 0)
        );
        assert!(fs::symlink_metadata(&root).is_err());
        assert_eq!(fs::read(&source).unwrap(), b"archive");
        let again = f.load(&recorded.id);
        assert_eq!(again.summary().state, journal::JournalState::Reversed);
        assert!(journal::is_finished(&again));
        let mut again = again;
        assert!(matches!(
            undo(&mut again, &Plain).unwrap(),
            Outcome::NothingToDo
        ));
    }

    /// `etudes undo` holds the record from before it reads it, and the undo's
    /// last rewrite is published locked into that hold, so a second undo of
    /// the same record cannot take it until the first lets go.
    #[test]
    fn a_held_undo_keeps_its_record_held_through_its_last_rewrite() {
        let f = Fixture::new("held");
        let root = f.tree();
        let source = f.dir.join("in.zip");
        fs::write(&source, b"archive").unwrap();
        let recorded = record_tree("unpack", &source, &root, &Plain).unwrap();
        let mut journal = f.load(&recorded.id);
        let path = journal.path().unwrap();
        let first = journal::hold_record_path(&path, || panic!("nothing else holds it")).unwrap();
        let mut hold = Some(first);
        assert!(matches!(
            undo_held(&mut journal, &Plain, &mut hold).unwrap(),
            Outcome::Removed(_)
        ));
        let other = || {
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap()
        };
        assert!(
            matches!(other().try_lock(), Err(fs::TryLockError::WouldBlock)),
            "the rewritten record came free before the undo let go"
        );
        drop(hold);
        drop(journal::lock_when_free(&path));
        assert_eq!(
            f.load(&recorded.id).summary().state,
            journal::JournalState::Reversed
        );
    }

    fn refuses(f: &Fixture, root: &Path, id: &str) -> Changed {
        let before = snapshot(root);
        let mut journal = f.load(id);
        let Outcome::Changed(changed) = undo(&mut journal, &Plain).unwrap() else {
            panic!("a changed tree must be refused");
        };
        assert_eq!(snapshot(root), before, "a refused undo removed something");
        assert_eq!(
            f.load(id).summary().moved,
            journal.entries.len(),
            "a refused undo changed the record"
        );
        changed
    }

    fn snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut found = Vec::new();
        walk(root, &mut found).unwrap();
        found
            .into_iter()
            .map(|(path, metadata)| {
                let bytes = if metadata.is_file() {
                    fs::read(&path).unwrap()
                } else {
                    Vec::new()
                };
                (path, bytes)
            })
            .collect()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_file_its_owner_cannot_read_is_recorded_checked_and_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new("unreadable");
        let root = f.tree();
        let locked = root.join("a.txt");
        let write_only = root.join("sub/b.bin");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(&write_only, fs::Permissions::from_mode(0o200)).unwrap();
        if fs::File::open(&locked).is_ok() {
            // Root reads through file modes, so there is nothing to show.
            return;
        }
        let mode = |path: &Path| fs::symlink_metadata(path).unwrap().mode() & 0o7777;
        let recorded = record_tree("unpack", &f.dir.join("in.zip"), &root, &Plain).unwrap();
        assert_eq!((mode(&locked), mode(&write_only)), (0o000, 0o200));
        let journal = f.load(&recorded.id);
        assert!(!check(&journal).unwrap().any());
        assert_eq!((mode(&locked), mode(&write_only)), (0o000, 0o200));

        // The same bytes are still compared: an edit that keeps the size and
        // the time is caught, and the mode is left as it was found.
        let before = fs::symlink_metadata(&write_only).unwrap();
        let mut bytes = vec![7u8; 20_000];
        bytes[10_000] = 8;
        fs::write(&write_only, bytes).unwrap();
        let times = fs::FileTimes::new().set_modified(before.modified().unwrap());
        fs::File::options()
            .write(true)
            .open(&write_only)
            .unwrap()
            .set_times(times)
            .unwrap();
        let changed = check(&journal).unwrap();
        assert_eq!(changed.modified_examples, vec![write_only.clone()]);
        assert_eq!((mode(&locked), mode(&write_only)), (0o000, 0o200));

        fs::write(&write_only, vec![7u8; 20_000]).unwrap();
        fs::File::options()
            .write(true)
            .open(&write_only)
            .unwrap()
            .set_times(times)
            .unwrap();
        let mut journal = journal;
        assert!(matches!(
            undo(&mut journal, &Plain).unwrap(),
            Outcome::Removed(_)
        ));
        assert!(fs::symlink_metadata(&root).is_err());
    }

    #[test]
    fn an_edited_file_refuses_and_removes_nothing() {
        let f = Fixture::new("edited");
        let root = f.tree();
        let id = record_tree("unpack", &f.dir.join("in.zip"), &root, &Plain)
            .unwrap()
            .id;
        fs::write(root.join("a.txt"), b"my edit").unwrap();
        let changed = refuses(&f, &root, &id);
        assert_eq!((changed.modified, changed.added), (1, 0));
        assert_eq!(changed.modified_examples, vec![root.join("a.txt")]);
    }

    #[test]
    fn pre_epoch_output_can_be_undone_with_current_and_legacy_fingerprints() {
        let f = Fixture::new("pre-epoch");
        for legacy in [false, true] {
            let root = f.tree();
            let path = root.join("a.txt");
            fs::File::open(&path)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH - std::time::Duration::from_millis(500))
                .unwrap();
            let record = record_tree("unpack", &f.dir.join("in.zip"), &root, &Plain).unwrap();
            let mut journal = f.load(&record.id);
            let entry = journal.entries.iter_mut().find(|e| e.to == path).unwrap();
            assert_eq!(entry.mtime_secs, -1);
            if legacy {
                entry.mtime_secs = 0;
            }
            assert!(matches!(
                undo(&mut journal, &Plain).unwrap(),
                Outcome::Removed(_)
            ));
        }
    }

    #[test]
    fn an_edit_that_keeps_size_time_and_both_edges_is_still_caught() {
        let f = Fixture::new("middle");
        let root = f.tree();
        let id = record_tree("unpack", &f.dir.join("in.zip"), &root, &Plain)
            .unwrap()
            .id;
        // Same inode, same size, same modified second, same first and last
        // 4 KiB: only the whole-content digest can tell.
        let path = root.join("sub/b.bin");
        let before = fs::metadata(&path).unwrap();
        {
            use std::os::unix::fs::FileExt;
            let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.write_at(b"edit", 10_000).unwrap();
            file.set_modified(before.modified().unwrap()).unwrap();
        }
        let after = fs::metadata(&path).unwrap();
        assert_eq!(
            (after.ino(), after.len(), after.mtime()),
            (before.ino(), before.len(), before.mtime())
        );
        let changed = refuses(&f, &root, &id);
        assert_eq!((changed.modified, changed.added), (1, 0));
    }

    #[test]
    fn a_file_the_tool_did_not_make_refuses() {
        let f = Fixture::new("added");
        let root = f.tree();
        let id = record_tree("unpack", &f.dir.join("in.zip"), &root, &Plain)
            .unwrap()
            .id;
        fs::write(root.join("sub/deep/notes.md"), b"mine").unwrap();
        fs::create_dir(root.join("empty/more")).unwrap();
        let changed = refuses(&f, &root, &id);
        assert_eq!((changed.modified, changed.added), (0, 2));
    }

    #[test]
    fn a_replaced_file_or_folder_refuses() {
        let f = Fixture::new("replaced");
        let root = f.tree();
        let id = record_tree("unpack", &f.dir.join("in.zip"), &root, &Plain)
            .unwrap()
            .id;
        // The same bytes under a new inode are not the file that was made.
        // Each replacement is made while the original still holds its inode,
        // so it cannot be given the same number back: ext4 reuses a freed
        // inode number at once, and a file and folder deleted and remade in
        // the same second with the same bytes and size would then match by
        // every field the record keeps (device, inode, size, mtime seconds,
        // SHA-256). That case is not caught; the only thing it can remove is
        // a byte-for-byte copy of what was made.
        fs::write(root.join("a.txt.new"), b"alpha").unwrap();
        fs::rename(root.join("a.txt.new"), root.join("a.txt")).unwrap();
        fs::create_dir(root.join("empty.new")).unwrap();
        fs::remove_dir(root.join("empty")).unwrap();
        fs::rename(root.join("empty.new"), root.join("empty")).unwrap();
        let changed = refuses(&f, &root, &id);
        assert_eq!(changed.added, 0);
        assert!(changed.modified >= 1, "{changed:?}");
    }

    #[test]
    fn a_retargeted_link_refuses_and_its_target_is_never_touched() {
        let f = Fixture::new("link");
        let root = f.tree();
        let id = record_tree("unpack", &f.dir.join("in.zip"), &root, &Plain)
            .unwrap()
            .id;
        let outside = f.dir.join("outside.txt");
        fs::write(&outside, b"not ours").unwrap();
        fs::remove_file(root.join("link")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        refuses(&f, &root, &id);
        assert_eq!(fs::read(&outside).unwrap(), b"not ours");
    }

    #[test]
    fn items_already_gone_do_not_stop_the_rest() {
        let f = Fixture::new("gone");
        let root = f.tree();
        let id = record_tree("unpack", &f.dir.join("in.zip"), &root, &Plain)
            .unwrap()
            .id;
        fs::remove_file(root.join("a.txt")).unwrap();
        let mut journal = f.load(&id);
        let Outcome::Removed(removed) = undo(&mut journal, &Plain).unwrap() else {
            panic!("a missing item holds nothing to lose");
        };
        assert_eq!(
            (removed.files, removed.directories, removed.already_gone),
            (3, 4, 1)
        );
        assert!(fs::symlink_metadata(&root).is_err());
    }

    #[test]
    fn a_recorded_file_is_removed_only_while_its_digest_matches() {
        let f = Fixture::new("file");
        let archive = f.dir.join("x.tar.gz");
        let manifest = f.dir.join("x.json");
        fs::write(&archive, b"archive bytes").unwrap();
        fs::write(&manifest, b"{}").unwrap();
        let mut hasher = Sha256::new();
        hasher.update(b"archive bytes");
        let known = hasher.finish();
        let other = f.dir.join("bystander");
        fs::write(&other, b"beside it").unwrap();
        let id = record_files(
            "pack",
            &f.dir.join("src"),
            &[(&archive, Some(known)), (&manifest, None)],
            &Plain,
        )
        .unwrap()
        .id;
        let load = || Journal::load_sealed("pack", &id, &Plain).unwrap();
        // Appended to: refused, and both files stay.
        fs::write(&archive, b"archive bytes, and more").unwrap();
        let mut journal = load();
        assert!(matches!(
            undo(&mut journal, &Plain).unwrap(),
            Outcome::Changed(_)
        ));
        assert!(archive.exists() && manifest.exists());
        // Put back byte for byte in place: the same file again.
        {
            let file = fs::OpenOptions::new().write(true).open(&archive).unwrap();
            file.set_len(13).unwrap();
            file.set_modified(
                std::time::UNIX_EPOCH
                    + std::time::Duration::from_secs(journal.entries[0].mtime_secs as u64),
            )
            .unwrap();
        }
        let mut journal = load();
        let Outcome::Removed(removed) = undo(&mut journal, &Plain).unwrap() else {
            panic!("an unchanged archive must be removed");
        };
        assert_eq!((removed.files, removed.directories), (2, 0));
        assert!(!archive.exists() && !manifest.exists());
        assert_eq!(fs::read(&other).unwrap(), b"beside it");
        assert_eq!(load().summary().state, journal::JournalState::Reversed);
    }

    #[test]
    fn the_record_round_trips_its_digests_and_keeps_names_sealed() {
        let f = Fixture::new("codec");
        let root = f.tree();
        let id = record_tree("unpack", &f.dir.join("in.zip"), &root, &Plain)
            .unwrap()
            .id;
        let journal = f.load(&id);
        assert_eq!(journal.metadata.created.len(), 4);
        let again = Journal::decode(&journal.encode()).unwrap();
        assert_eq!(again.metadata.created, journal.metadata.created);
        assert_eq!(again.created_directories, journal.created_directories);
        assert!(
            again
                .entries
                .iter()
                .all(|entry| entry.method == Method::Create)
        );
        assert!(journal.encode().starts_with("sweep-journal 2\n"));
    }

    #[test]
    fn a_sweep_or_stash_record_is_not_an_output_record() {
        let f = Fixture::new("kind");
        let mut journal = Journal {
            id: "1-2-3-ab".into(),
            tool: "sweep".into(),
            root: f.dir.clone(),
            ..Journal::default()
        };
        assert!(!is_output_record(&journal));
        journal.entries.push(Entry {
            from: f.dir.join("a"),
            to: f.dir.join("b"),
            method: Method::Rename,
            size: 0,
            mtime_secs: 0,
            inode: 0,
            edge_hash: 0,
            state: EntryState::Moved,
            tag: None,
        });
        assert!(!is_output_record(&journal));
        assert!(undo(&mut journal, &Plain).is_err());
    }

    #[test]
    fn prepared_staged_tree_ignores_files_added_after_publish_and_undo_refuses() {
        let f = Fixture::new("staged-tree");
        let staging = f.dir.join("staging");
        fs::create_dir_all(staging.join("sub")).unwrap();
        fs::write(staging.join("a.txt"), b"alpha").unwrap();
        fs::write(staging.join("sub/b.txt"), b"beta").unwrap();
        let dest = f.dir.join("dest");

        let prepared = prepare_tree("unpack", &f.dir.join("archive.zip"), &staging, &dest).unwrap();
        fs::rename(&staging, &dest).unwrap();
        // Simulate a file appearing right after publish, before the journal is saved.
        fs::write(dest.join("added.txt"), b"important user file").unwrap();

        let recorded = prepared.save(&Plain).unwrap();
        let mut journal = f.load(&recorded.id);
        let outcome = undo(&mut journal, &Plain).unwrap();
        match outcome {
            Outcome::Changed(changed) => {
                assert_eq!(changed.added, 1);
                assert_eq!(changed.modified, 0);
                assert_eq!(changed.added_examples, vec![dest.join("added.txt")]);
            }
            other => panic!("expected Changed refusing to remove added.txt, got {other:?}"),
        }
        assert_eq!(
            fs::read(dest.join("added.txt")).unwrap(),
            b"important user file"
        );
        assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"alpha");
    }

    #[test]
    fn undo_leaves_extracted_directory_needed_by_another_live_journal() {
        let f = Fixture::new("needed-parent");
        let dest = f.dir.join("extracted");
        let sub = dest.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("a.txt"), b"payload").unwrap();

        let recorded = record_tree("unpack", &f.dir.join("archive.zip"), &dest, &Plain).unwrap();
        let sub_meta = fs::symlink_metadata(&sub).unwrap();
        let hold_dir = f.dir.join("hold");
        fs::create_dir_all(&hold_dir).unwrap();
        let held_file = hold_dir.join("a.txt");
        let file_meta = fs::symlink_metadata(sub.join("a.txt")).unwrap();
        let edge_hash = journal::edge_hash(&sub.join("a.txt"), file_meta.len()).unwrap();
        fs::rename(sub.join("a.txt"), &held_file).unwrap();

        let stash = Journal {
            id: "live-stash-1".into(),
            tool: "stash".into(),
            root: sub.clone(),
            validated_directories: vec![journal::ValidatedDirectory {
                path: sub.clone(),
                device: sub_meta.dev(),
                inode: sub_meta.ino(),
            }],
            entries: vec![Entry {
                from: sub.join("a.txt"),
                to: held_file,
                method: Method::Rename,
                size: file_meta.len(),
                mtime_secs: journal::mtime_seconds(&file_meta),
                inode: file_meta.ino(),
                edge_hash,
                state: EntryState::Moved,
                tag: None,
            }],
            ..Journal::default()
        };
        stash.save_sealed(&Plain).unwrap();

        let mut journal = f.load(&recorded.id);
        let outcome = undo(&mut journal, &Plain).unwrap();
        match outcome {
            Outcome::Incomplete { removed, .. } => {
                assert_eq!(removed.files, 0);
                assert_eq!(removed.directories, 0);
            }
            other => panic!("expected Incomplete leaving needed folder intact, got {other:?}"),
        }
        let after_meta = fs::symlink_metadata(&sub).unwrap();
        assert_eq!(
            (after_meta.dev(), after_meta.ino()),
            (sub_meta.dev(), sub_meta.ino())
        );
    }

    #[test]
    fn undo_refuses_when_interrupted_tag_journal_is_open() {
        let f = Fixture::new("open-tag");
        let archive = f.dir.join("archive.tar");
        fs::write(&archive, b"tar-bytes").unwrap();
        let meta = fs::symlink_metadata(&archive).unwrap();

        let recorded =
            record_files("pack", &f.dir.join("src"), &[(&archive, None)], &Plain).unwrap();
        let mut sweep = Journal {
            id: "interrupted-tag-1".into(),
            tool: "sweep".into(),
            root: f.dir.clone(),
            entries: vec![Entry {
                from: archive.clone(),
                to: archive.clone(),
                method: Method::Tag,
                size: meta.len(),
                mtime_secs: journal::mtime_seconds(&meta),
                inode: meta.ino(),
                edge_hash: 0,
                state: EntryState::Planned,
                tag: Some(journal::TagChange {
                    previous: None,
                    written: b"Blue".to_vec(),
                }),
            }],
            ..Journal::default()
        };
        sweep.save_sealed(&Plain).unwrap();

        let mut pack_journal = Journal::load_sealed("pack", &recorded.id, &Plain).unwrap();
        let outcome = undo(&mut pack_journal, &Plain).unwrap();
        assert!(
            matches!(outcome, Outcome::Incomplete { .. }),
            "expected Incomplete while open tag journal depends on archive, got {outcome:?}"
        );
        assert!(archive.exists());

        sweep.entries[0].state = EntryState::Reversed;
        sweep.save_sealed(&Plain).unwrap();
        let finished = undo(&mut pack_journal, &Plain).unwrap();
        assert!(
            matches!(
                finished,
                Outcome::Removed(Removed {
                    files: 1,
                    directories: 0,
                    already_gone: 0
                })
            ),
            "expected pack undo to remove archive after tag journal settled, got {finished:?}"
        );
        assert!(!archive.exists());
    }
}
