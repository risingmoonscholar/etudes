//! Resolve trusted system archive tools from fixed OS directories, never `$PATH`,
//! and run every child with a fixed environment.
//!
//! Resolving extractors or compressors through `$PATH` would let any writable
//! `$PATH` entry substitute the executable that runs inside `unpack`'s and
//! `pack`'s safety boundary. Every tool is therefore looked up only in
//! [`TRUSTED_DIRS`] (`/usr/bin`, `/bin`, then `/run/current-system/sw/bin`),
//! verified to be a regular executable file, and started with a fixed
//! environment whose `PATH` is [`TRUSTED_PATH`] and whose locale is `LC_ALL=C`.
//!
//! Per our threat model (`docs/undo-and-journals.md`), administrators are out
//! of scope and `/usr/bin`, `/bin`, and `/run/current-system/sw/bin` are
//! administrator-controlled. We therefore do not check file owner UIDs,
//! `overflowuid`, or `/proc/self/uid_map`: ownership checks add no security
//! against an administrator, wrongly refuse mapped-root user namespaces, and
//! fail open in single-UID user namespaces.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

/// Trusted system directories searched in fixed order, never `$PATH`.
///
/// - `/usr/bin` then `/bin` covers macOS, usrmerge Linux distributions
///   (Debian, Ubuntu, Fedora), and Alpine/BusyBox systems where `gzip` lives
///   in `/bin` while Info-ZIP `unzip` and GNU `tar` install into `/usr/bin`
///   or `/bin`.
/// - `/run/current-system/sw/bin` covers NixOS, where system packages
///   (`coreutils-full`, `gnutar`, `gzip`, `bzip2`, `xz`, etc.) are linked
///   into `/run/current-system/sw/bin` rather than `/usr/bin`
///   (nixpkgs `24.11`:
///   <https://github.com/NixOS/nixpkgs/blob/24.11/nixos/modules/config/system-path.nix#L1-L38>,
///   <https://github.com/NixOS/nixpkgs/blob/24.11/nixos/modules/system/activation/top-level.nix#L29>).
pub const TRUSTED_DIRS: &[&str] = &["/usr/bin", "/bin", "/run/current-system/sw/bin"];

/// Fixed `PATH` passed to every system tool child process.
///
/// Matches [`TRUSTED_DIRS`] in order so tools that invoke helper programs via
/// `execvp(3)`—such as GNU tar 1.35 `src/system.c` `run_decompress_program`
/// executing `gzip`, `bzip2`, or `xz`
/// (<https://ftp.gnu.org/gnu/tar/tar-1.35.tar.xz>)—only ever resolve helpers
/// inside the trusted system directories.
pub const TRUSTED_PATH: &str = "/usr/bin:/bin:/run/current-system/sw/bin";

