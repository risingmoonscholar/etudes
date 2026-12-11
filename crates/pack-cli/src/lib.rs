//! pack: a folder into one reproducible archive, leaving its secrets out.
//!
//! The same folder always gives the same bytes: entries in path order, every
//! time, owner and permission detail normalized away (see tar.rs), and gzip
//! run with `-n`. Before anything is written the whole tree is walked and
//! judged; a file that looks like a secret refuses the run (see secrets.rs).
//! The archive is written privately beside its destination and published
//! with one exclusive rename, so a reader sees nothing or the whole archive,
//! and an existing file is never replaced (see publish.rs).

mod archive;
mod ignore;
mod publish;
mod secrets;
mod tar;
mod walk;

use archive::Format;
use etude_cli_support::reason::{Code, Reason, Subject};
use etude_cli_support::{counted, plain_io_error, shown, shown_text};
use etude_core::json as j;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The most offending paths named in one refusal.
const MAX_NAMED: usize = 100;

const USAGE: &str = "\
pack: a folder into one reproducible archive, with its secrets left out

USAGE
    pack SOURCE [-o FILE]          pack the folder SOURCE into FILE
                                   (default ./SOURCE-NAME.tar.gz, or
                                   ../SOURCE-NAME.tar.gz when . is inside
                                   SOURCE, as in `pack .`)
    -o, --output FILE              .tar.gz or .tgz (gzip -n) or .tar
    --dry-run                      walk and judge everything, list what would
                                   be packed, write nothing
    --exclude GLOB                 leave out matching paths (repeatable;
                                   * ? ** [abc]; a GLOB without / matches a
                                   name at any depth)
    --no-gitignore                 do not read .gitignore files
    --manifest FILE                also write the JSON manifest to FILE
    --json                         machine-readable output (for agents)
    --no-journal                   keep no undo record of the archive
    --version                      print the version and exit
    pack contract --json           print the versioned capability contract
    pack help

The same folder gives the same bytes every time: entries sorted by path,
time, owner and group zeroed, modes 0755 for folders and executables and
0644 for everything else, no extended attributes.

Left out always: .git, .DS_Store and ._* files, and symlinks (counted, never
followed). Left out by default: whatever .gitignore files exclude.

Refused before anything is written: files that look like secrets (.env and
.env.*, private keys such as *.pem, *.key and id_rsa, credential files such
as .npmrc and .aws/credentials, and any file starting with a PEM private
key), FIFOs, sockets and devices, an output inside SOURCE, and an output that
already exists. The archive is written privately beside FILE and appears
under its name complete, or not at all.

A folder left with nothing in it because .gitignore or --exclude took all of
its contents is left out too; a folder that is empty in SOURCE is kept.

The new archive is recorded, encrypted, so `etudes undo` can take it back: it
removes the archive only while its device, inode, size, modified second and
SHA-256 are unchanged.
--no-journal keeps no record.";

macro_rules! println {
    () => { etude_cli_support::envelope::print(String::new()) };
    ($($arg:tt)*) => { etude_cli_support::envelope::print(format!($($arg)*)) };
}

pub fn run_cli(args: Vec<OsString>) -> ExitCode {
    let (args, bad) = etude_cli_support::args::decode(args);
    let parsed = parse_cli(&args);
    etude_cli_support::envelope::begin("pack", VERSION, parsed.invocation);
    if let Some(bad) = bad {
        let code = bad.refuse("pack");
        etude_cli_support::envelope::finish(code);
        return code;
    }
    let code = std::panic::catch_unwind(|| execute(parsed.action))
        .unwrap_or_else(|_| failure(Code::InternalError, None));
    etude_cli_support::envelope::finish(code);
    code
}

fn refusal(code: Code, subject: Option<Subject>) -> ExitCode {
    etude_cli_support::envelope::reason(Reason::refusal(code, subject));
    ExitCode::from(2)
}

fn failure(code: Code, subject: Option<Subject>) -> ExitCode {
    etude_cli_support::envelope::reason(Reason::refusal(code, subject));
    ExitCode::from(3)
}

fn input(path: &Path) -> Option<Subject> {
    Some(Subject::path("input", &etude_core::redact::path(path)))
}

fn destination(path: &Path) -> Option<Subject> {
    Some(Subject::path(
        "destination",
        &etude_core::redact::path(path),
    ))
}

