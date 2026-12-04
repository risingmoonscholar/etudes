use etude_core::{
    apply::{self, ApplyError},
    plan::{self, BindingContext, BoundPlan},
    scan::{self, ScanConfig},
};
use std::path::PathBuf;

/// Removes a state folder this test made, when the test ends, pass or fail.
struct StateDir(PathBuf);
impl Drop for StateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "etudes-bound-{}-{}-{sequence}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        for i in 0..4 {
            std::fs::write(
                root.join(format!("Screenshot 2026-01-01 at 10.0{i}.png")),
                b"synthetic payload",
            )
            .unwrap();
        }
        Self(root)
    }
    fn context() -> BindingContext {
        BindingContext::new("test", "1.0", "scheme-v1", "metadata-contract-v1")
    }
    fn plan(&self) -> BoundPlan {
        let out = scan::scan(
            &self.0,
            &ScanConfig {
                grace: None,
                ..Default::default()
            },
        )
        .unwrap();
        let mut proposal = plan::build(&out);
        for group in &mut proposal.groups {
            group.accepted = true;
        }
        BoundPlan::from_plan(proposal, Self::context()).unwrap()
    }
    fn export_path(&self) -> PathBuf {
        self.0.with_extension("plan")
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
        let _ = std::fs::remove_file(self.export_path());
    }
}

#[test]
fn altered_tree_cannot_apply_against_exported_original_plan() {
    for change in ["add", "replace", "edit", "marker"] {
        let fixture = Fixture::new();
        let bound = fixture.plan();
        let file = fixture.export_path();
        bound.export(&file).unwrap();
        let replay = BoundPlan::load(&file, bound.digest()).unwrap();
        let source = replay.groups[0].members[0].clone();
        match change {
            "add" => std::fs::write(fixture.0.join("new.txt"), b"new").unwrap(),
            "replace" => {
                std::fs::remove_file(&source).unwrap();
                std::fs::write(&source, b"replacement").unwrap();
            }
            "edit" => std::fs::write(&source, b"changed bytes").unwrap(),
            _ => std::fs::write(fixture.0.join("Cargo.toml"), b"[package]").unwrap(),
        }
        let before = std::fs::read_dir(&fixture.0).unwrap().count();
        let metadata = std::fs::metadata(&fixture.0).unwrap();
        let err = apply::apply(&replay, &Fixture::context(), None, None).unwrap_err();
        assert!(matches!(err, ApplyError::StalePlan(_)), "{change}: {err}");
        assert!(err.to_string().contains("replan required"));
        assert_eq!(std::fs::read_dir(&fixture.0).unwrap().count(), before);
        assert_eq!(
            std::fs::metadata(&fixture.0).unwrap().modified().unwrap(),
            metadata.modified().unwrap(),
            "case-fold probe must not run"
        );
        assert!(source.exists());
    }
}

#[test]
fn root_replacement_refuses_before_any_new_destination() {
    let fixture = Fixture::new();
    let bound = fixture.plan();
    let moved = fixture.0.with_extension("old");
    std::fs::rename(&fixture.0, &moved).unwrap();
    std::fs::create_dir(&fixture.0).unwrap();
    let err = apply::apply(&bound, &Fixture::context(), None, None).unwrap_err();
    assert!(matches!(err, ApplyError::StalePlan(_)));
    assert_eq!(std::fs::read_dir(&fixture.0).unwrap().count(), 0);
    std::fs::remove_dir_all(moved).unwrap();
}

#[test]
fn every_context_component_is_independently_required() {
    let fixture = Fixture::new();
    let bound = fixture.plan();
    for field in 0..4 {
        let mut expected = Fixture::context();
        match field {
            0 => expected.tool = "other".into(),
            1 => expected.tool_version = "2.0".into(),
            2 => expected.profile = "scheme-v2".into(),
            _ => expected.observation_contract = "metadata-contract-v2".into(),
        }
        assert!(matches!(
            apply::apply(&bound, &expected, None, None),
            Err(ApplyError::StalePlan(_))
        ));
    }
}

#[test]
fn acceptance_and_rename_keep_the_original_observations() {
    let fixture = Fixture::new();
    let mut bound = fixture.plan();
    let first = bound.digest().to_string();
    bound.groups[0].name = "Chosen".into();
    bound.finalize_choices().unwrap();
    assert_ne!(first, bound.digest());
    let source = bound.groups[0].members[0].clone();
    std::fs::write(&source, b"changed").unwrap();
    bound.groups[0].name = "Another".into();
    assert!(bound.finalize_choices().is_err());
    assert!(matches!(
        apply::apply(&bound, &Fixture::context(), None, None),
        Err(ApplyError::StalePlan(_))
    ));
}

#[test]
fn byte_tampering_and_wrong_digest_refuse_without_recapture() {
    let fixture = Fixture::new();
    let bound = fixture.plan();
    let path = fixture.export_path();
    bound.export(&path).unwrap();
    assert!(BoundPlan::load(&path, &"0".repeat(64)).is_err());
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[20] ^= 1;
    std::fs::write(&path, bytes).unwrap();
    assert!(BoundPlan::load(&path, bound.digest()).is_err());
}

#[test]
fn read_only_proposal_has_no_mutating_binding_constructor() {
    let proposal = plan::Plan::display_only(PathBuf::from("/fixture"), Vec::new());
    assert!(BoundPlan::from_plan(proposal, Fixture::context()).is_err());
}

