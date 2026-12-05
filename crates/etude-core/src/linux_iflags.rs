//! Linux inode flags (`statx(2)` + safe `FS_IOC_GETFLAGS` fallback) for
//! detecting locked files and folders.
//!
//! # Guiding Rule for Lock State
//!
//! Return [`LockState::Unknown`] **only** when the filesystem CAN enforce an
//! immutable or append-only lock that we cannot read.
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
//! # Linux v6.14 Filesystem Classification by `statfs(2)` `f_type`
//!
//! Audited directly against tagged Linux v6.14 (`fs/`, `mm/shmem.c`,
//! `include/uapi/linux/magic.h`):
//!
//! - **(a) Generic lock flags readable via `statx(2)` (`STATX_ATTR_IMMUTABLE |
//!   STATX_ATTR_APPEND` in `stx_attributes_mask`) and/or `FS_IOC_GETFLAGS`
//!   (`i_op->fileattr_get`)**:
//!   - `ext2`/`ext3`/`ext4` (`0xEF53`): `fs/ext4/inode.c` L5640-5657, `fs/ext2/inode.c` L1618-1630
//!   - `xfs` (`0x58465342`): `fs/xfs/xfs_iops.c` L658-667
//!   - `btrfs` (`0x9123683E`): `fs/btrfs/inode.c` L7884-7898
//!   - `tmpfs` (`0x01021994`): `mm/shmem.c` L1240-1248, L5240/L5262
//!   - `overlayfs` (`0x794c7630`): `fs/overlayfs/inode.c` L178 (`generic_fill_statx_attr`)
//!   - `f2fs` (`0xF2F52010`): `fs/f2fs/file.c` L965-980
//!   - `bcachefs` (`0xca451a4e`): `fs/bcachefs/fs.c` L1169-1176
//!   - `gfs2` (`0x01161970`): `fs/gfs2/inode.c` L2080-2089
//!   - `hfsplus` (`0x482b`/`0x4858`): sets `S_IMMUTABLE|S_APPEND` (`fs/hfsplus/inode.c` L695)
//!     and reports them in `statx` (L286-294) and `fileattr_get`
//!   - `ntfs3` (`0x7366746e`): sets `S_IMMUTABLE|S_APPEND` (`fs/ntfs3/file.c` L110, including
//!     `-o sys_immutable`) and reports them in `statx` (L154-168) and `fileattr_get`
//!   - `ubifs` (`0x24051905`): `fs/ubifs/dir.c` L1679-1692
//!   - `jfs` (`0x3153464a`): `fs/jfs/jfs_inode.c` L31, `fs/jfs/ioctl.c` (`fileattr_get`)
//!   - `nilfs2` (`0x3434`): `fs/nilfs2/inode.c` L396, `fs/nilfs2/ioctl.c` (`fileattr_get`)
//!   - `ocfs2` (`0x7461636f`): `fs/ocfs2/inode.c`, `fs/ocfs2/ioctl.c` (`fileattr_get`)
//!   - `orangefs` (`0x20030528`): `fs/orangefs/inode.c` L870 (`generic_fill_statx_attr`)
//!   - `ecryptfs` (`0xf15f`): forwards `fileattr_get` / `FS_IOC_GETFLAGS` (`fs/ecryptfs/inode.c` L1119-1122)
//!   - `efivarfs` (`0xde5e81e4`): `fs/efivarfs/inode.c` L33, L147-148, L170 (`fileattr_get`)
//!   - `erofs` (`0xE0F5E1E2`): `fs/erofs/inode.c` L327-329 (`STATX_ATTR_IMMUTABLE`)
//!   - `fuse` (`0x65735546`) **when the daemon handles `FS_IOC_GETFLAGS`**: `fs/fuse/ioctl.c` L510-530
//!
//! - **(b) Filesystems with NO kernel v6.14 path setting `S_IMMUTABLE` or `S_APPEND`**
//!   (and no server/daemon enforcing invisible locks) -> [`LockState::Unlocked`]:
//!   - `exfat` (`EXFAT_SUPER_MAGIC = 0x2011BAB0`): zero `S_IMMUTABLE`/`S_APPEND`/`inode->i_flags`/
//!     `sys_immutable` paths anywhere in `fs/exfat/` (`fs/exfat/file.c`, `fs/exfat/inode.c`,
//!     `fs/exfat/super.c`; `EXFAT_ATTR_SYSTEM` is only stored on disk at `fs/exfat/file.c` L399/L417)
//!   - `iso9660` (`ISOFS_SUPER_MAGIC = 0x9660`): zero `S_IMMUTABLE`/`S_APPEND`/`i_flags` in `fs/isofs/`
//!   - `udf` (`UDF_SUPER_MAGIC = 0x15013346`): zero `S_IMMUTABLE`/`S_APPEND` in `fs/udf/`
//!   - classic `hfs` (`HFS_SUPER_MAGIC = 0x4244`, `fs/hfs/hfs.h` L21, `fs/hfs/super.c` L102):
//!     zero `S_IMMUTABLE`/`S_APPEND` in `fs/hfs/` (unlike `hfsplus`, which is in (a))
//!   - `ramfs` (`RAMFS_MAGIC = 0x858458f6`): zero `S_IMMUTABLE`/`S_APPEND`/`i_flags` in `fs/ramfs/`
//!   - `squashfs` (`SQUASHFS_MAGIC = 0x73717368`): zero `S_IMMUTABLE`/`S_APPEND`/`i_flags` in `fs/squashfs/`
//!   - `cramfs` (`CRAMFS_MAGIC = 0x28cd3d45`, `CRAMFS_MAGIC_WEND = 0x453dcd28`): zero in `fs/cramfs/`
//!   - `minix` (`0x137F`, `0x138F`, `0x2468`, `0x2478`, `0x4d5a`): zero in `fs/minix/`
//!   - `jffs2` (`JFFS2_SUPER_MAGIC = 0x72b6`): zero in `fs/jffs2/`
//!   - `romfs` (`ROMFS_MAGIC = 0x7275`, `include/uapi/linux/romfs_fs.h` L13): zero in `fs/romfs/`
//!
//! - **(c) FAT (`MSDOS_SUPER_MAGIC = 0x4d44`, `vfat` and `msdos`)**:
//!   `fs/fat/inode.c` L554-557 and `fs/fat/file.c` L104-109 set `S_IMMUTABLE` from DOS
//!   `ATTR_SYS` iff mounted with `-o sys_immutable` (`fs/fat/` never sets `S_APPEND`), while
//!   omitting both bits from `statx` and returning `ENOTTY` for `FS_IOC_GETFLAGS`. Checked via
//!   `FAT_IOCTL_GET_ATTRIBUTES` (`ATTR_SYS`) + pinned-fd `statx(AT_EMPTY_PATH)` `(mnt_id, st_dev)`
//!   + byte-parsed `/proc/self/mountinfo` `sys_immutable` check.
//!
//! - **(d) Network / FUSE / host-shared filesystems where a server or daemon can enforce locks
//!   we cannot locally inspect** -> [`LockState::NotInspectable`]:
//!   - `nfs` (`NFS_SUPER_MAGIC = 0x6969`, `fs/nfs/super.c` L279/L1120)
//!   - `cifs` / `smb2` / `smb3` / legacy `smb` (`CIFS_SUPER_MAGIC = 0xFF534D42`,
//!     `SMB2_SUPER_MAGIC = 0xFE534D42`, `SMB_SUPER_MAGIC = 0x517B`; `fs/smb/client/smb1ops.c` L898,
//!     `fs/smb/client/smb2ops.c` L2832/L2882): classified before `FS_IOC_GETFLAGS` because
//!     `cifs_ioctl` (`fs/smb/client/ioctl.c` L375-410) returns `0` on modern SMB2/3 without
//!     querying server immutability!
//!   - `fuse` / `virtiofs` (`FUSE_SUPER_MAGIC = 0x65735546`, `fs/fuse/inode.c` L628/L649/L1619)
//!     when `FS_IOC_GETFLAGS` returns `ENOTTY`/`EOPNOTSUPP`/`ENOSYS`/`EINVAL` (see
//!     `fs/overlayfs/copy_up.c` L180 noting ntfs-3g returns `-EINVAL` for no fileattr support)
//!   - `9p` (`V9FS_MAGIC = 0x01021997`, `fs/9p/vfs_super.c` L63)
//!   - `ceph` (`CEPH_SUPER_MAGIC = 0x00c36400`, `fs/ceph/super.c` L75)
//!   - `afs` (`AFS_FS_MAGIC = 0x6B414653`, `AFS_SUPER_MAGIC = 0x5346414F`, `fs/afs/super.c` L461)
//!   - `coda` (`CODA_SUPER_MAGIC = 0x73757245`, `fs/coda/inode.c` L231)
//!   - `vboxsf` (`VBOXSF_SUPER_MAGIC = 0x786f4256`, `fs/vboxsf/super.c` L22/L188/L292)
//!
//! - **Remaining filesystems** (including `procfs` which sets `S_IMMUTABLE` in `fs/proc/base.c`
//!   L3506/L3811, `zonefs` which sets `S_IMMUTABLE` in `fs/zonefs/super.c` L235/L239, and
//!   unknown/out-of-tree filesystems) where neither `statx(2)` nor `FS_IOC_GETFLAGS` can read
//!   lock flags -> [`LockState::Unknown`].
//!
//! # Safe Probing Steps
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
//!    works across all glibc and musl versions).
//! 3. Only when `statx(2)` cannot answer (`ENOSYS`/`EPERM`, or a filesystem
//!    that leaves either lock bit unset in `stx_attributes_mask`), pin the target
//!    with `openat(parent_fd, leaf, O_PATH | O_NOFOLLOW | O_CLOEXEC)` (which
//!    never calls `f_op->open`, per `fs/open.c` v6.14 L907-911), check `fstat(2)`
//!    (skipping non-regular/non-directory targets), and call `fstatfs(2)`
//!    (`fs/statfs.c` v6.14 L114-121 supports `O_PATH` since Linux 3.12):
//!    - Category (b) magics immediately return [`LockState::Unlocked`].
//!    - Category (d) non-FUSE magics immediately return [`LockState::NotInspectable`].
//!    - Otherwise, verify `/proc/self/fd` is real `PROC_SUPER_MAGIC` AND matches
//!      `/proc/<getpid()>/fd` by `(st_dev, st_ino)`, verify `<fd>` resolves to
//!      the exact pinned `(st_dev, st_ino)` and regular/dir type BEFORE calling
//!      `openat(O_RDONLY)` (via `statx(proc_fd_dir, "<n>", 0, STATX_TYPE | STATX_INO)`,
//!      falling back to `openat(O_PATH)` + `fstat` if `statx` is unavailable —
//!      neither opens any device), reopen with `O_RDONLY | O_NONBLOCK | O_CLOEXEC`,
//!      re-verify `(st_dev, st_ino)`, and query `FAT_IOCTL_GET_ATTRIBUTES` (for
//!      `MSDOS_SUPER_MAGIC`) or `FS_IOC_GETFLAGS`.
//!
//! Because this crate keeps zero dependencies, every kernel constant below is
//! taken from the upstream Linux v6.14 UAPI headers or man pages cited beside
//! it.

