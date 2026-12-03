#![cfg(unix)]

use std::path::PathBuf;
use std::process::Command;

#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;
use test_tool::keyed_tool;

struct TestDir(PathBuf);

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An archive carrying a symlink is refused outright, and nothing outside is
/// touched.
///
/// This test used to assert that unpack SUCCEEDED on such an archive and
/// merely declined to follow the link while tidying junk. That was the right
/// assertion for a tool that extracted symlinks; it is the wrong one now.
/// Measured before the change: `unpack lone.zip` printed "Checked 2 paths
/// before writing anything" and landed `shortcut -> /etc/passwd` in the
/// target, because a name-only listing cannot see a member's type. The
/// symlink is refused at preflight now, so the guarantee is stronger --
/// nothing is written at all -- and this asserts the stronger thing.
#[test]
fn a_tar_carrying_a_symlink_is_refused_and_touches_nothing() {
    let root =
        std::env::temp_dir().join(format!("unpack-tar-symlink-escape-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = TestDir(root);

    let outside = root.0.join("outside");
    std::fs::create_dir(&outside).unwrap();
    let sentinel = outside.join(".DS_Store");
    std::fs::write(&sentinel, b"outside sentinel").unwrap();

    let source = root.0.join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("ordinary.txt"), b"ordinary").unwrap();
    std::os::unix::fs::symlink(&outside, source.join("outside-link")).unwrap();

    let archive = root.0.join("input.tar");
    let tar = Command::new("tar")
        .arg("-cf")
        .arg(&archive)
        .arg("-C")
        .arg(&source)
        .arg(".")
        .status()
        .unwrap();
    assert!(tar.success(), "tar failed with {tar}");

    let dest = root.0.join("target");
    let unpack = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .arg("--into")
        .arg(&dest)
        .output()
        .unwrap();

    // Refused, exit 2, naming the member and offering a recourse.
    assert_eq!(
        unpack.status.code(),
        Some(2),
        "an archive with a symlink was not refused: {}",
        String::from_utf8_lossy(&unpack.stderr)
    );
    let msg = String::from_utf8_lossy(&unpack.stderr).to_string();
    assert!(
        msg.contains("symlink"),
        "the refusal does not name the kind: {msg}"
    );
    assert!(
        msg.contains("outside-link"),
        "the refusal does not name the member: {msg}"
    );
    assert!(
        msg.contains("--list"),
        "the refusal offers no recourse: {msg}"
    );

    // Nothing written, and nothing outside disturbed.
    assert!(
        !dest.exists(),
        "a refused archive still created its destination"
    );
    assert!(sentinel.exists());
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"outside sentinel");
}

/// ZIP has no extractor-level symlink backstop, so its type-listing preflight
/// must reject the link before `unzip` is ever invoked.
#[test]
fn a_zip_carrying_a_symlink_is_refused_and_touches_nothing() {
    let root =
        std::env::temp_dir().join(format!("unpack-zip-symlink-escape-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = TestDir(root);

    let outside = root.0.join("outside");
    std::fs::create_dir(&outside).unwrap();
    let sentinel = outside.join(".DS_Store");
    std::fs::write(&sentinel, b"outside sentinel").unwrap();

    let source = root.0.join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("ordinary.txt"), b"ordinary").unwrap();
    std::os::unix::fs::symlink(&outside, source.join("outside-link")).unwrap();

    let archive = root.0.join("input.zip");
    let zip = match Command::new("zip")
        .arg("-y")
        .arg(&archive)
        .arg("ordinary.txt")
        .arg("outside-link")
        .current_dir(&source)
        .status()
    {
        Ok(status) => status,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            panic!(
                "zip test fixture requires `zip` — install zip \
                 (for example: apt install zip, apk add zip, or dnf install zip)"
            );
        }
        Err(err) => panic!("zip failed to start: {err}"),
    };
    assert!(zip.success(), "zip failed with {zip}");

    let dest = root.0.join("target");
    let unpack = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .arg("--into")
        .arg(&dest)
        .output()
        .unwrap();

    assert_eq!(
        unpack.status.code(),
        Some(2),
        "a ZIP with a symlink was not refused: {}",
        String::from_utf8_lossy(&unpack.stderr)
    );
    let msg = String::from_utf8_lossy(&unpack.stderr).to_string();
    assert!(
        msg.contains("symlink"),
        "the refusal does not name the kind: {msg}"
    );
    assert!(
        msg.contains("outside-link"),
        "the refusal does not name the member: {msg}"
    );
    assert!(
        msg.contains("--list"),
        "the refusal offers no recourse: {msg}"
    );
    assert!(
        !dest.exists(),
        "a refused archive still created its destination"
    );
    assert!(sentinel.exists());
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"outside sentinel");
}

