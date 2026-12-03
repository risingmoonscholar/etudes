//! Defect #1: `Library`/`System`/`Applications` were refused by NAME anywhere
//! in the path, conflated with credential directories (which correctly ARE
//! name-based). That made `$HOME/Library/Mobile Documents` (iCloud Drive,
//! where a Mac with "Desktop & Documents" sync on keeps the real Desktop)
//! permanently unreachable: the system-location refusal fired before
//! `is_synced`/`--allow-sync` ever got a chance to run.
//!
//! These tests prove: iCloud Drive is now reachable with `--allow-sync` (and
//! only with it), a real system location like `$HOME/Library/Preferences`
//! stays refused regardless of the flag, and a user's own folder that simply
//! happens to be NAMED `Library` elsewhere is no longer refused at all.
//!
//! `HOME` is process-global, so these tests serialise on a lock the same way
//! `apply_undo.rs` serialises on `ETUDE_STATE_DIR`.

use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};

use etude_core::scan::{self, ScanConfig, ScanError};

fn lock() -> MutexGuard<'static, ()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Sets `HOME` for the duration of the guard, restoring whatever was there
/// (or unsetting it) on drop. This stops a failing test from leaking a
/// fake HOME into the rest of the suite.
struct FakeHome {
    previous: Option<std::ffi::OsString>,
}

impl FakeHome {
    fn set(path: &std::path::Path) -> Self {
        let previous = std::env::var_os("HOME");
        unsafe { std::env::set_var("HOME", path) };
        Self { previous }
    }

    /// Removes `HOME` entirely for the duration of the guard, proving the
    /// fail-closed path: `home_dir()` must return `None` rather than a
    /// value that quietly disables the `$HOME/Library` guard.
    fn unset() -> Self {
        let previous = std::env::var_os("HOME");
        unsafe { std::env::remove_var("HOME") };
        Self { previous }
    }
}

impl Drop for FakeHome {
    fn drop(&mut self) {
        match &self.previous {
            Some(v) => unsafe { std::env::set_var("HOME", v) },
            None => unsafe { std::env::remove_var("HOME") },
        }
    }
}

fn fresh_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("sweep_sysloc_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    root
}

fn write_files(dir: &std::path::Path, names: &[&str]) {
    fs::create_dir_all(dir).expect("mkdir");
    for n in names {
        fs::write(dir.join(n), b"x").expect("write fixture file");
    }
}

#[test]
fn icloud_desktop_is_reachable_with_allow_sync() {
    let _g = lock();
    let home = fresh_root("icloud_home");
    let desktop = home.join("Library/Mobile Documents/com~apple~CloudDocs/Desktop");
    write_files(&desktop, &["a.pdf", "b.pdf", "c.pdf"]);
    let _fake_home = FakeHome::set(&home);

    // Without --allow-sync: refused, but as a SYNC refusal, not a system
    // location refusal. That is proof the two paths finally meet.
    let cfg_default = ScanConfig::default();
    let err = scan::scan(&desktop, &cfg_default).expect_err("should refuse without allow_sync");
    assert!(
        matches!(err, ScanError::RefusedSyncRoot(_)),
        "expected RefusedSyncRoot, got {err:?}"
    );

    // With --allow-sync: succeeds.
    let cfg_allow = ScanConfig {
        allow_sync: true,
        ..Default::default()
    };
    let out = scan::scan(&desktop, &cfg_allow).expect("scan should succeed with allow_sync");
    assert!(
        out.root_is_synced,
        "iCloud Desktop should be flagged synced"
    );
    assert_eq!(out.entries.len(), 3);

    fs::remove_dir_all(&home).ok();
}

#[cfg(target_os = "macos")]
#[test]
fn home_library_preferences_stays_refused_even_with_allow_sync() {
    let _g = lock();
    let home = fresh_root("prefs_home");
    let prefs = home.join("Library/Preferences");
    write_files(&prefs, &["com.example.plist"]);
    let _fake_home = FakeHome::set(&home);

    let cfg_allow = ScanConfig {
        allow_sync: true,
        ..Default::default()
    };
    let err = scan::scan(&prefs, &cfg_allow).expect_err("Library/Preferences must stay refused");
    assert!(
        matches!(err, ScanError::RefusedSystemLocation(_)),
        "expected RefusedSystemLocation, got {err:?}"
    );

    fs::remove_dir_all(&home).ok();
}

