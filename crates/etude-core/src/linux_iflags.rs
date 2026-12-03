//! Linux inode flags (`FS_IOC_GETFLAGS`) for detecting locked files and folders.
//!
//! Linux does not carry BSD `st_flags` in `stat(2)`. Immutable (`chattr +i`,
//! `FS_IMMUTABLE_FL`) and append-only (`chattr +a`, `FS_APPEND_FL`) attributes
//! are read with `ioctl(fd, FS_IOC_GETFLAGS, &flags)`. Both flags cause the
//! VFS to refuse `rename(2)` and `unlink(2)` with `EPERM` (even for root):
//! see `may_delete` in `fs/namei.c`
//! (<https://github.com/torvalds/linux/blob/master/fs/namei.c>).
//!
//! Unlike macOS, which distinguishes user-clearable `UF_IMMUTABLE` (`uchg`)
//! from root-only `SF_IMMUTABLE` (`schg`), Linux requires `CAP_LINUX_IMMUTABLE`
//! to set or clear either `FS_IMMUTABLE_FL` or `FS_APPEND_FL`:
//! <https://man7.org/linux/man-pages/man7/capabilities.7.html>.
//!
//! Because this crate keeps zero dependencies, every kernel constant below is
//! taken from the upstream Linux UAPI headers or man pages cited beside it.

#![cfg(target_os = "linux")]

use std::ffi::{c_int, c_long};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

#[cfg(not(any(
    target_arch = "x86",
    target_arch = "x86_64",
    target_arch = "riscv64",
    target_arch = "loongarch64",
    target_arch = "s390x",
    target_arch = "aarch64",
    target_arch = "arm",
    target_arch = "powerpc",
    target_arch = "powerpc64",
)))]
compile_error!(
    "linux_iflags: ioctl/open/errno constants are not verified for this CPU; \
     check arch/*/include/uapi/asm/{ioctl,fcntl,errno}.h before enabling it"
);

// _IOC bit layout and direction bits.
// Generic (x86, arm64, arm, riscv, loongarch, s390 have no arch ioctl.h and
// inherit asm-generic via include/uapi/asm-generic/Kbuild `mandatory-y += ioctl.h`):
// https://github.com/torvalds/linux/blob/master/include/uapi/asm-generic/ioctl.h
// https://github.com/torvalds/linux/blob/master/include/uapi/asm-generic/Kbuild
#[cfg(not(any(target_arch = "powerpc", target_arch = "powerpc64")))]
const IOC_SIZEBITS: u32 = 14;
#[cfg(not(any(target_arch = "powerpc", target_arch = "powerpc64")))]
const IOC_WRITE: u32 = 1;
#[cfg(not(any(target_arch = "powerpc", target_arch = "powerpc64")))]
const IOC_READ: u32 = 2;

// PowerPC overrides _IOC_SIZEBITS, _IOC_DIRBITS, and direction bits:
// https://github.com/torvalds/linux/blob/master/arch/powerpc/include/uapi/asm/ioctl.h
#[cfg(any(target_arch = "powerpc", target_arch = "powerpc64"))]
const IOC_SIZEBITS: u32 = 13;
#[cfg(any(target_arch = "powerpc", target_arch = "powerpc64"))]
const IOC_WRITE: u32 = 4;
#[cfg(any(target_arch = "powerpc", target_arch = "powerpc64"))]
const IOC_READ: u32 = 2;

// Common across asm-generic and PowerPC:
// https://github.com/torvalds/linux/blob/master/include/uapi/asm-generic/ioctl.h
const IOC_NRBITS: u32 = 8;
const IOC_TYPEBITS: u32 = 8;
const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = IOC_NRSHIFT + IOC_NRBITS;
const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + IOC_TYPEBITS;
const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + IOC_SIZEBITS;

const fn ioc(dir: u32, kind: u8, nr: u8, size: usize) -> u32 {
    (dir << IOC_DIRSHIFT)
        | ((kind as u32) << IOC_TYPESHIFT)
        | ((nr as u32) << IOC_NRSHIFT)
        | ((size as u32) << IOC_SIZESHIFT)
}

