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
