//! stash and the immutable flag: a locked item cannot be moved, so stash
//! leaves it, counts it and says the folder is not clear.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;
use test_tool::{keyed_tool, with_test_key};

const KEY: &str = "0404040404040404040404040404040404040404040404040404040404040404";
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
struct LockedInode {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

#[cfg(target_os = "macos")]
mod platform_lock {
    use super::LockedInode;
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use std::process::Command;

    pub fn try_lock(path: &Path) -> Option<LockedInode> {
        let meta = fs::symlink_metadata(path).unwrap();
        assert!(meta.is_file() || meta.is_dir());
        assert!(
            Command::new("chflags")
                .arg("uchg")
                .arg(path)
                .status()
                .unwrap()
                .success()
        );
        Some(LockedInode {
            path: path.to_path_buf(),
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    pub fn unlock_inode(entry: &LockedInode) -> bool {
        let Ok(meta) = fs::symlink_metadata(&entry.path) else {
            return false;
        };
        if meta.file_type().is_symlink() || (meta.dev(), meta.ino()) != (entry.dev, entry.ino) {
            return false;
        }
        Command::new("chflags")
            .arg("nouchg")
            .arg(&entry.path)
            .status()
            .is_ok_and(|s| s.success())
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
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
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

    pub fn try_lock(path: &Path) -> Option<LockedInode> {
        try_lock_with(path, FS_IMMUTABLE_FL)
    }

    pub fn try_lock_append(path: &Path) -> Option<LockedInode> {
        try_lock_with(path, FS_APPEND_FL)
    }

    pub fn unlock_inode(entry: &LockedInode) -> bool {
        let Ok((file, meta)) = open_safe(&entry.path) else {
            return false;
        };
        if (meta.dev(), meta.ino()) != (entry.dev, entry.ino) {
            return false;
        }
        set_flag_bits_fd(&file, 0, LOCK_FLAGS).is_ok()
    }
}

struct Scene {
    base: PathBuf,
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
}

impl Drop for Scene {
    fn drop(&mut self) {
        for inode in self.locked.iter().rev() {
            platform_lock::unlock_inode(inode);
        }
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn scene(label: &str) -> Scene {
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!(
        "stash-locked-{label}-{}-{seq}-{}",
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
    Scene {
        root: root.canonicalize().unwrap(),
        base,
        state,
        locked: Vec::new(),
    }
}

fn stash(scene: &Scene, args: &[&str]) -> Output {
    keyed_tool(env!("CARGO_BIN_EXE_stash"))
        .env("ETUDE_STATE_DIR", &scene.state)
        .env("ETUDE_JOURNAL_KEY", KEY)
        .args(args)
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn stash_holds_a_locked_item_and_reports_the_folder_not_clear() {
    let mut s = scene("held");
    fs::write(s.root.join("plain.txt"), b"plain").unwrap();
    fs::write(s.root.join("other.txt"), b"other").unwrap();
    let locked = s.root.join("locked.pdf");
    fs::write(&locked, b"locked").unwrap();
    if !s.try_lock(&locked) {
        return;
    }
    let root = s.root.to_str().unwrap();

    let stashed = stash(&s, &[root]);
    let output = text(&stashed);
    assert_eq!(stashed.status.code(), Some(3), "{output}");
    assert!(output.contains("Stashed 2 items."), "{output}");
    assert!(
        output.contains("The selected folder is NOT clear."),
        "{output}"
    );
    assert!(
        output.contains("1 item is locked or headed for a locked folder, and stays in place"),
        "{output}"
    );
    assert!(s.root.join("locked.pdf").exists(), "the locked item stayed");
    assert!(!s.root.join("plain.txt").exists());

    let popped = stash(&s, &["pop", root]);
    assert!(popped.status.success(), "{}", text(&popped));
    assert!(s.root.join("plain.txt").exists());
    assert!(s.root.join("other.txt").exists());
    assert!(s.root.join("locked.pdf").exists());
}

#[test]
fn stash_json_reports_locked_items_and_clear_false() {
    let mut s = scene("json");
    fs::write(s.root.join("plain.txt"), b"plain").unwrap();
    let locked = s.root.join("locked.pdf");
    fs::write(&locked, b"locked").unwrap();
    if !s.try_lock(&locked) {
        return;
    }
    let root = s.root.to_str().unwrap();
    let stashed = stash(&s, &[root, "--json"]);
    let output = text(&stashed);
    assert_eq!(stashed.status.code(), Some(3), "{output}");
    assert!(output.contains("\"clear\":false"), "{output}");
    assert!(output.contains("\"locked_skipped\":1"), "{output}");
    assert!(!output.contains("locked.pdf"), "{output}");
}

#[test]
fn a_folder_holding_only_a_locked_item_is_not_reported_clear() {
    let mut s = scene("only");
    let locked = s.root.join("locked.pdf");
    fs::write(&locked, b"locked").unwrap();
    if !s.try_lock(&locked) {
        return;
    }
    let stashed = stash(&s, &[s.root.to_str().unwrap()]);
    let output = text(&stashed);
    assert_eq!(stashed.status.code(), Some(3), "{output}");
    assert!(output.contains("NOT clear"), "{output}");
    assert!(!output.contains("already clear"), "{output}");
    assert!(output.contains("Nothing was moved"), "{output}");
    #[cfg(target_os = "linux")]
    {
        assert!(output.contains("sudo chattr -i"), "{output}");
        assert!(output.contains("lsattr -R"), "{output}");
        assert!(!output.contains("chflags"), "{output}");
        assert!(!output.contains("Finder"), "{output}");
    }
    #[cfg(target_os = "macos")]
    assert!(output.contains("chflags nouchg"), "{output}");
    assert!(!output.contains("immutable"), "{output}");

    let json = stash(&s, &[s.root.to_str().unwrap(), "--json"]);
    let output = text(&json);
    assert_eq!(json.status.code(), Some(3), "{output}");
    assert!(output.contains("\"status\":\"refused\""), "{output}");
    assert!(
        output.contains("\"code\":\"permission_denied\""),
        "{output}"
    );
    assert!(output.contains("no_operation_undo_needed"), "{output}");
    assert!(output.contains("\"clear\":false"), "{output}");
    assert!(output.contains("\"locked_skipped\":1"), "{output}");
}

#[test]
fn selecting_only_a_locked_item_prints_no_restore_step() {
    let mut s = scene("select");
    let file = s.root.join("locked.pdf");
    fs::write(&file, b"locked").unwrap();
    if !s.try_lock(&file) {
        return;
    }
    let stashed = stash(&s, &["select", file.to_str().unwrap()]);
    let output = text(&stashed);
    assert_eq!(stashed.status.code(), Some(3), "{output}");
    assert!(output.contains("Nothing was moved"), "{output}");
    assert!(!output.contains("stash pop"), "{output}");
    assert!(
        output.contains("1 item is locked and stays in place"),
        "{output}"
    );
    assert!(file.exists());
}

/// A file locked in the holding folder after stash reaches the move denial.
#[test]
fn pop_of_an_item_locked_in_the_holding_folder_says_how_to_unlock_it() {
    let mut s = scene("pop");
    fs::write(s.root.join("plain.txt"), b"plain").unwrap();
    let root = s.root.to_str().unwrap().to_owned();
    assert!(stash(&s, &[&root]).status.success());
    let holding = fs::read_dir(&s.root)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let held = holding.join("plain.txt");
    if !s.try_lock(&held) {
        return;
    }

    let popped = stash(&s, &["pop", &root]);
    let output = text(&popped);
    assert_eq!(popped.status.code(), Some(3), "{output}");
    assert!(output.contains("1 item is locked"), "{output}");
    #[cfg(target_os = "linux")]
    {
        assert!(output.contains("sudo chattr -i"), "{output}");
        assert!(!output.contains("chflags"), "{output}");
    }
    #[cfg(target_os = "macos")]
    assert!(output.contains("chflags nouchg"), "{output}");

    s.unlock(&held);
    assert!(stash(&s, &["pop", &root]).status.success());
    assert_eq!(fs::read(s.root.join("plain.txt")).unwrap(), b"plain");
}

/// Run the line a message printed, the way a person pastes it.
fn run_printed(line: &str) -> String {
    let output = Command::new("/bin/sh")
        .arg("-c")
        .arg(line)
        .output()
        .unwrap();
    assert!(output.status.success(), "{line}: {}", text(&output));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn printed_after<'a>(output: &'a str, words: &str) -> &'a str {
    output
        .split(words)
        .nth(1)
        .unwrap_or_else(|| panic!("no {words:?} in {output}"))
        .lines()
        .next()
        .unwrap()
}

/// `--into` holds nothing yet, so the step must look where the items are, in
/// every folder they came from.
#[test]
fn select_into_prints_a_find_step_for_the_folders_that_hold_the_locked_items() {
    let mut s = scene("select-into");
    let (one, two, into) = (s.root.join("one"), s.root.join("two"), s.root.join("into"));
    for folder in [&one, &two, &into] {
        fs::create_dir(folder).unwrap();
    }
    let (first, second) = (one.join("first.pdf"), two.join("second.pdf"));
    for file in [&first, &second] {
        fs::write(file, b"locked").unwrap();
        if !s.try_lock(file) {
            return;
        }
    }
    let plain = one.join("plain.pdf");
    fs::write(&plain, b"plain").unwrap();
    let stashed = stash(
        &s,
        &[
            "select",
            "--into",
            into.to_str().unwrap(),
            plain.to_str().unwrap(),
            first.to_str().unwrap(),
            second.to_str().unwrap(),
        ],
    );
    let output = text(&stashed);
    assert_eq!(stashed.status.code(), Some(3), "{output}");
    let step = printed_after(&output, "See which with: ");
    #[cfg(target_os = "macos")]
    {
        let found = run_printed(step);
        assert!(found.contains("first.pdf"), "{found}");
        assert!(found.contains("second.pdf"), "{found}");
    }
    #[cfg(target_os = "linux")]
    {
        assert!(step.starts_with("lsattr -R "), "{step}");
        assert!(step.contains(one.to_str().unwrap()), "{step}");
        assert!(step.contains(two.to_str().unwrap()), "{step}");
        if Command::new("lsattr")
            .arg("-V")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            let found = run_printed(step);
            assert!(found.contains("first.pdf"), "{found}");
            assert!(found.contains("second.pdf"), "{found}");
        }
    }
    assert!(!output.contains("first.pdf"), "{output}");
}

#[test]
fn selecting_only_a_locked_item_needs_no_undo() {
    let mut s = scene("select-mode");
    let file = s.root.join("locked.pdf");
    fs::write(&file, b"locked").unwrap();
    if !s.try_lock(&file) {
        return;
    }
    let stashed = stash(&s, &["select", file.to_str().unwrap(), "--json"]);
    let output = text(&stashed);
    assert_eq!(stashed.status.code(), Some(3), "{output}");
    assert!(output.contains("no_operation_undo_needed"), "{output}");
    assert!(!output.contains("conditional_journal_restore"), "{output}");
    assert!(output.contains("\"conditions\":[]"), "{output}");
    // The same answer as a folder holding only locked items.
    assert!(output.contains("\"status\":\"refused\""), "{output}");
    assert!(!output.contains("\"status\":\"incomplete\""), "{output}");
    assert!(output.contains("permission_denied"), "{output}");
}

/// The printed plan step runs and finishes the job once the lock is cleared.
#[test]
fn a_locked_root_prints_a_stash_command_that_works_after_unlocking() {
    let mut s = scene("root-step");
    let folder = s.root.join("desk");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("plain.txt"), b"plain").unwrap();
    if !s.try_lock(&folder) {
        return;
    }
    let refused = stash(&s, &[folder.to_str().unwrap()]);
    let output = text(&refused);
    assert_eq!(refused.status.code(), Some(2), "{output}");
    #[cfg(target_os = "linux")]
    assert!(output.contains("lsattr -d"), "{output}");
    let step = printed_after(&output, "Then plan again with: ");
    assert!(step.starts_with("stash '"), "{step}");
    s.unlock(&folder);
    let again = with_test_key(&mut Command::new("/bin/sh"))
        .arg("-c")
        .arg(step.replacen("stash", &format!("'{}'", env!("CARGO_BIN_EXE_stash")), 1))
        .env("ETUDE_STATE_DIR", &s.state)
        .env("ETUDE_JOURNAL_KEY", KEY)
        .output()
        .unwrap();
    assert!(again.status.success(), "{}", text(&again));
    assert!(!folder.join("plain.txt").exists());
}

/// A locked `--into` folder is refused before anything moves, and the same
/// command works once the lock is cleared.
#[test]
fn a_locked_into_folder_is_refused_and_works_after_unlocking() {
    let mut s = scene("into-step");
    let into = s.root.join("into");
    fs::create_dir(&into).unwrap();
    let file = s.root.join("plain.pdf");
    fs::write(&file, b"plain").unwrap();
    if !s.try_lock(&into) {
        return;
    }
    let refused = stash(
        &s,
        &[
            "select",
            "--into",
            into.to_str().unwrap(),
            file.to_str().unwrap(),
        ],
    );
    let output = text(&refused);
    assert_ne!(refused.status.code(), Some(0), "{output}");
    assert!(file.exists(), "{output}");
    assert!(!output.contains("panicked"), "{output}");
    assert!(output.contains(into.to_str().unwrap()), "{output}");
    assert!(output.contains("Nothing was moved"), "{output}");
    s.unlock(&into);
    let again = stash(
        &s,
        &[
            "select",
            "--into",
            into.to_str().unwrap(),
            file.to_str().unwrap(),
        ],
    );
    assert!(again.status.success(), "{}", text(&again));
}

#[cfg(target_os = "linux")]
#[test]
fn select_into_refuses_before_any_move_when_a_source_parent_is_append_only() {
    let mut s = scene("select-append-parent");
    let (one, two, into) = (s.root.join("one"), s.root.join("two"), s.root.join("into"));
    for folder in [&one, &two, &into] {
        fs::create_dir(folder).unwrap();
    }
    let first = one.join("first.pdf");
    let second = two.join("second.pdf");
    fs::write(&first, b"one").unwrap();
    fs::write(&second, b"two").unwrap();
    if !s.try_lock_append(&two) {
        return;
    }

    let refused = stash(
        &s,
        &[
            "select",
            "--into",
            into.to_str().unwrap(),
            first.to_str().unwrap(),
            second.to_str().unwrap(),
        ],
    );
    let output = text(&refused);
    assert_eq!(refused.status.code(), Some(2), "{output}");
    assert!(first.exists(), "first file must not move: {output}");
    assert!(second.exists(), "second file must not move: {output}");
    assert!(
        fs::read_dir(&into).unwrap().next().is_none(),
        "into folder must remain empty"
    );
    assert!(output.contains(two.to_str().unwrap()), "{output}");
    assert!(output.contains("lsattr -d"), "{output}");
    assert!(!output.contains("lsattr -R"), "{output}");
    assert!(output.contains("Nothing was moved"), "{output}");

    s.unlock(&two);
    let again = stash(
        &s,
        &[
            "select",
            "--into",
            into.to_str().unwrap(),
            first.to_str().unwrap(),
            second.to_str().unwrap(),
        ],
    );
    assert!(again.status.success(), "{}", text(&again));
    assert!(!first.exists() && !second.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn append_only_into_folder_is_refused_without_leaving_holding_dir() {
    let mut s = scene("into-append");
    let into = s.root.join("into");
    fs::create_dir(&into).unwrap();
    let file = s.root.join("plain.pdf");
    fs::write(&file, b"plain").unwrap();
    if !s.try_lock_append(&into) {
        return;
    }
    let refused = stash(
        &s,
        &[
            "select",
            "--into",
            into.to_str().unwrap(),
            file.to_str().unwrap(),
        ],
    );
    let output = text(&refused);
    assert_eq!(refused.status.code(), Some(2), "{output}");
    assert!(file.exists(), "{output}");
    assert!(
        fs::read_dir(&into).unwrap().next().is_none(),
        "must not leave .stash-selection-* inside append-only --into"
    );
    assert!(output.contains("lsattr -d"), "{output}");
    assert!(output.contains("Nothing was moved"), "{output}");

    s.unlock(&into);
    let again = stash(
        &s,
        &[
            "select",
            "--into",
            into.to_str().unwrap(),
            file.to_str().unwrap(),
        ],
    );
    assert!(again.status.success(), "{}", text(&again));
}
