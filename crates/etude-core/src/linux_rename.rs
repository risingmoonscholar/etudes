//! Exclusive rename for Linux moves and publication.

use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::path::Path;

/// Atomically publish a path only when the destination name is free.
pub fn no_replace(from: &Path, to: &Path) -> io::Result<()> {
    // https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/fcntl.h
    const AT_FDCWD: RawFd = -100;
    no_replace_at(AT_FDCWD, from.as_os_str(), AT_FDCWD, to.as_os_str())
}

/// Only unambiguous failures establish that exclusive rename is unavailable
/// regardless of path arguments.
/// EINVAL can also describe an invalid directory move or an invalid filename.
/// https://man7.org/linux/man-pages/man2/rename.2.html
/// https://github.com/torvalds/linux/blob/v6.14/fs/fat/namei_vfat.c
/// https://github.com/torvalds/linux/blob/v6.14/fs/exfat/namei.c
pub fn unavailable(error: &io::Error) -> bool {
    // https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/errno.h
    error.kind() == io::ErrorKind::Unsupported || error.raw_os_error() == Some(38)
}

/// True when `error` from `no_replace(from, to)` indicates that the filesystem
/// cannot perform `renameat2(RENAME_NOREPLACE)`.
///
/// In Linux v6.14, filesystems without `RENAME_NOREPLACE` return `EINVAL` (22):
/// - 9p (including WSL2 `/mnt/c`): `v9fs_vfs_rename` in
///   <https://github.com/torvalds/linux/blob/v6.14/fs/9p/vfs_inode.c> lines
///   867–881 (`if (flags) return -EINVAL;`, also wired as `.rename` in
///   <https://github.com/torvalds/linux/blob/v6.14/fs/9p/vfs_inode_dotl.c>
///   line 930).
/// - FUSE without `FUSE_RENAME2` (`fc->no_rename2`, `fc->minor < 23`, or
///   daemon replying `-ENOSYS`): `fuse_rename2` in
///   <https://github.com/torvalds/linux/blob/v6.14/fs/fuse/dir.c> lines
///   1083–1107.
/// - NFS: `nfs_rename` in
///   <https://github.com/torvalds/linux/blob/v6.14/fs/nfs/dir.c> lines
///   2705–2717 (`if (flags) return -EINVAL;`).
/// - vboxsf, eCryptfs, kAFS, OCFS2 and Coda, each `if (flags) return -EINVAL;`:
///   <https://github.com/torvalds/linux/blob/v6.14/fs/vboxsf/dir.c> line 406,
///   <https://github.com/torvalds/linux/blob/v6.14/fs/ecryptfs/inode.c> line 598,
///   <https://github.com/torvalds/linux/blob/v6.14/fs/afs/dir.c> line 1963,
///   <https://github.com/torvalds/linux/blob/v6.14/fs/ocfs2/namei.c> line 1231,
///   <https://github.com/torvalds/linux/blob/v6.14/fs/coda/dir.c> line 308.
///
/// The SMB client is not listed: `cifs_rename2` accepts `RENAME_NOREPLACE`
/// (<https://github.com/torvalds/linux/blob/v6.14/fs/smb/client/inode.c>
/// line 2464, "No-replace is the natural behavior for CIFS" at line 2513), so
/// EINVAL there is the server's answer, not a missing flag. OrangeFS also
/// refuses the flag (`fs/orangefs/namei.c` line 383) but is not listed until
/// its `f_type` is confirmed from source.
///
/// In `do_renameat2` (<https://github.com/torvalds/linux/blob/v6.14/fs/namei.c>
/// lines 5122–5206), the VFS-level causes of `EINVAL` are invalid `flags`
/// (impossible here: `flags` is hardcoded to `RENAME_NOREPLACE`) and moving a
/// directory into its own subtree (`old_dentry == trap`, lines 5204–5206).
/// Requiring `from` and `to` to share the same parent directory by `(dev, ino)`
/// rules out the self-subtree case, and `CString::new` NUL errors carry no OS
/// errno. On other filesystems preserve EINVAL, e.g. for a trailing space on VFAT.
/// https://github.com/torvalds/linux/blob/v6.14/fs/fat/namei_vfat.c (vfat_is_used_badchars)
pub fn unavailable_for_publish(from: &Path, to: &Path, error: &io::Error) -> bool {
    if unavailable(error) {
        return true;
    }
    if error.raw_os_error() != Some(22) {
        return false;
    }
    fn parent(p: &Path) -> &Path {
        p.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    }
    use std::os::unix::fs::MetadataExt;
    let Ok(dir) = crate::open_flags::open_path(parent(to), crate::open_flags::O_DIRECTORY) else {
        return false;
    };
    let (Ok(a), Ok(b)) = (std::fs::metadata(parent(from)), dir.metadata()) else {
        return false;
    };
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && crate::linux_iflags::fstatfs_type(dir.as_raw_fd()).is_ok_and(einval_can_mean_unsupported)
}

