//! Move relative to the two checked directory descriptors.

use super::{
    COPY_MISMATCH, Method, MoveOutcome, SourceChanged, SourceCheck, copy_left_behind,
    copy_left_uncertain, folder_changed, hard_link_collision, open_source, source_changed,
    split_path,
};
use crate::open_flags::{ELOOP, NOFOLLOW_NONBLOCK, O_DIRECTORY, O_NOFOLLOW, O_PATH, O_TMPFILE};
use crate::{linux_rename, scan};
use std::ffi::{CStr, CString, OsStr, OsString, c_char, c_int, c_uint};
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
    fn getxattr(path: *const c_char, name: *const c_char, value: *mut u8, size: usize) -> isize;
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

pub(super) fn open_at(folder: &File, leaf: &OsStr, flags: c_int, mode: c_uint) -> io::Result<File> {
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

fn unlink_at(folder: &File, leaf: &OsStr) -> io::Result<()> {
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
    // O_PATH works on search-only directories and pins the base of *at calls.
    // https://man7.org/linux/man-pages/man2/open.2.html
    // open_path, not OpenOptions: see open_flags::open_path for why.
    let flags = O_DIRECTORY | if expected.is_some() { O_NOFOLLOW } else { 0 };
    let folder = crate::open_flags::open_path(path, flags).map_err(|e| {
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
) -> io::Result<MoveOutcome> {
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
) -> io::Result<MoveOutcome> {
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
) -> io::Result<MoveOutcome> {
    let (src_dir, src) = open_source(source)?;
    let (parent, dst) = split_path(to)?;
    let dst_dir = open_checked_folder(parent, expected)?;
    let error = match rename(src_dir.as_raw_fd(), src, dst_dir.as_raw_fd(), dst) {
        Ok(()) => return Ok(Method::Rename.into()),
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
        // A search-only directory cannot provide the fsync barrier. Open the
        // pinned directory before linking so this refusal leaves no new name.
        // https://man7.org/linux/man-pages/man2/open.2.html
        // https://man7.org/linux/man-pages/man2/fsync.2.html
        let directory = open_at(&dst_dir, OsStr::new("."), O_DIRECTORY, 0)?;
        check_unlink_directory(&src_dir, md.uid())?;
        check_unlink_directory(&dst_dir, md.uid())?;
        #[cfg(test)]
        tests::before_link();
        // A link whose reply was lost can be sent again by the NFS client and
        // then find its own name; another process may have made that name
        // too. Either way the destination is a second name for the pinned
        // file: keep both names, and say the second one was left.
        // https://man7.org/linux/man-pages/man2/link.2.html (BUGS)
        let e = match link_pinned(&pinned, &dst_dir, dst) {
            Ok(()) => {
                let id = identity(&md);
                let result = super::supported_directory_sync(sync_link(&directory))
                    .and_then(|()| remove_source(&src_dir, src, &pinned, &dst_dir, dst, id));
                return result.map(|()| Method::Rename.into()).map_err(|e| {
                    let intact = pinned.metadata().is_ok_and(|md| md.nlink() > 1);
                    rollback_copy(e, intact, &dst_dir, dst, &pinned)
                });
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return Err(hard_link_collision(
                    e,
                    dst,
                    identity(&md),
                    identity_at(&dst_dir, dst),
                ));
            }
            Err(e) => e,
        };
        if e.kind() != io::ErrorKind::CrossesDevices {
            return Err(linux_rename::link_error(error, e));
        }
    }
    copy_unlink(
        &src_dir,
        src,
        identity(&md),
        &dst_dir,
        dst,
        (source.operation, source.permissions),
        File::sync_all,
    )
}

// These drivers synthesize ownership and mode from mount options.
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/magic.h
// https://github.com/torvalds/linux/blob/v6.14/fs/fat/inode.c
// https://github.com/torvalds/linux/blob/v6.14/fs/exfat/inode.c
fn has_mount_permissions(file: &File) -> io::Result<bool> {
    Ok(matches!(
        crate::linux_iflags::fstatfs_type(file.as_raw_fd())?,
        0x4d44 | 0x2011_bab0
    ))
}

// The journal stores whole seconds. Apply the same rounding to its original
// mtime that the destination applied to set_times, including both endpoints.
// https://github.com/torvalds/linux/blob/v6.14/fs/inode.c (timestamp_truncate)
// https://github.com/torvalds/linux/blob/v6.14/fs/fat/inode.c (s_time_min/max)
// https://github.com/torvalds/linux/blob/v6.14/fs/exfat/exfat_raw.h (timestamp limits)
pub(super) fn copy_mtime_matches(path: &Path, recorded: i64, actual: i64) -> bool {
    const MIN: i64 = 315_532_800;
    const MAX: i64 = 4_354_819_199;
    let Ok(file) = crate::open_flags::open_path(path, O_NOFOLLOW) else {
        return false;
    };
    match crate::linux_iflags::fstatfs_type(file.as_raw_fd()) {
        Ok(0x2011_bab0) => recorded.clamp(MIN, MAX) == actual,
        Ok(0x4d44) => {
            // Mount offsets are at most 24 hours. Ordinary dates only need
            // the even-second floor, including after a cold inode reload.
            // https://github.com/torvalds/linux/blob/v6.14/fs/fat/inode.c (Opt_time_offset)
            let offset = if (MIN + 86400..MAX - 86400).contains(&recorded) {
                0
            } else {
                let Some(offset) = vfat_utc_offset(&file) else {
                    return false;
                };
                offset
            };
            timestamp(b"vfat", recorded.clamp(MIN + offset, MAX - 1 + offset), 0).0 == actual
        }
        _ => false,
    }
}

// vfat encodes the endpoints in local time. The driver prints its explicit
// offset (minutes east), otherwise it uses the kernel timezone (minutes west).
// https://github.com/torvalds/linux/blob/v6.14/fs/fat/misc.c (fat_tz_offset)
// https://github.com/torvalds/linux/blob/v6.14/fs/fat/inode.c (fat_show_options)
fn vfat_utc_offset(file: &File) -> Option<i64> {
    let mounts = fs::read("/proc/self/mountinfo").ok()?;
    let mount = file_mount(file, &mounts).ok()?;
    for option in mount.super_options.split(|&b| b == b',') {
        if option == b"tz=UTC" {
            return Some(0);
        }
        if let Some(value) = option.strip_prefix(b"time_offset=") {
            return Some(-60 * i64::from(std::str::from_utf8(value).ok()?.parse::<i32>().ok()?));
        }
    }
    // https://github.com/torvalds/linux/blob/v6.14/kernel/time/time.c (sys_gettimeofday)
    // https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/time.h (timezone)
    // https://github.com/torvalds/linux/blob/v6.14/scripts/syscall.tbl
    // https://github.com/torvalds/linux/blob/v6.14/arch/x86/entry/syscalls/syscall_64.tbl
    // https://github.com/torvalds/linux/blob/v6.14/arch/x86/entry/syscalls/syscall_32.tbl
    // https://github.com/torvalds/linux/blob/v6.14/arch/arm/tools/syscall.tbl
    // https://github.com/torvalds/linux/blob/v6.14/arch/powerpc/kernel/syscalls/syscall.tbl
    // https://github.com/torvalds/linux/blob/v6.14/arch/s390/kernel/syscalls/syscall.tbl
    use std::ffi::c_long;
    #[cfg(target_arch = "x86_64")]
    const GETTIMEOFDAY: c_long = 96;
    #[cfg(any(
        target_arch = "aarch64",
        target_arch = "riscv64",
        target_arch = "loongarch64"
    ))]
    const GETTIMEOFDAY: c_long = 169;
    #[cfg(any(
        target_arch = "x86",
        target_arch = "arm",
        target_arch = "powerpc",
        target_arch = "powerpc64",
        target_arch = "s390x"
    ))]
    const GETTIMEOFDAY: c_long = 78;
    // https://github.com/bminor/glibc/blob/glibc-2.40/posix/unistd.h (syscall)
    unsafe extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
    }
    let mut zone = [0 as c_int; 2];
    // SAFETY: no timeval requested. The two writable ints match struct timezone.
    // musl reads six long arguments in its variadic syscall wrapper.
    // https://git.musl-libc.org/cgit/musl/tree/src/misc/syscall.c?h=v1.2.5
    let rc = unsafe {
        syscall(
            GETTIMEOFDAY,
            0 as c_long,
            zone.as_mut_ptr() as c_long,
            0 as c_long,
            0 as c_long,
            0 as c_long,
            0 as c_long,
        )
    };
    (rc == 0).then(|| i64::from(zone[0]) * 60)
}