#[test]
fn exports_commit_held_names_and_enforce_private_creation() {
    let fixture = Fixture::new();
    let hidden_name = "2024-1099-INT.pdf";
    std::fs::write(fixture.0.join(hidden_name), b"synthetic sensitive fixture").unwrap();
    let bound = fixture.plan();
    let path = fixture.export_path();
    bound.export(&path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert!(
        !bytes
            .windows(hidden_name.len())
            .any(|part| part == hidden_name.as_bytes())
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(bound.export(&path).is_err());
    assert!(bound.export(&fixture.0.join("inside.plan")).is_err());
    let loaded = BoundPlan::load(&path, bound.digest()).unwrap();
    loaded.validate(&Fixture::context()).unwrap();
}

#[test]
fn unchanged_import_applies_exact_selected_members() {
    let fixture = Fixture::new();
    let bound = fixture.plan();
    let members = bound.groups[0].members.clone();
    let destination = bound.groups[0].name.clone();
    let file = fixture.export_path();
    bound.export(&file).unwrap();
    let replay = BoundPlan::load(&file, bound.digest()).unwrap();
    let report = apply::apply(&replay, &Fixture::context(), None, None).unwrap();
    assert_eq!(report.moved, members.len());
    for source in members {
        assert!(!source.exists());
        assert!(
            fixture
                .0
                .join(&destination)
                .join(source.file_name().unwrap())
                .exists()
        );
    }
}

#[test]
fn immediate_apply_keeps_open_inode_while_exported_replay_remains_strict() {
    let fixture = Fixture::new();
    let out = scan::scan_for_live_apply(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let source = bound.groups[0].members[0].clone();
    let mut writer = std::fs::OpenOptions::new()
        .append(true)
        .open(&source)
        .unwrap();
    use std::io::Write;
    writer.write_all(b" appended while open").unwrap();
    assert!(bound.export(&fixture.export_path()).is_err());
    let destination = fixture
        .0
        .join(&bound.groups[0].name)
        .join(source.file_name().unwrap());
    apply::apply(&bound, &Fixture::context(), None, None).unwrap();
    writer.write_all(b" after move").unwrap();
    assert_eq!(
        std::fs::read(destination).unwrap(),
        b"synthetic payload appended while open after move"
    );
}

#[test]
fn immediate_apply_still_refuses_replaced_sources_and_new_markers() {
    for marker in [false, true] {
        let fixture = Fixture::new();
        let out = scan::scan_for_live_apply(
            &fixture.0,
            &ScanConfig {
                grace: None,
                ..Default::default()
            },
        )
        .unwrap();
        let mut proposal = plan::build(&out);
        for group in &mut proposal.groups {
            group.accepted = true;
        }
        let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
        if marker {
            std::fs::write(fixture.0.join("Cargo.toml"), b"synthetic marker").unwrap();
        } else {
            let source = &bound.groups[0].members[0];
            std::fs::rename(source, fixture.0.with_extension("saved")).unwrap();
            std::fs::write(source, b"replacement").unwrap();
            std::fs::remove_file(fixture.0.with_extension("saved")).unwrap();
        }
        assert!(matches!(
            apply::apply(&bound, &Fixture::context(), None, None),
            Err(ApplyError::StalePlan(_))
        ));
        assert!(!fixture.0.join(&bound.groups[0].name).exists());
    }
}

struct ForgedFixture {
    base: PathBuf,
    root: PathBuf,
}
impl ForgedFixture {
    fn new() -> Self {
        let out = std::process::Command::new("mktemp")
            .arg("-d")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success());
        let base = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
        let root = base.join("root");
        std::fs::create_dir(&root).unwrap();
        Self { base, root }
    }
    fn plan(&self, name: &str, tags: bool) -> BoundPlan {
        let out = scan::scan(
            &self.root,
            &ScanConfig {
                grace: None,
                ..Default::default()
            },
        )
        .unwrap();
        let mut proposal = plan::Plan::with_groups(
            &out,
            vec![plan::Group {
                name: "Filed".into(),
                signal: if tags {
                    plan::Signal::Tagged {
                        ext: "pdf".into(),
                        new: true,
                        entry: "Filed".into(),
                    }
                } else {
                    plan::Signal::Collected { count: 2 }
                },
                members: vec![self.root.join("ordinary.pdf"), self.root.join(name)],
                accepted: true,
            }],
        );
        proposal.adds_tags = tags;
        BoundPlan::from_plan(proposal, Fixture::context()).unwrap()
    }
}
impl Drop for ForgedFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

#[test]
fn forged_personal_member_refuses_before_any_move() {
    let fixture = ForgedFixture::new();
    for name in ["ordinary.pdf", "passport.pdf"] {
        std::fs::write(fixture.root.join(name), b"synthetic payload").unwrap();
    }
    let bound = fixture.plan("passport.pdf", false);
    let file = fixture.base.join("forged.plan");
    bound.export(&file).unwrap();
    let loaded = BoundPlan::load(&file, bound.digest()).unwrap();
    let result = apply::apply(&loaded, &Fixture::context(), None, None);
    assert!(
        matches!(result, Err(ApplyError::StalePlan(_))),
        "forged member moved: {result:?}"
    );
    assert!(!fixture.root.join("Filed").exists());
    for name in ["ordinary.pdf", "passport.pdf"] {
        assert_eq!(
            std::fs::read(fixture.root.join(name)).unwrap(),
            b"synthetic payload"
        );
    }
}

#[test]
fn forged_held_members_refuse_before_any_move() {
    for name in [
        ".hidden.pdf",
        "movie.part",
        "work.blend",
        "opaque.app",
        "project",
        "link.pdf",
    ] {
        let fixture = ForgedFixture::new();
        std::fs::write(fixture.root.join("ordinary.pdf"), b"ordinary payload").unwrap();
        let source = fixture.root.join(name);
        match name {
            "opaque.app" | "project" => {
                std::fs::create_dir(&source).unwrap();
                if name == "project" {
                    std::fs::write(source.join("Cargo.toml"), b"synthetic marker").unwrap();
                }
            }
            "link.pdf" => {
                #[cfg(unix)]
                std::os::unix::fs::symlink(fixture.root.join("ordinary.pdf"), &source).unwrap();
            }
            _ => std::fs::write(&source, b"held payload").unwrap(),
        }
        let bound = fixture.plan(name, false);
        let result = apply::apply(&bound, &Fixture::context(), None, None);
        assert!(
            matches!(result, Err(ApplyError::StalePlan(_))),
            "{name}: {result:?}"
        );
        assert!(!fixture.root.join("Filed").exists());
        assert!(std::fs::symlink_metadata(source).is_ok());
        assert_eq!(
            std::fs::read(fixture.root.join("ordinary.pdf")).unwrap(),
            b"ordinary payload"
        );
    }
}

struct TagSeal;
impl etude_core::journal::Sealer for TagSeal {
    fn seal(&self, bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
        Ok(bytes.iter().map(|byte| byte ^ 0x5a).collect())
    }
    fn open(&self, bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
        self.seal(bytes)
    }
}

fn invalid_tag_refuses(entry: &str) {
    let fixture = ForgedFixture::new();
    for name in ["ordinary.pdf", "second.pdf"] {
        std::fs::write(fixture.root.join(name), b"synthetic payload").unwrap();
    }
    let mut bound = fixture.plan("second.pdf", true);
    if let plan::Signal::Tagged { entry: tag, .. } = &mut bound.plan.groups[0].signal {
        *tag = entry.into();
    }
    bound.finalize_choices().unwrap();
    let file = fixture.base.join("forged.plan");
    bound.export(&file).unwrap();
    let result = BoundPlan::load(&file, bound.digest());
    if let Ok(loaded) = &result {
        // Keep the refusal check observable through execution as well as load.
        let previous = std::env::var_os("ETUDE_STATE_DIR");
        unsafe {
            std::env::set_var("ETUDE_STATE_DIR", fixture.base.join("state"));
        }
        let applied = apply::apply(loaded, &Fixture::context(), Some(&TagSeal), None);
        unsafe {
            if let Some(previous) = previous {
                std::env::set_var("ETUDE_STATE_DIR", previous);
            } else {
                std::env::remove_var("ETUDE_STATE_DIR");
            }
        }
        assert!(
            applied.is_err(),
            "invalid tag entry {entry:?} was written: {applied:?}"
        );
    }
    assert!(result.is_err(), "invalid tag entry loaded: {entry:?}");
    for source in &bound.plan.groups[0].members {
        assert_eq!(std::fs::read(source).unwrap(), b"synthetic payload");
        #[cfg(target_os = "macos")]
        assert_eq!(etude_core::tags::read(source).unwrap(), None);
    }
}

#[test]
fn forged_invalid_tag_name_refuses_on_load() {
    invalid_tag_refuses("bad/name");
}
#[test]
fn forged_control_tag_name_refuses_on_load() {
    invalid_tag_refuses("bad\u{7}name");
}
#[test]
fn forged_colour_suffix_refuses_on_load() {
    invalid_tag_refuses("Filed\n6\nextra");
}

#[test]
fn move_time_classification_refuses_a_source_swapped_to_a_link() {
    let fixture = ForgedFixture::new();
    for name in ["ordinary.pdf", "second.pdf"] {
        std::fs::write(fixture.root.join(name), b"synthetic payload").unwrap();
    }
    let bound = fixture.plan("second.pdf", false);
    let mut swap = |_: usize, path: &std::path::Path| {
        std::fs::rename(path, fixture.base.join("saved.pdf")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(fixture.root.join("second.pdf"), path).unwrap();
    };
    let result = apply::apply_with_faults_for_tests(
        &bound,
        "sweep",
        None,
        apply::ApplyFaults {
            before_rename: Some(&mut swap),
            ..Default::default()
        },
    );
    assert!(
        matches!(
            result,
            Err(apply::ApplyFailure {
                error: ApplyError::StalePlan(_),
                ..
            })
        ),
        "{result:?}"
    );
    assert_eq!(
        std::fs::read(fixture.base.join("saved.pdf")).unwrap(),
        b"synthetic payload"
    );
    assert_eq!(
        std::fs::read(fixture.root.join("second.pdf")).unwrap(),
        b"synthetic payload"
    );
    assert!(!fixture.root.join("Filed/ordinary.pdf").exists());
}

/// `ETUDE_STATE_DIR` is process-global: the sealed tests here take turns.
fn state_lock() -> std::sync::MutexGuard<'static, ()> {
    static L: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    L.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Not a cipher: it proves the journal plumbing, as the apply tests do.
struct TestSeal;
impl etude_core::journal::Sealer for TestSeal {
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

/// A member that stops being eligible after another member has moved is not
/// a refusal: a refusal changes nothing. The apply stops as incomplete, the
/// journal keeps the move that happened, and undo reverses it.
#[cfg(unix)]
#[test]
fn move_time_classification_after_a_move_stops_the_apply_as_incomplete() {
    let _guard = state_lock();
    let fixture = ForgedFixture::new();
    let state = fixture.base.join("state");
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    for name in ["ordinary.pdf", "second.pdf"] {
        std::fs::write(fixture.root.join(name), b"synthetic payload").unwrap();
    }
    let bound = fixture.plan("second.pdf", false);
    let mut swap = |index: usize, path: &std::path::Path| {
        if index == 1 {
            std::fs::rename(path, fixture.base.join("saved.pdf")).unwrap();
            std::os::unix::fs::symlink(fixture.base.join("saved.pdf"), path).unwrap();
        }
    };
    let result = apply::apply_with_faults_for_tests(
        &bound,
        "sweep",
        Some(&TestSeal),
        apply::ApplyFaults {
            before_rename: Some(&mut swap),
            ..Default::default()
        },
    );
    let failure = result.expect_err("the apply must stop");
    assert!(
        !matches!(failure.error, ApplyError::StalePlan(_)),
        "a stop after a move reported as a refusal: {:?}",
        failure.error
    );
    assert!(
        matches!(failure.error, ApplyError::Io(_)),
        "{:?}",
        failure.error
    );
    let id = failure.durable_journal_id.expect("the journal was durable");
    assert!(fixture.root.join("Filed/ordinary.pdf").is_file());
    assert!(!fixture.root.join("Filed/second.pdf").exists());
    let mut journal = etude_core::journal::Journal::load_sealed("sweep", &id, &TestSeal).unwrap();
    assert_eq!(
        journal.summary().state,
        etude_core::journal::JournalState::Interrupted
    );
    assert!(apply::has_undo_work(&journal, &TestSeal));
    let undo = apply::undo(&mut journal, &TestSeal);
    assert_eq!(undo.restored, 1, "{:?}", undo.error);
    assert_eq!(
        std::fs::read(fixture.root.join("ordinary.pdf")).unwrap(),
        b"synthetic payload"
    );
    assert!(!fixture.root.join("Filed/ordinary.pdf").exists());
    assert!(!apply::has_undo_work(&journal, &TestSeal));
}

/// The same swap before the first move is still a refusal, and the record it
/// leaves is a refusal's: no entries, nothing to undo.
#[cfg(unix)]
#[test]
fn move_time_classification_before_any_move_leaves_a_refused_record() {
    let _guard = state_lock();
    let fixture = ForgedFixture::new();
    let state = fixture.base.join("state");
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    for name in ["ordinary.pdf", "second.pdf"] {
        std::fs::write(fixture.root.join(name), b"synthetic payload").unwrap();
    }
    let bound = fixture.plan("second.pdf", false);
    let mut swap = |index: usize, path: &std::path::Path| {
        if index == 0 {
            std::fs::rename(path, fixture.base.join("saved.pdf")).unwrap();
            std::os::unix::fs::symlink(fixture.base.join("saved.pdf"), path).unwrap();
        }
    };
    let failure = apply::apply_with_faults_for_tests(
        &bound,
        "sweep",
        Some(&TestSeal),
        apply::ApplyFaults {
            before_rename: Some(&mut swap),
            ..Default::default()
        },
    )
    .expect_err("the apply must refuse");
    assert!(
        matches!(failure.error, ApplyError::StalePlan(_)),
        "{:?}",
        failure.error
    );
    assert!(
        !fixture.root.join("Filed").exists()
            || std::fs::read_dir(fixture.root.join("Filed"))
                .unwrap()
                .count()
                == 0
    );
    let id = failure.durable_journal_id.expect("the record was durable");
    let journal = etude_core::journal::Journal::load_sealed("sweep", &id, &TestSeal).unwrap();
    assert_eq!(
        journal.summary().state,
        etude_core::journal::JournalState::Refused
    );
    assert!(!apply::has_undo_work(&journal, &TestSeal));
}

/// Plan a live apply, let `contender` change the folder after the plan check
/// and before the journal exists, and return how the apply ended.
#[cfg(unix)]
fn beaten_after_validate(
    contender: impl Fn(&BoundPlan, &std::path::Path),
) -> (apply::ApplyFailure, usize) {
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let mut hook = |_: usize, root: &std::path::Path| contender(&bound, root);
    let failure = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults {
            after_validate: Some(&mut hook),
            ..Default::default()
        },
    )
    .expect_err("the beaten apply must not succeed");
    let entries = std::fs::read_dir(&fixture.0).unwrap().count();
    (failure, entries)
}

#[cfg(unix)]
fn assert_recorded_conflict(failure: apply::ApplyFailure) {
    assert!(
        matches!(&failure.error, ApplyError::StalePlan(e) if e.to_string().contains("conflict")),
        "{:?}",
        failure.error
    );
    let id = failure.durable_journal_id.expect("the record was durable");
    let journal = etude_core::journal::Journal::load_sealed("test", &id, &TagSeal).unwrap();
    assert_eq!(
        journal.summary().state,
        etude_core::journal::JournalState::Refused
    );
}

#[cfg(unix)]
#[test]
fn source_taken_after_the_plan_check_is_a_recorded_conflict() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-beaten-src-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let (failure, entries) = beaten_after_validate(|bound, root| {
        let source = &bound.groups[0].members[0];
        std::fs::rename(source, root.join("taken.png")).unwrap();
    });
    assert_recorded_conflict(failure);
    assert_eq!(entries, 4, "the loser moved nothing");
}

#[cfg(unix)]
#[test]
fn destination_taken_after_the_plan_check_is_a_recorded_conflict() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-beaten-dst-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let (failure, _) = beaten_after_validate(|bound, root| {
        let destination = root.join(&bound.groups[0].name);
        std::fs::create_dir(&destination).unwrap();
        let name = bound.groups[0].members[0].file_name().unwrap();
        std::fs::write(destination.join(name), b"the winner's copy").unwrap();
    });
    assert_recorded_conflict(failure);
}

/// The contender makes the group folder after this attempt saved its journal.
/// Nothing moved, so that same journal must read refused, with nothing to undo.
#[cfg(unix)]
#[test]
fn group_folder_made_after_the_journal_is_a_recorded_conflict() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-beaten-late-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let mut hook = |_: usize, root: &std::path::Path| {
        let records = etude_core::journal::candidates_unordered(&Fixture::context().tool).unwrap();
        let journal = records[0].load(&Fixture::context().tool, &TagSeal).unwrap();
        let record = std::fs::File::open(journal.path().unwrap()).unwrap();
        assert!(matches!(
            record.try_lock_shared(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        std::fs::create_dir(root.join(&bound.groups[0].name)).unwrap();
    };
    let failure = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults {
            after_journal: Some(&mut hook),
            ..Default::default()
        },
    )
    .expect_err("the beaten apply must not succeed");
    assert_eq!(failure.moved, 0);
    assert!(
        failure.error.to_string().contains("a folder it needed"),
        "{:?}",
        failure.error
    );
    assert_recorded_conflict(failure);
}

/// Run a live apply whose files a contender moves to their own destinations
/// after this attempt saved its journal, the way the winner of two applies of
/// one folder does. `taken` picks which entries the contender moves. With
/// `aside`, it moves them to a name in the root instead, leaving the
/// destinations free.
#[cfg(unix)]
fn beaten_after_journal(taken: impl Fn(usize) -> bool, aside: bool) -> apply::ApplyFailure {
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let mut hook = |_: usize, root: &std::path::Path| {
        let mut index = 0;
        for group in &bound.groups {
            let destination = root.join(&group.name);
            for member in &group.members {
                if taken(index) && aside {
                    std::fs::rename(member, root.join(format!("taken {index}.png"))).unwrap();
                } else if taken(index) {
                    std::fs::create_dir_all(&destination).unwrap();
                    std::fs::rename(member, destination.join(member.file_name().unwrap())).unwrap();
                }
                index += 1;
            }
        }
    };
    apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults {
            after_journal: Some(&mut hook),
            ..Default::default()
        },
    )
    .expect_err("the beaten apply must not succeed")
}

/// The contender moved every file after this attempt saved its journal and
/// before it tried a move. Nothing moved, so the saved journal must read
/// refused: not interrupted, not damaged, and with nothing for undo to do.
#[cfg(unix)]
#[test]
fn files_moved_by_a_contender_after_the_journal_leave_a_refused_record() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-beaten-moved-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let failure = beaten_after_journal(|_| true, false);
    assert_eq!(failure.moved, 0);
    assert!(
        matches!(&failure.error, ApplyError::StalePlan(e) if e.to_string().contains("was moved after the plan")),
        "{:?}",
        failure.error
    );
    let id = failure.durable_journal_id.expect("the record was durable");
    let journal = etude_core::journal::Journal::load_sealed("test", &id, &TagSeal).unwrap();
    assert_eq!(
        journal.summary().state,
        etude_core::journal::JournalState::Refused
    );
    assert_eq!(apply::unrecorded_moves(&journal), 0);
    assert!(!journal.progress_tail_damaged);
    assert!(!apply::has_undo_work(&journal, &TestSeal));
}

