//! Filesystem walk with the safety rules for untrusted trees.
//!
//! No content reads to decide. Regular document markers are opened only to
//! check access. The one Finder attribute consulted is whether a tag is
//! present; its value (the tag names) is never read, and Finder comments are
//! never queried.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

#[derive(Default)]
struct ReadCounts {
    attempted: u64,
    observed: u64,
    verified: u64,
    failed: u64,
}

thread_local! {
    static READ_RECEIPT: std::cell::RefCell<std::collections::BTreeMap<&'static str, ReadCounts>> = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

/// Reset instrumentation for the current command on this thread.
pub fn reset_receipt() {
    READ_RECEIPT.with(|r| r.borrow_mut().clear());
}

/// Record an actual I/O attempt without retaining its inputs or error text.
pub fn observe_read<T>(category: &'static str, outcome: io::Result<T>) -> io::Result<T> {
    record_read_outcome(category, outcome.is_ok());
    outcome
}

/// Record outcomes for instrumented reads whose errors are not std::io::Error.
pub fn record_read_outcome(category: &'static str, success: bool) {
    READ_RECEIPT.with(|r| {
        let mut receipt = r.borrow_mut();
        let counts = receipt.entry(category).or_default();
        counts.attempted += 1;
        if success {
            counts.observed += 1;
        } else {
            counts.failed += 1;
        }
    });
}

/// Mark a successful independently checked operation, never a claimed absence.
pub fn verify_read(category: &'static str) {
    READ_RECEIPT.with(|r| {
        let mut receipt = r.borrow_mut();
        let counts = receipt.entry(category).or_default();
        if counts.verified < counts.observed {
            counts.verified += 1;
        }
    });
}

/// Emit scoped evidence; missing or zero counters do not prove no access.
pub fn receipt_json() -> String {
    use crate::json;
    READ_RECEIPT.with(|r| {
        let receipt = r.borrow();
        let categories = json::arr(receipt.iter().map(|(category, counts)| {
            json::obj(&[
                ("category", json::str(category)),
                ("attempted", json::num(counts.attempted)),
                ("observed", json::num(counts.observed)),
                ("verified", json::num(counts.verified)),
                ("failed", json::num(counts.failed)),
            ])
        }));
        json::obj(&[
            ("categories", categories),
            (
                "scope",
                json::str("instrumented operations on the command thread"),
            ),
            (
                "unproven",
                json::arr([
                    json::str("subprocess reads"),
                    json::str("environment access"),
                    json::str("operations outside instrumentation"),
                    json::str("absence of access when a counter is zero or missing"),
                ]),
            ),
        ])
    })
}

/// Metadata binding for a tree selected by a plan; contains no payload bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeSnapshot {
    pub root: PathBuf,
    pub depth: usize,
    pub whole_units: bool,
    pub root_identity: SnapshotIdentity,
    pub ancestors: Vec<SnapshotEntry>,
    pub entries: Vec<SnapshotEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub path: PathBuf,
    pub identity: SnapshotIdentity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotIdentity {
    pub device: u64,
    pub inode: u64,
    pub size: u64,
    pub mtime_sec: i64,
    pub mtime_nsec: i64,
    pub ctime_sec: i64,
    pub ctime_nsec: i64,
    pub mode: u32,
    pub kind: u8,
}

impl SnapshotIdentity {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        let kind = if metadata.file_type().is_symlink() {
            3
        } else if metadata.is_dir() {
            2
        } else if metadata.is_file() {
            1
        } else {
            4
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                device: metadata.dev(),
                inode: metadata.ino(),
                size: metadata.len(),
                mtime_sec: metadata.mtime(),
                mtime_nsec: metadata.mtime_nsec(),
                ctime_sec: metadata.ctime(),
                ctime_nsec: metadata.ctime_nsec(),
                mode: metadata.mode(),
                kind,
            }
        }
        #[cfg(not(unix))]
        {
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .unwrap_or_default();
            Self {
                device: 0,
                inode: 0,
                size: metadata.len(),
                mtime_sec: modified.as_secs() as i64,
                mtime_nsec: modified.subsec_nanos() as i64,
                ctime_sec: 0,
                ctime_nsec: 0,
                mode: u32::from(metadata.permissions().readonly()),
                kind,
            }
        }
    }
}

impl TreeSnapshot {
    /// Commit raw path bytes without retaining names; reserved NUL prefix is idempotent.
    pub fn path_commitment(path: &Path) -> PathBuf {
        const PREFIX: &[u8] = b"\0etude-path-sha256:";
        #[cfg(unix)]
        let bytes = {
            use std::os::unix::ffi::OsStrExt;
            path.as_os_str().as_bytes()
        };
        #[cfg(not(unix))]
        let bytes = path.as_os_str().as_encoded_bytes();
        if bytes.starts_with(PREFIX)
            && bytes.len() == PREFIX.len() + 64
            && bytes[PREFIX.len()..]
                .iter()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
        {
            return path.to_path_buf();
        }
        PathBuf::from(format!(
            "\0etude-path-sha256:{}",
            crate::plan::binding_digest(bytes)
        ))
    }

    /// Capture before planning, then validate after scanning and before application.
    pub fn capture(root: &Path, depth: usize) -> io::Result<Self> {
        if depth > 8 {
            return Err(io::Error::other("snapshot depth must be at most 8"));
        }
        Self::capture_for_config(
            root,
            &ScanConfig {
                depth: depth as u8,
                ..Default::default()
            },
        )
    }

    /// Capture only the entry metadata and marker probes used by this scan profile.
    pub fn capture_for_config(root: &Path, cfg: &ScanConfig) -> io::Result<Self> {
        let depth = usize::from(cfg.depth.min(8));
        if depth > 8 {
            return Err(io::Error::other("snapshot depth must be at most 8"));
        }
        let absolute = if root.is_absolute() {
            root.to_path_buf()
        } else {
            std::env::current_dir()?.join(root)
        };
        let name = absolute
            .file_name()
            .ok_or_else(|| io::Error::other("snapshot root must have a final component"))?;
        let root = absolute
            .parent()
            .ok_or_else(|| io::Error::other("snapshot root has no parent"))?
            .canonicalize()?
            .join(name);
        let metadata = observe_read("metadata", fs::symlink_metadata(&root))?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() || is_refused_system_location(&root) || root.components().any(|component| matches!(component, Component::Normal(name) if never_enter(&name.to_string_lossy()))) {
            return Err(io::Error::other("snapshot root is not an allowed directory"));
        }
        let mut snapshot = Self {
            root,
            depth,
            whole_units: cfg.whole_units,
            root_identity: SnapshotIdentity::from_metadata(&metadata),
            entries: Vec::new(),
            ancestors: Vec::new(),
        };
        snapshot.capture_ancestor_markers()?;
        snapshot.capture_directory(Path::new(""), 0, false)?;
        snapshot.entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(snapshot)
    }

    fn capture_ancestor_markers(&mut self) -> io::Result<()> {
        for directory in self.root.ancestors().skip(1) {
            for entry in observe_read("directory_enumeration", fs::read_dir(directory))? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name_matches(&name, ROOT_MARKERS) {
                    continue;
                }
                if self.ancestors.len() >= 100_000 {
                    return Err(io::Error::other("snapshot exceeds 100000 ancestor markers"));
                }
                let path = entry.path();
                let metadata = observe_read("metadata", fs::symlink_metadata(&path))?;
                self.ancestors.push(SnapshotEntry {
                    path: Self::path_commitment(&path),
                    identity: SnapshotIdentity::from_metadata(&metadata),
                });
            }
        }
        self.ancestors.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(())
    }

    fn capture_directory(
        &mut self,
        relative: &Path,
        level: usize,
        probe_only: bool,
    ) -> io::Result<bool> {
        let directory = self.root.join(relative);
        let before = observe_read("metadata", fs::symlink_metadata(&directory))?;
        if !before.is_dir() || before.file_type().is_symlink() {
            return Err(io::Error::other("snapshot directory changed"));
        }
        let full = !probe_only && level < self.depth;
        let mut children = Vec::new();
        let mut has_project = false;
        for entry in observe_read("directory_enumeration", fs::read_dir(&directory))? {
            let entry = observe_read("directory_entry", entry)?;
            if self.entries.len() >= 100_000 {
                return Err(io::Error::other("snapshot exceeds 100000 observations"));
            }
            let path = relative.join(entry.file_name());
            let absolute = self.root.join(&path);
            let name = entry.file_name().to_string_lossy().into_owned();
            let marker = !name_matches(&name, BUNDLE_MARKERS)
                && (name_matches(&name, ROOT_MARKERS) || (level > 0 && is_document_marker(&name)));
            let metadata = if full || marker {
                Some(observe_read("metadata", fs::symlink_metadata(&absolute))?)
            } else {
                None
            };
            if marker && metadata.as_ref().is_some_and(|metadata| !metadata.is_dir()) {
                has_project = true;
            }
            self.entries.push(SnapshotEntry {
                path: Self::path_commitment(&path),
                identity: metadata
                    .as_ref()
                    .map(SnapshotIdentity::from_metadata)
                    .unwrap_or(SnapshotIdentity {
                        device: 0,
                        inode: 0,
                        size: 0,
                        mtime_sec: 0,
                        mtime_nsec: 0,
                        ctime_sec: 0,
                        ctime_nsec: 0,
                        mode: 0,
                        kind: 0,
                    }),
            });
            if !full {
                continue;
            }
            let metadata = metadata
                .as_ref()
                .expect("full snapshot records entry metadata");
            if !metadata.is_dir()
                || metadata.file_type().is_symlink()
                || is_hidden(&name)
                || never_enter(&name)
                || is_refused_system_location(&absolute)
                || !matches!(
                    check_lock_entry(&absolute, metadata),
                    Ok(LockState::Unlocked | LockState::NotInspectable)
                )
            {
                continue;
            }
            let named_package = is_package(&name);
            let inflight = IN_FLIGHT_SUFFIXES
                .iter()
                .any(|suffix| name.to_ascii_lowercase().ends_with(suffix));
            let bundle = name_matches(&name, BUNDLE_MARKERS) || is_document_package(&name);
            let document_probe = !named_package && !bundle && !inflight;
            let project_probe = self.whole_units
                || (!named_package && !inflight && !bundle && !os_says_package(&absolute));
            if document_probe || project_probe {
                children.push((path, project_probe && !self.whole_units));
            }
        }
        let after = observe_read("metadata", fs::symlink_metadata(&directory))?;
        if SnapshotIdentity::from_metadata(&before) != SnapshotIdentity::from_metadata(&after) {
            return Err(io::Error::other(
                "snapshot directory changed during capture",
            ));
        }
        children.sort_by(|a, b| a.0.cmp(&b.0));
        for (child, may_recurse) in children {
            let start = self.entries.len();
            let marked = match self.capture_directory(&child, level + 1, true) {
                Ok(marked) => marked,
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    self.entries.truncate(start);
                    continue;
                }
                Err(error) => return Err(error),
            };
            if may_recurse && !marked && level + 1 < self.depth {
                self.entries.truncate(start);
                self.capture_directory(&child, level + 1, false)?;
            }
        }
        Ok(has_project)
    }

    /// Immediate rename planning binds identities and layout, not an open writer's byte count.
    pub fn validate_live(&self) -> io::Result<()> {
        if self.live_capture_differs(false)? {
            return Err(io::Error::other(
                "selected identities or layout changed since planning",
            ));
        }
        Ok(())
    }

    /// Whether the folder's contents changed since planning. The root's own
    /// times are ignored, because apply's case-folding probe changes them. A
    /// folder that cannot be read counts as changed.
    pub fn contents_changed(&self) -> bool {
        self.live_capture_differs(true).unwrap_or(true)
    }

    fn live_capture_differs(&self, ignore_root_times: bool) -> io::Result<bool> {
        let mut current = Self::capture_for_config(
            &self.root,
            &ScanConfig {
                depth: self.depth as u8,
                whole_units: self.whole_units,
                ..Default::default()
            },
        )?;
        let mut original = self.clone();
        for snapshot in [&mut current, &mut original] {
            if ignore_root_times {
                let root = &mut snapshot.root_identity;
                root.size = 0;
                root.mtime_sec = 0;
                root.mtime_nsec = 0;
                root.ctime_sec = 0;
                root.ctime_nsec = 0;
            }
            for entry in &mut snapshot.entries {
                if entry.identity.kind == 1 {
                    entry.identity.size = 0;
                    entry.identity.mtime_sec = 0;
                    entry.identity.mtime_nsec = 0;
                    entry.identity.ctime_sec = 0;
                    entry.identity.ctime_nsec = 0;
                }
            }
        }
        Ok(current != original)
    }

    /// Refuse changed identities, entries, permissions or timestamps before effects.
    pub fn validate(&self) -> io::Result<()> {
        if Self::capture_for_config(
            &self.root,
            &ScanConfig {
                depth: self.depth as u8,
                whole_units: self.whole_units,
                ..Default::default()
            },
        )? != *self
        {
            return Err(io::Error::other("selected tree changed since planning"));
        }
        Ok(())
    }
}

/// Directory names that are never entered, regardless of depth or location.
/// A credential/noise directory is dangerous by NAME, wherever it appears.
/// `.ssh` under a project checkout is still `.ssh`. This list must not carry
/// anything that is only dangerous because of WHERE it sits; that's what
/// `is_refused_system_location` is for. See the split's rationale below.
const NEVER_ENTER: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".kube",
    ".docker",
    ".password-store",
    ".mozilla",
    ".config",
    "Keychains",
    ".Trash",
    "node_modules",
    ".git",
];

/// Directory suffixes that are opaque units. Moved whole, never entered.
/// Walking into a `.photoslibrary` is both wrong and a privacy catastrophe.
const PACKAGE_SUFFIXES: &[&str] = &[
    ".app",
    ".rtfd",
    ".photoslibrary",
    ".sparsebundle",
    ".bundle",
    ".framework",
    ".pkg",
    ".xcodeproj",
    ".playground",
];

/// Apple iWork document formats that macOS can store as directory packages
/// rather than single files. Checked ONLY on directories so that regular files
/// (`server.key`, single-file `note.pages`, `budget.numbers`) keep their normal
/// file handling (credential refusal for `.key`, Documents/Data for single-file
/// `.pages`/`.numbers`).
const DOCUMENT_PACKAGE_SUFFIXES: &[&str] = &[".pages", ".numbers", ".key"];

/// Suffixes a downloader writes while a transfer is still running.
///
/// These are already safe by accident -- none is in any type family, so
/// nothing groups them. Naming them explicitly means a future addition to the
/// extension table cannot silently start moving half-finished downloads, and
/// the plan can say WHY the file was left rather than reporting it as
/// unrecognised.
pub const IN_FLIGHT_SUFFIXES: &[&str] = &[
    ".part",
    ".crdownload",
    ".download",
    ".partial",
    ".opdownload",
    ".!ut",
];