// Compare timestamp buckets, never an absolute tolerance across a boundary.
// https://github.com/torvalds/linux/blob/v6.14/fs/fat/misc.c (fat_truncate_mtime)
// https://github.com/torvalds/linux/blob/v6.14/fs/exfat/misc.c (exfat_set_entry_time)
// https://github.com/torvalds/linux/blob/v6.14/fs/exfat/super.c (s_time_gran)
fn timestamp(kind: &[u8], sec: i64, nsec: i64) -> (i64, i64) {
    match kind {
        b"vfat" | b"msdos" => (sec & !1, 0),
        b"exfat" => (sec, nsec / 10_000_000),
        _ => (sec, nsec),
    }
}

fn directory_has_named_writer(directory: &File) -> io::Result<bool> {
    // getxattr follows this pinned directory, including an O_PATH descriptor.
    // https://github.com/torvalds/linux/blob/v6.14/fs/proc/fd.c
    // https://github.com/torvalds/linux/blob/v6.14/fs/xattr.c
    let acl = match open_at(directory, OsStr::new("."), O_DIRECTORY, 0) {
        Ok(readable) => attribute(&readable, c"system.posix_acl_access")?,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            let path = CString::new(format!("/proc/self/fd/{}", directory.as_raw_fd()))?;
            read_attribute(|data, size| {
                // SAFETY: both names live through the call and read_attribute provides the buffer.
                unsafe {
                    getxattr(
                        path.as_ptr(),
                        c"system.posix_acl_access".as_ptr(),
                        data,
                        size,
                    )
                }
            })?
        }
        Err(e) => return Err(e),
    };
    let Some(acl) = acl else {
        return Ok(false);
    };
    // https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/posix_acl_xattr.h
    // https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/posix_acl.h
    let Some(entries) = acl.strip_prefix(&2u32.to_le_bytes()[..]) else {
        return Err(io::Error::other("unknown directory ACL version"));
    };
    let (entries, tail) = entries.as_chunks::<8>();
    if !tail.is_empty() {
        return Err(io::Error::other("incomplete directory ACL"));
    }
    // A named user receives only permissions also present in ACL_MASK.
    // https://github.com/torvalds/linux/blob/v6.14/fs/posix_acl.c#L377-L440
    let writes = |tag| {
        entries.iter().any(|e| {
            u16::from_le_bytes([e[0], e[1]]) == tag && u16::from_le_bytes([e[2], e[3]]) & 2 != 0
        })
    };
    Ok(writes(2) && writes(16)) // ACL_USER and ACL_MASK
}

fn check_unlink_directory(directory: &File, entry_uid: u32) -> io::Result<()> {
    let dir = directory.metadata()?;
    // FAT permissions reflect the user's chosen mount policy in both directions.
    if has_mount_permissions(directory)? {
        return Ok(());
    }
    if dir.mode() & 0o022 == 0 {
        // For an extended ACL the group mode bits are ACL_MASK.
        // https://github.com/torvalds/linux/blob/v6.14/fs/posix_acl.c#L305-L345
        return Ok(());
    }
    let safe = if dir.mode() & 0o1000 != 0 {
        // Sticky parents let the file owner remove a name. Trust the chosen
        // directory's owner, root and the caller's filesystem UID.
        // https://github.com/torvalds/linux/blob/v6.14/fs/namei.c#L3079-L3089
        // https://github.com/torvalds/linux/blob/v6.14/fs/proc/array.c#L180-L184
        entry_uid == 0
            || entry_uid == dir.uid()
            || fs::read_to_string("/proc/thread-self/status")?
                .lines()
                .find_map(|line| line.strip_prefix("Uid:"))
                .and_then(|ids| ids.split_whitespace().nth(3)?.parse::<u32>().ok())
                == Some(entry_uid)
    } else {
        dir.mode() & 0o002 == 0 && !directory_has_named_writer(directory)?
    };
    if safe {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "cannot safely remove a file name in a directory writable by another user",
        ))
    }
}

fn unlink_pinned(directory: &File, name: &OsStr, pinned: &File) -> io::Result<()> {
    let md = pinned.metadata()?;
    check_unlink_directory(directory, md.uid())?;
    if identity_at(directory, name)? != identity(&md) {
        return Err(source_changed(SourceChanged::Item));
    }
    // unlinkat resolves a name. Writers trusted by the directory or mount
    // policy can still race the final identity check.
    // https://github.com/torvalds/linux/blob/v6.14/fs/namei.c#L4553-L4605
    unlink_at(directory, name)
}

fn rollback_copy(
    error: io::Error,
    source_exists: bool,
    directory: &File,
    name: &OsStr,
    pinned: &File,
) -> io::Error {
    if source_exists && unlink_pinned(directory, name, pinned).is_ok() {
        return super::rolled_back(error);
    }
    let now = identity_at(directory, name);
    let pinned_id = pinned.metadata().ok().map(|md| identity(&md));
    let ours = pinned_id.is_some_and(|id| matches!(&now, Ok(found) if *found == id));
    // A name that cannot be looked at may still be the copy: say so rather
    // than report the item as never moved with nothing left behind.
    let unknown = match &now {
        Err(e) => !super::is_absent(e),
        Ok(_) => pinned_id.is_none(),
    };
    if ours {
        // Still under the name this move made: whatever was asked of that
        // name never took it, so no lost reply hides a move.
        copy_left_behind(super::rolled_back(error), name)
    } else if unknown {
        copy_left_uncertain(error, name)
    } else {
        error
    }
}

fn remove_source(
    src_dir: &File,
    src: &OsStr,
    pinned: &File,
    dst_dir: &File,
    dst: &OsStr,
    made: (u64, u64),
) -> io::Result<()> {
    check_unlink_directory(dst_dir, pinned.metadata()?.uid())?;
    if identity_at(dst_dir, dst)? != made {
        return Err(io::Error::other("the destination changed during the move"));
    }
    unlink_pinned(src_dir, src, pinned)
}

// O_TMPFILE has no directory entry to recover after interruption. linkat
// publishes the finished inode exclusively from its still-open descriptor.
// Since Linux 6.10, path_init accepts LOOKUP_LINKAT_EMPTY when f_cred is
// current_cred(), or the caller has CAP_DAC_READ_SEARCH in f_cred->user_ns.
// https://github.com/torvalds/linux/blob/v6.9/fs/namei.c#L4643-L4651
// https://github.com/torvalds/linux/blob/v6.10/fs/namei.c#L2425-L2431
// https://man7.org/linux/man-pages/man2/open.2.html
fn link_pinned(pinned: &File, parent: &File, dst: &OsStr) -> io::Result<()> {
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
            Err(super::reply_may_be_lost(io::Error::last_os_error()))
        }
    };
    with_proc_fallback(link(pinned, c"", AT_EMPTY_PATH), || {
        let from = CString::new(format!("/proc/self/fd/{}", pinned.as_raw_fd()))?;
        link(parent, &from, AT_SYMLINK_FOLLOW)
    })
}

fn with_proc_fallback(
    primary: io::Result<()>,
    retry: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    // v6.9 reports ENOENT for unprivileged AT_EMPTY_PATH. Never retry
    // a policy denial, unsupported link, collision or device boundary.
    match primary {
        Err(e) if e.raw_os_error() == Some(2) => match retry() {
            Err(proc_err) if proc_err.raw_os_error() == Some(2) => Err(e),
            result => result,
        },
        result => result,
    }
}

