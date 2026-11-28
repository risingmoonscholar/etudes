//! etudes: sweep, stash, unpack and pack in one binary.
//!
//! Two ways in, both reaching the very code the standalone binaries run:
//!
//! - by name: a symlink called `sweep`, `stash`, `unpack` or `pack` pointing at this
//!   binary runs that tool with every argument as given;
//! - by subcommand: `etudes sweep ...`, `etudes stash ...`, `etudes unpack ...`,
//!   `etudes pack ...`.
//!
//! Each tool is handed only the arguments past its own name, so it cannot
//! tell which way it was started.
//!
//! Beyond the tools, four commands of its own: `history` and `undo` over both
//! tools' undo records (see history.rs), and `mcp` and `--tool-schema`, the
//! tools as typed agent tools (see mcp.rs).

mod history;
mod jsonv;
mod mcp;

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const USAGE: &str = "\
etudes: small studies in local-first software

USAGE
  etudes sweep  [ARGS...]   organise the obvious, leave the private alone
  etudes stash  [ARGS...]   move a folder's contents aside, bring them back
  etudes unpack [ARGS...]   extract an archive into its own directory
  etudes pack   [ARGS...]   pack a folder into a reproducible archive,
                            leaving secrets and .gitignore'd files out
  etudes history [--json] [--limit N] [--tool sweep|stash]
                            every sweep and stash undo record, newest first;
                            reads only, never names a file
  etudes undo [ID] [--json] reverse that operation, or the newest one either
                            tool can still reverse
  etudes mcp                serve the tools over MCP (JSON-RPC on stdio)
  etudes --tool-schema      print the MCP tool definitions as JSON
  etudes help               show this help
  etudes version            show the version

Each tool takes the arguments it takes on its own; `etudes sweep --help`
shows sweep's. A symlink named sweep, stash, unpack or pack that points at this
binary runs that tool directly.";

type Tool = fn(Vec<OsString>) -> ExitCode;

fn tool(name: &OsStr) -> Option<Tool> {
    match name.to_str()? {
        "sweep" => Some(sweep_cli::run_cli),
        "stash" => Some(stash_cli::run_cli),
        "unpack" => Some(unpack_cli::run_cli),
        "pack" => Some(pack_cli::run_cli),
        _ => None,
    }
}

fn main() -> ExitCode {
    let mut argv = std::env::args_os();
    let argv0 = argv.next().unwrap_or_default();
    dispatch(&argv0, argv.collect())
}

fn dispatch(argv0: &OsStr, mut args: Vec<OsString>) -> ExitCode {
    if let Some(run) = Path::new(argv0).file_name().and_then(tool) {
        return run(args);
    }
    if args.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let sub = args.remove(0);
    if let Some(run) = tool(&sub) {
        return run(args);
    }
    match sub.to_str() {
        Some("history") => history::history(&args),
        Some("undo") => history::undo(&args),
        Some("mcp") => mcp::serve(&args),
        Some("--tool-schema" | "tool-schema") => mcp::print_schema(&args),
        Some("help" | "--help" | "-h") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("version" | "--version" | "-V") => {
            println!("etudes {VERSION}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!(
                "etudes: unknown command '{}'. Nothing was changed. The commands are sweep, stash, unpack, pack, history, undo, mcp, --tool-schema, help and version.",
                sub.to_string_lossy().escape_debug()
            );
            ExitCode::from(2)
        }
    }
}
