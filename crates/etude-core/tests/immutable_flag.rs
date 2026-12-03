//! The immutable flag (`chflags uchg`/`UF_IMMUTABLE` on macOS;
//! `chattr +i`/`FS_IMMUTABLE_FL` and `chattr +a`/`FS_APPEND_FL` on Linux):
//! a locked file or folder is held by the scan, apply checks the flag again
//! just before each move, a locked root/destination/source-parent folder
//! refuses the plan before anything moves, and undo leaves a held item where
//! it was.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use etude_core::apply::{self, ApplyError};
use etude_core::journal::{EntryState, Journal, Sealer};
use etude_core::plan::{self, Group, Plan, Signal};
use etude_core::scan::{self, ScanConfig};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct LockedInode {
    path: PathBuf,
    dev: u64,
    ino: u64,
    #[cfg(target_os = "linux")]
    kept_fd: Option<fs::File>,
}

#[cfg(target_os = "macos")]
mod platform_lock {
    use super::LockedInode;
    use std::ffi::CString;
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;

    unsafe extern "C" {
        fn chflags(path: *const std::ffi::c_char, flags: u32) -> i32;
    }

    const UF_IMMUTABLE: u32 = 0x0000_0002;

    pub fn try_lock_path(path: &Path) -> Option<LockedInode> {
        let meta = fs::symlink_metadata(path).unwrap();
        assert!(
            meta.is_file() || meta.is_dir(),
            "refusing to lock non-regular/non-dir {}",
            path.display()
        );
        let c = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid C string; chflags reads it and nothing else.
        let rc = unsafe { chflags(c.as_ptr(), UF_IMMUTABLE) };
        assert_eq!(rc, 0, "could not change flags on {}", path.display());
        Some(LockedInode {
            path: path.to_path_buf(),
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    pub fn try_lock_mode_000(path: &Path) -> Option<LockedInode> {
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        try_lock_path(path)
    }

    /// Clear `UF_IMMUTABLE` only if `entry.path` still refers to the exact
    /// inode `(dev, ino)` that this test locked.
    pub fn unlock_inode(entry: &LockedInode) {
        let Ok(meta) = fs::symlink_metadata(&entry.path) else {
            return;
        };
        if meta.file_type().is_symlink() || (meta.dev(), meta.ino()) != (entry.dev, entry.ino) {
            return;
        }
        let Ok(c) = CString::new(entry.path.as_os_str().as_bytes()) else {
            return;
        };
        // SAFETY: valid C string referring to the verified test-locked inode.
        unsafe { chflags(c.as_ptr(), 0) };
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
    use std::fs::OpenOptions;
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::Path;

    #[cfg(not(any(target_env = "musl", target_os = "android")))]
    type IoctlRequest = core::ffi::c_ulong;
    #[cfg(any(target_env = "musl", target_os = "android"))]
    type IoctlRequest = c_int;

    unsafe extern "C" {
        fn ioctl(fd: c_int, request: IoctlRequest, ...) -> c_int;
    }

    fn open_safe(path: &Path) -> io::Result<(std::fs::File, std::fs::Metadata)> {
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
        Ok((file, meta))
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
        let res = open_safe(path).and_then(|(file, meta)| {
            set_flag_bits_fd(&file, flag, 0)?;
            Ok(LockedInode {
                path: path.to_path_buf(),
                dev: meta.dev(),
                ino: meta.ino(),
                kept_fd: None,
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

    /// Make `path` mode 000 AND immutable (`+i`) while keeping the already-open
    /// read descriptor so cleanup can clear `+i` before restoring mode 0644
    /// even as a non-root user without `CAP_DAC_OVERRIDE`.
    pub fn try_lock_mode_000(path: &Path) -> Option<LockedInode> {
        let (file, meta) = open_safe(path).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        match set_flag_bits_fd(&file, FS_IMMUTABLE_FL, 0) {
            Ok(()) => Some(LockedInode {
                path: path.to_path_buf(),
                dev: meta.dev(),
                ino: meta.ino(),
                kept_fd: Some(file),
            }),
            Err(err) => {
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644));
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

    /// Clear lock flags only if `entry.path` still resolves (without following
    /// symlinks) to the exact `(dev, ino)` that this test locked (or directly
    /// on the pinned `kept_fd` for a mode-000 test inode).
    pub fn unlock_inode(entry: &LockedInode) {
        if let Some(ref file) = entry.kept_fd {
            let _ = set_flag_bits_fd(file, 0, LOCK_FLAGS);
            return;
        }
        let Ok((file, meta)) = open_safe(&entry.path) else {
            return;
        };
        if (meta.dev(), meta.ino()) != (entry.dev, entry.ino) {
            return;
        }
        let _ = set_flag_bits_fd(&file, 0, LOCK_FLAGS);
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
    chmod_restore: Vec<(PathBuf, u32)>,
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
            self.chmod_restore.push((path.to_path_buf(), 0o644));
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
        for (path, mode) in self.chmod_restore.iter().rev() {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(*mode));
        }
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
        chmod_restore: Vec::new(),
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
fn a_locked_folder_with_a_project_document_is_never_entered_during_scan() {
    let _g = lock();
    let mut s = scene(
        "no-enter-doc",
        &["photo-1.png", "photo-2.png", "photo-3.png"],
    );
    let locked_dir = s.root.join("Keep");
    fs::create_dir(&locked_dir).unwrap();
    // If snapshot capture or document-marker enumeration entered `Keep`, this
    // `.blend` marker would hold the sibling PNGs in `s.root`.
    fs::write(locked_dir.join("scene.blend"), b"blend").unwrap();
    if !s.try_lock(&locked_dir) {
        return;
    }
    let deep = ScanConfig {
        depth: 3,
        ..config(false)
    };
    let out = scan::scan(&s.root, &deep).unwrap();
    assert_eq!(out.locked_skipped, 1);
    assert!(
        out.project_holds.is_empty(),
        "locked folder must not be entered for document-marker probing: {:?}",
        out.project_holds
    );
    assert_eq!(out.entries.len(), 3);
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
        matches!(failure, ApplyError::DestinationLocked(ref p) if p == &dest2),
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
        matches!(failure, ApplyError::DestinationLocked(ref p) if p == &dest2),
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
        matches!(failure, ApplyError::DestinationLocked(ref p) if p == &s.root),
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