/// Does this folder hold a project file at its top level?
///
/// Top level only, deliberately. A project file three directories down says
/// something about that directory, not about the one being scanned.
/// Files and directories whose presence marks a project.
///
/// Split into three kinds below, because they do not all mean the same thing
/// and treating them alike moved a Blender project's textures.
///
/// A project file references its siblings by relative path: an .als expects
/// its bounces beside it, a .prproj expects its footage. Sorting those into
/// Media/ opens the project with everything offline.
///
/// This list is incomplete and always will be, and unlike the stoplist it
/// replaced that is safe: a missing entry fails to add a protection, leaving
/// the behaviour exactly as it was before the list existed. It never causes a
/// wrong grouping. Add freely.
///
/// What is deliberately NOT here: single-document formats that happen to be
/// authored in a creative app. A .sketch, .psd or .fig is a document, not a
/// project. People keep them in Downloads beside unrelated files, and one of
/// them freezing a whole folder is worse than the thing this guards against.
/// Found by the test fixture, which holds an .fig and a .sketch among a
/// hundred unrelated files and was refused wholesale.
///
/// The test is whether the format OWNS a directory layout. An .als expects
/// Samples/ beside it; a .sketch is one file that expects nothing.
///
/// Verified against a real 18,724-file Godot project, not against vendor
/// documentation. Its .tscn files reference siblings as res://scripts/main.gd
/// -- absolute from the project root -- so moving ANY file inside a Godot
/// project breaks every reference to it.
///
/// project.godot was missing from the first version of this list, and that
/// project came within one `sweep` of losing its layout. The measurement is
/// what carries the lesson; which project it was does not, so it is not
/// named here.
/// A marker directory that IS the project, whole and self-contained.
///
/// A Final Cut library, a GarageBand song, a Logic project: the bundle is a
/// directory and everything the project owns lives inside it. Nothing outside
/// it belongs to it, so the folder holding one is ordinary and sweepable --
/// step over the bundle and sort the invoices sitting beside it.
///
/// KNOWN LIMIT, inherent rather than unfinished: Final Cut can be told to keep
/// media OUTSIDE its library. An externally stored clip carries no
/// filesystem-level mark saying which library owns it -- that relationship
/// lives in the library's own database. Sweep does not read files, so a folder
/// of external media beside a .fcpbundle is indistinguishable from a folder of
/// unrelated video. The same holds for any format with external assets by
/// configuration. Sweep protects managed layouts; it cannot protect an
/// arrangement only the application knows about.
const BUNDLE_MARKERS: &[&str] = &[".fcpbundle", ".band", ".logicx"];

/// A marker file that marks the project ROOT.
///
/// `project.godot`, `Cargo.toml`, `package.json` sit at the top of their
/// project by definition, so the directory holding one is the entire project
/// and its parent is ordinary. Step over that directory, sweep the rest.
const ROOT_MARKERS: &[&str] = &[
    "project.godot",
    ".uproject",
    ".unity",
    "cargo.toml",
    "package.json",
    "pyproject.toml",
    "go.mod",
    "gemfile",
    "cmakelists.txt",
    "makefile",
];

/// A marker file that is a DOCUMENT, and says nothing about where the project
/// ends.
///
/// This is the distinction that cost a Blender project its textures. A .blend
/// references assets as //../textures/wood.png -- relative to the .blend, and
/// freely upward. So scenes/main.blend does NOT mean scenes/ is the project;
/// it means the project is scenes/ AND some unknown set of its siblings.
/// Measured: project/scenes/main.blend beside project/textures/*.png, swept at
/// depth 4, moved all three textures and broke every reference to them.
///
/// A document holds reference-family files and directory units in its own
/// folder and its immediate parent. This bounded scope preserves loose
/// invoices in Downloads without descending arbitrarily through projects.
const DOCUMENT_MARKERS: &[&str] = &[
    ".song", ".als", ".ptx", ".sesx", ".flp", ".rpp", ".prproj", ".aep", ".drp", ".veg", ".blend",
    ".c4d",
];

fn name_matches(name: &str, list: &[&str]) -> bool {
    let lower = name.to_ascii_lowercase();
    list.iter().any(|m| {
        if m.starts_with('.') {
            lower.ends_with(m)
        } else {
            lower == *m
        }
    })
}

/// A directory whose entries could not be listed. Distinct from "no marker".
#[derive(Debug)]
struct Unreadable;

/// Whether this folder holds a project marker, or could not be asked.
///
/// A ROOT marker at the top level: the folder itself is a project.
///
/// The walk's child check keeps using `project_marker_in` (both kinds),
/// because a child folder holding EITHER kind is stepped over. Only the scan
/// root distinguishes them: a root marker refuses, a document marker holds.
fn root_marker_in(dir: &Path) -> Result<Option<String>, Unreadable> {
    let Ok(rd) = observe_read("directory_enumeration", fs::read_dir(dir)) else {
        return Err(Unreadable);
    };
    for entry in rd {
        let Ok(e) = entry else {
            return Err(Unreadable);
        };
        let name = e.file_name().to_string_lossy().into_owned();
        if name_matches(&name, ROOT_MARKERS)
            && observe_read("metadata", fs::symlink_metadata(e.path()))
                .map(|m| !m.is_dir())
                .unwrap_or(true)
        {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

fn project_marker_in(dir: &Path) -> Result<Option<String>, Unreadable> {
    //
    // Marker detection and the main walk are separate reads of the same
    // directory. A transient failure here answered "no marker", and the walk
    // that followed succeeded and grouped the project's files. Persistent
    // failures were already safe, because the walk records the directory as
    // unreadable; the transient case was the hole. Unknown is not "no".
    //
    // Unknown is not "yes" either. Answering "marker" would fold a folder
    // sweep could not read into the project count, and an unreadable folder
    // has to stay visible as unreadable -- that was issue #4, and a test has
    // guarded it ever since.
    let Ok(rd) = observe_read("directory_enumeration", fs::read_dir(dir)) else {
        return Err(Unreadable);
    };
    for entry in rd {
        // flatten() dropped per-entry errors, which is the same fail-open one
        // level down: a partial enumeration could miss the marker entirely.
        let Ok(e) = entry else {
            return Err(Unreadable);
        };
        let name = e.file_name().to_string_lossy().into_owned();
        // A bundle sitting in a folder does not make that folder a project.
        // Refusing a Documents folder outright because one .fcpbundle lives
        // in it means the user cannot sweep the invoices beside it, and the
        // bundle was never at risk -- it is stepped over as a unit.
        if name_matches(&name, BUNDLE_MARKERS) {
            continue;
        }
        // A marker has to BE a file. Matching the name alone refused a whole
        // Downloads folder because an ordinary directory in it happened to be
        // called ordinary.flp -- no FL Studio project anywhere, and the loose
        // files went unswept. Only BUNDLE markers name directories, and they
        // are handled above.
        // Ask "is this a directory", not "is this a file", and ask it without
        // following the link.
        //
        // The check exists to stop a DIRECTORY named ordinary.flp freezing the
        // folder it sits in. Phrasing it as is_file() with symlink_metadata
        // dropped symlinked markers, because a link is neither; phrasing it as
        // is_file() with metadata fixed that by following the link out of the
        // tree, which contradicts this scanner's own rule about never
        // resolving a target that escapes the root.
        //
        // !is_dir() on the link itself needs neither. Anything that is not a
        // directory counts: a regular file, a symlink whatever it points at,
        // and also a FIFO, socket or device node carrying a marker name. That
        // last group is a real over-refusal, measured, and it fails closed --
        // filed rather than fixed here. No path outside the root is resolved.
        if (name_matches(&name, ROOT_MARKERS) || name_matches(&name, DOCUMENT_MARKERS))
            && observe_read("metadata", fs::symlink_metadata(e.path()))
                .map(|m| !m.is_dir())
                .unwrap_or(true)
        {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

// A scope is monotone during a walk: later probes can only add protection.
#[derive(Default)]
struct DocumentScope {
    marker: Option<String>,
    unreadable: bool,
    locked_sibling: bool,
}

impl DocumentScope {
    fn merge(&mut self, other: Self) {
        self.unreadable |= other.unreadable;
        self.locked_sibling |= other.locked_sibling;
        if let Some(marker) = other.marker
            && self.marker.as_ref().is_none_or(|old| marker < *old)
        {
            self.marker = Some(marker);
        }
    }
}

fn check_access(path: &Path, meta: &fs::Metadata) -> Result<(), Unreadable> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Honour an explicit no-read mode even under elevated privileges.
        let mode = meta.permissions().mode();
        if mode & 0o444 == 0 || (meta.is_dir() && mode & 0o111 == 0) {
            return Err(Unreadable);
        }
    }
    if meta.is_file() {
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(crate::open_flags::NOFOLLOW_NONBLOCK);
        }
        observe_read("file_open", options.open(path)).map_err(|_| Unreadable)?;
    }
    Ok(())
}

fn document_scope(root: &Path, dir: &Path) -> DocumentScope {
    let probe = || -> Result<Option<String>, Unreadable> {
        let meta = observe_read("metadata", fs::symlink_metadata(dir)).map_err(|_| Unreadable)?;
        if !meta.is_dir() {
            return Err(Unreadable);
        }
        check_access(dir, &meta)?;
        let mut markers = Vec::new();
        for item in
            observe_read("directory_enumeration", fs::read_dir(dir)).map_err(|_| Unreadable)?
        {
            let item = item.map_err(|_| Unreadable)?;
            if !is_document_marker(&item.file_name().to_string_lossy()) {
                continue;
            }
            let meta = observe_read("metadata", fs::symlink_metadata(item.path()))
                .map_err(|_| Unreadable)?;
            if meta.is_dir() {
                continue;
            }
            // Symlinks and special files are markers by name; never open them.
            check_access(&item.path(), &meta)?;
            markers.push(
                item.path()
                    .strip_prefix(root)
                    .unwrap_or(&item.path())
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        markers.sort();
        Ok(markers.into_iter().next())
    };
    match probe() {
        Ok(marker) => DocumentScope {
            marker,
            unreadable: false,
            locked_sibling: false,
        },
        Err(Unreadable) => DocumentScope {
            marker: None,
            unreadable: true,
            locked_sibling: false,
        },
    }
}

fn member_document_scope(root: &Path, dir: &Path) -> DocumentScope {
    let mut scope = document_scope(root, dir);
    let Ok(entries) = observe_read("directory_enumeration", fs::read_dir(dir)) else {
        scope.unreadable = true;
        return scope;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            scope.unreadable = true;
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_hidden(&name)
            && !never_enter(&name)
            && entry.file_type().map(|kind| kind.is_dir()).unwrap_or(true)
            && !is_package(&name)
            && !name_matches(&name, BUNDLE_MARKERS)
            && !is_document_package(&name)
            && !IN_FLIGHT_SUFFIXES
                .iter()
                .any(|suffix| name.to_ascii_lowercase().ends_with(suffix))
        {
            let child = entry.path();
            match check_lock_at(&child) {
                Ok(LockState::Unlocked | LockState::NotInspectable) => {
                    scope.merge(document_scope(root, &child));
                }
                Ok(LockState::Locked(_)) => {
                    // Never enter a locked folder; hold only direct sibling
                    // reference-family assets in this parent scope.
                    scope.locked_sibling = true;
                }
                Ok(LockState::Unknown) | Err(_) => {
                    scope.unreadable = true;
                }
            }
        }
    }
    scope
}

fn reference_file(e: &Entry) -> bool {
    !crate::classify::is_screenshot(e)
        && crate::classify::type_family(&e.ext)
            .is_some_and(|family| ["Media", "Images", "Scripts", "Data"].contains(&family))
}

fn hold_scope(out: &mut ScanOutcome, start: usize, dir: &Path, scope: &DocumentScope) {
    if scope.marker.is_none() && !scope.unreadable && !scope.locked_sibling {
        return;
    }
    let candidates = out.entries.split_off(start);
    for e in candidates {
        let document = !e.is_dir && is_document_marker(&e.name);
        let nested = e.path.parent() != Some(dir);
        let link = observe_read("metadata", fs::symlink_metadata(&e.path))
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(true);
        if (scope.marker.is_some() || scope.unreadable)
            && (document || nested || e.is_dir || link || reference_file(&e))
        {
            if scope.unreadable {
                out.skipped_unreadable += 1;
            } else {
                let reason = if document {
                    crate::Untouched::ProjectDocument
                } else {
                    crate::Untouched::NearProjectDocument(scope.marker.clone().unwrap())
                };
                out.project_holds.push((e.path, reason));
            }
        } else if scope.locked_sibling && !nested && (document || reference_file(&e)) {
            // Narrow hold for a locked sibling folder: hold only direct
            // document-referenceable assets in the locked folder's parent
            // scope, with their own reason (never marking unrelated nested
            // candidates like PDFs in ordinary sibling directories unreadable).
            let reason = if document {
                crate::Untouched::ProjectDocument
            } else {
                crate::Untouched::NearLockedFolder
            };
            out.project_holds.push((e.path, reason));
        } else {
            out.entries.push(e);
        }
    }
}

/// Roots under which cloud sync agents operate. Presence triggers a refusal
/// unless the caller opts in.
const SYNC_MARKERS: &[&str] = &[
    "Library/Mobile Documents",
    "iCloud Drive",
    "Dropbox",
    "OneDrive",
    "Google Drive",
    "Sync.com",
    "pCloud Drive",
];

#[derive(Debug, Clone)]
pub struct ScanConfig {
    /// Leave files modified within this window alone. `None` disables it.
    ///
    /// Modified time, never accessed time. Spotlight, Time Machine and any
    /// backup agent touch atime just by looking, so a grace window keyed on
    /// atime would protect an entire folder forever after one reindex -- a
    /// guard that silently stops guarding. mtime changes when the person
    /// changes the file, which is the question being asked.
    pub grace: Option<std::time::Duration>,
    /// Recursion depth. 1 means the directory itself only.
    pub depth: u8,
    /// Refuse rather than warn when the root is inside a sync root.
    pub allow_sync: bool,
    /// Hard ceiling on entries. Above this, sweep refuses rather than churn.
    pub max_entries: usize,
    /// Treat every top-level item as one opaque unit: directories are returned
    /// as entries instead of being descended into, and symlinks are returned as
    /// links rather than skipped.
    ///
    /// sweep leaves this off. It organises *files*. Moving a symlink versus
    /// its target are different operations its plan cannot express. stash turns
    /// it on, because "clear this folder" is meaningless if a directory stays
    /// behind. Added when stash became the second caller.
    pub whole_units: bool,
    /// Include items that carry a Finder tag. Off by default: a tag is
    /// organisation the owner may be using, so a tagged item stays where it
    /// is and is only counted. Only `presence` of the tag attribute is asked;
    /// the tag names are never read.
    ///
    /// Every consumer of `ScanConfig::default()` therefore holds tagged items.
    /// stash is the one caller whose contract is to clear a folder, and it
    /// sets this to `true` explicitly.
    pub include_tagged: bool,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            depth: 1,
            // A day. Long enough to cover "I downloaded this this morning
            // and I am still using it", short enough that yesterday's clutter
            // is fair game.
            grace: Some(std::time::Duration::from_secs(24 * 60 * 60)),
            allow_sync: false,
            max_entries: 20_000,
            whole_units: false,
            include_tagged: false,
        }
    }
}

/// One item considered for organisation. A package directory is one entry, not
/// a subtree.
#[derive(Debug, Clone)]
pub struct Entry {
    pub path: PathBuf,
    /// File name as bytes-turned-string. Never logged unless explicitly asked.
    pub name: String,
    /// Lowercased extension without the dot, empty when absent.
    pub ext: String,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub is_dir: bool,
    /// True when this is an opaque package directory.
    pub is_package: bool,
}

#[derive(Debug)]
pub enum ScanError {
    NotADirectory(PathBuf),
    RefusedSystemLocation(PathBuf),
    RefusedSyncRoot(PathBuf),
    /// The root is a project: a package directory, or a folder holding a
    /// project file at its top level. Its contents belong to one piece of
    /// work and reference each other by relative path.
    /// The root is itself a download in progress: `movie.mp4.part`, or
    /// Safari's `movie.mp4.download/`. Refused for the same reason the file
    /// form is held back -- it is not finished arriving.
    RefusedInFlightRoot(PathBuf),

    RefusedProjectRoot {
        root: PathBuf,
        marker: String,
    },
    RefusedRunningAsRoot,
    TooManyEntries {
        found: usize,
        cap: usize,
    },
    /// The folder exists and the system refused to list it. Without this the
    /// walk counted one unreadable item and found nothing, so stash called the
    /// folder clear and review said it needed no organising.
    RootDenied {
        root: PathBuf,
        source: io::Error,
    },
    Io(io::Error),
}

/// Mechanism enforcing an OS-level immutable or append-only lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKind {
    /// Generic macOS flags (`UF_IMMUTABLE` / `SF_IMMUTABLE`, cleared via
    /// Finder / `chflags`) or Linux inode flags (`FS_IMMUTABLE_FL` /
    /// `FS_APPEND_FL`, cleared via `sudo chattr`).
    Standard,
    /// Linux `vfat`/`msdos` DOS system attribute (`ATTR_SYS`) enforced as
    /// `S_IMMUTABLE` by the `-o sys_immutable` mount option (inspected/cleared
    /// via `fatattr` / `sudo fatattr -s`, or by remounting without
    /// `sys_immutable`).
    FatSysImmutable,
}

/// Outcome of querying whether an entry carries an OS-level lock flag.
///
/// Guiding rule: return [`LockState::Unknown`] **only** when the filesystem
/// CAN enforce an immutable or append-only lock that we cannot read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockState {
    /// Confirmed locked by flag, carrying the mechanism so advice names the
    /// right tool (`chflags` / `chattr` vs `fatattr`).
    Locked(LockKind),
    /// Confirmed not locked (attributes clear, FAT `ATTR_SYS` clear or mount
    /// lacks `sys_immutable`, kernel source has no path setting `S_IMMUTABLE`/
    /// `S_APPEND`, or entry is not a regular file/directory).
    Unlocked,
    /// Network, FUSE (without `FS_IOC_GETFLAGS`), or host-shared volume where
    /// the server or daemon enforces locks we cannot locally inspect. Callers
    /// let items proceed and rely on move-time errors plus journal rollback.
    NotInspectable,
    /// Flag state could not be determined on a filesystem that CAN enforce an
    /// immutable or append-only lock (e.g. a denied or blocked read on Linux,
    /// unverified FAT mountinfo, or unknown filesystem). Callers must not
    /// treat this as provably unlocked.
    Unknown,
}

/// Whether the file or folder at `path` is confirmed locked. Missing or
/// unreadable paths return `false` here; callers that decide whether to move
/// or descend must use [`check_lock_at`] so unknown states are never assumed
/// unlocked.
pub fn is_locked(path: &Path) -> bool {
    matches!(check_lock_at(path), Ok(LockState::Locked(_)))
}

/// How many entries the count below reads before it stops. It only decides a
/// remark, so it must never hold up the stash on a very large folder.
const DOWNLOAD_COUNT_LIMIT: usize = 200_000;

/// How many downloads still in progress are at or under these items. A folder
/// that is itself a download is one and is not read further. Links are not
/// followed. Anything unreadable counts as nothing.
pub fn downloads_in_progress<'a>(items: impl IntoIterator<Item = &'a PathBuf>) -> usize {
    let mut pending: Vec<PathBuf> = items.into_iter().cloned().collect();
    let mut found = 0;
    let mut read = 0;
    while let Some(path) = pending.pop() {
        read += 1;
        if read > DOWNLOAD_COUNT_LIMIT {
            break;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if IN_FLIGHT_SUFFIXES.iter().any(|end| name.ends_with(end)) {
            found += 1;
            continue;
        }
        if fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir())
            && let Ok(entries) = fs::read_dir(&path)
        {
            pending.extend(entries.flatten().map(|entry| entry.path()));
        }
    }
    found
}

