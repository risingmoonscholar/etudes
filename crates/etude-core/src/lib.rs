//! etude-core: the classification engine.
//!
//! Zero dependencies. Nothing in this crate can open a socket, because there is
//! no third-party code here at all.
//!
//! Scanning and classification decide from **filesystem and Finder
//! organization metadata only**: names, sizes, timestamps, file type, and
//! whether a Finder tag is present. Finder comments are never read. Tag names
//! are read only by `--scheme tags`, to add to them. Regular document markers are opened to check access, without reading
//! their contents.
//! The journal's edge-hash step reads bytes, but it does not decide anything:
//! it reads the first and last 4 KiB of a file it moves, to detect changes
//! before undo.

pub mod apply;
pub mod classify;
pub mod journal;
pub mod json;
#[cfg(target_os = "linux")]
pub mod linux_iflags;
#[cfg(target_os = "linux")]
mod linux_permissions;
#[cfg(target_os = "linux")]
pub mod linux_rename;
pub mod open_flags;
pub mod output;
pub mod plan;
pub mod proposal;
pub mod redact;
pub mod scan;
pub mod sha256;
pub mod tags;

pub use apply::{ApplyFailure, ApplyReport, UndoReport};
pub use journal::Journal;
pub use plan::{Group, Plan, Signal};
pub use scan::{Entry, ScanConfig, ScanError, ScanOutcome};

/// A name a person typed, in full, for a message. Control characters and line
/// breaks become `?`, so a hostile name cannot send escape codes to the
/// terminal or split a message across lines. Quotes are left as they are.
pub fn shown_text(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// A path as one shell word for a printed next step, always quoted. A name that
/// holds a control character or invalid UTF-8 uses `$'...'` escapes, so the step
/// still works when pasted and no raw control byte reaches the terminal.
pub fn quoted_path(path: &std::path::Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.chars().any(char::is_control) => {
            format!("'{}'", text.replace('\'', "'\\''"))
        }
        _ => {
            let mut word = String::from("$'");
            for byte in bytes {
                match byte {
                    b'\'' => word.push_str("\\'"),
                    b'\\' => word.push_str("\\\\"),
                    0x20..=0x7e => word.push(char::from(*byte)),
                    _ => word.push_str(&format!("\\x{byte:02x}")),
                }
            }
            word.push('\'');
            word
        }
    }
}

/// Why sweep declined to act on a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Untouched {
    /// Matched a personal-records pattern. Never grouped, never moved.
    LooksPersonal(Category),
    /// No detector claimed it with enough confidence.
    NoClearGroup,
    /// The file is already directly inside the folder its group moves files
    /// into (a saved route's folder, or a group folder that is already here);
    /// it does not need to move.
    AlreadyInDestination,
    /// Changed within the grace window. Too recent to judge: a file someone
    /// touched an hour ago is one they are using, and a file that arrived an
    /// hour ago has not been dealt with yet. Either way, moving it now is
    /// moving something out from under a person mid-task.
    TooRecent,
    /// A download still in flight. Moving one produces a partial file at a
    /// destination the downloader is not writing to, and it never completes.
    InFlight,
    /// A project document (.flp, .blend, ...) sitting loose at the top level
    /// of the swept folder. It used to refuse the entire sweep -- the first
    /// professional to test sweep hit exit 2 on a Downloads folder because
    /// one stray .flp had been downloaded into it. The folder is not a
    /// project; the document is just here.
    ProjectDocument,
    /// In a file family the loose document above could reference (Media,
    /// Images, Scripts, Data). A .flp's samples are Media, a .blend's
    /// textures are Images -- the reference surface is exactly the families,
    /// so holding them protects a flat project folder while everything the
    /// document could not reference (Documents, Archives, Installers) still
    /// sorts. Carries the marker's name so the output can say WHY.
    NearProjectDocument(String),
    /// In a file family (Media, Images, Scripts, Data) sitting directly beside
    /// a locked sibling folder whose contents were not entered; a project
    /// document inside that locked folder might reference it.
    NearLockedFolder,
    /// A tag plan only: the file already carries the tag the plan would add,
    /// so there is nothing to add.
    TagAlreadyPresent,
    /// A tag plan only: the file's tag attribute could not be read, or is not
    /// a list of tags sweep can parse. Its tag state is unknown, so nothing is
    /// added to it.
    TagStateUnreadable,
}

/// Categories of personal record sweep recognises well enough to refuse.
///
/// These names are used in **counts only**. Never to name a destination
/// directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    Tax,
    Identity,
    Medical,
    Financial,
    Credential,
    Legal,
}

impl Category {
    pub fn describe(self) -> &'static str {
        match self {
            Category::Tax => "tax documents",
            Category::Identity => "identity documents",
            Category::Medical => "medical records",
            Category::Financial => "financial records",
            Category::Credential => "credentials or keys",
            Category::Legal => "legal documents",
        }
    }
}
