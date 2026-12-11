//! stash: clean now, decide later.
//!
//! Moves everything in a folder into one hidden holding directory, and brings
//! it all back on demand. It makes no organisational decisions, which is the
//! whole point: before a screen share or a demo you want the folder empty, not
//! sorted.
//!
//! # Why stash moves files sweep refuses
//!
//! `sweep` never moves a file that looks like a personal record, because sweep
//! chooses a *permanent destination* from a guess. stash chooses nothing. It
//! moves everything to one place, keeps a full reversal record, and brings it
//! back. Leaving the tax scan on the Desktop during a screen share would defeat
//! the only thing the user asked for.
//!
//! The rule that makes this safe is therefore different from sweep's: stash is
//! all-or-nothing and fully reversible, and it says out loud what it took.
//!
//! # Where the deadline lives
//!
//! In the holding directory's own name: `.stash-<restore-by-epoch>`. No sidecar
//! file, no second state store, nothing to fall out of sync. The deadline is
//! derived from the filesystem rather than recorded next to it.

mod batches;
mod selection;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use etude_core::plan::{Group, Plan, Signal};
use etude_core::scan::{self, ScanConfig};

#[cfg(target_os = "macos")]
const USAGE: &str = "\
stash: clean now, decide later

USAGE
    stash [PATH] [--for DURATION]   move everything into a hidden holding folder
    --reason TEXT                   stash/select: say why; shown by status (max 256 bytes)
    --ttl DURATION                  stash/select: let `stash gc` purge it after DURATION
    stash select PATH...           stash exactly the chosen items; folders move whole
    stash select --from0 FILE|-     read NUL-terminated UTF-8 paths; '-' reads stdin
    --into FOLDER                   where stash select keeps what it holds
    stash pop --id ID               restore exactly one operation
    stash pop --id ID --item ITEM   restore one item from an operation
    stash restore ID FILE           restore one item by its name or relative path
                                    (also: stash pop ID FILE, --id ID --file FILE)
    stash pop ID                    restore an operation id directly
    stash pop [PATH]                restore the unique batch for PATH (or here)
    stash pop [PATH] --latest       restore the latest live batch; no PATH means all
    stash pop [PATH] --if-due       pop only if the deadline has passed;
                                    exit 2 when early, 1 when nothing stashed,
                                    3 when there is no folder at PATH
    stash status [PATH]             what is stashed, and when it is due back
    stash inspect --id ID           inspect item ids and what remains held
    stash status --all              every stash this machine's journals know,
                                    paths redacted; --paths shows them to a
                                    person at a terminal
    --show-origins                  status/list: show each stash's folder and the
                                    folders its items came from, to any caller
                                    that asks (an agent included). Never the
                                    default; never file names
    stash list                      the same as status; both show bytes held,
                                    age and reason, and change nothing
    stash gc [--dry-run]            permanently delete what --ttl batches hold once
                                    expired; batches without --ttl are never purged
    --no-gc                         stash/select: do not purge expired --ttl
                                    batches after this stash (by default a
                                    stash ends by doing what `stash gc` does)
    stash contract --json           print the versioned capability contract
    --no-journal                    folder mode only; removes undo. stash select needs undo
    --allow-home                    stash your whole home folder; refused without it
    --json                          machine-readable output (for agents)
    --progress-json                 bounded versioned progress on stderr while
                                    items move or restore
    --export-plan FILE               save a private bound plan, without moving
    --plan FILE --plan-digest SHA     apply exactly what was exported
    --version                       print the version and exit
    stash help

DURATION
    30m  2h  3d  1w        default: no deadline, restore whenever
                           --for is a reminder only and never deletes anything

KEY
    ETUDE_JOURNAL_KEY  64 hex digits (32 random bytes), overrides the keychain.
                       Retain the same key for undo; see README for setup.

stash moves everything sweep can see, including Finder-tagged items and the
files sweep would refuse to organise. Hidden items are left in place, and it
says how many. A tagged item that would have to cross volumes is the one thing
it leaves, because the copy would drop the tag; it then says the folder is NOT
clear.
That is deliberate: clearing a folder for a screen share means clearing it.
With a journal, everything is reversible. stash prints what it took.";

#[cfg(not(target_os = "macos"))]
const USAGE: &str = "\
stash: clean now, decide later

USAGE
    stash [PATH] [--for DURATION]   move everything into a hidden holding folder
    --reason TEXT                   stash/select: say why; shown by status (max 256 bytes)
    --ttl DURATION                  stash/select: let `stash gc` purge it after DURATION
    stash select PATH...           stash exactly the chosen items; folders move whole
    stash select --from0 FILE|-     read NUL-terminated UTF-8 paths; '-' reads stdin
    --into FOLDER                   where stash select keeps what it holds
    stash pop --id ID               restore exactly one operation
    stash pop --id ID --item ITEM   restore one item from an operation
    stash restore ID FILE           restore one item by its name or relative path
                                    (also: stash pop ID FILE, --id ID --file FILE)
    stash pop ID                    restore an operation id directly
    stash pop [PATH]                restore the unique batch for PATH (or here)
    stash pop [PATH] --latest       restore the latest live batch; no PATH means all
    stash pop [PATH] --if-due       pop only if the deadline has passed;
                                    exit 2 when early, 1 when nothing stashed,
                                    3 when there is no folder at PATH
    stash status [PATH]             what is stashed, and when it is due back
    stash inspect --id ID           inspect item ids and what remains held
    stash status --all              every stash this machine's journals know,
                                    paths redacted; --paths shows them to a
                                    person at a terminal
    --show-origins                  status/list: show each stash's folder and the
                                    folders its items came from, to any caller
                                    that asks (an agent included). Never the
                                    default; never file names
    stash list                      the same as status; both show bytes held,
                                    age and reason, and change nothing
    stash gc [--dry-run]            permanently delete what --ttl batches hold once
                                    expired; batches without --ttl are never purged
    --no-gc                         stash/select: do not purge expired --ttl
                                    batches after this stash (by default a
                                    stash ends by doing what `stash gc` does)
    stash contract --json           print the versioned capability contract
    --no-journal                    folder mode only; removes undo. stash select needs undo
    --allow-home                    stash your whole home folder; refused without it
    --json                          machine-readable output (for agents)
    --progress-json                 bounded versioned progress on stderr while
                                    items move or restore
    --export-plan FILE               save a private bound plan, without moving
    --plan FILE --plan-digest SHA     apply exactly what was exported
    --version                       print the version and exit
    stash help

DURATION
    30m  2h  3d  1w        default: no deadline, restore whenever
                           --for is a reminder only and never deletes anything

KEY
    ETUDE_JOURNAL_KEY  64 hex digits (32 random bytes), overrides journal.key
                       (mode 0600, readable only by you, in the state folder).
                       Retain the same key for undo; see README for setup.

stash moves everything sweep can see, including the files sweep would refuse
to organise. Hidden items are left in place, and it says how many.
That is deliberate: clearing a folder for a screen share means clearing it.
With a journal, everything is reversible. stash prints what it took.";

macro_rules! println {
    () => { etude_cli_support::envelope::print(String::new()) };
    ($($arg:tt)*) => { etude_cli_support::envelope::print(format!($($arg)*)) };
}

/// Run `stash` on `args`, the arguments past the program name.
///
/// The standalone `stash` binary and the `etudes` multi-call binary both enter
/// here, so the two behave identically.
pub fn run_cli(args: Vec<std::ffi::OsString>) -> ExitCode {
    let (args, bad) = etude_cli_support::args::decode(args);
    let (parsed, problem) = parse_cli(&args);
    let operation = operation(&parsed);
    etude_cli_support::envelope::begin(
        "stash",
        env!("CARGO_PKG_VERSION"),
        parsed.invocation(operation),
    );
    if let Some(bad) = bad {
        let code = bad.refuse("stash");
        etude_cli_support::envelope::finish(code);
        return code;
    }
    let code = std::panic::catch_unwind(|| {
        if let Err((code, message)) = problem {
            eprintln!("stash: {message}");
            return refuse(code);
        }
        run_main(&parsed, &args)
    })
    .unwrap_or_else(|_| {
        refusal_reason(etude_cli_support::reason::Code::InternalError);
        etude_cli_support::envelope::status("error");
        ExitCode::from(3)
    });
    etude_cli_support::envelope::finish(code);
    code
}

use etude_cli_support::args::{OptionError, ParsedArgs, parse_options};
use etude_cli_support::envelope::Operation;
use etude_cli_support::reason::Code;

fn operation(args: &ParsedArgs) -> Operation {
    match args.command {
        "contract" => Operation::Contract,
        _ if args.help => Operation::Help,
        _ if args.version => Operation::Version,
        "pop" => Operation::Pop,
        "gc" => Operation::Gc,
        "inspect" => Operation::Inspect,
        "status" if args.has("--all") => Operation::StatusAll,
        "status" => Operation::Status,
        _ if args.has("--export-plan") => Operation::ExportPlan,
        _ if args.has("--plan") => Operation::ApplyExportedPlan,
        _ => Operation::Stash,
    }
}

const STASH_FLAGS: &[(&str, bool)] = &[
    ("--for", true),
    ("--reason", true),
    ("--ttl", true),
    ("--json", false),
    ("--no-journal", false),
    ("--no-gc", false),
    ("--allow-home", false),
    ("--export-plan", true),
    ("--plan", true),
    ("--plan-digest", true),
    ("--progress-json", false),
];
const COMMAND_FLAGS: &[(&str, &[(&str, bool)])] = &[
    ("", STASH_FLAGS),
    (
        "select",
        &[
            ("--into", true),
            ("--for", true),
            ("--reason", true),
            ("--ttl", true),
            ("--from0", true),
            ("--json", false),
            ("--no-gc", false),
            ("--no-journal", false),
            ("--progress-json", false),
        ],
    ),
    (
        "pop",
        &[
            ("--id", true),
            ("--item", true),
            ("--file", true),
            ("--latest", false),
            ("--if-due", false),
            ("--json", false),
            ("--progress-json", false),
        ],
    ),
    ("inspect", &[("--id", true), ("--json", false)]),
    ("gc", &[("--dry-run", false), ("--json", false)]),
    (
        "status",
        &[
            ("--json", false),
            ("--all", false),
            ("--paths", false),
            ("--show-origins", false),
            ("--id", true),
        ],
    ),
];

fn parse_cli(words: &[String]) -> (ParsedArgs, Result<(), (Code, String)>) {
    let first = words.first().map(String::as_str);
    let command = match first {
        Some("restore") => "pop",
        Some("list") => "status",
        Some("contract") => "contract",
        Some("help") => "help",
        Some("version") => "version",
        _ => COMMAND_FLAGS
            .iter()
            .find(|(cmd, _)| Some(*cmd) == first)
            .map_or("", |(cmd, _)| cmd),
    };
    let mut args = ParsedArgs {
        command,
        help: command == "help",
        version: command == "version",
        ..ParsedArgs::default()
    };
    if command == "contract" {
        return (args, Ok(()));
    }
    let options = COMMAND_FLAGS
        .iter()
        .find(|(cmd, _)| *cmd == command)
        .map_or(&[("--json", false)][..], |(_, opts)| *opts);
    let repeatable = if command == "select" {
        &["--json", "--progress-json", "--no-gc"][..]
    } else {
        &[]
    };
    let result = parse_options(
        &mut args,
        &words[usize::from(!command.is_empty())..],
        options,
        repeatable,
        |flag, v| !v.starts_with('-') || (flag == "--from0" && v == "-"),
    )
    .map_err(|error| match error {
        OptionError::Unknown(name) => {
            let name = etude_cli_support::shown_text(name);
            let context = if command == "select" || first == Some(name.as_str()) {
                ""
            } else {
                " for this command"
            };
            (
                Code::UnknownOption,
                format!("unknown option {name}{context}. Run `stash help`."),
            )
        }
        OptionError::Missing(name, next) => {
            (Code::InvalidArguments, missing_value_text(name, next))
        }
        _ => (Code::InvalidArguments, error.message()),
    });
    (args, result)
}

fn run_main(args: &ParsedArgs, words: &[String]) -> ExitCode {
    if args.command == "contract" {
        return etude_cli_support::contract::command(
            etude_cli_support::contract::Tool::Stash,
            env!("CARGO_PKG_VERSION"),
            words,
            &[],
            None,
        );
    }
    if args.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.version {
        println!("stash {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if matches!(args.command, "" | "status")
        && let Some(second) = args.positionals.get(1)
    {
        let word = etude_cli_support::shown_text(second);
        if args.command.is_empty() {
            eprintln!(
                "stash: stash takes one folder, and `{word}` is a second. To stash chosen items, use `stash select PATH...`."
            );
        } else {
            eprintln!("stash: status takes one folder, and `{word}` is a second.");
        }
        return refuse(Code::InvalidArguments);
    }
    if args.has("--paths") && !args.has("--all") {
        eprintln!("stash: --paths needs --all.");
        return refuse(Code::InvalidArguments);
    }
    if args.command == "select" && args.has("--no-journal") {
        eprintln!(
            "stash: stash select cannot run without undo, so remove --no-journal. Nothing was moved."
        );
        return refuse(Code::UnsafeInput);
    }
    if !args.has("--no-journal")
        && let Err(error) = etude_core::journal::state_dir()
    {
        return etude_cli_support::missing_state_folder("stash", error);
    }
    // An explicit record lookup must not migrate or prune state.
    if args.command == "status" && args.has("--id") {
        return cmd_status_id(args);
    }
    etude_core::journal::migrate_legacy_state_dir();
    match args.command {
        "select" => after_stash(args, cmd_select(args, words)),
        "pop" => cmd_pop(args),
        "gc" => cmd_gc(args),
        "inspect" => cmd_inspect(args),
        "status" => cmd_status(args),
        _ => {
            if positional_path(args) == Some("") {
                eprintln!(
                    "stash: the folder name is empty. Give the folder to stash. Nothing was moved."
                );
                return refuse(Code::InvalidArguments);
            }
            let path = positional_path(args)
                .map(|s| PathBuf::from(expand_tilde(s)))
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
            after_stash(args, cmd_stash(&path, args))
        }
    }
}

fn refusal_reason(code: etude_cli_support::reason::Code) {
    etude_cli_support::envelope::reason(etude_cli_support::reason::Reason::of(code));
}

fn refuse(code: etude_cli_support::reason::Code) -> ExitCode {
    refusal_reason(code);
    etude_cli_support::envelope::status("refused");
    ExitCode::from(2)
}

fn refuse_preserving_status(code: etude_cli_support::reason::Code) -> ExitCode {
    refusal_reason(code);
    ExitCode::from(2)
}

fn fail(code: etude_cli_support::reason::Code) -> ExitCode {
    refusal_reason(code);
    ExitCode::from(3)
}

fn scan_reason(error: &scan::ScanError) -> etude_cli_support::reason::Code {
    use etude_cli_support::reason::Code;
    match error {
        scan::ScanError::RefusedProjectRoot { .. } => Code::ProjectFolder,
        scan::ScanError::RefusedInFlightRoot(_) => Code::DownloadInFlight,
        scan::ScanError::NotADirectory(_) => Code::MissingInput,
        scan::ScanError::RootDenied { .. } => Code::PermissionDenied,
        scan::ScanError::Io(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            Code::PermissionDenied
        }
        // "Not a directory" is a path that runs through a regular file: it
        // names nothing, exactly as a missing folder does.
        scan::ScanError::Io(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Code::MissingInput
        }
        scan::ScanError::Io(_) => Code::InternalError,
        _ if error.is_refusal() => Code::UnsafeInput,
        _ => Code::InternalError,
    }
}

fn apply_reason(error: &etude_core::apply::ApplyError) -> etude_cli_support::reason::Code {
    use etude_cli_support::reason::Code;
    use etude_core::apply::ApplyError::*;
    match error {
        StalePlan(error)
            if error
                .to_string()
                .contains("destination must stay inside the plan root") =>
        {
            Code::DestinationOutsideRoot
        }
        StalePlan(_)
        | DestinationDirectoryChanged(_)
        | SourceDirectoryChanged(_)
        | SourceItemChanged(_)
        | DestinationIsUnit(_)
        | DestinationLocked(_) => Code::PlanStale,
        DestinationSpelling(clash) if clash.on_disk => Code::PlanStale,
        DestinationExists(_) | DestinationCollision(_) | DestinationSpelling(_) => {
            Code::DestinationExists
        }
        DestinationIsSynced(_) | CannotCompareNames(_) => Code::UnsafeInput,
        DestinationBlocked(_) => Code::DestinationExists,
        DestinationNotWritable(_) => Code::PermissionDenied,
        Io(error) if etude_cli_support::problems::disk_full(error) => Code::InsufficientSpace,
        Io(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Code::DestinationExists,
        Io(error)
            if error.kind() == std::io::ErrorKind::PermissionDenied
                || etude_cli_support::problems::disk_read_only(error) =>
        {
            Code::PermissionDenied
        }
        Io(error) if error.kind() == std::io::ErrorKind::NotFound => Code::MissingInput,
        Io(_) => Code::InternalError,
        Journal(_) => Code::JournalWriteFailed,
        Injected(_) => Code::OperationIncomplete,
    }
}

/// A folder pop that matches several batches is a choice for the caller, not a
/// damaged journal. Nothing moved, so it is a refusal that names the choices.
fn refuse_ambiguous_pop(
    selector_args: &ParsedArgs,
    sealer: &dyn etude_core::journal::Sealer,
) -> ExitCode {
    let root = match batches::selector(selector_args) {
        Ok(batches::Selector::Root(root)) => root,
        _ => std::env::current_dir().unwrap_or_default(),
    };
    // The folder as typed may be relative or start with a dash; the full path
    // is one word a shell and stash both read as this folder.
    let root = root.canonicalize().unwrap_or(root);
    let ids = batches::live_ids_for(&root, sealer).unwrap_or_default();
    eprintln!(
        "stash: {} batches are stashed from this folder, and nothing was restored. Choose one:",
        ids.len()
    );
    for id in &ids {
        eprintln!("  stash pop --id {id}");
    }
    let folder = root
        .to_str()
        .and_then(etude_cli_support::shell_word)
        .unwrap_or_else(|| etude_cli_support::quoted_path(&root));
    eprintln!("Or restore the newest: stash pop {folder} --latest");
    refuse(etude_cli_support::reason::Code::InvalidArguments)
}

fn journal_reason(error: &etude_core::journal::JournalError) -> etude_cli_support::reason::Code {
    use etude_cli_support::reason::Code;
    use etude_core::journal::JournalError;
    match error {
        JournalError::Io(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            Code::PermissionDenied
        }
        JournalError::SameTime(_) => Code::JournalTimesTied,
        _ => Code::JournalUnreadable,
    }
}

fn find_stash_id_for_holding(
    root: &Path,
    holding: &str,
    sealer: &dyn etude_core::journal::Sealer,
) -> Option<String> {
    let expected = root.join(holding);
    etude_core::journal::candidates_unordered("stash")
        .ok()?
        .into_iter()
        .filter_map(|candidate| candidate.load("stash", sealer).ok())
        .find(|journal| {
            journal
                .entries
                .iter()
                .any(|entry| entry.to.starts_with(&expected))
        })
        .map(|journal| journal.id)
}

/// What to say when a flag that takes a value did not get one. A negative number
/// is a bad value, not another option.
fn missing_value_text(flag: &str, next: Option<&str>) -> String {
    let try_these = if flag == "--for" || flag == "--ttl" {
        " Try 30m, 2h, 3d or 1w."
    } else {
        ""
    };
    match next
        .filter(|value| !value.is_empty())
        .map(etude_cli_support::shown_text)
    {
        Some(value)
            if (flag == "--for" || flag == "--ttl")
                && value[1..].starts_with(|c: char| c.is_ascii_digit()) =>
        {
            format!("{flag} must be a length of time, got `{value}`.{try_these}")
        }
        Some(value) => format!("{flag} needs a value, and `{value}` is another option.{try_these}"),
        None => format!("{flag} needs a value.{try_these}"),
    }
}

fn expand_tilde(p: &str) -> String {
    if p == "~" {
        return std::env::var("HOME").unwrap_or_else(|_| p.into());
    }
    match p.strip_prefix("~/") {
        Some(rest) => std::env::var("HOME")
            .map(|h| format!("{h}/{rest}"))
            .unwrap_or(p.into()),
        None => p.to_string(),
    }
}

fn positional_path(args: &ParsedArgs) -> Option<&str> {
    args.positionals.first().map(String::as_str)
}

/// `30m`, `2h`, `3d`, `1w` → seconds.
pub fn parse_duration(s: &str) -> Option<u64> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| c.is_alphabetic())?);
    let n: u64 = num.parse().ok()?;
    let mult = match unit {
        "m" | "min" => 60,
        "h" | "hr" => 3600,
        "d" | "day" => 86_400,
        "w" | "week" => 604_800,
        _ => return None,
    };
    n.checked_mul(mult)
}

/// Read `--reason` and `--ttl` into what the journal records. Nothing has
/// happened yet when this refuses.
fn journal_metadata(
    reason: Option<&str>,
    ttl: Option<&str>,
) -> Result<etude_core::journal::Metadata, ExitCode> {
    if let Some(reason) = reason
        && let Err(why) = etude_core::journal::valid_reason(reason)
    {
        eprintln!(
            "stash: {why}. Give a short reason in plain text (at most {} bytes). Nothing was moved.",
            etude_core::journal::MAX_REASON_BYTES
        );
        return Err(refuse(etude_cli_support::reason::Code::InvalidArguments));
    }
    let expires_at = match ttl {
        Some(value) => {
            match parse_duration(value).and_then(|seconds| now_secs().checked_add(seconds)) {
                Some(at) => Some(at),
                None => {
                    eprintln!(
                        "stash: cannot read --ttl {}. Try 30m, 2h, 3d or 1w. Nothing was moved.",
                        etude_cli_support::shown_text(value)
                    );
                    return Err(refuse(etude_cli_support::reason::Code::InvalidArguments));
                }
            }
        }
        None => None,
    };
    Ok(etude_core::journal::Metadata {
        reason: reason.map(str::to_owned),
        expires_at,
        ..Default::default()
    })
}

fn reason_json(metadata: &etude_core::journal::Metadata) -> String {
    metadata
        .reason
        .as_deref()
        .map(etude_core::json::str)
        .unwrap_or_else(|| "null".into())
}

fn expires_json(metadata: &etude_core::journal::Metadata) -> String {
    metadata
        .expires_at
        .map(etude_core::json::num)
        .unwrap_or_else(|| "null".into())
}

/// The reason and purge time, said once after a stash that recorded them.
fn print_metadata_lines(metadata: &etude_core::journal::Metadata) {
    if let Some(reason) = &metadata.reason {
        println!("  Reason: {}", etude_cli_support::shown_text(reason));
    }
    if let Some(at) = metadata.expires_at {
        println!(
            "  Expires {}. After that, `stash gc` deletes what this stash holds.",
            human_time(at)
        );
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Holding directory name. The deadline is *in the name*, so there is no second
/// state store to drift.
fn holding_name(deadline: Option<u64>) -> String {
    match deadline {
        Some(t) => format!(".stash-{t}"),
        None => ".stash-0".to_string(),
    }
}

/// Read the deadline back out of a holding directory name.
pub fn deadline_of(name: &str) -> Option<u64> {
    let t: u64 = name
        .strip_prefix(".stash-")?
        .split('-')
        .next()?
        .parse()
        .ok()?;
    (t > 0).then_some(t)
}

fn find_holding(root: &Path) -> Option<PathBuf> {
    etude_core::scan::observe_read("holding_directory_enumeration", std::fs::read_dir(root))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(".stash-"))
                && !selection::is_selection_root(p)
        })
}

fn observation_contract_digest() -> String {
    let mut declaration = etude_cli_support::contract::declaration(
        etude_cli_support::contract::Tool::Stash,
        env!("CARGO_PKG_VERSION"),
        &[],
        None,
    );
    let start = declaration
        .find("\"operation_id\":")
        .expect("contract identifier")
        + "\"operation_id\":".len();
    let end = start
        + 1
        + declaration[start + 1..]
            .find('"')
            .expect("contract identifier end")
        + 1;
    declaration.replace_range(start..end, "\"<per-invocation>\"");
    etude_core::plan::binding_digest(declaration.as_bytes())
}

fn current_binding_context(profile: &str) -> etude_core::plan::BindingContext {
    etude_core::plan::BindingContext::new(
        "stash",
        env!("CARGO_PKG_VERSION"),
        profile,
        &observation_contract_digest(),
    )
}

/// Whether `path` is the home folder, however it was written. A bare `stash`
/// typed in the wrong place would otherwise move everything a person keeps there.
fn is_home_folder(path: &Path) -> bool {
    let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) else {
        return false;
    };
    matches!(
        (path.canonicalize(), Path::new(&home).canonicalize()),
        (Ok(path), Ok(home)) if path == home
    )
}

fn refuse_home_folder(path: &Path) -> ExitCode {
    eprintln!(
        "stash: refused: {} is your home folder, and stashing it would move everything you keep there. Nothing was moved.\n\
         To stash chosen items, use `stash select PATH...`. To stash the whole home folder, pass --allow-home.",
        etude_cli_support::shown(path)
    );
    refuse(etude_cli_support::reason::Code::UnsafeInput)
}

fn replay_stash(args: &ParsedArgs, file: &str) -> ExitCode {
    use etude_cli_support::problems;
    if positional_path(args).is_some() {
        etude_cli_support::envelope::status("refused");
        return problems::plan_path_problem("stash").report();
    }
    if let Some(name) = ["--for", "--reason", "--ttl", "--export-plan"]
        .into_iter()
        .find(|name| args.has(name))
    {
        etude_cli_support::envelope::status("refused");
        return problems::plan_flag_problem("stash", name).report();
    }
    let Some(digest) = args.value("--plan-digest") else {
        eprintln!("stash: --plan requires the digest printed with the exported plan");
        return refuse(etude_cli_support::reason::Code::InvalidArguments);
    };
    let bound = match etude_core::plan::BoundPlan::load(Path::new(file), &digest) {
        Ok(plan) => plan,
        Err(error) => {
            return problems::plan_load_problem("stash", Path::new(file), &error).report();
        }
    };
    let maker = bound.context().tool.clone();
    if maker != "stash" {
        return problems::plan_of_another_tool("stash", &maker).report();
    }
    if !bound.context().profile.starts_with("stash-metadata-v1;")
        || bound.groups.len() != 1
        || !bound.groups[0].name.starts_with(".stash-")
    {
        eprintln!("{}", problems::plan_stale_text("stash", &bound.root));
        return refuse(etude_cli_support::reason::Code::PlanStale);
    }
    if is_home_folder(&bound.root) && !args.has("--allow-home") {
        return refuse_home_folder(&bound.root);
    }
    let context = current_binding_context(&bound.context().profile);
    execute_stash(bound, context, args)
}

fn cmd_stash(path: &Path, args: &ParsedArgs) -> ExitCode {
    if let Some(file) = args.value("--plan") {
        return replay_stash(args, &file);
    }
    if args.has("--plan-digest") {
        eprintln!("stash: --plan-digest requires --plan FILE");
        return refuse(etude_cli_support::reason::Code::InvalidArguments);
    }
    if is_home_folder(path) && !args.has("--allow-home") {
        return refuse_home_folder(path);
    }
    let metadata = match journal_metadata(
        args.value("--reason").as_deref(),
        args.value("--ttl").as_deref(),
    ) {
        Ok(metadata) => metadata,
        Err(code) => return code,
    };
    if metadata != etude_core::journal::Metadata::default() {
        let conflict = if args.has("--no-journal") {
            Some("--no-journal keeps no undo record, so there is nowhere to keep --reason or --ttl")
        } else if args.has("--export-plan") {
            Some(
                "an exported plan does not carry --reason or --ttl; give them when nothing is exported",
            )
        } else {
            None
        };
        if let Some(why) = conflict {
            eprintln!("stash: {why}. Nothing was moved.");
            return refuse(etude_cli_support::reason::Code::InvalidArguments);
        }
    }
    let deadline = match args.value("--for") {
        Some(d) => match parse_duration(&d) {
            Some(secs) => Some(now_secs() + secs),
            None => {
                eprintln!(
                    "stash: cannot read duration {}. Try 30m, 2h, 3d or 1w.",
                    etude_cli_support::shown_text(&d)
                );
                return refuse(etude_cli_support::reason::Code::InvalidArguments);
            }
        },
        None => None,
    };

    // Depth 1: stash clears the folder, it does not restructure a tree.
    let cfg = ScanConfig {
        depth: 1,
        allow_sync: true,
        // Clearing a folder means clearing it: directories and symlinks move
        // too, as whole units.
        whole_units: true,
        // sweep holds tagged items by default; stash exists to clear the
        // folder, so it asks for them and says so here rather than inheriting
        // the default.
        include_tagged: true,
        ..Default::default()
    };
    let outcome = match scan::scan(path, &cfg) {
        Ok(o) => o,
        Err(e) => {
            eprintln!(
                "{}",
                etude_cli_support::problems::scan_problem("stash", path, &e)
            );
            return if e.is_refusal() {
                refuse(scan_reason(&e))
            } else {
                fail(scan_reason(&e))
            };
        }
    };
    if outcome.entries.is_empty() && outcome.skipped_unreadable + outcome.locked_skipped > 0 {
        // Nothing could be moved, and what could not be read or is locked is
        // still there.
        let mut held = Vec::new();
        if outcome.locked_skipped > 0 {
            held.push(etude_cli_support::problems::locked_note(
                outcome.locked_skipped,
            ));
        }
        if outcome.skipped_unreadable > 0 {
            held.push(unreadable_note(outcome.skipped_unreadable));
        }
        eprintln!(
            "stash: {}. Nothing was moved. The folder is NOT clear.",
            held.join(". ")
        );
        if outcome.locked_skipped > 0 {
            eprintln!(
                "       {}",
                etude_cli_support::problems::locked_steps_for(
                    path,
                    outcome.locked_skipped,
                    outcome.locked_system,
                    outcome.locked_fat,
                )
            );
            etude_cli_support::envelope::detail(etude_core::json::obj(&[
                ("clear", etude_core::json::bool(false)),
                ("moved", etude_core::json::num(0)),
                (
                    "locked_skipped",
                    etude_core::json::num(outcome.locked_skipped),
                ),
            ]));
        }
        // A locked item is a refusal when nothing moved. An unreadable item
        // alone keeps its own status: the scan itself was incomplete.
        etude_cli_support::envelope::status(if outcome.locked_skipped > 0 {
            "refused"
        } else {
            "incomplete"
        });
        etude_cli_support::envelope::no_undo_needed();
        return fail(etude_cli_support::reason::Code::PermissionDenied);
    }
    if outcome.entries.is_empty() {
        etude_cli_support::envelope::no_undo_needed();
        let hidden = outcome.skipped_hidden;
        let projects = outcome.skipped_project;
        let system = outcome.skipped_system;
        etude_cli_support::envelope::detail(etude_core::json::obj(&[
            ("skipped_hidden", etude_core::json::num(hidden)),
            ("projects_skipped", etude_core::json::num(projects)),
            ("system_skipped", etude_core::json::num(system)),
        ]));
        if system > 0 {
            println!(
                "Nothing to stash in {}. {}. The folder is NOT clear.",
                etude_cli_support::shown(path),
                system_note(system)
            );
        } else if projects > 0 {
            println!(
                "Nothing to stash in {}. {}. The folder is NOT clear.",
                etude_cli_support::shown(path),
                project_note(projects)
            );
        } else if hidden > 0 {
            println!(
                "Nothing to stash. {} still in {}.",
                etude_cli_support::counted(hidden, "hidden item is", "hidden items are"),
                etude_cli_support::shown(path)
            );
        } else {
            println!(
                "Nothing to stash. {} is already clear.",
                etude_cli_support::shown(path)
            );
        }
        etude_cli_support::progress::finish_without_work("stash", "stash", ExitCode::from(1));
        return ExitCode::from(1);
    }

    let holding = format!(
        "{}-{}",
        holding_name(deadline),
        etude_cli_support::envelope::operation_id()
    );

    // One group, everything in it. No detectors, no decisions.
    let members: Vec<PathBuf> = outcome.entries.iter().map(|e| e.path.clone()).collect();
    let count = members.len();
    let mut proposal = Plan::with_groups(
        &outcome,
        vec![Group {
            name: holding.clone(),
            signal: Signal::Collected { count },
            members,
            accepted: true,
        }],
    );
    proposal.journal_metadata = metadata;
    let profile = format!(
        "stash-metadata-v1;{}",
        etude_core::plan::binding_digest(
            format!(
                "whole_units=true;depth=1;deadline={deadline:?};grace={:?}",
                cfg.grace
            )
            .as_bytes()
        )
    );
    let context = current_binding_context(&profile);
    let bound = match etude_core::plan::BoundPlan::from_plan(proposal, context.clone()) {
        Ok(plan) => plan,
        Err(error) => {
            // The one bind failure that is not a changed folder says so itself.
            let text = error.to_string();
            if text.ends_with("run the scan again") {
                eprintln!("stash: {text}");
            } else {
                eprintln!(
                    "{}",
                    etude_cli_support::problems::folder_changed_just_now("stash", path)
                );
            }
            return refuse(etude_cli_support::reason::Code::PlanStale);
        }
    };
    if let Some(file) = args.value("--export-plan") {
        if let Err(error) = bound.export(Path::new(&file)) {
            return etude_cli_support::problems::plan_export_problem(
                "stash",
                Path::new(&file),
                &bound.root,
                &error,
            )
            .report();
        }
        if args.has("--json") {
            let mut detail = bound.plan.to_json();
            detail.pop();
            detail.push_str(&format!(",\"binding\":{}}}", bound.binding_json()));
            println!("{detail}");
        } else {
            println!(
                "Plan exported to {file}; contains selected paths and private metadata. Digest: {}",
                bound.digest()
            );
        }
        return ExitCode::SUCCESS;
    }
    execute_stash(bound, context, args)
}

