//! Versioned capability declarations, not receipts or evidence of access.
//!
//! The binary probes in scripts/check-tool-contracts.py pin these declarations
//! and compare them with independent filesystem observations. A declaration
//! describes what is allowed; it never certifies what happened in a run.

use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use etude_core::json as j;

pub const SCHEMA_VERSION: u32 = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Sweep,
    Stash,
    Unpack,
    Pack,
}

/// The output suffixes pack writes, by the same table its dispatch uses.
pub const PACK_SUFFIXES: &[(&str, &str)] =
    &[(".tar.gz", "tar.gz"), (".tgz", "tar.gz"), (".tar", "tar")];

/// The schema version of pack's declaration.
pub const PACK_SCHEMA_VERSION: u32 = 4;

/// This table is also the unpack dispatch table. Aliases are real formats on
/// the command surface and must be enumerated, not hidden behind a family name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    Gz,
    Dmg,
}

pub const ARCHIVE_SUFFIXES: &[(&str, ArchiveFormat)] = &[
    (".tar.gz", ArchiveFormat::TarGz),
    (".tgz", ArchiveFormat::TarGz),
    (".tar.bz2", ArchiveFormat::TarBz2),
    (".tbz", ArchiveFormat::TarBz2),
    (".tar.xz", ArchiveFormat::TarXz),
    (".txz", ArchiveFormat::TarXz),
    (".tar", ArchiveFormat::Tar),
    (".zip", ArchiveFormat::Zip),
    (".jar", ArchiveFormat::Zip),
    (".dmg", ArchiveFormat::Dmg),
    (".gz", ArchiveFormat::Gz),
];

fn strings(values: &[&str]) -> String {
    j::arr(values.iter().map(|s| j::str(s)))
}

fn scope(operation: &str, reads: &[&str], writes: &[&str]) -> String {
    j::obj(&[
        ("operation", j::str(operation)),
        ("reads", strings(reads)),
        ("writes", strings(writes)),
    ])
}

fn formats(supported: &[&str], unsupported: &[&str]) -> String {
    j::obj(&[
        ("supported", strings(supported)),
        ("unsupported", strings(unsupported)),
        ("unlisted", j::str("unsupported")),
        ("matching", j::str("case_insensitive_suffix")),
    ])
}

/// Handle only the contract command, before migration, pruning, key acquisition
/// or any filesystem work. No environment values, filenames or keys are output.
pub fn command(
    tool: Tool,
    version: &str,
    args: &[String],
    text_exts: &[&str],
    text_max_bytes: Option<usize>,
) -> ExitCode {
    if args.len() > 2 || args.get(1).is_some_and(|arg| arg != "--json") {
        eprintln!("contract accepts only --json");
        crate::envelope::reason(crate::reason::Reason::refusal(
            crate::reason::Code::InvalidArguments,
            None,
        ));
        return ExitCode::from(2);
    }
    crate::envelope::print(declaration(tool, version, text_exts, text_max_bytes));
    ExitCode::SUCCESS
}

