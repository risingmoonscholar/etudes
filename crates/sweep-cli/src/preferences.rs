//! Saved sweep preferences: `$STATE_DIR/sweep-preferences.toml`.
//!
//! Plain, versioned, human-editable data. Each rule is a deterministic match
//! (an extension, a name substring, or both) and one action (`move` to a
//! folder, or `skip`). Rules are written only by `apply --remember` after a
//! complete apply of a proposed plan that differed from sweep's own grouping,
//! and read while planning under `--scheme folders` unless `--no-memory` is
//! given. Nothing here is learned, weighted or trained: the file is the whole
//! state, and the person can read and edit every line of it.
//!
//! Safety holds always win. Rules are matched in `etude_core::plan` only
//! against files that every refusal has already let through.

use etude_core::plan::MemoryRule;
use std::path::{Path, PathBuf};

const FILE_NAME: &str = "sweep-preferences.toml";
const PENDING_PREFIX: &str = ".sweep-preferences.";
const PENDING_SUFFIX: &str = ".pending";
/// A larger file is refused rather than read.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// More rules than this is not a file a person reads.
pub const MAX_RULES: usize = 1_000;
const MAX_FIELD_BYTES: usize = 255;

/// The rules as loaded, and the digest of the bytes they came from.
#[derive(Debug, Clone)]
pub struct Preferences {
    pub rules: Vec<MemoryRule>,
    pub digest: String,
}

pub fn path() -> Result<PathBuf, etude_core::journal::MissingStateFolder> {
    Ok(etude_core::journal::state_dir()?.join(FILE_NAME))
}

/// Read the preferences without creating or changing anything. `Ok(None)`
/// when there is no file.
pub fn load() -> Result<Option<Preferences>, String> {
    let Ok(path) = path() else {
        return Ok(None);
    };
    load_at(&path)
}

pub(crate) fn load_at(path: &Path) -> Result<Option<Preferences>, String> {
    let shown = etude_cli_support::shown(path);
    let bytes = match read_bounded(path) {
        Ok(bytes) => bytes,
        // No preferences can be there: a file stands where the folder goes.
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(None);
        }
        Err(error) => {
            return Err(format!(
                "cannot read the saved preferences at {shown}: {}",
                etude_cli_support::plain_io_error(&error)
            ));
        }
    };
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| format!("the saved preferences at {shown} are not UTF-8 text"))?;
    let rules = parse(text).map_err(|why| format!("the saved preferences at {shown}, {why}"))?;
    Ok(Some(Preferences {
        rules,
        digest: etude_core::plan::binding_digest(&bytes),
    }))
}

fn read_bounded(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "it is not a regular file",
        ));
    }
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "it is larger than 1 MiB",
        ));
    }
    Ok(bytes)
}

/// One plain visible folder name directly under the root.
pub fn plain_folder(folder: &str) -> bool {
    !(folder.is_empty()
        || folder == "."
        || folder == ".."
        || folder.starts_with('.')
        || folder.contains('/')
        || folder.contains('\\')
        || folder.chars().any(char::is_control)
        || folder.len() > MAX_FIELD_BYTES)
}

fn plain_extension(ext: &str) -> bool {
    !(ext.is_empty()
        || ext.contains('.')
        || ext.contains('/')
        || ext.contains('\\')
        || ext.chars().any(char::is_control)
        || ext.len() > MAX_FIELD_BYTES)
}

fn plain_substring(text: &str) -> bool {
    !(text.is_empty()
        || text.contains('/')
        || text.chars().any(char::is_control)
        || text.len() > MAX_FIELD_BYTES)
}

fn parse_string(value: &str) -> Result<String, String> {
    let Some(body) = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
    else {
        return Err("a value must be a quoted string".into());
    };
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                _ => return Err("a value has an unsupported escape".into()),
            },
            '"' => return Err("a value has an unescaped quote".into()),
            ch if ch.is_control() => return Err("a value has a control character".into()),
            ch => out.push(ch),
        }
    }
    Ok(out)
}

