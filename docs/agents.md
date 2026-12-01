# Driving Études from a program

Run `etudes sweep`, `etudes stash`, `etudes unpack` or `etudes pack` with
the same arguments as the standalone command. Request `--json`, read stdout
for the result, and keep stderr for diagnostics. Back to the [README](../README.md).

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

Register a local stdio server in the client's MCP settings. Set the executable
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
| `etudes_history` | Lists undo records newest first. Filter by `tool` or set a `limit`. |
| `etudes_undo` | Give an `id` to undo one record, or omit it to undo the newest reversible operation. |

For a CLI result, the first text item in `result.content` carries stdout.
A second can carry stderr. Exits 0 and 1 give `isError: false`. A refusal or
failure gives `isError: true`. Invalid tool arguments can instead produce a
JSON-RPC error. The separate `etudes proposer` command reads a sweep proposer
request on stdin and writes a proposal on stdout. See [the built-in proposer](sweep.md#the-built-in-proposer).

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
