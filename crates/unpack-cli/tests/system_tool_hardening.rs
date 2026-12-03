#![cfg(unix)]

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;
use test_tool::keyed_tool;

struct TestDir(PathBuf);

impl TestDir {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("unpack-hardening-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Build a single-entry POSIX ustar header block with custom `uname`.
fn ustar_block(
    name: &[u8],
    typeflag: u8,
    mode: u32,
    size: u64,
    linkname: &[u8],
    uname: &[u8],
) -> [u8; 512] {
    assert!(name.len() <= 100);
    assert!(linkname.len() <= 100);
    assert!(
        uname.len() <= 31,
        "ustar uname must fit in 32 bytes with NUL"
    );
    let mut blk = [0u8; 512];
    blk[..name.len()].copy_from_slice(name);
    blk[100..108].copy_from_slice(format!("{mode:07o}\0").as_bytes());
    blk[108..116].copy_from_slice(b"0000000\0");
    blk[116..124].copy_from_slice(b"0000000\0");
    blk[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
    blk[136..148].copy_from_slice(b"00000000000\0");
    blk[148..156].copy_from_slice(b"        ");
    blk[156] = typeflag;
    blk[157..157 + linkname.len()].copy_from_slice(linkname);
    blk[257..263].copy_from_slice(b"ustar\0");
    blk[263..265].copy_from_slice(b"00");
    blk[265..265 + uname.len()].copy_from_slice(uname);
    blk[297..301].copy_from_slice(b"root");
    blk[329..337].copy_from_slice(b"0000000\0");
    blk[337..345].copy_from_slice(b"0000000\0");
    let sum: u32 = blk.iter().map(|&b| u32::from(b)).sum();
    blk[148..154].copy_from_slice(format!("{sum:06o}").as_bytes());
    blk[154] = 0;
    blk[155] = b' ';
    blk
}

fn write_tar(path: &Path, blocks: &[[u8; 512]]) {
    let mut bytes = Vec::with_capacity((blocks.len() + 2) * 512);
    for blk in blocks {
        bytes.extend_from_slice(blk);
    }
    bytes.extend_from_slice(&[0u8; 1024]);
    std::fs::write(path, bytes).unwrap();
}

/// Write a POSIX ustar archive containing regular 0644 files with custom
/// `(name, content, uname)` triples.
fn write_ustar_files(path: &Path, files: &[(&[u8], &[u8], &[u8])]) {
    let mut bytes = Vec::new();
    for &(name, content, uname) in files {
        let header = ustar_block(name, b'0', 0o644, content.len() as u64, b"", uname);
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(content);
        let rem = content.len() % 512;
        if rem != 0 {
            bytes.extend(std::iter::repeat_n(0u8, 512 - rem));
        }
    }
    bytes.extend_from_slice(&[0u8; 1024]);
    std::fs::write(path, bytes).unwrap();
}

/// Regression test: a crafted ustar archive whose `uname` contains
/// `\n-rw-r--r-- ...` tries to forge a regular-file row in `tar -tv` and hide a
/// symlink, hardlink, or setgid member. Must be refused on both GNU tar and
/// bsdtar (macOS).
#[test]
fn crafted_ustar_uname_newline_injection_is_refused() {
    let dir = TestDir::new("uname-inject");

    let cases: [(&str, [u8; 512], &str); 3] = [
        (
            "symlink.tar",
            ustar_block(
                b"evil",
                b'2',
                0o777,
                0,
                b"/etc/passwd",
                b"u\n-rw-r--r-- 0 00:00 evil\nx",
            ),
            "symlink",
        ),
        (
            "hardlink.tar",
            ustar_block(
                b"hl",
                b'1',
                0o644,
                0,
                b"/etc/passwd",
                b"u\n-rw-r--r-- 0 00:00 hl\nx",
            ),
            "hard link",
        ),
        (
            "setgid.tar",
            ustar_block(b"sg", b'0', 0o2644, 0, b"", b"u\n-rw-r--r-- 0 00:00 sg\nx"),
            "setuid or setgid",
        ),
    ];

    for (filename, header, expected_kind) in cases {
        let archive = dir.0.join(filename);
        write_tar(&archive, &[header]);

        let listed = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
            .arg(&archive)
            .args(["--list", "--json"])
            .output()
            .unwrap();
        assert_eq!(
            listed.status.code(),
            Some(0),
            "{filename} --list failed: {}",
            String::from_utf8_lossy(&listed.stderr)
        );
        let list_json = String::from_utf8_lossy(&listed.stdout);
        assert!(
            list_json.contains("\"safe\":false"),
            "{filename}: preflight --list was fooled by uname newline injection: {list_json}"
        );

        let dest = dir.0.join(format!("out-{filename}"));
        let extracted = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
            .arg(&archive)
            .arg("--into")
            .arg(&dest)
            .output()
            .unwrap();
        assert_eq!(
            extracted.status.code(),
            Some(2),
            "{filename} was not refused: stdout={} stderr={}",
            String::from_utf8_lossy(&extracted.stdout),
            String::from_utf8_lossy(&extracted.stderr)
        );
        let stderr = String::from_utf8_lossy(&extracted.stderr);
        assert!(
            stderr.contains(expected_kind),
            "{filename}: refusal did not name {expected_kind}: {stderr}"
        );
        assert!(
            !dest.exists(),
            "{filename}: refused archive created destination"
        );
    }

    // Positive control: a regular 0644 member carrying the same newline-laden
    // `uname` must extract cleanly with exactly one row and the right name.
    // Because typed tar listings pass `--numeric-owner`, neither GNU tar 1.35
    // (`src/list.c` lines 1236–1242) nor bsdtar / libarchive v3.7.7
    // (`tar/bsdtar.c` lines 590–594, `tar/read.c` lines 271–274, `tar/util.c`
    // lines 691–697) prints `uname` at all—both emit the numeric `uid`
    // instead, making the header's `uname` bytes irrelevant to `-tv` parsing.
    let regular_archive = dir.0.join("regular-newline-uname.tar");
    write_ustar_files(
        &regular_archive,
        &[(
            b"good.txt",
            b"ordinary payload\n",
            b"u\n-rw-r--r-- 0 00:00 evil\nx",
        )],
    );
    let listed = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&regular_archive)
        .args(["--list", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        listed.status.code(),
        Some(0),
        "regular newline-uname --list failed: {}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let list_json = String::from_utf8_lossy(&listed.stdout);
    assert!(
        list_json.contains("\"safe\":true"),
        "regular newline-uname member should be safe: {list_json}"
    );
    assert!(
        list_json.contains("\"entries\":1"),
        "regular newline-uname member should produce exactly one row: {list_json}"
    );
    assert!(
        list_json.contains("\"paths\":[\"good.txt\"]"),
        "regular newline-uname member should preserve its exact name: {list_json}"
    );

    let regular_dest = dir.0.join("out-regular-newline-uname");
    let extracted = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&regular_archive)
        .arg("--into")
        .arg(&regular_dest)
        .output()
        .unwrap();
    assert_eq!(
        extracted.status.code(),
        Some(0),
        "regular newline-uname extract failed: stdout={} stderr={}",
        String::from_utf8_lossy(&extracted.stdout),
        String::from_utf8_lossy(&extracted.stderr)
    );
    assert_eq!(
        std::fs::read(regular_dest.join("good.txt")).unwrap(),
        b"ordinary payload\n"
    );
    let mut extracted_names: Vec<Vec<u8>> = std::fs::read_dir(&regular_dest)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().as_bytes().to_vec())
        .collect();
    extracted_names.sort();
    assert_eq!(extracted_names, vec![b"good.txt".to_vec()]);
}

/// Regression test: under `LC_ALL=C`, both bsdtar (`safe_fprintf`) and GNU tar
/// (`escape_quoting_style`) escape non-ASCII bytes, backslashes, and newlines
/// in `-tf` and `-tvf`. Verify that `unpack` decodes those escapes before
/// glob matching, depth checking, and row comparison, and that extracted
/// filenames on disk match the archive member names byte-for-byte.
#[test]
fn tar_escaped_non_ascii_backslash_and_newline_names_roundtrip() {
    let dir = TestDir::new("tar-escapes");
    let archive = dir.0.join("names.tar");

    let cafe = "café";
    let sixteen_e = format!("a{}", "é".repeat(16));
    assert_eq!(sixteen_e.len(), 33, "a + 16 * 2-byte UTF-8 é = 33 bytes");
    let literal_backslash = r"foo\bar";
    let with_newline = "line1\nline2";

    let members: [(&[u8], &[u8], &[u8]); 4] = [
        (cafe.as_bytes(), b"cafe-bytes\n", b"root"),
        (sixteen_e.as_bytes(), b"sixteen-e-bytes\n", b"root"),
        (literal_backslash.as_bytes(), b"backslash-bytes\n", b"root"),
        (with_newline.as_bytes(), b"newline-bytes\n", b"root"),
    ];
    write_ustar_files(&archive, &members);

    // 1. Full `--list --json` must report all four decoded names as safe.
    let listed = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .args(["--list", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        listed.status.code(),
        Some(0),
        "--list failed: stdout={} stderr={}",
        String::from_utf8_lossy(&listed.stdout),
        String::from_utf8_lossy(&listed.stderr)
    );
    let list_json = String::from_utf8_lossy(&listed.stdout);
    assert!(list_json.contains("\"safe\":true"), "{list_json}");
    assert!(list_json.contains("\"entries\":4"), "{list_json}");
    assert!(list_json.contains("\"café\""), "{list_json}");
    assert!(
        list_json.contains(&format!("\"{sixteen_e}\"")),
        "{list_json}"
    );
    assert!(list_json.contains("\"foo\\\\bar\""), "{list_json}");
    assert!(list_json.contains("\"line1\\nline2\""), "{list_json}");

    // 2. `--list --glob café` must match the decoded name.
    let glob_cafe = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .args(["--list", "--glob", cafe, "--json"])
        .output()
        .unwrap();
    assert_eq!(
        glob_cafe.status.code(),
        Some(0),
        "--list --glob café failed: stdout={} stderr={}",
        String::from_utf8_lossy(&glob_cafe.stdout),
        String::from_utf8_lossy(&glob_cafe.stderr)
    );
    let glob_cafe_json = String::from_utf8_lossy(&glob_cafe.stdout);
    assert!(glob_cafe_json.contains("\"matched\":1"), "{glob_cafe_json}");
    assert!(
        glob_cafe_json.contains("\"paths\":[\"café\"]"),
        "{glob_cafe_json}"
    );

    // 3. `--list --glob 'foo\\bar'` (escaped backslash in glob syntax) must
    // match the literal-backslash member.
    let glob_bs = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .args(["--list", "--glob", r"foo\\bar", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        glob_bs.status.code(),
        Some(0),
        "--list --glob foo\\\\bar failed: stdout={} stderr={}",
        String::from_utf8_lossy(&glob_bs.stdout),
        String::from_utf8_lossy(&glob_bs.stderr)
    );
    let glob_bs_json = String::from_utf8_lossy(&glob_bs.stdout);
    assert!(glob_bs_json.contains("\"matched\":1"), "{glob_bs_json}");
    assert!(
        glob_bs_json.contains("\"paths\":[\"foo\\\\bar\"]"),
        "{glob_bs_json}"
    );

    // 4. Full extraction must succeed (in particular, the 33-byte `a` + 16 `é`
    // name must not trip MAX_DEPTH from escaped backslashes), and extracted
    // filenames on disk must match the archive member names byte-for-byte.
    let dest = dir.0.join("extracted");
    let extracted = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .arg("--into")
        .arg(&dest)
        .output()
        .unwrap();
    assert_eq!(
        extracted.status.code(),
        Some(0),
        "extraction failed: stdout={} stderr={}",
        String::from_utf8_lossy(&extracted.stdout),
        String::from_utf8_lossy(&extracted.stderr)
    );

    let mut actual: Vec<(Vec<u8>, Vec<u8>)> = std::fs::read_dir(&dest)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().as_bytes().to_vec();
            let body = std::fs::read(entry.path()).unwrap();
            (name, body)
        })
        .collect();
    actual.sort();

    let mut expected: Vec<(Vec<u8>, Vec<u8>)> = members
        .iter()
        .map(|&(name, body, _)| (name.to_vec(), body.to_vec()))
        .collect();
    expected.sort();

    assert_eq!(
        actual, expected,
        "extracted filenames/contents did not match archive byte-for-byte"
    );
}

fn find_in_trusted(name: &str) -> Option<PathBuf> {
    for dir in etude_cli_support::system_tool::TRUSTED_DIRS {
        let candidate = Path::new(dir).join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Plant fake `gzip`, `gunzip`, `bzip2`, `xz`, `tar`, and `unzip` scripts in a
/// directory placed first in `$PATH`, plus hostile option environment variables
/// (`TAR_OPTIONS`, `GZIP`, `GZIP_BINDIR`, `BZIP`, `BZIP2`, `XZ_OPT`,
/// `XZ_DEFAULTS`, `UNZIP`, `UNZIPOPT`, `ZIPINFO`, `ZIPINFOOPT`), and prove none
/// of the fake tools ever run and unpack still succeeds — including with
/// `PATH=/nonexistent`.
#[test]
fn fake_decompressors_in_path_and_tool_env_vars_never_run() {
    let dir = TestDir::new("fake-path");
    let fake_bin = dir.0.join("fake-bin");
    let sentinel_dir = dir.0.join("hits");
    std::fs::create_dir_all(&fake_bin).unwrap();
    std::fs::create_dir_all(&sentinel_dir).unwrap();

    for tool in ["gzip", "gunzip", "bzip2", "xz", "tar", "unzip"] {
        let script = fake_bin.join(tool);
        let sentinel = sentinel_dir.join(format!("ran-{tool}"));
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho hit > '{}'\nexit 99\n", sentinel.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let source = dir.0.join("src");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("hello.txt"), b"trusted child env\n").unwrap();

    let tar_bin = find_in_trusted("tar").expect("trusted tar present");
    let gzip_bin = find_in_trusted("gzip").expect("trusted gzip present");

    // 1. .tar.gz fixture
    let tgz = dir.0.join("sample.tar.gz");
    assert!(
        Command::new(&tar_bin)
            .args(["-czf"])
            .arg(&tgz)
            .arg("-C")
            .arg(&source)
            .arg("hello.txt")
            .status()
            .unwrap()
            .success()
    );

    // 2. bare .gz fixture
    let gz = dir.0.join("note.txt.gz");
    let gz_bytes = Command::new(&gzip_bin)
        .arg("-c")
        .arg(source.join("hello.txt"))
        .output()
        .unwrap();
    assert!(gz_bytes.status.success());
    std::fs::write(&gz, gz_bytes.stdout).unwrap();

    let mut archives: Vec<(&str, PathBuf, &str)> = vec![
        ("tgz", tgz.clone(), "hello.txt"),
        ("gz", gz.clone(), "note.txt"),
    ];

    // 3. .tar.bz2 fixture when bzip2 is installed in trusted dirs
    if find_in_trusted("bzip2").is_some() {
        let tbz = dir.0.join("sample.tar.bz2");
        let ok = Command::new(&tar_bin)
            .args(["-cjf"])
            .arg(&tbz)
            .arg("-C")
            .arg(&source)
            .arg("hello.txt")
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            archives.push(("tbz", tbz, "hello.txt"));
        }
    }

    // 4. .tar.xz fixture when xz is installed in trusted dirs
    if find_in_trusted("xz").is_some() {
        let txz = dir.0.join("sample.tar.xz");
        let ok = Command::new(&tar_bin)
            .args(["-cJf"])
            .arg(&txz)
            .arg("-C")
            .arg(&source)
            .arg("hello.txt")
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            archives.push(("txz", txz, "hello.txt"));
        }
    }

    let poisoned_path = format!(
        "{}:{}",
        fake_bin.display(),
        etude_cli_support::system_tool::TRUSTED_PATH
    );

    for (label, archive, expected_file) in &archives {
        let dest = dir.0.join(format!("out-{label}"));
        let out = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
            .arg(archive)
            .arg("--into")
            .arg(&dest)
            .env("PATH", &poisoned_path)
            .env("TAR_OPTIONS", "--no-such-flag-ever")
            .env("GZIP", "--no-such-flag-ever")
            .env("GZIP_BINDIR", &fake_bin)
            .env("BZIP", "--no-such-flag-ever")
            .env("BZIP2", "--no-such-flag-ever")
            .env("XZ_OPT", "--no-such-flag-ever")
            .env("XZ_DEFAULTS", "--no-such-flag-ever")
            .env("UNZIP", "--no-such-flag-ever")
            .env("UNZIPOPT", "--no-such-flag-ever")
            .env("ZIPINFO", "--no-such-flag-ever")
            .env("ZIPINFOOPT", "--no-such-flag-ever")
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{label} failed under poisoned PATH/env: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::fs::read(dest.join(expected_file)).unwrap(),
            b"trusted child env\n"
        );
    }

    // Also verify PATH=/nonexistent works for both .tar.gz and bare .gz.
    for (label, archive, expected_file) in [
        ("nonexistent-tgz", &tgz, "hello.txt"),
        ("nonexistent-gz", &gz, "note.txt"),
    ] {
        let dest = dir.0.join(format!("out-{label}"));
        let out = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
            .arg(archive)
            .arg("--into")
            .arg(&dest)
            .env("PATH", "/nonexistent")
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{label} failed with PATH=/nonexistent: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::fs::read(dest.join(expected_file)).unwrap(),
            b"trusted child env\n"
        );
    }

    let hits: Vec<String> = std::fs::read_dir(&sentinel_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        hits.is_empty(),
        "fake PATH tools were executed by unpack or its child processes: {hits:?}"
    );
}
