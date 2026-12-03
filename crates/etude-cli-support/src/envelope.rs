//! Versioned per-invocation results; receipts describe instrumented reads only.
use etude_core::json as j;
use std::cell::RefCell;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCHEMA_VERSION: u32 = 4;
pub const FIELDS: &[&str] = &[
    "schema_version",
    "tool_version",
    "operation_id",
    "status",
    "scope",
    "observations",
    "effects",
    "verification",
    "recovery",
    "disclosure",
    "details",
    "reason",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Operation {
    Contract,
    Help,
    Version,
    #[default]
    Scan,
    ScanWithInspectContent,
    SavePlan,
    ExportPlan,
    Propose,
    Apply,
    ApplyExportedPlan,
    ApplySavedPlan,
    Review,
    Undo,
    Forget,
    Verify,
    Lesson,
    Status,
    StatusAll,
    Stash,
    Pop,
    Inspect,
    Gc,
    List,
    Extract,
    Pack,
    DryRun,
}

impl Operation {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Contract => "contract",
            Self::Help => "help",
            Self::Version => "version",
            Self::Scan => "scan",
            Self::ScanWithInspectContent => "scan_with_inspect_content",
            Self::SavePlan => "save_plan",
            Self::ExportPlan => "export_plan",
            Self::Propose => "propose",
            Self::Apply => "apply",
            Self::ApplyExportedPlan => "apply_exported_plan",
            Self::ApplySavedPlan => "apply_saved_plan",
            Self::Review => "review",
            Self::Undo => "undo",
            Self::Forget => "forget",
            Self::Verify => "verify",
            Self::Lesson => "lesson",
            Self::Status => "status",
            Self::StatusAll => "status_all",
            Self::Stash => "stash",
            Self::Pop => "pop",
            Self::Inspect => "inspect",
            Self::Gc => "gc",
            Self::List => "list",
            Self::Extract => "extract",
            Self::Pack => "pack",
            Self::DryRun => "dry_run",
        }
    }
}

/// Exhaustive recovery classification for every operation. Adding a new
/// [`Operation`] variant fails compilation here until its recovery mode and
/// conditions are stated explicitly.
fn recovery_classification(
    operation: Operation,
    tool: &str,
    journal_enabled: bool,
    no_undo_needed: bool,
    has_recovery_operation: bool,
) -> (&'static str, Vec<&'static str>) {
    if no_undo_needed {
        return ("no_operation_undo_needed", Vec::new());
    }
    let journal_conditions = || {
        vec![
            "readable_journal_and_same_key",
            "unchanged_items_and_vacant_original_paths",
            if tool == "stash" {
                "progress_writable"
            } else {
                "journal_not_expired_and_progress_writable"
            },
        ]
    };
    let output_undo_conditions = || {
        vec![
            "readable_journal_and_same_key",
            "every_created_item_unchanged_and_nothing_added",
            "journal_not_expired",
        ]
    };
    match operation {
        Operation::Apply
        | Operation::ApplyExportedPlan
        | Operation::ApplySavedPlan
        | Operation::Stash
        | Operation::Review => {
            if journal_enabled {
                ("conditional_journal_restore", journal_conditions())
            } else {
                ("manual_restore_required", Vec::new())
            }
        }
        Operation::Undo | Operation::Pop => (
            "retry_remaining_journal_entries_after_resolving_refusals",
            if journal_enabled {
                journal_conditions()
            } else {
                Vec::new()
            },
        ),
        Operation::Gc => ("none_purged_items_are_deleted", Vec::new()),
        Operation::ExportPlan => ("explicit_plan_artifact_owner_managed", Vec::new()),
        Operation::Extract => {
            if has_recovery_operation {
                (
                    "etudes_undo_removes_the_output_while_unchanged",
                    output_undo_conditions(),
                )
            } else {
                ("source_archive_retained_no_undo", Vec::new())
            }
        }
        Operation::Pack => {
            if has_recovery_operation {
                (
                    "etudes_undo_removes_the_output_while_unchanged",
                    output_undo_conditions(),
                )
            } else {
                ("source_retained_remove_the_new_archive_to_undo", Vec::new())
            }
        }
        Operation::Contract
        | Operation::Help
        | Operation::Version
        | Operation::Scan
        | Operation::ScanWithInspectContent
        | Operation::SavePlan
        | Operation::Propose
        | Operation::Forget
        | Operation::Verify
        | Operation::Lesson
        | Operation::Status
        | Operation::StatusAll
        | Operation::Inspect
        | Operation::List
        | Operation::DryRun => ("no_operation_undo_needed", Vec::new()),
    }
}

