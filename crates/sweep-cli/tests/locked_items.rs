//! The immutable flag at the command line: a locked item is held and counted,
//! the count is in the plan JSON and the human summary, and apply holds an
//! item locked after the scan.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;
use test_tool::keyed_tool;

const KEY: &str = "0303030303030303030303030303030303030303030303030303030303030303";
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct LockedInode {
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
        assert!(meta.is_file() || meta.is_dir());
        file
    }

    pub fn try_lock(path: &Path) -> Option<LockedInode> {
        let file = open_pinned(path);
        // SAFETY: `file` is a live open descriptor to the verified regular file or directory.
        assert_eq!(unsafe { fchflags(file.as_raw_fd(), UF_IMMUTABLE) }, 0);
        Some(LockedInode {
            path: path.to_path_buf(),
            fd: file,
            restore_mode: None,
        })
    }

    pub fn try_lock_mode_000(path: &Path) -> Option<LockedInode> {
        let file = open_pinned(path);
        file.set_permissions(fs::Permissions::from_mode(0o000))
            .unwrap();
        // SAFETY: `file` is a live open descriptor to the verified regular file or directory.
        assert_eq!(unsafe { fchflags(file.as_raw_fd(), UF_IMMUTABLE) }, 0);
        Some(LockedInode {
            path: path.to_path_buf(),
            fd: file,
            restore_mode: Some(0o644),
        })
    }

    pub fn unlock_inode(entry: &LockedInode) -> bool {
        // SAFETY: `entry.fd` is the pinned fixture descriptor.
        let ok = unsafe { fchflags(entry.fd.as_raw_fd(), 0) } == 0;
        if let Some(mode) = entry.restore_mode {
            let _ = entry.fd.set_permissions(fs::Permissions::from_mode(mode));
        }
        ok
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

    pub fn try_lock(path: &Path) -> Option<LockedInode> {
        try_lock_with(path, FS_IMMUTABLE_FL)
    }

    pub fn try_lock_append(path: &Path) -> Option<LockedInode> {
        try_lock_with(path, FS_APPEND_FL)
    }

    pub fn unlock_inode(entry: &LockedInode) -> bool {
        let ok = set_flag_bits_fd(&entry.fd, 0, LOCK_FLAGS).is_ok();
        if let Some(mode) = entry.restore_mode {
            let _ = entry.fd.set_permissions(fs::Permissions::from_mode(mode));
        }
        ok
    }
}

struct Scene {
    root: PathBuf,
    state: PathBuf,
    locked: Vec<LockedInode>,
}

