//! Stable machine-readable outcome codes shared by the command line tools.

use etude_core::json as j;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryClass {
    NotNeeded,
    Never,
    AfterChange,
    Later,
}

impl RetryClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotNeeded => "not_needed",
            Self::Never => "never",
            Self::AfterChange => "after_change",
            Self::Later => "later",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    Done,
    NothingToDo,
    InvalidArguments,
    UnknownOption,
    MissingInput,
    UnsupportedFormat,
    InsufficientSpace,
    InternalError,
    ProjectFolder,
    DestinationExists,
    DestinationOutsideRoot,
    PlanStale,
    ProfileMissing,
    DownloadInFlight,
    NotDueYet,
    JournalUnreadable,
    JournalKeyUnavailable,
    JournalWriteFailed,
    UnknownOperation,
    UnsafeInput,
    PermissionDenied,
    OperationIncomplete,
    UnknownItem,
    ItemAssignedTwice,
    ArchiveUnreadable,
    SizeLimitExceeded,
    ExtractionStopped,
    PrivateCopyUnopened,
    ProfileInvalid,
    ProfileWriteFailed,
    SecretsFound,
    InputChanged,
    JournalTimesTied,
}

impl Code {
    pub const REFUSAL_CODES: &[Self] = &[
        Self::InvalidArguments,
        Self::UnknownOption,
        Self::MissingInput,
        Self::UnsupportedFormat,
        Self::InsufficientSpace,
        Self::InternalError,
        Self::ProjectFolder,
        Self::DestinationExists,
        Self::DestinationOutsideRoot,
        Self::PlanStale,
        Self::ProfileMissing,
        Self::DownloadInFlight,
        Self::NotDueYet,
        Self::JournalUnreadable,
        Self::JournalKeyUnavailable,
        Self::JournalWriteFailed,
        Self::UnknownOperation,
        Self::UnsafeInput,
        Self::PermissionDenied,
        Self::OperationIncomplete,
        Self::UnknownItem,
        Self::ItemAssignedTwice,
        Self::ArchiveUnreadable,
        Self::SizeLimitExceeded,
        Self::ExtractionStopped,
        Self::PrivateCopyUnopened,
        Self::ProfileInvalid,
        Self::ProfileWriteFailed,
        Self::SecretsFound,
        Self::InputChanged,
        Self::JournalTimesTied,
    ];
}

#[derive(Debug, Clone, Copy)]
pub struct CodeSpec {
    pub code: Code,
    pub name: &'static str,
    pub retry: RetryClass,
    pub subject_kind: Option<&'static str>,
    pub operations: &'static [&'static str],
    pub explanation: &'static str,
}