/// The ZIP plain and typed listings use different display formats.  This is
/// the ordinary case that proves their rows still line up before extraction.
#[test]
fn a_benign_zip_with_directory_spaced_and_non_ascii_names_extracts() {
    let root = std::env::temp_dir().join(format!("unpack-zip-benign-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = TestDir(root);

    let source = root.0.join("source");
    let nested = source.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join(" spaced  name.txt"), b"nested").unwrap();
    std::fs::write(source.join("café.txt"), b"utf8").unwrap();
    std::fs::write(source.join("literal -> arrow.txt"), b"arrow").unwrap();

    let archive = root.0.join("input.zip");
    let zip = match Command::new("zip")
        .args(["-r", "-q"])
        .arg(&archive)
        .arg("nested")
        .arg("café.txt")
        .arg("literal -> arrow.txt")
        .current_dir(&source)
        .status()
    {
        Ok(status) => status,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            panic!(
                "zip test fixture requires `zip` — install zip \
                 (for example: apt install zip, apk add zip, or dnf install zip)"
            );
        }
        Err(err) => panic!("zip failed to start: {err}"),
    };
    assert!(zip.success(), "zip failed with {zip}");

    let dest = root.0.join("target");
    let unpack = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .arg("--into")
        .arg(&dest)
        .status()
        .unwrap();
    assert!(unpack.success(), "benign ZIP was refused: {unpack}");
    // On a miss, say what is there and what the archive holds, as bytes.
    let found = |name: &str| {
        std::fs::read(dest.join(name)).unwrap_or_else(|error| {
            let mut seen = Vec::new();
            let mut stack = vec![dest.clone()];
            while let Some(dir) = stack.pop() {
                for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                    let path = entry.path();
                    seen.push(format!("{:?}", path.strip_prefix(&dest).unwrap_or(&path)));
                    if path.is_dir() {
                        stack.push(path);
                    }
                }
            }
            let run = |args: &[&str]| {
                Command::new("unzip")
                    .args(args)
                    .output()
                    .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
                    .unwrap_or_default()
            };
            let archive = archive.to_str().unwrap();
            let fields: Vec<String> = run(&["-Z", "-v", archive])
                .lines()
                .filter(|l| {
                    let l = l.to_ascii_lowercase();
                    l.contains("central directory entry")
                        || l.contains("general purpose")
                        || l.contains("extra field")
                        || l.contains("unicode")
                        || l.contains("utf")
                        || l.contains("0x7075")
                        || l.contains("file system or operating system of origin")
                })
                .map(str::to_owned)
                .collect();
            let build: Vec<String> = run(&["-v"])
                .lines()
                .filter(|l| l.contains("UnZip") || l.contains("UNICODE") || l.contains("ICONV"))
                .map(str::to_owned)
                .collect();
            let raw = Command::new("python3")
                .args(["-I", "-c", "import sys, zipfile\nfor i in zipfile.ZipFile(sys.argv[1]).infolist():\n    print(hex(i.flag_bits), i.create_system, i.extra.hex(), i.orig_filename.encode('utf-8', 'surrogateescape').hex(), repr(i.filename))", archive])
                .output()
                .map(|out| String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
                .unwrap_or_default();
            let packages = Command::new("dpkg-query")
                .args(["-W", "zip", "unzip"])
                .output()
                .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
                .unwrap_or_default();
            let mut direct = Command::new("unzip");
            let probe = root.0.join("probe");
            direct.env_clear().env("PATH", "/usr/bin:/bin").env("LC_ALL", "C");
            direct.args(["-o", "-q", archive, "-d"]).arg(&probe);
            let direct = direct.output().map(|out| out.status.success()).unwrap_or(false);
            let probed: Vec<String> = std::fs::read_dir(&probe)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| format!("{:?}", e.file_name()))
                .collect();
            panic!(
                "{name:?}: {error}; extracted: {seen:?}; unzip -Z1: {:?}; entries: {fields:#?}; \
                 raw (flags, system, extra, name bytes): {raw}; packages: {packages}; \
                 plain `LC_ALL=C unzip -o -q` here (ok={direct}): {probed:?}; \
                 unzip build: {build:?}; LANG={:?} LC_ALL={:?}",
                run(&["-Z1", archive]),
                std::env::var("LANG").ok(),
                std::env::var("LC_ALL").ok(),
            )
        })
    };
    assert_eq!(found("nested/ spaced  name.txt"), b"nested");
    assert_eq!(found("café.txt"), b"utf8");
    assert_eq!(found("literal -> arrow.txt"), b"arrow");
}