fn execute_stash(
    bound: etude_core::plan::BoundPlan,
    context: etude_core::plan::BindingContext,
    args: &ParsedArgs,
) -> ExitCode {
    if let Err(error) = bound.validate(&context) {
        return etude_cli_support::problems::plan_check_problem("stash", &bound.root, &error)
            .report();
    }
    let deadline = bound
        .groups
        .first()
        .and_then(|group| deadline_of(&group.name));

    let json = args.has("--json");
    let sl = if args.has("--no-journal") {
        eprintln!("stash: --no-journal removes undo. stash pop cannot restore this operation.");
        None
    } else {
        let Some(sl) = sealer(true) else {
            return refuse(etude_cli_support::reason::Code::JournalKeyUnavailable);
        };
        Some(sl)
    };
    // Before the moves: this is the person's last chance to stop them.
    if scan::is_synced(&bound.root) {
        println!(
            "warning: this folder is inside a cloud-synced tree, so these moves reach your other devices too."
        );
    }
    let downloads = downloads_in_plan(&bound.plan);
    let mut progress = etude_cli_support::progress::Reporter::for_operation("stash", "stash");
    let result = etude_core::apply::apply_bound_with_structured_progress_outcome(
        &bound,
        &context,
        sl.as_ref().map(|s| s as &dyn etude_core::journal::Sealer),
        None,
        |event| progress.update(event),
    );
    progress.settle();
    etude_cli_support::envelope::apply_notices(&result);
    let code = (|| match result {
        Ok(r) => {
            if sl.is_some() {
                etude_cli_support::envelope::recovery_operation(&r.journal_id);
            }
            etude_cli_support::envelope::effect("items_moved", r.moved);
            // A folder left in place because it holds a project file is still
            // there to see, so the folder is not clear.
            // Stash did all it does when only project folders stay: that is
            // its rule, not a failure, so the run is done and not clear.
            let did_all =
                folder_is_clear(&r) && bound.skipped_unreadable == 0 && bound.locked_skipped == 0;
            let clear = did_all && bound.skipped_project == 0 && bound.skipped_system == 0;
            if json {
                use etude_core::json as j;
                println!(
                    "{}",
                    j::obj(&[
                        ("action", j::str("stash")),
                        (
                            "stash_id",
                            if sl.is_some() {
                                j::str(&r.journal_id)
                            } else {
                                "null".into()
                            }
                        ),
                        ("root", j::str("<redacted>")),
                        ("moved", j::num(r.moved)),
                        ("clear", j::bool(clear)),
                        ("held_cross_volume", j::num(r.held_cross_volume)),
                        ("held_tagged", j::num(r.held_tagged)),
                        ("held_locked", j::num(r.held_locked)),
                        ("locked_skipped", j::num(bound.locked_skipped)),
                        ("tagged_not_returned", j::num(r.tagged_not_returned)),
                        ("holding", j::str(&bound.groups[0].name)),
                        ("binding", bound.binding_json()),
                        ("due", deadline.map(j::num).unwrap_or_else(|| "null".into())),
                        ("reason", reason_json(&bound.plan.journal_metadata)),
                        ("expires_at", expires_json(&bound.plan.journal_metadata)),
                        ("skipped_hidden", j::num(bound.skipped_hidden)),
                        ("skipped_unreadable", j::num(bound.skipped_unreadable)),
                        ("projects_skipped", j::num(bound.skipped_project)),
                        ("system_skipped", j::num(bound.skipped_system)),
                    ])
                );
                print_downloads_note(downloads);
                if !did_all {
                    return held_back(r.moved, r.held_locked);
                }
                return ExitCode::SUCCESS;
            }
            println!(
                "\nStashed {}.",
                etude_cli_support::counted(r.moved, "item", "items")
            );
            if clear {
                println!("The selected folder is clear.\n");
            } else {
                print_locked_skipped(
                    bound.locked_skipped,
                    bound.locked_system,
                    bound.locked_fat,
                    &bound.root,
                );
                print_stash_holds(
                    &r,
                    true,
                    bound.locked_skipped,
                    std::slice::from_ref(&bound.root),
                );
                if bound.skipped_unreadable > 0 {
                    println!(
                        "{}. The selected folder is NOT clear.\n",
                        unreadable_note(bound.skipped_unreadable)
                    );
                }
                if bound.skipped_project > 0 {
                    println!(
                        "{}. The selected folder is NOT clear.\n",
                        project_note(bound.skipped_project)
                    );
                }
                if bound.skipped_system > 0 {
                    println!(
                        "{}. The selected folder is NOT clear.\n",
                        system_note(bound.skipped_system)
                    );
                }
            }
            if sl.is_some() && r.moved > 0 {
                println!(
                    "  Operation id: {}. Restore with: stash pop --id {}",
                    r.journal_id, r.journal_id
                );
                match deadline {
                    Some(t) => {
                        println!("  Due back: {}", human_time(t));
                        println!(
                            "  stash does not run in the background. Run `stash pop --id {}`,",
                            r.journal_id
                        );
                        println!(
                            "  or `stash status {}` to see what is overdue.",
                            etude_cli_support::quoted_path(&bound.root)
                        );
                    }
                    None => println!("  No deadline."),
                }
                print_metadata_lines(&bound.plan.journal_metadata);
            }
            if bound.skipped_hidden > 0 {
                println!(
                    "\n  {} hidden {} left in place.",
                    bound.skipped_hidden,
                    if bound.skipped_hidden == 1 {
                        "item was"
                    } else {
                        "items were"
                    }
                );
            }
            print_downloads_note(downloads);
            if !did_all {
                return held_back(r.moved, r.held_locked);
            }
            ExitCode::SUCCESS
        }
        Err(failure) => {
            let moved = failure.moved;
            let e = failure.error;
            etude_cli_support::envelope::effect("items_moved", moved);
            if let Some(id) = failure.durable_journal_id.as_deref() {
                etude_cli_support::envelope::recovery_operation(id);
            }
            if matches!(e, etude_core::apply::ApplyError::StalePlan(_)) && moved == 0 {
                let root = &bound.root;
                // Only a plan saved with --export-plan and run with --plan can
                // be old. A plain `stash FOLDER` scanned just now, so another
                // run changed the folder, and running it again scans again.
                if bound.is_live() || args.value("--plan").is_none() {
                    eprintln!(
                        "{}",
                        etude_cli_support::problems::folder_changed_just_now("stash", root)
                    );
                } else {
                    eprintln!(
                        "{}",
                        etude_cli_support::problems::plan_stale_text("stash", root)
                    );
                }
                etude_cli_support::envelope::status("refused");
                return refuse_preserving_status(apply_reason(&e));
            }
            print_stash_failure(
                &e,
                &format!(
                    "could not move {} out of {}",
                    if moved == 0 { "anything" } else { "everything" },
                    etude_cli_support::shown(&bound.root)
                ),
                &bound.plan,
                &bound.root,
                &format!("stash {}", etude_cli_support::quoted_path(&bound.root)),
            );
            // Decided from the count of moves, never from the kind of failure.
            if moved == 0 {
                etude_cli_support::envelope::status("refused");
                match etude_cli_support::problems::report_copy_left(
                    failure.copy_left.as_deref(),
                    failure.copy_left_uncertain,
                    false,
                    false,
                ) {
                    Some(text) => eprintln!("{text}"),
                    None => eprintln!("Nothing was moved, so there is nothing to restore."),
                }
                return apply_exit_code(&e);
            }
            etude_cli_support::envelope::status("incomplete");
            let what = format!(
                "{} moved before this stopped.",
                etude_cli_support::counted(moved, "item was", "items were")
            );
            let them = if moved == 1 { "it" } else { "them" };
            match failure.durable_journal_id.as_deref() {
                Some(id) => eprintln!("{what} To put {them} back: stash pop --id {id}"),
                None => eprintln!(
                    "{what} --no-journal removed undo. Move {them} back by hand from {}.",
                    etude_cli_support::shown(&bound.root.join(&bound.groups[0].name))
                ),
            }
            if let Some(text) = etude_cli_support::problems::report_copy_left(
                failure.copy_left.as_deref(),
                failure.copy_left_uncertain,
                true,
                false,
            ) {
                eprintln!("{text}");
            }
            apply_exit_code(&e)
        }
    })();
    progress.finish(code);
    code
}

/// Downloads still arriving that this plan is about to move, counted while they
/// are still where the plan says. A stash moves them on purpose.
fn downloads_in_plan(plan: &etude_core::plan::Plan) -> usize {
    scan::downloads_in_progress(plan.groups.iter().flat_map(|group| &group.members))
}

/// Said after the moves, and the exit does not change.
fn print_downloads_note(downloads: usize) {
    if downloads > 0 {
        println!(
            "{} stashed too; {} may fail.",
            etude_cli_support::counted(
                downloads,
                "download still in progress was",
                "downloads still in progress were"
            ),
            if downloads == 1 { "it" } else { "they" }
        );
    }
}

/// What failed, in the words of what the person asked for. The line after this
/// one says what became of the files.
fn print_stash_failure(
    error: &etude_core::apply::ApplyError,
    doing: &str,
    plan: &etude_core::plan::Plan,
    within: &Path,
    again: &str,
) {
    use etude_core::apply::ApplyError as E;
    match error {
        E::Io(source) if etude_cli_support::problems::disk_full(source) => {
            eprintln!("stash: {doing}: the disk is full.");
            eprintln!("       Free some space, then run this again.");
        }
        E::Io(source) if etude_cli_support::problems::disk_read_only(source) => {
            eprintln!("stash: {doing}: the disk is read-only.");
        }
        E::Io(source) => {
            eprintln!(
                "stash: {doing}: {}",
                etude_cli_support::plain_io_error(source)
            );
            let items: Vec<PathBuf> = plan
                .groups
                .iter()
                .flat_map(|group| group.members.iter().cloned())
                .collect();
            let advice = etude_cli_support::problems::move_denied_advice(source, &items, within);
            if let Some(advice) = advice {
                eprintln!("       {advice}");
            }
        }
        E::Journal(journal) => {
            eprintln!(
                "stash: {}",
                etude_cli_support::journal_write_problem(journal)
            );
            eprintln!(
                "       Free some space or fix that folder, or set ETUDE_STATE_DIR to another one."
            );
        }
        E::DestinationLocked(locked) => eprintln!(
            "{}",
            etude_cli_support::problems::locked_folder_message_for(
                "stash", &locked.0, locked.1, again
            )
        ),
        other => eprintln!("stash: {doing}: {}", apply_error_reason(other)),
    }
}

/// The select command as it was typed, so it can be run again.
fn select_command(args: &[String]) -> String {
    let mut command = String::from("stash select");
    for arg in args.iter().skip(1) {
        command.push(' ');
        if arg.starts_with('-') && arg.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            command.push_str(arg);
        } else {
            command.push_str(&etude_cli_support::quoted_path(Path::new(arg)));
        }
    }
    command
}

fn cmd_select(args: &ParsedArgs, words: &[String]) -> ExitCode {
    // Nothing has moved at any of these, whatever the exit.
    let refused = |problem: etude_cli_support::problems::Problem| {
        etude_cli_support::envelope::status("refused");
        problem.report()
    };
    let options = match selection::parse(args) {
        Ok(options) => options,
        Err(problem) => return refused(problem),
    };
    let deadline = match options.duration.as_deref() {
        Some(value) => {
            match parse_duration(value).and_then(|seconds| now_secs().checked_add(seconds)) {
                Some(deadline) => Some(deadline),
                None => {
                    eprintln!(
                        "stash: cannot read duration {}. Try 30m, 2h, 3d or 1w.",
                        etude_cli_support::shown_text(value)
                    );
                    return refuse(etude_cli_support::reason::Code::InvalidArguments);
                }
            }
        }
        None => None,
    };
    let metadata = match journal_metadata(options.reason.as_deref(), options.ttl.as_deref()) {
        Ok(metadata) => metadata,
        Err(code) => return code,
    };
    let prepared = match selection::prepare(&options) {
        Ok(prepared) => prepared,
        Err(problem) => return refused(problem),
    };
    if prepared.sources.is_empty() {
        println!("Nothing selected to stash.");
        etude_cli_support::progress::finish_without_work("stash", "stash", ExitCode::from(1));
        return ExitCode::from(1);
    }
    let Some(sealer) = sealer(false) else {
        return refuse(etude_cli_support::reason::Code::JournalKeyUnavailable);
    };
    let root = match selection::reserve(&prepared.parent, options.into.is_some()) {
        Ok(root) => root,
        Err(problem) => return refused(problem),
    };
    let mut plan = selection::plan(&prepared, root.clone(), &holding_name(deadline));
    plan.journal_metadata = metadata.clone();
    let downloads = downloads_in_plan(&plan);
    let mut progress = etude_cli_support::progress::Reporter::for_operation("stash", "stash");
    let result = etude_core::apply::apply_with_structured_progress_outcome(
        &plan,
        "stash",
        Some(&sealer),
        None,
        |event| progress.update(event),
    );
    progress.settle();
    etude_cli_support::envelope::apply_notices(&result);
    let code = (|| match result {
        Ok(report) => {
            if report.moved > 0 {
                etude_cli_support::envelope::recovery_operation(&report.journal_id);
            } else {
                etude_cli_support::envelope::no_undo_needed();
            }
            etude_cli_support::envelope::effect("items_moved", report.moved);
            let held = report.held_tagged
                + report.held_locked
                + report.held_cross_volume
                + report.tagged_not_returned
                + report.hold_record_failed;
            if options.json {
                use etude_core::json as j;
                println!(
                    "{}",
                    j::obj(&[
                        ("action", j::str("stash_selected")),
                        ("stash_id", j::str(&report.journal_id)),
                        ("moved", j::num(report.moved)),
                        ("held_cross_volume", j::num(report.held_cross_volume)),
                        ("held_tagged", j::num(report.held_tagged)),
                        ("held_locked", j::num(report.held_locked)),
                        ("tagged_not_returned", j::num(report.tagged_not_returned)),
                        ("selected", j::num(prepared.sources.len())),
                        ("holding_root", j::str("<redacted>")),
                        ("due", deadline.map(j::num).unwrap_or_else(|| "null".into())),
                        ("reason", reason_json(&metadata)),
                        ("expires_at", expires_json(&metadata))
                    ])
                );
            } else {
                if report.moved == 0 {
                    println!("Nothing was moved, so there is nothing to restore.");
                } else {
                    println!(
                        "Stashed {} selected {}. Operation id: {}. Restore with: stash pop --id {}",
                        report.moved,
                        if report.moved == 1 { "item" } else { "items" },
                        report.journal_id,
                        report.journal_id
                    );
                    print_metadata_lines(&metadata);
                }
                if held > 0 {
                    print_stash_holds(
                        &report,
                        false,
                        0,
                        &folders_holding_locked(&prepared.sources),
                    );
                }
            }
            print_downloads_note(downloads);
            if held > 0 {
                return held_back(report.moved, report.held_locked);
            }
            ExitCode::SUCCESS
        }
        Err(failure) => {
            let moved = failure.moved;
            let error = failure.error;
            etude_cli_support::envelope::effect("items_moved", moved);
            let id = failure
                .durable_journal_id
                .or_else(|| find_stash_id_for_holding(&root, &holding_name(deadline), &sealer));
            if let Some(id) = &id {
                etude_cli_support::envelope::recovery_operation(id);
            }
            print_stash_failure(
                &error,
                if moved == 0 {
                    "could not move the selected items"
                } else {
                    "could not move every selected item"
                },
                &plan,
                &prepared.parent,
                &select_command(words),
            );
            // Decided from the count of moves, never from the kind of failure.
            if moved == 0 {
                // The private folder made for this attempt holds nothing.
                let _ = std::fs::remove_dir(&root);
                etude_cli_support::envelope::status("refused");
                match etude_cli_support::problems::report_copy_left(
                    failure.copy_left.as_deref(),
                    failure.copy_left_uncertain,
                    false,
                    true,
                ) {
                    Some(text) => eprintln!("{text}"),
                    None => eprintln!("Nothing was moved, so there is nothing to restore."),
                }
                return apply_exit_code(&error);
            }
            etude_cli_support::envelope::status("incomplete");
            let what = format!(
                "{} moved before this stopped.",
                etude_cli_support::counted(moved, "item was", "items were")
            );
            let them = if moved == 1 { "it" } else { "them" };
            match id {
                Some(id) => eprintln!("{what} To put {them} back: stash pop --id {id}"),
                None => eprintln!(
                    "{what} See what is held with: stash status --all. {} in {}.",
                    if moved == 1 { "It is" } else { "They are" },
                    etude_cli_support::shown(&root)
                ),
            }
            if let Some(text) = etude_cli_support::problems::report_copy_left(
                failure.copy_left.as_deref(),
                failure.copy_left_uncertain,
                true,
                true,
            ) {
                eprintln!("{text}");
            }
            apply_exit_code(&error)
        }
    })();
    progress.finish(code);
    code
}

/// A stash that left items behind. Moving nothing is a refusal, whichever way it
/// was reached: a locked item is `permission_denied`, as for a folder that holds
/// only locked items. Moving some is incomplete.
fn held_back(moved: usize, held_locked: usize) -> ExitCode {
    use etude_cli_support::reason::Code;
    if moved == 0 {
        etude_cli_support::envelope::status("refused");
        return fail(if held_locked > 0 {
            Code::PermissionDenied
        } else {
            Code::OperationIncomplete
        });
    }
    etude_cli_support::envelope::status("incomplete");
    fail(Code::OperationIncomplete)
}

/// The folders a locked selected item sits in. `--into` holds none of them.
fn folders_holding_locked(sources: &[PathBuf]) -> Vec<PathBuf> {
    let parents = |locked_only: bool| {
        let mut folders: Vec<PathBuf> = sources
            .iter()
            .filter(|source| !locked_only || etude_core::scan::is_locked(source))
            .filter_map(|source| source.parent().map(Path::to_path_buf))
            .collect();
        folders.sort();
        folders.dedup();
        folders
    };
    let locked = parents(true);
    if locked.is_empty() {
        parents(false)
    } else {
        locked
    }
}

/// What stash left in the folder, with the reason. Counts only: no names, no
/// paths. A held item means the folder is not clear, and this says so.
fn print_stash_holds(
    r: &etude_core::apply::ApplyReport,
    folder: bool,
    locked_skipped: usize,
    within: &[PathBuf],
) {
    if r.held_locked > 0 {
        println!(
            "{} locked and {} in place. {}",
            etude_cli_support::counted(r.held_locked, "item is", "items are"),
            if r.held_locked == 1 { "stays" } else { "stay" },
            etude_cli_support::problems::unlock_step_in(within),
        );
    }
    if r.held_cross_volume > 0 {
        println!(
            "{} Finder-tagged {} left in the folder: moving to another volume would drop the tag.",
            r.held_cross_volume,
            if r.held_cross_volume == 1 {
                "item was"
            } else {
                "items were"
            }
        );
    }
    if r.held_tagged > 0 {
        println!(
            "{} {} left in the folder because of a Finder tag.",
            r.held_tagged,
            if r.held_tagged == 1 {
                "item was"
            } else {
                "items were"
            }
        );
    }
    if r.tagged_not_returned > 0 {
        println!(
            "{} Finder-tagged {} could not be returned and stays in the holding folder.",
            r.tagged_not_returned,
            if r.tagged_not_returned == 1 {
                "item"
            } else {
                "items"
            }
        );
    }
    if r.hold_record_failed > 0 {
        eprintln!(
            "stash: the undo record could not note an item left in place, so stash stopped. To put back what moved: stash pop --id {}",
            r.journal_id
        );
    }
    if !folder_is_clear(r) || locked_skipped > 0 {
        if folder {
            println!("The selected folder is NOT clear.\n");
        } else {
            println!("Not every selected item was stashed.");
        }
    }
}

fn unreadable_note(count: usize) -> String {
    if count == 1 {
        "1 item could not be read and stays in place".into()
    } else {
        format!("{count} items could not be read and stay in place")
    }
}

/// Folders the scan left in place because they hold a project file.
/// Items stash never takes by name, such as `node_modules` or a keychain
/// folder. They stay, so the folder is not clear.
fn system_note(count: usize) -> String {
    if count == 1 {
        "1 item that stash never moves, such as node_modules, stays in place".into()
    } else {
        format!("{count} items that stash never moves, such as node_modules, stay in place")
    }
}

fn project_note(count: usize) -> String {
    if count == 1 {
        "1 folder holds a project file and stays in place".into()
    } else {
        format!("{count} folders hold a project file and stay in place")
    }
}

/// Locked items the scan held: never selected, never moved.
fn print_locked_skipped(
    locked_skipped: usize,
    locked_system: usize,
    locked_fat: usize,
    folder: &Path,
) {
    if locked_skipped > 0 {
        println!(
            "{}. {}",
            etude_cli_support::problems::locked_note(locked_skipped),
            etude_cli_support::problems::locked_steps_for(
                folder,
                locked_skipped,
                locked_system,
                locked_fat
            )
        );
    }
}

/// The folder is clear only when apply left nothing behind and wrote a
/// journal that agrees. Any held, stranded or unrecorded item says otherwise.
fn folder_is_clear(r: &etude_core::apply::ApplyReport) -> bool {
    r.held_tagged
        + r.held_locked
        + r.held_cross_volume
        + r.tagged_not_returned
        + r.hold_record_failed
        == 0
}

/// Destination* variants are safety refusals (2); Io/Journal/Injected are failures (3).
fn apply_error_reason(error: &etude_core::apply::ApplyError) -> &'static str {
    use etude_core::apply::ApplyError::*;
    match error {
        DestinationExists(_) => "destination exists",
        DestinationCollision(_) => "destination names collide",
        DestinationIsSynced(_) => "destination is synced",
        DestinationBlocked(_) => "a file holds the name of the holding folder",
        DestinationIsUnit(_) => "a destination folder is a package or a project folder",
        DestinationNotWritable(_) => "a destination folder does not take new files",
        DestinationDirectoryChanged(_) => "destination folder identity changed or was unavailable",
        DestinationSpelling(_) => "two destination folder names are one folder here",
        SourceDirectoryChanged(_) => "source folder identity changed or was unavailable",
        SourceItemChanged(_) => "source item identity changed or was unavailable",
        DestinationLocked(_) => "a folder is locked",
        CannotCompareNames(_) => "destination names cannot be compared",
        Io(_) => "I/O failure",
        Journal(_) => "journal failure",
        Injected(_) => "interrupted apply",
        StalePlan(_) => "selected plan changed",
    }
}

fn apply_exit_code(e: &etude_core::apply::ApplyError) -> ExitCode {
    use etude_core::apply::ApplyError::*;
    match e {
        StalePlan(_)
        | DestinationExists(_)
        | DestinationCollision(_)
        | DestinationIsSynced(_)
        | DestinationBlocked(_)
        | DestinationIsUnit(_)
        | DestinationNotWritable(_)
        | DestinationDirectoryChanged(_)
        | DestinationSpelling(_)
        | SourceDirectoryChanged(_)
        | SourceItemChanged(_)
        | DestinationLocked(_)
        | CannotCompareNames(_) => refuse_preserving_status(apply_reason(e)),
        Io(_) | Journal(_) | Injected(_) => fail(apply_reason(e)),
    }
}

/// No done entries means pop already ran. Exit 1. Don't call undo again.
/// Is there nothing left for pop to restore?
///
/// A journal whose tail was cut short cannot answer this from its entries
/// alone. stash moves an item and only then records it, so a lost record is a
/// move that happened and is not written down: every entry can read Planned
/// while the items sit in the stash. Short-circuiting on that says "already
/// popped" and leaves them there, which is the silent stranding this area
/// exists to prevent.
///
/// When the tail is damaged the answer is no, so the restore runs and its
/// successor-entry recovery checks the filesystem instead of the journal.
fn journal_is_fully_undone(j: &etude_core::Journal) -> bool {
    etude_core::journal::is_finished(j)
}

/// Load an enumerated journal, warning on every failure. Even NotFound is
/// a barrier here: a journal that disappeared after discovery may describe
/// a newer operation on the same files. It cannot authorize skipping ahead.
#[cfg(test)]
fn load_or_warn(
    tool: &str,
    candidate: &etude_core::journal::JournalCandidate,
    sealer: &dyn etude_core::journal::Sealer,
    damaged: &mut bool,
) -> Option<etude_core::Journal> {
    let id = &candidate.id;
    match candidate.load(tool, sealer) {
        Ok(j) => Some(j),
        Err(e) => {
            *damaged = true;
            eprintln!(
                "{tool}: {}",
                etude_cli_support::problems::record_open_problem(tool, id, &e)
            );
            None
        }
    }
}

/// A journal for `target`, or `None` alongside whether at least one journal
/// on disk was found but refused to load (`damaged`). Distinguishing the two
/// `None` cases matters: a caller that treats "damaged and dropped" the same
/// as "genuinely never existed" reports the wrong exit class. This is the
/// same severity distinction `sweep undo` already makes between `NotFound` (exit
/// 1) and any other load failure (exit 3).
#[cfg(test)]
fn journal_for_root(
    tool: &str,
    sealer: &dyn etude_core::journal::Sealer,
    target: &Path,
) -> (Option<etude_core::Journal>, bool) {
    let mut damaged = false;
    let ids = match etude_core::journal::candidates_by_recency(tool) {
        Ok(ids) => ids,
        Err(etude_core::journal::JournalError::NotFound) => return (None, false),
        Err(e) => {
            eprintln!("{tool}: could not discover journals: {e}");
            return (None, true);
        }
    };
    for id in ids {
        let j = load_or_warn(tool, &id, sealer, &mut damaged);
        if damaged {
            return (None, true);
        }
        if let Some(j) = j
            && j.root
                .canonicalize()
                .is_ok_and(|root| root == target && find_holding(&root).is_some())
        {
            return (Some(j), false);
        }
    }
    (None, false)
}

/// What pop says when it finds nothing to restore. It names what was looked for.
fn no_stash_text(selector: &batches::Selector) -> String {
    use etude_cli_support::{shown, shown_text};
    const SEE_ALL: &str = "See all of them with: stash status --all";
    match selector {
        batches::Selector::Id(id) => {
            format!("stash: no stash with id {}. {SEE_ALL}", shown_text(id))
        }
        batches::Selector::Root(path) | batches::Selector::Latest(Some(path)) => {
            format!("stash: no stash from {}. {SEE_ALL}", shown(path))
        }
        batches::Selector::Latest(None) => "stash: nothing is stashed.".to_owned(),
    }
}

/// The records that would not open, up to three, each with what it needs.
fn print_unreadable(unreadable: &[batches::Unreadable]) {
    for record in unreadable.iter().take(3) {
        eprintln!("stash: {}", record_problem(&record.id, &record.error));
    }
    if unreadable.len() > 3 {
        eprintln!(
            "stash: {} cannot be opened.",
            etude_cli_support::counted(unreadable.len() - 3, "more record", "more records")
        );
    }
}

/// One record that would not open blocks a pop by folder, because it may be the
/// one that belongs to that folder. An id still reaches a record that opens.
/// Why a record did not open. One being written now is not damaged.
fn record_problem(id: &str, error: &etude_core::journal::JournalError) -> String {
    if batches::being_written(id, error)
        && let Ok(path) = batches::record_path(id)
    {
        return format!(
            "the undo record {} is being written now: a `stash` or `stash pop` is running on it. Run this again when it finishes.",
            etude_cli_support::shown(&path)
        );
    }
    etude_cli_support::problems::record_open_problem("stash", id, error)
}

/// How long status reads again while a record is being written.
const STATUS_PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);

fn refuse_unopened_pop(
    asked_id: Option<&str>,
    error: &etude_core::journal::JournalError,
    sealer: &dyn etude_core::journal::Sealer,
) -> ExitCode {
    if let Some(id) = asked_id {
        eprintln!("stash: {} Nothing was restored.", record_problem(id, error));
        return fail(journal_reason(error));
    }
    match batches::survey(sealer) {
        Ok((_, unreadable)) if !unreadable.is_empty() => {
            print_unreadable(&unreadable);
            eprintln!(
                "Such a record may belong to this folder, so nothing was restored.\n\
                 If you know the id printed when you stashed, run: stash pop --id ID\n\
                 See the stashes that do open with: stash status --all"
            );
            fail(journal_reason(&unreadable[0].error))
        }
        // Every record opens, and still none can be chosen: their times tie.
        Ok(_) if matches!(error, etude_core::journal::JournalError::SameTime(_)) => {
            eprintln!(
                "{}",
                etude_cli_support::problems::record_folder_problem("stash", error)
            );
            if let etude_core::journal::JournalError::SameTime(ids) = error {
                etude_cli_support::envelope::detail(
                    etude_cli_support::problems::same_time_details("stash", ids),
                );
            }
            fail(journal_reason(error))
        }
        Ok(_) => {
            eprintln!(
                "stash: cannot restore: {}. Nothing was restored.",
                etude_cli_support::plain_journal_error(error)
            );
            fail(journal_reason(error))
        }
        Err(store) => {
            eprintln!(
                "{}",
                etude_cli_support::problems::record_folder_problem("stash", &store)
            );
            fail(journal_reason(&store))
        }
    }
}

/// Folders, one to a line, for a message.
fn folder_lines(folders: &[PathBuf]) -> String {
    folders
        .iter()
        .map(|path| format!("  {}", etude_cli_support::shown(path)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Up to three folders in one phrase.
fn folder_phrase(mut folders: Vec<PathBuf>) -> String {
    folders.sort();
    folders.dedup();
    let named: Vec<String> = folders
        .iter()
        .take(3)
        .map(|path| etude_cli_support::shown(path))
        .collect();
    match folders.len().saturating_sub(3) {
        0 => named.join(", "),
        more => format!(
            "{}, and {}",
            named.join(", "),
            etude_cli_support::counted(more, "more folder", "more folders")
        ),
    }
}

/// An undo record that lost more than one entry. Pop moved nothing, and the
/// items can only go home by hand, so this says where they are and where to.
fn refuse_missing_entries(journal: &etude_core::Journal, count: usize) -> ExitCode {
    let held = etude_core::apply::unrecorded_move_folders(journal);
    let home = etude_core::apply::unrecorded_move_origin_folders(journal);
    let pairs = etude_core::apply::unrecorded_move_pairs(journal);
    let single_folder_move = home.len() <= 1
        && !pairs.is_empty()
        && pairs
            .iter()
            .all(|(from, to)| from.file_name() == to.file_name());
    let clean = etude_core::apply::unrecorded_moves_match_for_manual_restore(journal);
    if single_folder_move {
        if clean {
            eprintln!(
                "stash: cannot restore: this undo record is missing more than one entry. {count} items are in\n\
                 the folders below, but the record says they were never moved. Pop could reach only\n\
                 the first of them, so it moved nothing. Nothing is lost.\n\
                 {}\n\
                 To restore them, move them back by hand into {}.",
                folder_lines(&held),
                folder_phrase(home)
            );
        } else {
            eprintln!(
                "stash: cannot restore: this undo record is missing more than one entry. {count} items are in\n\
                 the folders below, but the record says they were never moved, and some files do not match\n\
                 what stash recorded, their original places in {} are already occupied, or an original folder moved or was replaced. Pop moved nothing.\n\
                 {}\n\
                 Inspect the files in both folders by hand before moving or overwriting anything.",
                folder_phrase(home),
                folder_lines(&held)
            );
        }
    } else if clean {
        let mapping = pairs
            .iter()
            .map(|(from, to)| {
                format!(
                    "  {} -> {}",
                    etude_cli_support::shown(to),
                    etude_cli_support::shown(from),
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        eprintln!(
            "stash: cannot restore: this undo record is missing more than one entry. {count} items are in\n\
             the locations below, but the record says they were never moved. Pop could reach only\n\
             the first of them, so it moved nothing. Nothing is lost.\n\
             {mapping}\n\
             To restore them, move each item back by hand to its original path shown above."
        );
    } else {
        let mapping = pairs
            .iter()
            .map(|(from, to)| {
                format!(
                    "  {} (recorded origin: {})",
                    etude_cli_support::shown(to),
                    etude_cli_support::shown(from),
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        eprintln!(
            "stash: cannot restore: this undo record is missing more than one entry. {count} items are in\n\
             the locations below, but the record says they were never moved, and some files do not match\n\
             what stash recorded, their original places are already occupied, or an original folder moved or was replaced. Pop moved nothing.\n\
             {mapping}\n\
             Inspect each item and its recorded original path by hand before moving or overwriting anything."
        );
    }
    etude_cli_support::envelope::status("refused");
    fail(etude_cli_support::reason::Code::OperationIncomplete)
}

/// Where a journal's items are held, for a person to act on. Stash chose this
/// folder itself.
fn holding_shown(journal: &etude_core::Journal) -> String {
    etude_cli_support::shown(&batches::holding(journal).unwrap_or_else(|_| journal.root.clone()))
}

/// Restoring stopped on `error`. `folders` is where the items were going.
fn print_restore_failure(
    error: &etude_core::apply::ApplyError,
    folders: &str,
    journal: &etude_core::Journal,
) {
    use etude_cli_support::problems::{disk_full, disk_read_only};
    use etude_core::apply::ApplyError as E;
    let doing = format!("stash: could not restore into {folders}");
    match error {
        E::Io(source) if disk_full(source) => eprintln!("{doing}: the disk is full."),
        E::Io(source) if disk_read_only(source) => eprintln!("{doing}: the disk is read-only."),
        E::Io(source) => {
            eprintln!("{doing}: {}.", etude_cli_support::plain_io_error(source));
            let items: Vec<PathBuf> = journal
                .entries
                .iter()
                .filter(|entry| entry.is_moved())
                .flat_map(|entry| [entry.to.clone(), entry.from.clone()])
                .collect();
            let within = batches::holding(journal).unwrap_or_else(|_| journal.root.clone());
            let advice = etude_cli_support::problems::move_denied_advice(source, &items, &within);
            if let Some(advice) = advice {
                eprintln!("       {advice}");
            }
        }
        E::Journal(journal) => eprintln!(
            "stash: {}",
            etude_cli_support::journal_write_problem(journal)
        ),
        E::DestinationDirectoryChanged(path) => eprintln!(
            "{doing}: {} was moved or replaced while stash was working.",
            etude_cli_support::shown(path)
        ),
        E::SourceDirectoryChanged(path) => eprintln!(
            "{doing}: {} was moved or replaced while stash was working, so nothing more was moved out of it.",
            etude_cli_support::shown(path)
        ),
        E::SourceItemChanged(path) => eprintln!(
            "{doing}: {} was moved or replaced while stash was working, so it was not moved.",
            etude_cli_support::shown(path)
        ),
        other => eprintln!("{doing}: {}.", apply_error_reason(other)),
    }
}

/// What pop left behind and how to finish. Names of files stash found by itself
/// stay redacted; the folder that holds them is its own.
/// The newest other stash that `stash pop --latest` cannot reach while `journal`
/// is the newest. `any_folder` is false when --latest named a folder, because
/// only that folder's stashes are then in its way.
fn other_stash(
    sealer: &dyn etude_core::journal::Sealer,
    journal: &etude_core::Journal,
    any_folder: bool,
) -> Option<etude_core::Journal> {
    let (live, _) = batches::survey(sealer).ok()?;
    live.into_iter()
        .filter(|other| other.id != journal.id && (any_folder || other.root == journal.root))
        .max_by_key(|journal| batches::creation(&journal.id))
}

fn print_pop_left(
    journal: &etude_core::Journal,
    r: &etude_core::apply::UndoReport,
    sealer: &dyn etude_core::journal::Sealer,
    latest_any_folder: Option<bool>,
) {
    use etude_cli_support::counted;
    let holding = holding_shown(journal);
    let step = format!("stash pop --id {}", journal.id);
    if !r.skipped_changed.is_empty() {
        let one = r.skipped_changed.len() == 1;
        println!(
            "  {} while stashed and {} left alone. {} still held at:",
            counted(r.skipped_changed.len(), "item changed", "items changed"),
            if one { "was" } else { "were" },
            if one { "It is" } else { "They are" },
        );
        for path in &r.skipped_changed {
            println!("    {}", etude_core::redact::path(path));
        }
        println!(
            "  See what is still held with: stash inspect --id {}",
            journal.id
        );
    }
    if !r.skipped_unrecorded.is_empty() {
        let one = r.skipped_unrecorded.len() == 1;
        println!(
            "  {} an unrecorded move in {holding} and {} left alone. See what is still held with: stash inspect --id {}",
            counted(r.skipped_unrecorded.len(), "item has", "items have"),
            if one { "was" } else { "were" },
            journal.id
        );
        for path in &r.skipped_unrecorded {
            println!("    {}", etude_core::redact::path(path));
        }
    }
    if !r.skipped_occupied.is_empty() {
        let one = r.skipped_occupied.len() == 1;
        println!(
            "  {} not restored because {} original {} taken by another file. {} still held at:",
            counted(r.skipped_occupied.len(), "item was", "items were"),
            if one { "its" } else { "their" },
            if one { "place is" } else { "places are" },
            if one { "It is" } else { "They are" },
        );
        for path in &r.skipped_occupied {
            println!("    {}", etude_core::redact::path(path));
        }
        println!(
            "  Move the other {} away, then run: {step}",
            if one { "file" } else { "files" }
        );
    }
    if !r.skipped_missing.is_empty() {
        let one = r.skipped_missing.len() == 1;
        println!(
            "  {} not where stash left {} ({holding}).",
            counted(r.skipped_missing.len(), "item is", "items are"),
            if one { "it" } else { "them" },
        );
        println!("  If you moved that folder, move it back and run: {step}");
        println!(
            "  If you deleted {}, there is nothing to restore.",
            if one { "it" } else { "them" }
        );
        // Only --latest keeps stopping at this stash, so only there is another
        // stash part of the way forward. --id and a folder pick their own, and
        // a folder with two stashes is refused before it gets here.
        if let Some(any_folder) = latest_any_folder
            && let Some(other) = other_stash(sealer, journal, any_folder)
        {
            println!(
                "  To restore the stash from {} instead, run: stash pop --id {}",
                etude_cli_support::shown(&other.root),
                other.id
            );
        }
    }
}

/// True when the folder word of `pop` or `status` is an empty string. The value
/// of a flag that takes one is not the folder.
fn empty_folder_word(args: &ParsedArgs) -> bool {
    positional_path(args) == Some("")
}

fn refuse_empty_folder_word() -> ExitCode {
    eprintln!("stash: the folder name is empty. Give the folder you stashed. Nothing was moved.");
    refuse(etude_cli_support::reason::Code::InvalidArguments)
}

/// One pop at a time for each stash. Two pops that both read the record and
/// then move the same items back race each other: the slower one finds its
/// items already home and the holding folder gone, and reports a failed
/// restore for a stash that is back. The hold is an advisory lock on the
/// record file, released when the returned file closes. A pop that finds it
/// held says so and waits for the other to finish. Saving the record replaces
/// the file, so a hold on a file that is no longer the record is let go and
/// taken again on the current one.
///
fn hold_for_pop(journal: &etude_core::Journal) -> Option<std::fs::File> {
    hold_record(&journal.id).0
}

/// Records `(id, root)` this run waited on another run for.
static WAITED_ON: std::sync::Mutex<Vec<(String, Option<PathBuf>)>> =
    std::sync::Mutex::new(Vec::new());
static SAID_WAITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn record_waited(id: &str, root: Option<PathBuf>) {
    if let Ok(mut ids) = WAITED_ON.lock() {
        if let Some((_, existing_root)) = ids.iter_mut().find(|(seen, _)| seen == id) {
            if existing_root.is_none() && root.is_some() {
                *existing_root = root;
            }
        } else {
            ids.push((id.to_owned(), root));
        }
    }
}

/// Said once. The run holding the record may be a pop or the stash that is
/// still moving items into it.
fn say_waiting() {
    eprintln!(
        "stash: a `stash` or `stash pop` is running on this stash now. Waiting for it to finish.\n\
         \x20      Press Ctrl-C to stop waiting; that changes nothing."
    );
}

static SAID_CHOOSING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Said once, while choosing which stash to restore: the record being written
/// may be another folder's, read only to choose.
fn say_waiting_to_choose() {
    if !SAID_CHOOSING.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!(
            "stash: a `stash` or `stash pop` is writing an undo record that this pop reads to choose a stash. Waiting for it to finish.\n\
             \x20      Press Ctrl-C to stop waiting; that changes nothing."
        );
    }
}

fn waited_on() -> Vec<(String, Option<PathBuf>)> {
    WAITED_ON.lock().map(|ids| ids.clone()).unwrap_or_default()
}

/// The hold of [`hold_for_pop`] on the record `id`, and whether another run
/// (a pop, or the stash itself) held it, so that this one waited.
fn hold_record(id: &str) -> (Option<std::fs::File>, bool) {
    hold_record_saying(id, || {
        if !SAID_WAITING.swap(true, std::sync::atomic::Ordering::Relaxed) {
            say_waiting();
        }
    })
}

/// [`hold_record`], saying `say` if it waits.
fn hold_record_saying(id: &str, say: impl FnMut()) -> (Option<std::fs::File>, bool) {
    hold_record_saying_with_root(id, None, say)
}

fn hold_record_saying_with_root(
    id: &str,
    root: Option<PathBuf>,
    mut say: impl FnMut(),
) -> (Option<std::fs::File>, bool) {
    if !etude_core::journal::valid_journal_id(id) {
        return (None, false);
    }
    let Ok(path) = batches::record_path(id) else {
        return (None, false);
    };
    let mut waited = false;
    let file = hold_record_at(&path, || {
        waited = true;
        say();
        record_waited(id, root.clone());
    });
    (file, waited)
}

/// flock(2) on a record file: LOCK_EX, with LOCK_NB unless waiting.
fn flock_record(file: &std::fs::File, wait: bool) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    loop {
        if unsafe { flock(file.as_raw_fd(), if wait { 2 } else { 2 | 4 }) } == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Open a record file to hold it, never through a link or into a FIFO.
fn open_record(path: &Path, exclusive: bool) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(exclusive);
    // Do not follow a replacement symlink or block on a replacement FIFO.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(etude_core::open_flags::NOFOLLOW_NONBLOCK);
    }
    scan::observe_read("file_open", options.open(path))
}

/// Whether a `stash` or a `stash pop` holds the record `id` now. The test
/// takes the hold for an instant; a run that meets it then retries for a
/// moment before it says it is waiting (see [`hold_record_at`]).
fn record_in_use(id: &str) -> bool {
    if !etude_core::journal::valid_journal_id(id) {
        return false;
    }
    let Ok(path) = batches::record_path(id) else {
        return false;
    };
    open_record(&path, false).is_ok_and(|file| {
        matches!(
            file.try_lock_shared(),
            Err(std::fs::TryLockError::WouldBlock)
        )
    })
}

fn hold_record_at(path: &Path, mut on_wait: impl FnMut()) -> Option<std::fs::File> {
    use std::os::unix::fs::MetadataExt;
    // Each turn follows one save by the other pop, so a few are plenty.
    for _ in 0..100 {
        let file = open_record(path, true).ok()?;
        // A status that tests the hold takes it for an instant. Only a hold
        // that lasts is another run.
        let mut free = flock_record(&file, false);
        for _ in 0..20 {
            match &free {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    free = flock_record(&file, false);
                }
                _ => break,
            }
        }
        match free {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                on_wait();
                flock_record(&file, true).ok()?;
            }
            Err(_) => return None,
        }
        let held = file.metadata().ok()?;
        let current = std::fs::symlink_metadata(path).ok()?;
        // Something other than a record file: no hold, and no retry.
        if !held.is_file() || !current.is_file() {
            return None;
        }
        if (held.dev(), held.ino()) == (current.dev(), current.ino()) {
            return Some(file);
        }
    }
    None
}

/// Take a non-blocking exclusive writable lock on the journal for GC and check
/// appendability. Fails before any deletion when the record is read-only,
/// denies append (e.g. macOS ACL), or is held by another live stash operation.
fn try_hold_record_for_gc(journal: &etude_core::Journal) -> Result<std::fs::File, &'static str> {
    use std::os::unix::fs::MetadataExt;
    if !etude_core::journal::valid_journal_id(&journal.id) {
        return Err("its undo record cannot be opened");
    }
    let path = batches::record_path(&journal.id).map_err(|_| "its undo record cannot be opened")?;
    let file = open_record(&path, true).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "its undo record is missing"
        } else {
            "its undo record is not writable"
        }
    })?;
    match flock_record(&file, false) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
            return Err("its undo record is currently in use by another stash operation");
        }
        Err(_) => return Err("its undo record could not be locked"),
    }
    let held = file
        .metadata()
        .map_err(|_| "its undo record could not be checked")?;
    let current = std::fs::symlink_metadata(&path).map_err(|_| "its undo record is missing")?;
    if !held.is_file()
        || !current.is_file()
        || (held.dev(), held.ino()) != (current.dev(), current.ino())
    {
        return Err("its undo record changed while gc was preparing");
    }
    journal
        .check_progress_appendable()
        .map_err(|_| "its undo record cannot be appended to")?;
    Ok(file)
}

