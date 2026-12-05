//! End-to-end Linux parity checks for XDG state directory, legacy fallback,
//! mode-0600 journal.key lifecycle, and platform-true user-facing wording.

#![cfg(target_os = "linux")]

#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use test_tool::{fenced_tool, keyed_tool};

struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(name: &str) -> (PathBuf, Cleanup) {
    let dir =
        std::env::temp_dir().join(format!("etudes-linux-parity-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    (dir.clone(), Cleanup(dir))
}

// keychain-fenced: runs sweep without ETUDE_JOURNAL_KEY on Linux to test the
// real mode-0600 journal.key creation, status, undo, split-brain and forget path.
#[test]
fn linux_keyless_lifecycle_uses_xdg_state_dir_and_never_mentions_keychain() {
    let (base, _cleanup) = scratch("lifecycle");
    let home = base.join("home");
    let xdg = base.join("xdg-\x1bstate");
    let work = base.join("work");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    for i in 1..=3 {
        std::fs::write(work.join(format!("doc{i}.pdf")), format!("pdf {i}")).unwrap();
    }

    // 1. Read-only status on a fresh Linux host does not fail with a keychain error
    //    and creates no key file.
    let status0 = fenced_tool(env!("CARGO_BIN_EXE_sweep"))
        .env_remove("ETUDE_STATE_DIR")
        .env("HOME", &home)
        .env("XDG_STATE_HOME", &xdg)
        .args(["status"])
        .arg(&work)
        .output()
        .unwrap();
    assert_eq!(
        status0.status.code(),
        Some(1),
        "fresh status should exit 1 (nothing_to_do): stdout={} stderr={}",
        String::from_utf8_lossy(&status0.stdout),
        String::from_utf8_lossy(&status0.stderr)
    );
    let combined0 = format!(
        "{}{}",
        String::from_utf8_lossy(&status0.stdout),
        String::from_utf8_lossy(&status0.stderr)
    );
    assert!(
        !combined0.to_lowercase().contains("keychain"),
        "Linux status must not mention keychain: {combined0}"
    );
    assert!(!xdg.join("etudes/journal.key").exists());

    // 2. First journalled apply mints $XDG_STATE_HOME/etudes/journal.key (mode 0600).
    let apply = fenced_tool(env!("CARGO_BIN_EXE_sweep"))
        .env_remove("ETUDE_STATE_DIR")
        .env("HOME", &home)
        .env("XDG_STATE_HOME", &xdg)
        .env("SWEEP_GRACE_SECS", "0")
        .args(["apply"])
        .arg(&work)
        .args(["--yes", "--json"])
        .output()
        .unwrap();
    assert!(
        apply.status.success(),
        "apply failed: stdout={} stderr={}",
        String::from_utf8_lossy(&apply.stdout),
        String::from_utf8_lossy(&apply.stderr)
    );
    let key_path = xdg.join("etudes/journal.key");
    let key_meta = std::fs::symlink_metadata(&key_path).expect("journal.key created");
    assert_eq!(key_meta.permissions().mode() & 0o777, 0o600);
    let apply_err = String::from_utf8_lossy(&apply.stderr);
    assert!(
        apply_err.contains("xdg-?state/etudes/journal.key"),
        "{apply_err}"
    );
    assert!(!apply_err.contains('\x1b'));
    assert!(
        apply_err.contains("readable only by you"),
        "stderr should explain key file permissions: {apply_err}"
    );
    assert!(
        !apply_err.to_lowercase().contains("keychain"),
        "Linux apply must not mention keychain: {apply_err}"
    );

    // 3. Status and undo read the minted key file cleanly.
    let status1 = fenced_tool(env!("CARGO_BIN_EXE_sweep"))
        .env_remove("ETUDE_STATE_DIR")
        .env("HOME", &home)
        .env("XDG_STATE_HOME", &xdg)
        .args(["status"])
        .arg(&work)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        status1.status.success(),
        "status1 failed: {}",
        String::from_utf8_lossy(&status1.stderr)
    );
    let undo = fenced_tool(env!("CARGO_BIN_EXE_sweep"))
        .env_remove("ETUDE_STATE_DIR")
        .env("HOME", &home)
        .env("XDG_STATE_HOME", &xdg)
        .args(["undo"])
        .arg(&work)
        .output()
        .unwrap();
    assert!(
        undo.status.success(),
        "undo failed: {}",
        String::from_utf8_lossy(&undo.stderr)
    );

    // 4. Removing journal.key while a journal exists refuses split-brain without mentioning keychain.
    std::fs::remove_file(&key_path).unwrap();
    let split = fenced_tool(env!("CARGO_BIN_EXE_sweep"))
        .env_remove("ETUDE_STATE_DIR")
        .env("HOME", &home)
        .env("XDG_STATE_HOME", &xdg)
        .env("SWEEP_GRACE_SECS", "0")
        .args(["apply"])
        .arg(&work)
        .arg("--yes")
        .output()
        .unwrap();
    assert_eq!(split.status.code(), Some(2));
    let split_err = String::from_utf8_lossy(&split.stderr);
    assert!(
        !split_err.to_lowercase().contains("keychain"),
        "Linux split-brain error must not mention keychain: {split_err}"
    );
    assert!(
        split_err.contains("journal.key") && split_err.contains("readable only by you"),
        "Linux split-brain error should name journal.key and permissions: {split_err}"
    );

    // 5. Status with journals present but no key file names journal.key, never keychain.
    let status_nokey = fenced_tool(env!("CARGO_BIN_EXE_sweep"))
        .env_remove("ETUDE_STATE_DIR")
        .env("HOME", &home)
        .env("XDG_STATE_HOME", &xdg)
        .args(["status"])
        .arg(&work)
        .output()
        .unwrap();
    assert_eq!(status_nokey.status.code(), Some(2));
    let nokey_err = String::from_utf8_lossy(&status_nokey.stderr);
    assert!(
        !nokey_err.to_lowercase().contains("keychain"),
        "Linux status without key must not mention keychain: {nokey_err}"
    );
    assert!(nokey_err.contains("journal.key"), "{nokey_err}");

    // 6. `sweep forget --yes` succeeds even when journal.key is already absent,
    //    and never mentions keychain or Keychain Access.
    let forget = fenced_tool(env!("CARGO_BIN_EXE_sweep"))
        .env_remove("ETUDE_STATE_DIR")
        .env("HOME", &home)
        .env("XDG_STATE_HOME", &xdg)
        .args(["forget", "--yes"])
        .output()
        .unwrap();
    assert!(
        forget.status.success(),
        "forget failed: stdout={} stderr={}",
        String::from_utf8_lossy(&forget.stdout),
        String::from_utf8_lossy(&forget.stderr)
    );
    let forget_all = format!(
        "{}{}",
        String::from_utf8_lossy(&forget.stdout),
        String::from_utf8_lossy(&forget.stderr)
    );
    assert!(
        !forget_all.to_lowercase().contains("keychain"),
        "Linux forget must not mention keychain: {forget_all}"
    );
}

#[test]
fn linux_legacy_library_state_dir_is_kept_and_prints_move_notice() {
    let (base, _cleanup) = scratch("legacy-library");
    let home = base.join("home");
    let legacy = home.join("Library/Application Support/etudes");
    let work = base.join("work");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    for i in 1..=3 {
        std::fs::write(work.join(format!("a{i}.pdf")), b"x").unwrap();
    }

    let apply = keyed_tool(env!("CARGO_BIN_EXE_sweep"))
        .env_remove("ETUDE_STATE_DIR")
        .env_remove("XDG_STATE_HOME")
        .env("HOME", &home)
        .env("SWEEP_GRACE_SECS", "0")
        .args(["apply"])
        .arg(&work)
        .arg("--yes")
        .output()
        .unwrap();
    assert!(
        apply.status.success(),
        "apply failed: {}",
        String::from_utf8_lossy(&apply.stderr)
    );
    let stderr = String::from_utf8_lossy(&apply.stderr);
    assert!(
        stderr.contains("using existing state folder") && stderr.contains("mv -- "),
        "Linux legacy fallback must tell user how to move state: {stderr}"
    );
    let has_journal = std::fs::read_dir(&legacy)
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().ends_with(".journal"));
    assert!(
        has_journal,
        "journal should be written into kept legacy folder"
    );
    assert!(
        !home.join(".local/state/etudes").exists(),
        "new XDG folder must not be created while legacy folder is kept"
    );
}

