//! Move relative to the two checked directory descriptors.

use super::{
    COPY_MISMATCH, Method, SourceChanged, SourceCheck, copy_left_behind, folder_changed,
    open_source, source_changed, split_path, undo_copy,
};
use crate::open_flags::{O_NONBLOCK, O_PATH};
use crate::{linux_rename, scan};
use std::ffi::{CString, OsStr, c_char, c_int, c_uint};
use std::fs::{self, File, FileTimes, Metadata};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

// https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/Kbuild
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/fcntl.h
const O_CLOEXEC: c_int = 0o2000000;
const O_CREAT: c_int = 0o100;
const O_EXCL: c_int = 0o200;
const O_WRONLY: c_int = 1;

// O_NOFOLLOW differs by CPU; the one checked copy is in open_flags.
fn nofollow() -> io::Result<c_int> {
    Ok(crate::open_flags::O_NOFOLLOW)
}

// https://man7.org/linux/man-pages/man2/open.2.html
// https://man7.org/linux/man-pages/man2/link.2.html
// https://man7.org/linux/man-pages/man2/unlink.2.html
unsafe extern "C" {
    fn mkdirat(fd: c_int, path: *const c_char, mode: c_uint) -> c_int;
    fn geteuid() -> c_uint;
    fn getegid() -> c_uint;
    fn openat(fd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    fn unlinkat(fd: c_int, path: *const c_char, flags: c_int) -> c_int;
    fn linkat(
        fd: c_int,
        path: *const c_char,
        to_fd: c_int,
        to: *const c_char,
        flags: c_int,
    ) -> c_int;
}

fn open_at(folder: &File, leaf: &OsStr, flags: c_int) -> io::Result<File> {
    let name = CString::new(leaf.as_bytes())?;
    // SAFETY: a live directory descriptor and C string. The mode argument
    // applies only when creating the destination, which starts private.
    let fd = unsafe {
        openat(
            folder.as_raw_fd(),
            name.as_ptr(),
            flags | O_CLOEXEC,
            0o600 as c_uint,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a fresh descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

pub(super) fn unlink_at(folder: &File, leaf: &OsStr) -> io::Result<()> {
    let name = CString::new(leaf.as_bytes())?;
    // SAFETY: live descriptor and C string; flags zero removes a file name.
    if unsafe { unlinkat(folder.as_raw_fd(), name.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn identity(md: &Metadata) -> (u64, u64) {
    // https://man7.org/linux/man-pages/man2/stat.2.html
    // https://man7.org/linux/man-pages/man7/inode.7.html
    (md.dev(), md.ino())
}

pub(super) fn identity_at(folder: &File, leaf: &OsStr) -> io::Result<(u64, u64)> {
    // O_PATH|O_NOFOLLOW can open a symlink itself and fstat it, even for
    // unreadable entries. https://man7.org/linux/man-pages/man2/open.2.html
    open_at(folder, leaf, O_PATH | nofollow()?)?
        .metadata()
        .map(|md| identity(&md))
}

pub(super) fn open_checked_folder(path: &Path, expected: Option<(u64, u64)>) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    // O_PATH works on search-only directories and pins the base of *at calls.
    // https://man7.org/linux/man-pages/man2/open.2.html
    let nofollow = nofollow()?;
    let flags = O_PATH | if expected.is_some() { nofollow } else { 0 };
    let folder = fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)
        .map_err(|e| {
            if expected.is_some()
                && matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                )
            {
                folder_changed()
            } else {
                e
            }
        })?;
    let md = folder.metadata()?;
    if !md.is_dir() || expected.is_some_and(|id| id != identity(&md)) {
        return Err(folder_changed());
    }
    Ok(folder)
}

pub(super) fn move_into_validated(
    source: SourceCheck<'_>,
    to: &Path,
    expected: Option<(u64, u64)>,
) -> io::Result<Method> {
    move_with(source, to, expected, linux_rename::no_replace_at, || {})
}

pub(super) fn move_with_link(
    source: SourceCheck<'_>,
    to: &Path,
    expected: Option<(u64, u64)>,
    after_link: impl FnOnce(),
) -> io::Result<Method> {
    move_with(
        source,
        to,
        expected,
        |_, _, _, _| Err(io::ErrorKind::Unsupported.into()),
        after_link,
    )
}

fn move_with(
    source: SourceCheck<'_>,
    to: &Path,
    expected: Option<(u64, u64)>,
    rename: impl FnOnce(c_int, &OsStr, c_int, &OsStr) -> io::Result<()>,
    after_link: impl FnOnce(),
) -> io::Result<Method> {
    let (src_dir, src) = open_source(source)?;
    let (parent, dst) = split_path(to)?;
    let dst_dir = open_checked_folder(parent, expected)?;
    let error = match rename(src_dir.as_raw_fd(), src, dst_dir.as_raw_fd(), dst) {
        Ok(()) => return Ok(Method::Rename),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices || linux_rename::unavailable(&e) => e,
        Err(e) => return Err(e),
    };
    let pinned = open_at(&src_dir, src, O_PATH | nofollow()?)?;
    let md = scan::observe_read("metadata", pinned.metadata())?;
    if source.item.is_some_and(|id| id != identity(&md)) {
        return Err(source_changed(SourceChanged::Item));
    }
    if !md.is_file() {
        // A directory has no link fallback. A mkdir claim followed by plain
        // rename could overwrite a different empty folder swapped into place.
        // https://man7.org/linux/man-pages/man2/rename.2.html
        return Err(error);
    }
    if error.kind() != io::ErrorKind::CrossesDevices {
        let f = CString::new(src.as_bytes())?;
        let t = CString::new(dst.as_bytes())?;
        // SAFETY: both names and directories live throughout the call.
        // linkat refuses an occupied name. EPERM can mean hard links are
        // unsupported (vfat/exFAT) or forbidden. Propagate it in either case.
        // https://man7.org/linux/man-pages/man2/link.2.html
        // https://github.com/torvalds/linux/blob/v6.14/fs/namei.c
        // https://github.com/torvalds/linux/blob/v6.14/fs/fat/namei_vfat.c
        // https://github.com/torvalds/linux/blob/v6.14/fs/exfat/namei.c
        if unsafe {
            linkat(
                src_dir.as_raw_fd(),
                f.as_ptr(),
                dst_dir.as_raw_fd(),
                t.as_ptr(),
                0,
            )
        } == 0
        {
            after_link();
            let id = identity(&md);
            let result = remove_source(&src_dir, src, id, &dst_dir, dst, id);
            return result.map(|()| Method::Rename).map_err(|e| {
                let source_intact = identity_at(&src_dir, src).is_ok_and(|now| now == id);
                undo_copy(e, source_intact, &dst_dir, dst, id)
            });
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::CrossesDevices {
            return Err(e);
        }
    }
    copy_unlink(&src_dir, src, identity(&md), &dst_dir, dst)
}

fn remove_source(
    src_dir: &File,
    src: &OsStr,
    original: (u64, u64),
    dst_dir: &File,
    dst: &OsStr,
    made: (u64, u64),
) -> io::Result<()> {
    if identity_at(dst_dir, dst)? != made {
        return Err(io::Error::other("the destination changed during the move"));
    }
    if identity_at(src_dir, src)? != original {
        return Err(source_changed(SourceChanged::Item));
    }
    // unlinkat takes a name. As on macOS, a concurrent name swap between
    // this final identity check and unlinkat is still possible.
    // https://man7.org/linux/man-pages/man2/unlink.2.html
    unlink_at(src_dir, src)
}

/// Stage ownership changes privately so the new owner cannot open the copy
/// between fchown and the final chmod.
/// mkdirat inherits the destination directory's group and default ACL rules.
/// https://man7.org/linux/man-pages/man2/mkdir.2.html
/// https://man7.org/linux/man-pages/man5/acl.5.html
struct CopyDirectory<'a> {
    parent: &'a File,
    name: CString,
    folder: File,
}

impl<'a> CopyDirectory<'a> {
    fn new(parent: &'a File, dst: &OsStr) -> io::Result<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let leaf = format!(".etudes-copy-{}-{n}", std::process::id());
            if OsStr::new(&leaf) == dst {
                continue;
            }
            let name = CString::new(leaf.as_bytes())?;
            // SAFETY: live directory descriptor and NUL-terminated component.
            if unsafe { mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::AlreadyExists {
                    continue;
                }
                return Err(error);
            }
            let folder = open_at(parent, OsStr::new(&leaf), O_PATH | nofollow()?)?;
            let md = folder.metadata()?;
            // SAFETY: geteuid has no arguments. Refuse a substituted directory.
            // https://man7.org/linux/man-pages/man2/geteuid.2.html
            if !md.is_dir() || md.uid() != unsafe { geteuid() } {
                return Err(folder_changed());
            }
            let stage = Self {
                parent,
                name,
                folder,
            };
            if md.mode() & 0o077 != 0 {
                return Err(io::Error::other(
                    "the destination could not make a private copy directory",
                ));
            }
            return Ok(stage);
        }
    }
}

impl Drop for CopyDirectory<'_> {
    fn drop(&mut self) {
        let leaf = OsStr::from_bytes(self.name.as_bytes());
        if self.folder.metadata().is_ok_and(|md| {
            identity_at(self.parent, leaf).is_ok_and(|current| current == identity(&md))
        }) {
            // SAFETY: live directory and name. AT_REMOVEDIR only removes an empty directory.
            // https://man7.org/linux/man-pages/man2/unlink.2.html
            // https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/fcntl.h
            unsafe { unlinkat(self.parent.as_raw_fd(), self.name.as_ptr(), 0x200) };
        }
    }
}

fn publish_staged(folder: &File, leaf: &OsStr, parent: &File, dst: &OsStr) -> io::Result<()> {
    match linux_rename::no_replace_at(folder.as_raw_fd(), leaf, parent.as_raw_fd(), dst) {
        Err(e) if linux_rename::unavailable(&e) => {}
        outcome => return outcome,
    }
    // linkat also refuses an occupied destination. Drop the private name
    // only after publication. https://man7.org/linux/man-pages/man2/link.2.html
    let from = CString::new(leaf.as_bytes())?;
    let to = CString::new(dst.as_bytes())?;
    // SAFETY: both directories and both names live throughout the call.
    if unsafe {
        linkat(
            folder.as_raw_fd(),
            from.as_ptr(),
            parent.as_raw_fd(),
            to.as_ptr(),
            0,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    unlink_at(folder, leaf).map_err(copy_left_behind)
}

// Match copyfile_stat's MNT_NOSUID filter. Identify the mount of the open
// inode (bind mounts can have different flags on the same device).
// https://github.com/apple-oss-distributions/copyfile/blob/main/copyfile.c
// https://man7.org/linux/man-pages/man5/proc_pid_fdinfo.5.html
// https://man7.org/linux/man-pages/man5/proc_pid_mountinfo.5.html
// https://github.com/torvalds/linux/blob/v6.14/fs/proc_namespace.c
fn nosuid(file: &File, mounts: &[u8]) -> io::Result<bool> {
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
    let id = info
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:"))
        .map(str::trim);
    for line in mounts.split(|&b| b == b'\n') {
        let mut fields = line.split(|&b| b == b' ');
        if fields.next() == id.map(str::as_bytes)
            && let Some(options) = fields.nth(4)
        {
            return Ok(options
                .split(|&b| b == b',')
                .any(|option| option == b"nosuid"));
        }
    }
    Err(io::Error::other(
        "could not check set-ID permissions on this mount",
    ))
}

fn set_copy_permissions(
    copy: &File,
    created: &Metadata,
    before: &Metadata,
    mode: u32,
    euid: u32,
    try_chown: bool,
) -> io::Result<()> {
    // COPYFILE_STAT attempts owner/group and then applies the final mode.
    // COPYFILE_ACL and COPYFILE_XATTR are separate, unrequested flags.
    // https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man3/copyfile.3.html
    // https://github.com/apple-oss-distributions/copyfile/blob/main/copyfile.c (copyfile_stat)
    let owner_differs = created.uid() != before.uid();
    let group_differs = created.gid() != before.gid();
    if try_chown && (owner_differs || group_differs) {
        // Set ordinary mode bits while we own the file. CAP_CHOWN alone
        // does not confer CAP_FOWNER. chown may clear set-ID bits even
        // for root, so check the mode afterwards and restore it last.
        // https://man7.org/linux/man-pages/man7/capabilities.7.html
        // https://man7.org/linux/man-pages/man2/chown.2.html
        // https://man7.org/linux/man-pages/man2/fchmod.2.html
        copy.set_permissions(fs::Permissions::from_mode(mode & 0o1777))?;
        match std::os::unix::fs::fchown(copy, Some(before.uid()), Some(before.gid())) {
            Ok(()) => {
                let owned = copy.metadata()?;
                if (owned.uid(), owned.gid()) != (before.uid(), before.gid()) {
                    return Err(io::Error::other(
                        "the destination could not preserve file ownership",
                    ));
                }
            }
            // EPERM is the kernel's ownership-denied result.
            // https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/errno-base.h
            Err(e) if e.raw_os_error() == Some(1) && euid != 0 => {
                // Ordinary copies retain the creator's ownership.
            }
            Err(e) => return Err(e),
        }
    }
    let actual = copy.metadata()?;
    // Do not grant an executable the identity of a different owner or group.
    if (mode & 0o4000 != 0 && actual.uid() != before.uid())
        || (mode & 0o2000 != 0 && actual.gid() != before.gid())
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "cannot retain set-ID permissions under different ownership",
        ));
    }
    if actual.mode() & 0o7777 != mode {
        copy.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

fn copy_unlink(
    src_dir: &File,
    src: &OsStr,
    original: (u64, u64),
    dst_dir: &File,
    dst: &OsStr,
) -> io::Result<Method> {
    // O_NONBLOCK avoids waiting for a FIFO substituted before open. O_EXCL
    // with O_CREAT also refuses dangling symlinks at the destination.
    // https://man7.org/linux/man-pages/man2/open.2.html
    let mut source = open_at(src_dir, src, O_NONBLOCK | nofollow()?)?;
    let before = source.metadata()?;
    if !before.is_file() || identity(&before) != original {
        return Err(source_changed(SourceChanged::Item));
    }
    // open(2): creation uses the caller's uid and either the caller's gid
    // or the parent directory's gid, depending on the filesystem and mount.
    // When ownership may need changing, prepare it outside the final name.
    // https://man7.org/linux/man-pages/man2/open.2.html
    // https://man7.org/linux/man-pages/man2/getegid.2.html
    // SAFETY: both accessors take no arguments.
    let (euid, egid) = unsafe { (geteuid(), getegid()) };
    let same_owner =
        before.uid() == euid && before.gid() == egid && before.gid() == dst_dir.metadata()?.gid();
    let stage =
        if !same_owner && crate::linux_permissions::may_chown(euid, before.uid(), before.gid()) {
            Some(CopyDirectory::new(dst_dir, dst)?)
        } else {
            None
        };
    let (folder, leaf) = stage
        .as_ref()
        .map_or((dst_dir, dst), |stage| (&stage.folder, OsStr::new("file")));
    let mut copy = open_at(folder, leaf, O_WRONLY | O_CREAT | O_EXCL)?;
    let created = copy.metadata().map_err(|error| {
        if stage.is_none() {
            copy_left_behind(error)
        } else {
            error
        }
    })?;
    let made = identity(&created);
    let mut published = stage.is_none();
    let result = (|| {
        if same_owner && (created.uid(), created.gid()) != (before.uid(), before.gid()) {
            return Err(io::Error::other(
                "the destination assigned unexpected file ownership",
            ));
        }
        let bytes = scan::observe_read("cross_device_bytes", io::copy(&mut source, &mut copy))?;
        // Set mode after writing and take timestamps from before reading.
        // https://man7.org/linux/man-pages/man2/fchmod.2.html
        // https://man7.org/linux/man-pages/man2/utimensat.2.html
        copy.set_times(
            FileTimes::new()
                .set_accessed(before.accessed()?)
                .set_modified(before.modified()?),
        )?;
        let mut mode = before.mode() & 0o7777;
        if mode & 0o6000 != 0 {
            let mounts = fs::read("/proc/self/mountinfo")?;
            if nosuid(&source, &mounts)? || nosuid(&copy, &mounts)? {
                mode &= !0o6000;
            }
        }
        set_copy_permissions(&copy, &created, &before, mode, euid, stage.is_some())?;
        // Flush the file's data and metadata before releasing the source.
        // https://man7.org/linux/man-pages/man2/fsync.2.html
        copy.sync_all()?;
        let copied = scan::observe_read("metadata", copy.metadata())?;
        let now = source.metadata()?;
        if bytes != before.len() || copied.len() != bytes || now.len() != bytes {
            return Err(io::Error::other(COPY_MISMATCH));
        }
        // ctime includes writes, chmod and truncation, but reading our
        // source can update atime. https://man7.org/linux/man-pages/man7/inode.7.html
        if !unchanged_since(&before, &now) {
            return Err(source_changed(SourceChanged::Item));
        }
        // Filesystems may round times or mask mode bits. Undo compares whole
        // mtime seconds. Refuse a move whose copy would lose that fingerprint.
        if copied.mode() & 0o7777 != mode || copied.mtime() != before.mtime() {
            return Err(io::Error::other(
                "the destination could not preserve the file's permissions or modification time",
            ));
        }
        if stage.is_some() {
            publish_staged(folder, leaf, dst_dir, dst)?;
            published = true;
        }
        #[cfg(test)]
        tests::run_after_copy();
        if !unchanged_since(&before, &source.metadata()?) {
            return Err(source_changed(SourceChanged::Item));
        }
        scan::verify_read("cross_device_bytes");
        remove_source(src_dir, src, original, dst_dir, dst, made)
    })();
    result.map(|()| Method::CopyUnlink).map_err(|e| {
        // The open source pins its inode. A positive link count means it is
        // still reachable, including when its original name was moved aside.
        // https://man7.org/linux/man-pages/man2/unlink.2.html
        let source_intact = source
            .metadata()
            .is_ok_and(|md| md.nlink() > 0 && unchanged_since(&before, &md));
        if published {
            undo_copy(e, source_intact, dst_dir, dst, made)
        } else {
            // The normal error is before publication. If linkat succeeded but
            // its private unlink failed, keep the copy-left marker as well.
            if source_intact && unlink_at(folder, leaf).is_ok() {
                e
            } else {
                let detail = io::Error::other(format!(
                    "{e}; staged copy left in {}",
                    stage.as_ref().unwrap().name.to_string_lossy()
                ));
                if super::is_copy_left_behind(&e) {
                    copy_left_behind(detail)
                } else {
                    detail
                }
            }
        }
    })
}

fn unchanged_since(before: &Metadata, now: &Metadata) -> bool {
    before.len() == now.len()
        && (before.mtime(), before.mtime_nsec()) == (now.mtime(), now.mtime_nsec())
        && (before.ctime(), before.ctime_nsec()) == (now.ctime(), now.ctime_nsec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::time::{Duration, UNIX_EPOCH};

    thread_local! {
        static AFTER_COPY: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }
    pub(super) fn run_after_copy() {
        if let Some(hook) = AFTER_COPY.take() {
            hook();
        }
    }

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("etudes-move-{name}-{}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn force_error(&self, error: io::ErrorKind) -> io::Result<Method> {
            move_with(
                SourceCheck::unchecked(&self.0.join("source")),
                &self.0.join("dest"),
                None,
                |_, _, _, _| Err(error.into()),
                || {},
            )
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn exclusive_copy_refuses_files_and_dangling_symlinks_then_preserves_both_times() {
        let dir = Scratch::new("exclusive-copy");
        let source = dir.0.join("source");
        let dest = dir.0.join("dest");
        fs::write(&source, b"original").unwrap();
        fs::write(&dest, b"occupant").unwrap();
        assert_eq!(
            dir.force_error(io::ErrorKind::CrossesDevices)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&dest).unwrap(), b"occupant");
        fs::remove_file(&dest).unwrap();
        std::os::unix::fs::symlink("absent", &dest).unwrap();
        assert_eq!(
            dir.force_error(io::ErrorKind::CrossesDevices)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(!dir.0.join("absent").exists());
        fs::remove_file(&dest).unwrap();
        let atime = UNIX_EPOCH + Duration::new(1_000_000_000, 123_456_789);
        let mtime = atime + Duration::from_secs(123);
        File::open(&source)
            .unwrap()
            .set_times(FileTimes::new().set_accessed(atime).set_modified(mtime))
            .unwrap();
        assert_eq!(
            dir.force_error(io::ErrorKind::CrossesDevices).unwrap(),
            Method::CopyUnlink
        );
        let md = dest.metadata().unwrap();
        assert_eq!(md.accessed().unwrap(), atime);
        assert_eq!(md.modified().unwrap(), mtime);
        assert_eq!(fs::read(&dest).unwrap(), b"original");
        assert!(!source.exists());
    }

    #[test]
    fn unsupported_flag_never_replaces_an_entry_and_links_a_free_file_name() {
        let dir = Scratch::new("unsupported");
        let source = dir.0.join("source");
        let dest = dir.0.join("dest");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&dest).unwrap();
        let occupant = dest.metadata().unwrap().ino();
        assert!(dir.force_error(io::ErrorKind::InvalidInput).is_err());
        assert_eq!(dest.metadata().unwrap().ino(), occupant);
        fs::remove_dir(&source).unwrap();
        fs::remove_dir(&dest).unwrap();
        fs::write(&source, b"source").unwrap();
        fs::write(&dest, b"other").unwrap();
        assert_eq!(
            dir.force_error(io::ErrorKind::InvalidInput)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&dest).unwrap(), b"other");
        fs::remove_file(&dest).unwrap();
        let original = source.metadata().unwrap().ino();
        assert_eq!(
            dir.force_error(io::ErrorKind::InvalidInput).unwrap(),
            Method::Rename
        );
        assert_eq!(dest.metadata().unwrap().ino(), original);
        assert!(!source.exists());
    }

    #[test]
    fn cross_device_copy_uses_the_opened_parents_after_a_path_swap() {
        let dir = Scratch::new("swapped-folders");
        let src_dir = dir.0.join("source-folder");
        let dst_dir = dir.0.join("destination-folder");
        let old_src = dir.0.join("old-source");
        let old_dst = dir.0.join("old-destination");
        fs::create_dir(&src_dir).unwrap();
        fs::create_dir(&dst_dir).unwrap();
        let source = src_dir.join("note");
        let dest = dst_dir.join("note");
        fs::write(&source, b"original").unwrap();
        let check = SourceCheck {
            path: &source,
            folder: Some(identity(&src_dir.metadata().unwrap())),
            item: Some(identity(&source.metadata().unwrap())),
        };
        move_with(
            check,
            &dest,
            Some(identity(&dst_dir.metadata().unwrap())),
            |_, _, _, _| {
                fs::rename(&src_dir, &old_src).unwrap();
                fs::rename(&dst_dir, &old_dst).unwrap();
                fs::create_dir(&src_dir).unwrap();
                fs::create_dir(&dst_dir).unwrap();
                fs::write(&source, b"another writer").unwrap();
                Err(io::ErrorKind::CrossesDevices.into())
            },
            || {},
        )
        .unwrap();
        assert_eq!(fs::read(&source).unwrap(), b"another writer");
        assert!(!dest.exists());
        assert!(!old_src.join("note").exists());
        assert_eq!(fs::read(old_dst.join("note")).unwrap(), b"original");
    }

    #[test]
    fn failed_source_unlink_removes_only_the_copy() {
        use std::os::unix::fs::PermissionsExt;
        let dir = Scratch::new("source-unlink");
        let parent = dir.0.join("read-only");
        fs::create_dir(&parent).unwrap();
        let source = parent.join("source");
        let dest = dir.0.join("dest");
        fs::write(&source, b"original").unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o555)).unwrap();
        let result = move_with(
            SourceCheck::unchecked(&source),
            &dest,
            None,
            |_, _, _, _| Err(io::ErrorKind::CrossesDevices.into()),
            || {},
        );
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(source).unwrap(), b"original");
        assert!(!dest.exists());
    }

    #[test]
    fn a_replaced_copy_never_costs_the_source_or_the_replacement() {
        let dir = Scratch::new("replaced-copy");
        let source = dir.0.join("source");
        let dest = dir.0.join("dest");
        fs::write(&source, b"original").unwrap();
        let swapped = dest.clone();
        AFTER_COPY.set(Some(Box::new(move || {
            fs::remove_file(&swapped).unwrap();
            fs::write(swapped, b"another writer").unwrap();
        })));
        assert!(super::super::is_copy_left_behind(
            &dir.force_error(io::ErrorKind::CrossesDevices).unwrap_err()
        ));
        assert_eq!(fs::read(&dest).unwrap(), b"another writer");
        assert_eq!(fs::read(&source).unwrap(), b"original");
    }

    #[test]
    fn replacing_the_source_after_copy_keeps_the_last_copy() {
        let dir = Scratch::new("replaced-source");
        let source = dir.0.join("source");
        fs::write(&source, b"original").unwrap();
        let swapped = source.clone();
        AFTER_COPY.set(Some(Box::new(move || {
            fs::remove_file(&swapped).unwrap();
            fs::write(swapped, b"another writer").unwrap();
        })));
        assert!(super::super::is_copy_left_behind(
            &dir.force_error(io::ErrorKind::CrossesDevices).unwrap_err()
        ));
        assert_eq!(fs::read(dir.0.join("dest")).unwrap(), b"original");
        assert_eq!(fs::read(&source).unwrap(), b"another writer");
    }
}