pub fn declaration(
    tool: Tool,
    version: &str,
    text_exts: &[&str],
    text_max_bytes: Option<usize>,
) -> String {
    if tool == Tool::Pack {
        return pack_declaration(version);
    }
    let name = match tool {
        Tool::Sweep => "sweep",
        Tool::Stash => "stash",
        Tool::Unpack | Tool::Pack => "unpack",
    };
    let custody = !matches!(tool, Tool::Unpack);
    // Unpack moves nothing, but it does keep an undo record of what it made.
    let journals = custody || tool == Tool::Unpack;
    let operations = operation_scopes(tool);
    let startup = startup_scope(tool);
    let content_formats = if matches!(tool, Tool::Sweep) {
        let suffixes: Vec<String> = text_exts.iter().map(|ext| format!(".{ext}")).collect();
        let suffixes: Vec<&str> = suffixes.iter().map(String::as_str).collect();
        formats(
            &suffixes,
            &[
                ".pdf", ".doc", ".docx", ".xls", ".xlsx", ".ppt", ".pptx", ".zip", ".tar", ".gz",
                ".jpg", ".png",
            ],
        )
    } else {
        formats(&[], &["all"])
    };
    let supported_archives: Vec<&str> = ARCHIVE_SUFFIXES
        .iter()
        .filter(|(_, format)| *format != ArchiveFormat::Dmg)
        .map(|(suffix, _)| *suffix)
        .collect();
    let archive_formats = if matches!(tool, Tool::Unpack) {
        formats(
            &supported_archives,
            &[
                ".dmg", ".rar", ".7z", ".bz2", ".xz", ".tbz2", ".zst", ".tar.zst",
            ],
        )
    } else {
        formats(&[], &["all"])
    };
    let operation_id = format!(
        "contract-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let mut fields = vec![
        (
            "schema_version",
            j::num(match tool {
                Tool::Sweep => SCHEMA_VERSION + 19,
                Tool::Stash => 17,
                Tool::Unpack => SCHEMA_VERSION + 9,
                // Pack's own declaration states PACK_SCHEMA_VERSION.
                Tool::Pack => SCHEMA_VERSION + 9,
            }),
        ),
        ("tool_version", j::str(version)),
        ("operation_id", j::str(&operation_id)),
        ("status", j::str("done")),
        ("tool", j::str(name)),
        ("kind", j::str("capability_contract")),
        ("refusal_codes", crate::reason::codes_json(name)),
        ("contract_query", scope("contract", &[], &[])),
        (
            "observation_scope",
            j::obj(&[
                (
                    "default_user_content",
                    j::str(if custody {
                        "metadata_only"
                    } else {
                        "archive_bytes"
                    }),
                ),
                (
                    "content_exceptions",
                    strings(match tool {
                        Tool::Sweep => &[
                            "explicit_tty_consent_text_prefix",
                            "cross_device_copy",
                            "journal_fingerprint_prefixes",
                            "builtin_proposer_first_4096_bytes_of_eligible_text_files_with_--plan_and_--intent_or_--proposer_builtin",
                        ],
                        Tool::Stash => &[
                            "cross_device_copy",
                            "journal_fingerprint_prefixes",
                            "explicit_selection_path_list_bytes",
                        ],
                        Tool::Unpack | Tool::Pack => &[
                            "system_extractor_reads_private_archive_copy",
                            "published_files_read_in_full_for_the_undo_record_unless_--no-journal",
                        ],
                    }),
                ),
                (
                    "symlinks",
                    j::str(if matches!(tool, Tool::Stash) {
                        "move_link_itself"
                    } else {
                        "refuse_or_skip"
                    }),
                ),
                (
                    "environment",
                    strings(match tool {
                        Tool::Sweep => &[
                            "HOME",
                            "TMPDIR",
                            "ETUDE_STATE_DIR",
                            "XDG_STATE_HOME",
                            "XDG_DATA_HOME",
                            "ETUDE_JOURNAL_KEY",
                            "ETUDE_ALLOW_ROOT",
                            "SWEEP_GRACE_SECS",
                        ],
                        Tool::Stash => &[
                            "HOME",
                            "TMPDIR",
                            "ETUDE_STATE_DIR",
                            "XDG_STATE_HOME",
                            "XDG_DATA_HOME",
                            "ETUDE_JOURNAL_KEY",
                            "ETUDE_ALLOW_ROOT",
                        ],
                        Tool::Unpack | Tool::Pack => &[
                            "HOME",
                            "TMPDIR",
                            "ETUDE_STATE_DIR",
                            "XDG_STATE_HOME",
                            "ETUDE_JOURNAL_KEY",
                        ],
                    }),
                ),
                (
                    "subprocess_environment",
                    j::str(if matches!(tool, Tool::Sweep) {
                        "env_clear_with_fixed_PATH_and_LC_ALL=C_for_mdls_(macos_only);_inherited_by_/usr/bin/security_for_keychain_(macos_only);_inherited_by_explicit_proposer"
                    } else if custody {
                        "env_clear_with_fixed_PATH_and_LC_ALL=C_for_mdls_(macos_only);_inherited_by_/usr/bin/security_for_keychain_(macos_only)"
                    } else {
                        "env_clear_with_fixed_PATH_trusted_dirs_and_LC_ALL=C_for_archive_and_df_tools;_inherited_by_/usr/bin/security_for_keychain_(macos_only)"
                    }),
                ),
            ]),
        ),
        (
            "mutation_scope",
            j::obj(&[("operations", j::arr(operations)), ("startup", startup)]),
        ),
        (
            "network",
            j::obj(&[
                ("policy", j::str("none")),
                ("runtime_enforcement", j::str("none")),
                (
                    "subprocesses",
                    strings(if matches!(tool, Tool::Sweep) {
                        &[
                            "/usr/bin/security_(macos_only)",
                            "/usr/bin/mdls_package_fallback_(macos_only;_never_path)",
                            "caller_named_proposer_if_--proposer",
                        ]
                    } else if custody {
                        &[
                            "/usr/bin/security_(macos_only)",
                            "/usr/bin/mdls_package_fallback_(macos_only;_never_path)",
                        ]
                    } else {
                        &[
                            "/usr/bin_or_/bin_or_/run/current-system/sw/bin/unzip_(info-zip;_never_path)",
                            "/usr/bin_or_/bin_or_/run/current-system/sw/bin/tar_(gnu_tar_or_bsdtar_version_allowlist;_never_path)",
                            "/usr/bin_or_/bin_or_/run/current-system/sw/bin/gzip_-d_-c_(never_path)",
                            "/usr/bin_or_/bin_or_/run/current-system/sw/bin/df_(free_space;_never_path)",
                            "/usr/bin/security_for_the_journal_key_unless_--no-journal_(macos_only)",
                        ]
                    }),
                ),
                ("subprocess_network_verified", j::bool(false)),
            ]),
        ),
        (
            "overwrite",
            j::obj(&[
                ("user_destinations", j::str("refused")),
                (
                    "owned_state",
                    j::str(if custody {
                        "journal_updates_replace"
                    } else {
                        "private_staging_and_a_new_undo_record"
                    }),
                ),
            ]),
        ),
        (
            "deletion",
            j::obj(&[
                (
                    "source_entries",
                    j::str(if custody {
                        "relocation_and_size_checked_copy_unlink"
                    } else {
                        "never"
                    }),
                ),
                (
                    "user_payloads",
                    j::str(match tool {
                        Tool::Stash => {
                            "expired_opt_in_ttl_batches_only;_by_stash_gc_or_at_the_end_of_a_stash_or_select_unless_--no-gc"
                        }
                        Tool::Unpack => {
                            "never_by_unpack;_etudes_undo_removes_the_extracted_folder_only_while_unchanged"
                        }
                        _ => "never",
                    }),
                ),
                (
                    "owned_artifacts",
                    strings(match tool {
                        Tool::Sweep => &[
                            "expired_journals_that_open_except_stash",
                            "sweep_journals_on_forget",
                            "authorized_shared_key",
                            "empty_group_directories",
                            "case_probe_files",
                        ],
                        Tool::Stash => &[
                            "empty_holding_directories",
                            "case_probe_files",
                            "popped_stash_journals_past_ttl",
                            "journals_of_batches_purged_by_gc",
                        ],
                        Tool::Unpack | Tool::Pack => &[
                            "private_archive_copy",
                            "failed_staging_tree",
                            "verified_abandoned_staging_for_same_destination",
                            "junk_members_in_staging",
                        ],
                    }),
                ),
            ]),
        ),
        (
            "reversibility",
            j::obj(&[
                (
                    "mode",
                    j::str(if custody {
                        "conditional_journal_restore"
                    } else {
                        "etudes_undo_removes_the_extracted_folder_while_unchanged"
                    }),
                ),
                (
                    "conditions",
                    strings(if tool == Tool::Stash {
                        // A stash record never expires while it holds items;
                        // only an opt-in --ttl lets an explicit gc purge it.
                        &[
                            "readable_journal",
                            "same_key",
                            "unchanged_items",
                            "vacant_original_paths",
                            "journal_progress_writable",
                            "not_purged_by_gc_after_opt_in_ttl",
                        ]
                    } else if custody {
                        &[
                            "readable_journal",
                            "same_key",
                            "unchanged_items",
                            "vacant_original_paths",
                            "journal_not_expired",
                            "journal_progress_writable",
                        ]
                    } else {
                        &[
                            "source_archive_retained",
                            "readable_journal",
                            "same_key",
                            "every_extracted_file_folder_and_link_unchanged",
                            "nothing_added_to_the_extracted_folder",
                            "journal_not_expired",
                        ]
                    }),
                ),
                (
                    "disabled_by",
                    strings(if custody {
                        &["--no-journal", "journal_or_key_loss"]
                    } else {
                        &[
                            "--no-journal",
                            "journal_or_key_loss",
                            "undo_record_not_saved",
                        ]
                    }),
                ),
            ]),
        ),
        (
            "persistent_state",
            j::obj(&[
                (
                    "journal_store",
                    j::str(if journals {
                        "ETUDE_STATE_DIR;_else_macos:HOME/Library/Application Support/etudes;_linux:XDG_STATE_HOME/etudes_or_HOME/.local/state/etudes_(or_existing_HOME/Library/Application Support/etudes_until_moved);_unconfigured_store_refuses_journal_operations_with_missing_input"
                    } else {
                        "none"
                    }),
                ),
                (
                    "journal_namespace",
                    j::str(if journals { name } else { "none" }),
                ),
                (
                    "journal_ttl_days",
                    if journals {
                        j::num(etude_core::journal::TTL_DAYS)
                    } else {
                        "null".into()
                    },
                ),
                (
                    "key",
                    j::str(if journals {
                        "supplied_environment,_else_journal.key_in_the_journal_store,_else_macos_shared_login_keychain;_on_linux_or_with_no_usable_keychain_and_no_undo_records_the_first_journalled_run_makes_journal.key_mode_0600_and_its_result_has_the_effects_counter_journal_key_files_created_1,_absent_otherwise"
                    } else {
                        "none"
                    }),
                ),
                (
                    "result_artifacts",
                    strings(match tool {
                        Tool::Sweep => &["group_directories"],
                        Tool::Stash => &["holding_directory_deadline_in_name"],
                        Tool::Unpack | Tool::Pack => &["destination_tree"],
                    }),
                ),
            ]),
        ),
        (
            "formats",
            j::obj(&[
                (
                    "filesystem_handling",
                    j::str(match tool {
                        Tool::Sweep => "visible_regular_files_by_metadata_any_extension",
                        Tool::Stash => {
                            "visible_files_directories_packages_and_links_opaque_any_extension"
                        }
                        Tool::Unpack | Tool::Pack => "archive_suffix_allowlist",
                    }),
                ),
                ("content_inspection", content_formats),
                ("archive_extraction", archive_formats),
            ]),
        ),
        (
            "limits",
            j::obj(&[
                ("platform", j::str("macos_and_linux")),
                (
                    "inspection_max_bytes",
                    text_max_bytes.map(j::num).unwrap_or_else(|| "null".into()),
                ),
                (
                    "extraction_budget",
                    j::str(if custody {
                        "not_applicable"
                    } else {
                        "monitored_soft_limit_not_hard_cap"
                    }),
                ),
            ]),
        ),
        (
            "evidence",
            j::obj(&[
                ("kind", j::str("declaration_not_receipt")),
                ("access_verified", j::bool(false)),
                ("witness", j::str("scripts/check-tool-contracts.py")),
            ]),
        ),
    ];
    if custody {
        fields.push(("move_notices", j::str("details.move_notices when present lists zero-based entry_index, redacted destination path, and message. Newly granted permissions are described as readable, writable or executable by everyone on this computer, the file's group or other users at the destination. Linux restore uses the recorded mode and reports access it prevented. Without a recorded mode it reports differences from the held copy. A source directory sync failure after removal is reported as a completed move with a notice. A changed SELinux context and a possible interrupted copy retained at both paths are also reported.")));
        fields.push((
            "plan_binding",
            j::obj(&[
                (
                    "artifact_schema_version",
                    j::num(etude_core::plan::PLAN_SCHEMA_VERSION),
                ),
                (
                    "digest",
                    j::str("sha256_metadata_configuration_and_choices"),
                ),
                (
                    "identity",
                    strings(&[
                        "root_device_and_inode",
                        "selected_file_device_inode_size_mode_nanosecond_mtime_ctime",
                        "observed_directory_names_and_project_markers",
                    ]),
                ),
                (
                    "profile",
                    j::str(if matches!(tool, Tool::Sweep) {
                        "sweep-metadata-v1"
                    } else {
                        "stash-metadata-v1"
                    }),
                ),
                (
                    "observation_contract",
                    j::str("stable_capability_declaration_digest_excluding_operation_id"),
                ),
                (
                    "stale",
                    j::str("refused_before_case_probe_journal_and_moves_replan_required"),
                ),
                (
                    "export",
                    j::str("explicit_mode_0600_file_outside_selected_tree"),
                ),
                (
                    "sensitivity",
                    j::str(
                        "selected_paths_and_metadata_held_names_are_commitments_no_payload_bytes",
                    ),
                ),
                ("limit_bytes", j::num(etude_core::plan::MAX_PLAN_BYTES)),
                (
                    "opaque_units",
                    j::str(
                        "bound_to_observed_metadata_not_unobserved_package_or_directory_contents",
                    ),
                ),
                (
                    "concurrency",
                    j::str("metadata_preflight_not_an_os_filesystem_lock"),
                ),
            ]),
        ));
    }
    if matches!(tool, Tool::Stash) {
        fields.push((
            "home_folder",
            j::obj(&[
                ("policy", j::str("refused_unless_flag")),
                ("flag", j::str("--allow-home")),
            ]),
        ));
    }
    fields.push(("structured_progress", structured_progress(tool)));
    if matches!(tool, Tool::Sweep) {
        fields.push(("routing", j::obj(&[
            ("map", j::str("--map EXT=Folder")),
            ("new_folder_floor", j::str("a group needs three eligible files only when sweep would create its folder; when the folder already exists as a direct child of the root, observed by the scan, any number moves into it (built-in groups and --map alike) and files already directly inside it are reported in place; saved routes have no floor; files below the floor are left_alone.no_clear_group")),
            ("save_routes", j::str("sweep apply PATH --map EXT=Folder --save-routes --yes; journal required; incompatible with tags")),
            ("existing", j::str("--scheme existing; a saved route moves any number of matching files, with no three-file floor; a saved route whose direct visible folder is missing has it created by apply only when at least one file moves into it, listed in the plan first and recorded in the journal; undo removes it when empty; a route with no files here is ignored and creates nothing; a file or link holding the name refuses before moves; routed files never fall to built-in groups")),
            ("saved_route_plans", j::str("an exported plan marks a saved-route group with plan signal tag 8; plans written by earlier versions read unchanged; a plan that holds a saved-route group needs declaration 17 or later, and an earlier version refuses it as an invalid or unsupported plan binding; artifact_schema_version stays 1")),
            ("profile_path", j::str("ETUDE_STATE_DIR/sweep-existing-profile.toml; default macos:HOME/Library/Application Support/etudes/sweep-existing-profile.toml, linux:XDG_STATE_HOME/etudes/sweep-existing-profile.toml or HOME/.local/state/etudes/sweep-existing-profile.toml")),
            ("profile_schema", j::str("schema_version = 1; [[routes]] extension = quoted string, folder = quoted string")),
            ("save_policy", j::str("validated existing direct visible destinations only, checked against this tree for added routes only; conflicts refuse before moves; complete apply only; nothing new writes nothing; new routes are appended so existing text and comments stay; mode 0600 same-folder per-writer locked temporary file, fsync, rename; stale temporary files of dead writers are removed; undo keeps saved routes")),
            ("save_result", j::str("details.routes_saved: state saved|not_saved, reason null|refused_before_moves|apply_incomplete|profile_changed|write_failed, added and requested [{extension, folder}], profile, written, folder_synced; a failed save after moves is incomplete with profile_write_failed naming the profile")),
            ("hint", j::str("details.routing_hint: count, extensions (at most 3), folder, command; map advice needs three eligible files per extension and names a new folder for the person to replace, never one found in the tree; otherwise propose help; quiet suppresses text only")),
            ("propose", j::str("sweep propose --plan F --plan-digest SHA --proposal P --export-plan OUT, or sweep propose --plan-id ID --proposal P, which saves the new plan in the plan cache and returns its details.plan_id; a decision's mode is require_existing (the folder is there, as observed) or allow_create (also a folder that is not there yet: one plain visible name directly under the root, created by apply for the first file that moves, recorded in the journal and removed by undo when empty; a file or link holding the name refuses)")),
        ])));
        fields.push(("plan_cache", j::obj(&[
            ("save", j::str("sweep PATH --plan [--json]: the bound plan is saved under ETUDE_STATE_DIR/plans/ (folder mode 0700, files mode 0600) and details.plan_id and details.plan_digest are returned; human output prints sweep apply --plan-id ID --yes")),
            ("id", j::str("p- and the first 16 lowercase hex digits of the plan's SHA-256 digest; the full digest is kept beside the plan and checked again on load")),
            ("apply", j::str("sweep apply --plan-id ID --yes, or sweep --apply ID --yes; the plan's digest and every observed file identity are verified first and a changed tree refuses plan_stale before anything moves; encrypted undo as for any apply; a clean apply removes that plan from the cache")),
            ("bounds", j::str("each save removes cached plans older than 24 hours and keeps at most 64; an expired or removed id is missing_input")),
            ("compatibility", j::str("--export-plan FILE and apply --plan FILE --plan-digest SHA work unchanged")),
        ])));
        fields.push(("intent", j::obj(&[
            ("flag", j::str("--intent TEXT on a scan; 1 to 512 bytes, no control characters")),
            ("output", j::str("details.intent in the plan result; recorded with a saved plan and passed to a proposer; with --plan and no --proposer the built-in proposer answers it; with --proposer none it is only recorded and sweep's own grouping stands")),
        ])));
        fields.push(("proposer", j::obj(&[
            ("flag", j::str("--proposer EXECUTABLE with --plan; an executable is never run unless passed; the names builtin and none are not executables (a file of that name is ./builtin or ./none)")),
            ("builtin", j::str("--proposer builtin, or --plan --intent TEXT with no --proposer; runs in this process, no subprocess, no network; also etudes proposer [--root DIR] and a symlink named etudes-proposer, which speak the request and response below")),
            ("builtin_inputs", j::str("only the plan's eligible items; their names; at most the first 4096 bytes of an eligible regular file whose extension is plain text, Markdown, code, JSON, CSV or a log and whose bytes hold no NUL, opened without following a link; the intent's words; the names of the root's visible folders; the saved preferences")),
            ("builtin_decisions", j::str("deterministic counting, no model, weights, training or saved state: 3 for each keyword in a file's name and 1 for each time a keyword is in its opening bytes, up to 5; a clause WORDS into FOLDER (also to, in, under, inside) sends matches to FOLDER; a bare keyword is the existing folder of that name or a new one; a saved name_contains rule is matched in the opening bytes too; an existing folder takes only a file the plan had no place for; an unmatched file keeps the plan's own folder")),
            ("builtin_folders", j::str("every folder name comes from the intent, an existing folder or a saved preference, never from a file's contents; require_existing for a folder that is there, allow_create otherwise")),
            ("builtin_result", j::str("checked by the same rules as sweep propose; details.proposer: name builtin, used, moves, skipped, created_folders, placed_differently, content_files_read, content_bytes_per_file 4096, note; when it changes nothing, used is false and the saved plan is sweep's own; a proposal that does not pass the check refuses the run with that check's reason and saves nothing when --intent was given, and without --intent leaves used false with sweep's own plan saved; the plan summary then says contents of some text files were read when any were")),
            ("process", j::str("the executable is run directly, never through a shell, with the inherited environment and standard error; stdin and stdout are pipes")),
            ("request", j::str("one JSON object on stdin: schema_version 1, plan_digest, intent (string or null), existing_folders (visible direct folders of the root), items (the plan's eligible items: id, name, size, group), preferences (the saved rules in use); never file contents; at most 8 MiB")),
            ("response", j::str("a proposal on stdout, at most 1 MiB, checked by the same rules as sweep propose; the checked plan is what is saved")),
            ("refusals", j::str("a non-zero exit, a signal, more than 1 MiB, no answer within 120 seconds or a start failure is unsafe_input; malformed JSON is invalid_arguments; an item outside the eligible list (every personal record, project file, download in progress, recent file, symlink and hidden item is outside it) is unknown_item; nothing is moved or saved")),
        ])));
        fields.push(("preferences", j::obj(&[
            ("path", j::str("ETUDE_STATE_DIR/sweep-preferences.toml; default macos:HOME/Library/Application Support/etudes/sweep-preferences.toml, linux:XDG_STATE_HOME/etudes/sweep-preferences.toml or HOME/.local/state/etudes/sweep-preferences.toml")),
            ("schema", j::str("schema_version = 1; [[rules]] extension = quoted string (optional), name_contains = quoted case-insensitive substring (optional; one of the two is required), action = \"move\" or \"skip\", folder = quoted plain visible folder name (required for move, refused for skip)")),
            ("planning", j::str("--scheme folders only, unless --no-memory: regular files every safety hold let through are matched, first matching rule wins, before built-in grouping; skip leaves the file in place (reported with no group, still eligible for a proposal); move places it in the folder with no three-file floor, created by apply when missing; a move rule whose folder name a file or link holds is set aside; plan signal tag 9; details.memory: used, file, rules, set_aside, moved, skipped")),
            ("precedence", j::str("safety holds (personal records, project folders and documents, packages, downloads in progress, recent files, symlinks, hidden items) always win over saved preferences and proposers")),
            ("remember", j::str("apply --plan-id ID --remember --yes, or apply --plan F --plan-digest SHA --remember --yes for a proposal: where a proposal's explicit decision differs from the plan's own grouping (a different folder, or a skip of a file it would have moved), one deterministic rule is recorded: by extension when every decided file of that extension was decided alike, otherwise by extension and name; saved only after every planned move succeeds; a failed or partial apply saves nothing; undo keeps saved preferences")),
            ("save_policy", j::str("mode 0600; under a lock on the state folder, a same-folder locked temporary file is written, fsynced and renamed, then the folder is fsynced; a rule with the same match replaces the saved one, others are appended and the existing text and comments stay; details.preferences_saved: state saved|nothing_new|not_saved, reason null|apply_incomplete|write_failed, added, replaced, file, written")),
            ("learning", j::str("none: plain auditable rules; no model, weights or training")),
        ])));
        fields.push(("finder_aliases", j::obj(&[
            ("attribute", j::str("com.apple.FinderInfo")),
            ("read_scope", j::str("selected_tree_metadata;_32_byte_attribute_only;_metadata_observation_category")),
            ("handling", j::str("skip_regular_files_with_big_endian_flags_word_at_offset_8_mask_0x8000;_never_resolve_or_read_payload")),
            ("counter", j::str("plan.skipped.aliases_skipped")),
            ("unreadable", j::str("hold_and_count_unreadable;_scan_incomplete")),
            ("platform", j::str("macos_only")),
        ])));
        fields.push(("locked_items", j::obj(&[
            ("flag", j::str("macos:st_flags_UF_IMMUTABLE_or_SF_IMMUTABLE;_linux:STATX_ATTR_IMMUTABLE_or_STATX_ATTR_APPEND_(FS_IMMUTABLE_FL,_FS_APPEND_FL,_or_FAT_ATTR_SYS_with_sys_immutable)")),
            ("guiding_rule", j::str("return_unknown_only_when_the_filesystem_can_enforce_an_immutable_or_append_only_lock_that_cannot_be_read;_filesystems_with_no_kernel_S_IMMUTABLE_or_S_APPEND_path_(exfat,_iso9660,_udf,_classic_hfs,_ramfs,_squashfs,_cramfs,_minix,_jffs2,_romfs)_return_unlocked;_network_and_fuse_volumes_without_GETFLAGS_(nfs,_cifs/smb2,_fuse,_9p,_ceph,_afs,_coda,_vboxsf)_return_not_inspectable_and_proceed_with_move_time_errors_plus_journal_rollback")),
            ("read_scope", j::str("selected_tree_metadata;_macos:from_the_lstat_already_taken_per_entry;_linux:statx_AT_SYMLINK_NOFOLLOW_relative_to_pinned_parent_dirfd;_when_statx_cannot_answer,_O_PATH_fstat_and_fstatfs_classify_non_locking_and_remote_filesystems_before_PROC_SUPER_MAGIC_and_pid_verified_/proc/self/fd_pre_open_identity_check_and_reopen_for_FS_IOC_GETFLAGS_(or_FAT_IOCTL_GET_ATTRIBUTES_plus_pinned_fd_statx_mnt_id_and_byte_parsed_mountinfo_on_vfat/msdos);_unknown_state_held_unreadable")),
            ("scan", j::str("hold_locked_files_and_folders_by_name;_a_locked_folder_is_not_entered_and_holds_only_direct_reference_family_siblings_in_its_parent_scope_under_untouched.held_near_locked_folder;_a_group_whose_existing_destination_folder_is_locked_is_held;_unknown_lock_state_held_and_counted_unreadable;_not_inspectable_proceeds")),
            ("apply", j::str("checks_each_item_before_its_move_and_holds_a_newly_locked_item;_walks_and_creates_destination_folders_through_pinned_descriptors_(openat2_RESOLVE_BENEATH|RESOLVE_NO_SYMLINKS_with_openat_O_NOFOLLOW_fallback_and_mkdirat),_lock_checking_each_pinned_ancestor_fd_and_refusing_intermediate_symlinks;_a_locked_root,_destination_folder,_or_source_parent_refuses_plan_stale_before_any_move;_clear_the_lock_(chattr_or_fatattr/remount_on_FAT)_then_plan_again;_never_tagged")),
            ("counters", j::str("plan.skipped.locked_skipped;_plan.skipped.locked_system;_plan.untouched.held_near_locked_folder;_apply.held_locked")),
            ("platform", j::str("macos_and_linux;_never_locked_elsewhere")),
        ])));
        fields.push(("status_lookup", j::obj(&[
            ("support", j::str("read_only")),
            ("queries", strings(&["status --id OPERATION", "status PATH"])),
            ("states", strings(&["refused", "completed", "interrupted", "reversed", "partly_reversed", "in_progress"])),
            ("counts", strings(&["planned", "moved", "reversed", "not_as_left"])),
            ("damaged", j::str("true_when_the_record_lost_entries_so_its_counts_may_be_low")),
            ("folder", j::str("the_folder_the_apply_was_made_in;_the_folder_undo_--id_touches;_control_characters_shown_as_?_in_text_and_json")),
            ("recovery_id", j::str("durable_journal_id_in_recovery.operation;_top_level_operation_id_remains_per_invocation")),
            ("side_effects", j::str("none;_no_key_creation_migration_pruning_or_file_content_reads")),
            ("disclosure", j::str("path_query_returns_newest_first_without_file_names")),
            ("command", j::str("undo_by_that_row's_id;_null_when_nothing_is_left_to_reverse")),
            ("same_time", j::str("records_with_the_same_modification_time_are_still_listed;_each_such_row_adds_same_time_as_with_the_other_ids;_absent_otherwise;_their_order_is_by_id_and_says_nothing_about_which_is_newer")),
            ("in_progress", j::str("a_record_another_sweep_holds_an_advisory_lock_on_now;_an_apply_holds_its_own_record_from_its_first_recorded_move_until_it_returns;_counts_are_what_it_has_recorded_so_far;_damaged_false;_command_null;_without_advisory_locks_the_state_is_read_from_the_record_as_before")),
        ])));
        fields.push(("undo_lookup", j::obj(&[
            ("queries", strings(&["undo", "undo PATH", "undo --id OPERATION"])),
            ("by_id", j::str("opens_only_that_record_and_searches_no_other_to_choose_it;_other_records_are_read_only_to_keep_a_folder_they_may_need")),
            ("by_id_refusals", j::str("a_path_beside_it,_a_repeat,_an_empty_value_or_an_invalid_id_is_invalid_arguments;_an_id_no_record_holds_is_unknown_operation")),
            ("unreadable_record", j::str("undo_and_undo_path_stop_at_it;_details.records_that_open_lists_up_to_5_live_records,_newest_first,_each_with_its_step")),
            ("same_time", j::str("undo_and_undo_path_refuse_with_journal_times_tied_when_two_records_they_could_choose_have_the_same_modification_time;_only_records_with_work_left_count,_and_for_undo_path_only_that_folder's;_no_record_is_guessed_newer;_details.same_time_records_lists_every_tied_id_with_its_undo_--id_step;_undo_--id_is_unaffected")),
        ])));
        fields.push(("tag_scheme", j::obj(&[
            ("flag", j::str("--scheme tags")),
            ("platform", j::str("macos_only;_--scheme_tags_and_--include-tagged_refused_elsewhere")),
            ("tag_source", j::str("every_tag_name_comes_from_the_caller_through_--map_EXT=TAG;_sweep_invents_none")),
            ("applied_by", j::str("apply_--plan_FILE_--plan_digest_SHA_--yes_only;_the_live_apply_and_review_paths_refuse_tags")),
            ("writes", j::str("adds_one_tag_to_the_tag_list_of_planned_files;_existing_tags_kept_in_their_order;_nothing_moved_renamed_created_or_deleted")),
            ("reads", j::str("the_tag_list_of_files_sweep_may_tag_never_file_contents_and_never_finder_comments")),
            ("new_tag", j::str("no_file_in_the_scanned_folder_carries_it;_finder's_own_tag_list_is_not_readable_without_extra_permissions")),
            ("plan_output", j::str("each_tag_with_its_file_count_and_a_new_flag_in_human_and_json_output")),
            ("unreadable_state", j::str("a_file_whose_tag_attribute_cannot_be_read_or_parsed_is_listed_and_given_nothing")),
            ("journal", j::str("records_each_file's_previous_and_written_tag_bytes_before_the_first_write;_no_journal_refused")),
            ("undo", j::str("restores_the_recorded_previous_bytes_only_while_the_file_still_holds_what_apply_wrote;_a_changed_file_is_left_and_named")),
            ("status_counts", j::str("moved_counts_files_tagged_for_a_tag_operation")),
        ])));
    }
    if matches!(tool, Tool::Stash) {
        fields.push(("explicit_selection", j::obj(&[
            ("command", j::str("select")),
            ("sources", j::str("multiple_exact_canonical_files_and_directories;_no_common_ancestor_or_sibling_scan")),
            ("directories", j::str("whole_opaque_objects;_not_recursive_content_integrity_verified")),
            ("path_input", j::str("positional_paths_or_from0_file_or_stdin;_nul_terminated_utf8")),
            ("max_input_bytes", j::num(32 * 1024 * 1024)),
            ("max_objects", j::num(100_000)),
            ("overlaps", j::str("duplicate_paths_repeated_object_identities_and_ancestor_descendant_selections_refused_before_holding_or_moves")),
            ("unsupported", strings(&["explicit_symlinks", "special_files", "cross_volume_directory_holding", "known_sync_sources_or_holding", "non_utf8_journal_paths"])),
            ("journal", j::str("required_encrypted_original_absolute_parent_paths;_no_journal_refused_for_select_only")),
            ("holding", j::str("one_private_operation_root_with_numbered_slots;_equal_basenames_do_not_collide")),
            ("holding_parent", j::str("into_parent_or_first_canonical_source_parent;_inside_selected_object_refused")),
            ("recovery", j::str("stash_pop_operation_root;_authenticated_owned_empty_directories_only")),
            ("disclosure", j::str("opaque_operation_and_item_ids_by_default;_paths_redacted_in_agent_output_unless_--show-origins;_source_basenames_never_listed")),
        ])));
    }
    if matches!(tool, Tool::Stash) {
        fields.push(("batches", j::obj(&[
            ("persistent_id", j::str("stash_id_is_the_encrypted_journal_id;_distinct_from_invocation_operation_id")),
            ("identity", j::str("new_stash_journal_v2_authenticates_id_and_tool_before_progress_replay;_legacy_v1_filename_binding_unproven")),
            ("exact_restore", j::str("pop_--id_ID_or_current_creation_ID;_bounded_selector;_missing_or_damaged_id_never_falls_back")),
            ("partial_restore", j::str("inspect_--id_ID_lists_path_free_opaque_item_ids;_pop_--id_ID_--item_ITEM_durably_restores_one_item")),
            ("file_restore", j::str("restore_ID_FILE_or_pop_ID_FILE_or_pop_--id_ID_--file_FILE;_whole_component_suffix_of_the_original_path_relative_to_the_journal_root_so_a_bare_name_matches_by_basename;_dot_dot_refused;_exactly_one_held_match_required;_several_refused_invalid_arguments_listing_their_item_ids")),
            ("reason", j::str("--reason_TEXT_on_stash_and_select;_1_to_256_bytes_no_control_characters;_sealed_in_the_journal_base_frame;_shown_by_status_and_list")),
            ("usage", j::str("status_and_list_report_bytes_of_regular_files_still_held_by_nofollow_metadata_and_a_nofollow_walk_of_held_folders,_bytes_complete_false_when_part_was_unreadable,_and_age_seconds_from_the_creation_time_in_the_id;_read_only")),
            ("due_is_reminder", j::str("--for_never_deletes_anything")),
            ("ttl", j::str("--ttl_DURATION_on_stash_and_select_seals_expires_at_unix_seconds_in_the_journal;_batches_without_it_never_expire")),
            ("lazy_gc", j::str("a_stash_or_select_that_exits_0_with_a_journal_ends_by_purging_expired_ttl_batches_exactly_as_stash_gc_does;_same_expiry_test_same_containment_checks_same_deletion;_never_the_batch_that_run_made;_never_a_batch_without_--ttl;_never_creates_a_key;_skipped_by_--no-gc_--no-journal_--export-plan_and_any_refusal;_details.purged_expired:_ran_batches_items_freed_bytes_skipped;_status_and_list_never_purge;_irreversible")),
            ("origins", j::str("status_and_list_--show-origins:_explicit_opt_in_for_any_caller_including_an_agent;_root_is_the_stash's_folder_and_origins_lists_the_parent_folders_of_held_items'_original_paths,_sorted,_at_most_50;_never_an_item's_name;_without_it_root_is_<redacted>;_--paths_still_answers_only_to_a_terminal")),
            ("gc", j::str("stash_gc_[--dry-run];_no_background_process;_expired_ttl_batches_only;_every_held_path_must_resolve_inside_its_own_.stash-_holding_folder_directly_under_the_journal_root_with_no_link_on_the_way;_holding_directory_identities_and_each_held_item_fingerprint_must_match_the_journal_before_deletion;_changed_items_and_their_records_are_kept_and_their_zero_based_indices_reported_in_batches[].changed_items;_items_deleted_without_following_links_then_empty_holding_folders_and_the_journal_removed;_a_damaged_record_is_skipped;_dry_run_deletes_nothing;_details_purged_batches_purged_items_freed_bytes;_nothing_expired_is_nothing_to_do_exit_1;_irreversible")),
            ("remaining_held", j::str("reported_from_nofollow_destination_metadata_after_partial_restore;_changed_or_missing_items_are_not_claimed_restored")),
            ("latest", j::str("latest_live_stash_by_original_creation_nanos_in_current_id;_ties_refused;_legacy_unrecognised_ids_use_modification_time_with_its_tie_barrier_among_live_stashes_in_scope_only;_a_tie_is_journal_times_tied_with_details.same_time_records_listing_every_tied_id_with_its_pop_--id_step")),
            ("latest_scope", j::str("no_path_means_machine_wide_stash_journals;_path_limits_to_exact_journal_root")),
            ("path_restore", j::str("one_live_batch_required;_multiple_matches_refused;_no_order_consulted_so_modification_time_ties_do_not_block_it")),
            ("status", j::str("one_row_per_live_journal;_held_count_from_nofollow_destination_metadata;_redacted_roots_without_--paths_or_--show-origins;_read_only")),
            ("due", j::str("deadline_from_selected_journal_holding_name;_information_only;_if_due_refuses_early_explicit_pop")),
            ("no_journal", j::str("explicit_legacy_mode_has_no_restorable_stash_id;_manual_restore_required")),
        ])));
        fields.push(("status_lookup", j::obj(&[
            ("support", j::str("read_only")),
            ("query", j::str("status --id OPERATION")),
            ("states", strings(&["refused", "completed", "interrupted", "reversed", "partly_reversed"])),
            ("counts", strings(&["planned", "moved", "reversed"])),
            ("recovery_id", j::str("durable_stash_id;_same_id_as_stash_id")),
            ("side_effects", j::str("none;_uses_existing_key_without_creating_one;_no_migration_pruning_or_file_content_reads")),
            ("disclosure", j::str("no_file_names")),
        ])));
    }
    if matches!(tool, Tool::Unpack) {
        fields.push((
            "status_lookup",
            j::obj(&[
                ("support", j::str("etudes_history")),
                (
                    "why",
                    j::str("unpack has no status command; etudes history --tool unpack lists its undo records without names"),
                ),
            ]),
        ));
        fields.push(("undo", j::obj(&[
            ("record", j::str("written_after_the_one_rename_that_publishes;_encrypted_in_the_journal_store_as_unpack-ID.journal;_one_entry_for_the_extracted_folder_and_each_folder_file_and_link_in_it")),
            ("identity", j::str("device_inode_size_modified_second_first_and_last_4096_bytes_hash_and_sha256_of_each_file's_whole_content;_sha256_of_a_link's_target;_device_and_inode_of_each_folder")),
            ("key", j::str("acquired_before_anything_is_written_unless_--no-journal;_an_unusable_key_refuses_exit_2_reason_journal_key_unavailable_and_nothing_is_extracted")),
            ("unreadable_file", j::str("an_extracted_file_whose_mode_denies_its_owner_read_is_still_recorded:_owner_read_is_added_while_it_is_hashed_and_the_mode_is_put_back_exactly;_etudes_undo_does_the_same_to_check_it")),
            ("store", j::str("checked_before_anything_is_written_unless_--no-journal:_the_state_folder_is_made_and_one_empty_file_is_created_in_it_and_removed;_a_store_that_cannot_be_written_refuses_status_refused_exit_3_reason_journal_write_failed_and_nothing_is_extracted")),
            ("not_saved", j::str("--no-journal:_exit_0_details.undo.recorded_false_reason_no_journal;_a_record_that_still_cannot_be_written_after_publication,_as_when_the_disk_fills:_the_extraction_stays,_status_incomplete_exit_3_reason_journal_write_failed,_stderr_says_so,_details.undo.recorded_false_reason_record_not_saved")),
            ("result", j::str("details.undo:_recorded,_id,_command;_recovery.operation_is_the_same_id")),
            ("command", j::str("etudes_undo_ID_or_etudes_undo;_unpack_has_no_undo_verb")),
            ("removes", j::str("the_extracted_folder_and_everything_recorded_in_it,_contents_before_folders;_never_the_archive")),
            ("refuses", j::str("exit_3_reason_output_changed_removing_nothing_when_any_recorded_item_still_there_differs_in_identity_or_sha256_or_anything_not_recorded_is_inside_a_recorded_folder;_an_item_already_gone_does_not_refuse")),
            ("disabled_by", j::str("--no-journal;_--list_records_nothing")),
        ])));
        fields.push(("selection", j::obj(&[
            ("list_filter", j::str("--list_--glob_PATTERN_repeatable;_shows_members_matching_any;_no_match_is_nothing_to_do_exit_1;_refused_without_--list")),
            ("extract_filter", j::str("--only_PATTERN_repeatable;_a_member_is_selected_when_it_or_a_folder_it_is_inside_matches_any;_refused_with_--list")),
            ("syntax", j::str("slash_separated;_*_and_?_within_one_segment;_a_whole_**_segment_spans_zero_or_more_segments;_[abc]_[a-z]_[!a-z]_[^a-z];_backslash_escapes;_at_most_1024_bytes")),
            ("judgement", j::str("every_member_of_the_whole_archive_is_judged_before_any_write;_one_unsafe_member_refuses_all_of_it")),
            ("staging", j::str("the_judged_archive_is_extracted_into_private_staging_and_audited;_unselected_paths_are_removed_from_staging_without_following_links;_then_junk_removal_quarantine_audit_and_one_rename_publish_as_without_a_filter")),
            ("no_match", j::str("nothing_to_do_exit_1_before_any_destination_or_staging_is_created")),
        ])));
        fields.push(("quarantine", j::obj(&[
            ("platform", j::str("macos_only;_reported_as_not_applicable_on_linux")),
            ("source", j::str("captured_from_same_nofollow_descriptor_as_archive_bytes")),
            ("changed_during_copy", j::str("refused_before_extraction")),
            ("output", j::str("captured_attribute_applied_to_every_final_file_and_directory_and_readback_verified_before_publication")),
            ("unsupported_storage", j::str("refuse_publication_and_remove_staging_if_attribute_cannot_be_stored_or_exactly_read_back")),
            ("appledouble", j::str("filesystem_generated_companions_retained_when_they_store_quarantine;_not_a_promise_of_native_xattr_storage")),
            ("absent_source", j::str("no_quarantine_attribute_added_by_unpack")),
            ("disclosure", j::str("attribute_value_never_reported")),
        ])));
    }
    j::obj(&fields)
}