#[derive(Default)]
struct ResultState {
    enabled: bool,
    tool: String,
    version: String,
    operation: Operation,
    operation_id: String,
    recovery_operation: Option<String>,
    payloads: Vec<String>,
    move_notices: Vec<String>,
    status: Option<&'static str>,
    scope: String,
    journal_enabled: bool,
    no_undo_needed: bool,
    progress_json: bool,
    effects: std::collections::BTreeMap<&'static str, usize>,
    reason: Option<crate::reason::Reason>,
}
thread_local! { static RESULT: RefCell<ResultState> = RefCell::new(ResultState::default()); }

pub fn begin(tool: &str, version: &str, args: &[String]) {
    etude_core::scan::reset_receipt();
    let flags = || args.iter().take_while(|arg| *arg != "--");
    let first = args.first().map(String::as_str);
    let operation = match first {
        Some("contract") => Operation::Contract,
        Some("help" | "--help" | "-h") => Operation::Help,
        Some("version" | "--version" | "-V") => Operation::Version,
        Some("apply") if tool == "sweep" => Operation::Apply,
        Some("undo") if tool == "sweep" => Operation::Undo,
        Some("forget") if tool == "sweep" => Operation::Forget,
        Some("verify") if tool == "sweep" => Operation::Verify,
        Some("lesson") if tool == "sweep" => Operation::Lesson,
        Some("review") if tool == "sweep" => Operation::Review,
        Some("status") if tool == "sweep" => Operation::Status,
        Some("propose") if tool == "sweep" => Operation::Propose,
        Some("pop" | "restore") if tool == "stash" => Operation::Pop,
        Some("status" | "list") if tool == "stash" => Operation::Status,
        Some("inspect") if tool == "stash" => Operation::Inspect,
        Some("gc") if tool == "stash" => Operation::Gc,
        _ if tool == "unpack" && flags().any(|arg| arg == "--list") => Operation::List,
        _ if tool == "pack" && flags().any(|arg| arg == "--dry-run") => Operation::DryRun,
        _ => match tool {
            "sweep" => Operation::Scan,
            "stash" => Operation::Stash,
            "pack" => Operation::Pack,
            _ => Operation::Extract,
        },
    };
    let operation = if operation == Operation::Scan && flags().any(|arg| arg == "--inspect-content")
    {
        Operation::ScanWithInspectContent
    } else if operation == Operation::Status && flags().any(|arg| arg == "--all") {
        Operation::StatusAll
    } else {
        operation
    };
    let operation = if operation == Operation::Propose {
        operation
    } else if tool == "sweep"
        && operation == Operation::Apply
        && flags().any(|arg| arg == "--plan-id")
    {
        Operation::ApplySavedPlan
    } else if tool == "sweep"
        && matches!(
            operation,
            Operation::Scan | Operation::ScanWithInspectContent
        )
        && flags().any(|arg| arg == "--plan")
    {
        Operation::SavePlan
    } else if matches!(tool, "sweep" | "stash") && flags().any(|arg| arg == "--export-plan") {
        Operation::ExportPlan
    } else if matches!(tool, "sweep" | "stash") && flags().any(|arg| arg == "--plan") {
        Operation::ApplyExportedPlan
    } else {
        operation
    };
    let tool_kind = match tool {
        "sweep" => crate::contract::Tool::Sweep,
        "stash" => crate::contract::Tool::Stash,
        "pack" => crate::contract::Tool::Pack,
        _ => crate::contract::Tool::Unpack,
    };
    let scope = crate::contract::invocation_scope(tool_kind, operation.as_str());
    RESULT.with(|state| {
        *state.borrow_mut() = ResultState {
            enabled: flags().any(|arg| arg == "--json") || operation == Operation::Contract,
            tool: tool.into(),
            version: version.into(),
            operation,
            operation_id: format!(
                "{}-{}-{}",
                tool,
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ),
            recovery_operation: None,
            payloads: Vec::new(),
            move_notices: Vec::new(),
            status: None,
            scope,
            journal_enabled: !flags().any(|arg| arg == "--no-journal"),
            no_undo_needed: false,
            progress_json: flags().any(|arg| arg == crate::progress::FLAG),
            effects: std::collections::BTreeMap::new(),
            reason: None,
        }
    });
}