/// Option-injection and helper-selection environment variables read by the
/// system tools we invoke, verified against primary tagged sources:
/// - GNU tar 1.35 (`src/tar.c`, `src/system.c`, `src/xheader.c`,
///   `src/checkpoint.c`): `TAR_OPTIONS`, `TAPE`, `SIMPLE_BACKUP_SUFFIX`,
///   `POSIXLY_CORRECT`, `SHELL`, `TMPDIR`, `COLUMNS`.
/// - bsdtar / libarchive v3.7.7 (`tar/bsdtar.c`): `TAPE`, `COPYFILE_DISABLE`.
/// - GNU gzip 1.13 (`gzip.c`, `gunzip.in`, `dfltcc.c`): `GZIP`, `GZIP_BINDIR`,
///   `SOURCE_DATE_EPOCH`, `DFLTCC`, `DFLTCC_RIBM`, `DFLTCC_LEVEL_MASK`,
///   `DFLTCC_BLOCK_SIZE`, `DFLTCC_FIRST_FHT_BLOCK_SIZE`.
/// - bzip2 1.0.8 (`bzip2.c` lines 1828–1829): `BZIP2`, `BZIP`.
/// - xz v5.6.3 (`src/xz/args.c` lines 790–791): `XZ_DEFAULTS`, `XZ_OPT`.
/// - Info-ZIP UnZip 6.0 (`unzpriv.h` lines 1867–1871, `unzip.c` lines
///   112–115, `envargs.c` lines 62–66): `UNZIP`, `UNZIPOPT`, `ZIPINFO`,
///   `ZIPINFOOPT`.
/// - GNU coreutils v9.7 `df` (`src/df.c` lines 1722–1725): `DF_BLOCK_SIZE`,
///   `POSIXLY_CORRECT`, plus gnulib `BLOCK_SIZE` and `BLOCKSIZE`.
///
/// [`apply_fixed_env`] removes every inherited variable and explicitly removes
/// these names as well, leaving only `PATH` and `LC_ALL=C`.
pub const CLEARED_TOOL_ENV_VARS: &[&str] = &[
    "TAR_OPTIONS",
    "TAPE",
    "SIMPLE_BACKUP_SUFFIX",
    "POSIXLY_CORRECT",
    "SHELL",
    "TMPDIR",
    "COLUMNS",
    "COPYFILE_DISABLE",
    "GZIP",
    "GZIP_BINDIR",
    "SOURCE_DATE_EPOCH",
    "DFLTCC",
    "DFLTCC_RIBM",
    "DFLTCC_LEVEL_MASK",
    "DFLTCC_BLOCK_SIZE",
    "DFLTCC_FIRST_FHT_BLOCK_SIZE",
    "BZIP",
    "BZIP2",
    "XZ_OPT",
    "XZ_DEFAULTS",
    "UNZIP",
    "UNZIPOPT",
    "ZIPINFO",
    "ZIPINFOOPT",
    "DF_BLOCK_SIZE",
    "BLOCK_SIZE",
    "BLOCKSIZE",
];

/// A system tool invoked by `unpack` or `pack`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemTool {
    Unzip,
    Tar,
    Gzip,
    Df,
}

impl SystemTool {
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Unzip => "unzip",
            Self::Tar => "tar",
            Self::Gzip => "gzip",
            Self::Df => "df",
        }
    }

    /// The Linux package name to suggest when this tool is absent or
    /// incompatible.
    pub const fn linux_package(self) -> &'static str {
        match self {
            Self::Unzip => "unzip",
            Self::Tar => "tar",
            Self::Gzip => "gzip",
            Self::Df => "coreutils",
        }
    }
}

/// A verified system executable ready to build a `std::process::Command`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTool {
    /// Path inside a trusted system directory (for example `/bin/gzip`).
    ///
    /// Pass this path—not [`Self::canonical`]—to `Command::new` so BusyBox
    /// multicall symlinks (`/bin/gzip -> /bin/busybox`) receive the applet
    /// name in `argv[0]`.
    pub path: PathBuf,
    /// Canonical target path when resolvable, used to detect BusyBox applets.
    pub canonical: Option<PathBuf>,
    /// True when the resolved executable is a BusyBox multicall binary.
    pub is_busybox: bool,
}

impl ResolvedTool {
    /// Build a `Command` for this resolved executable with the fixed child
    /// environment from [`apply_fixed_env`].
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.path);
        apply_fixed_env(&mut command);
        command
    }
}

/// Replace a child command's environment with a fixed allowlist: `PATH` set to
/// [`TRUSTED_PATH`] and `LC_ALL=C`.
///
/// Clearing every inherited variable prevents option injection (`TAR_OPTIONS`,
/// `GZIP`, `BZIP`, `BZIP2`, `XZ_OPT`, `XZ_DEFAULTS`, `UNZIP`, `UNZIPOPT`,
/// `ZIPINFO`, `ZIPINFOOPT`, etc.), untrusted helper lookup via `$PATH`, and
/// leaking caller variables such as `ETUDE_JOURNAL_KEY` to external tools.
///
/// `LC_ALL=C` is kept because `unpack` parses ASCII 3-letter month names from
/// bsdtar (`Jan  1  2024`), English `strerror(ENOSPC)` / disk-full /
/// unsupported-option diagnostics, and POSIX `df -Pk` numeric columns.
///
/// Each variable is removed by name rather than via `env_clear()` because the
/// repository's test-key check (`scripts/check-test-keys.py`) reserves
/// `env_clear()` for keychain-fenced runs of this project's own tools.
pub fn apply_fixed_env(command: &mut Command) {
    for (name, _) in std::env::vars_os() {
        command.env_remove(name);
    }
    for name in CLEARED_TOOL_ENV_VARS {
        command.env_remove(name);
    }
    command.env("PATH", TRUSTED_PATH);
    command.env("LC_ALL", "C");
}

