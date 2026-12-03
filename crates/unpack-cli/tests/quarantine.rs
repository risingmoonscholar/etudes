#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;
#[cfg(not(target_os = "macos"))]
use test_tool::keyed_tool;
#[cfg(target_os = "macos")]
use test_tool::with_test_key;

#[cfg(target_os = "macos")]
fn matrix(mode: &str) {
    let output = with_test_key(&mut std::process::Command::new("python3"))
        .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/quarantine_matrix.py"))
        .arg(mode)
        .arg(env!("CARGO_BIN_EXE_unpack"))
        .output()
        .expect("run quarantine matrix");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
#[test]
#[cfg(target_os = "macos")]
fn every_system_extractor_and_alias_has_measured_quarantine_propagation() {
    matrix("raw");
}
#[test]
#[cfg(target_os = "macos")]
fn unpack_preserves_quarantine_through_anchoring_and_flattening_for_every_format() {
    matrix("unpack");
}

/// On Linux `com.apple.quarantine` does not exist; unpack must report it as
/// `not_applicable` rather than claiming it checked and found it absent.
#[test]
#[cfg(not(target_os = "macos"))]
fn non_macos_reports_quarantine_as_not_applicable() {
    let root = std::env::temp_dir().join(format!("unpack-quarantine-na-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/hello.txt"), b"hello\n").unwrap();
    let archive = root.join("sample.tar");
    let tar = std::process::Command::new("/usr/bin/tar")
        .args(["-cf"])
        .arg(&archive)
        .args(["-C"])
        .arg(root.join("src"))
        .arg("hello.txt")
        .status()
        .expect("create tar fixture");
    assert!(tar.success());

    let dest = root.join("out");
    let output = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .args(["--into"])
        .arg(&dest)
        .arg("--json")
        .output()
        .expect("run unpack");
    assert!(
        output.status.success(),
        "unpack failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("\"quarantine\":\"not_applicable\""),
        "Linux must report quarantine as not_applicable, got: {stdout}"
    );
    assert!(
        !stdout.contains("absent_on_captured_archive"),
        "Linux must never claim to have checked quarantine: {stdout}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
