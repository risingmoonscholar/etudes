//! Linux inode flags (`statx(2)` + safe `FS_IOC_GETFLAGS` fallback) for
//! detecting locked files and folders.
//!
//! Linux does not carry BSD `st_flags` in `stat(2)`. Immutable (`chattr +i`,
//! `FS_IMMUTABLE_FL` / `STATX_ATTR_IMMUTABLE`) and append-only (`chattr +a`,
//! `FS_APPEND_FL` / `STATX_ATTR_APPEND`) attributes both cause the VFS to
//! refuse `rename(2)` and `unlink(2)` with `EPERM` (even for root):
//! see `may_delete` in `fs/namei.c`
//! (<https://github.com/torvalds/linux/blob/v6.14/fs/namei.c>).
//!
//! Unlike macOS, which distinguishes user-clearable `UF_IMMUTABLE` (`uchg`)
//! from root-only `SF_IMMUTABLE` (`schg`), Linux requires `CAP_LINUX_IMMUTABLE`
//! to set or clear either `FS_IMMUTABLE_FL` or `FS_APPEND_FL`:
//! <https://man7.org/linux/man-pages/man7/capabilities.7.html>.
//!
//! Reading flags MUST NOT open arbitrary pathnames directly: a device node
//! swapped in after an earlier `lstat(2)` would have its driver's `open` called
//! even with `O_NOFOLLOW | O_NONBLOCK`, and opening requires read permission on
//! the file (missing mode `000` immutable files). Instead we:
//! 1. Pin the parent directory with `openat(AT_FDCWD, parent, O_PATH | O_DIRECTORY | O_CLOEXEC)`
//!    (works on search-only directories and never invokes device drivers).
//! 2. Call `statx(parent_fd, leaf, AT_SYMLINK_NOFOLLOW | AT_NO_AUTOMOUNT, STATX_TYPE, &stx)`
//!    directly via `syscall(2)` (Linux 4.11+; glibc added a wrapper in 2.28 and
//!    musl added one in 1.2.5 — absent in musl 1.2.4 — so direct `syscall(2)`
//!    works across all glibc and musl versions). `statx(2)` reads
//!    `STATX_ATTR_IMMUTABLE` and `STATX_ATTR_APPEND` (validated by
//!    `stx_attributes_mask`) without opening the entry, including on mode `000`
//!    files.
//! 3. Only when `statx(2)` cannot answer (`ENOSYS`/`EPERM`, or a filesystem
//!    that leaves either lock bit unset in `stx_attributes_mask`), fall back to
//!    `FS_IOC_GETFLAGS` safely: pin the entry with `openat(parent_fd, leaf,
//!    O_PATH | O_NOFOLLOW | O_CLOEXEC)`, `fstat(2)` that `O_PATH` fd to confirm
//!    it is a regular file or directory (never a device, FIFO, socket, or
//!    symlink), reopen that exact pinned inode via the procfs magic link
//!    `/proc/self/fd/<fd>`, and run `ioctl(fd, FS_IOC_GETFLAGS, &raw)`.
//! 4. Never silently treat a denied or blocked flag read (`EACCES`, `EPERM`,
//!    `EOPNOTSUPP`, `EINVAL`, `ENOSYS`, or unavailable `/proc/self/fd`) as
//!    unlocked: return [`LockState::Unknown`] so callers hold or refuse safely.
//!
//! Because this crate keeps zero dependencies, every kernel constant below is
//! taken from the upstream Linux v6.14 UAPI headers or man pages cited beside
//! it.

#![cfg(target_os = "linux")]

use std::ffi::{CString, c_char, c_int, c_long, c_uint};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::open_flags::{O_CLOEXEC, O_DIRECTORY, O_NOFOLLOW, O_NONBLOCK, O_PATH};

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
    "linux_iflags: ioctl/open/errno/statx constants are not verified for this CPU; \
     check arch/*/include/uapi/asm/{ioctl,fcntl,errno}.h and syscall tables before enabling it"
);