#![cfg(target_os = "linux")]

use std::ffi::{CString, c_char, c_int, c_long, c_uint};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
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
/// `ATTR_SYS` to `S_IMMUTABLE` (`fs/fat/inode.c` v6.14 L554-557,
/// `Documentation/filesystems/vfat.rst` L167-169).
/// Source: <https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/msdos_fs.h>
pub const FAT_ATTR_SYS: u32 = 4;

// Filesystem magic numbers from Linux v6.14 UAPI headers and fs/*/super.c:
// - https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/magic.h
// - https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/romfs_fs.h
// - https://github.com/torvalds/linux/blob/v6.14/fs/hfs/hfs.h
// - https://github.com/torvalds/linux/blob/v6.14/fs/vboxsf/super.c

// Category (b): no kernel v6.14 path sets S_IMMUTABLE or S_APPEND.
const EXFAT_SUPER_MAGIC: u64 = 0x2011_bab0;
const ISOFS_SUPER_MAGIC: u64 = 0x9660;
const UDF_SUPER_MAGIC: u64 = 0x1501_3346;
const HFS_SUPER_MAGIC: u64 = 0x4244;
const RAMFS_MAGIC: u64 = 0x8584_58f6;
const SQUASHFS_MAGIC: u64 = 0x7371_7368;
const CRAMFS_MAGIC: u64 = 0x28cd_3d45;
const CRAMFS_MAGIC_WEND: u64 = 0x453d_cd28;
const MINIX_SUPER_MAGIC: u64 = 0x137f;
const MINIX_SUPER_MAGIC2: u64 = 0x138f;
const MINIX2_SUPER_MAGIC: u64 = 0x2468;
const MINIX2_SUPER_MAGIC2: u64 = 0x2478;
const MINIX3_SUPER_MAGIC: u64 = 0x4d5a;
const JFFS2_SUPER_MAGIC: u64 = 0x72b6;
const ROMFS_MAGIC: u64 = 0x7275;

// Category (c): FAT (`vfat`/`msdos`), checked via ATTR_SYS + mountinfo `sys_immutable`.
const MSDOS_SUPER_MAGIC: u64 = 0x4d44;

// Category (d): network / FUSE / host-shared filesystems where server/daemon locks
// cannot be inspected locally (FUSE is tried with FS_IOC_GETFLAGS first).
pub(crate) const NFS_SUPER_MAGIC: u64 = 0x6969;
pub(crate) const CIFS_SUPER_MAGIC: u64 = 0xff53_4d42;
pub(crate) const SMB2_SUPER_MAGIC: u64 = 0xfe53_4d42;
pub(crate) const SMB_SUPER_MAGIC: u64 = 0x517b;
pub(crate) const FUSE_SUPER_MAGIC: u64 = 0x6573_5546;
pub(crate) const V9FS_MAGIC: u64 = 0x0102_1997;
const CEPH_SUPER_MAGIC: u64 = 0x00c3_6400;
pub(crate) const AFS_FS_MAGIC: u64 = 0x6b41_4653;
const AFS_SUPER_MAGIC: u64 = 0x5346_414f;
pub(crate) const CODA_SUPER_MAGIC: u64 = 0x7375_7245;
pub(crate) const VBOXSF_SUPER_MAGIC: u64 = 0x786f_4256;

