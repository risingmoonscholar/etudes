//! Resolve trusted system archive and `df` tools from fixed OS directories,
//! never `$PATH`, and run every archive and `df` child with a fixed environment.
//!
//! Resolving extractors or compressors through `$PATH` would let any writable
//! `$PATH` entry substitute the executable that runs inside `unpack`'s and
//! `pack`'s safety boundary. Every archive and `df` tool is therefore looked up
//! only in [`TRUSTED_DIRS`] (`/usr/bin`, `/bin`, then `/run/current-system/sw/bin`),
//! verified to be a regular executable file, and started with a fixed
//! environment (`env_clear()`, then `PATH` set to [`TRUSTED_PATH`] and
//! `LC_ALL=C`). On macOS, `/usr/bin/security` (invoked by `etude-keep` for the
//! login keychain unless `--no-journal`, `ETUDE_JOURNAL_KEY`, or `journal.key`
//! is used) is the sole exception and inherits the caller's environment.
//!
//! Per our threat model (`docs/undo-and-journals.md`), administrators are out
//! of scope and `/usr/bin`, `/bin`, and `/run/current-system/sw/bin` are
//! administrator-controlled. We therefore do not check file owner UIDs,
//! `overflowuid`, or `/proc/self/uid_map`: ownership checks add no security
//! against an administrator, wrongly refuse mapped-root user namespaces, and
//! fail open in single-UID user namespaces.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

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

/// Fixed `PATH` passed to every archive and `df` child process.
///
/// Matches [`TRUSTED_DIRS`] in order so tools that invoke helper programs via
/// `execvp(3)`—such as GNU tar 1.35 `src/system.c` `run_decompress_program`
/// executing `gzip`, `bzip2`, or `xz`
/// (<https://ftp.gnu.org/gnu/tar/tar-1.35.tar.xz>)—only ever resolve helpers
/// inside the trusted system directories.
pub const TRUSTED_PATH: &str = "/usr/bin:/bin:/run/current-system/sw/bin";

/// A system tool invoked by `unpack` or `pack`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemTool {
    Unzip,
    Tar,
    Gzip,
    Bzip2,
    Xz,
    Df,
}

impl SystemTool {
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Unzip => "unzip",
            Self::Tar => "tar",
            Self::Gzip => "gzip",
            Self::Bzip2 => "bzip2",
            Self::Xz => "xz",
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
            Self::Bzip2 => "bzip2",
            Self::Xz => "xz",
            Self::Df => "coreutils",
        }
    }

    /// Distro-specific Linux install hint for this tool.
    pub const fn linux_install_hint(self) -> &'static str {
        match self {
            Self::Unzip => "apk add unzip, apt install unzip, or dnf install unzip",
            Self::Tar => "apk add tar, apt install tar, or dnf install tar",
            Self::Gzip => "apk add gzip, apt install gzip, or dnf install gzip",
            Self::Bzip2 => "apk add bzip2, apt install bzip2, or dnf install bzip2",
            Self::Xz => "apk add xz, apt install xz-utils, or dnf install xz",
            Self::Df => "apk add coreutils, apt install coreutils, or dnf install coreutils",
        }
    }
}

/// Accepted `tar` implementations identified by running `tar --version` in the
/// fixed child environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TarFlavor {
    /// GNU tar (`tar (GNU tar) <version>`).
    Gnu,
    /// libarchive bsdtar (`bsdtar <version> - libarchive <details>`).
    Bsd,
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
    /// Canonical target path when resolvable.
    pub canonical: Option<PathBuf>,
    /// True when the canonical path basename names a BusyBox multicall binary.
    ///
    /// BusyBox installed via hardlinks (`applets/install.sh` `--hardlinks`,
    /// lines 29 and 109–134 in tag `1_36_1`) keeps the applet's own path as
    /// its canonical path, so both `tar` and `unzip` are validated by version
    /// output allowlists (`tar --version` and `unzip -v`) rather than relying
    /// on this flag.
    pub is_busybox: bool,
    /// Identified `tar` implementation once checked by [`check_compatibility`]
    /// or [`resolve`]; `None` for non-`tar` tools or unchecked `resolve_in_dirs`
    /// results.
    pub tar_flavor: Option<TarFlavor>,
    /// True when `unzip -v` lists `UNICODE_SUPPORT`, set by
    /// [`check_compatibility`]. Such a build takes `-UU`; see
    /// [`ResolvedTool::unzip_name_args`].
    pub unzip_unicode: bool,
}