/// What a person can do about a denied read, by the errno that denied it. macOS
/// privacy protection gives EPERM, and file modes give EACCES. On Linux, EPERM
/// can come from immutable/append-only attributes or security policy. A denied
/// move has one more cause; see `problems::move_denied_advice` in etude-cli-support.
pub fn permission_advice(error: &io::Error) -> Option<&'static str> {
    match error.raw_os_error() {
        #[cfg(target_os = "linux")]
        Some(1) => Some(
            "Check file attributes with `lsattr` and permissions with `ls -ld`, then run this again.",
        ),
        #[cfg(not(target_os = "linux"))]
        Some(1) => Some(
            "macOS may be blocking the app running this command. Check System Settings > \
             Privacy & Security > Files & Folders for that app, then run this again.",
        ),
        Some(13) => Some("Check the owner and permissions with `ls -ld`, then run this again."),
        _ => None,
    }
}

impl ScanError {
    /// True for a deliberate safety refusal -- the scan could have
    /// proceeded but chose not to. False for a genuine I/O or input
    /// problem. Exit-code contract: refusals map to 2, everything else
    /// maps to 3 (see README's "Meaningful exit codes").
    pub fn is_refusal(&self) -> bool {
        matches!(
            self,
            ScanError::RefusedSystemLocation(_)
                | ScanError::RefusedProjectRoot { .. }
                | ScanError::RefusedInFlightRoot(_)
                | ScanError::RefusedSyncRoot(_)
                | ScanError::RefusedRunningAsRoot
                | ScanError::TooManyEntries { .. }
        )
    }
}

impl std::fmt::Display for ScanError {
    /// Paths are redacted here. Full paths appear only under `--explain`,
    /// which formats them deliberately. See THREAT-MODEL § T3. `RootDenied` is
    /// the exception: it names the folder the caller typed, because the fix
    /// depends on which folder was denied.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanError::RootDenied { root, source } => {
                write!(
                    f,
                    "cannot read {}: permission denied. Nothing was changed.",
                    root.display()
                )?;
                if let Some(advice) = permission_advice(source) {
                    write!(f, "\n{advice}")?;
                }
                Ok(())
            }
            ScanError::NotADirectory(p) => {
                write!(f, "not a directory: {}", crate::redact::path(p))
            }
            ScanError::RefusedSystemLocation(p) => {
                write!(
                    f,
                    "refused: system or credential location {}",
                    crate::redact::path(p)
                )
            }
            ScanError::RefusedInFlightRoot(root) => write!(
                f,
                "refused: {} is a download still in progress. Sweep it once it \
                 has finished arriving",
                crate::redact::path(root)
            ),
            ScanError::RefusedProjectRoot { root, marker } => {
                // "X is in it" is false when the folder IS X. A refusal that
                // misdescribes what it saw teaches the user the wrong shape of
                // the rule, and they go looking for a stray file that is not
                // there.
                let itself = root
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().as_ref() == marker.as_str());
                let because = if itself {
                    "it is a project bundle".to_string()
                } else {
                    format!("{marker} is in it")
                };
                // Only bundles and ROOT markers reach this refusal now. A
                // document marker at the scan root holds files instead of
                // refusing, so the document branch of this advice -- which
                // existed because "sweep the folder that contains it" pointed
                // at the #49 gap -- went dead and is gone.
                write!(
                    f,
                    "refused: {} looks like a project ({because}). Its files \
                     reference each other by relative path, so sorting them into type \
                     folders would break it. Sweep the folder that contains it instead",
                    crate::redact::path(root)
                )
            }
            ScanError::RefusedSyncRoot(p) => write!(
                f,
                "refused: {} is inside a cloud-synced folder; pass --allow-sync to override",
                crate::redact::path(p)
            ),
            ScanError::RefusedRunningAsRoot => write!(
                f,
                "refused: will not run as root. To allow it, for example in a container, set ETUDE_ALLOW_ROOT=1; system folders stay refused"
            ),
            ScanError::TooManyEntries { found, cap } => {
                write!(f, "refused: {found} items exceeds the {cap} item cap")
            }
            // The OS text, not the Rust category. See ApplyError::Io.
            ScanError::Io(e) => write!(f, "io error: {e}"),
        }
    }
}

#[derive(Debug)]
pub struct ScanOutcome {
    pub root: PathBuf,
    pub snapshot: Option<TreeSnapshot>,
    /// The grace window this scan ran with, carried so the plan applies the
    /// same one. The scan reports what is there; deciding a file is too
    /// recent to move is a planning decision, and it belongs where the other
    /// leave-it-alone decisions are made.
    pub grace: Option<std::time::Duration>,
    pub entries: Vec<Entry>,
    /// Shared document holds, excluded from the candidates of every caller.
    pub project_holds: Vec<(PathBuf, crate::Untouched)>,
    /// Paths refused during the walk, for the "what was inspected" report.
    pub skipped_hidden: usize,
    pub skipped_symlink: usize,
    /// Finder alias files held by the FinderInfo kIsAlias flag, without resolution.
    pub aliases_skipped: usize,
    /// Items held because they carry the immutable flag (`chflags uchg` or
    /// `schg`, `st_flags`). A locked folder is held whole and not entered. A
    /// count only; the flag is read from metadata the scan already holds.
    pub locked_skipped: usize,
    /// How many of those carry the system flag (`schg`), which only an
    /// administrator can clear. They need a different step.
    pub locked_system: usize,
    /// How many of those are Linux FAT `ATTR_SYS` + `sys_immutable` locks,
    /// which need `fatattr` / remount advice instead of `lsattr`/`chattr`.
    pub locked_fat: usize,
    /// Entries refused by POLICY: a credential/noise directory by name
    /// (`.ssh`, `node_modules`, ...) or an absolute system location
    /// (`/System`, `~/Library`, ...). sweep could have looked and chose not
    /// to. This is restraint, not a failure.
    pub skipped_system: usize,
    /// Directories `read_dir` could not even open: permission denied, a
    /// path too long for the OS, or any other I/O failure. This is NOT a
    /// policy choice: sweep tried to look and could not. Unlike
    /// `skipped_system`, this means the directory's contents are completely
    /// unaccounted for and MUST be disclosed, or "Scanned N items" silently
    /// claims completeness it does not have.
    pub skipped_unreadable: usize,
    /// Items left alone because they carry a Finder tag. A count only: tag
    /// names and the held items' paths are not retained.
    pub skipped_tagged: usize,
    /// The `include_tagged` this scan ran with, carried through the plan to
    /// apply, which re-checks tags at move time.
    pub include_tagged: bool,
    /// Directories not entered because they hold a project marker.
    ///
    /// Distinct from `skipped_system`: this is not policy about WHERE the
    /// directory is, it is a fact about what is in it. A folder holding a
    /// project file is one unit of work whose files reference each other, so
    /// sweep steps over it rather than into it.
    pub skipped_project: usize,

    /// Directories that are themselves a download in progress, like Safari's
    /// `movie.mp4.download/`. Counted apart from `skipped_project` because
    /// "left alone because it holds a project file" is not true of them, and
    /// a count under a reason that does not apply to it is the defect this
    /// repo keeps finding.
    pub skipped_in_flight: usize,

    /// Directories macOS treats as one item: `Song.band`, `MyMovie.fcpbundle`,
    /// a nested `.app`, and anything Spotlight reports as `com.apple.package`
    /// including a Pages document.
    ///
    /// Counted apart from `skipped_project` because "it holds a project file"
    /// is false of them. Named for `package`, not `bundle`, because the two
    /// paths that increment it are project bundles AND generic OS packages --
    /// and a Pages document is not a project bundle. Package is the term that
    /// is true of both.
    pub skipped_package: usize,
    /// True when the root sits inside a cloud-synced tree.
    pub root_is_synced: bool,
    /// The `allow_sync` this scan was actually run with. NOT derived from
    /// `root_is_synced`. A caller can pass `--allow-sync` on a root that
    /// turns out not to be synced at all. That consent must still be
    /// honoured later if a destination happens to look synced (e.g. a
    /// `sweep review` rename to a name that collides with a sync marker).
    /// `Plan::allow_sync` is copied from this field for exactly that reason.
    pub allow_sync: bool,
}

/// Recheck a member using the filename detectors and current object metadata.
pub(crate) fn eligible_member(path: &Path) -> io::Result<Entry> {
    let refused = || io::Error::other("plan member is no longer eligible; replan required");
    let meta = observe_read("metadata", fs::symlink_metadata(path))?;
    let name = path
        .file_name()
        .ok_or_else(refused)?
        .to_string_lossy()
        .into_owned();
    let e = Entry {
        path: path.to_path_buf(),
        name,
        ext: path
            .extension()
            .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default(),
        size: meta.len(),
        modified: meta.modified().ok(),
        is_dir: meta.is_dir(),
        is_package: meta.is_dir() && is_package(&path.file_name().unwrap().to_string_lossy()),
    };
    if is_hidden(&e.name)
        || never_enter(&e.name)
        || is_refused_system_location(path)
        || crate::classify::sensitive(&e).is_some()
        || IN_FLIGHT_SUFFIXES
            .iter()
            .any(|suffix| e.name.to_ascii_lowercase().ends_with(suffix))
        || (!e.is_dir && is_document_marker(&e.name))
        || !meta.is_file()
        || (e.is_dir && !matches!(project_marker_in(path), Ok(None)))
    {
        return Err(refused());
    }
    Ok(e)
}

