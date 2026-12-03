//! Open flags the tools pass to `open(2)` by number, one copy for the workspace.
//!
//! This crate has no dependencies, so there is no `libc` to read them from,
//! and every number here is taken from the kernel or SDK header, cited, not
//! remembered. Linux gives these flags different numbers on different CPUs:
//!
//! - include/uapi/asm-generic/fcntl.h: O_NONBLOCK (1 << 11), O_NOFOLLOW (1 << 17).
//!   x86, riscv, loongarch and s390 have no fcntl.h of their own and use it
//!   (include/uapi/asm-generic/Kbuild: `mandatory-y += fcntl.h`).
//! - arch/{arm64,arm,powerpc}/include/uapi/asm/fcntl.h: O_NOFOLLOW (1 << 15),
//!   then include asm-generic for O_NONBLOCK. On these, 1 << 17 is O_LARGEFILE
//!   (arm64, arm) or a different flag, so the x86 number silently turns the
//!   symlink guard off. Several sites once kept their own x86 copy; all of
//!   them read from here now.
//! - mips, sparc, alpha and parisc number O_NONBLOCK or O_NOFOLLOW differently
//!   again. Nobody has checked them for these tools, so they do not build.
//!
//! Source: https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/fcntl.h
//! and the arch headers above. The test below opens a real symlink on
//! whichever machine runs it, so CI on each CPU checks the number.

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
compile_error!(
    "open_flags: only macOS and Linux numbers are checked; read this system's sys/fcntl.h and sys/errno.h and add them"
);

#[cfg(all(
    target_os = "linux",
    not(any(
        target_arch = "x86",
        target_arch = "x86_64",
        target_arch = "riscv64",
        target_arch = "loongarch64",
        target_arch = "s390x",
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "powerpc",
        target_arch = "powerpc64",
    ))
))]
compile_error!(
    "open_flags: O_NOFOLLOW and O_NONBLOCK are not checked for this CPU; read its arch/*/include/uapi/asm/fcntl.h and add it"
);

// F_SETFD, F_GETFD and FD_CLOEXEC agree on both systems.
// https://github.com/apple-oss-distributions/xnu/blob/xnu-11417.101.15/bsd/sys/fcntl.h
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/fcntl.h
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub const F_SETFD: i32 = 2;

// https://github.com/apple-oss-distributions/xnu/blob/xnu-11417.101.15/bsd/sys/fcntl.h
#[cfg(target_os = "macos")]
pub const F_DUPFD_CLOEXEC: i32 = 67;
// F_LINUX_SPECIFIC_BASE + 6. The generic header above defines the base.
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/fcntl.h
#[cfg(target_os = "linux")]
pub const F_DUPFD_CLOEXEC: i32 = 1024 + 6;

/// Do not follow a symlink in the last part of the path: the open fails with ELOOP.
#[cfg(target_os = "macos")]
pub const O_NOFOLLOW: i32 = 0x0100; // Darwin SDK sys/fcntl.h
#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    )
))]
pub const O_NOFOLLOW: i32 = 1 << 15;
#[cfg(all(
    target_os = "linux",
    not(any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    ))
))]
pub const O_NOFOLLOW: i32 = 1 << 17;

/// Require the opened path to be a directory (fails with `ENOTDIR` otherwise).
// Darwin SDK sys/fcntl.h: `#define O_DIRECTORY 0x00100000`
#[cfg(target_os = "macos")]
pub(crate) const O_DIRECTORY: i32 = 0x0010_0000;

// O_DIRECTORY is also architecture-specific on Linux. ARM and PowerPC override
// the generic definition, while inheriting O_NOATIME and __O_TMPFILE.
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/fcntl.h
// https://github.com/torvalds/linux/blob/v6.14/arch/arm64/include/uapi/asm/fcntl.h
// https://github.com/torvalds/linux/blob/v6.14/arch/arm/include/uapi/asm/fcntl.h
// https://github.com/torvalds/linux/blob/v6.14/arch/powerpc/include/uapi/asm/fcntl.h
#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    )
))]
pub(crate) const O_DIRECTORY: i32 = 0o40000;
#[cfg(all(
    target_os = "linux",
    not(any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    ))
))]
pub(crate) const O_DIRECTORY: i32 = 0o200000;

