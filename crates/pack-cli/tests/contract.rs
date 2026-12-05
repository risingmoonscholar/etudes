const CONTRACT_TOOL: &str = "pack";
const CONTRACT_BINARY: &str = env!("CARGO_BIN_EXE_pack");
#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;
include!("../../etude-cli-support/test-support/contract_probe.rs");