// f_type values: <https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/magic.h>
// (ECRYPTFS_SUPER_MAGIC line 21, OCFS2_SUPER_MAGIC line 52); vboxsf and kAFS set
// their own: fs/vboxsf/super.c line 22, fs/afs/super.c line 461 (`AFS_FS_MAGIC`,
// reported by afs_statfs at line 761).
const ECRYPTFS_SUPER_MAGIC: u64 = 0xf15f;
const OCFS2_SUPER_MAGIC: u64 = 0x7461_636f;

fn einval_can_mean_unsupported(fs_type: u64) -> bool {
    use crate::linux_iflags::{
        AFS_FS_MAGIC, CODA_SUPER_MAGIC, FUSE_SUPER_MAGIC, NFS_SUPER_MAGIC, V9FS_MAGIC,
        VBOXSF_SUPER_MAGIC,
    };
    matches!(
        fs_type,
        V9FS_MAGIC
            | FUSE_SUPER_MAGIC
            | NFS_SUPER_MAGIC
            | VBOXSF_SUPER_MAGIC
            | ECRYPTFS_SUPER_MAGIC
            | AFS_FS_MAGIC
            | OCFS2_SUPER_MAGIC
            | CODA_SUPER_MAGIC
    )
}

/// Some filesystems return EINVAL for the flag. A regular file can still
/// try an exclusive hard link. Preserve the ambiguous rename error if the
/// link also fails, except when it establishes a collision or device boundary,
/// or when its reply may have been lost (EIO, a timeout): that link may have
/// taken effect, and the caller must not read it as a refusal.
/// A CString conversion error has no kernel errno and never takes this path.
/// https://man7.org/linux/man-pages/man2/rename.2.html
/// https://man7.org/linux/man-pages/man2/link.2.html
/// https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/errno-base.h
pub fn may_link(error: &io::Error) -> bool {
    unavailable(error) || error.raw_os_error() == Some(22)
}

pub fn link_error(rename: io::Error, link: io::Error) -> io::Error {
    if rename.raw_os_error() == Some(22)
        && !matches!(
            link.kind(),
            io::ErrorKind::AlreadyExists | io::ErrorKind::CrossesDevices
        )
        && !crate::apply::move_outcome_may_be_hidden(&link)
    {
        rename
    } else {
        link
    }
}

// glibc added the wrapper in 2.28. musl 1.2.5 declares only renameat.
// https://man7.org/linux/man-pages/man2/rename.2.html
// https://github.com/ifduyue/musl/blob/v1.2.5/include/stdio.h
#[cfg(all(
    target_pointer_width = "64",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(crate) fn no_replace_at(
    from_fd: RawFd,
    from: &OsStr,
    to_fd: RawFd,
    to: &OsStr,
) -> io::Result<()> {
    use std::ffi::{CString, c_long};
    use std::os::unix::ffi::OsStrExt;

    // https://github.com/torvalds/linux/blob/v6.14/arch/x86/entry/syscalls/syscall_64.tbl
    #[cfg(target_arch = "x86_64")]
    const NR: c_long = 316;
    // https://github.com/torvalds/linux/blob/v6.14/scripts/syscall.tbl
    // https://github.com/torvalds/linux/blob/v6.14/arch/arm64/kernel/Makefile.syscalls
    // https://github.com/torvalds/linux/blob/v6.14/scripts/Makefile.asm-headers
    #[cfg(target_arch = "aarch64")]
    const NR: c_long = 276;
    // https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/fs.h
    const RENAME_NOREPLACE: c_long = 1;
    // https://man7.org/linux/man-pages/man2/syscall.2.html
    unsafe extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
    }
    let from = CString::new(from.as_bytes())?;
    let to = CString::new(to.as_bytes())?;
    // SAFETY: live C strings, dirfds and five kernel arguments. musl's
    // variadic syscall reads six machine words, including the unused last.
    // https://github.com/ifduyue/musl/blob/v1.2.5/src/misc/syscall.c
    let rc = unsafe {
        syscall(
            NR,
            c_long::from(from_fd),
            from.as_ptr() as c_long,
            c_long::from(to_fd),
            to.as_ptr() as c_long,
            RENAME_NOREPLACE,
            0 as c_long,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(crate::apply::reply_may_be_lost(io::Error::last_os_error()))
    }
}

