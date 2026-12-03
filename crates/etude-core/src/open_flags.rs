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
//! Source: https://github.com/torvalds/linux/tree/master/include/uapi/asm-generic/fcntl.h
//! and the arch headers above. The test below opens a real symlink on
//! whichever machine runs it, so CI on each CPU checks the number.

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

/// Pin the Linux inode without opening it for I/O.
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/fcntl.h
#[cfg(target_os = "linux")]
pub(crate) const O_PATH: i32 = 0o10000000;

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

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;
    use std::os::unix::fs::OpenOptionsExt;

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
}