// The VFS reports ENODATA for an absent POSIX ACL, and EOPNOTSUPP for an
// inode without POSIX ACL support. Propagate permission and other failures.
// https://github.com/torvalds/linux/blob/v6.14/fs/posix_acl.c (vfs_get_acl)
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/errno.h
// https://man7.org/linux/man-pages/man2/getxattr.2.html
fn attribute_size(file: &File, name: &CStr) -> io::Result<Option<usize>> {
    // SAFETY: a live file and attribute name, zero size queries the length.
    attribute_length(unsafe { fgetxattr(file.as_raw_fd(), name.as_ptr(), std::ptr::null_mut(), 0) })
}

fn attribute_length(length: isize) -> io::Result<Option<usize>> {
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
    Ok(Some(length as usize))
}

fn attribute(file: &File, name: &CStr) -> io::Result<Option<Vec<u8>>> {
    // SAFETY: the descriptor and name are live and the buffer is supplied by read_attribute.
    read_attribute(|data, size| unsafe { fgetxattr(file.as_raw_fd(), name.as_ptr(), data, size) })
}

fn read_attribute(get: impl Fn(*mut u8, usize) -> isize) -> io::Result<Option<Vec<u8>>> {
    let Some(length) = attribute_length(get(std::ptr::null_mut(), 0))? else {
        return Ok(None);
    };
    // A nonzero buffer also detects growth from an originally empty value.
    // https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/limits.h
    let mut value = vec![0; length.clamp(1, 65536)];
    let length = get(value.as_mut_ptr(), value.len());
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

// Size first. An ERANGE race or a listing error refuses the copy: FUSE and
// CIFS can disable listing independently of individual access attributes.
// https://github.com/torvalds/linux/blob/v6.14/fs/fuse/xattr.c#L124-L152
// https://github.com/torvalds/linux/blob/v6.14/fs/smb/client/xattr.c#L363-L398
// https://github.com/torvalds/linux/blob/v6.14/fs/xattr.c
fn check_attribute_names(file: &File, side: CopySide, ntfs3: bool) -> io::Result<()> {
    let list = |buffer: &mut [u8]| {
        // SAFETY: size zero asks for the list length. Otherwise buffer is writable.
        let n = unsafe { flistxattr(file.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    };
    let size = list(&mut [])?;
    if size == 0 {
        return Ok(());
    }
    // listxattr only caps a nonzero buffer; a larger inventory must refuse.
    // https://github.com/torvalds/linux/blob/v6.14/fs/xattr.c#L909-L935
    let mut names = vec![0; size.min(65536)];
    let len = list(&mut names)?;
    for name in names[..len].split(|&byte| byte == 0) {
        // ntfs3 stores the stat fields we already verify in these EAs.
        // Its synthetic NT descriptor is separate from Linux's permission
        // check (generic_permission and the optional POSIX ACL).
        // https://github.com/torvalds/linux/blob/v6.14/fs/ntfs3/xattr.c#L949-L1017
        // https://github.com/torvalds/linux/blob/v6.14/fs/ntfs3/file.c#L1385-L1394
        // https://github.com/torvalds/linux/blob/v6.14/fs/namei.c#L520-L533
        // https://github.com/torvalds/linux/blob/v6.14/Documentation/filesystems/ntfs3.rst
        if ntfs3 && matches!(name, b"$LXUID" | b"$LXGID" | b"$LXMOD") {
            continue;
        }
        if unsupported_attribute(name, side) {
            return Err(io::Error::other(
                "cannot preserve the file's access attributes across filesystems",
            ));
        }
    }
    Ok(())
}

fn unsupported_attribute(name: &[u8], side: CopySide) -> bool {
    // NFS lists system.nfs4_{acl,dacl,sacl} according to server support.
    // Only discard user metadata and source file capabilities. A listed
    // ACL is grounds for refusal even if the
    // direct lookup returned ENODATA. Other visible namespaces may also
    // carry filesystem-specific access controls.
    // https://github.com/torvalds/linux/blob/v6.14/fs/nfs/nfs4proc.c#L7903-L7971
    // https://man7.org/linux/man-pages/man7/xattr.7.html
    // https://man7.org/linux/man-pages/man7/capabilities.7.html
    match name {
        b"" => false,
        b"security.selinux" => false,
        b"security.capability" => matches!(side, CopySide::Destination),
        _ => !name.starts_with(b"user."),
    }
}

fn checked_label(file: &File, side: CopySide, mount: Mount<'_>) -> io::Result<Option<Vec<u8>>> {
    // CIFS lists server EAs, not these synthetic descriptors. cifsacl's
    // mode projection and modefromsid's special SID cannot stand in for
    // server enforcement. Even an unavailable get_acl operation is not
    // evidence of an unrestricted server. Probe aliases on other mounts too.
    // https://github.com/torvalds/linux/blob/v6.14/fs/smb/client/xattr.c#L310-L343
    // https://github.com/torvalds/linux/blob/v6.14/fs/smb/client/inode.c#L1372-L1394
    // https://github.com/torvalds/linux/blob/v6.14/fs/smb/client/cifsacl.c#L48-L63
    // https://man7.org/linux/man-pages/man8/mount.cifs.8.html
    for name in [
        c"system.cifs_acl",
        c"system.smb3_acl",
        c"system.cifs_ntsd",
        c"system.smb3_ntsd",
        c"system.cifs_ntsd_full",
        c"system.smb3_ntsd_full",
    ] {
        if attribute_size(file, name)?.is_some() {
            return Err(io::Error::other(
                "cannot preserve the server's SMB access controls across filesystems",
            ));
        }
    }
    if matches!(mount.kind, b"cifs" | b"smb3") {
        return Err(io::Error::other(
            "cannot verify the server's SMB access controls across filesystems",
        ));
    }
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
    let label = attribute(file, c"security.selinux").unwrap_or_else(|e| {
        // GNU mv diagnoses a failed context lookup and still attempts the copy.
        // https://github.com/coreutils/coreutils/blob/v9.7/src/copy.c#L1025-L1060
        eprintln!("Could not read the SELinux context for the copy: {e}");
        None
    });
    check_attribute_names(file, side, mount.kind == b"ntfs3")?;
    Ok(label)
}

// GNU mv requests the source context on creation by default and allows a
// destination default when policy prevents that request. Use a short-lived
// thread so its creation context cannot affect later journal or file writes.
// https://github.com/coreutils/coreutils/blob/v9.7/src/mv.c#L121-L148
// https://github.com/coreutils/coreutils/blob/v9.7/src/copy.c#L1012-L1075
// https://github.com/SELinuxProject/selinux/blob/3.8/libselinux/src/procattr.c
fn create_with_label<T: Send>(
    label: &[u8],
    create: impl FnOnce() -> io::Result<T> + Send,
) -> io::Result<T> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .spawn_scoped(scope, || {
                // proc_pid_attr_write accepts a raw context. Opening an existing
                // attribute avoids accidentally creating a file on a missing procfs.
                // https://github.com/torvalds/linux/blob/v6.14/fs/proc/base.c
                use std::io::Write;
                let set = File::options()
                    .write(true)
                    .open("/proc/thread-self/attr/fscreate")
                    .and_then(|mut file| file.write_all(label));
                if let Err(e) = set {
                    eprintln!("Could not request the source SELinux context for the copy: {e}");
                }
                create()
            })?
            .join()
            .map_err(|_| io::Error::other("copy creation thread stopped"))?
    })
}