impl Scene {
    fn try_lock(&mut self, path: &Path) -> bool {
        if let Some(inode) = platform_lock::try_lock(path) {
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

    fn unlock(&mut self, path: &Path) {
        let pos = self
            .locked
            .iter()
            .position(|e| e.path == path)
            .unwrap_or_else(|| panic!("{} was not locked by this test", path.display()));
        let entry = self.locked.remove(pos);
        assert!(
            platform_lock::unlock_inode(&entry),
            "could not unlock {}",
            path.display()
        );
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
        let _ = fs::remove_dir_all(self.root.parent().unwrap());
    }
}

fn scene(label: &str) -> Scene {
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!(
        "sweep-locked-{label}-{}-{seq}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let root = base.join("root");
    let state = base.join("state");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&state).unwrap();
    for n in 1..=5 {
        fs::write(root.join(format!("document-{n}.pdf")), b"x").unwrap();
    }
    Scene {
        root: root.canonicalize().unwrap(),
        state,
        locked: Vec::new(),
    }
}

fn sweep(scene: &Scene, args: &[&str]) -> Output {
    keyed_tool(env!("CARGO_BIN_EXE_sweep"))
        .env("ETUDE_STATE_DIR", &scene.state)
        .env("ETUDE_JOURNAL_KEY", KEY)
        .args(args)
        .output()
        .unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn both(o: &Output) -> String {
    format!("{}{}", out(o), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn a_locked_item_is_counted_without_its_name_and_never_moved() {
    let mut s = scene("count");
    let doc2 = s.root.join("document-2.pdf");
    if !s.try_lock(&doc2) {
        return;
    }
    let root = s.root.to_str().unwrap();

    let text = out(&sweep(&s, &[root, "--since", "0"]));
    assert!(
        text.contains("1 item is locked or headed for a locked folder, and stays in place"),
        "{text}"
    );
    #[cfg(target_os = "linux")]
    {
        assert!(text.contains("sudo chattr -i"), "{text}");
        assert!(text.contains("lsattr -R"), "{text}");
        assert!(!text.contains("chflags"), "{text}");
        assert!(!text.contains("Get Info"), "{text}");
    }
    #[cfg(target_os = "macos")]
    assert!(text.contains("chflags nouchg"), "{text}");

    let json = out(&sweep(&s, &[root, "--since", "0", "--json"]));
    assert!(json.contains("\"locked_skipped\":1"), "{json}");
    assert!(json.contains("\"scanned\":4"), "{json}");
    assert!(!json.contains("document-2.pdf"), "{json}");

    let applied = sweep(&s, &["apply", root, "--since", "0", "--yes"]);
    assert!(applied.status.success(), "{}", out(&applied));
    assert!(
        s.root.join("document-2.pdf").exists(),
        "the locked item stayed"
    );
    assert!(s.root.join("Documents/document-1.pdf").exists());
    let undone = sweep(&s, &["undo", root]);
    assert!(undone.status.success(), "{}", out(&undone));
    assert!(s.root.join("document-1.pdf").exists());
}

/// Locking changes ctime, which the exported plan is bound to, so the replay
/// is refused before apply's own move-time check. Nothing moves either way.
#[test]
fn an_item_locked_after_planning_refuses_the_exported_plan_and_moves_nothing() {
    let mut s = scene("late");
    let root = s.root.to_str().unwrap().to_owned();
    let plan = s.state.join("plan.bin");
    let exported = sweep(
        &s,
        &[
            &root,
            "--since",
            "0",
            "--export-plan",
            plan.to_str().unwrap(),
            "--json",
        ],
    );
    let exported_json = out(&exported);
    assert!(exported.status.success(), "{exported_json}");
    let digest = exported_json
        .split("\"plan_digest\":\"")
        .nth(1)
        .expect("plan digest")
        .split('"')
        .next()
        .unwrap()
        .to_string();
    let doc3 = s.root.join("document-3.pdf");
    if !s.try_lock(&doc3) {
        return;
    }
    let applied = sweep(
        &s,
        &[
            "apply",
            "--plan",
            plan.to_str().unwrap(),
            "--plan-digest",
            &digest,
            "--yes",
            "--json",
        ],
    );
    let json = out(&applied);
    assert_eq!(applied.status.code(), Some(2), "{json}");
    assert!(json.contains("\"code\":\"plan_stale\""), "{json}");
    for n in 1..=5 {
        assert!(
            s.root.join(format!("document-{n}.pdf")).exists(),
            "nothing moved"
        );
    }
}

/// A tag undo moves nothing, so the lock message must not talk about moving.
#[cfg(target_os = "macos")]
#[test]
fn a_tag_undo_on_a_locked_file_says_it_cannot_take_back_its_tags() {
    let mut s = scene("tag-undo");
    let root = s.root.to_str().unwrap().to_owned();
    let plan = s.state.join("tags.bin");
    let exported = sweep(
        &s,
        &[
            &root,
            "--since",
            "0",
            "--scheme",
            "tags",
            "--map",
            "pdf=Work",
            "--export-plan",
            plan.to_str().unwrap(),
            "--json",
        ],
    );
    let exported_json = out(&exported);
    assert!(exported.status.success(), "{exported_json}");
    let digest = exported_json
        .split("\"plan_digest\":\"")
        .nth(1)
        .expect("plan digest")
        .split('"')
        .next()
        .unwrap()
        .to_string();
    let applied = sweep(
        &s,
        &[
            "apply",
            "--plan",
            plan.to_str().unwrap(),
            "--plan-digest",
            &digest,
            "--yes",
        ],
    );
    assert!(applied.status.success(), "{}", out(&applied));
    let doc3 = s.root.join("document-3.pdf");
    if !s.try_lock(&doc3) {
        return;
    }
    let undone = sweep(&s, &["undo", &root]);
    let text = both(&undone);
    assert_eq!(undone.status.code(), Some(3), "{text}");
    assert!(text.contains("1 file is locked"), "{text}");
    assert!(text.contains("cannot take back its old tags"), "{text}");
    assert!(!text.contains("cannot be moved"), "{text}");
    assert!(!text.contains("put every file back"), "{text}");
    assert!(text.contains("chflags nouchg"), "{text}");
}

#[test]
fn a_locked_root_prints_a_sweep_command_that_works_after_unlocking() {
    let mut s = scene("root-step");
    let root_path = s.root.clone();
    let root = root_path.to_str().unwrap();
    if !s.try_lock(&root_path) {
        return;
    }
    let refused = sweep(&s, &["apply", root, "--since", "0", "--yes"]);
    let text = both(&refused);
    assert_eq!(refused.status.code(), Some(2), "{text}");
    #[cfg(target_os = "linux")]
    {
        assert!(text.contains("sudo chattr -i"), "{text}");
        assert!(text.contains("lsattr -d"), "{text}");
        assert!(!text.contains("chflags"), "{text}");
        assert!(!text.contains("Finder"), "{text}");
    }
    let step = text
        .split("Then plan again with: ")
        .nth(1)
        .unwrap_or_else(|| panic!("no step in {text}"))
        .lines()
        .next()
        .unwrap();
    assert_eq!(step, format!("sweep '{root}'"));
    s.unlock(&root_path);
    let scanned = sweep(&s, &[root, "--since", "0"]);
    assert!(scanned.status.success(), "{}", out(&scanned));
}

#[test]
fn an_apply_with_nothing_to_move_needs_no_undo() {
    let s = scene("nothing");
    let folder = s.root.join("lonely");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("notes.xyz"), b"x").unwrap();
    let applied = sweep(
        &s,
        &[
            "apply",
            folder.to_str().unwrap(),
            "--since",
            "0",
            "--yes",
            "--json",
        ],
    );
    let text = out(&applied);
    assert_eq!(applied.status.code(), Some(1), "{text}");
    assert!(text.contains("no_operation_undo_needed"), "{text}");
}

#[test]
fn no_journal_apply_over_mode_000_immutable_file_holds_it_cleanly() {
    let mut s = scene("mode000-imm");
    let doc4 = s.root.join("document-4.pdf");
    if !s.try_lock_mode_000(&doc4) {
        return;
    }
    let root = s.root.to_str().unwrap();
    let applied = sweep(
        &s,
        &["apply", root, "--since", "0", "--no-journal", "--yes"],
    );
    assert!(applied.status.success(), "{}", both(&applied));
    assert!(doc4.exists(), "mode 000 + immutable file stayed in place");
    for n in [1, 2, 3, 5] {
        assert!(
            s.root.join(format!("Documents/document-{n}.pdf")).exists(),
            "document-{n}.pdf should have moved"
        );
    }
}

#[test]
fn locking_a_project_folder_keeps_its_sibling_assets_held() {
    let mut s = scene("locked-project");
    let proj = s.root.join("project");
    let scenes = proj.join("scenes");
    fs::create_dir_all(&scenes).unwrap();
    fs::write(scenes.join("drawing.blend"), b"blend").unwrap();
    for n in 1..=5 {
        fs::write(proj.join(format!("asset-{n}.png")), b"png").unwrap();
    }
    let proj_str = proj.to_str().unwrap();

    let before = sweep(&s, &[proj_str, "--since", "0", "--json"]);
    assert_eq!(before.status.code(), Some(1), "{}", both(&before));
    assert!(out(&before).contains("\"code\":\"nothing_to_do\""));

    if !s.try_lock(&scenes) {
        return;
    }

    let applied = sweep(&s, &["apply", proj_str, "--since", "0", "--yes", "--json"]);
    assert_eq!(applied.status.code(), Some(1), "{}", both(&applied));
    assert!(out(&applied).contains("\"code\":\"nothing_to_do\""));
    assert!(
        !proj.join("Images").exists(),
        "locking scenes/ must not free sibling PNGs into Images/"
    );
    for n in 1..=5 {
        assert!(
            proj.join(format!("asset-{n}.png")).exists(),
            "asset-{n}.png must stay in place"
        );
    }
}

#[test]
fn empty_locked_folder_narrowly_holds_root_assets_without_blocking_sibling_pdfs_or_permission_denied()
 {
    let mut s = scene("narrow-hold");
    for n in 1..=5 {
        fs::remove_file(s.root.join(format!("document-{n}.pdf"))).unwrap();
        fs::write(s.root.join(format!("photo-{n}.png")), b"png").unwrap();
    }
    let keep = s.root.join("Keep");
    fs::create_dir(&keep).unwrap();
    let sibling = s.root.join("Ordinary");
    fs::create_dir(&sibling).unwrap();
    for n in 1..=5 {
        fs::write(sibling.join(format!("report-{n}.pdf")), b"pdf").unwrap();
    }
    if !s.try_lock(&keep) {
        return;
    }
    let root = s.root.to_str().unwrap();

    let text_out = sweep(&s, &[root, "--depth", "2", "--since", "0"]);
    let text = out(&text_out);
    assert!(text_out.status.success(), "{}", both(&text_out));
    assert!(
        text.contains("5 files kept: beside a locked folder whose documents may reference them"),
        "{text}"
    );
    assert!(
        !text.contains("could not be read"),
        "locked folder sibling hold must not print unreadable warning: {text}"
    );
    assert!(
        text.contains("Documents"),
        "PDFs in ordinary sibling folder must stay eligible: {text}"
    );

    let json_out = sweep(&s, &[root, "--depth", "2", "--since", "0", "--json"]);
    let json = out(&json_out);
    assert!(json_out.status.success(), "{}", both(&json_out));
    assert!(json.contains("\"status\":\"done\""), "{json}");
    assert!(json.contains("\"code\":\"done\""), "{json}");
    assert!(!json.contains("permission_denied"), "{json}");
    assert!(json.contains("\"locked_skipped\":1"), "{json}");
    assert!(json.contains("\"unreadable\":0"), "{json}");
    assert!(json.contains("\"held_near_locked_folder\":5"), "{json}");
    assert!(json.contains("\"scanned\":5"), "{json}");
}

#[cfg(target_os = "linux")]
#[test]
fn an_append_only_item_is_held_and_gets_linux_advice() {
    let mut s = scene("append");
    let doc4 = s.root.join("document-4.pdf");
    if !s.try_lock_append(&doc4) {
        return;
    }
    let root = s.root.to_str().unwrap();
    let text = out(&sweep(&s, &[root, "--since", "0"]));
    assert!(
        text.contains("1 item is locked or headed for a locked folder, and stays in place"),
        "{text}"
    );
    assert!(text.contains("sudo chattr -a"), "{text}");
    assert!(text.contains("lsattr -R"), "{text}");

    let applied = sweep(&s, &["apply", root, "--since", "0", "--yes"]);
    assert!(applied.status.success(), "{}", both(&applied));
    assert!(
        s.root.join("document-4.pdf").exists(),
        "the append-only item stayed"
    );
    assert!(s.root.join("Documents/document-1.pdf").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn an_append_only_root_refuses_without_leaving_a_case_probe() {
    let mut s = scene("append-root");
    let root_path = s.root.clone();
    if !s.try_lock_append(&root_path) {
        return;
    }
    let root = root_path.to_str().unwrap();
    let refused = sweep(&s, &["apply", root, "--since", "0", "--yes"]);
    let text = both(&refused);
    assert_eq!(refused.status.code(), Some(2), "{text}");
    assert!(text.contains("lsattr -d"), "{text}");
    let entries: Vec<String> = fs::read_dir(&s.root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !entries.iter().any(|n| n.starts_with(".etudes-case-probe-")),
        "case probe left behind: {entries:?}"
    );
}
