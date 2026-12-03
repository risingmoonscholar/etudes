//! The immutable flag (`chflags uchg`/`UF_IMMUTABLE` on macOS;
//! `chattr +i`/`FS_IMMUTABLE_FL` and `chattr +a`/`FS_APPEND_FL` on Linux):
//! a locked file or folder is held by the scan, apply checks the flag again
//! just before each move, a locked root/destination/source-parent folder
//! refuses the plan before anything moves, and undo leaves a held item where
//! it was.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use etude_core::apply::{self, ApplyError};
use etude_core::journal::{EntryState, Journal, Sealer};
use etude_core::plan::{self, Group, Plan, Signal};
use etude_core::scan::{self, ScanConfig, TreeSnapshot};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct LockedInode {
    #[allow(dead_code)]
    path: PathBuf,
    fd: fs::File,
    restore_mode: Option<u32>,
}

#[cfg(target_os = "macos")]
mod platform_lock {
    use super::LockedInode;
    use etude_core::open_flags::NOFOLLOW_NONBLOCK;
    use std::ffi::c_int;
    use std::fs::{self, OpenOptions};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::path::Path;

    unsafe extern "C" {
        fn fchflags(fd: c_int, flags: u32) -> c_int;
    }

    const UF_IMMUTABLE: u32 = 0x0000_0002;

    fn open_pinned(path: &Path) -> fs::File {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(NOFOLLOW_NONBLOCK)
            .open(path)
            .unwrap();
        let meta = file.metadata().unwrap();
        assert!(
            meta.is_file() || meta.is_dir(),
            "refusing to lock non-regular/non-dir {}",
            path.display()
        );
        file
    }

    pub fn try_lock_path(path: &Path) -> Option<LockedInode> {
        let file = open_pinned(path);
        // SAFETY: `file` is a live open descriptor to the verified regular file or directory.
        let rc = unsafe { fchflags(file.as_raw_fd(), UF_IMMUTABLE) };
        assert_eq!(rc, 0, "could not change flags on {}", path.display());
        Some(LockedInode {
            path: path.to_path_buf(),
            fd: file,
            restore_mode: None,
        })
    }

    pub fn try_lock_mode_000(path: &Path) -> Option<LockedInode> {
        let file = open_pinned(path);
        // `File::set_permissions` calls `fchmod(2)` on the pinned descriptor.
        file.set_permissions(fs::Permissions::from_mode(0o000))
            .unwrap();
        // SAFETY: `file` is a live open descriptor to the verified regular file or directory.
        let rc = unsafe { fchflags(file.as_raw_fd(), UF_IMMUTABLE) };
        assert_eq!(rc, 0, "could not change flags on {}", path.display());
        Some(LockedInode {
            path: path.to_path_buf(),
            fd: file,
            restore_mode: Some(0o644),
        })
    }

    /// Clear `UF_IMMUTABLE` and restore any original mode through the pinned
    /// fixture descriptor (`fchflags` + `fchmod`), never re-resolving paths.
    pub fn unlock_inode(entry: &LockedInode) {
        // SAFETY: `entry.fd` is the pinned descriptor to the test-locked inode.
        unsafe { fchflags(entry.fd.as_raw_fd(), 0) };
        if let Some(mode) = entry.restore_mode {
            let _ = entry.fd.set_permissions(fs::Permissions::from_mode(mode));
        }
    }
}

#[cfg(target_os = "linux")]
mod platform_lock {
    use super::LockedInode;
    use etude_core::linux_iflags::{
        FS_APPEND_FL, FS_IMMUTABLE_FL, FS_IOC_GETFLAGS, FS_IOC_SETFLAGS, LOCK_FLAGS,
    };
    use etude_core::open_flags::NOFOLLOW_NONBLOCK;
    use std::ffi::c_int;
    use std::fs::{self, OpenOptions};
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::path::Path;

    #[cfg(not(any(target_env = "musl", target_os = "android")))]
    type IoctlRequest = core::ffi::c_ulong;
    #[cfg(any(target_env = "musl", target_os = "android"))]
    type IoctlRequest = c_int;

    unsafe extern "C" {
        fn ioctl(fd: c_int, request: IoctlRequest, ...) -> c_int;
    }

