# JSON, exit codes and refusal reasons

Sweep, stash, unpack and pack accept `--json` directly and through `etudes`.
For MCP clients, see [driving Études from a program](agents.md).
Back to the [README](../README.md).

## For agents as well as people

**Structured output.** Read the result on stdout. Human diagnostics go to
stderr. `etudes history --json` uses `schema: "etudes.history/1"`.
`etudes undo ID --json` returns the sweep or stash envelope when it dispatches
to those tools. For pack or unpack records, and for an empty undo history,
it returns `schema: "etudes.undo/1"` with a string `reason`.

**Versioned capability contracts.** `sweep contract --json`, `stash contract
--json`, `unpack contract --json` and `pack contract --json` declare observation and mutation scope,
network policy, overwrite, deletion, reversibility, persistent state and exact
supported formats. Contract queries have no application-state side effects.
Each carries `schema_version`, `tool_version`, `operation_id` and `status`.
Binary probes in the test suite compare declarations with exercised filesystem
behaviour and pin each contract's schema; deliberate schema and behaviour mutants
must fail those probes. The declaration is not a receipt or proof of no access.

The four tools use outer envelope version 4, including for refusals and
errors. Check `schema_version` before parsing. Operation fields live under
`details` (for example, `details.groups`, `details.moved` and
`details.paths_audited`). The envelope includes `scope`,
`observations`, `effects`, named `verification` claims, `recovery`, `disclosure`
and `reason`.
Status is `done`, `nothing_to_do`, `refused`, `incomplete` or `error`.
Read receipts separate attempted, observed, verified and failed operations,
and name unproven coverage. They contain categories and counts, never payloads,
keys or environment values. Zero counts do not prove absence of access. See [the contract specification and witness limits](contracts/README.md).

```sh
sweep ~/Desktop --json          # the plan, including projects_skipped,
                                # downloads_skipped, packages_skipped, and
                                # unknown_extensions -- counts per extension
                                # sweep has no rule for. blocked_folders appears
                                # when a file holds a group folder's name: the
                                # scan still exits 0, and apply will refuse
stash ~/Desktop --for 3d --json # what moved, and when it is due
stash status --json             # what is held, and whether it is overdue
unpack a.zip --list --json      # inspect an archive without extracting
unpack a.zip --json             # what happened, or why it was refused
pack project --dry-run --json   # which files would go into the archive
pack project --json             # archive digest, manifest and undo details
```

**Exit codes.** Exit 0 means the request finished. Exit 1 means there was
nothing to do. Exit 2 reports a refusal. If another writer takes the manifest
name after pack publishes the archive, exit 2 carries status `incomplete`.
Exit 3 can mean an error, a refusal or an incomplete operation. For example, an unwritable state folder stops
pack or unpack before publication. If the undo record fails after publication,
the output stays. Both cases exit 3 with `journal_write_failed`. Check
`status` for `refused` or `incomplete` and inspect `details.undo` when present.

### Whether to try again: `reason`

The shared envelope has a top-level `reason`. It holds a stable `code` and a
`retry` class, so a caller can decide what to do next without reading the
message text:

```json
"reason": {"code": "missing_input", "retry": "after_change", "subject": {"kind": "input"}}
```

- `not_needed`: the command finished; the code is `done` or `nothing_to_do`.
- `never`: the same request cannot work, so do not send it again. The codes
  `unknown_item` and `item_assigned_twice` also carry `subject.kind: "item"`.
- `after_change`: it can work once you change something, and `subject.kind`
  says what: the input, the destination, the plan, the profile or the journal.
- `later`: the same request may work if you wait, and `subject.kind` says what
  you are waiting for.

Codes worth knowing by name: `journal_unreadable` means a saved undo record
cannot be opened, and `journal_write_failed` means one cannot be saved.
`profile_missing` means no saved profile exists, and `profile_invalid` means one
exists and cannot be used. In unpack, `archive_unreadable` is a damaged or
mislabelled archive, `size_limit_exceeded` is a limit reached while extracting,
`extraction_stopped` is a stop signal, `private_copy_unopened` means the system
`unzip` could not open unpack's private copy of the archive (the archive was
not read, so run the same command again), and `insufficient_space` is only ever about
the disk.

Pack reports `secrets_found` when an included file matches a protected
name or PEM header. An occupied archive or manifest gives `destination_exists`.
See [pack](pack.md) for the exact matches and undo conditions.

Each tool's `contract --json` lists its refusal and error codes in
`details.refusal_codes`, with the retry class, subject kind and operations.
`scripts/check-tool-contracts.py` reports which codes its probes exercised.

`unknown_extensions` tells a caller which extensions have no group. Use
`--map bpy=Blender` to supply a destination for this run. Sweep still
checks each file's eligibility, journals the moves and lets `sweep undo`
reverse them. A mapped apply refuses `--no-journal`.

Sweep counts files held back as personal records by category and withholds
their paths. Other results can name files, including eligible sweep items,
unpack archive members and pack's manifest or secret matches.

## Progress

Sweep apply, review and undo, stash, select, pop and restore, and unpack
extraction and listing accept `--progress-json`. They write bounded progress
records on stderr. Pack refuses the flag with exit 2 and `unknown_option`.
See [structured progress](progress.md) for the schema and [undo and journals](undo-and-journals.md) for how moves are recorded.