pub const CODES: &[CodeSpec] = &[
    CodeSpec {
        code: Code::InvalidArguments,
        name: "invalid_arguments",
        retry: RetryClass::Never,
        subject_kind: None,
        operations: &["all"],
        explanation: "The arguments do not form a supported request.",
    },
    CodeSpec {
        code: Code::UnknownOption,
        name: "unknown_option",
        retry: RetryClass::Never,
        subject_kind: None,
        operations: &["all"],
        explanation: "An option is not recognized by this command.",
    },
    CodeSpec {
        code: Code::MissingInput,
        name: "missing_input",
        retry: RetryClass::AfterChange,
        subject_kind: Some("input"),
        operations: &["all"],
        explanation: "The requested input is absent or no longer available; choose an existing input.",
    },
    CodeSpec {
        code: Code::UnsupportedFormat,
        name: "unsupported_format",
        retry: RetryClass::Never,
        subject_kind: None,
        operations: &["unpack:extract", "pack:pack", "pack:dry_run"],
        explanation: "This format is outside the tool's supported set.",
    },
    CodeSpec {
        code: Code::InsufficientSpace,
        name: "insufficient_space",
        retry: RetryClass::AfterChange,
        subject_kind: Some("destination"),
        operations: &[
            "sweep:apply",
            "sweep:review",
            "sweep:apply_exported_plan",
            "sweep:undo",
            "sweep:export_plan",
            "stash:stash",
            "stash:apply_exported_plan",
            "stash:export_plan",
            "stash:select",
            "stash:pop",
            "unpack:extract",
            "sweep:apply_saved_plan",
            "sweep:save_plan",
            "pack:pack",
        ],
        explanation: "The destination volume lacks the working space this request needs; choose a suitable destination or reduce the input.",
    },
    CodeSpec {
        code: Code::InternalError,
        name: "internal_error",
        retry: RetryClass::Never,
        subject_kind: None,
        operations: &["all"],
        explanation: "The tool stopped on an internal failure; inspect its result and local state before choosing another action.",
    },
    CodeSpec {
        code: Code::ProjectFolder,
        name: "project_folder",
        retry: RetryClass::Never,
        subject_kind: None,
        operations: &["sweep:scan", "sweep:apply", "stash:stash"],
        explanation: "The folder is a project and this request is refused for that folder.",
    },
    CodeSpec {
        code: Code::DestinationExists,
        name: "destination_exists",
        retry: RetryClass::AfterChange,
        subject_kind: Some("destination"),
        operations: &[
            "sweep:apply",
            "sweep:propose",
            "sweep:undo",
            "sweep:export_plan",
            "stash:stash",
            "stash:export_plan",
            "stash:pop",
            "unpack:extract",
            "sweep:save_plan",
            "sweep:apply_saved_plan",
            "pack:pack",
            "pack:dry_run",
        ],
        explanation: "The destination is occupied; choose or make a vacant destination before retrying.",
    },
    CodeSpec {
        code: Code::DestinationOutsideRoot,
        name: "destination_outside_root",
        retry: RetryClass::AfterChange,
        subject_kind: Some("destination"),
        operations: &[
            "sweep:apply",
            "sweep:propose",
            "stash:stash",
            "sweep:save_plan",
            "sweep:apply_saved_plan",
        ],
        explanation: "The destination is outside the selected plan root; change the destination or plan.",
    },
    CodeSpec {
        code: Code::PlanStale,
        name: "plan_stale",
        retry: RetryClass::AfterChange,
        subject_kind: Some("plan"),
        operations: &[
            "sweep:apply",
            "sweep:propose",
            "stash:stash",
            "sweep:save_plan",
            "sweep:apply_saved_plan",
        ],
        explanation: "The plan cannot run as made: what it saw has changed, or a folder it needs is locked. Clear any lock, then plan again.",
    },
    CodeSpec {
        code: Code::ProfileMissing,
        name: "profile_missing",
        retry: RetryClass::AfterChange,
        subject_kind: Some("profile"),
        operations: &[
            "sweep:scan",
            "sweep:apply",
            "sweep:review",
            "sweep:save_plan",
        ],
        explanation: "No saved profile exists; add one or choose another scheme.",
    },
    CodeSpec {
        code: Code::DownloadInFlight,
        name: "download_in_flight",
        retry: RetryClass::Later,
        subject_kind: Some("download_in_flight"),
        operations: &["sweep:scan", "stash:stash", "unpack:extract", "unpack:list"],
        explanation: "The input appears to still be downloading and may be checked later.",
    },
    CodeSpec {
        code: Code::NotDueYet,
        name: "not_due_yet",
        retry: RetryClass::Later,
        subject_kind: Some("journal"),
        operations: &["stash:pop"],
        explanation: "The journal entry is not due yet; the same request may succeed later without changing the caller's request.",
    },
    CodeSpec {
        code: Code::JournalUnreadable,
        name: "journal_unreadable",
        retry: RetryClass::AfterChange,
        subject_kind: Some("journal"),
        operations: &[
            "sweep:apply",
            "sweep:undo",
            "sweep:status",
            "stash:stash",
            "stash:pop",
            "stash:inspect",
            "stash:status",
            "stash:select",
            "stash:gc",
        ],
        explanation: "A saved journal cannot be read: wrong key, damaged, or denied. Waiting does not help; restore its key or access first.",
    },
    CodeSpec {
        code: Code::JournalKeyUnavailable,
        name: "journal_key_unavailable",
        retry: RetryClass::AfterChange,
        subject_kind: Some("journal"),
        operations: &[
            "sweep:apply",
            "sweep:undo",
            "sweep:status",
            "stash:stash",
            "stash:pop",
            "stash:inspect",
            "stash:status",
            "stash:select",
            "stash:gc",
            "unpack:extract",
            "pack:pack",
        ],
        explanation: "The journal key is unusable or cannot be reached; fix ETUDE_JOURNAL_KEY, unlock the login keychain (macOS), or check journal.key (Linux).",
    },
    CodeSpec {
        code: Code::JournalWriteFailed,
        name: "journal_write_failed",
        retry: RetryClass::AfterChange,
        subject_kind: Some("journal"),
        operations: &[
            "sweep:apply",
            "sweep:review",
            "sweep:apply_exported_plan",
            "sweep:undo",
            "stash:stash",
            "stash:apply_exported_plan",
            "stash:pop",
            "stash:select",
            "sweep:apply_saved_plan",
            "unpack:extract",
            "pack:pack",
        ],
        explanation: "The journal could not be written; free space or fix the state directory before retrying.",
    },
    CodeSpec {
        code: Code::UnknownOperation,
        name: "unknown_operation",
        retry: RetryClass::Never,
        subject_kind: None,
        operations: &[
            "sweep:status",
            "sweep:undo",
            "stash:status",
            "stash:pop",
            "stash:inspect",
        ],
        explanation: "No journal contains the requested durable operation id.",
    },
    CodeSpec {
        code: Code::UnsafeInput,
        name: "unsafe_input",
        retry: RetryClass::AfterChange,
        subject_kind: Some("input"),
        operations: &[
            "sweep:scan",
            "sweep:apply",
            "stash:stash",
            "stash:select",
            "stash:gc",
            "unpack:extract",
            "sweep:save_plan",
            "pack:pack",
            "pack:dry_run",
        ],
        explanation: "The input violates a safety rule; change the input before retrying.",
    },
    CodeSpec {
        code: Code::PermissionDenied,
        name: "permission_denied",
        retry: RetryClass::AfterChange,
        subject_kind: Some("input"),
        operations: &["all"],
        explanation: "The request lacks required access; change the relevant permissions before retrying.",
    },
    CodeSpec {
        code: Code::OperationIncomplete,
        name: "operation_incomplete",
        retry: RetryClass::AfterChange,
        subject_kind: Some("journal"),
        operations: &[
            "sweep:apply",
            "sweep:undo",
            "stash:stash",
            "stash:pop",
            "stash:gc",
            "sweep:apply_saved_plan",
        ],
        explanation: "The operation stopped part-way; inspect its journal or filesystem and resolve the reported condition before continuing.",
    },
    CodeSpec {
        code: Code::UnknownItem,
        name: "unknown_item",
        retry: RetryClass::Never,
        subject_kind: Some("item"),
        operations: &["sweep:propose", "stash:pop", "sweep:save_plan"],
        explanation: "The request names an item that is not in the plan or the stash it addresses; the same request cannot work.",
    },
    CodeSpec {
        code: Code::ItemAssignedTwice,
        name: "item_assigned_twice",
        retry: RetryClass::Never,
        subject_kind: Some("item"),
        operations: &["sweep:propose", "sweep:save_plan"],
        explanation: "The proposal names one item more than once; the same proposal cannot work.",
    },
    CodeSpec {
        code: Code::ArchiveUnreadable,
        name: "archive_unreadable",
        retry: RetryClass::AfterChange,
        subject_kind: Some("input"),
        operations: &["unpack:extract", "unpack:list"],
        explanation: "The archive is damaged, incomplete or not the format its name says; obtain a good copy before retrying.",
    },
    CodeSpec {
        code: Code::SizeLimitExceeded,
        name: "size_limit_exceeded",
        retry: RetryClass::AfterChange,
        subject_kind: Some("input"),
        operations: &["unpack:extract"],
        explanation: "Extraction passed its size limit; raise the limit with --max-size if the archive is trusted.",
    },
    CodeSpec {
        code: Code::ExtractionStopped,
        name: "extraction_stopped",
        retry: RetryClass::Later,
        subject_kind: Some("input"),
        operations: &["unpack:extract"],
        explanation: "A stop signal ended the extraction before anything reached the destination; run it again when ready, after removing any leftover folder the message names.",
    },
    CodeSpec {
        code: Code::PrivateCopyUnopened,
        name: "private_copy_unopened",
        retry: RetryClass::Later,
        subject_kind: Some("input"),
        operations: &["unpack:extract", "unpack:list"],
        explanation: "The system extractor could not open unpack's private copy of the archive on any attempt, which can happen while other programs run; the archive was not found to be damaged, and the same request may work when run again.",
    },
    CodeSpec {
        code: Code::ProfileInvalid,
        name: "profile_invalid",
        retry: RetryClass::AfterChange,
        subject_kind: Some("profile"),
        operations: &[
            "sweep:scan",
            "sweep:apply",
            "sweep:review",
            "sweep:propose",
            "sweep:save_plan",
        ],
        explanation: "The saved profile exists but cannot be used as written; correct the file before retrying.",
    },
    CodeSpec {
        code: Code::ProfileWriteFailed,
        name: "profile_write_failed",
        retry: RetryClass::AfterChange,
        subject_kind: Some("profile"),
        operations: &[
            "sweep:apply",
            "sweep:apply_saved_plan",
            "sweep:apply_exported_plan",
        ],
        explanation: "Routes could not be saved to the profile; the result says whether files moved. Fix the profile or its folder, or add the route by hand.",
    },
    CodeSpec {
        code: Code::SecretsFound,
        name: "secrets_found",
        retry: RetryClass::AfterChange,
        subject_kind: Some("input"),
        operations: &["pack:pack", "pack:dry_run"],
        explanation: "Files that look like secrets (environment files, private keys, credential files) would be packed; nothing was written. Leave them out with --exclude or .gitignore, or remove them, before retrying.",
    },
    CodeSpec {
        code: Code::InputChanged,
        name: "input_changed",
        retry: RetryClass::Later,
        subject_kind: Some("input"),
        operations: &["pack:pack"],
        explanation: "A file changed while it was being packed, so the archive would not match the folder; nothing was published. Run it again once the folder is still.",
    },
    CodeSpec {
        code: Code::JournalTimesTied,
        name: "journal_times_tied",
        retry: RetryClass::AfterChange,
        subject_kind: Some("journal"),
        operations: &["sweep:undo", "stash:pop"],
        explanation: "Two or more saved journals carry the same time, so the tool cannot tell which one is newer and guesses nothing. Each one still opens by its id; details.same_time_records lists each id with its step.",
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    kind: &'static str,
    path: Option<String>,
    seconds: Option<u64>,
}

impl Subject {
    pub fn path(kind: &'static str, path: &str) -> Self {
        Self {
            kind,
            path: Some(path.into()),
            seconds: None,
        }
    }

    pub fn wait(kind: &'static str, seconds: Option<u64>) -> Self {
        Self {
            kind,
            path: None,
            seconds,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    code: Code,
    retry: RetryClass,
    subject: Option<Subject>,
}

impl Reason {
    pub const fn completed() -> Self {
        Self {
            code: Code::Done,
            retry: RetryClass::NotNeeded,
            subject: None,
        }
    }

    pub const fn nothing_to_do() -> Self {
        Self {
            code: Code::NothingToDo,
            retry: RetryClass::NotNeeded,
            subject: None,
        }
    }

    pub fn nothing_to_do_later(subject: Subject) -> Self {
        Self {
            code: Code::NothingToDo,
            retry: RetryClass::Later,
            subject: Some(subject),
        }
    }

    pub fn refusal(code: Code, subject: Option<Subject>) -> Self {
        let spec = CODES
            .iter()
            .find(|spec| spec.code == code)
            .expect("refusal code has a contract entry");
        assert_eq!(
            spec.subject_kind.is_some(),
            subject.is_some(),
            "refusal subject presence disagrees with the code contract"
        );
        if let (Some(expected), Some(actual)) = (spec.subject_kind, &subject) {
            assert_eq!(
                expected, actual.kind,
                "refusal subject kind disagrees with the code contract"
            );
        }
        Self {
            code,
            retry: spec.retry,
            subject,
        }
    }

    /// A refusal with the subject its contract entry requires, carrying no path.
    /// It cannot disagree with the contract, so it cannot panic.
    pub fn of(code: Code) -> Self {
        let subject = CODES
            .iter()
            .find(|spec| spec.code == code)
            .and_then(|spec| spec.subject_kind)
            .map(|kind| Subject::wait(kind, None));
        Self::refusal(code, subject)
    }

    pub fn json(&self) -> String {
        let spec = if matches!(self.code, Code::Done | Code::NothingToDo) {
            None
        } else {
            CODES.iter().find(|spec| spec.code == self.code)
        };
        if let Some(spec) = spec {
            assert_eq!(
                spec.retry, self.retry,
                "refusal retry class disagrees with the code contract"
            );
        }
        let mut fields = vec![
            ("code", j::str(self.name())),
            ("retry", j::str(self.retry.as_str())),
        ];
        if let Some(subject) = &self.subject {
            let mut subject_fields = vec![("kind", j::str(subject.kind))];
            if let Some(path) = subject.path.as_deref() {
                subject_fields.push(("path", j::str(path)));
            }
            if let Some(seconds) = subject.seconds {
                subject_fields.push(("seconds", j::num(seconds)));
            }
            fields.push(("subject", j::obj(&subject_fields)));
        }
        j::obj(&fields)
    }

    pub const fn name(&self) -> &'static str {
        match self.code {
            Code::Done => "done",
            Code::NothingToDo => "nothing_to_do",
            Code::InvalidArguments => "invalid_arguments",
            Code::UnknownOption => "unknown_option",
            Code::MissingInput => "missing_input",
            Code::UnsupportedFormat => "unsupported_format",
            Code::InsufficientSpace => "insufficient_space",
            Code::InternalError => "internal_error",
            Code::ProjectFolder => "project_folder",
            Code::DestinationExists => "destination_exists",
            Code::DestinationOutsideRoot => "destination_outside_root",
            Code::PlanStale => "plan_stale",
            Code::ProfileMissing => "profile_missing",
            Code::DownloadInFlight => "download_in_flight",
            Code::NotDueYet => "not_due_yet",
            Code::JournalUnreadable => "journal_unreadable",
            Code::JournalKeyUnavailable => "journal_key_unavailable",
            Code::JournalWriteFailed => "journal_write_failed",
            Code::UnknownOperation => "unknown_operation",
            Code::UnsafeInput => "unsafe_input",
            Code::PermissionDenied => "permission_denied",
            Code::OperationIncomplete => "operation_incomplete",
            Code::UnknownItem => "unknown_item",
            Code::ItemAssignedTwice => "item_assigned_twice",
            Code::ArchiveUnreadable => "archive_unreadable",
            Code::SizeLimitExceeded => "size_limit_exceeded",
            Code::ExtractionStopped => "extraction_stopped",
            Code::PrivateCopyUnopened => "private_copy_unopened",
            Code::ProfileInvalid => "profile_invalid",
            Code::ProfileWriteFailed => "profile_write_failed",
            Code::SecretsFound => "secrets_found",
            Code::InputChanged => "input_changed",
            Code::JournalTimesTied => "journal_times_tied",
        }
    }
}

pub fn codes_json(tool: &str) -> String {
    let tool_operations: &[&str] = match tool {
        "sweep" => &[
            "scan",
            "apply",
            "undo",
            "forget",
            "verify",
            "lesson",
            "review",
            "export_plan",
            "apply_exported_plan",
            "status",
            "propose",
            "save_plan",
            "apply_saved_plan",
        ],
        "stash" => &[
            "stash",
            "pop",
            "status",
            "inspect",
            "select",
            "export_plan",
            "apply_exported_plan",
            "gc",
        ],
        "unpack" => &["extract", "list"],
        "pack" => &["pack", "dry_run"],
        _ => &[],
    };
    j::arr(
        CODES
            .iter()
            .filter(|spec| {
                spec.operations.contains(&"all")
                    || spec
                        .operations
                        .iter()
                        .any(|op| op.starts_with(&format!("{tool}:")))
            })
            .map(|spec| {
                let operations = tool_operations.iter().filter(|operation| {
                    spec.operations.contains(&"all")
                        || spec
                            .operations
                            .contains(&format!("{tool}:{operation}").as_str())
                });
                j::obj(&[
                    ("code", j::str(spec.name)),
                    ("retry", j::str(spec.retry.as_str())),
                    (
                        "subject_kind",
                        spec.subject_kind
                            .map(j::str)
                            .unwrap_or_else(|| "null".into()),
                    ),
                    (
                        "operations",
                        j::arr(operations.map(|operation| j::str(operation))),
                    ),
                    ("why", j::str(spec.explanation)),
                ])
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_classes_and_subjects_are_typed_and_stable() {
        assert_eq!(RetryClass::NotNeeded.as_str(), "not_needed");
        assert_eq!(RetryClass::Never.as_str(), "never");
        assert_eq!(RetryClass::AfterChange.as_str(), "after_change");
        assert_eq!(RetryClass::Later.as_str(), "later");
        let reason = Reason::refusal(
            Code::DownloadInFlight,
            Some(Subject::path("download_in_flight", "/Desktop")),
        );
        assert_eq!(
            reason.json(),
            r#"{"code":"download_in_flight","retry":"later","subject":{"kind":"download_in_flight","path":"/Desktop"}}"#
        );
        let not_due = Reason::refusal(Code::NotDueYet, Some(Subject::wait("journal", None)));
        assert_eq!(
            not_due.json(),
            r#"{"code":"not_due_yet","retry":"later","subject":{"kind":"journal"}}"#
        );
    }

    #[test]
    fn catalog_codes_are_snake_case_and_retryable_codes_name_a_subject() {
        assert_eq!(CODES.len(), Code::REFUSAL_CODES.len());
        for spec in CODES {
            assert!(
                spec.name
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
            );
            assert!(!spec.operations.is_empty());
            // A retryable code always names a subject. The two item codes are
            // the only `never` codes that also name one: the item to fix.
            if spec.retry != RetryClass::Never {
                assert!(spec.subject_kind.is_some(), "{}", spec.name);
            } else if spec.subject_kind.is_some() {
                assert!(
                    ["unknown_item", "item_assigned_twice"].contains(&spec.name),
                    "{}",
                    spec.name
                );
            }
            assert!(Code::REFUSAL_CODES.contains(&spec.code));
        }
        for code in Code::REFUSAL_CODES {
            assert!(CODES.iter().any(|spec| spec.code == *code));
        }
        let sweep = codes_json("sweep");
        assert!(sweep.contains("\"code\":\"download_in_flight\""));
        assert!(sweep.contains("\"retry\":\"later\""));
        assert!(sweep.contains("\"subject_kind\":\"download_in_flight\""));
        assert!(sweep.contains("\"subject_kind\":null"));
        assert!(!sweep.contains("\"all\""));
        assert!(codes_json("unpack").contains("\"code\":\"download_in_flight\""));
    }

    /// A contract must not promise a code no code path in that tool produces.
    /// These were listed and never returned; a caller cannot plan around them.
    #[test]
    fn a_tool_lists_no_code_it_cannot_return() {
        for tool in ["sweep", "stash", "unpack"] {
            let listed = codes_json(tool);
            for never_returned in [
                "folder_busy",
                "recent_files",
                "empty_selection",
                "user_cancelled",
            ] {
                assert!(
                    !listed.contains(&format!("\"code\":\"{never_returned}\"")),
                    "{tool} lists {never_returned}"
                );
            }
        }
        assert!(codes_json("stash").contains("\"code\":\"download_in_flight\""));
        // An unknown id is the same answer from every stash command that takes one.
        let stash = codes_json("stash");
        let unknown = stash
            .split("{\"code\":")
            .find(|row| row.starts_with("\"unknown_operation\""))
            .expect("stash lists unknown_operation");
        for operation in ["pop", "status", "inspect"] {
            assert!(unknown.contains(&format!("\"{operation}\"")), "{unknown}");
        }
    }

    #[test]
    fn insufficient_space_and_internal_failure_have_explicit_contract_codes() {
        let space = Reason::refusal(
            Code::InsufficientSpace,
            Some(Subject::wait("destination", None)),
        );
        assert_eq!(
            space.json(),
            r#"{"code":"insufficient_space","retry":"after_change","subject":{"kind":"destination"}}"#
        );
        let internal = Reason::refusal(Code::InternalError, None);
        assert_eq!(
            internal.json(),
            r#"{"code":"internal_error","retry":"never"}"#
        );
        assert!(codes_json("unpack").contains("\"code\":\"insufficient_space\""));
    }

    /// A copy the extractor could not open says nothing about the archive, so
    /// the code asks for the same request again, later, and only unpack lists it.
    #[test]
    fn an_unopened_private_copy_is_retried_later_and_only_unpack_lists_it() {
        let unopened = Reason::refusal(
            Code::PrivateCopyUnopened,
            Some(Subject::wait("input", None)),
        );
        assert_eq!(
            unopened.json(),
            r#"{"code":"private_copy_unopened","retry":"later","subject":{"kind":"input"}}"#
        );
        let unpack = codes_json("unpack");
        let row = unpack
            .split("{\"code\":")
            .find(|row| row.starts_with("\"private_copy_unopened\""))
            .expect("unpack lists private_copy_unopened");
        assert!(row.contains(r#""operations":["extract","list"]"#), "{row}");
        for tool in ["sweep", "stash"] {
            assert!(
                !codes_json(tool).contains("private_copy_unopened"),
                "{tool}"
            );
        }
    }

    /// Every refusal code can be built without a panic, and waiting never heals
    /// a journal problem: the bad key, the damaged record and the failed write.
    #[test]
    fn every_code_builds_and_journal_problems_are_not_later() {
        for code in Code::REFUSAL_CODES {
            let reason = Reason::of(*code);
            assert!(reason.json().contains(reason.name()));
        }
        for code in [
            Code::JournalUnreadable,
            Code::JournalKeyUnavailable,
            Code::JournalWriteFailed,
            Code::JournalTimesTied,
        ] {
            let json = Reason::of(code).json();
            assert!(json.contains(r#""retry":"after_change""#), "{json}");
            assert!(json.contains(r#""subject":{"kind":"journal"}"#), "{json}");
        }
    }

    /// A tie is not a damaged journal: it has its own code, waiting does not
    /// end it, and only the commands that choose by time list it.
    #[test]
    fn same_time_journals_have_their_own_code_where_time_chooses() {
        assert_eq!(
            Reason::of(Code::JournalTimesTied).json(),
            r#"{"code":"journal_times_tied","retry":"after_change","subject":{"kind":"journal"}}"#
        );
        for (tool, operations) in [("sweep", r#"["undo"]"#), ("stash", r#"["pop"]"#)] {
            let listed = codes_json(tool);
            let row = listed
                .split("{\"code\":")
                .find(|row| row.starts_with("\"journal_times_tied\""))
                .unwrap_or_else(|| panic!("{tool} lists journal_times_tied"));
            assert!(
                row.contains(&format!(r#""operations":{operations}"#)),
                "{row}"
            );
        }
        assert!(!codes_json("unpack").contains("journal_times_tied"));
    }

    #[test]
    #[should_panic(expected = "refusal subject presence disagrees")]
    fn retryable_reason_cannot_be_built_without_its_subject() {
        let _ = Reason::refusal(Code::DownloadInFlight, None);
    }
}
