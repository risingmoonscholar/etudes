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
//!    it is a regular file or directory (skipping device nodes, FIFOs, sockets,
//!    and symlinks on the target path), pin `/proc/self/fd` and verify via
//!    `fstatfs(2)` that it is real procfs (`PROC_SUPER_MAGIC`), reopen the
//!    pinned descriptor relative to that procfs directory, verify via `fstat(2)`
//!    that `(st_dev, st_ino)` still matches the pinned `O_PATH` descriptor, and
//!    run `ioctl(fd, FS_IOC_GETFLAGS, &raw)`.
//! 4. When `FS_IOC_GETFLAGS` returns `ENOTTY` on a filesystem whose `statx(2)`
//!    left either lock bit unset in `stx_attributes_mask`, do NOT silently
//!    classify it as unlocked: e.g. VFAT mounted with `sys_immutable` maps DOS
//!    `ATTR_SYS` to `S_IMMUTABLE` (`fs/fat/inode.c`) while omitting both statx
//!    mask bits (`fs/fat/file.c`) and returning `ENOTTY` for `FS_IOC_GETFLAGS`.
//!    For `MSDOS_SUPER_MAGIC` (`vfat`/`msdos`), positively query
//!    `FAT_IOCTL_GET_ATTRIBUTES` (`include/uapi/linux/msdos_fs.h`): if
//!    `ATTR_SYS` is clear, the entry cannot be `S_IMMUTABLE` (and FAT never
//!    sets `S_APPEND`), so it is `Unlocked`; if `ATTR_SYS` is set, consult
//!    `PROC_SUPER_MAGIC`-verified `/proc/self/mountinfo` (`fs/fat/inode.c`
//!    `fat_show_options`, `Documentation/filesystems/vfat.rst`) for
//!    `sys_immutable` (`Locked` if set, `Unlocked` if clear, `Unknown` if
//!    mountinfo cannot be read or matched). Any other `ENOTTY`/denied/ambiguous
//!    probe returns [`LockState::Unknown`] so callers hold or refuse safely.
//!
//! Because this crate keeps zero dependencies, every kernel constant below is
//! taken from the upstream Linux v6.14 UAPI headers or man pages cited beside
//! it.

#![cfg(target_os = "linux")]

use std::ffi::{CString, c_char, c_int, c_long, c_uint};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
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

