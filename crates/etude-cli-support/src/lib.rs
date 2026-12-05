//! Small presentation helpers shared by the command-line tools.

pub mod args;
pub mod contract;
pub mod envelope;
pub mod lock;
pub mod problems;
pub mod progress;
pub mod reason;
pub mod system_tool;

/// `text` in a form a shell reads back as one word, for commands the tools print
/// for someone to run next. None when it cannot be pasted safely: a control
/// character must not reach the terminal through a suggested command.
pub fn shell_word(text: &str) -> Option<String> {
    if text.is_empty() || text.chars().any(char::is_control) {
        return None;
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || "_./~=:,@%+-".contains(c);
    if text.chars().all(plain) && !text.starts_with('-') && !text.starts_with('~') {
        return Some(text.to_owned());
    }
    Some(format!("'{}'", text.replace('\'', "'\\''")))
}

/// A name the caller typed, in full, for an error message. Control characters
/// are replaced so a hostile name cannot send escape codes to the terminal.
pub fn shown_text(text: &str) -> String {
    etude_core::shown_text(text)
}

/// A path the caller typed, for an error message. See [`shown_text`]. Names of
/// files the tool found by itself stay redacted; this is not for those.
pub fn shown(path: &std::path::Path) -> String {
    shown_text(&path.display().to_string())
}

/// `1 file`, `2 files`.
pub fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub use etude_core::quoted_path;

/// An operating system error in a person's words: `permission denied`, without
/// the `(os error 13)` tail.
pub fn plain_io_error(error: &std::io::Error) -> String {
    let text = error.to_string();
    let text = text.split(" (os error").next().unwrap_or_default();
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Why a journal could not be used, without the internal prefix.
pub fn plain_journal_error(error: &etude_core::journal::JournalError) -> String {
    use etude_core::journal::JournalError as E;
    match error {
        E::Io(error) => plain_io_error(error),
        E::Malformed(what) | E::Seal(what) => (*what).to_owned(),
        E::NotFound => "no undo record was found".to_owned(),
        E::SameTime(ids) => format!(
            "{} undo records have the same time, so which one is newer is not known",
            ids.len()
        ),
        E::NotARecordFile(path) => format!("{} is not a regular file", crate::shown(path)),
    }
}

/// What to print when the journal key cannot be used. `--no-journal` is named
/// only by a command that takes it, because it removes undo and cannot help any
/// other command. Nothing has changed when this prints.
pub fn journal_key_problem(
    tool: &str,
    why: &dyn std::fmt::Display,
    supplied: bool,
    takes_no_journal: bool,
) -> String {
    #[cfg(target_os = "macos")]
    let fix = if supplied {
        "Fix ETUDE_JOURNAL_KEY, or unset it to use the login keychain.".to_owned()
    } else {
        "Unlock the login keychain, or set ETUDE_JOURNAL_KEY to 64 hex digits.".to_owned()
    };
    #[cfg(not(target_os = "macos"))]
    let fix = {
        let Ok(dir) = etude_core::journal::state_dir() else {
            return format!("{tool}: {}", etude_core::journal::MissingStateFolder);
        };
        let key_file = shown(&dir.join("journal.key"));
        if supplied {
            format!(
                "Fix ETUDE_JOURNAL_KEY, or unset it to use the key file at {key_file} (mode 0600, readable only by you)."
            )
        } else {
            format!(
                "Check the key file at {key_file} (mode 0600, readable only by you), or set ETUDE_JOURNAL_KEY to 64 hex digits."
            )
        }
    };
    let mut text =
        format!("{tool}: the journal key is unusable: {why}\n{fix} Nothing was changed.");
    if takes_no_journal {
        text.push_str("\nThe only alternative is --no-journal; it removes undo.");
    }
    text
}

/// Report an unconfigured undo store through the active tool's envelope.
pub fn missing_state_folder(
    tool: &str,
    error: etude_core::journal::MissingStateFolder,
) -> std::process::ExitCode {
    eprintln!("{tool}: {error}");
    envelope::reason(reason::Reason::of(reason::Code::MissingInput));
    envelope::status("refused");
    std::process::ExitCode::from(2)
}

/// Text for a journal that could not be written while acting.
pub fn journal_write_problem(error: &etude_core::journal::JournalError) -> String {
    let Ok(dir) = etude_core::journal::state_dir() else {
        return etude_core::journal::MissingStateFolder.to_string();
    };
    format!(
        "cannot save the undo record in {}: {}",
        shown(&dir),
        plain_journal_error(error)
    )
}

/// Text for an undo record this run could not hold before restoring: where
/// it is, why when the system said why, that nothing was restored, and to run
/// the same command again.
///
/// Holding opens the record for writing and locks it, so a record that cannot
/// be written (immutable, read-only volume) or locked (a failed remote lock)
/// is refused here, before anything moves. The reason is read by opening the
/// record the same way again; it only explains the refusal and decides nothing.
/// The step is the same command, not a rebuilt one: a rebuilt `--id` command
/// would drop narrowing options such as an item or `--if-due`.
pub fn unheld_record(path: &std::path::Path) -> String {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(etude_core::open_flags::NOFOLLOW_NONBLOCK);
    }
    let place = path.parent().map_or_else(|| shown(path), shown);
    let why = match options.open(path) {
        Err(error) => format!(
            "could not open the undo record in {place}: {}",
            plain_io_error(&error)
        ),
        Ok(_) => format!("could not lock the undo record in {place}"),
    };
    format!(
        "{why}. Nothing was restored.\n\
         \x20      When that is fixed, run the same command again."
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn unheld_record_names_the_place_the_reason_and_the_step() {
        let dir = std::env::temp_dir().join(format!("etude-unheld-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let record = dir.join("stash-x.journal");
        let text = super::unheld_record(&record);
        assert!(text.starts_with(&format!(
            "could not open the undo record in {}: no such file or directory.",
            super::shown(&dir)
        )));
        assert!(text.contains("Nothing was restored."));
        assert!(text.ends_with("run the same command again."));
        // Opens, so the refusal was the lock: no reason is invented.
        std::fs::write(&record, b"").unwrap();
        assert!(super::unheld_record(&record).starts_with(&format!(
            "could not lock the undo record in {}. Nothing",
            super::shown(&dir)
        )));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn printed_names_and_counts_read_correctly() {
        use std::path::Path;
        assert_eq!(super::shown(Path::new("/a/b\x1b[31m c")), "/a/b?[31m c");
        assert_eq!(super::counted(1, "file", "files"), "1 file");
        assert_eq!(super::counted(0, "file", "files"), "0 files");
        assert_eq!(super::counted(2, "entry", "entries"), "2 entries");
        assert_eq!(super::quoted_path(Path::new("/a b")), "'/a b'");
        assert_eq!(super::quoted_path(Path::new("/it's")), "'/it'\\''s'");
        assert_eq!(super::quoted_path(Path::new("/a\nb'c")), "$'/a\\x0ab\\'c'");
        let denied = std::io::Error::from_raw_os_error(13);
        assert_eq!(super::plain_io_error(&denied), "permission denied");
    }
}