// Procfs magic for verifying `/proc/self/fd` and `/proc/self/mountinfo`.
const PROC_SUPER_MAGIC: u64 = 0x9fa0;

/// Classification of a Linux `statfs(2)` `f_type` magic when `statx(2)` did not
/// populate both `STATX_ATTR_IMMUTABLE` and `STATX_ATTR_APPEND`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FsLockClass {
    /// Category (b): Linux v6.14 kernel source has no path setting `S_IMMUTABLE`
    /// or `S_APPEND`, and no remote server/daemon enforcing invisible locks.
    NoKernelLocks,
    /// Category (c): `vfat`/`msdos` (`MSDOS_SUPER_MAGIC`).
    Fat,
    /// Category (d), non-FUSE: remote/host filesystem whose lock state cannot
    /// be inspected locally (including CIFS/SMB2, whose `cifs_ioctl` returns `0`
    /// for `FS_IOC_GETFLAGS` without querying server immutability).
    RemoteNotInspectable,
    /// `FUSE_SUPER_MAGIC`: try `FS_IOC_GETFLAGS` (some FUSE daemons support it
    /// via `fuse_fileattr_get` in `fs/fuse/ioctl.c` L510-530); if unsupported,
    /// report `LockState::NotInspectable`.
    Fuse,
    /// Local or unknown filesystem: try `FS_IOC_GETFLAGS`; if unsupported or
    /// denied, fail closed to `LockState::Unknown`.
    GenericOrUnknown,
}

fn classify_fs_magic(f_type: u64) -> FsLockClass {
    match f_type {
        EXFAT_SUPER_MAGIC | ISOFS_SUPER_MAGIC | UDF_SUPER_MAGIC | HFS_SUPER_MAGIC | RAMFS_MAGIC
        | SQUASHFS_MAGIC | CRAMFS_MAGIC | CRAMFS_MAGIC_WEND | MINIX_SUPER_MAGIC
        | MINIX_SUPER_MAGIC2 | MINIX2_SUPER_MAGIC | MINIX2_SUPER_MAGIC2 | MINIX3_SUPER_MAGIC
        | JFFS2_SUPER_MAGIC | ROMFS_MAGIC => FsLockClass::NoKernelLocks,
        MSDOS_SUPER_MAGIC => FsLockClass::Fat,
        NFS_SUPER_MAGIC | CIFS_SUPER_MAGIC | SMB2_SUPER_MAGIC | SMB_SUPER_MAGIC | V9FS_MAGIC
        | CEPH_SUPER_MAGIC | AFS_FS_MAGIC | AFS_SUPER_MAGIC | CODA_SUPER_MAGIC
        | VBOXSF_SUPER_MAGIC => FsLockClass::RemoteNotInspectable,
        FUSE_SUPER_MAGIC => FsLockClass::Fuse,
        _ => FsLockClass::GenericOrUnknown,
    }
}

// `statx(2)` constants from Linux v6.14 UAPI headers:
// - https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/fcntl.h (L107)
// - https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/stat.h (L199-212, L245-246)
// - https://man7.org/linux/man-pages/man2/statx.2.html
const AT_FDCWD: c_int = -100;
const AT_SYMLINK_NOFOLLOW: c_int = 0x100;
const AT_NO_AUTOMOUNT: c_int = 0x800;
const AT_EMPTY_PATH: c_int = 0x1000;

const STATX_TYPE: u32 = 0x0000_0001;
const STATX_INO: u32 = 0x0000_0100;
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

/// Mechanism enforcing a confirmed immutable or append-only lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKind {
    /// Generic Linux inode flags (`FS_IMMUTABLE_FL` / `FS_APPEND_FL`),
    /// inspected with `lsattr` and cleared with `chattr`.
    Standard,
    /// FAT (`vfat`/`msdos`) DOS system attribute (`ATTR_SYS`) enforced as
    /// `S_IMMUTABLE` by `-o sys_immutable`, inspected/cleared with `fatattr`
    /// (`sudo fatattr -s`) or by remounting without `sys_immutable`.
    FatSysImmutable,
}

/// Outcome of querying Linux immutable/append-only attributes for an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockState {
    /// Confirmed immutable (`STATX_ATTR_IMMUTABLE` / `FS_IMMUTABLE_FL`, or
    /// `ATTR_SYS` on a `vfat`/`msdos` mount with `sys_immutable`) or
    /// append-only (`STATX_ATTR_APPEND` / `FS_APPEND_FL`).
    Locked(LockKind),
    /// Confirmed not locked (both attributes reported clear, FAT entry has
    /// `ATTR_SYS` clear or mount lacks `sys_immutable`, filesystem kernel
    /// source has no path setting `S_IMMUTABLE`/`S_APPEND`, or entry is not a
    /// regular file or directory).
    Unlocked,
    /// Network, FUSE (without `FS_IOC_GETFLAGS`), or virtualized host volume
    /// whose server/daemon enforces locks that cannot be inspected locally.
    /// Distinct from a permission or probe error (`Unknown`); callers let
    /// items proceed and rely on move-time errors plus journal rollback.
    NotInspectable,
    /// Lock state could not be determined on a filesystem that CAN enforce an
    /// immutable or append-only lock (`EACCES`, `EPERM`, procfs unavailable or
    /// mismatched, unverified FAT mountinfo, or unknown filesystem). Callers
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

pub(crate) fn fstatfs_type(fd: RawFd) -> io::Result<u64> {
    let mut buf = StatfsBuf {
        f_type: 0,
        _rest: [0; 31],
    };
    // SAFETY: `fd` is an open file descriptor (including `O_PATH` descriptors,
    // supported by Linux `fd_statfs` since 3.12: `fs/statfs.c` v6.14 L114-121),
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

/// Unescape Linux `seq_escape_mem` octal sequences (`\NNN`, three octal digits
/// `'0'..='7'`) used in `/proc/self/mountinfo` (`fs/proc_namespace.c` v6.14
/// L87-90, `proc_pid_mountinfo(5)`).
fn unescape_mountinfo_octal(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'\\'
            && i + 3 < input.len()
            && (b'0'..=b'3').contains(&input[i + 1])
            && (b'0'..=b'7').contains(&input[i + 2])
            && (b'0'..=b'7').contains(&input[i + 3])
        {
            let byte =
                ((input[i + 1] - b'0') << 6) | ((input[i + 2] - b'0') << 3) | (input[i + 3] - b'0');
            out.push(byte);
            i += 4;
        } else {
            out.push(input[i]);
            i += 1;
        }
    }
    out
}

fn parse_ascii_u64(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() {
        return None;
    }
    let mut val: u64 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(val)
}

fn parse_ascii_u32(bytes: &[u8]) -> Option<u32> {
    u32::try_from(parse_ascii_u64(bytes)?).ok()
}