/// Cache directory policy probes for one preflight, independent of plan claims.
#[derive(Default)]
pub(crate) struct MemberEligibility {
    directories: std::collections::HashMap<PathBuf, bool>,
    scopes: std::collections::HashMap<PathBuf, DocumentScope>,
}
impl MemberEligibility {
    pub(crate) fn check(&mut self, root: &Path, path: &Path) -> io::Result<()> {
        let e = eligible_member(path)?;
        // Explicit selections can originate outside the holding root.
        let boundary = if path.starts_with(root) {
            root
        } else {
            path.parent().unwrap_or(root)
        };
        for dir in path.ancestors().skip(1) {
            let safe = *self
                .directories
                .entry(dir.to_path_buf())
                .or_insert_with(|| {
                    let name = dir.file_name().unwrap_or_default().to_string_lossy();
                    let structural = fs::symlink_metadata(dir)
                        .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
                        && !is_hidden(&name)
                        && !never_enter(&name)
                        && !is_package(&name)
                        && !is_document_package(&name)
                        && !name_matches(&name, BUNDLE_MARKERS)
                        && !IN_FLIGHT_SUFFIXES
                            .iter()
                            .any(|suffix| name.to_ascii_lowercase().ends_with(suffix))
                        && !os_says_package(dir);
                    // A locked folder is held whole, like the scan, which
                    // never enters one. The kernel only guards a locked
                    // folder's own entries, so a member deeper inside could
                    // otherwise be renamed out of an unlocked subfolder.
                    // Anything but a confirmed or uninspectable-but-unlocked
                    // state holds it.
                    let unlocked = dir == boundary
                        || matches!(
                            check_lock_at(dir),
                            Ok(LockState::Unlocked | LockState::NotInspectable)
                        );
                    structural && unlocked && matches!(root_marker_in(dir), Ok(None))
                });
            if !safe {
                return Err(io::Error::other(
                    "plan member is inside a held directory; replan required",
                ));
            }
            let scope = self
                .scopes
                .entry(dir.to_path_buf())
                .or_insert_with(|| member_document_scope(boundary, dir));
            let held_by_doc = (scope.marker.is_some() || scope.unreadable)
                && (path.parent() != Some(dir)
                    || e.is_dir
                    || reference_file(&e)
                    || is_document_marker(&e.name));
            let held_by_locked_sibling = scope.locked_sibling
                && path.parent() == Some(dir)
                && (reference_file(&e) || is_document_marker(&e.name));
            if held_by_doc || held_by_locked_sibling {
                return Err(io::Error::other(
                    if held_by_locked_sibling && !held_by_doc {
                        "plan member is beside a locked folder whose documents may reference it; replan required"
                    } else {
                        "plan member is held by a project document; replan required"
                    },
                ));
            }
            if dir == boundary {
                break;
            }
        }
        Ok(())
    }
}

/// Is this filename a project DOCUMENT marker? Used by the plan to hold a
/// loose document and its reference surface rather than refusing the sweep.
pub fn is_document_marker(name: &str) -> bool {
    name_matches(name, DOCUMENT_MARKERS)
}

/// True when any component of `path` looks like a cloud-sync root.
pub fn is_synced(path: &Path) -> bool {
    sync_marker(path).is_some()
}

/// The text in this path that makes it look cloud-synced. The match is on the
/// whole path as text, so a local folder named "Dropbox notes" matches too; a
/// refusal shows this so the person can see why.
pub fn sync_marker(path: &Path) -> Option<&'static str> {
    let s = path.to_string_lossy();
    SYNC_MARKERS.iter().copied().find(|m| s.contains(m))
}

pub(crate) fn is_package(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    PACKAGE_SUFFIXES.iter().any(|s| lower.ends_with(s))
}

pub(crate) fn is_document_package(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    DOCUMENT_PACKAGE_SUFFIXES.iter().any(|s| lower.ends_with(s))
}

/// Whether `name` is a package's name (`Tool.app`, `Deck.key`) or a media
/// library's (`Wedding.fcpbundle`, `Song.band`, `Mix.logicx`), whatever is or
/// is not there under it. A plan never makes a folder with such a name, and
/// files are never put inside one. The library names are checked by name
/// because the OS knows them only where their app is installed, and never on
/// Linux.
pub fn is_package_name(name: &str) -> bool {
    is_package(name) || is_document_package(name) || name_matches(name, BUNDLE_MARKERS)
}

/// Whether the folder at `path` is one a scan moves or leaves whole: a
/// package by its name or by the system's answer, or a folder that holds a
/// project marker. A folder that cannot be listed counts, because "could not
/// ask" is not "no". Nothing is ever filed into such a folder.
pub fn is_whole_unit(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    is_package_name(&name) || os_says_package(path) || !matches!(project_marker_in(path), Ok(None))
}

/// Whether the folder at `path` is known to be one item: a package by its
/// name or by the system's answer, or a folder seen to hold a project marker.
/// Unlike `is_whole_unit`, a folder that cannot be listed does not count:
/// sweep's own groups, routes and mappings have always filed into a folder
/// the user may write but not list, and "could not ask" must not take that
/// away.
pub fn is_known_unit(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    is_package_name(&name)
        || os_says_package(path)
        || matches!(project_marker_in(path), Ok(Some(_)))
}

/// Is this directory a package, asked of the OS?
///
/// macOS answers generically: a `.logicx` reports a content-type tree
/// containing `com.apple.package`, with no list involved. Measured, including
/// its limit -- a `.fcpbundle` reports a plain folder on a machine where Final
/// Cut is not installed, because the OS only knows formats some app
/// registered.
///
/// ADDITIVE, never a replacement. The suffix list is the machine-independent
/// floor; this widens coverage on machines that have the apps. Swapping the
/// list for this would fail open exactly where the user is least likely to
/// notice: a video project on a machine without the editor.
///
/// Asked of LaunchServices through `kCFURLIsPackageKey`, not of Spotlight.
/// The first version ran `mdls`, which reads the Spotlight store: a folder
/// Spotlight has not imported yet -- every folder an AirDrop, an unzip or a
/// test fixture made a moment ago, and every folder on a Mac with indexing
/// off -- answered "could not find", and sweep walked INTO an `Example.pages`
/// and listed its `index.xml` as a loose file. Measured on a Mac without
/// Pages installed: LaunchServices still knows `.pages` is a package (the
/// system declares the iWork types), so the answer never needed the index.
/// `mdls` stays only as the fallback for a CoreFoundation call that fails.
#[cfg(target_os = "macos")]
fn os_says_package(path: &Path) -> bool {
    match macos_package::is_package(path) {
        Some(answer) => answer,
        None => mdls_says_package(path),
    }
}

#[cfg(target_os = "macos")]
fn mdls_command(path: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("/usr/bin/mdls");
    command.env_clear();
    command.env("PATH", "/usr/bin:/bin:/run/current-system/sw/bin");
    command.env("LC_ALL", "C");
    command
        .args(["-name", "kMDItemContentTypeTree", "-raw", "--"])
        .arg(path);
    command
}

#[cfg(target_os = "macos")]
fn mdls_says_package(path: &Path) -> bool {
    mdls_command(path)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("com.apple.package"))
        .unwrap_or(false)
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn mdls_fallback_uses_fixed_path_and_fixed_environment() {
    use std::ffi::OsStr;
    let cmd = mdls_command(Path::new("/tmp/-weird.pages"));
    assert_eq!(cmd.get_program(), OsStr::new("/usr/bin/mdls"));
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        vec![
            OsStr::new("-name"),
            OsStr::new("kMDItemContentTypeTree"),
            OsStr::new("-raw"),
            OsStr::new("--"),
            OsStr::new("/tmp/-weird.pages"),
        ]
    );
    let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.get_envs().collect();
    assert_eq!(envs.len(), 2, "unexpected mdls envs: {envs:?}");
    assert!(envs.contains(&(
        OsStr::new("PATH"),
        Some(OsStr::new("/usr/bin:/bin:/run/current-system/sw/bin"))
    )));
    assert!(envs.contains(&(OsStr::new("LC_ALL"), Some(OsStr::new("C")))));
}

#[cfg(target_os = "macos")]
mod macos_package {
    use std::ffi::c_void;
    use std::os::raw::c_uchar;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    type CFIndex = isize;
    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFURLRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFErrorRef = *mut c_void;
    type Boolean = c_uchar;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFURLIsPackageKey: CFStringRef;
        fn CFURLCreateFromFileSystemRepresentation(
            alloc: CFAllocatorRef,
            buffer: *const c_uchar,
            buf_len: CFIndex,
            is_directory: Boolean,
        ) -> CFURLRef;
        fn CFURLCopyResourcePropertyForKey(
            url: CFURLRef,
            key: CFStringRef,
            property_value_type_ref_ptr: *mut CFTypeRef,
            error: *mut CFErrorRef,
        ) -> Boolean;
        fn CFBooleanGetTypeID() -> usize;
        fn CFGetTypeID(cf: CFTypeRef) -> usize;
        fn CFBooleanGetValue(boolean: CFTypeRef) -> Boolean;
        fn CFRelease(cf: CFTypeRef);
    }

    /// `Some(answer)` from LaunchServices, or `None` when the question could
    /// not be asked (the caller falls back rather than guessing).
    pub fn is_package(path: &Path) -> Option<bool> {
        let bytes = path.as_os_str().as_bytes();
        // SAFETY: every pointer handed to CF is valid for the call; every
        // non-null CF object created or copied here is released exactly once
        // on every path, and the value is type-checked before it is read.
        unsafe {
            let url = CFURLCreateFromFileSystemRepresentation(
                std::ptr::null(),
                bytes.as_ptr(),
                bytes.len() as CFIndex,
                1,
            );
            if url.is_null() {
                return None;
            }
            let mut value: CFTypeRef = std::ptr::null();
            let mut error: CFErrorRef = std::ptr::null_mut();
            let ok =
                CFURLCopyResourcePropertyForKey(url, kCFURLIsPackageKey, &mut value, &mut error);
            CFRelease(url);
            if !error.is_null() {
                CFRelease(error as CFTypeRef);
            }
            if ok == 0 || value.is_null() {
                if !value.is_null() {
                    CFRelease(value);
                }
                return None;
            }
            let answer = if CFGetTypeID(value) == CFBooleanGetTypeID() {
                Some(CFBooleanGetValue(value) != 0)
            } else {
                None
            };
            CFRelease(value);
            answer
        }
    }
}

/// Linux has no OS-level directory-package registry analogous to macOS
/// LaunchServices (`kCFURLIsPackageKey` / `com.apple.package`): desktop apps
/// and document containers are single files (ELF, AppImage, OpenDocument ZIP)
/// rather than opaque directory bundles. `mdls` is never compiled or spawned
/// on Linux. Suffix rules (`PACKAGE_SUFFIXES`, `DOCUMENT_PACKAGE_SUFFIXES`,
/// `BUNDLE_MARKERS`) still hold copied macOS bundles and iWork directory
/// packages (e.g. `Foo.app`, `Track.logicx`, `Report.pages/`, `Budget.numbers/`,
/// `Deck.key/`) whole.
#[cfg(not(target_os = "macos"))]
fn os_says_package(_path: &Path) -> bool {
    false
}

fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// Per-volume top-directory trash `<topdir>/.Trash-<uid>` from the FreeDesktop
/// Trash Specification 1.0 (<https://specifications.freedesktop.org/trash/1.0/>,
/// section "Trash directories" (2)), where `<uid>` is a numeric user ID.
/// Matched case-insensitively so FAT/exFAT removable volumes are covered too.
/// (`<topdir>/.Trash/<uid>` from section (1) is already covered by `.Trash` in
/// `NEVER_ENTER`.)
#[cfg(any(target_os = "linux", test))]
fn is_freedesktop_volume_trash_name(name: &str) -> bool {
    let Some(prefix) = name.as_bytes().get(..7) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case(b".trash-") {
        return false;
    }
    let uid = &name[7..];
    !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit())
}

fn never_enter(name: &str) -> bool {
    let common = NEVER_ENTER.iter().any(|d| d.eq_ignore_ascii_case(name));
    #[cfg(target_os = "linux")]
    {
        common || is_freedesktop_volume_trash_name(name)
    }
    #[cfg(not(target_os = "linux"))]
    {
        common
    }
}

/// Absolute system roots refused outright, regardless of `$HOME`. `/Library`
/// is the system-wide counterpart to `$HOME/Library` (LaunchDaemons, root-
/// owned Application Support, etc.). It is a different directory from any
/// user's home Library, but no less sensitive.
#[cfg(not(target_os = "linux"))]
const SYSTEM_ROOTS: &[&str] = &["/System", "/Applications", "/Library"];
/// The directories the system owns, from the Filesystem Hierarchy Standard
/// 3.0 (https://refspecs.linuxfoundation.org/FHS_3.0/fhs-3.0.txt), section 3.2
/// "Requirements" and 3.3 "Specific Options" for the root filesystem, and
/// 6.1.5 and 6.1.7 for Linux's /proc and /sys. lib<qual> (3.10) covers the
/// /lib32, /lib64 and /libx32 forms. Left open, because they hold people's
/// and agents' own files: /home, /root, /tmp, /srv, /mnt and /media.
#[cfg(target_os = "linux")]
const SYSTEM_ROOTS: &[&str] = &[
    "/bin", "/boot", "/dev", "/etc", "/lib", "/lib32", "/lib64", "/libx32", "/opt", "/proc",
    "/run", "/sbin", "/sys", "/usr", "/var",
];

/// Whether this process may organise files while running as root. Root is
/// refused unless the person says otherwise with ETUDE_ALLOW_ROOT=1: a
/// container or agent sandbox often runs as root and nothing else. The
/// variable only lifts this one refusal; every system location above is
/// refused for root exactly as for anyone else, and the check never reads
/// HOME or any other variable to decide what is protected.
pub fn root_refused(uid: u32, allow_root: Option<&std::ffi::OsStr>) -> bool {
    uid == 0 && allow_root != Some(std::ffi::OsStr::new("1"))
}

#[cfg(unix)]
fn refuse_root() -> Result<(), ScanError> {
    // SAFETY: getuid reads a process property and takes no pointers.
    let uid = unsafe { libc_getuid() };
    if root_refused(uid, std::env::var_os("ETUDE_ALLOW_ROOT").as_deref()) {
        return Err(ScanError::RefusedRunningAsRoot);
    }
    Ok(())
}

