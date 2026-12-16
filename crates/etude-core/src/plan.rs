//! Plan construction. Nothing here writes to the filesystem.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use crate::classify;
use crate::scan::{Entry, ScanOutcome};
use crate::{Category, Untouched};

/// Decision classes in descending precedence. User choices can narrow a plan,
/// safety holds can only remove candidates, built-in detectors claim the
/// remaining files, and an agent mapping may claim only what those detectors
/// leave behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionClass {
    UserExclusion,
    SafetyRefusal,
    BuiltInGrouping,
    AgentMapping,
}

/// The declared policy order, highest precedence first.
pub const DECISION_PRECEDENCE: &[DecisionClass] = &[
    DecisionClass::UserExclusion,
    DecisionClass::SafetyRefusal,
    DecisionClass::BuiltInGrouping,
    DecisionClass::AgentMapping,
];

/// Stable names for the implemented folders, existing-folder and Finder-tag schemes.
pub const DECLARED_SCHEMES: &[&str] = &["folders", "existing", "tags"];

/// Filesystem states the sweep contract must account for by name. These are
/// descriptions of current observability, not promises that the scan can
/// detect an OS state which it does not query.
pub const SCAN_STATE_ACCOUNTING: &[(&str, &str)] = &[
    (
        "locked",
        "unreadable subtrees are counted; the scan is reported incomplete",
    ),
    (
        "immutable",
        "items and folders with the immutable flag (st_flags) are held by the scan and counted; apply checks the flag again before each move",
    ),
    ("invisible", "hidden entries are skipped and counted"),
    (
        "alias",
        "Finder aliases are skipped by the FinderInfo kIsAlias flag without resolution; symlinks are skipped",
    ),
    (
        "iCloud placeholder",
        "dot-prefixed .icloud stubs are treated as hidden entries",
    ),
    (
        "coordinated write",
        "File Provider coordination is not queried; sweep does not claim to detect it",
    ),
];

/// Why a group exists, in words the user can check by eye.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    Screenshot,
    CameraBurst {
        days: u32,
    },
    Installer,
    /// Files grouped by what they are: a type family from the extension.
    /// Carries the extensions actually present so the explanation names them
    /// rather than asserting a category the user has to take on trust.
    TypeFamily {
        exts: Vec<String>,
    },
    /// An agent-supplied one-shot mapping: EXT routed to a named folder via
    /// --map. `created` records whether the folder already existed in the
    /// swept directory or was named by the agent -- the output labels the two
    /// differently, because a name the filesystem already carried and a name
    /// an agent coined are different claims and the user gets told which.
    /// `saved` marks a route from the person's existing-folder profile: its
    /// folder name is theirs, not an agent's, so a created one is labelled
    /// as their saved route.
    Mapped {
        ext: String,
        created: bool,
        saved: bool,
    },
    /// Not a detector. A caller-supplied set already decided elsewhere --
    /// stash's holding folder is one group by definition. Was called
    /// SharedToken, back when a rule grouped files by words they contained;
    /// that rule is gone and the name described nothing.
    Collected {
        count: usize,
    },
    /// Files placed by a per-file proposal (`sweep propose`): the caller
    /// chose each file's folder, sweep checked every choice against its own
    /// scan. One group per destination folder, which already exists.
    Proposed {
        count: usize,
    },
    /// Files placed by the person's saved sweep preferences
    /// (`sweep-preferences.toml`): a plain rule they taught by overriding a
    /// plan, matched after every safety hold and before built-in grouping.
    /// `count` is how many files a rule placed.
    Remembered {
        count: usize,
    },
    /// Files that get a Finder tag (`--scheme tags`): the group's name is the
    /// tag. `new` records whether the tag was absent from the scanned folder
    /// when the plan was made; `entry` is the exact string stored in the
    /// attribute (the name, plus a colour suffix an existing tag carried).
    Tagged {
        ext: String,
        new: bool,
        entry: String,
    },
}

