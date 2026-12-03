//! Move relative to the two checked directory descriptors.

use super::{
    COPY_MISMATCH, Method, SourceChanged, SourceCheck, copy_left_behind, folder_changed,
    open_source, source_changed, split_path, undo_copy,
};
use crate::open_flags::{ELOOP, NOFOLLOW_NONBLOCK, O_DIRECTORY, O_NOFOLLOW, O_PATH, O_TMPFILE};
use crate::{linux_rename, scan};
use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_uint};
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

// https://man7.org/linux/man-pages/man2/open.2.html
// https://man7.org/linux/man-pages/man2/link.2.html
// https://man7.org/linux/man-pages/man2/unlink.2.html
unsafe extern "C" {
    // https://man7.org/linux/man-pages/man2/getxattr.2.html
    fn fgetxattr(fd: c_int, name: *const c_char, value: *mut u8, size: usize) -> isize;
    // https://man7.org/linux/man-pages/man2/listxattr.2.html
    fn flistxattr(fd: c_int, list: *mut c_char, size: usize) -> isize;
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

fn open_at(folder: &File, leaf: &OsStr, flags: c_int, mode: c_uint) -> io::Result<File> {
    let name = CString::new(leaf.as_bytes())?;
    // SAFETY: a live directory descriptor and C string. The mode argument
    // applies only when creating the destination, which starts private.
    let fd = unsafe { openat(folder.as_raw_fd(), name.as_ptr(), flags | O_CLOEXEC, mode) };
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
    open_at(folder, leaf, O_PATH | O_NOFOLLOW, 0)?
        .metadata()
        .map(|md| identity(&md))
}

pub(super) fn open_checked_folder(path: &Path, expected: Option<(u64, u64)>) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    // O_PATH works on search-only directories and pins the base of *at calls.
    // https://man7.org/linux/man-pages/man2/open.2.html
    let flags = O_PATH | O_DIRECTORY | if expected.is_some() { O_NOFOLLOW } else { 0 };
    let folder = fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)
        .map_err(|e| {
            if expected.is_some()
                && (e.raw_os_error() == Some(ELOOP)
                    || matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ))
            {
                folder_changed()
            } else {
                e
            }
        })?;
    let md = folder.metadata()?;
    if expected.is_some_and(|id| id != identity(&md)) {
        return Err(folder_changed());
    }
    Ok(folder)
}

pub(super) fn move_into_validated(
    source: SourceCheck<'_>,
    to: &Path,
    expected: Option<(u64, u64)>,
) -> io::Result<Method> {
    move_with(
        source,
        to,
        expected,
        linux_rename::no_replace_at,
        File::sync_all,
    )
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
        |directory| {
            after_link();
            directory.sync_all()
        },
    )
}