#[derive(Debug)]
pub enum ToolError {
    InvalidName(String),
    Missing {
        tool: SystemTool,
        name: String,
    },
    Untrusted {
        path: PathBuf,
        reason: &'static str,
    },
    Unreadable {
        path: PathBuf,
        source: io::Error,
    },
    Incompatible {
        tool: SystemTool,
        path: PathBuf,
        reason: &'static str,
    },
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(name) => {
                write!(f, "invalid system tool name {}", crate::shown_text(name))
            }
            Self::Missing { tool, name } => {
                let pkg = tool.linux_package();
                #[cfg(target_os = "linux")]
                {
                    write!(
                        f,
                        "{name} was not found in /usr/bin, /bin, or /run/current-system/sw/bin. \
                         Install the {pkg} package (for example: apk add {pkg}, apt install {pkg}, \
                         or dnf install {pkg})"
                    )
                }
                #[cfg(target_os = "macos")]
                {
                    let _ = pkg;
                    write!(
                        f,
                        "{name} was not found in /usr/bin, /bin, or /run/current-system/sw/bin \
                         (expected macOS system tool)"
                    )
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                {
                    write!(
                        f,
                        "{name} was not found in /usr/bin, /bin, or /run/current-system/sw/bin. \
                         Install the {pkg} package"
                    )
                }
            }
            Self::Untrusted { path, reason } => write!(
                f,
                "refused untrusted system tool {}: {reason}",
                crate::shown(path)
            ),
            Self::Unreadable { path, source } => write!(
                f,
                "could not inspect system tool {}: {}",
                crate::shown(path),
                crate::plain_io_error(source)
            ),
            Self::Incompatible { tool, path, reason } => match tool {
                SystemTool::Tar => write!(
                    f,
                    "tar at {} {reason}. unpack needs GNU tar or bsdtar: install it with \
                     `apk add tar` (Alpine), `apt install tar` (Debian/Ubuntu), or \
                     `dnf install tar` (Fedora/RHEL)",
                    crate::shown(path)
                ),
                other => {
                    let name = other.binary_name();
                    let pkg = other.linux_package();
                    write!(
                        f,
                        "{name} at {} {reason}. Install the {pkg} package \
                         (for example: apk add {pkg}, apt install {pkg}, or dnf install {pkg})",
                        crate::shown(path)
                    )
                }
            },
        }
    }
}

impl std::error::Error for ToolError {}

/// Resolve `tool` from [`TRUSTED_DIRS`], verify it is a regular executable
/// file, and reject incompatible BusyBox applets.
pub fn resolve(tool: SystemTool) -> Result<ResolvedTool, ToolError> {
    resolve_named(tool, tool.binary_name())
}

/// Like [`resolve`], using an explicit executable basename in [`TRUSTED_DIRS`].
pub fn resolve_named(tool: SystemTool, name: &str) -> Result<ResolvedTool, ToolError> {
    let dirs: Vec<&Path> = TRUSTED_DIRS.iter().map(Path::new).collect();
    let resolved = resolve_in_dirs(tool, name, &dirs)?;
    check_compatibility(tool, &resolved)?;
    Ok(resolved)
}

/// Resolve `name` inside `dirs` in order, checking only that the resolved
/// entry is a regular executable file.
///
/// Per `docs/undo-and-journals.md`, administrators are outside our threat
/// model and the trusted system directories are administrator-controlled, so
/// owner UID and write-bit checks are intentionally omitted.
///
/// Exposed for tests so synthetic directories can exercise lookup order,
/// regular-executable checks, symlinks, and BusyBox refusals without touching
/// `/usr/bin`.
pub fn resolve_in_dirs(
    tool: SystemTool,
    name: &str,
    dirs: &[&Path],
) -> Result<ResolvedTool, ToolError> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        return Err(ToolError::InvalidName(name.to_owned()));
    }

    for dir in dirs {
        let candidate = dir.join(name);
        let meta = match fs::metadata(&candidate) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(source) => {
                return Err(ToolError::Unreadable {
                    path: candidate,
                    source,
                });
            }
        };

        if !meta.is_file() {
            return Err(ToolError::Untrusted {
                path: candidate,
                reason: "not a regular file",
            });
        }

        #[cfg(unix)]
        if meta.mode() & 0o111 == 0 {
            return Err(ToolError::Untrusted {
                path: candidate,
                reason: "not executable",
            });
        }

        let canonical = fs::canonicalize(&candidate).ok();
        let is_busybox = canonical.as_deref().is_some_and(path_is_busybox);

        return Ok(ResolvedTool {
            path: candidate,
            canonical,
            is_busybox,
        });
    }

    Err(ToolError::Missing {
        tool,
        name: name.to_owned(),
    })
}

