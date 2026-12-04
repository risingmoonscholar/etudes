use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;
use test_tool::keyed_tool;

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("unpack-cli-input-{}-{serial}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn zip(&self) -> PathBuf {
        std::fs::write(self.0.join("payload.txt"), b"payload").unwrap();
        let zip = self.0.join("input.zip");
        let result = Command::new("zip")
            .args(["-q", "-j"])
            .arg(&zip)
            .arg(self.0.join("payload.txt"))
            .output()
            .expect("zip must be installed for unpack tests");
        assert!(
            result.status.success(),
            "could not create zip fixture: {result:?}"
        );
        zip
    }

    fn run(&self, args: &[&str]) -> Output {
        keyed_tool(env!("CARGO_BIN_EXE_unpack"))
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        // An extracted file keeps an archived "everyone deny delete" ACL
        // (`macos_bsdtar_archive_with_acl_plus_mode_lists_and_extracts`), so
        // ACLs are removed first, pass or fail, or the folder is left behind.
        #[cfg(target_os = "macos")]
        let _ = Command::new("/bin/chmod")
            .args(["-R", "-N"])
            .arg(&self.0)
            .status();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn assert_refused_without_writes(output: Output, input: &str, root: &Path) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(2),
        "{input} should be refused: {stderr}"
    );
    assert!(
        stderr.contains(input),
        "refusal must name {input}: {stderr}"
    );
    assert_eq!(
        std::fs::read_dir(root).unwrap().count(),
        2,
        "refusal wrote into {}",
        root.display()
    );
}

#[test]
fn unknown_flags_after_archive_are_refused_and_named() {
    let d = TestDir::new();
    let zip = d.zip();
    let out = d.0.join("out");
    for flag in ["--lst", "--typo"] {
        let output = d.run(&[zip.to_str().unwrap(), "--into", out.to_str().unwrap(), flag]);
        assert_refused_without_writes(output, flag, &d.0);
    }
}

#[test]
fn valued_flags_refuse_missing_or_flag_shaped_values() {
    let d = TestDir::new();
    let zip = d.zip();
    let archive = zip.to_str().unwrap();
    for (args, bad) in [
        (vec![archive, "--into"], "--into"),
        (vec![archive, "--into", "--json"], "--json"),
        (vec![archive, "--max-size"], "--max-size"),
        (vec![archive, "--max-size", "--json"], "--json"),
    ] {
        let output = d.run(&args);
        assert_refused_without_writes(output, bad, &d.0);
    }
}

#[test]
fn malformed_or_overflowing_max_size_is_refused_and_named() {
    let d = TestDir::new();
    let zip = d.zip();
    let archive = zip.to_str().unwrap();
    for bad in ["abc", "1x", "-5", "99999999999999999999G", "17179869184G"] {
        let output = d.run(&[
            archive,
            "--into",
            d.0.join("out").to_str().unwrap(),
            "--max-size",
            bad,
        ]);
        assert_refused_without_writes(output, bad, &d.0);
    }
}

fn write_single_file_tar(path: &Path, member_name: &[u8], body: &[u8]) {
    assert!(member_name.len() <= 100);
    let mut header = [0u8; 512];
    header[..member_name.len()].copy_from_slice(member_name);
    header[100..108].copy_from_slice(b"0000644\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    let size_oct = format!("{:011o}\0", body.len());
    header[124..136].copy_from_slice(size_oct.as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].copy_from_slice(b"        ");
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
    let cksum = format!("{sum:06o}\0 ");
    header[148..156].copy_from_slice(cksum.as_bytes());

    let mut data = Vec::new();
    data.extend_from_slice(&header);
    data.extend_from_slice(body);
    let pad = (512 - (body.len() % 512)) % 512;
    data.extend(std::iter::repeat_n(0u8, pad));
    data.extend_from_slice(&[0u8; 1024]);
    std::fs::write(path, data).unwrap();
}

#[test]
fn plain_unpack_list_sanitizes_control_bytes_while_json_preserves_them_escaped() {
    let d = TestDir::new();
    let archive = d.0.join("ctrl.tar");
    write_single_file_tar(&archive, b"evil\x1b[31m\rname.txt", b"hello");

    let plain = d.run(&[archive.to_str().unwrap(), "--list"]);
    assert_eq!(
        plain.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&plain.stderr)
    );
    let plain_out = String::from_utf8_lossy(&plain.stdout);
    assert!(
        !plain_out.contains('\x1b') && !plain_out.contains('\r'),
        "plain --list emitted raw control bytes: {plain_out:?}"
    );
    assert!(
        plain_out.contains("evil?[31m?name.txt"),
        "expected sanitized member name in plain --list: {plain_out:?}"
    );

    let json = d.run(&[archive.to_str().unwrap(), "--list", "--json"]);
    assert_eq!(
        json.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&json.stderr)
    );
    let json_out = String::from_utf8_lossy(&json.stdout);
    assert!(
        !json_out.contains('\x1b') && !json_out.contains('\r'),
        "JSON --list emitted unescaped control bytes: {json_out:?}"
    );
    assert!(
        json_out.contains(r"evil\u001b[31m\rname.txt"),
        "JSON --list must keep exact name JSON-escaped: {json_out}"
    );
}