impl Signal {
    /// The explanation printed beside the group. Never invents a claim.
    pub fn describe(&self) -> String {
        match self {
            Signal::Screenshot => "named \"Screenshot ...\"".to_string(),
            Signal::Mapped {
                ext,
                created,
                saved,
            } => match (*created, *saved) {
                (true, true) => format!(".{ext} (saved route, new folder sweep creates)"),
                (true, false) => format!(".{ext} (agent-named, one-shot)"),
                (false, _) => format!(".{ext} (mapped into an existing folder)"),
            },
            Signal::CameraBurst { days } => {
                format!("camera names, taken within {days} days")
            }
            Signal::Installer => ".dmg and .pkg".to_string(),
            Signal::TypeFamily { exts } => {
                let mut e: Vec<&str> = exts.iter().map(String::as_str).collect();
                e.sort_unstable();
                e.dedup();
                format!(".{}", e.join(", ."))
            }
            Signal::Collected { count: 1 } => "1 item".to_string(),
            Signal::Collected { count } => format!("{count} items"),
            Signal::Proposed { count: 1 } => "1 item placed by a proposal".to_string(),
            Signal::Proposed { count } => format!("{count} items placed by a proposal"),
            Signal::Remembered { count: 1 } => "1 item placed by a saved preference".to_string(),
            Signal::Remembered { count } => format!("{count} items placed by saved preferences"),
            Signal::Tagged { ext, new, .. } => {
                if *new {
                    format!(".{ext} (new tag)")
                } else {
                    format!(".{ext} (tag already on files in this folder)")
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct Group {
    /// Destination directory name. Always a string the filenames already
    /// contained, or a structural fact. Never a coined label.
    pub name: String,
    pub signal: Signal,
    pub members: Vec<PathBuf>,
    /// Set by `sweep review`. Only accepted groups are applied.
    pub accepted: bool,
}

/// One tag in a tag plan: how many files get it and whether it is new.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagSummary {
    pub name: String,
    pub files: usize,
    /// Not on any file sweep could tag in the scanned folder when the plan
    /// was made. Finder's own tag list cannot be read, so this is the test.
    pub new: bool,
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Plan {
    observations: Option<crate::scan::TreeSnapshot>,
    /// Recorded in the sealed journal of the apply that runs this plan.
    /// Not part of the plan digest and never exported: a replayed plan file
    /// carries none.
    pub journal_metadata: crate::journal::Metadata,
    pub root: PathBuf,
    pub groups: Vec<Group>,
    /// Files sweep declined to act on, with the reason.
    pub untouched: Vec<(PathBuf, Untouched)>,
    /// The files left alone only because no group claimed them, by real
    /// path. `untouched` is committed to hashes when a plan is exported, so
    /// this list is what lets a later `sweep propose` name them. It is part
    /// of the plan digest.
    pub unclaimed: Vec<PathBuf>,
    pub scanned: usize,
    pub skipped_hidden: usize,
    pub skipped_symlink: usize,
    pub aliases_skipped: usize,
    /// Items held because they, or the folder they would move into, carry
    /// the immutable flag. A count only.
    pub locked_skipped: usize,
    /// How many of those carry the system flag, or wait on a folder that does.
    pub locked_system: usize,
    /// How many of those are Linux FAT `ATTR_SYS` + `sys_immutable` locks.
    pub locked_fat: usize,
    /// The recent files would form a group if the window were ignored, so
    /// waiting can change the answer. Decided while planning; never stored.
    pub recent_would_group: bool,
    /// Files a group would have taken, left out because the group's folder
    /// here takes no files: by file, with that folder's name. Each is also in
    /// `untouched` with no group. Decided while planning; never stored.
    pub held_for_folder: Vec<(PathBuf, String)>,
    /// Files a saved `skip` rule kept where they are. Each is also in
    /// `untouched` with no group. Decided while planning; never stored.
    pub kept_by_rule: Vec<PathBuf>,
    /// Entries refused by policy. See `ScanOutcome::skipped_system`.
    pub skipped_system: usize,
    /// Directories not entered because they hold a project marker.
    pub skipped_project: usize,
    pub skipped_in_flight: usize,
    pub skipped_package: usize,
    /// Directories that could not be read at all. See
    /// `ScanOutcome::skipped_unreadable`. A nonzero value here means
    /// `scanned` is a floor, not a total: some part of the tree was
    /// completely invisible to this scan.
    pub skipped_unreadable: usize,
    /// Tagged Finder items the scan left alone. A count; no names or paths.
    pub skipped_tagged: usize,
    /// Whether tagged items were included. Apply re-checks every item's tag
    /// at move time and holds a newly tagged one unless this is set.
    pub include_tagged: bool,
    /// Set by `--scheme tags`. The groups are then tags, not folders: each
    /// group's name is a tag and its members are the files that get it.
    /// Apply adds the tag and moves nothing.
    pub adds_tags: bool,
    pub root_is_synced: bool,
    /// The `--allow-sync` this plan's scan was actually run with. Copied
    /// straight from `ScanOutcome::allow_sync`. NOT derived from
    /// `root_is_synced`, on purpose: a caller can pass `--allow-sync` on a
    /// root that isn't itself synced (`root_is_synced` false) and later
    /// have a destination collide with a sync marker anyway (e.g. a `sweep
    /// review` rename to "Dropbox"). Deriving this from `root_is_synced`
    /// would silently drop that consent. This is what `apply` consults
    /// instead of re-deciding: the decision was already made when the plan
    /// was built, and apply never received the original flag on its own.
    pub allow_sync: bool,
}

impl Plan {
    /// Device and inode captured for a real directory in the scan snapshot.
    /// The executor uses this to reject a directory swapped after planning.
    pub(crate) fn observed_directory_identity(&self, path: &std::path::Path) -> Option<(u64, u64)> {
        let Some(snapshot) = &self.observations else {
            return None;
        };
        if path == snapshot.root {
            return Some((snapshot.root_identity.device, snapshot.root_identity.inode));
        }
        let Ok(relative) = path.strip_prefix(&snapshot.root) else {
            return None;
        };
        let committed = crate::scan::TreeSnapshot::path_commitment(relative);
        snapshot
            .entries
            .iter()
            .find(|entry| entry.path == committed && entry.identity.kind == 2)
            .map(|entry| (entry.identity.device, entry.identity.inode))
    }

    /// Size captured for a regular file in the scan snapshot. `None` for a
    /// path the snapshot did not observe as a regular file.
    pub(crate) fn observed_file_size(&self, path: &std::path::Path) -> Option<u64> {
        let snapshot = self.observations.as_ref()?;
        let relative = path.strip_prefix(&snapshot.root).ok()?;
        let committed = crate::scan::TreeSnapshot::path_commitment(relative);
        snapshot
            .entries
            .iter()
            .find(|entry| entry.path == committed && entry.identity.kind == 1)
            .map(|entry| entry.identity.size)
    }

    pub fn display_only(root: PathBuf, groups: Vec<Group>) -> Self {
        Self {
            observations: None,
            journal_metadata: Default::default(),
            root,
            groups,
            untouched: Vec::new(),
            unclaimed: Vec::new(),
            scanned: 0,
            skipped_hidden: 0,
            skipped_symlink: 0,
            aliases_skipped: 0,
            locked_skipped: 0,
            locked_system: 0,
            locked_fat: 0,
            recent_would_group: false,
            held_for_folder: Vec::new(),
            kept_by_rule: Vec::new(),
            skipped_system: 0,
            skipped_project: 0,
            skipped_in_flight: 0,
            skipped_package: 0,
            skipped_unreadable: 0,
            skipped_tagged: 0,
            include_tagged: false,
            adds_tags: false,
            root_is_synced: false,
            allow_sync: false,
        }
    }

    pub fn with_groups(scan: &ScanOutcome, mut groups: Vec<Group>) -> Self {
        for group in &mut groups {
            for member in &mut group.members {
                if let (Some(parent), Some(name)) = (member.parent(), member.file_name())
                    && let Ok(parent) = parent.canonicalize()
                {
                    *member = parent.join(name);
                }
            }
        }
        Self {
            observations: scan.snapshot.clone(),
            journal_metadata: Default::default(),
            root: scan.root.clone(),
            groups,
            untouched: scan.project_holds.clone(),
            unclaimed: Vec::new(),
            scanned: scan.entries.len(),
            skipped_hidden: scan.skipped_hidden,
            skipped_symlink: scan.skipped_symlink,
            aliases_skipped: scan.aliases_skipped,
            locked_skipped: scan.locked_skipped,
            locked_system: scan.locked_system,
            locked_fat: scan.locked_fat,
            recent_would_group: false,
            held_for_folder: Vec::new(),
            kept_by_rule: Vec::new(),
            skipped_system: scan.skipped_system,
            skipped_project: scan.skipped_project,
            skipped_in_flight: scan.skipped_in_flight,
            skipped_package: scan.skipped_package,
            skipped_unreadable: scan.skipped_unreadable,
            skipped_tagged: scan.skipped_tagged,
            include_tagged: scan.include_tagged,
            adds_tags: false,
            root_is_synced: scan.root_is_synced,
            allow_sync: scan.allow_sync,
        }
    }
}

impl Plan {
    /// Counts per sensitive category, for the summary line. Used instead of
    /// naming the files, and never used to name a destination directory.
    pub fn sensitive_counts(&self) -> BTreeMap<Category, usize> {
        let mut m = BTreeMap::new();
        for (_, u) in &self.untouched {
            if let Untouched::LooksPersonal(c) = u {
                *m.entry(*c).or_insert(0) += 1;
            }
        }
        m
    }

    /// Held back by the grace window.
    pub fn too_recent(&self) -> usize {
        self.untouched
            .iter()
            .filter(|(_, u)| *u == Untouched::TooRecent)
            .count()
    }

    /// Waiting alone can turn this otherwise empty plan into one with groups.
    /// Other holds make that promise unsafe, and so do files that would not
    /// group once the window passes. Hidden files, links and aliases are never
    /// candidates, so they do not change it.
    pub fn only_too_recent(&self) -> bool {
        let recent = self.too_recent();
        self.recent_would_group
            && recent > 0
            && recent == self.scanned
            && recent == self.untouched.len()
            && self.groups.is_empty()
            && self.unclaimed.is_empty()
            && self.locked_skipped
                + self.skipped_system
                + self.skipped_project
                + self.skipped_in_flight
                + self.skipped_package
                + self.skipped_unreadable
                + self.skipped_tagged
                == 0
    }

    /// Downloads still in flight.
    pub fn in_flight(&self) -> usize {
        self.untouched
            .iter()
            .filter(|(_, u)| *u == Untouched::InFlight)
            .count()
    }

    /// Loose project documents left in place at the scan root.
    pub fn project_documents(&self) -> usize {
        self.untouched
            .iter()
            .filter(|(_, u)| *u == Untouched::ProjectDocument)
            .count()
    }

    /// Files held because a loose document could reference them, with the
    /// marker's name -- the count's reason includes WHICH file caused it.
    pub fn near_document(&self) -> Option<(usize, String)> {
        let mut n = 0;
        let mut marker = None;
        for (_, u) in &self.untouched {
            if let Untouched::NearProjectDocument(m) = u {
                n += 1;
                marker.get_or_insert_with(|| m.clone());
            }
        }
        marker.map(|m| (n, m))
    }

    /// Files held because they sit directly beside a locked folder whose
    /// contents were not entered and may hold a project document referencing them.
    pub fn near_locked_folder(&self) -> usize {
        self.untouched
            .iter()
            .filter(|(_, u)| *u == Untouched::NearLockedFolder)
            .count()
    }

    pub fn no_clear_group(&self) -> usize {
        self.untouched
            .iter()
            .filter(|(_, u)| *u == Untouched::NoClearGroup)
            .count()
    }

    /// Files with no group whose type has a built-in folder, by that folder.
    /// They stay only because sweep would have had to make the folder and
    /// there were fewer than three of them: a folder of that name already
    /// here takes any number.
    ///
    /// Empty for a plan a proposal made: its groups are the proposal's, and
    /// a file it left alone was left by the proposal, not by the floor.
    pub fn below_floor(&self) -> Vec<(&'static str, usize)> {
        if self.is_proposed() {
            return Vec::new();
        }
        let commit = crate::scan::TreeSnapshot::path_commitment;
        // A file a folder or a saved skip rule kept has that reason instead.
        let held: std::collections::HashSet<PathBuf> = self
            .still_held()
            .iter()
            .map(|(path, _)| commit(path))
            .chain(self.kept_by_rule.iter().map(|path| commit(path)))
            .collect();
        let mut by_family: BTreeMap<&'static str, usize> = BTreeMap::new();
        for (path, reason) in &self.untouched {
            if *reason == Untouched::NoClearGroup
                && !held.contains(&commit(path))
                && let Some(family) = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .and_then(classify::type_family)
            {
                *by_family.entry(family).or_default() += 1;
            }
        }
        by_family.into_iter().collect()
    }

    /// Whether a proposal made this plan's groups.
    pub fn is_proposed(&self) -> bool {
        self.groups
            .iter()
            .any(|group| matches!(group.signal, Signal::Proposed { .. }))
    }

    /// Files a group would have taken, by the folder that takes no files
    /// here: a package or a project folder.
    pub fn held_by_folder(&self) -> Vec<(&str, usize)> {
        let mut by_folder: BTreeMap<&str, usize> = BTreeMap::new();
        for (_, folder) in self.still_held() {
            *by_folder.entry(folder).or_default() += 1;
        }
        by_folder.into_iter().collect()
    }

    /// The `held_for_folder` entries whose file is still left alone with no
    /// group. A proposal made from this plan may since have placed one, and
    /// a file that moves is not one that stays.
    fn still_held(&self) -> Vec<(&std::path::Path, &str)> {
        if self.held_for_folder.is_empty() {
            return Vec::new();
        }
        let commit = crate::scan::TreeSnapshot::path_commitment;
        let left: std::collections::HashSet<PathBuf> = self
            .untouched
            .iter()
            .filter(|(_, reason)| *reason == Untouched::NoClearGroup)
            .map(|(path, _)| commit(path))
            .collect();
        self.held_for_folder
            .iter()
            .filter(|(path, _)| left.contains(&commit(path)))
            .map(|(path, folder)| (path.as_path(), folder.as_str()))
            .collect()
    }

    /// Files already directly inside the folder their group moves files into.
    pub fn already_in_destination(&self) -> usize {
        self.untouched
            .iter()
            .filter(|(_, reason)| *reason == Untouched::AlreadyInDestination)
            .count()
    }

    /// Files that already carry the tag a tag plan would add.
    pub fn tag_already_present(&self) -> usize {
        self.untouched
            .iter()
            .filter(|(_, reason)| *reason == Untouched::TagAlreadyPresent)
            .count()
    }

    /// Files whose tag attribute could not be read or parsed, so no tag was
    /// planned for them.
    pub fn tag_state_unreadable(&self) -> usize {
        self.untouched
            .iter()
            .filter(|(_, reason)| *reason == Untouched::TagStateUnreadable)
            .count()
    }

    /// Whether applying this plan adds Finder tags instead of moving files.
    pub fn applies_tags(&self) -> bool {
        self.adds_tags
    }

    /// One row per distinct tag in a tag plan, in the order the tags first
    /// appear, with how many files get it across all its extensions.
    pub fn tag_summary(&self) -> Vec<TagSummary> {
        let mut rows: Vec<TagSummary> = Vec::new();
        for group in &self.groups {
            let Signal::Tagged { ext, new, .. } = &group.signal else {
                continue;
            };
            if let Some(row) = rows.iter_mut().find(|row| row.name == group.name) {
                row.files += group.members.len();
                row.new |= *new;
                if !row.extensions.contains(ext) {
                    row.extensions.push(ext.clone());
                }
            } else {
                rows.push(TagSummary {
                    name: group.name.clone(),
                    files: group.members.len(),
                    new: *new,
                    extensions: vec![ext.clone()],
                });
            }
        }
        rows
    }

    pub fn moves(&self) -> usize {
        self.groups
            .iter()
            .filter(|g| g.accepted)
            .map(|g| g.members.len())
            .sum()
    }
}

/// Optional content inspection, injected by the caller.
///
/// `etude-core` deliberately cannot read file contents itself. The engine has
/// zero dependencies and never opens a file. When the user passes
/// `--inspect-content` the CLI supplies an implementation.
///
/// The return type is the whole safety story: `Option<Category>` and nothing
/// else. There is no way for an inspector to suggest a group, a label, or a
/// destination, so content can only ever widen refusal.
pub trait Inspector {
    fn inspect(&mut self, path: &std::path::Path, ext: &str) -> Option<Category>;
}

/// The machine-readable form of a plan.
///
/// The agent contract: this is what `--json` emits, and it is the same data the
/// human rendering is drawn from. Both must agree, because a tool that tells a
/// person one thing and an agent another is the worst kind of interface.
///
/// `untouched` carries the REASON but never the category for a personal record.
/// An agent gets the count by category, not a list of which files look like
/// tax documents. That would hand it exactly the index the naming rule exists
/// to prevent.
impl Plan {
    pub fn to_json(&self) -> String {
        let mut out = self.to_json_base();
        if self.adds_tags {
            use crate::json as j;
            let rows = self.tag_summary();
            let tags = j::arr(rows.iter().map(|row| {
                j::obj(&[
                    ("name", j::str(&row.name)),
                    ("files", j::num(row.files)),
                    ("new", j::bool(row.new)),
                    (
                        "extensions",
                        j::arr(row.extensions.iter().map(|ext| j::str(ext))),
                    ),
                ])
            }));
            let new_tags = j::arr(
                rows.iter()
                    .filter(|row| row.new)
                    .map(|row| j::str(&row.name)),
            );
            out.pop();
            out.push_str(&format!(
                ",\"scheme\":\"tags\",\"tags\":{tags},\"new_tags\":{new_tags},\
                 \"new_tag_basis\":{},\"tag_left_alone\":{}}}",
                j::str(TAG_BASIS),
                j::obj(&[
                    ("already_present", j::num(self.tag_already_present())),
                    ("state_unreadable", j::num(self.tag_state_unreadable())),
                ])
            ));
        }
        out
    }

    fn to_json_base(&self) -> String {
        use crate::json as j;

        let groups = j::arr(self.groups.iter().map(|g| {
            j::obj(&[
                ("name", j::str(&g.name)),
                ("signal", j::str(&g.signal.describe())),
                ("accepted", j::bool(g.accepted)),
                ("count", j::num(g.members.len())),
                ("members", j::arr(g.members.iter().map(|m| j::path(m)))),
            ])
        }));

        let personal: usize = self.sensitive_counts().values().sum();
        let by_category = j::arr(
            self.sensitive_counts()
                .iter()
                .map(|(c, n)| j::obj(&[("kind", j::str(c.describe())), ("count", j::num(n))])),
        );

        // Only the paths sweep declined for lack of a group. Personal-looking
        // files are counted, never listed.
        let no_group = j::arr(
            self.untouched
                .iter()
                .filter(|(_, u)| *u == Untouched::NoClearGroup)
                .map(|(p, _)| j::path(p)),
        );
        let in_place = j::arr(
            self.untouched
                .iter()
                .filter(|(_, reason)| *reason == Untouched::AlreadyInDestination)
                .map(|(path, _)| j::path(path)),
        );

        j::obj(&[
            ("root", j::path(&self.root)),
            ("scanned", j::num(self.scanned)),
            ("groups", groups),
            (
                "left_alone",
                j::obj(&[
                    ("looks_personal", j::num(personal)),
                    ("by_category", by_category),
                    ("too_recent", j::num(self.too_recent())),
                    ("unknown_extensions", {
                        // Counts only: paths for the
                        // unknowns already appear under no_clear_group_paths,
                        // and an agent deciding whether .bpy deserves a
                        // folder needs the shape, not another copy of the
                        // names.
                        let mut by_ext: BTreeMap<String, usize> = BTreeMap::new();
                        for (p, u) in &self.untouched {
                            if *u == Untouched::NoClearGroup
                                && let Some(e) = p.extension().and_then(|e| e.to_str())
                                && classify::plausible_extension(e)
                            {
                                *by_ext.entry(e.to_ascii_lowercase()).or_default() += 1;
                            }
                        }
                        let pairs: Vec<(String, String)> =
                            by_ext.into_iter().map(|(k, v)| (k, j::num(v))).collect();
                        let refs: Vec<(&str, String)> =
                            pairs.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
                        j::obj(&refs)
                    }),
                    ("project_documents", j::num(self.project_documents())),
                    (
                        "held_near_document",
                        j::num(self.near_document().map(|(n, _)| n).unwrap_or(0)),
                    ),
                    ("held_near_locked_folder", j::num(self.near_locked_folder())),
                    ("projects_skipped", j::num(self.skipped_project)),
                    ("downloads_skipped", j::num(self.skipped_in_flight)),
                    ("packages_skipped", j::num(self.skipped_package)),
                    ("tagged_skipped", j::num(self.skipped_tagged)),
                    ("in_flight", j::num(self.in_flight())),
                    ("in_place", j::num(self.already_in_destination())),
                    ("in_place_paths", in_place),
                    ("no_clear_group", j::num(self.no_clear_group())),
                    ("no_clear_group_paths", no_group),
                    // Why some of those files stayed: their group's folder
                    // here is a package or a project folder.
                    (
                        "held_by_folder",
                        j::arr(self.held_by_folder().into_iter().map(|(folder, n)| {
                            j::obj(&[("folder", j::str(folder)), ("count", j::num(n))])
                        })),
                    ),
                ]),
            ),
            (
                "skipped",
                j::obj(&[
                    ("hidden", j::num(self.skipped_hidden)),
                    ("symlinks", j::num(self.skipped_symlink)),
                    ("aliases_skipped", j::num(self.aliases_skipped)),
                    ("locked_skipped", j::num(self.locked_skipped)),
                    ("locked_system", j::num(self.locked_system)),
                    // A deliberate refusal: sweep could have entered these
                    // and chose not to (credential/noise names, or a system
                    // location like /Library).
                    ("refused_system_location", j::num(self.skipped_system)),
                    // NOT a choice: read_dir() itself failed (permission
                    // denied, path too long, ...). A nonzero count here
                    // means `scanned` does not describe everything that was
                    // there. An agent must not treat it as a total.
                    ("unreadable", j::num(self.skipped_unreadable)),
                ]),
            ),
            ("root_is_synced", j::bool(self.root_is_synced)),
            ("include_tagged", j::bool(self.include_tagged)),
        ])
    }
}

/// Minimum members before sweep makes a NEW folder from its own rule. Below
/// this, the grouping is a guess from too few files and the honest answer is
/// "no clear group". The floor guards folder creation only: when the
/// destination folder is already a direct child of the root, or a saved route
/// names it, any number of files moves into it.
const MIN_STRUCTURAL_GROUP: usize = 3;

/// True when `name` is a real directory directly under the root, as the scan
/// snapshot observed it. Apply checks the same observation before each move
/// into it, so a folder that is gone by then is refused, never re-created for
/// a group the floor would not have formed. No snapshot means not observed.
fn folder_observed(scan: &ScanOutcome, name: &str) -> bool {
    let Some(snapshot) = &scan.snapshot else {
        return false;
    };
    let committed = crate::scan::TreeSnapshot::path_commitment(std::path::Path::new(name));
    snapshot
        .entries
        .iter()
        .any(|entry| entry.path == committed && entry.identity.kind == 2)
}

/// The name of the entry directly under `root` that the filesystem opens for
/// `name`, when that entry is spelled differently. A volume that ignores case
/// or Unicode composition (the macOS default) opens `images` for `Images`, so
/// the two are one folder. `None` when nothing answers to `name`, or an entry
/// is spelled exactly so. The filesystem is asked, so a case-sensitive volume
/// keeps the two apart. A root that cannot be listed is an error, never "no
/// other spelling": the caller cannot rule a clash out.
pub(crate) fn other_spelling(
    root: &std::path::Path,
    name: &str,
) -> std::io::Result<Option<String>> {
    use std::os::unix::fs::MetadataExt;
    let found = match std::fs::symlink_metadata(root.join(name)) {
        Ok(found) => found,
        Err(error) if crate::apply::is_absent(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut other = None;
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let spelled = entry.file_name();
        if spelled == name {
            return Ok(None);
        }
        if other.is_none() {
            match std::fs::symlink_metadata(entry.path()) {
                Ok(m) if m.dev() == found.dev() && m.ino() == found.ino() => {
                    other = spelled.into_string().ok();
                }
                Ok(_) => {}
                // Gone since it was listed: it is not what `name` opened.
                Err(error) if crate::apply::is_absent(&error) => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(other)
}

/// The spelling of the folder directly under `root` that the filesystem opens
/// for `name`, when it is spelled differently there: `images` for `Images`
/// where case is ignored, or a decomposed `Café` for a composed one. A caller
/// that chose `name` itself takes this spelling, so no one has to type a name
/// in a form their keyboard does not produce. `None` when nothing differs or
/// the root cannot be listed.
pub fn folder_spelled_on_disk(root: &std::path::Path, name: &str) -> Option<String> {
    other_spelling(root, name)
        .ok()
        .flatten()
        .filter(|other| root.join(other).is_dir())
}

/// Whether the folder `root` ignores letter case in the names it holds, found
/// without writing: one entry already there is looked up under its name with
/// the ASCII case flipped. The same file answering means case is ignored;
/// nothing, or another file, means it is kept. `None` when no entry has an
/// ASCII letter to flip or the folder cannot be read; callers then take the
/// two names for one, which is what a volume that ignores case does.
pub(crate) fn root_ignores_case(root: &std::path::Path) -> Option<bool> {
    use std::os::unix::fs::MetadataExt;
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let flipped: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_lowercase() {
                    c.to_ascii_uppercase()
                } else {
                    c.to_ascii_lowercase()
                }
            })
            .collect();
        if flipped == name {
            continue;
        }
        let Ok(here) = std::fs::symlink_metadata(root.join(&name)) else {
            continue;
        };
        return match std::fs::symlink_metadata(root.join(&flipped)) {
            Ok(there) => Some(there.dev() == here.dev() && there.ino() == here.ino()),
            Err(error) if crate::apply::is_absent(&error) => Some(false),
            Err(_) => None,
        };
    }
    None
}

/// The spelling a group's folder takes: that of the folder already there, as
/// the scan observed it, or `name` as given. A root that cannot be listed
/// keeps `name`; apply asks again before it moves anything and refuses then.
fn folder_spelling(scan: &ScanOutcome, name: &str) -> String {
    if !folder_observed(scan, name)
        && let Ok(Some(other)) = other_spelling(&scan.root, name)
        && folder_observed(scan, &other)
    {
        return other;
    }
    name.to_owned()
}

/// Whether two folder names are one folder under a root that ignores case
/// (`ignores_case`), or the same name where case is kept.
fn same_folder_name(a: &str, b: &str, ignores_case: bool) -> bool {
    a == b || (ignores_case && a.to_lowercase() == b.to_lowercase())
}

/// Whether a group folder `name` under `root` is one item that takes no
/// files: a package by its name, or a folder already there that is a package
/// or is seen to hold a project. A name nothing holds yet is asked only about
/// its spelling, and a folder that cannot be listed is not counted.
pub fn is_unit_destination(root: &std::path::Path, name: &str) -> bool {
    if crate::scan::is_package_name(name) {
        return true;
    }
    let path = root.join(name);
    std::fs::symlink_metadata(&path).is_ok_and(|found| found.is_dir())
        && crate::scan::is_known_unit(&path)
}

/// Settle one group whose folder is `name`. When that folder is already here,
/// files directly inside it stay where they are (they are already home) and
/// any number of the rest moves in. When sweep would have to make the folder,
/// the floor applies. Returns the files to move, or `None` when there is no
/// group; only the returned files and the in-place files are claimed.
fn settle<'a>(
    scan: &ScanOutcome,
    name: &str,
    candidates: Vec<&'a Entry>,
    claimed: &mut Vec<PathBuf>,
    untouched: &mut Vec<(PathBuf, Untouched)>,
) -> Option<Vec<&'a Entry>> {
    if !folder_observed(scan, name) {
        if candidates.len() < MIN_STRUCTURAL_GROUP {
            return None;
        }
        claimed.extend(candidates.iter().map(|e| e.path.clone()));
        return Some(candidates);
    }
    let destination = scan.root.join(name);
    let (in_place, members): (Vec<&Entry>, Vec<&Entry>) = candidates
        .into_iter()
        .partition(|e| e.path.parent() == Some(destination.as_path()));
    for entry in in_place {
        claimed.push(entry.path.clone());
        untouched.push((entry.path.clone(), Untouched::AlreadyInDestination));
    }
    if members.is_empty() {
        return None;
    }
    claimed.extend(members.iter().map(|e| e.path.clone()));
    Some(members)
}
/// Window within which camera files count as one burst.
const BURST_DAYS: u32 = 3;

/// Build a plan from metadata alone. Pure: reads no file contents.
/// One agent-supplied mapping, already validated by `validate_maps`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapSpec {
    pub ext: String,
    pub folder: String,
    /// False when the folder already exists as a direct child of the root.
    pub created: bool,
}

/// Names no mapping may target, case-insensitively: the vocabulary sweep
/// itself uses. An agent routing .bpy into "documents" would silently merge
/// its files into a built-in group's folder and make the count a lie.
const RESERVED_DESTINATIONS: &[&str] = &[
    "Images",
    "Documents",
    "Scripts",
    "Installers",
    "Archives",
    "Media",
    "Data",
    "Screenshots",
];

/// Validate agent mappings against the root. All-or-nothing: the first
/// invalid mapping fails the whole set, because an agent loop that gets a
/// partial application has to diff what happened against what it asked for,
/// and this repo's record says partially-true summaries are how users get
/// misled.
pub fn validate_maps(
    raw: &[(String, String)],
    root: &std::path::Path,
) -> Result<Vec<MapSpec>, String> {
    validate_maps_impl(raw, Some(root), false)
}

/// Check a whole existing-folder profile without looking at any folder:
/// extension and folder spelling, reserved names, and that no extension or
/// folder appears twice. A saved route for another folder's tree is not
/// checked against this one; returns the routes with normalized extensions.
pub fn check_profile_routes(raw: &[(String, String)]) -> Result<Vec<(String, String)>, String> {
    Ok(validate_maps_impl(raw, None, true)?
        .into_iter()
        .map(|map| (map.ext, map.folder))
        .collect())
}

/// Why a saved existing-folder profile route cannot be used in this folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExistingRouteError {
    /// The routes themselves are invalid: spelling, reserved names, a
    /// duplicate, or a folder name that differs from one here only by case.
    Invalid(String),
    /// Something that is not a folder already holds a route's folder name
    /// directly in the selected folder. `link` is true for a symbolic link,
    /// which is never followed, even to a folder.
    NotAFolder {
        ext: String,
        path: PathBuf,
        link: bool,
    },
}

impl std::fmt::Display for ExistingRouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(why) => f.write_str(why),
            Self::NotAFolder { ext, path, link } => write!(
                f,
                "the .{ext} route names {}, which is {}, not a folder",
                path.display(),
                if *link { "a link" } else { "a file" }
            ),
        }
    }
}