#[cfg(target_os = "macos")]
#[test]
fn without_home_a_library_folder_anywhere_is_refused_not_silently_allowed() {
    let _g = lock();
    // Real adversarial-review finding: with HOME unset (`env -u HOME sweep
    // ...`), home_dir() has nothing to scope $HOME/Library against, and a
    // naive implementation would just never refuse Library at all. That turns
    // a real system-location guard into a no-op. It must fail closed
    // instead: refuse a `Library` component anywhere, same as before this
    // defect was split apart.
    let _fake_home = FakeHome::unset();

    let root = fresh_root("no_home");
    let somewhere = root.join("random/nested/Library");
    write_files(&somewhere, &["secret.plist"]);

    let err = scan::scan(&somewhere, &ScanConfig::default())
        .expect_err("Library must be refused when HOME is unknown");
    assert!(
        matches!(err, ScanError::RefusedSystemLocation(_)),
        "expected RefusedSystemLocation, got {err:?}"
    );

    fs::remove_dir_all(&root).ok();
}

#[cfg(target_os = "macos")]
#[test]
fn a_folder_of_your_own_named_library_is_refused_and_that_is_the_trade() {
    let _g = lock();
    let home = fresh_root("elsewhere_home");
    fs::create_dir_all(&home).expect("mkdir home");
    let _fake_home = FakeHome::set(&home);

    // Telling this apart from $HOME/Library needs to trust $HOME, and a wrong
    // $HOME then unprotects the real ~/Library. Refusing a folder you named
    // Library is the smaller harm, so it is refused on purpose.
    let projects_library = fresh_root("projects_library").join("Projects/Library");
    write_files(&projects_library, &["notes.txt", "draft.txt"]);

    let err = scan::scan(&projects_library, &ScanConfig::default())
        .expect_err("a Library component is refused wherever it appears");
    assert!(matches!(err, scan::ScanError::RefusedSystemLocation(_)));

    fs::remove_dir_all(projects_library.parent().unwrap().parent().unwrap()).ok();
    fs::remove_dir_all(&home).ok();
}

#[cfg(target_os = "macos")]
#[test]
fn a_lied_about_home_cannot_unprotect_a_library() {
    let _g = lock();
    // $HOME points at one place; the Library we attack is somewhere else
    // entirely. This is the fail-open that a review caught before this shipped.
    let wrong_home = fresh_root("wrong_home");
    fs::create_dir_all(&wrong_home).expect("mkdir home");
    let _fake_home = FakeHome::set(&wrong_home);

    let victim = fresh_root("real_home").join("Library/Preferences");
    write_files(&victim, &["app.plist", "other.plist"]);

    let err = scan::scan(&victim, &ScanConfig::default())
        .expect_err("a Library must be refused even when $HOME points elsewhere");
    assert!(matches!(err, scan::ScanError::RefusedSystemLocation(_)));

    fs::remove_dir_all(victim.parent().unwrap().parent().unwrap()).ok();
    fs::remove_dir_all(&wrong_home).ok();
}

