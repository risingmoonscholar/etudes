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

/// EINVAL includes filesystems that cannot honor NOREPLACE, e.g. NFS and
/// older FUSE servers. ENOSYS covers older kernels. A fallback must itself
/// refuse collisions, since EINVAL can have other causes.
/// https://man7.org/linux/man-pages/man2/rename.2.html
/// https://github.com/torvalds/linux/blob/v6.14/fs/nfs/dir.c
/// https://github.com/torvalds/linux/blob/v6.14/fs/fuse/dir.c
pub fn unavailable(error: &io::Error) -> bool {
    // https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/errno.h
    error.kind() == io::ErrorKind::InvalidInput
        || error.kind() == io::ErrorKind::Unsupported
        || error.raw_os_error() == Some(38) // ENOSYS on x86-64 and arm64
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