#[cfg(not(all(
    target_pointer_width = "64",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
pub(crate) fn no_replace_at(_: RawFd, _: &OsStr, _: RawFd, _: &OsStr) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fallback_link_whose_reply_may_be_lost_is_not_taken_for_a_refusal() {
        let einval = || io::Error::from_raw_os_error(22);
        // EIO and a timeout from the link may hide a link that took effect.
        let lost = |error| crate::apply::reply_may_be_lost(error);
        let eio = link_error(einval(), lost(io::Error::from_raw_os_error(5)));
        assert!(crate::apply::move_outcome_may_be_hidden(&eio), "{eio}");
        let timed_out = link_error(einval(), lost(io::Error::from(io::ErrorKind::TimedOut)));
        assert_eq!(timed_out.kind(), io::ErrorKind::TimedOut);
        assert!(crate::apply::move_outcome_may_be_hidden(&timed_out));
        // A link the system refused keeps the rename's EINVAL.
        let eperm = link_error(einval(), io::Error::from_raw_os_error(1));
        assert_eq!(eperm.raw_os_error(), Some(22));
        // A collision is the link's to report.
        let eexist = link_error(einval(), io::Error::from_raw_os_error(17));
        assert_eq!(eexist.raw_os_error(), Some(17));
    }

    #[test]
    fn publish_einval_depends_on_filesystem_and_parent_identity() {
        let dir =
            std::env::temp_dir().join(format!("etude-linux-rename-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let staging = dir.join("stage");
        std::fs::create_dir_all(&staging).unwrap();
        let dest = dir.join("out");
        let child = staging.join("child");

        let einval = io::Error::from_raw_os_error(22);
        let enosys = io::Error::from_raw_os_error(38);
        let nul_err = io::Error::new(io::ErrorKind::InvalidInput, "nul byte");

        // 9p, FUSE, NFS, vboxsf, eCryptfs, kAFS, OCFS2, Coda.
        for magic in [
            0x0102_1997,
            0x6573_5546,
            0x6969,
            0x786f_4256,
            0xf15f,
            0x6b41_4653,
            0x7461_636f,
            0x7375_7245,
        ] {
            assert!(einval_can_mean_unsupported(magic));
        }
        // FAT, exFAT, ext4, none, and the SMB client, which takes the flag.
        for magic in [
            0x4d44,
            0x2011_bab0,
            0xef53,
            0,
            0x517b,
            0xff53_4d42,
            0xfe53_4d42,
        ] {
            assert!(!einval_can_mean_unsupported(magic));
        }
        let parent = std::fs::File::open(&dir).unwrap();
        let fs_type = crate::linux_iflags::fstatfs_type(parent.as_raw_fd()).unwrap();
        assert_eq!(
            unavailable_for_publish(&staging, &dir.join("out "), &einval),
            einval_can_mean_unsupported(fs_type)
        );
        assert!(unavailable_for_publish(&staging, &dest, &enosys));
        // NUL error has no OS errno and is never misclassified.
        assert!(!unavailable_for_publish(&staging, &dest, &nul_err));
        // Different parent (moving dir into its own subtree): EINVAL is a bad argument.
        assert!(!unavailable_for_publish(&staging, &child, &einval));
        // Unambiguous ENOSYS still counts regardless of parent.
        assert!(unavailable_for_publish(&staging, &child, &enosys));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
