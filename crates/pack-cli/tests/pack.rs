//! pack, end to end: reproducible bytes, a round trip through unpack,
//! .gitignore handling, secret refusal and the publication rules.

#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

struct Base(PathBuf);

impl Base {
    fn new(tag: &str) -> Base {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "pack-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Base(dir.canonicalize().unwrap())
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }

    fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn pack(&self, args: &[&str]) -> Output {
        pack_command()
            .args(args)
            .current_dir(&self.0)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// Every path below `relative`, sorted, with no trees outside it.
    fn listing(&self, relative: &str) -> Vec<String> {
        let mut out = Vec::new();
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                out.push(path.strip_prefix(root).unwrap().display().to_string());
                if path.symlink_metadata().unwrap().is_dir() {
                    walk(root, &path, out);
                }
            }
        }
        let root = self.path(relative);
        if root.exists() {
            walk(&root, &root, &mut out);
        }
        out.sort();
        out
    }
}

impl Drop for Base {
    fn drop(&mut self) {
        let _ = Command::new("chmod")
            .args(["-R", "u+rwx"])
            .arg(&self.0)
            .status();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The digest by an independent implementation: Python's hashlib.
fn sha256_hex(bytes: &[u8]) -> String {
    use std::io::Write;
    let mut child = Command::new("python3")
        .args([
            "-c",
            "import hashlib,sys; print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest())",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    text(&child.wait_with_output().unwrap().stdout)
        .trim()
        .to_owned()
}

/// Run a Python expression over the parsed JSON on stdout.
fn query(json: &[u8], expression: &str) -> String {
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
    use std::io::Write;
    child.stdin.take().unwrap().write_all(json).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        text(&out.stderr),
        text(json)
    );
    text(&out.stdout).trim_end().to_owned()
}

fn set_mtime(path: &Path, seconds_ago: u64) {
    let when = std::time::SystemTime::now() - std::time::Duration::from_secs(seconds_ago);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(when)
        .unwrap();
}

fn tree(base: &Base) -> PathBuf {
    base.write("src/README.md", b"# hello\n");
    base.write("src/lib/code.rs", b"pub fn f() {}\n");
    base.write("src/lib/empty.txt", b"");
    let tool = base.write("src/bin/run.sh", b"#!/bin/sh\necho hi\n");
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o700)).unwrap();
    let odd = base.write("src/data/odd perms.bin", &[0u8, 1, 2, 255]);
    std::fs::set_permissions(&odd, std::fs::Permissions::from_mode(0o600)).unwrap();
    base.write(
        &format!("src/{}/{}.txt", "deep".repeat(20), "long-name".repeat(8)),
        b"a path over 100 bytes\n",
    );
    std::fs::create_dir_all(base.path("src/empty-folder")).unwrap();
    base.path("src")
}

#[test]
fn the_same_tree_packs_to_the_same_bytes_whatever_the_times() {
    let base = Base::new("repro");
    let source = tree(&base);
    for (first, second) in [
        ("one.tar.gz", "two.tar.gz"),
        ("one.tar", "two.tar"),
        ("a.tgz", "b.tgz"),
    ] {
        let out = base.pack(&["src", "-o", first, "--json"]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        let reported = query(&out.stdout, "value['details']['sha256']");
        // Touch every file and folder, and change a mode bit that is not
        // the execute bit.
        for entry in base.listing("src") {
            let path = source.join(&entry);
            if path.is_file() {
                set_mtime(&path, 86_400 * 400);
            }
        }
        std::fs::set_permissions(
            source.join("data/odd perms.bin"),
            std::fs::Permissions::from_mode(0o640),
        )
        .unwrap();
        let again = base.pack(&["src", "-o", second, "--json"]);
        assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
        let a = std::fs::read(base.path(first)).unwrap();
        let b = std::fs::read(base.path(second)).unwrap();
        assert_eq!(a, b, "{first} and {second} differ");
        assert_eq!(
            reported,
            sha256_hex(&a),
            "the reported sha256 is the file's"
        );
        assert_eq!(query(&again.stdout, "value['details']['sha256']"), reported);
        assert_eq!(
            query(&again.stdout, "value['details']['bytes']"),
            a.len().to_string()
        );
    }
    // .tar.gz is gzip with no name and no time in its header.
    let gz = std::fs::read(base.path("one.tar.gz")).unwrap();
    assert_eq!(&gz[..3], &[0x1f, 0x8b, 8]);
    assert_eq!(gz[3] & 0x08, 0, "FNAME is set");
    assert_eq!(&gz[4..8], &[0, 0, 0, 0], "MTIME is set");
}

#[test]
fn the_tar_holds_normalized_sorted_entries() {
    let base = Base::new("normal");
    tree(&base);
    let out = base.pack(&["src", "-o", "x.tar"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let script = r#"
import sys, tarfile
with tarfile.open(sys.argv[1]) as t:
    for m in t.getmembers():
        print(m.name, oct(m.mode), m.uid, m.gid, repr(m.uname), repr(m.gname), m.mtime, m.type.decode(), m.pax_headers.get('path') is not None)
"#;
    let listed = Command::new("python3")
        .args(["-c", script])
        .arg(base.path("x.tar"))
        .output()
        .unwrap();
    assert!(listed.status.success(), "{}", text(&listed.stderr));
    let lines: Vec<String> = text(&listed.stdout).lines().map(str::to_owned).collect();
    let names: Vec<&str> = lines.iter().map(|l| l.split(' ').next().unwrap()).collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted, "entries are in path order");
    for line in &lines {
        assert!(line.contains(" 0 0 '' '' 0 "), "{line}");
    }
    let find = |prefix: &str| {
        lines
            .iter()
            .find(|l| l.starts_with(prefix))
            .unwrap_or_else(|| panic!("{prefix} missing: {lines:?}"))
            .clone()
    };
    assert!(find("bin/run.sh ").contains(" 0o755 "));
    assert!(find("README.md ").contains(" 0o644 "));
    assert!(find("data ").contains(" 0o755 ") && find("data ").contains(" 5 "));
    assert!(find("empty-folder ").contains(" 5 "));
    assert!(find("data/odd").contains(" 0o644 "));
    assert!(
        lines
            .iter()
            .any(|l| l.contains("long-name") && l.ends_with(" True")),
        "the long path went through a PAX header: {lines:?}"
    );
}

#[test]
fn a_packed_tree_unpacks_to_the_same_files() {
    let base = Base::new("roundtrip");
    let source = tree(&base);
    let out = base.pack(&["src", "-o", "round.tar.gz", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let code = unpack_cli::run_cli(vec![
        base.path("round.tar.gz").into(),
        "--into".into(),
        base.path("out").into(),
        // In this process, with this process's environment: keep no record.
        "--no-journal".into(),
    ]);
    assert_eq!(code, std::process::ExitCode::SUCCESS);
    assert_eq!(base.listing("out"), base.listing("src"));
    for entry in base.listing("src") {
        let from = source.join(&entry);
        let to = base.path("out").join(&entry);
        if from.is_file() {
            assert_eq!(
                std::fs::read(&from).unwrap(),
                std::fs::read(&to).unwrap(),
                "{entry}"
            );
            let executable =
                |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o111 != 0;
            assert_eq!(executable(&from), executable(&to), "{entry}");
        }
    }
    // Each manifest digest is the digest of the extracted file.
    let files = query(
        &out.stdout,
        "'\\n'.join(f\"{f['path']}\\t{f['sha256']}\\t{f['size']}\\t{f['mode']}\" for f in value['details']['files'])",
    );
    let mut count = 0;
    for line in files.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let bytes = std::fs::read(base.path("out").join(fields[0])).unwrap();
        assert_eq!(fields[1], sha256_hex(&bytes), "{}", fields[0]);
        assert_eq!(fields[2], bytes.len().to_string());
        assert!(fields[3] == "0644" || fields[3] == "0755");
        count += 1;
    }
    assert_eq!(count, 6);
    assert_eq!(query(&out.stdout, "value['details']['entries']"), "11");
}

#[test]
fn gitignore_rules_decide_by_default_and_git_is_always_left_out() {
    let base = Base::new("gitignore");
    base.write(
        "p/.gitignore",
        b"# build output\n/target/\n*.log\n!keep.log\n",
    );
    base.write("p/target/out.bin", b"binary");
    base.write("p/src/target/kept.rs", b"not anchored at the root");
    base.write("p/a.log", b"noise");
    base.write("p/keep.log", b"kept");
    base.write("p/sub/.gitignore", b"local.txt\n");
    base.write("p/sub/local.txt", b"ignored below sub");
    base.write("p/local.txt", b"kept at the root");
    base.write("p/.git/HEAD", b"ref: refs/heads/main\n");
    base.write("p/.git/config", b"[core]\n");
    base.write("p/.DS_Store", b"junk");
    base.write("p/._resource", b"junk");
    std::os::unix::fs::symlink("keep.log", base.path("p/link")).unwrap();

    let files = |out: &Output| {
        query(
            &out.stdout,
            "[f['path'] for f in value['details']['files']]",
        )
    };
    let out = base.pack(&["p", "--dry-run", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        files(&out),
        "['.gitignore', 'keep.log', 'local.txt', 'src/target/kept.rs', 'sub/.gitignore']"
    );
    assert_eq!(
        query(&out.stdout, "value['details']['skipped_ignored']"),
        "3"
    );
    assert_eq!(
        query(&out.stdout, "value['details']['skipped_symlinks']"),
        "1"
    );
    assert_eq!(query(&out.stdout, "value['details']['dry_run']"), "True");
    assert_eq!(query(&out.stdout, "value['details']['sha256']"), "None");
    assert!(
        !base.path("p.tar.gz").exists(),
        "a dry run wrote an archive"
    );

    let out = base.pack(&["p", "--dry-run", "--no-gitignore", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        files(&out),
        "['.gitignore', 'a.log', 'keep.log', 'local.txt', 'src/target/kept.rs', 'sub/.gitignore', 'sub/local.txt', 'target/out.bin']"
    );

    let out = base.pack(&[
        "p",
        "--dry-run",
        "--exclude",
        "*.log",
        "--exclude",
        "sub",
        "--json",
    ]);
    assert_eq!(
        files(&out),
        "['.gitignore', 'local.txt', 'src/target/kept.rs']"
    );
    assert_eq!(
        query(&out.stdout, "value['details']['skipped_excluded']"),
        "3"
    );

    // The default output is ./NAME.tar.gz, and what it holds is what the
    // dry run listed.
    let out = base.pack(&["p"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let listed = Command::new("tar")
        .arg("-tzf")
        .arg(base.path("p.tar.gz"))
        .output()
        .unwrap();
    let names = text(&listed.stdout);
    assert!(
        !names.contains(".git/") && !names.contains("HEAD"),
        "{names}"
    );
    assert!(
        !names.contains("DS_Store") && !names.contains("._resource"),
        "{names}"
    );
    assert!(
        names.contains("keep.log") && !names.contains("a.log"),
        "{names}"
    );
}

#[test]
fn files_that_look_like_secrets_refuse_and_write_nothing() {
    for (name, bytes, why) in [
        (".env", b"API_TOKEN=abc\n".as_slice(), "environment file"),
        (".env.local", b"X=1\n".as_slice(), "environment file"),
        ("keys/id_rsa", b"anything".as_slice(), "private key"),
        ("certs/server.pem", b"anything".as_slice(), "private key"),
        (
            "home/.aws/credentials",
            b"[default]\n".as_slice(),
            "credentials",
        ),
        (
            "notes/renamed.txt",
            b"-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n".as_slice(),
            "private key contents",
        ),
    ] {
        let base = Base::new("secret");
        base.write("p/README.md", b"fine");
        base.write(&format!("p/{name}"), bytes);
        let before = base.listing("");
        let out = base.pack(&["p", "-o", "out.tar.gz", "--json"]);
        assert_eq!(out.status.code(), Some(2), "{name}: {}", text(&out.stderr));
        assert_eq!(
            query(&out.stdout, "value['reason']['code']"),
            "secrets_found"
        );
        assert_eq!(
            query(
                &out.stdout,
                "[(s['path'], s['why']) for s in value['details']['secrets']]"
            ),
            format!("[('{name}', '{why}')]")
        );
        assert_eq!(
            base.listing(""),
            before,
            "{name}: a refusal wrote something"
        );
        let stderr = text(&out.stderr);
        assert!(
            stderr.contains("--exclude") && stderr.contains(".gitignore"),
            "{stderr}"
        );

        // The same refusal in a dry run.
        let out = base.pack(&["p", "--dry-run"]);
        assert_eq!(out.status.code(), Some(2), "{name}");

        // Excluding it lets the rest through.
        let out = base.pack(&["p", "-o", "out.tar.gz", "--exclude", name, "--json"]);
        assert_eq!(out.status.code(), Some(0), "{name}: {}", text(&out.stderr));
        assert_eq!(
            query(
                &out.stdout,
                "[f['path'] for f in value['details']['files']]"
            ),
            "['README.md']"
        );
    }
}

#[test]
fn templates_and_public_keys_are_not_secrets() {
    let base = Base::new("templates");
    base.write("p/.env.example", b"API_TOKEN=\n");
    base.write("p/.env.sample", b"API_TOKEN=\n");
    base.write("p/id_ed25519.pub", b"ssh-ed25519 AAAA comment\n");
    base.write("p/public.pem.pub", b"-----BEGIN PUBLIC KEY-----\n");
    let out = base.pack(&["p", "-o", "ok.tar", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(query(&out.stdout, "len(value['details']['files'])"), "4");
}

#[test]
fn a_secret_that_gitignore_excludes_is_not_judged() {
    let base = Base::new("ignored-secret");
    base.write("p/.gitignore", b".env\n");
    base.write("p/.env", b"TOKEN=x\n");
    base.write("p/app.py", b"print(1)\n");
    let out = base.pack(&["p", "-o", "ok.tar.gz"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    // --no-gitignore still refuses it.
    let out = base.pack(&["p", "-o", "no.tar.gz", "--no-gitignore"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!base.path("no.tar.gz").exists());
}

#[test]
fn an_existing_destination_is_never_replaced() {
    let base = Base::new("exists");
    base.write("p/a.txt", b"a");
    let taken = base.write("taken.tar.gz", b"someone else's bytes");
    let before = base.listing("");
    let out = base.pack(&["p", "-o", "taken.tar.gz", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        query(&out.stdout, "value['reason']['code']"),
        "destination_exists"
    );
    assert_eq!(std::fs::read(&taken).unwrap(), b"someone else's bytes");
    assert_eq!(base.listing(""), before);
    // A dangling symlink holds the name too.
    std::os::unix::fs::symlink("nowhere", base.path("dangling.tar")).unwrap();
    let out = base.pack(&["p", "-o", "dangling.tar"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(base.path("nowhere").symlink_metadata().is_err());
    // So does an existing manifest.
    base.write("m.json", b"{}");
    let out = base.pack(&["p", "-o", "fresh.tar", "--manifest", "m.json"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!base.path("fresh.tar").exists());
    assert_eq!(std::fs::read(base.path("m.json")).unwrap(), b"{}");
}

#[test]
fn an_output_inside_the_source_is_refused() {
    let base = Base::new("inside");
    base.write("p/a.txt", b"a");
    let before = base.listing("");
    for output in ["p/self.tar.gz", "p/./deeper.tar"] {
        let out = base.pack(&["p", "-o", output, "--json"]);
        assert_eq!(out.status.code(), Some(2), "{output}");
        assert_eq!(
            query(&out.stdout, "value['reason']['code']"),
            "unsafe_input"
        );
        assert_eq!(base.listing(""), before, "{output}");
    }
    // An explicit output is refused even when it is spelled from inside.
    let out = pack_command()
        .args([".", "-o", "self.tar.gz"])
        .current_dir(base.path("p"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("-o ../self.tar.gz"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(base.listing(""), before);
}

#[test]
fn pack_dot_from_inside_the_folder_writes_beside_it() {
    let base = Base::new("dot");
    base.write("p/a.txt", b"a");
    base.write("p/sub/b.txt", b"b");
    let source_before = base.listing("p");
    // From the folder itself, and from a folder inside it: ./p.tar.gz would
    // be inside SOURCE both times, so the default lands beside SOURCE.
    for (here, source) in [("p", "."), ("p/sub", "..")] {
        let out = pack_command()
            .args([source, "--json"])
            .current_dir(base.path(here))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{here}: {}", text(&out.stderr));
        assert_eq!(
            query(&out.stdout, "value['details']['archive']"),
            base.path("p.tar.gz").to_str().unwrap(),
            "{here}"
        );
        assert_eq!(
            sha256_hex(&std::fs::read(base.path("p.tar.gz")).unwrap()),
            query(&out.stdout, "value['details']['sha256']")
        );
        assert_eq!(
            base.listing("p"),
            source_before,
            "{here}: pack wrote in SOURCE"
        );
        std::fs::remove_file(base.path("p.tar.gz")).unwrap();
    }
    // From outside, the default is where it always was: the working folder.
    let out = base.pack(&["p"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(base.path("p.tar.gz").exists());
    // And it still never replaces what is there.
    let out = pack_command()
        .arg(".")
        .current_dir(base.path("p"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert_eq!(base.listing("p"), source_before);
}

#[test]
fn a_folder_emptied_by_ignore_rules_is_left_out_and_an_empty_one_is_kept() {
    let base = Base::new("pruned");
    base.write("p/.gitignore", b"*.log\nbuild/\n");
    base.write("p/keep/a.txt", b"a");
    // Everything in these is ignored, at one depth and at two.
    base.write("p/logs/run.log", b"x");
    base.write("p/nest/deeper/run.log", b"x");
    // A folder with one ignored and one packed file stays, with the file.
    base.write("p/mixed/run.log", b"x");
    base.write("p/mixed/kept.txt", b"k");
    // Not entered at all: ignored as a folder.
    base.write("p/build/out.bin", b"x");
    // Empty in SOURCE: kept.
    std::fs::create_dir_all(base.path("p/hollow/inner")).unwrap();
    // Emptied by --exclude rather than .gitignore.
    base.write("p/drafts/one.tmp", b"x");
    // Holds only a symlink: nothing was left out by a rule, so it stays.
    std::fs::create_dir_all(base.path("p/links")).unwrap();
    std::os::unix::fs::symlink("../keep/a.txt", base.path("p/links/a")).unwrap();

    let out = base.pack(&["p", "-o", "x.tar", "--exclude", "*.tmp", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let listed = Command::new("tar")
        .args(["-tf"])
        .arg(base.path("x.tar"))
        .output()
        .unwrap();
    let mut names: Vec<String> = text(&listed.stdout)
        .lines()
        .map(|line| line.trim_end_matches('/').to_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            ".gitignore",
            "hollow",
            "hollow/inner",
            "keep",
            "keep/a.txt",
            "links",
            "mixed",
            "mixed/kept.txt",
        ]
    );
    assert_eq!(query(&out.stdout, "value['details']['entries']"), "8");
    // The same tree packs the same way without the ignore rules.
    let out = base.pack(&[
        "p",
        "-o",
        "all.tar",
        "--no-gitignore",
        "--dry-run",
        "--json",
    ]);
    let files = query(
        &out.stdout,
        "[f['path'] for f in value['details']['files']]",
    );
    assert!(files.contains("logs/run.log") && files.contains("nest/deeper/run.log"));
}

#[test]
fn a_kubeconfig_refuses_like_any_credential_file() {
    for name in ["kubeconfig", ".kube/config", "clusters/prod.kubeconfig"] {
        let base = Base::new("kube");
        base.write("p/a.txt", b"a");
        base.write(
            &format!("p/{name}"),
            b"apiVersion: v1\nkind: Config\nusers: []\n",
        );
        let before = base.listing("");
        let out = base.pack(&["p", "-o", "x.tar", "--json"]);
        assert_eq!(out.status.code(), Some(2), "{name}");
        assert_eq!(
            query(
                &out.stdout,
                "(value['reason']['code'], value['details']['secrets'][0]['path'], value['details']['secrets'][0]['why'])"
            ),
            format!("('secrets_found', '{name}', 'credentials')")
        );
        assert_eq!(
            base.listing(""),
            before,
            "{name}: a refusal wrote something"
        );
    }
    // A file merely called config, outside .kube, is not one.
    let base = Base::new("kube-not");
    base.write("p/app/config", b"colour = blue\n");
    assert_eq!(base.pack(&["p", "-o", "x.tar"]).status.code(), Some(0));
}

#[test]
fn the_manifest_file_is_the_json_details() {
    let base = Base::new("manifest");
    base.write("p/a.txt", b"alpha");
    let out = base.pack(&[
        "p",
        "-o",
        "p.tar",
        "--manifest",
        "p.manifest.json",
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let manifest = std::fs::read(base.path("p.manifest.json")).unwrap();
    let keys = query(&manifest, "sorted(value)");
    assert_eq!(
        keys,
        "['archive', 'bytes', 'dry_run', 'entries', 'files', 'format', 'sha256', 'skipped_excluded', 'skipped_ignored', 'skipped_symlinks']"
    );
    // The details also say how to take the archive back. That is not in the
    // manifest file: the undo record holds the manifest's own digest, so it
    // is written after it.
    assert_eq!(
        query(&manifest, "value"),
        query(
            &out.stdout,
            "{k: v for k, v in value['details'].items() if k != 'undo'}"
        )
    );
    assert_eq!(
        query(&out.stdout, "value['details']['undo']['recorded']"),
        "True"
    );
    assert_eq!(query(&manifest, "value['format']"), "tar");
    let mode = std::fs::metadata(base.path("p.tar"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "the archive keeps its private mode");
    assert!(
        std::fs::read_dir(&base.0).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".partial")),
        "a temporary file was left"
    );
}

#[test]
fn bad_requests_are_refused_with_codes() {
    let base = Base::new("bad");
    base.write("p/a.txt", b"a");
    base.write("file.txt", b"not a folder");
    std::fs::create_dir_all(base.path("empty")).unwrap();
    std::os::unix::fs::symlink("p", base.path("p-link")).unwrap();
    let cases: &[(&[&str], i32, &str)] = &[
        (&["p", "-o", "p.zip", "--json"], 2, "unsupported_format"),
        (&["p", "-o", "p.gz", "--json"], 2, "unsupported_format"),
        (&["absent", "--json"], 3, "missing_input"),
        (&["file.txt", "--json"], 2, "invalid_arguments"),
        (&["p-link", "--json"], 2, "unsafe_input"),
        (&["--json"], 2, "invalid_arguments"),
        (&["p", "--frobnicate", "--json"], 2, "unknown_option"),
        (
            &["p", "--dry-run", "--manifest", "m.json", "--json"],
            2,
            "invalid_arguments",
        ),
        (&["empty", "--json"], 1, "nothing_to_do"),
        (
            &["p", "-o", "no-such-folder/p.tar", "--json"],
            3,
            "missing_input",
        ),
    ];
    for (args, code, reason) in cases {
        let before = base.listing("");
        let out = base.pack(args);
        assert_eq!(
            out.status.code(),
            Some(*code),
            "{args:?}: {}",
            text(&out.stderr)
        );
        assert_eq!(
            query(&out.stdout, "value['reason']['code']"),
            *reason,
            "{args:?}"
        );
        assert_eq!(base.listing(""), before, "{args:?} wrote something");
    }
}

#[test]
fn special_files_refuse_and_name_themselves() {
    let base = Base::new("fifo");
    base.write("p/a.txt", b"a");
    let status = Command::new("mkfifo")
        .arg(base.path("p/pipe"))
        .status()
        .unwrap();
    assert!(status.success());
    let out = base.pack(&["p", "-o", "x.tar", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        query(&out.stdout, "value['reason']['code']"),
        "unsafe_input"
    );
    assert_eq!(query(&out.stdout, "value['details']['paths']"), "['pipe']");
    assert!(!base.path("x.tar").exists());
    let out = base.pack(&["p", "-o", "x.tar", "--exclude", "pipe"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
}

#[test]
fn version_help_and_contract() {
    let base = Base::new("info");
    let out = base.pack(&["--version"]);
    assert_eq!(
        text(&out.stdout).trim(),
        format!("pack {}", env!("CARGO_PKG_VERSION"))
    );
    let out = base.pack(&["--help"]);
    assert!(text(&out.stdout).starts_with("pack:"));
    let out = base.pack(&["contract", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(query(&out.stdout, "value['details']['tool']"), "pack");
    assert_eq!(
        query(
            &out.stdout,
            "value['details']['formats']['archive_creation']['supported']"
        ),
        "['.tar.gz', '.tgz', '.tar']"
    );
}

#[test]
fn fake_gzip_in_path_and_gzip_env_vars_never_affect_pack() {
    use std::os::unix::fs::PermissionsExt;
    let base = Base::new("fake-gzip");
    base.write("src/a.txt", b"reproducible payload\n");
    let fake_bin = base.path("fake-bin");
    let sentinel = base.path("hit-gzip");
    std::fs::create_dir_all(&fake_bin).unwrap();
    let fake_gzip = fake_bin.join("gzip");
    std::fs::write(
        &fake_gzip,
        format!("#!/bin/sh\necho hit > '{}'\nexit 99\n", sentinel.display()),
    )
    .unwrap();
    std::fs::set_permissions(&fake_gzip, std::fs::Permissions::from_mode(0o755)).unwrap();

    let clean = base.pack(&["src", "-o", "clean.tar.gz", "--json"]);
    assert_eq!(clean.status.code(), Some(0), "{}", text(&clean.stderr));

    let poisoned_path = format!(
        "{}:{}",
        fake_bin.display(),
        etude_cli_support::system_tool::TRUSTED_PATH
    );
    let poisoned = test_tool::keyed_tool(env!("CARGO_BIN_EXE_pack"))
        .current_dir(&base.0)
        .args(["src", "-o", "poisoned.tar.gz", "--json"])
        .env("PATH", &poisoned_path)
        .env("GZIP", "-9 --no-such-flag")
        .env("GZIP_BINDIR", &fake_bin)
        .output()
        .unwrap();
    assert_eq!(
        poisoned.status.code(),
        Some(0),
        "{}",
        text(&poisoned.stderr)
    );
    assert!(!sentinel.exists(), "fake gzip in PATH was executed");
    assert_eq!(
        std::fs::read(base.path("clean.tar.gz")).unwrap(),
        std::fs::read(base.path("poisoned.tar.gz")).unwrap(),
        "poisoned PATH or GZIP env altered pack output bytes"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn non_utf8_filename_with_control_bytes_is_sanitized_in_stderr() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let base = Base::new("non-utf8-ctrl");
    let src = base.path("src");
    std::fs::create_dir_all(&src).unwrap();
    let bad = OsString::from_vec(b"bad\x1b[31m\xff.txt".to_vec());
    std::fs::write(src.join(bad), b"x").unwrap();

    let out = base.pack(&["src", "-o", "out.tar"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = text(&out.stderr);
    assert!(
        !stderr.contains('\x1b'),
        "pack stderr emitted raw ESC byte: {stderr:?}"
    );
    assert!(
        stderr.contains("bad?[31m"),
        "expected sanitized path: {stderr:?}"
    );
}

/// The binary, with its undo records kept in a throwaway state folder and
/// sealed with a throwaway key, never the developer's own.
fn pack_command() -> Command {
    test_tool::keyed_tool(env!("CARGO_BIN_EXE_pack"))
}
