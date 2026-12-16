# Driving the tools from a program

How a script, an agent or an MCP client runs sweep, stash, unpack and pack, and which safety rules hold no matter who drives them. Back to the [README](../README.md). The exact result format is in [JSON and exit codes](json-and-exit-codes.md).

## For agents as well as people

These tools are built to be driven by both. The agent-facing surface is deliberate,
not incidental.

`--json` on every tool emits the same data the human rendering is drawn from.
A tool that tells a person one thing and an agent another is the worst kind of
interface.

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

An agent reads the exit code first, then the `reason` in the result: its
`retry` class says whether to send the same request again. See
[whether to try again](json-and-exit-codes.md#whether-to-try-again-reason).

## Through the `etudes` binary

Run `etudes sweep`, `etudes stash`, `etudes unpack` or `etudes pack` with
the same arguments as the standalone command. Request `--json`, read stdout
for the result, and keep stderr for diagnostics.

```sh
etudes pack contract --json
etudes pack project --dry-run --json
etudes history --tool pack --json
```

Each of the four tools supports `contract --json`. Read `details` for the
capabilities, including read and write scope, formats and refusal codes.
For an operation, check the exit code, envelope version, status and reason
before using its details. History has its own JSON schema. Use the persistent
operation ID from history or the undo record when you call `etudes undo ID`.
See [JSON and exit codes](json-and-exit-codes.md).

## Connect an MCP client

In Claude Code or Codex, one command registers it.

```sh
claude mcp add etudes -- etudes mcp
codex mcp add etudes -- etudes mcp
```

For another client, register a local stdio server in its MCP settings. Set the executable
to the installed `etudes` binary (an absolute path works if the client has a
different search path) and give it one argument, `mcp`. The client starts
`etudes mcp` and exchanges newline-delimited JSON-RPC messages on stdin and
stdout. Use paths that the server process can access.

Run `etudes --tool-schema` to print the same definitions the client gets
from `tools/list`. A `tools/call` takes the name and an `arguments` object.
For example, this previews a folder without creating an archive.

```json
{"name":"etudes_pack","arguments":{"source":"/path/to/project","dry_run":true}}
```

| MCP name | Actions |
| --- | --- |
| `etudes_sweep` | `plan` (default) previews a folder. Set `save_plan` to get a plan ID. `apply` needs `yes: true` and takes a path or saved plan ID. `status` reads undo records. `undo` reverses one apply. |
| `etudes_stash` | Choose `stash` for a folder's contents or `select` for specific items. `list` shows batches across folders. `inspect` shows one batch's item IDs. `pop` restores items. `gc` permanently deletes what expired TTL batches hold. Use `dry_run` to preview GC. |
| `etudes_unpack` | `list` (default) shows archive members. `extract` creates the output folder. |
| `etudes_pack` | Give a `source` folder to create an archive. Set `dry_run` to preview it. |
| `etudes_history` | Lists undo records newest first. Filter by `tool` or set a `limit`. `reversible` means the record has work not yet reversed. The disk is checked only when you undo. |
| `etudes_undo` | Give an `id` to undo one record, or omit it to undo the newest reversible operation. |

The `id` of a record is `recovery.operation` in the result of the run that made
it. Unpack and pack also give it as `details.undo.id`. Undo of a sweep or stash
record answers with that tool's result object. Undo of an unpack or pack record
answers with schema `etudes.undo/1`.

For a CLI result, the first text item in `result.content` carries stdout.
A second can carry stderr. Exits 0 and 1 give `isError: false`. A refusal or
failure gives `isError: true`. Invalid tool arguments can instead produce a
JSON-RPC error. The separate `etudes proposer` command reads a sweep proposer
request on stdin and writes a proposal on stdout. See [the built-in proposer](sweep.md#the-built-in-proposer).

## Where the journal key comes from

A tool takes its journal key from `ETUDE_JOURNAL_KEY`, then from `journal.key`
in the state folder (`~/Library/Application Support/etudes` on macOS,
`$XDG_STATE_HOME/etudes` defaulting to `~/.local/state/etudes` on Linux, or
`ETUDE_STATE_DIR`), then on macOS from the login keychain. On Linux (and on a
macOS agent host with no usable keychain), the first run that keeps a record
makes `journal.key` (mode `0600`, readable only by you) itself, and that run's
result has the counter `journal_key_files_created` in `effects.counters`. From
then on the key sits beside the records it protects. Set `ETUDE_JOURNAL_KEY` in
the tool's environment to keep it elsewhere.
[Journal keys](undo-and-journals.md#when-no-keychain-can-be-used)

## Running as root, such as in a container

sweep and stash refuse to run as root: a tool that moves files should not
have the whole machine within reach by accident. Many containers and agent
sandboxes run everything as root, so the refusal can be lifted on purpose.
Set `ETUDE_ALLOW_ROOT=1` in the tool's environment, or in the `env` of the
MCP server's settings. Any other value keeps the refusal.

The variable lifts only that refusal. System folders stay refused for root
exactly as for anyone else: on Linux `/bin`, `/boot`, `/dev`, `/etc`, `/lib`
(and `/lib32`, `/lib64`, `/libx32`), `/opt`, `/proc`, `/run`, `/sbin`,
`/sys`, `/usr` and `/var`, and `/` itself, from the Filesystem Hierarchy
Standard. `/home`, `/root`, `/tmp`, `/srv`, `/mnt` and `/media` stay open.

## Which paths a caller sees

History gives IDs, counts and states without item paths. The machine-wide
stash listing (`stash status --all`, `stash list --all` or the MCP `list`
action) shows each root as `<redacted>`. To request the root and the parent
folders of held items, use `--show-origins` or MCP `show_origins: true`.
That request works through a pipe and does not list individual filenames.
A folder-scoped `stash status PATH` can name the folder.

Sweep reports counts for files it holds back as personal records. Eligible
filenames can appear in a sweep plan. Unpack listings name archive members.
Pack manifests name included files and a secret refusal names matching paths.
Treat the output and diagnostics accordingly.

`stash status --all --paths` and interactive `sweep review` require a terminal.
`sweep --inspect-content` requires separate terminal consent. Without a
terminal, sweep skips content inspection and continues the metadata scan.
These prompts guard against accidental use through a pipe. A program can
drive a pseudo-terminal.

## The refusals are the guardrail

The refusals are the guardrail, not the operator's judgment. Every safety
property holds no matter who is driving:

| Gate | Effect on an agent |
|---|---|
| `--inspect-content` needs a TTY | convenience gate against accidental non-interactive use, not a security boundary against a process driving a pty |
| `review` needs a TTY | convenience gate against accidental non-interactive use, not a security boundary against a process driving a pty |
| sweep sensitive-name refusal | sweep leaves a tax document alone even with `--yes`; stash still moves everything |
| per-tool journals | `sweep undo` and `stash pop` open only their own tool's records; `etudes undo` is the one command that reverses any tool's, and it names the tool and the record it reversed |

## The agent supplies judgment; sweep supplies custody

`unknown_extensions` tells an agent what sweep has no rule for. The agent decides whether four
`.bpy` files deserve a folder -- that is the nondeterministic part, spent
where judgment is the job -- and comes back with `--map bpy=Blender`. Sweep
executes the mapping as one more table row, this run only: every refusal
still wins over a map, the moves are journaled, `undo` reverses them, and
`--map` with `--no-journal` is refused outright. If the folder does not
already exist, the output says so plainly: *the folder name Blender was
chosen by your agent, not derived from your files* -- the one sanctioned
exception to the naming rule, and it announces itself.

## `--json` discloses less, not more

For files that look like personal
records, the JSON carries counts by category and **never the paths**. An agent
gets "3 tax documents were left alone", not a list of which files those are.
Handing over that index is exactly what the naming rule exists to prevent.

## Commands that wait

**Waits with no time limit (0.5.5).** `sweep undo`, `stash pop` and
`stash status --id ID --json` wait while another run holds the same undo
record, and the wait has no time limit. A script that must not block should run these
commands with its own timeout.

## Progress while a command runs

Large apply, undo, stash, pop and unpack extraction operations report item-count milestones to
stderr, leaving JSON on stdout untouched. Small operations stay quiet; large
ones produce at most ten updates. A program that wants counts it can parse
passes `--progress-json`; see [structured progress](progress.md).