#[derive(Debug, Default)]
struct Request {
    source: Option<String>,
    output: Option<String>,
    manifest: Option<String>,
    excludes: Vec<String>,
    dry_run: bool,
    no_gitignore: bool,
    no_journal: bool,
}

enum Command {
    Contract(Vec<String>),
    Help,
    Version,
    Run(Request),
}

struct ParsedCli {
    invocation: etude_cli_support::envelope::Invocation,
    action: Result<Command, (Code, String)>,
}

fn execute(action: Result<Command, (Code, String)>) -> ExitCode {
    match action {
        Ok(Command::Contract(args)) => etude_cli_support::contract::command(
            etude_cli_support::contract::Tool::Pack,
            VERSION,
            &args,
            &[],
            None,
        ),
        Ok(Command::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Command::Version) => {
            println!("pack {VERSION}");
            ExitCode::SUCCESS
        }
        Ok(Command::Run(request)) => run(&request),
        Err((code, message)) => {
            eprintln!("pack: {message} Nothing was written.\n      pack SOURCE [-o FILE]");
            refusal(code, None)
        }
    }
}

fn parse_cli(args: &[String]) -> ParsedCli {
    use etude_cli_support::args::split_long_option;
    use etude_cli_support::envelope::{Invocation, Operation};

    if args.first().is_some_and(|word| word == "contract") {
        return ParsedCli {
            invocation: Invocation::new(Operation::Contract),
            action: Ok(Command::Contract(args.to_vec())),
        };
    }

    use etude_cli_support::args::{OptionError, ParsedArgs, parse_options};
    const OPTIONS: &[(&str, bool)] = &[
        ("--output", true),
        ("-o", true),
        ("--manifest", true),
        ("--exclude", true),
        ("--json", false),
        ("--dry-run", false),
        ("--no-gitignore", false),
        ("--no-journal", false),
    ];
    let (mut parsed, args) = ParsedArgs::help_or_version(args);
    let result = parse_options(
        &mut parsed,
        args,
        OPTIONS,
        &[
            "--exclude",
            "--json",
            "--dry-run",
            "--no-gitignore",
            "--no-journal",
        ],
        |_, value| {
            let name = split_long_option(value).map_or(value, |(name, _)| name);
            !OPTIONS.iter().any(|(flag, _)| *flag == name)
                && !matches!(name, "-V" | "-h" | "--help" | "--version")
        },
    );
    let operation = if parsed.help {
        Operation::Help
    } else if parsed.version {
        Operation::Version
    } else if parsed.has("--dry-run") {
        Operation::DryRun
    } else {
        Operation::Pack
    };
    let invocation = parsed.invocation(operation);
    let action = result
        .map_err(|error| match error {
            OptionError::Unknown(word) => (
                Code::UnknownOption,
                format!("{} is not an option of pack.", shown_text(word)),
            ),
            _ => (Code::InvalidArguments, error.message()),
        })
        .and_then(|()| {
            let invalid = |msg: &str| (Code::InvalidArguments, msg.to_owned());
            if parsed.help {
                return Ok(Command::Help);
            }
            if parsed.version {
                return Ok(Command::Version);
            }
            if parsed.has("-o") && parsed.has("--output") {
                return Err(invalid("--output is given twice."));
            }
            let source = match parsed.positionals.as_slice() {
                [] => return Err(invalid("needs the folder to pack.")),
                [s] if s.is_empty() => return Err(invalid("the SOURCE name is empty.")),
                [s] => s.clone(),
                [_, second, ..] => {
                    return Err(invalid(&format!(
                        "takes one SOURCE folder; {} is a second.",
                        shown_text(second)
                    )));
                }
            };
            let excludes = parsed.values("--exclude");
            if let Some(glob) = excludes
                .iter()
                .find(|glob| ignore::Rule::exclude(glob).is_none())
            {
                return Err(invalid(&format!(
                    "--exclude {} matches nothing.",
                    shown_text(glob)
                )));
            }
            if parsed.has("--dry-run") && parsed.has("--manifest") {
                return Err(invalid(
                    "--dry-run writes nothing, so it cannot write --manifest.",
                ));
            }
            Ok(Command::Run(Request {
                source: Some(source),
                output: parsed.value("--output").or_else(|| parsed.value("-o")),
                manifest: parsed.value("--manifest"),
                excludes,
                dry_run: parsed.has("--dry-run"),
                no_journal: invocation.no_journal,
                no_gitignore: parsed.has("--no-gitignore"),
            }))
        });
    ParsedCli { invocation, action }
}