/// Check known BusyBox compatibility against primary upstream source
/// (BusyBox tag `1_36_1`, <https://github.com/mirror/busybox/tree/1_36_1>):
///
/// - `unzip` (`archival/unzip.c`, line 564: `getopt(argc, argv, "-d:lnotpqxjvK")`):
///   lacks Info-ZIP's `-Z` / `-Z1` zipinfo listing modes that `unpack` requires
///   to inspect member paths, types, permissions, and encryption before
///   extracting. Refuse immediately.
/// - `tar` (`archival/libarchive/header_verbose_list.c`, lines 32–43;
///   `archival/libarchive/get_header_tar.c`, lines 457–458): prints archive
///   `uname`/`gname` raw in `-tv` (allowing newline injection to forge a
///   regular-file listing row and hide a symlink, hardlink, or setgid member)
///   with no `--numeric-owner` support, and does not strip leading `/` or `..`
///   from hardlink targets during extraction (`//TODO: do the same for
///   file_header->link_target?`). Refuse BusyBox `tar`; `pack` writes its own
///   deterministic ustar/PAX stream in Rust and never invokes external `tar`.
/// - `gzip` (`archival/gzip.c`, lines 2075, 2142–2158, 2223;
///   `archival/bbunzip.c`): supports `-n -6 -c` (writing `mtime = 0` with no
///   filename) for `pack`, supports `-d -c` for `unpack` `.gz`, and calls no
///   `getenv`. Safe to keep.
pub fn check_compatibility(tool: SystemTool, resolved: &ResolvedTool) -> Result<(), ToolError> {
    if !resolved.is_busybox {
        return Ok(());
    }
    match tool {
        SystemTool::Unzip => Err(ToolError::Incompatible {
            tool,
            path: resolved.path.clone(),
            reason: "is BusyBox unzip, which lacks the -Z and -Z1 flags unpack requires to inspect archives before extraction",
        }),
        SystemTool::Tar => Err(ToolError::Incompatible {
            tool,
            path: resolved.path.clone(),
            reason: "is BusyBox tar, whose -tv listing prints owner names raw and cannot safely inspect tar archives",
        }),
        SystemTool::Gzip | SystemTool::Df => Ok(()),
    }
}