    fn open_safe(path: &Path) -> io::Result<std::fs::File> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(NOFOLLOW_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() && !meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to change flags on non-regular/non-dir inode",
            ));
        }
        Ok(file)
    }

    fn set_flag_bits_fd(file: &std::fs::File, add: u32, clear: u32) -> io::Result<()> {
        let mut flags: c_int = 0;
        // SAFETY: valid fd and 32-bit `c_int` buffer per ioctl_iflags(2).
        if unsafe {
            ioctl(
                file.as_raw_fd(),
                FS_IOC_GETFLAGS as IoctlRequest,
                &mut flags,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut updated = (((flags as u32) & !clear) | add) as c_int;
        // SAFETY: valid fd and 32-bit `c_int` buffer per ioctl_iflags(2).
        if unsafe {
            ioctl(
                file.as_raw_fd(),
                FS_IOC_SETFLAGS as IoctlRequest,
                &mut updated,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn try_lock_with(path: &Path, flag: u32) -> Option<LockedInode> {
        let res = open_safe(path).and_then(|file| {
            set_flag_bits_fd(&file, flag, 0)?;
            Ok(LockedInode {
                path: path.to_path_buf(),
                fd: file,
                restore_mode: None,
            })
        });
        match res {
            Ok(inode) => Some(inode),
            Err(err) => {
                if std::env::var_os("ETUDE_REQUIRE_LINUX_IMMUTABLE_TESTS").is_some() {
                    panic!(
                        "ETUDE_REQUIRE_LINUX_IMMUTABLE_TESTS is set, but FS_IOC_SETFLAGS failed on {}: {err}",
                        path.display()
                    );
                }
                eprintln!(
                    "skipping Linux immutable test (needs CAP_LINUX_IMMUTABLE on a supporting filesystem): {err}"
                );
                None
            }
        }
    }

    /// Make `path` mode 000 AND immutable (`+i`) while keeping the pinned
    /// descriptor so cleanup clears `+i` and restores mode 0644 via `fchmod`
    /// without re-resolving paths or needing `CAP_DAC_OVERRIDE`.
    pub fn try_lock_mode_000(path: &Path) -> Option<LockedInode> {
        let file = open_safe(path).unwrap();
        file.set_permissions(fs::Permissions::from_mode(0o000))
            .unwrap();
        match set_flag_bits_fd(&file, FS_IMMUTABLE_FL, 0) {
            Ok(()) => Some(LockedInode {
                path: path.to_path_buf(),
                fd: file,
                restore_mode: Some(0o644),
            }),
            Err(err) => {
                let _ = file.set_permissions(fs::Permissions::from_mode(0o644));
                if std::env::var_os("ETUDE_REQUIRE_LINUX_IMMUTABLE_TESTS").is_some() {
                    panic!(
                        "ETUDE_REQUIRE_LINUX_IMMUTABLE_TESTS is set, but FS_IOC_SETFLAGS failed on {}: {err}",
                        path.display()
                    );
                }
                eprintln!(
                    "skipping Linux immutable test (needs CAP_LINUX_IMMUTABLE on a supporting filesystem): {err}"
                );
                None
            }
        }
    }

    pub fn try_lock_path(path: &Path) -> Option<LockedInode> {
        try_lock_with(path, FS_IMMUTABLE_FL)
    }

    pub fn try_lock_append(path: &Path) -> Option<LockedInode> {
        try_lock_with(path, FS_APPEND_FL)
    }

    /// Clear lock flags and restore any mode directly on the pinned descriptor.
    pub fn unlock_inode(entry: &LockedInode) {
        let _ = set_flag_bits_fd(&entry.fd, 0, LOCK_FLAGS);
        if let Some(mode) = entry.restore_mode {
            let _ = entry.fd.set_permissions(fs::Permissions::from_mode(mode));
        }
    }
}

fn lock() -> MutexGuard<'static, ()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

struct TestSeal;
impl Sealer for TestSeal {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
        let mut v = b"TESTSEAL".to_vec();
        v.extend(plaintext.iter().map(|b| b ^ 0x5a));
        Ok(v)
    }
    fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
        let body = sealed
            .strip_prefix(b"TESTSEAL".as_slice())
            .ok_or("bad header")?;
        Ok(body.iter().map(|b| b ^ 0x5a).collect())
    }
}

struct Scene {
    base: PathBuf,
    root: PathBuf,
    files: Vec<PathBuf>,
    locked: Vec<LockedInode>,
}

impl Scene {
    fn try_lock(&mut self, path: &Path) -> bool {
        if let Some(inode) = platform_lock::try_lock_path(path) {
            self.locked.push(inode);
            true
        } else {
            false
        }
    }

    #[cfg(target_os = "linux")]
    fn try_lock_append(&mut self, path: &Path) -> bool {
        if let Some(inode) = platform_lock::try_lock_append(path) {
            self.locked.push(inode);
            true
        } else {
            false
        }
    }

    fn try_lock_mode_000(&mut self, path: &Path) -> bool {
        if let Some(inode) = platform_lock::try_lock_mode_000(path) {
            self.locked.push(inode);
            true
        } else {
            false
        }
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        for inode in self.locked.iter().rev() {
            platform_lock::unlock_inode(inode);
        }
        self.locked.clear();
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn scene(label: &str, names: &[&str]) -> Scene {
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!(
        "etude_locked_{label}_{}_{seq}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let root = base.join("root");
    fs::create_dir_all(&root).unwrap();
    let state = base.join("state");
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let root = root.canonicalize().unwrap();
    let files = names
        .iter()
        .map(|name| {
            let path = root.join(name);
            fs::write(&path, format!("contents of {name}")).unwrap();
            path
        })
        .collect();
    Scene {
        base,
        root,
        files,
        locked: Vec::new(),
    }
}

fn config(whole_units: bool) -> ScanConfig {
    ScanConfig {
        grace: None,
        whole_units,
        ..ScanConfig::default()
    }
}

fn collected(scene: &Scene) -> Plan {
    let out = scan::scan(&scene.root, &config(false)).expect("scan");
    let members: Vec<PathBuf> = out.entries.iter().map(|e| e.path.clone()).collect();
    Plan::with_groups(
        &out,
        vec![Group {
            name: "Collected".into(),
            signal: Signal::Collected {
                count: members.len(),
            },
            members,
            accepted: true,
        }],
    )
}

fn reload(report: &apply::ApplyReport) -> Journal {
    Journal::load_sealed("test", &report.journal_id, &TestSeal).expect("journal reloads")
}

fn state_of(journal: &Journal, name: &str) -> EntryState {
    journal
        .entries
        .iter()
        .find(|e| e.from.file_name().is_some_and(|n| n == name))
        .unwrap_or_else(|| panic!("journal has no entry for {name}"))
        .state
}

#[test]
fn the_scan_holds_a_locked_file_and_counts_it_without_its_name() {
    let _g = lock();
    let mut s = scene("scan", &["a.txt", "b.txt", "c.txt"]);
    let target = s.files[1].clone();
    if !s.try_lock(&target) {
        return;
    }
    for whole_units in [false, true] {
        let out = scan::scan(&s.root, &config(whole_units)).unwrap();
        assert_eq!(out.locked_skipped, 1, "whole_units={whole_units}");
        let names: Vec<_> = out.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["a.txt", "c.txt"]);
        let plan = plan::build(&out);
        assert_eq!(plan.locked_skipped, 1);
        assert!(plan.to_json().contains("\"locked_skipped\":1"));
    }
}

#[test]
fn the_scan_holds_a_locked_folder_whole_and_does_not_enter_it() {
    let _g = lock();
    let mut s = scene("folder", &["a.txt"]);
    let folder = s.root.join("Keep");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("inside.txt"), b"inside").unwrap();
    if !s.try_lock(&folder) {
        return;
    }
    let deep = ScanConfig {
        depth: 3,
        ..config(false)
    };
    let out = scan::scan(&s.root, &deep).unwrap();
    assert_eq!(out.locked_skipped, 1);
    let names: Vec<_> = out.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        ["a.txt"],
        "the locked folder's contents are not candidates"
    );
    let units = scan::scan(&s.root, &config(true)).unwrap();
    assert_eq!(units.locked_skipped, 1);
    assert_eq!(
        units.entries.len(),
        1,
        "a locked folder is not a movable unit"
    );
}

#[test]
fn a_locked_folder_is_never_entered_yet_narrowly_holds_direct_reference_siblings_only() {
    let _g = lock();
    let mut s = scene(
        "no-enter-doc",
        &[
            "photo-1.png",
            "photo-2.png",
            "photo-3.png",
            "photo-4.png",
            "photo-5.png",
            "invoice.pdf",
        ],
    );
    let locked_dir = s.root.join("Keep");
    fs::create_dir(&locked_dir).unwrap();
    fs::write(locked_dir.join("scene.blend"), b"blend").unwrap();
    let sibling_dir = s.root.join("Ordinary");
    fs::create_dir(&sibling_dir).unwrap();
    for n in 1..=5 {
        fs::write(sibling_dir.join(format!("doc-{n}.pdf")), b"pdf").unwrap();
    }
    if !s.try_lock(&locked_dir) {
        return;
    }
    let deep = ScanConfig {
        depth: 3,
        ..config(false)
    };
    let out = scan::scan(&s.root, &deep).unwrap();
    assert_eq!(out.locked_skipped, 1);
    assert_eq!(
        out.skipped_unreadable, 0,
        "locked folder sibling hold must NOT mark candidates unreadable: {out:?}"
    );

    // Independently verify TreeSnapshot never entered the locked folder.
    let snapshot = out.snapshot.as_ref().expect("snapshot captured");
    assert!(
        snapshot
            .entries
            .iter()
            .any(|e| e.path == TreeSnapshot::path_commitment(Path::new("Keep"))),
        "locked folder itself is recorded at top level"
    );
    assert!(
        !snapshot
            .entries
            .iter()
            .any(|e| e.path == TreeSnapshot::path_commitment(Path::new("Keep/scene.blend"))),
        "TreeSnapshot must never enter the locked folder"
    );
    // Direct reference-family siblings (5 root PNGs) are held with their own
    // dedicated NearLockedFolder reason (not NearProjectDocument, not unreadable).
    assert_eq!(out.project_holds.len(), 5, "{:?}", out.project_holds);
    assert!(
        out.project_holds
            .iter()
            .all(|(p, reason)| p.parent() == Some(s.root.as_path())
                && *reason == etude_core::Untouched::NearLockedFolder),
        "{:?}",
        out.project_holds
    );
    // Both the root PDF AND all 5 PDFs inside the ordinary sibling directory
    // stay eligible.
    let mut names: Vec<_> = out.entries.iter().map(|e| e.name.as_str()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "doc-1.pdf",
            "doc-2.pdf",
            "doc-3.pdf",
            "doc-4.pdf",
            "doc-5.pdf",
            "invoice.pdf",
        ]
    );
}

#[test]
fn apply_eligibility_refuses_sibling_assets_when_a_child_folder_is_locked_late() {
    let _g = lock();
    let mut s = scene("late-locked-dir", &["photo-1.png", "photo-2.png"]);
    let scenes = s.root.join("scenes");
    fs::create_dir(&scenes).unwrap();
    // Plan before `scenes` is locked (it currently has no document marker).
    let plan = collected(&s);
    assert_eq!(plan.groups[0].members.len(), 2);
    if !s.try_lock(&scenes) {
        return;
    }
    let failure =
        apply::apply_with_structured_progress(&plan, "test", Some(&TestSeal), None, |_| {})
            .expect_err("locking a sibling folder makes document scope unreadable");
    assert!(matches!(failure, ApplyError::StalePlan(_)), "{failure:?}");
    assert!(s.files.iter().all(|f| f.exists()), "no sibling moved");
}

#[test]
fn a_member_nested_inside_a_folder_locked_late_is_not_moved_out_of_it() {
    let _g = lock();
    let mut s = scene("late-locked-ancestor", &[]);
    let archive = s.root.join("Archive");
    let sub = archive.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let report = sub.join("report.pdf");
    fs::write(&report, "report").unwrap();
    let out = scan::scan(&s.root, &config(false)).unwrap();
    let plan = Plan::with_groups(
        &out,
        vec![Group {
            name: "Documents".into(),
            signal: Signal::Collected { count: 1 },
            members: vec![report.clone()],
            accepted: true,
        }],
    );
    // Lock `Archive` after planning. The kernel would still allow a rename
    // out of the unlocked `sub`, but a locked folder is held whole: nothing
    // inside it moves, however deep.
    if !s.try_lock(&archive) {
        return;
    }
    let failure =
        apply::apply_with_structured_progress(&plan, "test", Some(&TestSeal), None, |_| {})
            .expect_err("a member inside a locked folder must not move");
    assert!(matches!(failure, ApplyError::StalePlan(_)), "{failure:?}");
    assert!(
        report.exists(),
        "the nested file stays inside the locked folder"
    );
    assert!(!s.root.join("Documents").exists());
}

#[test]
fn source_preflight_propagates_lock_probe_error_before_any_move() {
    let _g = lock();
    let s = scene("src-probe-err", &["first.txt", "second.txt"]);
    let out = scan::scan(&s.root, &config(true)).unwrap();
    let plan = Plan::with_groups(
        &out,
        vec![Group {
            name: "Collected".into(),
            signal: Signal::Collected { count: 2 },
            members: vec![s.files[0].clone(), s.files[1].clone()],
            accepted: true,
        }],
    );
    // Remove the second member so its lock probe errors in preflight. Using
    // tool="stash" with no journal skips MemberEligibility and fingerprinting,
    // exercising apply's source lock preflight directly.
    fs::remove_file(&s.files[1]).unwrap();
    let failure = apply::apply_with_structured_progress(&plan, "stash", None, None, |_| {})
        .expect_err("missing second member must fail preflight before first moves");
    assert!(matches!(failure, ApplyError::Io(_)), "{failure:?}");
    assert!(s.files[0].exists(), "first member must not move");
    assert!(!s.root.join("Collected").exists());
}

#[test]
fn intermediate_symlink_destination_ancestor_refuses_uniformly_before_any_move() {
    let _g = lock();
    let mut s = scene("sym-dest-ancestor", &["alpha.txt", "beta.txt"]);
    let first = s.root.join("First");
    let locked_real = s.root.join("RealLocked");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&locked_real).unwrap();
    let alias = s.root.join("alias");
    std::os::unix::fs::symlink(&locked_real, &alias).unwrap();

    let out = scan::scan(&s.root, &config(false)).unwrap();
    let plan = Plan::with_groups(
        &out,
        vec![
            Group {
                name: "First".into(),
                signal: Signal::Collected { count: 1 },
                members: vec![s.files[0].clone()],
                accepted: true,
            },
            Group {
                name: "alias/new".into(),
                signal: Signal::Collected { count: 1 },
                members: vec![s.files[1].clone()],
                accepted: true,
            },
        ],
    );
    if !s.try_lock(&locked_real) {
        return;
    }
    // Descriptor walk with RESOLVE_NO_SYMLINKS / O_NOFOLLOW refuses any
    // intermediate symlink destination before any move, whether it points
    // inside or outside the root.
    let failure =
        apply::apply_with_structured_progress(&plan, "test", Some(&TestSeal), None, |_| {})
            .expect_err("intermediate symlink destination ancestor must refuse before first move");
    assert!(
        matches!(failure, ApplyError::StalePlan(ref e) if e.to_string().contains("destination must stay inside the plan root")),
        "{failure:?}"
    );
    assert!(s.files[0].exists(), "first file must not move");
    assert!(s.files[1].exists(), "second file must not move");
    assert!(fs::read_dir(&first).unwrap().next().is_none());
    assert!(!locked_real.join("new").exists());
}