/// Validate a saved existing-folder profile. Unlike a one-shot agent map, a
/// profile may deliberately route an extension which a built-in detector
/// would otherwise claim. Refusal detectors still run before these routes.
/// A route's folder is the person's chosen destination: when it is missing,
/// the route comes back with `created: true` and apply creates it, through
/// the same checked path as a `--map` folder, only for a group that moves a
/// file. A name held by a file or a link refuses the profile by name.
pub fn validate_existing_maps(
    raw: &[(String, String)],
    root: &std::path::Path,
) -> Result<Vec<MapSpec>, ExistingRouteError> {
    // Spelling, reserved names and duplicates first, without the folder.
    let routes = validate_maps_impl(raw, None, true).map_err(ExistingRouteError::Invalid)?;
    for route in &routes {
        let path = root.join(&route.folder);
        if let Ok(found) = std::fs::symlink_metadata(&path)
            && !found.is_dir()
        {
            return Err(ExistingRouteError::NotAFolder {
                ext: route.ext.clone(),
                path,
                link: found.file_type().is_symlink(),
            });
        }
    }
    validate_maps_impl(raw, Some(root), true).map_err(ExistingRouteError::Invalid)
}

fn validate_maps_impl(
    raw: &[(String, String)],
    root: Option<&std::path::Path>,
    allow_built_in_extensions: bool,
) -> Result<Vec<MapSpec>, String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for (ext_raw, folder) in raw {
        let ext_shown = crate::shown_text(ext_raw);
        let folder_shown = crate::shown_text(folder);
        // Strip at most ONE leading dot: ".bpy" is a courtesy spelling of
        // "bpy", but "..bpy" is a typo, and silently normalising a typo into
        // a different accepted instruction is how an agent's mistake becomes
        // a move nobody asked for.
        let ext = ext_raw
            .strip_prefix('.')
            .unwrap_or(ext_raw)
            .to_ascii_lowercase();
        if ext_raw.is_empty() {
            return Err("--map: the extension before = is empty".to_owned());
        }
        if ext.is_empty() || ext.contains('.') || ext.contains('/') || ext.len() > 32 {
            return Err(format!(
                "--map: {ext_shown} is not a single extension (like bpy)"
            ));
        }
        if !allow_built_in_extensions
            && (classify::type_family(&ext).is_some() || ext == "dmg" || ext == "pkg")
        {
            return Err(format!(
                "--map: .{ext} already belongs to a built-in group; a mapping may \
                 only route extensions sweep does not know"
            ));
        }
        if crate::scan::is_document_marker(&format!("x.{ext}")) {
            return Err(format!(
                "--map: .{ext} is a project document, which sweep holds rather \
                 than moves; mapping it would fight that guard"
            ));
        }
        if !seen.insert(ext.clone()) {
            return Err(format!("--map: .{ext} is mapped twice"));
        }
        // The folder: exactly one component, visible, not a reserved name.
        if folder.is_empty() {
            return Err("--map: the folder after = is empty".to_owned());
        }
        if folder == "."
            || folder == ".."
            || folder.contains('/')
            || folder.contains('\\')
            || folder.contains('\0')
            || folder.starts_with('.')
            || folder.len() > 255
        {
            return Err(format!(
                "--map: {folder_shown} is not a plain visible folder name"
            ));
        }
        if RESERVED_DESTINATIONS
            .iter()
            .any(|r| r.eq_ignore_ascii_case(folder))
            || folder.to_ascii_lowercase().starts_with("photos")
        {
            return Err(format!(
                "--map: {folder_shown} is a name sweep itself uses; routing files \
                 there would fold them into a built-in group's count"
            ));
        }
        // A package is one item, whatever its name is given to: nothing is
        // filed inside `Tool.app` or `Deck.key`, and no folder is made with
        // such a name.
        if crate::scan::is_package_name(folder) {
            return Err(format!(
                "--map: {folder_shown} is the name of a package, which is one item; \
                 files are not put inside it"
            ));
        }
        // Two extensions may not name the same folder: --only NAME targets
        // one group, and two groups wearing one name defeats it.
        if out
            .iter()
            .any(|m: &MapSpec| m.folder.eq_ignore_ascii_case(folder))
        {
            return Err(if allow_built_in_extensions {
                format!(
                    "existing-folder profile: two extensions route to {folder_shown}; each route needs its own folder"
                )
            } else {
                format!(
                    "--map: two extensions map to {folder_shown}; each mapping needs its own folder"
                )
            });
        }
        // A target that differs from an existing folder only by case or
        // Unicode normalisation is the on-disk folder wearing a different
        // spelling. APFS would route the files into the existing directory
        // while the plan displays the agent's spelling -- two names for one
        // destination, one of them false. Refuse and name the real one.
        let Some(root) = root else {
            out.push(MapSpec {
                ext,
                folder: folder.clone(),
                created: false,
            });
            continue;
        };
        match other_spelling(root, folder) {
            Ok(Some(existing)) if root.join(&existing).is_dir() => {
                let existing_shown = crate::shown_text(&existing);
                return Err(format!(
                    "--map: {folder_shown} differs from the existing folder {existing_shown} \
                     only by spelling; use the existing name"
                ));
            }
            Ok(_) => {}
            Err(error) => {
                return Err(format!(
                    "--map: cannot list the folder to check the name {folder_shown}: {error}"
                ));
            }
        }
        let dest = root.join(folder);
        let created = match std::fs::symlink_metadata(&dest) {
            // A folder that is a package or holds a project is one item. A
            // file routed into it would become part of that item.
            Ok(m) if m.is_dir() && crate::scan::is_known_unit(&dest) => {
                return Err(format!(
                    "--map: {folder_shown} is a package or a project folder here, which \
                     sweep keeps as one item; files are not put inside it"
                ));
            }
            Ok(m) if m.is_dir() => false,
            Ok(_) => {
                return Err(format!(
                    "--map: {folder_shown} exists here but is not a folder"
                ));
            }
            Err(_) => true,
        };
        out.push(MapSpec {
            ext,
            folder: folder.clone(),
            created,
        });
    }
    Ok(out)
}

