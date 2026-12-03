// Shared integration-test body, included by each CLI. Probe CARGO_BIN_EXE,
// rather than a possibly stale binary found through PATH.

#[test]
fn capability_contract_matches_the_shipped_binary() {
    run_contract_witness(false);
}

#[test]
fn contract_witness_rejects_unversioned_schema_and_observed_scope_drift() {
    run_contract_witness(true);
}

fn run_contract_witness(negative_controls: bool) {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/check-tool-contracts.py");
    let mut command = std::process::Command::new("python3");
    // The witness gives each run its own key too; this keeps the rule simple:
    // nothing a test starts can reach the login keychain.
    test_tool::with_test_key(&mut command);
    command.arg(script).args(["--tool", CONTRACT_TOOL, "--bin", CONTRACT_BINARY]);
    if negative_controls {
        command.arg("--negative-controls");
    }
    let output = command
        .output()
        .expect("python3 is required for the independent contract witness");
    assert!(
        output.status.success(),
        "contract witness failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn result_envelope_schema_and_refusals_are_versioned() {
    run_contract_witness(false);
}

include!("argument_probe.rs");