fn path_is_busybox(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.to_ascii_lowercase())
        .is_some_and(|lower| {
            lower == "busybox" || lower.starts_with("busybox.") || lower.starts_with("busybox-")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn fresh_dir(tag: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "etude-system-tool-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_exec(path: &Path, mode: u32) {
        fs::write(path, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn searches_trusted_dirs_in_order_and_includes_nixos_sw_bin() {
        assert_eq!(
            TRUSTED_DIRS,
            &["/usr/bin", "/bin", "/run/current-system/sw/bin"]
        );
        assert_eq!(TRUSTED_PATH, TRUSTED_DIRS.join(":"));

        let root = fresh_dir("order");
        let first = root.join("usr_bin");
        let second = root.join("bin");
        let third = root.join("nixos_sw_bin");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::create_dir_all(&third).unwrap();
        make_exec(&third.join("tar"), 0o755);

        let resolved = resolve_in_dirs(SystemTool::Tar, "tar", &[&first, &second, &third]).unwrap();
        assert_eq!(resolved.path, third.join("tar"));
        assert!(!resolved.is_busybox);

        make_exec(&second.join("tar"), 0o755);
        let resolved = resolve_in_dirs(SystemTool::Tar, "tar", &[&first, &second, &third]).unwrap();
        assert_eq!(resolved.path, second.join("tar"));

        make_exec(&first.join("tar"), 0o755);
        let resolved = resolve_in_dirs(SystemTool::Tar, "tar", &[&first, &second, &third]).unwrap();
        assert_eq!(resolved.path, first.join("tar"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_non_executable_and_non_regular_files() {
        let root = fresh_dir("exec");

        let non_exec = root.join("non_exec");
        fs::create_dir(&non_exec).unwrap();
        make_exec(&non_exec.join("tar"), 0o644);
        assert!(matches!(
            resolve_in_dirs(SystemTool::Tar, "tar", &[&non_exec]),
            Err(ToolError::Untrusted { reason, .. }) if reason.contains("not executable")
        ));

        let dir_not_file = root.join("dir_not_file");
        fs::create_dir_all(dir_not_file.join("tar")).unwrap();
        assert!(matches!(
            resolve_in_dirs(SystemTool::Tar, "tar", &[&dir_not_file]),
            Err(ToolError::Untrusted { reason, .. }) if reason.contains("regular file")
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn busybox_refuses_unzip_and_tar_and_allows_gzip() {
        let root = fresh_dir("busybox");
        let busybox = root.join("busybox");
        make_exec(&busybox, 0o755);
        symlink(&busybox, root.join("tar")).unwrap();
        symlink(&busybox, root.join("unzip")).unwrap();
        symlink(&busybox, root.join("gzip")).unwrap();

        let tar = resolve_in_dirs(SystemTool::Tar, "tar", &[&root]).unwrap();
        assert_eq!(tar.path, root.join("tar"));
        assert!(tar.is_busybox);
        let tar_err = check_compatibility(SystemTool::Tar, &tar).unwrap_err();
        let tar_msg = tar_err.to_string();
        assert!(
            tar_msg.contains("unpack needs GNU tar or bsdtar: install it with `apk add tar`"),
            "{tar_msg}"
        );
        assert!(tar_msg.contains("apt install tar"), "{tar_msg}");
        assert!(tar_msg.contains("dnf install tar"), "{tar_msg}");

        let gzip = resolve_in_dirs(SystemTool::Gzip, "gzip", &[&root]).unwrap();
        assert!(gzip.is_busybox);
        assert!(check_compatibility(SystemTool::Gzip, &gzip).is_ok());

        let unzip = resolve_in_dirs(SystemTool::Unzip, "unzip", &[&root]).unwrap();
        assert!(unzip.is_busybox);
        let err = check_compatibility(SystemTool::Unzip, &unzip).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("BusyBox unzip"), "{msg}");
        assert!(msg.contains("-Z"), "{msg}");
        assert!(msg.contains("unzip"), "{msg}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_tool_reports_clear_message() {
        let root = fresh_dir("missing");
        let err = resolve_in_dirs(SystemTool::Unzip, "unzip", &[&root]).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("unzip"), "{msg}");
        assert!(
            msg.contains("/usr/bin, /bin, or /run/current-system/sw/bin"),
            "{msg}"
        );
        #[cfg(target_os = "linux")]
        assert!(msg.contains("apk add unzip"), "{msg}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fixed_env_sets_trusted_path_lc_all_and_clears_tool_options() {
        let root = fresh_dir("env");
        let bin = root.join("tar");
        make_exec(&bin, 0o755);
        let resolved = resolve_in_dirs(SystemTool::Tar, "tar", &[&root]).unwrap();
        let cmd = resolved.command();
        let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.get_envs().collect();
        assert!(envs.contains(&(OsStr::new("PATH"), Some(OsStr::new(TRUSTED_PATH)))));
        assert!(envs.contains(&(OsStr::new("LC_ALL"), Some(OsStr::new("C")))));
        for var in [
            "TAR_OPTIONS",
            "GZIP",
            "GZIP_BINDIR",
            "BZIP",
            "BZIP2",
            "XZ_OPT",
            "XZ_DEFAULTS",
            "UNZIP",
            "UNZIPOPT",
            "ZIPINFO",
            "ZIPINFOOPT",
        ] {
            assert!(
                envs.contains(&(OsStr::new(var), None)),
                "expected {var} to be explicitly cleared"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }
}