/// `#define FS_IOC_GETFLAGS _IOR('f', 1, long)`
///
/// The request number encodes `sizeof(long)` (8 on 64-bit, 4 on 32-bit), but
/// the pointer argument passed to `ioctl(2)` is a 32-bit `int *`, not `long *`.
/// Sources:
/// - <https://github.com/torvalds/linux/blob/master/include/uapi/linux/fs.h>
/// - <https://github.com/torvalds/linux/blob/master/fs/file_attr.c> (`ioctl_getflags`)
/// - <https://man7.org/linux/man-pages/man2/ioctl_iflags.2.html>
/// - <https://man7.org/linux/man-pages/man2/FS_IOC_SETFLAGS.2const.html>
pub const FS_IOC_GETFLAGS: u32 = ioc(IOC_READ, b'f', 1, core::mem::size_of::<c_long>());

/// `#define FS_IOC_SETFLAGS _IOW('f', 2, long)`
///
/// Exposed for integration tests that lock and unlock fixtures directly.
/// Like `FS_IOC_GETFLAGS`, the pointer argument is a 32-bit `const int *`.
/// Source: <https://github.com/torvalds/linux/blob/master/include/uapi/linux/fs.h>
pub const FS_IOC_SETFLAGS: u32 = ioc(IOC_WRITE, b'f', 2, core::mem::size_of::<c_long>());

/// `#define FS_IMMUTABLE_FL 0x00000010` (`chattr +i`): file or folder cannot be
/// modified, renamed, or unlinked.
/// Source: <https://github.com/torvalds/linux/blob/master/include/uapi/linux/fs.h>
pub const FS_IMMUTABLE_FL: u32 = 0x0000_0010;

/// `#define FS_APPEND_FL 0x00000020` (`chattr +a`): file can only be opened
/// with `O_APPEND` and cannot be renamed or unlinked; a directory with `+a`
/// forbids removing or renaming entries out of it.
/// Sources:
/// - <https://github.com/torvalds/linux/blob/master/include/uapi/linux/fs.h>
/// - <https://github.com/torvalds/linux/blob/master/fs/namei.c> (`may_delete`)
/// - <https://man7.org/linux/man-pages/man2/FS_IOC_SETFLAGS.2const.html>
pub const FS_APPEND_FL: u32 = 0x0000_0020;

/// Mask of Linux inode flags treated as locked.
pub const LOCK_FLAGS: u32 = FS_IMMUTABLE_FL | FS_APPEND_FL;

// Open flags for opening without following symlinks or blocking on a FIFO.
// - arm64, arm, powerpc: O_NOFOLLOW = 1 << 15
//   https://github.com/torvalds/linux/blob/master/arch/arm64/include/uapi/asm/fcntl.h
//   https://github.com/torvalds/linux/blob/master/arch/arm/include/uapi/asm/fcntl.h
//   https://github.com/torvalds/linux/blob/master/arch/powerpc/include/uapi/asm/fcntl.h
// - x86, riscv, loongarch, s390: asm-generic O_NOFOLLOW = 1 << 17
//   https://github.com/torvalds/linux/blob/master/include/uapi/asm-generic/fcntl.h
#[cfg(any(
    target_arch = "aarch64",
    target_arch = "arm",
    target_arch = "powerpc",
    target_arch = "powerpc64"
))]
const O_NOFOLLOW: i32 = 1 << 15;
#[cfg(not(any(
    target_arch = "aarch64",
    target_arch = "arm",
    target_arch = "powerpc",
    target_arch = "powerpc64"
)))]
const O_NOFOLLOW: i32 = 1 << 17;

// O_NONBLOCK = 1 << 11 on every CPU allowed above (asm-generic/fcntl.h):
// https://github.com/torvalds/linux/blob/master/include/uapi/asm-generic/fcntl.h
const O_NONBLOCK: i32 = 1 << 11;