/// Two applies of one folder: the winner moves the files after the loser saved
/// its record. Until the loser's record says refused, its entries read planned
/// with their files moved, which is what an interrupted move looks like, and an
/// undo of it would put the winner's files back. So the loser keeps its record
/// locked from its run through that rewrite, and an undo of the record it
/// leaves restores nothing.
#[cfg(unix)]
#[test]
fn a_beaten_apply_holds_its_record_until_it_reads_refused_and_undo_leaves_the_winner_alone() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-beaten-held-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let mut moved_by_winner = Vec::new();
    for group in &bound.groups {
        for member in &group.members {
            let to = fixture
                .0
                .join(&group.name)
                .join(member.file_name().unwrap());
            moved_by_winner.push((member.clone(), to));
        }
    }
    let mut winner = |_: usize, _: &std::path::Path| {
        for (from, to) in &moved_by_winner {
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::rename(from, to).unwrap();
        }
    };
    let mut checked = false;
    let mut still_held = |_: usize, _: &std::path::Path| {
        let records: Vec<_> = std::fs::read_dir(&state)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "journal"))
            .collect();
        assert_eq!(records.len(), 1, "{records:?}");
        let record = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&records[0])
            .unwrap();
        assert!(
            matches!(record.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
            "the beaten apply's record was free before it read refused"
        );
        checked = true;
    };
    let failure = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults {
            after_journal: Some(&mut winner),
            after_run: Some(&mut still_held),
            ..Default::default()
        },
    )
    .expect_err("the beaten apply must not succeed");
    assert!(checked, "the end of the run was not reached");
    assert_eq!(failure.moved, 0);
    let id = failure
        .durable_journal_id
        .clone()
        .expect("the record was durable");
    drop(failure);

    let mut journal = etude_core::journal::Journal::load_sealed("test", &id, &TagSeal).unwrap();
    assert_eq!(
        journal.summary().state,
        etude_core::journal::JournalState::Refused
    );
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 0, "undo of the beaten apply restored files");
    for (from, to) in &moved_by_winner {
        assert!(to.is_file(), "the winner's file left {}", to.display());
        assert!(
            std::fs::symlink_metadata(from).is_err(),
            "a file came back to {}",
            from.display()
        );
    }
}

/// The contender moved every file into the folder this attempt had just made,
/// after the checks and before the first rename. The rename was tried and
/// moved nothing, so the record must read refused. It still names the folder
/// this attempt made, so undo can remove it once the contender's files leave.
#[cfg(unix)]
#[test]
fn files_taken_at_the_first_rename_leave_a_refused_record_that_keeps_its_folder() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-beaten-rename-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let folder = fixture.0.join(&bound.groups[0].name);
    let mut hook = |index: usize, _: &std::path::Path| {
        if index == 0 {
            for member in &bound.groups[0].members {
                std::fs::rename(member, folder.join(member.file_name().unwrap())).unwrap();
            }
        }
    };
    let failure = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults {
            before_rename: Some(&mut hook),
            ..Default::default()
        },
    )
    .expect_err("the beaten apply must not succeed");
    assert_eq!(failure.moved, 0);
    assert!(failure.copy_left.is_none());
    assert!(
        matches!(&failure.error, ApplyError::StalePlan(_)),
        "{:?}",
        failure.error
    );
    let id = failure.durable_journal_id.expect("the record was durable");
    let journal = etude_core::journal::Journal::load_sealed("test", &id, &TagSeal).unwrap();
    assert_eq!(
        journal.summary().state,
        etude_core::journal::JournalState::Refused
    );
    assert_eq!(apply::unrecorded_moves(&journal), 0);
    assert_eq!(journal.created_directories.len(), 1);
    assert_eq!(
        std::fs::canonicalize(&journal.created_directories[0].path).unwrap(),
        std::fs::canonicalize(&folder).unwrap()
    );
    assert!(
        !apply::has_undo_work(&journal, &TestSeal),
        "the folder is not empty"
    );
    for member in &bound.groups[0].members {
        std::fs::rename(folder.join(member.file_name().unwrap()), member).unwrap();
    }
    assert!(
        apply::has_undo_work(&journal, &TestSeal),
        "the empty folder is this attempt's"
    );
}

/// Another file took the first destination, in the folder this attempt had
/// just made, before the first rename. The bound wrapper names the conflict
/// but must not write the record again: the run already rewrote it as
/// refused with that folder in it, so undo can remove the folder once the
/// other file leaves.
#[cfg(unix)]
#[test]
fn a_destination_taken_at_the_first_rename_keeps_the_folder_in_the_refused_record() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-beaten-taken-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let folder = fixture.0.join(&bound.groups[0].name);
    let taken = folder.join(bound.groups[0].members[0].file_name().unwrap());
    let mut hook = |index: usize, _: &std::path::Path| {
        if index == 0 {
            std::fs::write(&taken, b"another file").unwrap();
        }
    };
    let failure = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults {
            before_rename: Some(&mut hook),
            ..Default::default()
        },
    )
    .expect_err("the beaten apply must not succeed");
    assert_eq!(failure.moved, 0);
    assert!(
        matches!(&failure.error, ApplyError::StalePlan(_)),
        "{:?}",
        failure.error
    );
    let id = failure
        .durable_journal_id
        .clone()
        .expect("the record was durable");
    drop(failure);
    let mut journal = etude_core::journal::Journal::load_sealed("test", &id, &TagSeal).unwrap();
    assert_eq!(
        journal.summary().state,
        etude_core::journal::JournalState::Refused
    );
    assert_eq!(
        journal.created_directories.len(),
        1,
        "the folder this attempt made left its record"
    );
    assert_eq!(
        std::fs::canonicalize(&journal.created_directories[0].path).unwrap(),
        std::fs::canonicalize(&folder).unwrap()
    );
    std::fs::remove_file(&taken).unwrap();
    assert!(
        apply::has_undo_work(&journal, &TagSeal),
        "the empty folder is this attempt's"
    );
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert!(!folder.exists(), "undo left the folder this attempt made");
    for member in &bound.groups[0].members {
        assert!(member.is_file(), "{} moved", member.display());
    }
}

/// The first rename failed with an error that does not say the item stayed
/// (here a network volume that timed out). Nothing is known to have moved,
/// but the record must keep its planned entries for undo, as before.
#[cfg(unix)]
#[test]
fn a_move_that_failed_for_another_reason_keeps_its_planned_record() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-beaten-eacces-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let mut timed_out = |index: usize, _: &std::path::Path| {
        (index == 0).then(|| std::io::Error::from(std::io::ErrorKind::TimedOut))
    };
    let failure = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults {
            inject_move_error: Some(&mut timed_out),
            ..Default::default()
        },
    )
    .expect_err("a refused rename must not succeed");
    assert_eq!(failure.moved, 0);
    assert!(
        matches!(&failure.error, ApplyError::Io(e) if e.kind() == std::io::ErrorKind::TimedOut),
        "{:?}",
        failure.error
    );
    let id = failure.durable_journal_id.expect("the record was durable");
    let journal = etude_core::journal::Journal::load_sealed("test", &id, &TagSeal).unwrap();
    let summary = journal.summary();
    assert_eq!(
        summary.state,
        etude_core::journal::JournalState::Interrupted
    );
    assert_eq!(
        summary.planned,
        bound.groups.iter().map(|g| g.members.len()).sum::<usize>()
    );
}

/// The first rename was refused for permission, which the system decides
/// before the rename changes anything. Nothing moved, so the record ends
/// refused, as for a taken destination.
#[cfg(unix)]
#[test]
fn a_first_rename_refused_for_permission_leaves_a_refused_record() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!(
        "etudes-beaten-eacces-refused-{}",
        std::process::id()
    ));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let folder = fixture.0.join(&bound.groups[0].name);
    let mut hook = |index: usize, _: &std::path::Path| {
        if index == 0 {
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
    };
    let failure = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults {
            before_rename: Some(&mut hook),
            ..Default::default()
        },
    )
    .expect_err("a refused rename must not succeed");
    // The empty folder this attempt made may already be removed again.
    let _ = std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755));
    assert_eq!(failure.moved, 0);
    assert!(
        matches!(&failure.error, ApplyError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied),
        "{:?}",
        failure.error
    );
    let id = failure.durable_journal_id.expect("the record was durable");
    let journal = etude_core::journal::Journal::load_sealed("test", &id, &TagSeal).unwrap();
    assert_eq!(
        journal.summary().state,
        etude_core::journal::JournalState::Refused
    );
}

/// The contender took only a later file, so this attempt moved the first one
/// before it stopped. That record holds a done move and must be kept whole.
#[cfg(unix)]
#[test]
fn a_record_with_a_done_move_is_kept_when_a_contender_takes_a_later_file() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-beaten-later-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let failure = beaten_after_journal(|index| index == 1, true);
    assert_eq!(failure.moved, 1);
    let id = failure.durable_journal_id.expect("the record was durable");
    let journal = etude_core::journal::Journal::load_sealed("test", &id, &TagSeal).unwrap();
    let summary = journal.summary();
    assert_eq!(
        summary.state,
        etude_core::journal::JournalState::Interrupted
    );
    assert_eq!(summary.moved, 1);
    assert!(apply::has_undo_work(&journal, &TestSeal));
}

/// The contender moved a later file to its planned destination after this
/// attempt had moved the first. The attempt never started that later entry,
/// and its record says where it stopped: undo reverses the one move on record
/// and leaves the contender's file where the contender put it.
#[cfg(unix)]
#[test]
fn undo_of_an_attempt_that_stopped_after_a_move_leaves_a_contenders_later_move() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-beaten-stopped-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let destinations: Vec<std::path::PathBuf> = bound
        .groups
        .iter()
        .flat_map(|group| {
            group.members.iter().map(|member| {
                fixture
                    .0
                    .join(&group.name)
                    .join(member.file_name().unwrap())
            })
        })
        .collect();
    assert!(destinations.len() >= 2, "the fixture plans two moves");
    // The contender moves the second file to its planned place just before
    // this attempt reaches it.
    let mut contender = |index: usize, from: &std::path::Path| {
        if index == 1 {
            std::fs::create_dir_all(destinations[1].parent().unwrap()).unwrap();
            std::fs::rename(from, &destinations[1]).unwrap();
        }
    };
    let failure = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults {
            before_rename: Some(&mut contender),
            ..Default::default()
        },
    )
    .expect_err("the beaten apply must not succeed");
    assert_eq!(failure.moved, 1);
    let id = failure
        .durable_journal_id
        .clone()
        .expect("the record was durable");
    drop(failure);
    let mut journal = etude_core::journal::Journal::load_sealed("test", &id, &TagSeal).unwrap();
    assert_eq!(
        journal.summary().state,
        etude_core::journal::JournalState::Interrupted
    );
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(
        undo.restored, 1,
        "undo moved a file this attempt never moved"
    );
    assert!(
        destinations[1].is_file(),
        "the contender's file left its place"
    );
}