pub fn build(scan: &ScanOutcome) -> Plan {
    build_mapped(scan, &[])
}

pub fn build_mapped(scan: &ScanOutcome, maps: &[MapSpec]) -> Plan {
    build_with_policy(scan, None, maps, false, &[])
}

/// Build using the user's persistent existing-folder profile. These routes
/// are considered after every ordinary refusal and before the built-in
/// grouping rules, so the profile can express the user's taxonomy without
/// taking a file a safety rule has already held.
pub fn build_existing(scan: &ScanOutcome, maps: &[MapSpec]) -> Plan {
    build_with_policy(scan, None, maps, true, &[])
}

/// Existing-folder profile variant with caller-supplied content inspection.
/// Inspection can add refusals only; it does not change profile routing.
pub fn build_existing_with(
    scan: &ScanOutcome,
    inspector: &mut dyn Inspector,
    maps: &[MapSpec],
) -> Plan {
    build_with_policy(scan, Some(inspector), maps, true, &[])
}

/// Build a plan, optionally inspecting contents to refuse more files.
///
/// The inspector runs in pass 1 only, alongside the filename check, and its
/// result can do exactly one thing: move a file into the untouched set.
pub fn build_with(scan: &ScanOutcome, inspector: Option<&mut dyn Inspector>) -> Plan {
    build_with_maps(scan, inspector, &[])
}

pub fn build_with_maps(
    scan: &ScanOutcome,
    inspector: Option<&mut dyn Inspector>,
    maps: &[MapSpec],
) -> Plan {
    build_with_policy(scan, inspector, maps, false, &[])
}

/// The folders scheme with the person's saved preferences. Each rule is
/// matched only against files every safety hold has already let through, and
/// before any built-in grouping: a `skip` rule leaves the file where it is
/// (reported with no group, and still eligible for a proposal), and a `move`
/// rule places it in the rule's folder with no three-file floor. The first
/// matching rule wins. A rule can never reach a personal record, a project
/// file, a download in progress, a recent file, a symlink or a hidden item,
/// because none of them is a candidate by the time rules run.
pub fn build_remembered(
    scan: &ScanOutcome,
    inspector: Option<&mut dyn Inspector>,
    maps: &[MapSpec],
    memory: &[MemoryRule],
) -> Plan {
    build_with_policy(scan, inspector, maps, false, memory)
}

fn build_with_policy(
    scan: &ScanOutcome,
    inspector: Option<&mut dyn Inspector>,
    maps: &[MapSpec],
    profile_routes: bool,
    memory: &[MemoryRule],
) -> Plan {
    let mut plan = group_entries(scan, inspector, maps, profile_routes, false, memory);
    if plan.groups.is_empty() && plan.too_recent() > 0 {
        let unwindowed = group_entries(scan, None, maps, profile_routes, true, memory);
        plan.recent_would_group = would_group(&unwindowed);
    }
    plan
}

/// One saved preference: which files it matches and what it does with them.
/// Plain data, read from `sweep-preferences.toml` by the CLI. Matching is
/// deterministic and case-insensitive; nothing is learned or weighted.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MemoryRule {
    /// The file's extension, without the dot, lowercase.
    pub extension: Option<String>,
    /// A substring of the file's name, lowercase.
    pub name_contains: Option<String>,
    /// `Some(folder)` moves the file into that direct folder of the root;
    /// `None` leaves it where it is.
    pub folder: Option<String>,
}

impl MemoryRule {
    /// Whether this rule names the file `name` with extension `ext`. A rule
    /// with neither field matches nothing.
    pub fn matches(&self, name: &str, ext: &str) -> bool {
        if self.extension.is_none() && self.name_contains.is_none() {
            return false;
        }
        let ext_ok = self
            .extension
            .as_deref()
            .is_none_or(|want| !ext.is_empty() && ext.eq_ignore_ascii_case(want));
        let name_ok = self
            .name_contains
            .as_deref()
            .is_none_or(|want| name.to_lowercase().contains(&want.to_lowercase()));
        ext_ok && name_ok
    }

    /// The first rule that matches, if any.
    pub fn first<'a>(rules: &'a [MemoryRule], name: &str, ext: &str) -> Option<&'a MemoryRule> {
        rules.iter().find(|rule| rule.matches(name, ext))
    }
}

/// The same plan with the window ignored. Files still held as too recent have
/// an unreadable mtime, and waiting cannot change that.
fn would_group(unwindowed: &Plan) -> bool {
    !unwindowed.groups.is_empty() && unwindowed.too_recent() == 0
}

