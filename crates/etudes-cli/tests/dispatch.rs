//! The multi-call binary reaches each tool both by subcommand and by name,
//! and a tool reached either way answers exactly as its standalone binary.

use std::path::{Path, PathBuf};
use std::process::Output;

#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;

/// Where the etudes binary is. Every run of it, or of a link to it, goes
/// through `run`, which gives it the test key.
fn etudes() -> PathBuf {
    PathBuf::from(test_tool::keyed_tool(env!("CARGO_BIN_EXE_etudes")).get_program())
}
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn run(bin: impl AsRef<Path>, args: &[&str]) -> Output {
    test_tool::keyed_tool(bin.as_ref())
        .args(args)
        .output()
        .expect("run etudes")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A directory of symlinks named after each tool, all pointing at `etudes`.
struct Links(PathBuf);
impl Links {
    fn new(name: &str) -> Links {
        let dir = std::env::temp_dir().join(format!("etudes-links-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for tool in ["sweep", "stash", "unpack", "pack"] {
            std::os::unix::fs::symlink(etudes(), dir.join(tool)).unwrap();
        }
        Links(dir)
    }
    fn get(&self, tool: &str) -> PathBuf {
        self.0.join(tool)
    }
}
impl Drop for Links {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn each_subcommand_reports_its_own_version() {
    for tool in ["sweep", "stash", "unpack", "pack"] {
        let out = run(etudes(), &[tool, "--version"]);
        assert_eq!(out.status.code(), Some(0), "{tool}: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout).trim(), format!("{tool} {VERSION}"));
    }
}

#[test]
fn etudes_reports_its_own_version() {
    for flag in ["version", "--version", "-V"] {
        let out = run(etudes(), &[flag]);
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(text(&out.stdout).trim(), format!("etudes {VERSION}"));
    }
}

#[test]
fn help_names_every_tool() {
    for flag in ["help", "--help", "-h"] {
        let out = run(etudes(), &[flag]);
        assert_eq!(out.status.code(), Some(0));
        let stdout = text(&out.stdout);
        for tool in [
            "etudes sweep",
            "etudes stash",
            "etudes unpack",
            "etudes pack",
            "etudes history",
            "etudes undo",
            "etudes mcp",
            "etudes --tool-schema",
        ] {
            assert!(stdout.contains(tool), "{flag}: {stdout}");
        }
    }
}

#[test]
fn a_tool_help_is_the_tool_help() {
    let out = run(etudes(), &["sweep", "--help"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        text(&out.stdout).starts_with("sweep:"),
        "{}",
        text(&out.stdout)
    );
}

#[test]
fn an_unknown_subcommand_exits_2_and_says_so() {
    let out = run(etudes(), &["polish", "x"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let stderr = text(&out.stderr);
    assert!(stderr.contains("unknown command 'polish'"), "{stderr}");
}

#[test]
fn no_subcommand_shows_usage_and_exits_2() {
    let out = run(etudes(), &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("USAGE"));
}

#[test]
fn a_symlink_named_after_a_tool_runs_that_tool() {
    let links = Links::new("argv0");
    for tool in ["sweep", "stash", "unpack", "pack"] {
        let out = run(links.get(tool), &["--version"]);
        assert_eq!(out.status.code(), Some(0), "{tool}: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout).trim(), format!("{tool} {VERSION}"));
    }
}

#[test]
fn a_symlinked_tool_takes_its_first_argument_as_its_own() {
    // `sweep sweep` is sweep asked about a folder called "sweep", not etudes
    // asked to run sweep: the name already chose the tool.
    let links = Links::new("first-arg");
    let out = run(links.get("unpack"), &["unpack", "--version"]);
    let standalone = run(etudes(), &["unpack", "unpack", "--version"]);
    assert_eq!(out.status.code(), standalone.status.code());
    assert_eq!(out.stdout, standalone.stdout);
}

#[test]
fn a_tool_refuses_a_bad_argument_the_same_way_either_way() {
    let links = Links::new("refusal");
    for tool in ["sweep", "stash", "unpack", "pack"] {
        let via_sub = run(etudes(), &[tool, "--no-such-flag"]);
        let via_link = run(links.get(tool), &["--no-such-flag"]);
        assert_eq!(via_sub.status.code(), via_link.status.code(), "{tool}");
        assert_eq!(via_sub.stderr, via_link.stderr, "{tool}");
        assert_ne!(via_sub.status.code(), Some(0), "{tool}");
    }
}

const CONTRACT_TOOL: &str = "etudes";
const CONTRACT_BINARY: &str = env!("CARGO_BIN_EXE_etudes");
include!("../../etude-cli-support/test-support/argument_probe.rs");
