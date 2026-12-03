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

#[derive(Default)]
struct ResultState {
    enabled: bool,
    tool: String,
    version: String,
    operation: String,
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
    let first = args.first().map(String::as_str);
    let operation = match first {
        Some("contract") => "contract",
        Some("help" | "--help" | "-h") => "help",
        Some("version" | "--version" | "-V") => "version",
        Some(
            "apply" | "undo" | "forget" | "verify" | "lesson" | "review" | "status" | "propose",
        ) if tool == "sweep" => first.unwrap(),
        Some("pop" | "status" | "inspect" | "gc") if tool == "stash" => first.unwrap(),
        Some("restore") if tool == "stash" => "pop",
        Some("list") if tool == "stash" => "status",
        _ if tool == "unpack" && args.iter().any(|arg| arg == "--list") => "list",
        _ if tool == "pack"
            && args
                .iter()
                .take_while(|arg| *arg != "--")
                .any(|arg| arg == "--dry-run") =>
        {
            "dry_run"
        }
        _ => match tool {
            "sweep" => "scan",
            "stash" => "stash",
            "pack" => "pack",
            _ => "extract",
        },
    }
    .to_string();
    let operation = if operation == "scan" && args.iter().any(|arg| arg == "--inspect-content") {
        "scan_with_inspect_content".into()
    } else if operation == "status" && args.iter().any(|arg| arg == "--all") {
        "status_all".into()
    } else {
        operation
    };
    let flags = || args.iter().take_while(|arg| *arg != "--");
    let operation = if operation == "propose" {
        operation
    } else if tool == "sweep" && operation == "apply" && flags().any(|arg| arg == "--plan-id") {
        "apply_saved_plan".to_string()
    } else if tool == "sweep"
        && (operation == "scan" || operation == "scan_with_inspect_content")
        && flags().any(|arg| arg == "--plan")
    {
        "save_plan".to_string()
    } else if matches!(tool, "sweep" | "stash") && args.iter().any(|arg| arg == "--export-plan") {
        "export_plan".to_string()
    } else if matches!(tool, "sweep" | "stash") && args.iter().any(|arg| arg == "--plan") {
        "apply_exported_plan".to_string()
    } else {
        operation
    };
    let tool_kind = match tool {
        "sweep" => crate::contract::Tool::Sweep,
        "stash" => crate::contract::Tool::Stash,
        "pack" => crate::contract::Tool::Pack,
        _ => crate::contract::Tool::Unpack,
    };
    let scope = crate::contract::invocation_scope(tool_kind, &operation);
    RESULT.with(|state| {
        *state.borrow_mut() = ResultState {
            enabled: args.iter().any(|arg| arg == "--json") || operation == "contract",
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
            journal_enabled: !args.iter().any(|arg| arg == "--no-journal"),
            no_undo_needed: false,
            progress_json: args
                .iter()
                .take_while(|arg| *arg != "--")
                .any(|arg| arg == crate::progress::FLAG),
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
        let recovery = match state.operation.as_str() {
            _ if state.no_undo_needed => "no_operation_undo_needed",
            "apply" | "stash" | "review" | "apply_exported_plan" if !state.journal_enabled => "manual_restore_required",
            "apply" | "stash" | "review" | "apply_exported_plan" => "conditional_journal_restore",
            "gc" => "none_purged_items_are_deleted",
            "undo" | "pop" => "retry_remaining_journal_entries_after_resolving_refusals",
            "export_plan" => "explicit_plan_artifact_owner_managed",
            "extract" | "pack" if state.recovery_operation.is_some() => "etudes_undo_removes_the_output_while_unchanged",
            "extract" => "source_archive_retained_no_undo",
            "pack" => "source_retained_remove_the_new_archive_to_undo",
            _ => "no_operation_undo_needed",
        };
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
            ("recovery", j::obj(&[("mode", j::str(recovery)), ("conditions", j::arr(if matches!(state.operation.as_str(), "extract" | "pack") && state.recovery_operation.is_some() { vec![j::str("readable_journal_and_same_key"), j::str("every_created_item_unchanged_and_nothing_added"), j::str("journal_not_expired")] } else if state.journal_enabled && !state.no_undo_needed && matches!(state.operation.as_str(), "apply" | "stash" | "review" | "undo" | "pop" | "apply_exported_plan") { vec![j::str("readable_journal_and_same_key"), j::str("unchanged_items_and_vacant_original_paths"), j::str(if state.tool == "stash" { "progress_writable" } else { "journal_not_expired_and_progress_writable" })] } else { vec![] })), ("verification", j::str("unproven; consult operation details and filesystem before retrying")), ("operation", j::str(state.recovery_operation.as_deref().unwrap_or("")))])),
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
            assert_eq!(state.operation, "status");
            assert!(state.scope.contains("status"));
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
