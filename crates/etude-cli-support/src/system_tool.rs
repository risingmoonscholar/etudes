//! Resolve trusted system archive tools from fixed OS directories, never `$PATH`.
//!
//! Resolving extractors or compressors through `$PATH` would let any writable
//! `$PATH` entry substitute the executable that runs inside `unpack`'s and
//! `pack`'s safety boundary. Every tool is therefore looked up only in
//! [`TRUSTED_DIRS`] (`/usr/bin`, then `/bin`), and verified before execution to
//! be a regular executable owned by root or the current user and not writable
//! by group or other users.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

/// Trusted system directories searched in fixed order, never `$PATH`.
///
/// Checking `/usr/bin` before `/bin` matches macOS, usrmerge Linux
/// distributions (Debian, Ubuntu, Fedora), and Alpine/BusyBox systems where
/// `tar`, `gzip`, and `gunzip` live in `/bin` while Info-ZIP `unzip` installs
/// into `/usr/bin`.
pub const TRUSTED_DIRS: &[&str] = &["/usr/bin", "/bin"];

/// A system tool invoked by `unpack` or `pack`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemTool {
    Unzip,
    Tar,
    Gunzip,
    Gzip,
    Df,
}

impl SystemTool {
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Unzip => "unzip",
            Self::Tar => "tar",
            Self::Gunzip => "gunzip",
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
            Self::Gunzip | Self::Gzip => "gzip",
            Self::Df => "coreutils",
        }
    }
}

/// A verified system executable ready to pass to `std::process::Command`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTool {
    /// Path inside a trusted system directory (for example `/bin/tar`).
    ///
    /// Pass this path—not [`Self::canonical`]—to `Command::new` so BusyBox
    /// multicall symlinks (`/bin/tar -> /bin/busybox`) receive the applet name
    /// in `argv[0]`.
    pub path: PathBuf,
    /// Canonical target path when resolvable, used to detect BusyBox applets.
    pub canonical: Option<PathBuf>,
    /// True when the resolved executable is a BusyBox multicall binary.
    pub is_busybox: bool,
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
                        "{name} was not found in /usr/bin or /bin. Install the {pkg} package \
                         (for example: apk add {pkg}, apt install {pkg}, or dnf install {pkg})"
                    )
                }
                #[cfg(target_os = "macos")]
                {
                    let _ = pkg;
                    write!(
                        f,
                        "{name} was not found in /usr/bin or /bin (expected macOS system tool)"
                    )
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                {
                    write!(
                        f,
                        "{name} was not found in /usr/bin or /bin. Install the {pkg} package"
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
            Self::Incompatible { tool, path, reason } => {
                let name = tool.binary_name();
                let pkg = tool.linux_package();
                write!(
                    f,
                    "{name} at {} {reason}. Install the {pkg} package \
                     (for example: apk add {pkg}, apt install {pkg}, or dnf install {pkg})",
                    crate::shown(path)
                )
            }
        }
    }
}

impl std::error::Error for ToolError {}

/// Resolve `tool` from [`TRUSTED_DIRS`], verify ownership and permissions, and
/// reject BusyBox applets that lack flags we depend on.
pub fn resolve(tool: SystemTool) -> Result<ResolvedTool, ToolError> {
    resolve_named(tool, tool.binary_name())
}

/// Like [`resolve`], using an explicit executable basename in [`TRUSTED_DIRS`].
pub fn resolve_named(tool: SystemTool, name: &str) -> Result<ResolvedTool, ToolError> {
    let dirs: Vec<&Path> = TRUSTED_DIRS.iter().map(Path::new).collect();
    let resolved = resolve_in_dirs(tool, name, &dirs, current_euid())?;
    check_compatibility(tool, &resolved)?;
    Ok(resolved)
}

/// Resolve `name` inside `dirs` in order, checking trust against `current_uid`.
///
/// Exposed for tests so synthetic directories can exercise every ownership,
/// permission, symlink, and BusyBox check without modifying `/usr/bin`.
pub fn resolve_in_dirs(
    tool: SystemTool,
    name: &str,
    dirs: &[&Path],
    current_uid: u32,
) -> Result<ResolvedTool, ToolError> {
    let unmapped_root_uid = unmapped_host_root_uid();
    resolve_in_dirs_with_root(tool, name, dirs, current_uid, unmapped_root_uid)
}