/// Home trash directory from the FreeDesktop Trash Specification 1.0
/// (<https://specifications.freedesktop.org/trash/1.0/>, section "Trash
/// directories"): `$XDG_DATA_HOME/Trash`, defaulting to
/// `$HOME/.local/share/Trash` when `$XDG_DATA_HOME` is unset, empty, or
/// relative (XDG Base Directory Specification v0.8,
/// <https://specifications.freedesktop.org/basedir-spec/0.8/>).
///
/// The default `.local/share/Trash` consecutive component sequence is also
/// matched fail-closed regardless of `$HOME` or `$XDG_DATA_HOME`, so an unset
/// or redirected environment variable cannot expose a user's default Trash.
#[cfg(any(target_os = "linux", test))]
fn is_freedesktop_home_trash_with(
    path: &Path,
    xdg_data_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> bool {
    let comps: Vec<_> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    if comps
        .windows(3)
        .any(|w| w[0] == ".local" && w[1] == "share" && w[2] == "Trash")
    {
        return true;
    }
    let matches_trash_dir = |base: &Path| {
        let trash = base.join("Trash");
        if path.starts_with(&trash) {
            return true;
        }
        if let Ok(canon_base) = fs::canonicalize(base)
            && path.starts_with(canon_base.join("Trash"))
        {
            return true;
        }
        false
    };
    if let Some(xdg) = xdg_data_home
        && !xdg.is_empty()
    {
        let base = Path::new(xdg);
        if base.is_absolute() && matches_trash_dir(base) {
            return true;
        }
    }
    if let Some(home) = home
        && !home.is_empty()
    {
        let base = Path::new(home).join(".local").join("share");
        if base.is_absolute() && matches_trash_dir(&base) {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn is_freedesktop_home_trash(path: &Path) -> bool {
    is_freedesktop_home_trash_with(
        path,
        std::env::var_os("XDG_DATA_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// Whether `path` is a system location that is never organised.
///
/// On macOS, a `Library` component is refused wherever it appears (without
/// consulting `$HOME`, which could lie and fail open), unless immediately
/// followed by `Mobile Documents` (iCloud Drive). That rule is macOS-only: on
/// Linux, `Library` is an ordinary user folder name.
///
/// On Linux, FHS system roots and the FreeDesktop home trash
/// (`$XDG_DATA_HOME/Trash`, default `~/.local/share/Trash`) are refused here;
/// per-volume `.Trash/$uid` and `.Trash-$uid` are refused via `never_enter`.
fn is_refused_system_location(path: &Path) -> bool {
    // The filesystem root itself: every system folder is one level below it.
    if path == Path::new("/") {
        return true;
    }
    if SYSTEM_ROOTS.iter().any(|r| path.starts_with(r)) {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        let comps: Vec<_> = path
            .components()
            .filter_map(|c| match c {
                Component::Normal(n) => Some(n.to_string_lossy().to_string()),
                _ => None,
            })
            .collect();
        for (i, c) in comps.iter().enumerate() {
            if c.eq_ignore_ascii_case("Library") {
                let is_icloud = comps
                    .get(i + 1)
                    .is_some_and(|n| n.eq_ignore_ascii_case("Mobile Documents"));
                if !is_icloud {
                    return true;
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    if is_freedesktop_home_trash(path) {
        return true;
    }
    false
}

/// Why a path counts as a location that is never organised, in the terms of the
/// rule itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefusedLocation {
    /// The path is at or under one of the absolute system roots.
    SystemRoot(&'static str),
    /// A component of the path has a refused name, wherever it appears.
    NamedFolder(String),
}

/// Which rule refuses `path`, or `None` when none does.
pub fn refused_location(path: &Path) -> Option<RefusedLocation> {
    let names = || {
        path.components().filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().to_string()),
            _ => None,
        })
    };
    if let Some(name) = names().find(|name| never_enter(name)) {
        return Some(RefusedLocation::NamedFolder(name));
    }
    if path == Path::new("/") {
        return Some(RefusedLocation::SystemRoot("/"));
    }
    if let Some(root) = SYSTEM_ROOTS.iter().find(|r| path.starts_with(r)) {
        return Some(RefusedLocation::SystemRoot(root));
    }
    #[cfg(target_os = "macos")]
    if is_refused_system_location(path) {
        let library = names().find(|name| name.eq_ignore_ascii_case("Library"))?;
        return Some(RefusedLocation::NamedFolder(library));
    }
    #[cfg(target_os = "linux")]
    if is_freedesktop_home_trash(path) {
        return Some(RefusedLocation::NamedFolder("Trash".to_owned()));
    }
    None
}

/// Resolve one explicitly chosen object without enumerating its parent or children.
/// Parent aliases resolve for overlap checks; a terminal symlink remains the chosen link.
pub fn selected_object(path: &Path) -> Result<(PathBuf, fs::Metadata), ScanError> {
    #[cfg(unix)]
    refuse_root()?;
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_err(ScanError::Io)?.join(path)
    };
    let resolved = if let Some(name) = absolute.file_name() {
        let parent = absolute.parent().unwrap_or(Path::new("/"));
        observe_read("selection_parent_metadata", parent.canonicalize())
            .map_err(ScanError::Io)?
            .join(name)
    } else {
        observe_read("selection_parent_metadata", absolute.canonicalize()).map_err(ScanError::Io)?
    };
    if is_refused_system_location(&resolved)
        || resolved
            .components()
            .any(|c| matches!(c, Component::Normal(name) if never_enter(&name.to_string_lossy())))
    {
        return Err(ScanError::RefusedSystemLocation(resolved));
    }
    let metadata = observe_read("selection_metadata", fs::symlink_metadata(&resolved))
        .map_err(ScanError::Io)?;
    if metadata.file_type().is_symlink() {
        return Ok((resolved, metadata));
    }
    let canonical = observe_read("selection_parent_metadata", resolved.canonicalize())
        .map_err(ScanError::Io)?;
    if is_refused_system_location(&canonical) {
        return Err(ScanError::RefusedSystemLocation(canonical));
    }
    let checked = observe_read("selection_metadata", fs::symlink_metadata(&canonical))
        .map_err(ScanError::Io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (metadata.dev(), metadata.ino()) != (checked.dev(), checked.ino()) {
            return Err(ScanError::Io(io::Error::other(
                "it changed while it was being checked",
            )));
        }
    }
    Ok((canonical, checked))
}

/// Walk `root` and return the entries eligible for organisation.
///
/// Safety rules enforced here:
/// - never descends into a hidden or credential-bearing directory
/// - never follows a symlink whose target escapes `root`
/// - treats package directories as single opaque entries
/// - caps depth and total entries
pub fn scan(root: &Path, cfg: &ScanConfig) -> Result<ScanOutcome, ScanError> {
    scan_inner(root, cfg, false)
}

/// Scan for an immediate apply; exported previews retain strict metadata validation.
pub fn scan_for_live_apply(root: &Path, cfg: &ScanConfig) -> Result<ScanOutcome, ScanError> {
    scan_inner(root, cfg, true)
}

fn scan_inner(root: &Path, cfg: &ScanConfig, live: bool) -> Result<ScanOutcome, ScanError> {
    // A filesystem-mutating tool running as root is a blast radius nobody
    // asked for, unless they asked: see root_refused.
    #[cfg(unix)]
    refuse_root()?;

    let root = root.canonicalize().map_err(ScanError::Io)?;
    if !root.is_dir() {
        return Err(ScanError::NotADirectory(root));
    }

    // Refuse credential/noise directories outright, by name, anywhere in
    // the path.
    for comp in root.components() {
        if let Component::Normal(c) = comp {
            let s = c.to_string_lossy();
            if never_enter(&s) {
                return Err(ScanError::RefusedSystemLocation(root.clone()));
            }
        }
    }

    // Refuse system locations outright, by absolute position. See
    // `is_refused_system_location`.
    if is_refused_system_location(&root) {
        return Err(ScanError::RefusedSystemLocation(root.clone()));
    }

    // A project as the SCAN ROOT is the case depth alone cannot cover. Not
    // descending protects a project that sits inside the folder being swept;
    // it does nothing when the project IS that folder, which is what happens
    // when someone cd's into their track and runs the tidy tool. Its bounces
    // and renders are the immediate children then, and they would move.
    let root_name = root
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    // Before the package check: on this Mac a movie.mp4.download/ is reported
    // as a package and would be refused under "it is a project bundle", which
    // is false. On any other platform os_says_package is always false and the
    // same root sweeps its own partial members into a Media group.
    let lower_root = root_name.to_ascii_lowercase();
    if IN_FLIGHT_SUFFIXES
        .iter()
        .any(|suffix| lower_root.ends_with(suffix))
    {
        return Err(ScanError::RefusedInFlightRoot(root.clone()));
    }
    if is_package(&root_name) || is_document_package(&root_name) || os_says_package(&root) {
        // The root's own name, not a synthetic label. The message decides
        // between "X is in it" and "it is a project bundle" by comparing the
        // marker against the root's name, and a synthetic string never
        // matched -- so a .band root was told a package directory was inside
        // it when the directory WAS the package.
        return Err(ScanError::RefusedProjectRoot {
            root: root.clone(),
            marker: root_name.clone(),
        });
    }
    // The root is itself a project bundle. Being inside a project is being
    // inside a project regardless of which argument the user typed.
    if name_matches(&root_name, BUNDLE_MARKERS) {
        return Err(ScanError::RefusedProjectRoot {
            root: root.clone(),
            marker: root_name.clone(),
        });
    }
    // ROOT markers only. A Cargo.toml or project.godot at the top level means
    // this folder IS a project by definition, and sorting it would break it.
    // A DOCUMENT marker (.flp, .blend) does not mean that: in a Downloads or
    // Desktop folder it is usually a stray file that arrived alone, and
    // refusing the whole sweep over it was the first thing a professional
    // tester hit. Documents are collected below and handled by the plan --
    // the document stays put, and so does everything it could reference.
    if let Ok(Some(marker)) = root_marker_in(&root) {
        return Err(ScanError::RefusedProjectRoot {
            root: root.clone(),
            marker,
        });
    }

    let root_is_synced = is_synced(&root);
    if root_is_synced && !cfg.allow_sync {
        return Err(ScanError::RefusedSyncRoot(root.clone()));
    }

    if let Err(source) = observe_read("directory_enumeration", fs::read_dir(&root))
        && source.kind() == io::ErrorKind::PermissionDenied
    {
        return Err(ScanError::RootDenied { root, source });
    }

    let snapshot = match TreeSnapshot::capture_for_config(&root, cfg) {
        Ok(snapshot) => Some(snapshot),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => None,
        Err(error) => return Err(ScanError::Io(error)),
    };

    let mut out = ScanOutcome {
        root: root.clone(),
        snapshot,
        grace: cfg.grace,
        entries: Vec::new(),
        project_holds: Vec::new(),
        skipped_hidden: 0,
        skipped_symlink: 0,
        aliases_skipped: 0,
        locked_skipped: 0,
        locked_system: 0,
        locked_fat: 0,
        skipped_system: 0,
        skipped_project: 0,
        skipped_in_flight: 0,
        skipped_package: 0,
        skipped_unreadable: 0,
        skipped_tagged: 0,
        include_tagged: cfg.include_tagged,
        root_is_synced,
        allow_sync: cfg.allow_sync,
    };

    // Visited device+inode pairs close the symlink-cycle case.
    let mut visited: HashSet<(u64, u64)> = HashSet::new();
    walk(&root, &root, 0, cfg, &mut out, &mut visited)?;
    if out.snapshot.as_ref().is_some_and(|snapshot| {
        if live {
            snapshot.validate_live().is_err()
        } else {
            snapshot.validate().is_err()
        }
    }) {
        out.snapshot = None;
    }

    if out.entries.len() > cfg.max_entries {
        return Err(ScanError::TooManyEntries {
            found: out.entries.len(),
            cap: cfg.max_entries,
        });
    }
    // Deterministic order. A plan must be byte-identical across runs.
    out.entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn walk(
    root: &Path,
    dir: &Path,
    depth: u8,
    cfg: &ScanConfig,
    out: &mut ScanOutcome,
    visited: &mut HashSet<(u64, u64)>,
) -> Result<(), ScanError> {
    if depth >= cfg.depth.min(8) {
        return Ok(());
    }

    let rd = match observe_read("directory_enumeration", fs::read_dir(dir)) {
        Ok(rd) => rd,
        Err(_) => {
            // A genuine I/O failure, not a policy refusal. sweep tried to
            // read this directory and could not. Counted separately from
            // `skipped_system` so a caller can tell "sweep declined to
            // look" apart from "sweep could not see". Its contents are
            // completely unaccounted for.
            out.skipped_unreadable += 1;
            return Ok(());
        }
    };

    let start = out.entries.len();
    let mut scope = DocumentScope::default();
    let mut items = Vec::new();
    let mut children = Vec::new();
    for item in rd {
        let item = match observe_read("directory_entry", item) {
            Ok(item) => item,
            Err(_) => {
                scope.unreadable = true;
                continue;
            }
        };
        items.push(item);
    }
    // Snapshot first: probing one child must not make another disappear from
    // the enumeration that supplies our traversal and final recheck paths.
    items.sort_by_key(|item| item.file_name());
    scope.merge(document_scope(root, dir));
    for item in &items {
        let name = item.file_name().to_string_lossy().into_owned();
        if !is_hidden(&name)
            && !never_enter(&name)
            && item.file_type().map(|t| t.is_dir()).unwrap_or(true)
            && !is_package(&name)
            && !name_matches(&name, BUNDLE_MARKERS)
            && !is_document_package(&name)
            && !IN_FLIGHT_SUFFIXES
                .iter()
                .any(|s| name.to_ascii_lowercase().ends_with(s))
        {
            // Never enter a locked folder (or one whose lock state cannot be
            // verified) even for document-marker enumeration. A locked folder
            // narrows protection to direct reference-family siblings in this
            // parent scope (rather than marking unrelated nested files
            // unreadable); an unknown/errored lock state marks the scope
            // unreadable.
            let child_path = item.path();
            match check_lock_at(&child_path) {
                Ok(LockState::Unlocked | LockState::NotInspectable) => {}
                Ok(LockState::Locked(_)) => {
                    scope.locked_sibling = true;
                    continue;
                }
                Ok(LockState::Unknown) | Err(_) => {
                    scope.unreadable = true;
                    continue;
                }
            }
            #[cfg(test)]
            BEFORE_CHILD_DOCUMENT_PROBE.with(|hook| {
                if let Some(hook) = hook.borrow_mut().take() {
                    hook(&child_path);
                }
            });
            children.push(child_path.clone());
            scope.merge(document_scope(root, &child_path));
        }
    }
    #[cfg(test)]
    AFTER_DOCUMENT_PROBE.with(|hook| {
        if let Some(hook) = hook.borrow_mut().take() {
            hook(dir);
        }
    });
    for item in items {
        let path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();

        // symlink_metadata does not follow. This is the TOCTOU-safe read.
        let meta = match observe_read("metadata", fs::symlink_metadata(&path)) {
            Ok(m) => m,
            Err(_) => continue,
        };

        if meta.file_type().is_symlink() {
            if cfg.whole_units {
                // Move the link itself. No target is followed, so an escaping
                // or cyclic link is inert. It is just a small file to relocate.
                out.entries.push(Entry {
                    path,
                    name,
                    ext: String::new(),
                    size: meta.len(),
                    modified: meta.modified().ok(),
                    is_dir: false,
                    is_package: false,
                });
                continue;
            }
            // Sweep skips links without resolving their targets.
            out.skipped_symlink += 1;
            continue;
        }

        if is_hidden(&name) {
            out.skipped_hidden += 1;
            continue;
        }
        if never_enter(&name) {
            out.skipped_system += 1;
            continue;
        }
        // A locked item cannot be renamed and a locked folder cannot have
        // entries moved out of it, so neither is a candidate. On macOS the
        // flag comes from metadata already read above; on Linux it is read
        // from the inode via `statx(2)` (with a safe `O_PATH` + `FS_IOC_GETFLAGS`
        // fallback). An unknown or errored flag read is held as unreadable
        // rather than assumed unlocked.
        match check_lock_entry(&path, &meta) {
            Ok(LockState::Locked(kind)) => {
                out.locked_skipped += 1;
                if has_system_flag(&meta) {
                    out.locked_system += 1;
                }
                if kind == LockKind::FatSysImmutable {
                    out.locked_fat += 1;
                }
                continue;
            }
            Ok(LockState::Unlocked | LockState::NotInspectable) => {}
            Ok(LockState::Unknown) | Err(_) => {
                out.skipped_unreadable += 1;
                continue;
            }
        }
        if !cfg.whole_units && meta.is_file() {
            match is_finder_alias(&path) {
                Ok(true) => {
                    out.aliases_skipped += 1;
                    continue;
                }
                Ok(false) => {}
                Err(_) => {
                    out.skipped_unreadable += 1;
                    continue;
                }
            }
        }

        if is_refused_system_location(&path) {
            out.skipped_system += 1;
            continue;
        }

        let is_dir = meta.is_dir();
        let pkg = is_dir && (is_package(&name) || cfg.whole_units);

        if is_dir && cfg.whole_units {
            match project_marker_in(&path) {
                Ok(Some(_)) => {
                    out.skipped_project += 1;
                    continue;
                }
                Err(Unreadable) => {
                    out.skipped_unreadable += 1;
                    continue;
                }
                Ok(None) => {}
            }
        }
        if is_dir && !pkg {
            // A child directory holding a project marker is not entered. The
            // root check alone was not enough: it protects someone standing
            // IN their project, and does nothing for someone sweeping the
            // folder their projects live in with --depth. Verified before
            // this existed -- a Downloads folder holding a Godot project,
            // scanned at depth 2, produced an Images group of that project's
            // captures while its project.godot sat listed as ungrouped.
            //
            // Stepping over it, rather than refusing the whole scan, is the
            // difference between the root case and this one: the folder being
            // swept is ordinary and its own loose files are fair game. Only
            // the project inside it is off limits.
            // A download in progress can be a DIRECTORY. Safari writes
            // movie.mp4.download/ with the partial data inside it, and macOS
            // reports it as a package. Descending into one proposed its three
            // partial members as a Media group -- the plan's in-flight check
            // only ever sees files, so nothing else was going to catch it.
            let lower_name = name.to_ascii_lowercase();
            if IN_FLIGHT_SUFFIXES
                .iter()
                .any(|suffix| lower_name.ends_with(suffix))
            {
                out.skipped_in_flight += 1;
                continue;
            }
            if os_says_package(&path) || is_document_package(&name) {
                out.skipped_package += 1;
                continue;
            }
            // A bundle is a unit: step over it, never into it.
            if name_matches(&name, BUNDLE_MARKERS) {
                out.skipped_package += 1;
                continue;
            }
            match project_marker_in(&path) {
                Ok(Some(_)) => {
                    out.skipped_project += 1;
                    continue;
                }
                // Could not be asked. Step over it and count it for what it
                // is, rather than guessing either way.
                Err(Unreadable) => {
                    out.skipped_unreadable += 1;
                    continue;
                }
                Ok(None) => {}
            }
            // A tagged folder is held whole and not entered. The probe asks
            // about this directory entry only (no symlink following).
            if !cfg.include_tagged && hold_for_tag_probe(has_finder_tag(&path), out) {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if !visited.insert((meta.dev(), meta.ino())) {
                    continue; // already seen: cycle
                }
            }
            walk(root, &path, depth + 1, cfg, out, visited)?;
            continue;
        }

        // A file or an opaque unit. The refusals above keep their own
        // accounting; a tagged item that reaches here is held and counted.
        if !cfg.include_tagged && hold_for_tag_probe(has_finder_tag(&path), out) {
            continue;
        }

        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();

        out.entries.push(Entry {
            path,
            name,
            ext,
            size: meta.len(),
            modified: meta.modified().ok(),
            is_dir,
            is_package: pkg,
        });
    }
    // Repeat every pre-scan path, including one that disappeared and returned.
    // Filtering after traversal also retracts assets visited before a holder.
    scope.merge(document_scope(root, dir));
    for child in children {
        match check_lock_at(&child) {
            Ok(LockState::Unlocked | LockState::NotInspectable) => {
                scope.merge(document_scope(root, &child));
            }
            Ok(LockState::Locked(_)) => {
                scope.locked_sibling = true;
            }
            Ok(LockState::Unknown) | Err(_) => {
                scope.unreadable = true;
            }
        }
    }
    hold_scope(out, start, dir, &scope);
    Ok(())
}

#[cfg(test)]
type ProbeHook = Box<dyn FnOnce(&Path)>;
#[cfg(test)]
thread_local! {
    static BEFORE_CHILD_DOCUMENT_PROBE: std::cell::RefCell<Option<ProbeHook>> = const { std::cell::RefCell::new(None) };
    static AFTER_DOCUMENT_PROBE: std::cell::RefCell<Option<ProbeHook>> = const { std::cell::RefCell::new(None) };
}

/// Apply the count-only tag policy to a presence probe. An unknown answer is
/// not "untagged": a probe that fails for a reason other than the attribute
/// being absent holds the item and counts it as unreadable.
fn hold_for_tag_probe(probe: io::Result<bool>, out: &mut ScanOutcome) -> bool {
    match probe {
        Ok(true) => {
            out.skipped_tagged += 1;
            true
        }
        Ok(false) => false,
        Err(_) => {
            out.skipped_unreadable += 1;
            true
        }
    }
}

#[cfg(target_os = "macos")]
const UF_IMMUTABLE: u32 = 0x0000_0002;
#[cfg(target_os = "macos")]
const SF_IMMUTABLE: u32 = 0x0002_0000;

/// Whether the immutable flag is set: user (Finder's Locked box, `chflags uchg`)
/// or system (`chflags schg`). Read from `st_flags` in metadata already fetched,
/// so the question costs no syscall of its own.
#[cfg(target_os = "macos")]
pub fn has_lock_flag(meta: &fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    flags_lock(meta.st_flags())
}

#[cfg(target_os = "macos")]
fn flags_lock(flags: u32) -> bool {
    flags & (UF_IMMUTABLE | SF_IMMUTABLE) != 0
}

#[cfg(target_os = "macos")]
fn flags_system_lock(flags: u32) -> bool {
    flags & SF_IMMUTABLE != 0
}

/// Other platforms have no `st_flags` in `stat(2)`; Linux inode flags are
/// queried via [`check_lock_at`].
#[cfg(not(target_os = "macos"))]
pub fn has_lock_flag(_: &fs::Metadata) -> bool {
    false
}

#[cfg(target_os = "linux")]
fn from_linux_lock_state(state: crate::linux_iflags::LockState) -> LockState {
    match state {
        crate::linux_iflags::LockState::Locked(crate::linux_iflags::LockKind::Standard) => {
            LockState::Locked(LockKind::Standard)
        }
        crate::linux_iflags::LockState::Locked(crate::linux_iflags::LockKind::FatSysImmutable) => {
            LockState::Locked(LockKind::FatSysImmutable)
        }
        crate::linux_iflags::LockState::Unlocked => LockState::Unlocked,
        crate::linux_iflags::LockState::NotInspectable => LockState::NotInspectable,
        crate::linux_iflags::LockState::Unknown => LockState::Unknown,
    }
}

/// Query lock state for `path` using already-fetched `meta` where possible.
fn check_lock_entry(path: &Path, meta: &fs::Metadata) -> io::Result<LockState> {
    #[cfg(target_os = "macos")]
    {
        let _ = path;
        Ok(if has_lock_flag(meta) {
            LockState::Locked(LockKind::Standard)
        } else {
            LockState::Unlocked
        })
    }
    #[cfg(target_os = "linux")]
    {
        let _ = meta;
        crate::linux_iflags::check_lock_at(path).map(from_linux_lock_state)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (path, meta);
        Ok(LockState::Unlocked)
    }
}

/// Whether the entry at `path` carries the system flag, which only an
/// administrator can clear: Finder's Locked box and `chflags nouchg` do not.
pub fn has_system_lock_flag(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| has_system_flag(&meta))
}

#[cfg(target_os = "macos")]
fn has_system_flag(meta: &fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    flags_system_lock(meta.st_flags())
}

#[cfg(not(target_os = "macos"))]
fn has_system_flag(_: &fs::Metadata) -> bool {
    false
}

/// Query whether the entry at `path` is locked by flag, without following links.
/// On macOS this is one `lstat`; on Linux it uses `statx(2)` relative to a
/// pinned parent directory descriptor (falling back safely to `O_PATH` +
/// `fstatfs` + verified `/proc/self/fd` reopen + `FS_IOC_GETFLAGS` /
/// `FAT_IOCTL_GET_ATTRIBUTES` only when `statx` cannot answer).
///
/// Guiding rule: returns [`LockState::Unknown`] only when the filesystem CAN
/// enforce an immutable or append-only lock that we cannot read.
pub fn check_lock_at(path: &Path) -> io::Result<LockState> {
    #[cfg(target_os = "macos")]
    {
        let meta = fs::symlink_metadata(path)?;
        Ok(if has_lock_flag(&meta) {
            LockState::Locked(LockKind::Standard)
        } else {
            LockState::Unlocked
        })
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux_iflags::check_lock_at(path).map(from_linux_lock_state)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = fs::symlink_metadata(path)?;
        Ok(LockState::Unlocked)
    }
}

/// Query whether the pinned descriptor `fd` is locked by flag without any
/// pathname re-lookup.
#[cfg(unix)]
pub(crate) fn check_lock_fd(fd: std::os::fd::RawFd) -> io::Result<LockState> {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::BorrowedFd;
        // SAFETY: caller guarantees `fd` is open for the duration of this call.
        let dup = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?;
        let file = fs::File::from(dup);
        let meta = observe_read("metadata", file.metadata())?;
        Ok(if has_lock_flag(&meta) {
            LockState::Locked(LockKind::Standard)
        } else {
            LockState::Unlocked
        })
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux_iflags::check_lock_fd(fd).map(from_linux_lock_state)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = fd;
        Ok(LockState::Unlocked)
    }
}

/// Boolean helper over [`check_lock_at`]: `Locked` -> `Ok(true)`,
/// `Unlocked | NotInspectable` -> `Ok(false)`, `Unknown` -> `Err(PermissionDenied)`.
pub fn is_locked_at(path: &Path) -> io::Result<bool> {
    match check_lock_at(path)? {
        LockState::Locked(_) => Ok(true),
        LockState::Unlocked | LockState::NotInspectable => Ok(false),
        LockState::Unknown => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "could not verify lock attributes",
        )),
    }
}

/// Read only FinderInfo, never the alias payload or its target. Finder's
/// kIsAlias is bit 15 of the big-endian flags word at byte offset 8.
#[cfg(target_os = "macos")]
fn is_finder_alias(path: &Path) -> io::Result<bool> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::other("path contains a NUL byte"))?;
    let mut info = [0u8; 32];
    // SAFETY: valid C strings and a writable 32-byte buffer; no link following.
    let result = unsafe {
        getxattr(
            path.as_ptr(),
            c"com.apple.FinderInfo".as_ptr(),
            info.as_mut_ptr().cast(),
            info.len(),
            0,
            XATTR_NOFOLLOW,
        )
    };
    let outcome = if result == info.len() as isize {
        Ok(u16::from_be_bytes([info[8], info[9]]) & 0x8000 != 0)
    } else if result >= 0 {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid FinderInfo length",
        ))
    } else {
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(ENOATTR) | Some(ENOTSUP) => Ok(false),
            _ => Err(error),
        }
    };
    observe_read("metadata", outcome)
}