// _IOC bit layout and direction bits.
// Generic (x86, arm64, arm, riscv, loongarch, s390 have no arch ioctl.h and
// inherit asm-generic via include/uapi/asm-generic/Kbuild `mandatory-y += ioctl.h`):
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/ioctl.h
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/Kbuild
#[cfg(not(any(target_arch = "powerpc", target_arch = "powerpc64")))]
const IOC_SIZEBITS: u32 = 14;
#[cfg(not(any(target_arch = "powerpc", target_arch = "powerpc64")))]
const IOC_WRITE: u32 = 1;
#[cfg(not(any(target_arch = "powerpc", target_arch = "powerpc64")))]
const IOC_READ: u32 = 2;

// PowerPC overrides _IOC_SIZEBITS, _IOC_DIRBITS, and direction bits:
// https://github.com/torvalds/linux/blob/v6.14/arch/powerpc/include/uapi/asm/ioctl.h
#[cfg(any(target_arch = "powerpc", target_arch = "powerpc64"))]
const IOC_SIZEBITS: u32 = 13;
#[cfg(any(target_arch = "powerpc", target_arch = "powerpc64"))]
const IOC_WRITE: u32 = 4;
#[cfg(any(target_arch = "powerpc", target_arch = "powerpc64"))]
const IOC_READ: u32 = 2;

// Common across asm-generic and PowerPC:
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/ioctl.h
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
/// The request number encodes `sizeof(long)` (8 on 64-bit LP64, 4 on 32-bit
/// ILP32/x32), but the pointer argument passed to `ioctl(2)` is a 32-bit
/// `int *`, not `long *`.
/// Sources:
/// - <https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/fs.h>
/// - <https://github.com/torvalds/linux/blob/v6.14/fs/ioctl.c>
/// - <https://man7.org/linux/man-pages/man2/ioctl_iflags.2.html>
/// - <https://man7.org/linux/man-pages/man2/FS_IOC_SETFLAGS.2const.html>
pub const FS_IOC_GETFLAGS: u32 = ioc(IOC_READ, b'f', 1, core::mem::size_of::<c_long>());

/// `#define FS_IOC_SETFLAGS _IOW('f', 2, long)`
///
/// Exposed for integration tests that lock and unlock fixtures directly.
/// Like `FS_IOC_GETFLAGS`, the pointer argument is a 32-bit `const int *`.
/// Source: <https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/fs.h>
pub const FS_IOC_SETFLAGS: u32 = ioc(IOC_WRITE, b'f', 2, core::mem::size_of::<c_long>());

/// `#define FS_IMMUTABLE_FL 0x00000010` (`chattr +i`): file or folder cannot be
/// modified, renamed, or unlinked.
/// Source: <https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/fs.h>
pub const FS_IMMUTABLE_FL: u32 = 0x0000_0010;

/// `#define FS_APPEND_FL 0x00000020` (`chattr +a`): file can only be opened
/// with `O_APPEND` and cannot be renamed or unlinked; a directory with `+a`
/// forbids removing or renaming entries out of it.
/// Sources:
/// - <https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/fs.h>
/// - <https://github.com/torvalds/linux/blob/v6.14/fs/namei.c> (`may_delete`)
/// - <https://man7.org/linux/man-pages/man2/FS_IOC_SETFLAGS.2const.html>
pub const FS_APPEND_FL: u32 = 0x0000_0020;

/// Mask of Linux inode flags treated as locked.
pub const LOCK_FLAGS: u32 = FS_IMMUTABLE_FL | FS_APPEND_FL;

// `statx(2)` constants from Linux v6.14 UAPI headers:
// - https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/fcntl.h
// - https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/stat.h
// - https://man7.org/linux/man-pages/man2/statx.2.html
const AT_FDCWD: c_int = -100;
const AT_SYMLINK_NOFOLLOW: c_int = 0x100;
const AT_NO_AUTOMOUNT: c_int = 0x800;

const STATX_TYPE: u32 = 0x0000_0001;

/// `#define STATX_ATTR_IMMUTABLE 0x00000010`
/// Source: <https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/stat.h>
pub const STATX_ATTR_IMMUTABLE: u64 = 0x0000_0010;

