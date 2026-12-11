//! The opaque plan id workflow, `--intent`, the `--proposer` hook and saved
//! preferences, end to end through the real binary.
//!
//!   sweep PATH --plan --json            -> details.plan_id, details.plan_digest
//!   sweep apply --plan-id ID --yes      -> applies exactly that plan
//!   sweep --apply ID --yes              -> the same
//!   sweep propose --plan-id ID --proposal P
//!   sweep apply --plan-id ID --remember --yes

#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::{Duration, SystemTime};

struct Fixture {
    base: PathBuf,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "sweep-plan-id-{}-{}-{sequence}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("selected");
        std::fs::create_dir_all(&root).unwrap();
        for i in 1..=3 {
            std::fs::write(
                root.join(format!("report-{i}.pdf")),
                format!("synthetic report {i}"),
            )
            .unwrap();
        }
        std::fs::write(root.join("notes.xyz"), b"synthetic notes").unwrap();
        std::fs::write(root.join("tax return 2024.pdf"), b"synthetic tax").unwrap();
        std::fs::write(root.join(".hidden.pdf"), b"synthetic hidden").unwrap();
        std::fs::create_dir(root.join("Reading")).unwrap();
        let root = root.canonicalize().unwrap();
        let fixture = Self { base, root };
        fixture.age();
        fixture
    }

    fn age(&self) {
        let old = SystemTime::now() - Duration::from_secs(10 * 86_400);
        for entry in std::fs::read_dir(&self.root).unwrap().flatten() {
            if entry.file_type().unwrap().is_file() {
                std::fs::File::options()
                    .write(true)
                    .open(entry.path())
                    .unwrap()
                    .set_modified(old)
                    .unwrap();
            }
        }
    }

    fn state(&self) -> PathBuf {
        self.base.join("state")
    }

    fn preferences(&self) -> PathBuf {
        self.state().join("sweep-preferences.toml")
    }

    fn run_with(&self, arguments: &[&str], env: &[(&str, &str)]) -> Output {
        let mut command = test_tool::keyed_tool(env!("CARGO_BIN_EXE_sweep"));
        command
            .args(arguments)
            .env("ETUDE_STATE_DIR", self.state())
            .env("ETUDE_JOURNAL_KEY", "42".repeat(32))
            .env("SWEEP_GRACE_SECS", "0")
            .stdin(Stdio::null());
        for (key, value) in env {
            command.env(key, value);
        }
        command.output().unwrap()
    }

    fn run(&self, arguments: &[&str]) -> Output {
        self.run_with(arguments, &[])
    }

    fn root(&self) -> &str {
        self.root.to_str().unwrap()
    }

    /// `sweep ROOT --plan --json`; returns (stdout, plan id, digest).
    fn save_plan(&self, extra: &[&str]) -> (String, String, String) {
        let mut arguments = vec![self.root(), "--plan", "--json"];
        arguments.extend_from_slice(extra);
        let out = self.run(&arguments);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        let stdout = text(&out.stdout);
        let id = field_after(&stdout, "\"plan_id\":\"");
        let digest = field_after(&stdout, "\"plan_digest\":\"");
        (stdout, id, digest)
    }

    /// A proposer: a shell script that records its request and answers with
    /// `decisions` (a JSON list body), cited against the request's digest.
    fn proposer(&self, name: &str, decisions: &str, exit: i32) -> PathBuf {
        let bin = self.base.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let path = bin.join(name);
        let request = bin.join(format!("{name}.request"));
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\nrequest=$(cat)\nprintf '%s' \"$request\" > '{}'\n\
                 digest=$(printf '%s' \"$request\" | sed -n 's/.*\"plan_digest\":\"\\([0-9a-f]*\\)\".*/\\1/p')\n\
                 printf '{{\"schema_version\":1,\"plan_digest\":\"%s\",\"rest\":\"leave\",\"decisions\":[{}]}}' \"$digest\"\n\
                 exit {exit}\n",
                request.display(),
                decisions.replace('\'', "'\\''")
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    fn cached(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.state().join("plans"))
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn field_after(haystack: &str, marker: &str) -> String {
    haystack
        .split(marker)
        .nth(1)
        .unwrap_or_else(|| panic!("{marker} not in {haystack}"))
        .split('"')
        .next()
        .unwrap()
        .to_owned()
}

fn listing(root: &Path) -> Vec<String> {
    let mut rows = Vec::new();
    fn walk(dir: &Path, root: &Path, rows: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            rows.push(path.strip_prefix(root).unwrap().display().to_string());
            if entry.file_type().unwrap().is_dir() {
                walk(&path, root, rows);
            }
        }
    }
    walk(root, root, &mut rows);
    rows.sort();
    rows
}