pub fn print(value: String) {
    RESULT.with(|state| {
        let mut state = state.borrow_mut();
        if state.enabled {
            if value.starts_with('{') && value.ends_with('}') {
                state.payloads.push(value);
            } else {
                std::eprintln!("{value}");
            }
        } else {
            std::println!("{value}");
        }
    });
}

pub fn prompt(value: String) {
    RESULT.with(|state| {
        if !state.borrow().enabled {
            std::print!("{value}");
        } else {
            std::eprint!("{value}");
        }
    });
}

pub fn detail(value: String) {
    RESULT.with(|state| {
        let mut state = state.borrow_mut();
        if state.enabled {
            state.payloads.push(value);
        }
    });
}

/// Add one field to the result's details object, making one if there is none.
pub fn detail_field(key: &str, value: String) {
    RESULT.with(|state| {
        let mut state = state.borrow_mut();
        if !state.enabled {
            return;
        }
        let field = format!("{}:{value}", j::str(key));
        match state.payloads.last_mut() {
            Some(last) if last.starts_with('{') && last.ends_with('}') => {
                last.pop();
                if last.len() > 1 {
                    last.push(',');
                }
                last.push_str(&field);
                last.push('}');
            }
            _ => state.payloads.push(format!("{{{field}}}")),
        }
    });
}

/// The details payloads gathered so far, for tests.
#[cfg(test)]
pub(crate) fn payloads_for_tests() -> Vec<String> {
    RESULT.with(|state| state.borrow().payloads.clone())
}

pub fn status(value: &'static str) {
    assert!(["done", "nothing_to_do", "refused", "incomplete", "error"].contains(&value));
    RESULT.with(|state| state.borrow_mut().status = Some(value));
}

pub fn reason(value: crate::reason::Reason) {
    RESULT.with(|state| state.borrow_mut().reason = Some(value));
}

pub fn effect(name: &'static str, count: usize) {
    RESULT.with(|state| {
        state.borrow_mut().effects.insert(name, count);
    });
}

pub fn operation_id() -> String {
    RESULT.with(|state| state.borrow().operation_id.clone())
}

pub fn tool_version() -> String {
    RESULT.with(|state| state.borrow().version.clone())
}

pub fn progress_json() -> bool {
    RESULT.with(|state| state.borrow().progress_json)
}

fn outcome(explicit: Option<&'static str>, code: ExitCode) -> &'static str {
    explicit.unwrap_or(if code == ExitCode::from(1) {
        "nothing_to_do"
    } else if code == ExitCode::from(2) {
        "refused"
    } else if code != ExitCode::SUCCESS {
        "error"
    } else {
        "done"
    })
}

/// Whether the result of this invocation reads done or nothing to do.
pub fn outcome_finished(code: ExitCode) -> bool {
    RESULT.with(|state| {
        matches!(
            outcome(state.borrow().status, code),
            "done" | "nothing_to_do"
        )
    })
}

/// Attach the journal's durable identifier without changing the per-run id.
pub fn recovery_operation(id: &str) {
    assert!(
        !id.is_empty(),
        "durable recovery operation id cannot be empty"
    );
    RESULT.with(|state| state.borrow_mut().recovery_operation = Some(id.to_owned()));
}

/// Record that this run made the local journal key file.
///
/// The result counts it in `effects.counters` as `journal_key_files_created`,
/// so a caller that reads only standard output learns that the key now sits
/// in the state folder beside the records. Its path is on standard error.
pub fn key_file_created(_path: &std::path::Path) {
    effect("journal_key_files_created", 1);
}

/// The durable id attached by [`recovery_operation`], if any.
pub fn recovery_id() -> Option<String> {
    RESULT.with(|state| state.borrow().recovery_operation.clone())
}

/// Nothing moved, so there is nothing to restore, whatever the command was.
pub fn no_undo_needed() {
    RESULT.with(|state| state.borrow_mut().no_undo_needed = true);
}

fn resolved_reason(
    code: ExitCode,
    reason: Option<crate::reason::Reason>,
) -> Result<crate::reason::Reason, &'static str> {
    if let Some(reason) = reason {
        return Ok(reason);
    }
    if code == ExitCode::SUCCESS {
        return Ok(crate::reason::Reason::completed());
    }
    if code == ExitCode::from(1) {
        return Ok(crate::reason::Reason::nothing_to_do());
    }
    Err("a refusal or error result has no classified reason")
}