/// `#define STATX_ATTR_APPEND 0x00000020`
/// Source: <https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/stat.h>
pub const STATX_ATTR_APPEND: u64 = 0x0000_0020;

const STATX_LOCK_ATTRS: u64 = STATX_ATTR_IMMUTABLE | STATX_ATTR_APPEND;

// File type bits from inode(7) / include/uapi/linux/stat.h:
// https://man7.org/linux/man-pages/man7/inode.7.html
const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;

// O_RDONLY is 0 in include/uapi/asm-generic/fcntl.h on every supported CPU.
const O_RDONLY: c_int = 0;

// `statx(2)` syscall numbers per CPU, verified from Linux v6.14 syscall tables.
// Linux added `statx(2)` in 4.11; glibc added the wrapper in 2.28
// (https://man7.org/linux/man-pages/man2/statx.2.html); musl added it in 1.2.5
// (https://github.com/ifduyue/musl/blob/v1.2.5/src/linux/statx.c, absent in v1.2.4).
// Calling `syscall(NR_STATX, ...)` directly avoids linking against a symbol
// absent on older glibc/musl and reports `ENOSYS` cleanly without musl's
// silent `fstatat` emulation.
//
// Sources:
// - x86_64: https://github.com/torvalds/linux/blob/v6.14/arch/x86/entry/syscalls/syscall_64.tbl (332)
// - x86: https://github.com/torvalds/linux/blob/v6.14/arch/x86/entry/syscalls/syscall_32.tbl (383)
// - aarch64, riscv64, loongarch64: https://github.com/torvalds/linux/blob/v6.14/scripts/syscall.tbl (291),
//   used via arch/arm64/tools/syscall_64.tbl -> ../../../scripts/syscall.tbl,
//   arch/riscv/kernel/Makefile.syscalls, arch/loongarch/kernel/Makefile.syscalls
// - arm: https://github.com/torvalds/linux/blob/v6.14/arch/arm/tools/syscall.tbl (397)
// - powerpc, powerpc64: https://github.com/torvalds/linux/blob/v6.14/arch/powerpc/kernel/syscalls/syscall.tbl (383)
// - s390x: https://github.com/torvalds/linux/blob/v6.14/arch/s390/kernel/syscalls/syscall.tbl (379)
#[cfg(target_arch = "x86_64")]
const NR_STATX: c_long = 332;
#[cfg(any(
    target_arch = "x86",
    target_arch = "powerpc",
    target_arch = "powerpc64"
))]
const NR_STATX: c_long = 383;
#[cfg(any(
    target_arch = "aarch64",
    target_arch = "riscv64",
    target_arch = "loongarch64"
))]
const NR_STATX: c_long = 291;
#[cfg(target_arch = "arm")]
const NR_STATX: c_long = 397;
#[cfg(target_arch = "s390x")]
const NR_STATX: c_long = 379;

// Errno numbers from asm-generic (used by every CPU allowed above; PowerPC's
// arch/powerpc/include/uapi/asm/errno.h overrides only EDEADLOCK):
// - https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/errno-base.h
// - https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/errno.h
// - https://github.com/torvalds/linux/blob/v6.14/arch/powerpc/include/uapi/asm/errno.h
const EPERM: i32 = 1;
const ENOENT: i32 = 2;
const ENXIO: i32 = 6;
const EACCES: i32 = 13;
const ENOTDIR: i32 = 20;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
const ENOSYS: i32 = 38;
const ELOOP: i32 = 40;
const EOPNOTSUPP: i32 = 95;

// Exact UAPI layout of `struct statx_timestamp` and `struct statx` (256 bytes):
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/stat.h
#[repr(C)]
#[derive(Default)]
struct StatxTimestamp {
    tv_sec: i64,
    tv_nsec: u32,
    __reserved: i32,
}