#[test]
fn linux_help_verify_and_plan_output_contain_no_macos_assumptions() {
    let (base, _cleanup) = scratch("wording");
    let work = base.join("work");
    std::fs::create_dir_all(&work).unwrap();
    for i in 1..=3 {
        std::fs::write(work.join(format!("doc{i}.pdf")), b"x").unwrap();
    }

    let plan = keyed_tool(env!("CARGO_BIN_EXE_sweep"))
        .env("SWEEP_GRACE_SECS", "0")
        .arg(&work)
        .output()
        .unwrap();
    assert!(plan.status.success());
    let plan_out = String::from_utf8_lossy(&plan.stdout);
    assert!(
        plan_out.contains("filesystem metadata"),
        "Linux plan header should say filesystem metadata: {plan_out}"
    );
    assert!(
        !plan_out.contains("Finder"),
        "Linux plan output must not mention Finder: {plan_out}"
    );

    let verify = keyed_tool(env!("CARGO_BIN_EXE_sweep"))
        .arg("verify")
        .output()
        .unwrap();
    assert!(verify.status.success());
    let verify_out = String::from_utf8_lossy(&verify.stdout);
    assert!(
        verify_out.contains("journal.key") && verify_out.contains("readable only by you"),
        "Linux verify should describe journal.key: {verify_out}"
    );
    assert!(
        !verify_out.contains("keychain"),
        "Linux verify must not claim keychain encryption: {verify_out}"
    );

    let lesson = keyed_tool(env!("CARGO_BIN_EXE_sweep"))
        .args(["lesson", "1"])
        .output()
        .unwrap();
    assert!(lesson.status.success());
    let lesson_out = String::from_utf8_lossy(&lesson.stdout);
    assert!(
        lesson_out.contains("file manager") && !lesson_out.contains("Finder"),
        "Linux lesson 1 should say file manager, not Finder: {lesson_out}"
    );
}

