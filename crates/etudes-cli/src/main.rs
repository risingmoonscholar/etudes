//! etudes: sweep, stash and unpack in one binary.
//!
//! Two ways in, both reaching the very code the standalone binaries run:
//!
//! - by name: a symlink called `sweep`, `stash` or `unpack` pointing at this
//!   binary runs that tool with every argument as given;
//! - by subcommand: `etudes sweep ...`, `etudes stash ...`, `etudes unpack ...`.
//!
//! Each tool is handed only the arguments past its own name, so it cannot
//! tell which way it was started.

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
  etudes help               show this help
  etudes version            show the version

Each tool takes the arguments it takes on its own; `etudes sweep --help`
shows sweep's. A symlink named sweep, stash or unpack that points at this
binary runs that tool directly.";

type Tool = fn(Vec<OsString>) -> ExitCode;

fn tool(name: &OsStr) -> Option<Tool> {
    match name.to_str()? {
        "sweep" => Some(sweep_cli::run_cli),
        "stash" => Some(stash_cli::run_cli),
        "unpack" => Some(unpack_cli::run_cli),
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
                "etudes: unknown command '{}'. Nothing was changed. The commands are sweep, stash, unpack, help and version.",
                sub.to_string_lossy().escape_debug()
            );
            ExitCode::from(2)
        }
    }
}