impl ResolvedTool {
    /// Build a `Command` for this resolved executable with the fixed child
    /// environment from [`apply_fixed_env`].
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.path);
        apply_fixed_env(&mut command);
        command
    }

    /// Options that make `unzip` and `unzip -Z` use each member's stored name
    /// bytes: `-UU` for a build with `UNICODE_SUPPORT`, nothing otherwise.
    ///
    /// Info-ZIP UnZip 6.0 with `UNICODE_SUPPORT`, as Debian and Ubuntu build
    /// it, takes the name of a member marked UTF-8 (flag bit 11) from its
    /// UTF-8 form and, when the locale's codeset is not UTF-8, converts it to
    /// the locale's character set (`fileio.c` lines 2337-2380 in Ubuntu's
    /// 6.0-29ubuntu1). In `C` that writes `café.txt` as `caf#U00e9.txt`, and
    /// `unzip -Z` lists it the same way, so the audit agrees with the wrong
    /// name. `-UU` turns the Unicode handling off (`U_flag` 2: "ignore any
    /// Unicode fields" in `unzip -h`; accepted in ZipInfo mode at `zipinfo.c`
    /// line 612), so the stored bytes are used, as they are for a member not
    /// marked UTF-8.
    ///
    /// Running in `C.UTF-8` instead is wrong on Ubuntu 22.04 and 24.04: their
    /// iconv patch maps a UTF-8 codeset to CP866 for names from DOS, OS/2 and
    /// NTFS hosts (`unix/unix.c` `dos_charset_map` in 6.0-28ubuntu4.1), so
    /// `café.txt` from Windows became `caf├й.txt` (22.04 ships 6.0-26ubuntu3.2
    /// with the same mapping). Measured under `C` with `-UU`: Ubuntu 22.04,
    /// 24.04 and 26.04 gave the stored bytes for Unix, DOS and NTFS hosts.
    /// Debian 13 and Alpine 3.22 still map DOS and OS/2 names through their
    /// own code-page tables, so a DOS member marked UTF-8 with an extra field
    /// is written `caf+\xae.txt` instead of `caf#U00e9.txt`. Fedora 45 lists
    /// every non-ASCII byte as `?` with or without it. In every case the
    /// listing and the extracted tree agreed.
    ///
    /// `-UU` also ignores a UTF-8 name carried only in an Info-ZIP Unicode
    /// Path extra field (0x7075; APPNOTE 4.6.9): the member keeps its standard
    /// name, as it does with macOS `unzip`, which is built without
    /// `UNICODE_SUPPORT` and has no `-U`.
    pub fn unzip_name_args(&self) -> &'static [&'static str] {
        if self.unzip_unicode { &["-UU"] } else { &[] }
    }
}

/// Replace a child command's environment with a fixed allowlist: `env_clear()`,
/// then `PATH` set to [`TRUSTED_PATH`] and `LC_ALL=C`.
///
/// Clearing the child environment guarantees that only `PATH` and `LC_ALL` are
/// passed, preventing option injection, untrusted helper lookup via `$PATH`,
/// and leaking caller variables such as `ETUDE_JOURNAL_KEY` to external tools.
/// Primary-source option/helper variables eliminated by `env_clear()`:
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
/// `LC_ALL=C` is kept because `unpack` parses ASCII 3-letter month names from
/// bsdtar (`Jan  1  2024`), decodes C-locale tar listing escapes, matches
/// English `strerror(ENOSPC)` / disk-full / unsupported-option diagnostics,
/// and parses POSIX `df -Pk` numeric columns.
pub fn apply_fixed_env(command: &mut Command) {
    command.env_clear();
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
                let hint = tool.linux_install_hint();
                #[cfg(target_os = "linux")]
                {
                    write!(
                        f,
                        "{name} was not found in /usr/bin, /bin, or /run/current-system/sw/bin. \
                         Install the {pkg} package (for example: {hint})"
                    )
                }
                #[cfg(target_os = "macos")]
                {
                    let _ = (pkg, hint);
                    write!(
                        f,
                        "{name} was not found in /usr/bin, /bin, or /run/current-system/sw/bin \
                         (expected macOS system tool)"
                    )
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                {
                    let _ = hint;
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
/// file, and check tool compatibility (including the `tar --version` allowlist).
pub fn resolve(tool: SystemTool) -> Result<ResolvedTool, ToolError> {
    resolve_named(tool, tool.binary_name())
}

/// Like [`resolve`], using an explicit executable basename in [`TRUSTED_DIRS`].
pub fn resolve_named(tool: SystemTool, name: &str) -> Result<ResolvedTool, ToolError> {
    let dirs: Vec<&Path> = TRUSTED_DIRS.iter().map(Path::new).collect();
    let mut resolved = resolve_in_dirs(tool, name, &dirs)?;
    check_compatibility(tool, &mut resolved)?;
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
/// regular-executable checks, symlinks, hardlinks, and compatibility checks
/// without touching `/usr/bin`.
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
            tar_flavor: None,
            unzip_unicode: false,
        });
    }

    Err(ToolError::Missing {
        tool,
        name: name.to_owned(),
    })
}