#[derive(Default)]
struct Draft {
    line: usize,
    extension: Option<String>,
    name_contains: Option<String>,
    action: Option<String>,
    folder: Option<String>,
}

fn finish(draft: Draft) -> Result<MemoryRule, String> {
    let line = draft.line;
    if draft.extension.is_none() && draft.name_contains.is_none() {
        return Err(format!(
            "line {line}: this rule needs extension, name_contains, or both."
        ));
    }
    if let Some(ext) = &draft.extension
        && !plain_extension(ext)
    {
        return Err(format!(
            "line {line}: extension must be one plain extension without a dot."
        ));
    }
    if let Some(text) = &draft.name_contains
        && !plain_substring(text)
    {
        return Err(format!(
            "line {line}: name_contains must be plain text without a slash."
        ));
    }
    let folder = match (draft.action.as_deref(), draft.folder) {
        (Some("move"), Some(folder)) if plain_folder(&folder) => Some(folder),
        (Some("move"), Some(_)) => {
            return Err(format!(
                "line {line}: folder must be one plain visible folder name directly under the swept folder."
            ));
        }
        (Some("move"), None) => {
            return Err(format!("line {line}: a move rule needs a folder."));
        }
        (Some("skip"), None) => None,
        (Some("skip"), Some(_)) => {
            return Err(format!("line {line}: a skip rule takes no folder."));
        }
        (Some(_), _) => {
            return Err(format!("line {line}: action must be \"move\" or \"skip\"."));
        }
        (None, _) => return Err(format!("line {line}: this rule needs an action.")),
    };
    Ok(MemoryRule {
        extension: draft.extension.map(|ext| ext.to_lowercase()),
        name_contains: draft.name_contains.map(|text| text.to_lowercase()),
        folder,
    })
}

pub fn parse(source: &str) -> Result<Vec<MemoryRule>, String> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut version = None;
    let mut rules = Vec::new();
    let mut current: Option<Draft> = None;
    for (index, raw) in source.lines().enumerate() {
        let number = index + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[[rules]]" {
            if version != Some(1) {
                return Err(format!(
                    "line {number}: schema_version = 1 must come before any rule."
                ));
            }
            if let Some(draft) = current.take() {
                rules.push(finish(draft)?);
            }
            if rules.len() >= MAX_RULES {
                return Err(format!(
                    "line {number}: at most {MAX_RULES} rules are read."
                ));
            }
            current = Some(Draft {
                line: number,
                ..Default::default()
            });
            continue;
        }
        let (key, raw_value) = line
            .split_once('=')
            .ok_or_else(|| format!("line {number}: an entry must be key = value."))?;
        let key = key.trim();
        let raw_value = raw_value.trim();
        let Some(draft) = current.as_mut() else {
            if key != "schema_version" || version.is_some() || raw_value != "1" {
                return Err(format!(
                    "line {number}: the file needs one schema_version = 1 entry before anything else."
                ));
            }
            version = Some(1);
            continue;
        };
        let value = parse_string(raw_value).map_err(|why| format!("line {number}: {why}."))?;
        let slot = match key {
            "extension" => &mut draft.extension,
            "name_contains" => &mut draft.name_contains,
            "action" => &mut draft.action,
            "folder" => &mut draft.folder,
            other => {
                return Err(format!(
                    "line {number}: unknown field \"{}\". Allowed: extension, name_contains, action, folder.",
                    etude_cli_support::shown_text(other)
                ));
            }
        };
        if slot.replace(value).is_some() {
            return Err(format!(
                "line {number}: this rule already has a value for {key}."
            ));
        }
    }
    if let Some(draft) = current.take() {
        rules.push(finish(draft)?);
    }
    if version != Some(1) {
        return Err("the file needs one schema_version = 1 entry.".into());
    }
    Ok(rules)
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// One rule as the lines a person reads in the file.
pub fn rule_block(rule: &MemoryRule) -> String {
    let mut out = String::from("\n[[rules]]\n");
    if let Some(ext) = &rule.extension {
        out.push_str(&format!("extension = {}\n", quote(ext)));
    }
    if let Some(text) = &rule.name_contains {
        out.push_str(&format!("name_contains = {}\n", quote(text)));
    }
    match &rule.folder {
        Some(folder) => out.push_str(&format!("action = \"move\"\nfolder = {}\n", quote(folder))),
        None => out.push_str("action = \"skip\"\n"),
    }
    out
}

