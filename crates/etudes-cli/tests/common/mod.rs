//! Shared fixtures for the etudes integration tests.
#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "../../../etude-cli-support/test-support/test_tool.rs"]
pub mod test_tool;

const ETUDES: &str = env!("CARGO_BIN_EXE_etudes");

/// The etudes binary with the test key, state folder and HOME.
pub fn etudes() -> Command {
    test_tool::keyed_tool(ETUDES)
}

/// Where the etudes binary is, for a test that links to it or hands it to a
/// wrapper. Whatever then runs it must itself go through `test_tool`.
pub fn etudes_path() -> PathBuf {
    PathBuf::from(test_tool::keyed_tool(ETUDES).get_program())
}
pub const KEY_A: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
pub const KEY_B: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

/// A private base directory with a state directory inside, removed on drop.
pub struct Base {
    pub dir: PathBuf,
}

impl Base {
    pub fn new(tag: &str) -> Base {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "etudes-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Canonical, so paths the tools print match paths built here.
        Base {
            dir: dir.canonicalize().unwrap(),
        }
    }

    pub fn state(&self) -> PathBuf {
        self.dir.join("state")
    }

    /// A folder of three old PDFs: one sweep group.
    pub fn sweepable(&self, name: &str) -> PathBuf {
        let folder = self.dir.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 86_400);
        for i in 1..=3 {
            let file = folder.join(format!("secretname_{i}.pdf"));
            std::fs::write(&file, format!("document {i}")).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        folder
    }

    /// A folder holding one file to stash by name.
    pub fn stashable(&self, name: &str) -> PathBuf {
        let folder = self.dir.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("privatenote.txt"), "note").unwrap();
        std::fs::write(folder.join("other.txt"), "other").unwrap();
        folder.join("privatenote.txt")
    }

    /// Run etudes with this state directory and `key` (None: no key in the
    /// environment).
    pub fn run(&self, key: Option<&str>, args: &[&str]) -> Output {
        self.command(key).args(args).output().unwrap()
    }

    // keychain-fenced: a run with no key goes where the keychain cannot start.
    pub fn command(&self, key: Option<&str>) -> Command {
        let mut command = match key {
            Some(key) => {
                let mut command = test_tool::keyed_tool(ETUDES);
                command.env("ETUDE_JOURNAL_KEY", key);
                command
            }
            None => test_tool::fenced_tool(ETUDES),
        };
        command
            .env("ETUDE_STATE_DIR", self.state())
            .stdin(Stdio::null());
        command
    }

    pub fn sweep_apply(&self, key: Option<&str>, folder: &Path) {
        let out = self.run(
            key,
            &[
                "sweep",
                "apply",
                folder.to_str().unwrap(),
                "--yes",
                "--since",
                "0",
                "--json",
            ],
        );
        assert!(out.status.success(), "sweep apply: {}", text(&out.stderr));
    }

    pub fn stash_select(&self, key: Option<&str>, item: &Path) {
        let out = self.run(key, &["stash", "select", item.to_str().unwrap(), "--json"]);
        assert!(out.status.success(), "stash select: {}", text(&out.stderr));
    }
}

impl Drop for Base {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Evaluate a Python expression over parsed JSON (`value`), as the other
/// crates' tests do: no JSON crate is added for a test.
pub fn query(json: &str, expression: &str) -> String {
    let mut child = Command::new("python3")
        .args([
            "-c",
            "import json,sys; value=json.loads(sys.stdin.read()); print(eval(sys.argv[1]))",
            expression,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(json.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "query {expression} failed: {}\non: {json}",
        text(&out.stderr)
    );
    text(&out.stdout).trim().to_owned()
}

pub fn files_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort();
    names
}