#[test]
fn double_dash_prevents_reserved_words_and_flag_names_from_being_parsed_as_commands() {
    let d = TestDir::new();
    let tar_path = d.0.join("-weird.tar");
    write_single_file_tar(&tar_path, b"hello.txt", b"world");
    // Also place archives named after reserved words and flags.
    for name in ["contract", "help", "version", "--list"] {
        std::fs::copy(&tar_path, d.0.join(name)).unwrap();
    }

    // `unpack --list -- -weird.tar` lists the leading-dash archive.
    let dash_out = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .current_dir(&d.0)
        .args(["--list", "--", "-weird.tar"])
        .output()
        .unwrap();
    assert_eq!(
        dash_out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&dash_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&dash_out.stdout).contains("hello.txt"),
        "{}",
        String::from_utf8_lossy(&dash_out.stdout)
    );

    // `unpack --list --json -- <reserved>` treats `<reserved>` as an archive
    // path (failing unsupported_format because it has no archive suffix), NEVER
    // running `contract`, `help`, or `version`.
    for reserved in ["contract", "help", "version"] {
        let out = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
            .current_dir(&d.0)
            .args(["--list", "--json", "--", reserved])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "{reserved}: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains(r#""code":"unsupported_format""#),
            "{reserved} did not reach archive dispatch: {stdout}"
        );
    }

    // `unpack -- --list` treats `--list` as an archive path, not as the --list flag.
    let flag_named = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .current_dir(&d.0)
        .args(["--json", "--", "--list"])
        .output()
        .unwrap();
    assert_eq!(flag_named.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&flag_named.stdout).contains(r#""operation":"extract""#),
        "archive named --list must not switch operation to list: {}",
        String::from_utf8_lossy(&flag_named.stdout)
    );

    // Extra word after `--` is refused.
    let extra = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .current_dir(&d.0)
        .args(["--list", "--", "-weird.tar", "extra.tar"])
        .output()
        .unwrap();
    assert_eq!(extra.status.code(), Some(2));

    // Bare `--` with no archive is refused.
    let bare = d.run(&["--"]);
    assert_eq!(bare.status.code(), Some(2));
}

#[cfg(target_os = "macos")]
#[test]
fn macos_bsdtar_archive_with_acl_plus_mode_lists_and_extracts() {
    let d = TestDir::new();
    let src = d.0.join("src");
    std::fs::create_dir(&src).unwrap();
    let f = src.join("acl.txt");
    std::fs::write(&f, b"acl content").unwrap();
    let chmod = Command::new("/bin/chmod")
        .args(["+a", "everyone deny delete"])
        .arg(&f)
        .status()
        .unwrap();
    if !chmod.success() {
        // Temp volume without ACL support; unit test still covers the parser.
        return;
    }
    let archive = d.0.join("acl.tar");
    let tar = Command::new("/usr/bin/tar")
        .args(["--acls", "-cf"])
        .arg(&archive)
        .args(["-C"])
        .arg(&src)
        .arg("acl.txt")
        .status()
        .unwrap();
    let _ = Command::new("/bin/chmod").args(["-N"]).arg(&f).status();
    assert!(tar.success());

    let out = d.0.join("out");
    let res = d.run(&[
        archive.to_str().unwrap(),
        "--into",
        out.to_str().unwrap(),
        "--no-journal",
    ]);
    assert_eq!(
        res.status.code(),
        Some(0),
        "bsdtar ACL '+' archive must extract cleanly: stderr={}",
        String::from_utf8_lossy(&res.stderr)
    );
    assert_eq!(std::fs::read(out.join("acl.txt")).unwrap(), b"acl content");
}