fn group_entries(
    scan: &ScanOutcome,
    mut inspector: Option<&mut dyn Inspector>,
    maps: &[MapSpec],
    profile_routes: bool,
    ignore_window: bool,
    memory: &[MemoryRule],
) -> Plan {
    let mut untouched: Vec<(PathBuf, Untouched)> = scan.project_holds.clone();
    let mut remaining: Vec<&Entry> = Vec::new();

    // Pass 1: the refusal detectors. Run first, remove from all others.
    // Loose project documents at the top level, before anything else. A .flp
    // sitting in Downloads used to refuse the ENTIRE sweep (it went through
    // the same check as Cargo.toml, which genuinely does mark a project
    // root). Now the document stays put, and so does its reference surface:
    // a .flp's samples are Media, a .blend's textures are Images, so holding
    // the families the document could point at protects a flat project
    // folder while the PDFs and installers beside it still sort.
    //
    // Screenshot-named files are exempt from the hold. On macOS screenshots
    // land on the Desktop -- the folder most likely to also hold a stray
    // project file -- and a project referencing a file named
    // "Screenshot 2026-08-12 at 9.15.11 AM.png" is not a real layout. The
    // name pattern is the same one the Screenshots detector uses.
    let loose_documents: Vec<&Entry> = scan
        .entries
        .iter()
        .filter(|e| !e.is_dir && crate::scan::is_document_marker(&e.name))
        .collect();
    const HELD_FAMILIES: &[&str] = &["Media", "Images", "Scripts", "Data"];
    let held_near_document = |e: &Entry| -> Option<String> {
        let first = loose_documents.first()?;
        if classify::is_screenshot(e) {
            return None;
        }
        let fam = classify::type_family(&e.ext)?;
        HELD_FAMILIES.contains(&fam).then(|| first.name.clone())
    };

    for e in &scan.entries {
        if !e.is_dir && crate::scan::is_document_marker(&e.name) {
            untouched.push((e.path.clone(), Untouched::ProjectDocument));
            continue;
        }
        if let Some(marker) = held_near_document(e) {
            untouched.push((e.path.clone(), Untouched::NearProjectDocument(marker)));
            continue;
        }
        // Filename first: it is free, and a file already refused by name is
        // never opened. Reading it could only confirm what we already decided.
        if let Some(cat) = classify::sensitive(e) {
            untouched.push((e.path.clone(), Untouched::LooksPersonal(cat)));
            continue;
        }
        if let Some(insp) = inspector.as_deref_mut()
            && let Some(cat) = insp.inspect(&e.path, &e.ext)
        {
            untouched.push((e.path.clone(), Untouched::LooksPersonal(cat)));
            continue;
        }
        // A download still running. Moving one leaves a partial file at a
        // destination the downloader is not writing to, and it never
        // finishes. Checked before the grace window because it is true
        // regardless of age -- a stalled download from last week is still in
        // flight.
        let lower = e.name.to_ascii_lowercase();
        if crate::scan::IN_FLIGHT_SUFFIXES
            .iter()
            .any(|s| lower.ends_with(s))
        {
            untouched.push((e.path.clone(), Untouched::InFlight));
            continue;
        }
        // Too recent to judge. See ScanConfig::grace for why this is mtime
        // and never atime.
        // `--since 0` means no window, and it has to mean that for every
        // file. elapsed() returns Err for a timestamp in the future, and
        // unwrap_or(true) turned that error into "too recent" even when the
        // window was zero -- so three PDFs dated 2030 were held back by a
        // scan that had been told to hold nothing back. Future mtimes are
        // ordinary: clock skew, restored backups, unpacked archives, network
        // volumes.
        //
        // With a real window a future mtime still counts as too recent. That
        // is the conservative reading of a file whose clock disagrees with
        // this one, and it is now a decision rather than the fallback of an
        // unwrap.
        // A file whose mtime could not be read, with a window in force. The
        // window's question is "was this changed recently", and the honest
        // answer here is that sweep does not know -- so it holds the file
        // back rather than treating unknown as old. Bypassing the check meant
        // an unreadable timestamp was silently the most permissive case.
        if let Some(window) = scan.grace
            && !window.is_zero()
            && e.modified.is_none()
        {
            untouched.push((e.path.clone(), Untouched::TooRecent));
            continue;
        }
        if !ignore_window
            && let Some(window) = scan.grace
            && !window.is_zero()
            && let Some(modified) = e.modified
            && modified
                .elapsed()
                .map(|since| since < window)
                .unwrap_or(true)
        {
            untouched.push((e.path.clone(), Untouched::TooRecent));
            continue;
        }
        remaining.push(e);
    }

    let mut groups: Vec<Group> = Vec::new();
    let mut claimed: Vec<PathBuf> = Vec::new();

    // A saved profile is an explicit user taxonomy. It may claim files that
    // a built-in grouping would otherwise take, but only after pass 1 has
    // removed every personal, project, in-flight, and too-recent refusal.
    // The CLI checked each destination: an existing direct folder keeps
    // `created: false`, which tells apply never to create it if it
    // disappears; a missing one is `created: true` and apply makes it for
    // the first file that moves. A route is the person's own choice, not a
    // guess, so it has no floor: one matching file moves, and a missing
    // folder is made for it. A routed extension's files never fall to a
    // built-in group.
    if profile_routes {
        for m in maps {
            let destination = scan.root.join(&m.folder);
            let in_place: Vec<&Entry> = remaining
                .iter()
                .filter(|e| !claimed.contains(&e.path))
                .filter(|e| e.path.parent().is_some_and(|parent| parent == destination))
                .filter(|e| e.ext.eq_ignore_ascii_case(&m.ext))
                .copied()
                .collect();
            for entry in in_place {
                claimed.push(entry.path.clone());
                untouched.push((entry.path.clone(), Untouched::AlreadyInDestination));
            }
            let members: Vec<&Entry> = remaining
                .iter()
                .filter(|e| !claimed.contains(&e.path))
                .filter(|e| e.ext.eq_ignore_ascii_case(&m.ext))
                .copied()
                .collect();
            if members.is_empty() {
                continue;
            }
            claimed.extend(members.iter().map(|e| e.path.clone()));
            groups.push(Group {
                name: m.folder.clone(),
                signal: Signal::Mapped {
                    ext: m.ext.clone(),
                    created: m.created,
                    saved: true,
                },
                members: members.iter().map(|e| e.path.clone()).collect(),
                accepted: false,
            });
        }
    }

    // Saved preferences: after every refusal above, before any built-in
    // group. Regular files only; a package or folder is never matched.
    let ignores_case = root_ignores_case(&scan.root).unwrap_or(true);
    let mut remembered: Vec<Group> = Vec::new();
    let mut kept_by_rule: Vec<PathBuf> = Vec::new();
    if !memory.is_empty() {
        for e in remaining.iter().filter(|e| !e.is_dir) {
            if claimed.contains(&e.path) {
                continue;
            }
            let Some(rule) = MemoryRule::first(memory, &e.name, &e.ext) else {
                continue;
            };
            claimed.push(e.path.clone());
            let Some(folder) = &rule.folder else {
                untouched.push((e.path.clone(), Untouched::NoClearGroup));
                kept_by_rule.push(e.path.clone());
                continue;
            };
            let folder = &folder_spelling(scan, folder);
            if folder_observed(scan, folder)
                && e.path.parent() == Some(scan.root.join(folder).as_path())
            {
                untouched.push((e.path.clone(), Untouched::AlreadyInDestination));
                continue;
            }
            match remembered
                .iter_mut()
                .find(|group| same_folder_name(&group.name, folder, ignores_case))
            {
                Some(group) => group.members.push(e.path.clone()),
                None => remembered.push(Group {
                    name: folder.clone(),
                    signal: Signal::Remembered { count: 0 },
                    members: vec![e.path.clone()],
                    accepted: false,
                }),
            }
        }
        for group in &mut remembered {
            group.signal = Signal::Remembered {
                count: group.members.len(),
            };
        }
    }

    // Pass 2: structural detectors, highest precision first.
    let shots: Vec<&Entry> = remaining
        .iter()
        .copied()
        .filter(|e| classify::is_screenshot(e) && !claimed.contains(&e.path))
        .collect();
    let name = folder_spelling(scan, "Screenshots");
    if let Some(shots) = settle(scan, &name, shots, &mut claimed, &mut untouched) {
        groups.push(Group {
            name,
            signal: Signal::Screenshot,
            members: shots.iter().map(|e| e.path.clone()).collect(),
            accepted: false,
        });
    }

    let mut camera_candidates: Vec<&Entry> = remaining
        .iter()
        .copied()
        .filter(|e| classify::is_camera(e) && !claimed.contains(&e.path) && e.modified.is_some())
        .collect();
    camera_candidates.sort_by_key(|e| e.modified);
    let burst_window = Duration::from_secs(u64::from(BURST_DAYS) * 86_400);
    let mut window_start = 0;
    let mut best_start = 0;
    let mut best_len = 0;
    for window_end in 0..camera_candidates.len() {
        while camera_candidates[window_end]
            .modified
            .unwrap()
            .duration_since(camera_candidates[window_start].modified.unwrap())
            .unwrap()
            > burst_window
        {
            window_start += 1;
        }
        let window_len = window_end - window_start + 1;
        if window_len > best_len {
            best_start = window_start;
            best_len = window_len;
        }
    }
    let cams: Vec<&Entry> = camera_candidates[best_start..best_start + best_len].to_vec();
    let name = match date_range(&cams) {
        Some(r) => format!("Photos, {r}"),
        None => "Photos".to_string(),
    };
    let name = folder_spelling(scan, &name);
    if !cams.is_empty()
        && let Some(cams) = settle(scan, &name, cams, &mut claimed, &mut untouched)
    {
        groups.push(Group {
            name,
            signal: Signal::CameraBurst { days: BURST_DAYS },
            members: cams.iter().map(|e| e.path.clone()).collect(),
            accepted: false,
        });
    }

    let inst: Vec<&Entry> = remaining
        .iter()
        .copied()
        .filter(|e| classify::is_installer(e) && !claimed.contains(&e.path))
        .collect();
    let name = folder_spelling(scan, "Installers");
    if let Some(inst) = settle(scan, &name, inst, &mut claimed, &mut untouched) {
        groups.push(Group {
            name,
            signal: Signal::Installer,
            members: inst.iter().map(|e| e.path.clone()).collect(),
            accepted: false,
        });
    }

    // There is deliberately no pass grouping by shared words. One existed:
    // any token in five or more filenames became a folder named after that
    // token, guarded by a hand-written stoplist. On the first real Downloads
    // folder it met, it made a folder called "apple" out of a receipt, an
    // agreement, a script and an export that shared a word, and the stoplist
    // could never have saved it -- the set of words that are not categories
    // is the whole vocabulary minus a few dozen. Frequency is not category.
    //
    // Its lifetime record on data this repo did not author: zero true
    // positives, one false positive. Both showcase groups in the fixture were
    // planted to demonstrate it. The one thing it was right about -- a
    // project cluster spanning extensions -- is caught by a better,
    // observable signal: a project file marks its folder as one unit.
    //
    // Two independent reviews converged here: one flagged the stoplist as
    // limited, the other watched the rule produce "apple". Do not
    // reintroduce a token pass; extend the structural detectors instead.

    // Pass 3: type families. A file's extension says what it IS, which is the
    // question a folder name should answer. Extensions the table does not
    // know are left alone rather than swept into an "Other" drawer. The table
    // is the whole mechanism -- the OS is not consulted -- and unknown means
    // untouched, because filing formats sweep cannot name would mean
    // maintaining a list of every app's private extension forever.
    {
        let mut by_family: BTreeMap<&'static str, Vec<&Entry>> = BTreeMap::new();
        for e in remaining.iter().filter(|e| !claimed.contains(&e.path)) {
            if let Some(fam) = classify::type_family(&e.ext) {
                by_family.entry(fam).or_default().push(e);
            }
        }
        for (family, members) in by_family {
            let name = folder_spelling(scan, family);
            let Some(members) = settle(scan, &name, members, &mut claimed, &mut untouched) else {
                continue;
            };
            groups.push(Group {
                name,
                signal: Signal::TypeFamily {
                    exts: members.iter().map(|e| e.ext.to_lowercase()).collect(),
                },
                members: members.iter().map(|e| e.path.clone()).collect(),
                accepted: false,
            });
        }
    }

    // Agent mappings, last and least: they may claim only what every
    // built-in pass declined. A mapping can never take a file from a
    // detector, and nothing here runs before the refusals -- a personal
    // record, a held document's reference surface, a fresh file or an
    // in-flight download never reaches this point. A --map folder that sweep
    // would have to make keeps the three-file floor of every structural
    // group: below it, --map would be an arbitrary one-file move command
    // wearing a safety vocabulary. Into a folder that is already here, any
    // number moves, the same as a built-in group.
    for m in maps.iter().filter(|_| !profile_routes) {
        let members: Vec<&Entry> = remaining
            .iter()
            .filter(|e| !claimed.contains(&e.path))
            .filter(|e| e.ext.eq_ignore_ascii_case(&m.ext))
            .copied()
            .collect();
        let Some(members) = settle(scan, &m.folder, members, &mut claimed, &mut untouched) else {
            continue;
        };
        groups.push(Group {
            name: m.folder.clone(),
            signal: Signal::Mapped {
                ext: m.ext.clone(),
                created: m.created,
                saved: false,
            },
            members: members.iter().map(|e| e.path.clone()).collect(),
            accepted: false,
        });
    }

    // Everything still unclaimed is honestly reported as ungrouped.
    for e in remaining.iter().filter(|e| !claimed.contains(&e.path)) {
        untouched.push((e.path.clone(), Untouched::NoClearGroup));
    }

    // Saved-preference groups come first. A built-in group bound for the
    // same folder joins it, so one folder is one group; the signal still
    // counts only the files a preference placed.
    if !remembered.is_empty() {
        let mut rest = Vec::with_capacity(groups.len());
        for group in groups {
            match remembered
                .iter_mut()
                .find(|r| same_folder_name(&r.name, &group.name, ignores_case))
            {
                Some(target) => target.members.extend(group.members),
                None => rest.push(group),
            }
        }
        remembered.extend(rest);
        groups = remembered;
    }

    // A package or a project folder is one item, and nothing is filed inside
    // one, whichever rule chose the name: a built-in group, a saved
    // preference, a route or a mapping. Such a group is not planned, and its
    // files stay where they are with no group.
    let mut held_for_folder: Vec<(PathBuf, String)> = Vec::new();
    groups.retain(|group| {
        if !is_unit_destination(&scan.root, &group.name) {
            return true;
        }
        for path in &group.members {
            untouched.push((path.clone(), Untouched::NoClearGroup));
            held_for_folder.push((path.clone(), group.name.clone()));
        }
        false
    });

    // A destination folder that already exists and carries the immutable
    // flag cannot receive anything. Its group is held here, by name, and its
    // members are counted as locked, so apply never has to refuse it.
    // An existing destination whose lock state cannot be verified is held as
    // unreadable rather than assumed unlocked.
    let mut locked_skipped = scan.locked_skipped;
    let mut locked_system = scan.locked_system;
    let mut locked_fat = scan.locked_fat;
    let mut skipped_unreadable = scan.skipped_unreadable;
    groups.retain(|group| {
        let dest = scan.root.join(&group.name);
        match crate::scan::check_lock_at(&dest) {
            Ok(crate::scan::LockState::Locked(kind)) => {
                locked_skipped += group.members.len();
                if crate::scan::has_system_lock_flag(&dest) {
                    locked_system += group.members.len();
                }
                if kind == crate::scan::LockKind::FatSysImmutable {
                    locked_fat += group.members.len();
                }
                false
            }
            Ok(crate::scan::LockState::Unknown) => {
                skipped_unreadable += group.members.len();
                false
            }
            Ok(crate::scan::LockState::Unlocked | crate::scan::LockState::NotInspectable) => true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
            Err(_) => {
                skipped_unreadable += group.members.len();
                false
            }
        }
    });

    untouched.sort_by(|a, b| a.0.cmp(&b.0));
    let unclaimed = untouched
        .iter()
        .filter(|(_, reason)| *reason == Untouched::NoClearGroup)
        .map(|(path, _)| path.clone())
        .collect();

    let mut plan = Plan {
        observations: scan.snapshot.clone(),
        journal_metadata: Default::default(),
        root: scan.root.clone(),
        groups,
        untouched,
        unclaimed,
        scanned: scan.entries.len(),
        skipped_hidden: scan.skipped_hidden,
        skipped_symlink: scan.skipped_symlink,
        aliases_skipped: scan.aliases_skipped,
        locked_skipped,
        locked_system,
        locked_fat,
        recent_would_group: false,
        held_for_folder,
        kept_by_rule,
        skipped_system: scan.skipped_system,
        skipped_project: scan.skipped_project,
        skipped_in_flight: scan.skipped_in_flight,
        skipped_package: scan.skipped_package,
        skipped_unreadable,
        skipped_tagged: scan.skipped_tagged,
        include_tagged: scan.include_tagged,
        adds_tags: false,
        root_is_synced: scan.root_is_synced,
        allow_sync: scan.allow_sync,
    };
    // Only regular files can be placed by a proposal. A package or folder
    // that no group claimed stays in the left-alone list but is not eligible.
    let regular: Vec<PathBuf> = plan
        .unclaimed
        .iter()
        .filter(|path| plan.observed_file_size(path).is_some())
        .cloned()
        .collect();
    plan.unclaimed = regular;
    plan
}

/// How "new" is decided for a tag, in two sentences. Finder's own tag list is
/// not readable without extra permissions, so a tag counts as existing only
/// when it is already on a file sweep could tag in the scanned folder.
pub const TAG_NEW_RULE: &str = "A tag is new when no file in the scanned folder carries it.";
pub const TAG_LIST_NOTE: &str = "Finder's own tag list cannot be read, so a tag you use in Finder but not on a file here also shows as new.";
/// Both sentences, for the JSON result.
pub const TAG_BASIS: &str = "A tag is new when no file in the scanned folder carries it. Finder's own tag list cannot be read, so a tag you use in Finder but not on a file here also shows as new.";

/// One tag a caller asked for: files with this extension get this tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagSpec {
    pub ext: String,
    pub name: String,
}