fn expand_tilde(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ if path == "~" => std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default(),
        _ => PathBuf::from(path),
    }
}

/// `path` made absolute against the working folder, its parent resolved.
/// The last component is kept as given, since it does not exist yet.
fn resolved_output(path: &Path) -> std::io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let parent = std::fs::canonicalize(publish::parent_of(path))?;
    Ok(parent.join(name))
}

fn run(request: &Request) -> ExitCode {
    let source_text = request.source.as_deref().unwrap_or_default();
    let source = expand_tilde(source_text);
    let given_output = request.output.as_deref().map(expand_tilde);
    // The format is a question about the name alone, answered first.
    if let Some(output) = &given_output {
        let name = output.file_name().map(|n| n.to_string_lossy().into_owned());
        if name.as_deref().and_then(Format::of).is_none() {
            eprintln!(
                "pack: {} is not a name pack can write. The output must end in .tar.gz, .tgz or .tar. Nothing was written.",
                shown(output)
            );
            return refusal(Code::UnsupportedFormat, None);
        }
    }
    let meta = match etude_core::scan::observe_read(
        "selected_tree_metadata",
        std::fs::symlink_metadata(&source),
    ) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "pack: there is no folder {}. Nothing was written.",
                shown(&source)
            );
            return failure(Code::MissingInput, input(&source));
        }
        Err(error) => {
            eprintln!(
                "pack: cannot look at {}: {}. Nothing was written.",
                shown(&source),
                plain_io_error(&error)
            );
            return io_failure(&error, &source);
        }
    };
    if meta.file_type().is_symlink() {
        eprintln!(
            "pack: {} is a symlink, and pack never follows one. Give the folder it points to. Nothing was written.",
            shown(&source)
        );
        return refusal(Code::UnsafeInput, input(&source));
    }
    if !meta.is_dir() {
        eprintln!(
            "pack: {} is not a folder. pack packs a folder. Nothing was written.",
            shown(&source)
        );
        return refusal(Code::InvalidArguments, None);
    }
    let root = match std::fs::canonicalize(&source) {
        Ok(root) => root,
        Err(error) => {
            eprintln!(
                "pack: cannot resolve {}: {}. Nothing was written.",
                shown(&source),
                plain_io_error(&error)
            );
            return io_failure(&error, &source);
        }
    };
    let output = match given_output {
        Some(output) => output,
        None => match root.file_name() {
            Some(name) => {
                let mut name = name.to_os_string();
                name.push(".tar.gz");
                // `pack .` from inside the folder: ./NAME.tar.gz would be
                // inside SOURCE and pack itself, so the default moves one
                // folder up, beside SOURCE. An explicit -o is never moved.
                let here = std::fs::canonicalize(".").unwrap_or_else(|_| PathBuf::from("."));
                if here.starts_with(&root) {
                    match root.parent() {
                        Some(parent) => parent.join(name),
                        None => PathBuf::from(".").join(name),
                    }
                } else {
                    PathBuf::from(".").join(name)
                }
            }
            None => {
                eprintln!(
                    "pack: {} has no name to give the archive. Name it with -o FILE.tar.gz. Nothing was written.",
                    shown(&source)
                );
                return refusal(Code::InvalidArguments, None);
            }
        },
    };
    let format = Format::of(&output.file_name().unwrap_or_default().to_string_lossy())
        .unwrap_or(Format::TarGz);
    let dest = match resolved_output(&output) {
        Ok(dest) => dest,
        Err(error) => {
            eprintln!(
                "pack: the folder for {} cannot be used: {}. Nothing was written.",
                shown(&output),
                plain_io_error(&error)
            );
            return io_failure(&error, publish::parent_of(&output));
        }
    };
    if dest.starts_with(&root) {
        eprintln!(
            "pack: {} is inside {}, so the archive would pack itself. Write it outside: pack {} -o ../{}. Nothing was written.",
            shown(&output),
            shown(&source),
            etude_cli_support::quoted_path(&source),
            shown(Path::new(dest.file_name().unwrap_or_default()))
        );
        return refusal(Code::UnsafeInput, input(&dest));
    }
    if let Some(code) = occupied(&dest, "archive") {
        return code;
    }
    let manifest = match &request.manifest {
        Some(path) => {
            let path = expand_tilde(path);
            let resolved = match resolved_output(&path) {
                Ok(resolved) => resolved,
                Err(error) => {
                    eprintln!(
                        "pack: the folder for the manifest {} cannot be used: {}. Nothing was written.",
                        shown(&path),
                        plain_io_error(&error)
                    );
                    return io_failure(&error, publish::parent_of(&path));
                }
            };
            if resolved == dest {
                eprintln!("pack: --manifest and --output name the same file. Nothing was written.");
                return refusal(Code::InvalidArguments, None);
            }
            if let Some(code) = occupied(&resolved, "manifest") {
                return code;
            }
            Some(resolved)
        }
        None => None,
    };

    let options = walk::Options {
        gitignore: !request.no_gitignore,
        excludes: request
            .excludes
            .iter()
            .filter_map(|glob| ignore::Rule::exclude(glob))
            .collect(),
    };
    let walked = match walk::walk(&root, &options) {
        Ok(walked) => walked,
        Err(walk::WalkError { path, error }) => {
            eprintln!(
                "pack: cannot read {}: {}. Nothing was written.",
                shown(&path),
                plain_io_error(&error)
            );
            return io_failure(&error, &path);
        }
    };
    if !walked.not_text.is_empty() {
        eprintln!(
            "pack: refused. {} not valid UTF-8, and a manifest names every file as text:",
            counted(walked.not_text.len(), "name is", "names are")
        );
        for path in walked.not_text.iter().take(MAX_NAMED) {
            eprintln!("  {}", shown_text(path));
        }
        eprintln!("Rename them, or leave them out with --exclude. Nothing was written.");
        etude_cli_support::envelope::detail(j::obj(&[
            ("refused", j::str("names_not_utf8")),
            ("count", j::num(walked.not_text.len())),
            (
                "paths",
                j::arr(walked.not_text.iter().take(MAX_NAMED).map(|p| j::str(p))),
            ),
        ]));
        return refusal(Code::UnsafeInput, input(&root));
    }
    if !walked.special.is_empty() {
        eprintln!(
            "pack: refused. {} a FIFO, socket or device, which an archive of files cannot hold:",
            counted(walked.special.len(), "entry is", "entries are")
        );
        for path in walked.special.iter().take(MAX_NAMED) {
            eprintln!("  {}", shown_text(path));
        }
        eprintln!("Leave them out with --exclude, or add them to .gitignore. Nothing was written.");
        etude_cli_support::envelope::detail(j::obj(&[
            ("refused", j::str("special_files")),
            ("count", j::num(walked.special.len())),
            (
                "paths",
                j::arr(walked.special.iter().take(MAX_NAMED).map(|p| j::str(p))),
            ),
        ]));
        return refusal(Code::UnsafeInput, input(&root));
    }
    let file_count = walked.files().count();
    if file_count == 0 {
        println!(
            "pack: {} holds no file to pack{}. Nothing was written.",
            shown(&source),
            left_out(&walked)
                .map(|text| format!(" ({text})"))
                .unwrap_or_default()
        );
        etude_cli_support::envelope::detail(details(
            &dest,
            format,
            None,
            &walked,
            &[],
            request.dry_run,
        ));
        return ExitCode::from(1);
    }
    let found = match find_secrets(&walked) {
        Ok(found) => found,
        Err((path, error)) => {
            eprintln!(
                "pack: cannot read {}: {}. Nothing was written.",
                shown_text(&path),
                plain_io_error(&error)
            );
            return io_failure(&error, &root.join(&path));
        }
    };
    if !found.is_empty() {
        eprintln!(
            "pack: refused. {} like {} and would be packed:",
            counted(found.len(), "file looks", "files look"),
            if found.len() == 1 {
                "a secret"
            } else {
                "secrets"
            }
        );
        for (path, why) in found.iter().take(MAX_NAMED) {
            eprintln!("  {} ({why})", shown_text(path));
        }
        if found.len() > MAX_NAMED {
            eprintln!("  and {} more", found.len() - MAX_NAMED);
        }
        let first = etude_cli_support::shell_word(&found[0].0).unwrap_or_else(|| "PATH".into());
        eprintln!(
            "Nothing was written. Leave them out with --exclude (pack {} --exclude {first}), or add them to .gitignore.",
            etude_cli_support::quoted_path(&source),
        );
        etude_cli_support::envelope::detail(j::obj(&[
            ("refused", j::str("secrets")),
            ("count", j::num(found.len())),
            (
                "secrets",
                j::arr(
                    found
                        .iter()
                        .take(MAX_NAMED)
                        .map(|(path, why)| j::obj(&[("path", j::str(path)), ("why", j::str(why))])),
                ),
            ),
        ]));
        return refusal(Code::SecretsFound, input(&root));
    }

    if request.dry_run {
        let folders = walked.items.len() - file_count;
        println!(
            "pack: dry run, nothing was written. {} would pack {} ({}) into {}:",
            shown(&source),
            counted(file_count, "file", "files"),
            counted(folders, "folder", "folders"),
            shown(&dest)
        );
        for item in walked.files() {
            println!("  {}", shown_text(&item.path));
        }
        if let Some(text) = left_out(&walked) {
            println!("Left out: {text}.");
        }
        etude_cli_support::envelope::detail(details(&dest, format, None, &walked, &[], true));
        return ExitCode::SUCCESS;
    }

    // The key is taken before anything is written: a successful pack is one
    // `etudes undo` can take back, so a key that cannot be had refuses here.
    let key = match undo_key(request.no_journal) {
        Ok(key) => key,
        Err(code) => return code,
    };
    let mut temp = match publish::Temp::beside(&dest) {
        Ok(temp) => temp,
        Err(error) => {
            eprintln!(
                "pack: cannot write beside {}: {}. Nothing was written.",
                shown(&dest),
                plain_io_error(&error)
            );
            return io_failure(&error, &dest);
        }
    };
    let written = {
        let file = temp.file.as_mut().expect("a new temporary file is open");
        archive::write(&walked.items, format, file)
    };
    let written = match written {
        Ok(written) => written,
        Err(error) => {
            drop(temp);
            return write_failure(error, &dest);
        }
    };
    match temp.publish(&dest) {
        Ok(()) => {}
        Err(publish::PublishError::Exists) => {
            eprintln!(
                "pack: {} appeared while packing and was left as it is. Nothing was written.",
                shown(&dest)
            );
            return refusal(Code::DestinationExists, destination(&dest));
        }
        Err(publish::PublishError::Io(error)) => {
            eprintln!(
                "pack: cannot publish {}: {}. Nothing was written.",
                shown(&dest),
                plain_io_error(&error)
            );
            return io_failure(&error, &dest);
        }
    }
    etude_cli_support::envelope::effect("archives_published", 1);
    etude_cli_support::envelope::effect("files_packed", written.files.len());
    let manifest_json = details(
        &dest,
        format,
        Some(&written),
        &walked,
        &written.files,
        false,
    );
    if let Some(path) = &manifest {
        match write_manifest(path, &manifest_json) {
            Ok(()) => etude_cli_support::envelope::effect("manifests_published", 1),
            Err(problem) => {
                eprintln!(
                    "pack: the archive {} was published, but the manifest {} was not: {problem}.",
                    shown(&dest),
                    shown(path)
                );
                etude_cli_support::envelope::status("incomplete");
                etude_cli_support::envelope::detail(manifest_json);
                // The archive is there, so it is still recorded.
                let undo = record_undo(&root, &dest, &written.sha256, None, key.as_ref());
                etude_cli_support::envelope::detail_field("undo", undo.json());
                // The archive was already published, so this incomplete outcome
                // exits 3 (matching every other `status: "incomplete"` result),
                // never 2 (which is reserved for pre-publication refusals).
                return manifest_failure_exit(problem, path);
            }
        }
    }
    let undo = record_undo(
        &root,
        &dest,
        &written.sha256,
        manifest.as_deref(),
        key.as_ref(),
    );
    if matches!(undo, Undo::Failed) {
        // The archive is whole and stays; what is missing is the promise that
        // it can be taken back, so this is not a success.
        etude_cli_support::envelope::status("incomplete");
        etude_cli_support::envelope::detail(manifest_json);
        etude_cli_support::envelope::detail_field("undo", undo.json());
        return failure(
            Code::JournalWriteFailed,
            Some(Subject::wait("journal", None)),
        );
    }
    let folders = walked.items.len() - file_count;
    println!(
        "pack: packed {} ({}) into {}",
        counted(written.files.len(), "file", "files"),
        counted(folders, "folder", "folders"),
        shown(&dest)
    );
    println!("  {} bytes, sha256 {}", written.bytes, written.sha256);
    if let Some(path) = &manifest {
        println!("  manifest {}", shown(path));
    }
    if let Some(text) = left_out(&walked) {
        println!("  left out: {text}");
    }
    if let Undo::Saved(id) = &undo {
        println!("  take it back while it is unchanged: etudes undo {id}");
    }
    etude_cli_support::envelope::detail(manifest_json);
    etude_cli_support::envelope::detail_field("undo", undo.json());
    ExitCode::SUCCESS
}