/// [`batches::select`], read again when a record changed while it was read.
/// A stash or a pop writes its record as it goes, so a read made then finds it
/// changing; that is not a damaged record. A record another run holds is
/// waited for, through its hold. Before its first recorded move a stash holds
/// nothing, so its record is read again until it stops changing.
///
/// A record removed by another run while this pop chooses drops out of the
/// choice. It is kept with the records this pop waited on, so that
/// [`restored_while_waiting`] can still refuse to go on to an older stash when
/// the removed record may have been the one this pop would restore.
fn select_waiting(
    selector: &batches::Selector,
    sl: &dyn etude_core::journal::Sealer,
) -> Result<Option<etude_core::Journal>, etude_core::journal::JournalError> {
    let chosen = select_waiting_unnoted(selector, sl);
    for (id, root) in batches::take_gone() {
        record_waited(&id, root);
    }
    chosen
}

fn select_waiting_unnoted(
    selector: &batches::Selector,
    sl: &dyn etude_core::journal::Sealer,
) -> Result<Option<etude_core::Journal>, etude_core::journal::JournalError> {
    let started = std::time::Instant::now();
    loop {
        let error = match batches::select(selector.clone(), sl) {
            Err(error) if batches::changed_while_read(&error) => error,
            other => return other,
        };
        let writing: Vec<String> = match selector {
            batches::Selector::Id(id) => vec![id.clone()],
            _ => batches::survey(sl)
                .map(|(_, unreadable)| unreadable)
                .unwrap_or_default()
                .into_iter()
                .filter(|record| batches::changed_while_read(&record.error))
                .map(|record| record.id)
                .collect(),
        };
        let writing: Vec<String> = writing
            .into_iter()
            .filter(|id| batches::being_written(id, &error))
            .collect();
        if matches!(selector, batches::Selector::Id(_)) && writing.is_empty() {
            return Err(error);
        }
        // An hour is past any stash; a record still changing then is not a
        // run that will finish.
        if started.elapsed() > std::time::Duration::from_secs(3600) {
            return Err(error);
        }
        // An id that was asked for is this stash; any other record is read
        // only to choose one.
        let asked = matches!(selector, batches::Selector::Id(_));
        let say = || {
            if asked {
                if !SAID_WAITING.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    say_waiting();
                }
            } else {
                say_waiting_to_choose();
            }
        };
        let peeked: Vec<(String, Option<PathBuf>)> = writing
            .iter()
            .map(|id| {
                (
                    id.clone(),
                    etude_core::Journal::peek_sealed_root("stash", id, sl),
                )
            })
            .collect();
        let mut held = false;
        for (id, root) in &peeked {
            let (file, waited) = hold_record_saying_with_root(id, root.clone(), say);
            held |= waited;
            if file.is_none()
                && batches::record_path(id).is_ok_and(|p| {
                    std::fs::symlink_metadata(&p)
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                })
            {
                record_waited(id, root.clone());
            }
        }
        if !held && !peeked.is_empty() {
            for (id, root) in &peeked {
                record_waited(id, root.clone());
            }
            say();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// Whether a record this pop waited on is now restored by the pop that held it,
/// fits what was asked, and is what this pop would have restored: the choice
/// made after the wait is that record, nothing, or an older stash, which this
/// pop was never asked to reach.
fn restored_while_waiting(
    selector: &batches::Selector,
    chosen: Option<&etude_core::Journal>,
    live_ids: &[String],
    started: u128,
    sl: &dyn etude_core::journal::Sealer,
) -> Option<Waited> {
    let root = match selector {
        batches::Selector::Root(path) | batches::Selector::Latest(Some(path)) => {
            path.canonicalize().ok()
        }
        _ => None,
    };
    let fits = |journal: &etude_core::Journal| match selector {
        batches::Selector::Id(id) => &journal.id == id,
        batches::Selector::Latest(None) => true,
        _ => root
            .as_ref()
            .is_some_and(|root| batches::matches_root(journal, root)),
    };
    let newer = |id: &str, than: &str| {
        id != than
            && match (batches::creation(id), batches::creation(than)) {
                (Some(id), Some(than)) => id > than,
                _ => true,
            }
    };
    let waited_root_matches = |waited_root: Option<&PathBuf>, want_canon: Option<&PathBuf>| {
        waited_root.is_some_and(|r| {
            want_canon.is_some_and(|want| {
                r.canonicalize().ok().as_deref() == Some(want.as_path()) || r == want
            })
        })
    };
    waited_on().iter().find_map(|(id, waited_root)| {
        if !(batches::creation(id).is_none_or(|created| created <= started)
            && chosen.is_none_or(|chosen| !newer(&chosen.id, id))
            && live_ids.iter().all(|live| !newer(live, id)))
        {
            return None;
        }
        let journal = match etude_core::Journal::load_sealed_exact("stash", id, sl) {
            Ok(journal) => {
                if !(fits(&journal) && journal_is_fully_undone(&journal)) {
                    return None;
                }
                journal
            }
            Err(etude_core::journal::JournalError::NotFound) => {
                let relevant = match selector {
                    batches::Selector::Id(asked) => asked == id,
                    batches::Selector::Latest(None) => true,
                    batches::Selector::Latest(Some(_)) | batches::Selector::Root(_) => {
                        waited_root_matches(waited_root.as_ref(), root.as_ref())
                    }
                };
                return relevant.then(|| Waited::Removed(id.clone()));
            }
            Err(_) => return None,
        };
        let undo_left = etude_core::apply::has_undo_work(&journal, sl);
        let folder_left = etude_core::apply::has_folder_to_remove(&journal, sl);
        // The pop below removes a folder the record still names under the
        // hold, but only for the record it chose. A pop by folder or --latest
        // never chooses a refused record, and must not go on to an older
        // stash instead.
        if undo_left && chosen.is_some_and(|chosen| chosen.id == journal.id) {
            return None;
        }
        // Every item left in place: like a refusal, that stash moved nothing.
        if !moved_nothing(&journal) {
            return Some(waited_finish_state(&journal));
        }
        Some(Waited::Refused {
            folder_left_by: folder_left.then_some(journal.id),
        })
    })
}

fn waited_finish_state(j: &etude_core::Journal) -> Waited {
    let any_purged = j
        .entries
        .iter()
        .any(|e| e.state == etude_core::journal::EntryState::Purged);
    let any_reversed = j
        .entries
        .iter()
        .any(|e| e.state == etude_core::journal::EntryState::Reversed);
    if any_purged && !any_reversed {
        Waited::Purged
    } else if any_purged {
        Waited::PartlyPurged
    } else {
        Waited::Restored
    }
}

fn moved_nothing(j: &etude_core::Journal) -> bool {
    use etude_core::journal::EntryState;
    j.summary().state == etude_core::journal::JournalState::Refused
        || j.entries
            .iter()
            .all(|entry| entry.state == EntryState::Held)
        || (j.metadata.stopped_before == Some(0)
            && j.entries
                .iter()
                .all(|entry| matches!(entry.state, EntryState::Planned | EntryState::Held)))
}

/// How the record a pop waited on ended, when the pop has nothing to restore.
#[derive(Debug, PartialEq, Eq)]
enum Waited {
    /// Another pop restored it.
    Restored,
    /// `stash gc` permanently purged every item in it while this pop waited.
    Purged,
    /// Another pop restored remaining items while other items had been purged by `stash gc`.
    PartlyPurged,
    /// That stash was refused and moved nothing. If it still names the empty
    /// folder it made, the ID of its record, whose pop removes that folder.
    Refused { folder_left_by: Option<String> },
    /// Its undo record was removed while this pop waited (for example by `stash gc`).
    Removed(String),
}

/// Nothing to restore, because another pop restored this stash while this one
/// waited for it, or because the stash this pop waited on ended refused.
fn restored_by_another_pop(waited: Waited) -> ExitCode {
    match waited {
        Waited::Restored => {
            println!("\nNothing to restore. Another `stash pop` restored this stash.")
        }
        Waited::Purged => {
            println!(
                "\nNothing to restore. This stash was permanently purged by `stash gc` while this pop waited."
            )
        }
        Waited::PartlyPurged => {
            println!(
                "\nNothing to restore. Another `stash pop` restored this stash's remaining items, and its other items were permanently purged by `stash gc`."
            )
        }
        Waited::Refused { folder_left_by } => {
            println!("\nNothing to restore. That `stash` moved nothing.");
            if let Some(id) = folder_left_by {
                println!("To remove the empty folder it made, run: stash pop --id {id}");
            }
        }
        Waited::Removed(id) => {
            println!(
                "\nNothing to restore. That stash's undo record ({id}) was removed while this pop waited (for example by `stash gc`). Other live stashes were left alone; run `stash list` to see them."
            );
            etude_cli_support::envelope::status("nothing_to_do");
        }
    }
    etude_cli_support::progress::finish_without_work("stash pop", "pop", ExitCode::from(1));
    ExitCode::from(1)
}

/// Nothing to restore from a record this pop waited on. A pop of one item
/// from a stash that moved nothing names an item that stash does not have.
fn answer_waited(waited: Waited, one_item: bool) -> ExitCode {
    if one_item && matches!(waited, Waited::Refused { .. }) {
        eprintln!(
            "stash: that `stash` moved nothing, so it has no item to restore. Nothing was restored."
        );
        return refuse(etude_cli_support::reason::Code::UnknownItem);
    }
    restored_by_another_pop(waited)
}

/// Remove the empty holding folder a record still names, for a record with
/// nothing left to restore. `None` when it is gone and the record says so;
/// otherwise the exit code after saying why. Undo leaves a folder it cannot
/// remove in place without an error; the record still naming it is how this
/// run knows.
fn remove_left_folder(
    j: &mut etude_core::Journal,
    sl: &dyn etude_core::journal::Sealer,
    lead: &str,
) -> Option<ExitCode> {
    let mut r = etude_core::apply::undo(j, sl);
    let saved = j.save_sealed_keeping(sl, &mut r.record_hold);
    let left = etude_core::apply::has_undo_work(j, sl);
    if r.error.is_some() || left {
        let why = r
            .error
            .as_ref()
            .map_or_else(String::new, |error| format!(": {error}"));
        let folders: Vec<String> = j
            .created_directories
            .iter()
            .map(|directory| etude_cli_support::shown(&directory.path))
            .collect();
        eprintln!(
            "stash: {lead} the empty folder it made could not be removed{why}.\n\
             It is still at {}. Fix what keeps it there, then run: stash pop --id {}",
            folders.join(", "),
            j.id
        );
        return Some(fail(etude_cli_support::reason::Code::OperationIncomplete));
    }
    if let Err(save_err) = saved {
        eprintln!(
            "stash: the folder that `stash` made is removed, but the undo record could not be updated: {}",
            etude_cli_support::plain_journal_error(&save_err)
        );
        return Some(fail(etude_cli_support::reason::Code::JournalWriteFailed));
    }
    selection::remove_empty_root(j, sl);
    None
}

fn cmd_pop(args: &ParsedArgs) -> ExitCode {
    // Before any wait: a stash made after this moment is not one this pop was
    // asked for.
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    if empty_folder_word(args) {
        return refuse_empty_folder_word();
    }
    let (selector_args, item_id, file) = match pop_item_args(args) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("stash: {error}");
            return refuse(etude_cli_support::reason::Code::InvalidArguments);
        }
    };
    let selector = match batches::selector(&selector_args) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("stash: {error}");
            return refuse(etude_cli_support::reason::Code::InvalidArguments);
        }
    };
    if item_id.is_some() && !matches!(&selector, batches::Selector::Id(_)) {
        eprintln!("stash: --item requires --id OPERATION");
        return refuse(etude_cli_support::reason::Code::InvalidArguments);
    }
    if let batches::Selector::Root(path) | batches::Selector::Latest(Some(path)) = &selector {
        const SEE_ALL: &str = "See what is stashed with: stash status --all";
        if path.is_file() {
            eprintln!(
                "stash: {} is a file. Give the folder you stashed. {SEE_ALL}",
                etude_cli_support::shown(path)
            );
            return fail(etude_cli_support::reason::Code::MissingInput);
        }
        if let Err(error) = path.canonicalize() {
            let mut problem =
                etude_cli_support::problems::folder_open_problem("stash", path, &error);
            problem.text = format!("{} {SEE_ALL}", problem.text);
            return problem.report();
        }
    }
    let Some(sl) = sealer(false) else {
        return refuse(etude_cli_support::reason::Code::JournalKeyUnavailable);
    };
    // After the pop, on every path out: a pop of a finished record past 30
    // days still answers "already popped" before that record is dropped.
    let _prune = PruneOnExit(&sl);
    // An id no journal holds is the same answer `status --id` gives. A folder
    // with nothing stashed is a different question and keeps its own reason.
    let asked_id = match &selector {
        batches::Selector::Id(id) => Some(id.clone()),
        _ => None,
    };
    let nothing_found = no_stash_text(&selector);
    let latest_any_folder = match &selector {
        batches::Selector::Latest(folder) => Some(folder.is_none()),
        _ => None,
    };
    let chosen = match select_waiting(&selector, &sl) {
        // A stash made after this pop started is never its choice; one by
        // --id was named, so it was asked for.
        Ok(Some(journal))
            if !matches!(selector, batches::Selector::Id(_))
                && batches::creation(&journal.id).is_some_and(|created| created > started) =>
        {
            if let Some(waited) = restored_while_waiting(&selector, None, &[], started, &sl) {
                return answer_waited(waited, item_id.is_some() || file.is_some());
            }
            eprintln!(
                "stash: the stash this pop would restore now was made after this pop started, so nothing was restored.\n\
                 To restore it, run: stash pop --id {}",
                journal.id
            );
            refusal_reason(etude_cli_support::reason::Code::MissingInput);
            etude_cli_support::envelope::status("nothing_to_do");
            etude_cli_support::progress::finish_without_work("stash pop", "pop", ExitCode::from(1));
            return ExitCode::from(1);
        }
        other => other,
    };
    let waited = match &chosen {
        Ok(chosen) => restored_while_waiting(&selector, chosen.as_ref(), &[], started, &sl),
        Err(etude_core::journal::JournalError::SameTime(tied)) => {
            restored_while_waiting(&selector, None, tied, started, &sl)
        }
        Err(etude_core::journal::JournalError::Malformed(batches::AMBIGUOUS)) => {
            let live_ids = match &selector {
                batches::Selector::Root(path) => path.canonicalize().ok().and_then(|canon| {
                    batches::inventory(&sl).ok().map(|all| {
                        all.into_iter()
                            .filter(|j| batches::matches_root(j, &canon))
                            .map(|j| j.id)
                            .collect::<Vec<_>>()
                    })
                }),
                _ => None,
            }
            .unwrap_or_default();
            restored_while_waiting(&selector, None, &live_ids, started, &sl)
        }
        Err(_) => None,
    };
    if let Some(waited) = waited {
        return answer_waited(waited, item_id.is_some() || file.is_some());
    }
    let mut j = match chosen {
        Ok(Some(journal)) => journal,
        Ok(None) => {
            eprintln!("{nothing_found}");
            refusal_reason(if asked_id.is_some() {
                etude_cli_support::reason::Code::UnknownOperation
            } else {
                etude_cli_support::reason::Code::MissingInput
            });
            etude_cli_support::envelope::status("nothing_to_do");
            etude_cli_support::progress::finish_without_work("stash pop", "pop", ExitCode::from(1));
            return ExitCode::from(1);
        }
        Err(etude_core::journal::JournalError::Malformed(batches::AMBIGUOUS)) => {
            return refuse_ambiguous_pop(&selector_args, &sl);
        }
        Err(error) => return refuse_unopened_pop(asked_id.as_deref(), &error, &sl),
    };
    // Held until pop returns. Read the record again under the hold: another
    // pop may have restored items since it was first read.
    let Some(_hold) = hold_for_pop(&j) else {
        match batches::record_path(&j.id) {
            Ok(path)
                if std::fs::symlink_metadata(&path)
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
            {
                println!(
                    "\nNothing to restore. That stash's undo record ({}) was removed while this pop waited (for example by `stash gc`). Other live stashes were left alone; run `stash list` to see them.",
                    j.id
                );
                etude_cli_support::envelope::status("nothing_to_do");
                etude_cli_support::progress::finish_without_work(
                    "stash pop",
                    "pop",
                    ExitCode::from(1),
                );
                return ExitCode::from(1);
            }
            Ok(path) => eprintln!("stash: {}", etude_cli_support::unheld_record(&path)),
            Err(_) => eprintln!("stash: could not hold the undo record. Nothing was restored."),
        }
        return fail(etude_cli_support::reason::Code::JournalUnreadable);
    };
    let had_work = !journal_is_fully_undone(&j) || waited_on().iter().any(|(id, _)| id == &j.id);
    j = match etude_core::Journal::load_sealed_exact("stash", &j.id, &sl) {
        Ok(journal) => journal,
        Err(error) => return refuse_unopened_pop(Some(&j.id), &error, &sl),
    };
    etude_cli_support::envelope::recovery_operation(&j.id);
    // A record that ended refused (or left every item in place) moved nothing,
    // and has no deadline or holding entry to read. It can still name the empty
    // holding folder that stash made; undo removes that folder, as for any other record.
    if j.summary().state == etude_core::journal::JournalState::Refused
        || (journal_is_fully_undone(&j) && moved_nothing(&j))
    {
        // A refused stash moved nothing, so it has no item to restore; a pop
        // of one item changes nothing here, the folder included.
        if item_id.is_some() || file.is_some() {
            eprintln!(
                "stash: that `stash` moved nothing, so it has no item to restore. Nothing was restored. List what it holds with: stash inspect --id {}",
                j.id
            );
            return refuse(etude_cli_support::reason::Code::UnknownItem);
        }
        if etude_core::apply::has_undo_work(&j, &sl)
            && let Some(code) = remove_left_folder(&mut j, &sl, "that `stash` moved nothing, but")
        {
            return code;
        }
        return restored_by_another_pop(Waited::Refused {
            folder_left_by: None,
        });
    }
    // Resolve single-item selectors and already-finished records before checking
    // the deadline so `--if-due` on an already-popped stash (or item) answers
    // that nothing remains instead of complaining that a past deadline isn't due.
    if item_id.is_none() && file.is_none() && journal_is_fully_undone(&j) {
        if etude_core::apply::has_undo_work(&j, &sl) {
            if let Some(code) = remove_left_folder(&mut j, &sl, "nothing is left to restore, but") {
                return code;
            }
            // A finished record's only undo work is the empty folder it made.
            println!("\nNothing to restore. The empty folder this stash made is removed.");
            etude_cli_support::progress::finish_without_work("stash pop", "pop", ExitCode::from(1));
            return ExitCode::from(1);
        }
        selection::remove_empty_root(&j, &sl);
        if had_work {
            return restored_by_another_pop(waited_finish_state(&j));
        }
        let any_purged = j
            .entries
            .iter()
            .any(|e| e.state == etude_core::journal::EntryState::Purged);
        let any_reversed = j
            .entries
            .iter()
            .any(|e| e.state == etude_core::journal::EntryState::Reversed);
        if any_purged && !any_reversed {
            println!("\nNothing to restore. This stash was already purged.");
        } else if any_purged {
            println!(
                "\nNothing to restore. Its remaining items were already popped, and its other items were permanently purged by stash gc."
            );
        } else {
            println!("\nNothing to restore. This stash was already popped.");
        }
        etude_cli_support::progress::finish_without_work("stash pop", "pop", ExitCode::from(1));
        return ExitCode::from(1);
    }
    let selected_item = if let Some(file) = &file {
        match resolve_file(&j, file) {
            Ok(index) => Some((index, opaque_item_id(&j, index))),
            Err(code) => return code,
        }
    } else if let Some(requested_id) = &item_id {
        let shown_item = etude_cli_support::shown_text(requested_id);
        let whole_stash = format!("stash pop --id {}", j.id);
        let inspect = format!("stash inspect --id {}", j.id);
        let mut selected = None;
        for index in 0..j.entries.len() {
            if opaque_item_id(&j, index) == *requested_id && selected.replace(index).is_some() {
                eprintln!(
                    "stash: two items in this stash share the id {shown_item}, so nothing was restored. Restore the whole stash with: {whole_stash}"
                );
                return fail(etude_cli_support::reason::Code::InternalError);
            }
        }
        let Some(index) = selected else {
            eprintln!(
                "stash: no item {shown_item} in this stash. Nothing was restored. List them with: {inspect}"
            );
            return refuse(etude_cli_support::reason::Code::UnknownItem);
        };
        Some((index, requested_id.clone()))
    } else {
        None
    };
    if let Some((index, _)) = &selected_item {
        let entry = &j.entries[*index];
        if entry.state == etude_core::journal::EntryState::Reversed {
            println!("That item is already restored.");
            etude_cli_support::progress::finish_without_work("stash pop", "pop", ExitCode::from(1));
            return ExitCode::from(1);
        }
        if entry.state == etude_core::journal::EntryState::Purged {
            println!("That item was permanently deleted by stash gc and cannot be restored.");
            etude_cli_support::progress::finish_without_work("stash pop", "pop", ExitCode::from(1));
            return ExitCode::from(1);
        }
        if matches!(
            entry.state,
            etude_core::journal::EntryState::Held | etude_core::journal::EntryState::Returned
        ) || (entry.state == etude_core::journal::EntryState::Planned
            && j.metadata
                .stopped_before
                .is_some_and(|stopped| *index >= stopped))
        {
            println!("That item was never moved.");
            etude_cli_support::progress::finish_without_work("stash pop", "pop", ExitCode::from(1));
            return ExitCode::from(1);
        }
    }
    let due = match batches::due(&j) {
        Ok(value) => value,
        Err(error) => return refuse_unopened_pop(Some(&j.id), &error, &sl),
    };
    match pop_clock(due, now_secs(), args.has("--if-due")) {
        ClockDecision::RefuseEarly { human } => {
            eprintln!(
                "stash: due in {human}, so nothing was restored. To restore now, run it without --if-due."
            );
            return refuse(etude_cli_support::reason::Code::NotDueYet);
        }
        ClockDecision::NoticeEarly { human, due } => {
            println!("due {}; popping {human} early.", iso_utc(due))
        }
        ClockDecision::Pop => {}
    }
    // --if-due on a stash with no deadline restores: no deadline is left to wait for.
    let no_deadline = args.has("--if-due") && due.is_none();
    const NO_DEADLINE: &str = "This stash had no deadline, so it was restored.";
    if let Some((index, resolved_item_id)) = selected_item {
        return pop_one_item(&mut j, index, &resolved_item_id, no_deadline, &sl);
    }
    // Before the counts, because it changes what they mean. A journal cut
    // short describes less than the stash actually did, so the count below is
    // a floor. Restoring quietly from damaged state is the failure this
    // disclosure exists to prevent -- the same reason `sweep undo` says it.
    // Said, not signalled. A torn tail is the ordinary outcome of an
    // interrupted run -- stash moves an item and only then records it, so any
    // kill mid-run leaves one -- and the items are back. Exiting non-zero for
    // that would make routine crash recovery read as failure to anything
    // checking the code. The damage goes to stderr where a person sees it;
    // the exit code stays the truth about whether the restore worked.
    //
    // This used to exit 3 while `sweep undo` exited 0 on the same condition.
    // The asymmetry was an accident, not a design.
    //
    // Only a pop that is going ahead says so. More than one lost record is
    // refused below, before anything moves.
    if j.progress_tail_damaged && etude_core::apply::unrecorded_moves(&j) <= 1 {
        eprintln!(
            "stash: this undo record is damaged: it was cut short, so its last move is not on record.\n\
             \x20      Pop restores everything it lists, and checks the folder for the\n\
             \x20      item whose entry was lost."
        );
    }

    let mut progress = etude_cli_support::progress::Reporter::for_operation("stash pop", "pop");
    let mut r = etude_core::apply::undo_with_structured_progress(&mut j, &sl, |event| {
        progress.update(event)
    });
    progress.settle();
    etude_cli_support::envelope::move_notices(&r.move_notices);
    let code = (|| {
        if r.unrecorded_moves > 1 {
            return refuse_missing_entries(&j, r.unrecorded_moves);
        }
        // Report what actually happened before anything about the outcome: this
        // count is real even when `r.error` is set below.
        let mut details = vec![
            ("restored", etude_core::json::num(r.restored)),
            ("stash_id", etude_core::json::str(&j.id)),
            (
                "skipped_changed",
                etude_core::json::num(r.skipped_changed.len()),
            ),
            (
                "skipped_occupied",
                etude_core::json::num(r.skipped_occupied.len()),
            ),
            (
                "skipped_missing",
                etude_core::json::num(r.skipped_missing.len()),
            ),
        ];
        if !r.skipped_unrecorded.is_empty() {
            details.push((
                "skipped_unrecorded",
                etude_core::json::num(r.skipped_unrecorded.len()),
            ));
        }
        etude_cli_support::envelope::detail(etude_core::json::obj(&details));
        // Any item not restored leaves the request unfinished, whatever the cause.
        let left = r.skipped_changed.len()
            + r.skipped_occupied.len()
            + r.skipped_missing.len()
            + r.skipped_unrecorded.len();
        if left > 0 || r.error.is_some() {
            etude_cli_support::envelope::status("incomplete");
        }
        etude_cli_support::envelope::effect("items_restored", r.restored);
        etude_cli_support::envelope::effect("changed_items_left", r.skipped_changed.len());
        etude_cli_support::envelope::effect("occupied_items_left", r.skipped_occupied.len());
        etude_cli_support::envelope::effect("missing_items", r.skipped_missing.len());
        let still_out = j
            .entries
            .iter()
            .filter(|entry| entry.is_moved())
            .count()
            .max(left);
        if still_out > 0 {
            println!(
                "\nRestored {} of {}.",
                r.restored,
                etude_cli_support::counted(r.restored + still_out, "item", "items")
            );
        } else {
            println!(
                "\nRestored {}.",
                etude_cli_support::counted(r.restored, "item", "items")
            );
        }
        let purged_count = j
            .entries
            .iter()
            .filter(|e| e.state == etude_core::journal::EntryState::Purged)
            .count();
        if no_deadline
            && still_out == 0
            && r.error.is_none()
            && (r.restored > 0 || !r.reconciled.is_empty())
        {
            if purged_count > 0 {
                let remaining_word = if r.restored + r.reconciled.len() == 1 {
                    "item was"
                } else {
                    "items were"
                };
                println!("This stash had no deadline, so its remaining {remaining_word} restored.");
            } else {
                println!("{NO_DEADLINE}");
            }
        }
        if purged_count > 0 {
            println!(
                "  {} permanently deleted earlier by stash gc and cannot be restored.",
                etude_cli_support::counted(purged_count, "item was", "items were")
            );
        }
        print_pop_left(&j, &r, &sl, latest_any_folder);
        if r.already_reversed > 0 {
            // The record says these were restored before this run, not how:
            // a pop of one item and a pop that stopped part way leave it the
            // same.
            println!(
                "  {} already restored before this run.",
                etude_cli_support::counted(r.already_reversed, "item was", "items were")
            );
        }
        if !r.reconciled.is_empty() {
            // Different from healed: nothing was reachable by two names here. An
            // earlier undo moved these home and was killed before it could write
            // that down, so this run only had to agree with the disk.
            println!(
                "  {} already back in place; the undo record now says so.",
                etude_cli_support::counted(r.reconciled.len(), "item was", "items were")
            );
        }
        if !r.healed.is_empty() {
            println!(
                "  {} left over from an interrupted run: one file was reachable by two\n  names and the extra name has been removed.",
                r.healed.len()
            );
        }
        // Persist regardless of outcome: on error just as much as on success, so
        // the on-disk journal matches what was actually restored rather than
        // still claiming every entry is pending. Whether *this* save itself
        // succeeded changes what we can honestly tell the user next -- claiming
        // "resumable" while the save failed would repeat the exact lie this fix
        // exists to remove, just moved one line later.
        // Locked before it is published and held to the end of this run, as
        // `sweep undo` does: this run's hold is on the record it opened.
        let saved = j.save_sealed_keeping(&sl, &mut r.record_hold);
        let step = format!("stash pop --id {}", j.id);
        let next_pop_corrects = format!(
            "The next `{step}` will see which items are already home and correct the record."
        );
        if let Some(error) = &r.error {
            let going_home: Vec<PathBuf> = j
                .entries
                .iter()
                .filter(|entry| entry.is_moved())
                .filter_map(|entry| entry.from.parent().map(Path::to_path_buf))
                .collect();
            let not_in_place = matches!(
                error,
                etude_core::apply::ApplyError::DestinationDirectoryChanged(_)
            ) && matches!(place(&j), Place::Away);
            if not_in_place {
                eprintln!("{}", not_in_place_text(&j));
            } else {
                print_restore_failure(error, &folder_phrase(going_home), &j);
            }
            match saved {
                Ok(()) if not_in_place => {}
                Ok(()) => eprintln!("Fix that, then run: {step}"),
                Err(save_err) => eprintln!(
                    "stash: the undo record could not be updated either: {}. {next_pop_corrects}",
                    etude_cli_support::plain_journal_error(&save_err)
                ),
            }
            if matches!(error, etude_core::apply::ApplyError::Io(source) if etude_cli_support::problems::disk_full(source))
            {
                return fail(etude_cli_support::reason::Code::InsufficientSpace);
            }
            return fail(etude_cli_support::reason::Code::OperationIncomplete);
        }
        if let Err(save_err) = saved {
            eprintln!(
                "stash: the restored items are back, but the undo record could not be updated: {}. {next_pop_corrects}",
                etude_cli_support::plain_journal_error(&save_err)
            );
            return fail(etude_cli_support::reason::Code::JournalWriteFailed);
        }
        if r.skipped_changed.is_empty()
            && r.skipped_occupied.is_empty()
            && r.skipped_missing.is_empty()
            && r.skipped_unrecorded.is_empty()
            && journal_is_fully_undone(&j)
        {
            selection::remove_empty_root(&j, &sl);
        }
        if left > 0 {
            // Exit 0 means the whole request was done, and this one was not.
            return fail(etude_cli_support::reason::Code::OperationIncomplete);
        }
        ExitCode::SUCCESS
    })();
    progress.finish(code);
    code
}

/// Split `--item ITEM` and `--file FILE` out of a pop's arguments, and read
/// the positional `pop ID FILE` (and `restore ID FILE`) form as `--id ID
/// --file FILE`. What is left goes to the batch selector unchanged.
type PopArgs = (ParsedArgs, Option<String>, Option<String>);
fn pop_item_args(args: &ParsedArgs) -> Result<PopArgs, &'static str> {
    let item = args.value("--item");
    let mut file = args.value("--file");
    let mut cleaned = args.clone();
    cleaned
        .flags
        .retain(|(flag, _)| flag != "--item" && flag != "--file");
    if let [id, name] = args.positionals.as_slice()
        && batches::creation(id).is_some()
        && !args.has("--id")
    {
        if file.is_some() || item.is_some() {
            return Err("give the file once: stash pop ID FILE, or --id ID --file FILE");
        }
        file = Some(name.clone());
        cleaned.positionals.clear();
        cleaned.flags.push(("--id".into(), Some(id.clone())));
    }
    if item.is_some() && file.is_some() {
        return Err("--item and --file both name one item; give only one");
    }
    if item.is_some() && !cleaned.has("--id") {
        return Err("--item requires --id OPERATION");
    }
    if file.is_some() && !cleaned.has("--id") {
        return Err("--file requires --id OPERATION");
    }
    Ok((cleaned, item, file))
}