pub fn rule_json(rule: &MemoryRule) -> String {
    use etude_core::json as j;
    let opt = |v: &Option<String>| v.as_deref().map(j::str).unwrap_or_else(|| "null".into());
    j::obj(&[
        ("extension", opt(&rule.extension)),
        ("name_contains", opt(&rule.name_contains)),
        (
            "action",
            j::str(if rule.folder.is_some() {
                "move"
            } else {
                "skip"
            }),
        ),
        ("folder", opt(&rule.folder)),
    ])
}

/// A short description of one rule, for a person.
pub fn describe(rule: &MemoryRule) -> String {
    let what = match (&rule.extension, &rule.name_contains) {
        (Some(ext), Some(text)) => format!(
            ".{} files named with \"{}\"",
            etude_cli_support::shown_text(ext),
            etude_cli_support::shown_text(text)
        ),
        (Some(ext), None) => format!(".{} files", etude_cli_support::shown_text(ext)),
        (None, Some(text)) => format!(
            "files named with \"{}\"",
            etude_cli_support::shown_text(text)
        ),
        (None, None) => "nothing".into(),
    };
    match &rule.folder {
        Some(folder) => format!("{what} → {}", etude_cli_support::shown_text(folder)),
        None => format!("{what} stay where they are"),
    }
}

/// What merging new rules into the file's text does.
#[derive(Debug, PartialEq, Eq)]
pub struct Merged {
    pub source: String,
    pub added: Vec<MemoryRule>,
    pub replaced: Vec<MemoryRule>,
}

/// The file with `new` merged in. A rule matching the same files as a saved
/// one replaces it; any other new rule is added at the end. When nothing is
/// replaced the person's text is kept byte for byte, comments included.
pub fn merge(original: Option<&str>, new: &[MemoryRule]) -> Result<Merged, String> {
    let mut rules = match original {
        Some(text) => parse(text)?,
        None => Vec::new(),
    };
    let mut added = Vec::new();
    let mut replaced = Vec::new();
    for rule in new {
        let same_match = rules.iter_mut().find(|saved| {
            saved.extension == rule.extension && saved.name_contains == rule.name_contains
        });
        match same_match {
            Some(saved) if saved.folder == rule.folder => {}
            Some(saved) => {
                *saved = rule.clone();
                replaced.push(rule.clone());
            }
            None => {
                rules.push(rule.clone());
                added.push(rule.clone());
            }
        }
    }
    if rules.len() > MAX_RULES {
        return Err(format!("the file would hold more than {MAX_RULES} rules"));
    }
    let source = if replaced.is_empty() && original.is_some() {
        let mut text = original.unwrap_or_default().to_owned();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        for rule in &added {
            text.push_str(&rule_block(rule));
        }
        text
    } else {
        let mut text = String::from(
            "# sweep preferences: plain rules sweep applies after its safety holds.\n\
             # Edit or delete any rule. `sweep PATH --no-memory` plans without them.\n\
             schema_version = 1\n",
        );
        for rule in &rules {
            text.push_str(&rule_block(rule));
        }
        text
    };
    if parse(&source)? != rules {
        return Err("the rules do not read back the same".into());
    }
    Ok(Merged {
        source,
        added,
        replaced,
    })
}