/// Validate `--map EXT=TAG` pairs for `--scheme tags`. All-or-nothing, like
/// folder maps. Any extension may be mapped: a tag claims no destination, so
/// the built-in groups do not conflict. A tag name is plain text from the
/// caller; sweep never makes one up.
pub fn validate_tag_maps(raw: &[(String, String)]) -> Result<Vec<TagSpec>, String> {
    if raw.is_empty() {
        return Err(
            "--scheme tags needs at least one --map EXT=TAG (sweep never invents a tag)".into(),
        );
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for (ext_raw, name) in raw {
        let ext = ext_raw
            .strip_prefix('.')
            .unwrap_or(ext_raw)
            .to_ascii_lowercase();
        if ext.is_empty() || ext.contains('.') || ext.contains('/') || ext.len() > 32 {
            return Err(format!(
                "--map: {} is not a single extension (like pdf)",
                crate::shown_text(ext_raw)
            ));
        }
        if !seen.insert(ext.clone()) {
            return Err(format!("--map: .{ext} is mapped twice"));
        }
        crate::tags::validate_name(name).map_err(|why| format!("--map: {why}"))?;
        out.push(TagSpec {
            ext,
            name: name.clone(),
        });
    }
    Ok(out)
}

/// The seven colour tags Finder ships with, and the colour number it stores
/// after the name. Adding one of these by name must write the number, or the
/// tag would show without its colour.
fn finder_colour_tag(name: &str) -> Option<&'static str> {
    match name.to_lowercase().as_str() {
        "gray" | "grey" => Some("Gray\n1"),
        "green" => Some("Green\n2"),
        "purple" => Some("Purple\n3"),
        "blue" => Some("Blue\n4"),
        "yellow" => Some("Yellow\n5"),
        "red" => Some("Red\n6"),
        "orange" => Some("Orange\n7"),
        _ => None,
    }
}

/// Build a tag plan: which files get which tag. Reads each taggable file's tag
/// attribute (never its contents) to learn which tags exist in the folder and
/// which files already carry the one asked for. Writes nothing.
///
/// Every safety refusal still applies: a file sweep would not touch is not
/// tagged either, and its tags are not read. A file whose tag state cannot be
/// parsed is listed as unreadable and given nothing.
pub fn build_tags(
    scan: &ScanOutcome,
    specs: &[TagSpec],
    inspector: Option<&mut dyn Inspector>,
) -> Plan {
    let mut plan = tag_entries(scan, specs, inspector, false);
    if plan.groups.is_empty() && plan.too_recent() > 0 {
        plan.recent_would_group = would_group(&tag_entries(scan, specs, None, true));
    }
    plan
}

fn tag_entries(
    scan: &ScanOutcome,
    specs: &[TagSpec],
    inspector: Option<&mut dyn Inspector>,
    ignore_window: bool,
) -> Plan {
    use std::collections::{BTreeMap, HashSet};
    let mut plan = group_entries(scan, inspector, &[], false, ignore_window, &[]);
    // A tag plan moves nothing, so no folder keeps a file out of it.
    plan.held_for_folder.clear();
    let refused: HashSet<PathBuf> = plan
        .untouched
        .iter()
        .filter(|(_, reason)| *reason != Untouched::NoClearGroup)
        .map(|(path, _)| path.clone())
        .collect();
    let mut candidates: Vec<&Entry> = scan
        .entries
        .iter()
        .filter(|entry| !entry.is_dir && !refused.contains(&entry.path))
        .collect();
    candidates.sort_by(|a, b| a.path.cmp(&b.path));

    // Tag state of every file that could be tagged. `None`: unknown.
    let states: Vec<Option<Vec<String>>> = candidates
        .iter()
        .map(|entry| match crate::tags::read(&entry.path) {
            Ok(None) => Some(Vec::new()),
            Ok(Some(raw)) => crate::tags::decode(&raw),
            Err(_) => None,
        })
        .collect();
    // Tags already on those files, by lower-cased name, keeping the first
    // stored spelling (with its colour) so a new use matches the old one.
    let mut known: BTreeMap<String, String> = BTreeMap::new();
    for entry in states.iter().flatten().flatten() {
        known
            .entry(crate::tags::name_of(entry).to_lowercase())
            .or_insert_with(|| entry.clone());
    }

    let mut groups = Vec::new();
    let mut claimed: HashSet<PathBuf> = HashSet::new();
    for spec in specs {
        let (entry, new) = match known.get(&spec.name.to_lowercase()) {
            Some(existing) => (existing.clone(), false),
            None => (
                finder_colour_tag(&spec.name).map_or_else(|| spec.name.clone(), str::to_string),
                true,
            ),
        };
        let display = crate::tags::name_of(&entry).to_string();
        let mut members = Vec::new();
        for (candidate, state) in candidates.iter().zip(&states) {
            if !candidate.ext.eq_ignore_ascii_case(&spec.ext) {
                continue;
            }
            claimed.insert(candidate.path.clone());
            match state {
                None => plan
                    .untouched
                    .push((candidate.path.clone(), Untouched::TagStateUnreadable)),
                Some(tags)
                    if tags
                        .iter()
                        .any(|tag| crate::tags::same_name(crate::tags::name_of(tag), &display)) =>
                {
                    plan.untouched
                        .push((candidate.path.clone(), Untouched::TagAlreadyPresent));
                }
                Some(_) => members.push(candidate.path.clone()),
            }
        }
        if members.is_empty() {
            continue;
        }
        groups.push(Group {
            name: display,
            signal: Signal::Tagged {
                ext: spec.ext.clone(),
                new,
                entry,
            },
            members,
            accepted: false,
        });
    }
    // A claimed file is no longer "matched no group".
    plan.untouched
        .retain(|(path, reason)| !(*reason == Untouched::NoClearGroup && claimed.contains(path)));
    plan.untouched.sort_by(|a, b| a.0.cmp(&b.0));
    let regular: Vec<PathBuf> = plan
        .untouched
        .iter()
        .filter(|(path, reason)| {
            *reason == Untouched::NoClearGroup && plan.observed_file_size(path).is_some()
        })
        .map(|(path, _)| path.clone())
        .collect();
    plan.unclaimed = regular;
    plan.groups = groups;
    plan.adds_tags = true;
    plan.include_tagged = false;
    plan.skipped_tagged = 0;
    plan
}

/// Human date range for a set of entries, from mtime only.
fn date_range(entries: &[&Entry]) -> Option<String> {
    let mut times: Vec<SystemTime> = entries.iter().filter_map(|e| e.modified).collect();
    if times.is_empty() {
        return None;
    }
    times.sort();
    let lo = times
        .first()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())?
        .as_secs();
    let hi = times
        .last()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())?
        .as_secs();
    let ((lo_year, a), (hi_year, b)) = (civil_date(lo as i64), civil_date(hi as i64));
    Some(if lo_year == hi_year && a == b {
        a
    } else if lo_year == hi_year {
        format!("{a}–{b}, {lo_year}")
    } else {
        format!("{a}, {lo_year}–{b}, {hi_year}")
    })
}

