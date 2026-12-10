//! `etudes history` and `etudes undo`: one transaction log over the undo
//! records of sweep, stash, unpack and pack.
//!
//! Both are read-only until `undo` reverses a record. A sweep or stash record
//! is handed to the tool that wrote it, which moves its files back. An unpack
//! or pack record describes something that was made, so reversing it deletes
//! that: the extracted folder, or the archive. `etude_core::output::undo`
//! does it, and only while every recorded item is unchanged and nothing has
//! been added; otherwise nothing is removed.
//!
//! Neither creates a key: the key is read with `key_if_present`, so a machine
//! with no key and no records stays that way. History never prints a file or
//! folder name: a row is an id, a tool, a state and counts.
//!
//! `undo` with no id picks the newest record that still has something to
//! reverse, across every tool. It refuses rather than guess when a newer
//! record cannot be opened (it might be the one that should be reversed
//! first) or when two records were made at the same moment.

use etude_core::journal::{self, JournalCandidate, JournalError, JournalState, Sealer};
use etude_core::json as j;
use std::ffi::OsString;
use std::process::ExitCode;

/// The tools that keep undo records.
pub const TOOLS: [&str; 4] = ["sweep", "stash", "unpack", "pack"];

/// The tools whose records describe something made, reversed by removing it.
const OUTPUT_TOOLS: [&str; 2] = ["unpack", "pack"];

pub const HISTORY_USAGE: &str = "\
etudes history [--json] [--limit N] [--tool sweep|stash|unpack|pack]
    every sweep, stash, unpack and pack undo record, newest first: id, tool,
    state, counts, whether it can still be reversed, and when it was made.
    For unpack and pack, moved counts the files and folders made. completed
    means every item in the record was moved or made, not that nothing was
    left behind: a stash that left a locked file in place is completed too.
    Reads only; never creates a key; never prints a file name.";

pub const UNDO_USAGE: &str = "\
etudes undo [ID] [--json]
    reverse one recorded operation. With ID, the record of that id. Without,
    the newest record of any tool that still has something to reverse.
    A sweep or stash record moves its files back (sweep undo --id ID, or
    stash pop --id ID). An unpack record removes the extracted folder, and a
    pack record removes the archive, only while every file made is unchanged
    (same device, inode, size, modified second and SHA-256; a folder the same
    device and inode) and nothing was added. A file with the same bytes but a
    new modified time counts as changed. Otherwise nothing is removed and the
    exit status is 3.";

struct Seal([u8; 32]);

impl Sealer for Seal {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
        etude_keep::seal(&self.0, plaintext).map_err(|_| "could not seal the journal")
    }
    fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
        etude_keep::open(&self.0, sealed).map_err(|_| "wrong key or the journal was altered")
    }
}

/// A record found on disk, before it is opened.
struct Found {
    tool: &'static str,
    candidate: JournalCandidate,
    /// Nanoseconds since the epoch: from the id when it carries one, else the
    /// file's modified time.
    when: u128,
    when_from_id: bool,
}

struct Unreadable {
    tool: &'static str,
    /// None when the tool's records could not be listed at all.
    id: Option<String>,
    why: String,
}

struct Row {
    tool: &'static str,
    id: String,
    when: u128,
    when_from_id: bool,
    state: JournalState,
    planned: usize,
    moved: usize,
    reversed: usize,
    reversible: bool,
}

fn modified_nanos(tool: &str, id: &str) -> Result<u128, String> {
    let path = journal::state_dir()
        .map_err(|e| e.to_string())?
        .join(format!("{tool}-{id}.journal"));
    let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
    let modified = meta.modified().map_err(|e| e.to_string())?;
    modified
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .map_err(|_| "modified before 1970".to_string())
}