fn resolve_in_dirs_with_root(
    tool: SystemTool,
    name: &str,
    dirs: &[&Path],
    current_uid: u32,
    unmapped_root_uid: Option<u32>,
) -> Result<ResolvedTool, ToolError> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        return Err(ToolError::InvalidName(name.to_owned()));
    }

    let trusted_owner = |uid: u32| uid == 0 || uid == current_uid || unmapped_root_uid == Some(uid);

    for dir in dirs {
        let candidate = dir.join(name);
        let lmeta = match fs::symlink_metadata(&candidate) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(source) => {
                return Err(ToolError::Unreadable {
                    path: candidate,
                    source,
                });
            }
        };

        #[cfg(unix)]
        if lmeta.file_type().is_symlink() && !trusted_owner(lmeta.uid()) {
            return Err(ToolError::Untrusted {
                path: candidate,
                reason: "symlink is not owned by root or the current user",
            });
        }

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
        {
            let mode = meta.mode();
            if mode & 0o111 == 0 {
                return Err(ToolError::Untrusted {
                    path: candidate,
                    reason: "not executable",
                });
            }
            if !trusted_owner(meta.uid()) {
                return Err(ToolError::Untrusted {
                    path: candidate,
                    reason: "not owned by root or the current user",
                });
            }
            if mode & 0o022 != 0 {
                return Err(ToolError::Untrusted {
                    path: candidate,
                    reason: "writable by group or other users",
                });
            }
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

/// On Linux inside an unprivileged user namespace that maps only the caller's
/// UID (for example `unshare --user --map-current-user --net` or Bubblewrap),
/// host UID 0 is unmapped, so `stat(2)` reports `/proc/sys/kernel/overflowuid`
/// (default `65534`) for root-owned system binaries in `/usr/bin` and `/bin`
/// (`user_namespaces(7)`, section "Unmapped user and group IDs":
/// <https://man7.org/linux/man-pages/man7/user_namespaces.7.html>).
///
/// Returns `Some(overflowuid)` ONLY when `/proc/self/uid_map` has no mapping
/// for UID 0 AND `stat("/")` itself reports that exact `overflowuid`. In a
/// normal namespace where UID 0 is mapped, returns `None`, so files owned by
/// `nobody` (`65534`) are never trusted.
#[cfg(target_os = "linux")]
fn unmapped_host_root_uid() -> Option<u32> {
    let uid_map = fs::read_to_string("/proc/self/uid_map").ok()?;
    if uid_zero_is_mapped_in_uid_map(&uid_map) {
        return None;
    }
    let overflow: u32 = fs::read_to_string("/proc/sys/kernel/overflowuid")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(65534);
    let root_uid = fs::metadata("/").ok()?.uid();
    (root_uid == overflow).then_some(overflow)
}

#[cfg(not(target_os = "linux"))]
fn unmapped_host_root_uid() -> Option<u32> {
    None
}

#[cfg(any(target_os = "linux", test))]
fn uid_zero_is_mapped_in_uid_map(uid_map: &str) -> bool {
    uid_map.lines().any(|line| {
        let mut fields = line.split_whitespace();
        let Some(inside) = fields.next().and_then(|s| s.parse::<u64>().ok()) else {
            return false;
        };
        let Some(_outside) = fields.next().and_then(|s| s.parse::<u64>().ok()) else {
            return false;
        };
        let Some(length) = fields.next().and_then(|s| s.parse::<u64>().ok()) else {
            return false;
        };
        inside == 0 && length > 0
    })
}

/// Check known BusyBox flag compatibility against primary upstream source
/// (BusyBox tag `1_36_1`, <https://github.com/mirror/busybox/tree/1_36_1>):
///
/// - `unzip` (`archival/unzip.c`, line 564: `getopt(argc, argv, "-d:lnotpqxjvK")`):
///   lacks Info-ZIP's `-Z` / `-Z1` zipinfo listing modes that `unpack` requires
///   to inspect member paths, types, permissions, and encryption before
///   extracting. Refuse immediately with a clear message naming the `unzip`
///   package.
/// - `tar` (`archival/tar.c`, lines 992-999): supports `-t`, `-x`, `-v`, `-f`,
///   `-C`, and `-z`/`-j`/`-J` when built with seamless compression support;
///   verbose timestamps use `YYYY-MM-DD HH:MM:SS` (`header_verbose_list.c`).
/// - `gzip` (`archival/gzip.c`, lines 2075, 2142-2158, 2223): supports `-n`,
///   `-6`, and `-c`, and unconditionally writes `mtime = 0` with no filename.
/// - `gunzip` (`archival/bbunzip.c`, line 379): supports `-c`.
pub fn check_compatibility(tool: SystemTool, resolved: &ResolvedTool) -> Result<(), ToolError> {
    if tool == SystemTool::Unzip && resolved.is_busybox {
        return Err(ToolError::Incompatible {
            tool,
            path: resolved.path.clone(),
            reason: "is BusyBox unzip, which lacks the -Z and -Z1 flags unpack requires to inspect archives before extraction",
        });
    }
    Ok(())
}

fn path_is_busybox(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.to_ascii_lowercase())
        .is_some_and(|lower| {
            lower == "busybox" || lower.starts_with("busybox.") || lower.starts_with("busybox-")
        })
}