fn parse_major_minor(bytes: &[u8]) -> Option<(u32, u32)> {
    let colon = bytes.iter().position(|&b| b == b':')?;
    let major = parse_ascii_u32(&bytes[..colon])?;
    let minor = parse_ascii_u32(&bytes[colon + 1..])?;
    Some((major, minor))
}

/// Parse raw `/proc/self/mountinfo` bytes to determine whether the
/// `vfat`/`msdos` mount for `(mnt_id, st_dev)` has `sys_immutable` active in
/// its superblock options.
///
/// Format per `proc_pid_mountinfo(5)` and Linux `fs/proc_namespace.c` v6.14
/// (`show_mountinfo`, L87-90 & L138-188):
/// `<mnt_id> <parent_id> <major>:<minor> <root> <mount_point> <mount_opts> [optional...] - <fstype> <source> <super_opts>\n`
///
/// - Parses raw bytes (never UTF-8) so one non-UTF-8 mount path elsewhere in
///   the file cannot break lookups.
/// - Splits on literal single ASCII space bytes (`b' '`) and the `" - "`
///   separator (`fields[sep] == b"-"` with `sep >= 6`), requiring a complete,
///   newline-terminated record with all 3 post-separator fields and a valid
///   `ro`/`rw` superblock option prefix (`fs/proc_namespace.c` v6.14 L182,
///   L188) before trusting an `Unlocked` (`Some(false)`) result.
/// - Unescapes octal `\NNN` sequences (`fs/proc_namespace.c` v6.14 L87-90).
/// - Always requires `<major>:<minor>` to match `st_dev`, even when `mnt_id`
///   is supplied (`mnt_id` + `st_dev` both come from the pinned fd).
/// - `fat_show_options` (`fs/fat/inode.c` v6.14 L994-995) prints
///   `,sys_immutable` in `<super_opts>` iff the mount option is enabled.
///
/// Returns `Some(true)` if `sys_immutable` is confirmed enabled, `Some(false)`
/// if confirmed disabled, or `None` if no complete unambiguous matching FAT
/// mount entry is present.
fn parse_fat_sys_immutable(mountinfo: &[u8], mnt_id: Option<u64>, dev: u64) -> Option<bool> {
    let want_dev = (dev_major(dev), dev_minor(dev));
    let mut answer: Option<bool> = None;

    for raw_line in mountinfo.split_inclusive(|&b| b == b'\n') {
        let Some(line) = raw_line.strip_suffix(b"\n") else {
            // Truncated trailing record without `\n` (`show_mountinfo` always
            // terminates every record with `seq_putc(m, '\n')`, L188). Fail
            // closed so a partial read never produces a false Unlocked.
            return None;
        };
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
        if fields.len() < 3 {
            return None;
        }
        let Some(line_mnt_id) = parse_ascii_u64(fields[0]) else {
            continue;
        };
        let Some(_parent_id) = parse_ascii_u64(fields[1]) else {
            continue;
        };
        let Some(line_dev) = parse_major_minor(fields[2]) else {
            continue;
        };

        let id_matched = mnt_id.is_some_and(|want_id| line_mnt_id == want_id);
        let dev_matched = line_dev == want_dev;
        if mnt_id.is_some() {
            if !id_matched {
                continue;
            }
            // When `mnt_id` matches, `st_dev` MUST also match.
            if !dev_matched {
                return None;
            }
        } else if !dev_matched {
            continue;
        }

        // Validate complete mountinfo record structure before trusting it:
        // fields 0..6 are mandatory non-empty pre-separator fields, followed by
        // optional tagged fields, literal "-", and exactly 3 post-separator
        // fields (`fstype`, `source`, `super_opts`).
        if fields.len() < 10 || fields[3].is_empty() || fields[4].is_empty() || fields[5].is_empty()
        {
            return None;
        }
        let sep = fields[6..].iter().position(|&f| f == b"-").map(|i| i + 6)?;
        if fields.len() != sep + 4 {
            return None;
        }
        let raw_fstype = fields[sep + 1];
        let raw_super_opts = fields[sep + 3];
        if raw_fstype.is_empty() || raw_super_opts.is_empty() {
            return None;
        }

        let fstype = unescape_mountinfo_octal(raw_fstype);
        if fstype != b"vfat" && fstype != b"msdos" {
            return None;
        }

        // `show_mountinfo` L182 always prints `ro` or `rw` as the first
        // superblock option before `show_sb_opts` and `fat_show_options`.
        let mut opts = raw_super_opts.split(|&b| b == b',');
        let first_opt = unescape_mountinfo_octal(opts.next()?);
        if first_opt != b"ro" && first_opt != b"rw" {
            return None;
        }
        let has_opt = opts.any(|opt| unescape_mountinfo_octal(opt) == b"sys_immutable");
        match answer {
            None => answer = Some(has_opt),
            Some(prev) if prev == has_opt => {}
            Some(_) => return None,
        }
    }

    answer
}

/// Pin `/proc/self` (or `/proc/self/fd`) and verify both that it resides on
/// real `PROC_SUPER_MAGIC` procfs AND that its `(st_dev, st_ino)` matches
/// `/proc/<getpid()>` (or `/proc/<getpid()>/fd`), proving the procfs mount
/// belongs to our own PID namespace and fd table (`fs/proc/self.c` v6.14
/// L14-24).
fn open_verified_proc_self_dir(subpath: Option<&str>) -> io::Result<Option<OwnedFd>> {
    let self_path = match subpath {
        Some(sub) => format!("/proc/self/{sub}"),
        None => "/proc/self".to_string(),
    };
    let pid_path = match subpath {
        Some(sub) => format!("/proc/{}/{sub}", std::process::id()),
        None => format!("/proc/{}", std::process::id()),
    };
    let self_c = CString::new(self_path).expect("static path has no NUL");
    let pid_c = CString::new(pid_path).expect("decimal pid path has no NUL");

    let self_fd = match openat_fd(AT_FDCWD, &self_c, O_PATH | O_DIRECTORY | O_CLOEXEC) {
        Ok(fd) => fd,
        Err(err) => {
            return match err.raw_os_error() {
                Some(EACCES | EPERM | ENOENT | ENOTDIR | ELOOP) => Ok(None),
                _ => Err(err),
            };
        }
    };
    match fstatfs_type(self_fd.as_raw_fd()) {
        Ok(PROC_SUPER_MAGIC) => {}
        Ok(_) => return Ok(None),
        Err(err) => {
            return match err.raw_os_error() {
                Some(EACCES | EPERM | ENOSYS) => Ok(None),
                _ => Err(err),
            };
        }
    }

    let pid_fd = match openat_fd(AT_FDCWD, &pid_c, O_PATH | O_DIRECTORY | O_CLOEXEC) {
        Ok(fd) => fd,
        Err(err) => {
            return match err.raw_os_error() {
                Some(EACCES | EPERM | ENOENT | ENOTDIR | ELOOP) => Ok(None),
                _ => Err(err),
            };
        }
    };
    match fstatfs_type(pid_fd.as_raw_fd()) {
        Ok(PROC_SUPER_MAGIC) => {}
        Ok(_) => return Ok(None),
        Err(err) => {
            return match err.raw_os_error() {
                Some(EACCES | EPERM | ENOSYS) => Ok(None),
                _ => Err(err),
            };
        }
    }

    let self_file = File::from(self_fd);
    let pid_file = File::from(pid_fd);
    let self_meta = self_file.metadata()?;
    let pid_meta = pid_file.metadata()?;
    if (self_meta.dev(), self_meta.ino()) != (pid_meta.dev(), pid_meta.ino()) {
        return Ok(None);
    }
    Ok(Some(OwnedFd::from(self_file)))
}