/// Days-from-epoch to `Mon D`, without pulling in a date crate.
/// Howard Hinnant's civil_from_days.
fn civil_date(secs: i64) -> (i64, String) {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, format!("{} {}", MONTHS[(m - 1) as usize], d))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spelling_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "etude-spelling-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root.canonicalize().unwrap()
    }

    // Rule: a root that cannot be listed is an error, never "no other
    // spelling", so apply refuses before it moves anything.
    #[test]
    fn a_root_that_cannot_be_listed_is_an_error_not_no_other_spelling() {
        use std::os::unix::fs::PermissionsExt;
        let root = spelling_root("unlisted");
        std::fs::create_dir(root.join("images")).unwrap();
        // Search but no read: the name opens, the listing does not.
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o300)).unwrap();
        let listed = std::fs::read_dir(&root).is_ok();
        let found = other_spelling(&root, "images");
        let missing = other_spelling(&root, "absent");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        if listed {
            // A user who may read any folder: the permission does not bind.
            return;
        }
        assert!(found.is_err(), "{found:?}");
        assert!(matches!(missing, Ok(None)), "{missing:?}");
    }

    // Rule: whether case is ignored is read from the folder, without writing.
    #[test]
    fn the_case_probe_agrees_with_the_volume_and_writes_nothing() {
        let root = spelling_root("probe");
        assert_eq!(root_ignores_case(&root), None, "no entry to ask about");
        std::fs::write(root.join("1234"), b"").unwrap();
        assert_eq!(root_ignores_case(&root), None, "no letter to flip");
        std::fs::write(root.join("probe"), b"").unwrap();
        let folds = root.join("PROBE").exists();
        assert_eq!(root_ignores_case(&root), Some(folds));
        let mut names: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["1234", "probe"]);
        assert!(same_folder_name("images", "images", false));
        assert!(!same_folder_name("images", "Images", false));
        assert!(same_folder_name("images", "Images", true));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn map_messages_show_names_as_typed_without_debug_quotes() {
        let root = std::env::temp_dir();
        assert_eq!(
            validate_maps(&[("".into(), "Box".into())], &root).unwrap_err(),
            "--map: the extension before = is empty"
        );
        assert_eq!(
            validate_maps(&[("bpy".into(), "".into())], &root).unwrap_err(),
            "--map: the folder after = is empty"
        );
        let bad_ext = validate_maps(&[("a/b \"c\"".into(), "Box".into())], &root).unwrap_err();
        assert_eq!(
            bad_ext,
            "--map: a/b \"c\" is not a single extension (like bpy)"
        );
        let bad_folder = validate_maps(&[("bpy".into(), ".hid\"den x".into())], &root).unwrap_err();
        assert_eq!(
            bad_folder,
            "--map: .hid\"den x is not a plain visible folder name"
        );
        let twice = validate_maps(
            &[
                ("bpy".into(), "Blend\"er x".into()),
                ("xyz".into(), "Blend\"er x".into()),
            ],
            &root,
        )
        .unwrap_err();
        assert_eq!(
            twice,
            "--map: two extensions map to Blend\"er x; each mapping needs its own folder"
        );
        let tags = validate_tag_maps(&[("a/b\n\"c\"".into(), "Red".into())]).unwrap_err();
        assert_eq!(
            tags,
            "--map: a/b?\"c\" is not a single extension (like pdf)"
        );
    }

    #[test]
    fn a_plan_fault_survives_inside_an_io_error() {
        let error = std::io::Error::from(PlanFault::NotAPlan);
        assert_eq!(PlanFault::of(&error), Some(PlanFault::NotAPlan));
        assert_eq!(
            PlanFault::of(&std::io::Error::other("something else")),
            None
        );
        assert_eq!(PlanFault::of(&std::io::Error::from_raw_os_error(2)), None);
    }

    #[test]
    fn decision_classes_are_declared_from_user_choice_to_builtin_grouping() {
        assert_eq!(
            DECISION_PRECEDENCE,
            &[
                DecisionClass::UserExclusion,
                DecisionClass::SafetyRefusal,
                DecisionClass::BuiltInGrouping,
                DecisionClass::AgentMapping,
            ]
        );
        assert_eq!(DECLARED_SCHEMES, &["folders", "existing", "tags"]);
        assert_eq!(
            SCAN_STATE_ACCOUNTING
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>(),
            [
                "locked",
                "immutable",
                "invisible",
                "alias",
                "iCloud placeholder",
                "coordinated write",
            ]
        );
    }

    fn cam_entry(name: &str, modified_secs: u64) -> Entry {
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        Entry {
            path: PathBuf::from(name),
            name: name.to_string(),
            ext,
            size: 1,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(modified_secs)),
            is_dir: false,
            is_package: false,
        }
    }

    fn scan_outcome(entries: Vec<Entry>) -> ScanOutcome {
        ScanOutcome {
            snapshot: None,
            grace: None,
            root: PathBuf::from("/fixture"),
            entries,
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
            include_tagged: false,
            root_is_synced: false,
            allow_sync: false,
        }
    }

    /// A file whose mtime cannot be read is held back, not swept.
    ///
    /// The grace window asks "was this changed recently". When the timestamp
    /// is unreadable the honest answer is that sweep does not know, and the
    /// old code answered "no" by skipping the check entirely -- so an
    /// unreadable timestamp was quietly the most permissive case there is.
    #[test]
    fn a_file_whose_age_cannot_be_read_is_held_back_by_a_live_window() {
        let mut entries: Vec<Entry> = (0..3)
            .map(|i| cam_entry(&format!("report_{i}.pdf"), 0))
            .collect();
        for e in &mut entries {
            e.modified = None;
        }
        let mut scan = scan_outcome(entries);
        scan.grace = Some(Duration::from_secs(24 * 60 * 60));

        let p = build(&scan);
        assert_eq!(
            p.too_recent(),
            3,
            "files with an unreadable mtime were swept by a live grace window"
        );
        assert!(
            p.groups.is_empty(),
            "an unreadable timestamp must not be the most permissive case"
        );
        assert!(
            !p.only_too_recent(),
            "waiting cannot make an unreadable timestamp readable"
        );

        // With the window off, they are eligible again -- zero means zero.
        scan.grace = Some(Duration::ZERO);
        let p = build(&scan);
        assert_eq!(
            p.too_recent(),
            0,
            "--since 0 must hold nothing back, unreadable mtime included"
        );
    }

    /// The full validation surface of --map, one probe per rule.
    ///
    /// Table-driven over the failure modes so a rule added later gets a probe
    /// by pattern. Every rejection must carry a message a person can act on.
    #[test]
    fn map_validation_refuses_each_bad_shape_and_says_why() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("sweep_mapval_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("Blender")).unwrap();
        fs::write(root.join("notafolder"), b"x").unwrap();

        let bad: &[(&str, &str, &str)] = &[
            ("", "X", "empty extension"),
            ("b.py", "X", "dotted extension"),
            ("pdf", "X", "built-in family"),
            ("dmg", "X", "installer detector"),
            ("flp", "X", "project document"),
            ("bpy", "", "empty folder"),
            ("bpy", "..", "dot-dot"),
            ("bpy", "a/b", "path separator"),
            ("bpy", ".hidden", "leading dot"),
            ("bpy", "Documents", "reserved family name"),
            ("bpy", "screenshots", "reserved, case-folded"),
            ("bpy", "Photos, Jan", "photos namespace"),
            ("bpy", "notafolder", "exists but is a file"),
        ];
        for (ext, folder, why) in bad {
            let r = validate_maps(&[(ext.to_string(), folder.to_string())], &root);
            assert!(r.is_err(), "{why}: {ext}={folder} was accepted");
        }
        // duplicate ext across two maps
        assert!(
            validate_maps(
                &[
                    ("bpy".into(), "Blender".into()),
                    ("BPY".into(), "Other".into())
                ],
                &root
            )
            .is_err(),
            "the same extension mapped twice was accepted"
        );

        // and the two good shapes
        let ok = validate_maps(&[("bpy".into(), "Blender".into())], &root).unwrap();
        assert!(!ok[0].created, "an existing folder was marked created");
        let ok = validate_maps(&[("bpy".into(), "Fresh".into())], &root).unwrap();
        assert!(ok[0].created, "a new folder was not marked agent-created");

        let _ = fs::remove_dir_all(&root);
    }

    /// A saved route's missing folder is the person's chosen destination:
    /// it comes back marked created, never refused. A file or a link that
    /// holds the name is refused by name, and says which it is.
    #[test]
    fn a_missing_saved_route_folder_is_created_and_a_file_or_link_is_refused() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("sweep_existval_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("Reading")).unwrap();
        fs::write(root.join("Box"), b"x").unwrap();
        std::os::unix::fs::symlink(root.join("Reading"), root.join("Linked")).unwrap();

        let ok = validate_existing_maps(
            &[
                ("pdf".into(), "Reading".into()),
                ("qoi".into(), "Fresh".into()),
            ],
            &root,
        )
        .unwrap();
        assert!(!ok[0].created, "an existing folder was marked created");
        assert!(
            ok[1].created,
            "a missing route folder was not marked created"
        );
        assert!(!root.join("Fresh").exists(), "validating created a folder");

        let file = validate_existing_maps(&[("qoi".into(), "Box".into())], &root).unwrap_err();
        assert_eq!(
            file,
            ExistingRouteError::NotAFolder {
                ext: "qoi".into(),
                path: root.join("Box"),
                link: false,
            }
        );
        assert!(file.to_string().ends_with("which is a file, not a folder"));
        assert!(!file.to_string().contains('"'), "{file}");
        let link = validate_existing_maps(&[("qoi".into(), "Linked".into())], &root).unwrap_err();
        assert!(
            matches!(link, ExistingRouteError::NotAFolder { link: true, .. }),
            "{link:?}"
        );
        assert!(link.to_string().contains("which is a link, not a folder"));
        // Route problems still come first, before any folder is looked at.
        let twice = validate_existing_maps(
            &[("qoi".into(), "Box".into()), ("qoi".into(), "Other".into())],
            &root,
        )
        .unwrap_err();
        assert!(matches!(twice, ExistingRouteError::Invalid(_)), "{twice:?}");
        let _ = fs::remove_dir_all(&root);
    }

    /// A saved route has no floor: two routed PDFs and one routed .heic form
    /// their saved groups instead of joining a built-in group or being
    /// reported as having no group, and a group carries the created folder
    /// and the saved mark.
    #[test]
    fn a_saved_route_moves_one_or_two_files_and_never_reports_them_ungrouped() {
        let entries = vec![
            cam_entry("a.pdf", 1000),
            cam_entry("b.pdf", 1000),
            cam_entry("c.docx", 1000),
            cam_entry("d.docx", 1000),
            cam_entry("e.docx", 1000),
            cam_entry("only.heic", 1000),
            cam_entry("one.qoi", 1000),
            cam_entry("two.qoi", 1000),
            cam_entry("three.qoi", 1000),
        ];
        let scan = scan_outcome(entries);
        let maps = vec![
            MapSpec {
                ext: "pdf".into(),
                folder: "Reading".into(),
                created: true,
            },
            MapSpec {
                ext: "heic".into(),
                folder: "Phone".into(),
                created: true,
            },
            MapSpec {
                ext: "qoi".into(),
                folder: "Images Of Mine".into(),
                created: true,
            },
        ];
        let p = build_existing(&scan, &maps);
        let members = |name: &str| -> Vec<String> {
            let group = p
                .groups
                .iter()
                .find(|g| g.name == name)
                .unwrap_or_else(|| panic!("no {name} group"));
            let mut names: Vec<String> = group
                .members
                .iter()
                .map(|m| m.file_name().unwrap().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        assert_eq!(members("Reading"), ["a.pdf", "b.pdf"]);
        assert_eq!(members("Phone"), ["only.heic"]);
        assert_eq!(members("Documents"), ["c.docx", "d.docx", "e.docx"]);
        assert!(p.unclaimed.is_empty(), "{:?}", p.unclaimed);
        assert_eq!(p.no_clear_group(), 0, "routed files reported as no group");
        let json = p.to_json();
        assert!(
            json.contains("\"no_clear_group\":0"),
            "routed files counted as no group: {json}"
        );
        assert!(json.contains("\"no_clear_group_paths\":[]"), "{json}");
        assert!(json.contains("\"unknown_extensions\":{}"), "{json}");
        let routed = p
            .groups
            .iter()
            .find(|g| g.name == "Images Of Mine")
            .expect("the routed group forms");
        assert_eq!(
            routed.signal,
            Signal::Mapped {
                ext: "qoi".into(),
                created: true,
                saved: true,
            }
        );
        assert_eq!(
            routed.signal.describe(),
            ".qoi (saved route, new folder sweep creates)"
        );
    }

    /// The floor guards folder creation only. Two PDFs with no Documents
    /// folder stay as "no clear group"; one or two move when a Documents
    /// folder is already here; a PDF already inside it stays in place; and a
    /// `--map` folder follows the same rule.
    #[test]
    fn the_floor_applies_only_when_sweep_would_make_the_folder() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("sweep_floor_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let cfg = |depth| crate::scan::ScanConfig {
            depth,
            grace: Some(Duration::ZERO),
            ..Default::default()
        };
        let plan_at = |depth| build(&crate::scan::scan(&root, &cfg(depth)).unwrap());
        let group_of = |p: &Plan, name: &str| -> Option<Vec<String>> {
            p.groups.iter().find(|g| g.name == name).map(|g| {
                let mut names: Vec<String> = g
                    .members
                    .iter()
                    .map(|m| m.file_name().unwrap().to_string_lossy().into_owned())
                    .collect();
                names.sort();
                names
            })
        };

        fs::write(root.join("a.pdf"), b"a").unwrap();
        fs::write(root.join("b.pdf"), b"b").unwrap();
        let p = plan_at(1);
        assert_eq!(
            group_of(&p, "Documents"),
            None,
            "a new folder from two files"
        );
        assert_eq!(p.no_clear_group(), 2);

        fs::create_dir(root.join("Documents")).unwrap();
        let p = plan_at(1);
        assert_eq!(group_of(&p, "Documents").unwrap(), ["a.pdf", "b.pdf"]);
        assert_eq!(p.no_clear_group(), 0);
        fs::remove_file(root.join("b.pdf")).unwrap();
        let p = plan_at(1);
        assert_eq!(group_of(&p, "Documents").unwrap(), ["a.pdf"]);

        fs::write(root.join("Documents/inside.pdf"), b"i").unwrap();
        let p = plan_at(2);
        assert_eq!(group_of(&p, "Documents").unwrap(), ["a.pdf"]);
        assert_eq!(p.already_in_destination(), 1);
        fs::remove_file(root.join("a.pdf")).unwrap();
        let p = plan_at(2);
        assert_eq!(
            group_of(&p, "Documents"),
            None,
            "a group with nothing to move"
        );
        assert_eq!(p.already_in_destination(), 1);
        assert_eq!(p.no_clear_group(), 0);

        fs::remove_dir_all(root.join("Documents")).unwrap();
        fs::write(root.join("one.bpy"), b"1").unwrap();
        fs::write(root.join("two.bpy"), b"2").unwrap();
        let missing = validate_maps(&[("bpy".into(), "Fresh".into())], &root).unwrap();
        let scan = crate::scan::scan(&root, &cfg(1)).unwrap();
        assert_eq!(group_of(&build_mapped(&scan, &missing), "Fresh"), None);
        fs::create_dir(root.join("Blender")).unwrap();
        let here = validate_maps(&[("bpy".into(), "Blender".into())], &root).unwrap();
        let scan = crate::scan::scan(&root, &cfg(1)).unwrap();
        assert_eq!(
            group_of(&build_mapped(&scan, &here), "Blender").unwrap(),
            ["one.bpy", "two.bpy"]
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// A mapping claims only what every built-in pass declined.
    ///
    /// The .bpy named like a tax form goes to the personal hold, not to the
    /// agent's folder -- no mapping outranks a refusal, and the map takes
    /// exactly the remainder.
    #[test]
    fn a_map_cannot_take_a_file_a_refusal_already_holds() {
        let mut entries = vec![
            cam_entry("model_a.bpy", 1000),
            cam_entry("model_b.bpy", 1000),
            cam_entry("model_c.bpy", 1000),
            cam_entry("tax_return_2025.bpy", 1000),
        ];
        for e in &mut entries {
            e.modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1000));
        }
        let scan = scan_outcome(entries);
        let maps = vec![MapSpec {
            ext: "bpy".into(),
            folder: "Blender".into(),
            created: true,
        }];
        let p = build_mapped(&scan, &maps);
        let g = p
            .groups
            .iter()
            .find(|g| g.name == "Blender")
            .expect("the mapped group forms");
        assert_eq!(g.members.len(), 3, "the map took a refused file");
        assert!(
            !g.members.iter().any(|m| m.ends_with("tax_return_2025.bpy")),
            "a personal-looking file was routed by an agent mapping"
        );
        assert!(
            p.untouched
                .iter()
                .any(|(path, u)| path.ends_with("tax_return_2025.bpy")
                    && matches!(u, Untouched::LooksPersonal(_))),
            "the tax-named file is not in the personal hold"
        );

        let mut photos = vec![
            cam_entry("IMG_1001.jpg", 1000),
            cam_entry("IMG_1002.jpg", 1000),
            cam_entry("IMG_1003.jpg", 1000),
        ];
        for entry in &mut photos {
            entry.modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1000));
        }
        let scan = scan_outcome(photos);
        let maps = vec![MapSpec {
            ext: "jpg".into(),
            folder: "AgentPhotos".into(),
            created: true,
        }];
        let p = build_mapped(&scan, &maps);
        assert!(
            p.groups.iter().any(|g| g.name.starts_with("Photos")),
            "the built-in camera detector did not claim its group"
        );
        assert!(
            p.groups.iter().all(|g| g.name != "AgentPhotos"),
            "an agent mapping outranked the built-in grouping"
        );
    }

    #[test]
    fn agent_maps_never_claim_files_held_by_safety_rules() {
        let now = SystemTime::now();
        let cases: &[(&str, Vec<Entry>, &str)] = &[
            (
                "recent",
                vec![
                    cam_entry("one.bpy", 0),
                    cam_entry("two.bpy", 0),
                    cam_entry("three.bpy", 0),
                ],
                "bpy",
            ),
            (
                "in-flight",
                vec![
                    cam_entry("one.download", 0),
                    cam_entry("two.download", 0),
                    cam_entry("three.download", 0),
                ],
                "download",
            ),
            (
                "project document",
                vec![cam_entry("scene.blend", 0)],
                "blend",
            ),
            (
                "project reference surface",
                vec![
                    cam_entry("scene.blend", 0),
                    cam_entry("texture_a.png", 0),
                    cam_entry("texture_b.png", 0),
                    cam_entry("texture_c.png", 0),
                ],
                "png",
            ),
        ];

        for (reason, entries, ext) in cases {
            let mut scan = scan_outcome(entries.clone());
            if *reason == "recent" {
                scan.grace = Some(Duration::from_secs(24 * 60 * 60));
                for entry in &mut scan.entries {
                    entry.modified = Some(now);
                }
            }
            let mapped = build_mapped(
                &scan,
                &[MapSpec {
                    ext: (*ext).into(),
                    folder: "AgentChoice".into(),
                    created: true,
                }],
            );
            assert!(
                mapped.groups.iter().all(|g| g.name != "AgentChoice"),
                "agent mapping overrode the {reason} safety hold"
            );
            assert!(
                !mapped.untouched.is_empty(),
                "the {reason} safety hold was not represented in the plan"
            );
        }
    }

    #[test]
    fn camera_files_spanning_years_are_not_called_a_burst() {
        // Same filename shape, mtimes years apart. No 3-day window holds
        // enough of them, so no group should be produced. Definitely no
        // "taken within 3 days" claim should be made either.
        let entries = vec![
            cam_entry("IMG_0001.jpg", 1_577_836_800), // 2020-01-01
            cam_entry("IMG_0002.jpg", 1_655_251_200), // 2022-06-15
            cam_entry("IMG_0003.jpg", 1_710_028_800), // 2024-03-10
            cam_entry("IMG_0004.jpg", 1_767_225_600), // 2026-01-01
        ];
        let out = scan_outcome(entries);
        let p = build(&out);
        assert!(
            !p.groups
                .iter()
                .any(|g| matches!(g.signal, Signal::CameraBurst { .. })),
            "camera files years apart were grouped as a burst: {:?}",
            p.groups
        );
    }

    #[test]
    fn real_burst_across_a_year_boundary_names_both_years() {
        // Three camera files two days apart, straddling New Year's. A
        // genuine burst that also exercises the multi-year label.
        let entries = vec![
            cam_entry("IMG_0001.jpg", 1_767_139_200), // 2025-12-31
            cam_entry("IMG_0002.jpg", 1_767_225_600), // 2026-01-01
            cam_entry("IMG_0003.jpg", 1_767_312_000), // 2026-01-02
        ];
        let out = scan_outcome(entries);
        let p = build(&out);
        let burst = p
            .groups
            .iter()
            .find(|g| matches!(g.signal, Signal::CameraBurst { .. }))
            .expect("three camera files within 3 days should form a burst group");
        assert_eq!(burst.members.len(), 3);
        assert_eq!(burst.name, "Photos, Dec 31, 2025–Jan 2, 2026");
    }

    #[test]
    fn date_range_does_not_collapse_a_multi_year_span_to_one_date() {
        let a = cam_entry("a.jpg", 1_577_836_800); // 2020-01-01
        let b = cam_entry("b.jpg", 1_767_225_600); // 2026-01-01
        let range = date_range(&[&a, &b]).expect("both entries have modified times");
        assert_ne!(
            range, "Jan 1",
            "multi-year range collapsed to a single date"
        );
        assert_eq!(range, "Jan 1, 2020–Jan 1, 2026");
    }
}