#[test]
fn a_benign_tar_gz_reports_the_visible_entry_count_as_checked() {
    let root = std::env::temp_dir().join(format!("unpack-targz-count-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = TestDir(root);

    let source = root.0.join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("ordinary.txt"), b"ordinary").unwrap();
    let archive = root.0.join("input.tar.gz");
    let tar = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&source)
        .arg(".")
        .status()
        .unwrap();
    assert!(tar.success(), "tar failed with {tar}");

    let dest = root.0.join("target");
    let unpack = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .arg("--into")
        .arg(&dest)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        unpack.status.success(),
        "benign tar.gz failed: {:?}",
        unpack
    );
    let stdout = String::from_utf8_lossy(&unpack.stdout);
    assert!(
        stdout.contains("\"entries\":2"),
        "unexpected listing count: {stdout}"
    );
    assert!(
        stdout.contains("\"paths_checked\":2"),
        "type count diverged: {stdout}"
    );
}

/// BSD tar changes old timestamps from `Aug 31 18:50` to `Jan  1  2024`.
/// The typed preflight must still reach the member rather than refusing a
/// harmless archive simply because its timestamp has crossed that boundary.
#[test]
fn a_benign_tar_with_an_old_timestamp_extracts() {
    let root = std::env::temp_dir().join(format!("unpack-old-tar-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = TestDir(root);

    let source = root.0.join("source");
    std::fs::create_dir(&source).unwrap();
    let member = source.join("old file -> literal.txt");
    std::fs::write(&member, b"old").unwrap();
    let touch = Command::new("touch")
        .args(["-t", "202401010101"])
        .arg(&member)
        .status()
        .unwrap();
    assert!(touch.success(), "touch failed with {touch}");

    let archive = root.0.join("input.tar");
    let tar = Command::new("tar")
        .arg("-cf")
        .arg(&archive)
        .arg("-C")
        .arg(&source)
        .arg("old file -> literal.txt")
        .status()
        .unwrap();
    assert!(tar.success(), "tar failed with {tar}");

    let dest = root.0.join("target");
    let unpack = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .arg("--into")
        .arg(&dest)
        .status()
        .unwrap();
    assert!(unpack.success(), "old benign tar was refused: {unpack}");
    assert_eq!(
        std::fs::read(dest.join("old file -> literal.txt")).unwrap(),
        b"old"
    );
}
