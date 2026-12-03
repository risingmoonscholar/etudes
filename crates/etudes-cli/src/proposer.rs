//! `etudes proposer`: sweep's built-in proposer as a program of its own.
//!
//! It speaks the `--proposer` protocol: one JSON request on standard input,
//! one proposal on standard output, nothing else. So it can be named as
//! `sweep PATH --plan --proposer EXECUTABLE` through a symlink called
//! `etudes-proposer`, or piped a request by hand to see what it would say.
//!
//! A request carries file names and never locations, so by itself this judges
//! names, the intent, the folder names and the saved preferences. `--root DIR`
//! says where the files are, and lets it read the opening bytes of the text
//! files directly in DIR (see `sweep_cli::builtin`). Inside sweep, where the
//! locations are known, `--intent` reaches the same code without this command.

use crate::jsonv::{self, Value};
use etude_core::plan::MemoryRule;
use std::ffi::OsString;
use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;
use sweep_cli::builtin;

/// The largest request read; the same bound sweep puts on what it sends.
const MAX_REQUEST_BYTES: u64 = 8 * 1024 * 1024;

pub const USAGE: &str = "\
etudes proposer [--root DIR]
    sweep's built-in proposer, as a --proposer program: reads one proposer
    request (JSON) on standard input and writes one proposal on standard
    output. Deterministic and local: file names, the request's intent, its
    folder names and its saved preferences decide; nothing is learned and
    nothing leaves this machine. With --root DIR it also reads at most the
    first 4 KiB of text files directly in DIR. It moves nothing: sweep checks
    the proposal and only `sweep apply` acts on it.
    A symlink named etudes-proposer runs this with no arguments.";

fn fail(message: &str) -> ExitCode {
    eprintln!("etudes proposer: {message}. Nothing was proposed.");
    ExitCode::from(2)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    match value.get(key) {
        Some(Value::Arr(items)) => items,
        _ => &[],
    }
}

pub fn run(args: &[OsString]) -> ExitCode {
    // --root is an OS path and may contain bytes that are not UTF-8.
    use std::os::unix::ffi::OsStrExt;
    let mut root = None;
    let mut help = false;
    let mut json = false;
    let mut error = None;
    let mut words = args.iter().peekable();
    while let Some(arg) = words.next() {
        let bytes = arg.as_os_str().as_bytes();
        let dir = match bytes {
            b"--" => {
                if words.peek().is_some() {
                    error.get_or_insert("proposer takes no positional arguments.");
                }
                break;
            }
            b"--help" | b"-h" => {
                help = true;
                continue;
            }
            b"--json" => {
                json = true;
                error.get_or_insert("proposer does not take --json.");
                continue;
            }
            b"--root" => words
                .next_if(|word| {
                    let bytes = word.as_os_str().as_bytes();
                    !matches!(bytes, b"--" | b"--root" | b"--json" | b"--help" | b"-h")
                        && !bytes.starts_with(b"--root=")
                })
                .map(|word| word.as_os_str()),
            _ => match bytes.strip_prefix(b"--root=") {
                Some(path) => Some(std::ffi::OsStr::from_bytes(path)),
                None => {
                    error.get_or_insert("proposer takes only --root DIR.");
                    continue;
                }
            },
        };
        match dir {
            Some(path) if !path.is_empty() && root.is_none() => root = Some(PathBuf::from(path)),
            _ => {
                error.get_or_insert("--root takes one folder, once.");
            }
        }
    }
    if let Some(error) = error {
        return super::argument_error(json, "etudes/1", error, USAGE);
    }
    if help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let mut input = Vec::new();
    if std::io::stdin()
        .lock()
        .take(MAX_REQUEST_BYTES + 1)
        .read_to_end(&mut input)
        .is_err()
    {
        return fail("the request could not be read");
    }
    if input.len() as u64 > MAX_REQUEST_BYTES {
        return fail("the request is larger than 8 MiB");
    }
    let Ok(input) = String::from_utf8(input) else {
        return fail("the request is not UTF-8");
    };
    let request = match jsonv::parse(input.trim()) {
        Ok(request @ Value::Obj(_)) => request,
        Ok(_) => return fail("the request must be a JSON object"),
        Err(why) => return fail(&format!("the request is not valid JSON ({why})")),
    };
    if !matches!(request.get("schema_version"), Some(Value::Num(n)) if n == "1") {
        return fail("the request's schema_version must be 1");
    }
    let Some(digest) = text(&request, "plan_digest") else {
        return fail("the request has no plan_digest");
    };
    let existing_folders: Vec<String> = list(&request, "existing_folders")
        .iter()
        .filter_map(|folder| folder.as_str().map(str::to_owned))
        .collect();
    let mut items = Vec::new();
    for item in list(&request, "items") {
        let (Some(id), Some(name)) = (text(item, "id"), text(item, "name")) else {
            return fail("an item has no id or no name");
        };
        // Only a plain name directly in the root is ever looked up.
        let path = root
            .as_ref()
            .filter(|_| !name.contains('/') && name != "." && name != "..")
            .map(|root| root.join(name));
        items.push(builtin::Item {
            id: id.to_owned(),
            name: name.to_owned(),
            group: text(item, "group").map(str::to_owned),
            path,
        });
    }
    let rules: Vec<MemoryRule> = list(&request, "preferences")
        .iter()
        .map(|rule| MemoryRule {
            extension: text(rule, "extension").map(str::to_lowercase),
            name_contains: text(rule, "name_contains").map(str::to_lowercase),
            folder: text(rule, "folder").map(str::to_owned),
        })
        .collect();
    let answer = builtin::propose(&builtin::Request {
        digest,
        intent: text(&request, "intent"),
        existing_folders: &existing_folders,
        items: &items,
        rules: &rules,
        root: root.as_deref(),
    });
    if let Some(note) = answer.note {
        eprintln!("etudes proposer: nothing to propose: {note}.");
    }
    println!("{}", answer.proposal);
    ExitCode::SUCCESS
}