/// The components a FILE argument names, without `.`; `None` when it climbs.
fn file_components(path: &Path) -> Option<Vec<std::ffi::OsString>> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => return None,
            other => parts.push(other.as_os_str().to_owned()),
        }
    }
    (!parts.is_empty()).then_some(parts)
}

/// Which entry a FILE argument names: its original path relative to the
/// stash's folder (or, for `select`, to wherever it came from), matched as a
/// whole-component suffix, so a bare name matches by basename. Among held
/// items exactly one must match. Nothing is read from disk here.
fn resolve_file(journal: &etude_core::Journal, file: &str) -> Result<usize, ExitCode> {
    let asked = Path::new(file);
    let Some(wanted) = file_components(asked) else {
        eprintln!(
            "stash: {} climbs out of the stash with `..`. Name the item by its name or its path inside the folder. Nothing was restored.",
            etude_cli_support::shown_text(file)
        );
        return Err(refuse(etude_cli_support::reason::Code::InvalidArguments));
    };
    let matches: Vec<usize> = (0..journal.entries.len())
        .filter(|&index| {
            let from = &journal.entries[index].from;
            if asked.is_absolute() {
                return from == asked;
            }
            let relative = from.strip_prefix(&journal.root).unwrap_or(from);
            let have: Vec<_> = relative
                .components()
                .map(|c| c.as_os_str().to_owned())
                .collect();
            have.ends_with(&wanted)
        })
        .collect();
    // A name typed with a composed accent names the item stored with a
    // decomposed one. Tried only when no name matches as written.
    let matches = if matches.is_empty() && !asked.is_absolute() {
        let form = |part: &std::ffi::OsStr| etude_core::apply::accent_form(&part.to_string_lossy());
        let wanted: Vec<String> = wanted.iter().map(|part| form(part)).collect();
        (0..journal.entries.len())
            .filter(|&index| {
                let from = &journal.entries[index].from;
                let relative = from.strip_prefix(&journal.root).unwrap_or(from);
                let have: Vec<String> =
                    relative.components().map(|c| form(c.as_os_str())).collect();
                have.ends_with(&wanted)
            })
            .collect()
    } else {
        matches
    };
    let held: Vec<usize> = matches
        .iter()
        .copied()
        .filter(|&index| journal.entries[index].is_moved())
        .collect();
    let inspect = format!("stash inspect --id {}", journal.id);
    match (held.as_slice(), matches.as_slice()) {
        ([index], _) | ([], [index]) => Ok(*index),
        ([], []) => {
            eprintln!(
                "stash: no item in this stash is named {}. Nothing was restored. List them with: {inspect}",
                etude_cli_support::shown_text(file)
            );
            Err(refuse(etude_cli_support::reason::Code::UnknownItem))
        }
        (several, _) => {
            let candidates = if several.is_empty() {
                matches.as_slice()
            } else {
                several
            };
            eprintln!(
                "stash: {} items in this stash match {}, and nothing was restored. Give more of its path, or choose one:",
                candidates.len(),
                etude_cli_support::shown_text(file)
            );
            for &index in candidates {
                eprintln!(
                    "  stash pop --id {} --item {}   was {}",
                    journal.id,
                    opaque_item_id(journal, index),
                    etude_cli_support::shown(&journal.entries[index].from)
                );
            }
            use etude_core::json as j;
            etude_cli_support::envelope::detail(j::obj(&[
                ("stash_id", j::str(&journal.id)),
                ("matches", j::num(candidates.len())),
                (
                    "item_ids",
                    j::arr(
                        candidates
                            .iter()
                            .map(|&index| j::str(&opaque_item_id(journal, index))),
                    ),
                ),
            ]));
            Err(refuse(etude_cli_support::reason::Code::InvalidArguments))
        }
    }
}

fn opaque_item_id(journal: &etude_core::Journal, index: usize) -> String {
    // A stable, path-independent handle. The id is only a selector, not an
    // authentication token; journal access remains protected by its sealer.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in journal.id.bytes().chain((index as u64).to_le_bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    format!("item-{hash:016x}")
}

fn item_status(
    journal: &etude_core::Journal,
    index: usize,
) -> Result<(&'static str, bool), std::io::Error> {
    let entry = &journal.entries[index];
    if entry.state == etude_core::journal::EntryState::Reversed {
        return Ok(("restored", false));
    }
    if entry.state == etude_core::journal::EntryState::Purged {
        return Ok(("purged", false));
    }
    if entry.state == etude_core::journal::EntryState::PartlyPurged {
        return match std::fs::symlink_metadata(&entry.to) {
            Ok(_) => Ok(("partly_purged", true)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(("partly_purged", false))
            }
            Err(error) => Err(error),
        };
    }
    match std::fs::symlink_metadata(&entry.to) {
        Ok(_) => Ok(("held", true)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(("not_held", false)),
        Err(error) => Err(error),
    }
}

fn pop_one_item(
    journal: &mut etude_core::Journal,
    index: usize,
    item_id: &str,
    no_deadline: bool,
    sealer: &dyn etude_core::journal::Sealer,
) -> ExitCode {
    use etude_cli_support::counted;
    etude_cli_support::envelope::recovery_operation(&journal.id);
    let shown_item = etude_cli_support::shown_text(item_id);
    let whole_stash = format!("stash pop --id {}", journal.id);
    let inspect = format!("stash inspect --id {}", journal.id);
    if journal.entries[index].state == etude_core::journal::EntryState::Reversed {
        println!("That item is already restored.");
        etude_cli_support::progress::finish_without_work("stash pop", "pop", ExitCode::from(1));
        return ExitCode::from(1);
    }
    if journal.entries[index].state == etude_core::journal::EntryState::Purged {
        println!("That item was permanently deleted by stash gc and cannot be restored.");
        etude_cli_support::progress::finish_without_work("stash pop", "pop", ExitCode::from(1));
        return ExitCode::from(1);
    }

    let going_home = journal.entries[index]
        .from
        .parent()
        .map(etude_cli_support::shown)
        .unwrap_or_default();
    let mut progress = etude_cli_support::progress::Reporter::for_operation("stash pop", "pop");
    let mut report = match etude_core::apply::undo_entry_with_structured_progress(
        journal,
        index,
        sealer,
        |event| progress.update(event),
    ) {
        Ok(report) => report,
        Err(_) => {
            eprintln!(
                "stash: that item is not in this stash's undo record. Nothing was restored. See what it holds with: {inspect}"
            );
            return fail(etude_cli_support::reason::Code::OperationIncomplete);
        }
    };
    etude_cli_support::envelope::move_notices(&report.move_notices);
    let code = (|| {
        if report.unrecorded_moves > 1 {
            return refuse_missing_entries(journal, report.unrecorded_moves);
        }
        // Locked before it is published, as for a whole pop.
        let saved = journal.save_sealed_keeping(sealer, &mut report.record_hold);
        let remaining = match batches::held(journal) {
            Ok(value) => value,
            Err(error) => {
                eprintln!(
                    "stash: restored {}, but could not count what is still held: {}. See it with: {inspect}",
                    counted(report.restored, "item", "items"),
                    etude_cli_support::plain_journal_error(&error)
                );
                return fail(etude_cli_support::reason::Code::PermissionDenied);
            }
        };
        let mut details = vec![
            ("stash_id", etude_core::json::str(&journal.id)),
            ("item_id", etude_core::json::str(item_id)),
            ("restored", etude_core::json::num(report.restored)),
            ("remaining_held", etude_core::json::num(remaining)),
            (
                "skipped_changed",
                etude_core::json::num(report.skipped_changed.len()),
            ),
            (
                "skipped_occupied",
                etude_core::json::num(report.skipped_occupied.len()),
            ),
            (
                "skipped_missing",
                etude_core::json::num(report.skipped_missing.len()),
            ),
        ];
        if !report.skipped_unrecorded.is_empty() {
            details.push((
                "skipped_unrecorded",
                etude_core::json::num(report.skipped_unrecorded.len()),
            ));
        }
        if !report.reconciled.is_empty() {
            details.push(("reconciled", etude_core::json::num(report.reconciled.len())));
        }
        etude_cli_support::envelope::detail(etude_core::json::obj(&details));
        etude_cli_support::envelope::effect("items_restored", report.restored);
        etude_cli_support::envelope::effect("items_still_held", remaining);
        let skipped = !report.skipped_changed.is_empty()
            || !report.skipped_occupied.is_empty()
            || !report.skipped_missing.is_empty()
            || !report.skipped_unrecorded.is_empty();
        let completed = report.error.is_none()
            && !skipped
            && (report.restored > 0
                || !report.reconciled.is_empty()
                || !report.healed.is_empty()
                || journal.entries[index].state == etude_core::journal::EntryState::Held);
        if !completed {
            etude_cli_support::envelope::status("incomplete");
        }
        let fully_undone = journal_is_fully_undone(journal);
        let unresolved_count = journal
            .entries
            .iter()
            .enumerate()
            .filter(|(i, e)| {
                e.is_moved()
                    || e.state == etude_core::journal::EntryState::PartlyPurged
                    || (e.state == etude_core::journal::EntryState::Planned
                        && e.tag.is_none()
                        && journal
                            .metadata
                            .stopped_before
                            .is_none_or(|stopped| *i < stopped))
            })
            .count();
        let still_held = if remaining == 0 && !fully_undone && unresolved_count > 0 {
            format!(
                "0 items remain visible in holding, but {} still unresolved in the undo record (run `{whole_stash}` to check or settle).",
                counted(unresolved_count, "entry is", "entries are")
            )
        } else {
            format!(
                "{} held in this operation.",
                counted(remaining, "item remains", "items remain")
            )
        };
        if let Err(error) = saved {
            let cause = etude_cli_support::plain_journal_error(&error);
            if report.restored > 0 {
                eprintln!(
                    "stash: the item is back, but the undo record could not be updated: {cause}. The next `{whole_stash}` will see which items are already home and correct the record."
                );
            } else {
                eprintln!("stash: the undo record could not be updated: {cause}.");
            }
            return fail(etude_cli_support::reason::Code::JournalWriteFailed);
        }
        let this_item = format!("{whole_stash} --item {shown_item}");
        if let Some(error) = report.error {
            if matches!(
                error,
                etude_core::apply::ApplyError::DestinationDirectoryChanged(_)
            ) && matches!(place(journal), Place::Away)
            {
                eprintln!("{}", not_in_place_text(journal));
                return fail(apply_reason(&error));
            }
            print_restore_failure(&error, &going_home, journal);
            eprintln!("{still_held} Fix that, then run: {this_item}");
            return fail(apply_reason(&error));
        }
        if report.restored > 0 {
            println!(
                "Restored {}; {}",
                counted(report.restored, "item", "items"),
                still_held
            );
        } else if !report.reconciled.is_empty() {
            println!(
                "That item was already back in place; the undo record now says so. {still_held}"
            );
        } else if !report.healed.is_empty() {
            println!(
                "One file was reachable by two names and the extra name has been removed. {still_held}"
            );
        } else if completed {
            println!("That item stayed in place; the undo record now says so. {still_held}");
        } else {
            println!("Nothing was restored. {still_held}");
        }
        let holding = holding_shown(journal);
        let this_changed = !report.skipped_changed.is_empty();
        let other_unrecorded = !report.skipped_unrecorded.is_empty();
        let this_occupied = !report.skipped_occupied.is_empty();
        let this_missing = !report.skipped_missing.is_empty();
        if this_changed {
            println!(
                "  That item changed while stashed and was left alone. It is still held in {holding}."
            );
        }
        if other_unrecorded {
            let sole_self = report.skipped_unrecorded.len() == 1
                && report.skipped_unrecorded[0] == journal.entries[index].to;
            if sole_self {
                println!(
                    "  That item has an unrecorded move in {holding}, so this record could not be settled. See what is still held with: {inspect}"
                );
            } else {
                println!(
                    "  Another item in this stash has an unrecorded move in {holding}, so this record could not be settled. See what is still held with: {inspect}"
                );
            }
        }
        if this_occupied {
            println!(
                "  Its original place is taken by another file. It is still held in {holding}. Move the other file away, then run: {this_item}"
            );
        }
        if this_missing {
            println!(
                "  That item is not where stash left it ({holding}). If you moved that folder, move it back and run: {this_item}\n  If you deleted it, there is nothing to restore."
            );
        }
        let purged_count = journal
            .entries
            .iter()
            .filter(|e| e.state == etude_core::journal::EntryState::Purged)
            .count();
        if completed {
            if no_deadline {
                if fully_undone && purged_count == 0 && report.restored > 0 {
                    println!("This stash had no deadline, so it was restored.");
                } else if report.restored > 0 {
                    println!("This stash had no deadline, so that item was restored.");
                } else {
                    println!("This stash had no deadline, so its record was updated.");
                }
            }
            if fully_undone && purged_count > 0 {
                println!(
                    "  {} permanently deleted earlier by stash gc and cannot be restored.",
                    counted(purged_count, "item was", "items were")
                );
            }
            if fully_undone {
                selection::remove_empty_root(journal, sealer);
            }
            ExitCode::SUCCESS
        } else {
            refuse_preserving_status(etude_cli_support::reason::Code::OperationIncomplete)
        }
    })();
    progress.finish(code);
    code
}

/// One expired `--ttl` batch, and what purging it would delete.
struct Expired {
    journal: etude_core::Journal,
    holding: PathBuf,
    items: Vec<usize>,
}

/// Every intermediate directory was made and journalled by this stash.
fn gc_directory_matches(journal: &etude_core::Journal, path: &Path) -> bool {
    journal
        .created_directories
        .iter()
        .any(|made| made.path == path && dir_identity(path) == Some((made.device, made.inode)))
}

/// Recorded `(device, inode)` for `path` from this batch's journal.
/// Used instead of re-reading filesystem metadata so `gc_directory_matches` remains
/// the single symlink check enforced by mutation testing.
fn gc_recorded_dir_identity(journal: &etude_core::Journal, path: &Path) -> Option<(u64, u64)> {
    journal
        .created_directories
        .iter()
        .find(|dir| dir.path == path)
        .map(|dir| (dir.device, dir.inode))
        .or_else(|| {
            journal
                .validated_directories
                .iter()
                .find(|dir| dir.path == path)
                .map(|dir| (dir.device, dir.inode))
        })
}

fn path_dir_identity(path: &Path) -> Result<(u64, u64), &'static str> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta =
            std::fs::symlink_metadata(path).map_err(|_| "its holding folder cannot be checked")?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err("a holding folder is not a directory");
        }
        Ok((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err("its holding folder cannot be checked")
    }
}

/// Whether another live or unreadable journal depends on a held regular file/symlink
/// (by either its current held path/identity or its recorded original path/identity).
fn held_file_needed(
    held: &Path,
    origin: &Path,
    held_meta: &std::fs::Metadata,
    origin_inode: Option<u64>,
    same_device: bool,
    others: &etude_core::apply::OtherLiveJournals,
) -> bool {
    #[cfg(unix)]
    let (held_dev, held_ino) = {
        use std::os::unix::fs::MetadataExt;
        (Some(held_meta.dev()), Some(held_meta.ino()))
    };
    #[cfg(not(unix))]
    let (held_dev, held_ino) = {
        let _ = held_meta;
        (None, None)
    };
    let origin_dev = same_device.then_some(held_dev).flatten();
    let origin_ino = origin_inode
        .filter(|&ino| ino != 0)
        .or_else(|| same_device.then_some(held_ino).flatten());
    others.needs_file(held, held_dev, held_ino) || others.needs_file(origin, origin_dev, origin_ino)
}

/// Whether any descendant inside a held directory was added or modified after
/// the stash moved `root` into `holding`.
fn gc_held_dir_has_post_stash_changes(
    root: &Path,
    holding_mtime: Option<(i64, i64)>,
    journal_id: &str,
    same_device: bool,
) -> Result<bool, &'static str> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let root_meta =
            std::fs::symlink_metadata(root).map_err(|_| "a held folder cannot be checked")?;
        let holding_mtime = holding_mtime.ok_or("its holding folder cannot be checked")?;
        if !root_meta.is_dir() || root_meta.file_type().is_symlink() {
            return Ok(true);
        }
        let root_ctime = (root_meta.ctime(), root_meta.ctime_nsec());
        let mut cutoff = root_ctime.min(holding_mtime);
        if same_device
            && let Some(created_ns) = batches::creation(journal_id)
            && let Ok(secs) = i64::try_from(created_ns / 1_000_000_000)
        {
            let nsec = (created_ns % 1_000_000_000) as i64;
            cutoff = cutoff.min((secs, nsec));
        }
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let entries = std::fs::read_dir(&dir).map_err(|_| "a held folder cannot be checked")?;
            for entry in entries {
                let entry = entry.map_err(|_| "a held folder cannot be checked")?;
                let child = entry.path();
                let meta = std::fs::symlink_metadata(&child)
                    .map_err(|_| "a held folder cannot be checked")?;
                if (meta.ctime(), meta.ctime_nsec()) > cutoff {
                    return Ok(true);
                }
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    stack.push(child);
                }
            }
        }
        Ok(false)
    }
    #[cfg(not(unix))]
    {
        let _ = (root, holding_mtime, journal_id, same_device);
        Ok(false)
    }
}

/// Deep-scan a held directory without following symlinks to ensure no live or
/// unreadable undo record depends on any folder or file inside it and no nested
/// `.stash-*` holding folder lives inside it.
fn gc_scan_held_dir_tree(
    root: &Path,
    origin_root: &Path,
    same_device: bool,
    others: &etude_core::apply::OtherLiveJournals,
) -> Result<(), &'static str> {
    if others.has_unreadable() {
        return Err(
            "another undo record could not be opened, so gc cannot confirm this folder is unused",
        );
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let (dev, ino) = path_dir_identity(&dir)?;
        if others.needs(&dir, dev, ino) {
            return Err("another live undo record depends on a held folder");
        }
        let entries =
            std::fs::read_dir(&dir).map_err(|_| "its holding folder cannot be checked")?;
        for entry in entries {
            let entry = entry.map_err(|_| "its holding folder cannot be checked")?;
            let child = entry.path();
            let meta = std::fs::symlink_metadata(&child)
                .map_err(|_| "its holding folder cannot be checked")?;
            if meta.is_dir() && !meta.file_type().is_symlink() {
                if child
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(".stash-"))
                {
                    return Err("a held folder contains another stash");
                }
                stack.push(child);
            } else {
                let origin = child
                    .strip_prefix(root)
                    .map(|rel| origin_root.join(rel))
                    .unwrap_or_else(|_| child.clone());
                if held_file_needed(&child, &origin, &meta, None, same_device, others) {
                    return Err("another live undo record depends on a held item");
                }
            }
        }
    }
    Ok(())
}

/// Reject holding folders (or selection roots/slots/held trees) containing
/// unexpected items or depended upon by other live/unreadable undo records.
fn gc_holding_has_no_unexpected_entries(
    journal: &etude_core::Journal,
    holding: &Path,
    others: &etude_core::apply::OtherLiveJournals,
) -> Result<(), &'static str> {
    if others.has_unreadable() {
        return Err(
            "another undo record could not be opened, so gc cannot confirm this folder is unused",
        );
    }
    let start = if selection::is_selection_root(&journal.root) {
        journal.root.clone()
    } else {
        holding.to_path_buf()
    };
    let mut queue = vec![start];
    let mut held_dirs: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
    while let Some(dir) = queue.pop() {
        let (dev, ino) = gc_recorded_dir_identity(journal, &dir)
            .ok_or("its holding folder has no recorded identity")?;
        if others.needs(&dir, dev, ino) {
            return Err("another live undo record depends on its holding folder");
        }
        let entries =
            std::fs::read_dir(&dir).map_err(|_| "its holding folder cannot be checked")?;
        for entry in entries {
            let entry = entry.map_err(|_| "its holding folder cannot be checked")?;
            let child = entry.path();
            if let Some(record_entry) = journal
                .entries
                .iter()
                .find(|e| e.is_moved() && e.to == child)
            {
                let meta = std::fs::symlink_metadata(&child)
                    .map_err(|_| "its holding folder cannot be checked")?;
                let same_device = record_entry.method != etude_core::journal::Method::CopyUnlink;
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    held_dirs.push((child, record_entry.from.clone(), same_device));
                } else if held_file_needed(
                    &child,
                    &record_entry.from,
                    &meta,
                    (record_entry.inode != 0).then_some(record_entry.inode),
                    same_device,
                    others,
                ) {
                    return Err("another live undo record depends on a held item");
                }
                continue;
            }
            if gc_directory_matches(journal, &child) {
                queue.push(child);
                continue;
            }
            return Err("its holding folder contains unrecorded items");
        }
    }
    for (held_dir, origin_dir, same_device) in held_dirs {
        gc_scan_held_dir_tree(&held_dir, &origin_dir, same_device, others)?;
    }
    Ok(())
}

/// Why an expired batch cannot be purged safely, or what it would delete.
/// Every path must sit inside the batch's own `.stash-` holding folder,
/// directly under the stash's folder, with no link anywhere on the way.
#[cfg(test)]
fn gc_plan(
    journal: etude_core::Journal,
    sealer: &dyn etude_core::journal::Sealer,
) -> Result<Expired, &'static str> {
    gc_plan_as(journal, sealer, "directory_enumeration")
}

fn gc_plan_as(
    journal: etude_core::Journal,
    sealer: &dyn etude_core::journal::Sealer,
    category: &'static str,
) -> Result<Expired, &'static str> {
    if journal.progress_tail_damaged
        || journal
            .entries
            .iter()
            .any(|e| e.state == etude_core::journal::EntryState::PartlyPurged)
        || etude_core::apply::unrecorded_moves(&journal) > 0
        || etude_core::apply::has_unreadable_destination(&journal)
        || etude_core::apply::has_interrupted_stage(&journal)
        || etude_core::apply::open_entry_to_settle(&journal)
        || etude_core::apply::has_missing_open_move(&journal)
    {
        if journal
            .entries
            .iter()
            .any(|e| e.state == etude_core::journal::EntryState::PartlyPurged)
        {
            return Err(
                "an item was partly deleted by an earlier gc; inspect or resolve it before purging",
            );
        }
        return Err("its undo record is damaged; restore it with stash pop first");
    }
    let holding = batches::holding(&journal).map_err(|_| "its holding folder is not on record")?;
    if !gc_directory_matches(&journal, &holding)
        || (selection::is_selection_root(&journal.root)
            && root_identity_matches(&journal, &journal.root) != Some(true))
    {
        return Err("its holding folder is missing, replaced, or has no recorded identity");
    }
    let real_root = journal
        .root
        .canonicalize()
        .map_err(|_| "its folder cannot be found")?;
    let real_holding = holding
        .canonicalize()
        .map_err(|_| "its holding folder cannot be resolved")?;
    if real_holding.parent() != Some(real_root.as_path())
        || !real_holding
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(".stash-"))
    {
        return Err("its holding folder is not where stash made it");
    }
    let mut items = Vec::new();
    for (index, entry) in journal
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.is_moved())
    {
        let inside = entry
            .to
            .strip_prefix(&holding)
            .map_err(|_| "an item is recorded outside its holding folder")?;
        if inside.as_os_str().is_empty()
            || inside
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err("an item is recorded outside its holding folder");
        }
        if !entry
            .to
            .ancestors()
            .skip(1)
            .take_while(|p| p.starts_with(&holding))
            .all(|p| gc_directory_matches(&journal, p))
        {
            return Err("a folder on the way to an item was replaced");
        }
        match std::fs::symlink_metadata(&entry.to) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(
                    "a held item is missing from its holding folder; restore or resolve it with stash pop first",
                );
            }
            Err(_) => return Err("an item cannot be checked"),
            Ok(_) => {}
        }
        let parent = entry
            .to
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            .ok_or("an item cannot be checked")?;
        if !parent.starts_with(&real_holding) {
            return Err("a folder on the way to an item is a link");
        }
        items.push(index);
    }
    if items.is_empty() {
        return Err("no held items remain to delete");
    }
    let others = etude_core::apply::OtherLiveJournals::load_excluding_as(
        &journal.tool,
        &journal.id,
        sealer,
        category,
    );
    gc_holding_has_no_unexpected_entries(&journal, &holding, &others)?;
    Ok(Expired {
        journal,
        holding,
        items,
    })
}

struct PurgeItemError {
    may_have_removed_entries: bool,
    error: std::io::Error,
}

#[cfg(target_os = "macos")]
fn check_immutable_flags(path: &Path, meta: &std::fs::Metadata) -> Result<(), &'static str> {
    let _ = path;
    use std::os::macos::fs::MetadataExt;
    const UF_IMMUTABLE: u32 = 0x2;
    const UF_APPEND: u32 = 0x4;
    const SF_IMMUTABLE: u32 = 0x20000;
    const SF_APPEND: u32 = 0x40000;
    if meta.st_flags() & (UF_IMMUTABLE | UF_APPEND | SF_IMMUTABLE | SF_APPEND) != 0 {
        return Err("a held item is immutable or append-only");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn check_immutable_flags(path: &Path, meta: &std::fs::Metadata) -> Result<(), &'static str> {
    let _ = meta;
    match etude_core::linux_iflags::check_lock_at(path) {
        Ok(
            etude_core::linux_iflags::LockState::Unlocked
            | etude_core::linux_iflags::LockState::NotInspectable,
        ) => Ok(()),
        Ok(etude_core::linux_iflags::LockState::Locked(_)) => {
            Err("a held item is immutable or append-only")
        }
        Ok(etude_core::linux_iflags::LockState::Unknown) | Err(_) => {
            Err("a held item lock flags cannot be verified")
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn check_immutable_flags(path: &Path, meta: &std::fs::Metadata) -> Result<(), &'static str> {
    let _ = (path, meta);
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_acl_denies(path: &Path, perm: i32) -> Result<bool, &'static str> {
    use std::os::unix::ffi::OsStrExt;
    const ACL_TYPE_EXTENDED: i32 = 0x0000_0100;
    const ACL_EXTENDED_DENY: i32 = 2;
    const ACL_FIRST_ENTRY: i32 = 0;
    const ACL_NEXT_ENTRY: i32 = -1;
    const ENOENT: i32 = 2;
    const ENOTSUP: i32 = 45;
    const EOPNOTSUPP: i32 = 102;

    unsafe extern "C" {
        fn acl_get_link_np(path_p: *const std::ffi::c_char, kind: i32) -> *mut std::ffi::c_void;
        fn acl_get_entry(
            acl: *mut std::ffi::c_void,
            entry_id: i32,
            entry_p: *mut *mut std::ffi::c_void,
        ) -> i32;
        fn acl_get_tag_type(entry_d: *mut std::ffi::c_void, tag_type_p: *mut i32) -> i32;
        fn acl_get_permset(
            entry_d: *mut std::ffi::c_void,
            permset_p: *mut *mut std::ffi::c_void,
        ) -> i32;
        fn acl_get_perm_np(permset_d: *mut std::ffi::c_void, perm: i32) -> i32;
        fn acl_free(obj_p: *mut std::ffi::c_void) -> i32;
    }

    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return Err("a held path cannot be checked");
    };
    // SAFETY: `c_path` is a NUL-terminated path and `ACL_TYPE_EXTENDED` is queried without following links.
    let acl = unsafe { acl_get_link_np(c_path.as_ptr(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        return match std::io::Error::last_os_error().raw_os_error() {
            Some(ENOENT | ENOTSUP | EOPNOTSUPP) => Ok(false),
            _ => Err("ACL cannot be checked"),
        };
    }
    let mut denied = false;
    let mut entry_id = ACL_FIRST_ENTRY;
    let mut entry = std::ptr::null_mut();
    // SAFETY: `acl` is a non-null `acl_t` returned by `acl_get_link_np` and freed before returning.
    while unsafe { acl_get_entry(acl, entry_id, &mut entry) } == 0 {
        entry_id = ACL_NEXT_ENTRY;
        let mut tag = 0i32;
        let mut permset = std::ptr::null_mut();
        if unsafe { acl_get_tag_type(entry, &mut tag) } == 0
            && tag == ACL_EXTENDED_DENY
            && unsafe { acl_get_permset(entry, &mut permset) } == 0
            && unsafe { acl_get_perm_np(permset, perm) } == 1
        {
            denied = true;
            break;
        }
    }
    // SAFETY: `acl` was returned non-null by `acl_get_link_np`.
    unsafe {
        acl_free(acl);
    }
    Ok(denied)
}

#[cfg(unix)]
fn effective_uid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    unsafe { geteuid() }
}

/// Check whether the invoking effective user can write and search directory `path`
/// (catches non-owner `0755` directories, group restrictions, POSIX/macOS ACLs, and
/// read-only mounts, while keeping `0555` refused even when tests run as root).
#[cfg(unix)]
fn dir_is_writable_and_searchable(path: &Path, meta: &std::fs::Metadata) -> bool {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    const W_OK: i32 = 2;
    const X_OK: i32 = 1;
    #[cfg(target_os = "macos")]
    const AT_FDCWD: i32 = -2;
    #[cfg(target_os = "macos")]
    const AT_EACCESS: i32 = 0x0010;
    #[cfg(target_os = "linux")]
    const AT_FDCWD: i32 = -100;
    #[cfg(target_os = "linux")]
    const AT_EACCESS: i32 = 0x200;

    if !meta.is_dir() || meta.file_type().is_symlink() {
        return false;
    }
    if effective_uid() == 0 && meta.mode() & 0o200 == 0 {
        return false;
    }
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        unsafe extern "C" {
            fn faccessat(dirfd: i32, path: *const std::ffi::c_char, mode: i32, flags: i32) -> i32;
        }
        // SAFETY: `c_path` is NUL-terminated and `meta` already proved `path` is not a symlink.
        unsafe { faccessat(AT_FDCWD, c_path.as_ptr(), W_OK | X_OK, AT_EACCESS) == 0 }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        meta.mode() & 0o200 != 0
    }
}

#[cfg(unix)]
fn sticky_bit_blocks_unlink(
    parent_meta: &std::fs::Metadata,
    child_meta: &std::fs::Metadata,
) -> bool {
    use std::os::unix::fs::MetadataExt;
    if parent_meta.mode() & 0o1000 == 0 {
        return false;
    }
    let euid = effective_uid();
    euid != 0 && euid != parent_meta.uid() && euid != child_meta.uid()
}

/// Refuse held files or directories that cannot be removed (for example a
/// read-only or unowned holding/slot parent directory, a pre-existing non-empty
/// unwritable directory, sticky-bit restrictions, macOS deny-delete ACLs, or
/// immutable/append-only flags), so `--dry-run` and `stash gc` behave
/// consistently without partial deletions.
fn gc_held_item_is_removable(path: &Path, holding: &Path) -> Result<(), &'static str> {
    #[cfg(unix)]
    {
        #[cfg(target_os = "macos")]
        const ACL_DELETE: i32 = 1 << 4;
        #[cfg(target_os = "macos")]
        const ACL_DELETE_CHILD: i32 = 1 << 6;

        let root_meta =
            std::fs::symlink_metadata(path).map_err(|_| "a held item cannot be checked")?;
        let mut child_meta = root_meta.clone();
        for ancestor in path
            .ancestors()
            .skip(1)
            .take_while(|p| p.starts_with(holding))
        {
            let anc_meta = std::fs::symlink_metadata(ancestor)
                .map_err(|_| "its holding folder cannot be checked")?;
            if !dir_is_writable_and_searchable(ancestor, &anc_meta) {
                return Err("its holding folder is read-only");
            }
            if sticky_bit_blocks_unlink(&anc_meta, &child_meta) {
                return Err("its holding folder restricts deletion via sticky bit");
            }
            check_immutable_flags(ancestor, &anc_meta).map_err(|msg| {
                if msg.contains("verified") {
                    "its holding folder lock flags cannot be verified"
                } else {
                    "its holding folder is immutable or append-only"
                }
            })?;
            #[cfg(target_os = "macos")]
            if macos_acl_denies(ancestor, ACL_DELETE_CHILD)? {
                return Err("its holding folder denies deletion via ACL");
            }
            child_meta = anc_meta;
        }
        check_immutable_flags(path, &root_meta)?;
        #[cfg(target_os = "macos")]
        if macos_acl_denies(path, ACL_DELETE)? {
            return Err("a held item denies deletion via ACL");
        }
        if root_meta.is_dir() && !root_meta.file_type().is_symlink() {
            let mut stack = vec![(path.to_path_buf(), root_meta)];
            while let Some((dir, dir_meta)) = stack.pop() {
                let entries =
                    std::fs::read_dir(&dir).map_err(|_| "a held folder cannot be checked")?;
                let mut has_children = false;
                for entry in entries {
                    has_children = true;
                    let entry = entry.map_err(|_| "a held folder cannot be checked")?;
                    let child = entry.path();
                    let child_meta = std::fs::symlink_metadata(&child)
                        .map_err(|_| "a held folder cannot be checked")?;
                    if sticky_bit_blocks_unlink(&dir_meta, &child_meta) {
                        return Err("a held folder restricts deletion via sticky bit");
                    }
                    check_immutable_flags(&child, &child_meta)?;
                    #[cfg(target_os = "macos")]
                    if macos_acl_denies(&child, ACL_DELETE)? {
                        return Err("a held item denies deletion via ACL");
                    }
                    if child_meta.is_dir() && !child_meta.file_type().is_symlink() {
                        stack.push((child, child_meta));
                    }
                }
                if has_children && !dir_is_writable_and_searchable(&dir, &dir_meta) {
                    return Err("a held folder contains a read-only directory");
                }
                #[cfg(target_os = "macos")]
                if has_children && macos_acl_denies(&dir, ACL_DELETE_CHILD)? {
                    return Err("a held folder denies child deletion via ACL");
                }
            }
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (path, holding);
        Ok(())
    }
}

/// Delete one held item without following links: a link or file is
/// unlinked, a folder removed with fd-anchored `std::fs::remove_dir_all`,
/// which can fail after removing some entries.
fn purge_item(path: &Path) -> Result<(), PurgeItemError> {
    let metadata = std::fs::symlink_metadata(path).map_err(|error| PurgeItemError {
        may_have_removed_entries: false,
        error,
    })?;
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        std::fs::remove_dir_all(path).map_err(|error| PurgeItemError {
            // A concurrent addition can hide a removal from a post-error
            // count. Keep the write-ahead marker whenever removal is uncertain.
            may_have_removed_entries: true,
            error,
        })
    } else {
        std::fs::remove_file(path).map_err(|error| PurgeItemError {
            may_have_removed_entries: false,
            error,
        })
    }
}

#[derive(Default)]
struct Purge {
    items: usize,
    bytes: u64,
    bytes_incomplete: bool,
    complete: bool,
    partial_items: usize,
    cleanup_failed: bool,
    changed: Vec<usize>,
}

/// Delete what one planned batch holds, then its empty holding folder and its
/// record. Returns the items deleted, their bytes, and whether all of it went.
/// The one place a stash's payload is deleted: `stash gc` and the purge that
/// ends a stash both come through here, after [`gc_plan_as`] accepted the batch.
#[cfg(test)]
fn purge_plan(
    plan: &mut Expired,
    dry_run: bool,
    sealer: &dyn etude_core::journal::Sealer,
) -> Purge {
    purge_plan_as(plan, dry_run, sealer, "directory_enumeration")
}