#[test]
fn direct_locked_destination_ancestor_refuses_before_any_move() {
    let _g = lock();
    let mut s = scene("direct-dest-ancestor", &["alpha.txt", "beta.txt"]);
    let first = s.root.join("First");
    let locked_parent = s.root.join("RealLocked");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&locked_parent).unwrap();

    let out = scan::scan(&s.root, &config(false)).unwrap();
    let plan = Plan::with_groups(
        &out,
        vec![
            Group {
                name: "First".into(),
                signal: Signal::Collected { count: 1 },
                members: vec![s.files[0].clone()],
                accepted: true,
            },
            Group {
                name: "RealLocked/new".into(),
                signal: Signal::Collected { count: 1 },
                members: vec![s.files[1].clone()],
                accepted: true,
            },
        ],
    );
    if !s.try_lock(&locked_parent) {
        return;
    }
    let failure =
        apply::apply_with_structured_progress(&plan, "test", Some(&TestSeal), None, |_| {})
            .expect_err("locked destination ancestor must refuse before first move");
    assert!(
        matches!(failure, ApplyError::DestinationLocked(ref locked) if locked.0 == locked_parent),
        "{failure:?}"
    );
    assert!(s.files[0].exists(), "first file must not move");
    assert!(s.files[1].exists(), "second file must not move");
    assert!(fs::read_dir(&first).unwrap().next().is_none());
    assert!(!locked_parent.join("new").exists());
}

