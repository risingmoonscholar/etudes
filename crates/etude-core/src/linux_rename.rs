//! Exclusive rename for Linux moves and publication.

use std::ffi::OsStr;
use std::io;
use std::os::fd::RawFd;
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
///
/// In `do_renameat2` (<https://github.com/torvalds/linux/blob/v6.14/fs/namei.c>
/// lines 5122–5206), the VFS-level causes of `EINVAL` are invalid `flags`
/// (impossible here: `flags` is hardcoded to `RENAME_NOREPLACE`) and moving a
/// directory into its own subtree (`old_dentry == trap`, lines 5204–5206).
/// Requiring `from` and `to` to share the same parent directory by `(dev, ino)`
/// rules out the self-subtree case, and `CString::new` NUL errors carry no OS
/// errno. A filesystem-specific `EINVAL` for an invalid filename character in
/// `to` returns the same errno 22 and cannot be distinguished from unsupported
/// `RENAME_NOREPLACE` without an extra filesystem mutation.
pub fn unavailable_for_publish(from: &Path, to: &Path, error: &io::Error) -> bool {
    if unavailable(error) {
        return true;
    }
    if error.raw_os_error() != Some(22) {
        return false;
    }
    same_parent_dir(from, to)
}

fn same_parent_dir(from: &Path, to: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    fn parent_of(p: &Path) -> &Path {
        match p.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        }
    }
    let (Ok(a), Ok(b)) = (
        std::fs::metadata(parent_of(from)),
        std::fs::metadata(parent_of(to)),
    ) else {
        return false;
    };
    a.is_dir() && b.is_dir() && a.dev() == b.dev() && a.ino() == b.ino()
}

/// Some filesystems return EINVAL for the flag. A regular file can still
/// try an exclusive hard link. Preserve the ambiguous rename error if the
/// link also fails, except when it establishes a collision or device boundary.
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
        Err(io::Error::last_os_error())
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
    fn unavailable_for_publish_maps_sibling_einval_but_not_cross_parent_or_nul() {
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

        // Siblings in same parent: EINVAL means filesystem lacks RENAME_NOREPLACE.
        assert!(unavailable_for_publish(&staging, &dest, &einval));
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