fn purge_plan_as(
    plan: &mut Expired,
    dry_run: bool,
    sealer: &dyn etude_core::journal::Sealer,
    category: &'static str,
) -> Purge {
    let mut result = Purge {
        complete: true,
        ..Purge::default()
    };
    if !gc_directory_matches(&plan.journal, &plan.holding)
        || (selection::is_selection_root(&plan.journal.root)
            && root_identity_matches(&plan.journal, &plan.journal.root) != Some(true))
    {
        result.complete = false;
        eprintln!(
            "stash: {} cannot be purged: its holding folder is missing, replaced, or has no recorded identity. Kept its undo record.",
            plan.journal.id
        );
        return result;
    }
    let _record_hold = {
        let hold = match try_hold_record_for_gc(&plan.journal) {
            Ok(hold) => hold,
            Err(why) => {
                result.complete = false;
                eprintln!(
                    "stash: {} cannot be purged: {why}. Kept its undo record.",
                    plan.journal.id
                );
                return result;
            }
        };
        let fresh = match etude_core::Journal::load_sealed_exact("stash", &plan.journal.id, sealer)
        {
            Ok(fresh) => fresh,
            Err(error) => {
                result.complete = false;
                eprintln!(
                    "stash: {} cannot be purged: its undo record could not be reopened: {}. Kept its undo record.",
                    plan.journal.id,
                    etude_cli_support::plain_journal_error(&error)
                );
                return result;
            }
        };
        let unchanged_items = !fresh.progress_tail_damaged
            && plan.items.iter().all(|&index| {
                fresh
                    .entries
                    .get(index)
                    .is_some_and(etude_core::journal::Entry::is_moved)
            });
        if !unchanged_items {
            result.complete = false;
            eprintln!(
                "stash: {} cannot be purged: its undo record changed while gc was preparing. Kept its undo record.",
                plan.journal.id
            );
            return result;
        }
        plan.journal = fresh;
        hold
    };
    let others = etude_core::apply::OtherLiveJournals::load_excluding_as(
        &plan.journal.tool,
        &plan.journal.id,
        sealer,
        category,
    );
    if let Err(why) = gc_holding_has_no_unexpected_entries(&plan.journal, &plan.holding, &others) {
        result.complete = false;
        eprintln!(
            "stash: {} cannot be purged: {why}. Kept its undo record.",
            plan.journal.id
        );
        return result;
    }
    #[cfg(unix)]
    let holding_mtime_before = {
        use std::os::unix::fs::MetadataExt;
        std::fs::symlink_metadata(&plan.holding)
            .ok()
            .map(|meta| (meta.mtime(), meta.mtime_nsec()))
    };
    #[cfg(not(unix))]
    let holding_mtime_before: Option<(i64, i64)> = None;
    let items = plan.items.clone();
    for index in items {
        let entry = &plan.journal.entries[index];
        let item = &entry.to;
        if !item
            .ancestors()
            .skip(1)
            .take_while(|p| p.starts_with(&plan.holding))
            .all(|p| gc_directory_matches(&plan.journal, p))
        {
            result.complete = false;
            break;
        }
        let Ok(meta) = std::fs::symlink_metadata(item) else {
            eprintln!(
                "stash: could not read {}. Kept its undo record.",
                etude_cli_support::shown(item)
            );
            result.complete = false;
            continue;
        };
        let fresh_others = etude_core::apply::OtherLiveJournals::load_excluding_as(
            &plan.journal.tool,
            &plan.journal.id,
            sealer,
            category,
        );
        let same_device = entry.method != etude_core::journal::Method::CopyUnlink;
        if meta.is_dir() && !meta.file_type().is_symlink() {
            if let Err(why) = gc_scan_held_dir_tree(item, &entry.from, same_device, &fresh_others) {
                eprintln!(
                    "stash: {} cannot be purged: {why}. Kept its undo record.",
                    plan.journal.id
                );
                result.complete = false;
                continue;
            }
        } else if held_file_needed(
            item,
            &entry.from,
            &meta,
            (entry.inode != 0).then_some(entry.inode),
            same_device,
            &fresh_others,
        ) {
            eprintln!(
                "stash: {} cannot be purged: another live undo record depends on a held item. Kept its undo record.",
                plan.journal.id
            );
            result.complete = false;
            continue;
        }
        let Ok(usage) = batches::tree_usage(item) else {
            eprintln!(
                "stash: could not read {}. Kept its undo record.",
                etude_cli_support::shown(item)
            );
            result.complete = false;
            continue;
        };
        let mark_changed_item = |result: &mut Purge| {
            result.changed.push(index);
            eprintln!(
                "stash: {} changed or cannot be verified. Kept the item and its undo record.",
                etude_cli_support::shown(item)
            );
            result.complete = false;
        };
        if meta.is_dir()
            && !meta.file_type().is_symlink()
            && gc_held_dir_has_post_stash_changes(
                item,
                holding_mtime_before,
                &plan.journal.id,
                same_device,
            )
            .unwrap_or(true)
        {
            mark_changed_item(&mut result);
            continue;
        }
        if let Err(why) = gc_held_item_is_removable(item, &plan.holding) {
            eprintln!(
                "stash: {} cannot be purged: {why}. Kept the item and its undo record.",
                plan.journal.id
            );
            result.complete = false;
            continue;
        }
        if !etude_core::apply::held_item_matches(entry).unwrap_or(false) {
            mark_changed_item(&mut result);
            continue;
        }
        let item_path = entry.to.clone();
        let item = item_path.as_path();
        // Write-ahead: persist `PartlyPurged` before deleting so a failed
        // journal append (RLIMIT_FSIZE, ENOSPC, I/O error) aborts before any
        // file is removed, and a partial removal or crash can never leave a
        // damaged directory marked `Moved` for `stash pop` to certify restored.
        if !dry_run {
            if let Err(jerr) = plan
                .journal
                .record_partly_purged(index, sealer)
                .and_then(|()| plan.journal.sync_progress())
            {
                result.complete = false;
                eprintln!(
                    "stash: could not update the undo record of {} before deleting an item: {}. Kept the item and its undo record.",
                    plan.journal.id,
                    etude_cli_support::plain_journal_error(&jerr)
                );
                break;
            }
            plan.journal.entries[index].state = etude_core::journal::EntryState::PartlyPurged;
        }
        let deletion = if dry_run { Ok(()) } else { purge_item(item) };
        match deletion {
            Ok(()) => {
                result.items += 1;
                if !usage.complete {
                    result.bytes_incomplete = true;
                }
                result.bytes = result.bytes.saturating_add(usage.bytes);
                if !dry_run {
                    match plan.journal.record_purged(index, sealer) {
                        Ok(()) => {
                            plan.journal.entries[index].state =
                                etude_core::journal::EntryState::Purged;
                        }
                        Err(error) => {
                            result.complete = false;
                            eprintln!(
                                "stash: deleted an item of {}, but could not update its undo record: {}.",
                                plan.journal.id,
                                etude_cli_support::plain_journal_error(&error)
                            );
                            break;
                        }
                    }
                }
            }
            Err(PurgeItemError {
                may_have_removed_entries,
                error,
            }) => {
                result.complete = false;
                if may_have_removed_entries {
                    result.partial_items += 1;
                    match batches::tree_usage(item) {
                        Ok(after) if usage.complete && after.complete => {
                            result.bytes = result
                                .bytes
                                .saturating_add(usage.bytes.saturating_sub(after.bytes));
                        }
                        _ => {
                            result.bytes_incomplete = true;
                        }
                    }
                    eprintln!(
                        "stash: deletion of an item of {} may be partial: {}. Kept its undo record.",
                        plan.journal.id,
                        etude_cli_support::plain_io_error(&error)
                    );
                } else {
                    eprintln!(
                        "stash: could not delete an item of {}: {}.",
                        plan.journal.id,
                        etude_cli_support::plain_io_error(&error)
                    );
                    if !dry_run {
                        match plan
                            .journal
                            .record_purge_reverted(index, sealer)
                            .and_then(|()| plan.journal.sync_progress())
                        {
                            Ok(()) => {
                                plan.journal.entries[index].state =
                                    etude_core::journal::EntryState::Moved;
                            }
                            Err(jerr) => {
                                eprintln!(
                                    "stash: could not revert pending purge state for {}: {}.",
                                    plan.journal.id,
                                    etude_cli_support::plain_journal_error(&jerr)
                                );
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
    let all_items_purged = result.complete;
    result.complete &= gc_directory_matches(&plan.journal, &plan.holding);
    if selection::is_selection_root(&plan.journal.root) {
        result.complete &= root_identity_matches(&plan.journal, &plan.journal.root) == Some(true);
    }
    if result.complete && !dry_run {
        let removed_holding = if selection::is_selection_root(&plan.journal.root) {
            selection::remove_empty_root_after_purge(&plan.journal, sealer, category);
            match (
                std::fs::symlink_metadata(&plan.holding),
                std::fs::symlink_metadata(&plan.journal.root),
            ) {
                (Err(holding_err), Err(root_err))
                    if holding_err.kind() == std::io::ErrorKind::NotFound
                        && root_err.kind() == std::io::ErrorKind::NotFound =>
                {
                    Ok(())
                }
                (Err(error), _) | (_, Err(error))
                    if error.kind() != std::io::ErrorKind::NotFound =>
                {
                    Err(error)
                }
                _ => Err(std::io::Error::other("holding folder could not be removed")),
            }
        } else {
            let holding_needed = gc_recorded_dir_identity(&plan.journal, &plan.holding)
                .is_some_and(|(dev, ino)| {
                    etude_core::apply::directory_needed_by_other_journals(
                        &plan.journal.tool,
                        &plan.journal.id,
                        &plan.holding,
                        dev,
                        ino,
                        sealer,
                        category,
                    )
                });
            if holding_needed {
                Err(std::io::Error::other(
                    "another live or unreadable undo record depends on its holding folder",
                ))
            } else {
                match std::fs::remove_dir(&plan.holding) {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(error) => Err(error),
                }
            }
        };
        if let Err(error) = removed_holding {
            result.complete = false;
            eprintln!(
                "stash: could not remove the holding folder of {}: {}. Kept its undo record.",
                plan.journal.id,
                etude_cli_support::plain_io_error(&error)
            );
        } else if let Err(error) = plan.journal.forget() {
            result.complete = false;
            eprintln!(
                "stash: deleted what {} held, but could not remove its undo record: {}.",
                plan.journal.id,
                etude_cli_support::plain_journal_error(&error)
            );
        }
    }
    if all_items_purged && !result.complete {
        result.cleanup_failed = true;
    }
    if !dry_run
        && !result.complete
        && (result.items > 0 || result.partial_items > 0)
        && let Err(error) = plan.journal.sync_progress()
    {
        eprintln!(
            "stash: could not flush purged progress for {}: {}.",
            plan.journal.id,
            etude_cli_support::plain_journal_error(&error)
        );
    }
    result
}

/// What the purge at the end of a stash did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct LazyPurge {
    batches: usize,
    items: usize,
    freed_bytes: u64,
    bytes_incomplete: bool,
    /// Expired batches not completely purged: unsafe to purge, partly deleted, or cleanup failed.
    skipped: usize,
    /// Expired batches from which at least one item was deleted (complete or partial).
    touched_batches: usize,
    /// Expired batches from which some items were deleted and some were kept.
    partial_batches: usize,
    /// Expired batches where every item was deleted, then folder/record cleanup failed.
    cleanup_failed_batches: usize,
    /// Expired batches from which zero items were deleted.
    untouched_skipped: usize,
}

/// Purge expired `--ttl` batches, as `stash gc` would, without being asked.
///
/// The same selection (`batches::expired`: a batch with no `--ttl` never
/// qualifies), the same containment checks (`gc_plan`) and the same deletion
/// (`purge_plan`) as `stash gc`. `keep` is the batch this run just made, which
/// is never purged by the run that made it, whatever its `--ttl`. A key is
/// never created for this: with no key there is nothing it could read.
fn purge_expired_lazily(keep: Option<&str>) -> Option<LazyPurge> {
    let key = etude_keep::key_if_present().ok().flatten()?;
    let sealer = KeychainSeal { key };
    // Its own receipt category: this lists the journal store, never a folder
    // of the person's, and `stash select` promises it scans none of those.
    let (live, _unreadable) = batches::survey_as(&sealer, "journal_store_enumeration").ok()?;
    let now = now_secs();
    let mut expired: Vec<_> = live
        .into_iter()
        .filter(|journal| batches::expired(journal, now))
        .filter(|journal| keep != Some(journal.id.as_str()))
        .collect();
    expired.sort_by(|a, b| a.id.cmp(&b.id));
    let mut done = LazyPurge::default();
    for journal in expired {
        let Ok(mut plan) = gc_plan_as(journal, &sealer, "journal_store_enumeration") else {
            done.skipped += 1;
            done.untouched_skipped += 1;
            continue;
        };
        let result = purge_plan_as(&mut plan, false, &sealer, "journal_store_enumeration");
        done.items += result.items;
        done.freed_bytes = done.freed_bytes.saturating_add(result.bytes);
        done.bytes_incomplete |= result.bytes_incomplete;
        if result.complete {
            done.batches += 1;
            done.touched_batches += 1;
        } else {
            done.skipped += 1;
            if result.cleanup_failed {
                done.touched_batches += 1;
                done.cleanup_failed_batches += 1;
            } else if result.items > 0 || result.partial_items > 0 {
                done.touched_batches += 1;
                done.partial_batches += 1;
            } else {
                done.untouched_skipped += 1;
            }
        }
    }
    Some(done)
}

fn purged_expired_json(ran: bool, purged: LazyPurge) -> String {
    use etude_core::json as j;
    let mut fields = vec![
        ("ran", j::bool(ran)),
        ("batches", j::num(purged.batches)),
        ("items", j::num(purged.items)),
        ("freed_bytes", j::num(purged.freed_bytes)),
        ("skipped", j::num(purged.skipped)),
    ];
    if purged.partial_batches > 0 {
        fields.push(("partial_batches", j::num(purged.partial_batches)));
    }
    if purged.bytes_incomplete {
        fields.push(("freed_bytes_complete", j::bool(false)));
    }
    j::obj(&fields)
}

#[allow(clippy::too_many_arguments)]
fn gc_batch_json(
    id: &str,
    deleted: usize,
    bytes: u64,
    bytes_incomplete: bool,
    expires_at: Option<u64>,
    reason: String,
    complete: bool,
    partial_items: usize,
    changed: Vec<usize>,
) -> String {
    use etude_core::json as j;
    let mut fields = vec![
        ("id", j::str(id)),
        ("items", j::num(deleted)),
        ("bytes", j::num(bytes)),
        (
            "expires_at",
            expires_at.map(j::num).unwrap_or_else(|| "null".into()),
        ),
        ("reason", reason),
        ("complete", j::bool(complete)),
        ("partial_delete", j::bool(partial_items > 0)),
        ("changed_items", j::arr(changed.into_iter().map(j::num))),
    ];
    if partial_items > 0 {
        fields.push(("partial_items", j::num(partial_items)));
    }
    if bytes_incomplete {
        fields.push(("bytes_complete", j::bool(false)));
    }
    j::obj(&fields)
}

#[allow(clippy::too_many_arguments)]
fn gc_summary_json(
    dry_run: bool,
    purged_batches: usize,
    partial_batches: usize,
    purged_items: usize,
    freed: u64,
    bytes_incomplete: bool,
    rows: Vec<String>,
    skipped: &[(String, &str)],
    unreadable_ids: &[String],
) -> String {
    use etude_core::json as j;
    let mut fields = vec![
        ("dry_run", j::bool(dry_run)),
        ("purged_batches", j::num(purged_batches)),
        ("partial_batches", j::num(partial_batches)),
        ("purged_items", j::num(purged_items)),
        ("freed_bytes", j::num(freed)),
        ("batches", j::arr(rows)),
        (
            "skipped",
            j::arr(
                skipped
                    .iter()
                    .map(|(id, why)| j::obj(&[("id", j::str(id)), ("why", j::str(why))])),
            ),
        ),
        (
            "unreadable",
            j::arr(unreadable_ids.iter().map(|id| j::str(id))),
        ),
    ];
    if bytes_incomplete {
        fields.push(("freed_bytes_complete", j::bool(false)));
    }
    j::obj(&fields)
}

/// The end of every stash and `stash select` that moved something: purge what
/// expired `--ttl` batches hold, unless `--no-gc`, and say so in the result.
/// Not after a refusal, an export, or `--no-journal` (which touches no record).
fn after_stash(args: &ParsedArgs, code: ExitCode) -> ExitCode {
    if code != ExitCode::SUCCESS || args.has("--export-plan") || args.has("--no-journal") {
        return code;
    }
    // Help, version and the like end here too: they recorded no stash.
    let Some(made) = etude_cli_support::envelope::recovery_id() else {
        return code;
    };
    let ran = !args.has("--no-gc");
    let purged = if ran {
        purge_expired_lazily(Some(&made)).unwrap_or_default()
    } else {
        LazyPurge::default()
    };
    etude_cli_support::envelope::detail_field("purged_expired", purged_expired_json(ran, purged));
    if purged.items + purged.batches > 0 {
        etude_cli_support::envelope::effect("batches_purged", purged.batches);
        etude_cli_support::envelope::effect("items_deleted", purged.items);
        let batch_count = purged.touched_batches.max(purged.batches);
        let freed_label = if purged.bytes_incomplete {
            format!("at least {}", human_bytes(purged.freed_bytes))
        } else {
            human_bytes(purged.freed_bytes)
        };
        eprintln!(
            "stash: also deleted {} ({freed_label}) from {} whose --ttl had passed. This cannot be undone. --no-gc skips this.",
            etude_cli_support::counted(purged.items, "item", "items"),
            etude_cli_support::counted(batch_count, "expired stash", "expired stashes"),
        );
    }
    let mut clauses = Vec::new();
    if purged.partial_batches > 0 {
        clauses.push(format!(
            "{} only partly purged (remaining items kept)",
            etude_cli_support::counted(
                purged.partial_batches,
                "expired stash was",
                "expired stashes were"
            )
        ));
    }
    if purged.cleanup_failed_batches > 0 {
        clauses.push(format!(
            "{} had all items deleted, but folder or undo record cleanup failed",
            etude_cli_support::counted(
                purged.cleanup_failed_batches,
                "expired stash",
                "expired stashes"
            )
        ));
    }
    if purged.untouched_skipped > 0 {
        clauses.push(format!(
            "{} left alone",
            etude_cli_support::counted(
                purged.untouched_skipped,
                "expired stash was",
                "expired stashes were"
            )
        ));
    }
    if !clauses.is_empty() {
        eprintln!("stash: {}; `stash gc` says why.", clauses.join(" and "));
    }
    code
}

/// `stash gc [--dry-run]`: delete what expired `--ttl` batches hold.
///
/// Lazy and explicit: nothing runs in the background, and only batches the
/// person stashed with `--ttl` can ever expire. `--dry-run` reads and reports.
fn cmd_gc(args: &ParsedArgs) -> ExitCode {
    if let Some(word) = args.positionals.first() {
        eprintln!(
            "stash: gc takes no folder, and `{}` is one. It looks at every stash this machine's records know.",
            etude_cli_support::shown_text(word)
        );
        return refuse(etude_cli_support::reason::Code::InvalidArguments);
    }
    let dry_run = args.has("--dry-run");
    if dry_run {
        etude_cli_support::envelope::no_undo_needed();
    }
    let Some(sl) = sealer(false) else {
        return refuse(etude_cli_support::reason::Code::JournalKeyUnavailable);
    };
    let (live, unreadable) = match batches::survey(&sl) {
        Ok(value) => value,
        Err(error) => {
            eprintln!(
                "{}",
                etude_cli_support::problems::record_folder_problem("stash", &error)
            );
            return fail(journal_reason(&error));
        }
    };
    let now = now_secs();
    let mut expired: Vec<_> = live
        .into_iter()
        .filter(|journal| batches::expired(journal, now))
        .collect();
    expired.sort_by(|a, b| a.id.cmp(&b.id));
    let mut planned = Vec::new();
    let mut skipped = Vec::new();
    for journal in expired {
        let id = journal.id.clone();
        match gc_plan_as(journal, &sl, "directory_enumeration") {
            Ok(plan) => planned.push(plan),
            Err(why) => skipped.push((id, why)),
        }
    }
    let unreadable_ids: Vec<String> = unreadable.iter().map(|record| record.id.clone()).collect();
    if !unreadable_ids.is_empty() {
        eprintln!(
            "stash: {} could not be opened, so gc cannot tell whether {} expired. It was left alone.",
            etude_cli_support::counted(unreadable_ids.len(), "undo record", "undo records"),
            if unreadable_ids.len() == 1 {
                "it"
            } else {
                "they"
            }
        );
    }
    for (id, why) in &skipped {
        eprintln!("stash: {id} has expired, but gc left it alone: {why}.");
    }

    let mut purged_batches = 0usize;
    let mut touched_batches = 0usize;
    let mut partial_batches = 0usize;
    let mut cleanup_failed_batches = 0usize;
    let mut purged_items = 0usize;
    let mut total_partial_items = 0usize;
    let mut freed = 0u64;
    let mut freed_incomplete = false;
    let mut failed = 0usize;
    let mut rows = Vec::new();
    for plan in &mut planned {
        let Purge {
            items: deleted,
            bytes,
            bytes_incomplete,
            complete,
            partial_items,
            cleanup_failed,
            changed,
        } = purge_plan_as(plan, dry_run, &sl, "directory_enumeration");
        if complete {
            purged_batches += 1;
            touched_batches += 1;
        } else {
            failed += 1;
            if cleanup_failed {
                touched_batches += 1;
                cleanup_failed_batches += 1;
            } else if deleted > 0 || partial_items > 0 {
                touched_batches += 1;
                partial_batches += 1;
            }
        }
        purged_items += deleted;
        total_partial_items += partial_items;
        freed = freed.saturating_add(bytes);
        freed_incomplete |= bytes_incomplete;
        rows.push(gc_batch_json(
            &plan.journal.id,
            deleted,
            bytes,
            bytes_incomplete,
            plan.journal.metadata.expires_at,
            reason_json(&plan.journal.metadata),
            complete,
            partial_items,
            changed,
        ));
        if !args.has("--json") {
            let expired_str = plan
                .journal
                .metadata
                .expires_at
                .map(iso_utc)
                .unwrap_or_default();
            if !dry_run && partial_items > 0 {
                let partly = etude_cli_support::counted(partial_items, "item", "items");
                if deleted == 0 {
                    let bytes_label = if bytes_incomplete {
                        "exact bytes unknown".into()
                    } else {
                        human_bytes(bytes)
                    };
                    println!(
                        "  {}: partly deleted {partly} ({bytes_label}), expired {expired_str}",
                        plan.journal.id,
                    );
                } else {
                    let bytes_label = if bytes_incomplete {
                        format!("at least {}", human_bytes(bytes))
                    } else {
                        human_bytes(bytes)
                    };
                    println!(
                        "  {}: deleted {} + partly deleted {partly} ({bytes_label}), expired {expired_str}",
                        plan.journal.id,
                        etude_cli_support::counted(deleted, "item", "items"),
                    );
                }
            } else {
                let verb = if dry_run { "would delete" } else { "deleted" };
                let bytes_label = if bytes_incomplete {
                    format!("at least {}", human_bytes(bytes))
                } else {
                    human_bytes(bytes)
                };
                println!(
                    "  {}: {verb} {} ({bytes_label}), expired {expired_str}",
                    plan.journal.id,
                    etude_cli_support::counted(deleted, "item", "items"),
                );
            }
            if let Some(reason) = &plan.journal.metadata.reason {
                println!("    reason: {}", etude_cli_support::shown_text(reason));
            }
        }
    }
    if !dry_run {
        etude_cli_support::envelope::effect("batches_purged", purged_batches);
        etude_cli_support::envelope::effect("items_deleted", purged_items);
    }
    let summary = gc_summary_json(
        dry_run,
        purged_batches,
        partial_batches,
        purged_items,
        freed,
        freed_incomplete,
        rows,
        &skipped,
        &unreadable_ids,
    );
    if args.has("--json") {
        println!("{summary}");
    }
    if planned.is_empty() && !unreadable_ids.is_empty() {
        eprintln!("Nothing was deleted.");
        etude_cli_support::envelope::status("incomplete");
        let code = if skipped.is_empty() {
            etude_cli_support::reason::Code::JournalUnreadable
        } else {
            etude_cli_support::reason::Code::OperationIncomplete
        };
        return fail(code);
    }
    if planned.is_empty() && !skipped.is_empty() {
        eprintln!("Nothing was deleted.");
        return refuse(etude_cli_support::reason::Code::UnsafeInput);
    }
    if planned.is_empty() {
        if !args.has("--json") {
            println!(
                "Nothing has expired. Only stashes made with --ttl expire; nothing was deleted."
            );
        }
        etude_cli_support::envelope::no_undo_needed();
        etude_cli_support::envelope::status("nothing_to_do");
        return ExitCode::from(1);
    }
    if !args.has("--json") {
        let batch_count = touched_batches.max(purged_batches);
        if purged_items == 0 && cleanup_failed_batches == 0 && partial_batches > 0 {
            let bytes_label = if freed_incomplete {
                "exact bytes unknown".into()
            } else {
                human_bytes(freed)
            };
            println!(
                "Partly deleted {} from {} ({bytes_label}) before hitting an error (remaining items kept). This cannot be undone.",
                etude_cli_support::counted(total_partial_items, "item", "items"),
                etude_cli_support::counted(partial_batches, "expired stash", "expired stashes"),
            );
        } else if purged_items == 0 && batch_count == 0 {
            println!(
                "{}",
                if dry_run {
                    "Nothing would be deleted."
                } else {
                    "Nothing was deleted."
                }
            );
        } else {
            let items = if !dry_run && total_partial_items > 0 {
                format!(
                    "{} and partly deleted {}",
                    etude_cli_support::counted(purged_items, "item", "items"),
                    etude_cli_support::counted(total_partial_items, "item", "items"),
                )
            } else {
                etude_cli_support::counted(purged_items, "item", "items")
            };
            let bytes = if freed_incomplete {
                format!("at least {}", human_bytes(freed))
            } else {
                human_bytes(freed)
            };
            let batches =
                etude_cli_support::counted(batch_count, "expired stash", "expired stashes");
            let mut notes = Vec::new();
            if partial_batches > 0 {
                notes.push(if dry_run {
                    format!("{partial_batches} only partly; remaining items would be kept")
                } else {
                    format!("{partial_batches} only partly; remaining items kept")
                });
            }
            if cleanup_failed_batches > 0 {
                notes.push(format!(
                    "{cleanup_failed_batches} had all items deleted, but folder or undo record cleanup failed"
                ));
            }
            let suffix = if notes.is_empty() {
                String::new()
            } else {
                format!(" ({})", notes.join("; "))
            };
            if dry_run {
                println!(
                    "Would delete {items} ({bytes}) from {batches}{suffix}. Nothing was deleted; run `stash gc` to do it."
                );
            } else {
                println!(
                    "Deleted {items} ({bytes}) from {batches}{suffix}. This cannot be undone."
                );
            }
        }
    }
    if failed + skipped.len() + unreadable_ids.len() > 0 {
        etude_cli_support::envelope::status("incomplete");
        let code = if failed == 0 && skipped.is_empty() {
            etude_cli_support::reason::Code::JournalUnreadable
        } else {
            etude_cli_support::reason::Code::OperationIncomplete
        };
        return fail(code);
    }
    ExitCode::SUCCESS
}

fn cmd_inspect(args: &ParsedArgs) -> ExitCode {
    let (selector, id) = match batches::selector(args) {
        Ok(batches::Selector::Id(id)) => (batches::Selector::Id(id.clone()), id),
        Ok(_) => {
            eprintln!("stash: inspect requires --id OPERATION");
            return refuse(etude_cli_support::reason::Code::InvalidArguments);
        }
        Err(error) => {
            eprintln!("stash: {error}");
            return refuse(etude_cli_support::reason::Code::InvalidArguments);
        }
    };
    let Some(sealer) = sealer(false) else {
        return refuse(etude_cli_support::reason::Code::JournalKeyUnavailable);
    };
    let journal = match batches::select(selector, &sealer) {
        Ok(Some(journal)) => journal,
        Ok(None) => {
            eprintln!("stash: no operation found for that id");
            refusal_reason(etude_cli_support::reason::Code::UnknownOperation);
            etude_cli_support::envelope::status("nothing_to_do");
            return ExitCode::from(1);
        }
        Err(error) => {
            eprintln!(
                "stash: {}",
                etude_cli_support::problems::record_open_problem("stash", &id, &error)
            );
            return fail(journal_reason(&error));
        }
    };
    let mut items = Vec::with_capacity(journal.entries.len());
    let mut held = 0usize;
    for index in 0..journal.entries.len() {
        let (state, is_held) = match item_status(&journal, index) {
            Ok(status) => status,
            Err(error) => {
                eprintln!(
                    "stash: cannot check what is held: {}.",
                    etude_cli_support::plain_io_error(&error)
                );
                return fail(if error.kind() == std::io::ErrorKind::PermissionDenied {
                    etude_cli_support::reason::Code::PermissionDenied
                } else {
                    etude_cli_support::reason::Code::InternalError
                });
            }
        };
        held += usize::from(is_held);
        items.push((opaque_item_id(&journal, index), state, is_held));
    }
    if args.has("--json") {
        use etude_core::json as j;
        let rows = items
            .iter()
            .map(|(id, state, is_held)| {
                j::obj(&[
                    ("id", j::str(id)),
                    ("state", j::str(state)),
                    ("held", j::bool(*is_held)),
                ])
            })
            .collect::<Vec<_>>();
        println!(
            "{}",
            j::obj(&[
                ("id", j::str(&journal.id)),
                ("held", j::num(held)),
                ("total", j::num(items.len())),
                ("items", j::arr(rows)),
                ("paths_shown", j::bool(false)),
            ])
        );
    } else {
        println!(
            "Operation {}: {held} of {} {} held.",
            journal.id,
            items.len(),
            if items.len() == 1 {
                "item remains"
            } else {
                "items remain"
            }
        );
        for (id, state, _) in &items {
            println!("  {id}  {state}");
        }
    }
    ExitCode::SUCCESS
}

/// The --paths disclosure gate, before ANY other work. Split out and called
/// first so it is the deterministic refusal for a non-interactive --paths
/// call. It once ran after sealer(), so a caller with no
/// keychain got "could not store the key" instead of the disclosure reason,
/// and the contract (refuse, and say it is because --paths discloses
/// machine-wide paths) was violated by ordering. Takes an explicit tty so a
/// test can drive both branches without a real terminal.
fn paths_gate(show_paths: bool, is_tty: bool) -> Result<(), String> {
    if show_paths && !is_tty {
        return Err(
            "stash: --paths reveals every stashed folder's location on this\n\
             machine, so it answers only to a person at a terminal. Without\n\
             --paths you still get ids, deadlines and redacted roots -- enough\n\
             to schedule against. Refusing."
                .to_string(),
        );
    }
    Ok(())
}

fn cmd_status_all(args: &ParsedArgs) -> ExitCode {
    // --show-origins is the explicit opt-in any caller may make, an agent
    // included. --paths stays what it was: for a person at a terminal.
    let show_origins = args.has("--show-origins");
    let show_paths = args.has("--paths") || show_origins;
    // Disclosure gate BEFORE the keychain: a machine-wide-read refusal must
    // not be pre-empted by an unrelated key error, or the reason is wrong.
    if let Err(msg) = paths_gate(
        show_paths && !show_origins,
        std::io::IsTerminal::is_terminal(&std::io::stdin()),
    ) {
        eprintln!("{msg}");
        return refuse(etude_cli_support::reason::Code::PermissionDenied);
    }
    let Some(sl) = sealer(false) else {
        return refuse(etude_cli_support::reason::Code::JournalKeyUnavailable);
    };
    let (stashes, unreadable) = match batches::survey_settled(&sl, STATUS_PATIENCE) {
        Ok(value) => value,
        Err(error) => {
            eprintln!(
                "{}",
                etude_cli_support::problems::record_folder_problem("stash", &error)
            );
            return fail(journal_reason(&error));
        }
    };
    if args.has("--json") {
        use etude_core::json as j;
        let rows = match stashes
            .iter()
            .map(|batch| batches::row(batch, show_paths, show_origins))
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(rows) => rows,
            Err(error) => {
                eprintln!(
                    "stash: cannot check what is held: {}.",
                    etude_cli_support::plain_journal_error(&error)
                );
                return fail(journal_reason(&error));
            }
        };
        println!(
            "{}",
            j::obj(&[
                ("stashes", j::arr(rows)),
                (
                    "unreadable",
                    j::arr(
                        unreadable
                            .iter()
                            .map(|record| j::str(&record.id))
                            .collect::<Vec<_>>()
                    )
                ),
                ("paths_shown", j::bool(show_paths)),
                ("origins_shown", j::bool(show_origins)),
            ])
        );
    } else if stashes.is_empty() {
        if unreadable.is_empty() {
            println!("Nothing is stashed.");
        }
    } else {
        println!(
            "{}:",
            etude_cli_support::counted(stashes.len(), "live operation", "live operations")
        );
        for batch in &stashes {
            let due = match batches::due(batch) {
                Ok(value) => value,
                Err(error) => {
                    eprintln!(
                        "stash: {}",
                        etude_cli_support::problems::record_open_problem(
                            "stash", &batch.id, &error
                        )
                    );
                    return fail(journal_reason(&error));
                }
            };
            let shown = if show_paths {
                batch.root.display().to_string()
            } else {
                "<redacted>".to_string()
            };
            match due {
                Some(value) if value <= now_secs() => {
                    println!("  {}  {shown}  OVERDUE since {}", batch.id, iso_utc(value))
                }
                Some(value) => println!("  {}  {shown}  due {}", batch.id, iso_utc(value)),
                None => println!("  {}  {shown}  no deadline", batch.id),
            }
            match batch_detail_lines(batch) {
                Ok(lines) => lines.iter().for_each(|line| println!("{line}")),
                Err(error) => {
                    eprintln!(
                        "stash: cannot check what is held: {}.",
                        etude_cli_support::plain_journal_error(&error)
                    );
                    return fail(journal_reason(&error));
                }
            }
            if show_origins {
                for origin in batches::origins(batch) {
                    println!("    from: {}", etude_cli_support::shown(&origin));
                }
            }
            if let Some(note) = run_note(batch).or_else(|| damage_note(batch)) {
                println!("{note}");
            }
        }
        if !show_paths {
            println!(
                "  paths are redacted; `stash status --all --paths` shows them, and --show-origins shows them to any caller."
            );
        }
    }
    if let Some(first) = unreadable.first() {
        print_unreadable(&unreadable);
        if !stashes.is_empty() {
            println!("The stashes listed above still open with: stash pop --id ID");
            etude_cli_support::envelope::status("incomplete");
        }
        return fail(journal_reason(&first.error));
    }
    if stashes.is_empty() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// What `status` says about one batch beyond its id and deadline: what it
/// holds on disk, how old it is, and the reason and expiry it was given.
fn batch_detail_lines(
    batch: &etude_core::Journal,
) -> Result<Vec<String>, etude_core::journal::JournalError> {
    let usage = batches::usage(batch)?;
    let mut size = human_bytes(usage.bytes);
    if !usage.complete {
        size = format!("at least {size} (part of it could not be read)");
    }
    let mut lines = vec![match batches::age_seconds(batch) {
        Some(age) => format!(
            "    {}: {size} held, stashed {} ago",
            batch.id,
            human_age(age)
        ),
        None => format!("    {}: {size} held", batch.id),
    }];
    if let Some(reason) = &batch.metadata.reason {
        lines.push(format!(
            "    {}: reason: {}",
            batch.id,
            etude_cli_support::shown_text(reason)
        ));
    }
    if let Some(at) = batch.metadata.expires_at {
        lines.push(if at <= now_secs() {
            format!(
                "    {}: expired {}; `stash gc` will delete what it holds",
                batch.id,
                iso_utc(at)
            )
        } else {
            format!(
                "    {}: expires {}; after that `stash gc` deletes what it holds",
                batch.id,
                iso_utc(at)
            )
        });
    }
    Ok(lines)
}

/// `1.5 MiB`. Binary units, one decimal past bytes.
fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return if bytes == 1 {
            "1 byte".into()
        } else {
            format!("{bytes} bytes")
        };
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// `3d 4h`, `2h 5m`, `7m`, `12s`: the two largest units that apply.
fn human_age(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m")
    } else {
        format!("{seconds}s")
    }
}

/// A record a `stash` or `stash pop` holds is being written now. What it says
/// so far is a count in progress, not damage or an interrupted run.
fn run_note(batch: &etude_core::Journal) -> Option<String> {
    record_in_use(&batch.id).then(|| {
        format!(
            "  {}: a `stash` or `stash pop` is running on it now; so far {} of {} are in its holding folder. See it again when that finishes: stash status --id {}",
            batch.id,
            batches::held(batch).unwrap_or(0),
            etude_cli_support::counted(batch.entries.len(), "item", "items"),
            batch.id
        )
    })
}

/// What a damaged undo record means for the step printed beside it.
fn damage_note(batch: &etude_core::Journal) -> Option<String> {
    if etude_core::apply::unrecorded_moves(batch) > 1 {
        return Some(format!(
            "  {}: this undo record is damaged, and stash pop will refuse it. The items are still in {}.",
            batch.id,
            holding_shown(batch)
        ));
    }
    batch.progress_tail_damaged.then(|| {
        format!(
            "  {}: this undo record is damaged. Its last move is not on record, so stash pop checks the folder for that item.",
            batch.id
        )
    })
}

fn cmd_status(args: &ParsedArgs) -> ExitCode {
    if empty_folder_word(args) {
        return refuse_empty_folder_word();
    }
    if args.has("--id") {
        return cmd_status_id(args);
    }
    if args.has("--all") {
        return cmd_status_all(args);
    }
    let root = args
        .positionals
        .first()
        .map(|p| PathBuf::from(expand_tilde(p)))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());

    if root.is_file() {
        eprintln!(
            "stash: {} is a file. Give the folder you stashed.",
            etude_cli_support::shown(&root)
        );
        return fail(etude_cli_support::reason::Code::MissingInput);
    }
    let root = match root.canonicalize() {
        Ok(root) => root,
        Err(error) => {
            return etude_cli_support::problems::folder_open_problem("stash", &root, &error)
                .report();
        }
    };

    let Some(sealer) = sealer(false) else {
        return refuse(etude_cli_support::reason::Code::JournalKeyUnavailable);
    };
    {
        let batches = match batches::survey_settled(&sealer, STATUS_PATIENCE) {
            Ok((batches, unreadable)) => match unreadable.first() {
                None => batches,
                Some(first) => {
                    print_unreadable(&unreadable);
                    eprintln!(
                        "Such a record may belong to this folder, so stash cannot say what is held here.\n\
                         See the stashes that do open with: stash status --all"
                    );
                    return fail(journal_reason(&first.error));
                }
            },
            Err(error) => {
                eprintln!(
                    "{}",
                    etude_cli_support::problems::record_folder_problem("stash", &error)
                );
                return fail(journal_reason(&error));
            }
        };
        let batches: Vec<_> = batches
            .into_iter()
            .filter(|batch| batches::matches_root(batch, &root))
            .collect();
        let places: Vec<Place> = batches.iter().map(place).collect();
        // Records that name this folder but hold nothing here give way to a
        // holding folder that is here: what is said about it is what is true.
        let speak_for_records = places.contains(&Place::Here) || find_holding(&root).is_none();
        if !batches.is_empty() && speak_for_records {
            let rows = match batches
                .iter()
                .map(|batch| {
                    batches::row(
                        batch,
                        args.has("--show-origins"),
                        args.has("--show-origins"),
                    )
                })
                .collect::<Result<Vec<_>, _>>()
            {
                Ok(value) => value,
                Err(error) => {
                    eprintln!(
                        "stash: cannot check what is held: {}.",
                        etude_cli_support::plain_journal_error(&error)
                    );
                    return fail(journal_reason(&error));
                }
            };
            let counts = match batches
                .iter()
                .map(batches::held)
                .collect::<Result<Vec<_>, _>>()
            {
                Ok(value) => value,
                Err(error) => {
                    eprintln!(
                        "stash: cannot check what is held: {}.",
                        etude_cli_support::plain_journal_error(&error)
                    );
                    return fail(journal_reason(&error));
                }
            };
            let mut bytes = 0u64;
            for batch in &batches {
                match batches::usage(batch) {
                    Ok(usage) => bytes = bytes.saturating_add(usage.bytes),
                    Err(error) => {
                        eprintln!(
                            "stash: cannot check what is held: {}.",
                            etude_cli_support::plain_journal_error(&error)
                        );
                        return fail(journal_reason(&error));
                    }
                }
            }
            let unique = batches.len() == 1;
            let due = if unique {
                batches::due(&batches[0]).ok().flatten()
            } else {
                None
            };
            if args.has("--json") {
                use etude_core::json as j;
                println!(
                    "{}",
                    j::obj(&[
                        ("root", j::str("<redacted>")),
                        ("stashed", j::num(counts.iter().sum::<usize>())),
                        ("bytes", j::num(bytes)),
                        (
                            "id",
                            if unique {
                                j::str(&batches[0].id)
                            } else {
                                "null".into()
                            }
                        ),
                        ("due", due.map(j::num).unwrap_or_else(|| "null".into())),
                        (
                            "due_iso",
                            due.map(|value| j::str(&iso_utc(value)))
                                .unwrap_or_else(|| "null".into())
                        ),
                        (
                            "overdue",
                            j::bool(due.is_some_and(|value| value <= now_secs()))
                        ),
                        ("elsewhere", "null".into()),
                        ("stashes", j::arr(rows)),
                        (
                            "not_restorable_here",
                            j::arr(
                                batches
                                    .iter()
                                    .filter(|batch| !pop_can_restore(batch))
                                    .map(|batch| j::str(&batch.id))
                            )
                        )
                    ])
                );
            } else {
                // A record a run holds is in flux: its holding folder may not be
                // there yet or may be emptying. Such a record is said to be
                // running, and is not counted as here or as not here.
                let notes: Vec<Option<String>> = batches.iter().map(run_note).collect();
                let (free_counts, in_place): (Vec<usize>, Vec<bool>) = counts
                    .iter()
                    .zip(&places)
                    .zip(&notes)
                    .filter(|(_, note)| note.is_none())
                    .map(|((n, p), _)| (*n, *p == Place::Here))
                    .unzip();
                let headline = status_headline(&free_counts, &in_place);
                if !headline.is_empty() {
                    println!("{headline}");
                }
                for ((batch, place), note) in batches.iter().zip(&places).zip(&notes) {
                    if let Some(note) = note {
                        println!("{note}");
                        continue;
                    }
                    match place {
                        Place::Here => {}
                        Place::Home => {
                            println!(
                                "  {}: its holding folder is gone, and files with its items' names, sizes and times are in this folder. To check them against the record and clear it if they match: stash pop --id {}",
                                batch.id, batch.id
                            );
                            continue;
                        }
                        other => {
                            println!("  {}: {}", batch.id, other.why_not().unwrap_or_default());
                            continue;
                        }
                    }
                    if let Ok(lines) = batch_detail_lines(batch) {
                        lines.iter().for_each(|line| println!("{line}"));
                    }
                    match damage_note(batch) {
                        Some(note) if etude_core::apply::unrecorded_moves(batch) > 1 => {
                            println!("{note}")
                        }
                        Some(note) => {
                            println!("{note}");
                            println!("  {}: restore with stash pop --id {}", batch.id, batch.id);
                        }
                        None => {
                            println!("  {}: restore with stash pop --id {}", batch.id, batch.id)
                        }
                    }
                }
                if let Some(due) = due {
                    if due <= now_secs() {
                        println!("  OVERDUE since {}", human_time(due));
                    } else {
                        println!("  Due back {}", human_time(due));
                    }
                }
            }
            return ExitCode::SUCCESS;
        }
    }

    // Was a folder named on the command line? If so the user asked about that
    // one folder and an answer about a different one would be noise.
    let asked_for_a_folder = !args.positionals.is_empty();

    match find_holding(&root) {
        None => {
            let other = if asked_for_a_folder {
                None
            } else {
                stash_elsewhere(&root)
            };
            if args.has("--json") {
                use etude_core::json as j;
                println!(
                    "{}",
                    j::obj(&[
                        ("root", j::path(&root)),
                        ("stashed", j::num(0)),
                        ("due", "null".into()),
                        ("overdue", j::bool(false)),
                        (
                            "elsewhere",
                            other
                                .as_ref()
                                .map(|there| j::path(&there.root))
                                .unwrap_or_else(|| "null".into())
                        ),
                    ])
                );
                return ExitCode::from(1);
            }
            println!("{}", nothing_here(&root, other.as_ref()));
            ExitCode::from(1)
        }
        Some(dir) => {
            let n = etude_core::scan::observe_read(
                "holding_directory_enumeration",
                std::fs::read_dir(&dir),
            )
            .map(|r| r.flatten().count())
            .unwrap_or(0);
            let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let moved = moved_here(&root, &dir, &sealer);
            let moved_record = match &moved {
                Found::Moved(record) | Found::HoldingOnly(record) => Some(record),
                _ => None,
            };
            if args.has("--json") {
                use etude_core::json as j;
                let due = deadline_of(name);
                println!(
                    "{}",
                    j::obj(&[
                        ("root", j::path(&root)),
                        ("stashed", j::num(n)),
                        ("id", j::str(name)),
                        ("due", due.map(j::num).unwrap_or_else(|| "null".into())),
                        (
                            "due_iso",
                            due.map(|t| j::str(&iso_utc(t)))
                                .unwrap_or_else(|| "null".into()),
                        ),
                        ("overdue", j::bool(due.is_some_and(|t| t <= now_secs()))),
                        ("elsewhere", "null".into()),
                        ("holding", j::path(&dir)),
                        (
                            "undo_record",
                            j::bool(matches!(moved, Found::Moved(_) | Found::HoldingOnly(_)))
                        ),
                        (
                            "named_by_record",
                            match &moved {
                                Found::NotThisOne(from) => j::path(from),
                                _ => "null".into(),
                            },
                        ),
                        (
                            "moved_from",
                            moved_record
                                .map(|m| j::path(&m.from))
                                .unwrap_or_else(|| "null".into()),
                        ),
                        (
                            "operation_id",
                            moved_record
                                .map(|m| j::str(&m.id))
                                .unwrap_or_else(|| "null".into()),
                        ),
                        (
                            "way_back",
                            moved_record
                                .map(|m| j::str(match moved {
                                    Found::HoldingOnly(_) => "holding_only",
                                    _ => m.way_back.code(),
                                }))
                                .unwrap_or_else(|| "null".into()),
                        ),
                    ])
                );
                return ExitCode::SUCCESS;
            }
            let due = deadline_of(name).map(|t| (t, t <= now_secs()));
            println!(
                "{}",
                unrecorded_here(
                    &root,
                    &dir,
                    n,
                    due.map(|(t, over)| (human_time(t), over)),
                    &moved
                )
            );
            ExitCode::SUCCESS
        }
    }
}

/// `restorable` is false when pop cannot restore it from where its record says;
/// then there is no step to give.
fn status_id_payload(journal: &etude_core::Journal, restorable: bool) -> String {
    use etude_core::json as j;
    let summary = journal.summary();
    let state = match summary.state {
        etude_core::journal::JournalState::Refused => "refused",
        etude_core::journal::JournalState::Completed => "completed",
        etude_core::journal::JournalState::Interrupted => "interrupted",
        etude_core::journal::JournalState::Reversed => "reversed",
        etude_core::journal::JournalState::PartlyReversed => "partly_reversed",
    };
    j::obj(&[
        ("operation_id", j::str(&summary.id)),
        ("tool", j::str(&summary.tool)),
        ("state", j::str(state)),
        ("planned", j::num(summary.planned)),
        ("moved", j::num(summary.moved)),
        ("reversed", j::num(summary.reversed)),
        (
            "resume_or_undo",
            if restorable {
                j::str(&format!("stash pop --id {}", summary.id))
            } else {
                "null".into()
            },
        ),
    ])
}

fn cmd_status_id(args: &ParsedArgs) -> ExitCode {
    if args.has("--all") || args.has("--paths") || !args.positionals.is_empty() {
        eprintln!("stash: status --id accepts one operation id and --json");
        return refuse(etude_cli_support::reason::Code::InvalidArguments);
    }
    let Some(id) = args.value("--id") else {
        eprintln!("stash: status --id requires an operation id");
        return refuse(etude_cli_support::reason::Code::InvalidArguments);
    };
    if etude_core::journal::validate_id(&id).is_err() {
        eprintln!("stash: invalid operation id");
        return refuse(etude_cli_support::reason::Code::InvalidArguments);
    }
    let path = match etude_core::journal::state_dir() {
        Ok(dir) => dir.join(format!("stash-{id}.journal")),
        Err(e) => return etude_cli_support::missing_state_folder("stash", e),
    };
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("stash: no operation found for that id");
            refusal_reason(etude_cli_support::reason::Code::UnknownOperation);
            etude_cli_support::envelope::status("nothing_to_do");
            return ExitCode::from(1);
        }
        Err(error) => {
            eprintln!(
                "stash: cannot read the undo record for {}: {}.",
                etude_cli_support::shown_text(&id),
                etude_cli_support::plain_io_error(&error)
            );
            return fail(etude_cli_support::reason::Code::JournalUnreadable);
        }
        Ok(_) => {}
    }
    let key = match etude_keep::key_if_present() {
        Ok(Some(key)) => key,
        Ok(None) => {
            #[cfg(target_os = "macos")]
            let missing =
                "there is no key in the login keychain, so undo records cannot be read".to_owned();
            #[cfg(not(target_os = "macos"))]
            let missing = format!(
                "there is no key file at {} (readable only by you), so undo records cannot be read",
                etude_cli_support::shown(&path.with_file_name(etude_keep::KEY_FILE))
            );
            eprintln!(
                "{}",
                etude_cli_support::journal_key_problem("stash", &missing, false, false)
            );
            return refuse(etude_cli_support::reason::Code::JournalKeyUnavailable);
        }
        Err(error) => {
            eprintln!(
                "{}",
                etude_cli_support::journal_key_problem(
                    "stash",
                    &error,
                    matches!(error, etude_keep::KeepError::SuppliedKey),
                    false,
                )
            );
            return refuse(etude_cli_support::reason::Code::JournalKeyUnavailable);
        }
    };
    let sealer = KeychainSeal { key };
    let json = args.has("--json");
    // A record a run holds is still being written. Words can say so; the JSON
    // states cannot, so --json waits for the run to finish.
    let running = record_in_use(&id);
    let _hold = (json && running).then(|| hold_record(&id).0);
    let started = std::time::Instant::now();
    let read = loop {
        let read = etude_core::Journal::load_sealed_exact("stash", &id, &sealer);
        match &read {
            Err(error)
                if batches::being_written(&id, error) && started.elapsed() < STATUS_PATIENCE =>
            {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            _ => break read,
        }
    };
    match read {
        Ok(journal) => {
            let live = batches::live(&journal);
            let why_not = if live {
                place(&journal).why_not()
            } else {
                Some("nothing of it is left to restore.")
            };
            if json {
                println!("{}", status_id_payload(&journal, why_not.is_none()));
            } else if running {
                let summary = journal.summary();
                println!(
                    "Operation {}: a `stash` or `stash pop` is running on it now; so far planned {}, moved {}, reversed {}. See it again when that finishes: stash status --id {}",
                    summary.id, summary.planned, summary.moved, summary.reversed, summary.id
                );
            } else {
                let summary = journal.summary();
                let state = match summary.state {
                    etude_core::journal::JournalState::Refused => "refused",
                    etude_core::journal::JournalState::Completed => "completed",
                    etude_core::journal::JournalState::Interrupted => "interrupted",
                    etude_core::journal::JournalState::Reversed => "reversed",
                    etude_core::journal::JournalState::PartlyReversed => "partly reversed",
                };
                let next = match why_not {
                    None => format!("Resume or undo with: stash pop --id {}", summary.id),
                    Some(why) => {
                        let mut why = why.to_owned();
                        why.replace_range(..1, &why[..1].to_uppercase());
                        why
                    }
                };
                println!(
                    "Operation {}: {state}; planned {}, moved {}, reversed {}. {next}",
                    summary.id, summary.planned, summary.moved, summary.reversed
                );
            }
            ExitCode::SUCCESS
        }
        Err(etude_core::journal::JournalError::NotFound) => {
            eprintln!("stash: no operation found for that id");
            refusal_reason(etude_cli_support::reason::Code::UnknownOperation);
            etude_cli_support::envelope::status("nothing_to_do");
            ExitCode::from(1)
        }
        Err(error) => {
            eprintln!("stash: {}", record_problem(&id, &error));
            fail(etude_cli_support::reason::Code::JournalUnreadable)
        }
    }
}

/// A live stash in another folder, for `status` to point at.
///
/// A user who stashes one folder and asks for status in another should not get
/// a flat denial of something that just happened.
/// What the clock says about a pop, decided purely so every branch is testable
/// without a keychain, a stash, or the passage of time. The
/// due-pop path needs a proof; making it deterministic means not baking the
/// decision into a real overdue stash (whose journal paths a test cannot
/// backdate) but extracting the arithmetic, exactly as `paths_gate` did for
/// the disclosure gate.
#[derive(Debug, PartialEq, Eq)]
enum ClockDecision {
    /// --if-due, and the deadline has not passed: refuse (exit 2).
    RefuseEarly { human: String },
    /// A plain pop before the deadline: pop, but say it is early.
    NoticeEarly { human: String, due: u64 },
    /// Due, past due, or no deadline at all: just pop.
    Pop,
}

fn pop_clock(deadline: Option<u64>, now: u64, if_due: bool) -> ClockDecision {
    let Some(due) = deadline else {
        return ClockDecision::Pop; // no deadline: nothing to be early against
    };
    if now >= due {
        return ClockDecision::Pop;
    }
    let left = due - now;
    let human = if left >= 86_400 {
        etude_cli_support::counted(left.div_ceil(86_400) as usize, "day", "days")
    } else if left >= 3_600 {
        etude_cli_support::counted(left.div_ceil(3_600) as usize, "hour", "hours")
    } else {
        etude_cli_support::counted(left.div_ceil(60) as usize, "minute", "minutes")
    };
    if if_due {
        ClockDecision::RefuseEarly { human }
    } else {
        ClockDecision::NoticeEarly { human, due }
    }
}

/// Epoch seconds as UTC ISO-8601, no dependencies: days-from-civil in
/// reverse, the standard Howard Hinnant construction.
fn iso_utc(epoch: u64) -> String {
    let days = (epoch / 86400) as i64;
    let secs = epoch % 86400;
    let (h, m, sec) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mth = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mth <= 2 { y + 1 } else { y };
    format!("{y:04}-{mth:02}-{d:02}T{h:02}:{m:02}:{sec:02}Z")
}

/// A stash in another folder that `stash pop` can restore, for `status` to
/// point at, and the step that restores it.
#[derive(Debug, PartialEq, Eq)]
struct Elsewhere {
    root: PathBuf,
    /// How many stashes there pop can restore.
    n: usize,
    step: String,
}

/// The folder of the newest stash that `stash pop` can restore, other than
/// `here`. A folder counts only through a live undo record whose folder and
/// holding folder are the ones stash recorded: a holding folder with no record
/// (a `--no-journal` stash), or one whose folder was moved or replaced, is not
/// one pop can restore.
fn stash_elsewhere(here: &Path) -> Option<Elsewhere> {
    // Quietly: a missing key or a record that will not open means status
    // cannot look, which is not worth an error on a read-only command.
    let sl = KeychainSeal {
        key: etude_keep::key_noting(etude_cli_support::envelope::key_file_created).ok()?,
    };
    restorable_elsewhere(here, &sl)
}

fn restorable_elsewhere(
    here: &Path,
    sealer: &dyn etude_core::journal::Sealer,
) -> Option<Elsewhere> {
    use etude_cli_support::quoted_path;
    let (batches, _) = batches::survey(sealer).ok()?;
    let newest_first = |list: &mut Vec<&etude_core::Journal>| {
        list.sort_by_key(|batch| std::cmp::Reverse(batches::creation(&batch.id)));
    };
    let mut restorable: Vec<_> = batches
        .iter()
        .filter(|batch| place(batch) == Place::Here)
        .filter(|batch| batch.root.canonicalize().is_ok_and(|root| root != here))
        .collect();
    newest_first(&mut restorable);
    let newest = *restorable.first()?;
    let there = newest.root.canonicalize().ok()?;
    let n = restorable
        .iter()
        .filter(|batch| batches::matches_root(batch, &there))
        .count();
    // Pop counts every live record of the folder, so a bare `stash pop FOLDER`
    // works only when there is just the one.
    let mut all: Vec<_> = batches
        .iter()
        .filter(|batch| batches::matches_root(batch, &there))
        .collect();
    newest_first(&mut all);
    let step = if all.len() == 1 {
        format!("stash pop {}", quoted_path(&there))
    } else if n > 1 && all.first().is_some_and(|batch| batch.id == newest.id) {
        format!("stash pop {} --latest", quoted_path(&there))
    } else {
        format!("stash pop --id {}", newest.id)
    };
    Some(Elsewhere {
        root: there,
        n,
        step,
    })
}

/// What `status` says when this folder is clear. Split out so both wordings are
/// covered by a test without reaching for the keychain.
/// With two or more stashes in that folder, a bare `stash pop FOLDER` refuses,
/// so the step restores the newest, as that refusal itself suggests.
fn nothing_here(here: &Path, elsewhere: Option<&Elsewhere>) -> String {
    use etude_cli_support::{quoted_path, shown};
    match elsewhere {
        None => format!("Nothing stashed in {}.", shown(here)),
        Some(Elsewhere { root, n: 1, step }) => format!(
            "Nothing stashed in {}.\n\n  There is a stash in {}.\n  See it with: stash status {}\n  Restore it with: {step}",
            shown(here),
            shown(root),
            quoted_path(root)
        ),
        Some(Elsewhere { root, n, step }) => format!(
            "Nothing stashed in {}.\n\n  There are {n} stashes in {}.\n  See them with: stash status {}\n  Restore the newest with: {step}",
            shown(here),
            shown(root),
            quoted_path(root)
        ),
    }
}

/// A live undo record whose holding folder is this one, made while the folder
/// was somewhere else. The folder has been moved or renamed since.
struct MovedHere {
    /// Where the folder was when it was stashed.
    from: PathBuf,
    id: String,
    way_back: WayBack,
}

/// Whether the folder can be moved back to where it was stashed from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WayBack {
    Clear,
    /// Something else is at that path now.
    Taken,
    /// The path's parent is not a folder any more.
    NoParent,
}

impl WayBack {
    fn code(self) -> &'static str {
        match self {
            WayBack::Clear => "clear",
            WayBack::Taken => "taken",
            WayBack::NoParent => "parent_missing",
        }
    }

    fn of(from: &Path) -> WayBack {
        if std::fs::symlink_metadata(from).is_ok() {
            WayBack::Taken
        } else if from.parent().is_some_and(Path::is_dir) {
            WayBack::Clear
        } else {
            WayBack::NoParent
        }
    }
}

/// The live record that made `holding`, found by the holding folder's device
/// and inode, which the record keeps from when stash created it. A name alone
/// is not enough: a copy or a look-alike folder must not be taken for it. The
/// folder `root` counts as the stashed folder, moved, only when its own device
/// and inode are the ones the record kept for the folder it stashed.
fn moved_here(root: &Path, holding: &Path, sealer: &dyn etude_core::journal::Sealer) -> Found {
    let Some(here) = dir_identity(holding) else {
        return Found::Nothing;
    };
    let Ok((batches, _)) = batches::survey(sealer) else {
        return Found::Nothing;
    };
    let mut found = Found::Nothing;
    for batch in batches {
        let Ok(recorded) = batches::holding(&batch) else {
            continue;
        };
        if recorded.file_name() != holding.file_name() {
            continue;
        }
        let Some(made) = batch
            .created_directories
            .iter()
            .find(|made| made.path == recorded)
        else {
            continue;
        };
        if (made.device, made.inode) != here {
            found = Found::NotThisOne(batch.root);
            continue;
        }
        let root_is_the_folder = root_identity_matches(&batch, root) == Some(true);
        let record = MovedHere {
            way_back: WayBack::of(&batch.root),
            from: batch.root,
            id: batch.id,
        };
        return if root_is_the_folder {
            Found::Moved(record)
        } else {
            Found::HoldingOnly(record)
        };
    }
    found
}

/// What the undo records say about a holding folder that no record matches by
/// this folder's path.
enum Found {
    /// No live record made a holding folder of this name.
    Nothing,
    /// A live record made a holding folder of this name in the folder given,
    /// and this holding folder is not the one it made: it is a copy, or it
    /// came from another volume.
    NotThisOne(PathBuf),
    /// The live record that made this holding folder, and this folder is the
    /// one it stashed, moved here.
    Moved(MovedHere),
    /// The live record that made this holding folder, but this folder is not
    /// the one it stashed: the holding folder alone was moved here.
    HoldingOnly(MovedHere),
}

/// A directory's device and inode, not following a link.
fn dir_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path).ok()?;
    meta.is_dir().then(|| (meta.dev(), meta.ino()))
}