fn verify_copy_access(copy: &File, mount: Mount<'_>) -> io::Result<Option<Vec<u8>>> {
    let label = checked_label(copy, CopySide::Destination, mount)?;
    // File capabilities live in security.capability. Leave source capabilities
    // behind and refuse unexpected capabilities on a newly created copy.
    // https://man7.org/linux/man-pages/man7/capabilities.7.html
    // https://man7.org/linux/man-pages/man7/xattr.7.html
    if attribute(copy, c"security.capability")?.is_some() {
        return Err(io::Error::other(
            "the destination assigned unexpected file capabilities",
        ));
    }
    Ok(label)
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
// https://github.com/torvalds/linux/blob/v6.14/fs/proc/fd.c#L57-L60
// https://github.com/torvalds/linux/blob/v6.14/fs/proc_namespace.c#L143-L184
#[derive(Clone, Copy)]
struct Mount<'a> {
    kind: &'a [u8],
    nosuid: bool,
    super_options: &'a [u8],
}

fn fd_mount_id(file: &File) -> io::Result<String> {
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
    info.lines()
        .find_map(|line| line.strip_prefix("mnt_id:"))
        .map(|value| value.trim().to_owned())
        .ok_or_else(|| io::Error::other("missing mount id in fdinfo"))
}

pub(super) fn path_mount_id(path: &Path) -> Option<String> {
    let file = crate::open_flags::open_path(path, O_NOFOLLOW).ok()?;
    fd_mount_id(&file).ok()
}

fn file_mount<'a>(file: &File, mounts: &'a [u8]) -> io::Result<Mount<'a>> {
    let id = fd_mount_id(file).ok();
    for line in mounts.split(|&b| b == b'\n') {
        let mut fields = line.split(|&b| b == b' ');
        if fields.next() == id.as_deref().map(str::as_bytes)
            && let Some(options) = fields.nth(4)
        {
            let mut fs = fields.skip_while(|&f| f != b"-").skip(1);
            let kind = fs
                .next()
                .ok_or_else(|| io::Error::other("missing filesystem type in mount information"))?;
            return Ok(Mount {
                kind,
                super_options: fs
                    .nth(1)
                    .ok_or_else(|| io::Error::other("missing filesystem mount options"))?,
                nosuid: options
                    .split(|&b| b == b',')
                    .any(|option| option == b"nosuid"),
            });
        }
    }
    Err(io::Error::other("could not identify the file's mount"))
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

#[derive(Debug, Clone, Copy)]
pub(super) enum CopyPermissions {
    Forward(Option<u32>),
    Restore(Option<u32>),
}

impl CopyPermissions {
    fn mode(self, source: u32, mount: Mount<'_>) -> io::Result<u32> {
        let source = source & 0o7777;
        match self {
            Self::Forward(Some(planned)) if planned != source => {
                Err(source_changed(SourceChanged::Item))
            }
            Self::Restore(Some(original)) => Ok(original),
            Self::Restore(None) if matches!(mount.kind, b"vfat" | b"msdos" | b"exfat") => {
                Ok(source & 0o600)
            }
            _ => Ok(source),
        }
    }
}

fn create_copy(
    directory: &File,
    dst: &OsStr,
    operation: &str,
    mode: u32,
    #[cfg(test)] force_named: bool,
) -> io::Result<(File, Option<OsString>)> {
    // vfs_tmpfile reports EOPNOTSUPP when there is no tmpfile operation.
    // All other errors, including seccomp ENOSYS, remain authoritative.
    // https://github.com/torvalds/linux/blob/v6.14/fs/namei.c#L3869-L3886
    let tmpfile = || open_at(directory, OsStr::new("."), O_WRONLY | O_TMPFILE, 0);
    #[cfg(test)]
    let tmpfile = || {
        if force_named {
            Err(io::Error::from_raw_os_error(95))
        } else {
            tmpfile()
        }
    };
    match tmpfile() {
        Ok(file) => return Ok((file, None)),
        Err(e) if e.raw_os_error() == Some(95) => {}
        Err(e) => return Err(e),
    }

    // Check the actual empty stage before writing. For a sticky parent,
    // the filesystem decides whether the caller may create and remove it.
    // https://github.com/torvalds/linux/blob/v6.14/fs/namei.c (may_delete)
    if !crate::journal::valid_journal_id(operation) {
        return Err(io::Error::other("invalid operation ID for copy staging"));
    }
    // msdos_format_name can truncate every suffix to the same 8.3 entry.
    // https://github.com/torvalds/linux/blob/v6.14/fs/fat/namei_msdos.c
    for n in 0..128 {
        let name = OsString::from(format!(".etude-stage-{operation}-{n}"));
        if name.as_bytes().eq_ignore_ascii_case(dst.as_bytes()) {
            continue;
        }
        match open_at(directory, &name, O_WRONLY | O_CREAT | O_EXCL, mode & 0o600) {
            Ok(file) => return Ok((file, Some(name))),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other(
        "could not reserve a copy staging name after 128 attempts; the filesystem may truncate names",
    ))
}

fn require_free(directory: &File, name: &OsStr) -> io::Result<()> {
    match identity_at(directory, name) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
        Err(e) => Err(e),
    }
}

fn check_tmpfile_link(
    error: io::Error,
    dst: &OsStr,
    own: (u64, u64),
    lookup: impl FnOnce() -> io::Result<(u64, u64)>,
) -> io::Result<()> {
    if error.kind() != io::ErrorKind::AlreadyExists {
        return Err(error);
    }
    match lookup() {
        Ok(now) if now == own => Ok(()),
        Ok(_) => Err(error),
        Err(err) if super::is_absent(&err) => Err(error),
        Err(_) => Err(copy_left_uncertain(error, dst)),
    }
}