/// What a save did.
#[derive(Debug, PartialEq, Eq)]
pub struct Saved {
    pub added: Vec<MemoryRule>,
    pub replaced: Vec<MemoryRule>,
    /// False when every rule was already saved, so the file was left alone.
    pub written: bool,
    /// Set when the file was replaced but its folder could not be flushed.
    pub sync_problem: Option<String>,
}

/// Merge `new` into the saved preferences: under a lock on the state
/// folder, a private locked temporary file (mode 0600) is written, flushed
/// and renamed over the file, then the folder is flushed. A failure leaves
/// the old file as it was.
pub fn save(new: &[MemoryRule]) -> Result<Saved, String> {
    save_at(&path().map_err(|e| e.to_string())?, new)
}

pub(crate) fn save_at(path: &Path, new: &[MemoryRule]) -> Result<Saved, String> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let io = |e: std::io::Error| etude_cli_support::plain_io_error(&e);
    let parent = path
        .parent()
        .ok_or_else(|| "the preferences file has no folder".to_owned())?
        .to_path_buf();
    std::fs::create_dir_all(&parent).map_err(io)?;
    // Hold the folder for the read, the merge and the rename, so two sweeps
    // saving at once cannot both read the old file and lose one's rules.
    let folder = std::fs::File::open(&parent).map_err(io)?;
    let _lock = etude_core::journal::lock_state_folder(&parent, &folder).map_err(io)?;
    crate::existing_profile::remove_stale_pending_named(&parent, PENDING_PREFIX, PENDING_SUFFIX);
    let original = match read_bounded(path) {
        Ok(bytes) => Some(
            String::from_utf8(bytes)
                .map_err(|_| "the saved preferences are not UTF-8 text".to_owned())?,
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(io(e)),
    };
    let merged = merge(original.as_deref(), new)?;
    if merged.added.is_empty() && merged.replaced.is_empty() {
        return Ok(Saved {
            added: Vec::new(),
            replaced: Vec::new(),
            written: false,
            sync_problem: None,
        });
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp = parent.join(format!(
        "{PENDING_PREFIX}{}-{nanos}{PENDING_SUFFIX}",
        std::process::id()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    options.custom_flags(etude_core::open_flags::O_NOFOLLOW);
    let mut file = options.open(&temp).map_err(io)?;
    if let Err(error) = crate::existing_profile::try_lock_exclusive(&file) {
        let _ = std::fs::remove_file(&temp);
        return Err(io(error));
    }
    let written = file
        .set_permissions(std::fs::Permissions::from_mode(0o600))
        .and_then(|_| file.write_all(merged.source.as_bytes()))
        .and_then(|_| file.sync_all())
        .and_then(|_| std::fs::rename(&temp, path));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(io(error));
    }
    drop(file);
    let sync_problem = folder.sync_all().err().map(io);
    drop(folder);
    Ok(Saved {
        added: merged.added,
        replaced: merged.replaced,
        written: true,
        sync_problem,
    })
}

/// The rules usable in `root`: a move rule whose folder name is held there by
/// a file or a link, or names a package or a project folder (one item, which
/// takes no files), is set aside, so the files it would take fall through to
/// the built-in groups. Returns the usable rules and how many were set aside.
pub fn usable_in(rules: &[MemoryRule], root: &Path) -> (Vec<MemoryRule>, usize) {
    let mut usable = Vec::new();
    let mut set_aside = 0;
    for rule in rules {
        let blocked = rule.folder.as_ref().is_some_and(|folder| {
            std::fs::symlink_metadata(root.join(folder)).is_ok_and(|meta| !meta.is_dir())
                || etude_core::plan::is_unit_destination(root, folder)
        });
        if blocked {
            set_aside += 1;
        } else {
            usable.push(rule.clone());
        }
    }
    (usable, set_aside)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(ext: Option<&str>, text: Option<&str>, folder: Option<&str>) -> MemoryRule {
        MemoryRule {
            extension: ext.map(str::to_owned),
            name_contains: text.map(str::to_owned),
            folder: folder.map(str::to_owned),
        }
    }

    #[test]
    fn rules_are_plain_versioned_data() {
        let text = "schema_version = 1\n\n[[rules]]\nextension = \"PDF\"\nname_contains = \"Invoice\"\naction = \"move\"\nfolder = \"Invoices\"\n\n[[rules]]\nextension = \"log\"\naction = \"skip\"\n";
        assert_eq!(
            parse(text).unwrap(),
            vec![
                rule(Some("pdf"), Some("invoice"), Some("Invoices")),
                rule(Some("log"), None, None)
            ]
        );
        for bad in [
            "schema_version = 2\n",
            "[[rules]]\nextension = \"pdf\"\naction = \"skip\"\n",
            "schema_version = 1\n[[rules]]\naction = \"skip\"\n",
            "schema_version = 1\n[[rules]]\nextension = \"pdf\"\naction = \"move\"\n",
            "schema_version = 1\n[[rules]]\nextension = \"pdf\"\naction = \"skip\"\nfolder = \"A\"\n",
            "schema_version = 1\n[[rules]]\nextension = \"pdf\"\naction = \"move\"\nfolder = \"../x\"\n",
            "schema_version = 1\n[[rules]]\nextension = \"pdf\"\naction = \"move\"\nfolder = \".hidden\"\n",
            "schema_version = 1\n[[rules]]\nextension = \"p.df\"\naction = \"skip\"\n",
            "schema_version = 1\n[[rules]]\nextension = \"pdf\"\naction = \"delete\"\n",
            "schema_version = 1\n[[rules]]\nextension = \"pdf\"\nweight = \"0.7\"\n",
            "schema_version = 1\n[[rules]]\nextension = \"pdf\"\nextension = \"txt\"\naction = \"skip\"\n",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn merging_keeps_the_persons_text_and_replaces_same_match_rules() {
        let original =
            "schema_version = 1\n# mine\n[[rules]]\nextension = \"txt\"\naction = \"skip\"\n";
        let merged = merge(Some(original), &[rule(Some("pdf"), None, Some("Invoices"))]).unwrap();
        assert!(merged.source.starts_with(original));
        assert_eq!(merged.added.len(), 1);
        let again = merge(
            Some(&merged.source),
            &[rule(Some("pdf"), None, Some("Invoices"))],
        )
        .unwrap();
        assert!(again.added.is_empty() && again.replaced.is_empty());
        let replaced = merge(Some(&merged.source), &[rule(Some("pdf"), None, None)]).unwrap();
        assert_eq!(replaced.replaced, vec![rule(Some("pdf"), None, None)]);
        assert_eq!(
            parse(&replaced.source).unwrap(),
            vec![rule(Some("txt"), None, None), rule(Some("pdf"), None, None)]
        );
        let fresh = merge(None, &[rule(None, Some("a \"q\""), Some("Q"))]).unwrap();
        assert_eq!(
            parse(&fresh.source).unwrap(),
            vec![rule(None, Some("a \"q\""), Some("Q"))]
        );
    }

    #[test]
    fn a_save_is_private_atomic_and_idempotent() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "sweep-prefs-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let file = dir.join(FILE_NAME);
        let saved = save_at(&file, &[rule(Some("pdf"), None, Some("Invoices"))]).unwrap();
        assert!(saved.written);
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let again = save_at(&file, &[rule(Some("pdf"), None, Some("Invoices"))]).unwrap();
        assert!(!again.written);
        let loaded = load_at(&file).unwrap().unwrap();
        assert_eq!(
            loaded.rules,
            vec![rule(Some("pdf"), None, Some("Invoices"))]
        );
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .ends_with(PENDING_SUFFIX)
            })
            .collect();
        assert!(leftovers.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