#[cfg(target_os = "linux")]
pub(crate) const O_NOATIME: i32 = 0o1000000;
#[cfg(target_os = "linux")]
pub(crate) const O_TMPFILE: i32 = 0o20000000 | O_DIRECTORY;

/// Pin the Linux inode without opening it for I/O.
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/fcntl.h
#[cfg(target_os = "linux")]
pub(crate) const O_PATH: i32 = 0o10000000;

/// Set close-on-exec atomically on open.
// Darwin SDK sys/fcntl.h: `#define O_CLOEXEC 0x01000000`
#[cfg(target_os = "macos")]
pub(crate) const O_CLOEXEC: i32 = 0x0100_0000;
/// Same value (`0o02000000`) across Linux asm-generic and arch/{arm64,arm,powerpc}.
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/fcntl.h
#[cfg(target_os = "linux")]
pub(crate) const O_CLOEXEC: i32 = 0o02000000;

/// Do not wait on a FIFO swapped in for the file.
#[cfg(target_os = "macos")]
pub const O_NONBLOCK: i32 = 0x0004; // Darwin SDK sys/fcntl.h
#[cfg(target_os = "linux")]
pub const O_NONBLOCK: i32 = 1 << 11; // asm-generic, on every CPU allowed above

/// The usual pair: never through a link, never blocked on a FIFO.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub const NOFOLLOW_NONBLOCK: i32 = O_NOFOLLOW | O_NONBLOCK;

/// errno for "the last part of the path is a symlink and O_NOFOLLOW was given"
/// (open(2)). Darwin SDK sys/errno.h; Linux include/uapi/asm-generic/errno.h,
/// which every CPU allowed above uses.
#[cfg(target_os = "macos")]
pub const ELOOP: i32 = 62;
#[cfg(target_os = "linux")]
pub const ELOOP: i32 = 40;