// Errno numbers from asm-generic (used by every CPU allowed above; PowerPC's
// arch/powerpc/include/uapi/asm/errno.h overrides only EDEADLOCK):
// - https://github.com/torvalds/linux/blob/master/include/uapi/asm-generic/errno-base.h
// - https://github.com/torvalds/linux/blob/master/include/uapi/asm-generic/errno.h
// - https://github.com/torvalds/linux/blob/master/arch/powerpc/include/uapi/asm/errno.h
const EPERM: i32 = 1;
const ENXIO: i32 = 6;
const EACCES: i32 = 13;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
const ENOSYS: i32 = 38;
const ELOOP: i32 = 40;
const EOPNOTSUPP: i32 = 95;

// glibc declares `int ioctl(int fd, unsigned long int request, ...)`, while
// musl/Android follow POSIX `int ioctl(int fd, int request, ...)`.
#[cfg(not(any(target_env = "musl", target_os = "android")))]
type IoctlRequest = core::ffi::c_ulong;
#[cfg(any(target_env = "musl", target_os = "android"))]
type IoctlRequest = c_int;

unsafe extern "C" {
    fn ioctl(fd: c_int, request: IoctlRequest, ...) -> c_int;
}

/// Whether `flags` from `FS_IOC_GETFLAGS` marks the entry as locked.
pub const fn flags_lock(flags: u32) -> bool {
    flags & LOCK_FLAGS != 0
}

/// Read Linux inode flags for `path` using `meta` from an earlier `lstat`.
///
/// Returns `Ok(None)` when `path` is not a regular file or directory, cannot be
/// opened for reading (e.g. `0o000` permissions, a replacement symlink or FIFO),
/// or resides on a filesystem that does not support `FS_IOC_GETFLAGS`
/// (`ENOTTY`, `EOPNOTSUPP`, `EINVAL`, `ENOSYS`, `EPERM`, `EACCES`).
pub fn read_flags(path: &Path, meta: &fs::Metadata) -> io::Result<Option<u32>> {
    if !meta.is_file() && !meta.is_dir() {
        return Ok(None);
    }
    let outcome = (|| -> io::Result<Option<u32>> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(err) => {
                return match err.raw_os_error() {
                    Some(ELOOP | ENXIO | EACCES | EPERM) => Ok(None),
                    _ => Err(err),
                };
            }
        };
        // Kernel `ioctl_getflags` calls `put_user(fa.flags, (unsigned int __user *)argp)`
        // (32-bit int), despite `_IOR('f', 1, long)` in the request code.
        let mut raw: c_int = 0;
        // SAFETY: `file` is an open descriptor, `FS_IOC_GETFLAGS` writes a
        // single 32-bit `c_int` to `&mut raw`.
        let rc = unsafe { ioctl(file.as_raw_fd(), FS_IOC_GETFLAGS as IoctlRequest, &mut raw) };
        if rc == 0 {
            return Ok(Some(raw as u32));
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            // `vfs_fileattr_get` returns -ENOIOCTLCMD when a filesystem has no
            // `fileattr_get` op, which `vfs_ioctl` translates to -ENOTTY.
            // FUSE/network/special filesystems may also return EOPNOTSUPP,
            // EINVAL, ENOSYS, EPERM, or EACCES.
            // Sources: fs/file_attr.c, fs/ioctl.c, ioctl(2).
            Some(ENOTTY | EOPNOTSUPP | EINVAL | ENOSYS | EPERM | EACCES) => Ok(None),
            _ => Err(err),
        }
    })();
    crate::scan::observe_read("metadata", outcome)
}

