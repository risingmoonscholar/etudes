//! `etudes history` and `etudes undo`: one transaction log over sweep's and
//! stash's undo records.
//!
//! Both are read-only until `undo` hands a record to the tool that wrote it.
//! Neither creates a key: the key is read with `key_if_present`, so a machine
//! with no key and no records stays that way. Neither prints a file or folder
//! name: a row is an id, a tool, a state and counts.
//!
//! `undo` with no id picks the newest record that still has something to
//! reverse, across both tools. It refuses rather than guess when a newer
//! record cannot be opened (it might be the one that should be reversed
//! first) or when two records were made at the same moment.

use etude_core::journal::{self, JournalCandidate, JournalError, JournalState, Sealer};
use etude_core::json as j;
use std::ffi::OsString;
use std::process::ExitCode;

/// The tools that keep undo records. unpack keeps none.
pub const TOOLS: [&str; 2] = ["sweep", "stash"];

pub const HISTORY_USAGE: &str = "\
etudes history [--json] [--limit N] [--tool sweep|stash]
    every sweep and stash undo record, newest first: id, tool, state, counts,
    whether it can still be reversed, and when it was made. Reads only; never
    creates a key; never prints a file name.";

pub const UNDO_USAGE: &str = "\
etudes undo [ID] [--json]
    reverse one recorded operation. With ID, the sweep or stash record of that
    id (sweep undo --id ID, or stash pop --id ID). Without, the newest record
    of either tool that still has something to reverse.";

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
    let path = journal::state_dir().join(format!("{tool}-{id}.journal"));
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
        "sweep" => etude_core::apply::has_undo_work(journal, sealer),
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

fn usage_error(what: &str, usage: &str) -> ExitCode {
    eprintln!("etudes: {what}. Nothing was changed.\n\nUSAGE\n{usage}");
    ExitCode::from(2)
}

/// `etudes history`.
pub fn history(args: &[OsString]) -> ExitCode {
    let mut json = false;
    let mut limit: Option<usize> = None;
    let mut only: Option<&'static str> = None;
    let mut args = args.iter().map(|a| a.to_str());
    while let Some(arg) = args.next() {
        match arg {
            Some("--json") => json = true,
            Some("--help" | "-h") => {
                println!("{HISTORY_USAGE}");
                return ExitCode::SUCCESS;
            }
            Some("--limit") => match args.next().flatten().and_then(|n| n.parse().ok()) {
                Some(n) if limit.is_none() => limit = Some(n),
                _ => return usage_error("--limit takes a whole number, once", HISTORY_USAGE),
            },
            Some("--tool") => match args.next().flatten() {
                Some(name) if only.is_none() => match TOOLS.iter().find(|t| **t == name) {
                    Some(tool) => only = Some(tool),
                    None => return usage_error("--tool is sweep or stash", HISTORY_USAGE),
                },
                _ => return usage_error("--tool is sweep or stash, once", HISTORY_USAGE),
            },
            Some(other) => {
                return usage_error(
                    &format!("history takes no '{}'", other.escape_debug()),
                    HISTORY_USAGE,
                );
            }
            None => return usage_error("an argument is not UTF-8", HISTORY_USAGE),
        }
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
            println!("No sweep or stash operation is on record.");
        }
        for row in &rows {
            println!(
                "{}  {:<5}  {:<15}  planned={} moved={} reversed={}  {}  {} ({})",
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

/// Hand `id` to the tool that wrote it.
fn dispatch(tool: &str, id: &str, json: bool) -> ExitCode {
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
    let mut json = false;
    let mut id: Option<&str> = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.to_str() {
            Some("--json") => json = true,
            Some("--help" | "-h") => {
                println!("{UNDO_USAGE}");
                return ExitCode::SUCCESS;
            }
            Some("--id") => match rest.next().and_then(|a| a.to_str()) {
                Some(value) if id.is_none() => id = Some(value),
                _ => return usage_error("--id takes one operation id", UNDO_USAGE),
            },
            Some(value) if !value.starts_with('-') && id.is_none() => id = Some(value),
            Some(other) => {
                return usage_error(
                    &format!("undo takes no '{}'", other.escape_debug()),
                    UNDO_USAGE,
                );
            }
            None => return usage_error("an argument is not UTF-8", UNDO_USAGE),
        }
    }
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
    let dir = journal::state_dir();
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
            "no sweep or stash record has that id. Nothing was changed. `etudes history` lists them.",
        ),
        _ => undo_refuse(
            json,
            2,
            "ambiguous_operation",
            "both a sweep and a stash record have that id. Nothing was changed. Use `sweep undo --id` or `stash pop --id`.",
        ),
    }
}

fn undo_newest(json: bool) -> ExitCode {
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
            "nothing to undo. No sweep or stash operation is on record.",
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
        "nothing to undo. Every recorded sweep and stash operation is already reversed, or moved nothing.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