/// The contender moved the second file to its planned place and put another
/// file at its name for a moment, so this attempt refused that item as
/// changed before renaming it. The record says the attempt stopped there:
/// once the stand-in is gone, undo still reverses only the first move.
#[cfg(unix)]
#[test]
fn undo_of_an_attempt_refused_on_a_changed_item_leaves_a_contenders_move() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-beaten-changed-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let destinations: Vec<std::path::PathBuf> = bound
        .groups
        .iter()
        .flat_map(|group| {
            group.members.iter().map(|member| {
                fixture
                    .0
                    .join(&group.name)
                    .join(member.file_name().unwrap())
            })
        })
        .collect();
    assert!(destinations.len() >= 2, "the fixture plans two moves");
    // The contender moves the second file to its planned place just before
    // this attempt reaches it.
    let stand_in = std::cell::RefCell::new(None::<std::path::PathBuf>);
    let mut contender = |index: usize, from: &std::path::Path| {
        if index == 1 {
            std::fs::create_dir_all(destinations[1].parent().unwrap()).unwrap();
            std::fs::rename(from, &destinations[1]).unwrap();
            std::fs::write(from, b"stand-in").unwrap();
            *stand_in.borrow_mut() = Some(from.to_path_buf());
        }
    };
    let failure = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults {
            before_rename: Some(&mut contender),
            ..Default::default()
        },
    )
    .expect_err("the beaten apply must not succeed");
    assert!(
        matches!(failure.error, apply::ApplyError::SourceItemChanged(_)),
        "{:?}",
        failure.error
    );
    assert_eq!(failure.moved, 1);
    std::fs::remove_file(stand_in.borrow().as_ref().unwrap()).unwrap();
    let id = failure
        .durable_journal_id
        .clone()
        .expect("the record was durable");
    drop(failure);
    let mut journal = etude_core::journal::Journal::load_sealed("test", &id, &TagSeal).unwrap();
    assert_eq!(
        journal.summary().state,
        etude_core::journal::JournalState::Interrupted
    );
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(
        undo.restored, 1,
        "undo moved a file this attempt never moved"
    );
    assert!(
        destinations[1].is_file(),
        "the contender's file left its place"
    );
}

/// Seals as `TagSeal` does, but refuses every progress frame that records a
/// stop.
struct StopFrameRefused;
impl etude_core::journal::Sealer for StopFrameRefused {
    fn seal(&self, bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
        if bytes.starts_with(b"stopped\t") {
            return Err("injected seal failure");
        }
        TagSeal.seal(bytes)
    }
    fn open(&self, bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
        TagSeal.open(bytes)
    }
}

/// The record would not take the stop frame (its seal failed every time), so
/// the attempt published the record again with the stop in its base. Undo
/// still reverses only the one move on record.
#[cfg(unix)]
#[test]
fn a_stop_that_cannot_be_appended_is_written_into_a_new_record() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-beaten-stopseal-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let destinations: Vec<std::path::PathBuf> = bound
        .groups
        .iter()
        .flat_map(|group| {
            group.members.iter().map(|member| {
                fixture
                    .0
                    .join(&group.name)
                    .join(member.file_name().unwrap())
            })
        })
        .collect();
    assert!(destinations.len() >= 2, "the fixture plans two moves");
    // The contender moves the second file to its planned place just before
    // this attempt reaches it.
    let mut contender = |index: usize, from: &std::path::Path| {
        if index == 1 {
            std::fs::create_dir_all(destinations[1].parent().unwrap()).unwrap();
            std::fs::rename(from, &destinations[1]).unwrap();
        }
    };
    let failure = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&StopFrameRefused),
        apply::ApplyFaults {
            before_rename: Some(&mut contender),
            ..Default::default()
        },
    )
    .expect_err("the beaten apply must not succeed");
    assert_eq!(failure.moved, 1);
    let id = failure
        .durable_journal_id
        .clone()
        .expect("the record was durable");
    drop(failure);
    let mut journal = etude_core::journal::Journal::load_sealed("test", &id, &TagSeal).unwrap();
    assert_eq!(journal.metadata.stopped_before, Some(1));
    assert_eq!(
        journal.summary().state,
        etude_core::journal::JournalState::Interrupted
    );
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(
        undo.restored, 1,
        "undo moved a file this attempt never moved"
    );
    assert!(
        destinations[1].is_file(),
        "the contender's file left its place"
    );
}

/// A file lands on the destination between the check and the rename. Nothing
/// moved, so the message must say a file, not a folder, and the journal must
/// read refused rather than interrupted.
#[cfg(unix)]
#[test]
fn file_landing_at_the_rename_is_a_recorded_conflict_about_a_file() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-beaten-file-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let root = fixture.0.clone();
    let mut hook = |index: usize, from: &std::path::Path| {
        if index == 0 {
            let name = from.file_name().unwrap();
            let landing = root.join(&bound.groups[0].name).join(name);
            std::fs::write(landing, b"someone else's file").unwrap();
        }
    };
    let failure = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults {
            before_rename: Some(&mut hook),
            ..Default::default()
        },
    )
    .expect_err("the beaten apply must not succeed");
    assert_eq!(failure.moved, 0);
    let text = failure.error.to_string();
    assert!(text.contains("a file appeared"), "{text}");
    assert!(!text.contains("folder"), "{text}");
    assert_recorded_conflict(failure);
}

/// Apply this fixture's plan with the first move failing as `fail` says, and
/// return the durable record it left.
#[cfg(unix)]
fn record_of_a_failed_first_move(
    fixture: &Fixture,
    fail: impl Fn(&std::path::Path) -> std::io::Error,
) -> (BoundPlan, ApplyError, etude_core::journal::Journal) {
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let mut first = |index: usize, from: &std::path::Path| (index == 0).then(|| fail(from));
    let failure = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults {
            inject_move_error: Some(&mut first),
            ..Default::default()
        },
    )
    .expect_err("the first move fails");
    assert_eq!(failure.moved, 0);
    let id = failure.durable_journal_id.expect("the record was durable");
    let journal = etude_core::journal::Journal::load_sealed("test", &id, &TagSeal).unwrap();
    (bound, failure.error, journal)
}

/// A check of ours that refuses a move before it starts (an access list it
/// cannot carry across filesystems, say) has no system error, but it is a
/// refusal all the same: nothing moved, so the record ends refused.
#[cfg(unix)]
#[test]
fn a_refusal_with_no_system_error_leaves_a_refused_record() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-other-refusal-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let (_, error, journal) = record_of_a_failed_first_move(&fixture, |_| {
        std::io::Error::other("cannot move across filesystems with an extended access ACL")
    });
    assert!(matches!(error, ApplyError::Io(_)), "{error:?}");
    assert_eq!(
        journal.summary().state,
        etude_core::journal::JournalState::Refused
    );
}

/// A cross-volume move left its copy under the private stage name: the copy
/// never reached the destination, so the item stayed, and the record stops
/// before this entry. A copy left at the destination's own name is a move
/// that may have reached it, and the stop goes after it.
#[cfg(unix)]
#[test]
fn a_copy_left_under_its_stage_name_stops_before_its_entry() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-stage-left-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let (_, error, journal) = record_of_a_failed_first_move(&fixture, |_| {
        apply::copy_left_behind_for_tests(
            std::io::Error::from_raw_os_error(13),
            std::ffi::OsStr::new(".etudes-stage-test"),
        )
    });
    assert!(matches!(error, ApplyError::Io(_)), "{error:?}");
    assert_eq!(journal.metadata.stopped_before, Some(0));

    let fixture = Fixture::new();
    let (bound, _, journal) = record_of_a_failed_first_move(&fixture, |from| {
        apply::copy_left_behind_for_tests(
            std::io::Error::from_raw_os_error(13),
            from.file_name().unwrap(),
        )
    });
    assert!(!bound.groups[0].members.is_empty());
    assert_eq!(journal.metadata.stopped_before, Some(1));

    // The rename that publishes the stage lost its reply, and the stage could
    // not be looked at: the copy may have reached the destination, so the
    // entry stays open for recovery.
    let fixture = Fixture::new();
    let (_, _, journal) = record_of_a_failed_first_move(&fixture, |_| {
        apply::copy_left_behind_for_tests(
            apply::reply_may_be_lost_for_tests(std::io::Error::from_raw_os_error(5)),
            std::ffi::OsStr::new(".etudes-stage-test"),
        )
    });
    assert_eq!(journal.metadata.stopped_before, Some(1));
}

/// A run whose first move got no reply (a timeout) left that entry open.
/// The empty folder it made is gone since, so only the open entry is left:
/// undo by id must still find work, and settle the entry, which is at its
/// origin, as held.
#[cfg(unix)]
#[test]
fn an_open_entry_at_its_origin_is_undo_work_and_undo_settles_it() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-open-origin-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let (_, _, mut journal) = record_of_a_failed_first_move(&fixture, |_| {
        std::io::Error::from(std::io::ErrorKind::TimedOut)
    });
    for directory in &journal.created_directories {
        let _ = std::fs::remove_dir(&directory.path);
    }
    assert_eq!(
        journal.entries[0].state,
        etude_core::journal::EntryState::Planned
    );
    assert!(apply::has_undo_work(&journal, &TagSeal));
    // Not finished either: a stash like it is still listed, and a pop that
    // waited on it does not say another pop restored it.
    assert!(!etude_core::journal::is_finished(&journal));
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 0);
    assert!(
        journal
            .entries
            .iter()
            .all(|e| e.state == etude_core::journal::EntryState::Held),
        "{:?}",
        journal.entries.iter().map(|e| e.state).collect::<Vec<_>>()
    );
    assert!(!apply::has_undo_work(&journal, &TagSeal));
}

/// Undo settles an open entry as never moved only when its destination is
/// gone, not merely unreadable, and its origin holds the recorded item.
#[cfg(unix)]
#[test]
fn an_open_entry_is_not_settled_on_an_unreadable_destination_or_a_changed_origin() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-open-unproven-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());

    // The origin now holds something else.
    let fixture = Fixture::new();
    let (_, _, mut journal) = record_of_a_failed_first_move(&fixture, |_| {
        std::io::Error::from(std::io::ErrorKind::TimedOut)
    });
    for directory in &journal.created_directories {
        let _ = std::fs::remove_dir(&directory.path);
    }
    std::fs::write(&journal.entries[0].from, b"another file, of another size").unwrap();
    assert!(!apply::open_entry_to_settle(&journal));
    assert!(!etude_core::journal::is_finished(&journal));
    assert!(apply::has_undo_work(&journal, &TagSeal));
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.skipped_missing, vec![journal.entries[0].to.clone()]);
    assert_eq!(
        journal.entries[0].state,
        etude_core::journal::EntryState::Planned
    );

    // The destination's folder cannot be searched.
    let fixture = Fixture::new();
    let (_, _, mut journal) = record_of_a_failed_first_move(&fixture, |_| {
        std::io::Error::from(std::io::ErrorKind::TimedOut)
    });
    let folder = journal.entries[0].to.parent().unwrap().to_path_buf();
    // The run may have removed the empty folder it made; make one in its place.
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
    let searchable = journal.entries[0]
        .to
        .symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    let _ = apply::undo(&mut journal, &TagSeal);
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::remove_dir(&folder);
    if searchable {
        // Run with privilege that searches any folder: nothing to show.
        return;
    }
    assert_eq!(
        journal.entries[0].state,
        etude_core::journal::EntryState::Planned
    );
}

/// One file under both names of the first open entry: a link-then-unlink move
/// cut off between the two. Undo by id must find that work.
#[cfg(unix)]
#[test]
fn an_open_entry_under_both_names_is_undo_work() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-open-both-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let (_, _, mut journal) = record_of_a_failed_first_move(&fixture, |_| {
        std::io::Error::from(std::io::ErrorKind::TimedOut)
    });
    let e = journal.entries[0].clone();
    std::fs::create_dir_all(e.to.parent().unwrap()).unwrap();
    std::fs::hard_link(&e.from, &e.to).unwrap();
    // Keep the folder from reading as an empty one to remove.
    std::fs::write(e.to.parent().unwrap().join("kept.txt"), b"kept").unwrap();
    assert!(apply::has_undo_work(&journal, &TagSeal));
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    // Both names kept, the second named, the entry retired.
    assert!(e.to.is_file(), "undo removed a name it cannot show it made");
    assert!(e.from.is_file());
    assert_eq!(undo.move_notices.len(), 1);
    assert!(!apply::has_undo_work(&journal, &TagSeal));
}

