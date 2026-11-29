//! `unpack --list --glob` and `unpack --only`: an agent can look at, and take,
//! part of an archive without the safety pipeline getting any shorter.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "unpack-selective-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }
    fn run(&self, args: &[&str]) -> Output {
        unpack_command()
            .current_dir(&self.0)
            .stdin(Stdio::null())
            .args(args)
            .output()
            .unwrap()
    }
    /// Every name under the directory, relative and sorted.
    fn names(&self) -> Vec<String> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                out.push(path.strip_prefix(root).unwrap().display().to_string());
                if path.is_dir() && !path.is_symlink() {
                    walk(root, &path, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.0, &self.0, &mut out);
        out.sort();
        out
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Build an archive with Python's zipfile/tarfile, independent of unpack.
/// `members` is (name, kind, data): kind "file", "dir" or "link".
fn archive(dir: &Path, name: &str, members: &[(&str, &str, &str)]) -> PathBuf {
    let path = dir.join(name);
    let spec: Vec<String> = members
        .iter()
        .map(|(n, k, d)| format!("[{n:?},{k:?},{d:?}]"))
        .collect();
    let script = r#"
import io, json, sys, tarfile, zipfile, stat
path, members = sys.argv[1], json.loads(sys.argv[2])
if path.endswith('.zip'):
    with zipfile.ZipFile(path, 'w') as z:
        for name, kind, data in members:
            info = zipfile.ZipInfo(name)
            info.create_system = 3
            if kind == 'dir':
                info.external_attr = (stat.S_IFDIR | 0o755) << 16
                z.writestr(info, b'')
            elif kind == 'link':
                info.external_attr = (stat.S_IFLNK | 0o777) << 16
                z.writestr(info, data)
            else:
                info.external_attr = (stat.S_IFREG | 0o644) << 16
                z.writestr(info, data)
else:
    with tarfile.open(path, 'w:gz' if path.endswith('.tgz') else 'w') as t:
        for name, kind, data in members:
            info = tarfile.TarInfo(name)
            if kind == 'dir':
                info.type = tarfile.DIRTYPE; info.mode = 0o755
                t.addfile(info)
            elif kind == 'link':
                info.type = tarfile.SYMTYPE; info.linkname = data
                t.addfile(info)
            else:
                body = data.encode(); info.size = len(body); info.mode = 0o644
                t.addfile(info, io.BytesIO(body))
"#;
    let out = Command::new("python3")
        .args(["-c", script])
        .arg(&path)
        .arg(format!("[{}]", spec.join(",")))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    path
}

fn query(output: &Output, expression: &str) -> String {
    let mut child = Command::new("python3")
        .args([
            "-c",
            "import json,sys; value=json.load(sys.stdin); print(eval(sys.argv[1]))",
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
        .write_all(&output.stdout)
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{expression}: {}\non {}",
        text(&out.stderr),
        text(&output.stdout)
    );
    text(&out.stdout).trim().to_owned()
}

const PROJECT: &[(&str, &str, &str)] = &[
    ("proj/", "dir", ""),
    ("proj/README.txt", "file", "readme"),
    ("proj/docs/", "dir", ""),
    ("proj/docs/guide.md", "file", "guide"),
    ("proj/docs/deep/notes.md", "file", "notes"),
    ("proj/src/main.rs", "file", "fn main() {}"),
    ("proj/src/lib.rs", "file", "// lib"),
    ("proj/data[1].csv", "file", "1,2"),
];

#[test]
fn list_glob_shows_only_matching_members_and_writes_nothing() {
    for name in ["p.zip", "p.tar", "p.tgz"] {
        let dir = TestDir::new();
        let archive = archive(&dir.0, name, PROJECT);
        let before = dir.names();
        let a = archive.to_str().unwrap();

        let out = dir.run(&[a, "--list", "--glob", "**/*.md", "--json"]);
        assert_eq!(out.status.code(), Some(0), "{name}: {}", text(&out.stderr));
        assert_eq!(
            query(&out, "sorted(value['details']['paths'])"),
            "['proj/docs/deep/notes.md', 'proj/docs/guide.md']",
            "{name}"
        );
        assert_eq!(query(&out, "value['details']['matched']"), "2");
        assert_eq!(query(&out, "value['details']['globs']"), "['**/*.md']");
        assert_eq!(query(&out, "value['details']['safe']"), "True");

        // Repeatable, any one matching; a class and an escaped bracket.
        let out = dir.run(&[
            "--list",
            "--glob",
            "proj/src/[l]*.rs",
            "--glob",
            r"proj/data\[1\].csv",
            a,
            "--json",
        ]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert_eq!(
            query(&out, "sorted(value['details']['paths'])"),
            "['proj/data[1].csv', 'proj/src/lib.rs']"
        );

        let human = dir.run(&[a, "--list", "--glob", "proj/*.txt"]);
        assert_eq!(human.status.code(), Some(0));
        let said = text(&human.stdout);
        assert!(said.contains("1 of "), "{said}");
        assert!(said.contains("proj/README.txt"), "{said}");
        assert!(!said.contains("main.rs"), "{said}");

        let none = dir.run(&[a, "--list", "--glob", "*.exe", "--json"]);
        assert_eq!(none.status.code(), Some(1));
        assert_eq!(query(&none, "value['status']"), "nothing_to_do");
        assert_eq!(query(&none, "value['details']['paths']"), "[]");
        assert_eq!(dir.names(), before, "{name}: a listing wrote something");
    }
}

#[test]
fn glob_needs_list_only_refuses_list_and_bad_patterns_are_refused() {
    let dir = TestDir::new();
    let archive = archive(&dir.0, "p.zip", PROJECT);
    let a = archive.to_str().unwrap();
    let before = dir.names();
    for args in [
        &[a, "--glob", "*.md"][..],
        &[a, "--list", "--only", "proj"],
        &[a, "--list", "--glob", "[abc"],
        &[a, "--only", "[abc"],
        &[a, "--list", "--glob"],
        &[a, "--only", ""],
        &[a, "--only", "-x"],
    ] {
        let mut args = args.to_vec();
        args.push("--json");
        let out = dir.run(&args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            text(&out.stderr)
        );
        assert_eq!(query(&out, "value['reason']['code']"), "invalid_arguments");
    }
    assert_eq!(dir.names(), before, "a refused request wrote something");
}

#[test]
fn only_extracts_the_selection_and_the_folders_on_the_way() {
    let dir = TestDir::new();
    let archive = archive(&dir.0, "p.tar", PROJECT);
    let a = archive.to_str().unwrap();

    let out = dir.run(&[a, "--into", "one", "--only", "proj/docs/*.md", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(query(&out, "value['details']['entries']"), "1");
    assert_eq!(
        query(&out, "value['details']['only']"),
        "['proj/docs/*.md']"
    );
    // The wrapper is flattened as it would be without --only.
    let one = dir.0.join("one");
    assert_eq!(
        std::fs::read_to_string(one.join("docs/guide.md")).unwrap(),
        "guide"
    );
    assert!(!one.join("docs/deep").exists());
    assert!(!one.join("src").exists());
    assert!(!one.join("README.txt").exists());

    // A folder pattern takes everything inside it; patterns add up.
    let out = dir.run(&[
        a,
        "--into",
        "two",
        "--only",
        "proj/src",
        "--only",
        "**/notes.md",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("chosen by"),
        "{}",
        text(&out.stdout)
    );
    let two = dir.0.join("two");
    assert!(two.join("src/main.rs").is_file());
    assert!(two.join("src/lib.rs").is_file());
    assert!(two.join("docs/deep/notes.md").is_file());
    assert!(!two.join("docs/guide.md").exists());
    assert!(!two.join("README.txt").exists());
    assert!(
        !dir.names().iter().any(|name| name.contains(".unpack-")),
        "staging was left behind: {:?}",
        dir.names()
    );
}

#[test]
fn only_with_no_match_creates_nothing_and_says_nothing_to_do() {
    let dir = TestDir::new();
    let archive = archive(&dir.0, "p.zip", PROJECT);
    let a = archive.to_str().unwrap();
    let before = dir.names();
    let out = dir.run(&[a, "--only", "*.exe", "--json"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(query(&out, "value['status']"), "nothing_to_do");
    assert_eq!(query(&out, "value['details']['extracted']"), "0");
    assert_eq!(dir.names(), before, "a selection matching nothing wrote");
    // Matching only macOS metadata is matching nothing.
    let junk = archive_with_junk(&dir);
    let before = dir.names();
    let out = dir.run(&[junk.to_str().unwrap(), "--only", "__MACOSX"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(dir.names(), before);
}

fn archive_with_junk(dir: &TestDir) -> PathBuf {
    archive(
        &dir.0,
        "junk.zip",
        &[("a.txt", "file", "a"), ("__MACOSX/._a.txt", "file", "meta")],
    )
}

#[test]
fn an_unsafe_member_outside_the_selection_still_refuses_the_whole_archive() {
    for (name, bad) in [
        ("escape.tar", ("../evil.txt", "file", "evil")),
        ("link.tar", ("proj/link", "link", "/etc/passwd")),
        ("absolute.zip", ("/tmp/abs.txt", "file", "abs")),
    ] {
        let dir = TestDir::new();
        let archive = archive(&dir.0, name, &[("proj/ok.txt", "file", "fine"), bad]);
        let before = dir.names();
        let out = dir.run(&[archive.to_str().unwrap(), "--only", "proj/ok.txt", "--json"]);
        assert_eq!(out.status.code(), Some(2), "{name}: {}", text(&out.stderr));
        assert_eq!(
            query(&out, "value['reason']['code']"),
            "unsafe_input",
            "{name}"
        );
        assert_eq!(dir.names(), before, "{name}: a refused archive wrote");
        assert!(!dir.0.parent().unwrap().join("evil.txt").exists());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn quarantine_reaches_every_published_file_of_a_selection() {
    let dir = TestDir::new();
    let archive = archive(&dir.0, "p.zip", PROJECT);
    let value = "0083;00000000;unpack-test;";
    let set = Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.quarantine", value])
        .arg(&archive)
        .status()
        .unwrap();
    assert!(set.success());
    let out = dir.run(&[
        archive.to_str().unwrap(),
        "--into",
        "q",
        "--only",
        "proj/src",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    for file in ["q/src/main.rs", "q/src/lib.rs", "q/src", "q"] {
        let read = Command::new("/usr/bin/xattr")
            .args(["-p", "com.apple.quarantine"])
            .arg(dir.0.join(file))
            .output()
            .unwrap();
        assert!(read.status.success(), "{file} has no quarantine attribute");
        assert_eq!(text(&read.stdout).trim(), value, "{file}");
    }
}

/// The binary, with its undo records kept in a throwaway state folder and
/// sealed with a throwaway key, never the developer's own.
fn unpack_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_unpack"));
    command
        .env(
            "ETUDE_STATE_DIR",
            std::env::temp_dir().join("etudes-unpack-test-state"),
        )
        .env("ETUDE_JOURNAL_KEY", "5a".repeat(32));
    command
}
