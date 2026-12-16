//! A folder that differs from a group's folder only by case, such as `images`
//! beside `Images`. A volume that ignores case opens one for the other, and
//! sweep must see that when it plans, not part way through an apply. Each test
//! states what both kinds of volume must do.

#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;
use std::path::PathBuf;
use std::process::{Output, Stdio};
use std::time::{Duration, SystemTime};

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    folds: bool,
}

impl Fixture {
    /// Three PDFs and three PNGs, so `Documents` moves before `Images`.
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "sweep-spelling-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("selected");
        std::fs::create_dir_all(&root).unwrap();
        for i in 1..=3 {
            std::fs::write(root.join(format!("report-{i}.pdf")), format!("pdf {i}")).unwrap();
            std::fs::write(root.join(format!("picture-{i}.png")), format!("png {i}")).unwrap();
        }
        let root = root.canonicalize().unwrap();
        std::fs::write(root.join(".probe"), b"").unwrap();
        let folds = root.join(".PROBE").exists();
        std::fs::remove_file(root.join(".probe")).unwrap();
        Self { base, root, folds }
    }

    fn run(&self, arguments: &[&str]) -> Output {
        let old = SystemTime::now() - Duration::from_secs(10 * 86_400);
        for entry in std::fs::read_dir(&self.root).unwrap().flatten() {
            let file = entry.file_type().unwrap().is_file();
            // Only before a plan exists: a changed time would make it stale.
            if file && arguments.contains(&"--plan") {
                std::fs::File::options()
                    .write(true)
                    .open(entry.path())
                    .unwrap()
                    .set_modified(old)
                    .unwrap();
            }
        }
        test_tool::keyed_tool(env!("CARGO_BIN_EXE_sweep"))
            .args(arguments)
            .env("ETUDE_STATE_DIR", self.base.join("state"))
            .env("ETUDE_JOURNAL_KEY", "42".repeat(32))
            .env("SWEEP_GRACE_SECS", "0")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn root(&self) -> &str {
        self.root.to_str().unwrap()
    }

    fn plan(&self, extra: &[&str]) -> Output {
        let mut arguments = vec![self.root(), "--plan", "--json"];
        arguments.extend(extra);
        self.run(&arguments)
    }

    fn apply(&self, planned: &Output) -> Output {
        let text = text(planned);
        let at = text.find("\"plan_id\":\"").expect("a saved plan") + 11;
        let id = &text[at..at + 18];
        self.run(&["apply", "--plan-id", id, "--yes", "--json"])
    }

    fn names(&self, folder: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.root.join(folder))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn both(output: &Output) -> String {
    format!(
        "{}{}",
        text(output),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn a_folder_in_another_case_is_the_group_folder_and_every_file_moves() {
    let fixture = Fixture::new("reuse");
    std::fs::create_dir(fixture.root.join("images")).unwrap();
    let planned = fixture.plan(&[]);
    assert!(planned.status.success(), "{}", both(&planned));
    let expected = if fixture.folds { "images" } else { "Images" };
    assert!(
        text(&planned).contains(&format!("\"name\":\"{expected}\"")),
        "{}",
        text(&planned)
    );
    let applied = fixture.apply(&planned);
    assert!(applied.status.success(), "{}", both(&applied));
    assert_eq!(fixture.names(expected).len(), 3);
    assert_eq!(fixture.names("Documents").len(), 3);
    let undone = fixture.run(&["undo", fixture.root()]);
    assert!(undone.status.success(), "{}", both(&undone));
    assert!(fixture.root.join("images").is_dir(), "undo kept the folder");
    assert!(fixture.root.join("picture-1.png").is_file());
}

#[test]
fn an_intent_naming_a_folder_in_another_case_reuses_it() {
    let fixture = Fixture::new("intent-reuse");
    std::fs::create_dir(fixture.root.join("images")).unwrap();
    let planned = fixture.plan(&["--intent", "picture into Images"]);
    assert!(planned.status.success(), "{}", both(&planned));
    let applied = fixture.apply(&planned);
    assert!(applied.status.success(), "{}", both(&applied));
    assert_eq!(fixture.names("images").len(), 3);
}

#[test]
fn an_intent_that_fails_the_check_saves_no_plan() {
    let fixture = Fixture::new("intent-refused");
    std::fs::write(fixture.root.join("Finance"), b"a file, not a folder").unwrap();
    let planned = fixture.plan(&["--intent", "report into Finance"]);
    assert_eq!(planned.status.code(), Some(2), "{}", both(&planned));
    let out = text(&planned);
    assert!(out.contains("\"status\":\"refused\""), "{out}");
    assert!(out.contains("destination_exists"), "{out}");
    assert!(!out.contains("\"plan_id\""), "{out}");
    assert!(
        !fixture.base.join("state/plans").exists()
            || std::fs::read_dir(fixture.base.join("state/plans"))
                .unwrap()
                .next()
                .is_none(),
        "no plan was cached"
    );
    assert!(fixture.root.join("report-1.pdf").is_file());
}

#[test]
fn a_trailing_dot_or_a_sentence_tail_is_not_reported_as_an_extension() {
    let fixture = Fixture::new("extensions");
    for name in ["note.", "notes. linear, jira, and notion", "model.xyz"] {
        std::fs::write(fixture.root.join(name), b"synthetic").unwrap();
    }
    let planned = fixture.plan(&[]);
    let out = text(&planned);
    assert!(out.contains("\"unknown_extensions\":{\"xyz\":1}"), "{out}");
    assert!(out.contains("\"extensions\":[\"xyz\"]"), "{out}");
}

fn save_preference(fixture: &Fixture, extension: &str, folder: &str) {
    use std::os::unix::fs::PermissionsExt;
    let state = fixture.base.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let file = state.join("sweep-preferences.toml");
    std::fs::write(
        &file,
        format!(
            "schema_version = 1\n\n[[rules]]\nextension = \"{extension}\"\naction = \"move\"\nfolder = \"{folder}\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn a_saved_folder_in_another_case_joins_the_group_only_where_case_is_ignored() {
    let fixture = Fixture::new("saved-case");
    std::fs::create_dir(fixture.root.join("images")).unwrap();
    if !fixture.folds {
        std::fs::create_dir(fixture.root.join("Images")).unwrap();
    }
    save_preference(&fixture, "pdf", "images");
    let planned = fixture.plan(&[]);
    assert!(planned.status.success(), "{}", both(&planned));
    let applied = fixture.apply(&planned);
    assert!(applied.status.success(), "{}", both(&applied));
    if fixture.folds {
        // One folder under both names: the six files share it.
        assert_eq!(fixture.names("images").len(), 6, "{}", both(&applied));
    } else {
        // Two folders: the saved one takes the PDFs, the built-in one the PNGs.
        let saved = fixture.names("images");
        let built_in = fixture.names("Images");
        assert_eq!(saved.len(), 3, "{saved:?} {built_in:?}");
        assert!(saved.iter().all(|name| name.ends_with(".pdf")), "{saved:?}");
        assert_eq!(built_in.len(), 3, "{saved:?} {built_in:?}");
        assert!(
            built_in.iter().all(|name| name.ends_with(".png")),
            "{built_in:?}"
        );
    }
}

#[test]
fn an_intent_typed_composed_takes_a_folder_spelled_decomposed() {
    let fixture = Fixture::new("intent-composition");
    let decomposed = "Cafe\u{301}";
    let composed = "Caf\u{e9}";
    std::fs::create_dir(fixture.root.join(decomposed)).unwrap();
    let one_folder = fixture.root.join(composed).exists();
    let planned = fixture.plan(&["--intent", &format!("report into {composed}")]);
    assert!(planned.status.success(), "{}", both(&planned));
    let applied = fixture.apply(&planned);
    assert!(applied.status.success(), "{}", both(&applied));
    let on_disk: Vec<String> = std::fs::read_dir(&fixture.root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("Caf"))
        .collect();
    if one_folder {
        // The volume opens one for the other: the folder there is used as it
        // is spelled, and no second one is made.
        assert_eq!(on_disk, [decomposed]);
        assert_eq!(fixture.names(decomposed).len(), 3);
    } else {
        // Two names: the one the caller wrote is made beside the other.
        assert_eq!(on_disk.len(), 2, "{on_disk:?}");
        assert_eq!(fixture.names(composed).len(), 3);
        assert!(fixture.names(decomposed).is_empty());
    }
}

#[test]
fn a_map_folder_in_another_case_is_refused_only_where_case_is_ignored() {
    let fixture = Fixture::new("map-case");
    std::fs::create_dir(fixture.root.join("Keep")).unwrap();
    for i in 1..=3 {
        std::fs::write(fixture.root.join(format!("model-{i}.xyz")), b"synthetic").unwrap();
    }
    let planned = fixture.plan(&["--map", "xyz=keep"]);
    if fixture.folds {
        assert_eq!(planned.status.code(), Some(2), "{}", both(&planned));
        assert!(
            both(&planned).contains("only by spelling"),
            "{}",
            both(&planned)
        );
    } else {
        assert!(planned.status.success(), "{}", both(&planned));
        let applied = fixture.apply(&planned);
        assert!(applied.status.success(), "{}", both(&applied));
        assert_eq!(fixture.names("keep").len(), 3);
        assert!(fixture.names("Keep").is_empty());
    }
}

#[test]
fn only_takes_a_group_by_the_other_spelling_of_its_folder_where_case_is_ignored() {
    let fixture = Fixture::new("only-case");
    std::fs::create_dir(fixture.root.join("images")).unwrap();
    if !fixture.folds {
        // Here `Images` is a folder of its own, and the group's own name.
        return;
    }
    let out = fixture.run(&["apply", fixture.root(), "--only", "Images", "--yes"]);
    assert!(out.status.success(), "{}", both(&out));
    assert_eq!(fixture.names("images").len(), 3);
    assert!(
        fixture.root.join("report-1.pdf").is_file(),
        "only the one group moved"
    );
}

#[test]
fn an_intent_that_matches_no_file_saves_no_plan() {
    let fixture = Fixture::new("intent-nothing");
    let planned = fixture.plan(&["--intent", "invoices into Finance"]);
    assert_eq!(planned.status.code(), Some(2), "{}", both(&planned));
    let out = text(&planned);
    assert!(out.contains("\"status\":\"refused\""), "{out}");
    assert!(!out.contains("\"plan_id\""), "{out}");
    assert!(
        both(&planned).contains("the intent matches no file here"),
        "{}",
        both(&planned)
    );
    assert!(
        !fixture.base.join("state/plans").exists()
            || std::fs::read_dir(fixture.base.join("state/plans"))
                .unwrap()
                .next()
                .is_none(),
        "no plan was cached"
    );
}

#[test]
fn an_intent_can_name_files_by_their_kind() {
    let fixture = Fixture::new("intent-kind");
    let planned = fixture.plan(&["--intent", "pdfs into Papers"]);
    assert!(planned.status.success(), "{}", both(&planned));
    let applied = fixture.apply(&planned);
    assert!(applied.status.success(), "{}", both(&applied));
    assert_eq!(fixture.names("Papers").len(), 3);
}

#[test]
fn a_file_holding_another_groups_folder_name_does_not_refuse_the_intent() {
    let fixture = Fixture::new("intent-blocked-elsewhere");
    std::fs::write(fixture.root.join("Images"), b"a file, not a folder").unwrap();
    let planned = fixture.plan(&["--intent", "report into Finance"]);
    assert!(planned.status.success(), "{}", both(&planned));
    let applied = fixture.apply(&planned);
    assert!(applied.status.success(), "{}", both(&applied));
    assert_eq!(fixture.names("Finance").len(), 3);
    assert!(fixture.root.join("Images").is_file());
    assert!(fixture.root.join("picture-1.png").is_file());
}

#[test]
fn the_built_in_proposer_never_files_into_a_package_or_a_project() {
    let fixture = Fixture::new("unit-folders");
    std::fs::create_dir_all(fixture.root.join("Fake Tool.app/Contents")).unwrap();
    std::fs::create_dir(fixture.root.join("ledger")).unwrap();
    std::fs::write(fixture.root.join("ledger/Cargo.toml"), "[package]\n").unwrap();
    std::fs::write(fixture.root.join("tool.xyz"), "no group of its own").unwrap();
    std::fs::write(fixture.root.join("ledger.xyz"), "no group of its own").unwrap();
    // A plain folder still takes its file: one package beside it must not
    // cost the whole proposal.
    std::fs::create_dir(fixture.root.join("minutes")).unwrap();
    std::fs::write(fixture.root.join("minutes.xyz"), "no group of its own").unwrap();
    let planned = fixture.plan(&["--proposer", "builtin"]);
    assert!(planned.status.success(), "{}", both(&planned));
    let out = text(&planned);
    assert!(!out.contains("\"name\":\"Fake Tool.app\""), "{out}");
    assert!(!out.contains("\"name\":\"ledger\""), "{out}");
    assert!(out.contains("\"name\":\"minutes\""), "{out}");
    let refused = fixture.plan(&["--intent", "tool into Fake Tool.app"]);
    assert_eq!(refused.status.code(), Some(2), "{}", both(&refused));
    assert!(both(&refused).contains("one item"), "{}", both(&refused));
    assert!(fixture.root.join("tool.xyz").is_file());
}

#[test]
fn an_intent_whose_file_cannot_go_where_asked_saves_no_plan() {
    // `Documents` is where sweep's own plan puts the reports: the intent
    // changes nothing there, and the taken name must still refuse the run.
    for (intent, folder) in [
        ("report into Papers", "Papers"),
        ("report into Papers, picture into Pics", "Papers"),
        ("report into Documents", "Documents"),
    ] {
        let fixture = Fixture::new("intent-name-taken");
        std::fs::create_dir(fixture.root.join(folder)).unwrap();
        std::fs::write(fixture.root.join(folder).join("report-1.pdf"), "there").unwrap();
        let planned = fixture.plan(&["--intent", intent]);
        assert_eq!(
            planned.status.code(),
            Some(2),
            "{intent}: {}",
            both(&planned)
        );
        let out = text(&planned);
        assert!(out.contains("\"status\":\"refused\""), "{intent}: {out}");
        assert!(out.contains("destination_exists"), "{intent}: {out}");
        assert!(!out.contains("\"plan_id\""), "{intent}: {out}");
    }
}

#[test]
fn an_intent_names_each_of_two_folders_that_differ_by_case_by_its_own_name() {
    let fixture = Fixture::new("intent-exact");
    if fixture.folds {
        return;
    }
    std::fs::create_dir(fixture.root.join("Papers")).unwrap();
    std::fs::create_dir(fixture.root.join("papers")).unwrap();
    let planned = fixture.plan(&["--intent", "report into papers"]);
    assert!(planned.status.success(), "{}", both(&planned));
    let applied = fixture.apply(&planned);
    assert!(applied.status.success(), "{}", both(&applied));
    assert_eq!(fixture.names("papers").len(), 3);
    assert!(fixture.names("Papers").is_empty());
}

#[test]
fn a_group_folder_that_holds_a_project_does_not_refuse_an_intent_about_other_files() {
    let fixture = Fixture::new("intent-project-group");
    std::fs::create_dir(fixture.root.join("Documents")).unwrap();
    std::fs::write(fixture.root.join("Documents/package.json"), "{}").unwrap();
    let planned = fixture.plan(&["--intent", "picture into Pics"]);
    assert!(planned.status.success(), "{}", both(&planned));
    let applied = fixture.apply(&planned);
    assert!(applied.status.success(), "{}", both(&applied));
    assert_eq!(fixture.names("Pics").len(), 3);
    assert!(fixture.root.join("report-1.pdf").is_file());
}

#[test]
fn an_intent_that_agrees_with_the_plan_still_leaves_a_project_group_alone() {
    for arguments in [
        vec!["--intent", "picture into Images"],
        vec!["--proposer", "builtin"],
    ] {
        let fixture = Fixture::new("intent-agrees-project");
        std::fs::create_dir(fixture.root.join("Documents")).unwrap();
        std::fs::write(fixture.root.join("Documents/package.json"), "{}").unwrap();
        let planned = fixture.plan(&arguments);
        assert!(planned.status.success(), "{}", both(&planned));
        let applied = fixture.apply(&planned);
        assert!(applied.status.success(), "{}", both(&applied));
        assert_eq!(fixture.names("Images").len(), 3, "{arguments:?}");
        assert_eq!(
            fixture.names("Documents"),
            ["package.json"],
            "{arguments:?}"
        );
        assert!(fixture.root.join("report-1.pdf").is_file(), "{arguments:?}");
    }
}

// A package or a project folder is one item whichever rule names it: sweep's
// own groups, `--map`, a saved preference. None of them files into one.
#[test]
fn sweeps_own_plan_never_files_into_a_project_folder() {
    let fixture = Fixture::new("plain-project");
    std::fs::create_dir(fixture.root.join("Documents")).unwrap();
    std::fs::write(fixture.root.join("Documents/package.json"), "{}").unwrap();
    // The plan says why the PDFs stay, and does not say they would move.
    let shown = fixture.run(&[fixture.root(), "--plan"]);
    assert!(
        text(&shown).contains("Documents here is a package or a project folder"),
        "{}",
        text(&shown)
    );
    assert!(!text(&shown).contains("already here"), "{}", text(&shown));
    let planned = fixture.plan(&[]);
    assert!(planned.status.success(), "{}", both(&planned));
    assert!(
        !text(&planned).contains("\"name\":\"Documents\""),
        "{}",
        text(&planned)
    );
    let applied = fixture.apply(&planned);
    assert!(applied.status.success(), "{}", both(&applied));
    assert_eq!(fixture.names("Images").len(), 3);
    assert_eq!(fixture.names("Documents"), ["package.json"]);
    for i in 1..=3 {
        assert!(fixture.root.join(format!("report-{i}.pdf")).is_file());
    }
}

#[test]
fn a_map_into_a_package_or_a_project_is_refused() {
    let fixture = Fixture::new("map-unit");
    std::fs::create_dir(fixture.root.join("ledger")).unwrap();
    std::fs::write(fixture.root.join("ledger/Cargo.toml"), "[package]\n").unwrap();
    for i in 1..=3 {
        std::fs::write(fixture.root.join(format!("entry-{i}.xyz")), "entry").unwrap();
    }
    for folder in ["ledger", "Fake Tool.app", "Deck.key"] {
        let refused = fixture.plan(&["--map", &format!("xyz={folder}")]);
        assert_eq!(refused.status.code(), Some(2), "{}", both(&refused));
        assert!(
            both(&refused).contains("one item"),
            "{folder}: {}",
            both(&refused)
        );
        assert!(!text(&refused).contains("\"plan_id\""), "{folder}");
    }
    assert_eq!(fixture.names("ledger"), ["Cargo.toml"]);
    assert!(!fixture.root.join("Fake Tool.app").exists());
    assert!(fixture.root.join("entry-1.xyz").is_file());
}

#[test]
fn a_saved_preference_never_files_into_a_package_or_a_project() {
    for folder in ["ledger", "Notes.app"] {
        let fixture = Fixture::new("saved-unit");
        std::fs::create_dir(fixture.root.join("ledger")).unwrap();
        std::fs::write(fixture.root.join("ledger/Cargo.toml"), "[package]\n").unwrap();
        save_preference(&fixture, "pdf", folder);
        let planned = fixture.plan(&[]);
        assert!(planned.status.success(), "{}", both(&planned));
        let out = text(&planned);
        assert!(out.contains("\"set_aside\":1"), "{folder}: {out}");
        assert!(!out.contains(&format!("\"name\":\"{folder}\"")), "{out}");
        let applied = fixture.apply(&planned);
        assert!(applied.status.success(), "{}", both(&applied));
        assert_eq!(fixture.names("ledger"), ["Cargo.toml"], "{folder}");
        assert!(!fixture.root.join("Notes.app").exists(), "{folder}");
        // Set aside, the rule's files fall to sweep's own group.
        assert_eq!(fixture.names("Documents").len(), 3, "{folder}");
    }
}

#[test]
fn a_folder_that_became_a_project_after_the_plan_takes_no_files() {
    let fixture = Fixture::new("late-project");
    std::fs::create_dir(fixture.root.join("Documents")).unwrap();
    let planned = fixture.plan(&[]);
    assert!(planned.status.success(), "{}", both(&planned));
    assert!(text(&planned).contains("\"name\":\"Documents\""));
    std::fs::write(fixture.root.join("Documents/package.json"), "{}").unwrap();
    let applied = fixture.apply(&planned);
    assert_eq!(applied.status.code(), Some(2), "{}", both(&applied));
    // The saved plan is checked against the folder first, and that check
    // already sees the change. The engine's own refusal of such a folder is
    // tested in etude-core.
    assert!(
        both(&applied).contains("Nothing was moved"),
        "{}",
        both(&applied)
    );
    assert_eq!(fixture.names("Documents"), ["package.json"]);
    assert!(!fixture.root.join("Images").exists(), "nothing moved");
    for i in 1..=3 {
        assert!(fixture.root.join(format!("report-{i}.pdf")).is_file());
        assert!(fixture.root.join(format!("picture-{i}.png")).is_file());
    }
}

// The scan names the folder that kept each file out. A screenshot left out
// because `Screenshots` is a project is not explained as too few images.
#[test]
fn a_scan_names_the_folder_that_takes_no_files() {
    for (folder, files) in [
        (
            "Screenshots",
            [
                "Screenshot 2026-01-01 at 10.00.00.png",
                "Screenshot 2026-01-02 at 10.00.00.png",
                "Screenshot 2026-01-03 at 10.00.00.png",
            ],
        ),
        ("Installers", ["tool-1.dmg", "tool-2.dmg", "tool-3.dmg"]),
    ] {
        let fixture = Fixture::new("held-by-folder");
        std::fs::create_dir(fixture.root.join(folder)).unwrap();
        std::fs::write(fixture.root.join(folder).join("package.json"), "{}").unwrap();
        for name in files {
            std::fs::write(fixture.root.join(name), name).unwrap();
        }
        let shown = fixture.run(&[fixture.root(), "--plan"]);
        let out = text(&shown);
        assert!(
            out.contains(&format!(
                "3 files would go to {folder}, but {folder} here is a package or a project folder"
            )),
            "{out}"
        );
        // The three ordinary PNGs still have their group, and no line says
        // a held file waits for an Images folder.
        assert!(!out.contains("would go to Images"), "{out}");
        assert!(out.contains("Images"), "{out}");
        for name in files {
            assert!(fixture.root.join(name).is_file(), "{name}");
        }
        assert_eq!(fixture.names(folder), ["package.json"]);
    }
}

// A folder the user may write but not list still takes files, as it always
// has: not being able to ask what it holds does not make it a project.
#[test]
fn a_folder_that_cannot_be_listed_still_takes_files() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new("write-only-folder");
    let inbox = fixture.root.join("inbox");
    std::fs::create_dir(&inbox).unwrap();
    for i in 1..=3 {
        std::fs::write(fixture.root.join(format!("entry-{i}.xyz")), "entry").unwrap();
    }
    std::fs::set_permissions(&inbox, std::fs::Permissions::from_mode(0o300)).unwrap();
    let planned = fixture.plan(&["--map", "xyz=inbox"]);
    let applied = planned.status.success().then(|| fixture.apply(&planned));
    std::fs::set_permissions(&inbox, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(planned.status.success(), "{}", both(&planned));
    let applied = applied.unwrap();
    assert!(applied.status.success(), "{}", both(&applied));
    assert_eq!(fixture.names("inbox").len(), 3);
}

// A proposal may place a file that a project folder kept out of sweep's own
// group. The scan then counts only the files that still stay.
#[test]
fn a_file_a_proposal_places_is_not_counted_as_kept_out() {
    let fixture = Fixture::new("held-then-placed");
    std::fs::create_dir(fixture.root.join("Screenshots")).unwrap();
    std::fs::write(fixture.root.join("Screenshots/package.json"), "{}").unwrap();
    for name in [
        "Screenshot 2026-01-01 at 10.00.00 alpha.png",
        "Screenshot 2026-01-02 at 10.00.00.png",
        "Screenshot 2026-01-03 at 10.00.00.png",
    ] {
        std::fs::write(fixture.root.join(name), name).unwrap();
    }
    let shown = fixture.run(&[fixture.root(), "--plan", "--intent", "alpha into Pictures"]);
    assert!(shown.status.success(), "{}", both(&shown));
    let out = text(&shown);
    assert!(
        out.contains("2 files would go to Screenshots, but Screenshots here is"),
        "{out}"
    );
    assert!(!out.contains("3 files would go to Screenshots"), "{out}");
}

// A media library (`.fcpbundle`, `.band`, `.logicx`) is one item, though the
// OS may not say so: nothing is filed inside it, by any rule.
#[test]
fn a_media_library_takes_no_files() {
    for library in ["wedding.fcpbundle", "Song.band", "Mix.logicx"] {
        let fixture = Fixture::new("media-library");
        let stem = library.split('.').next().unwrap();
        std::fs::create_dir(fixture.root.join(library)).unwrap();
        std::fs::write(fixture.root.join(library).join("Settings.plist"), "x").unwrap();
        for name in [format!("{stem} notes.xyz"), format!("{stem} list.xyz")] {
            std::fs::write(fixture.root.join(name), "entry").unwrap();
        }
        let proposed = fixture.plan(&["--proposer", "builtin"]);
        assert!(
            !text(&proposed).contains(&format!("\"name\":\"{library}\"")),
            "{library}: {}",
            text(&proposed)
        );
        let mapped = fixture.plan(&["--map", &format!("xyz={library}")]);
        assert_eq!(
            mapped.status.code(),
            Some(2),
            "{library}: {}",
            both(&mapped)
        );
        let asked = fixture.plan(&["--intent", &format!("{stem} into {library}")]);
        assert_eq!(asked.status.code(), Some(2), "{library}: {}", both(&asked));
        assert_eq!(fixture.names(library), ["Settings.plist"], "{library}");
    }
}

// A file a saved `skip` rule keeps is kept by the rule. It is not also
// counted as waiting for a project folder, so the reason prints once, and
// the JSON names the folder that kept the others out.
#[test]
fn a_skip_rule_beside_a_project_folder_gives_each_file_one_reason() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new("skip-beside-project");
    std::fs::create_dir(fixture.root.join("Documents")).unwrap();
    std::fs::write(fixture.root.join("Documents/package.json"), "{}").unwrap();
    let state = fixture.base.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let file = state.join("sweep-preferences.toml");
    std::fs::write(
        &file,
        "schema_version = 1\n\n[[rules]]\nname_contains = \"report-1\"\naction = \"skip\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let shown = fixture.run(&[fixture.root(), "--plan"]);
    let out = text(&shown);
    assert_eq!(out.matches("would go to Documents").count(), 1, "{out}");
    assert!(
        out.contains("2 files would go to Documents, but Documents here is"),
        "{out}"
    );
    let json = text(&fixture.plan(&[]));
    assert!(
        json.contains("\"held_by_folder\":[{\"folder\":\"Documents\",\"count\":2}]"),
        "{json}"
    );
    assert!(fixture.root.join("report-1.pdf").is_file());
}

// A plan a proposal made has the proposal's groups. A file it did not place
// is said to be not placed, not explained by its kind as if sweep's own
// rule had left it.
#[test]
fn a_file_a_proposal_leaves_is_not_explained_by_its_kind() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new("proposal-leaves");
    let proposer = fixture.base.join("one-file");
    std::fs::write(
        &proposer,
        "#!/bin/sh\nrequest=$(cat)\n\
         digest=$(printf '%s' \"$request\" | sed -n 's/.*\"plan_digest\":\"\\([0-9a-f]*\\)\".*/\\1/p')\n\
         printf '{\"schema_version\":1,\"plan_digest\":\"%s\",\"rest\":\"leave\",\"decisions\":[{\"item\":\"i-000000\",\"folder\":\"Papers\",\"mode\":\"allow_create\"}]}' \"$digest\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&proposer, std::fs::Permissions::from_mode(0o700)).unwrap();
    let shown = fixture.run(&[
        fixture.root(),
        "--plan",
        "--proposer",
        proposer.to_str().unwrap(),
    ]);
    assert!(shown.status.success(), "{}", both(&shown));
    let out = text(&shown);
    assert!(
        out.contains("5 files were not placed by the proposal and were left where they are"),
        "{out}"
    );
    assert!(!out.contains("would go to"), "{out}");
    assert!(!out.contains("matched no group"), "{out}");
}

// A saved plan into a folder that takes no new files is refused with
// nothing moved. Making the folder writable changes it, so the advice is to
// plan again, and the fresh plan applies.
#[test]
fn a_saved_plan_into_a_read_only_folder_says_to_plan_again() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new("read-only-saved");
    let images = fixture.root.join("Images");
    std::fs::create_dir(&images).unwrap();
    std::fs::set_permissions(&images, std::fs::Permissions::from_mode(0o555)).unwrap();
    let planned = fixture.plan(&[]);
    let applied = fixture.apply(&planned);
    std::fs::set_permissions(&images, std::fs::Permissions::from_mode(0o755)).unwrap();
    if !applied.status.success() || text(&applied).contains("permission_denied") {
        assert_eq!(applied.status.code(), Some(2), "{}", both(&applied));
        assert!(text(&applied).contains("\"code\":\"permission_denied\""));
        let stderr = String::from_utf8_lossy(&applied.stderr);
        assert!(stderr.contains("then plan and apply again"), "{stderr}");
        assert!(fixture.names("Images").is_empty(), "something moved");
        for i in 1..=3 {
            assert!(fixture.root.join(format!("report-{i}.pdf")).is_file());
        }
    } else {
        // Running as root: every folder takes files.
        return;
    }
    let again = fixture.plan(&[]);
    let applied = fixture.apply(&again);
    assert!(applied.status.success(), "{}", both(&applied));
    assert_eq!(fixture.names("Images").len(), 3);
}

// When no file can be placed, nothing reads the intent, and every part of it
// is listed as unused rather than none.
#[test]
fn an_intent_nothing_could_read_lists_every_part_as_unused() {
    let fixture = Fixture::new("intent-unread");
    for i in 1..=3 {
        std::fs::remove_file(fixture.root.join(format!("report-{i}.pdf"))).unwrap();
        std::fs::remove_file(fixture.root.join(format!("picture-{i}.png"))).unwrap();
    }
    std::fs::write(fixture.root.join("passport scan.pdf"), "id").unwrap();
    let out = fixture.plan(&["--intent", "pdfs into Papers, notes into Reading"]);
    assert!(
        text(&out).contains("\"unused_intent\":[\"pdfs into Papers\",\"notes into Reading\"]"),
        "{}",
        both(&out)
    );
    let shown = fixture.run(&[fixture.root(), "--plan", "--intent", "pdfs into Papers"]);
    assert!(
        String::from_utf8_lossy(&shown.stderr)
            .contains("this part of the intent chose no file and did nothing: pdfs into Papers"),
        "{}",
        both(&shown)
    );
    assert!(fixture.root.join("passport scan.pdf").is_file());
}
