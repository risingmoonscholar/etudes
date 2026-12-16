//! Journal-backed batch lookup never chooses a different operation for an explicit id.
use etude_core::journal::{self, Journal, JournalError, Sealer};
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub enum Selector {
    Id(String),
    Root(PathBuf),
    Latest(Option<PathBuf>),
}
pub fn selector(args: &super::ParsedArgs) -> Result<Selector, &'static str> {
    let id = args.value("--id");
    let latest = args.has("--latest");
    let named = match args.positionals.as_slice() {
        [] => None,
        [path] => Some(path.clone()),
        _ => return Err("pop accepts one id or path"),
    };
    if id.is_some() && (latest || named.is_some()) {
        return Err("--id cannot be combined with a path or --latest");
    }
    if let Some(id) = id {
        journal::validate_id(&id).map_err(|_| "invalid operation id")?;
        return Ok(Selector::Id(id));
    }
    if !latest
        && let Some(value) = &named
        && creation(value).is_some()
    {
        return Ok(Selector::Id(value.clone()));
    }
    let root = named.map(|path| PathBuf::from(super::expand_tilde(&path)));
    if latest {
        return Ok(Selector::Latest(root));
    }
    Ok(Selector::Root(root.unwrap_or_else(|| {
        std::env::current_dir().unwrap_or_default()
    })))
}
pub fn creation(id: &str) -> Option<u128> {
    journal::creation_time(id)
}
pub fn holding(journal: &Journal) -> Result<PathBuf, JournalError> {
    let first = journal
        .entries
        .first()
        .ok_or(JournalError::Malformed("batch has no entries"))?;
    let component = first
        .to
        .strip_prefix(&journal.root)
        .ok()
        .and_then(|path| path.components().next())
        .ok_or(JournalError::Malformed("batch holding is outside root"))?;
    let name = component
        .as_os_str()
        .to_str()
        .ok_or(JournalError::Malformed("invalid holding name"))?;
    if !name.starts_with(".stash-") {
        return Err(JournalError::Malformed("not stash holding storage"));
    }
    let holding = journal.root.join(component.as_os_str());
    if journal
        .entries
        .iter()
        .any(|entry| !entry.to.starts_with(&holding))
    {
        return Err(JournalError::Malformed(
            "batch has inconsistent holding storage",
        ));
    }
    Ok(holding)
}
pub fn due(journal: &Journal) -> Result<Option<u64>, JournalError> {
    let path = holding(journal)?;
    Ok(super::deadline_of(
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default(),
    ))
}
pub fn live(journal: &Journal) -> bool {
    !super::journal_is_fully_undone(journal)
}
pub fn inventory(sealer: &dyn Sealer) -> Result<Vec<Journal>, JournalError> {
    let (live, mut unreadable) = survey(sealer)?;
    match unreadable.pop() {
        Some(record) => Err(record.error),
        None => Ok(live),
    }
}
/// Whether a read of a record failed because the record changed while it was
/// read. etude-core says so only by this message (`JournalCandidate::load`),
/// so a test reads the real error and checks it is still recognized here.
pub fn changed_while_read(error: &JournalError) -> bool {
    matches!(
        error,
        JournalError::Malformed("journal changed after discovery")
    )
}
/// The file of the stash record `id`.
pub fn record_path(id: &str) -> Result<PathBuf, etude_core::journal::MissingStateFolder> {
    Ok(journal::state_dir()?.join(format!("stash-{id}.journal")))
}
/// Whether a record could not be read because it is being written now: the
/// read found it changing, and it is a regular file. etude-core gives the same
/// error for something else named like a record, which no wait will fix.
pub fn being_written(id: &str, error: &JournalError) -> bool {
    changed_while_read(error)
        && record_path(id).is_ok_and(|p| p.symlink_metadata().is_ok_and(|m| m.is_file()))
}
/// [`survey`], read again for up to `patience` while a record is being
/// written. A stash or a pop writes its record as it goes, so a read made
/// then finds it changing; that is not a record that will not open.
pub fn survey_settled(
    sealer: &dyn Sealer,
    patience: std::time::Duration,
) -> Result<(Vec<Journal>, Vec<Unreadable>), JournalError> {
    let started = std::time::Instant::now();
    loop {
        let read = survey(sealer)?;
        if started.elapsed() >= patience
            || !read
                .1
                .iter()
                .any(|record| being_written(&record.id, &record.error))
        {
            return Ok(read);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
/// A saved record that could not be opened or does not make sense.
pub struct Unreadable {
    pub id: String,
    pub error: JournalError,
}
/// Every live batch that opens, and every record that does not. One bad record
/// must not hide the others: their ids are the way past it.
pub fn survey(sealer: &dyn Sealer) -> Result<(Vec<Journal>, Vec<Unreadable>), JournalError> {
    survey_as(sealer, "directory_enumeration")
}

/// [`survey`], with the listing of the state folder counted under `category`
/// in the read receipt.
pub fn survey_as(
    sealer: &dyn Sealer,
    category: &'static str,
) -> Result<(Vec<Journal>, Vec<Unreadable>), JournalError> {
    let candidates = match listed(|| journal::candidates_unordered_as("stash", category)) {
        Ok(value) => value,
        Err(JournalError::NotFound) => return Ok((vec![], vec![])),
        Err(error) => return Err(error),
    };
    let (mut output, mut unreadable) = (Vec::new(), Vec::new());
    for candidate in candidates {
        #[cfg(test)]
        before_read(&candidate.id);
        let loaded = candidate.load("stash", sealer);
        if let Ok(journal) = &loaded {
            note_root(&journal.id, &journal.root);
        }
        let opened = loaded.and_then(|journal| {
            if live(&journal) {
                holding(&journal)?;
                Ok(Some(journal))
            } else {
                Ok(None)
            }
        });
        match opened {
            Ok(Some(journal)) => output.push(journal),
            Ok(None) => {}
            Err(error) if gone(&candidate.id, &error) => note_gone(&candidate.id),
            Err(error) => unreadable.push(Unreadable {
                id: candidate.id.clone(),
                error,
            }),
        }
    }
    Ok((output, unreadable))
}

/// A listing of the store, taken again when a record was removed between
/// reading the folder and looking at that record. The listing that follows
/// no longer names it, as if it had been removed a moment earlier.
pub fn listed<T>(mut list: impl FnMut() -> Result<T, JournalError>) -> Result<T, JournalError> {
    let mut tries = 0;
    loop {
        match list() {
            Err(JournalError::Io(error))
                if error.kind() == std::io::ErrorKind::NotFound && tries < 100 =>
            {
                tries += 1;
            }
            other => return other,
        }
    }
}

/// Whether reading the listed record `id` failed because it is no longer
/// there: another run (a `stash gc`, or the prune of a popped stash) removed
/// it after the store was listed. Such a record is not one that will not open.
pub fn gone(id: &str, error: &JournalError) -> bool {
    matches!(error, JournalError::Io(error) if error.kind() == std::io::ErrorKind::NotFound)
        && record_path(id).is_ok_and(|path| {
            path.symlink_metadata()
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        })
}

/// The records this run listed and then found gone, and the folder of every
/// record it read. A pop weighs a gone record by its folder: one it never read
/// has none.
struct Seen {
    roots: std::collections::BTreeMap<String, PathBuf>,
    gone: Vec<String>,
}

static SEEN: std::sync::Mutex<Seen> = std::sync::Mutex::new(Seen {
    roots: std::collections::BTreeMap::new(),
    gone: Vec::new(),
});

fn note_root(id: &str, root: &Path) {
    if let Ok(mut seen) = SEEN.lock() {
        seen.roots.insert(id.to_owned(), root.to_path_buf());
    }
}

fn note_gone(id: &str) {
    if let Ok(mut seen) = SEEN.lock()
        && !seen.gone.iter().any(|seen| seen == id)
    {
        seen.gone.push(id.to_owned());
    }
}

/// The records found gone since the last call, each with its folder when this
/// run read it before it went.
pub fn take_gone() -> Vec<(String, Option<PathBuf>)> {
    let Ok(mut seen) = SEEN.lock() else {
        return Vec::new();
    };
    let gone = std::mem::take(&mut seen.gone);
    gone.into_iter()
        .map(|id| {
            let root = seen.roots.get(&id).cloned();
            (id, root)
        })
        .collect()
}

/// Forget every record noted as read or gone, for a test that starts afresh.
#[cfg(test)]
pub fn forget_seen() {
    let mut seen = SEEN.lock().unwrap_or_else(|error| error.into_inner());
    seen.roots.clear();
    seen.gone.clear();
}

/// Called with each record's id after the store is listed and before that
/// record is read, so a test can remove a record in exactly that gap.
#[cfg(test)]
pub static BEFORE_READ: std::sync::Mutex<Option<BeforeRead>> = std::sync::Mutex::new(None);

#[cfg(test)]
pub type BeforeRead = Box<dyn FnMut(&str) + Send>;

#[cfg(test)]
fn before_read(id: &str) {
    if let Some(hook) = BEFORE_READ
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .as_mut()
    {
        hook(id);
    }
}
/// What `select` reports when a folder pop matches more than one live batch.
pub const AMBIGUOUS: &str = "multiple live batches match; use an id or --latest";
/// The ids of the live batches stashed from `root`, newest first.
pub fn live_ids_for(root: &Path, sealer: &dyn Sealer) -> Result<Vec<String>, JournalError> {
    let root = root.canonicalize().map_err(JournalError::Io)?;
    let mut matching = inventory(sealer)?;
    matching.retain(|journal| matches_root(journal, &root));
    matching.sort_by_key(|journal| std::cmp::Reverse(creation(&journal.id)));
    Ok(matching.into_iter().map(|journal| journal.id).collect())
}
pub fn matches_root(journal: &Journal, root: &Path) -> bool {
    journal.root.canonicalize().is_ok_and(|path| path == root)
}
pub fn select(selector: Selector, sealer: &dyn Sealer) -> Result<Option<Journal>, JournalError> {
    if let Selector::Id(id) = selector {
        return Journal::load_sealed_exact("stash", &id, sealer)
            .map(Some)
            .or_else(|error| {
                if matches!(error, JournalError::NotFound) {
                    Ok(None)
                } else {
                    Err(error)
                }
            });
    }
    let latest = matches!(selector, Selector::Latest(_));
    let path = match selector {
        Selector::Root(path) => Some(path),
        Selector::Latest(path) => path,
        Selector::Id(_) => unreachable!(),
    };
    let root = match path {
        Some(path) => match path.canonicalize() {
            Ok(path) => Some(path),
            // A path that runs through a file names nothing either.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(JournalError::Io(error)),
        },
        None => None,
    };
    // A pop by folder needs exactly one live batch, so no order is consulted
    // and records with the same time do not stand in its way. The inventory
    // still refuses an entry that is not a regular file.
    let mut values = inventory(sealer)?;
    values.retain(|journal| root.as_ref().is_none_or(|root| matches_root(journal, root)));
    if values.is_empty() {
        return Ok(None);
    }
    if !latest {
        if values.len() > 1 {
            return Err(JournalError::Malformed(AMBIGUOUS));
        }
        return Ok(values.pop());
    }
    if values.iter().all(|journal| creation(&journal.id).is_some()) {
        values.sort_by_key(|journal| std::cmp::Reverse(creation(&journal.id).unwrap()));
        if values.len() > 1 && creation(&values[0].id) == creation(&values[1].id) {
            let newest = creation(&values[0].id);
            let mut tied: Vec<String> = values
                .iter()
                .filter(|journal| creation(&journal.id) == newest)
                .map(|journal| journal.id.clone())
                .collect();
            tied.sort();
            return Err(JournalError::SameTime(tied));
        }
        return Ok(Some(values.remove(0)));
    }
    // Legacy ids do not encode creation time; preserve their existing
    // modification-time ordering. Only the live stashes in scope (this folder,
    // when one is named) are compared: a popped stash or another folder's
    // stash with the same time is never a candidate, so it never ties.
    let mut previous: Vec<String> = Vec::new();
    let mut newest: Vec<String> = Vec::new();
    for (candidate, same_time_as) in listed(|| journal::candidates_with_ties("stash"))? {
        let in_group = previous.contains(&candidate.id);
        previous = same_time_as;
        if !newest.is_empty() && !in_group {
            break;
        }
        if values.iter().any(|journal| journal.id == candidate.id) {
            newest.push(candidate.id);
        }
    }
    match newest.len() {
        0 => Err(JournalError::NotFound),
        1 => {
            let index = values
                .iter()
                .position(|journal| journal.id == newest[0])
                .expect("chosen from the live stashes");
            Ok(Some(values.remove(index)))
        }
        _ => {
            newest.sort();
            Err(JournalError::SameTime(newest))
        }
    }
}
pub fn held(journal: &Journal) -> Result<usize, JournalError> {
    let mut held = 0;
    for entry in &journal.entries {
        // Reversed, held and returned entries are not at their destinations.
        if matches!(
            entry.state,
            journal::EntryState::Reversed
                | journal::EntryState::Held
                | journal::EntryState::Returned
                | journal::EntryState::Purged
        ) {
            continue;
        }
        match etude_core::scan::observe_read("metadata", std::fs::symlink_metadata(&entry.to)) {
            Ok(_) => held += 1,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(JournalError::Io(error)),
        }
    }
    Ok(held)
}
/// The most origin folders listed for one batch.
pub const MAX_ORIGINS: usize = 50;

/// The folders the items a batch still holds came from: the parent of each
/// held item's original path, sorted, without repeats, at most
/// [`MAX_ORIGINS`]. Folders only; never an item's own name.
pub fn origins(journal: &Journal) -> Vec<std::path::PathBuf> {
    let folders: std::collections::BTreeSet<_> = journal
        .entries
        .iter()
        .filter(|entry| entry.is_moved() || entry.state == journal::EntryState::PartlyPurged)
        .filter_map(|entry| entry.from.parent().map(std::path::Path::to_path_buf))
        .collect();
    folders.into_iter().take(MAX_ORIGINS).collect()
}

/// One batch as a JSON row. `show_paths` gives its folder instead of
/// `<redacted>`; `show_origins` adds the folders its held items came from.
/// Both are off unless the caller asked in so many words.
pub fn row(
    journal: &Journal,
    show_paths: bool,
    show_origins: bool,
) -> Result<String, JournalError> {
    use etude_core::json as j;
    let due = due(journal)?;
    let usage = usage(journal)?;
    let mut fields = vec![
        ("id", j::str(&journal.id)),
        (
            "root",
            if show_paths {
                j::path(&journal.root)
            } else {
                j::str("<redacted>")
            },
        ),
        ("stashed", j::num(held(journal)?)),
        ("entries", j::num(journal.entries.len())),
        (
            "due",
            due.map(|value| j::str(&super::iso_utc(value)))
                .unwrap_or_else(|| "null".into()),
        ),
        (
            "overdue",
            j::bool(due.is_some_and(|value| value <= super::now_secs())),
        ),
        // A record still being written is cut short by the write, not damaged.
        (
            "journal_progress_damaged",
            j::bool(journal.progress_tail_damaged && !super::record_in_use(&journal.id)),
        ),
        ("bytes", j::num(usage.bytes)),
        ("bytes_complete", j::bool(usage.complete)),
        (
            "age_seconds",
            age_seconds(journal)
                .map(j::num)
                .unwrap_or_else(|| "null".into()),
        ),
        (
            "reason",
            journal
                .metadata
                .reason
                .as_deref()
                .map(j::str)
                .unwrap_or_else(|| "null".into()),
        ),
        (
            "expires_at",
            journal
                .metadata
                .expires_at
                .map(j::num)
                .unwrap_or_else(|| "null".into()),
        ),
        ("expired", j::bool(expired(journal, super::now_secs()))),
    ];
    if show_origins {
        fields.push((
            "origins",
            j::arr(origins(journal).iter().map(|p| j::path(p))),
        ));
    }
    Ok(j::obj(&fields))
}

/// What a batch still holds on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    /// Bytes of regular files, counted without following any link.
    pub bytes: u64,
    /// False when part of a held folder could not be read, so `bytes` is a floor.
    pub complete: bool,
}

/// Bytes held by every entry still at its destination. Read-only: one no-follow
/// metadata read per entry, and a no-follow walk of each held folder.
pub fn usage(journal: &Journal) -> Result<Usage, JournalError> {
    let mut total = Usage {
        bytes: 0,
        complete: true,
    };
    for entry in &journal.entries {
        if matches!(
            entry.state,
            journal::EntryState::Reversed
                | journal::EntryState::Held
                | journal::EntryState::Returned
                | journal::EntryState::Purged
        ) {
            continue;
        }
        let one = tree_usage(&entry.to)?;
        total.bytes = total.bytes.saturating_add(one.bytes);
        total.complete &= one.complete;
    }
    Ok(total)
}

/// Regular-file bytes at `path`: its own size for a file, the sum below it for
/// a folder, nothing for a link or anything else. Links are never followed.
/// A missing `path` holds nothing. An unreadable folder below the top is
/// skipped and marks the count incomplete; the top itself must be readable.
pub fn tree_usage(path: &Path) -> Result<Usage, JournalError> {
    let metadata = match etude_core::scan::observe_read("metadata", std::fs::symlink_metadata(path))
    {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Usage {
                bytes: 0,
                complete: true,
            });
        }
        Err(error) => return Err(JournalError::Io(error)),
    };
    let kind = metadata.file_type();
    if kind.is_symlink() || !kind.is_dir() {
        return Ok(Usage {
            bytes: if kind.is_file() { metadata.len() } else { 0 },
            complete: true,
        });
    }
    let mut usage = Usage {
        bytes: 0,
        complete: true,
    };
    let mut pending = vec![path.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let entries = match etude_core::scan::observe_read(
            "holding_tree_enumeration",
            std::fs::read_dir(&directory),
        ) {
            Ok(entries) => entries,
            Err(error) if directory == path => return Err(JournalError::Io(error)),
            Err(_) => {
                usage.complete = false;
                continue;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                usage.complete = false;
                continue;
            };
            // DirEntry::metadata does not follow a link.
            let Ok(metadata) = entry.metadata() else {
                usage.complete = false;
                continue;
            };
            let kind = metadata.file_type();
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                usage.bytes = usage.bytes.saturating_add(metadata.len());
            }
        }
    }
    Ok(usage)
}

/// Seconds since the batch was made, from the creation time in its id. `None`
/// for a legacy id that does not carry one.
pub fn age_seconds(journal: &Journal) -> Option<u64> {
    let created = u64::try_from(creation(&journal.id)? / 1_000_000_000).ok()?;
    Some(super::now_secs().saturating_sub(created))
}

/// Whether the batch was stashed with `--ttl` and that time has come.
pub fn expired(journal: &Journal, now: u64) -> bool {
    journal.metadata.expires_at.is_some_and(|at| at <= now)
}