#[cfg(not(target_os = "macos"))]
fn is_finder_alias(_: &Path) -> io::Result<bool> {
    Ok(false)
}

/// Whether Finder attached at least one tag to this directory entry.
///
/// Asks for the attribute's length only, through a zero-length buffer, so the
/// value (tag names and colours) is never copied into this process. Finder
/// comments live in a different attribute that nothing here names. The probe
/// does not follow symlinks. A volume that cannot hold attributes (`ENOTSUP`)
/// has no tags, so it reads as untagged; any other failure is an error and
/// the caller holds the item.
#[cfg(target_os = "macos")]
pub fn has_finder_tag(path: &Path) -> io::Result<bool> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::other("path contains a NUL byte"))?;
    // SAFETY: both strings are NUL-terminated; the value buffer is null with
    // length zero, so getxattr cannot write Rust memory.
    let result = unsafe {
        getxattr(
            path.as_ptr(),
            c"com.apple.metadata:_kMDItemUserTags".as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            XATTR_NOFOLLOW,
        )
    };
    let outcome = if result >= 0 {
        Ok(true)
    } else {
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(ENOATTR) | Some(ENOTSUP) => Ok(false),
            _ => Err(error),
        }
    };
    observe_read("finder_tag_presence", outcome)
}

#[cfg(not(target_os = "macos"))]
pub fn has_finder_tag(_: &Path) -> io::Result<bool> {
    Ok(false)
}

/// Darwin `XATTR_NOFOLLOW`: inspect the directory entry, never a link target.
#[cfg(target_os = "macos")]
const XATTR_NOFOLLOW: i32 = 0x0001;
/// Darwin `ENOATTR`: the attribute is absent.
#[cfg(target_os = "macos")]
const ENOATTR: i32 = 93;
/// Darwin `ENOTSUP`: the volume cannot hold extended attributes.
#[cfg(target_os = "macos")]
const ENOTSUP: i32 = 45;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn getxattr(
        path: *const std::ffi::c_char,
        name: *const std::ffi::c_char,
        value: *mut std::ffi::c_void,
        size: usize,
        position: u32,
        options: i32,
    ) -> isize;
}

#[cfg(unix)]
unsafe extern "C" {
    #[link_name = "getuid"]
    fn libc_getuid() -> u32;
}

#[cfg(test)]
mod tests {
    #[test]
    fn root_is_refused_unless_etudes_allow_root_is_exactly_1() {
        use std::ffi::OsStr;
        assert!(root_refused(0, None));
        assert!(root_refused(0, Some(OsStr::new("0"))));
        assert!(root_refused(0, Some(OsStr::new("yes"))));
        assert!(root_refused(0, Some(OsStr::new(""))));
        assert!(!root_refused(0, Some(OsStr::new("1"))));
        // Anyone else is never refused for being root, whatever the variable says.
        assert!(!root_refused(501, None));
        assert!(!root_refused(1000, Some(OsStr::new("0"))));
    }