/// Whether the folder at `at` is the one `batch` stashed, by the device and
/// inode the record kept for it. None when the record kept none.
fn root_identity_matches(batch: &etude_core::Journal, at: &Path) -> Option<bool> {
    let recorded = batch
        .validated_directories
        .iter()
        .find(|directory| directory.path == batch.root)?;
    Some(dir_identity(at) == Some((recorded.device, recorded.inode)))
}

/// Where a live record's items are, judged from its folder and holding folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// The folder and its holding folder are the ones stash recorded.
    Here,
    /// The folder is the one recorded, its holding folder is gone, and a file
    /// with each moved item's name, size and time is in its place. Pop checks
    /// their contents too, then clears the record if they match. Status reads
    /// metadata only, so it cannot say more than that.
    Home,
    /// The folder is the one recorded, its holding folder is gone, and some
    /// item is not back: there is nothing for pop to restore from.
    Gone,
    /// As Gone, and a file that is not the item has an item's name: its size
    /// or time differs from the record.
    NotTheItems,
    /// The holding folder at the recorded place is not the one stash made.
    HoldingReplaced,
    /// The folder at the recorded place is not the one stashed: it was moved
    /// or replaced.
    Away,
}

impl Place {
    /// Why pop cannot restore a record in this place, or None when it can.
    fn why_not(self) -> Option<&'static str> {
        match self {
            Place::Here | Place::Home => None,
            Place::Gone => Some(
                "its holding folder is gone and its items are not back in their folder, so stash pop cannot restore it.",
            ),
            Place::NotTheItems => Some(
                "its holding folder is gone and its items are not back in their folder; other files now have some of their names, so stash pop cannot restore it.",
            ),
            Place::HoldingReplaced => {
                Some("its holding folder was replaced, so stash pop cannot restore it here.")
            }
            Place::Away => {
                Some("its folder was moved or replaced, so stash pop cannot restore it here.")
            }
        }
    }
}

fn place(batch: &etude_core::Journal) -> Place {
    let root_same =
        root_identity_matches(batch, &batch.root).unwrap_or_else(|| batch.root.is_dir());
    if !root_same {
        return Place::Away;
    }
    let Ok(recorded) = batches::holding(batch) else {
        return Place::Away;
    };
    match std::fs::symlink_metadata(&recorded) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // The size and time pop compares; pop also compares the first and
            // last bytes, which status does not read.
            let mut missing = false;
            let mut other = false;
            for entry in batch.entries.iter().enumerate().filter_map(|(i, entry)| {
                (entry.is_moved()
                    || (entry.state == etude_core::journal::EntryState::Planned
                        && entry.tag.is_none()
                        && batch
                            .metadata
                            .stopped_before
                            .is_none_or(|stopped| i < stopped)))
                .then_some(entry)
            }) {
                match origin_metadata_matches(entry) {
                    Some(true) => {}
                    Some(false) => other = true,
                    None => missing = true,
                }
            }
            if other {
                Place::NotTheItems
            } else if missing {
                Place::Gone
            } else {
                Place::Home
            }
        }
        Err(_) => Place::HoldingReplaced,
        Ok(_) => {
            let made = batch
                .created_directories
                .iter()
                .find(|made| made.path == recorded);
            match (made, dir_identity(&recorded)) {
                (None, Some(_)) => Place::Here,
                (Some(made), Some(identity)) if (made.device, made.inode) == identity => {
                    Place::Here
                }
                _ => Place::HoldingReplaced,
            }
        }
    }
}

/// Whether the item at `entry.from` matches size, modification time, and
/// (for same-volume renames on Unix) inode as originally captured.
fn origin_metadata_matches(entry: &etude_core::journal::Entry) -> Option<bool> {
    let meta =
        etude_core::scan::observe_read("metadata", std::fs::symlink_metadata(&entry.from)).ok()?;
    let size_mtime_ok = meta.len() == entry.size
        && etude_core::journal::mtime_matches(
            entry.mtime_secs,
            etude_core::journal::mtime_seconds(&meta),
        );
    #[cfg(unix)]
    let inode_ok = {
        use std::os::unix::fs::MetadataExt;
        entry.method != etude_core::journal::Method::Rename
            || entry.inode == 0
            || meta.ino() == entry.inode
    };
    #[cfg(not(unix))]
    let inode_ok = true;
    Some(size_mtime_ok && inode_ok)
}

/// Whether `stash pop` can restore `batch` from where its record says.
fn pop_can_restore(batch: &etude_core::Journal) -> bool {
    place(batch).why_not().is_none()
}

/// The first line of `status` for a folder that records name. `counts[i]` is
/// what batch `i` still holds, and `in_place[i]` whether its holding folder is
/// here. A record whose folder was moved or replaced holds nothing here, so it
/// is not counted as stashed from this folder.
fn status_headline(counts: &[usize], in_place: &[bool]) -> String {
    use etude_cli_support::counted;
    let here = in_place.iter().filter(|here| **here).count();
    let away = in_place.len() - here;
    let items: usize = counts
        .iter()
        .zip(in_place)
        .filter(|(_, here)| **here)
        .map(|(n, _)| n)
        .sum();
    let mut lines = Vec::new();
    if here > 0 {
        lines.push(format!(
            "{} in {} stashed from the selected folder.",
            counted(items, "item", "items"),
            counted(here, "operation", "operations")
        ));
    }
    if away > 0 {
        let (name, hold) = if away == 1 {
            ("operation names", "holds")
        } else {
            ("operations name", "hold")
        };
        lines.push(format!(
            "{away} {name} this folder but {hold} nothing here."
        ));
    }
    lines.join("\n")
}

/// What pop says when the folder a stash was made in is not that folder any
/// more. Moving the stashed folder back is the only way to restore it, so no
/// step is printed: run again after that.
fn not_in_place_text(journal: &etude_core::Journal) -> String {
    use etude_cli_support::{quoted_path, shown};
    let root = &journal.root;
    let first = format!(
        "stash: could not restore into {}: the folder that was stashed is not there any more. It was moved or replaced after it was stashed.",
        shown(root)
    );
    if std::fs::symlink_metadata(root).is_ok() {
        format!(
            "{first}\nIf you still have that folder, move what is at {} now out of the way, move that folder back there, and run this again.",
            quoted_path(root)
        )
    } else {
        format!(
            "{first}\nIf you still have that folder, move it back to {}, and run this again.",
            quoted_path(root)
        )
    }
}

/// What `status` says about a holding folder that no undo record matches by
/// this folder's path. If a live record made it before the folder was moved,
/// it says where the folder was and how to put it back. Otherwise there is no
/// record (made with --no-journal, or the record is gone) and pop cannot
/// restore it, so no pop step is printed: only where the items are. `due` is
/// the readable deadline and whether it has passed.
fn unrecorded_here(
    root: &Path,
    holding: &Path,
    n: usize,
    due: Option<(String, bool)>,
    found: &Found,
) -> String {
    use etude_cli_support::{counted, quoted_path, shown};
    let when = match due {
        Some((time, true)) => format!("OVERDUE since {time}."),
        Some((time, false)) => format!("Due back {time}"),
        None => "No deadline set.".to_owned(),
    };
    let head = format!(
        "\n{} stashed from {}.\n  {when}\n\n",
        counted(n, "item", "items"),
        shown(root)
    );
    let moved = match found {
        Found::Moved(moved) => moved,
        Found::HoldingOnly(record) => {
            return format!(
                "{head}This stash was made in {}, and only its holding folder is here, so stash pop cannot restore it.\nThe items are in: {}\nMove them back by hand.",
                quoted_path(&record.from),
                quoted_path(holding)
            );
        }
        Found::Nothing | Found::NotThisOne(_) => {
            let named = match found {
                Found::NotThisOne(from) => format!(
                    "\nAn undo record names {}, but this holding folder is not the one it recorded.",
                    quoted_path(from)
                ),
                _ => String::new(),
            };
            return format!(
                "{head}No undo record matches this stash, so stash pop cannot restore it.{named}\nThe items are in: {}\nMove them back by hand.",
                quoted_path(holding)
            );
        }
    };
    let from = quoted_path(&moved.from);
    let id = &moved.id;
    let made = format!("This stash was made in {from}, and that folder has moved here.");
    match moved.way_back {
        WayBack::Clear => format!(
            "{head}{made}\nMove it back with: mv {} {from}\nThen restore it with: stash pop --id {id}",
            quoted_path(root)
        ),
        WayBack::Taken => format!(
            "{head}{made}\nSomething else is now at {from}, so this folder cannot be moved back there.\nIts operation id is {id}."
        ),
        WayBack::NoParent => format!(
            "{head}{made}\n{} is no longer a folder, so this folder cannot be moved back there.\nIts operation id is {id}.",
            quoted_path(moved.from.parent().unwrap_or(Path::new("/")))
        ),
    }
}

/// Epoch seconds to a readable local-ish stamp, without a date dependency.
fn human_time(epoch: u64) -> String {
    let now = now_secs();
    let delta = epoch as i64 - now as i64;
    let abs = delta.unsigned_abs();
    // Round to the nearest unit rather than truncating. A stash made `--for 3d`
    // is already a second old by the time this prints, and "in 2 days" for a
    // three-day hold is the kind of small lie that costs trust in the rest.
    // The boundaries round too, so a one-day hold reads "in 1 day" and never
    // "in 24 hours".
    let (n, unit) = if abs < 3600 - 30 {
        ((abs + 30) / 60, "minute")
    } else if abs < 86_400 - 1800 {
        ((abs + 1800) / 3600, "hour")
    } else {
        ((abs + 43_200) / 86_400, "day")
    };
    let s = if n == 1 { "" } else { "s" };
    if delta >= 0 {
        format!("in {n} {unit}{s}")
    } else {
        format!("{n} {unit}{s} ago")
    }
}

struct KeychainSeal {
    key: [u8; 32],
}

impl etude_core::journal::Sealer for KeychainSeal {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
        etude_keep::seal(&self.key, plaintext).map_err(|_| "could not seal the record")
    }
    fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
        etude_keep::open(&self.key, sealed).map_err(|_| "wrong key or the record was altered")
    }
}

/// Refuses rather than writing an unencrypted record of what was stashed. Only
/// folder stash takes --no-journal, so only folder stash may mention it.
/// Drop stash records past the 30-day limit whose stash is fully popped.
///
/// Sweep's age-only prune keeps every stash record, because it has no key and
/// cannot tell a popped stash from one whose files are still held. Here the key
/// is open, so a record that shows nothing is still held can expire. A pop
/// rewrites the record, so it is dropped 30 days after the pop that finished
/// it. A record this key cannot open is kept.
/// Runs [`prune_popped`] when `cmd_pop` returns, whichever way it returns.
struct PruneOnExit<'a>(&'a KeychainSeal);
impl Drop for PruneOnExit<'_> {
    fn drop(&mut self) {
        prune_popped(self.0);
    }
}

fn prune_popped(sl: &dyn etude_core::journal::Sealer) {
    let dropped = etude_core::journal::prune_finished("stash", sl);
    if dropped > 0 {
        eprintln!(
            "stash: dropped {} older than {} days; nothing was left to pop from them",
            etude_cli_support::counted(dropped, "undo record", "undo records"),
            etude_core::journal::TTL_DAYS
        );
    }
}