/// Identify a `tar` implementation from the first stdout line of `tar --version`.
///
/// Only GNU tar and libarchive bsdtar are accepted, matching the exact version
/// line formats in their primary tagged sources:
/// - **GNU tar 1.35** (<https://ftp.gnu.org/gnu/tar/tar-1.35.tar.xz>):
///   `configure.ac` line 20 defines `AC_INIT([GNU tar], [1.35], ...)`,
///   `src/tar.c` line 2286 calls `argp_version_setup ("tar", tar_authors)`,
///   `gnu/argp-version-etc.c` line 28 passes `("tar", PACKAGE_NAME, VERSION)`
///   to `version_etc_ar`, and `gnu/version-etc.c` lines 66–67 format the first
///   line as `fprintf (stream, "%s (%s) %s\n", command_name, package, version)`
///   -> `tar (GNU tar) <version>`.
/// - **bsdtar / libarchive v3.7.7**
///   (<https://github.com/libarchive/libarchive/tree/v3.7.7>):
///   `tar/bsdtar.c` lines 1044–1051 print
///   `printf("bsdtar %s - %s \n", BSDTAR_VERSION_STRING, archive_version_details())`
///   and `libarchive/archive_version_details.c` lines 55–69 prepend
///   `ARCHIVE_VERSION_STRING` (`"libarchive "` + version in
///   `libarchive/archive.h` line 159) -> `bsdtar <ver> - libarchive <ver>...`.
pub fn identify_tar_version_line(first_line: &str) -> Option<TarFlavor> {
    let line = first_line.trim();
    if let Some(version) = line.strip_prefix("tar (GNU tar) ")
        && version.as_bytes().first().is_some_and(u8::is_ascii_digit)
    {
        return Some(TarFlavor::Gnu);
    }
    if let Some(rest) = line.strip_prefix("bsdtar ")
        && let Some((bsdtar_ver, libarchive_rest)) = rest.split_once(" - libarchive ")
        && bsdtar_ver
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_digit)
        && !bsdtar_ver.contains(char::is_whitespace)
        && libarchive_rest
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_digit)
    {
        return Some(TarFlavor::Bsd);
    }
    None
}