/// Pack's declaration. Its own function, not branches through the custody
/// tools' one: pack holds no journal, plan or key, and creates exactly one
/// new file (two with --manifest) outside the folder it reads.
fn pack_declaration(version: &str) -> String {
    let tool = Tool::Pack;
    let operation_id = format!(
        "contract-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let suffixes: Vec<&str> = PACK_SUFFIXES.iter().map(|(suffix, _)| *suffix).collect();
    j::obj(&[
        ("schema_version", j::num(PACK_SCHEMA_VERSION)),
        ("tool_version", j::str(version)),
        ("operation_id", j::str(&operation_id)),
        ("status", j::str("done")),
        ("tool", j::str("pack")),
        ("kind", j::str("capability_contract")),
        ("refusal_codes", crate::reason::codes_json("pack")),
        ("contract_query", scope("contract", &[], &[])),
        (
            "observation_scope",
            j::obj(&[
                ("default_user_content", j::str("selected_tree_bytes")),
                (
                    "content_exceptions",
                    strings(&["first_64_bytes_of_each_candidate_file_for_private_key_refusal"]),
                ),
                ("symlinks", j::str("skipped_and_counted_never_followed")),
                (
                    "environment",
                    strings(&[
                        "HOME",
                        "ETUDE_STATE_DIR",
                        "XDG_STATE_HOME",
                        "ETUDE_JOURNAL_KEY",
                    ]),
                ),
                (
                    "subprocess_environment",
                    j::str(
                        "env_clear_with_fixed_PATH_trusted_dirs_and_LC_ALL=C_for_gzip;_inherited_by_/usr/bin/security_for_keychain_(macos_only)",
                    ),
                ),
            ]),
        ),
        (
            "mutation_scope",
            j::obj(&[
                ("operations", j::arr(operation_scopes(tool))),
                ("startup", startup_scope(tool)),
            ]),
        ),
        (
            "network",
            j::obj(&[
                ("policy", j::str("none")),
                ("runtime_enforcement", j::str("none")),
                (
                    "subprocesses",
                    strings(&[
                        "/usr/bin_or_/bin_or_/run/current-system/sw/bin/gzip_for_tar.gz_and_tgz_only_(never_path)",
                        "/usr/bin/security_for_the_journal_key_unless_--no-journal_(macos_only)",
                    ]),
                ),
                ("subprocess_network_verified", j::bool(false)),
            ]),
        ),
        (
            "overwrite",
            j::obj(&[
                ("user_destinations", j::str("refused")),
                (
                    "owned_state",
                    j::str("private_temporary_archive_and_a_new_undo_record"),
                ),
            ]),
        ),
        (
            "deletion",
            j::obj(&[
                ("source_entries", j::str("never")),
                (
                    "user_payloads",
                    j::str(
                        "never_by_pack;_etudes_undo_removes_the_archive_it_made_only_while_unchanged",
                    ),
                ),
                ("owned_artifacts", strings(&["private_temporary_archive"])),
            ]),
        ),
        (
            "reversibility",
            j::obj(&[
                (
                    "mode",
                    j::str("etudes_undo_removes_the_archive_while_unchanged"),
                ),
                (
                    "conditions",
                    strings(&[
                        "source_tree_retained",
                        "readable_journal",
                        "same_key",
                        "archive_sha256_device_and_inode_unchanged",
                        "journal_not_expired",
                    ]),
                ),
                (
                    "disabled_by",
                    strings(&[
                        "--no-journal",
                        "journal_or_key_loss",
                        "undo_record_not_saved",
                    ]),
                ),
            ]),
        ),
        (
            "persistent_state",
            j::obj(&[
                (
                    "journal_store",
                    j::str(
                        "ETUDE_STATE_DIR;_else_macos:HOME/Library/Application Support/etudes;_linux:XDG_STATE_HOME/etudes_or_HOME/.local/state/etudes_(or_existing_HOME/Library/Application Support/etudes_until_moved);_unconfigured_store_refuses_journal_operations_with_missing_input",
                    ),
                ),
                ("journal_namespace", j::str("pack")),
                ("journal_ttl_days", j::num(etude_core::journal::TTL_DAYS)),
                (
                    "key",
                    j::str(
                        "supplied_environment,_else_journal.key_in_the_journal_store,_else_macos_shared_login_keychain;_on_linux_or_with_no_usable_keychain_and_no_undo_records_the_first_journalled_run_makes_journal.key_mode_0600_and_its_result_has_the_effects_counter_journal_key_files_created_1,_absent_otherwise",
                    ),
                ),
                (
                    "result_artifacts",
                    strings(&["archive_file", "manifest_file_if_manifest"]),
                ),
            ]),
        ),
        (
            "formats",
            j::obj(&[
                (
                    "filesystem_handling",
                    j::str("regular_files_and_directories_any_extension"),
                ),
                ("content_inspection", formats(&[], &["all"])),
                ("archive_extraction", formats(&[], &["all"])),
                (
                    "archive_creation",
                    formats(
                        &suffixes,
                        &[".zip", ".tar.bz2", ".tar.xz", ".gz", ".7z", ".dmg"],
                    ),
                ),
            ]),
        ),
        (
            "limits",
            j::obj(&[
                ("platform", j::str("macos_and_linux")),
                ("inspection_max_bytes", j::num(64)),
                ("extraction_budget", j::str("not_applicable")),
            ]),
        ),
        (
            "evidence",
            j::obj(&[
                ("kind", j::str("declaration_not_receipt")),
                ("access_verified", j::bool(false)),
                ("witness", j::str("scripts/check-tool-contracts.py")),
            ]),
        ),
        (
            "status_lookup",
            j::obj(&[
                ("support", j::str("etudes_history")),
                (
                    "why",
                    j::str(
                        "pack has no status command; etudes history --tool pack lists its undo records without names",
                    ),
                ),
            ]),
        ),
        (
            "structured_progress",
            j::obj(&[
                ("support", j::str("unsupported")),
                ("why", j::str("pack reports once, when it is done")),
            ]),
        ),
        (
            "archive",
            j::obj(&[
                (
                    "layout",
                    j::str(
                        "posix_ustar;_pax_x_header_for_a_name_over_100_bytes_or_a_size_over_8_gib_minus_1;_prefix_field_unused;_two_zero_blocks_at_the_end",
                    ),
                ),
                (
                    "order",
                    j::str(
                        "entries_sorted_by_utf8_bytes_of_the_slash_separated_path_relative_to_source;_a_folder_before_its_contents;_no_top_level_folder",
                    ),
                ),
                (
                    "metadata",
                    j::str(
                        "mtime_0;_uid_0;_gid_0;_empty_uname_and_gname;_no_xattrs_acls_or_appledouble;_mode_0755_for_folders_and_files_with_any_execute_bit_else_0644",
                    ),
                ),
                ("entry_types", strings(&["regular_file", "directory"])),
                (
                    "compression",
                    j::str(
                        "tar.gz_and_tgz:_/usr/bin_or_/bin_or_/run/current-system/sw/bin/gzip_-n_-6_-c_with_fixed_PATH_and_LC_ALL=C_(never_path);_tar:_none",
                    ),
                ),
                (
                    "reproducible",
                    j::str(
                        "same_paths_bytes_and_execute_bits_give_the_same_archive_bytes_with_the_same_gzip",
                    ),
                ),
                (
                    "digest",
                    j::str(
                        "sha256_of_the_published_bytes_computed_while_writing;_sha256_of_each_file_while_reading",
                    ),
                ),
                (
                    "format_dispatch",
                    j::str(
                        "output_suffix_case_insensitive;_default_./SOURCE-NAME.tar.gz,_or_SOURCE/../SOURCE-NAME.tar.gz_when_the_working_folder_is_inside_SOURCE;_any_other_suffix_is_unsupported_format",
                    ),
                ),
            ]),
        ),
        (
            "walk",
            j::obj(&[
                ("always_skipped", strings(&[".git", ".DS_Store", "._*"])),
                (
                    "symlinks",
                    j::str("never_followed;_left_out_and_counted_in_skipped_symlinks"),
                ),
                (
                    "special_files",
                    j::str("fifos_sockets_and_devices_refuse_unsafe_input"),
                ),
                (
                    "names",
                    j::str("a_name_that_is_not_utf8_refuses_unsafe_input"),
                ),
                (
                    "gitignore",
                    j::str(
                        "root_and_nested_.gitignore;_comments_blank_lines_!_negation_trailing_/_directory_only_leading_or_middle_/_anchored_*_?_[...]_**;_last_match_wins;_an_ignored_folder_is_not_entered;_--no-gitignore_reads_none",
                    ),
                ),
                (
                    "exclude",
                    j::str(
                        "--exclude_GLOB_repeatable;_whole_relative_path_or_a_name_at_any_depth_without_/;_an_excluded_folder_is_not_entered",
                    ),
                ),
                (
                    "output_inside_source",
                    j::str(
                        "an_explicit_--output_inside_SOURCE_is_refused_unsafe_input;_the_default_output_is_never_inside_SOURCE",
                    ),
                ),
                (
                    "emptied_folders",
                    j::str(
                        "a_folder_none_of_whose_contents_are_packed,_with_at_least_one_of_them_left_out_by_.gitignore_or_--exclude,_is_left_out;_a_folder_that_is_empty_in_SOURCE_or_holds_only_symlinks_is_packed",
                    ),
                ),
                (
                    "changed_while_packing",
                    j::str(
                        "device_inode_and_size_checked_at_read;_a_change_refuses_input_changed_and_publishes_nothing",
                    ),
                ),
            ]),
        ),
        (
            "secret_refusal",
            j::obj(&[
                (
                    "when",
                    j::str("after_the_walk_before_any_file_is_created;_dry_run_included"),
                ),
                (
                    "names",
                    strings(&[
                        ".env",
                        ".env.*_except_.env.example_.env.sample_.env.template_.env.dist",
                        "*.pem",
                        "*.key",
                        "*.p12",
                        "*.pfx",
                        "*.jks",
                        "*.ppk",
                        "id_rsa",
                        "id_dsa",
                        "id_ecdsa",
                        "id_ed25519",
                        "not_*.pub",
                        ".npmrc",
                        ".pypirc",
                        ".netrc",
                        ".htpasswd",
                        "credentials.json",
                        "service-account*.json",
                        ".aws/credentials",
                        "secrets.yaml",
                        "secrets.yml",
                        "secrets.json",
                        "kubeconfig",
                        "*.kubeconfig",
                        ".kube/config",
                    ]),
                ),
                ("matching", j::str("file_name_case_insensitive")),
                (
                    "contents",
                    j::str("first_64_bytes_start_with_-----BEGIN_and_contain_PRIVATE_KEY-----"),
                ),
                (
                    "scope",
                    j::str("files_that_would_be_packed;_ignored_and_excluded_files_are_not_judged"),
                ),
                (
                    "refusal",
                    j::str(
                        "secrets_found_exit_2;_details.secrets_lists_up_to_100_path_and_why;_nothing_written",
                    ),
                ),
            ]),
        ),
        (
            "publication",
            j::obj(&[
                (
                    "temporary",
                    j::str(
                        "mode_0600_O_CREAT_O_EXCL_.NAME.pack-NONCE.partial_beside_the_destination;_fsync_before_publication;_removed_on_any_failure",
                    ),
                ),
                (
                    "publish",
                    j::str(
                        "macos:renamex_np_RENAME_EXCL;_linux:renameat2_RENAME_NOREPLACE;_link_then_unlink_where_unsupported;_never_replaces",
                    ),
                ),
                (
                    "existing_destination",
                    j::str("destination_exists_exit_2_before_the_walk_and_again_at_publication"),
                ),
                (
                    "dry_run",
                    j::str("walk_and_judge_everything;_create_nothing"),
                ),
            ]),
        ),
        (
            "manifest",
            j::obj(&[
                (
                    "fields",
                    strings(&[
                        "archive",
                        "format",
                        "sha256",
                        "bytes",
                        "entries",
                        "files",
                        "skipped_ignored",
                        "skipped_excluded",
                        "skipped_symlinks",
                        "dry_run",
                    ]),
                ),
                ("file_fields", strings(&["path", "size", "mode", "sha256"])),
                (
                    "output",
                    j::str(
                        "details_with_--json,_which_also_carry_undo;_also_published_to_--manifest_FILE_after_the_archive_by_the_same_no_replace_rule",
                    ),
                ),
                (
                    "dry_run",
                    j::str("sha256_and_bytes_null;_--manifest_refused"),
                ),
            ]),
        ),
        (
            "undo",
            j::obj(&[
                (
                    "record",
                    j::str(
                        "written_after_publication;_encrypted_in_the_journal_store_as_pack-ID.journal;_the_archive's_path_sha256_device_and_inode,_and_the_manifest_file's_when_--manifest",
                    ),
                ),
                (
                    "key",
                    j::str(
                        "acquired_before_anything_is_written_unless_--no-journal_or_--dry-run;_an_unusable_key_refuses_exit_2_reason_journal_key_unavailable_and_nothing_is_written",
                    ),
                ),
                (
                    "store",
                    j::str(
                        "checked_before_anything_is_written_unless_--no-journal_or_--dry-run:_the_state_folder_is_made_and_one_empty_file_is_created_in_it_and_removed;_a_store_that_cannot_be_written_refuses_status_refused_exit_3_reason_journal_write_failed_and_nothing_is_written",
                    ),
                ),
                (
                    "not_saved",
                    j::str(
                        "--no-journal:_exit_0_details.undo.recorded_false_reason_no_journal;_a_record_that_still_cannot_be_written_after_publication,_as_when_the_disk_fills:_the_archive_stays,_status_incomplete_exit_3_reason_journal_write_failed,_stderr_says_so,_details.undo.recorded_false_reason_record_not_saved",
                    ),
                ),
                (
                    "result",
                    j::str(
                        "details.undo:_recorded,_id,_command;_recovery.operation_is_the_same_id",
                    ),
                ),
                (
                    "command",
                    j::str("etudes_undo_ID_or_etudes_undo;_pack_has_no_undo_verb"),
                ),
                (
                    "removes",
                    j::str("the_archive_and_its_manifest_file;_never_anything_in_SOURCE"),
                ),
                (
                    "refuses",
                    j::str(
                        "exit_3_reason_output_changed_removing_nothing_when_a_recorded_file_still_there_differs_in_sha256_device_inode_size_or_modified_second;_a_file_already_gone_does_not_refuse",
                    ),
                ),
                (
                    "disabled_by",
                    j::str("--no-journal;_--dry-run_records_nothing"),
                ),
            ]),
        ),
    ])
}

/// The same declaration for every tool: only which operations, and what their
/// counts count, differ. Fields and bounds come from the writer's own constants.
fn structured_progress(tool: Tool) -> String {
    let count = |operation, planned, completed, journalled| {
        j::obj(&[
            ("operation", j::str(operation)),
            ("planned", j::str(planned)),
            ("completed", j::str(completed)),
            ("journalled", j::str(journalled)),
        ])
    };
    const MOVES: &str = "successful_moves_including_a_move_whose_done_record_failed";
    const DONE_RECORDS: &str = "successful_durable_done_records;_zero_without_a_journal";
    const VALIDATED: &str = "entries_after_full_preflight_validation";
    const EXAMINED: &str = "entries_fully_examined_including_ones_left_alone_or_already_restored";
    const REVERSALS: &str = "reversals_made_durable_by_this_run";
    let counts = match tool {
        Tool::Sweep => vec![
            count("apply", VALIDATED, MOVES, DONE_RECORDS),
            count("review", VALIDATED, MOVES, DONE_RECORDS),
            count("undo", "journal_entries", EXAMINED, REVERSALS),
        ],
        Tool::Stash => vec![
            count("stash", VALIDATED, MOVES, DONE_RECORDS),
            count(
                "pop",
                "journal_entries_or_one_with_item",
                EXAMINED,
                REVERSALS,
            ),
        ],
        Tool::Pack => vec![],
        Tool::Unpack => vec![
            count(
                "extract",
                "distinct_judged_listing_members_without_dropped_metadata",
                "planned_members_observed_in_private_staging_by_the_engine;_the_newest_is_not_counted_until_the_extractor_exits_successfully",
                "zero;_no_journal",
            ),
            count(
                "list",
                "members_in_the_plain_listing",
                "members_in_the_plain_listing_once_it_returned",
                "zero;_no_journal",
            ),
        ],
    };
    j::obj(&[
        ("flag", j::str(crate::progress::FLAG)),
        ("stream", j::str("stderr_ndjson_alongside_diagnostics")),
        ("schema_version", j::num(crate::progress::SCHEMA_VERSION)),
        ("fields", strings(crate::progress::FIELDS)),
        ("maximum_events", j::num(crate::progress::MAX_EVENTS)),
        ("counts", j::arr(counts)),
        (
            "indeterminate",
            j::str("phase_planning_with_planned_zero;_the_count_is_not_known_yet"),
        ),
        (
            "terminal",
            j::str(
                "done_only_when_the_result_status_is_done_or_nothing_to_do;_otherwise_error;_absent_when_the_process_was_killed",
            ),
        ),
        (
            "ordering",
            j::str(
                "every_record_is_written_after_the_counted_step_and_any_required_durable_record",
            ),
        ),
        (
            "disclosure",
            j::str(
                "counts_and_invocation_identity_only;_no_paths_contents_keys_or_environment_values",
            ),
        ),
    ])
}

fn operation_scopes(tool: Tool) -> Vec<String> {
    match tool {
        Tool::Sweep => vec![
            scope(
                "export_plan",
                &[
                    "selected_tree_metadata",
                    "ancestor_metadata",
                    "project_marker_names",
                    "consented_text_prefixes",
                    "sweep_existing_profile_bytes",
                    "sweep_preferences_bytes",
                    "finder_tag_names",
                ],
                &["explicit_plan_file"],
            ),
            scope(
                "save_plan",
                &[
                    "selected_tree_metadata",
                    "ancestor_metadata",
                    "project_marker_names",
                    "consented_text_prefixes",
                    "sweep_existing_profile_bytes",
                    "sweep_preferences_bytes",
                    "finder_tag_names",
                    "proposer_output_bytes_if_proposer",
                    "proposer_text_prefixes_if_builtin_proposer",
                    "private_plan_cache_metadata",
                ],
                &["private_plan_cache"],
            ),
            scope(
                "propose",
                &[
                    "explicit_plan_file_bytes",
                    "explicit_proposal_file_bytes",
                    "private_plan_cache_bytes",
                    "selected_tree_metadata",
                    "ancestor_metadata",
                    "project_marker_names",
                    "sweep_existing_profile_bytes",
                ],
                &["explicit_plan_file", "private_plan_cache"],
            ),
            scope(
                "apply_exported_plan",
                &[
                    "explicit_plan_file_bytes",
                    "private_plan_cache_bytes",
                    "selected_tree_metadata",
                    "ancestor_metadata",
                    "project_marker_names",
                    "journal_key",
                    "journal_fingerprint_bytes",
                    "cross_device_source_bytes",
                    "sweep_existing_profile_bytes",
                    "sweep_preferences_bytes",
                    "finder_tag_names",
                    "expired_journal_store",
                ],
                &[
                    "selected_tree_entries",
                    "selected_tree_route_folders_if_missing",
                    "selected_tree_finder_tags",
                    "sweep_preferences_if_remember",
                    "journal_store",
                    "keychain_if_no_supplied_key",
                    "expired_journals_that_open_except_stash",
                ],
            ),
            scope(
                "apply_saved_plan",
                &[
                    "private_plan_cache_bytes",
                    "selected_tree_metadata",
                    "ancestor_metadata",
                    "project_marker_names",
                    "journal_key",
                    "journal_fingerprint_bytes",
                    "cross_device_source_bytes",
                    "sweep_existing_profile_bytes",
                    "sweep_preferences_bytes",
                    "finder_tag_names",
                    "expired_journal_store",
                ],
                &[
                    "selected_tree_entries",
                    "selected_tree_route_folders_if_missing",
                    "selected_tree_finder_tags",
                    "private_plan_cache",
                    "sweep_preferences_if_remember",
                    "journal_store",
                    "keychain_if_no_supplied_key",
                    "expired_journals_that_open_except_stash",
                ],
            ),
            scope(
                "scan",
                &[
                    "selected_tree_metadata",
                    "ancestor_metadata",
                    "project_marker_names",
                    "sweep_existing_profile_bytes",
                    "sweep_preferences_bytes",
                    "finder_tag_names",
                ],
                &[],
            ),
            scope(
                "scan_with_inspect_content",
                &[
                    "selected_tree_metadata",
                    "ancestor_metadata",
                    "project_marker_names",
                    "consented_text_prefixes",
                    "sweep_existing_profile_bytes",
                    "sweep_preferences_bytes",
                    "finder_tag_names",
                ],
                &[],
            ),
            scope(
                "apply",
                &[
                    "selected_tree_metadata",
                    "ancestor_metadata",
                    "project_marker_names",
                    "journal_key",
                    "cross_device_source_bytes",
                    "journal_fingerprint_bytes",
                    "sweep_existing_profile_bytes",
                    "sweep_preferences_bytes",
                    "expired_journal_store",
                ],
                &[
                    "selected_tree_entries",
                    "selected_tree_route_folders_if_missing",
                    "sweep_existing_profile_if_save_routes",
                    "journal_store",
                    "keychain_if_no_supplied_key",
                    "expired_journals_that_open_except_stash",
                ],
            ),
            scope(
                "review",
                &[
                    "selected_tree_metadata",
                    "ancestor_metadata",
                    "project_marker_names",
                    "terminal_input",
                    "journal_key",
                    "cross_device_source_bytes",
                    "journal_fingerprint_bytes",
                    "sweep_existing_profile_bytes",
                    "sweep_preferences_bytes",
                    "expired_journal_store",
                ],
                &[
                    "selected_tree_entries",
                    "selected_tree_route_folders_if_missing",
                    "journal_store",
                    "keychain_if_no_supplied_key",
                    "expired_journals_that_open_except_stash",
                ],
            ),
            scope(
                "undo",
                &[
                    "journal_store",
                    "journal_key",
                    "journal_recorded_paths_metadata",
                    "cross_device_source_bytes",
                    "journal_fingerprint_bytes",
                    "finder_tag_names",
                ],
                &[
                    "journal_recorded_entries",
                    "journal_store",
                    "empty_group_directories",
                    "keychain_if_no_supplied_key",
                    "selected_tree_finder_tags",
                    "expired_journals_that_open_except_stash",
                ],
            ),
            scope(
                "forget",
                &["journal_store_metadata", "terminal_input"],
                &[
                    "sweep_journals",
                    "unpack_and_pack_journals",
                    "shared_keychain_key_if_authorized",
                ],
            ),
            scope(
                "verify",
                &["journal_store_metadata", "ancestor_metadata"],
                &[],
            ),
            scope("lesson", &[], &[]),
        ],
        Tool::Stash => vec![
            scope(
                "export_plan",
                &[
                    "selected_tree_metadata",
                    "ancestor_metadata",
                    "project_marker_names",
                ],
                &["explicit_plan_file"],
            ),
            scope(
                "apply_exported_plan",
                &[
                    "explicit_plan_file_bytes",
                    "selected_tree_metadata",
                    "ancestor_metadata",
                    "project_marker_names",
                    "journal_key",
                    "journal_fingerprint_bytes",
                    "cross_device_source_bytes",
                ],
                &[
                    "selected_tree_entries",
                    "journal_store",
                    "keychain_if_no_supplied_key",
                ],
            ),
            scope(
                "stash",
                &[
                    "selected_tree_metadata",
                    "ancestor_metadata",
                    "explicit_selection_object_metadata",
                    "explicit_selection_path_list_bytes",
                    "os_random_bytes_for_selection_holding",
                    "journal_key",
                    "cross_device_source_bytes",
                    "journal_fingerprint_bytes",
                    "journal_store",
                    "journal_recorded_paths_metadata",
                    "held_tree_metadata",
                ],
                &[
                    "selected_tree_entries",
                    "explicit_selected_objects",
                    "private_selection_holding_tree",
                    "journal_store",
                    "keychain_if_no_supplied_key",
                    "held_entries_of_expired_opt_in_ttl_batches",
                    "empty_holding_directories",
                ],
            ),
            scope(
                "pop",
                &[
                    "journal_store",
                    "journal_key",
                    "journal_recorded_paths_metadata",
                    "cross_device_source_bytes",
                    "journal_fingerprint_bytes",
                ],
                &[
                    "journal_recorded_entries",
                    "journal_store",
                    "empty_holding_directories",
                    "keychain_if_no_supplied_key",
                ],
            ),
            scope(
                "inspect",
                &[
                    "journal_store",
                    "journal_key",
                    "journal_recorded_paths_metadata",
                ],
                &["keychain_if_no_supplied_key"],
            ),
            scope(
                "status",
                &[
                    "selected_tree_metadata",
                    "journal_store",
                    "journal_key",
                    "journal_recorded_paths_metadata",
                    "held_tree_metadata",
                ],
                &["keychain_if_no_supplied_key"],
            ),
            scope(
                "status_all",
                &[
                    "journal_store",
                    "journal_key",
                    "journal_recorded_paths_metadata",
                    "held_tree_metadata",
                ],
                &["keychain_if_no_supplied_key"],
            ),
            scope(
                "gc",
                &[
                    "journal_store",
                    "journal_key",
                    "journal_recorded_paths_metadata",
                    "held_tree_metadata",
                ],
                &[
                    "held_entries_of_expired_opt_in_ttl_batches",
                    "empty_holding_directories",
                    "journal_store",
                    "keychain_if_no_supplied_key",
                ],
            ),
        ],
        Tool::Pack => vec![
            scope(
                "dry_run",
                &[
                    "selected_tree_metadata",
                    "gitignore_bytes",
                    "secret_prefix_bytes",
                    "destination_parent_metadata",
                ],
                &[],
            ),
            scope(
                "pack",
                &[
                    "selected_tree_metadata",
                    "gitignore_bytes",
                    "secret_prefix_bytes",
                    "selected_tree_bytes",
                    "destination_parent_metadata",
                    "os_random_bytes",
                    "journal_key",
                    "new_manifest_file_bytes_if_manifest",
                ],
                &[
                    "private_temporary_archive",
                    "new_archive_file",
                    "new_manifest_file_if_manifest",
                    "journal_store",
                    "keychain_if_no_supplied_key",
                ],
            ),
        ],
        Tool::Unpack => vec![
            scope(
                "list",
                &[
                    "archive_bytes",
                    "archive_metadata",
                    "archive_quarantine_metadata",
                    "private_archive_copy",
                    "os_random_bytes",
                ],
                &["private_archive_copy"],
            ),
            scope(
                "extract",
                &[
                    "archive_bytes",
                    "archive_metadata",
                    "archive_quarantine_metadata",
                    "private_archive_copy",
                    "destination_parent_metadata",
                    "staging_recovery_metadata_and_lock_marker",
                    "volume_free_space",
                    "staging_tree_metadata",
                    "staging_quarantine_metadata",
                    "os_random_bytes",
                    "journal_key",
                    "new_destination_tree_bytes",
                ],
                &[
                    "private_archive_copy",
                    "private_staging_tree",
                    "verified_abandoned_staging_for_same_destination",
                    "staging_quarantine_attributes",
                    "new_destination_tree",
                    "journal_store",
                    "keychain_if_no_supplied_key",
                ],
            ),
        ],
    }
}

fn startup_scope(tool: Tool) -> String {
    match tool {
        Tool::Sweep => scope(
            "startup_except_contract",
            &["journal_store_metadata", "legacy_state_metadata"],
            &["legacy_state_migration"],
        ),
        Tool::Stash => scope(
            "startup_except_contract",
            &["legacy_state_metadata"],
            &["legacy_state_migration"],
        ),
        Tool::Unpack | Tool::Pack => scope("startup_except_contract", &[], &[]),
    }
}

pub fn invocation_scope(tool: Tool, operation: &str) -> String {
    let prefix = format!("{{\"operation\":{}", j::str(operation));
    let domains = operation_scopes(tool)
        .into_iter()
        .find(|row| row.starts_with(&prefix))
        .unwrap_or_else(|| scope(operation, &[], &[]));
    j::obj(&[
        (
            "tool",
            j::str(match tool {
                Tool::Sweep => "sweep",
                Tool::Stash => "stash",
                Tool::Unpack => "unpack",
                Tool::Pack => "pack",
            }),
        ),
        ("operation", j::str(operation)),
        ("domains", domains),
        (
            "startup",
            if operation == "contract" {
                scope("contract", &[], &[])
            } else {
                startup_scope(tool)
            },
        ),
        (
            "evidence",
            j::str("conditional declared domains; observations report actual instrumented reads"),
        ),
    ])
}