/// Open `path` with `O_PATH | flags | O_CLOEXEC`, by calling openat(2) itself.
///
/// Not through `std::fs::OpenOptions::custom_flags`. The standard library
/// passes custom flags as `custom_flags & !libc::O_ACCMODE`
/// (https://github.com/rust-lang/rust/blob/1.93.0/library/std/src/sys/fs/unix.rs),
/// and musl defines `O_ACCMODE` as `(03|O_SEARCH)` with `O_SEARCH` equal to
/// `O_PATH` (https://git.musl-libc.org/cgit/musl/tree/include/fcntl.h?h=v1.2.5).
/// glibc's `O_ACCMODE` is 3. So a musl build silently dropped `O_PATH` and
/// opened for reading instead: a search-only folder and a mode 000 file were
/// refused with EACCES, and a FIFO could block. openat(2) passes the flags
/// through (musl src/fcntl/openat.c adds only O_LARGEFILE).
#[cfg(target_os = "linux")]
pub(crate) fn open_path(path: &std::path::Path, flags: i32) -> std::io::Result<std::fs::File> {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    // include/uapi/linux/fcntl.h: #define AT_FDCWD -100
    const AT_FDCWD: i32 = -100;
    unsafe extern "C" {
        fn openat(dirfd: i32, path: *const core::ffi::c_char, flags: i32, ...) -> i32;
    }
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: a NUL-terminated path; O_CREAT is never set, so no mode is read.
    let fd = unsafe { openat(AT_FDCWD, name.as_ptr(), O_PATH | flags | O_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: openat returned a fresh descriptor that nothing else owns.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;
    use std::os::unix::fs::OpenOptionsExt;

    #[test]
    fn duplicate_at_minimum_sets_close_on_exec() {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

        unsafe extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        const F_GETFD: i32 = 1;
        const FD_CLOEXEC: i32 = 1;
        let file = std::fs::File::open("/dev/null").unwrap();
        let minimum = file.as_raw_fd() + 1;
        // SAFETY: file is open, and a successful duplication returns a new fd.
        let raw = unsafe { fcntl(file.as_raw_fd(), F_DUPFD_CLOEXEC, minimum) };
        assert!(raw >= minimum, "duplicate {raw}, requested {minimum}");
        let duplicate = unsafe { OwnedFd::from_raw_fd(raw) };
        // SAFETY: F_GETFD takes no third argument and duplicate is open.
        let flags = unsafe { fcntl(duplicate.as_raw_fd(), F_GETFD) };
        assert!(flags >= 0);
        assert_eq!(flags & FD_CLOEXEC, FD_CLOEXEC);
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("etude-open-flags-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // The number is only right if the kernel running this says so: open a
    // real symlink and expect ELOOP. With the x86 number on ARM this opens
    // the target and fails.
    // O_NONBLOCK, checked the same way: opening a FIFO for writing with no
    // reader blocks without it, and with it fails at once with ENXIO
    // (open(2), https://man7.org/linux/man-pages/man2/open.2.html; macOS
    // open(2) says the same). ENXIO is 6 in include/uapi/asm-generic/errno-base.h
    // and in the Darwin SDK's sys/errno.h. A wrong number would hang, so the
    // open runs on a thread and the test gives up after a few seconds.
    #[test]
    fn o_nonblock_does_not_wait_for_a_fifo_on_this_machine() {
        const ENXIO: i32 = 6;
        let dir = scratch("fifo");
        let fifo = dir.join("fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo runs");
        assert!(status.success(), "mkfifo failed");
        let (tx, rx) = std::sync::mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let opened = std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(O_NONBLOCK)
                .open(&path);
            let _ = tx.send(opened.map(|_| ()).map_err(|e| e.raw_os_error()));
        });
        let result = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("O_NONBLOCK is wrong on this machine: opening a FIFO blocked");
        assert_eq!(
            result,
            Err(Some(ENXIO)),
            "a FIFO with no reader must refuse a non-blocking writer"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn o_nofollow_refuses_a_symlink_on_this_machine() {
        let dir = scratch("link");
        std::fs::write(dir.join("target"), b"x").unwrap();
        std::os::unix::fs::symlink(dir.join("target"), dir.join("link")).unwrap();
        for flags in [O_NOFOLLOW, NOFOLLOW_NONBLOCK] {
            let opened = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(flags)
                .open(dir.join("link"));
            match opened {
                Ok(_) => panic!("flags {flags:#o} followed a symlink"),
                Err(e) => assert_eq!(e.raw_os_error(), Some(ELOOP), "flags {flags:#o}: {e}"),
            }
        }
        let plain = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(NOFOLLOW_NONBLOCK)
            .open(dir.join("target"));
        assert!(plain.is_ok(), "a regular file must still open: {plain:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn o_directory_refuses_a_regular_file_on_this_machine() {
        // ENOTDIR is 20 in include/uapi/asm-generic/errno-base.h.
        const ENOTDIR: i32 = 20;
        let dir = scratch("dir");
        let file = dir.join("regular");
        std::fs::write(&file, b"x").unwrap();
        match open_path(&file, O_DIRECTORY) {
            Ok(_) => panic!("O_DIRECTORY ({O_DIRECTORY:#o}) opened a regular file"),
            Err(e) => assert_eq!(e.raw_os_error(), Some(ENOTDIR), "{e}"),
        }
        let dir_opened = open_path(&dir, O_DIRECTORY);
        assert!(
            dir_opened.is_ok(),
            "O_PATH | O_DIRECTORY must open a directory: {dir_opened:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// O_PATH opens what reading cannot: a search-only folder, a mode 000
    /// file and a FIFO with no writer, without blocking. A musl build that
    /// went through std's custom_flags lost O_PATH and failed all three.
    #[cfg(target_os = "linux")]
    #[test]
    fn o_path_reaches_what_reading_cannot_on_this_machine() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("o-path");
        let search_only = dir.join("search-only");
        std::fs::create_dir(&search_only).unwrap();
        std::fs::set_permissions(&search_only, std::fs::Permissions::from_mode(0o300)).unwrap();
        let unreadable = dir.join("unreadable");
        std::fs::write(&unreadable, b"x").unwrap();
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
        let fifo = dir.join("fifo");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo runs");
        assert!(made.success(), "mkfifo failed");
        let folder = open_path(&search_only, O_DIRECTORY | O_NOFOLLOW);
        let file = open_path(&unreadable, O_NOFOLLOW);
        let (tx, rx) = std::sync::mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let _ = tx.send(open_path(&path, O_NOFOLLOW).map(|_| ()));
        });
        let piped = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("opening a FIFO with O_PATH blocked: O_PATH was not passed");
        std::fs::set_permissions(&search_only, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(folder.is_ok(), "a search-only folder: {folder:?}");
        assert!(file.is_ok(), "a mode 000 file: {file:?}");
        assert!(piped.is_ok(), "a FIFO: {piped:?}");
    }
}