/// The first move landed and its record did not, and the file at the
/// destination has changed since. Undo leaves it and says so, rather than
/// reporting success with the entry still open.
#[cfg(unix)]
#[test]
fn a_changed_file_at_an_unrecorded_destination_is_reported() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-open-changed-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let (_, _, mut journal) = record_of_a_failed_first_move(&fixture, |_| {
        std::io::Error::from(std::io::ErrorKind::TimedOut)
    });
    let e = journal.entries[0].clone();
    std::fs::create_dir_all(e.to.parent().unwrap()).unwrap();
    std::fs::rename(&e.from, &e.to).unwrap();
    std::fs::write(&e.to, b"edited since, and longer than before").unwrap();
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 0);
    assert_eq!(undo.skipped_changed, vec![e.to.clone()]);
    assert!(e.to.is_file(), "the changed file was left");
}

#[cfg(unix)]
#[test]
fn an_unrecorded_move_with_an_occupied_origin_stays_open() {
    use etude_core::journal::{EntryState, is_finished};
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-open-occupied-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state);
    let fixture = Fixture::new();
    std::fs::create_dir(fixture.0.join("Screenshots")).unwrap();
    let (_, _, mut journal) = record_of_a_failed_first_move(&fixture, |_| {
        std::io::Error::from(std::io::ErrorKind::TimedOut)
    });
    let e = journal.entries[0].clone();
    let original = std::fs::read(&e.from).unwrap();
    std::fs::rename(&e.from, &e.to).unwrap();
    std::fs::write(&e.from, b"unrelated replacement").unwrap();

    assert_eq!(apply::unrecorded_moves(&journal), 1);
    assert!(apply::has_undo_work(&journal, &TagSeal));
    assert!(!is_finished(&journal));
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.skipped_occupied, vec![e.to.clone()]);
    assert_eq!(undo.skipped_occupied_origins, vec![e.from.clone()]);
    assert!(undo.move_notices.is_empty());
    assert_eq!(journal.entries[0].state, EntryState::Planned);
    assert!(apply::has_undo_work(&journal, &TagSeal));
    assert_eq!(std::fs::read(&e.from).unwrap(), b"unrelated replacement");
    assert_eq!(std::fs::read(&e.to).unwrap(), original);

    std::fs::remove_file(&e.from).unwrap();
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 1);
    assert_eq!(std::fs::read(&e.from).unwrap(), original);
    assert!(!e.to.exists());
}

#[cfg(unix)]
#[test]
fn an_unrecorded_move_with_occupied_origin_and_unreadable_or_edited_destination_stays_open() {
    use etude_core::journal::{EntryState, Journal, is_finished, prune_expired, prune_finished};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, SystemTime};
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!(
        "etudes-open-occupied-unreadable-{}",
        std::process::id()
    ));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state);
    let fixture = Fixture::new();
    let stash_ctx = BindingContext::new("stash", "1.0", "scheme-v1", "metadata-contract-v1");
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            whole_units: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    proposal.groups[0].name = ".stash-0".into();
    proposal.groups[0].members.truncate(1);
    proposal.groups[0].accepted = true;
    let bound = BoundPlan::from_plan(proposal, stash_ctx.clone()).unwrap();
    let report = apply::apply(&bound, &stash_ctx, Some(&TagSeal), None).unwrap();
    assert_eq!(report.moved, 1);

    let path = Journal::load_sealed("stash", &report.journal_id, &TagSeal)
        .unwrap()
        .path()
        .unwrap();
    let raw = fs::read(&path).unwrap();
    let base_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    fs::write(&path, &raw[..4 + base_len]).unwrap();
    let mut journal = Journal::load_sealed("stash", &report.journal_id, &TagSeal).unwrap();
    let e = journal.entries[0].clone();
    assert!(!e.from.exists() && e.to.is_file());

    // Place an unrelated file at the original path while the moved file cannot be read.
    fs::write(&e.from, b"unrelated replacement").unwrap();
    let old_time = SystemTime::now() - Duration::from_secs(31 * 86_400);
    let perm = fs::metadata(&e.to).unwrap().permissions();
    fs::set_permissions(&e.to, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&e.to).is_ok() {
        // Privileged process can still read 0000 files: skip unreadable check and test edited path.
        fs::set_permissions(&e.to, perm.clone()).unwrap();
    } else {
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        let unrec = apply::unrecorded_moves(&journal);
        let work = apply::has_undo_work(&journal, &TagSeal);
        let finished = is_finished(&journal);
        let undo = apply::undo(&mut journal, &TagSeal);
        let expired = prune_expired(&TagSeal);
        let finished_pruned = prune_finished("stash", &TagSeal);
        fs::set_permissions(&e.to, perm).unwrap();

        assert_eq!(unrec, 1);
        assert!(work);
        assert!(!finished);
        assert!(
            matches!(undo.error, Some(ApplyError::Io(ref err))
            if err.kind() == std::io::ErrorKind::PermissionDenied),
            "{:?}",
            undo.error
        );
        assert_eq!(journal.entries[0].state, EntryState::Planned);
        assert_eq!(expired, 0);
        assert_eq!(finished_pruned, 0);
        assert!(path.exists(), "aged unreadable occupied journal was pruned");
    }

    // Editing the held file while the origin is occupied must also keep the record open.
    fs::write(&e.to, b"edited held bytes").unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old_time)
        .unwrap();
    assert_eq!(apply::unrecorded_moves(&journal), 1);
    assert!(apply::has_undo_work(&journal, &TagSeal));
    assert!(!is_finished(&journal));
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.skipped_changed, vec![e.to.clone()]);
    assert_eq!(journal.entries[0].state, EntryState::Planned);
    assert!(!is_finished(&journal));
    assert_eq!(prune_expired(&TagSeal), 0);
    assert_eq!(prune_finished("stash", &TagSeal), 0);
    assert!(path.exists(), "aged edited occupied journal was pruned");
}

#[cfg(unix)]
#[test]
fn an_unrecorded_symlink_recovery_rejects_a_different_inode_with_same_length_and_mtime() {
    use etude_core::journal::{EntryState, Journal, mtime_seconds};
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-symlink-inode-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state);
    let root = std::env::temp_dir().join(format!("etudes-symlink-root-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    struct DirGuard(PathBuf);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _dir_cleanup = DirGuard(root.clone());

    fs::write(root.join("first.txt"), b"first").unwrap();
    fs::write(root.join("other.txt"), b"other").unwrap();
    let link_from = root.join("alias.link");
    std::os::unix::fs::symlink("first.txt", &link_from).unwrap();
    let pinned_orig = std::process::Command::new("touch")
        .args(["-h", "-t", "202601010101.00"])
        .arg(&link_from)
        .status()
        .unwrap();
    assert!(pinned_orig.success());

    let stash_ctx = BindingContext::new("stash", "1.0", "scheme-v1", "metadata-contract-v1");
    let out = scan::scan(
        &root,
        &ScanConfig {
            whole_units: true,
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let proposal = plan::Plan::with_groups(
        &out,
        vec![plan::Group {
            name: ".stash-0".to_owned(),
            accepted: true,
            signal: plan::Signal::Collected { count: 1 },
            members: vec![link_from.clone()],
        }],
    );
    let bound = BoundPlan::from_plan(proposal, stash_ctx.clone()).unwrap();
    let report = apply::apply(&bound, &stash_ctx, Some(&TagSeal), None).unwrap();
    assert_eq!(report.moved, 1);

    let path = Journal::load_sealed("stash", &report.journal_id, &TagSeal)
        .unwrap()
        .path()
        .unwrap();
    let raw = fs::read(&path).unwrap();
    let base_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    fs::write(&path, &raw[..4 + base_len]).unwrap();
    let mut journal = Journal::load_sealed("stash", &report.journal_id, &TagSeal).unwrap();
    let e = journal.entries[0].clone();
    assert_eq!(journal.entries[0].state, EntryState::Planned);
    assert!(!e.from.exists() && e.to.symlink_metadata().unwrap().file_type().is_symlink());

    // Create the replacement symlink BEFORE replacing `e.to` so ext4/tmpfs
    // cannot reuse `e.inode`, then atomically swap it into `e.to`.
    let replacement = e.to.with_file_name("replacement.link");
    std::os::unix::fs::symlink("other.txt", &replacement).unwrap();
    let copied = std::process::Command::new("touch")
        .args(["-h", "-t", "202601010101.00"])
        .arg(&replacement)
        .status()
        .unwrap();
    assert!(copied.success());
    fs::rename(&replacement, &e.to).unwrap();
    let rep_md = fs::symlink_metadata(&e.to).unwrap();
    assert_ne!(rep_md.ino(), e.inode);
    assert_eq!(rep_md.len(), e.size);
    assert_eq!(mtime_seconds(&rep_md), e.mtime_secs);

    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 0, "unrelated symlink was restored");
    assert_eq!(undo.skipped_changed, vec![e.to.clone()]);
    assert!(e.from.symlink_metadata().is_err());
    assert_eq!(
        fs::read_link(&e.to).unwrap(),
        std::path::Path::new("other.txt")
    );
}

/// A moved file whose destination folder cannot be searched is not gone. With
/// a matching copy at the origin, undo must not write the move off as undone:
/// it stops, and the entry still reads moved.
#[cfg(unix)]
#[test]
fn an_unsearchable_destination_does_not_mark_a_move_undone() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = state_lock();
    let state =
        std::env::temp_dir().join(format!("etudes-moved-unsearchable-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let report = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults::default(),
    )
    .expect("the apply moves");
    let mut journal =
        etude_core::journal::Journal::load_sealed("test", &report.journal_id, &TagSeal).unwrap();
    let e = journal.entries[0].clone();
    assert!(e.is_moved());
    // A copy of the moved file, times and all, at its origin.
    std::fs::copy(&e.to, &e.from).unwrap();
    let modified = std::fs::metadata(&e.to).unwrap().modified().unwrap();
    std::fs::File::options()
        .write(true)
        .open(&e.from)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let folder = e.to.parent().unwrap().to_path_buf();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
    let searchable = e.to.symlink_metadata().is_ok();
    let undo = apply::undo(&mut journal, &TagSeal);
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    if searchable {
        // Run with privilege that searches any folder: nothing to show.
        return;
    }
    assert!(
        undo.error.is_some(),
        "undo went on past a folder it could not search"
    );
    assert!(
        journal.entries[0].is_moved(),
        "{:?}",
        journal.entries[0].state
    );
}

/// A crash left every entry open, with no stop on record. The first open
/// entry's file is gone from both places, and a file sits at a later entry's
/// destination with its origin gone. Undo cannot settle either, and must say
/// what it left instead of reporting success with the record still open.
#[cfg(unix)]
#[test]
fn a_later_unrecorded_move_that_undo_passes_over_is_reported() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-passed-over-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let mut crash = |_: usize, _: &std::path::Path| panic!("crash before the first move");
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        apply::apply_bound_with_faults_for_tests(
            &bound,
            &Fixture::context(),
            Some(&TagSeal),
            apply::ApplyFaults {
                before_rename: Some(&mut crash),
                ..Default::default()
            },
        )
    }));
    assert!(crashed.is_err(), "the hook stopped the apply");
    let mut journal = etude_core::journal::Journal::latest_sealed("test", &TagSeal).unwrap();
    assert_eq!(journal.metadata.stopped_before, None);
    let (first, later) = (journal.entries[0].clone(), journal.entries[1].clone());
    std::fs::remove_file(&first.from).unwrap();
    std::fs::create_dir_all(later.to.parent().unwrap()).unwrap();
    std::fs::rename(&later.from, &later.to).unwrap();
    assert_eq!(apply::unrecorded_moves(&journal), 1);
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 0);
    assert!(
        undo.skipped_changed.is_empty(),
        "{:?}",
        undo.skipped_changed
    );
    assert_eq!(undo.skipped_unrecorded, vec![later.to.clone()]);
    assert!(later.to.is_file(), "the file was left");
}