/// Every record of `tools`, unopened, and every one whose place in history
/// cannot be established.
fn discover(tools: &[&'static str]) -> (Vec<Found>, Vec<Unreadable>) {
    let mut found = Vec::new();
    let mut unreadable = Vec::new();
    for &tool in tools {
        let candidates = match journal::candidates_unordered(tool) {
            Ok(candidates) => candidates,
            Err(JournalError::NotFound) => continue,
            Err(error) => {
                unreadable.push(Unreadable {
                    tool,
                    id: None,
                    why: error.to_string(),
                });
                continue;
            }
        };
        for candidate in candidates {
            let (when, when_from_id) = match journal::creation_time(&candidate.id) {
                Some(when) => (when, true),
                None => match modified_nanos(tool, &candidate.id) {
                    Ok(when) => (when, false),
                    Err(why) => {
                        unreadable.push(Unreadable {
                            tool,
                            id: Some(candidate.id.clone()),
                            why,
                        });
                        continue;
                    }
                },
            };
            found.push(Found {
                tool,
                candidate,
                when,
                when_from_id,
            });
        }
    }
    // Newest first; tool and id only make the display order stable.
    found.sort_by(|a, b| {
        b.when
            .cmp(&a.when)
            .then(a.tool.cmp(b.tool))
            .then(a.candidate.id.cmp(&b.candidate.id))
    });
    (found, unreadable)
}

/// The key, if one exists. `Err` carries why records cannot be opened.
fn present_key() -> Result<Seal, String> {
    match etude_keep::key_if_present() {
        Ok(Some(key)) => Ok(Seal(key)),
        Ok(None) => {
            Err("there is no journal key, so undo records cannot be read; none was made".into())
        }
        Err(error) => Err(error.to_string()),
    }
}

fn reversible(tool: &str, journal: &etude_core::Journal, sealer: &dyn Sealer) -> bool {
    match tool {
        // A stash pop also removes an empty folder its record still names.
        "sweep" | "stash" => etude_core::apply::has_undo_work(journal, sealer),
        _ => !journal::is_finished(journal),
    }
}

fn state_word(state: JournalState) -> &'static str {
    match state {
        JournalState::Refused => "refused",
        JournalState::Completed => "completed",
        JournalState::Interrupted => "interrupted",
        JournalState::Reversed => "reversed",
        JournalState::PartlyReversed => "partly_reversed",
    }
}

