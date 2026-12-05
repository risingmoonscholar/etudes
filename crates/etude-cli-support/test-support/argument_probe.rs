#[test]
fn one_parse_controls_option_values_terminators_and_json_output() {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../etude-cli-support/test-support/argument_cases.py");
    let mut command = std::process::Command::new("python3");
    test_tool::with_test_key(&mut command);
    let result = command
        .arg(script)
        .args([CONTRACT_TOOL, CONTRACT_BINARY])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