/// The destination's folder was replaced by a link to the origin's folder, so
/// both of the first open entry's paths reach one name for one file. That is
/// not a half-move with two names: undo must not remove it.
#[cfg(unix)]
#[test]
fn one_name_reached_by_both_paths_is_not_taken_for_a_half_move() {
    use etude_core::journal::EntryState;
    use std::os::unix::fs::MetadataExt;
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-one-name-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let (_, _, mut journal) = record_of_a_failed_first_move(&fixture, |_| {
        std::io::Error::from(std::io::ErrorKind::TimedOut)
    });
    let e = journal.entries[0].clone();
    assert_eq!(e.to.file_name(), e.from.file_name());
    let folder = e.to.parent().unwrap();
    let _ = std::fs::remove_dir(folder);
    std::os::unix::fs::symlink(e.from.parent().unwrap(), folder).unwrap();
    assert_eq!(e.from.symlink_metadata().unwrap().nlink(), 1);
    assert!(!apply::has_undo_work(&journal, &TagSeal));
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert!(undo.move_notices.is_empty());
    assert_eq!(journal.entries[0].state, EntryState::Planned);

    // A second link elsewhere still leaves these two paths at one entry.
    let elsewhere = state.join("elsewhere");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::hard_link(&e.from, &elsewhere).unwrap();
    assert!(
        !apply::has_undo_work(&journal, &TagSeal),
        "one name was taken for two"
    );
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert!(undo.move_notices.is_empty());
    assert_eq!(journal.entries[0].state, EntryState::Planned);
    let kept = e.from.is_file();
    let _ = std::fs::remove_file(folder);
    assert!(kept, "undo removed the name at the origin");
}

/// A planned destination that cannot be looked at may hold the file: the
/// record is not finished (so it is kept, never pruned), it is undo work,
/// and undo stops on it with the error.
#[cfg(unix)]
#[test]
fn an_unreadable_planned_destination_keeps_the_record_open() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = state_lock();
    let state =
        std::env::temp_dir().join(format!("etudes-unreadable-planned-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let (_, _, mut journal) = record_of_a_failed_first_move(&fixture, |_| {
        std::io::Error::from(std::io::ErrorKind::TimedOut)
    });
    let e = journal.entries[0].clone();
    let folder = e.to.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
    let searchable =
        e.to.symlink_metadata()
            .map_or_else(|err| err.kind() == std::io::ErrorKind::NotFound, |_| true);
    let finished = etude_core::journal::is_finished(&journal);
    let work = apply::has_undo_work(&journal, &TagSeal);
    let undo = apply::undo(&mut journal, &TagSeal);
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::remove_dir(&folder);
    if searchable {
        // Run with privilege that searches any folder: nothing to show.
        return;
    }
    assert!(
        !finished,
        "a record that may still hold a file read as finished"
    );
    assert!(work);
    assert!(
        undo.error.is_some(),
        "undo passed over a destination it could not see"
    );
    assert_eq!(
        journal.entries[0].state,
        etude_core::journal::EntryState::Planned
    );
}

#[cfg(unix)]
#[test]
fn an_unreadable_later_move_in_a_truncated_journal_blocks_undo() {
    use etude_core::journal::{EntryState, Journal, is_finished};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!(
        "etudes-truncated-unreadable-{}",
        std::process::id()
    ));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state);
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    let members = &proposal.groups[0].members;
    proposal.groups = ["First", "Second"]
        .into_iter()
        .zip(members)
        .map(|(name, member)| plan::Group {
            name: name.to_owned(),
            accepted: true,
            signal: plan::Signal::Screenshot,
            members: vec![member.clone()],
        })
        .collect();
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let report = apply::apply(&bound, &Fixture::context(), Some(&TagSeal), None).unwrap();
    assert_eq!(report.moved, 2);
    let load = || Journal::load_sealed("test", &report.journal_id, &TagSeal).unwrap();
    let path = load().path().unwrap();
    let raw = fs::read(&path).unwrap();
    let base_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    fs::write(&path, &raw[..4 + base_len]).unwrap();
    let mut journal = load();
    assert!(!journal.progress_tail_damaged);
    assert_eq!(journal.metadata.stopped_before, None);
    assert!(
        journal
            .entries
            .iter()
            .all(|e| e.state == EntryState::Planned)
    );
    let [first, second] = journal.entries.clone().try_into().unwrap();
    assert_ne!(first.to.parent(), second.to.parent());
    assert!(!first.from.exists() && !second.from.exists());
    assert!(first.to.is_file() && second.to.is_file());

    let folder = second.to.parent().unwrap();
    let permissions = folder.metadata().unwrap().permissions();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o000)).unwrap();
    if second.to.symlink_metadata().is_ok() {
        // A privileged process can still search the folder.
        fs::set_permissions(folder, permissions).unwrap();
        return;
    }
    let blocked = apply::has_unreadable_destination(&journal);
    let undo = apply::undo(&mut journal, &TagSeal);
    let selected_undo = apply::undo_entry(&mut journal, 0, &TagSeal).unwrap();
    let work = apply::has_undo_work(&journal, &TagSeal);
    let finished = is_finished(&journal);
    fs::set_permissions(folder, permissions).unwrap();

    assert!(
        matches!(undo.error, Some(ApplyError::Io(ref err))
        if err.kind() == std::io::ErrorKind::PermissionDenied),
        "{:?}",
        undo.error
    );
    assert!(blocked);
    assert!(matches!(selected_undo.error, Some(ApplyError::Io(_))));
    assert_eq!(undo.restored, 0);
    assert!(work && !finished);
    assert_eq!(journal.entries[1].state, EntryState::Planned);

    let mut journal = load();
    assert_eq!(journal.entries[1].state, EntryState::Planned);
    let undo = apply::undo(&mut journal, &TagSeal);
    assert_eq!(undo.unrecorded_moves, 2);
    assert_eq!(undo.restored, 0);
    assert!(second.to.is_file());
}

#[cfg(unix)]
#[test]
fn a_later_unrecorded_move_with_occupied_origin_blocks_retiring_it() {
    use etude_core::journal::{EntryState, Journal, is_finished};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!(
        "etudes-truncated-occupied-later-{}",
        std::process::id()
    ));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state);
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    let members = &proposal.groups[0].members;
    proposal.groups = ["First", "Second"]
        .into_iter()
        .zip(members)
        .map(|(name, member)| plan::Group {
            name: name.to_owned(),
            accepted: true,
            signal: plan::Signal::Screenshot,
            members: vec![member.clone()],
        })
        .collect();
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let report = apply::apply(&bound, &Fixture::context(), Some(&TagSeal), None).unwrap();
    assert_eq!(report.moved, 2);
    let load = || Journal::load_sealed("test", &report.journal_id, &TagSeal).unwrap();
    let path = load().path().unwrap();
    let raw = fs::read(&path).unwrap();
    let base_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    fs::write(&path, &raw[..4 + base_len]).unwrap();
    let mut journal = load();
    let [first, second] = journal.entries.clone().try_into().unwrap();
    assert!(!first.from.exists() && !second.from.exists());
    assert!(first.to.is_file() && second.to.is_file());

    let second_original = fs::read(&second.to).unwrap();
    fs::write(&second.from, b"unrelated replacement").unwrap();

    assert_eq!(apply::unrecorded_moves(&journal), 2);
    assert!(!is_finished(&journal));
    let undo = apply::undo(&mut journal, &TagSeal);
    assert_eq!(undo.unrecorded_moves, 2);
    assert_eq!(undo.restored, 0);
    assert_eq!(journal.entries[1].state, EntryState::Planned);
    assert_eq!(fs::read(&second.to).unwrap(), second_original);

    let folder = second.to.parent().unwrap();
    let permissions = folder.metadata().unwrap().permissions();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o000)).unwrap();
    if second.to.symlink_metadata().is_ok() {
        // A privileged process can still search the folder.
        fs::set_permissions(folder, permissions).unwrap();
        return;
    }
    let blocked = apply::has_unreadable_destination(&journal);
    let finished = is_finished(&journal);
    let undo = apply::undo(&mut journal, &TagSeal);
    let selected_undo = apply::undo_entry(&mut journal, 0, &TagSeal).unwrap();
    fs::set_permissions(folder, permissions).unwrap();

    assert!(blocked);
    assert!(!finished);
    assert!(
        matches!(undo.error, Some(ApplyError::Io(ref err))
        if err.kind() == std::io::ErrorKind::PermissionDenied),
        "{:?}",
        undo.error
    );
    assert!(matches!(selected_undo.error, Some(ApplyError::Io(_))));
    assert_eq!(journal.entries[1].state, EntryState::Planned);
    assert_eq!(fs::read(&second.to).unwrap(), second_original);
}

/// A crash left two moves unrecorded (truncated to the base frame), and the user
/// manually returned the first item while the second stayed in the destination
/// folder with its origin missing. Undo must neither settle entry 0 nor retire
/// entry 1 as Held, leaving both entries open and reporting the second item.
#[cfg(unix)]
#[test]
fn a_later_unrecorded_move_prevents_settling_the_first_open_entry() {
    use etude_core::journal::{EntryState, Journal, is_finished};
    use std::fs;
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!(
        "etudes-later-unrecorded-settle-{}",
        std::process::id()
    ));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state);
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    proposal.groups[0].members.truncate(2);
    proposal.groups[0].accepted = true;
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let report = apply::apply(&bound, &Fixture::context(), Some(&TagSeal), None).unwrap();
    assert_eq!(report.moved, 2);

    let load = || Journal::load_sealed("test", &report.journal_id, &TagSeal).unwrap();
    let path = load().path().unwrap();
    let raw = fs::read(&path).unwrap();
    let base_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    fs::write(&path, &raw[..4 + base_len]).unwrap();
    let mut journal = load();
    let [first, second] = journal.entries.clone().try_into().unwrap();
    assert!(!first.from.exists() && !second.from.exists());
    let second_original = fs::read(&second.to).unwrap();

    // Manually return the first file; the second remains unrecorded at its destination.
    fs::rename(&first.to, &first.from).unwrap();

    assert!(!apply::open_entry_to_settle(&journal));
    assert_eq!(apply::unrecorded_moves(&journal), 1);
    assert!(apply::has_undo_work(&journal, &TagSeal));
    assert!(!is_finished(&journal));

    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 0);
    assert!(
        undo.skipped_changed.is_empty(),
        "{:?}",
        undo.skipped_changed
    );
    assert_eq!(undo.skipped_unrecorded, vec![second.to.clone()]);
    assert_eq!(journal.entries[0].state, EntryState::Planned);
    assert_eq!(journal.entries[1].state, EntryState::Planned);
    assert_eq!(fs::read(&second.to).unwrap(), second_original);
    assert!(!is_finished(&journal));
    assert!(apply::has_undo_work(&journal, &TagSeal));

    let selected = apply::undo_entry(&mut journal, 0, &TagSeal).unwrap();
    assert!(selected.error.is_none(), "{:?}", selected.error);
    assert_eq!(selected.restored, 0);
    assert!(
        selected.skipped_changed.is_empty(),
        "{:?}",
        selected.skipped_changed
    );
    assert_eq!(selected.skipped_unrecorded, vec![second.to.clone()]);
    assert_eq!(journal.entries[0].state, EntryState::Planned);
    assert_eq!(journal.entries[1].state, EntryState::Planned);

    // Repeating undo must still not auto-restore or strand the later file.
    let undo_again = apply::undo(&mut journal, &TagSeal);
    assert!(undo_again.error.is_none(), "{:?}", undo_again.error);
    assert_eq!(undo_again.restored, 0);
    assert!(
        undo_again.skipped_changed.is_empty(),
        "{:?}",
        undo_again.skipped_changed
    );
    assert_eq!(undo_again.skipped_unrecorded, vec![second.to.clone()]);
    assert_eq!(fs::read(&second.to).unwrap(), second_original);

    // Once the user returns the second file as well, undo settles both cleanly.
    fs::rename(&second.to, &second.from).unwrap();
    let undo_done = apply::undo(&mut journal, &TagSeal);
    assert!(undo_done.error.is_none(), "{:?}", undo_done.error);
    assert!(undo_done.skipped_changed.is_empty());
    assert!(undo_done.skipped_unrecorded.is_empty());
    assert_eq!(journal.entries[0].state, EntryState::Held);
    assert_eq!(journal.entries[1].state, EntryState::Held);
    assert!(is_finished(&journal));
    assert!(!apply::has_undo_work(&journal, &TagSeal));
}