#[test]
fn swapped_intermediate_symlink_cannot_create_directory_outside_root() {
    let _g = lock();
    let s = scene("swap-dest-toctou", &["alpha.txt"]);
    let parent = s.root.join("Parent");
    fs::create_dir(&parent).unwrap();
    let outside = s.base.join("outside");
    fs::create_dir(&outside).unwrap();

    let out = scan::scan(&s.root, &config(false)).unwrap();
    let plan = Plan::with_groups(
        &out,
        vec![Group {
            name: "Parent/Nested".into(),
            signal: Signal::Collected { count: 1 },
            members: vec![s.files[0].clone()],
            accepted: true,
        }],
    );

    // After preflight & journal save, swap `Parent` with a symlink pointing
    // outside the root. Descriptor-based walking (`openat2` RESOLVE_BENEATH |
    // RESOLVE_NO_SYMLINKS / `openat(O_NOFOLLOW)` + `mkdirat`) must refuse
    // without creating `outside/Nested`.
    let parent_for_hook = parent.clone();
    let outside_for_hook = outside.clone();
    let mut swap = move |_idx: usize, _root: &Path| {
        fs::remove_dir(&parent_for_hook).unwrap();
        std::os::unix::fs::symlink(&outside_for_hook, &parent_for_hook).unwrap();
    };
    let failure = apply::apply_with_faults_for_tests(
        &plan,
        "test",
        Some(&TestSeal),
        apply::ApplyFaults {
            after_journal: Some(&mut swap),
            ..Default::default()
        },
    )
    .expect_err("swapped intermediate symlink must refuse");
    assert!(
        matches!(failure.error, ApplyError::StalePlan(ref e) if e.to_string().contains("destination must stay inside the plan root")),
        "{failure:?}"
    );
    assert!(
        !outside.join("Nested").exists(),
        "mkdirat must NEVER create a directory outside the root"
    );
    assert!(s.files[0].exists(), "source must stay intact");
}