#[repr(C)]
#[derive(Default)]
struct Statx {
    stx_mask: u32,                      // 0x00
    stx_blksize: u32,                   // 0x04
    stx_attributes: u64,                // 0x08
    stx_nlink: u32,                     // 0x10
    stx_uid: u32,                       // 0x14
    stx_gid: u32,                       // 0x18
    stx_mode: u16,                      // 0x1c
    __spare0: [u16; 1],                 // 0x1e
    stx_ino: u64,                       // 0x20
    stx_size: u64,                      // 0x28
    stx_blocks: u64,                    // 0x30
    stx_attributes_mask: u64,           // 0x38
    stx_atime: StatxTimestamp,          // 0x40
    stx_btime: StatxTimestamp,          // 0x50
    stx_ctime: StatxTimestamp,          // 0x60
    stx_mtime: StatxTimestamp,          // 0x70
    stx_rdev_major: u32,                // 0x80
    stx_rdev_minor: u32,                // 0x84
    stx_dev_major: u32,                 // 0x88
    stx_dev_minor: u32,                 // 0x8c
    stx_mnt_id: u64,                    // 0x90
    stx_dio_mem_align: u32,             // 0x98
    stx_dio_offset_align: u32,          // 0x9c
    stx_subvol: u64,                    // 0xa0
    stx_atomic_write_unit_min: u32,     // 0xa8
    stx_atomic_write_unit_max: u32,     // 0xac
    stx_atomic_write_segments_max: u32, // 0xb0
    stx_dio_read_offset_align: u32,     // 0xb4
    __spare3: [u64; 9],                 // 0xb8..0x100
}

// glibc declares `int ioctl(int fd, unsigned long int request, ...)`, while
// musl/Android follow POSIX `int ioctl(int fd, int request, ...)`.
#[cfg(not(any(target_env = "musl", target_os = "android")))]
type IoctlRequest = core::ffi::c_ulong;
#[cfg(any(target_env = "musl", target_os = "android"))]
type IoctlRequest = c_int;

unsafe extern "C" {
    fn ioctl(fd: c_int, request: IoctlRequest, ...) -> c_int;
    fn openat(dirfd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    fn syscall(number: c_long, ...) -> c_long;
}

/// Outcome of querying Linux immutable/append-only attributes for an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockState {
    /// Confirmed immutable (`STATX_ATTR_IMMUTABLE` / `FS_IMMUTABLE_FL`) or
    /// append-only (`STATX_ATTR_APPEND` / `FS_APPEND_FL`).
    Locked,
    /// Confirmed not locked (both attributes reported clear, filesystem
    /// reports `ENOTTY` for `FS_IOC_GETFLAGS`, or entry is not a regular file
    /// or directory).
    Unlocked,
    /// Lock state could not be determined because reading attributes was
    /// denied or blocked (`EACCES`, `EPERM`, `EOPNOTSUPP`, `EINVAL`, `ENOSYS`,
    /// or `/proc/self/fd` unavailable for safe fallback reopening). Callers
    /// must NOT treat this as provably unlocked.
    Unknown,
}

/// Whether `flags` from `FS_IOC_GETFLAGS` marks the entry as locked.
pub const fn flags_lock(flags: u32) -> bool {
    flags & LOCK_FLAGS != 0
}

fn c_path(bytes: &[u8]) -> io::Result<CString> {
    CString::new(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))
}