/// A contender completes its own link-then-unlink move of the same file
/// while this run is at its fallback link. The run's link fails EEXIST and the
/// destination is the source's own inode, so (linux.rs move_with / macOS
/// link_unlink_at) it returns copy-left at the destination with EEXIST.
#[cfg(unix)]
#[test]
fn a_link_refused_eexist_leaves_a_contenders_move_alone() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-eexist-first-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let (_, _, mut journal) = record_of_a_failed_first_move(&fixture, |from| {
        // The contender's completed move of the same file (same inode),
        // into the folder this run made, before this run's link is tried.
        let to = from
            .parent()
            .unwrap()
            .join("Screenshots")
            .join(from.file_name().unwrap());
        std::fs::rename(from, &to).unwrap();
        apply::copy_left_behind_for_tests(
            std::io::Error::from_raw_os_error(17),
            from.file_name().unwrap(),
        )
    });
    let e = journal.entries[0].clone();
    assert!(
        e.to.is_file() && !e.from.exists(),
        "the contender's file is at the destination"
    );
    let undo = apply::undo(&mut journal, &TagSeal);
    assert_eq!(undo.restored, 0, "undo took the contender's move back");
}

/// Another process's hard link at the destination; the run's
/// link fails EEXIST, apply keeps both names (copy-left at destination).
/// Undo must keep that other process's name.
#[cfg(unix)]
#[test]
fn undo_keeps_a_second_name_the_run_did_not_make() {
    use etude_core::journal::EntryState;
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-second-name-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let (_, _, mut journal) = record_of_a_failed_first_move(&fixture, |from| {
        apply::copy_left_behind_for_tests(
            std::io::Error::from_raw_os_error(17),
            from.file_name().unwrap(),
        )
    });
    let e = journal.entries[0].clone();
    std::fs::create_dir_all(e.to.parent().unwrap()).unwrap();
    std::fs::hard_link(&e.from, &e.to).unwrap();
    // The recorded EEXIST stop keeps undo out of the recovery branch.
    // The half-move test covers keeping both names with no stop recorded.
    assert_eq!(journal.metadata.stopped_before, Some(0));
    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert!(undo.move_notices.is_empty());
    assert_eq!(journal.entries[0].state, EntryState::Planned);
    assert!(e.to.exists(), "undo removed a name the run did not make");
    assert!(e.from.exists());
}

/// The "stopped part-way" case of docs/undo-and-journals.md, on a volume
/// that moves by link then unlink. The attempt moved the first file; the
/// contender completes its own move of the second while this attempt is at
/// its fallback link, which fails EEXIST with the source's own inode at the
/// destination (linux.rs move_with returns copy-left there).
#[cfg(unix)]
#[test]
fn a_link_refused_eexist_part_way_leaves_a_contenders_move_alone() {
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!("etudes-eexist-later-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let destinations: Vec<std::path::PathBuf> = bound
        .groups
        .iter()
        .flat_map(|group| {
            group.members.iter().map(|member| {
                fixture
                    .0
                    .join(&group.name)
                    .join(member.file_name().unwrap())
            })
        })
        .collect();
    let mut contender = |index: usize, from: &std::path::Path| {
        (index == 1).then(|| {
            std::fs::rename(from, &destinations[1]).unwrap();
            apply::copy_left_behind_for_tests(
                std::io::Error::from_raw_os_error(17),
                from.file_name().unwrap(),
            )
        })
    };
    let failure = apply::apply_bound_with_faults_for_tests(
        &bound,
        &Fixture::context(),
        Some(&TagSeal),
        apply::ApplyFaults {
            inject_move_error: Some(&mut contender),
            ..Default::default()
        },
    )
    .expect_err("the beaten apply must not succeed");
    assert_eq!(failure.moved, 1);
    let id = failure.durable_journal_id.clone().unwrap();
    drop(failure);
    let mut journal = etude_core::journal::Journal::load_sealed("test", &id, &TagSeal).unwrap();
    let undo = apply::undo(&mut journal, &TagSeal);
    assert_eq!(
        undo.restored, 1,
        "undo moved a file this attempt never moved"
    );
    assert!(
        destinations[1].is_file(),
        "the contender's file left its place"
    );
}

/// A crash after the first move (no stop on record). A later entry the
/// run never reached has a destination in a folder that cannot be searched.
#[cfg(unix)]
#[test]
fn an_unreadable_place_of_a_never_started_entry_does_not_block_undo() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = state_lock();
    let state =
        std::env::temp_dir().join(format!("etudes-unreadable-later-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state.clone());
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    for group in &mut proposal.groups {
        group.accepted = true;
    }
    let bound = BoundPlan::from_live_plan(proposal, Fixture::context()).unwrap();
    let mut crash = |index: usize, _: &std::path::Path| {
        if index == 1 {
            panic!("crash before the second move")
        }
    };
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        apply::apply_bound_with_faults_for_tests(
            &bound,
            &Fixture::context(),
            Some(&TagSeal),
            apply::ApplyFaults {
                before_rename: Some(&mut crash),
                ..Default::default()
            },
        )
    }));
    assert!(crashed.is_err());
    let mut journal = etude_core::journal::Journal::latest_sealed("test", &TagSeal).unwrap();
    let locked = fixture.0.join("Locked");
    std::fs::create_dir(&locked).unwrap();
    let last = journal.entries.len() - 1;
    journal.entries[last].to = locked.join(journal.entries[last].to.file_name().unwrap());
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let undo = apply::undo(&mut journal, &TagSeal);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(undo.restored, 1, "the recorded move was not put back");
}

#[cfg(unix)]
#[test]
fn an_unrelated_hard_link_pair_does_not_settle_an_unrecorded_move() {
    use etude_core::journal::{EntryState, Journal, is_finished, prune_expired, prune_finished};
    use std::fs;
    use std::time::{Duration, SystemTime};
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!(
        "etudes-unrelated-hardlink-pair-{}",
        std::process::id()
    ));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state);
    let fixture = Fixture::new();
    let stash_ctx = BindingContext::new("stash", "1.0", "scheme-v1", "metadata-contract-v1");
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            whole_units: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    proposal.groups[0].name = ".stash-0".into();
    proposal.groups[0].members.truncate(2);
    proposal.groups[0].accepted = true;
    let bound = BoundPlan::from_plan(proposal, stash_ctx.clone()).unwrap();
    let report = apply::apply(&bound, &stash_ctx, Some(&TagSeal), None).unwrap();
    assert_eq!(report.moved, 2);

    let load = || Journal::load_sealed("stash", &report.journal_id, &TagSeal).unwrap();
    let path = load().path().unwrap();
    let raw = fs::read(&path).unwrap();
    let base_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    fs::write(&path, &raw[..4 + base_len]).unwrap();
    let mut journal = load();
    let [first, second] = journal.entries.clone().try_into().unwrap();
    fs::rename(&second.to, &second.from).unwrap();
    let parked = fixture.0.join("parked-first");
    fs::rename(&first.to, &parked).unwrap();
    fs::write(&first.from, b"unrelated replacement").unwrap();
    fs::hard_link(&first.from, &first.to).unwrap();

    let old_time = SystemTime::now() - Duration::from_secs(31 * 86_400);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old_time)
        .unwrap();

    assert!(!apply::open_entry_to_settle(&journal));
    assert_eq!(apply::unrecorded_moves(&journal), 1);
    assert!(apply::has_undo_work(&journal, &TagSeal));
    assert!(!is_finished(&journal));

    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 0);
    assert!(undo.move_notices.is_empty(), "{:?}", undo.move_notices);
    assert_eq!(undo.skipped_changed, vec![first.to.clone()]);
    assert_eq!(journal.entries[0].state, EntryState::Planned);
    assert_eq!(journal.entries[1].state, EntryState::Planned);
    assert!(!is_finished(&journal));
    assert_eq!(prune_expired(&TagSeal), 0);
    assert_eq!(prune_finished("stash", &TagSeal), 0);
    assert!(path.exists());
}

#[cfg(unix)]
#[test]
fn a_temporarily_absent_later_entry_stays_open_and_recovers_when_returned() {
    use etude_core::journal::{EntryState, Journal, is_finished};
    use std::fs;
    let _guard = state_lock();
    let state =
        std::env::temp_dir().join(format!("etudes-absent-later-entry-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state);

    // Settling entry 0 by restoring it must not mark a temporarily absent entry 1 Held.
    let fixture = Fixture::new();
    let stash_ctx = BindingContext::new("stash", "1.0", "scheme-v1", "metadata-contract-v1");
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            whole_units: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    proposal.groups[0].name = ".stash-0".into();
    proposal.groups[0].members.truncate(2);
    proposal.groups[0].accepted = true;
    let bound = BoundPlan::from_plan(proposal, stash_ctx.clone()).unwrap();
    let report = apply::apply(&bound, &stash_ctx, Some(&TagSeal), None).unwrap();
    let load = || Journal::load_sealed("stash", &report.journal_id, &TagSeal).unwrap();
    let path = load().path().unwrap();
    let raw = fs::read(&path).unwrap();
    let base_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    fs::write(&path, &raw[..4 + base_len]).unwrap();
    let mut journal = load();
    let [first, second] = journal.entries.clone().try_into().unwrap();
    let second_bytes = fs::read(&second.to).unwrap();
    let parked = fixture.0.join("parked-second");
    fs::rename(&second.to, &parked).unwrap();

    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 1);
    assert_eq!(undo.skipped_missing, vec![second.to.clone()]);
    assert_eq!(journal.entries[0].state, EntryState::Reversed);
    assert_eq!(journal.entries[1].state, EntryState::Planned);
    assert!(first.from.is_file());
    assert!(apply::has_missing_open_move(&journal));
    assert!(apply::has_undo_work(&journal, &TagSeal));
    assert!(!is_finished(&journal));

    fs::rename(&parked, &second.to).unwrap();
    let undo_second = apply::undo(&mut journal, &TagSeal);
    assert!(undo_second.error.is_none(), "{:?}", undo_second.error);
    assert_eq!(undo_second.restored, 1);
    assert_eq!(fs::read(&second.from).unwrap(), second_bytes);
    assert!(is_finished(&journal));

    // Settling entry 0 at its origin (`undo_entry` or full `undo`) must also keep
    // a temporarily absent entry 1 Planned so it recovers once returned.
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            whole_units: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    proposal.groups[0].name = ".stash-0".into();
    proposal.groups[0].members.truncate(2);
    proposal.groups[0].accepted = true;
    let bound = BoundPlan::from_plan(proposal, stash_ctx.clone()).unwrap();
    let report = apply::apply(&bound, &stash_ctx, Some(&TagSeal), None).unwrap();
    let load = || Journal::load_sealed("stash", &report.journal_id, &TagSeal).unwrap();
    let path = load().path().unwrap();
    let raw = fs::read(&path).unwrap();
    let base_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    fs::write(&path, &raw[..4 + base_len]).unwrap();
    let mut journal = load();
    let [first, second] = journal.entries.clone().try_into().unwrap();
    let second_bytes = fs::read(&second.to).unwrap();
    fs::rename(&first.to, &first.from).unwrap();
    let parked = fixture.0.join("parked-second-settle");
    fs::rename(&second.to, &parked).unwrap();

    let settled = apply::undo_entry(&mut journal, 0, &TagSeal).unwrap();
    assert!(settled.error.is_none(), "{:?}", settled.error);
    assert!(
        settled.skipped_missing.is_empty(),
        "{:?}",
        settled.skipped_missing
    );
    assert_eq!(journal.entries[0].state, EntryState::Held);
    assert_eq!(journal.entries[1].state, EntryState::Planned);
    assert!(apply::has_missing_open_move(&journal));
    assert!(!is_finished(&journal));

    let missing_report = apply::undo(&mut journal, &TagSeal);
    assert!(missing_report.error.is_none(), "{:?}", missing_report.error);
    assert_eq!(missing_report.skipped_missing, vec![second.to.clone()]);
    assert_eq!(journal.entries[1].state, EntryState::Planned);

    fs::rename(&parked, &second.to).unwrap();
    let recovered = apply::undo(&mut journal, &TagSeal);
    assert!(recovered.error.is_none(), "{:?}", recovered.error);
    assert_eq!(recovered.restored, 1);
    assert_eq!(fs::read(&second.from).unwrap(), second_bytes);
    assert!(is_finished(&journal));
}

#[cfg(unix)]
#[test]
fn a_missing_holding_folder_on_an_unrecorded_move_stays_unfinished_and_unpruned() {
    use etude_core::journal::{EntryState, Journal, is_finished, prune_expired, prune_finished};
    use std::fs;
    use std::time::{Duration, SystemTime};
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!(
        "etudes-missing-holding-folder-{}",
        std::process::id()
    ));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state);
    let fixture = Fixture::new();
    let stash_ctx = BindingContext::new("stash", "1.0", "scheme-v1", "metadata-contract-v1");
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            whole_units: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    proposal.groups[0].name = ".stash-0".into();
    proposal.groups[0].members.truncate(1);
    proposal.groups[0].accepted = true;
    let bound = BoundPlan::from_plan(proposal, stash_ctx.clone()).unwrap();
    let report = apply::apply(&bound, &stash_ctx, Some(&TagSeal), None).unwrap();
    let load = || Journal::load_sealed("stash", &report.journal_id, &TagSeal).unwrap();
    let path = load().path().unwrap();
    let raw = fs::read(&path).unwrap();
    let base_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    fs::write(&path, &raw[..4 + base_len]).unwrap();
    let mut journal = load();
    let e = journal.entries[0].clone();
    let original = fs::read(&e.to).unwrap();

    let holding = e.to.parent().unwrap();
    let aside = fixture.0.join("holding-aside");
    fs::rename(holding, &aside).unwrap();

    let old_time = SystemTime::now() - Duration::from_secs(31 * 86_400);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old_time)
        .unwrap();

    assert!(apply::has_missing_open_move(&journal));
    assert!(apply::has_undo_work(&journal, &TagSeal));
    assert!(!is_finished(&journal));
    assert_eq!(prune_expired(&TagSeal), 0);
    assert_eq!(prune_finished("stash", &TagSeal), 0);
    assert!(path.exists());

    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 0);
    assert_eq!(undo.skipped_missing, vec![e.to.clone()]);
    assert_eq!(journal.entries[0].state, EntryState::Planned);

    fs::rename(&aside, holding).unwrap();
    let undo_after = apply::undo(&mut journal, &TagSeal);
    assert!(undo_after.error.is_none(), "{:?}", undo_after.error);
    assert_eq!(undo_after.restored, 1);
    assert_eq!(fs::read(&e.from).unwrap(), original);
}