// x32 (`x86_64-unknown-linux-gnux32` / `x86_64-unknown-linux-muslx32`) has
// `target_arch = "x86_64"` with `target_pointer_width = "32"`, where Linux
// offsets syscall numbers by `__X32_SYSCALL_BIT` (`0x40000000`,
// https://github.com/torvalds/linux/blob/v6.14/arch/x86/entry/syscalls/Makefile
// and https://github.com/torvalds/linux/blob/v6.14/arch/x86/include/uapi/asm/unistd.h)
// and musl passes 64-bit `long long` syscall arguments
// (https://git.musl-libc.org/cgit/musl/plain/arch/x32/syscall_arch.h?h=v1.2.5).
// Exclude x32 explicitly, matching `open_flags.rs`'s fail-closed policy.
#[cfg(all(target_arch = "x86_64", target_pointer_width = "32"))]
compile_error!(
    "linux_iflags: x32 ABI (x86_64 with 32-bit pointers) is not supported; \
     verify __X32_SYSCALL_BIT and 64-bit syscall arguments before enabling it"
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

/// `#define FAT_IOCTL_GET_ATTRIBUTES _IOR('r', 0x10, __u32)`
///
/// Works on both regular files (`fat_generic_ioctl` in `fs/fat/file.c`) and
/// directories (`fat_dir_ioctl` -> `fat_generic_ioctl` in `fs/fat/dir.c`).
/// Sources:
/// - <https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/msdos_fs.h>
/// - <https://github.com/torvalds/linux/blob/v6.14/fs/fat/file.c>
/// - <https://github.com/torvalds/linux/blob/v6.14/fs/fat/dir.c>
pub const FAT_IOCTL_GET_ATTRIBUTES: u32 = ioc(IOC_READ, b'r', 0x10, core::mem::size_of::<u32>());

/// `#define ATTR_SYS 4` (DOS system attribute on FAT).
/// When a FAT filesystem is mounted with `-o sys_immutable`, Linux maps
/// `ATTR_SYS` to `S_IMMUTABLE` (`fs/fat/inode.c` v6.14, `Documentation/filesystems/vfat.rst`).
/// Source: <https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/msdos_fs.h>
pub const FAT_ATTR_SYS: u32 = 4;

// Filesystem magic numbers from Linux v6.14 `include/uapi/linux/magic.h`:
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/magic.h
const MSDOS_SUPER_MAGIC: u64 = 0x4d44;
const PROC_SUPER_MAGIC: u64 = 0x9fa0;

// `statx(2)` constants from Linux v6.14 UAPI headers:
// - https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/fcntl.h
// - https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/stat.h
// - https://man7.org/linux/man-pages/man2/statx.2.html
const AT_FDCWD: c_int = -100;
const AT_SYMLINK_NOFOLLOW: c_int = 0x100;
const AT_NO_AUTOMOUNT: c_int = 0x800;

const STATX_TYPE: u32 = 0x0000_0001;
const STATX_MNT_ID: u32 = 0x0000_1000;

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
#[cfg(all(target_arch = "x86_64", target_pointer_width = "64"))]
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

// Oversized aligned buffer for `fstatfs(2)` so we only read `f_type` at offset
// 0 without depending on 32-bit LFS vs non-LFS tail layout differences across
// glibc and musl.
// - On s390x, `f_type` is 32-bit `unsigned int` at offset 0 in Linux UAPI,
//   glibc, and musl:
//   - https://github.com/torvalds/linux/blob/v6.14/arch/s390/include/uapi/asm/statfs.h
//   - https://sourceware.org/git/?p=glibc.git;a=blob_plain;f=sysdeps/unix/sysv/linux/s390/bits/statfs.h;hb=refs/tags/glibc-2.41
//   - https://git.musl-libc.org/cgit/musl/plain/arch/s390x/bits/statfs.h?h=v1.2.5
// - On every other supported Linux CPU, `f_type` is `unsigned long` /
//   `__fsword_t` at offset 0:
//   - https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/statfs.h
//   - https://sourceware.org/git/?p=glibc.git;a=blob_plain;f=sysdeps/unix/sysv/linux/bits/statfs.h;hb=refs/tags/glibc-2.41
//   - https://git.musl-libc.org/cgit/musl/plain/arch/generic/bits/statfs.h?h=v1.2.5
// The full struct is at most 120 bytes on all supported targets; 256 bytes
// leaves generous headroom.
#[repr(C)]
struct StatfsBuf {
    #[cfg(target_arch = "s390x")]
    f_type: u32,
    #[cfg(not(target_arch = "s390x"))]
    f_type: core::ffi::c_ulong,
    _rest: [u64; 31],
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
    fn fstatfs(fd: c_int, buf: *mut StatfsBuf) -> c_int;
    fn syscall(number: c_long, ...) -> c_long;
}

/// Outcome of querying Linux immutable/append-only attributes for an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockState {
    /// Confirmed immutable (`STATX_ATTR_IMMUTABLE` / `FS_IMMUTABLE_FL`, or
    /// `ATTR_SYS` on a `vfat`/`msdos` mount with `sys_immutable`) or
    /// append-only (`STATX_ATTR_APPEND` / `FS_APPEND_FL`).
    Locked,
    /// Confirmed not locked (both attributes reported clear, FAT entry has
    /// `ATTR_SYS` clear or mount lacks `sys_immutable`, or entry is not a
    /// regular file or directory).
    Unlocked,
    /// Lock state could not be determined because reading attributes was
    /// denied, blocked, or unsupported without a positive check (`EACCES`,
    /// `EPERM`, `ENOTTY` on an unverified filesystem, `EOPNOTSUPP`, `EINVAL`,
    /// `ENOSYS`, or procfs unavailable/mismatched for safe fallback reopening).
    /// Callers must NOT treat this as provably unlocked.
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

pub(crate) fn fstatfs_type(fd: RawFd) -> io::Result<u64> {
    let mut buf = StatfsBuf {
        f_type: 0,
        _rest: [0; 31],
    };
    // SAFETY: `fd` is an open file descriptor (including `O_PATH` descriptors,
    // supported by Linux `fd_statfs` since 3.12: `fs/statfs.c` v6.14 L115-122),
    // and `buf` is a 256-byte aligned writable buffer larger than `struct statfs`
    // on every supported architecture.
    if unsafe { fstatfs(fd, &mut buf) } != 0 {
        return Err(io::Error::last_os_error());
    }
    #[allow(clippy::unnecessary_cast)]
    Ok(buf.f_type as u64)
}

// Linux device major/minor decoding from `st_dev` (same encoding in glibc
// `sys/sysmacros.h` and musl `include/sys/sysmacros.h` v1.2.5):
// https://git.musl-libc.org/cgit/musl/plain/include/sys/sysmacros.h?h=v1.2.5
fn dev_major(dev: u64) -> u32 {
    ((((dev >> 32) & 0xffff_f000) | ((dev >> 8) & 0x0000_0fff)) & 0xffff_ffff) as u32
}

fn dev_minor(dev: u64) -> u32 {
    ((((dev >> 12) & 0xffff_ff00) | (dev & 0x0000_00ff)) & 0xffff_ffff) as u32
}

/// Parse `/proc/self/mountinfo` to determine whether the `vfat`/`msdos` mount
/// for `(mnt_id, st_dev)` has `sys_immutable` active in its superblock options.
///
/// Format per `proc_pid_mountinfo(5)` and Linux `fs/proc_namespace.c` v6.14
/// (`show_mountinfo`):
/// `<mnt_id> <parent_id> <major>:<minor> <root> <mount_point> <mount_opts> [optional...] - <fstype> <source> <super_opts>`
/// `fat_show_options` (`fs/fat/inode.c` v6.14 L994-995) prints `,sys_immutable`
/// in `<super_opts>` iff the mount option is enabled.
///
/// Returns `Some(true)` if `sys_immutable` is confirmed enabled, `Some(false)`
/// if confirmed disabled, or `None` if no unambiguous matching FAT mount entry
/// is present.
fn parse_fat_sys_immutable(mountinfo: &str, mnt_id: Option<u64>, dev: u64) -> Option<bool> {
    let want_dev = format!("{}:{}", dev_major(dev), dev_minor(dev));
    let mut answer: Option<bool> = None;

    for line in mountinfo.lines() {
        let Some((pre, post)) = line.split_once(" - ") else {
            continue;
        };
        let mut pre_fields = pre.split_ascii_whitespace();
        let line_mnt_id: u64 = pre_fields.next()?.parse().ok()?;
        let _parent_id = pre_fields.next()?;
        let line_dev = pre_fields.next()?;

        let matched = match mnt_id {
            Some(want_id) => line_mnt_id == want_id,
            None => line_dev == want_dev,
        };
        if !matched {
            continue;
        }

        let mut post_fields = post.split_ascii_whitespace();
        let fstype = post_fields.next()?;
        let _source = post_fields.next()?;
        let super_opts = post_fields.next()?;

        if fstype != "vfat" && fstype != "msdos" {
            return None;
        }
        let has_opt = super_opts.split(',').any(|opt| opt == "sys_immutable");
        match answer {
            None => answer = Some(has_opt),
            Some(prev) if prev == has_opt => {}
            Some(_) => return None,
        }
        if mnt_id.is_some() {
            break;
        }
    }

    answer
}

fn read_proc_self_mountinfo() -> Option<String> {
    let proc_self_c = CString::new("/proc/self").expect("static path has no NUL");
    let proc_self_dir = openat_fd(AT_FDCWD, &proc_self_c, O_PATH | O_DIRECTORY | O_CLOEXEC).ok()?;
    if fstatfs_type(proc_self_dir.as_raw_fd()).ok()? != PROC_SUPER_MAGIC {
        return None;
    }
    let mountinfo_c = CString::new("mountinfo").expect("static name has no NUL");
    let fd = openat_fd(
        proc_self_dir.as_raw_fd(),
        &mountinfo_c,
        O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC,
    )
    .ok()?;
    if fstatfs_type(fd.as_raw_fd()).ok()? != PROC_SUPER_MAGIC {
        return None;
    }
    let mut file = File::from(fd);
    let mut contents = String::new();
    file.read_to_string(&mut contents).ok()?;
    Some(contents)
}

/// Positive lock check for `vfat`/`msdos` (`MSDOS_SUPER_MAGIC`).
///
/// Linux `fs/fat/file.c` (v6.14 L398-419) omits `STATX_ATTR_IMMUTABLE` and
/// `STATX_ATTR_APPEND` from `stx_attributes_mask` and returns `ENOTTY` for
/// `FS_IOC_GETFLAGS` (L156-172), yet `fs/fat/inode.c` (L554-557) and
/// `fs/fat/file.c` (L104-109) enforce `S_IMMUTABLE` when mounted with
/// `-o sys_immutable` and `ATTR_SYS` is set. `fs/fat/` never sets `S_APPEND`.
///
/// Checking `FAT_IOCTL_GET_ATTRIBUTES` establishes `Unlocked` immediately for
/// ordinary FAT entries (`ATTR_SYS == 0`) without touching `/proc/self/mountinfo`.
/// Only when `ATTR_SYS` is set do we check `/proc/self/mountinfo` for
/// `sys_immutable` (returning `Locked`, `Unlocked`, or `Unknown` on failure).
fn check_fat_lock(
    real_file: &File,
    real_meta: &std::fs::Metadata,
    mnt_id: Option<u64>,
) -> io::Result<LockState> {
    let mut attr: u32 = 0;
    // SAFETY: `real_file` is an open file or directory on `MSDOS_SUPER_MAGIC`,
    // and `FAT_IOCTL_GET_ATTRIBUTES` writes a single `u32` via `put_user`
    // (`fs/fat/file.c` v6.14 L25-33).
    let rc = unsafe {
        ioctl(
            real_file.as_raw_fd(),
            FAT_IOCTL_GET_ATTRIBUTES as IoctlRequest,
            &mut attr,
        )
    };
    if rc != 0 {
        let err = io::Error::last_os_error();
        return match err.raw_os_error() {
            Some(EPERM | EACCES | EOPNOTSUPP | EINVAL | ENOSYS | ENOTTY) => Ok(LockState::Unknown),
            _ => Err(err),
        };
    }
    if (attr & FAT_ATTR_SYS) == 0 {
        return Ok(LockState::Unlocked);
    }
    match read_proc_self_mountinfo()
        .and_then(|text| parse_fat_sys_immutable(&text, mnt_id, real_meta.dev()))
    {
        Some(true) => Ok(LockState::Locked),
        Some(false) => Ok(LockState::Unlocked),
        None => Ok(LockState::Unknown),
    }
}

fn statx_at(dirfd: RawFd, leaf: &CString) -> io::Result<Statx> {
    let mut stx = Statx::default();
    let flags = AT_SYMLINK_NOFOLLOW | AT_NO_AUTOMOUNT;
    // Request `STATX_TYPE | STATX_MNT_ID`. Kernels before 5.8 ignore unknown
    // non-reserved bits in `mask` (`do_statx` only rejects `STATX__RESERVED`
    // in `fs/stat.c` v6.14 L745) and omit `STATX_MNT_ID` from `stx_mask`.
    let mask = STATX_TYPE | STATX_MNT_ID;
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
            mask as c_long,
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
/// 1. Pin the target with `openat(dirfd, leaf, O_PATH | O_NOFOLLOW | O_CLOEXEC)`
///    (never opens the entry for I/O and never calls a device driver's `open`,
///    per `open(2)`).
/// 2. `fstat(2)` that pinned descriptor to confirm it is a regular file or
///    directory (skipping devices, FIFOs, sockets, and symlinks on the target
///    path).
/// 3. Pin `/proc/self/fd` with `O_PATH | O_DIRECTORY | O_CLOEXEC` and confirm
///    via `fstatfs(2)` that `f_type == PROC_SUPER_MAGIC` (rejecting an
///    overmounted `/proc` before opening anything inside it).
/// 4. Reopen `<fd>` relative to that verified procfs directory (without
///    `O_NOFOLLOW`, since `/proc/self/fd/<fd>` is a procfs magic link per
///    `symlink(7)` and `proc_pid_fd(5)`), then `fstat(2)` the reopened
///    descriptor and confirm `(st_dev, st_ino)` matches the original `O_PATH`
///    descriptor.
/// 5. Query `FS_IOC_GETFLAGS`; on `ENOTTY`, positively check FAT
///    (`MSDOS_SUPER_MAGIC`) via `FAT_IOCTL_GET_ATTRIBUTES` (+ `/proc/self/mountinfo`
///    when `ATTR_SYS` is set) and otherwise report `LockState::Unknown`.
fn ioctl_fallback_at(dirfd: RawFd, leaf: &CString, mnt_id: Option<u64>) -> io::Result<LockState> {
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
    let path_meta = path_file.metadata()?;
    if !path_meta.is_file() && !path_meta.is_dir() {
        return Ok(LockState::Unlocked);
    }

    // Verify `/proc/self/fd` is genuine procfs before opening `<fd>` beneath it
    // so an overmounted `/proc` cannot redirect the reopen.
    let proc_fd_dir_c = CString::new("/proc/self/fd").expect("static path has no NUL");
    let proc_fd_dir = match openat_fd(AT_FDCWD, &proc_fd_dir_c, O_PATH | O_DIRECTORY | O_CLOEXEC) {
        Ok(fd) => fd,
        Err(err) => {
            return match err.raw_os_error() {
                Some(EACCES | EPERM | ENOENT | ENOTDIR | ELOOP) => Ok(LockState::Unknown),
                _ => Err(err),
            };
        }
    };
    match fstatfs_type(proc_fd_dir.as_raw_fd()) {
        Ok(PROC_SUPER_MAGIC) => {}
        Ok(_) => return Ok(LockState::Unknown),
        Err(err) => {
            return match err.raw_os_error() {
                Some(EACCES | EPERM | ENOSYS) => Ok(LockState::Unknown),
                _ => Err(err),
            };
        }
    }

    // Reopen the exact pinned inode relative to the verified `/proc/self/fd`
    // dirfd. Do NOT pass `O_NOFOLLOW` here because `/proc/self/fd/<fd>` is a
    // procfs magic link that resolves directly to the pinned dentry/inode;
    // `O_NOFOLLOW` would fail with `ELOOP`.
    let fd_name = CString::new(path_file.as_raw_fd().to_string()).expect("decimal fd has no NUL");
    let real_fd = match openat_fd(
        proc_fd_dir.as_raw_fd(),
        &fd_name,
        O_RDONLY | O_NONBLOCK | O_CLOEXEC,
    ) {
        Ok(fd) => fd,
        Err(err) => {
            return match err.raw_os_error() {
                // Mode 000 file, LSM denial, or `/proc` entry unavailable: we
                // cannot read flags safely without risking a pathname TOCTOU swap.
                Some(EACCES | EPERM | ENOENT | ENOTDIR | ENXIO | ELOOP) => Ok(LockState::Unknown),
                _ => Err(err),
            };
        }
    };
    let real_file = File::from(real_fd);
    let real_meta = real_file.metadata()?;
    // Confirm the reopened descriptor refers to the exact `(st_dev, st_ino)`
    // pinned by `path_file` (guards against a bind-mounted foreign procfs).
    if (real_meta.dev(), real_meta.ino()) != (path_meta.dev(), path_meta.ino()) {
        return Ok(LockState::Unknown);
    }
    // Keep `path_file` alive until reopen and identity verification complete.
    drop(path_file);
    drop(proc_fd_dir);

    // Kernel `ioctl_getflags` calls `put_user(fa.flags, (unsigned int __user *)argp)`
    // (32-bit int), despite `_IOR('f', 1, long)` in the request code.
    let mut raw: c_int = 0;
    // SAFETY: `real_file` is an open descriptor to a regular file or directory,
    // and `FS_IOC_GETFLAGS` writes a single 32-bit `c_int` to `&mut raw`.
    let rc = unsafe {
        ioctl(
            real_file.as_raw_fd(),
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
        // `fileattr_get` op, which `vfs_ioctl` translates to -ENOTTY
        // (fs/ioctl.c v6.14). That alone does NOT prove no immutability:
        // VFAT mounted with `sys_immutable` maps `ATTR_SYS` to `S_IMMUTABLE`
        // while omitting statx mask bits and returning `ENOTTY` here. Only
        // return `Unlocked` when a positive filesystem check proves it;
        // otherwise return `Unknown`.
        Some(ENOTTY) => match fstatfs_type(real_file.as_raw_fd()) {
            Ok(MSDOS_SUPER_MAGIC) => check_fat_lock(&real_file, &real_meta, mnt_id),
            Ok(_) => Ok(LockState::Unknown),
            Err(fs_err) => match fs_err.raw_os_error() {
                Some(EPERM | EACCES | ENOSYS) => Ok(LockState::Unknown),
                _ => Err(fs_err),
            },
        },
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
            let mnt_id = ((stx.stx_mask & STATX_MNT_ID) != 0).then_some(stx.stx_mnt_id);
            // Filesystem did not report both immutable and append-only bits in
            // `stx_attributes_mask`; fall back to the safe `O_PATH` + ioctl path.
            ioctl_fallback_at(dirfd, &leaf, mnt_id)
        }
        Err(err) => match err.raw_os_error() {
            // Kernel < 4.11 or seccomp blocking `statx(2)`: try the safe ioctl path.
            Some(ENOSYS | EPERM) => ioctl_fallback_at(dirfd, &leaf, None),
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
            let expected_fat = (2 << 30) | (4 << 16) | ((b'r' as u32) << 8) | 0x10;
            assert_eq!(FS_IOC_GETFLAGS, expected_get);
            assert_eq!(FS_IOC_SETFLAGS, expected_set);
            assert_eq!(FAT_IOCTL_GET_ATTRIBUTES, expected_fat);
            assert_eq!(FAT_IOCTL_GET_ATTRIBUTES, 0x8004_7210);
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
            let expected_fat = (2 << 29) | (4 << 16) | ((b'r' as u32) << 8) | 0x10;
            assert_eq!(FS_IOC_GETFLAGS, expected_get);
            assert_eq!(FS_IOC_SETFLAGS, expected_set);
            assert_eq!(FAT_IOCTL_GET_ATTRIBUTES, expected_fat);
            assert_eq!(FAT_IOCTL_GET_ATTRIBUTES, 0x4004_7210);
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
        assert_eq!(core::mem::offset_of!(Statx, stx_mnt_id), 0x90);
    }

    #[test]
    fn fat_mountinfo_parser_detects_sys_immutable_and_fails_closed() {
        let makedev = |maj: u64, min: u64| -> u64 {
            ((maj & 0xffff_f000) << 32)
                | ((maj & 0x0000_0fff) << 8)
                | ((min & 0xffff_ff00) << 12)
                | (min & 0x0000_00ff)
        };
        let dev_usb = makedev(8, 17);
        assert_eq!((dev_major(dev_usb), dev_minor(dev_usb)), (8, 17));
        let dev_large = makedev(4097, 300);
        assert_eq!((dev_major(dev_large), dev_minor(dev_large)), (4097, 300));

        let mountinfo = "\
22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw,errors=remount-ro
45 22 8:17 / /mnt/usb\\040drive rw,nosuid,nodev shared:12 master:2 - vfat /dev/sdb1 rw,fmask=0022,sys_immutable,utf8
46 22 8:18 / /mnt/plain rw,nosuid - vfat /dev/sdb2 rw,fmask=0022,dmask=0022,utf8
47 22 8:19 / /mnt/dos rw - msdos /dev/sdb3 rw,sys_immutable
";
        assert_eq!(
            parse_fat_sys_immutable(mountinfo, Some(45), dev_usb),
            Some(true)
        );
        assert_eq!(
            parse_fat_sys_immutable(mountinfo, None, dev_usb),
            Some(true)
        );
        assert_eq!(
            parse_fat_sys_immutable(mountinfo, Some(46), makedev(8, 18)),
            Some(false)
        );
        assert_eq!(
            parse_fat_sys_immutable(mountinfo, None, makedev(8, 18)),
            Some(false)
        );
        assert_eq!(
            parse_fat_sys_immutable(mountinfo, Some(47), makedev(8, 19)),
            Some(true)
        );
        // Non-FAT mount ID must fail closed (None -> Unknown).
        assert_eq!(
            parse_fat_sys_immutable(mountinfo, Some(22), makedev(8, 1)),
            None
        );
        // Unmatched mount must fail closed (None -> Unknown).
        assert_eq!(
            parse_fat_sys_immutable(mountinfo, Some(999), makedev(8, 99)),
            None
        );
        assert_eq!(parse_fat_sys_immutable("", None, dev_usb), None);
        // Conflicting super options on the same major:minor fail closed.
        let conflict = "\
45 22 8:17 / /mnt/a rw - vfat /dev/sdb1 rw,sys_immutable
48 22 8:17 / /mnt/b rw - vfat /dev/sdb1 rw
";
        assert_eq!(parse_fat_sys_immutable(conflict, None, dev_usb), None);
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
            ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf, None).unwrap(),
            LockState::Unlocked
        );

        // Symlink: never followed, never errors, both via statx and fallback.
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&regular, &link).unwrap();
        assert_eq!(check_lock_at(&link).unwrap(), LockState::Unlocked);
        let (pfd, leaf) = pin_parent(&link).unwrap();
        assert_eq!(
            ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf, None).unwrap(),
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
        let unreadable_fd = File::open(&unreadable).unwrap();
        unreadable_fd
            .set_permissions(fs::Permissions::from_mode(0o000))
            .unwrap();
        let (pfd, leaf) = pin_parent(&unreadable).unwrap();
        let fallback_res = ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf, None);
        let statx_res = check_lock_at(&unreadable);
        unreadable_fd
            .set_permissions(fs::Permissions::from_mode(0o644))
            .unwrap();
        drop(unreadable_fd);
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
                ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf, None).unwrap(),
                LockState::Unlocked
            );
        }

        // `/proc/self/fd` is verified as PROC_SUPER_MAGIC, and procfs files
        // whose statx omits both lock mask bits and whose FS_IOC_GETFLAGS
        // returns ENOTTY report `Unknown` (never silently `Unlocked`).
        let proc_fd_c = CString::new("/proc/self/fd").unwrap();
        if let Ok(proc_fd) = openat_fd(AT_FDCWD, &proc_fd_c, O_PATH | O_DIRECTORY | O_CLOEXEC) {
            assert_eq!(fstatfs_type(proc_fd.as_raw_fd()).unwrap(), PROC_SUPER_MAGIC);
        }
        let proc_version = Path::new("/proc/version");
        if proc_version.exists() {
            assert_eq!(check_lock_at(proc_version).unwrap(), LockState::Unknown);
        }

        // FIFO: must not block in either statx or O_PATH fallback.
        let fifo = dir.join("pipe");
        let status = std::process::Command::new("mkfifo").arg(&fifo).status();
        if status.is_ok_and(|s| s.success()) {
            assert_eq!(check_lock_at(&fifo).unwrap(), LockState::Unlocked);
            let (pfd, leaf) = pin_parent(&fifo).unwrap();
            assert_eq!(
                ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf, None).unwrap(),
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
            ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf, None).unwrap(),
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
            ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf, None).unwrap(),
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
        m0_fd
            .set_permissions(fs::Permissions::from_mode(0o000))
            .unwrap();
        set_flag(&m0_fd, FS_IMMUTABLE_FL, 0).unwrap();

        let statx_state = check_lock_at(&m0_path);
        let (pfd, leaf) = pin_parent(&m0_path).unwrap();
        let fallback_state = ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf, None);

        // Always clean up via the pinned descriptor before asserting.
        set_flag(&m0_fd, 0, LOCK_FLAGS).unwrap();
        m0_fd
            .set_permissions(fs::Permissions::from_mode(0o644))
            .unwrap();
        drop(m0_fd);
        fs::remove_dir_all(&dir).unwrap();

        assert_eq!(statx_state.unwrap(), LockState::Locked);
        assert_eq!(fallback_state.unwrap(), LockState::Unknown);
    }
}
