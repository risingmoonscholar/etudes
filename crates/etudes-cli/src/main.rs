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
//! Beyond the tools, five commands of its own: `history` and `undo` over the
//! tools' undo records (see history.rs), `mcp` and `--tool-schema`, the tools
//! as typed agent tools (see mcp.rs), and `proposer`, sweep's built-in
//! proposer as a `--proposer` program (see proposer.rs).

mod history;
mod jsonv;
mod mcp;
mod proposer;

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
  etudes history [--json] [--limit N] [--tool sweep|stash|unpack|pack]
                            every sweep, stash, unpack and pack undo record,
                            newest first; reads only, never names a file
  etudes undo [ID] [--json] reverse that operation, or the newest one any
                            tool can still reverse. For unpack and pack this
                            removes what was made, only while it is unchanged
  etudes proposer [--root DIR]
                            sweep's built-in proposer as a --proposer program:
                            a request on stdin, a proposal on stdout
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

fn show_text(json: bool, key: &str, value: &str) {
    if json {
        println!(
            "{}",
            etude_core::json::obj(&[(key, etude_core::json::str(value))])
        );
    } else {
        println!("{value}");
    }
}

fn argument_error(json: bool, schema: &str, message: &str, usage: &str) -> ExitCode {
    eprintln!("etudes: {message}\n\n{usage}");
    if json {
        use etude_core::json as j;
        println!(
            "{}",
            j::obj(&[
                ("schema", j::str(schema)),
                ("status", j::str("refused")),
                ("reason", j::str("invalid_arguments")),
                ("message", j::str(message))
            ])
        );
    }
    ExitCode::from(2)
}

fn dispatch(argv0: &OsStr, mut args: Vec<OsString>) -> ExitCode {
    if let Some(run) = Path::new(argv0).file_name().and_then(tool) {
        return run(args);
    }
    // `--proposer` takes an executable and no arguments, so the proposer is
    // also reachable by name, as the tools are.
    if Path::new(argv0).file_name() == Some(OsStr::new("etudes-proposer")) {
        return proposer::run(&args);
    }
    if args.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let sub = args.remove(0);
    if let Some(run) = tool(&sub) {
        return run(args);
    }
    // These commands accept no options of their own. Protocol commands that
    // reject --json still return a machine-readable argument error for it.
    let json = || etude_cli_support::args::json_before_terminator_os(&args);
    match sub.to_str() {
        Some("history") => history::history(&args),
        Some("undo") => history::undo(&args),
        Some("proposer") => proposer::run(&args),
        Some(cmd @ ("mcp" | "--tool-schema" | "tool-schema")) if json() => argument_error(
            true,
            "etudes/1",
            &format!("{cmd} takes no arguments."),
            USAGE,
        ),
        Some("mcp") => mcp::serve(&args),
        Some("--tool-schema" | "tool-schema") => mcp::print_schema(&args),
        Some("help" | "--help" | "-h") => {
            show_text(json(), "help", USAGE);
            ExitCode::SUCCESS
        }
        Some("version" | "--version" | "-V") => {
            show_text(json(), "version", &format!("etudes {VERSION}"));
            ExitCode::SUCCESS
        }
        _ => argument_error(
            sub == "--json" || (sub != "--" && json()),
            "etudes/1",
            &format!(
                "unknown command '{}'. Nothing was changed.",
                sub.to_string_lossy().escape_debug()
            ),
            USAGE,
        ),
    }
}