fn read_proc_self_mountinfo() -> Option<Vec<u8>> {
    let proc_self_dir = open_verified_proc_self_dir(None).ok()??;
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
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn statx_raw(dirfd: RawFd, name: &CString, flags: c_int, mask: u32) -> io::Result<Statx> {
    let mut stx = Statx::default();
    // SAFETY: live dirfd (or AT_FDCWD), live NUL-terminated CString, valid
    // writable `Statx` buffer. Passing six `c_long` words (unused 6th = 0)
    // satisfies musl's variadic `syscall()` reader:
    // https://github.com/ifduyue/musl/blob/v1.2.5/src/misc/syscall.c
    let rc = unsafe {
        syscall(
            NR_STATX,
            dirfd as c_long,
            name.as_ptr() as usize as c_long,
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

fn statx_at(dirfd: RawFd, leaf: &CString) -> io::Result<Statx> {
    statx_raw(
        dirfd,
        leaf,
        AT_SYMLINK_NOFOLLOW | AT_NO_AUTOMOUNT,
        STATX_TYPE,
    )
}

/// Call `statx(fd, "", AT_EMPTY_PATH, mask, &stx)` directly on a pinned
/// descriptor (including `O_PATH` descriptors: `fs/stat.c` v6.14 L280-293,
/// L311-318, L763-811; `statx(2)`).
fn statx_fd(fd: RawFd, mask: u32) -> io::Result<Statx> {
    let empty = CString::new("").expect("empty string has no NUL");
    statx_raw(fd, &empty, AT_EMPTY_PATH, mask)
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
/// Only when `ATTR_SYS` is set do we read `stx_mnt_id` directly from the same
/// pinned `real_file` descriptor (`statx(AT_EMPTY_PATH)`, `fs/stat.c` v6.14
/// L280-293) and verify BOTH `mnt_id` and `real_meta.dev()` in byte-parsed
/// `/proc/self/mountinfo` for `sys_immutable`.
fn check_fat_lock(real_file: &File, real_meta: &std::fs::Metadata) -> io::Result<LockState> {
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
    // Obtain `stx_mnt_id` from the exact pinned descriptor (`AT_EMPTY_PATH`),
    // never from an earlier pathname lookup. Kernels < 5.8 omit `STATX_MNT_ID`
    // from `stx_mask`, falling back to `st_dev` matching with conflict checks.
    let mnt_id = statx_fd(real_file.as_raw_fd(), STATX_MNT_ID)
        .ok()
        .and_then(|stx| ((stx.stx_mask & STATX_MNT_ID) != 0).then_some(stx.stx_mnt_id));
    match read_proc_self_mountinfo()
        .and_then(|bytes| parse_fat_sys_immutable(&bytes, mnt_id, real_meta.dev()))
    {
        Some(true) => Ok(LockState::Locked(LockKind::FatSysImmutable)),
        Some(false) => Ok(LockState::Unlocked),
        None => Ok(LockState::Unknown),
    }
}

/// Verify that `proc_fd_dir/<fd_name>` resolves to the exact `(expected_dev,
/// expected_ino)` and a regular file or directory BEFORE opening it with
/// `O_RDONLY`, so a device node's `open` callback can never run on a mismatched
/// object.
///
/// Primary path: `statx(proc_fd_dir, fd_name, 0, STATX_TYPE | STATX_INO)`
/// follows the procfs magic link (`proc_fd_link`, `fs/proc/fd.c` v6.14
/// L174-195) and stats the target without calling `f_op->open` (`fs/stat.c`
/// v6.14 L336-359).
/// Fallback (when `statx(2)` returns `ENOSYS`/`EPERM` on kernels < 4.11 or
/// under seccomp): `openat(proc_fd_dir, fd_name, O_PATH | O_CLOEXEC)` +
/// `fstat(2)`, which also follows the magic link without calling `f_op->open`
/// (`fs/open.c` v6.14 L907-911).
fn verify_proc_fd_target_before_open(
    proc_fd_dir: RawFd,
    fd_name: &CString,
    expected_dev: u64,
    expected_ino: u64,
) -> io::Result<bool> {
    let want_major = dev_major(expected_dev);
    let want_minor = dev_minor(expected_dev);
    match statx_raw(proc_fd_dir, fd_name, 0, STATX_TYPE | STATX_INO) {
        Ok(stx) => {
            if (stx.stx_mask & (STATX_TYPE | STATX_INO)) != (STATX_TYPE | STATX_INO) {
                return Ok(false);
            }
            let kind = u32::from(stx.stx_mode) & S_IFMT;
            if kind != S_IFREG && kind != S_IFDIR {
                return Ok(false);
            }
            Ok(stx.stx_dev_major == want_major
                && stx.stx_dev_minor == want_minor
                && stx.stx_ino == expected_ino)
        }
        Err(err) if matches!(err.raw_os_error(), Some(ENOSYS | EPERM)) => {
            let target_path_fd = match openat_fd(proc_fd_dir, fd_name, O_PATH | O_CLOEXEC) {
                Ok(fd) => fd,
                Err(open_err) => {
                    return match open_err.raw_os_error() {
                        Some(EACCES | EPERM | ENOENT | ENOTDIR | ELOOP) => Ok(false),
                        _ => Err(open_err),
                    };
                }
            };
            let target_file = File::from(target_path_fd);
            let meta = target_file.metadata()?;
            if !meta.is_file() && !meta.is_dir() {
                return Ok(false);
            }
            Ok((meta.dev(), meta.ino()) == (expected_dev, expected_ino))
        }
        Err(err) => match err.raw_os_error() {
            Some(EACCES | ENOENT | ENOTDIR | ELOOP) => Ok(false),
            _ => Err(err),
        },
    }
}

/// Safe fallback on a pinned descriptor (`O_PATH` or open fd) when `statx(2)`
/// did not answer both lock mask bits.
///
/// 1. Check `fstat(2)` on the pinned fd to confirm it is a regular file or
///    directory (skipping devices, FIFOs, sockets, and symlinks).
/// 2. Check `fstatfs(2)` on the pinned fd (`fs/statfs.c` v6.14 L114-121
///    accepts `O_PATH` fds directly):
///    - Category (b) (`NoKernelLocks`): immediately return `Unlocked`.
///    - Category (d) (`RemoteNotInspectable`, including CIFS/SMB2): immediately
///      return `NotInspectable`.
/// 3. Verify `/proc/self/fd` is `PROC_SUPER_MAGIC` and matches
///    `/proc/<getpid()>/fd` by `(st_dev, st_ino)`.
/// 4. Establish `(st_dev, st_ino)` and regular/dir type through
///    `proc_fd_dir/<fd>` BEFORE calling `openat(O_RDONLY)`, so a device `open`
///    callback can never run on a mismatched object.
/// 5. Reopen with `O_RDONLY | O_NONBLOCK | O_CLOEXEC`, re-verify
///    `(st_dev, st_ino)`, and query `FAT_IOCTL_GET_ATTRIBUTES` (category (c))
///    or `FS_IOC_GETFLAGS`.
fn ioctl_fallback_fd(pinned_fd: RawFd) -> io::Result<LockState> {
    // Borrow `pinned_fd` safely via `F_DUPFD_CLOEXEC` only to read `fstat(2)`
    // metadata without taking ownership of the caller's descriptor.
    // SAFETY: `pinned_fd` is a live file descriptor for the duration of this call.
    let dup_fd = unsafe { BorrowedFd::borrow_raw(pinned_fd) }.try_clone_to_owned()?;
    let dup_file = File::from(dup_fd);
    let path_meta = dup_file.metadata()?;
    if !path_meta.is_file() && !path_meta.is_dir() {
        return Ok(LockState::Unlocked);
    }
    let expected_dev = path_meta.dev();
    let expected_ino = path_meta.ino();
    drop(dup_file);

    let fs_class = match fstatfs_type(pinned_fd) {
        Ok(f_type) => classify_fs_magic(f_type),
        Err(err) => {
            return match err.raw_os_error() {
                Some(EPERM | EACCES | ENOSYS) => Ok(LockState::Unknown),
                _ => Err(err),
            };
        }
    };
    match fs_class {
        FsLockClass::NoKernelLocks => return Ok(LockState::Unlocked),
        FsLockClass::RemoteNotInspectable => return Ok(LockState::NotInspectable),
        FsLockClass::Fat | FsLockClass::Fuse | FsLockClass::GenericOrUnknown => {}
    }

    let Some(proc_fd_dir) = open_verified_proc_self_dir(Some("fd"))? else {
        return Ok(LockState::Unknown);
    };

    // Establish identity BEFORE the `O_RDONLY` reopen so a device driver open
    // callback can never execute on a mismatched object.
    let fd_name = CString::new(pinned_fd.to_string()).expect("decimal fd has no NUL");
    if !verify_proc_fd_target_before_open(
        proc_fd_dir.as_raw_fd(),
        &fd_name,
        expected_dev,
        expected_ino,
    )? {
        return Ok(LockState::Unknown);
    }

    // Reopen the exact pinned inode relative to the verified `/proc/self/fd`
    // dirfd. Do NOT pass `O_NOFOLLOW` here because `/proc/self/fd/<fd>` is a
    // procfs magic link (`proc_fd_link`, `fs/proc/fd.c` v6.14 L174-195).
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
    if (real_meta.dev(), real_meta.ino()) != (expected_dev, expected_ino) {
        return Ok(LockState::Unknown);
    }
    drop(proc_fd_dir);

    if fs_class == FsLockClass::Fat {
        return check_fat_lock(&real_file, &real_meta);
    }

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
            LockState::Locked(LockKind::Standard)
        } else {
            LockState::Unlocked
        });
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        // FUSE daemon without `FS_IOC_GETFLAGS` support (`fs/fuse/ioctl.c`
        // L510-530; `fs/overlayfs/copy_up.c` L180 notes ntfs-3g returns EINVAL):
        // report `NotInspectable`, distinct from a permission denial.
        Some(ENOTTY | EOPNOTSUPP | ENOSYS | EINVAL) if fs_class == FsLockClass::Fuse => {
            Ok(LockState::NotInspectable)
        }
        // Any other local/unknown filesystem that cannot answer `FS_IOC_GETFLAGS`,
        // or a permission/seccomp denial: do not assume unlocked.
        Some(ENOTTY | EPERM | EACCES | EOPNOTSUPP | EINVAL | ENOSYS) => Ok(LockState::Unknown),
        _ => Err(err),
    }
}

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
    let result = ioctl_fallback_fd(path_fd.as_raw_fd());
    drop(path_fd);
    result
}

fn eval_statx(stx: &Statx) -> Option<LockState> {
    if (stx.stx_attributes & stx.stx_attributes_mask & STATX_LOCK_ATTRS) != 0 {
        return Some(LockState::Locked(LockKind::Standard));
    }
    if (stx.stx_mask & STATX_TYPE) != 0 {
        let kind = u32::from(stx.stx_mode) & S_IFMT;
        if kind != S_IFREG && kind != S_IFDIR {
            return Some(LockState::Unlocked);
        }
    }
    if (stx.stx_attributes_mask & STATX_LOCK_ATTRS) == STATX_LOCK_ATTRS {
        return Some(LockState::Unlocked);
    }
    None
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
            if let Some(state) = eval_statx(&stx) {
                return Ok(state);
            }
            // Filesystem did not report both immutable and append-only bits in
            // `stx_attributes_mask`; fall back to the safe `O_PATH` + fstatfs /
            // ioctl path.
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

fn check_lock_fd_inner(fd: RawFd) -> io::Result<LockState> {
    match statx_fd(fd, STATX_TYPE) {
        Ok(stx) => {
            if let Some(state) = eval_statx(&stx) {
                return Ok(state);
            }
            ioctl_fallback_fd(fd)
        }
        Err(err) => match err.raw_os_error() {
            Some(ENOSYS | EPERM) => ioctl_fallback_fd(fd),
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

/// Query Linux immutable / append-only lock state directly on a pinned open or
/// `O_PATH` descriptor (no pathname re-lookup).
pub fn check_lock_fd(fd: RawFd) -> io::Result<LockState> {
    crate::scan::observe_read("metadata", check_lock_fd_inner(fd))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    /// RAII guard so a panicking assertion never strands a test temp directory.
    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "{prefix}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn set_inode_flag(file: &File, add: u32, clear: u32) -> io::Result<()> {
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
    }

    /// RAII drop guard for locked and/or mode-000 test fixtures so a failing
    /// assertion can never strand an immutable/append-only file on disk.
    struct LockedFileGuard {
        file: File,
        clear_flags: bool,
        restore_mode: Option<u32>,
    }

    impl LockedFileGuard {
        fn open(path: &Path) -> Self {
            use std::os::unix::fs::OpenOptionsExt;
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(O_NOFOLLOW | O_NONBLOCK)
                .open(path)
                .unwrap();
            Self {
                file,
                clear_flags: false,
                restore_mode: None,
            }
        }

        fn set_mode(&mut self, mode: u32, restore: u32) {
            self.restore_mode = Some(restore);
            self.file
                .set_permissions(fs::Permissions::from_mode(mode))
                .unwrap();
        }

        fn try_add_flag(&mut self, flag: u32) -> io::Result<()> {
            set_inode_flag(&self.file, flag, 0)?;
            self.clear_flags = true;
            Ok(())
        }
    }

    impl Drop for LockedFileGuard {
        fn drop(&mut self) {
            if self.clear_flags {
                let _ = set_inode_flag(&self.file, 0, LOCK_FLAGS);
            }
            if let Some(mode) = self.restore_mode {
                let _ = self.file.set_permissions(fs::Permissions::from_mode(mode));
            }
        }
    }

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
        assert_eq!(core::mem::offset_of!(Statx, stx_ino), 0x20);
        assert_eq!(core::mem::offset_of!(Statx, stx_attributes_mask), 0x38);
        assert_eq!(core::mem::offset_of!(Statx, stx_dev_major), 0x88);
        assert_eq!(core::mem::offset_of!(Statx, stx_dev_minor), 0x8c);
        assert_eq!(core::mem::offset_of!(Statx, stx_mnt_id), 0x90);
    }

    #[test]
    fn fs_magic_table_classifies_categories_accurately() {
        // Category (b): no kernel S_IMMUTABLE / S_APPEND path.
        assert_eq!(
            classify_fs_magic(EXFAT_SUPER_MAGIC),
            FsLockClass::NoKernelLocks
        );
        assert_eq!(
            classify_fs_magic(ISOFS_SUPER_MAGIC),
            FsLockClass::NoKernelLocks
        );
        assert_eq!(
            classify_fs_magic(UDF_SUPER_MAGIC),
            FsLockClass::NoKernelLocks
        );
        assert_eq!(
            classify_fs_magic(HFS_SUPER_MAGIC),
            FsLockClass::NoKernelLocks
        );
        assert_eq!(classify_fs_magic(RAMFS_MAGIC), FsLockClass::NoKernelLocks);
        assert_eq!(
            classify_fs_magic(SQUASHFS_MAGIC),
            FsLockClass::NoKernelLocks
        );

        // Category (c): FAT.
        assert_eq!(classify_fs_magic(MSDOS_SUPER_MAGIC), FsLockClass::Fat);

        // Category (d): network / FUSE / virtualized host.
        assert_eq!(
            classify_fs_magic(NFS_SUPER_MAGIC),
            FsLockClass::RemoteNotInspectable
        );
        assert_eq!(
            classify_fs_magic(CIFS_SUPER_MAGIC),
            FsLockClass::RemoteNotInspectable
        );
        assert_eq!(
            classify_fs_magic(SMB2_SUPER_MAGIC),
            FsLockClass::RemoteNotInspectable
        );
        assert_eq!(classify_fs_magic(FUSE_SUPER_MAGIC), FsLockClass::Fuse);
        assert_eq!(
            classify_fs_magic(V9FS_MAGIC),
            FsLockClass::RemoteNotInspectable
        );
        assert_eq!(
            classify_fs_magic(CEPH_SUPER_MAGIC),
            FsLockClass::RemoteNotInspectable
        );

        // Category (a) / unknown local filesystems (HFS+, NTFS3, procfs, zonefs, unknown).
        assert_eq!(classify_fs_magic(0x482b), FsLockClass::GenericOrUnknown); // HFS+
        assert_eq!(
            classify_fs_magic(0x7366_746e),
            FsLockClass::GenericOrUnknown
        ); // ntfs3
        assert_eq!(
            classify_fs_magic(PROC_SUPER_MAGIC),
            FsLockClass::GenericOrUnknown
        );
        assert_eq!(
            classify_fs_magic(0x5a4f_4653),
            FsLockClass::GenericOrUnknown
        ); // zonefs
        assert_eq!(
            classify_fs_magic(0xdead_beef),
            FsLockClass::GenericOrUnknown
        );
    }

    #[test]
    fn fat_mountinfo_parser_handles_bytes_octal_dev_match_and_truncation() {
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

        // Octal unescaping check (spaces, backslashes, tabs, hashes, non-octal preserved).
        assert_eq!(
            unescape_mountinfo_octal(b"/mnt/usb\\040drive\\134a\\011b\\043c\\999"),
            b"/mnt/usb drive\\a\tb#c\\999"
        );

        // Include a non-UTF-8 mount path elsewhere in mountinfo (0xff 0xfe):
        // byte-level parsing must NOT break lookups for the FAT mount!
        let mut mountinfo = Vec::new();
        mountinfo.extend_from_slice(
            b"22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw,errors=remount-ro\n",
        );
        mountinfo.extend_from_slice(b"23 22 8:2 / /mnt/bad");
        mountinfo.extend_from_slice(&[0xff, 0xfe]);
        mountinfo.extend_from_slice(b" rw - ext4 /dev/sda2 rw\n");
        mountinfo.extend_from_slice(
            b"45 22 8:17 / /mnt/usb\\040drive rw,nosuid,nodev shared:12 master:2 - vfat /dev/sdb1 rw,fmask=0022,sys_immutable,utf8\n",
        );
        mountinfo.extend_from_slice(
            b"46 22 8:18 / /mnt/plain rw,nosuid - vfat /dev/sdb2 rw,fmask=0022,dmask=0022,utf8\n",
        );
        mountinfo
            .extend_from_slice(b"47 22 8:19 / /mnt/dos rw - msdos /dev/sdb3 rw,sys_immutable\n");
        // Octal-escaped option name in super_opts:
        mountinfo
            .extend_from_slice(b"48 22 8:20 / /mnt/oct rw - vfat /dev/sdb4 rw,\\163ys_immutable\n");

        assert_eq!(
            parse_fat_sys_immutable(&mountinfo, Some(45), dev_usb),
            Some(true)
        );
        assert_eq!(
            parse_fat_sys_immutable(&mountinfo, None, dev_usb),
            Some(true)
        );
        // Blocker 1: mnt_id matches 45, but dev does NOT match 8:17 -> must fail closed!
        assert_eq!(
            parse_fat_sys_immutable(&mountinfo, Some(45), makedev(8, 18)),
            None
        );
        assert_eq!(
            parse_fat_sys_immutable(&mountinfo, Some(46), makedev(8, 18)),
            Some(false)
        );
        assert_eq!(
            parse_fat_sys_immutable(&mountinfo, None, makedev(8, 18)),
            Some(false)
        );
        assert_eq!(
            parse_fat_sys_immutable(&mountinfo, Some(47), makedev(8, 19)),
            Some(true)
        );
        assert_eq!(
            parse_fat_sys_immutable(&mountinfo, Some(48), makedev(8, 20)),
            Some(true)
        );
        // Non-FAT mount ID must fail closed (None -> Unknown).
        assert_eq!(
            parse_fat_sys_immutable(&mountinfo, Some(22), makedev(8, 1)),
            None
        );
        // Unmatched mount must fail closed (None -> Unknown).
        assert_eq!(
            parse_fat_sys_immutable(&mountinfo, Some(999), makedev(8, 99)),
            None
        );
        assert_eq!(parse_fat_sys_immutable(b"", None, dev_usb), None);

        // Truncated record without trailing `\n` must fail closed, never Unlocked.
        let truncated = b"46 22 8:18 / /mnt/plain rw,nosuid - vfat /dev/sdb2 rw,fmask=0022";
        assert_eq!(
            parse_fat_sys_immutable(truncated, Some(46), makedev(8, 18)),
            None
        );

        // Incomplete post-separator fields (missing super_opts) must fail closed.
        let missing_opts = b"46 22 8:18 / /mnt/plain rw - vfat /dev/sdb2\n";
        assert_eq!(
            parse_fat_sys_immutable(missing_opts, Some(46), makedev(8, 18)),
            None
        );

        // Malformed double-space separator must NOT silently collapse fields.
        let double_space = b"46 22 8:18 / /mnt/plain rw - vfat  /dev/sdb2 rw\n";
        assert_eq!(
            parse_fat_sys_immutable(double_space, Some(46), makedev(8, 18)),
            None
        );

        // Conflicting super options on the same major:minor fail closed.
        let conflict = b"\
45 22 8:17 / /mnt/a rw - vfat /dev/sdb1 rw,sys_immutable\n\
48 22 8:17 / /mnt/b rw - vfat /dev/sdb1 rw\n";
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
        let dir = TempDirGuard::new("etude-linux-iflags");

        let regular = dir.0.join("plain.txt");
        fs::write(&regular, b"x").unwrap();
        assert_eq!(check_lock_at(&regular).unwrap(), LockState::Unlocked);
        assert_eq!(check_lock_at(&dir.0).unwrap(), LockState::Unlocked);

        // Exercise the pinned-fd path directly as well.
        let regular_c = c_path(regular.as_os_str().as_bytes()).unwrap();
        let regular_path_fd =
            openat_fd(AT_FDCWD, &regular_c, O_PATH | O_NOFOLLOW | O_CLOEXEC).unwrap();
        assert_eq!(
            check_lock_fd(regular_path_fd.as_raw_fd()).unwrap(),
            LockState::Unlocked
        );

        // Exercise the ioctl fallback directly on a regular file.
        let (pfd, leaf) = pin_parent(&regular).unwrap();
        assert_eq!(
            ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf).unwrap(),
            LockState::Unlocked
        );

        // Symlink: never followed, never errors, both via statx and fallback.
        let link = dir.0.join("link.txt");
        std::os::unix::fs::symlink(&regular, &link).unwrap();
        assert_eq!(check_lock_at(&link).unwrap(), LockState::Unlocked);
        let (pfd, leaf) = pin_parent(&link).unwrap();
        assert_eq!(
            ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf).unwrap(),
            LockState::Unlocked
        );

        // Mode 000 regular file with RAII drop guard.
        let unreadable = dir.0.join("no_read.txt");
        fs::write(&unreadable, b"x").unwrap();
        {
            let mut guard = LockedFileGuard::open(&unreadable);
            guard.set_mode(0o000, 0o644);
            let (pfd, leaf) = pin_parent(&unreadable).unwrap();
            let fallback_res = ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf);
            let statx_res = check_lock_at(&unreadable);
            assert_eq!(fallback_res.unwrap(), LockState::Unknown);
            assert!(matches!(
                statx_res.unwrap(),
                LockState::Unlocked | LockState::Unknown
            ));
        }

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

        // `/proc/self/fd` is verified against `/proc/<pid>/fd` + PROC_SUPER_MAGIC,
        // and procfs files (procfs sets S_IMMUTABLE on pid/tid entries in
        // `fs/proc/base.c` L3506/L3811 without exposing statx/ioctl flags) report
        // `Unknown`.
        if let Ok(Some(proc_fd)) = open_verified_proc_self_dir(Some("fd")) {
            assert_eq!(fstatfs_type(proc_fd.as_raw_fd()).unwrap(), PROC_SUPER_MAGIC);
        }
        let proc_version = Path::new("/proc/version");
        if proc_version.exists() {
            assert_eq!(check_lock_at(proc_version).unwrap(), LockState::Unknown);
        }

        // FIFO: must not block in either statx or O_PATH fallback.
        let fifo = dir.0.join("pipe");
        let status = std::process::Command::new("mkfifo").arg(&fifo).status();
        if status.is_ok_and(|s| s.success()) {
            assert_eq!(check_lock_at(&fifo).unwrap(), LockState::Unlocked);
            let (pfd, leaf) = pin_parent(&fifo).unwrap();
            assert_eq!(
                ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf).unwrap(),
                LockState::Unlocked
            );
        }
    }

    #[test]
    fn statx_and_fallback_detect_real_immutable_append_and_mode_000_immutable() {
        let dir = TempDirGuard::new("etude-linux-iflags-real");

        // Immutable (+i) file, protected by RAII drop guard.
        let imm_path = dir.0.join("imm.txt");
        fs::write(&imm_path, b"imm").unwrap();
        {
            let mut imm = LockedFileGuard::open(&imm_path);
            if let Err(err) = imm.try_add_flag(FS_IMMUTABLE_FL) {
                if std::env::var_os("ETUDE_REQUIRE_LINUX_IMMUTABLE_TESTS").is_some() {
                    panic!(
                        "ETUDE_REQUIRE_LINUX_IMMUTABLE_TESTS is set, but FS_IOC_SETFLAGS failed: {err}"
                    );
                }
                eprintln!("skipping real linux_iflags lock test: {err}");
                return;
            }
            assert_eq!(
                check_lock_at(&imm_path).unwrap(),
                LockState::Locked(LockKind::Standard)
            );
            assert_eq!(
                check_lock_fd(imm.file.as_raw_fd()).unwrap(),
                LockState::Locked(LockKind::Standard)
            );
            let (pfd, leaf) = pin_parent(&imm_path).unwrap();
            assert_eq!(
                ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf).unwrap(),
                LockState::Locked(LockKind::Standard)
            );
        }

        // Append-only (+a) file, protected by RAII drop guard.
        let app_path = dir.0.join("app.txt");
        fs::write(&app_path, b"app").unwrap();
        {
            let mut app = LockedFileGuard::open(&app_path);
            app.try_add_flag(FS_APPEND_FL).unwrap();
            assert_eq!(
                check_lock_at(&app_path).unwrap(),
                LockState::Locked(LockKind::Standard)
            );
            assert_eq!(
                check_lock_fd(app.file.as_raw_fd()).unwrap(),
                LockState::Locked(LockKind::Standard)
            );
            let (pfd, leaf) = pin_parent(&app_path).unwrap();
            assert_eq!(
                ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf).unwrap(),
                LockState::Locked(LockKind::Standard)
            );
        }

        // Mode 000 + immutable: statx reads STATX_ATTR_IMMUTABLE without
        // opening (-> Locked(Standard)), while the open-based ioctl fallback
        // cannot open the file and must return Unknown (never Unlocked).
        let m0_path = dir.0.join("mode000_imm.txt");
        fs::write(&m0_path, b"secret").unwrap();
        {
            let mut m0 = LockedFileGuard::open(&m0_path);
            m0.set_mode(0o000, 0o644);
            m0.try_add_flag(FS_IMMUTABLE_FL).unwrap();

            assert_eq!(
                check_lock_at(&m0_path).unwrap(),
                LockState::Locked(LockKind::Standard)
            );
            let (pfd, leaf) = pin_parent(&m0_path).unwrap();
            assert_eq!(
                ioctl_fallback_at(pfd.as_ref().unwrap().as_raw_fd(), &leaf).unwrap(),
                LockState::Unknown
            );
        }
    }
}