#[test]
fn move_time_eperm_on_second_member_rolls_back_group_via_journal() {
    let _g = lock();
    let s = scene("eperm-rollback", &["a.pdf", "b.pdf", "c.pdf"]);
    let orig_a = fs::read(&s.files[0]).unwrap();
    let orig_b = fs::read(&s.files[1]).unwrap();
    let orig_c = fs::read(&s.files[2]).unwrap();
    let plan = collected(&s);

    // Simulates a server-side lock on a Category (d) volume (NFS/CIFS/FUSE
    // where LockState::NotInspectable lets the plan proceed): member 0 moves,
    // member 1 hits EPERM at rename time.
    let mut inject = |idx: usize, _src: &Path| -> Option<std::io::Error> {
        if idx == 1 {
            Some(std::io::Error::from_raw_os_error(1)) // EPERM
        } else {
            None
        }
    };
    let failure = apply::apply_with_faults_for_tests(
        &plan,
        "test",
        Some(&TestSeal),
        apply::ApplyFaults {
            inject_move_error: Some(&mut inject),
            ..Default::default()
        },
    )
    .expect_err("injected EPERM on second member must fail apply");

    assert!(
        matches!(failure.error, ApplyError::Io(ref e) if e.raw_os_error() == Some(1)),
        "{failure:?}"
    );
    assert_eq!(failure.moved, 1);
    assert!(failure.copy_left.is_none());
    let journal_id = failure
        .durable_journal_id
        .as_deref()
        .expect("partial apply must leave a durable journal id");

    // Member 0 moved safely; members 1 & 2 stayed untouched at origin.
    assert!(!s.files[0].exists());
    assert_eq!(fs::read(s.root.join("Collected/a.pdf")).unwrap(), orig_a);
    assert_eq!(fs::read(&s.files[1]).unwrap(), orig_b);
    assert_eq!(fs::read(&s.files[2]).unwrap(), orig_c);
    assert!(!s.root.join("Collected/b.pdf").exists());

    // Rolling back via the journal restores the entire group consistently and
    // removes the empty created destination folder.
    let mut journal = Journal::load_sealed("test", journal_id, &TestSeal).unwrap();
    let undone = apply::undo(&mut journal, &TestSeal);
    assert!(undone.error.is_none(), "{undone:?}");
    assert_eq!(undone.restored, 1);
    assert!(undone.skipped_changed.is_empty());
    assert!(undone.skipped_occupied.is_empty());
    assert!(undone.skipped_missing.is_empty());
    assert_eq!(fs::read(&s.files[0]).unwrap(), orig_a);
    assert_eq!(fs::read(&s.files[1]).unwrap(), orig_b);
    assert_eq!(fs::read(&s.files[2]).unwrap(), orig_c);
    assert!(!s.root.join("Collected").exists());
}