/// Whether `etudes undo` can take this archive back.
enum Undo {
    /// `--no-journal`.
    Off,
    Saved(String),
    /// The archive is published and the record could not be written.
    Failed,
}

impl Undo {
    /// `details.undo`.
    fn json(&self) -> String {
        match self {
            Self::Saved(id) => j::obj(&[
                ("recorded", j::bool(true)),
                ("id", j::str(id)),
                ("command", j::str(&format!("etudes undo {id}"))),
            ]),
            Self::Off => j::obj(&[
                ("recorded", j::bool(false)),
                ("reason", j::str("no_journal")),
            ]),
            Self::Failed => j::obj(&[
                ("recorded", j::bool(false)),
                ("reason", j::str("record_not_saved")),
            ]),
        }
    }
}

/// The key the undo record will be sealed with, or `None` under
/// `--no-journal`. A key that cannot be had, or a journal store
/// that cannot be written, refuses with nothing written.
fn undo_key(no_journal: bool) -> Result<Option<[u8; 32]>, ExitCode> {
    if no_journal {
        return Ok(None);
    }
    if let Err(error) = etude_core::journal::state_dir() {
        return Err(etude_cli_support::missing_state_folder("pack", error));
    }
    let key = match etude_keep::key_noting(etude_cli_support::envelope::key_file_created) {
        Ok(key) => key,
        Err(error) => {
            eprintln!(
                "{}",
                etude_cli_support::journal_key_problem(
                    "pack",
                    &error,
                    matches!(error, etude_keep::KeepError::SuppliedKey),
                    true,
                )
            );
            return Err(refusal(
                Code::JournalKeyUnavailable,
                Some(Subject::wait("journal", None)),
            ));
        }
    };
    // The record is written after the work, so ask now whether it could be:
    // a store that cannot be written refuses here, with nothing done.
    if let Err(error) = etude_core::journal::store_writable() {
        eprintln!(
            "pack: {}. Nothing was changed.\nFix the state folder, or pass --no-journal; it removes undo.",
            etude_cli_support::journal_write_problem(&error)
        );
        etude_cli_support::envelope::status("refused");
        return Err(failure(
            Code::JournalWriteFailed,
            Some(Subject::wait("journal", None)),
        ));
    }
    Ok(Some(key))
}

