#[cfg(target_os = "macos")]
fn matrix(mode: &str) {
    // The script runs unpack; its undo records go to a throwaway state folder.
    let output = std::process::Command::new("python3")
        .env(
            "ETUDE_STATE_DIR",
            std::env::temp_dir().join("etudes-unpack-test-state"),
        )
        .env("ETUDE_JOURNAL_KEY", "5a".repeat(32))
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