/// Identify Info-ZIP `unzip` from the first stdout line of `unzip -v`.
///
/// Only Info-ZIP UnZip is accepted, matching the banner format in its primary
/// source and downstream distro patches:
/// - **Info-ZIP UnZip 6.0** (`unzip.c` lines 572–582 `UnzipUsageLine1` /
///   `UnzipUsageLine1v`, lines 1894–1897 handling `unzip -v` with no zipfile
///   and returning `PK_OK`, lines 2336–2350 `show_version_info`): formats the
///   first line as `"UnZip %d.%d%d%s of %s, by Info-ZIP..."` (upstream:
///   `UnZip 6.00 of 20 April 2009, by Info-ZIP.  Maintained by C. Spieler.`;
///   Debian/Ubuntu: `UnZip 6.00 of 20 April 2009, by Debian. Original by Info-ZIP.`;
///   macOS: `UnZip 6.00 of 20 April 2009, by Info-ZIP, with modifications by Apple Inc.`).
/// - **BusyBox 1.36.1** (<https://github.com/mirror/busybox/tree/1_36_1>,
///   `archival/unzip.c` lines 564, 594–597, 639–650): treats `-v` as verbose
///   archive listing and exits non-zero with usage when given no zipfile
///   argument. Checking `-v` output rejects BusyBox `unzip` whether installed
///   as a symlink or via `--hardlinks` (`applets/install.sh` lines 29,
///   109–134).
pub fn identify_unzip_version_line(first_line: &str) -> bool {
    let line = first_line.trim();
    let Some(rest) = line.strip_prefix("UnZip ") else {
        return false;
    };
    rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && rest.contains(" of ")
        && rest.contains("by Info-ZIP")
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ToolProbeKey {
    path: PathBuf,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl ToolProbeKey {
    fn for_path(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        {
            let meta = fs::metadata(path).ok()?;
            Some(Self {
                path: path.to_path_buf(),
                dev: meta.dev(),
                ino: meta.ino(),
            })
        }
        #[cfg(not(unix))]
        {
            Some(Self {
                path: path.to_path_buf(),
            })
        }
    }
}

fn tar_flavor_cache() -> &'static Mutex<HashMap<ToolProbeKey, Result<TarFlavor, &'static str>>> {
    static CACHE: OnceLock<Mutex<HashMap<ToolProbeKey, Result<TarFlavor, &'static str>>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn unzip_compat_cache() -> &'static Mutex<HashMap<ToolProbeKey, Result<bool, &'static str>>> {
    static CACHE: OnceLock<Mutex<HashMap<ToolProbeKey, Result<bool, &'static str>>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn probe_tar_flavor(resolved: &ResolvedTool) -> Result<TarFlavor, ToolError> {
    let key = ToolProbeKey::for_path(&resolved.path);
    if let Some(ref k) = key
        && let Ok(guard) = tar_flavor_cache().lock()
        && let Some(&cached) = guard.get(k)
    {
        return cached.map_err(|reason| ToolError::Incompatible {
            tool: SystemTool::Tar,
            path: resolved.path.clone(),
            reason,
        });
    }

    let output = resolved
        .command()
        .arg("--version")
        .stdin(Stdio::null())
        .output();
    let verdict: Result<TarFlavor, &'static str> = match output {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let first_line = stdout.lines().next().unwrap_or("");
            identify_tar_version_line(first_line).ok_or("is not GNU tar or bsdtar")
        }
        Ok(_) => Err("is not GNU tar or bsdtar"),
        Err(_) => {
            // Do not cache transient spawn failures.
            return Err(ToolError::Incompatible {
                tool: SystemTool::Tar,
                path: resolved.path.clone(),
                reason: "could not be identified as GNU tar or bsdtar",
            });
        }
    };

    if let Some(k) = key
        && let Ok(mut guard) = tar_flavor_cache().lock()
    {
        guard.insert(k, verdict);
    }

    verdict.map_err(|reason| ToolError::Incompatible {
        tool: SystemTool::Tar,
        path: resolved.path.clone(),
        reason,
    })
}

/// Identify Info-ZIP `unzip` from `unzip -v`, and return whether the build
/// lists `UNICODE_SUPPORT` among its compilation options.
fn probe_unzip_compat(resolved: &ResolvedTool) -> Result<bool, ToolError> {
    const NOT_INFO_ZIP: &str = "is not Info-ZIP unzip (unpack needs Info-ZIP's -Z and -Z1 flags to inspect archives before extraction)";
    let key = ToolProbeKey::for_path(&resolved.path);
    if let Some(ref k) = key
        && let Ok(guard) = unzip_compat_cache().lock()
        && let Some(&cached) = guard.get(k)
    {
        return cached.map_err(|reason| ToolError::Incompatible {
            tool: SystemTool::Unzip,
            path: resolved.path.clone(),
            reason,
        });
    }

    let output = resolved.command().arg("-v").stdin(Stdio::null()).output();
    let verdict: Result<bool, &'static str> = match output {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let first_line = stdout.lines().next().unwrap_or("");
            if identify_unzip_version_line(first_line) {
                Ok(unzip_lists_unicode_support(&stdout))
            } else {
                Err(NOT_INFO_ZIP)
            }
        }
        Ok(_) => Err(NOT_INFO_ZIP),
        Err(_) => {
            // Do not cache transient spawn failures.
            return Err(ToolError::Incompatible {
                tool: SystemTool::Unzip,
                path: resolved.path.clone(),
                reason: "could not be identified as Info-ZIP unzip",
            });
        }
    };

    if let Some(k) = key
        && let Ok(mut guard) = unzip_compat_cache().lock()
    {
        guard.insert(k, verdict);
    }

    verdict.map_err(|reason| ToolError::Incompatible {
        tool: SystemTool::Unzip,
        path: resolved.path.clone(),
        reason,
    })
}