/// Save the encrypted undo record of an archive (and manifest) that was just
/// published: its path, SHA-256, device and inode. It is written afterwards
/// because it holds the identity of the published file. When it cannot be,
/// the archive stays and the run ends incomplete.
fn record_undo(
    source: &Path,
    archive: &Path,
    sha256_hex: &str,
    manifest: Option<&Path>,
    key: Option<&[u8; 32]>,
) -> Undo {
    let Some(key) = key else {
        return Undo::Off;
    };
    let known: Option<[u8; 32]> = (0..32)
        .map(|i| {
            sha256_hex
                .get(i * 2..i * 2 + 2)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
        })
        .collect::<Option<Vec<u8>>>()
        .and_then(|bytes| bytes.try_into().ok());
    let mut files = vec![(archive, known)];
    if let Some(manifest) = manifest {
        files.push((manifest, None));
    }
    match etude_core::output::record_files("pack", source, &files, &etude_keep::Keyed(*key)) {
        Ok(recorded) => {
            etude_cli_support::envelope::recovery_operation(&recorded.id);
            etude_cli_support::envelope::effect("undo_records_saved", 1);
            Undo::Saved(recorded.id)
        }
        Err(error) => {
            eprintln!(
                "pack: the archive is published, but no undo record was saved ({}). `etudes undo` cannot take it back; remove {} by hand if you need to.",
                shown_text(&error.to_string()),
                shown(archive)
            );
            Undo::Failed
        }
    }
}