/// Whether `path` (with metadata `meta`) carries `FS_IMMUTABLE_FL` or
/// `FS_APPEND_FL`. Unsupported filesystems answer `Ok(false)`.
pub fn is_locked_with_meta(path: &Path, meta: &fs::Metadata) -> io::Result<bool> {
    read_flags(path, meta).map(|flags| flags.is_some_and(flags_lock))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn ioctl_request_numbers_match_kernel_encoding() {
        #[cfg(any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "riscv64",
            target_arch = "loongarch64",
            target_arch = "s390x"
        ))]
        {
            assert_eq!(FS_IOC_GETFLAGS, 0x8008_6601);
            assert_eq!(FS_IOC_SETFLAGS, 0x4008_6602);
        }
        #[cfg(any(target_arch = "x86", target_arch = "arm"))]
        {
            assert_eq!(FS_IOC_GETFLAGS, 0x8004_6601);
            assert_eq!(FS_IOC_SETFLAGS, 0x4004_6602);
        }
        #[cfg(target_arch = "powerpc64")]
        {
            assert_eq!(FS_IOC_GETFLAGS, 0x4008_6601);
            assert_eq!(FS_IOC_SETFLAGS, 0x8008_6602);
        }
        #[cfg(target_arch = "powerpc")]
        {
            assert_eq!(FS_IOC_GETFLAGS, 0x4004_6601);
            assert_eq!(FS_IOC_SETFLAGS, 0x8004_6602);
        }
    }

    #[test]
    fn flag_mask_matches_immutable_and_append_only() {
        assert!(!flags_lock(0));
        assert!(flags_lock(FS_IMMUTABLE_FL));
        assert!(flags_lock(FS_APPEND_FL));
        assert!(flags_lock(FS_IMMUTABLE_FL | FS_APPEND_FL));
        // Non-locking flags from include/uapi/linux/fs.h:
        // FS_NODUMP_FL (0x40), FS_NOATIME_FL (0x80), FS_EXTENT_FL (0x80000),
        // FS_NOCOW_FL (0x800000).
        assert!(!flags_lock(
            0x0000_0040 | 0x0000_0080 | 0x0008_0000 | 0x0080_0000
        ));
    }

    #[test]
    fn non_regular_unreadable_and_unsupported_fs_are_not_locked() {
        let dir = std::env::temp_dir().join(format!("etude-linux-iflags-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let regular = dir.join("plain.txt");
        fs::write(&regular, b"x").unwrap();
        let reg_meta = fs::symlink_metadata(&regular).unwrap();
        assert!(!is_locked_with_meta(&regular, &reg_meta).unwrap());

        let dir_meta = fs::symlink_metadata(&dir).unwrap();
        assert!(!is_locked_with_meta(&dir, &dir_meta).unwrap());

        // Symlink: never followed, never errors.
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&regular, &link).unwrap();
        let link_meta = fs::symlink_metadata(&link).unwrap();
        assert!(!is_locked_with_meta(&link, &link_meta).unwrap());
        // Even if called with a regular-file metadata (simulating a TOCTOU swap
        // from regular file to symlink), O_NOFOLLOW refuses to follow it.
        assert!(!is_locked_with_meta(&link, &reg_meta).unwrap());

        // Unreadable (mode 000) file: treated as not locked rather than error.
        let unreadable = dir.join("no_read.txt");
        fs::write(&unreadable, b"x").unwrap();
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
        let unread_meta = fs::symlink_metadata(&unreadable).unwrap();
        let unreadable_result = is_locked_with_meta(&unreadable, &unread_meta);
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!unreadable_result.unwrap());

        // procfs does not support FS_IOC_GETFLAGS (returns ENOTTY): treated as
        // not locked rather than an error.
        let proc_version = Path::new("/proc/version");
        if let Ok(proc_meta) = fs::symlink_metadata(proc_version) {
            assert_eq!(read_flags(proc_version, &proc_meta).unwrap(), None);
            assert!(!is_locked_with_meta(proc_version, &proc_meta).unwrap());
        }

        // FIFO: must not block (even if probed with regular-file metadata to
        // simulate a TOCTOU swap).
        let fifo = dir.join("pipe");
        let status = std::process::Command::new("mkfifo").arg(&fifo).status();
        if status.is_ok_and(|s| s.success()) {
            let fifo_meta = fs::symlink_metadata(&fifo).unwrap();
            assert!(!is_locked_with_meta(&fifo, &fifo_meta).unwrap());
            assert!(!is_locked_with_meta(&fifo, &reg_meta).unwrap());
        }

        fs::remove_dir_all(&dir).unwrap();
    }
}