fn copy_unlink(
    src_dir: &File,
    src: &OsStr,
    original: (u64, u64),
    dst_dir: &File,
    dst: &OsStr,
    (operation, permissions): (&str, CopyPermissions),
    mut sync_directory: impl FnMut(&File) -> io::Result<()>,
) -> io::Result<MoveOutcome> {
    // O_NONBLOCK avoids waiting for a FIFO substituted before open. O_EXCL
    // with O_CREAT also refuses dangling symlinks at the destination.
    // https://man7.org/linux/man-pages/man2/open.2.html
    let mut source = open_at(src_dir, src, NOFOLLOW_NONBLOCK, 0)?;
    let before = source.metadata()?;
    if !before.is_file() || identity(&before) != original {
        return Err(source_changed(SourceChanged::Item));
    }
    check_unlink_directory(src_dir, before.uid())?;
    let mounts = fs::read("/proc/self/mountinfo")?;
    let src_mount = file_mount(&source, &mounts)?;
    let mode = permissions.mode(before.mode(), src_mount)?;
    let source_directory = open_at(src_dir, OsStr::new("."), O_DIRECTORY, 0)?;
    let source_label = checked_label(&source, CopySide::Source, src_mount)?;
    // fsync on an O_PATH descriptor fails. Reopen the pinned directory for
    // reading before creating anything. A search-only directory still works
    // for rename, but cannot satisfy the cross-device durability barrier.
    // https://man7.org/linux/man-pages/man2/open.2.html
    // https://man7.org/linux/man-pages/man2/fsync.2.html
    let directory = open_at(dst_dir, OsStr::new("."), O_DIRECTORY, 0)?;
    check_unlink_directory(&directory, before.uid())?;
    require_free(&directory, dst)?;
    let dst_mount = file_mount(&directory, &mounts)?;
    if matches!(dst_mount.kind, b"cifs" | b"smb3") {
        return Err(io::Error::other(
            "cannot reproduce the server's SMB access controls across filesystems",
        ));
    }
    let synthetic = has_mount_permissions(&directory)?;
    #[cfg(test)]
    let force_named = tests::NO_TMPFILE.get();
    let create = || {
        create_copy(
            &directory,
            dst,
            operation,
            mode,
            #[cfg(test)]
            force_named,
        )
    };
    let (mut copy, stage) = if let Some(label) = source_label.as_deref() {
        create_with_label(label, create)?
    } else {
        create()?
    };
    let mut published = false;
    let result = (|| {
        let created = copy.metadata()?;
        let made = identity(&created);
        if stage.is_some() {
            // A synthetic filesystem can assign ownership or mask permissions.
            // Check the real empty stage before writing a single source byte.
            if (created.uid(), created.gid()) != (before.uid(), before.gid())
                || (!synthetic && created.mode() & 0o7777 & !mode != 0)
            {
                return Err(io::Error::other(
                    "the named stage could not preserve file ownership or permissions",
                ));
            }
            // Also exclude filesystem-generated aliases of the hidden name.
            require_free(&directory, dst)?;
        }
        let copy_label = verify_copy_access(&copy, dst_mount)?;
        #[cfg(test)]
        tests::during_copy(&mut source, &mut copy)?;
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
        let mut mode = mode;
        if src_mount.nosuid || dst_mount.nosuid {
            mode &= !0o6000;
        }
        set_copy_permissions(&copy, &created, &before, mode)?;
        copy.sync_all()?;
        // FAT masks modes and rounds modification times. Baseline the finished
        // inode after our own writes, set_times, permissions and sync.
        // https://github.com/torvalds/linux/blob/v6.14/fs/fat/file.c#L421-L455
        // https://github.com/torvalds/linux/blob/v6.14/fs/exfat/file.c#L107-L143
        // https://github.com/torvalds/linux/blob/v6.14/fs/fat/misc.c (fat_truncate_mtime)
        // https://github.com/torvalds/linux/blob/v6.14/fs/exfat/misc.c (exfat_set_entry_time)
        let copied = scan::observe_read("metadata", copy.metadata())?;
        if bytes != before.len() || copied.len() != bytes {
            return Err(io::Error::other(COPY_MISMATCH));
        }
        let effective = copied.mode() & 0o7777;
        let mode_ok = match permissions {
            CopyPermissions::Restore(Some(_)) => effective == mode,
            CopyPermissions::Restore(None) => effective & !mode == 0,
            CopyPermissions::Forward(_) => true,
        };
        if !mode_ok {
            return Err(io::Error::other(format!(
                "the destination could not restore permissions {mode:04o} (effective mode {:04o})",
                copied.mode() & 0o7777
            )));
        }
        if !synthetic && (copied.mode() & 0o7777 != mode || copied.mtime() != before.mtime()) {
            return Err(io::Error::other(
                "the destination could not preserve the file's permissions or modification time",
            ));
        }
        #[cfg(test)]
        tests::before_publish();
        let ready = copy.metadata()?;
        let mtime = |md: &Metadata| timestamp(dst_mount.kind, md.mtime(), md.mtime_nsec());
        let ctime = |md: &Metadata| timestamp(dst_mount.kind, md.ctime(), md.ctime_nsec());
        if copied.len() != ready.len()
            || mtime(&copied) != mtime(&ready)
            || ctime(&copied) != ctime(&ready)
        {
            return Err(io::Error::other("the copy changed during the move"));
        }
        check_unlink_directory(&directory, before.uid())?;
        if let Some(name) = &stage {
            if identity_at(&directory, name)? != made {
                return Err(io::Error::other("the staging name changed during the move"));
            }
            linux_rename::no_replace_at(directory.as_raw_fd(), name, directory.as_raw_fd(), dst)?;
        } else if let Err(e) = link_pinned(&copy, &directory, dst) {
            // An O_TMPFILE copy has no name for anyone else to link, so the
            // copy's own inode at the destination can only be this link: one
            // sent again after its reply was lost (NFS) and refused EEXIST.
            // https://man7.org/linux/man-pages/man2/link.2.html (BUGS)
            // https://man7.org/linux/man-pages/man2/open.2.html (O_TMPFILE)
            check_tmpfile_link(e, dst, identity(&ready), || identity_at(&directory, dst))?;
        }
        published = true;
        // Both link and rename can update ctime. Keep the post-sync length
        // and mtime, then sample ctime immediately after our own change.
        let linked = copy.metadata()?;
        let ctime_baseline = ctime(&linked);
        // The file sync above covers its data and metadata. Persist the name
        // after publication and before the final source checks and unlink.
        // https://man7.org/linux/man-pages/man2/fsync.2.html
        super::supported_directory_sync(sync_directory(&directory))?;
        #[cfg(test)]
        tests::run_after_copy();
        if verify_copy_access(&copy, dst_mount)? != copy_label
            || checked_label(&source, CopySide::Source, src_mount)? != source_label
        {
            return Err(io::Error::other(
                "the SELinux context changed during the move",
            ));
        }
        if !unchanged_since(&before, &source.metadata()?) {
            return Err(source_changed(SourceChanged::Item));
        }
        scan::verify_read("cross_device_bytes");
        let final_copy = copy.metadata()?;
        if (
            final_copy.uid(),
            final_copy.gid(),
            final_copy.mode() & 0o7777,
        ) != (before.uid(), before.gid(), copied.mode() & 0o7777)
            || final_copy.nlink() != 1
            || copied.len() != final_copy.len()
            || mtime(&copied) != mtime(&final_copy)
            || ctime_baseline != ctime(&final_copy)
        {
            return Err(io::Error::other("the copy changed during the move"));
        }
        remove_source(src_dir, src, &source, dst_dir, dst, made)?;
        let mut notices = access_notices(before.mode(), final_copy.mode());
        if let CopyPermissions::Restore(Some(original)) = permissions {
            for gained in access_notices(original, before.mode()) {
                notices.push(format!("Kept the original permissions. Copying the holding volume's mode would have made the file {gained}."));
            }
        }
        if matches!(permissions, CopyPermissions::Restore(None))
            && before.mode() & 0o7777 != effective
        {
            notices.push(format!(
                "No original mode was recorded. Restored mode {effective:04o} from holding mode {:04o}.",
                before.mode() & 0o7777
            ));
        }
        if source_label != copy_label {
            notices.push("The copy uses the destination SELinux context.".to_owned());
        }
        Ok(MoveOutcome {
            method: Method::CopyUnlink,
            notices,
        })
    })();
    let outcome = result.map_err(|e| {
        // The open source pins its inode. A positive link count means it is
        // still reachable, including when its original name was moved aside.
        // https://man7.org/linux/man-pages/man2/unlink.2.html
        let name = if published {
            Some(dst)
        } else {
            stage.as_deref()
        };
        if let Some(name) = name {
            let intact = source.metadata().is_ok_and(|md| md.nlink() > 0);
            rollback_copy(e, intact, &directory, name, &copy)
        } else {
            e
        }
    })?;
    // The source name is already gone. Record the move even if the directory
    // cannot confirm durability.
    // https://man7.org/linux/man-pages/man2/fsync.2.html
    Ok(super::finish_copy(
        sync_directory(&source_directory),
        outcome,
    ))
}

// https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/stat.h#L27-L40
fn access_notices(before: u32, after: u32) -> Vec<String> {
    let gained = after & !before;
    let group = (gained >> 3) & 7;
    let other = gained & 7;
    let everyone = group & other & (after >> 6);
    let mut notices = Vec::new();
    for (bits, who) in [
        (everyone, "everyone on this computer"),
        (group & !everyone, "the file's group"),
        (other & !everyone, "other users"),
    ] {
        let access = match bits {
            1 => "executable",
            2 => "writable",
            3 => "writable and executable",
            4 => "readable",
            5 => "readable and executable",
            6 => "readable and writable",
            7 => "readable, writable and executable",
            _ => continue,
        };
        notices.push(format!("{access} by {who} at the destination"));
    }
    notices
}