#[cfg(unix)]
#[test]
fn same_volume_recovery_and_reconciliation_reject_different_inode_regular_file() {
    use etude_core::journal::{EntryState, Journal, Method, mtime_seconds};
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    let _guard = state_lock();
    let state =
        std::env::temp_dir().join(format!("etudes-same-volume-inode-{}", std::process::id()));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state);
    let stash_ctx = BindingContext::new("stash", "1.0", "scheme-v1", "metadata-contract-v1");

    // 1. Same-volume unrecorded recovery must reject a timestamp-preserving copy
    //    (same bytes, size, and mtime, different inode) at `e.to`.
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            whole_units: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    proposal.groups[0].name = ".stash-0".into();
    proposal.groups[0].members.truncate(1);
    proposal.groups[0].accepted = true;
    let bound = BoundPlan::from_plan(proposal, stash_ctx.clone()).unwrap();
    let report = apply::apply(&bound, &stash_ctx, Some(&TagSeal), None).unwrap();
    let load = || Journal::load_sealed("stash", &report.journal_id, &TagSeal).unwrap();
    let path = load().path().unwrap();
    let raw = fs::read(&path).unwrap();
    let base_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    fs::write(&path, &raw[..4 + base_len]).unwrap();
    let mut journal = load();
    let e = journal.entries[0].clone();

    let parked = fixture.0.join("parked-genuine");
    fs::rename(&e.to, &parked).unwrap();
    let sibling = e.to.with_file_name("replacement-copy");
    fs::copy(&parked, &sibling).unwrap();
    let mtime = fs::symlink_metadata(&parked).unwrap().modified().unwrap();
    fs::File::options()
        .write(true)
        .open(&sibling)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(mtime))
        .unwrap();
    fs::rename(&sibling, &e.to).unwrap();
    let rep_md = fs::symlink_metadata(&e.to).unwrap();
    assert_eq!(
        rep_md.dev(),
        fs::symlink_metadata(e.from.parent().unwrap())
            .unwrap()
            .dev()
    );
    assert_ne!(rep_md.ino(), e.inode);
    assert_eq!(rep_md.len(), e.size);
    assert_eq!(mtime_seconds(&rep_md), e.mtime_secs);

    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 0);
    assert_eq!(undo.skipped_changed, vec![e.to.clone()]);
    assert!(!e.from.exists());
    assert_eq!(journal.entries[0].state, EntryState::Planned);

    // 2. Recorded Method::Rename reconciliation must also require matching inode at `e.from`.
    let fixture = Fixture::new();
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            whole_units: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    proposal.groups[0].name = ".stash-0".into();
    proposal.groups[0].members.truncate(1);
    proposal.groups[0].accepted = true;
    let bound = BoundPlan::from_plan(proposal, stash_ctx.clone()).unwrap();
    let report = apply::apply(&bound, &stash_ctx, Some(&TagSeal), None).unwrap();
    let mut journal = Journal::load_sealed("stash", &report.journal_id, &TagSeal).unwrap();
    let e = journal.entries[0].clone();
    assert_eq!(e.method, Method::Rename);

    let mtime = fs::symlink_metadata(&e.to).unwrap().modified().unwrap();
    let sibling = e.from.with_file_name("origin-copy");
    fs::copy(&e.to, &sibling).unwrap();
    fs::File::options()
        .write(true)
        .open(&sibling)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(mtime))
        .unwrap();
    fs::remove_file(&e.to).unwrap();
    fs::rename(&sibling, &e.from).unwrap();
    let origin_md = fs::symlink_metadata(&e.from).unwrap();
    assert_ne!(origin_md.ino(), e.inode);
    assert_eq!(origin_md.len(), e.size);
    assert_eq!(mtime_seconds(&origin_md), e.mtime_secs);

    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 0);
    assert!(undo.reconciled.is_empty(), "{:?}", undo.reconciled);
    assert_eq!(undo.skipped_missing, vec![e.to.clone()]);
    assert_eq!(journal.entries[0].state, EntryState::Moved);
}

#[cfg(unix)]
#[test]
fn a_missing_holding_folder_with_occupied_origin_stays_unfinished_and_unpruned() {
    use etude_core::journal::{EntryState, Journal, is_finished, prune_expired, prune_finished};
    use std::fs;
    use std::time::{Duration, SystemTime};
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!(
        "etudes-missing-holding-occupied-{}",
        std::process::id()
    ));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state);
    let fixture = Fixture::new();
    let stash_ctx = BindingContext::new("stash", "1.0", "scheme-v1", "metadata-contract-v1");
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            whole_units: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    proposal.groups[0].name = ".stash-0".into();
    proposal.groups[0].members.truncate(1);
    proposal.groups[0].accepted = true;
    let bound = BoundPlan::from_plan(proposal, stash_ctx.clone()).unwrap();
    let report = apply::apply(&bound, &stash_ctx, Some(&TagSeal), None).unwrap();
    let load = || Journal::load_sealed("stash", &report.journal_id, &TagSeal).unwrap();
    let path = load().path().unwrap();
    let raw = fs::read(&path).unwrap();
    let base_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    fs::write(&path, &raw[..4 + base_len]).unwrap();
    let mut journal = load();
    let e = journal.entries[0].clone();
    let original = fs::read(&e.to).unwrap();

    // Move holding folder aside AND place an unrelated replacement file at the origin.
    let holding = e.to.parent().unwrap();
    let aside = fixture.0.join("holding-aside");
    fs::rename(holding, &aside).unwrap();
    fs::write(&e.from, b"unrelated replacement").unwrap();

    let old_time = SystemTime::now() - Duration::from_secs(31 * 86_400);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old_time)
        .unwrap();

    assert!(apply::has_missing_open_move(&journal));
    assert!(apply::has_undo_work(&journal, &TagSeal));
    assert!(!is_finished(&journal));
    assert_eq!(prune_expired(&TagSeal), 0);
    assert_eq!(prune_finished("stash", &TagSeal), 0);
    assert!(path.exists());

    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 0);
    assert_eq!(undo.skipped_missing, vec![e.to.clone()]);
    assert_eq!(journal.entries[0].state, EntryState::Planned);

    fs::remove_file(&e.from).unwrap();
    fs::rename(&aside, holding).unwrap();
    let undo_after = apply::undo(&mut journal, &TagSeal);
    assert!(undo_after.error.is_none(), "{:?}", undo_after.error);
    assert_eq!(undo_after.restored, 1);
    assert_eq!(fs::read(&e.from).unwrap(), original);
}

#[cfg(unix)]
#[test]
fn incomplete_undo_retains_empty_holding_directory_for_retry() {
    use etude_core::journal::{EntryState, Journal};
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    let _guard = state_lock();
    let state = std::env::temp_dir().join(format!(
        "etudes-retain-holding-retry-{}",
        std::process::id()
    ));
    unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
    let _state_cleanup = StateDir(state);
    let fixture = Fixture::new();
    let stash_ctx = BindingContext::new("stash", "1.0", "scheme-v1", "metadata-contract-v1");
    let out = scan::scan(
        &fixture.0,
        &ScanConfig {
            grace: None,
            whole_units: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut proposal = plan::build(&out);
    proposal.groups[0].name = ".stash-0".into();
    proposal.groups[0].members.truncate(1);
    proposal.groups[0].accepted = true;
    let bound = BoundPlan::from_plan(proposal, stash_ctx.clone()).unwrap();
    let report = apply::apply(&bound, &stash_ctx, Some(&TagSeal), None).unwrap();
    let mut journal = Journal::load_sealed("stash", &report.journal_id, &TagSeal).unwrap();
    let e = journal.entries[0].clone();
    let original = fs::read(&e.to).unwrap();
    let holding = e.to.parent().unwrap();
    let holding_ino = fs::symlink_metadata(holding).unwrap().ino();

    // Move the only held file aside; holding becomes empty.
    let aside = fixture.0.join("moved-aside");
    fs::rename(&e.to, &aside).unwrap();

    let undo = apply::undo(&mut journal, &TagSeal);
    assert!(undo.error.is_none(), "{:?}", undo.error);
    assert_eq!(undo.restored, 0);
    assert_eq!(undo.directories_left_for_journals, 0);
    assert_eq!(undo.skipped_missing, vec![e.to.clone()]);
    assert_eq!(journal.entries[0].state, EntryState::Moved);
    assert_eq!(
        fs::symlink_metadata(holding).unwrap().ino(),
        holding_ino,
        "incomplete undo removed its own holding directory"
    );

    // Return the genuine file and retry: undo restores and now removes the empty holding directory.
    fs::rename(&aside, &e.to).unwrap();
    let retry = apply::undo(&mut journal, &TagSeal);
    assert!(retry.error.is_none(), "{:?}", retry.error);
    assert_eq!(retry.restored, 1);
    assert_eq!(journal.entries[0].state, EntryState::Reversed);
    assert_eq!(fs::read(&e.from).unwrap(), original);
    assert!(!holding.exists());
}