fn item_id(plan_json: &str, name: &str) -> String {
    let at = plan_json
        .find(&format!("\"name\":\"{name}\""))
        .unwrap_or_else(|| panic!("{name} is not an item in {plan_json}"));
    let before = &plan_json[..at];
    let start = before.rfind("\"id\":\"").unwrap() + "\"id\":\"".len();
    before[start..start + 8].to_owned()
}

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_saved_plan_applies_by_id_and_undoes() {
    let fixture = Fixture::new();
    let before = listing(&fixture.root);
    // --proposer none: the intent is recorded and nothing answers it, so the
    // plan is sweep's own.
    let (stdout, id, digest) =
        fixture.save_plan(&["--intent", "tidy the reports", "--proposer", "none"]);
    assert!(stdout.contains("\"operation\":\"save_plan\""), "{stdout}");
    assert!(
        stdout.contains("\"intent\":\"tidy the reports\""),
        "{stdout}"
    );
    assert_eq!(id.len(), 18);
    assert_eq!(&digest[..16], &id[2..]);
    assert_eq!(listing(&fixture.root), before, "planning moved something");
    assert_eq!(mode(&fixture.state().join("plans")), 0o700);
    for name in fixture.cached() {
        assert_eq!(
            mode(&fixture.state().join("plans").join(&name)),
            0o600,
            "{name}"
        );
    }
    assert_eq!(
        fixture.cached(),
        vec![format!("{id}.meta"), format!("{id}.plan")]
    );

    let human = fixture.run(&[fixture.root(), "--plan"]);
    assert!(
        text(&human.stdout).contains(&format!("Apply: sweep apply --plan-id {id} --yes")),
        "{}",
        text(&human.stdout)
    );

    let out = fixture.run(&["apply", "--plan-id", &id, "--yes", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.contains("\"operation\":\"apply_saved_plan\""),
        "{stdout}"
    );
    assert!(stdout.contains("\"moved\":3"), "{stdout}");
    for i in 1..=3 {
        assert!(
            fixture
                .root
                .join(format!("Documents/report-{i}.pdf"))
                .is_file()
        );
    }
    assert!(fixture.root.join("tax return 2024.pdf").is_file());
    assert!(fixture.root.join(".hidden.pdf").is_file());
    assert!(fixture.cached().is_empty(), "{:?}", fixture.cached());

    // A plan that already ran is gone, so it cannot run twice.
    let again = fixture.run(&["apply", "--plan-id", &id, "--yes", "--json"]);
    assert_eq!(again.status.code(), Some(3));
    assert!(text(&again.stdout).contains("\"code\":\"missing_input\""));

    let undo = fixture.run(&["undo", fixture.root()]);
    assert_eq!(undo.status.code(), Some(0), "{}", text(&undo.stderr));
    assert_eq!(listing(&fixture.root), before);
}

#[test]
fn the_apply_shorthand_takes_the_same_id() {
    let fixture = Fixture::new();
    let (_, id, _) = fixture.save_plan(&[]);
    let out = fixture.run(&["--apply", &id, "--yes", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("\"operation\":\"apply_saved_plan\""));
    assert!(fixture.root.join("Documents/report-1.pdf").is_file());
}

#[test]
fn a_changed_file_refuses_the_saved_plan_and_moves_nothing() {
    let fixture = Fixture::new();
    let (_, id, _) = fixture.save_plan(&[]);
    std::fs::write(fixture.root.join("report-2.pdf"), b"changed after planning").unwrap();
    let before = listing(&fixture.root);
    let out = fixture.run(&["apply", "--plan-id", &id, "--yes", "--json"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("\"code\":\"plan_stale\""),
        "{}",
        text(&out.stdout)
    );
    assert_eq!(listing(&fixture.root), before);
}

#[test]
fn plan_id_flags_are_checked_before_anything_runs() {
    let fixture = Fixture::new();
    let (_, id, digest) = fixture.save_plan(&[]);
    let before = listing(&fixture.root);
    for arguments in [
        vec!["apply", "--plan-id", "p-xyz", "--yes"],
        vec!["apply", "--plan-id", &id, "--plan-digest", &digest, "--yes"],
        vec!["apply", "--plan-id", &id],
        vec!["apply", "--plan-id", &id, "--yes", "--depth", "2"],
        vec!["apply", "--plan-id", &id, "--yes", "--no-memory"],
        vec!["apply", fixture.root(), "--plan-id", &id, "--yes"],
        vec!["apply", fixture.root(), "--remember", "--yes"],
        vec![fixture.root(), "--plan", "--export-plan", "/tmp/x.plan"],
        vec![fixture.root(), "--proposer", "/bin/true"],
        vec![fixture.root(), "--plan", "--intent", "bad\u{7}bell"],
    ] {
        let out = fixture.run(&arguments);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{arguments:?}: {}",
            text(&out.stderr)
        );
    }
    let long = "x".repeat(513);
    let out = fixture.run(&[fixture.root(), "--plan", "--intent", &long]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(listing(&fixture.root), before);
    assert!(fixture.cached().contains(&format!("{id}.plan")));
}

#[test]
fn a_proposal_by_id_can_create_a_folder_that_undo_removes() {
    let fixture = Fixture::new();
    let before = listing(&fixture.root);
    let (plan_json, id, digest) = fixture.save_plan(&[]);
    let decisions: Vec<String> = (1..=3)
        .map(|i| {
            format!(
                r#"{{"item":"{}","folder":"Quarterly","mode":"allow_create"}}"#,
                item_id(&plan_json, &format!("report-{i}.pdf"))
            )
        })
        .collect();
    let proposal = fixture.base.join("proposal.json");
    std::fs::write(
        &proposal,
        format!(
            r#"{{"schema_version":1,"plan_digest":"{digest}","rest":"leave","decisions":[{}]}}"#,
            decisions.join(",")
        ),
    )
    .unwrap();
    let out = fixture.run(&[
        "propose",
        "--plan-id",
        &id,
        "--proposal",
        proposal.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.contains("\"created_folders\":[\"Quarterly\"]"),
        "{stdout}"
    );
    let proposed = field_after(&stdout, "\"plan_id\":\"");
    assert_ne!(proposed, id);
    assert!(!fixture.root.join("Quarterly").exists());

    let out = fixture.run(&["apply", "--plan-id", &proposed, "--yes", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(fixture.root.join("Quarterly/report-1.pdf").is_file());

    let undo = fixture.run(&["undo", fixture.root()]);
    assert_eq!(undo.status.code(), Some(0), "{}", text(&undo.stderr));
    assert!(
        !fixture.root.join("Quarterly").exists(),
        "the created folder stayed"
    );
    assert_eq!(listing(&fixture.root), before);
}

#[test]
fn an_intent_and_a_proposer_produce_a_checked_saved_plan() {
    let fixture = Fixture::new();
    // The proposer cannot know the ids in advance, so it names the first two
    // items, which are the reports sweep grouped.
    let proposer = fixture.proposer(
        "friendly",
        r#"{"item":"i-000000","folder":"Reading","mode":"require_existing"},{"item":"i-000001","folder":"Kept","mode":"allow_create"}"#,
        0,
    );
    let before = listing(&fixture.root);
    let (stdout, id, _) = fixture.save_plan(&[
        "--intent",
        "reports by project",
        "--proposer",
        proposer.to_str().unwrap(),
    ]);
    assert!(
        stdout.contains("\"proposer\":{\"moves\":2,\"skipped\":0"),
        "{stdout}"
    );
    assert!(
        stdout.contains("\"created_folders\":[\"Kept\"]"),
        "{stdout}"
    );
    assert_eq!(listing(&fixture.root), before);

    let request = std::fs::read_to_string(proposer.with_file_name("friendly.request")).unwrap();
    assert!(
        request.starts_with("{\"schema_version\":1,\"plan_digest\":\""),
        "{request}"
    );
    assert!(
        request.contains("\"intent\":\"reports by project\""),
        "{request}"
    );
    assert!(
        request.contains("\"existing_folders\":[\"Reading\"]"),
        "{request}"
    );
    assert!(request.contains("\"preferences\":[]"), "{request}");
    assert!(request.contains("report-1.pdf"), "{request}");
    for held in ["tax return 2024.pdf", ".hidden.pdf"] {
        assert!(
            !request.contains(held),
            "the request named {held}: {request}"
        );
    }

    let out = fixture.run(&["apply", "--plan-id", &id, "--yes", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(fixture.root.join("Reading/report-1.pdf").is_file());
    assert!(fixture.root.join("Kept/report-2.pdf").is_file());
    assert!(
        fixture.root.join("report-3.pdf").is_file(),
        "an unnamed file moved"
    );
}

#[test]
fn a_hostile_proposer_is_refused_and_nothing_moves_or_saves() {
    let fixture = Fixture::new();
    let before = listing(&fixture.root);
    // The held files have no id, so a proposer can only guess past the list,
    // climb out of the root, aim at a hidden folder, or fail.
    for (name, decisions, exit, code) in [
        (
            "guesses",
            r#"{"item":"i-000004","folder":"Stolen","mode":"allow_create"}"#,
            0,
            "unknown_item",
        ),
        (
            "climbs",
            r#"{"item":"i-000000","folder":"../outside","mode":"allow_create"}"#,
            0,
            "destination_outside_root",
        ),
        (
            "hides",
            r#"{"item":"i-000000","folder":".stash","mode":"allow_create"}"#,
            0,
            "destination_outside_root",
        ),
        (
            "fails",
            r#"{"item":"i-000000","folder":"Reading","mode":"require_existing"}"#,
            7,
            "unsafe_input",
        ),
        ("garbles", r#"{"item":"#, 0, "invalid_arguments"),
    ] {
        let proposer = fixture.proposer(name, decisions, exit);
        let out = fixture.run(&[
            fixture.root(),
            "--plan",
            "--proposer",
            proposer.to_str().unwrap(),
            "--json",
        ]);
        assert_eq!(out.status.code(), Some(2), "{name}: {}", text(&out.stderr));
        assert!(
            text(&out.stdout).contains(&format!("\"code\":\"{code}\"")),
            "{name}: {}",
            text(&out.stdout)
        );
        assert_eq!(listing(&fixture.root), before, "{name} changed the tree");
        assert!(
            fixture.cached().is_empty(),
            "{name} left a plan: {:?}",
            fixture.cached()
        );
    }
    assert!(!fixture.base.join("outside").exists());
}

#[test]
fn remembered_preferences_shape_the_next_plan_but_never_beat_a_safety_hold() {
    let fixture = Fixture::new();
    let (plan_json, id, digest) = fixture.save_plan(&[]);
    let decisions: Vec<String> = (1..=3)
        .map(|i| {
            format!(
                r#"{{"item":"{}","folder":"Reading","mode":"require_existing"}}"#,
                item_id(&plan_json, &format!("report-{i}.pdf"))
            )
        })
        .collect();
    let proposal = fixture.base.join("proposal.json");
    std::fs::write(
        &proposal,
        format!(
            r#"{{"schema_version":1,"plan_digest":"{digest}","rest":"leave","decisions":[{}]}}"#,
            decisions.join(",")
        ),
    )
    .unwrap();
    let out = fixture.run(&[
        "propose",
        "--plan-id",
        &id,
        "--proposal",
        proposal.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let proposed = field_after(&text(&out.stdout), "\"plan_id\":\"");

    // A stale apply saves nothing.
    std::fs::write(fixture.root.join("report-3.pdf"), b"changed").unwrap();
    let stale = fixture.run(&[
        "apply",
        "--plan-id",
        &proposed,
        "--remember",
        "--yes",
        "--json",
    ]);
    assert_eq!(stale.status.code(), Some(2), "{}", text(&stale.stderr));
    assert!(
        !fixture.preferences().exists(),
        "a refused apply saved preferences"
    );
    fixture.age();

    // Plan and propose again over the changed tree, then remember.
    let (plan_json, id, digest) = fixture.save_plan(&[]);
    let decisions: Vec<String> = (1..=3)
        .map(|i| {
            format!(
                r#"{{"item":"{}","folder":"Reading","mode":"require_existing"}}"#,
                item_id(&plan_json, &format!("report-{i}.pdf"))
            )
        })
        .collect();
    std::fs::write(
        &proposal,
        format!(
            r#"{{"schema_version":1,"plan_digest":"{digest}","rest":"leave","decisions":[{}]}}"#,
            decisions.join(",")
        ),
    )
    .unwrap();
    let out = fixture.run(&[
        "propose",
        "--plan-id",
        &id,
        "--proposal",
        proposal.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let proposed = field_after(&text(&out.stdout), "\"plan_id\":\"");
    let out = fixture.run(&[
        "apply",
        "--plan-id",
        &proposed,
        "--remember",
        "--yes",
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.contains("\"preferences_saved\":{\"state\":\"saved\""),
        "{stdout}"
    );
    let saved = std::fs::read_to_string(fixture.preferences()).unwrap();
    assert!(saved.contains("schema_version = 1"), "{saved}");
    assert!(
        saved.contains("[[rules]]\nextension = \"pdf\"\naction = \"move\"\nfolder = \"Reading\"\n"),
        "{saved}"
    );
    assert_eq!(mode(&fixture.preferences()), 0o600);

    // Undo puts the files back and keeps the preferences.
    let undo = fixture.run(&["undo", fixture.root()]);
    assert_eq!(undo.status.code(), Some(0), "{}", text(&undo.stderr));
    assert!(fixture.root.join("report-1.pdf").is_file());
    assert_eq!(
        std::fs::read_to_string(fixture.preferences()).unwrap(),
        saved
    );

    // The next plan routes .pdf to Reading, with no three-file floor needed,
    // and the tax return and the hidden file stay held.
    let out = fixture.run(&[fixture.root(), "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.contains("{\"name\":\"Reading\",\"signal\":\"3 items placed by saved preferences\""),
        "{stdout}"
    );
    assert!(stdout.contains("\"memory\":{\"used\":true"), "{stdout}");
    assert!(stdout.contains("\"moved\":3,\"skipped\":0"), "{stdout}");
    assert!(stdout.contains("\"looks_personal\":1"), "{stdout}");
    assert!(!stdout.contains("tax return"), "{stdout}");
    assert!(!stdout.contains(".hidden.pdf"), "{stdout}");

    // A rule naming the held files directly changes nothing about them.
    std::fs::write(
        fixture.preferences(),
        "schema_version = 1\n[[rules]]\nname_contains = \"tax\"\naction = \"move\"\nfolder = \"Taxes\"\n[[rules]]\nname_contains = \"hidden\"\naction = \"move\"\nfolder = \"Taxes\"\n[[rules]]\nextension = \"pdf\"\naction = \"move\"\nfolder = \"Reading\"\n",
    )
    .unwrap();
    let out = fixture.run(&["apply", fixture.root(), "--yes", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(fixture.root.join("tax return 2024.pdf").is_file());
    assert!(fixture.root.join(".hidden.pdf").is_file());
    assert!(!fixture.root.join("Taxes").exists());
    assert!(fixture.root.join("Reading/report-2.pdf").is_file());
    let undo = fixture.run(&["undo", fixture.root()]);
    assert_eq!(undo.status.code(), Some(0), "{}", text(&undo.stderr));

    // --no-memory plans as if the file were not there.
    let out = fixture.run(&[fixture.root(), "--no-memory", "--json"]);
    let stdout = text(&out.stdout);
    assert!(stdout.contains("{\"name\":\"Documents\""), "{stdout}");
    assert!(!stdout.contains("saved preferences\""), "{stdout}");
    assert!(stdout.contains("\"memory\":{\"used\":false"), "{stdout}");
}

#[test]
fn a_skip_preference_holds_a_file_a_built_in_group_would_move() {
    let fixture = Fixture::new();
    std::fs::create_dir_all(fixture.state()).unwrap();
    std::fs::write(
        fixture.preferences(),
        "schema_version = 1\n[[rules]]\nname_contains = \"report-1\"\naction = \"skip\"\n",
    )
    .unwrap();
    let out = fixture.run(&["apply", fixture.root(), "--yes", "--json"]);
    // Two reports are below the new-folder floor once one is held.
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(fixture.root.join("report-1.pdf").is_file());
    let out = fixture.run(&[fixture.root(), "--json"]);
    assert!(
        text(&out.stdout).contains("\"skipped\":1"),
        "{}",
        text(&out.stdout)
    );
}

#[test]
fn a_damaged_preferences_file_refuses_planning_until_fixed_or_bypassed() {
    let fixture = Fixture::new();
    std::fs::create_dir_all(fixture.state()).unwrap();
    std::fs::write(
        fixture.preferences(),
        "schema_version = 1\n[[rules]]\nextension = \"pdf\"\naction = \"move\"\nfolder = \"../out\"\n",
    )
    .unwrap();
    let out = fixture.run(&[fixture.root(), "--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stdout).contains("\"code\":\"profile_invalid\""));
    let out = fixture.run(&[fixture.root(), "--no-memory", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
}

/// Files the built-in proposer can tell apart only by reading them, beside
/// the fixture's own.
fn with_notes(fixture: &Fixture) {
    for (name, body) in [
        ("alpha.md", "# Kestrel\nNotes on the kestrel zebrafinch.\n"),
        ("beta.md", "Quokka list: eggs, flour.\n"),
        ("gamma.txt", "kestrel wombat checklist, kestrel owners\n"),
        ("kestrel-budget.csv", "item,cost\nnarwhal,10\n"),
    ] {
        std::fs::write(fixture.root.join(name), body).unwrap();
    }
    fixture.age();
}

#[test]
fn an_intent_alone_is_answered_by_the_built_in_proposer_and_applies_with_undo() {
    let fixture = Fixture::new();
    with_notes(&fixture);
    let before = listing(&fixture.root);
    let (stdout, id, _) = fixture.save_plan(&["--intent", "kestrel into Reading"]);
    assert_eq!(listing(&fixture.root), before, "planning moved something");
    assert!(
        stdout.contains("\"proposer\":{\"name\":\"builtin\",\"used\":true"),
        "{stdout}"
    );
    assert!(
        stdout.contains("\"content_bytes_per_file\":4096"),
        "{stdout}"
    );
    // By name (the csv), and by their opening text (the two notes).
    assert!(stdout.contains("\"placed_differently\":3"), "{stdout}");
    assert!(
        stdout.contains("\"category\":\"proposer_text_prefixes\",\"attempted\":4"),
        "the receipt hides the content reads: {stdout}"
    );
    // No word read from a file is in the result: only names and folders.
    for private in ["zebrafinch", "wombat", "Quokka", "narwhal"] {
        assert!(!stdout.contains(private), "{private} leaked: {stdout}");
    }
    let human = fixture.run(&[fixture.root(), "--plan", "--intent", "kestrel into Reading"]);
    let human = text(&human.stdout);
    assert!(
        human.contains("and the contents of some text files"),
        "{human}"
    );
    assert!(!human.contains("no contents read to decide"), "{human}");
    assert!(human.contains("The built-in proposer placed"), "{human}");

    let out = fixture.run(&["apply", "--plan-id", &id, "--yes", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    for name in ["alpha.md", "gamma.txt", "kestrel-budget.csv"] {
        assert!(
            fixture.root.join("Reading").join(name).is_file(),
            "{name} was not placed"
        );
    }
    // Sweep's own group is kept for what the intent did not name.
    for i in 1..=3 {
        assert!(
            fixture
                .root
                .join(format!("Documents/report-{i}.pdf"))
                .is_file()
        );
    }
    // A note that does not mention the keyword stays with sweep's own group.
    assert!(fixture.root.join("Documents/beta.md").is_file());
    // Never reached: a personal record and a hidden file.
    for name in ["tax return 2024.pdf", ".hidden.pdf"] {
        assert!(fixture.root.join(name).is_file(), "{name} moved");
    }
    let undo = fixture.run(&["undo", fixture.root()]);
    assert_eq!(undo.status.code(), Some(0), "{}", text(&undo.stderr));
    assert_eq!(listing(&fixture.root), before);
}

#[test]
fn a_part_of_the_intent_that_chose_nothing_is_named_not_dropped() {
    let fixture = Fixture::new();
    with_notes(&fixture);
    let intent = "kestrel into Reading, ptarmigan into Money";
    let (stdout, _, _) = fixture.save_plan(&["--intent", intent]);
    assert!(
        stdout.contains("\"unused_intent\":[\"ptarmigan into Money\"]"),
        "{stdout}"
    );
    let human = fixture.run(&[fixture.root(), "--plan", "--intent", intent]);
    assert!(
        text(&human.stderr).contains(
            "this part of the intent matched no file here and did nothing: ptarmigan into Money"
        ),
        "{}",
        text(&human.stderr)
    );
    // Every part used: the list is there, and empty.
    let (stdout, _, _) = fixture.save_plan(&["--intent", "kestrel into Reading"]);
    assert!(stdout.contains("\"unused_intent\":[]"), "{stdout}");
    // Without --plan nothing reads the intent, and sweep says so.
    let before = listing(&fixture.root);
    let out = fixture.run(&[fixture.root(), "--intent", "kestrel into Reading"]);
    assert!(
        text(&out.stderr).contains("the intent was recorded but not read"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(listing(&fixture.root), before);
}

#[test]
fn the_built_in_proposer_is_named_bypassed_and_never_reaches_a_held_file() {
    let fixture = Fixture::new();
    with_notes(&fixture);
    // A held file that mentions the keyword, by name and in its text.
    std::fs::write(
        fixture.root.join("tax return kestrel.txt"),
        "kestrel kestrel kestrel",
    )
    .unwrap();
    std::fs::write(fixture.root.join(".kestrel.md"), "kestrel kestrel").unwrap();
    fixture.age();
    // Too recent to be judged: written after the others were aged.
    std::fs::write(fixture.root.join("kestrel-today.md"), "kestrel kestrel").unwrap();

    // --proposer none: recorded, not answered, and nothing is read.
    let (stdout, own, _) = fixture.save_plan(&[
        "--intent",
        "kestrel into Reading",
        "--proposer",
        "none",
        "--since",
        "1d",
    ]);
    assert!(!stdout.contains("\"proposer\":"), "{stdout}");
    assert!(
        !stdout.contains("\"category\":\"proposer_text_prefixes\""),
        "{stdout}"
    );
    // Two personal records, a recent file and two hidden items are held.
    assert!(stdout.contains("\"looks_personal\":2"), "{stdout}");
    assert!(stdout.contains("\"too_recent\":1"), "{stdout}");
    assert!(stdout.contains("\"hidden\":2"), "{stdout}");
    let (plain, same, _) = fixture.save_plan(&["--since", "1d"]);
    assert_eq!(own, same, "--proposer none changed the plan");
    assert!(!plain.contains("\"proposer\":"), "{plain}");

    // --proposer builtin with no intent: existing folders and names only
    // change nothing here, so the plan is sweep's own and says so.
    let (stdout, unchanged, _) = fixture.save_plan(&["--proposer", "builtin", "--since", "1d"]);
    assert!(
        stdout.contains("\"proposer\":{\"name\":\"builtin\",\"used\":false"),
        "{stdout}"
    );
    assert_eq!(unchanged, own);

    let (stdout, id, _) = fixture.save_plan(&["--intent", "kestrel into Reading", "--since", "1d"]);
    assert!(stdout.contains("\"used\":true"), "{stdout}");
    let out = fixture.run(&["apply", "--plan-id", &id, "--yes", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(fixture.root.join("Reading/alpha.md").is_file());
    for held in [
        "tax return kestrel.txt",
        ".kestrel.md",
        "kestrel-today.md",
        "tax return 2024.pdf",
    ] {
        assert!(
            fixture.root.join(held).is_file(),
            "{held} was moved by the built-in proposer"
        );
    }
}

#[test]
fn a_built_in_proposal_teaches_preferences_only_with_remember() {
    let fixture = Fixture::new();
    with_notes(&fixture);
    let (_, id, _) = fixture.save_plan(&["--intent", "kestrel into Reading"]);
    let out = fixture.run(&["apply", "--plan-id", &id, "--yes", "--remember", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let saved = std::fs::read_to_string(fixture.preferences()).unwrap();
    assert!(saved.contains("folder = \"Reading\""), "{saved}");
    // Rules are made of names and extensions: nothing read from a file.
    for private in ["zebrafinch", "wombat", "checklist"] {
        assert!(!saved.contains(private), "{private} was saved: {saved}");
    }
}