/// Verify tool compatibility against primary upstream sources
/// (BusyBox tag `1_36_1`, <https://github.com/mirror/busybox/tree/1_36_1>):
///
/// - `tar`: verified via an allowlist by running `<tar> --version` in the
///   fixed child environment and accepting only GNU tar or bsdtar (cached per
///   process). BusyBox `tar` cannot be rejected by canonical path basename
///   alone because BusyBox installs applets as hardlinks under `--hardlinks`
///   (`applets/install.sh`, lines 29 and 109–134). BusyBox `tar` accepts
///   `--numeric-owner` for extraction (`archival/tar.c`, lines 1090–1091,
///   setting `ARCHIVE_NUMERIC_OWNER` in `tar_handle->ah_flags`), but
///   `header_verbose_list` (`archival/libarchive/header_verbose_list.c`, lines
///   22–43) never consults `ARCHIVE_NUMERIC_OWNER` and `get_header_tar.c`
///   (lines 317–320) always populates `tar__uname`/`tar__gname`, so `-tv`
///   still prints archive `uname`/`gname` (and member names/link targets) raw,
///   allowing newline injection to forge a regular-file row and hide a
///   symlink, hardlink, or setgid member. In addition, `get_header_tar.c`
///   lines 457–458 do not strip leading `/` or `..` from hardlink targets
///   (`//TODO: do the same for file_header->link_target?`). `pack` writes its
///   own deterministic ustar/PAX stream in Rust and never invokes external
///   `tar`.
/// - `unzip`: verified via an allowlist by running `<unzip> -v` in the fixed
///   child environment and accepting only Info-ZIP UnZip (cached per process).
///   BusyBox `unzip` (`archival/unzip.c`, line 564:
///   `getopt(argc, argv, "-d:lnotpqxjvK")`, lines 594–597, 639–650) lacks
///   Info-ZIP's `-Z` / `-Z1` zipinfo listing modes that `unpack` requires to
///   inspect member paths, types, permissions, and encryption before
///   extracting, and cannot be rejected by canonical path basename alone when
///   installed via `--hardlinks` (`applets/install.sh`, lines 29 and 109–134).
/// - `gzip` (`archival/gzip.c`, lines 2075, 2142–2158, 2223;
///   `archival/bbunzip.c`): supports `-n -6 -c` (writing `mtime = 0` with no
///   filename) for `pack`, supports `-d -c` for `unpack` `.gz`, and calls no
///   `getenv`. Safe to keep.
pub fn check_compatibility(tool: SystemTool, resolved: &mut ResolvedTool) -> Result<(), ToolError> {
    match tool {
        SystemTool::Tar => {
            let flavor = probe_tar_flavor(resolved)?;
            resolved.tar_flavor = Some(flavor);
            Ok(())
        }
        SystemTool::Unzip => {
            resolved.unzip_unicode = probe_unzip_compat(resolved)?;
            Ok(())
        }
        SystemTool::Gzip | SystemTool::Bzip2 | SystemTool::Xz | SystemTool::Df => Ok(()),
    }
}