mod codec;

pub const PLAN_SCHEMA_VERSION: u32 = 1;
pub const MAX_PLAN_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingContext {
    pub tool: String,
    pub tool_version: String,
    pub profile: String,
    pub observation_contract: String,
}

impl BindingContext {
    pub fn new(tool: &str, version: &str, profile: &str, contract: &str) -> Self {
        Self {
            tool: tool.into(),
            tool_version: version.into(),
            profile: profile.into(),
            observation_contract: contract.into(),
        }
    }
}

/// Which plan fault an error holds, so a command can name the real cause and
/// the code that fits it. The text is for logs; a person reads what the command
/// prints from this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanFault {
    /// `--plan-digest` is not 64 hex digits.
    DigestArgument,
    /// The path is a folder or another object that is not a file.
    NotAFile,
    /// The file is empty, too large, or does not start like an exported plan.
    NotAPlan,
    /// The file and the digest do not match.
    DigestMismatch,
    /// The plan came from another tool version, profile or contract.
    ToolChanged,
    /// The folder is not what the plan observed.
    TreeChanged,
    /// A plan may not be saved inside the folder it describes.
    ExportInsideTree,
    /// `--export-plan` named no file, such as `..`.
    ExportNoName,
}

impl std::fmt::Display for PlanFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::DigestArgument => "a 64-digit SHA256 plan digest is required",
            Self::NotAFile => "plan input must be a regular file",
            Self::NotAPlan => "plan input is not an exported plan",
            Self::DigestMismatch => "exported plan digest differs; replan required",
            Self::ToolChanged => {
                "plan tool version, profile or observation contract changed; replan required"
            }
            Self::TreeChanged => "planned tree changed; replan required",
            Self::ExportInsideTree => "plan export must be outside the observed tree",
            Self::ExportNoName => "plan export needs a filename",
        })
    }
}

impl std::error::Error for PlanFault {}

impl PlanFault {
    /// The fault this error carries, if it is one.
    pub fn of(error: &std::io::Error) -> Option<Self> {
        error.get_ref()?.downcast_ref::<Self>().copied()
    }
}

impl From<PlanFault> for std::io::Error {
    fn from(fault: PlanFault) -> Self {
        Self::other(fault)
    }
}

#[derive(Debug)]
pub struct BoundPlan {
    pub plan: Plan,
    context: BindingContext,
    snapshot: crate::scan::TreeSnapshot,
    digest: String,
    allowed_sources: std::collections::HashSet<PathBuf>,
    live: bool,
}

impl BoundPlan {
    pub fn from_plan(plan: Plan, context: BindingContext) -> std::io::Result<Self> {
        Self::bind(plan, context, false)
    }

    pub fn from_live_plan(plan: Plan, context: BindingContext) -> std::io::Result<Self> {
        Self::bind(plan, context, true)
    }

    pub fn is_live(&self) -> bool {
        self.live
    }

    /// Whether the planned folder's contents changed since planning.
    pub fn contents_changed(&self) -> bool {
        self.snapshot.contents_changed()
    }

    fn validate_observations(&self) -> std::io::Result<()> {
        if self.live {
            self.snapshot.validate_live()
        } else {
            self.snapshot.validate()
        }
    }

    fn bind(plan: Plan, context: BindingContext, live: bool) -> std::io::Result<Self> {
        let snapshot = plan.observations.clone().ok_or_else(|| {
            std::io::Error::other(
                "the folder could not be read completely, so no plan was saved; run the scan again",
            )
        })?;
        let allowed_sources = plan
            .groups
            .iter()
            .flat_map(|group| group.members.iter().cloned())
            .collect();
        let mut bound = Self {
            plan,
            context,
            snapshot,
            digest: String::new(),
            allowed_sources,
            live,
        };
        if live {
            bound.check_members()?;
            bound.digest = codec::digest(&codec::encode(
                &bound.plan,
                &bound.snapshot,
                &bound.context,
            )?);
        } else {
            bound.finalize_choices()?;
        }
        Ok(bound)
    }

    pub fn context(&self) -> &BindingContext {
        &self.context
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }

    fn check_members(&self) -> std::io::Result<()> {
        use std::path::Component;
        if self.plan.root != self.snapshot.root {
            return Err(std::io::Error::other(
                "plan root or observation coverage changed; replan required",
            ));
        }
        let observed: std::collections::HashSet<_> = self
            .snapshot
            .entries
            .iter()
            .filter(|entry| entry.identity.kind != 0)
            .map(|entry| entry.path.clone())
            .collect();
        let mut sources = std::collections::HashSet::new();
        for group in &self.plan.groups {
            let mut parts = std::path::Path::new(&group.name).components();
            if !matches!(parts.next(), Some(Component::Normal(_)))
                || parts.next().is_some()
                || group.name.as_bytes().contains(&0)
            {
                return Err(std::io::Error::other(
                    "plan destination is not a single directory name; replan required",
                ));
            }
            for path in &group.members {
                let relative = path.strip_prefix(&self.snapshot.root).map_err(|_| {
                    std::io::Error::other(
                        "plan source is outside the observed root; replan required",
                    )
                })?;
                if !observed.contains(&crate::scan::TreeSnapshot::path_commitment(relative))
                    || !self.allowed_sources.contains(path)
                    || !sources.insert(path)
                {
                    return Err(std::io::Error::other(
                        "plan source was not uniquely observed; replan required",
                    ));
                }
            }
        }
        // Files left alone for want of a group: each must be an observed
        // regular file under the root, recorded as unclaimed in the plan's
        // own left-alone list, and not also a planned move.
        let left_alone: std::collections::HashSet<PathBuf> = self
            .plan
            .untouched
            .iter()
            .filter(|(_, reason)| *reason == Untouched::NoClearGroup)
            .map(|(path, _)| crate::scan::TreeSnapshot::path_commitment(path))
            .collect();
        for path in &self.plan.unclaimed {
            let relative = path.strip_prefix(&self.snapshot.root).map_err(|_| {
                std::io::Error::other("plan source is outside the observed root; replan required")
            })?;
            if !observed.contains(&crate::scan::TreeSnapshot::path_commitment(relative))
                || self.plan.observed_file_size(path).is_none()
                || !left_alone.contains(&crate::scan::TreeSnapshot::path_commitment(path))
                || !sources.insert(path)
            {
                return Err(std::io::Error::other(
                    "plan source was not uniquely observed; replan required",
                ));
            }
        }
        Ok(())
    }

    pub fn finalize_choices(&mut self) -> std::io::Result<()> {
        self.check_members()?;
        self.validate_observations()?;
        self.digest = codec::digest(&codec::encode(&self.plan, &self.snapshot, &self.context)?);
        Ok(())
    }

    pub fn validate(&self, expected: &BindingContext) -> std::io::Result<()> {
        if &self.context != expected {
            return Err(PlanFault::ToolChanged.into());
        }
        self.check_members()?;
        if self.digest != codec::digest(&codec::encode(&self.plan, &self.snapshot, &self.context)?)
        {
            return Err(std::io::Error::other(
                "plan digest changed; replan required",
            ));
        }
        self.validate_observations()
            .map_err(|_| PlanFault::TreeChanged.into())
    }

    pub fn binding_json(&self) -> String {
        use crate::json as j;
        j::obj(&[
            ("schema_version", j::num(PLAN_SCHEMA_VERSION)),
            ("plan_digest", j::str(&self.digest)),
            ("tool", j::str(&self.context.tool)),
            ("tool_version", j::str(&self.context.tool_version)),
            ("profile", j::str(&self.context.profile)),
            (
                "observation_contract",
                j::str(&self.context.observation_contract),
            ),
            ("root_device", j::num(self.snapshot.root_identity.device)),
            ("root_inode", j::num(self.snapshot.root_identity.inode)),
            ("observed_entries", j::num(self.snapshot.entries.len())),
        ])
    }

    pub fn export(&self, path: &std::path::Path) -> std::io::Result<()> {
        use std::io::Write;
        self.validate(&self.context)?;
        self.snapshot
            .validate()
            .map_err(|_| std::io::Error::from(PlanFault::TreeChanged))?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."))
            .canonicalize()?;
        let target = parent.join(
            path.file_name()
                .ok_or_else(|| std::io::Error::from(PlanFault::ExportNoName))?,
        );
        if target.starts_with(&self.snapshot.root) {
            return Err(PlanFault::ExportInsideTree.into());
        }
        let payload = codec::encode(&self.plan, &self.snapshot, &self.context)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&target)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if file.metadata()?.permissions().mode() & 0o077 != 0 {
                let _ = std::fs::remove_file(&target);
                return Err(std::io::Error::other(
                    "plan metadata requires an owner-only filesystem",
                ));
            }
        }
        let result = file
            .write_all(&payload)
            .and_then(|_| file.write_all(self.digest.as_bytes()))
            .and_then(|_| file.sync_all());
        if result.is_err() {
            let _ = std::fs::remove_file(&target);
        }
        result
    }

    pub fn load(path: &std::path::Path, expected_digest: &str) -> std::io::Result<Self> {
        use std::io::Read;
        if expected_digest.len() != 64 || !expected_digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(PlanFault::DigestArgument.into());
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(crate::open_flags::NOFOLLOW_NONBLOCK);
        }
        let file = crate::scan::observe_read("plan_file_open", options.open(path))?;
        if !file.metadata()?.is_file() {
            return Err(PlanFault::NotAFile.into());
        }
        let mut bytes = Vec::new();
        crate::scan::observe_read(
            "plan_file_bytes",
            file.take(MAX_PLAN_BYTES + 65).read_to_end(&mut bytes),
        )?;
        if bytes.len() < 64
            || bytes.len() as u64 > MAX_PLAN_BYTES + 64
            || !codec::looks_like_plan(&bytes)
        {
            return Err(PlanFault::NotAPlan.into());
        }
        let checksum = bytes.split_off(bytes.len() - 64);
        if checksum != expected_digest.as_bytes() || codec::digest(&bytes) != expected_digest {
            return Err(PlanFault::DigestMismatch.into());
        }
        let (plan, snapshot, context) = codec::decode(&bytes)?;
        let allowed_sources = plan
            .groups
            .iter()
            .flat_map(|group| group.members.iter().cloned())
            .collect();
        let bound = Self {
            plan,
            snapshot,
            context,
            digest: expected_digest.to_string(),
            allowed_sources,
            live: false,
        };
        bound.check_members()?;
        Ok(bound)
    }
}

pub fn binding_digest(bytes: &[u8]) -> String {
    codec::digest(bytes)
}

impl std::ops::Deref for BoundPlan {
    type Target = Plan;
    fn deref(&self) -> &Plan {
        &self.plan
    }
}
impl std::ops::DerefMut for BoundPlan {
    fn deref_mut(&mut self) -> &mut Plan {
        &mut self.plan
    }
}