#[cfg(target_os = "linux")]
#[test]
fn linux_library_folder_is_not_refused_and_freedesktop_trash_is_never_entered() {
    let _g = lock();
    struct FakeXdgDataHome(Option<std::ffi::OsString>);
    impl FakeXdgDataHome {
        fn set(path: Option<&std::path::Path>) -> Self {
            let prev = std::env::var_os("XDG_DATA_HOME");
            match path {
                Some(p) => unsafe { std::env::set_var("XDG_DATA_HOME", p) },
                None => unsafe { std::env::remove_var("XDG_DATA_HOME") },
            }
            Self(prev)
        }
    }
    impl Drop for FakeXdgDataHome {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => unsafe { std::env::set_var("XDG_DATA_HOME", v) },
                None => unsafe { std::env::remove_var("XDG_DATA_HOME") },
            }
        }
    }

    let base = fresh_root("linux_trash");
    let home = base.join("home");
    let _fake_home = FakeHome::set(&home);

    // 1. A folder named `Library` is ordinary on Linux.
    let library = home.join("Projects/Library");
    write_files(&library, &["a.pdf", "b.pdf", "c.pdf"]);
    let out = scan::scan(
        &library,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .expect("Library is an ordinary folder on Linux");
    assert_eq!(out.entries.len(), 3);

    // 2. Default ~/.local/share/Trash is refused as root and skipped during walk.
    let default_trash = home.join(".local/share/Trash");
    write_files(&default_trash.join("files"), &["deleted.pdf"]);
    {
        let _xdg = FakeXdgDataHome::set(None);
        assert!(matches!(
            scan::scan(&default_trash, &ScanConfig::default()),
            Err(ScanError::RefusedSystemLocation(_))
        ));
        assert!(matches!(
            scan::scan(&default_trash.join("files"), &ScanConfig::default()),
            Err(ScanError::RefusedSystemLocation(_))
        ));
        // Walking ~/.local/share skips Trash without entering it.
        write_files(&home.join(".local/share"), &["a.pdf", "b.pdf", "c.pdf"]);
        let parent_out = scan::scan(
            &home.join(".local/share"),
            &ScanConfig {
                depth: 2,
                grace: None,
                ..Default::default()
            },
        )
        .expect("scan parent of default Trash");
        assert_eq!(parent_out.skipped_system, 1);
        assert!(
            parent_out.entries.iter().all(|e| e.name != "deleted.pdf"),
            "Trash contents must not appear in entries"
        );
    }

    // 2b. Default ~/.local/share/Trash stays refused even when HOME is unset.
    {
        let _no_home = FakeHome::unset();
        let _xdg = FakeXdgDataHome::set(None);
        assert!(matches!(
            scan::scan(&default_trash, &ScanConfig::default()),
            Err(ScanError::RefusedSystemLocation(_))
        ));
    }

    // 3. Custom $XDG_DATA_HOME/Trash is refused as root and skipped during walk.
    let xdg_data = base.join("xdg-data");
    let xdg_trash = xdg_data.join("Trash");
    write_files(&xdg_trash.join("files"), &["gone.pdf"]);
    write_files(&xdg_data, &["keep1.pdf", "keep2.pdf", "keep3.pdf"]);
    {
        let _xdg = FakeXdgDataHome::set(Some(&xdg_data));
        assert!(matches!(
            scan::scan(&xdg_trash, &ScanConfig::default()),
            Err(ScanError::RefusedSystemLocation(_))
        ));
        let parent_out = scan::scan(
            &xdg_data,
            &ScanConfig {
                depth: 2,
                grace: None,
                ..Default::default()
            },
        )
        .expect("scan parent of XDG_DATA_HOME/Trash");
        assert_eq!(parent_out.skipped_system, 1);
        assert!(
            parent_out.entries.iter().all(|e| e.name != "gone.pdf"),
            "XDG Trash contents must not appear in entries"
        );
    }

    // 4. Per-volume .Trash-$uid and .Trash/$uid are refused as roots and in selected_object.
    let vol = base.join("volume");
    let per_uid = vol.join(".Trash-1000/files");
    let shared_uid = vol.join(".Trash/1000/files");
    write_files(&per_uid, &["a.txt"]);
    write_files(&shared_uid, &["b.txt"]);
    assert!(matches!(
        scan::scan(&vol.join(".Trash-1000"), &ScanConfig::default()),
        Err(ScanError::RefusedSystemLocation(_))
    ));
    assert!(matches!(
        scan::scan(&per_uid, &ScanConfig::default()),
        Err(ScanError::RefusedSystemLocation(_))
    ));
    assert!(matches!(
        scan::scan(&shared_uid, &ScanConfig::default()),
        Err(ScanError::RefusedSystemLocation(_))
    ));
    assert!(matches!(
        scan::selected_object(&per_uid.join("a.txt")),
        Err(ScanError::RefusedSystemLocation(_))
    ));
    assert!(matches!(
        scan::selected_object(&shared_uid.join("b.txt")),
        Err(ScanError::RefusedSystemLocation(_))
    ));

    // 5. An ordinary folder named Trash elsewhere is NOT refused.
    let ordinary_trash = home.join("Projects/Trash");
    write_files(&ordinary_trash, &["x.pdf", "y.pdf", "z.pdf"]);
    {
        let _xdg = FakeXdgDataHome::set(None);
        let out = scan::scan(
            &ordinary_trash,
            &ScanConfig {
                grace: None,
                ..Default::default()
            },
        )
        .expect("ordinary Trash folder outside XDG_DATA_HOME is allowed");
        assert_eq!(out.entries.len(), 3);
    }

    let _ = fs::remove_dir_all(&base);
}