/// True when `unzip -v` output lists `UNICODE_SUPPORT` as a compilation
/// option: a line that starts with it, after indentation (`unzip.c`
/// `show_version_info`, "UnZip special compilation options").
pub fn unzip_lists_unicode_support(version_output: &str) -> bool {
    version_output
        .lines()
        .any(|line| line.trim_start().starts_with("UNICODE_SUPPORT"))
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

    /// Writes an executable script without this process ever holding it open
    /// for writing. Tests run on many threads: a fork on another thread while
    /// this one held the write descriptor would give that child a copy, and
    /// executing the script would then fail with ETXTBSY (execve(2): "the
    /// file is open for writing by one or more processes"). A child `cp`
    /// writes it instead, from a source this process never executes.
    fn make_script(path: &Path, body: &str) {
        let source = path.with_extension("src");
        fs::write(&source, body).unwrap();
        let copied = std::process::Command::new("cp")
            .arg(&source)
            .arg(path)
            .status()
            .unwrap();
        assert!(copied.success(), "cp {source:?} {path:?}");
        fs::remove_file(&source).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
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
    fn tar_version_allowlist_recognizes_gnu_and_bsdtar_only() {
        assert_eq!(
            identify_tar_version_line("tar (GNU tar) 1.35"),
            Some(TarFlavor::Gnu)
        );
        assert_eq!(
            identify_tar_version_line("tar (GNU tar) 1.34"),
            Some(TarFlavor::Gnu)
        );
        assert_eq!(
            identify_tar_version_line(
                "bsdtar 3.5.3 - libarchive 3.7.4 zlib/1.2.12 liblzma/5.4.3 bz2lib/1.0.8 "
            ),
            Some(TarFlavor::Bsd)
        );
        assert_eq!(
            identify_tar_version_line("bsdtar 3.7.7 - libarchive 3.7.7 zlib/1.3.1"),
            Some(TarFlavor::Bsd)
        );

        for rejected in [
            "",
            "BusyBox v1.36.1 (2024-06-10 07:11:47 UTC) multi-call binary.",
            "tar: unrecognized option: version",
            "star 1.6 (x86_64-unknown-linux-gnu)",
            "tar (GNU tar) ",
            "bsdtar - libarchive 3.7.7",
            "bsdtar 3.7.7 - something-else 1.0",
        ] {
            assert_eq!(
                identify_tar_version_line(rejected),
                None,
                "should reject: {rejected:?}"
            );
        }
    }

    #[test]
    fn busybox_symlink_and_hardlink_tar_are_refused_by_allowlist_while_gzip_allowed() {
        let root = fresh_dir("busybox-links");
        let busybox = root.join("busybox");
        // Simulate BusyBox `tar --version`: exits 1 with an unrecognized-option
        // message on stderr and nothing on stdout.
        make_script(
            &busybox,
            "#!/bin/sh\necho 'tar: unrecognized option: version' >&2\nexit 1\n",
        );

        // Symlink case (standard Alpine / BusyBox `--symlinks`).
        let sym_dir = root.join("sym");
        fs::create_dir(&sym_dir).unwrap();
        symlink(&busybox, sym_dir.join("tar")).unwrap();
        symlink(&busybox, sym_dir.join("unzip")).unwrap();
        symlink(&busybox, sym_dir.join("gzip")).unwrap();

        let mut tar = resolve_in_dirs(SystemTool::Tar, "tar", &[&sym_dir]).unwrap();
        assert_eq!(tar.path, sym_dir.join("tar"));
        assert!(tar.is_busybox);
        let tar_err = check_compatibility(SystemTool::Tar, &mut tar).unwrap_err();
        let tar_msg = tar_err.to_string();
        assert!(
            tar_msg.contains("unpack needs GNU tar or bsdtar: install it with `apk add tar`"),
            "{tar_msg}"
        );
        assert!(tar_msg.contains("apt install tar"), "{tar_msg}");
        assert!(tar_msg.contains("dnf install tar"), "{tar_msg}");

        // Hardlink case (BusyBox `applets/install.sh --hardlinks`): canonical
        // path ends in `tar`, NOT `busybox`, so basename detection is false.
        let hard_dir = root.join("hard");
        fs::create_dir(&hard_dir).unwrap();
        fs::hard_link(&busybox, hard_dir.join("tar")).unwrap();

        let mut hard_tar = resolve_in_dirs(SystemTool::Tar, "tar", &[&hard_dir]).unwrap();
        assert_eq!(hard_tar.path, hard_dir.join("tar"));
        assert!(
            !hard_tar.is_busybox,
            "hardlinked BusyBox has canonical basename `tar`, not `busybox`"
        );
        let hard_err = check_compatibility(SystemTool::Tar, &mut hard_tar).unwrap_err();
        let hard_msg = hard_err.to_string();
        assert!(
            hard_msg.contains("unpack needs GNU tar or bsdtar: install it with `apk add tar`"),
            "{hard_msg}"
        );

        let mut gzip = resolve_in_dirs(SystemTool::Gzip, "gzip", &[&sym_dir]).unwrap();
        assert!(gzip.is_busybox);
        assert!(check_compatibility(SystemTool::Gzip, &mut gzip).is_ok());

        let mut unzip = resolve_in_dirs(SystemTool::Unzip, "unzip", &[&sym_dir]).unwrap();
        assert!(unzip.is_busybox);
        let err = check_compatibility(SystemTool::Unzip, &mut unzip).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("not Info-ZIP unzip"), "{msg}");
        assert!(msg.contains("-Z"), "{msg}");
        assert!(msg.contains("unzip"), "{msg}");

        // Hardlinked BusyBox unzip: canonical basename is `unzip`, NOT `busybox`,
        // yet the `-v` allowlist still refuses it.
        fs::hard_link(&busybox, hard_dir.join("unzip")).unwrap();
        let mut hard_unzip = resolve_in_dirs(SystemTool::Unzip, "unzip", &[&hard_dir]).unwrap();
        assert!(
            !hard_unzip.is_busybox,
            "hardlinked BusyBox has canonical basename `unzip`, not `busybox`"
        );
        let hard_unzip_err = check_compatibility(SystemTool::Unzip, &mut hard_unzip).unwrap_err();
        let hard_unzip_msg = hard_unzip_err.to_string();
        assert!(
            hard_unzip_msg.contains("not Info-ZIP unzip"),
            "{hard_unzip_msg}"
        );
        assert!(hard_unzip_msg.contains("apk add unzip"), "{hard_unzip_msg}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unzip_version_allowlist_accepts_info_zip_and_caches_per_process() {
        assert!(identify_unzip_version_line(
            "UnZip 6.00 of 20 April 2009, by Info-ZIP.  Maintained by C. Spieler.  Send"
        ));
        assert!(identify_unzip_version_line(
            "UnZip 6.00 of 20 April 2009, by Debian. Original by Info-ZIP."
        ));
        assert!(identify_unzip_version_line(
            "UnZip 6.00 of 20 April 2009, by Info-ZIP, with modifications by Apple Inc."
        ));
        for rejected in [
            "",
            "BusyBox v1.36.1 (2024-06-10 07:11:47 UTC) multi-call binary.",
            "Usage: unzip [-lnojpqbo] FILE[.zip] [FILE]... [-x FILE]... [-d DIR]",
            "bsdunzip 3.7.7 - libarchive 3.7.7",
            "UnZip of 20 April 2009, by Info-ZIP.",
        ] {
            assert!(
                !identify_unzip_version_line(rejected),
                "should reject: {rejected:?}"
            );
        }

        let root = fresh_dir("unzip-cache");
        let hits = root.join("unzip-hits");
        make_script(
            &root.join("unzip"),
            &format!(
                "#!/bin/sh\necho x >> '{}'\necho 'UnZip 6.00 of 20 April 2009, by Info-ZIP.  Maintained by C. Spieler.'\n",
                hits.display()
            ),
        );
        let mut u1 = resolve_in_dirs(SystemTool::Unzip, "unzip", &[&root]).unwrap();
        check_compatibility(SystemTool::Unzip, &mut u1).unwrap();
        let mut u2 = resolve_in_dirs(SystemTool::Unzip, "unzip", &[&root]).unwrap();
        check_compatibility(SystemTool::Unzip, &mut u2).unwrap();
        let recorded = fs::read_to_string(&hits).unwrap();
        assert_eq!(
            recorded.lines().count(),
            1,
            "unzip -v probe should be cached per process, got {recorded:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tar_version_probe_accepts_gnu_and_bsdtar_and_caches_per_process() {
        let root = fresh_dir("tar-cache");
        let gnu_dir = root.join("gnu");
        let bsd_dir = root.join("bsd");
        fs::create_dir(&gnu_dir).unwrap();
        fs::create_dir(&bsd_dir).unwrap();
        let hits = root.join("gnu-hits");

        make_script(
            &gnu_dir.join("tar"),
            &format!(
                "#!/bin/sh\necho x >> '{}'\necho 'tar (GNU tar) 1.35'\n",
                hits.display()
            ),
        );
        make_script(
            &bsd_dir.join("tar"),
            "#!/bin/sh\necho 'bsdtar 3.7.7 - libarchive 3.7.7 zlib/1.3.1 '\n",
        );

        let mut gnu1 = resolve_in_dirs(SystemTool::Tar, "tar", &[&gnu_dir]).unwrap();
        check_compatibility(SystemTool::Tar, &mut gnu1).unwrap();
        assert_eq!(gnu1.tar_flavor, Some(TarFlavor::Gnu));

        let mut gnu2 = resolve_in_dirs(SystemTool::Tar, "tar", &[&gnu_dir]).unwrap();
        check_compatibility(SystemTool::Tar, &mut gnu2).unwrap();
        assert_eq!(gnu2.tar_flavor, Some(TarFlavor::Gnu));

        let recorded = fs::read_to_string(&hits).unwrap();
        assert_eq!(
            recorded.lines().count(),
            1,
            "tar --version probe should be cached per process, got {recorded:?}"
        );

        let mut bsd = resolve_in_dirs(SystemTool::Tar, "tar", &[&bsd_dir]).unwrap();
        check_compatibility(SystemTool::Tar, &mut bsd).unwrap();
        assert_eq!(bsd.tar_flavor, Some(TarFlavor::Bsd));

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
    fn unicode_support_is_read_from_the_compilation_options() {
        // Ubuntu 26.04's 6.0-29ubuntu1 `unzip -v`, abridged.
        let debian = "UnZip 6.00 of 20 April 2009, by Debian. Original by Info-ZIP.\n\
            UnZip special compilation options:\n\
            \x20       ACORN_FTYPE_NFS\n\
            \x20       UNICODE_SUPPORT [wide-chars, char coding: other] (handle UTF-8 paths)\n\
            \x20       LARGE_FILE_SUPPORT (large files over 2 GiB supported)\n";
        assert!(unzip_lists_unicode_support(debian));
        // macOS lists no UNICODE_SUPPORT; a name that only mentions it is not one.
        let macos = "UnZip 6.00 of 20 April 2009, by Info-ZIP.\n\
            UnZip special compilation options:\n\
            \x20       LARGE_FILE_SUPPORT (large files over 2 GiB supported)\n\
            UnZip and ZipInfo environment options:\n\
            \x20          UNZIP:  [none]\n";
        assert!(!unzip_lists_unicode_support(macos));
        assert!(!unzip_lists_unicode_support("  NO_UNICODE_SUPPORT\n"));
    }

    #[test]
    fn fixed_env_passes_only_trusted_path_and_lc_all() {
        let dirs: Vec<&Path> = TRUSTED_DIRS.iter().map(Path::new).collect();
        let env_bin = resolve_in_dirs(SystemTool::Df, "env", &dirs)
            .expect("trusted env utility should exist in /usr/bin, /bin, or NixOS sw/bin");
        let mut cmd = env_bin.command();
        let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.get_envs().collect();
        assert_eq!(envs.len(), 2, "unexpected command envs: {envs:?}");
        assert!(envs.contains(&(OsStr::new("PATH"), Some(OsStr::new(TRUSTED_PATH)))));
        assert!(envs.contains(&(OsStr::new("LC_ALL"), Some(OsStr::new("C")))));

        // Spawn the real `env` binary to prove `env_clear()` actually stripped
        // every inherited parent variable (not merely a snapshot of names).
        let out = cmd.output().expect("run trusted env");
        assert!(out.status.success());
        let stdout = String::from_utf8(out.stdout).expect("UTF-8 env output");
        let mut lines: Vec<&str> = stdout.lines().collect();
        lines.sort_unstable();
        assert_eq!(
            lines,
            vec!["LC_ALL=C", &format!("PATH={TRUSTED_PATH}")],
            "child inherited unexpected variables: {lines:?}"
        );
    }
}