/// Refuse when `path` is taken, by anything, a dangling link included.
fn occupied(path: &Path, what: &str) -> Option<ExitCode> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => {
            eprintln!(
                "pack: the {what} {} already exists and pack never replaces a file. Choose another name, or move it away. Nothing was written.",
                shown(path)
            );
            Some(refusal(Code::DestinationExists, destination(path)))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            eprintln!(
                "pack: cannot check {}: {}. Nothing was written.",
                shown(path),
                plain_io_error(&error)
            );
            Some(io_failure(&error, path))
        }
    }
}

fn io_failure(error: &std::io::Error, path: &Path) -> ExitCode {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => failure(Code::PermissionDenied, input(path)),
        std::io::ErrorKind::NotFound => failure(Code::MissingInput, input(path)),
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
            failure(Code::InsufficientSpace, destination(path))
        }
        _ if error.raw_os_error() == Some(1) => failure(Code::PermissionDenied, input(path)),
        _ => failure(Code::InternalError, None),
    }
}

fn write_failure(error: archive::WriteError, dest: &Path) -> ExitCode {
    use archive::WriteError as E;
    match error {
        E::Changed(path) => {
            eprintln!(
                "pack: {} changed while it was being packed. Nothing was written; run pack again once the folder is still.",
                shown_text(&path)
            );
            refusal(Code::InputChanged, Some(Subject::path("input", &path)))
        }
        E::Read(path, error) => {
            eprintln!(
                "pack: cannot read {}: {}. Nothing was written.",
                shown_text(&path),
                plain_io_error(&error)
            );
            io_failure(&error, Path::new(&path))
        }
        E::Output(error) => {
            eprintln!(
                "pack: cannot write the archive beside {}: {}. Nothing was written.",
                shown(dest),
                plain_io_error(&error)
            );
            io_failure(&error, dest)
        }
        E::Compressor(problem) => {
            eprintln!("pack: {problem}. Nothing was written.");
            failure(Code::InternalError, None)
        }
    }
}