#[test]
fn a_file_locked_after_the_scan_is_held_at_move_time_and_undo_leaves_it() {
    let _g = lock();
    let mut s = scene("late", &["a.txt", "b.txt", "c.txt"]);
    let plan = collected(&s);
    let target = s.files[1].clone();
    if !s.try_lock(&target) {
        return;
    }
    let report =
        apply::apply_with_structured_progress(&plan, "test", Some(&TestSeal), None, |_| {})
            .expect("apply");
    assert_eq!(report.moved, 2);
    assert_eq!(report.held_locked, 1);
    assert_eq!(report.held_tagged, 0);
    assert!(s.files[1].exists(), "the locked item stayed");
    assert!(!s.files[0].exists() && !s.files[2].exists());
    assert!(s.root.join("Collected/a.txt").exists());

    let journal = reload(&report);
    assert_eq!(state_of(&journal, "a.txt"), EntryState::Moved);
    assert_eq!(state_of(&journal, "b.txt"), EntryState::Held);
    assert_eq!(state_of(&journal, "c.txt"), EntryState::Moved);

    let mut journal = journal;
    let undone = apply::undo(&mut journal, &TestSeal);
    assert_eq!(undone.restored, 2);
    assert!(undone.error.is_none());
    assert!(s.files.iter().all(|f| f.exists()));
    assert!(!s.root.join("Collected/b.txt").exists());
}

#[test]
fn a_root_folder_locked_after_planning_refuses_before_any_move() {
    let _g = lock();
    let mut s = scene("root-late", &["a.txt", "b.txt"]);
    let plan = collected(&s);
    let root = s.root.clone();
    if !s.try_lock(&root) {
        return;
    }
    let failure =
        apply::apply_with_structured_progress(&plan, "test", Some(&TestSeal), None, |_| {})
            .expect_err("a locked root refuses");
    assert!(
        matches!(failure, ApplyError::DestinationLocked(_)),
        "{failure:?}"
    );
    assert!(s.files.iter().all(|f| f.exists()), "nothing moved");
    assert!(!s.root.join("Collected").exists());
}