fn sealer(takes_no_journal: bool) -> Option<KeychainSeal> {
    let result = etude_keep::key_noting(etude_cli_support::envelope::key_file_created);
    etude_core::scan::record_read_outcome("key_material", result.is_ok());
    match result {
        Ok(key) => Some(KeychainSeal { key }),
        Err(e) => {
            refusal_reason(etude_cli_support::reason::Code::JournalKeyUnavailable);
            eprintln!(
                "{}",
                etude_cli_support::journal_key_problem(
                    "stash",
                    &e,
                    matches!(e, etude_keep::KeepError::SuppliedKey),
                    takes_no_journal,
                )
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    /// `ETUDE_STATE_DIR` is process-global; serialise tests that replace it.
    fn lock() -> MutexGuard<'static, ()> {
        static L: OnceLock<Mutex<()>> = OnceLock::new();
        L.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn the_error_for_a_record_changed_while_read_is_recognized() {
        // etude-core reports a record that changed while it was read, or that
        // is not a regular file, with one error. Read the real one.
        let _g = lock();
        let state = std::env::temp_dir().join(format!(
            "stash-changed-while-read-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let id = "1794483027356464000-64803-0-33f103d5913ee078";
        std::fs::create_dir_all(state.join(format!("stash-{id}.journal"))).unwrap();
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        // The read stops before anything is unsealed.
        let read = etude_core::Journal::load_sealed_exact("stash", id, &TestSeal);
        let Err(error) = read else {
            panic!("a folder named like a record loaded");
        };
        let recognized = batches::changed_while_read(&error);
        // A folder is not a record being written: no wait, and the old words.
        let written = batches::being_written(id, &error);
        let problem = record_problem(id, &error);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        let _ = std::fs::remove_dir_all(&state);
        assert!(recognized, "pop no longer recognizes {error}");
        assert!(
            !written,
            "a folder named like a record was taken as being written"
        );
        assert!(!problem.contains("being written"), "{problem}");
        assert!(!batches::changed_while_read(
            &etude_core::journal::JournalError::NotFound
        ));
    }

    #[test]
    fn status_id_payload_reports_path_free_durable_recovery_counts() {
        let journal = etude_core::Journal {
            id: "2026-10-12-123456-abcd".into(),
            tool: "stash".into(),
            root: PathBuf::from("/private/example"),
            progress_tail_damaged: false,
            metadata: Default::default(),
            ..Default::default()
        };
        let payload = status_id_payload(&journal, true);
        // A record with no entries moved nothing: `refused`, not `completed`.
        assert!(payload.contains("\"state\":\"refused\""));
        assert!(payload.contains("\"planned\":0"));
        assert!(payload.contains("\"moved\":0"));
        assert!(payload.contains("\"reversed\":0"));
        assert!(payload.contains("stash pop --id 2026-10-12-123456-abcd"));
        assert!(!payload.contains("/private/example"));
    }

    #[test]
    fn destination_outside_root_remains_distinct_from_a_stale_plan() {
        let outside = etude_core::apply::ApplyError::StalePlan(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "destination must stay inside the plan root; choose a relative group",
        ));
        let stale =
            etude_core::apply::ApplyError::StalePlan(std::io::Error::other("bound plan changed"));
        assert_eq!(
            apply_reason(&outside),
            etude_cli_support::reason::Code::DestinationOutsideRoot
        );
        assert_eq!(
            apply_reason(&stale),
            etude_cli_support::reason::Code::PlanStale
        );
    }

    struct TestSeal;
    impl etude_core::journal::Sealer for TestSeal {
        fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
            Ok(plaintext.iter().map(|b| b ^ 0x5a).collect())
        }

        fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
            Ok(sealed.iter().map(|b| b ^ 0x5a).collect())
        }
    }

    fn stash_plan(root: &Path) -> etude_core::plan::BoundPlan {
        let root = root.canonicalize().expect("root");
        let members = vec![root.join("one.txt"), root.join("two.txt")];
        let out = scan::scan(
            &root,
            &ScanConfig {
                depth: 1,
                allow_sync: true,
                whole_units: true,
                include_tagged: true,
                ..Default::default()
            },
        )
        .expect("fixture scan");
        let proposal = Plan::with_groups(
            &out,
            vec![Group {
                name: ".stash-0".into(),
                signal: Signal::Collected {
                    count: members.len(),
                },
                members,
                accepted: true,
            }],
        );
        etude_core::plan::BoundPlan::from_plan(proposal, test_binding_context())
            .expect("bound fixture")
    }

    fn test_binding_context() -> etude_core::plan::BindingContext {
        etude_core::plan::BindingContext::new(
            "stash",
            env!("CARGO_PKG_VERSION"),
            "fixture-v1",
            "metadata-v1",
        )
    }

    #[test]
    fn durations_parse_the_forms_a_person_actually_types() {
        assert_eq!(parse_duration("30m"), Some(1800));
        assert_eq!(parse_duration("2h"), Some(7200));
        assert_eq!(parse_duration("3d"), Some(259_200));
        assert_eq!(parse_duration("1w"), Some(604_800));
        assert_eq!(parse_duration("3"), None, "bare number accepted");
        assert_eq!(parse_duration("3y"), None, "unknown unit accepted");
        assert_eq!(parse_duration(""), None);
    }

    #[test]
    fn a_huge_duration_does_not_overflow_into_the_past() {
        // A deadline that wrapped would read as permanently overdue.
        assert_eq!(parse_duration("99999999999999999999w"), None);
    }

    #[test]
    fn a_mistyped_leading_flag_is_not_treated_as_consent_to_stash() {
        // `stash --version` used to empty the current directory, because any
        // leading flag meant "stash here". Only these declared flags may lead.
        for typo in ["--dry-run", "--yes", "-n", "--all", "--force"] {
            assert!(
                !STASH_FLAGS.iter().any(|(name, _)| *name == typo),
                "{typo} would stash the current directory"
            );
        }
    }

    #[test]
    fn select_progress_and_recovery_flags_after_the_terminator_are_item_names() {
        let words = [
            "select",
            "--json",
            "--",
            "--progress-json",
            "--no-journal",
            "--",
        ]
        .map(String::from);
        let (args, result) = parse_cli(&words);
        result.unwrap();
        assert_eq!(args.positionals, ["--progress-json", "--no-journal", "--"]);
        let invocation = args.invocation(operation(&args));
        assert!(invocation.json);
        assert!(!invocation.progress_json && !invocation.no_journal);
        assert_eq!(invocation.operation, Operation::Stash);
    }

    #[test]
    fn a_path_after_leading_flags_is_not_silently_discarded() {
        let args = |parts: &[&str]| {
            parse_cli(&parts.iter().map(|s| (*s).to_string()).collect::<Vec<_>>()).0
        };
        assert_eq!(
            positional_path(&args(&["--for", "3d", "/tmp/there"])),
            Some("/tmp/there")
        );
        assert_eq!(
            positional_path(&args(&["--json", "/tmp/there"])),
            Some("/tmp/there")
        );
        assert_eq!(
            positional_path(&args(&["--for", "3d", "--json", "/tmp/there"])),
            Some("/tmp/there")
        );
        assert_eq!(
            positional_path(&args(&["--json", "--for", "3d", "/tmp/there"])),
            Some("/tmp/there")
        );
        assert_eq!(positional_path(&args(&["--json"])), None);
        assert_eq!(positional_path(&args(&["--for", "3d"])), None);
    }

    #[test]
    fn status_and_pop_agree_when_this_folders_stash_is_not_newest() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_select_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let first = base.join("first");
        let second = base.join("second");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&first).expect("first folder");
        std::fs::create_dir_all(&second).expect("second folder");
        for root in [&first, &second] {
            std::fs::write(root.join("one.txt"), b"one").expect("first file");
            std::fs::write(root.join("two.txt"), b"two").expect("second file");
        }
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };

        etude_core::apply::apply(
            &stash_plan(&first),
            &test_binding_context(),
            Some(&TestSeal),
            None,
        )
        .expect("first stash");
        etude_core::apply::apply(
            &stash_plan(&second),
            &test_binding_context(),
            Some(&TestSeal),
            None,
        )
        .expect("second stash");

        let target = first.canonicalize().expect("first canonical path");
        let selected = journal_for_root("stash", &TestSeal, &target)
            .0
            .expect("the older journal remains selectable");
        assert_eq!(selected.root.canonicalize().unwrap(), target);
        assert!(
            find_holding(&first).is_some(),
            "status could not see the stash pop selected"
        );

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
    }

    /// A stash whose record ended refused moved nothing. Popping it by ID
    /// says so and exits 1; its empty record has no deadline to read, which
    /// once made this report the record as damaged and exit 3.
    #[test]
    fn popping_a_refused_stash_says_it_moved_nothing() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_refused_pop_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("one.txt"), b"one").expect("first file");
        std::fs::write(root.join("two.txt"), b"two").expect("second file");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        unsafe { std::env::set_var("ETUDE_JOURNAL_KEY", "3c".repeat(32)) };
        let sl = sealer(false).expect("key from the environment");
        let report =
            etude_core::apply::apply(&stash_plan(&root), &test_binding_context(), Some(&sl), None)
                .expect("stash");
        let mut refused =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        refused.entries.clear();
        refused.created_directories.clear();
        refused.save_sealed(&sl).expect("rewritten as refused");
        assert_eq!(
            refused.summary().state,
            etude_core::journal::JournalState::Refused
        );
        let words = ["pop", "--id", report.journal_id.as_str()].map(str::to_owned);
        let (args, parsed) = parse_cli(&words);
        assert!(parsed.is_ok());
        let code = cmd_pop(&args);

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        unsafe { std::env::remove_var("ETUDE_JOURNAL_KEY") };
        assert_eq!(code, ExitCode::from(1));
    }

    /// A refused stash record can still name the holding folder that stash
    /// made. Popping it removes that folder once it is empty.
    #[test]
    fn popping_a_refused_stash_removes_the_empty_folder_it_made() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_refused_folder_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("one.txt"), b"one").expect("first file");
        std::fs::write(root.join("two.txt"), b"two").expect("second file");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        unsafe { std::env::set_var("ETUDE_JOURNAL_KEY", "3c".repeat(32)) };
        let sl = sealer(false).expect("key from the environment");
        let report =
            etude_core::apply::apply(&stash_plan(&root), &test_binding_context(), Some(&sl), None)
                .expect("stash");
        let mut refused =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        assert_eq!(refused.created_directories.len(), 1);
        let holding = refused.created_directories[0].path.clone();
        // As if another run took every file before this stash moved any.
        for entry in &refused.entries {
            std::fs::rename(&entry.to, &entry.from).expect("file back");
        }
        refused.entries.clear();
        refused.save_sealed(&sl).expect("rewritten as refused");
        assert!(etude_core::apply::has_undo_work(&refused, &sl));
        let words = ["pop", "--id", report.journal_id.as_str()].map(str::to_owned);
        let (args, parsed) = parse_cli(&words);
        assert!(parsed.is_ok());
        let code = cmd_pop(&args);
        let folder_left = holding.exists();

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        unsafe { std::env::remove_var("ETUDE_JOURNAL_KEY") };
        assert_eq!(code, ExitCode::from(1));
        assert!(!folder_left, "the empty holding folder was left");
    }

    /// A refused stash moved nothing, so it has no item to restore: a pop of
    /// one item is refused and leaves its empty folder for a whole pop.
    #[test]
    fn an_item_pop_of_a_refused_stash_changes_nothing() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_refused_item_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("one.txt"), b"one").expect("first file");
        std::fs::write(root.join("two.txt"), b"two").expect("second file");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        unsafe { std::env::set_var("ETUDE_JOURNAL_KEY", "3c".repeat(32)) };
        let sl = sealer(false).expect("key from the environment");
        let report =
            etude_core::apply::apply(&stash_plan(&root), &test_binding_context(), Some(&sl), None)
                .expect("stash");
        let mut refused =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        assert_eq!(refused.created_directories.len(), 1);
        let holding = refused.created_directories[0].path.clone();
        // As if another run took every file before this stash moved any.
        for entry in &refused.entries {
            std::fs::rename(&entry.to, &entry.from).expect("file back");
        }
        refused.entries.clear();
        refused.save_sealed(&sl).expect("rewritten as refused");
        assert!(etude_core::apply::has_undo_work(&refused, &sl));
        let words = [
            "pop",
            "--id",
            report.journal_id.as_str(),
            "--item",
            "missing",
        ]
        .map(str::to_owned);
        let (args, parsed) = parse_cli(&words);
        assert!(parsed.is_ok());
        let code = cmd_pop(&args);
        let folder_left = holding.exists();

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        unsafe { std::env::remove_var("ETUDE_JOURNAL_KEY") };
        assert_eq!(
            code,
            refuse(etude_cli_support::reason::Code::UnknownItem),
            "an item of a refused stash was not refused"
        );
        assert!(folder_left, "a pop of one item removed the stash's folder");
    }

    /// The same for a refused stash this pop waited on, with no folder left:
    /// the item it names is not one that stash has.
    #[test]
    fn an_item_pop_of_a_waited_on_refused_stash_is_refused() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_refused_waited_item_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("one.txt"), b"one").expect("first file");
        std::fs::write(root.join("two.txt"), b"two").expect("second file");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        unsafe { std::env::set_var("ETUDE_JOURNAL_KEY", "3c".repeat(32)) };
        let sl = sealer(false).expect("key from the environment");
        let report =
            etude_core::apply::apply(&stash_plan(&root), &test_binding_context(), Some(&sl), None)
                .expect("stash");
        let mut refused =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        for entry in &refused.entries {
            std::fs::rename(&entry.to, &entry.from).expect("file back");
        }
        std::fs::remove_dir(&refused.created_directories[0].path).expect("empty folder");
        refused.entries.clear();
        refused.save_sealed(&sl).expect("rewritten as refused");
        WAITED_ON
            .lock()
            .unwrap()
            .push((report.journal_id.clone(), None));
        let words = [
            "pop",
            "--id",
            report.journal_id.as_str(),
            "--item",
            "missing",
        ]
        .map(str::to_owned);
        let (args, parsed) = parse_cli(&words);
        assert!(parsed.is_ok());
        let code = cmd_pop(&args);

        WAITED_ON
            .lock()
            .unwrap()
            .retain(|(id, _)| id != &report.journal_id);
        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        unsafe { std::env::remove_var("ETUDE_JOURNAL_KEY") };
        assert_eq!(
            code,
            refuse(etude_cli_support::reason::Code::UnknownItem),
            "an item of a waited-on refused stash was not refused"
        );
    }

    /// A refusal that could be recorded only as held items reads as finished;
    /// pop still removes the empty holding folder instead of calling the stash
    /// already popped.
    #[test]
    fn popping_a_stash_whose_items_are_all_held_removes_its_empty_folder() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_held_folder_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("one.txt"), b"one").expect("first file");
        std::fs::write(root.join("two.txt"), b"two").expect("second file");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        unsafe { std::env::set_var("ETUDE_JOURNAL_KEY", "3c".repeat(32)) };
        let sl = sealer(false).expect("key from the environment");
        let report =
            etude_core::apply::apply(&stash_plan(&root), &test_binding_context(), Some(&sl), None)
                .expect("stash");
        let mut refused =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        assert_eq!(refused.created_directories.len(), 1);
        let holding = refused.created_directories[0].path.clone();
        // As if another run took every file before this stash moved any.
        for entry in &refused.entries {
            std::fs::rename(&entry.to, &entry.from).expect("file back");
        }
        for entry in &mut refused.entries {
            entry.state = etude_core::journal::EntryState::Held;
        }
        refused
            .save_sealed(&sl)
            .expect("rewritten with every item held");
        assert!(journal_is_fully_undone(&refused));
        assert!(etude_core::apply::has_undo_work(&refused, &sl));
        let words = ["pop", "--id", report.journal_id.as_str()].map(str::to_owned);
        let (args, parsed) = parse_cli(&words);
        assert!(parsed.is_ok());
        let code = cmd_pop(&args);
        let folder_left = holding.exists();

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        unsafe { std::env::remove_var("ETUDE_JOURNAL_KEY") };
        assert_eq!(code, ExitCode::from(1));
        assert!(!folder_left, "the empty holding folder was left");
    }

    /// A pop of one item answers for that item: an unknown item is refused
    /// before anything changes, and the empty folder stays for a whole pop.
    #[test]
    fn an_unknown_item_of_an_all_held_stash_changes_nothing() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_held_item_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("one.txt"), b"one").expect("first file");
        std::fs::write(root.join("two.txt"), b"two").expect("second file");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        unsafe { std::env::set_var("ETUDE_JOURNAL_KEY", "3c".repeat(32)) };
        let sl = sealer(false).expect("key from the environment");
        let report =
            etude_core::apply::apply(&stash_plan(&root), &test_binding_context(), Some(&sl), None)
                .expect("stash");
        let mut refused =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        assert_eq!(refused.created_directories.len(), 1);
        let holding = refused.created_directories[0].path.clone();
        // As if another run took every file before this stash moved any.
        for entry in &refused.entries {
            std::fs::rename(&entry.to, &entry.from).expect("file back");
        }
        for entry in &mut refused.entries {
            entry.state = etude_core::journal::EntryState::Held;
        }
        refused
            .save_sealed(&sl)
            .expect("rewritten with every item held");
        assert!(journal_is_fully_undone(&refused));
        assert!(etude_core::apply::has_undo_work(&refused, &sl));
        let words = [
            "pop",
            "--id",
            report.journal_id.as_str(),
            "--item",
            "no-such-item",
        ]
        .map(str::to_owned);
        let (args, parsed) = parse_cli(&words);
        assert!(parsed.is_ok());
        let code = cmd_pop(&args);
        let folder_left = holding.exists();

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        unsafe { std::env::remove_var("ETUDE_JOURNAL_KEY") };
        assert_eq!(
            code,
            refuse(etude_cli_support::reason::Code::UnknownItem),
            "an unknown item was not refused"
        );
        assert!(folder_left, "a pop of one item removed the stash's folder");
    }

    /// The same with a deadline still ahead and `--if-due`: nothing is left
    /// to wait for, so the folder goes now rather than "not due yet".
    #[test]
    fn an_if_due_pop_of_an_all_held_stash_before_its_deadline_removes_its_empty_folder() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_held_due_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("one.txt"), b"one").expect("first file");
        std::fs::write(root.join("two.txt"), b"two").expect("second file");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        unsafe { std::env::set_var("ETUDE_JOURNAL_KEY", "3c".repeat(32)) };
        let sl = sealer(false).expect("key from the environment");
        let report =
            etude_core::apply::apply(&stash_plan(&root), &test_binding_context(), Some(&sl), None)
                .expect("stash");
        let mut refused =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        assert_eq!(refused.created_directories.len(), 1);
        let holding = refused.created_directories[0].path.clone();
        // As if another run took every file before this stash moved any.
        for entry in &refused.entries {
            std::fs::rename(&entry.to, &entry.from).expect("file back");
        }
        for entry in &mut refused.entries {
            entry.state = etude_core::journal::EntryState::Held;
        }
        refused.metadata.expires_at = Some(now_secs() + 3600);
        refused
            .save_sealed(&sl)
            .expect("rewritten with every item held");
        assert!(journal_is_fully_undone(&refused));
        assert!(etude_core::apply::has_undo_work(&refused, &sl));
        let words = ["pop", "--id", report.journal_id.as_str(), "--if-due"].map(str::to_owned);
        let (args, parsed) = parse_cli(&words);
        assert!(parsed.is_ok());
        let code = cmd_pop(&args);
        let folder_left = holding.exists();

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        unsafe { std::env::remove_var("ETUDE_JOURNAL_KEY") };
        assert_eq!(code, ExitCode::from(1));
        assert!(!folder_left, "the empty holding folder was left");
    }

    /// The same, for a pop that waited on that stash while another run held
    /// it: it chose that very record, so it goes on to remove the folder
    /// rather than say another pop restored it.
    #[test]
    fn a_waiting_pop_of_a_stash_whose_items_are_all_held_removes_its_empty_folder() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_held_waited_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("one.txt"), b"one").expect("first file");
        std::fs::write(root.join("two.txt"), b"two").expect("second file");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        unsafe { std::env::set_var("ETUDE_JOURNAL_KEY", "3c".repeat(32)) };
        let sl = sealer(false).expect("key from the environment");
        let report =
            etude_core::apply::apply(&stash_plan(&root), &test_binding_context(), Some(&sl), None)
                .expect("stash");
        let mut refused =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        assert_eq!(refused.created_directories.len(), 1);
        let holding = refused.created_directories[0].path.clone();
        // As if another run took every file before this stash moved any.
        for entry in &refused.entries {
            std::fs::rename(&entry.to, &entry.from).expect("file back");
        }
        for entry in &mut refused.entries {
            entry.state = etude_core::journal::EntryState::Held;
        }
        refused
            .save_sealed(&sl)
            .expect("rewritten with every item held");
        assert!(journal_is_fully_undone(&refused));
        assert!(etude_core::apply::has_undo_work(&refused, &sl));
        let words = ["pop", "--id", report.journal_id.as_str()].map(str::to_owned);
        let (args, parsed) = parse_cli(&words);
        assert!(parsed.is_ok());
        WAITED_ON
            .lock()
            .unwrap()
            .push((report.journal_id.clone(), None));
        let code = cmd_pop(&args);
        WAITED_ON
            .lock()
            .unwrap()
            .retain(|(id, _)| id != &report.journal_id);
        let folder_left = holding.exists();

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        unsafe { std::env::remove_var("ETUDE_JOURNAL_KEY") };
        assert_eq!(code, ExitCode::from(1));
        assert!(!folder_left, "the empty holding folder was left");
    }

    /// When that folder cannot be removed, pop says so and exits 3: undo
    /// leaves such a folder without an error.
    #[test]
    fn popping_a_refused_stash_says_when_its_folder_cannot_be_removed() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_refused_kept_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("one.txt"), b"one").expect("first file");
        std::fs::write(root.join("two.txt"), b"two").expect("second file");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        unsafe { std::env::set_var("ETUDE_JOURNAL_KEY", "3c".repeat(32)) };
        let sl = sealer(false).expect("key from the environment");
        let report =
            etude_core::apply::apply(&stash_plan(&root), &test_binding_context(), Some(&sl), None)
                .expect("stash");
        let mut refused =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        assert_eq!(refused.created_directories.len(), 1);
        let holding = refused.created_directories[0].path.clone();
        // As if another run took every file before this stash moved any.
        for entry in &refused.entries {
            std::fs::rename(&entry.to, &entry.from).expect("file back");
        }
        refused.entries.clear();
        refused.save_sealed(&sl).expect("rewritten as refused");
        assert!(etude_core::apply::has_undo_work(&refused, &sl));
        let words = ["pop", "--id", report.journal_id.as_str()].map(str::to_owned);
        let (args, parsed) = parse_cli(&words);
        assert!(parsed.is_ok());
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o555)).unwrap();
        let code = cmd_pop(&args);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let folder_left = holding.exists();

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        unsafe { std::env::remove_var("ETUDE_JOURNAL_KEY") };
        assert_eq!(code, ExitCode::from(3));
        assert!(folder_left, "the folder could not have been removed");
    }

    /// A pop that waited on a stash which ended refused, but still names an
    /// empty folder it made, goes on to remove that folder when it chose that
    /// record. A pop that did not choose it stops and says how to remove it.
    #[test]
    fn a_waited_on_refused_stash_with_a_folder_is_left_to_the_pop() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_refused_waited_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("one.txt"), b"one").expect("first file");
        std::fs::write(root.join("two.txt"), b"two").expect("second file");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        let report = etude_core::apply::apply(
            &stash_plan(&root),
            &test_binding_context(),
            Some(&TestSeal),
            None,
        )
        .expect("stash");
        let mut refused =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &TestSeal).unwrap();
        for entry in &refused.entries {
            std::fs::rename(&entry.to, &entry.from).expect("file back");
        }
        refused.entries.clear();
        refused
            .save_sealed(&TestSeal)
            .expect("rewritten as refused");
        WAITED_ON
            .lock()
            .unwrap()
            .push((report.journal_id.clone(), None));
        // By ID, the pop chose that record, so it goes on and removes the
        // folder under its hold.
        let by_id = batches::Selector::Id(report.journal_id.clone());
        let chosen_by_id =
            restored_while_waiting(&by_id, Some(&refused), &[], u128::MAX, &TestSeal);
        // By folder, the pop never chooses a refused record: it stops, and
        // names the pop that removes the folder, rather than reaching on to
        // an older stash or saying nothing is stashed.
        let by_folder = batches::Selector::Root(root.clone());
        let not_chosen = restored_while_waiting(&by_folder, None, &[], u128::MAX, &TestSeal);
        let holding = refused.created_directories[0].path.clone();
        std::fs::remove_dir(&holding).expect("empty folder");
        let without_folder =
            restored_while_waiting(&by_id, Some(&refused), &[], u128::MAX, &TestSeal);

        WAITED_ON
            .lock()
            .unwrap()
            .retain(|(id, _)| id != &report.journal_id);
        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        assert_eq!(chosen_by_id, None, "the folder's cleanup was skipped");
        assert_eq!(
            not_chosen,
            Some(Waited::Refused {
                folder_left_by: Some(report.journal_id.clone())
            }),
            "a pop by folder went on past the refused stash"
        );
        assert_eq!(
            without_folder,
            Some(Waited::Refused {
                folder_left_by: None
            })
        );
    }

    /// A stash whose items were all left in place moved nothing, like a
    /// refused one: a pop by folder that waited on it names the pop that
    /// removes its folder, rather than saying another pop restored it.
    #[test]
    fn a_waited_on_all_held_stash_is_named_like_a_refused_one() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_held_waited_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("one.txt"), b"one").expect("first file");
        std::fs::write(root.join("two.txt"), b"two").expect("second file");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        let report = etude_core::apply::apply(
            &stash_plan(&root),
            &test_binding_context(),
            Some(&TestSeal),
            None,
        )
        .expect("stash");
        let mut refused =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &TestSeal).unwrap();
        for entry in &refused.entries {
            std::fs::rename(&entry.to, &entry.from).expect("file back");
        }
        for entry in &mut refused.entries {
            entry.state = etude_core::journal::EntryState::Held;
        }
        refused
            .save_sealed(&TestSeal)
            .expect("rewritten as refused");
        WAITED_ON
            .lock()
            .unwrap()
            .push((report.journal_id.clone(), None));
        // By ID, the pop chose that record, so it goes on and removes the
        // folder under its hold.
        let by_id = batches::Selector::Id(report.journal_id.clone());
        let chosen_by_id =
            restored_while_waiting(&by_id, Some(&refused), &[], u128::MAX, &TestSeal);
        // By folder, the pop never chooses a refused record: it stops, and
        // names the pop that removes the folder, rather than reaching on to
        // an older stash or saying nothing is stashed.
        let by_folder = batches::Selector::Root(root.clone());
        let not_chosen = restored_while_waiting(&by_folder, None, &[], u128::MAX, &TestSeal);
        let holding = refused.created_directories[0].path.clone();
        std::fs::remove_dir(&holding).expect("empty folder");
        let without_folder =
            restored_while_waiting(&by_id, Some(&refused), &[], u128::MAX, &TestSeal);

        WAITED_ON
            .lock()
            .unwrap()
            .retain(|(id, _)| id != &report.journal_id);
        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        assert_eq!(chosen_by_id, None, "the folder's cleanup was skipped");
        assert_eq!(
            not_chosen,
            Some(Waited::Refused {
                folder_left_by: Some(report.journal_id.clone())
            }),
            "a pop by folder went on past the refused stash"
        );
        assert_eq!(
            without_folder,
            Some(Waited::Refused {
                folder_left_by: None
            })
        );
    }

    #[test]
    fn an_already_restored_stash_is_not_selected_or_reported_as_live() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_restored_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("one.txt"), b"one").expect("first file");
        std::fs::write(root.join("two.txt"), b"two").expect("second file");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };

        etude_core::apply::apply(
            &stash_plan(&root),
            &test_binding_context(),
            Some(&TestSeal),
            None,
        )
        .expect("stash");
        let target = root.canonicalize().expect("canonical path");
        let mut journal = journal_for_root("stash", &TestSeal, &target)
            .0
            .expect("live journal");
        let r = etude_core::apply::undo(&mut journal, &TestSeal);
        assert!(r.error.is_none(), "unexpected undo error: {:?}", r.error);
        journal.save_sealed(&TestSeal).expect("resave journal");

        assert!(
            journal.path().unwrap().is_file(),
            "restore removed the journal"
        );
        assert_eq!(find_holding(&root), None, "holding directory survived pop");
        assert!(
            journal_for_root("stash", &TestSeal, &target).0.is_none(),
            "restored journal remained selectable"
        );
        let elsewhere = base.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("other folder");
        let elsewhere = elsewhere.canonicalize().expect("canonical other folder");
        assert_eq!(
            restorable_elsewhere(&elsewhere, &TestSeal),
            None,
            "restored root was still reported as live"
        );
        // A holding folder with no live record, as `--no-journal` leaves, is not
        // a stash pop can restore, so status must not point at it.
        std::fs::create_dir(root.join(".stash-0-unrecorded")).expect("holding");
        assert!(find_holding(&root).is_some());
        assert_eq!(
            restorable_elsewhere(&elsewhere, &TestSeal),
            None,
            "a folder pop cannot restore was offered"
        );

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
    }

    /// A stash elsewhere as `restorable_elsewhere` gives it for `n` stashes,
    /// when every live record there is one pop can restore.
    fn at(root: &Path, n: usize) -> Elsewhere {
        let quoted = etude_cli_support::quoted_path(root);
        let step = if n == 1 {
            format!("stash pop {quoted}")
        } else {
            format!("stash pop {quoted} --latest")
        };
        Elsewhere {
            root: root.to_path_buf(),
            n,
            step,
        }
    }

    #[test]
    fn status_points_at_a_stash_in_another_folder_instead_of_denying_it() {
        // The bug: stash a folder, ask for status somewhere else, and status
        // said "Nothing stashed". That is a denial of something `stash pop`
        // would happily restore.
        let here = Path::new("/tmp/here");
        let plain = nothing_here(here, None);
        assert_eq!(plain, "Nothing stashed in /tmp/here.");
        assert!(
            !plain.contains("stash pop"),
            "offered pop with nothing to pop"
        );

        let told = nothing_here(here, Some(&at(Path::new("/tmp/there"), 1)));
        assert!(told.starts_with("Nothing stashed in /tmp/here."));
        assert!(
            told.contains("/tmp/there"),
            "did not say where the stash is"
        );
        assert!(told.contains("stash pop"), "did not say how to get it back");
    }

    #[test]
    fn status_steps_for_another_folder_paste_as_one_word() {
        // A space split the printed step into two arguments, and pop refused it.
        // A control character went to the terminal raw.
        let told = nothing_here(
            Path::new("/tmp/here"),
            Some(&at(Path::new("/tmp/my desk"), 1)),
        );
        assert!(told.contains("  See it with: stash status '/tmp/my desk'\n"));
        assert!(told.ends_with("  Restore it with: stash pop '/tmp/my desk'"));

        let told = nothing_here(
            Path::new("/tmp/h\u{1b}ere"),
            Some(&at(Path::new("/tmp/bad\u{1b}[31mname"), 1)),
        );
        assert!(
            !told.contains('\u{1b}'),
            "a raw escape reached the terminal"
        );
        assert!(told.starts_with("Nothing stashed in /tmp/h?ere."));
        assert!(told.contains("There is a stash in /tmp/bad?[31mname."));
        assert!(told.ends_with(r"Restore it with: stash pop $'/tmp/bad\x1b[31mname'"));
    }

    #[test]
    fn status_without_an_undo_record_says_where_the_items_are_and_offers_no_pop() {
        let told = unrecorded_here(
            Path::new("/tmp/bad\u{1b}[31mname"),
            Path::new("/tmp/bad\u{1b}[31mname/.stash-0-x"),
            2,
            Some(("2 hours ago".to_owned(), true)),
            &Found::Nothing,
        );
        assert!(
            !told.contains('\u{1b}'),
            "a raw escape reached the terminal"
        );
        assert!(
            !told
                .replace("so stash pop cannot", "")
                .contains("stash pop"),
            "offered a pop that cannot work"
        );
        assert!(told.starts_with(
            "\n2 items stashed from /tmp/bad?[31mname.\n  OVERDUE since 2 hours ago.\n"
        ));
        assert!(told.contains("so stash pop cannot restore it.\n"));
        assert!(told.ends_with(
            "The items are in: $'/tmp/bad\\x1b[31mname/.stash-0-x'\nMove them back by hand."
        ));
        let told = unrecorded_here(
            Path::new("/tmp/d"),
            Path::new("/tmp/d/.stash-0-x"),
            1,
            None,
            &Found::Nothing,
        );
        assert!(told.contains("1 item stashed from /tmp/d.\n  No deadline set.\n"));
        assert!(told.contains("\n\nNo undo record matches this stash, so stash pop cannot restore it.\nThe items are in: '/tmp/d/.stash-0-x'\n"));

        // A record names a holding folder of this name in another folder, but
        // this one is not the folder it made: a copy, or one from another volume.
        let told = unrecorded_here(
            Path::new("/tmp/d"),
            Path::new("/tmp/d/.stash-0-x"),
            1,
            None,
            &Found::NotThisOne(PathBuf::from("/tmp/old place")),
        );
        assert!(told.contains("No undo record matches this stash, so stash pop cannot restore it.\nAn undo record names '/tmp/old place', but this holding folder is not the one it recorded.\nThe items are in: '/tmp/d/.stash-0-x'\nMove them back by hand."));
        assert!(
            !told
                .replace("so stash pop cannot", "")
                .contains("stash pop")
        );
    }

    #[test]
    fn status_on_a_moved_folder_names_where_it_was_and_the_way_back() {
        let moved = |way_back| MovedHere {
            from: PathBuf::from("/tmp/my desk's"),
            id: "1-2-0-ab".to_owned(),
            way_back,
        };
        let here = Path::new("/tmp/bad\u{1b}name");
        let holding = here.join(".stash-0-x");
        let told = unrecorded_here(
            here,
            &holding,
            1,
            None,
            &Found::Moved(moved(WayBack::Clear)),
        );
        assert!(
            !told.contains('\u{1b}'),
            "a raw escape reached the terminal"
        );
        assert!(
            !told.contains("no undo record"),
            "denied a record that exists"
        );
        assert!(told.contains(
            "This stash was made in '/tmp/my desk'\\''s', and that folder has moved here.\n"
        ));
        assert!(told.contains("Move it back with: mv $'/tmp/bad\\x1bname' '/tmp/my desk'\\''s'\n"));
        assert!(told.ends_with("Then restore it with: stash pop --id 1-2-0-ab"));

        for way_back in [WayBack::Taken, WayBack::NoParent] {
            let told = unrecorded_here(here, &holding, 1, None, &Found::Moved(moved(way_back)));
            assert!(!told.contains("mv "), "offered a move that cannot work");
            assert!(
                !told.contains("stash pop"),
                "offered a pop that cannot work"
            );
            assert!(told.ends_with("Its operation id is 1-2-0-ab."));
        }
    }

    #[test]
    fn status_headline_does_not_count_a_record_whose_items_are_not_here() {
        assert_eq!(
            status_headline(&[0], &[false]),
            "1 operation names this folder but holds nothing here."
        );
        assert_eq!(
            status_headline(&[2, 0, 0], &[true, false, false]),
            "2 items in 1 operation stashed from the selected folder.\n2 operations name this folder but hold nothing here."
        );
        assert_eq!(
            status_headline(&[1, 2], &[true, true]),
            "3 items in 2 operations stashed from the selected folder."
        );
    }

    #[test]
    fn status_on_a_holding_folder_moved_alone_offers_no_move_and_no_pop() {
        // The holding folder was moved into an unrelated folder: moving that
        // folder to the old place would not restore anything.
        let record = MovedHere {
            from: PathBuf::from("/tmp/my desk's"),
            id: "1-2-0-ab".to_owned(),
            way_back: WayBack::Clear,
        };
        let told = unrecorded_here(
            Path::new("/tmp/other"),
            Path::new("/tmp/other/.stash-0-x"),
            2,
            None,
            &Found::HoldingOnly(record),
        );
        assert!(told.contains(
            "This stash was made in '/tmp/my desk'\\''s', and only its holding folder is here, so stash pop cannot restore it.\nThe items are in: '/tmp/other/.stash-0-x'\nMove them back by hand."
        ));
        assert!(!told.contains("mv "));
        assert!(
            !told
                .replace("so stash pop cannot", "")
                .contains("stash pop")
        );
    }

    #[test]
    fn a_record_whose_items_cannot_be_restored_says_why_and_offers_no_step() {
        for place in [
            Place::Gone,
            Place::NotTheItems,
            Place::HoldingReplaced,
            Place::Away,
        ] {
            let why = place.why_not().expect("a reason");
            assert!(
                why.ends_with("so stash pop cannot restore it.")
                    || why.ends_with("so stash pop cannot restore it here.")
            );
        }
        assert_eq!(Place::Here.why_not(), None);
        assert_eq!(Place::Home.why_not(), None);
    }

    #[test]
    fn status_restores_the_newest_when_another_folder_holds_two_stashes() {
        // A bare `stash pop FOLDER` refuses when FOLDER holds two stashes, so
        // the step it prints must not be that one.
        let told = nothing_here(
            Path::new("/tmp/here"),
            Some(&at(Path::new("/tmp/my desk"), 2)),
        );
        assert!(told.contains("  There are 2 stashes in /tmp/my desk.\n"));
        assert!(told.contains("  See them with: stash status '/tmp/my desk'\n"));
        assert!(told.ends_with("  Restore the newest with: stash pop '/tmp/my desk' --latest"));
    }

    #[test]
    fn a_holding_directory_is_recognised_and_an_ordinary_one_is_not() {
        // find_holding is what decides whether a folder counts as stashed, in
        // the current directory and in the one status now points at.
        let root = std::env::temp_dir().join(format!("stash-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Screenshots")).unwrap();
        assert_eq!(
            find_holding(&root),
            None,
            "an ordinary folder read as a stash"
        );

        std::fs::create_dir_all(root.join(holding_name(Some(1_800_000_000)))).unwrap();
        assert_eq!(
            find_holding(&root)
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())),
            Some(".stash-1800000000".to_string())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_deadline_round_trips_through_the_directory_name() {
        // The deadline lives in the name, so this IS the storage layer.
        let name = holding_name(Some(1_800_000_000));
        assert_eq!(deadline_of(&name), Some(1_800_000_000));
        assert_eq!(
            deadline_of(&holding_name(None)),
            None,
            "0 should read as no deadline"
        );
        assert_eq!(
            deadline_of("Screenshots"),
            None,
            "an ordinary folder read as a stash"
        );
    }

    #[test]
    fn apply_exit_code_maps_refusals_and_failures() {
        let collision = etude_core::apply::ApplyError::DestinationCollision(PathBuf::from("x"));
        let io = etude_core::apply::ApplyError::Io(std::io::Error::other("x"));
        assert_eq!(apply_exit_code(&collision), ExitCode::from(2));
        assert_eq!(apply_exit_code(&io), ExitCode::from(3));
    }

    fn sample_entry(moved: bool) -> etude_core::journal::Entry {
        etude_core::journal::Entry {
            from: PathBuf::from("/tmp/a"),
            to: PathBuf::from("/tmp/b"),
            method: etude_core::journal::Method::Rename,
            size: 1,
            mtime_secs: 0,
            inode: 0,
            edge_hash: 0,
            state: if moved {
                etude_core::journal::EntryState::Moved
            } else {
                etude_core::journal::EntryState::Planned
            },
            tag: None,
        }
    }

    #[test]
    fn journal_is_fully_undone_when_no_entry_is_done() {
        use etude_core::journal::{Entry, EntryState, Metadata};
        let undone = etude_core::Journal {
            id: "t".into(),
            tool: "stash".into(),
            root: PathBuf::from("/tmp"),
            entries: vec![
                Entry {
                    state: EntryState::Reversed,
                    ..sample_entry(false)
                },
                Entry {
                    state: EntryState::Reversed,
                    ..sample_entry(false)
                },
            ],
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Metadata::default(),
        };
        assert!(journal_is_fully_undone(&undone));

        let stopped = etude_core::Journal {
            id: "t".into(),
            tool: "stash".into(),
            root: PathBuf::from("/tmp"),
            entries: vec![sample_entry(false), sample_entry(false)],
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Metadata {
                stopped_before: Some(0),
                ..Metadata::default()
            },
        };
        assert!(journal_is_fully_undone(&stopped));

        let missing_open = etude_core::Journal {
            id: "t".into(),
            tool: "stash".into(),
            root: PathBuf::from("/tmp"),
            entries: vec![sample_entry(false), sample_entry(false)],
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Metadata::default(),
        };
        assert!(!journal_is_fully_undone(&missing_open));

        let pending = etude_core::Journal {
            id: "t".into(),
            tool: "stash".into(),
            root: PathBuf::from("/tmp"),
            entries: vec![sample_entry(false), sample_entry(true)],
            created_directories: Vec::new(),
            validated_directories: Vec::new(),
            progress_tail_damaged: false,
            metadata: Metadata::default(),
        };
        assert!(!journal_is_fully_undone(&pending));
    }

    /// Every flag a command reads is in the help, and every misspelling is
    /// refused. sweep grew this guard after --map shipped undocumented; stash
    /// gets it the same week --if-due shipped as an automation contract --
    /// a contract a tool cannot offer while accepting typos of it.
    #[test]
    fn every_stash_flag_is_documented_and_typos_refuse() {
        for (_, flags) in COMMAND_FLAGS {
            for (f, _) in *flags {
                assert!(
                    USAGE.contains(*f),
                    "{f} is accepted but undocumented in `stash help`"
                );
            }
        }
        let check_flags = |_: &str, words: &[String]| parse_cli(words).1;
        assert!(check_flags("pop", &["pop".into(), "--ifdue".into()]).is_err());
        assert!(check_flags("status", &["status".into(), "--al".into()]).is_err());
        assert!(check_flags("pop", &["pop".into(), "--if-due".into()]).is_ok());
        assert!(
            check_flags(
                "status",
                &["status".into(), "--all".into(), "--paths".into()]
            )
            .is_ok()
        );
    }

    /// The ISO renderer against known fixed points, including a leap year.
    #[test]
    fn iso_rendering_matches_known_dates() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(951_827_696), "2000-02-29T12:34:56Z");
        assert_eq!(iso_utc(1_787_519_993), "2026-08-23T21:19:53Z");
        // day rollover, both sides of midnight
        assert_eq!(iso_utc(86_399), "1970-01-01T23:59:59Z");
        assert_eq!(iso_utc(86_400), "1970-01-02T00:00:00Z");
        // a non-leap century (2100 is not a leap year) and a far-future date
        assert_eq!(iso_utc(4_107_542_400), "2100-03-01T00:00:00Z");
        assert_eq!(iso_utc(4_107_456_000), "2100-02-28T00:00:00Z");
    }

    /// Every clock branch, without a stash, a key, or a real clock.
    #[test]
    fn pop_clock_covers_every_branch() {
        // no deadline: always pops
        assert_eq!(pop_clock(None, 100, true), ClockDecision::Pop);
        assert_eq!(pop_clock(None, 100, false), ClockDecision::Pop);
        // exactly due, and past due: pops, --if-due or not
        assert_eq!(pop_clock(Some(100), 100, true), ClockDecision::Pop);
        assert_eq!(pop_clock(Some(100), 200, true), ClockDecision::Pop);
        assert_eq!(pop_clock(Some(100), 200, false), ClockDecision::Pop);
        // early + --if-due: refused
        assert!(matches!(
            pop_clock(Some(1000), 100, true),
            ClockDecision::RefuseEarly { .. }
        ));
        // early + plain: notice, still pops
        assert!(matches!(
            pop_clock(Some(1000), 100, false),
            ClockDecision::NoticeEarly { due: 1000, .. }
        ));
        // the one-second-early boundary rounds up to a minute, never "0"
        if let ClockDecision::RefuseEarly { human } = pop_clock(Some(100), 99, true) {
            assert_eq!(human, "1 minute");
        } else {
            panic!("one second early was not refused");
        }
    }

    /// The disclosure gate answers on the tty alone, before any keychain.
    ///
    /// It once ran after sealer(), so a caller with no key got the
    /// wrong refusal. This drives both branches with an explicit tty and needs
    /// no keychain -- the regression the ordering bug demanded.
    #[test]
    fn the_paths_gate_refuses_a_non_terminal_and_needs_no_keychain() {
        assert!(
            paths_gate(true, false).is_err(),
            "--paths from a pipe was allowed"
        );
        let msg = paths_gate(true, false).unwrap_err();
        assert!(
            msg.contains("person at a terminal"),
            "the refusal lost its reason"
        );
        assert!(
            paths_gate(true, true).is_ok(),
            "--paths at a terminal was refused"
        );
        assert!(
            paths_gate(false, false).is_ok(),
            "redacted --all from a pipe was refused"
        );
    }

    #[test]
    fn the_folder_is_reported_clear_only_when_nothing_was_left_behind() {
        use etude_core::apply::ApplyReport;
        let moved = ApplyReport {
            moved: 4,
            ..Default::default()
        };
        assert!(folder_is_clear(&moved));
        for left_behind in [
            ApplyReport {
                moved: 3,
                held_cross_volume: 1,
                ..Default::default()
            },
            ApplyReport {
                moved: 3,
                held_tagged: 1,
                ..Default::default()
            },
            ApplyReport {
                moved: 4,
                tagged_not_returned: 1,
                ..Default::default()
            },
            ApplyReport {
                moved: 3,
                hold_record_failed: 1,
                ..Default::default()
            },
        ] {
            assert!(!folder_is_clear(&left_behind), "{left_behind:?}");
        }
    }

    #[test]
    fn pop_and_gc_guard_stopped_zero_and_nonempty_holding_dir() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_stopped_zero_gc_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("one.txt"), b"one").expect("file");
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        unsafe { std::env::set_var("ETUDE_JOURNAL_KEY", "3c".repeat(32)) };
        let sl = sealer(false).expect("key from the environment");

        let bind_one = |folder: &Path, group_name: String| {
            let folder = folder.canonicalize().expect("folder");
            let members = vec![folder.join("one.txt")];
            let out = scan::scan(
                &folder,
                &ScanConfig {
                    depth: 1,
                    allow_sync: true,
                    whole_units: true,
                    include_tagged: true,
                    ..Default::default()
                },
            )
            .expect("fixture scan");
            let proposal = Plan::with_groups(
                &out,
                vec![Group {
                    name: group_name,
                    signal: Signal::Collected { count: 1 },
                    members,
                    accepted: true,
                }],
            );
            etude_core::plan::BoundPlan::from_plan(proposal, test_binding_context())
                .expect("bound fixture")
        };

        // 1. stopped_before == Some(0) with Planned entries and a future --for deadline
        //    is treated as moved_nothing on whole pop, --if-due, and --file.
        let due_group = format!(".stash-{}", now_secs() + 7 * 86_400);
        let report = etude_core::apply::apply(
            &bind_one(&root, due_group),
            &test_binding_context(),
            Some(&sl),
            None,
        )
        .expect("stash");
        let mut stopped =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        let holding = stopped.created_directories[0].path.clone();
        std::fs::rename(&stopped.entries[0].to, &stopped.entries[0].from).unwrap();
        std::fs::remove_dir(&holding).unwrap();
        stopped.entries[0].state = etude_core::journal::EntryState::Planned;
        stopped.metadata.stopped_before = Some(0);
        stopped.save_sealed(&sl).unwrap();

        for words in [
            vec!["pop", "--id", report.journal_id.as_str()],
            vec!["pop", "--id", report.journal_id.as_str(), "--if-due"],
        ] {
            let owned = words.into_iter().map(str::to_owned).collect::<Vec<_>>();
            let (args, parsed) = parse_cli(&owned);
            assert!(parsed.is_ok());
            assert_eq!(cmd_pop(&args), ExitCode::from(1));
        }
        let item_words = [
            "pop",
            "--id",
            report.journal_id.as_str(),
            "--file",
            "one.txt",
        ]
        .map(str::to_owned);
        let (args, parsed) = parse_cli(&item_words);
        assert!(parsed.is_ok());
        assert_eq!(
            cmd_pop(&args),
            refuse(etude_cli_support::reason::Code::UnknownItem)
        );
        let _ = std::fs::remove_file(stopped.path().unwrap());

        // 2. purge_plan keeps the undo record and marks incomplete when remove_dir fails.
        let report = etude_core::apply::apply(
            &bind_one(&root, ".stash-0".to_owned()),
            &test_binding_context(),
            Some(&sl),
            None,
        )
        .expect("ttl stash");
        let mut journal =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        journal.metadata.expires_at = Some(now_secs().saturating_sub(60));
        journal.metadata.reason = Some("ttl".into());
        journal.save_sealed(&sl).unwrap();
        let journal_path = journal.path().unwrap();
        let holding = batches::holding(&journal).unwrap();
        let stray = holding.join("stray.txt");
        std::fs::write(&stray, b"keep me").unwrap();
        let journal_id = report.journal_id.clone();
        assert_eq!(
            gc_plan(journal, &sl).err(),
            Some("its holding folder contains unrecorded items")
        );
        std::fs::remove_file(&stray).unwrap();
        let journal = etude_core::Journal::load_sealed_exact("stash", &journal_id, &sl).unwrap();
        let mut plan = gc_plan(journal, &sl).expect("expired ttl batch");
        std::fs::write(&stray, b"keep me").unwrap();
        let purge = purge_plan(&mut plan, false, &sl);
        assert!(!purge.complete);
        assert_eq!(purge.items, 0);
        assert!(stray.exists(), "purge_plan deleted stray file");
        assert!(
            plan.journal.entries[0].to.exists(),
            "purge_plan deleted recorded file after stray check failed"
        );
        assert!(
            journal_path.exists(),
            "purge_plan deleted journal when holding dir had stray file"
        );

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        unsafe { std::env::remove_var("ETUDE_JOURNAL_KEY") };
    }

    #[test]
    fn held_file_needed_matches_copy_unlink_by_recorded_origin_inode() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_copy_unlink_inode_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let state = base.join("state");
        let held = base.join("dst/.stash-0/secret.txt");
        let origin = base.join("src/secret.txt");
        let sorted = base.join("src/Sorted/secret.txt");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(held.parent().unwrap()).unwrap();
        std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
        std::fs::write(&held, b"held").unwrap();
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };

        let sweep_journal = etude_core::Journal {
            id: "1795900000000000001-1-0-ab".into(),
            tool: "sweep".into(),
            root: base.join("src"),
            entries: vec![etude_core::journal::Entry {
                from: sorted,
                to: origin.clone(),
                method: etude_core::journal::Method::Rename,
                size: 4,
                mtime_secs: 0,
                inode: 11_111,
                edge_hash: 0,
                state: etude_core::journal::EntryState::Moved,
                tag: None,
            }],
            ..Default::default()
        };
        sweep_journal.save_sealed(&TestSeal).unwrap();

        let others = etude_core::apply::OtherLiveJournals::load_excluding(
            "stash",
            "1795900000000000002-1-0-cd",
            &TestSeal,
        );
        let held_meta = std::fs::symlink_metadata(&held).unwrap();
        assert!(held_file_needed(
            &held,
            &origin,
            &held_meta,
            Some(11_111),
            false,
            &others
        ));
        assert!(!held_file_needed(
            &held,
            &origin,
            &held_meta,
            Some(22_222),
            false,
            &others
        ));

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
    }

    #[cfg(unix)]
    #[test]
    fn purge_item_tracks_partial_removal_via_remove_dir_all() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!(
            "stash_purge_partial_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("dir");
        let one = root.join("one");
        let two = root.join("two");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        std::fs::write(one.join("file.txt"), b"1").unwrap();
        std::fs::write(two.join("file.txt"), b"2").unwrap();
        // Lock whichever directory `read_dir` visits second so `remove_dir_all`
        // deterministically removes the first entry before failing on the second.
        let order: Vec<PathBuf> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(order.len(), 2);
        let first = &order[0];
        let locked = &order[1];
        std::fs::set_permissions(locked, std::fs::Permissions::from_mode(0o555)).unwrap();

        let err = purge_item(&root).unwrap_err();
        std::fs::set_permissions(locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(err.may_have_removed_entries);
        assert!(!first.exists());
        assert!(locked.join("file.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restored_while_waiting_reports_removed_when_waited_record_is_unlinked() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_waited_removed_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let state = base.join("state");
        let root1 = base.join("older");
        let root2 = base.join("newer");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root1).unwrap();
        std::fs::create_dir_all(&root2).unwrap();
        std::fs::write(root1.join("a.txt"), b"a").unwrap();
        std::fs::write(root2.join("b.txt"), b"b").unwrap();
        let canon1 = root1.canonicalize().unwrap();
        let canon2 = root2.canonicalize().unwrap();
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };

        let id1 = "1795900000000000001-1-0-aa".to_owned();
        let id2 = "1795900000000000002-1-0-bb".to_owned();
        let mk = |id: &str, root: &PathBuf| etude_core::Journal {
            id: id.to_owned(),
            tool: "stash".into(),
            root: root.clone(),
            entries: vec![etude_core::journal::Entry {
                from: root.join("item.txt"),
                to: root.join(".stash-0/item.txt"),
                method: etude_core::journal::Method::Rename,
                size: 1,
                mtime_secs: 0,
                inode: 0,
                edge_hash: 0,
                state: etude_core::journal::EntryState::Moved,
                tag: None,
            }],
            ..Default::default()
        };
        let older = mk(&id1, &canon1);
        let older_for_root2 = mk(&id1, &canon2);
        let newer = mk(&id2, &canon2);
        older.save_sealed(&TestSeal).unwrap();
        newer.save_sealed(&TestSeal).unwrap();

        WAITED_ON
            .lock()
            .unwrap()
            .push((id2.clone(), Some(canon2.clone())));
        std::fs::remove_file(batches::record_path(&id2).unwrap()).unwrap();

        assert_eq!(
            restored_while_waiting(
                &batches::Selector::Latest(None),
                Some(&older),
                &[],
                u128::MAX,
                &TestSeal,
            ),
            Some(Waited::Removed(id2.clone()))
        );
        // An unrelated vanishing journal must NOT block a folder-scoped pop whose own stash exists.
        assert_eq!(
            restored_while_waiting(
                &batches::Selector::Root(root1.clone()),
                Some(&older),
                &[],
                u128::MAX,
                &TestSeal,
            ),
            None
        );
        assert_eq!(
            restored_while_waiting(
                &batches::Selector::Latest(Some(root1.clone())),
                Some(&older),
                &[],
                u128::MAX,
                &TestSeal,
            ),
            None
        );
        // When the vanishing journal IS for the requested folder, report it removed—
        // even when an older stash of that same folder remains (so `stash pop <folder>`
        // does not silently restore the older stash).
        assert_eq!(
            restored_while_waiting(
                &batches::Selector::Root(root2.clone()),
                None,
                &[],
                u128::MAX,
                &TestSeal,
            ),
            Some(Waited::Removed(id2.clone()))
        );
        assert_eq!(
            restored_while_waiting(
                &batches::Selector::Root(root2.clone()),
                Some(&older_for_root2),
                &[],
                u128::MAX,
                &TestSeal,
            ),
            Some(Waited::Removed(id2.clone()))
        );
        assert_eq!(
            restored_while_waiting(
                &batches::Selector::Latest(Some(root2.clone())),
                None,
                &[],
                u128::MAX,
                &TestSeal,
            ),
            Some(Waited::Removed(id2.clone()))
        );
        // An older vanished journal in the same folder must NOT mask a SameTime tie
        // between two newer live stashes in that folder.
        let tie_a = "1795900000000000005-1-0-cc".to_owned();
        let tie_b = "1795900000000000005-2-0-dd".to_owned();
        assert_eq!(
            restored_while_waiting(
                &batches::Selector::Latest(Some(root2.clone())),
                None,
                &[tie_a, tie_b],
                u128::MAX,
                &TestSeal,
            ),
            None
        );
        // Conversely, a vanished journal at least as new as the tied live stashes still reports removed.
        let older_tie_a = "1795900000000000002-1-0-ee".to_owned();
        let older_tie_b = "1795900000000000002-2-0-ff".to_owned();
        assert_eq!(
            restored_while_waiting(
                &batches::Selector::Latest(Some(root2.clone())),
                None,
                &[older_tie_a, older_tie_b],
                u128::MAX,
                &TestSeal,
            ),
            Some(Waited::Removed(id2.clone()))
        );
        assert_eq!(
            restored_while_waiting(
                &batches::Selector::Id(id2.clone()),
                None,
                &[],
                u128::MAX,
                &TestSeal,
            ),
            Some(Waited::Removed(id2.clone()))
        );
        assert_eq!(
            restored_while_waiting(
                &batches::Selector::Id(id1.clone()),
                Some(&older),
                &[],
                u128::MAX,
                &TestSeal,
            ),
            None
        );

        WAITED_ON.lock().unwrap().retain(|(id, _)| id != &id2);
        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
    }

    /// Two stashes for choosing tests: an older one of `first` and a newer one
    /// of `second`, each a live record in a fresh state folder.
    struct TwoStashes {
        base: PathBuf,
        older: etude_core::Journal,
        newer: etude_core::Journal,
    }

    impl TwoStashes {
        fn new(name: &str, same_folder: bool) -> Self {
            let base = std::env::temp_dir().join(format!(
                "stash_{name}_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let _ = std::fs::remove_dir_all(&base);
            let first = base.join("first");
            let second = if same_folder {
                first.clone()
            } else {
                base.join("second")
            };
            std::fs::create_dir_all(&first).unwrap();
            std::fs::create_dir_all(&second).unwrap();
            unsafe { std::env::set_var("ETUDE_STATE_DIR", base.join("state")) };
            let mk = |id: &str, root: PathBuf| etude_core::Journal {
                id: id.to_owned(),
                tool: "stash".into(),
                entries: vec![etude_core::journal::Entry {
                    from: root.join("item.txt"),
                    to: root.join(format!(".stash-{id}/item.txt")),
                    method: etude_core::journal::Method::Rename,
                    size: 1,
                    mtime_secs: 0,
                    inode: 0,
                    edge_hash: 0,
                    state: etude_core::journal::EntryState::Moved,
                    tag: None,
                }],
                root,
                ..Default::default()
            };
            let older = mk("1795900000000000001-1-0-aa", first.canonicalize().unwrap());
            let newer = mk("1795900000000000002-1-0-bb", second.canonicalize().unwrap());
            older.save_sealed(&TestSeal).unwrap();
            newer.save_sealed(&TestSeal).unwrap();
            batches::forget_seen();
            TwoStashes { base, older, newer }
        }

        /// Remove the newer stash's record just after the store is listed and
        /// before that record is read, as a `stash gc` running then would.
        fn remove_newer_once_listed(&self) {
            let record = batches::record_path(&self.newer.id).unwrap();
            let id = self.newer.id.clone();
            *batches::BEFORE_READ.lock().unwrap() = Some(Box::new(move |listed| {
                if listed == id {
                    let _ = std::fs::remove_file(&record);
                }
            }));
        }

        fn choose(&self, selector: batches::Selector) -> (Option<String>, Option<Waited>) {
            let chosen = select_waiting(&selector, &TestSeal).unwrap();
            let waited =
                restored_while_waiting(&selector, chosen.as_ref(), &[], u128::MAX, &TestSeal);
            (chosen.map(|journal| journal.id), waited)
        }
    }

    impl Drop for TwoStashes {
        fn drop(&mut self) {
            *batches::BEFORE_READ.lock().unwrap() = None;
            batches::forget_seen();
            WAITED_ON.lock().unwrap().clear();
            let _ = std::fs::remove_dir_all(&self.base);
            unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        }
    }

    #[test]
    fn pop_by_folder_chooses_its_stash_when_another_folders_record_goes_while_choosing() {
        let _g = lock();
        let s = TwoStashes::new("other_gone", false);
        let first = s.older.root.clone();
        // The other folder's record goes before this pop ever read it.
        s.remove_newer_once_listed();
        assert_eq!(
            s.choose(batches::Selector::Root(first.clone())),
            (Some(s.older.id.clone()), None)
        );
        assert_eq!(
            s.choose(batches::Selector::Latest(Some(first.clone()))),
            (Some(s.older.id.clone()), None)
        );
        drop(s);

        // The other folder's record goes after this pop read it once.
        let s = TwoStashes::new("other_gone_read", false);
        batches::survey(&TestSeal).unwrap();
        s.remove_newer_once_listed();
        assert_eq!(
            s.choose(batches::Selector::Root(s.older.root.clone())),
            (Some(s.older.id.clone()), None)
        );
    }

    #[test]
    fn pop_does_not_go_on_to_an_older_stash_when_the_newer_record_goes_while_choosing() {
        let _g = lock();
        // --latest: any folder's newer record may have been the one to restore,
        // read or not.
        let s = TwoStashes::new("latest_gone", false);
        s.remove_newer_once_listed();
        assert_eq!(
            s.choose(batches::Selector::Latest(None)),
            (
                Some(s.older.id.clone()),
                Some(Waited::Removed(s.newer.id.clone()))
            )
        );
        drop(s);

        // A pop of the folder whose newer record goes after this pop read it.
        let s = TwoStashes::new("same_folder_gone", true);
        let folder = s.older.root.clone();
        batches::survey(&TestSeal).unwrap();
        s.remove_newer_once_listed();
        assert_eq!(
            s.choose(batches::Selector::Root(folder.clone())),
            (
                Some(s.older.id.clone()),
                Some(Waited::Removed(s.newer.id.clone()))
            )
        );
        assert_eq!(
            s.choose(batches::Selector::Latest(Some(folder))),
            (
                Some(s.older.id.clone()),
                Some(Waited::Removed(s.newer.id.clone()))
            )
        );
    }

    #[test]
    fn gc_json_reports_partial_directory_deletion_bytes_and_flag() {
        let batch = gc_batch_json(
            "id1",
            0,
            512,
            false,
            Some(123),
            "null".into(),
            false,
            2,
            vec![],
        );
        assert!(batch.contains("\"partial_delete\":true"), "{batch}");
        assert!(batch.contains("\"partial_items\":2"), "{batch}");
        assert!(batch.contains("\"bytes\":512"), "{batch}");
        assert!(!batch.contains("bytes_complete"), "{batch}");

        let clean_batch = gc_batch_json(
            "id0",
            1,
            128,
            false,
            Some(123),
            "null".into(),
            true,
            0,
            vec![],
        );
        assert!(
            clean_batch.contains("\"partial_delete\":false"),
            "{clean_batch}"
        );
        assert!(!clean_batch.contains("partial_items"), "{clean_batch}");

        let summary = gc_summary_json(false, 0, 1, 0, 512, false, vec![batch], &[], &[]);
        assert!(summary.contains("\"partial_batches\":1"), "{summary}");
        assert!(summary.contains("\"freed_bytes\":512"), "{summary}");
        assert!(!summary.contains("freed_bytes_complete"), "{summary}");

        let unknown_batch = gc_batch_json(
            "id2",
            0,
            0,
            true,
            Some(123),
            "null".into(),
            false,
            1,
            vec![],
        );
        assert!(
            unknown_batch.contains("\"partial_items\":1"),
            "{unknown_batch}"
        );
        assert!(unknown_batch.contains("\"bytes\":0"), "{unknown_batch}");
        assert!(
            unknown_batch.contains("\"bytes_complete\":false"),
            "{unknown_batch}"
        );
        let unknown_summary =
            gc_summary_json(false, 0, 1, 0, 0, true, vec![unknown_batch], &[], &[]);
        assert!(
            unknown_summary.contains("\"freed_bytes\":0"),
            "{unknown_summary}"
        );
        assert!(
            unknown_summary.contains("\"freed_bytes_complete\":false"),
            "{unknown_summary}"
        );

        let partial_lazy = purged_expired_json(
            true,
            LazyPurge {
                partial_batches: 1,
                freed_bytes: 512,
                skipped: 1,
                ..Default::default()
            },
        );
        assert!(
            partial_lazy.contains("\"partial_batches\":1"),
            "{partial_lazy}"
        );
        assert!(
            partial_lazy.contains("\"freed_bytes\":512"),
            "{partial_lazy}"
        );

        let unknown_lazy = purged_expired_json(
            true,
            LazyPurge {
                partial_batches: 1,
                freed_bytes: 0,
                bytes_incomplete: true,
                skipped: 1,
                ..Default::default()
            },
        );
        assert!(unknown_lazy.contains("\"freed_bytes\":0"), "{unknown_lazy}");
        assert!(
            unknown_lazy.contains("\"freed_bytes_complete\":false"),
            "{unknown_lazy}"
        );

        let clean_lazy = purged_expired_json(
            true,
            LazyPurge {
                batches: 1,
                items: 2,
                freed_bytes: 13,
                ..Default::default()
            },
        );
        assert_eq!(
            clean_lazy,
            r#"{"ran":true,"batches":1,"items":2,"freed_bytes":13,"skipped":0}"#
        );
    }

    #[test]
    fn pop_refuses_partly_purged_entry_as_skipped_changed_instead_of_restored() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_partly_purged_pop_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(root.join("project/inner")).unwrap();
        std::fs::write(root.join("project/inner/report.txt"), b"report-bytes").unwrap();
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        unsafe { std::env::set_var("ETUDE_JOURNAL_KEY", "3c".repeat(32)) };
        let sl = sealer(false).expect("key from env");

        let canon_root = root.canonicalize().unwrap();
        let members = vec![canon_root.join("project")];
        let scan_out = scan::scan(
            &canon_root,
            &ScanConfig {
                depth: 1,
                allow_sync: true,
                whole_units: true,
                include_tagged: true,
                ..Default::default()
            },
        )
        .expect("scan");
        let proposal = Plan::with_groups(
            &scan_out,
            vec![Group {
                name: ".stash-0".into(),
                signal: Signal::Collected { count: 1 },
                members,
                accepted: true,
            }],
        );
        let bound =
            etude_core::plan::BoundPlan::from_plan(proposal, test_binding_context()).unwrap();
        let report = etude_core::apply::apply(&bound, &test_binding_context(), Some(&sl), None)
            .expect("stash");
        let journal =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        let held_project = journal.entries[0].to.clone();
        std::fs::remove_file(held_project.join("inner/report.txt")).unwrap();
        journal.record_partly_purged(0, &sl).unwrap();

        let mut reloaded =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        assert_eq!(
            reloaded.entries[0].state,
            etude_core::journal::EntryState::PartlyPurged
        );
        // `stash inspect` and `batches::origins` must still report recoverable
        // files remaining in holding as held until the stub is gone.
        assert_eq!(item_status(&reloaded, 0).unwrap(), ("partly_purged", true));
        assert_eq!(batches::origins(&reloaded), vec![canon_root.clone()]);
        assert!(
            gc_plan(
                etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap(),
                &sl
            )
            .is_err()
        );

        let undo = etude_core::apply::undo_with_structured_progress(&mut reloaded, &sl, |_| {});
        assert_eq!(undo.restored, 0);
        assert_eq!(undo.skipped_changed.len(), 1);
        assert!(undo.error.is_none());
        assert!(held_project.join("inner").exists());
        assert!(!root.join("project").exists());

        std::fs::remove_dir_all(&held_project).unwrap();
        assert_eq!(item_status(&reloaded, 0).unwrap(), ("partly_purged", false));

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        unsafe { std::env::remove_var("ETUDE_JOURNAL_KEY") };
    }

    #[test]
    fn purge_plan_write_ahead_aborts_before_deleting_when_journal_append_fails() {
        let _g = lock();
        let base = std::env::temp_dir().join(format!(
            "stash_gc_write_ahead_{}_{}",
            std::process::id(),
            now_secs()
        ));
        let root = base.join("folder");
        let state = base.join("state");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(root.join("project/inner")).unwrap();
        std::fs::write(root.join("project/inner/child.txt"), b"keep-intact").unwrap();
        unsafe { std::env::set_var("ETUDE_STATE_DIR", &state) };
        unsafe { std::env::set_var("ETUDE_JOURNAL_KEY", "3c".repeat(32)) };
        let sl = sealer(false).expect("key from env");

        let canon_root = root.canonicalize().unwrap();
        let scan_out = scan::scan(
            &canon_root,
            &ScanConfig {
                depth: 1,
                allow_sync: true,
                whole_units: true,
                include_tagged: true,
                ..Default::default()
            },
        )
        .expect("scan");
        let proposal = Plan::with_groups(
            &scan_out,
            vec![Group {
                name: ".stash-0".into(),
                signal: Signal::Collected { count: 1 },
                members: vec![canon_root.join("project")],
                accepted: true,
            }],
        );
        let bound =
            etude_core::plan::BoundPlan::from_plan(proposal, test_binding_context()).unwrap();
        let report = etude_core::apply::apply(&bound, &test_binding_context(), Some(&sl), None)
            .expect("stash");
        let mut journal =
            etude_core::Journal::load_sealed_exact("stash", &report.journal_id, &sl).unwrap();
        journal.metadata.expires_at = Some(now_secs().saturating_sub(60));
        journal.save_sealed(&sl).unwrap();
        let held_child = journal.entries[0].to.join("inner/child.txt");
        let journal_path = journal.path().unwrap();
        let mut plan = gc_plan(journal, &sl).expect("expired plan");

        // Force the write-ahead `record_partly_purged` append to fail before `purge_item`.
        std::fs::remove_file(&journal_path).unwrap();
        let purge = purge_plan(&mut plan, false, &sl);
        assert!(!purge.complete);
        assert_eq!(purge.items, 0);
        assert_eq!(purge.partial_items, 0);
        assert_eq!(
            std::fs::read(&held_child).unwrap(),
            b"keep-intact",
            "write-ahead failure must abort before deleting any held file"
        );
        assert_eq!(
            plan.journal.entries[0].state,
            etude_core::journal::EntryState::Moved
        );

        let _ = std::fs::remove_dir_all(&base);
        unsafe { std::env::remove_var("ETUDE_STATE_DIR") };
        unsafe { std::env::remove_var("ETUDE_JOURNAL_KEY") };
    }
}

#[cfg(test)]
mod select_command_tests {
    use super::select_command;

    #[test]
    fn the_select_command_can_be_pasted_back() {
        let args: Vec<String> = ["select", "--into", "/a b", "/c/d's.pdf"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            select_command(&args),
            r"stash select --into '/a b' '/c/d'\''s.pdf'"
        );
    }
}

#[cfg(test)]
mod ergonomics_tests {
    use super::*;

    fn parsed(line: &str) -> Result<ParsedArgs, String> {
        let words = line.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let (args, result) = parse_cli(&words);
        result.map(|()| args).map_err(|(_, msg)| msg)
    }

    const ID: &str = "1795900000000000000-1-0-ab";

    #[test]
    fn pop_id_file_reads_as_id_and_file() {
        let (cleaned, item, file) =
            pop_item_args(&parsed(&format!("restore {ID} a.txt")).unwrap()).unwrap();
        assert_eq!(cleaned, parsed(&format!("restore --id {ID}")).unwrap());
        assert_eq!((item, file.as_deref()), (None, Some("a.txt")));
        let (cleaned, _, file) =
            pop_item_args(&parsed(&format!("pop --id {ID} --file sub/a.txt --json")).unwrap())
                .unwrap();
        assert_eq!(cleaned, parsed(&format!("pop --id {ID} --json")).unwrap());
        assert_eq!(file.as_deref(), Some("sub/a.txt"));
        // Two folder words are still two folders, not an id and a file.
        let (cleaned, _, file) = pop_item_args(&parsed("pop ~/Desktop a.txt").unwrap()).unwrap();
        assert_eq!(cleaned, parsed("pop ~/Desktop a.txt").unwrap());
        assert_eq!(file, None);
        for bad in [
            "pop --file a.txt".to_string(),
            format!("pop --id {ID} --file a --item i"),
            format!("pop --id {ID} --file a --file b"),
            format!("pop {ID} a.txt --file b"),
            format!("pop --id {ID} --file --json"),
        ] {
            assert!(
                parsed(&bad)
                    .and_then(|args| pop_item_args(&args).map_err(str::to_owned))
                    .is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_file_argument_matches_whole_trailing_components() {
        let entry = |from: &str, state| etude_core::journal::Entry {
            from: PathBuf::from(from),
            to: PathBuf::from("/r/.stash-0-x").join(Path::new(from).file_name().unwrap()),
            method: etude_core::journal::Method::Rename,
            size: 0,
            mtime_secs: 0,
            inode: 0,
            edge_hash: 0,
            state,
            tag: None,
        };
        use etude_core::journal::EntryState::{Moved, Reversed};
        let journal = etude_core::Journal {
            id: ID.into(),
            tool: "stash".into(),
            root: PathBuf::from("/r"),
            entries: vec![
                entry("/r/notes.txt", Moved),
                entry("/elsewhere/x/same.txt", Moved),
                entry("/elsewhere/y/same.txt", Moved),
                entry("/r/gone.txt", Reversed),
                entry("/r/annotes.txt", Moved),
            ],
            ..Default::default()
        };
        assert_eq!(resolve_file(&journal, "notes.txt").ok(), Some(0));
        assert_eq!(resolve_file(&journal, "./notes.txt").ok(), Some(0));
        assert_eq!(resolve_file(&journal, "/r/notes.txt").ok(), Some(0));
        assert_eq!(resolve_file(&journal, "x/same.txt").ok(), Some(1));
        assert_eq!(resolve_file(&journal, "y/same.txt").ok(), Some(2));
        // A restored item still resolves, so pop can say it is already home.
        assert_eq!(resolve_file(&journal, "gone.txt").ok(), Some(3));
        assert!(resolve_file(&journal, "same.txt").is_err());
        assert!(resolve_file(&journal, "otes.txt").is_err());
        assert!(resolve_file(&journal, "../notes.txt").is_err());
    }

    #[test]
    fn sizes_and_ages_read_plainly() {
        assert_eq!(human_bytes(0), "0 bytes");
        assert_eq!(human_bytes(1), "1 byte");
        assert_eq!(human_bytes(1023), "1023 bytes");
        assert_eq!(human_bytes(1536), "1.5 KiB");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5.0 MiB");
        assert_eq!(human_age(12), "12s");
        assert_eq!(human_age(7 * 60 + 5), "7m");
        assert_eq!(human_age(2 * 3600 + 5 * 60), "2h 5m");
        assert_eq!(human_age(3 * 86_400 + 4 * 3600), "3d 4h");
    }

    #[test]
    fn reason_and_ttl_are_checked_before_anything_moves() {
        let metadata = journal_metadata(Some("demo"), Some("1h")).unwrap();
        assert_eq!(metadata.reason.as_deref(), Some("demo"));
        let at = metadata.expires_at.unwrap();
        assert!(at >= now_secs() + 3599 && at <= now_secs() + 3601);
        assert_eq!(
            journal_metadata(None, None).unwrap(),
            etude_core::journal::Metadata::default()
        );
        assert!(journal_metadata(Some(""), None).is_err());
        assert!(journal_metadata(None, Some("forever")).is_err());
    }

    #[test]
    fn waited_finish_state_distinguishes_restored_purged_and_partly_purged() {
        use etude_core::journal::EntryState::{Purged, Reversed};
        let entry = |name: &str, state| etude_core::journal::Entry {
            from: PathBuf::from(format!("/r/{name}")),
            to: PathBuf::from(format!("/r/.stash-0-x/{name}")),
            method: etude_core::journal::Method::Rename,
            size: 0,
            mtime_secs: 0,
            inode: 0,
            edge_hash: 0,
            state,
            tag: None,
        };
        let journal = |states: Vec<etude_core::journal::EntryState>| etude_core::Journal {
            id: "1-2-0-ab".into(),
            tool: "stash".into(),
            root: PathBuf::from("/r"),
            entries: states
                .into_iter()
                .enumerate()
                .map(|(i, s)| entry(&format!("f{i}.txt"), s))
                .collect(),
            ..Default::default()
        };
        assert_eq!(
            waited_finish_state(&journal(vec![Reversed, Reversed])),
            Waited::Restored
        );
        assert_eq!(
            waited_finish_state(&journal(vec![Purged, Purged])),
            Waited::Purged
        );
        assert_eq!(
            waited_finish_state(&journal(vec![Purged, Reversed])),
            Waited::PartlyPurged
        );
    }
}