#[cfg(unix)]
fn current_euid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: geteuid(2) takes no pointers and never fails.
    unsafe { geteuid() }
}

#[cfg(not(unix))]
fn current_euid() -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn searches_usr_bin_before_bin_and_ignores_path() {
        let root = fresh_dir("order");
        let first = root.join("usr_bin");
        let second = root.join("bin");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        make_exec(&second.join("tar"), 0o755);

        let uid = current_euid();
        let resolved = resolve_in_dirs(SystemTool::Tar, "tar", &[&first, &second], uid).unwrap();
        assert_eq!(resolved.path, second.join("tar"));
        assert!(!resolved.is_busybox);

        make_exec(&first.join("tar"), 0o755);
        let resolved = resolve_in_dirs(SystemTool::Tar, "tar", &[&first, &second], uid).unwrap();
        assert_eq!(resolved.path, first.join("tar"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_non_executable_group_writable_world_writable_and_wrong_owner() {
        let root = fresh_dir("trust");
        let uid = current_euid();

        let non_exec = root.join("non_exec");
        fs::create_dir(&non_exec).unwrap();
        make_exec(&non_exec.join("tar"), 0o644);
        assert!(matches!(
            resolve_in_dirs(SystemTool::Tar, "tar", &[&non_exec], uid),
            Err(ToolError::Untrusted { reason, .. }) if reason.contains("not executable")
        ));

        let group_w = root.join("group_w");
        fs::create_dir(&group_w).unwrap();
        make_exec(&group_w.join("tar"), 0o775);
        assert!(matches!(
            resolve_in_dirs(SystemTool::Tar, "tar", &[&group_w], uid),
            Err(ToolError::Untrusted { reason, .. }) if reason.contains("writable")
        ));

        let other_w = root.join("other_w");
        fs::create_dir(&other_w).unwrap();
        make_exec(&other_w.join("tar"), 0o757);
        assert!(matches!(
            resolve_in_dirs(SystemTool::Tar, "tar", &[&other_w], uid),
            Err(ToolError::Untrusted { reason, .. }) if reason.contains("writable")
        ));

        let dir_not_file = root.join("dir_not_file");
        fs::create_dir_all(dir_not_file.join("tar")).unwrap();
        assert!(matches!(
            resolve_in_dirs(SystemTool::Tar, "tar", &[&dir_not_file], uid),
            Err(ToolError::Untrusted { reason, .. }) if reason.contains("regular file")
        ));

        // Simulate a different current user when file is owned by our non-root uid.
        if uid != 0 {
            let ok_dir = root.join("wrong_owner");
            fs::create_dir(&ok_dir).unwrap();
            make_exec(&ok_dir.join("tar"), 0o755);
            let other_uid = uid.wrapping_add(1).max(1);
            assert!(matches!(
                resolve_in_dirs(SystemTool::Tar, "tar", &[&ok_dir], other_uid),
                Err(ToolError::Untrusted { reason, .. }) if reason.contains("owned")
            ));
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn busybox_symlink_keeps_applet_path_and_refuses_busybox_unzip() {
        let root = fresh_dir("busybox");
        let uid = current_euid();
        let busybox = root.join("busybox");
        make_exec(&busybox, 0o755);
        symlink(&busybox, root.join("tar")).unwrap();
        symlink(&busybox, root.join("unzip")).unwrap();
        symlink(&busybox, root.join("gzip")).unwrap();

        let tar = resolve_in_dirs(SystemTool::Tar, "tar", &[&root], uid).unwrap();
        assert_eq!(tar.path, root.join("tar"));
        assert!(tar.is_busybox);
        assert!(check_compatibility(SystemTool::Tar, &tar).is_ok());

        let gzip = resolve_in_dirs(SystemTool::Gzip, "gzip", &[&root], uid).unwrap();
        assert!(gzip.is_busybox);
        assert!(check_compatibility(SystemTool::Gzip, &gzip).is_ok());

        let unzip = resolve_in_dirs(SystemTool::Unzip, "unzip", &[&root], uid).unwrap();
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
        let err =
            resolve_in_dirs(SystemTool::Unzip, "unzip", &[&root], current_euid()).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("unzip"), "{msg}");
        assert!(msg.contains("/usr/bin or /bin"), "{msg}");
        #[cfg(target_os = "linux")]
        assert!(msg.contains("apk add unzip"), "{msg}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn uid_map_parser_distinguishes_mapped_and_unmapped_root() {
        assert!(uid_zero_is_mapped_in_uid_map(
            "         0          0 4294967295\n"
        ));
        assert!(uid_zero_is_mapped_in_uid_map("0 1000 1\n"));
        assert!(!uid_zero_is_mapped_in_uid_map(
            "      1000       1000          1\n"
        ));
        assert!(!uid_zero_is_mapped_in_uid_map(""));
    }
}