/// Each file that would be packed and looks like a secret, with why.
fn find_secrets(
    walked: &walk::Walk,
) -> Result<Vec<(String, &'static str)>, (String, std::io::Error)> {
    let mut found = Vec::new();
    for item in walked.files() {
        if let Some(why) = secrets::by_name(&item.path) {
            found.push((item.path.clone(), why));
            continue;
        }
        if item.size == 0 {
            continue;
        }
        let mut prefix = [0u8; secrets::PREFIX_BYTES];
        let read = etude_core::scan::observe_read(
            "secret_prefix_bytes",
            std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(publish::nofollow())
                .open(&item.absolute)
                .and_then(|file| {
                    let mut filled = 0;
                    let mut limited = file.take(secrets::PREFIX_BYTES as u64);
                    loop {
                        match limited.read(&mut prefix[filled..]) {
                            Ok(0) => break,
                            Ok(n) => filled += n,
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                            Err(e) => return Err(e),
                        }
                        if filled == prefix.len() {
                            break;
                        }
                    }
                    Ok(filled)
                }),
        )
        .map_err(|error| (item.path.clone(), error))?;
        if secrets::by_prefix(&prefix[..read]) {
            found.push((item.path.clone(), "private key contents"));
        }
    }
    Ok(found)
}

fn left_out(walked: &walk::Walk) -> Option<String> {
    let mut parts = Vec::new();
    if walked.skipped_ignored > 0 {
        parts.push(format!(
            "{} by .gitignore",
            counted(walked.skipped_ignored, "entry", "entries")
        ));
    }
    if walked.skipped_excluded > 0 {
        parts.push(format!(
            "{} by --exclude",
            counted(walked.skipped_excluded, "entry", "entries")
        ));
    }
    if walked.skipped_symlinks > 0 {
        parts.push(counted(walked.skipped_symlinks, "symlink", "symlinks"));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn details(
    dest: &Path,
    format: Format,
    written: Option<&archive::Written>,
    walked: &walk::Walk,
    records: &[archive::FileRecord],
    dry_run: bool,
) -> String {
    let null = || "null".to_string();
    let files: Vec<String> = if written.is_some() {
        records
            .iter()
            .map(|record| {
                j::obj(&[
                    ("path", j::str(&record.path)),
                    ("size", j::num(record.size)),
                    ("mode", j::str(&format!("{:04o}", record.mode))),
                    ("sha256", j::str(&record.sha256)),
                ])
            })
            .collect()
    } else {
        walked
            .files()
            .map(|item| {
                let mode = tar::normalized_mode(tar::Kind::File, item.executable);
                j::obj(&[
                    ("path", j::str(&item.path)),
                    ("size", j::num(item.size)),
                    ("mode", j::str(&format!("{mode:04o}"))),
                    ("sha256", null()),
                ])
            })
            .collect()
    };
    j::obj(&[
        ("archive", j::path(dest)),
        ("format", j::str(format.name())),
        (
            "sha256",
            written.map(|w| j::str(&w.sha256)).unwrap_or_else(null),
        ),
        (
            "bytes",
            written.map(|w| j::num(w.bytes)).unwrap_or_else(null),
        ),
        ("entries", j::num(walked.items.len())),
        ("files", j::arr(files)),
        ("skipped_ignored", j::num(walked.skipped_ignored)),
        ("skipped_excluded", j::num(walked.skipped_excluded)),
        ("skipped_symlinks", j::num(walked.skipped_symlinks)),
        ("dry_run", j::bool(dry_run)),
    ])
}

enum ManifestProblem {
    Exists,
    Io(std::io::Error),
}

fn manifest_failure_exit(problem: ManifestProblem, path: &Path) -> ExitCode {
    match problem {
        ManifestProblem::Exists => failure(Code::DestinationExists, destination(path)),
        ManifestProblem::Io(error) => io_failure(&error, path),
    }
}

impl std::fmt::Display for ManifestProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ManifestProblem::Exists => {
                f.write_str("it appeared while packing and was left as it is")
            }
            ManifestProblem::Io(error) => f.write_str(&plain_io_error(error)),
        }
    }
}