// Nanosecond fields do not imply nanosecond clock resolution. v6.10,
// v6.11 and v6.12 all use a coarse clock; v6.13 has opt-in multigrain ctime.
// https://github.com/torvalds/linux/blob/v6.10/fs/inode.c#L2495-L2501
// https://github.com/torvalds/linux/blob/v6.11/fs/inode.c#L2606-L2612
// https://github.com/torvalds/linux/blob/v6.12/fs/inode.c#L2644-L2650
// https://github.com/torvalds/linux/blob/v6.13/fs/inode.c#L2755-L2805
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
        pub(super) static NO_TMPFILE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static BEFORE_LINK: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        static KILL_COPY: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
        static BEFORE_PUBLISH: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        static AFTER_COPY: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }
    pub(super) fn before_link() {
        if let Some(hook) = BEFORE_LINK.take() {
            hook();
        }
    }
    pub(super) fn during_copy(source: &mut File, copy: &mut File) -> io::Result<()> {
        if let Some(partial) = KILL_COPY.get() {
            if partial {
                io::copy(&mut io::Read::take(source, 3), copy)?;
            }
            kill_self();
        }
        Ok(())
    }
    fn kill_self() {
        std::process::Command::new("kill")
            .args(["-KILL", &std::process::id().to_string()])
            .status()
            .unwrap();
        panic!("SIGKILL did not terminate the child");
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
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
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
            .map(|outcome| outcome.method)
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
            .unwrap()
            .method,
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
            assert!(unsupported_attribute(name, CopySide::Source));
        }
        for side in [CopySide::Source, CopySide::Destination] {
            assert!(!unsupported_attribute(b"user.comment", side));
            assert!(unsupported_attribute(b"system.posix_acl_access", side));
            assert!(unsupported_attribute(b"trusted.acl", side));
            assert!(!unsupported_attribute(b"security.selinux", side));
        }
        assert!(!unsupported_attribute(
            b"security.capability",
            CopySide::Source
        ));
        assert!(unsupported_attribute(
            b"security.capability",
            CopySide::Destination
        ));
    }

    fn set_acl(file: &File, name: &CStr) {
        set_named_acl(file, name, 2, 4);
    }

    fn set_named_acl(file: &File, name: &CStr, entry_tag: u16, perm: u16) {
        // The named user and mask receive perm; group and other receive none.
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
        let mut entries = [
            (
                1u16,
                if file.metadata().unwrap().is_dir() && name == c"system.posix_acl_access" {
                    7
                } else {
                    6
                },
                u32::MAX,
            ),
            (entry_tag, perm, 23456),
            (4, 0, u32::MAX),
            (16, perm, u32::MAX),
            (32, 0, u32::MAX),
        ];
        entries.sort_by_key(|e| e.0);
        for (tag, perm, id) in entries {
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
    fn restoring_a_copy_caps_permissions_before_publication_and_reports_the_difference() {
        let dir = Scratch::new("restore-mode");
        let src = dir.0.join("source");
        fs::write(&src, b"held").unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o777)).unwrap();
        let from = SourceCheck {
            permissions: CopyPermissions::Restore(Some(0o640)),
            ..SourceCheck::unchecked(&src)
        };
        let outcome = move_with(
            from,
            &dir.0.join("dest"),
            None,
            |_, _, _, _| Err(io::ErrorKind::CrossesDevices.into()),
            File::sync_all,
        )
        .unwrap();
        assert_eq!(
            dir.0.join("dest").metadata().unwrap().mode() & 0o7777,
            0o640
        );
        assert!(!outcome.notices.is_empty());
    }

    #[test]
    fn source_directory_sync_failure_after_unlink_keeps_the_destination() {
        let dir = Scratch::new("source-sync");
        let source = dir.0.join("source");
        fs::write(&source, b"held").unwrap();
        fs::hard_link(&source, dir.0.join("other-name")).unwrap();
        let dest_dir = dir.0.join("out");
        fs::create_dir(&dest_dir).unwrap();
        let src_parent = open_checked_folder(&dir.0, None).unwrap();
        let dst_parent = open_checked_folder(&dest_dir, None).unwrap();
        let mut syncs = Vec::new();
        let outcome = copy_unlink(
            &src_parent,
            OsStr::new("source"),
            identity(&source.metadata().unwrap()),
            &dst_parent,
            OsStr::new("dest"),
            ("test", CopyPermissions::Forward(None)),
            |dir| {
                syncs.push(identity(&dir.metadata()?));
                if syncs.len() == 1 {
                    assert!(source.exists());
                    dir.sync_all()
                } else {
                    assert!(!source.exists());
                    Err(io::Error::other("source directory sync failed"))
                }
            },
        )
        .unwrap();
        assert_eq!(
            syncs,
            [
                identity(&dst_parent.metadata().unwrap()),
                identity(&src_parent.metadata().unwrap())
            ]
        );
        assert!(
            outcome
                .notices
                .last()
                .unwrap()
                .contains("source directory sync failed")
        );
        assert_eq!(fs::read(dest_dir.join("dest")).unwrap(), b"held");
    }

    #[test]
    fn exhausted_stage_names_refuse_without_touching_any_occupant() {
        let dir = Scratch::new("stage-names");
        let folder = open_checked_folder(&dir.0, None).unwrap();
        for i in 0..128 {
            fs::write(dir.0.join(format!(".etude-stage-test-{i}")), b"occupied").unwrap();
        }
        assert!(
            create_copy(&folder, OsStr::new("dest"), "test", 0o600, true)
                .unwrap_err()
                .to_string()
                .contains("128 attempts")
        );
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 128);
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
            ("test", CopyPermissions::Forward(None)),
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
            move_into_validated(SourceCheck::unchecked(&from), &to, None)
                .unwrap()
                .method,
            Method::Rename
        );
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(fs::read(to).unwrap(), b"original");
    }

    #[test]
    fn widening_names_the_new_permissions_and_their_recipients() {
        assert!(access_notices(0o640, 0o600).is_empty());
        assert_eq!(
            access_notices(0o644, 0o777),
            ["writable and executable by everyone on this computer at the destination"]
        );
        assert_eq!(
            access_notices(0o600, 0o640),
            ["readable by the file's group at the destination"]
        );
        assert_eq!(
            access_notices(0o640, 0o647),
            ["readable, writable and executable by other users at the destination"]
        );
    }

    #[test]
    fn a_shared_directory_needs_sticky_protection_for_fallback_unlinks() {
        let dir = Scratch::new("shared-parent");
        let source = dir.0.join("source");
        let dest = dir.0.join("dest");
        fs::write(&source, b"original").unwrap();
        let directory = File::open(&dir.0).unwrap();
        for mode in [0o707, 0o700] {
            directory
                .set_permissions(fs::Permissions::from_mode(mode))
                .unwrap();
            if mode == 0o700 {
                set_named_acl(&directory, c"system.posix_acl_access", 2, 3);
                assert_ne!(directory.metadata().unwrap().mode() & 0o020, 0);
            }
            for kind in [io::ErrorKind::Unsupported, io::ErrorKind::CrossesDevices] {
                let err = dir.force_error(kind).unwrap_err();
                assert!(
                    err.to_string().contains("writable by another user"),
                    "{err}"
                );
                assert_eq!(fs::read(&source).unwrap(), b"original");
                assert!(!dest.exists());
            }
            assert_eq!(
                move_into_validated(SourceCheck::unchecked(&source), &dest, None)
                    .unwrap()
                    .method,
                Method::Rename
            );
            fs::rename(&dest, &source).unwrap();
        }
        // chmod changes ACL_MASK. The named user still has write in its
        // entry, but cannot exercise it with a read-only mask.
        directory
            .set_permissions(fs::Permissions::from_mode(0o740))
            .unwrap();
        assert!(!directory_has_named_writer(&directory).unwrap());
        dir.force_error(io::ErrorKind::CrossesDevices).unwrap();
        fs::rename(&dest, &source).unwrap();
        set_named_acl(&directory, c"system.posix_acl_access", 8, 3);
        for kind in [io::ErrorKind::Unsupported, io::ErrorKind::CrossesDevices] {
            dir.force_error(kind).unwrap();
            fs::rename(&dest, &source).unwrap();
        }
        // Use a fresh directory without the directory ACL above.
        let sticky = Scratch::new("sticky-parent");
        fs::set_permissions(&sticky.0, fs::Permissions::from_mode(0o1777)).unwrap();
        let foreign_uid = sticky.0.metadata().unwrap().uid() + 1;
        assert_eq!(
            check_unlink_directory(&File::open(&sticky.0).unwrap(), foreign_uid)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        NO_TMPFILE.set(true);
        for kind in [io::ErrorKind::Unsupported, io::ErrorKind::CrossesDevices] {
            fs::write(sticky.0.join("source"), b"original").unwrap();
            sticky.force_error(kind).unwrap();
            assert_eq!(fs::read(sticky.0.join("dest")).unwrap(), b"original");
            fs::remove_file(sticky.0.join("dest")).unwrap();
        }
        NO_TMPFILE.set(false);
    }

    #[test]
    fn both_fallbacks_accept_directories_created_under_umask_0002() {
        const CHILD: &str = "ETUDE_TEST_GROUP_UMASK";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new("sh").args(["-c", "umask 0002 && exec \"$@\"", "sh"])
                .arg(std::env::current_exe().unwrap()).args(["--exact",
                    "apply::linux::tests::both_fallbacks_accept_directories_created_under_umask_0002"])
                .env(CHILD, "1").env("ETUDE_JOURNAL_KEY", "34".repeat(32)).status().unwrap();
            assert!(status.success());
            return;
        }
        let dir = Scratch::new("group-umask");
        let from = dir.0.join("source-folder");
        let to = dir.0.join("destination-folder");
        for path in [&from, &to] {
            fs::create_dir(path).unwrap();
            assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o775);
        }
        for kind in [io::ErrorKind::Unsupported, io::ErrorKind::CrossesDevices] {
            let source = from.join("note");
            let dest = to.join("note");
            fs::write(&source, b"original").unwrap();
            move_with(
                SourceCheck::unchecked(&source),
                &dest,
                None,
                |_, _, _, _| Err(kind.into()),
                File::sync_all,
            )
            .unwrap();
            assert!(!source.exists());
            assert_eq!(fs::read(&dest).unwrap(), b"original");
            fs::remove_file(dest).unwrap();
        }
    }

    #[test]
    fn rollback_rechecks_the_directory_before_unlinking() {
        let dir = Scratch::new("rollback-shared");
        let original = dir.0.join("source");
        fs::write(&original, b"original").unwrap();
        let output_dir = dir.0.join("out");
        fs::create_dir(&output_dir).unwrap();
        let path = output_dir.join("dest");
        let err = move_with(
            SourceCheck::unchecked(&original),
            &path,
            None,
            |_, _, _, _| Err(io::ErrorKind::Unsupported.into()),
            |d| {
                d.set_permissions(fs::Permissions::from_mode(0o777))?;
                Err(io::Error::other("failed directory sync"))
            },
        )
        .unwrap_err();
        assert!(super::super::is_copy_left_behind(&err));
        assert_eq!(fs::read(&original).unwrap(), b"original");
        assert_eq!(fs::read(&path).unwrap(), b"original");
    }

    #[test]
    fn only_empty_path_enoent_retries_publication() {
        for errno in [1, 13, 17, 18, 22, 38, 95] {
            let e = with_proc_fallback(Err(io::Error::from_raw_os_error(errno)), || {
                panic!("retried errno {errno}")
            })
            .unwrap_err();
            assert_eq!(e.raw_os_error(), Some(errno));
        }
        let missing = || Err(io::Error::from_raw_os_error(2));
        assert!(with_proc_fallback(missing(), || Ok(())).is_ok());
        assert_eq!(
            with_proc_fallback(missing(), missing)
                .unwrap_err()
                .raw_os_error(),
            Some(2)
        );
        assert_eq!(
            with_proc_fallback(missing(), || Err(io::Error::from_raw_os_error(17)))
                .unwrap_err()
                .raw_os_error(),
            Some(17)
        );
    }

    #[test]
    fn tmpfile_link_collision_checks_the_destination_once() {
        let own = (1, 2);
        let dst = OsStr::new("occupied");
        for (observed, replayed, uncertain) in [
            (Ok(own), true, false),
            (Ok((1, 3)), false, false),
            (Err(2), false, false),
            (Err(13), false, true),
        ] {
            let mut lookups = 0;
            let result = check_tmpfile_link(io::Error::from_raw_os_error(17), dst, own, || {
                lookups += 1;
                observed.map_err(io::Error::from_raw_os_error)
            });
            assert_eq!(lookups, 1, "{observed:?}");
            assert_eq!(result.is_ok(), replayed, "{observed:?}");
            if let Err(error) = result {
                assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
                let detail = super::super::copy_left_details(&error);
                assert_eq!(detail.is_some(), uncertain, "{observed:?}");
                if let Some(detail) = detail {
                    assert!(!detail.confirmed);
                    assert_eq!(detail.leaf, dst);
                }
            }
        }
    }

    /// A link that finds the pinned file at the destination (its earlier
    /// reply lost, or another process's link) keeps both names and says the
    /// second one was left. Any other file there is a collision.
    #[test]
    fn a_link_that_finds_its_own_file_keeps_both_names() {
        let dir = Scratch::new("link-replayed");
        let from = dir.0.join("source");
        let to = dir.0.join("dest");
        fs::write(&from, b"pinned").unwrap();
        let (src, dst) = (from.clone(), to.clone());
        BEFORE_LINK.set(Some(Box::new(move || fs::hard_link(src, dst).unwrap())));
        let err = move_with(
            SourceCheck::unchecked(&from),
            &to,
            None,
            |_, _, _, _| Err(io::ErrorKind::Unsupported.into()),
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(super::super::is_copy_left_behind(&err), "{err}");
        assert_eq!(fs::read(&from).unwrap(), b"pinned");
        assert_eq!(fs::read(&to).unwrap(), b"pinned");

        let other = dir.0.join("other-source");
        fs::write(&other, b"mine").unwrap();
        let taken = dir.0.join("taken");
        fs::write(&taken, b"theirs").unwrap();
        let err = move_with(
            SourceCheck::unchecked(&other),
            &taken,
            None,
            |_, _, _, _| Err(io::ErrorKind::Unsupported.into()),
            |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&other).unwrap(), b"mine");
        assert_eq!(fs::read(&taken).unwrap(), b"theirs");
    }

    /// Rollback that finds its own copy under the name and removes it shows
    /// the rename or link never took that name: the lost-reply mark goes.
    #[test]
    fn a_copy_rolled_back_clears_the_lost_reply() {
        let dir = Scratch::new("rolled-back");
        let name = OsStr::new("copy");
        fs::write(dir.0.join(name), b"copy").unwrap();
        let directory = File::open(&dir.0).unwrap();
        let pinned = File::open(dir.0.join(name)).unwrap();
        let error = rollback_copy(
            super::super::reply_may_be_lost(io::Error::from_raw_os_error(5)),
            true,
            &directory,
            name,
            &pinned,
        );
        assert!(!super::super::move_outcome_may_be_hidden(&error), "{error}");
        assert_eq!(error.raw_os_error(), Some(5));
        assert!(!dir.0.join(name).exists());

        // Still ours but kept (the source is gone): reported, and its cause
        // is no longer a lost reply.
        fs::write(dir.0.join(name), b"copy").unwrap();
        let pinned = File::open(dir.0.join(name)).unwrap();
        let error = rollback_copy(
            super::super::reply_may_be_lost(io::Error::from_raw_os_error(5)),
            false,
            &directory,
            name,
            &pinned,
        );
        assert!(super::super::is_copy_left_behind(&error), "{error}");
        let cause = super::super::without_copy_left(error);
        assert!(!super::super::move_outcome_may_be_hidden(&cause), "{cause}");
        assert!(dir.0.join(name).exists());
    }

    #[test]
    fn link_uses_the_pinned_inode_after_the_source_name_is_replaced() {
        let dir = Scratch::new("pinned-link");
        let from = dir.0.join("source");
        let to = dir.0.join("dest");
        fs::write(&from, b"pinned").unwrap();
        let old = dir.0.join("old");
        let src = from.clone();
        BEFORE_LINK.set(Some(Box::new(move || {
            fs::rename(&src, old).unwrap();
            fs::write(src, b"replacement").unwrap();
        })));
        let err = move_with(
            SourceCheck::unchecked(&from),
            &to,
            None,
            |_, _, _, _| Err(io::ErrorKind::Unsupported.into()),
            |_| {
                assert_eq!(fs::read(&to)?, b"pinned");
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(super::super::source_change(&err), Some(SourceChanged::Item));
        assert_eq!(fs::read(&from).unwrap(), b"replacement");
        assert_eq!(fs::read(dir.0.join("old")).unwrap(), b"pinned");
        assert!(!to.exists());
    }

    #[test]
    fn a_second_copy_link_blocks_source_removal() {
        let dir = Scratch::new("second-copy-link");
        let source = dir.0.join("source");
        fs::write(&source, b"original").unwrap();
        let second = dir.0.join("second");
        let stage = dir.0.join(".etude-stage-standalone-0");
        // Add the link before our post-publication ctime baseline. The
        // stable metadata and the final link count both protect the source.
        NO_TMPFILE.set(true);
        BEFORE_PUBLISH.set(Some(Box::new(move || {
            fs::hard_link(stage, second).unwrap()
        })));
        let err = dir.force_error(io::ErrorKind::CrossesDevices).unwrap_err();
        NO_TMPFILE.set(false);
        assert_eq!(err.to_string(), "the copy changed during the move");
        assert_eq!(fs::read(source).unwrap(), b"original");
        assert!(!dir.0.join("dest").exists());
    }

    #[test]
    fn named_publication_collision_rolls_back_only_the_staged_inode() {
        let dir = Scratch::new("named-collision");
        fs::write(dir.0.join("source"), b"original").unwrap();
        fs::write(dir.0.join(".etude-stage-standalone-0"), b"user file").unwrap();
        NO_TMPFILE.set(true);
        let dst = dir.0.join("dest");
        let staged = dir.0.join(".etude-stage-standalone-1");
        BEFORE_PUBLISH.set(Some(Box::new(move || {
            assert!(!dst.exists());
            assert_eq!(fs::read(staged).unwrap(), b"original");
            fs::write(dst, b"occupant").unwrap();
        })));
        assert_eq!(
            dir.force_error(io::ErrorKind::CrossesDevices)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(dir.0.join("source")).unwrap(), b"original");
        assert_eq!(fs::read(dir.0.join("dest")).unwrap(), b"occupant");
        assert_eq!(
            fs::read(dir.0.join(".etude-stage-standalone-0")).unwrap(),
            b"user file"
        );
        assert!(!dir.0.join(".etude-stage-standalone-1").exists());
        NO_TMPFILE.set(false);
    }

    #[test]
    fn kill_during_named_staging_preserves_source_at_each_boundary() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::Command;
        const CHILD: &str = "ETUDE_TEST_NAMED_COPY_IN";
        if let Some(root) = std::env::var_os(CHILD) {
            let dir = Scratch(root.into());
            NO_TMPFILE.set(true);
            let phase = fs::read(dir.0.join("phase")).unwrap();
            match phase.as_slice() {
                b"empty" => KILL_COPY.set(Some(false)),
                b"partial" => KILL_COPY.set(Some(true)),
                b"synced" => BEFORE_PUBLISH.set(Some(Box::new(kill_self))),
                b"published" => AFTER_COPY.set(Some(Box::new(kill_self))),
                _ => unreachable!(),
            }
            panic!(
                "missed kill hook: {:?}",
                dir.force_error(io::ErrorKind::CrossesDevices)
            );
        }
        for phase in ["empty", "partial", "synced", "published"] {
            let dir = Scratch::new(phase);
            fs::write(dir.0.join("phase"), phase).unwrap();
            fs::write(dir.0.join("source"), b"original").unwrap();
            let status = Command::new(std::env::current_exe().unwrap()).args(["--exact",
                "apply::linux::tests::kill_during_named_staging_preserves_source_at_each_boundary"])
                .env(CHILD, &dir.0).env("ETUDE_JOURNAL_KEY", "34".repeat(32)).status().unwrap();
            assert_eq!(status.signal(), Some(9));
            assert_eq!(fs::read(dir.0.join("source")).unwrap(), b"original");
            let stage = dir.0.join(".etude-stage-standalone-0");
            if phase == "published" {
                assert!(!stage.exists());
                assert_eq!(fs::read(dir.0.join("dest")).unwrap(), b"original");
            } else {
                assert!(!dir.0.join("dest").exists());
                let expected: &[u8] = match phase {
                    "empty" => b"",
                    "partial" => b"ori",
                    _ => b"original",
                };
                assert_eq!(fs::read(&stage).unwrap(), expected);
                NO_TMPFILE.set(true);
                dir.force_error(io::ErrorKind::CrossesDevices).unwrap();
                NO_TMPFILE.set(false);
                assert_eq!(fs::read(&stage).unwrap(), expected);
                assert_eq!(fs::read(dir.0.join("dest")).unwrap(), b"original");
            }
        }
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
    #[ignore = "requires ETUDE_TEST_SMALL_TMPFS pointing to a dedicated tmpfs smaller than 12 MiB"]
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
        let parent = PathBuf::from(std::env::var_os("ETUDE_TEST_SMALL_TMPFS").unwrap())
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
    #[ignore = "requires ETUDE_TEST_SECOND_GID naming a supplementary group"]
    fn actual_group_inheritance_selects_named_copy_and_staging_refuses_a_default_acl() {
        let dir = Scratch::new("creation-group");
        let source = dir.0.join("source");
        fs::write(&source, b"private").unwrap();
        let gid = std::env::var("ETUDE_TEST_SECOND_GID")
            .unwrap()
            .parse()
            .unwrap();
        let directory = File::open(&dir.0).unwrap();
        let original_group = source.metadata().unwrap().gid();
        std::os::unix::fs::fchown(&directory, None, Some(gid)).unwrap();

        // Exercise the actual named fallback with both group policies.
        NO_TMPFILE.set(true);
        for mode in [0o700, 0o2700] {
            directory
                .set_permissions(fs::Permissions::from_mode(mode))
                .unwrap();
            let reference = dir.0.join("reference");
            let assigned = File::create(&reference).unwrap().metadata().unwrap().gid();
            fs::remove_file(reference).unwrap();
            std::os::unix::fs::fchown(File::open(&source).unwrap(), None, Some(assigned)).unwrap();
            let dest = dir.0.join("dest");
            dir.force_error(io::ErrorKind::CrossesDevices).unwrap();
            assert_eq!(dest.metadata().unwrap().gid(), assigned);
            fs::rename(&dest, &source).unwrap();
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
        // The named fallback refuses this mismatched group with no residue.
        let err = dir.force_error(io::ErrorKind::CrossesDevices).unwrap_err();
        assert!(err.to_string().contains("ownership"), "{err}");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        NO_TMPFILE.set(false);
        let err = dir.force_error(io::ErrorKind::CrossesDevices).unwrap_err();
        assert!(err.to_string().contains("extended access ACL"), "{err}");
        assert_eq!(fs::read(source).unwrap(), b"private");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    #[ignore = "requires ETUDE_TEST_SECOND_GID naming a supplementary group"]
    fn killed_ownership_stage_leaves_no_hidden_name_and_retries() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::Command;
        const CHILD: &str = "ETUDE_TEST_KILL_COPY_IN";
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
        let gid = std::env::var("ETUDE_TEST_SECOND_GID")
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
            .env("ETUDE_JOURNAL_KEY", "34".repeat(32))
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
            operation: "test",
            permissions: CopyPermissions::Forward(None),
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
        assert!(!super::super::is_copy_left_behind(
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