fn openat_fd(dirfd: RawFd, name: &CString, flags: c_int) -> io::Result<OwnedFd> {
    // SAFETY: `dirfd` is either `AT_FDCWD` or a live directory fd, `name` is a
    // NUL-terminated path, and `O_CREAT`/`O_TMPFILE` are never set so no mode
    // argument is read by the kernel.
    let fd = unsafe { openat(dirfd, name.as_ptr(), flags, 0 as c_uint) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `openat` returned a fresh open file descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Pin `path`'s parent directory with `O_PATH | O_DIRECTORY | O_CLOEXEC` so
/// subsequent `statx(2)` and fallback `openat(2)` calls resolve the leaf name
/// in the exact same directory inode without re-traversing earlier components.
fn pin_parent(path: &Path) -> io::Result<(Option<OwnedFd>, CString)> {
    if let Some(name) = path.file_name() {
        let leaf = c_path(name.as_bytes())?;
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            let parent_c = c_path(parent.as_os_str().as_bytes())?;
            let dir = openat_fd(AT_FDCWD, &parent_c, O_PATH | O_DIRECTORY | O_CLOEXEC)?;
            return Ok((Some(dir), leaf));
        }
        return Ok((None, leaf));
    }
    let full = c_path(path.as_os_str().as_bytes())?;
    Ok((None, full))
}

fn statx_at(dirfd: RawFd, leaf: &CString) -> io::Result<Statx> {
    let mut stx = Statx::default();
    let flags = AT_SYMLINK_NOFOLLOW | AT_NO_AUTOMOUNT;
    // SAFETY: live dirfd (or AT_FDCWD), live NUL-terminated CString, valid
    // writable `Statx` buffer. Passing six `c_long` words (unused 6th = 0)
    // satisfies musl's variadic `syscall()` reader:
    // https://github.com/ifduyue/musl/blob/v1.2.5/src/misc/syscall.c
    let rc = unsafe {
        syscall(
            NR_STATX,
            dirfd as c_long,
            leaf.as_ptr() as usize as c_long,
            flags as c_long,
            STATX_TYPE as c_long,
            (&mut stx as *mut Statx) as usize as c_long,
            0 as c_long,
        )
    };
    if rc == 0 {
        Ok(stx)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Safe `FS_IOC_GETFLAGS` fallback when `statx(2)` cannot answer.
///
/// Pins the target with `O_PATH | O_NOFOLLOW | O_CLOEXEC` (which never opens
/// the entry for I/O and never calls a device driver's `open`, per `open(2)`),
/// checks `fstat(2)` on that pinned descriptor to ensure it is a regular file
/// or directory, then reopens that exact pinned inode through the procfs magic
/// link `/proc/self/fd/<fd>` (per `symlink(7)` and `proc_pid_fd(5)`).
fn ioctl_fallback_at(dirfd: RawFd, leaf: &CString) -> io::Result<LockState> {
    let path_fd = match openat_fd(dirfd, leaf, O_PATH | O_NOFOLLOW | O_CLOEXEC) {
        Ok(fd) => fd,
        Err(err) => {
            return match err.raw_os_error() {
                Some(EACCES | EPERM) => Ok(LockState::Unknown),
                _ => Err(err),
            };
        }
    };
    let path_file = File::from(path_fd);
    let meta = path_file.metadata()?;
    if !meta.is_file() && !meta.is_dir() {
        return Ok(LockState::Unlocked);
    }

    // Reopen the exact pinned inode via `/proc/self/fd/<fd>`. Do NOT pass
    // `O_NOFOLLOW` here because `/proc/self/fd/<fd>` is a procfs magic link
    // that resolves directly to the pinned dentry/inode; `O_NOFOLLOW` would
    // fail with `ELOOP`.
    let proc_fd_path = CString::new(format!("/proc/self/fd/{}", path_file.as_raw_fd()))
        .expect("decimal fd has no NUL");
    let real_fd = match openat_fd(AT_FDCWD, &proc_fd_path, O_RDONLY | O_NONBLOCK | O_CLOEXEC) {
        Ok(fd) => fd,
        Err(err) => {
            return match err.raw_os_error() {
                // Mode 000 file, LSM denial, or `/proc` unmounted: we cannot
                // read flags safely without risking a pathname TOCTOU swap.
                Some(EACCES | EPERM | ENOENT | ENOTDIR | ENXIO | ELOOP) => Ok(LockState::Unknown),
                _ => Err(err),
            };
        }
    };
    // Keep `path_file` alive until the reopen above has completed.
    drop(path_file);

    // Kernel `ioctl_getflags` calls `put_user(fa.flags, (unsigned int __user *)argp)`
    // (32-bit int), despite `_IOR('f', 1, long)` in the request code.
    let mut raw: c_int = 0;
    // SAFETY: `real_fd` is an open descriptor to a regular file or directory,
    // and `FS_IOC_GETFLAGS` writes a single 32-bit `c_int` to `&mut raw`.
    let rc = unsafe {
        ioctl(
            real_fd.as_raw_fd(),
            FS_IOC_GETFLAGS as IoctlRequest,
            &mut raw,
        )
    };
    if rc == 0 {
        return Ok(if flags_lock(raw as u32) {
            LockState::Locked
        } else {
            LockState::Unlocked
        });
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        // `vfs_fileattr_get` returns -ENOIOCTLCMD when a filesystem has no
        // `fileattr_get` op, which `vfs_ioctl` translates to -ENOTTY.
        // Sources: fs/ioctl.c, ioctl_iflags(2).
        Some(ENOTTY) => Ok(LockState::Unlocked),
        // Permission denial, seccomp filter, or ambiguous error: do not assume
        // unlocked.
        Some(EPERM | EACCES | EOPNOTSUPP | EINVAL | ENOSYS) => Ok(LockState::Unknown),
        _ => Err(err),
    }
}

fn check_lock_inner(path: &Path) -> io::Result<LockState> {
    let (parent_fd, leaf) = match pin_parent(path) {
        Ok(pinned) => pinned,
        Err(err) => {
            return match err.raw_os_error() {
                Some(EACCES | EPERM) => Ok(LockState::Unknown),
                _ => Err(err),
            };
        }
    };
    let dirfd = parent_fd.as_ref().map_or(AT_FDCWD, AsRawFd::as_raw_fd);

    match statx_at(dirfd, &leaf) {
        Ok(stx) => {
            if (stx.stx_attributes & stx.stx_attributes_mask & STATX_LOCK_ATTRS) != 0 {
                return Ok(LockState::Locked);
            }
            if (stx.stx_mask & STATX_TYPE) != 0 {
                let kind = u32::from(stx.stx_mode) & S_IFMT;
                if kind != S_IFREG && kind != S_IFDIR {
                    return Ok(LockState::Unlocked);
                }
            }
            if (stx.stx_attributes_mask & STATX_LOCK_ATTRS) == STATX_LOCK_ATTRS {
                return Ok(LockState::Unlocked);
            }
            // Filesystem did not report both immutable and append-only bits in
            // `stx_attributes_mask`; fall back to the safe `O_PATH` + ioctl path.
            ioctl_fallback_at(dirfd, &leaf)
        }
        Err(err) => match err.raw_os_error() {
            // Kernel < 4.11 or seccomp blocking `statx(2)`: try the safe ioctl path.
            Some(ENOSYS | EPERM) => ioctl_fallback_at(dirfd, &leaf),
            Some(EACCES) => Ok(LockState::Unknown),
            _ => Err(err),
        },
    }
}

/// Query Linux immutable / append-only lock state for `path` without following
/// symlinks and without opening device nodes or FIFOs.
pub fn check_lock_at(path: &Path) -> io::Result<LockState> {
    crate::scan::observe_read("metadata", check_lock_inner(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn ioctl_request_numbers_match_kernel_encoding() {
        let long_size = core::mem::size_of::<c_long>() as u32;
        #[cfg(not(any(target_arch = "powerpc", target_arch = "powerpc64")))]
        {
            let expected_get = (2 << 30) | (long_size << 16) | ((b'f' as u32) << 8) | 1;
            let expected_set = (1 << 30) | (long_size << 16) | ((b'f' as u32) << 8) | 2;
            assert_eq!(FS_IOC_GETFLAGS, expected_get);
            assert_eq!(FS_IOC_SETFLAGS, expected_set);
            if long_size == 8 {
                assert_eq!(FS_IOC_GETFLAGS, 0x8008_6601);
                assert_eq!(FS_IOC_SETFLAGS, 0x4008_6602);
            } else if long_size == 4 {
                assert_eq!(FS_IOC_GETFLAGS, 0x8004_6601);
                assert_eq!(FS_IOC_SETFLAGS, 0x4004_6602);
            }
        }
        #[cfg(any(target_arch = "powerpc", target_arch = "powerpc64"))]
        {
            let expected_get = (2 << 29) | (long_size << 16) | ((b'f' as u32) << 8) | 1;
            let expected_set = (4 << 29) | (long_size << 16) | ((b'f' as u32) << 8) | 2;
            assert_eq!(FS_IOC_GETFLAGS, expected_get);
            assert_eq!(FS_IOC_SETFLAGS, expected_set);
            if long_size == 8 {
                assert_eq!(FS_IOC_GETFLAGS, 0x4008_6601);
                assert_eq!(FS_IOC_SETFLAGS, 0x8008_6602);
            } else if long_size == 4 {
                assert_eq!(FS_IOC_GETFLAGS, 0x4004_6601);
                assert_eq!(FS_IOC_SETFLAGS, 0x8004_6602);
            }
        }
    }

    #[test]
    fn statx_struct_layout_matches_uapi() {
        assert_eq!(core::mem::size_of::<StatxTimestamp>(), 16);
        assert_eq!(core::mem::size_of::<Statx>(), 256);
        assert_eq!(core::mem::offset_of!(Statx, stx_attributes), 0x08);
        assert_eq!(core::mem::offset_of!(Statx, stx_mode), 0x1c);
        assert_eq!(core::mem::offset_of!(Statx, stx_attributes_mask), 0x38);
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
    fn statx_and_safe_fallback_handle_regular_symlink_fifo_device_and_mode_000() {
        let dir = std::env::temp_dir().join(format!(
            "etude-linux-iflags-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();

        let regular = dir.join("plain.txt");
        fs::write(&regular, b"x").unwrap();
        assert_eq!(check_lock_at(&regular).unwrap(), LockState::Unlocked);
        assert_eq!(check_lock_at(&dir).unwrap(), LockState::Unlocked);

        // Exercise the ioctl fallback directly on a regular file.
        let (pfd, leaf) = pin_parent(&regular).unwrap();
        assert_eq!(
            ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf).unwrap(),
            LockState::Unlocked
        );

        // Symlink: never followed, never errors, both via statx and fallback.
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&regular, &link).unwrap();
        assert_eq!(check_lock_at(&link).unwrap(), LockState::Unlocked);
        let (pfd, leaf) = pin_parent(&link).unwrap();
        assert_eq!(
            ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf).unwrap(),
            LockState::Unlocked
        );

        // Mode 000 regular file:
        // - `ioctl_fallback_at` cannot open it for reading and must report
        //   `Unknown` (never silently `Unlocked`).
        // - `check_lock_at` uses `statx(2)` without opening, so on filesystems
        //   that populate `stx_attributes_mask` it confirms `Unlocked` (or
        //   `Unknown` if the filesystem falls back to ioctl).
        let unreadable = dir.join("no_read.txt");
        fs::write(&unreadable, b"x").unwrap();
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
        let (pfd, leaf) = pin_parent(&unreadable).unwrap();
        let fallback_res = ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf);
        let statx_res = check_lock_at(&unreadable);
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(fallback_res.unwrap(), LockState::Unknown);
        assert!(matches!(
            statx_res.unwrap(),
            LockState::Unlocked | LockState::Unknown
        ));

        // Character device node: never opened by either statx or O_PATH fallback.
        let dev_null = Path::new("/dev/null");
        if dev_null.exists() {
            assert_eq!(check_lock_at(dev_null).unwrap(), LockState::Unlocked);
            let (pfd, leaf) = pin_parent(dev_null).unwrap();
            assert_eq!(
                ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf).unwrap(),
                LockState::Unlocked
            );
        }

        // procfs does not support FS_IOC_GETFLAGS (returns ENOTTY): Unlocked.
        let proc_version = Path::new("/proc/version");
        if proc_version.exists() {
            assert_eq!(check_lock_at(proc_version).unwrap(), LockState::Unlocked);
        }

        // FIFO: must not block in either statx or O_PATH fallback.
        let fifo = dir.join("pipe");
        let status = std::process::Command::new("mkfifo").arg(&fifo).status();
        if status.is_ok_and(|s| s.success()) {
            assert_eq!(check_lock_at(&fifo).unwrap(), LockState::Unlocked);
            let (pfd, leaf) = pin_parent(&fifo).unwrap();
            assert_eq!(
                ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf).unwrap(),
                LockState::Unlocked
            );
        }

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn statx_and_fallback_detect_real_immutable_append_and_mode_000_immutable() {
        use std::os::unix::fs::OpenOptionsExt;

        let dir = std::env::temp_dir().join(format!(
            "etude-linux-iflags-real-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();

        let set_flag = |file: &File, add: u32, clear: u32| -> io::Result<()> {
            let mut flags: c_int = 0;
            if unsafe {
                ioctl(
                    file.as_raw_fd(),
                    FS_IOC_GETFLAGS as IoctlRequest,
                    &mut flags,
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut updated = (((flags as u32) & !clear) | add) as c_int;
            if unsafe {
                ioctl(
                    file.as_raw_fd(),
                    FS_IOC_SETFLAGS as IoctlRequest,
                    &mut updated,
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        };

        let imm_path = dir.join("imm.txt");
        fs::write(&imm_path, b"imm").unwrap();
        let imm_fd = fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | O_NONBLOCK)
            .open(&imm_path)
            .unwrap();
        if let Err(err) = set_flag(&imm_fd, FS_IMMUTABLE_FL, 0) {
            let _ = fs::remove_dir_all(&dir);
            if std::env::var_os("ETUDE_REQUIRE_LINUX_IMMUTABLE_TESTS").is_some() {
                panic!(
                    "ETUDE_REQUIRE_LINUX_IMMUTABLE_TESTS is set, but FS_IOC_SETFLAGS failed: {err}"
                );
            }
            eprintln!("skipping real linux_iflags lock test: {err}");
            return;
        }
        assert_eq!(check_lock_at(&imm_path).unwrap(), LockState::Locked);
        let (pfd, leaf) = pin_parent(&imm_path).unwrap();
        assert_eq!(
            ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf).unwrap(),
            LockState::Locked
        );
        set_flag(&imm_fd, 0, LOCK_FLAGS).unwrap();
        drop(imm_fd);

        // Append-only (+a) file: detected by both statx and safe ioctl fallback.
        let app_path = dir.join("app.txt");
        fs::write(&app_path, b"app").unwrap();
        let app_fd = fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | O_NONBLOCK)
            .open(&app_path)
            .unwrap();
        set_flag(&app_fd, FS_APPEND_FL, 0).unwrap();
        assert_eq!(check_lock_at(&app_path).unwrap(), LockState::Locked);
        let (pfd, leaf) = pin_parent(&app_path).unwrap();
        assert_eq!(
            ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf).unwrap(),
            LockState::Locked
        );
        set_flag(&app_fd, 0, LOCK_FLAGS).unwrap();
        drop(app_fd);

        // Mode 000 + immutable: statx reads STATX_ATTR_IMMUTABLE without
        // opening (-> Locked), while the open-based ioctl fallback cannot
        // open the file and must return Unknown (never Unlocked).
        let m0_path = dir.join("mode000_imm.txt");
        fs::write(&m0_path, b"secret").unwrap();
        let m0_fd = fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | O_NONBLOCK)
            .open(&m0_path)
            .unwrap();
        fs::set_permissions(&m0_path, fs::Permissions::from_mode(0o000)).unwrap();
        set_flag(&m0_fd, FS_IMMUTABLE_FL, 0).unwrap();

        let statx_state = check_lock_at(&m0_path);
        let (pfd, leaf) = pin_parent(&m0_path).unwrap();
        let fallback_state = ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf);

        // Always clean up before asserting.
        set_flag(&m0_fd, 0, LOCK_FLAGS).unwrap();
        drop(m0_fd);
        fs::set_permissions(&m0_path, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_dir_all(&dir).unwrap();

        assert_eq!(statx_state.unwrap(), LockState::Locked);
        assert_eq!(fallback_state.unwrap(), LockState::Unknown);
    }
}