pub fn move_notices(notices: &[etude_core::apply::MoveNotice]) {
    for notice in notices {
        let path = etude_core::redact::path(&notice.path);
        eprintln!(
            "Item {} ({}): {}",
            notice.index + 1,
            crate::shown_text(&path),
            notice.message
        );
        RESULT.with(|state| {
            let mut state = state.borrow_mut();
            if state.enabled {
                state.move_notices.push(j::obj(&[
                    ("entry_index", j::num(notice.index)),
                    ("path", j::str(&path)),
                    ("message", j::str(&notice.message)),
                ]));
            }
        });
    }
}

pub fn apply_notices(
    result: &Result<etude_core::apply::ApplyReport, etude_core::apply::ApplyFailure>,
) {
    move_notices(match result {
        Ok(report) => &report.move_notices,
        Err(failure) => &failure.move_notices,
    });
}

pub fn finish(code: ExitCode) {
    let notices = RESULT.with(|state| std::mem::take(&mut state.borrow_mut().move_notices));
    if !notices.is_empty() {
        detail_field("move_notices", j::arr(notices));
    }
    RESULT.with(|state| {
        let state = state.borrow();
        if !state.enabled { return; }
        let details = match state.payloads.as_slice() { [] => "{}".into(), [value] => value.clone(), values => j::arr(values.iter().cloned()) };
        let status = outcome(state.status, code);
        let id = &state.operation_id;
        let (recovery, conditions) = recovery_classification(
            state.operation,
            &state.tool,
            state.journal_enabled,
            state.no_undo_needed,
            state.recovery_operation.is_some(),
        );
        let claim = |name: &str, verdict: &str| j::obj(&[("claim", j::str(name)), ("status", j::str(verdict))]);
        let reason = resolved_reason(code, state.reason.clone())
            .ok()
            .as_ref()
            .map(crate::reason::Reason::json)
            .unwrap_or_else(|| "null".into());
        std::println!("{}", j::obj(&[
            ("schema_version", j::num(SCHEMA_VERSION)),
            ("tool_version", j::str(&state.version)),
            ("operation_id", j::str(id)),
            ("status", j::str(status)),
            ("scope", state.scope.clone()),
            ("observations", etude_core::scan::receipt_json()),
            ("effects", j::obj(&[
                ("outcome", j::str(status)),
                ("counters", j::arr(state.effects.iter().map(|(name, count)| {
                    j::obj(&[("name", j::str(name)), ("count", j::num(count))])
                }))),
                ("unproven", j::arr([j::str("effects outside reported operation accounting; zero counters do not prove no effects")])),
            ])),
            ("verification", j::arr([claim("command_completed", if code == ExitCode::SUCCESS || code == ExitCode::from(1) { "pass" } else { "fail" }), claim("complete_read_coverage", "unproven"), claim("subprocess_network_absence", "unproven")])),
            ("recovery", j::obj(&[("mode", j::str(recovery)), ("conditions", j::arr(conditions.into_iter().map(j::str))), ("verification", j::str("unproven; consult operation details and filesystem before retrying")), ("operation", j::str(state.recovery_operation.as_deref().unwrap_or("")))])),
            ("disclosure", j::obj(&[("receipt_contains", j::str("read categories and outcomes only; no contents, keys or environment values")), ("zero_counters", j::str("not evidence of no access")), ("details", j::str("may contain operation paths; treat as sensitive"))])),
            ("details", details),
            ("reason", reason),
        ]));
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn sweep_status_has_status_scope() {
        super::begin("sweep", "0.5.4", &["status".into(), "--json".into()]);
        super::RESULT.with(|state| {
            let state = state.borrow();
            assert_eq!(state.operation, super::Operation::Status);
            assert!(state.scope.contains("status"));
        });
    }

    #[test]
    fn apply_saved_plan_reports_journal_recovery_with_and_without_no_journal() {
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();

        // Journalled apply_saved_plan: conditional_journal_restore with conditions.
        super::begin(
            "sweep",
            "0.6.0",
            &args(&[
                "apply",
                "--plan-id",
                "p-0123456789abcdef",
                "--yes",
                "--json",
            ]),
        );
        super::RESULT.with(|state| {
            let state = state.borrow();
            assert_eq!(state.operation, super::Operation::ApplySavedPlan);
            assert!(state.journal_enabled);
            let (mode, conditions) = super::recovery_classification(
                state.operation,
                &state.tool,
                state.journal_enabled,
                state.no_undo_needed,
                state.recovery_operation.is_some(),
            );
            assert_eq!(mode, "conditional_journal_restore");
            assert_eq!(
                conditions,
                vec![
                    "readable_journal_and_same_key",
                    "unchanged_items_and_vacant_original_paths",
                    "journal_not_expired_and_progress_writable",
                ]
            );
        });

        // With --no-journal: manual_restore_required and empty conditions.
        super::begin(
            "sweep",
            "0.6.0",
            &args(&[
                "apply",
                "--plan-id",
                "p-0123456789abcdef",
                "--yes",
                "--no-journal",
                "--json",
            ]),
        );
        super::RESULT.with(|state| {
            let state = state.borrow();
            assert_eq!(state.operation, super::Operation::ApplySavedPlan);
            assert!(!state.journal_enabled);
            let (mode, conditions) = super::recovery_classification(
                state.operation,
                &state.tool,
                state.journal_enabled,
                state.no_undo_needed,
                state.recovery_operation.is_some(),
            );
            assert_eq!(mode, "manual_restore_required");
            assert!(conditions.is_empty());
        });

        // When nothing moved (no_undo_needed), recovery mode is no_operation_undo_needed.
        super::no_undo_needed();
        super::RESULT.with(|state| {
            let state = state.borrow();
            let (mode, conditions) = super::recovery_classification(
                state.operation,
                &state.tool,
                state.journal_enabled,
                state.no_undo_needed,
                state.recovery_operation.is_some(),
            );
            assert_eq!(mode, "no_operation_undo_needed");
            assert!(conditions.is_empty());
        });
    }

    #[test]
    fn flags_after_double_dash_do_not_change_operation_or_envelope_mode() {
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        super::begin("unpack", "0.6.0", &args(&["--", "--list", "--json"]));
        super::RESULT.with(|state| {
            let state = state.borrow();
            assert_eq!(state.operation, super::Operation::Extract);
            assert!(!state.enabled);
        });
        super::begin("pack", "0.6.0", &args(&["--json", "--", "--no-journal"]));
        super::RESULT.with(|state| {
            let state = state.borrow();
            assert_eq!(state.operation, super::Operation::Pack);
            assert!(state.enabled);
            assert!(state.journal_enabled);
        });
    }

    #[test]
    fn schema_fields_require_a_version_bump() {
        assert_eq!(super::SCHEMA_VERSION, 4);
        assert_eq!(
            super::FIELDS,
            &[
                "schema_version",
                "tool_version",
                "operation_id",
                "status",
                "scope",
                "observations",
                "effects",
                "verification",
                "recovery",
                "disclosure",
                "details",
                "reason"
            ]
        );
    }

    #[test]
    fn recovery_carries_a_durable_operation_id_separately() {
        super::begin("sweep", "0.5.4", &["apply".into(), "--json".into()]);
        super::recovery_operation("sweep-journal-123");
        super::RESULT.with(|state| {
            let state = state.borrow();
            assert_ne!(state.operation_id, "sweep-journal-123");
            assert_eq!(
                state.recovery_operation.as_deref(),
                Some("sweep-journal-123")
            );
        });
    }

    #[test]
    fn the_progress_flag_after_a_double_dash_is_a_name_and_not_a_request() {
        let args = |words: &[&str]| {
            words
                .iter()
                .map(|word| word.to_string())
                .collect::<Vec<_>>()
        };
        super::begin(
            "stash",
            "0.5.4",
            &args(&["select", "--progress-json", "--", "a"]),
        );
        assert!(super::progress_json());
        super::begin(
            "stash",
            "0.5.4",
            &args(&["select", "--", "--progress-json"]),
        );
        assert!(!super::progress_json());
    }

    #[test]
    fn an_unset_refusal_reason_is_an_error_instead_of_a_default_code() {
        assert!(super::resolved_reason(std::process::ExitCode::from(2), None).is_err());
        assert!(super::resolved_reason(std::process::ExitCode::from(3), None).is_err());
        assert_eq!(
            super::resolved_reason(std::process::ExitCode::SUCCESS, None)
                .unwrap()
                .name(),
            "done"
        );
        assert_eq!(
            super::resolved_reason(std::process::ExitCode::from(1), None)
                .unwrap()
                .name(),
            "nothing_to_do"
        );
    }
}