fn write_manifest(path: &Path, json: &str) -> Result<(), ManifestProblem> {
    use std::io::Write;
    let mut temp = publish::Temp::beside(path).map_err(ManifestProblem::Io)?;
    temp.file
        .as_mut()
        .expect("a new temporary file is open")
        .write_all(format!("{json}\n").as_bytes())
        .map_err(ManifestProblem::Io)?;
    temp.publish(path).map_err(|error| match error {
        publish::PublishError::Exists => ManifestProblem::Exists,
        publish::PublishError::Io(error) => ManifestProblem::Io(error),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    fn parse(args: &[String]) -> Result<Request, (Code, String)> {
        match parse_cli(args).action {
            Ok(Command::Run(request)) => Ok(request),
            Ok(_) => panic!("expected Command::Run"),
            Err(err) => Err(err),
        }
    }

    #[test]
    fn arguments_parse_in_any_order() {
        let request = parse(&words(
            "--json src -o out.tar --exclude a --exclude b/* --no-gitignore",
        ))
        .unwrap();
        assert_eq!(request.source.as_deref(), Some("src"));
        assert_eq!(request.output.as_deref(), Some("out.tar"));
        assert_eq!(request.excludes, ["a", "b/*"]);
        assert!(request.no_gitignore && !request.dry_run);
        let request = parse(&words("-- --odd-name")).unwrap();
        assert_eq!(request.source.as_deref(), Some("--odd-name"));
    }

    #[test]
    fn bad_arguments_are_refused_with_their_codes() {
        let code = |text: &str| parse(&words(text)).unwrap_err().0;
        assert_eq!(code("--frobnicate src"), Code::UnknownOption);
        assert_eq!(code(""), Code::InvalidArguments);
        assert_eq!(code("a b"), Code::InvalidArguments);
        assert_eq!(code("src -o"), Code::InvalidArguments);
        assert_eq!(code("src -o a.tar -o b.tar"), Code::InvalidArguments);
        assert_eq!(code("src --output="), Code::InvalidArguments);
        assert_eq!(code("src -o a.tar --output=b.tar"), Code::InvalidArguments);
        assert_eq!(
            code("src --output=a.tar --output=b.tar"),
            Code::InvalidArguments
        );
        assert_eq!(code("src --output=a.tar -o b.tar"), Code::InvalidArguments);
        assert_eq!(
            code("src --dry-run --manifest m.json"),
            Code::InvalidArguments
        );
    }

    #[test]
    fn manifest_destination_exists_after_archive_publish_exits_3_for_incomplete() {
        let code = manifest_failure_exit(ManifestProblem::Exists, Path::new("/tmp/m.json"));
        assert_eq!(code, ExitCode::from(3));
    }
}
