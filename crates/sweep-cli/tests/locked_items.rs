//! The immutable flag at the command line: a locked item is held and counted,
//! the count is in the plan JSON and the human summary, and apply holds an
//! item locked after the scan.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs;
use std::path::PathBuf;
use std::process::Output;

#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;
use test_tool::keyed_tool;

const KEY: &str = "0303030303030303030303030303030303030303030303030303030303030303";

#[cfg(target_os = "macos")]
mod platform_lock {
    use std::path::Path;
    use std::process::Command;

    pub fn try_lock(path: &Path) -> bool {
        assert!(
            Command::new("chflags")
                .arg("uchg")
                .arg(path)
                .status()
                .unwrap()
                .success()
        );
        true
    }

    pub fn unlock(path: &Path) {
        assert!(
            Command::new("chflags")
                .arg("nouchg")
                .arg(path)
                .status()
                .unwrap()
                .success()
        );
    }

    pub fn unlock_tree(root: &Path) {
        let _ = Command::new("chflags")
            .args(["-R", "nouchg"])
            .arg(root)
            .status();
    }
}

#[cfg(target_os = "linux")]
mod platform_lock {
    use etude_core::linux_iflags::{
        FS_APPEND_FL, FS_IMMUTABLE_FL, FS_IOC_GETFLAGS, FS_IOC_SETFLAGS, LOCK_FLAGS,
    };
    use std::ffi::c_int;
    use std::fs::{self, OpenOptions};
    use std::io;
    use std::os::fd::AsRawFd;
    use std::path::Path;

    #[cfg(not(any(target_env = "musl", target_os = "android")))]
    type IoctlRequest = core::ffi::c_ulong;
    #[cfg(any(target_env = "musl", target_os = "android"))]
    type IoctlRequest = c_int;

    unsafe extern "C" {
        fn ioctl(fd: c_int, request: IoctlRequest, ...) -> c_int;
    }

    fn set_flag_bits(path: &Path, add: u32, clear: u32) -> io::Result<()> {
        let file = OpenOptions::new().read(true).open(path)?;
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

    pub fn try_lock_with(path: &Path, flag: u32) -> bool {
        match set_flag_bits(path, flag, 0) {
            Ok(()) => true,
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
                false
            }
        }
    }

    pub fn try_lock(path: &Path) -> bool {
        try_lock_with(path, FS_IMMUTABLE_FL)
    }

    pub fn try_lock_append(path: &Path) -> bool {
        try_lock_with(path, FS_APPEND_FL)
    }

    pub fn unlock(path: &Path) {
        set_flag_bits(path, 0, LOCK_FLAGS).unwrap();
    }

    pub fn unlock_tree(dir: &Path) {
        let _ = set_flag_bits(dir, 0, LOCK_FLAGS);
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    unlock_tree(&path);
                } else {
                    let _ = set_flag_bits(&path, 0, LOCK_FLAGS);
                }
            }
        }
    }
}

use platform_lock::{try_lock, unlock, unlock_tree};

struct Scene {
    root: PathBuf,
    state: PathBuf,
}

impl Drop for Scene {
    fn drop(&mut self) {
        unlock_tree(&self.root);
        let _ = fs::remove_dir_all(self.root.parent().unwrap());
    }
}

fn scene(label: &str) -> Scene {
    let base = std::env::temp_dir().join(format!(
        "sweep-locked-{label}-{}-{}",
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
    let s = scene("count");
    if !try_lock(&s.root.join("document-2.pdf")) {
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
    let s = scene("late");
    let root = s.root.to_str().unwrap();
    let plan = s.state.join("plan.bin");
    let exported = sweep(
        &s,
        &[
            root,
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
    if !try_lock(&s.root.join("document-3.pdf")) {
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
    let s = scene("tag-undo");
    let root = s.root.to_str().unwrap();
    let plan = s.state.join("tags.bin");
    let exported = sweep(
        &s,
        &[
            root,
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
    if !try_lock(&s.root.join("document-3.pdf")) {
        return;
    }
    let undone = sweep(&s, &["undo", root]);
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
    let s = scene("root-step");
    let root = s.root.to_str().unwrap();
    if !try_lock(&s.root) {
        return;
    }
    let refused = sweep(&s, &["apply", root, "--since", "0", "--yes"]);
    let text = both(&refused);
    assert_eq!(refused.status.code(), Some(2), "{text}");
    #[cfg(target_os = "linux")]
    {
        assert!(text.contains("sudo chattr -i"), "{text}");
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
    unlock(&s.root);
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

#[cfg(target_os = "linux")]
#[test]
fn an_append_only_item_is_held_and_gets_linux_advice() {
    let s = scene("append");
    if !platform_lock::try_lock_append(&s.root.join("document-4.pdf")) {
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