    #[test]
    fn the_filesystem_root_is_refused() {
        reset_receipt();
        assert!(matches!(
            scan(Path::new("/"), &ScanConfig::default()),
            Err(ScanError::RefusedSystemLocation(_))
        ));
        assert!(!receipt_json().contains("directory_enumeration"));
        assert!(is_refused_system_location(Path::new("/")));
        assert_eq!(
            refused_location(Path::new("/")),
            Some(RefusedLocation::SystemRoot("/"))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_system_folders_are_refused_and_home_tmp_srv_are_not() {
        for p in [
            "/etc",
            "/etc/ssh",
            "/usr/lib",
            "/var/lib/postgresql",
            "/proc/1",
            "/sys/class",
            "/boot",
            "/opt/app",
            "/lib64",
            "/run/user/1000",
            "/dev/shm",
            "/bin",
            "/sbin",
        ] {
            assert!(
                is_refused_system_location(Path::new(p)),
                "{p} must be refused"
            );
        }
        for p in [
            "/home/me/Downloads",
            "/root/work",
            "/tmp/scratch",
            "/srv/data",
            "/mnt/disk",
            "/media/usb",
            "/workspace",
            "/usrlocal",
            "/variables",
        ] {
            assert!(
                !is_refused_system_location(Path::new(p)),
                "{p} must stay open"
            );
        }
    }
    #[test]
    fn permission_advice_depends_on_which_errno_denied_it() {
        let eperm = permission_advice(&io::Error::from_raw_os_error(1)).unwrap();
        #[cfg(target_os = "linux")]
        {
            assert!(eperm.contains("lsattr"), "{eperm}");
            assert!(!eperm.contains("macOS"), "{eperm}");
            assert!(!eperm.contains("Files & Folders"), "{eperm}");
        }
        #[cfg(not(target_os = "linux"))]
        assert!(eperm.contains("Files & Folders"), "{eperm}");
        let modes = permission_advice(&io::Error::from_raw_os_error(13)).unwrap();
        assert!(modes.contains("ls -ld"));
        assert!(permission_advice(&io::Error::from_raw_os_error(2)).is_none());
    }

    #[test]
    fn a_denied_root_names_the_folder_it_was_given() {
        let error = ScanError::RootDenied {
            root: PathBuf::from("/fixture/Desktop"),
            source: io::Error::from_raw_os_error(1),
        };
        let message = error.to_string();
        assert!(message.contains("/fixture/Desktop"));
        assert!(message.contains("Nothing was changed"));
        assert!(!error.is_refusal());
    }

    use super::*;

    /// A folder made a moment ago has no Spotlight record yet. The package
    /// answer must not wait for one: a fresh `Example.pages` was walked into.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_fresh_package_folder_is_known_without_the_spotlight_index() {
        let root = std::env::temp_dir().join(format!("etude-fresh-package-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        let pages = root.join("Example.pages");
        fs::create_dir(&pages).unwrap();
        fs::write(pages.join("index.xml"), b"synthetic").unwrap();
        let plain = root.join("Example folder");
        fs::create_dir(&plain).unwrap();
        let file = root.join("note.pages");
        fs::write(&file, b"synthetic").unwrap();
        assert_eq!(macos_package::is_package(&pages), Some(true));
        assert!(os_says_package(&pages));
        assert_eq!(macos_package::is_package(&plain), Some(false));
        assert!(!os_says_package(&plain));
        assert_ne!(macos_package::is_package(&file), Some(true));
        fs::remove_dir_all(&root).unwrap();
    }

    /// Package and bundle suffix rules hold copied macOS bundles (e.g. `Foo.app`,
    /// `Track.logicx`) whole on Linux as well as macOS, without entering them even
    /// at depth 2, and refuse them as sweep roots. On Linux `os_says_package` is a
    /// cheap `false` and never spawns `mdls`.
    #[test]
    fn copied_mac_packages_and_bundles_stay_whole_on_every_platform() {
        let root = std::env::temp_dir().join(format!("etude-package-rules-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let app = root.join("Foo.app");
        let app_contents = app.join("Contents/MacOS");
        fs::create_dir_all(&app_contents).unwrap();
        for i in 1..=4 {
            fs::write(app_contents.join(format!("img{i}.png")), b"png").unwrap();
            fs::write(app.join(format!("shot{i}.png")), b"png").unwrap();
        }
        let logic = root.join("Track.logicx");
        fs::create_dir_all(&logic).unwrap();
        for i in 1..=4 {
            fs::write(logic.join(format!("bounce{i}.wav")), b"wav").unwrap();
        }
        for i in 1..=3 {
            fs::write(root.join(format!("doc{i}.pdf")), b"pdf").unwrap();
        }

        #[cfg(not(target_os = "macos"))]
        {
            assert!(!os_says_package(&app));
            assert!(!os_says_package(&logic));
        }

        // Depth 2 scan must NOT descend into Foo.app or Track.logicx.
        let cfg = ScanConfig {
            depth: 2,
            grace: None,
            ..Default::default()
        };
        let out = scan(&root, &cfg).expect("scan root");
        let names: Vec<String> = out.entries.iter().map(|e| e.name.clone()).collect();
        assert!(
            !names
                .iter()
                .any(|n| n.ends_with(".png") || n.ends_with(".wav")),
            "internals of Foo.app or Track.logicx leaked into entries: {names:?}"
        );
        let app_entry = out
            .entries
            .iter()
            .find(|e| e.name == "Foo.app")
            .expect("Foo.app appears as one package entry");
        assert!(app_entry.is_package);
        assert!(app_entry.is_dir);
        assert_eq!(
            out.skipped_package, 1,
            "Track.logicx counted as skipped package"
        );

        // Sweeping inside Foo.app or Track.logicx as the root must refuse.
        assert!(matches!(
            scan(&app, &cfg),
            Err(ScanError::RefusedProjectRoot { .. })
        ));
        assert!(matches!(
            scan(&logic, &cfg),
            Err(ScanError::RefusedProjectRoot { .. })
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_tree_changed_during_readonly_scan_cannot_supply_a_bound_plan() {
        let root =
            std::env::temp_dir().join(format!("etude-snapshot-during-walk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        fs::write(root.join("ordinary.txt"), b"synthetic original").unwrap();
        AFTER_DOCUMENT_PROBE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(|directory| {
                fs::write(directory.join("ordinary.txt"), b"synthetic changed length").unwrap();
            }));
        });
        let outcome = scan(&root, &ScanConfig::default()).unwrap();
        assert!(outcome.snapshot.is_none());
        let context = crate::plan::BindingContext::new(
            "sweep",
            env!("CARGO_PKG_VERSION"),
            "fixture-v1",
            "metadata-v1",
        );
        assert!(crate::plan::BoundPlan::from_plan(crate::plan::build(&outcome), context).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn snapshot_profiles_bind_only_metadata_the_scan_observes() {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "etude-profile-snapshot-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("child")).unwrap();
        fs::write(root.join("child/ordinary.bin"), b"synthetic fixture").unwrap();
        let key = TreeSnapshot::path_commitment(Path::new("child/ordinary.bin"));
        for whole_units in [false, true] {
            let snapshot = TreeSnapshot::capture_for_config(
                &root,
                &ScanConfig {
                    depth: 1,
                    whole_units,
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(
                snapshot
                    .entries
                    .iter()
                    .find(|entry| entry.path == key)
                    .unwrap()
                    .identity
                    .kind,
                0
            );
            snapshot.validate().unwrap();
        }
        let deep = TreeSnapshot::capture_for_config(
            &root,
            &ScanConfig {
                depth: 2,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            deep.entries
                .iter()
                .find(|entry| entry.path == key)
                .unwrap()
                .identity
                .kind,
            1
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn snapshot_commitments_preserve_raw_bytes_without_retaining_names() {
        let path = Path::new("held-sensitive-name.pdf");
        let committed = TreeSnapshot::path_commitment(path);
        assert_eq!(TreeSnapshot::path_commitment(&committed), committed);
        assert!(!committed.to_string_lossy().contains("held-sensitive-name"));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let raw = PathBuf::from(std::ffi::OsString::from_vec(vec![b'x', 0xff]));
            let replacement = PathBuf::from("x\u{fffd}");
            assert_ne!(
                TreeSnapshot::path_commitment(&raw),
                TreeSnapshot::path_commitment(&replacement)
            );
        }
    }

    #[test]
    fn protected_directory_contents_stay_outside_snapshot_scope() {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "etude-protected-snapshot-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join(".ssh")).unwrap();
        let snapshot = TreeSnapshot::capture(&root, 1).unwrap();
        let entry = snapshot
            .entries
            .iter()
            .find(|entry| entry.path == TreeSnapshot::path_commitment(Path::new(".ssh")))
            .unwrap();
        assert_eq!(entry.identity.kind, 2);
        fs::write(root.join(".ssh/inside"), b"synthetic fixture").unwrap();
        let recaptured = TreeSnapshot::capture(&root, 1).unwrap();
        assert!(
            recaptured
                .entries
                .iter()
                .all(|entry| entry.path != TreeSnapshot::path_commitment(Path::new(".ssh/inside")))
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn receipt_counts_outcomes_without_retaining_values_or_errors() {
        reset_receipt();
        observe_read("user_bytes", Ok::<_, io::Error>(b"private contents")).unwrap();
        verify_read("user_bytes");
        let _ = observe_read::<()>("user_bytes", Err(io::Error::other("private path")));
        let receipt = receipt_json();
        assert!(receipt.contains("\"attempted\":2"));
        assert!(receipt.contains("\"observed\":1"));
        assert!(receipt.contains("\"verified\":1"));
        assert!(receipt.contains("\"failed\":1"));
        assert!(!receipt.contains("private"));
        reset_receipt();
        assert!(receipt_json().contains("\"categories\":[]"));
    }

    #[test]
    fn receipts_are_scoped_to_the_command_thread() {
        reset_receipt();
        std::thread::spawn(|| {
            observe_read("metadata", Ok::<_, io::Error>(())).unwrap();
            assert!(receipt_json().contains("metadata"));
        })
        .join()
        .unwrap();
        assert!(receipt_json().contains("\"categories\":[]"));
    }

    // Every entry in both lists is tested by DERIVING the test from the list,
    // not by restating it. The project-file-extension space is large and
    // diverse -- one person's machine holds a fraction of it -- so the list is
    // the source of truth and these tests iterate it. Add a marker and it is
    // tested automatically; nobody has to remember. A marker that stops
    // working fails here, which is the failure the scenarios (only five types)
    // cannot see.

    #[test]
    fn every_project_marker_is_recognised_as_one() {
        use std::io::Write;
        // Bundles are excluded on purpose: a bundle in a folder does not make
        // that folder a project, and `a_bundle_is_the_project_and_the_folder_
        // holding_it_is_not` covers them instead.
        for m in ROOT_MARKERS.iter().chain(DOCUMENT_MARKERS) {
            let dir = std::env::temp_dir().join(format!(
                "sweep_marker_{}_{}",
                m.trim_start_matches('.').replace(['.', '/'], "_"),
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("mkdir");
            // A dotted marker (.flp) is an extension; a bare one (cargo.toml)
            // is a whole filename. Build whichever this is.
            let fname = if m.starts_with('.') {
                format!("thing{m}")
            } else {
                (*m).to_string()
            };
            let mut f = fs::File::create(dir.join(&fname)).expect("write marker");
            let _ = f.write_all(b"x");

            assert_eq!(
                project_marker_in(&dir).expect("readable").as_deref(),
                Some(fname.as_str()),
                "{m:?} is a ROOT or DOCUMENT marker but a folder holding {fname:?} was \
                 not recognised as a project. The list and the matcher have drifted"
            );
            let _ = fs::remove_dir_all(&dir);
        }
    }

    /// A bundle is the project; the folder holding one is ordinary.
    ///
    /// The first version of this test asserted that a folder containing a
    /// .fcpbundle was refused outright. That was wrong and the test pinned it:
    /// a Documents folder holding one video library plus a year of invoices
    /// would refuse to sweep the invoices, and the library was never at risk
    /// because a bundle is stepped over as a unit.
    #[test]
    fn a_bundle_is_the_project_and_the_folder_holding_it_is_not() {
        for m in BUNDLE_MARKERS {
            let base = std::env::temp_dir().join(format!(
                "sweep_bundle_{}_{}",
                m.trim_start_matches('.'),
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&base);
            let bundle = base.join(format!("thing{m}"));
            fs::create_dir_all(bundle.join("Media")).expect("mkdir bundle");
            fs::write(bundle.join("Media").join("a.mov"), b"x").expect("write");
            fs::write(base.join("invoice.pdf"), b"x").expect("write");

            // Pointed straight at the bundle: it is the project.
            let inside = scan(&bundle, &ScanConfig::default());
            assert!(
                matches!(inside, Err(ScanError::RefusedProjectRoot { .. })),
                "scanning into a {m} bundle was not refused: {inside:?}"
            );

            // Pointed at the folder holding it: sweep it, step over the bundle.
            let cfg = ScanConfig {
                depth: 3,
                grace: None,
                ..ScanConfig::default()
            };
            let outside = scan(&base, &cfg).expect("the folder holding a bundle is ordinary");
            assert_eq!(
                outside.skipped_package, 1,
                "the {m} bundle was not stepped over"
            );
            assert_eq!(
                outside.skipped_project, 0,
                "a bundle counted as a folder that HOLDS a project file, which \
                 would put its count under a reason that is not its own"
            );
            assert!(
                outside.entries.iter().all(|e| !e.path.starts_with(&bundle)),
                "a file from inside the {m} bundle was collected"
            );
            assert!(
                outside
                    .entries
                    .iter()
                    .any(|e| e.path.ends_with("invoice.pdf")),
                "the invoice beside the {m} bundle was not swept"
            );

            let _ = fs::remove_dir_all(&base);
        }
    }

    /// A folder named like a project file is not a project.
    ///
    /// Only BUNDLE markers name directories. Matching every dotted marker
    /// against directory names refused an ordinary folder called
    /// `ordinary.flp` holding three receipts -- over-refusal is a real cost,
    /// not the safe side of the trade.
    #[test]
    fn a_folder_named_like_a_document_marker_is_still_ordinary() {
        for m in DOCUMENT_MARKERS {
            let base = std::env::temp_dir().join(format!(
                "sweep_notproj_{}_{}",
                m.trim_start_matches('.'),
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&base);
            let dir = base.join(format!("ordinary{m}"));
            fs::create_dir_all(&dir).expect("mkdir");
            for n in ["r1.pdf", "r2.pdf", "r3.pdf"] {
                fs::write(dir.join(n), b"x").expect("write");
            }
            let cfg = ScanConfig {
                grace: None,
                ..ScanConfig::default()
            };
            // Scan the PARENT. Scanning `dir` itself never reaches the
            // parent-marker detection, which is where the bug was: this test
            // passed while `sweep Downloads` refused because a directory in
            // it was named ordinary.flp.
            fs::write(base.join("loose.pdf"), b"x").expect("write");
            let got = scan(&base, &cfg);
            assert!(
                got.is_ok(),
                "a folder holding a plain directory named ordinary{m} was refused: {got:?}"
            );
            assert!(
                got.unwrap()
                    .entries
                    .iter()
                    .any(|e| e.path.ends_with("loose.pdf")),
                "the loose file beside a directory named ordinary{m} was not swept"
            );

            // And the folder itself is still ordinary.
            let inner = scan(&dir, &cfg);
            assert!(
                inner.is_ok(),
                "a plain folder named ordinary{m} was refused as a project: {inner:?}"
            );
            let _ = fs::remove_dir_all(&base);
        }
    }

    /// A child document holds reference files without refusing the scan.
    #[test]
    fn a_document_marker_below_the_root_holds_reference_files() {
        let base = std::env::temp_dir().join(format!("sweep_doc_gap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("scenes")).expect("mkdir");
        fs::write(base.join("scenes").join("main.blend"), b"x").expect("write");
        // Three, not one. A single file forms no group, so a one-file fixture
        // could not show the move it claims to describe.
        for n in ["wood_1.png", "wood_2.png", "wood_3.png"] {
            fs::write(base.join(n), b"x").expect("write");
        }

        let cfg = ScanConfig {
            grace: None,
            ..ScanConfig::default()
        };
        let got = scan(&base, &cfg).expect("document holds do not refuse the scan");
        assert_eq!(
            got.skipped_project, 1,
            "the folder holding main.blend should still be stepped over"
        );

        // Build the plan, so the claim is about what would actually happen to
        // the textures rather than about what the scan collected.
        let plan = crate::plan::build(&got);
        let grouped: usize = plan.groups.iter().map(|g| g.members.len()).sum();
        assert_eq!(
            grouped, 0,
            "the document must hold its sibling reference files"
        );

        let _ = fs::remove_dir_all(&base);
    }

    /// A root marker bounds its project, so the folder above it is ordinary.
    ///
    /// This is the Downloads case, and it must keep working: someone with a
    /// Godot project in Downloads still gets their loose files sorted.
    #[test]
    fn a_root_marker_bounds_its_project_and_the_folder_above_stays_sweepable() {
        for m in ROOT_MARKERS {
            let base = std::env::temp_dir().join(format!(
                "sweep_rootm_{}_{}",
                m.trim_start_matches('.').replace('.', "_"),
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&base);
            let proj = base.join("TheProject");
            fs::create_dir_all(&proj).expect("mkdir");
            let fname = if m.starts_with('.') {
                format!("thing{m}")
            } else {
                (*m).to_string()
            };
            fs::write(proj.join(&fname), b"x").expect("write");
            fs::write(proj.join("icon.png"), b"x").expect("write");
            fs::write(base.join("loose.pdf"), b"x").expect("write");

            let cfg = ScanConfig {
                depth: 3,
                grace: None,
                ..ScanConfig::default()
            };
            let got = scan(&base, &cfg).expect("a folder holding a project is ordinary");
            assert_eq!(
                got.skipped_project, 1,
                "the {m} project was not stepped over"
            );
            assert!(
                got.entries.iter().all(|e| !e.path.starts_with(&proj)),
                "a file from inside the {m} project was collected"
            );
            assert!(
                got.entries.iter().any(|e| e.path.ends_with("loose.pdf")),
                "the loose file beside the {m} project was not swept"
            );

            let _ = fs::remove_dir_all(&base);
        }
    }

    /// No marker appears in two kinds.
    ///
    /// Named for what it can actually prove. It cannot tell that a marker is
    /// in the RIGHT kind -- there is no oracle for that short of knowing the
    /// format -- and because its universe is the three lists concatenated, it
    /// cannot notice a marker deleted outright. What it does catch is the
    /// ambiguous case: a marker in two kinds has no defined behaviour, since
    /// whichever check runs first wins.
    #[test]
    fn no_marker_appears_in_two_kinds() {
        let all: Vec<&&str> = BUNDLE_MARKERS
            .iter()
            .chain(ROOT_MARKERS)
            .chain(DOCUMENT_MARKERS)
            .collect();
        for m in &all {
            let n = all.iter().filter(|o| o == &m).count();
            assert_eq!(
                n, 1,
                "{m:?} appears in {n} of the three marker kinds. A marker in \
                 two kinds has no defined behaviour"
            );
        }
    }

    #[test]
    fn every_package_suffix_is_recognised_as_one() {
        for suffix in PACKAGE_SUFFIXES {
            let name = format!("Thing{suffix}");
            assert!(
                is_package(&name),
                "PACKAGE_SUFFIXES lists {suffix:?} but is_package({name:?}) was false"
            );
            // Case-insensitively, since a real .APP or .App exists on disk.
            assert!(
                is_package(&name.to_uppercase()),
                "is_package is case-sensitive; {:?} was not recognised",
                name.to_uppercase()
            );
        }
    }

    #[test]
    fn a_marker_matches_only_as_a_whole_component() {
        // "makefile" must not match "notmakefile.txt", and ".flp" must not
        // match "flourish.flpng" -- the matcher checks the extension or the
        // whole filename, never a substring. Without this, a marker could
        // refuse folders it has no business refusing.
        let dir = std::env::temp_dir().join(format!("sweep_nomatch_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        for innocent in ["notmakefile.txt", "cargo.tomlx", "my.flp.backup.zip"] {
            fs::write(dir.join(innocent), b"x").expect("write");
        }
        assert_eq!(
            project_marker_in(&dir).expect("readable"),
            None,
            "a filename that merely contains a marker string triggered a refusal"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn is_refusal_separates_policy_from_io() {
        assert!(ScanError::RefusedRunningAsRoot.is_refusal());
        assert!(
            ScanError::RefusedRunningAsRoot
                .to_string()
                .contains("ETUDE_ALLOW_ROOT=1")
        );
        assert!(!ScanError::NotADirectory(PathBuf::from("/tmp/x")).is_refusal());
    }

    // is_refused_system_location is a pure function, tested directly against
    // synthetic absolute paths. No real /System, /Applications, or /Library
    // is ever touched. No real $HOME is ever used as the `home` argument.

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn system_and_applications_and_library_stay_refused() {
        assert!(is_refused_system_location(Path::new(
            "/System/Library/CoreServices"
        )));
        assert!(is_refused_system_location(Path::new(
            "/Applications/Xcode.app"
        )));
        // The system-wide /Library, distinct from $HOME/Library. This is
        // the gap an adversarial review caught: narrowing Library's refusal
        // to $HOME/Library alone silently reopened the system-wide one.
        assert!(is_refused_system_location(Path::new(
            "/Library/LaunchDaemons"
        )));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_home_library_is_refused_except_the_icloud_carve_out() {
        let home = Path::new("/Users/fixture");
        assert!(is_refused_system_location(
            &home.join("Library/Preferences")
        ));
        assert!(!is_refused_system_location(
            &home.join("Library/Mobile Documents/com~apple~CloudDocs/Desktop")
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_folder_of_your_own_named_library_is_refused_and_that_is_the_trade() {
        // Deliberate. Telling `~/Projects/Library` apart from `~/Library` needs
        // to know where home is, and the only way to ask is `$HOME`, which a
        // caller can lie about. A wrong `HOME` then unprotects the real
        // `~/Library`. The environment becomes a safety input. It fails
        // open. Refusing to organise a folder you named Library is the smaller
        // harm. It is what happened before any of this was split apart.
        assert!(is_refused_system_location(Path::new(
            "/Users/fixture/Projects/Library"
        )));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn icloud_drive_is_reachable_without_knowing_where_home_is() {
        // `Library/Mobile Documents` as consecutive components identifies iCloud
        // Drive on its own. No `$HOME` required, so no `$HOME` to be wrong.
        assert!(!is_refused_system_location(Path::new(
            "/anywhere/at/all/Library/Mobile Documents/com~apple~CloudDocs/Desktop"
        )));
        assert!(is_refused_system_location(Path::new(
            "/anywhere/at/all/Library/Preferences"
        )));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_lied_about_home_cannot_unprotect_a_library() {
        // The regression this replaced: the check took a home argument, and
        // when it pointed somewhere else a Library path sailed straight
        // through. There is no argument to get wrong now, which is the fix.
        assert!(is_refused_system_location(Path::new(
            "/Users/fixture/Library/Preferences"
        )));
        assert!(is_refused_system_location(Path::new(
            "/Users/somebody-else/Library/Preferences"
        )));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn without_a_trustworthy_home_library_is_refused_anywhere_fail_closed() {
        // No known $HOME (unset, empty, or relative: home_dir() returns
        // None for all three). There is no way to scope the iCloud
        // carve-out. This falls back to the pre-fix behaviour of
        // refusing any `Library` component, anywhere. This is what an
        // adversarial review caught: `env -u HOME sweep ~/Library/Preferences`
        // must not silently drop the Library guard.
        assert!(is_refused_system_location(Path::new(
            "/Volumes/External/Library"
        )));
        assert!(is_refused_system_location(Path::new(
            "/Users/fixture/Library/Preferences"
        )));
        // Case-insensitive, matching never_enter's own matching.
        assert!(is_refused_system_location(Path::new(
            "/Users/fixture/library/Preferences"
        )));
        // A folder that merely CONTAINS "Library" as a substring, not as a
        // whole path component, is not a false positive.
        assert!(!is_refused_system_location(Path::new(
            "/Users/fixture/LibraryOfBabel"
        )));
    }

    #[test]
    fn freedesktop_trash_matchers_cover_xdg_home_and_per_volume_layouts() {
        use std::ffi::OsStr;

        // Per-volume .Trash-<uid>
        assert!(is_freedesktop_volume_trash_name(".Trash-1000"));
        assert!(is_freedesktop_volume_trash_name(".Trash-0"));
        assert!(is_freedesktop_volume_trash_name(".trash-1000"));
        assert!(!is_freedesktop_volume_trash_name(".Trash-"));
        assert!(!is_freedesktop_volume_trash_name(".Trash-abc"));
        assert!(!is_freedesktop_volume_trash_name(".Trash-1000-extra"));
        assert!(!is_freedesktop_volume_trash_name("Trash-1000"));

        // Home trash: $XDG_DATA_HOME/Trash and default ~/.local/share/Trash
        assert!(is_freedesktop_home_trash_with(
            Path::new("/home/me/.local/share/Trash"),
            None,
            Some(OsStr::new("/home/me"))
        ));
        assert!(is_freedesktop_home_trash_with(
            Path::new("/home/me/.local/share/Trash/files/old.pdf"),
            None,
            None // fail-closed even when HOME is unset
        ));
        assert!(is_freedesktop_home_trash_with(
            Path::new("/srv/data/Trash/files"),
            Some(OsStr::new("/srv/data")),
            Some(OsStr::new("/home/me"))
        ));
        // Relative XDG_DATA_HOME is invalid per XDG Base Directory Spec v0.8.
        assert!(!is_freedesktop_home_trash_with(
            Path::new("/home/me/rel/Trash"),
            Some(OsStr::new("rel")),
            Some(OsStr::new("/home/me"))
        ));
        // An ordinary folder named Trash elsewhere is not refused.
        assert!(!is_freedesktop_home_trash_with(
            Path::new("/home/me/Projects/Trash"),
            None,
            Some(OsStr::new("/home/me"))
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_allows_library_component_and_refuses_freedesktop_trash() {
        assert!(!is_refused_system_location(Path::new("/home/me/Library")));
        assert!(!is_refused_system_location(Path::new(
            "/home/me/Projects/Library"
        )));
        assert!(is_refused_system_location(Path::new(
            "/home/me/.local/share/Trash"
        )));
        assert!(is_refused_system_location(Path::new(
            "/home/me/.local/share/Trash/files"
        )));
        assert_eq!(
            refused_location(Path::new("/home/me/.local/share/Trash")),
            Some(RefusedLocation::NamedFolder("Trash".to_owned()))
        );
        assert_eq!(
            refused_location(Path::new("/mnt/usb/.Trash-1000/files")),
            Some(RefusedLocation::NamedFolder(".Trash-1000".to_owned()))
        );
        assert_eq!(
            refused_location(Path::new("/mnt/usb/.Trash/1000/files")),
            Some(RefusedLocation::NamedFolder(".Trash".to_owned()))
        );
    }

    /// iWork directory packages (`.pages`, `.numbers`, `.key` directories) must
    /// stay whole (not entered, refused as roots) on every platform, while
    /// regular files with the same suffixes—especially `.key` private keys—must
    /// keep their normal regular-file handling.
    #[test]
    fn iwork_directory_packages_stay_whole_without_misfiring_on_regular_files() {
        let root =
            std::env::temp_dir().join(format!("etude-iwork-packages-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let pages_dir = root.join("Report.pages");
        let numbers_dir = root.join("Budget.numbers");
        let key_dir = root.join("Deck.key");
        for dir in [&pages_dir, &numbers_dir, &key_dir] {
            fs::create_dir_all(dir.join("Data")).unwrap();
            fs::write(dir.join("index.xml"), b"xml").unwrap();
            fs::write(dir.join("Data/slide.png"), b"png").unwrap();
            assert!(
                MemberEligibility::default()
                    .check(&root, &dir.join("Data/slide.png"))
                    .is_err()
            );
        }

        // Regular files with the same suffixes.
        fs::write(root.join("server.key"), b"key-bytes").unwrap();
        fs::write(root.join("note.pages"), b"single-file-pages").unwrap();
        fs::write(root.join("sheet.numbers"), b"single-file-numbers").unwrap();
        for i in 1..=3 {
            fs::write(root.join(format!("doc{i}.pdf")), b"pdf").unwrap();
        }

        let cfg = ScanConfig {
            depth: 2,
            grace: None,
            ..Default::default()
        };
        let out = scan(&root, &cfg).expect("scan root");
        assert_eq!(
            out.skipped_package, 3,
            "all three iWork directory packages should be held whole"
        );
        let names: Vec<&str> = out.entries.iter().map(|e| e.name.as_str()).collect();
        assert!(
            !names.iter().any(|n| *n == "index.xml" || *n == "slide.png"),
            "internals of iWork directory packages leaked into entries: {names:?}"
        );
        for regular in ["server.key", "note.pages", "sheet.numbers"] {
            let entry = out
                .entries
                .iter()
                .find(|e| e.name == regular)
                .unwrap_or_else(|| {
                    panic!("regular file {regular} missing from entries: {names:?}")
                });
            assert!(!entry.is_dir, "{regular} must stay a regular file");
            assert!(
                !entry.is_package,
                "{regular} must not be marked as a package"
            );
        }

        // Regular `.key` file must still be classified as a credential.
        let key_entry = out.entries.iter().find(|e| e.name == "server.key").unwrap();
        assert_eq!(
            crate::classify::sensitive(key_entry),
            Some(crate::Category::Credential)
        );

        // Each iWork directory package is refused as a scan root.
        for dir in [&pages_dir, &numbers_dir, &key_dir] {
            assert!(
                matches!(scan(dir, &cfg), Err(ScanError::RefusedProjectRoot { .. })),
                "scanning inside {} should refuse",
                dir.display()
            );
        }

        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
#[path = "project_document_hold.rs"]
mod project_document_hold;

#[cfg(all(test, target_os = "macos"))]
mod lock_flag_tests {
    use super::*;

    /// Setting `schg` needs root, so the classification is pinned on the bits.
    #[test]
    fn the_user_and_system_flags_are_told_apart() {
        assert!(flags_lock(UF_IMMUTABLE));
        assert!(!flags_system_lock(UF_IMMUTABLE));
        assert!(flags_lock(SF_IMMUTABLE));
        assert!(flags_system_lock(SF_IMMUTABLE));
        assert!(!flags_lock(0));
        assert!(!flags_system_lock(0));
    }
}