fn open_row(found: &Found, sealer: &dyn Sealer) -> Result<Row, String> {
    let journal = found
        .candidate
        .load(found.tool, sealer)
        .map_err(|e| e.to_string())?;
    let summary = journal.summary();
    Ok(Row {
        tool: found.tool,
        id: found.candidate.id.clone(),
        when: found.when,
        when_from_id: found.when_from_id,
        state: summary.state,
        planned: summary.planned,
        moved: summary.moved,
        reversed: summary.reversed,
        reversible: reversible(found.tool, &journal, sealer),
    })
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// `2026-11-28T09:14:03Z` from nanoseconds since the epoch.
fn utc(nanos: u128) -> String {
    let secs = (nanos / 1_000_000_000) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn age(nanos: u128, now: u128) -> String {
    let secs = now.saturating_sub(nanos) / 1_000_000_000;
    match secs {
        0..60 => format!("{secs}s ago"),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86_400 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

fn record_args(
    words: &[OsString],
    options: &[(&str, bool)],
    schema: &str,
    usage: &str,
) -> Result<etude_cli_support::args::ParsedArgs, ExitCode> {
    use etude_cli_support::args::{ParsedArgs, decode, parse_options};
    let (words, bad) = decode(words.iter().cloned());
    let mut args = ParsedArgs::default();
    let result = parse_options(&mut args, &words, options, &["--json"], |_, v| {
        !v.starts_with('-')
    });
    let error = bad
        .map(|bad| etude_cli_support::args::message("etudes", &bad))
        .or_else(|| result.err().map(|error| error.message()))
        .or_else(|| args.version.then(|| "unknown option --version.".to_owned()));
    if let Some(error) = error {
        return Err(super::argument_error(
            args.has("--json"),
            schema,
            &error,
            usage,
        ));
    }
    if args.help {
        super::show_text(args.has("--json"), "help", usage);
        return Err(ExitCode::SUCCESS);
    }
    Ok(args)
}

/// `etudes history`.
pub fn history(words: &[OsString]) -> ExitCode {
    const SCHEMA: &str = "etudes.history/1";
    let args = match record_args(
        words,
        &[("--limit", true), ("--tool", true), ("--json", false)],
        SCHEMA,
        HISTORY_USAGE,
    ) {
        Ok(args) => args,
        Err(code) => return code,
    };
    let json = args.has("--json");
    let invalid = |what: &str| super::argument_error(json, SCHEMA, what, HISTORY_USAGE);
    if let Some(extra) = args.positionals.first() {
        return invalid(&format!("history takes no '{}'", extra.escape_debug()));
    }
    let limit = match args
        .value_ref("--limit")
        .map(str::parse::<usize>)
        .transpose()
    {
        Ok(limit) => limit,
        Err(_) => return invalid("--limit takes a whole number, once"),
    };
    let only = match args.value_ref("--tool") {
        Some(name) => match TOOLS.iter().find(|t| **t == name) {
            Some(&tool) => Some(tool),
            None => return invalid("--tool is sweep, stash, unpack or pack"),
        },
        None => None,
    };
    if let Err(error) = journal::state_dir() {
        eprintln!("etudes: {error}");
        if json {
            println!(
                "{}",
                j::obj(&[
                    ("schema", j::str("etudes.history/1")),
                    ("status", j::str("refused")),
                    ("reason", j::str("missing_input")),
                    ("message", j::str(&error.to_string())),
                    ("operations", j::arr([] as [String; 0])),
                    ("total", j::num(0)),
                    (
                        "unreadable",
                        j::obj(&[("count", j::num(0)), ("records", j::arr([] as [String; 0]))])
                    )
                ])
            );
        }
        return ExitCode::from(2);
    }
    let tools: Vec<&'static str> = match only {
        Some(tool) => vec![tool],
        None => TOOLS.to_vec(),
    };
    let (found, mut unreadable) = discover(&tools);
    let mut rows = Vec::new();
    // No record, no key read: an empty history never touches a keychain.
    if !found.is_empty() {
        match present_key() {
            Ok(sealer) => {
                for f in &found {
                    match open_row(f, &sealer) {
                        Ok(row) => rows.push(row),
                        Err(why) => unreadable.push(Unreadable {
                            tool: f.tool,
                            id: Some(f.candidate.id.clone()),
                            why,
                        }),
                    }
                }
            }
            Err(why) => {
                for f in &found {
                    unreadable.push(Unreadable {
                        tool: f.tool,
                        id: Some(f.candidate.id.clone()),
                        why: why.clone(),
                    });
                }
            }
        }
    }
    let total = rows.len();
    if let Some(limit) = limit {
        rows.truncate(limit);
    }
    let now = now_nanos();
    if json {
        let operations = rows.iter().map(|row| {
            j::obj(&[
                ("id", j::str(&row.id)),
                ("tool", j::str(row.tool)),
                ("state", j::str(state_word(row.state))),
                ("planned", j::num(row.planned)),
                ("moved", j::num(row.moved)),
                ("reversed", j::num(row.reversed)),
                ("reversible", j::bool(row.reversible)),
                ("created", j::str(&utc(row.when))),
                ("created_unix", j::num(row.when / 1_000_000_000)),
                (
                    "created_from",
                    j::str(if row.when_from_id {
                        "id"
                    } else {
                        "modified_time"
                    }),
                ),
                (
                    "age_seconds",
                    j::num(now.saturating_sub(row.when) / 1_000_000_000),
                ),
            ])
        });
        let bad = unreadable.iter().map(|u| {
            j::obj(&[
                ("tool", j::str(u.tool)),
                (
                    "id",
                    u.id.as_deref().map(j::str).unwrap_or_else(|| "null".into()),
                ),
                ("reason", j::str(&u.why)),
            ])
        });
        println!(
            "{}",
            j::obj(&[
                ("schema", j::str("etudes.history/1")),
                ("operations", j::arr(operations)),
                ("total", j::num(total)),
                (
                    "unreadable",
                    j::obj(&[
                        ("count", j::num(unreadable.len())),
                        ("records", j::arr(bad))
                    ]),
                ),
            ])
        );
    } else {
        if rows.is_empty() && unreadable.is_empty() {
            println!("No sweep, stash, unpack or pack operation is on record.");
        }
        for row in &rows {
            println!(
                "{}  {:<6}  {:<15}  planned={} moved={} reversed={}  {}  {} ({})",
                row.id,
                row.tool,
                state_word(row.state),
                row.planned,
                row.moved,
                row.reversed,
                if row.reversible {
                    "reversible"
                } else {
                    "not reversible"
                },
                utc(row.when),
                age(row.when, now)
            );
        }
        if total > rows.len() {
            println!("({} older not shown)", total - rows.len());
        }
        if !unreadable.is_empty() {
            println!(
                "{} could not be read:",
                if unreadable.len() == 1 {
                    "1 record".to_string()
                } else {
                    format!("{} records", unreadable.len())
                }
            );
            for u in &unreadable {
                println!(
                    "  {} {}: {}",
                    u.tool,
                    u.id.as_deref().unwrap_or("(records could not be listed)"),
                    u.why
                );
            }
        }
    }
    // A record that cannot be read is not a clean answer: what it holds is
    // unknown. Everything readable is still shown above.
    if unreadable.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(3)
    }
}

fn undo_refuse(json: bool, code: u8, reason: &str, message: &str) -> ExitCode {
    eprintln!("etudes: {message}");
    if json {
        println!(
            "{}",
            j::obj(&[
                ("schema", j::str("etudes.undo/1")),
                (
                    "status",
                    j::str(if code == 1 {
                        "nothing_to_do"
                    } else {
                        "refused"
                    })
                ),
                ("reason", j::str(reason)),
                ("message", j::str(message)),
            ])
        );
    }
    ExitCode::from(code)
}

/// Reverse an unpack or pack record: remove what it made, if unchanged.
fn undo_output(tool: &str, id: &str, json: bool) -> ExitCode {
    use etude_core::output::{self, Outcome};
    let sealer = match present_key() {
        Ok(sealer) => sealer,
        Err(why) => {
            return undo_refuse(
                json,
                2,
                "journal_key_unavailable",
                &format!("{why}. Nothing was changed."),
            );
        }
    };
    // Held from before it is read to after its last rewrite, so two undos of
    // one record take turns: the second reads what the first left.
    let mut hold = None;
    if etude_core::journal::valid_journal_id(id)
        && let Ok(dir) = etude_core::journal::state_dir()
    {
        let path = dir.join(format!("{tool}-{id}.journal"));
        // Required: a record that cannot be held is not read or acted on.
        match etude_core::journal::hold_record_path(&path, || {
            eprintln!(
                "etudes: another `etudes undo` is working on this record now. Waiting for it to finish.\n\
                 \x20       Press Ctrl-C to stop waiting; that changes nothing."
            );
        }) {
            Ok(file) => hold = Some(file),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return undo_refuse(
                    json,
                    3,
                    "journal_unreadable",
                    &format!("the {tool} record {id} cannot be found. Nothing was changed."),
                );
            }
            Err(_) => {
                return undo_refuse(
                    json,
                    3,
                    "journal_unreadable",
                    &etude_cli_support::unheld_record(&path),
                );
            }
        }
    }
    let mut journal = match etude_core::Journal::load_sealed_exact(tool, id, &sealer) {
        Ok(journal) => journal,
        Err(error) => {
            return undo_refuse(
                json,
                3,
                "journal_unreadable",
                &format!("the {tool} record {id} cannot be read ({error}). Nothing was changed."),
            );
        }
    };
    let what = if tool == "pack" {
        "archive"
    } else {
        "extracted folder"
    };
    let report =
        |status: &str, reason: &str, removed: &output::Removed, extra: &[(&str, String)]| {
            if json {
                let mut fields = vec![
                    ("schema", j::str("etudes.undo/1")),
                    ("status", j::str(status)),
                    ("reason", j::str(reason)),
                    ("tool", j::str(tool)),
                    ("id", j::str(id)),
                    ("removed_files", j::num(removed.files)),
                    ("removed_directories", j::num(removed.directories)),
                    ("already_gone", j::num(removed.already_gone)),
                ];
                fields.extend(extra.iter().cloned());
                println!("{}", j::obj(&fields));
            }
        };
    let counted =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    match output::undo_held(&mut journal, &sealer, &mut hold) {
        Ok(Outcome::Removed(removed)) => {
            let line = format!(
                "etudes: undid {tool} {id}: removed {} and {}{}. What it was made from is untouched.",
                counted(removed.files, "file", "files"),
                counted(removed.directories, "folder", "folders"),
                if removed.already_gone > 0 {
                    format!(" ({} already gone)", removed.already_gone)
                } else {
                    String::new()
                }
            );
            // With --json, stdout carries only the JSON result.
            if json {
                eprintln!("{line}");
            } else {
                println!("{line}");
            }
            report("done", "done", &removed, &[]);
            ExitCode::SUCCESS
        }
        Ok(Outcome::NothingToDo) => undo_refuse(
            json,
            1,
            "nothing_to_do",
            &format!("nothing to undo. The {tool} record {id} is already reversed."),
        ),
        Ok(Outcome::Changed(changed)) => {
            eprintln!(
                "etudes: refused. The {what} of {tool} {id} is not as {tool} made it: {} changed or replaced, {} added. Nothing was removed.",
                counted(changed.modified, "item", "items"),
                counted(changed.added, "item", "items"),
            );
            for (label, paths) in [
                ("changed", &changed.modified_examples),
                ("added", &changed.added_examples),
            ] {
                for path in paths {
                    eprintln!(
                        "  {label}: {}",
                        etude_core::shown_text(&path.display().to_string())
                    );
                }
            }
            eprintln!(
                "Undo only removes what it can show is unchanged. Keep what you changed; delete the rest by hand if you want it gone."
            );
            report(
                "refused",
                "output_changed",
                &output::Removed::default(),
                &[
                    ("modified", j::num(changed.modified)),
                    ("added", j::num(changed.added)),
                ],
            );
            ExitCode::from(3)
        }
        Ok(Outcome::Incomplete { removed, why }) => {
            eprintln!(
                "etudes: undo of {tool} {id} stopped part way ({}): removed {} and {} so far. Run `etudes undo {id}` again once that is resolved.",
                etude_core::shown_text(&why),
                counted(removed.files, "file", "files"),
                counted(removed.directories, "folder", "folders"),
            );
            report("incomplete", "operation_incomplete", &removed, &[]);
            ExitCode::from(3)
        }
        Err(error) => undo_refuse(
            json,
            3,
            "journal_unreadable",
            &format!("the {tool} record {id} could not be used ({error})."),
        ),
    }
}

/// Hand `id` to the tool that wrote it.
fn dispatch(tool: &str, id: &str, json: bool) -> ExitCode {
    if OUTPUT_TOOLS.contains(&tool) {
        return undo_output(tool, id, json);
    }
    let verb = if tool == "sweep" { "undo" } else { "pop" };
    let mut args: Vec<OsString> = vec![verb.into(), "--id".into(), id.into()];
    if json {
        args.push("--json".into());
    }
    match tool {
        "sweep" => sweep_cli::run_cli(args),
        _ => stash_cli::run_cli(args),
    }
}

/// `etudes undo`.
pub fn undo(args: &[OsString]) -> ExitCode {
    const SCHEMA: &str = "etudes.undo/1";
    let args = match record_args(
        args,
        &[("--id", true), ("--json", false)],
        SCHEMA,
        UNDO_USAGE,
    ) {
        Ok(args) => args,
        Err(code) => return code,
    };
    let json = args.has("--json");
    let id = match (args.value_ref("--id"), args.positionals.as_slice()) {
        (id, []) => id,
        (None, [id]) => Some(id.as_str()),
        _ => return super::argument_error(json, SCHEMA, "undo takes one operation id", UNDO_USAGE),
    };
    match id {
        Some(id) => undo_id(id, json),
        None => undo_newest(json),
    }
}

fn undo_id(id: &str, json: bool) -> ExitCode {
    if !journal::valid_journal_id(id) {
        return undo_refuse(
            json,
            2,
            "invalid_arguments",
            "that is not an operation id. Nothing was changed.",
        );
    }
    let dir = match journal::state_dir() {
        Ok(dir) => dir,
        Err(e) => return undo_refuse(json, 2, "missing_input", &e.to_string()),
    };
    let owners: Vec<&str> = TOOLS
        .iter()
        .copied()
        .filter(|tool| std::fs::symlink_metadata(dir.join(format!("{tool}-{id}.journal"))).is_ok())
        .collect();
    match owners.as_slice() {
        [tool] => dispatch(tool, id, json),
        [] => undo_refuse(
            json,
            1,
            "unknown_operation",
            "no sweep, stash, unpack or pack record has that id. Nothing was changed. `etudes history` lists them.",
        ),
        _ => undo_refuse(
            json,
            2,
            "ambiguous_operation",
            "more than one tool has a record with that id. Nothing was changed. Use `sweep undo --id` or `stash pop --id` for theirs.",
        ),
    }
}

fn undo_newest(json: bool) -> ExitCode {
    if let Err(error) = journal::state_dir() {
        return undo_refuse(json, 2, "missing_input", &error.to_string());
    }
    let (found, unreadable) = discover(&TOOLS);
    if let Some(u) = unreadable.first() {
        return undo_refuse(
            json,
            3,
            "journal_unreadable",
            &format!(
                "a {} record{} cannot be placed in history ({}), so the newest reversible operation is unknown. Nothing was changed. Name one with `etudes undo ID`.",
                u.tool,
                u.id.as_deref()
                    .map(|id| format!(" {id}"))
                    .unwrap_or_default(),
                u.why
            ),
        );
    }
    if found.is_empty() {
        return undo_refuse(
            json,
            1,
            "nothing_to_do",
            "nothing to undo. No sweep, stash, unpack or pack operation is on record.",
        );
    }
    let sealer = match present_key() {
        Ok(sealer) => sealer,
        Err(why) => {
            return undo_refuse(
                json,
                2,
                "journal_key_unavailable",
                &format!("{why}. Nothing was changed."),
            );
        }
    };
    for (index, f) in found.iter().enumerate() {
        let row = match open_row(f, &sealer) {
            Ok(row) => row,
            Err(why) => {
                return undo_refuse(
                    json,
                    3,
                    "journal_unreadable",
                    &format!(
                        "the {} record {} is newer than anything reversible and cannot be read ({why}); it may be the one to reverse first. Nothing was changed. Name one with `etudes undo ID`.",
                        f.tool, f.candidate.id
                    ),
                );
            }
        };
        if !row.reversible {
            continue;
        }
        // Two records made at the same instant have no order between them.
        if found
            .iter()
            .enumerate()
            .any(|(other, g)| other != index && g.when == f.when)
        {
            return undo_refuse(
                json,
                3,
                "ambiguous_order",
                "two records were made at the same moment, so which is newer is unknown. Nothing was changed. Name one with `etudes undo ID`.",
            );
        }
        return dispatch(row.tool, &row.id, json);
    }
    undo_refuse(
        json,
        1,
        "nothing_to_do",
        "nothing to undo. Every recorded operation is already reversed, or changed nothing.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stash whose items were all left in place but whose empty holding
    /// folder remains still has work: `stash pop --id` removes the folder,
    /// so `etudes undo` must not pass over it to an older stash.
    #[test]
    fn a_stash_with_only_its_empty_folder_left_is_reversible() {
        use std::os::unix::fs::MetadataExt;
        struct Plain;
        impl Sealer for Plain {
            fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(plain.to_vec())
            }
            fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
                Ok(sealed.to_vec())
            }
        }
        let base = std::env::temp_dir().join(format!("etudes_history_held_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("folder");
        let holding = root.join(".stash-holding");
        std::fs::create_dir_all(&holding).unwrap();
        std::fs::create_dir_all(base.join("state")).unwrap();
        // No other record can claim the folder.
        unsafe { std::env::set_var("ETUDE_STATE_DIR", base.join("state")) };
        let metadata = std::fs::metadata(&holding).unwrap();
        let journal = etude_core::Journal {
            tool: "stash".into(),
            id: "1-1-0-ab".into(),
            root: root.clone(),
            entries: vec![journal::Entry {
                from: root.join("a.txt"),
                to: holding.join("a.txt"),
                method: journal::Method::Rename,
                size: 1,
                mtime_secs: 1,
                inode: 1,
                edge_hash: 1,
                state: journal::EntryState::Held,
                tag: None,
            }],
            created_directories: vec![journal::CreatedDirectory {
                path: holding.clone(),
                device: metadata.dev(),
                inode: metadata.ino(),
            }],
            ..Default::default()
        };
        let stash = reversible("stash", &journal, &Plain);
        let _ = std::fs::remove_dir_all(&base);
        assert!(journal::is_finished(&journal));
        assert!(
            stash,
            "a stash with its empty folder left was not reversible"
        );
    }

    #[test]
    fn utc_is_civil_time() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_400 * 1_000_000_000), "2000-02-29T00:00:00Z");
        assert_eq!(utc(1_795_825_243 * 1_000_000_000), "2026-11-28T00:20:43Z");
    }

    #[test]
    fn age_rounds_down_to_one_unit() {
        let s = 1_000_000_000u128;
        assert_eq!(age(0, 59 * s), "59s ago");
        assert_eq!(age(0, 61 * s), "1m ago");
        assert_eq!(age(0, 7200 * s), "2h ago");
        assert_eq!(age(0, 3 * 86_400 * s), "3d ago");
        assert_eq!(age(10 * s, 0), "0s ago");
    }
}