#[test]
fn linux_refuses_include_tagged_consistently_with_scheme_tags() {
    let (base, _cleanup) = scratch("include-tagged");
    let work = base.join("work");
    std::fs::create_dir_all(&work).unwrap();
    for i in 1..=3 {
        std::fs::write(work.join(format!("doc{i}.pdf")), b"x").unwrap();
    }

    for argv in [
        vec![
            work.to_string_lossy().into_owned(),
            "--include-tagged".into(),
            "--json".into(),
        ],
        vec![
            "apply".into(),
            work.to_string_lossy().into_owned(),
            "--include-tagged".into(),
            "--yes".into(),
            "--json".into(),
        ],
        vec![
            "review".into(),
            work.to_string_lossy().into_owned(),
            "--include-tagged".into(),
        ],
    ] {
        let out = keyed_tool(env!("CARGO_BIN_EXE_sweep"))
            .env("SWEEP_GRACE_SECS", "0")
            .args(&argv)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for {argv:?}: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("Finder tags exist only on macOS"),
            "expected clear macOS-only refusal for {argv:?}: {stderr}"
        );
    }

    // Nothing was moved by apply --include-tagged --yes.
    for i in 1..=3 {
        assert!(work.join(format!("doc{i}.pdf")).exists());
    }
}

#[test]
fn linux_allows_library_folder_refuses_trash_and_holds_iwork_packages() {
    let (base, _cleanup) = scratch("trash-and-iwork");
    let home = base.join("home");
    let xdg_data = base.join("xdg-data");

    // 1. A user folder named `Library` is allowed on Linux.
    let library = home.join("Library");
    std::fs::create_dir_all(&library).unwrap();
    for i in 1..=3 {
        std::fs::write(library.join(format!("paper{i}.pdf")), b"x").unwrap();
    }
    let lib_plan = keyed_tool(env!("CARGO_BIN_EXE_sweep"))
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &xdg_data)
        .env("SWEEP_GRACE_SECS", "0")
        .arg(&library)
        .output()
        .unwrap();
    assert!(
        lib_plan.status.success(),
        "Library folder should be sweepable on Linux: {}",
        String::from_utf8_lossy(&lib_plan.stderr)
    );

    // 2. Freedesktop Trash directories refuse.
    let xdg_trash = xdg_data.join("Trash");
    let default_trash = home.join(".local/share/Trash");
    let vol_trash_uid = base.join("vol/.Trash-1000");
    let vol_trash_sub = base.join("vol/.Trash/1000");
    for t in [&xdg_trash, &default_trash, &vol_trash_uid, &vol_trash_sub] {
        std::fs::create_dir_all(t).unwrap();
        std::fs::write(t.join("a.pdf"), b"x").unwrap();
        let res = keyed_tool(env!("CARGO_BIN_EXE_sweep"))
            .env("HOME", &home)
            .env("XDG_DATA_HOME", &xdg_data)
            .env("SWEEP_GRACE_SECS", "0")
            .arg(t)
            .output()
            .unwrap();
        assert_eq!(
            res.status.code(),
            Some(2),
            "Trash {} must be refused: stdout={} stderr={}",
            t.display(),
            String::from_utf8_lossy(&res.stdout),
            String::from_utf8_lossy(&res.stderr)
        );
    }

    // 3. iWork directory packages stay whole while `.key` regular file stays a credential.
    let docs = base.join("docs");
    for dir in ["Report.pages", "Budget.numbers", "Deck.key"] {
        let p = docs.join(dir);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("index.xml"), b"xml").unwrap();
    }
    std::fs::write(docs.join("server.key"), b"key").unwrap();
    for i in 1..=3 {
        std::fs::write(docs.join(format!("note{i}.pdf")), b"pdf").unwrap();
    }
    let out = keyed_tool(env!("CARGO_BIN_EXE_sweep"))
        .env("SWEEP_GRACE_SECS", "0")
        .arg(&docs)
        .args(["--depth", "2"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "sweep failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("3 folders were left alone because each is a single-item package"),
        "expected 3 iWork packages held whole: {stdout}"
    );
    assert!(
        stdout.contains("1 file looks like a personal record and was not touched"),
        "expected server.key regular file held as personal credential: {stdout}"
    );
}