#[test]
fn a_destination_folder_locked_after_planning_refuses_before_any_move() {
    let _g = lock();
    let mut s = scene("dest", &["a.txt", "b.txt"]);
    let destination = s.root.join("Collected");
    fs::create_dir(&destination).unwrap();
    let plan = collected(&s);
    if !s.try_lock(&destination) {
        return;
    }
    let failure =
        apply::apply_with_structured_progress(&plan, "test", Some(&TestSeal), None, |_| {})
            .expect_err("a locked destination refuses");
    assert!(
        matches!(failure, ApplyError::DestinationLocked(_)),
        "{failure:?}"
    );
    assert!(s.files.iter().all(|f| f.exists()), "nothing moved");
    assert!(fs::read_dir(&destination).unwrap().next().is_none());
}

#[test]
fn two_group_apply_refuses_before_any_move_when_second_destination_is_locked_late() {
    let _g = lock();
    let mut s = scene("two-dest", &["alpha.txt", "beta.txt"]);
    let dest1 = s.root.join("First");
    let dest2 = s.root.join("Second");
    fs::create_dir(&dest1).unwrap();
    fs::create_dir(&dest2).unwrap();
    let out = scan::scan(&s.root, &config(false)).expect("scan");
    let plan = Plan::with_groups(
        &out,
        vec![
            Group {
                name: "First".into(),
                signal: Signal::Collected { count: 1 },
                members: vec![s.files[0].clone()],
                accepted: true,
            },
            Group {
                name: "Second".into(),
                signal: Signal::Collected { count: 1 },
                members: vec![s.files[1].clone()],
                accepted: true,
            },
        ],
    );
    if !s.try_lock(&dest2) {
        return;
    }
    let failure =
        apply::apply_with_structured_progress(&plan, "test", Some(&TestSeal), None, |_| {})
            .expect_err("second locked destination must refuse before first move");
    assert!(
        matches!(failure, ApplyError::DestinationLocked(ref locked) if locked.0 == dest2),
        "{failure:?}"
    );
    assert!(s.files[0].exists(), "first file must not have moved");
    assert!(s.files[1].exists(), "second file must not have moved");
    assert!(fs::read_dir(&dest1).unwrap().next().is_none());
    assert!(fs::read_dir(&dest2).unwrap().next().is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn two_group_apply_refuses_before_any_move_when_second_destination_is_append_only_late() {
    let _g = lock();
    let mut s = scene("two-dest-append", &["alpha.txt", "beta.txt"]);
    let dest1 = s.root.join("First");
    let dest2 = s.root.join("Second");
    fs::create_dir(&dest1).unwrap();
    fs::create_dir(&dest2).unwrap();
    let out = scan::scan(&s.root, &config(false)).expect("scan");
    let plan = Plan::with_groups(
        &out,
        vec![
            Group {
                name: "First".into(),
                signal: Signal::Collected { count: 1 },
                members: vec![s.files[0].clone()],
                accepted: true,
            },
            Group {
                name: "Second".into(),
                signal: Signal::Collected { count: 1 },
                members: vec![s.files[1].clone()],
                accepted: true,
            },
        ],
    );
    if !s.try_lock_append(&dest2) {
        return;
    }
    let failure =
        apply::apply_with_structured_progress(&plan, "test", Some(&TestSeal), None, |_| {})
            .expect_err("append-only destination must refuse before any move so undo cannot EPERM");
    assert!(
        matches!(failure, ApplyError::DestinationLocked(ref locked) if locked.0 == dest2),
        "{failure:?}"
    );
    assert!(s.files[0].exists() && s.files[1].exists());
    assert!(fs::read_dir(&dest1).unwrap().next().is_none());
    assert!(fs::read_dir(&dest2).unwrap().next().is_none());
}

#[test]
fn a_destination_folder_locked_at_planning_holds_its_group() {
    let _g = lock();
    let names = [
        "Screenshot 2024-01-01 at 1.png",
        "Screenshot 2024-01-01 at 2.png",
        "Screenshot 2024-01-01 at 3.png",
    ];
    let mut s = scene("planned", &names);
    let destination = s.root.join("Screenshots");
    fs::create_dir(&destination).unwrap();
    if !s.try_lock(&destination) {
        return;
    }
    let out = scan::scan(&s.root, &config(false)).unwrap();
    let plan = plan::build(&out);
    assert!(
        plan.groups.iter().all(|g| g.name != "Screenshots"),
        "no group moves into a locked folder: {:?}",
        plan.groups
            .iter()
            .map(|g| g.name.clone())
            .collect::<Vec<_>>()
    );
    // The folder itself and the three files it would have received.
    assert_eq!(plan.locked_skipped, 4);
}

#[test]
fn mode_000_immutable_file_is_held_by_scan_and_no_journal_apply_moves_the_rest() {
    let _g = lock();
    let mut s = scene(
        "mode000-imm",
        &["d1.pdf", "d2.pdf", "d3.pdf", "d4.pdf", "d5.pdf"],
    );
    let target = s.files[3].clone();
    if !s.try_lock_mode_000(&target) {
        return;
    }

    let out = scan::scan(&s.root, &config(false)).unwrap();
    assert_eq!(out.locked_skipped, 1);
    assert_eq!(out.entries.len(), 4);
    assert!(out.entries.iter().all(|e| e.path != target));

    let plan = collected(&s);
    // --no-journal apply moves the 4 unlocked files cleanly and never touches
    // the mode-000 immutable file.
    let report =
        apply::apply_with_structured_progress(&plan, "test", None, None, |_| {}).expect("apply");
    assert_eq!(report.moved, 4);
    assert_eq!(report.held_locked, 0);
    assert!(target.exists());
    for (idx, file) in s.files.iter().enumerate() {
        if idx == 3 {
            assert!(file.exists());
        } else {
            assert!(!file.exists());
            assert!(
                s.root
                    .join("Collected")
                    .join(file.file_name().unwrap())
                    .exists()
            );
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_tag_plan_never_tags_a_locked_file() {
    let _g = lock();
    let mut s = scene("tags", &["a.txt", "b.txt", "c.txt"]);
    let f1 = s.files[1].clone();
    if !s.try_lock(&f1) {
        return;
    }
    let out = scan::scan(&s.root, &config(false)).unwrap();
    let specs = plan::validate_tag_maps(&[("txt".into(), "Notes".into())]).unwrap();
    let mut plan = plan::build_tags(&out, &specs, None);
    for group in &mut plan.groups {
        group.accepted = true;
    }
    assert_eq!(plan.locked_skipped, 1);
    assert!(
        plan.groups
            .iter()
            .all(|g| !g.members.iter().any(|m| m == &s.files[1])),
        "the locked file is not in any tag group"
    );
    let f2 = s.files[2].clone();
    if !s.try_lock(&f2) {
        return;
    }
    let report =
        apply::apply_with_structured_progress(&plan, "test", Some(&TestSeal), None, |_| {})
            .expect("apply");
    assert_eq!(report.tagged, 1);
    assert_eq!(report.held_locked, 1);
}

#[cfg(target_os = "linux")]
#[test]
fn append_only_files_and_folders_are_held_like_immutable() {
    let _g = lock();
    let mut s = scene("append", &["a.txt", "b.txt", "c.txt"]);
    let folder = s.root.join("AppendDir");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("inside.txt"), b"inside").unwrap();
    let f1 = s.files[1].clone();
    if !s.try_lock_append(&f1) {
        return;
    }
    assert!(s.try_lock_append(&folder));

    let deep = ScanConfig {
        depth: 3,
        ..config(false)
    };
    let out = scan::scan(&s.root, &deep).unwrap();
    assert_eq!(out.locked_skipped, 2);
    let names: Vec<_> = out.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["a.txt", "c.txt"]);

    // Late append-only lock after scan is also held at move time.
    let plan = collected(&s);
    let f2 = s.files[2].clone();
    assert!(s.try_lock_append(&f2));
    let report =
        apply::apply_with_structured_progress(&plan, "test", Some(&TestSeal), None, |_| {})
            .expect("apply");
    assert_eq!(report.moved, 1);
    assert_eq!(report.held_locked, 1);
    assert!(s.files[1].exists() && s.files[2].exists());
    assert!(s.root.join("Collected/a.txt").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn append_only_root_refuses_without_leaving_case_probe_behind() {
    let _g = lock();
    let mut s = scene("root-append", &["a.txt", "b.txt"]);
    let plan = collected(&s);
    let root = s.root.clone();
    if !s.try_lock_append(&root) {
        return;
    }
    let failure =
        apply::apply_with_structured_progress(&plan, "test", Some(&TestSeal), None, |_| {})
            .expect_err("append-only root must refuse before probing case sensitivity");
    assert!(
        matches!(failure, ApplyError::DestinationLocked(ref locked) if locked.0 == s.root),
        "{failure:?}"
    );
    let entries: Vec<String> = fs::read_dir(&s.root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !entries.iter().any(|n| n.starts_with(".etudes-case-probe-")),
        "case probe left behind in append-only root: {entries:?}"
    );
    assert!(s.files.iter().all(|f| f.exists()), "nothing moved");
}