fn move_with(
    source: SourceCheck<'_>,
    to: &Path,
    expected: Option<(u64, u64)>,
    rename: impl FnOnce(c_int, &OsStr, c_int, &OsStr) -> io::Result<()>,
    sync_link: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<Method> {
    let (src_dir, src) = open_source(source)?;
    let (parent, dst) = split_path(to)?;
    let dst_dir = open_checked_folder(parent, expected)?;
    let error = match rename(src_dir.as_raw_fd(), src, dst_dir.as_raw_fd(), dst) {
        Ok(()) => return Ok(Method::Rename),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices || linux_rename::may_link(&e) => e,
        Err(e) => return Err(e),
    };
    let pinned = open_at(&src_dir, src, O_PATH | O_NOFOLLOW, 0)?;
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
        // A search-only directory cannot provide the fsync barrier. Open the
        // pinned directory before linking so this refusal leaves no new name.
        // https://man7.org/linux/man-pages/man2/open.2.html
        // https://man7.org/linux/man-pages/man2/fsync.2.html
        let directory = open_at(&dst_dir, OsStr::new("."), O_DIRECTORY, 0)?;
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
            let id = identity(&md);
            let result = sync_link(&directory)
                .and_then(|()| remove_source(&src_dir, src, id, &dst_dir, dst, id));
            return result.map(|()| Method::Rename).map_err(|e| {
                let source_intact = identity_at(&src_dir, src).is_ok_and(|now| now == id);
                undo_copy(e, source_intact, &dst_dir, dst, id)
            });
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::CrossesDevices {
            return Err(linux_rename::link_error(error, e));
        }
    }
    copy_unlink(&src_dir, src, identity(&md), &dst_dir, dst, File::sync_all)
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

// O_TMPFILE has no directory entry to recover after interruption. linkat
// publishes the finished inode exclusively from its still-open descriptor.
// Since Linux 6.10, path_init accepts LOOKUP_LINKAT_EMPTY when f_cred is
// current_cred(), or the caller has CAP_DAC_READ_SEARCH in f_cred->user_ns.
// https://github.com/torvalds/linux/blob/v6.9/fs/namei.c#L4643-L4651
// https://github.com/torvalds/linux/blob/v6.10/fs/namei.c#L2425-L2431
// https://man7.org/linux/man-pages/man2/open.2.html
fn publish_staged(copy: &File, parent: &File, dst: &OsStr) -> io::Result<()> {
    // https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/fcntl.h
    const AT_EMPTY_PATH: c_int = 0x1000;
    const AT_SYMLINK_FOLLOW: c_int = 0x400;
    let to = CString::new(dst.as_bytes())?;
    let link = |fd: &File, from: &CStr, flags| {
        // SAFETY: both descriptors and both strings live throughout the call.
        if unsafe {
            linkat(
                fd.as_raw_fd(),
                from.as_ptr(),
                parent.as_raw_fd(),
                to.as_ptr(),
                flags,
            )
        } == 0
        {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    };
    match link(copy, c"", AT_EMPTY_PATH) {
        // Older kernels return ENOENT for unprivileged AT_EMPTY_PATH. Some
        // environments reject the flag with EINVAL or a permission error.
        // Keep definitive destination errors such as EEXIST.
        // https://man7.org/linux/man-pages/man2/link.2.html
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::PermissionDenied
                    | io::ErrorKind::InvalidInput
                    | io::ErrorKind::Unsupported
            ) =>
        {
            let from = CString::new(format!("/proc/self/fd/{}", copy.as_raw_fd()))?;
            link(parent, &from, AT_SYMLINK_FOLLOW)
        }
        result => result,
    }
}

// The VFS reports ENODATA for an absent POSIX ACL, and EOPNOTSUPP for an
// inode without POSIX ACL support. Propagate permission and other failures.
// https://github.com/torvalds/linux/blob/v6.14/fs/posix_acl.c (vfs_get_acl)
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/errno.h
// https://man7.org/linux/man-pages/man2/getxattr.2.html
fn attribute(file: &File, name: &CStr) -> io::Result<Option<Vec<u8>>> {
    // SAFETY: a live file and attribute name, zero size queries the length.
    let length = unsafe { fgetxattr(file.as_raw_fd(), name.as_ptr(), std::ptr::null_mut(), 0) };
    if length < 0 {
        let err = io::Error::last_os_error();
        // ENODATA (61) and EOPNOTSUPP (95) only. Rust maps ENOSYS (38) to
        // ErrorKind::Unsupported too, and a seccomp filter that blocks
        // fgetxattr with ENOSYS must not read as "no ACL": that fails open.
        return if matches!(err.raw_os_error(), Some(61 | 95)) {
            Ok(None)
        } else {
            Err(err)
        };
    }
    // A nonzero buffer also detects growth from an originally empty value.
    let mut value = vec![0; (length as usize).max(1)];
    // SAFETY: the kernel can fill at most value.len() bytes.
    let length = unsafe {
        fgetxattr(
            file.as_raw_fd(),
            name.as_ptr(),
            value.as_mut_ptr(),
            value.len(),
        )
    };
    if length < 0 {
        return Err(io::Error::last_os_error());
    }
    value.truncate(length as usize);
    Ok(Some(value))
}

#[derive(Clone, Copy)]
enum CopySide {
    Source,
    Destination,
}

// flistxattr returns NUL-delimited byte names. Use the Linux maximum to
// avoid a sizing race. Fail closed on errors, including seccomp ENOSYS.
// https://man7.org/linux/man-pages/man2/listxattr.2.html
// https://github.com/torvalds/linux/blob/v6.14/fs/xattr.c
fn check_attribute_names(file: &File, selinux: Option<&[u8]>, side: CopySide) -> io::Result<()> {
    let mut names = vec![0u8; 65536];
    // SAFETY: live descriptor and writable buffer of the supplied length.
    let len = unsafe { flistxattr(file.as_raw_fd(), names.as_mut_ptr().cast(), names.len()) };
    if len < 0 {
        return Err(io::Error::last_os_error());
    }
    for name in names[..len as usize].split(|&byte| byte == 0) {
        if unsupported_attribute(name, selinux, side) {
            return Err(io::Error::other(
                "cannot preserve the file's access attributes across filesystems",
            ));
        }
    }
    Ok(())
}

fn unsupported_attribute(name: &[u8], selinux: Option<&[u8]>, side: CopySide) -> bool {
    // NFS lists system.nfs4_{acl,dacl,sacl} according to server support.
    // Only discard user metadata and source file capabilities. A listed
    // ACL or unreadable SELinux context is grounds for refusal even if the
    // direct lookup returned ENODATA. Other visible namespaces may also
    // carry filesystem-specific access controls.
    // https://github.com/torvalds/linux/blob/v6.14/fs/nfs/nfs4proc.c#L7903-L7971
    // https://man7.org/linux/man-pages/man7/xattr.7.html
    // https://man7.org/linux/man-pages/man7/capabilities.7.html
    match name {
        b"" => false,
        b"security.selinux" => selinux.is_none(),
        b"security.capability" => matches!(side, CopySide::Destination),
        _ => !name.starts_with(b"user."),
    }
}

fn checked_label(file: &File, side: CopySide) -> io::Result<Option<Vec<u8>>> {
    // With an access ACL, group mode bits can be a mask. On the destination,
    // chmod could unmask named entries inherited from a directory default ACL.
    // https://man7.org/linux/man-pages/man5/acl.5.html
    if attribute(file, c"system.posix_acl_access")?.is_some() {
        return Err(io::Error::other(
            "cannot move across filesystems with an extended access ACL",
        ));
    }
    // The Smack getsecurity hook can supply an effective inode label even
    // when a filesystem's listxattr omits it. We cannot reproduce it.
    // https://github.com/torvalds/linux/blob/v6.14/security/smack/smack_lsm.c#L1560-L1575
    if attribute(file, c"security.SMACK64")?.is_some() {
        return Err(io::Error::other(
            "cannot preserve the Smack label across filesystems",
        ));
    }
    // SELinux's getsecurity hook returns the inode context under current policy.
    // https://github.com/torvalds/linux/blob/v6.14/security/selinux/hooks.c (selinux_inode_getsecurity)
    let label = attribute(file, c"security.selinux")?;
    check_attribute_names(file, label.as_deref(), side)?;
    Ok(label)
}

fn verify_copy_access(copy: &File, source_label: Option<&[u8]>) -> io::Result<()> {
    if checked_label(copy, CopySide::Destination)?.as_deref() != source_label {
        return Err(io::Error::other(
            "cannot preserve the SELinux label across filesystems",
        ));
    }
    // File capabilities live in security.capability. Leave source capabilities
    // behind and refuse unexpected capabilities on a newly created copy.
    // https://man7.org/linux/man-pages/man7/capabilities.7.html
    // https://man7.org/linux/man-pages/man7/xattr.7.html
    if attribute(copy, c"security.capability")?.is_some() {
        return Err(io::Error::other(
            "the destination assigned unexpected file capabilities",
        ));
    }
    Ok(())
}

// Match copyfile_stat's MNT_NOSUID filter. Identify the mount of the open
// inode (bind mounts can have different flags on the same device). Mountinfo
// prints MNT_NOSUID. It cannot reveal kernel-internal restrictions such as a
// downstream SB_I_NOSUID. Set-ID bits suppressed only by such a restriction
// can become effective on the destination.
// https://github.com/torvalds/linux/blob/v6.14/fs/proc_namespace.c#L64-L75
// https://github.com/torvalds/linux/blob/v6.14/fs/namespace.c#L5901-L5912
// https://lists.ubuntu.com/archives/kernel-team/2019-November/105334.html
// https://github.com/apple-oss-distributions/copyfile/blob/main/copyfile.c
// https://man7.org/linux/man-pages/man5/proc_pid_fdinfo.5.html
// https://man7.org/linux/man-pages/man5/proc_pid_mountinfo.5.html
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
) -> io::Result<()> {
    if (created.uid(), created.gid()) != (before.uid(), before.gid()) {
        // The staged inode is still anonymous. Set ordinary permissions while
        // we own it, then verify fchown and restore any cleared set-ID bits.
        // https://man7.org/linux/man-pages/man2/chown.2.html
        // https://man7.org/linux/man-pages/man2/fchmod.2.html
        copy.set_permissions(fs::Permissions::from_mode(mode & 0o1777))?;
        std::os::unix::fs::fchown(copy, Some(before.uid()), Some(before.gid()))?;
    }
    let actual = copy.metadata()?;
    if (actual.uid(), actual.gid()) != (before.uid(), before.gid()) {
        return Err(io::Error::other(
            "the destination could not preserve file ownership",
        ));
    }
    if actual.mode() & 0o7777 != mode {
        copy.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

fn create_copy(
    directory: &File,
    dst: &OsStr,
    source: &Metadata,
) -> io::Result<(File, Metadata, bool)> {
    // Let the filesystem choose the actual owner and group. A setgid
    // directory or grpid/bsdgroups mount can supply the directory's group.
    // Synthetic ownership and mapped IDs also make process IDs a poor proxy.
    // https://man7.org/linux/man-pages/man2/open.2.html
    // https://man7.org/linux/man-pages/man5/ext4.5.html
    // https://man7.org/linux/man-pages/man8/mount.8.html (FAT uid/gid)
    let claim = open_at(
        directory,
        dst,
        O_WRONLY | O_CREAT | O_EXCL,
        source.mode() & 0o600,
    )?;
    let md = claim.metadata().map_err(copy_left_behind)?;
    if (md.uid(), md.gid()) == (source.uid(), source.gid()) {
        return Ok((claim, md, true));
    }
    // Release our empty name before staging. No source bytes have been read
    // into an inode of the wrong ownership. The fd pins its identity.
    if identity_at(directory, dst).map_err(copy_left_behind)? != identity(&md) {
        return Err(copy_left_behind(io::Error::other(
            "the destination changed during the move",
        )));
    }
    unlink_at(directory, dst).map_err(copy_left_behind)?;
    // Check before the expensive copy. linkat still arbitrates final publication.
    match identity_at(directory, dst) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
        Err(e) => return Err(e),
    }
    // vfs_tmpfile returns EOPNOTSUPP if the filesystem has no tmpfile method.
    // https://github.com/torvalds/linux/blob/v6.14/fs/namei.c#L3871-L3875
    let file = open_at(directory, OsStr::new("."), O_WRONLY | O_TMPFILE, 0)?;
    let md = file.metadata()?;
    Ok((file, md, false))
}

fn copy_unlink(
    src_dir: &File,
    src: &OsStr,
    original: (u64, u64),
    dst_dir: &File,
    dst: &OsStr,
    sync_directory: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<Method> {
    // O_NONBLOCK avoids waiting for a FIFO substituted before open. O_EXCL
    // with O_CREAT also refuses dangling symlinks at the destination.
    // https://man7.org/linux/man-pages/man2/open.2.html
    let mut source = open_at(src_dir, src, NOFOLLOW_NONBLOCK, 0)?;
    let before = source.metadata()?;
    if !before.is_file() || identity(&before) != original {
        return Err(source_changed(SourceChanged::Item));
    }
    let source_label = checked_label(&source, CopySide::Source)?;
    // fsync on an O_PATH descriptor fails. Reopen the pinned directory for
    // reading before creating anything. A search-only directory still works
    // for rename, but cannot satisfy the cross-device durability barrier.
    // https://man7.org/linux/man-pages/man2/open.2.html
    // https://man7.org/linux/man-pages/man2/fsync.2.html
    let directory = open_at(dst_dir, OsStr::new("."), O_DIRECTORY, 0)?;
    let (mut copy, created, mut published) = create_copy(&directory, dst, &before)?;
    let made = identity(&created);
    let result = (|| {
        if published && created.mode() & 0o7777 & !before.mode() != 0 {
            return Err(io::Error::other(
                "the destination assigned unexpected file permissions",
            ));
        }
        verify_copy_access(&copy, source_label.as_deref())?;
        // Logical bytes are preserved. A filesystem can materialize holes
        // as zeroes, so a sparse source can exhaust the destination.
        // https://man7.org/linux/man-pages/man2/lseek.2.html
        let bytes = scan::observe_read("cross_device_bytes", io::copy(&mut source, &mut copy))?;
        // If the source changed during the read, keep the original error type
        // and avoid widening the copy's mode. If the last source name vanished,
        // finish a complete copy first so rollback can retain the only name.
        // https://man7.org/linux/man-pages/man7/inode.7.html
        let now = source.metadata()?;
        if now.nlink() > 0 && !unchanged_since(&before, &now) {
            return Err(source_changed(SourceChanged::Item));
        }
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
        set_copy_permissions(&copy, &created, &before, mode)?;
        // Take the baseline before fsync so a writer during the flush cannot
        // supply a new baseline for the final comparison.
        // https://man7.org/linux/man-pages/man2/fsync.2.html
        let copied = scan::observe_read("metadata", copy.metadata())?;
        copy.sync_all()?;
        if bytes != before.len() || copied.len() != bytes {
            return Err(io::Error::other(COPY_MISMATCH));
        }
        // Filesystems may round times or mask mode bits. Undo compares whole
        // mtime seconds. Refuse a move whose copy would lose that fingerprint.
        if copied.mode() & 0o7777 != mode || copied.mtime() != before.mtime() {
            return Err(io::Error::other(
                "the destination could not preserve the file's permissions or modification time",
            ));
        }
        let ctime_baseline = if !published {
            #[cfg(test)]
            tests::before_publish();
            publish_staged(&copy, &directory, dst)?;
            published = true;
            // Adding our link can change ctime. Keep the synced length and
            // mtime for comparison, and sample ctime immediately after linkat.
            // https://man7.org/linux/man-pages/man7/inode.7.html
            let linked = copy.metadata()?;
            (linked.ctime(), linked.ctime_nsec())
        } else {
            (copied.ctime(), copied.ctime_nsec())
        };
        // The file sync above covers its data and metadata. Persist the name
        // after publication and before the final source checks and unlink.
        // https://man7.org/linux/man-pages/man2/fsync.2.html
        sync_directory(&directory)?;
        #[cfg(test)]
        tests::run_after_copy();
        verify_copy_access(&copy, checked_label(&source, CopySide::Source)?.as_deref())?;
        if !unchanged_since(&before, &source.metadata()?) {
            return Err(source_changed(SourceChanged::Item));
        }
        scan::verify_read("cross_device_bytes");
        let final_copy = copy.metadata()?;
        if (
            final_copy.uid(),
            final_copy.gid(),
            final_copy.mode() & 0o7777,
        ) != (before.uid(), before.gid(), mode)
            || copied.len() != final_copy.len()
            || (copied.mtime(), copied.mtime_nsec())
                != (final_copy.mtime(), final_copy.mtime_nsec())
            || ctime_baseline != (final_copy.ctime(), final_copy.ctime_nsec())
        {
            return Err(io::Error::other("the copy changed during the move"));
        }
        remove_source(src_dir, src, original, dst_dir, dst, made)
    })();
    result.map(|()| Method::CopyUnlink).map_err(|e| {
        // The open source pins its inode. A positive link count means it is
        // still reachable, including when its original name was moved aside.
        // https://man7.org/linux/man-pages/man2/unlink.2.html
        if published {
            let source_exists = source.metadata().is_ok_and(|md| md.nlink() > 0);
            undo_copy(e, source_exists, dst_dir, dst, made)
        } else {
            e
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
        static BEFORE_PUBLISH: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        static AFTER_COPY: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }
    pub(super) fn before_publish() {
        if let Some(hook) = BEFORE_PUBLISH.take() {
            hook();
        }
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
                File::sync_all,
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
        assert!(dir.force_error(io::ErrorKind::Unsupported).is_err());
        assert_eq!(dest.metadata().unwrap().ino(), occupant);
        fs::remove_dir(&source).unwrap();
        fs::remove_dir(&dest).unwrap();
        fs::write(&source, b"source").unwrap();
        fs::write(&dest, b"other").unwrap();
        assert_eq!(
            dir.force_error(io::ErrorKind::Unsupported)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&dest).unwrap(), b"other");
        fs::remove_file(&dest).unwrap();
        let original = source.metadata().unwrap().ino();
        assert_eq!(
            dir.force_error(io::ErrorKind::Unsupported).unwrap(),
            Method::Rename
        );
        assert_eq!(dest.metadata().unwrap().ino(), original);
        assert!(!source.exists());
    }

    #[test]
    fn failed_link_directory_sync_removes_only_the_new_name() {
        let dir = Scratch::new("link-sync");
        let from = dir.0.join("source");
        let to = dir.0.join("dest");
        fs::write(&from, b"original").unwrap();
        let original = identity(&from.metadata().unwrap());
        let err = move_with(
            SourceCheck::unchecked(&from),
            &to,
            None,
            |_, _, _, _| Err(io::Error::from_raw_os_error(22)),
            |directory| {
                assert_eq!(
                    identity(&directory.metadata()?),
                    identity(&dir.0.metadata()?)
                );
                assert_eq!(identity(&to.metadata()?), original);
                assert_eq!(identity(&from.metadata()?), original);
                Err(io::Error::other("injected link directory sync failure"))
            },
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "injected link directory sync failure");
        assert!(!to.exists());
        assert_eq!(fs::read(from).unwrap(), b"original");
    }

    #[test]
    fn einval_falls_back_for_a_file_and_rejects_a_nul_name() {
        let dir = Scratch::new("rename-einval");
        let from = dir.0.join("source");
        fs::write(&from, b"original").unwrap();
        let inode = from.metadata().unwrap().ino();
        let rename =
            |_: c_int, _: &OsStr, _: c_int, _: &OsStr| Err(io::Error::from_raw_os_error(22));
        let nul = dir.0.join(OsStr::from_bytes(b"dest\0suffix"));
        let err = move_with(
            SourceCheck::unchecked(&from),
            &nul,
            None,
            rename,
            File::sync_all,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        assert_eq!(fs::read(&from).unwrap(), b"original");
        let to = dir.0.join("dest");
        assert_eq!(
            move_with(
                SourceCheck::unchecked(&from),
                &to,
                None,
                rename,
                File::sync_all
            )
            .unwrap(),
            Method::Rename
        );
        assert_eq!(to.metadata().unwrap().ino(), inode);
        assert!(!from.exists());
    }

    #[test]
    fn unhandled_access_attribute_names_refuse_a_copy() {
        for name in [
            b"system.nfs4_acl".as_slice(),
            b"system.nfs4_dacl",
            b"system.nfs4_sacl",
            b"security.SMACK64",
            b"security.SMACK64EXEC",
            b"security.unknown",
        ] {
            assert!(unsupported_attribute(name, None, CopySide::Source));
        }
        for side in [CopySide::Source, CopySide::Destination] {
            assert!(!unsupported_attribute(b"user.comment", None, side));
            assert!(unsupported_attribute(
                b"system.posix_acl_access",
                None,
                side
            ));
            assert!(unsupported_attribute(b"trusted.acl", None, side));
            assert!(unsupported_attribute(b"security.selinux", None, side));
            assert!(!unsupported_attribute(
                b"security.selinux",
                Some(b"context"),
                side
            ));
        }
        assert!(!unsupported_attribute(
            b"security.capability",
            None,
            CopySide::Source
        ));
        assert!(unsupported_attribute(
            b"security.capability",
            None,
            CopySide::Destination
        ));
    }

    fn set_acl(file: &File, name: &CStr) {
        // user::rw-,user:23456:r--,group::---,mask::r--,other::---
        // https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/posix_acl.h
        // https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/posix_acl_xattr.h
        // https://man7.org/linux/man-pages/man2/setxattr.2.html
        unsafe extern "C" {
            fn fsetxattr(
                fd: c_int,
                name: *const c_char,
                value: *const u8,
                len: usize,
                flags: c_int,
            ) -> c_int;
        }
        let mut acl = 2u32.to_le_bytes().to_vec();
        for (tag, perm, id) in [
            (1u16, 6u16, u32::MAX),
            (2, 4, 23456),
            (4, 0, u32::MAX),
            (16, 4, u32::MAX),
            (32, 0, u32::MAX),
        ] {
            acl.extend(tag.to_le_bytes());
            acl.extend(perm.to_le_bytes());
            acl.extend(id.to_le_bytes());
        }
        // SAFETY: live file, C string and initialized ACL bytes.
        assert_eq!(
            unsafe { fsetxattr(file.as_raw_fd(), name.as_ptr(), acl.as_ptr(), acl.len(), 0) },
            0,
            "{}",
            io::Error::last_os_error()
        );
    }

    #[test]
    fn an_acl_mask_or_an_inherited_acl_cannot_widen_the_copy() {
        for inherited in [false, true] {
            let dir = Scratch::new(if inherited {
                "inherited-acl"
            } else {
                "source-acl"
            });
            let source = dir.0.join("source");
            fs::write(&source, b"private").unwrap();
            if inherited {
                set_acl(&File::open(&dir.0).unwrap(), c"system.posix_acl_default");
            } else {
                set_acl(&File::open(&source).unwrap(), c"system.posix_acl_access");
                assert_eq!(source.metadata().unwrap().mode() & 0o777, 0o640);
            }
            let err = dir.force_error(io::ErrorKind::CrossesDevices).unwrap_err();
            assert!(err.to_string().contains("extended access ACL"), "{err}");
            assert_eq!(fs::read(&source).unwrap(), b"private");
            assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        }
    }

    #[test]
    fn an_acl_added_to_the_copy_before_unlink_keeps_the_source() {
        let dir = Scratch::new("late-acl");
        let source = dir.0.join("source");
        fs::write(&source, b"private").unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o640)).unwrap();
        let dest = dir.0.join("dest");
        AFTER_COPY.set(Some(Box::new(move || {
            set_acl(&File::open(dest).unwrap(), c"system.posix_acl_access");
        })));
        let err = dir.force_error(io::ErrorKind::CrossesDevices).unwrap_err();
        assert!(err.to_string().contains("extended access ACL"), "{err}");
        assert_eq!(fs::read(&source).unwrap(), b"private");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn a_ctime_change_removes_the_copy_and_reports_the_source_change() {
        for moved_aside in [false, true] {
            let dir = Scratch::new(if moved_aside {
                "ctime-rename"
            } else {
                "ctime-link"
            });
            let source = dir.0.join("source");
            fs::write(&source, b"original").unwrap();
            let other = dir.0.join("other-name");
            AFTER_COPY.set(Some(Box::new(move || {
                if moved_aside {
                    fs::rename(source, other).unwrap();
                } else {
                    fs::hard_link(source, other).unwrap();
                }
            })));
            let err = dir.force_error(io::ErrorKind::CrossesDevices).unwrap_err();
            assert_eq!(super::super::source_change(&err), Some(SourceChanged::Item));
            assert!(!dir.0.join("dest").exists());
            assert_eq!(dir.0.join("source").exists(), !moved_aside);
            assert_eq!(fs::read(dir.0.join("other-name")).unwrap(), b"original");
        }
    }

    #[test]
    fn late_truncation_and_same_length_write_with_restored_mtime_keep_the_source() {
        for truncate in [true, false] {
            let dir = Scratch::new(if truncate {
                "late-truncate"
            } else {
                "late-write"
            });
            let source = dir.0.join("source");
            fs::write(&source, b"original").unwrap();
            let dest = dir.0.join("dest");
            AFTER_COPY.set(Some(Box::new(move || {
                let mtime = dest.metadata().unwrap().modified().unwrap();
                // Let a clock tick pass on filesystems with coarse ctime updates.
                std::thread::sleep(Duration::from_millis(30));
                fs::write(&dest, if truncate { &b"x"[..] } else { b"modified" }).unwrap();
                File::open(dest).unwrap().set_modified(mtime).unwrap();
            })));
            let err = dir.force_error(io::ErrorKind::CrossesDevices).unwrap_err();
            assert_eq!(err.to_string(), "the copy changed during the move");
            assert_eq!(fs::read(source).unwrap(), b"original");
            assert!(!dir.0.join("dest").exists());
        }
    }

    #[test]
    fn a_failed_directory_sync_rolls_back_before_unlink() {
        let dir = Scratch::new("sync");
        let source = dir.0.join("source");
        fs::write(&source, b"original").unwrap();
        let folder = open_checked_folder(&dir.0, None).unwrap();
        let err = copy_unlink(
            &folder,
            OsStr::new("source"),
            identity(&source.metadata().unwrap()),
            &folder,
            OsStr::new("dest"),
            |directory| {
                directory.sync_all().unwrap();
                assert_eq!(
                    fs::read(dir.0.join("dest")).unwrap(),
                    fs::read(&source).unwrap()
                );
                Err(io::Error::other("directory sync failed"))
            },
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "directory sync failed");
        assert!(!dir.0.join("dest").exists());
        assert_eq!(fs::read(source).unwrap(), b"original");
    }

    #[test]
    fn search_only_allows_rename_but_refuses_both_fallbacks_before_creation() {
        let dir = Scratch::new("search-only");
        let parent = dir.0.join("out");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o300)).unwrap();
        let from = dir.0.join("source");
        let to = parent.join("dest");
        fs::write(&from, b"original").unwrap();
        for error in [io::ErrorKind::Unsupported, io::ErrorKind::CrossesDevices] {
            let err = move_with(
                SourceCheck::unchecked(&from),
                &to,
                None,
                |_, _, _, _| Err(error.into()),
                File::sync_all,
            )
            .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            assert!(!to.exists());
            assert_eq!(fs::read(&from).unwrap(), b"original");
        }
        assert_eq!(
            move_into_validated(SourceCheck::unchecked(&from), &to, None).unwrap(),
            Method::Rename
        );
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(fs::read(to).unwrap(), b"original");
    }

    #[test]
    fn checked_and_unchecked_folder_errors_match_their_callers() {
        let dir = Scratch::new("folder-errors");
        let file = dir.0.join("regular");
        fs::write(&file, b"x").unwrap();
        assert_eq!(
            open_checked_folder(&file, None).unwrap_err().kind(),
            io::ErrorKind::NotADirectory
        );
        let expected = Some(identity(&dir.0.metadata().unwrap()));
        assert!(super::super::is_folder_changed(
            &open_checked_folder(&file, expected).unwrap_err()
        ));
        std::os::unix::fs::symlink("loop", dir.0.join("loop")).unwrap();
        let nested = dir.0.join("loop/child");
        assert_eq!(
            open_checked_folder(&nested, None)
                .unwrap_err()
                .raw_os_error(),
            Some(ELOOP)
        );
        assert!(super::super::is_folder_changed(
            &open_checked_folder(&nested, expected).unwrap_err()
        ));
    }

    #[test]
    #[ignore = "requires ETUDES_TEST_SMALL_TMPFS pointing to a dedicated tmpfs smaller than 16 MiB"]
    fn actual_enospc_keeps_the_sparse_source_and_removes_partial_output() {
        let dir = Scratch::new("enospc");
        let source = dir.0.join("source");
        let file = File::create(&source).unwrap();
        file.set_len(16 << 20).unwrap();
        // Give the source dense data too, so even a hole-preserving copy
        // must run out of space on the test mount.
        use std::os::unix::fs::FileExt;
        let block = vec![0x5a; 1 << 20];
        for offset in 0..12 {
            file.write_all_at(&block, offset << 20).unwrap();
        }
        let parent = PathBuf::from(std::env::var_os("ETUDES_TEST_SMALL_TMPFS").unwrap())
            .join(format!("etudes-enospc-{}", std::process::id()));
        fs::create_dir(&parent).unwrap();
        let parent = Scratch(parent);
        let output = parent.0.join("dest");
        assert_ne!(
            source.metadata().unwrap().dev(),
            output.parent().unwrap().metadata().unwrap().dev()
        );
        let err = move_into_validated(SourceCheck::unchecked(&source), &output, None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::StorageFull, "{err}");
        assert_eq!(source.metadata().unwrap().len(), 16 << 20);
        assert_eq!(fs::read_dir(&parent.0).unwrap().count(), 0);
        let mut observed = vec![0; block.len()];
        let reader = File::open(&source).unwrap();
        for offset in 0..12 {
            reader.read_exact_at(&mut observed, offset << 20).unwrap();
            assert_eq!(observed, block);
        }
    }

    #[test]
    #[ignore = "requires ETUDES_TEST_SECOND_GID naming a supplementary group"]
    fn actual_group_inheritance_selects_named_copy_and_staging_refuses_a_default_acl() {
        let dir = Scratch::new("creation-group");
        let source = dir.0.join("source");
        fs::write(&source, b"private").unwrap();
        let gid = std::env::var("ETUDES_TEST_SECOND_GID")
            .unwrap()
            .parse()
            .unwrap();
        let directory = File::open(&dir.0).unwrap();
        let original_group = source.metadata().unwrap().gid();
        std::os::unix::fs::fchown(&directory, None, Some(gid)).unwrap();

        // Observe the mount's actual non-setgid default. Then check the same
        // case with inheritance forced by the directory setgid bit.
        for mode in [0o700, 0o2700] {
            directory
                .set_permissions(fs::Permissions::from_mode(mode))
                .unwrap();
            let probe = dir.0.join("probe");
            let inherited = File::create(&probe).unwrap().metadata().unwrap().gid();
            fs::remove_file(probe).unwrap();
            std::os::unix::fs::fchown(File::open(&source).unwrap(), None, Some(inherited)).unwrap();
            let (file, md, published) =
                create_copy(&directory, OsStr::new("dest"), &source.metadata().unwrap()).unwrap();
            assert!(published);
            assert_eq!(md.gid(), inherited);
            assert_eq!(
                identity(&file.metadata().unwrap()),
                identity(&dir.0.join("dest").metadata().unwrap())
            );
            fs::remove_file(dir.0.join("dest")).unwrap();
        }

        // Force a group change in the setgid directory so the ACL is
        // inherited by an actual O_TMPFILE inode.
        assert_ne!(original_group, gid);
        std::os::unix::fs::fchown(File::open(&source).unwrap(), None, Some(original_group))
            .unwrap();
        set_acl(&directory, c"system.posix_acl_default");
        fs::write(dir.0.join("dest"), b"occupant").unwrap();
        assert_eq!(
            dir.force_error(io::ErrorKind::CrossesDevices)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(dir.0.join("dest")).unwrap(), b"occupant");
        fs::remove_file(dir.0.join("dest")).unwrap();
        let (file, _, published) =
            create_copy(&directory, OsStr::new("dest"), &source.metadata().unwrap()).unwrap();
        assert!(!published);
        assert_eq!(file.metadata().unwrap().nlink(), 0);
        assert!(
            attribute(&file, c"system.posix_acl_access")
                .unwrap()
                .is_some()
        );
        drop(file);
        let err = dir.force_error(io::ErrorKind::CrossesDevices).unwrap_err();
        assert!(err.to_string().contains("extended access ACL"), "{err}");
        assert_eq!(fs::read(source).unwrap(), b"private");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    #[ignore = "requires ETUDES_TEST_SECOND_GID naming a supplementary group"]
    fn killed_ownership_stage_leaves_no_hidden_name_and_retries() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::Command;
        const CHILD: &str = "ETUDES_TEST_KILL_COPY_IN";
        if let Some(root) = std::env::var_os(CHILD) {
            BEFORE_PUBLISH.set(Some(Box::new(|| {
                Command::new("kill")
                    .args(["-KILL", &std::process::id().to_string()])
                    .status()
                    .unwrap();
            })));
            let dir = Scratch(root.into());
            panic!(
                "staging hook missed: {:?}",
                dir.force_error(io::ErrorKind::CrossesDevices)
            );
        }
        let dir = Scratch::new("kill-copy");
        let source = dir.0.join("source");
        fs::write(&source, b"original").unwrap();
        let gid = std::env::var("ETUDES_TEST_SECOND_GID")
            .unwrap()
            .parse()
            .unwrap();
        std::os::unix::fs::fchown(File::open(&source).unwrap(), None, Some(gid)).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "apply::linux::tests::killed_ownership_stage_leaves_no_hidden_name_and_retries",
            ])
            .env(CHILD, &dir.0)
            .status()
            .unwrap();
        // SIGKILL on the supported Linux targets.
        // https://man7.org/linux/man-pages/man7/signal.7.html
        assert_eq!(status.signal(), Some(9));
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        assert_eq!(fs::read(&source).unwrap(), b"original");
        assert_eq!(
            dir.force_error(io::ErrorKind::CrossesDevices).unwrap(),
            Method::CopyUnlink
        );
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        assert_eq!(dir.0.join("dest").metadata().unwrap().gid(), gid);
        assert_eq!(fs::read(dir.0.join("dest")).unwrap(), b"original");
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
            File::sync_all,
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
            File::sync_all,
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
