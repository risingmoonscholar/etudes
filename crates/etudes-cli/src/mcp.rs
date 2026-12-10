//! `etudes mcp` and `etudes --tool-schema`: the tools as typed agent tools.
//!
//! The server is plain blocking stdio JSON-RPC 2.0, one message per line. It
//! decides nothing about files itself. A `tools/call` is checked against the
//! same schema `--tool-schema` prints, turned into an argument vector, and run
//! as this binary in a child process (never through a shell) with `--json`.
//! The child's stdout is the tool result; the server's own stdout carries
//! only JSON-RPC, and anything else it says goes to stderr.
//!
//! Why a child and not a call: each tool writes its result envelope through
//! process-wide state and to this process's stdout, which here belongs to the
//! protocol. A child keeps the two apart, and runs exactly what a person
//! typing the same command would run.

use crate::jsonv::{self, Value};
use etude_core::json as j;
use std::ffi::OsString;
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Supported MCP protocol versions, newest first.
///
/// Per MCP Specification 2025-06-18, Lifecycle — Version Negotiation
/// (<https://modelcontextprotocol.io/specification/2025-06-18/basic/lifecycle#version-negotiation>,
/// `docs/specification/2025-06-18/basic/lifecycle.mdx` lines 130–132):
/// when the server does not support the client's requested protocol version,
/// it MUST respond with another version it supports, and this SHOULD be the
/// latest version supported by the server.
const SUPPORTED_PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const FALLBACK_PROTOCOL: &str = SUPPORTED_PROTOCOLS[0];

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;

#[derive(Clone, Copy)]
enum Kind {
    /// A path: not empty, no NUL, and not shaped like an option.
    Path,
    /// One or more paths.
    Paths,
    Enum(&'static [&'static str]),
    /// A whole number from 0 to u32::MAX.
    Count,
    Bool,
    /// A string matching a tool's own value syntax; the tool checks it.
    Word,
    /// One word or a list of them (a repeatable flag).
    Words,
    /// An operation id.
    Id,
    /// A saved sweep plan id: `p-` and 16 lowercase hex digits.
    PlanId,
}

struct Param {
    name: &'static str,
    kind: Kind,
    about: &'static str,
}

struct Tool {
    name: &'static str,
    about: &'static str,
    params: &'static [Param],
    required: &'static [&'static str],
}

const SWEEP_ACTIONS: &[&str] = &["plan", "apply", "status", "undo"];
const STASH_ACTIONS: &[&str] = &["stash", "select", "list", "inspect", "pop", "gc"];
const UNPACK_ACTIONS: &[&str] = &["list", "extract"];

const TOOLS: &[Tool] = &[
    Tool {
        name: "etudes_sweep",
        about: "Organise a folder by file type without touching anything that looks personal. \
                action \"plan\" (default) proposes groups and moves nothing (save_plan: true also \
                saves it privately and returns details.plan_id; with intent, the built-in local \
                proposer also places eligible files by it); \"apply\" moves them (requires \
                yes: true) and records undo, either live from path or exactly the saved plan_id; \
                \"status\" reports a folder's or one id's undo records without names; \"undo\" \
                reverses one apply.",
        params: &[
            Param {
                name: "path",
                kind: Kind::Path,
                about: "The folder. Required for plan, and for apply unless plan_id is given (then leave it out); for status and undo, give path or id.",
            },
            Param {
                name: "action",
                kind: Kind::Enum(SWEEP_ACTIONS),
                about: "plan (default), apply, status or undo.",
            },
            Param {
                name: "scheme",
                kind: Kind::Enum(&["folders", "existing", "tags"]),
                about: "plan/apply: how files are grouped (default folders). tags (macOS only) needs map.",
            },
            Param {
                name: "depth",
                kind: Kind::Count,
                about: "plan/apply: recursion depth, 1 to 8 (default 1).",
            },
            Param {
                name: "since",
                kind: Kind::Word,
                about: "plan/apply: leave files changed in the last N alone, e.g. \"1d\", \"6h\", \"0\" (default 1d).",
            },
            Param {
                name: "map",
                kind: Kind::Words,
                about: "plan/apply: EXT=Folder (or EXT=TAG with scheme tags) routes; one or a list.",
            },
            Param {
                name: "only",
                kind: Kind::Word,
                about: "apply: move only the group with this name.",
            },
            Param {
                name: "id",
                kind: Kind::Id,
                about: "status/undo: one operation id instead of a path.",
            },
            Param {
                name: "yes",
                kind: Kind::Bool,
                about: "apply: must be true; apply moves files.",
            },
            Param {
                name: "save_plan",
                kind: Kind::Bool,
                about: "plan: save the bound plan in sweep's private plan cache; the result's details.plan_id applies it.",
            },
            Param {
                name: "plan_id",
                kind: Kind::PlanId,
                about: "apply: apply exactly this saved plan (p- and 16 hex digits) instead of planning path again.",
            },
            Param {
                name: "intent",
                kind: Kind::Word,
                about: "plan: what you want, 1 to 512 bytes, e.g. \"invoices into Finance\"; recorded as details.intent. With save_plan, the built-in proposer answers it on this machine (it reads at most the first 4 KiB of eligible text files) and sweep checks every decision; see details.proposer.",
            },
            Param {
                name: "proposer",
                kind: Kind::Enum(&["builtin", "none"]),
                about: "plan with save_plan: \"builtin\" runs the built-in proposer even without intent; \"none\" runs none, so intent is only recorded and no file contents are read.",
            },
            Param {
                name: "remember",
                kind: Kind::Bool,
                about: "apply with plan_id: after every move succeeds, save how a proposed plan differed from sweep's grouping as plain rules in sweep-preferences.toml.",
            },
            Param {
                name: "no_memory",
                kind: Kind::Bool,
                about: "plan/apply from path: plan without the saved preferences.",
            },
        ],
        required: &[],
    },
    Tool {
        name: "etudes_stash",
        about: "Move a folder's contents (or chosen items) into one hidden holding folder and \
                bring them back. action \"stash\" a folder, \"select\" exact items, \"list\" what is \
                stashed (bytes held, age, reason), \"inspect\" one operation's items, \"pop\" to \
                restore (one item by id or file name), \"gc\" to permanently delete what expired \
                ttl batches hold (dry_run first; batches without ttl never expire).",
        params: &[
            Param {
                name: "action",
                kind: Kind::Enum(STASH_ACTIONS),
                about: "stash, select, list, inspect, pop or gc.",
            },
            Param {
                name: "path",
                kind: Kind::Path,
                about: "stash: the folder (required). list/pop: limit to this folder.",
            },
            Param {
                name: "show_origins",
                kind: Kind::Bool,
                about: "list: must be asked for. Each row then gives the stash's folder as root and, in origins, the folders its held items came from (never file names). Without it roots are \"<redacted>\".",
            },
            Param {
                name: "no_gc",
                kind: Kind::Bool,
                about: "stash/select: do not purge expired ttl batches when this stash finishes. By default a stash ends by deleting what expired ttl batches hold, reported as details.purged_expired; batches without ttl are never deleted.",
            },
            Param {
                name: "paths",
                kind: Kind::Paths,
                about: "select: the items to stash (required); folders move whole.",
            },
            Param {
                name: "for_duration",
                kind: Kind::Word,
                about: "stash/select: when it is due back, e.g. \"30m\", \"2h\", \"3d\", \"1w\".",
            },
            Param {
                name: "reason",
                kind: Kind::Word,
                about: "stash/select: why, in plain text (at most 256 bytes); shown by list.",
            },
            Param {
                name: "ttl",
                kind: Kind::Word,
                about: "stash/select: after this long, e.g. \"7d\", gc may delete what it holds. \
                        Without it nothing is ever deleted.",
            },
            Param {
                name: "into",
                kind: Kind::Path,
                about: "select: where the holding folder goes.",
            },
            Param {
                name: "id",
                kind: Kind::Id,
                about: "inspect (required) / pop: exactly one operation.",
            },
            Param {
                name: "item",
                kind: Kind::Word,
                about: "pop with id: restore only this item id (see inspect).",
            },
            Param {
                name: "file",
                kind: Kind::Path,
                about: "pop with id: restore only the item with this name or relative path.",
            },
            Param {
                name: "dry_run",
                kind: Kind::Bool,
                about: "gc: report what would be deleted and delete nothing.",
            },
            Param {
                name: "latest",
                kind: Kind::Bool,
                about: "pop: the latest live batch (for path, or anywhere).",
            },
            Param {
                name: "if_due",
                kind: Kind::Bool,
                about: "pop: only if its deadline has passed.",
            },
            Param {
                name: "allow_home",
                kind: Kind::Bool,
                about: "stash: allow stashing the whole home folder.",
            },
        ],
        required: &["action"],
    },
    Tool {
        name: "etudes_unpack",
        about: "Extract an archive safely into its own directory. action \"list\" (default) shows \
                what is inside and extracts nothing; \"extract\" judges every member first, then \
                extracts, and records the extraction so etudes_undo can remove it while it is \
                unchanged (details.undo).",
        params: &[
            Param {
                name: "archive",
                kind: Kind::Path,
                about: "The archive file.",
            },
            Param {
                name: "action",
                kind: Kind::Enum(UNPACK_ACTIONS),
                about: "list (default) or extract.",
            },
            Param {
                name: "into",
                kind: Kind::Path,
                about: "extract: the destination directory.",
            },
            Param {
                name: "max_size",
                kind: Kind::Word,
                about: "extract: size limit, a whole number with G or M, e.g. \"2G\".",
            },
            Param {
                name: "glob",
                kind: Kind::Words,
                about: "list: show only members matching one of these patterns \
                        (* ? ** [abc] [!a-z]).",
            },
            Param {
                name: "only",
                kind: Kind::Words,
                about: "extract: extract only members matching one of these patterns, or \
                        inside a matching folder. The whole archive is still judged first.",
            },
            Param {
                name: "no_journal",
                kind: Kind::Bool,
                about: "extract: keep no undo record; etudes_undo cannot then take it back.",
            },
        ],
        required: &["archive"],
    },
    Tool {
        name: "etudes_pack",
        about: "Pack a folder into one reproducible archive (.tar.gz, .tgz or .tar), leaving out \
                .git, symlinks and what .gitignore excludes. Refuses, writing nothing, when a file \
                that would be packed looks like a secret (.env, private keys, credential files), \
                and never replaces an existing file. Returns the archive's sha256 and a manifest \
                of every file, and records the archive so etudes_undo can remove it while it is \
                unchanged (details.undo).",
        params: &[
            Param {
                name: "source",
                kind: Kind::Path,
                about: "The folder to pack.",
            },
            Param {
                name: "output",
                kind: Kind::Path,
                about: "The archive to create, ending in .tar.gz, .tgz or .tar; outside source. \
                        Default ./SOURCE-NAME.tar.gz, or beside source when the working \
                        folder is inside it.",
            },
            Param {
                name: "dry_run",
                kind: Kind::Bool,
                about: "Walk and judge everything, list what would be packed, write nothing.",
            },
            Param {
                name: "no_gitignore",
                kind: Kind::Bool,
                about: "Do not read .gitignore files (.git is still left out).",
            },
            Param {
                name: "exclude",
                kind: Kind::Words,
                about: "Leave out paths matching one of these globs (* ? ** [abc]); a glob \
                        without / matches a name at any depth.",
            },
            Param {
                name: "no_journal",
                kind: Kind::Bool,
                about: "Keep no undo record; etudes_undo cannot then take the archive back.",
            },
        ],
        required: &["source"],
    },
    Tool {
        name: "etudes_history",
        about: "Every sweep, stash, unpack and pack undo record, newest first: id, tool, state, \
                counts, whether it is still reversible, and when. state \"completed\" means \
                every item in the record was moved or made. It does not mean nothing was left \
                behind: a stash that left a locked file or a project folder in place is \
                completed too. The result of the run that made the record says what it left \
                (stash: details.clear). reversible means the record \
                has work not yet reversed; the disk is not checked until etudes_undo runs, \
                which can still refuse. An id is the recovery.operation of the result that \
                made the record (unpack and pack also give it as details.undo.id). For unpack \
                and pack, moved counts the files and folders made. Read-only; never names a \
                file.",
        params: &[
            Param {
                name: "limit",
                kind: Kind::Count,
                about: "Show at most this many.",
            },
            Param {
                name: "tool",
                kind: Kind::Enum(&["sweep", "stash", "unpack", "pack"]),
                about: "Only this tool's records.",
            },
        ],
        required: &[],
    },
    Tool {
        name: "etudes_undo",
        about: "Reverse one recorded operation: the given id, or the newest one still \
                reversible. A sweep or stash record moves its files back. An unpack record \
                removes the extracted folder and a pack record removes the archive, only while \
                every file made is unchanged (same device, inode, size, modified second and \
                SHA-256; a folder the same device and inode) and nothing was added. Otherwise \
                nothing is removed (exit 3, reason output_changed), even when only a file's \
                modified time changed. Refuses when a \
                newer record cannot be read. The result's shape follows the record: sweep and \
                stash answer with their usual result object, unpack and pack with schema \
                etudes.undo/1 (removed_files, removed_directories, already_gone).",
        params: &[Param {
            name: "id",
            kind: Kind::Id,
            about: "The operation id: recovery.operation of the run that made it, or id from \
                    etudes_history. Omit for the newest reversible one.",
        }],
        required: &[],
    },
];

fn param_schema(param: &Param) -> String {
    let (ty, extra): (&str, Vec<(&str, String)>) = match param.kind {
        Kind::Path | Kind::Word | Kind::Id => ("string", vec![("minLength", j::num(1))]),
        Kind::PlanId => ("string", vec![("pattern", j::str("^p-[0-9a-f]{16}$"))]),
        Kind::Paths => (
            "array",
            vec![
                (
                    "items",
                    j::obj(&[("type", j::str("string")), ("minLength", j::num(1))]),
                ),
                ("minItems", j::num(1)),
            ],
        ),
        Kind::Words => (
            "",
            vec![(
                "anyOf",
                j::arr([
                    j::obj(&[("type", j::str("string")), ("minLength", j::num(1))]),
                    j::obj(&[
                        ("type", j::str("array")),
                        (
                            "items",
                            j::obj(&[("type", j::str("string")), ("minLength", j::num(1))]),
                        ),
                    ]),
                ]),
            )],
        ),
        Kind::Enum(values) => (
            "string",
            vec![("enum", j::arr(values.iter().map(|v| j::str(v))))],
        ),
        Kind::Count => (
            "integer",
            vec![("minimum", j::num(0)), ("maximum", j::num(u32::MAX))],
        ),
        Kind::Bool => ("boolean", vec![]),
    };
    let mut fields = Vec::new();
    if !ty.is_empty() {
        fields.push(("type", j::str(ty)));
    }
    fields.extend(extra);
    fields.push(("description", j::str(param.about)));
    j::obj(&fields)
}

fn tool_schema(tool: &Tool) -> String {
    let properties: Vec<(&str, String)> = tool
        .params
        .iter()
        .map(|p| (p.name, param_schema(p)))
        .collect();
    j::obj(&[
        ("name", j::str(tool.name)),
        ("description", j::str(tool.about)),
        (
            "inputSchema",
            j::obj(&[
                ("type", j::str("object")),
                ("properties", j::obj(&properties)),
                ("required", j::arr(tool.required.iter().map(|r| j::str(r)))),
                ("additionalProperties", j::bool(false)),
            ]),
        ),
    ])
}

/// The JSON array `--tool-schema` prints and `tools/list` returns.
pub fn schema() -> String {
    j::arr(TOOLS.iter().map(tool_schema))
}

/// `etudes --tool-schema`.
pub fn print_schema(args: &[OsString]) -> ExitCode {
    if !args.is_empty() {
        eprintln!("etudes: --tool-schema takes no arguments. Nothing was changed.");
        return ExitCode::from(2);
    }
    println!("{}", schema());
    ExitCode::SUCCESS
}

// --- arguments -------------------------------------------------------------

/// Typed arguments, checked against a tool's schema.
struct Args<'a>(Vec<(&'static str, &'a Value)>);

impl<'a> Args<'a> {
    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(k, _)| *k == name)
    }
    fn value(&self, name: &str) -> Option<&'a Value> {
        self.0.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
    }
    fn str(&self, name: &str) -> Option<&'a str> {
        self.value(name).and_then(Value::as_str)
    }
    fn flag(&self, name: &str) -> bool {
        matches!(self.value(name), Some(Value::Bool(true)))
    }
    fn strings(&self, name: &str) -> Vec<&'a str> {
        match self.value(name) {
            Some(Value::Str(s)) => vec![s.as_str()],
            Some(Value::Arr(items)) => items.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        }
    }
    /// Refuse any given argument that `action` does not use.
    fn only(&self, action: &str, allowed: &[&str]) -> Result<(), String> {
        for (name, _) in &self.0 {
            if *name != "action" && !allowed.contains(name) {
                return Err(format!("{name} does not apply to action \"{action}\""));
            }
        }
        Ok(())
    }
    fn need(&self, name: &str, action: &str) -> Result<&'a str, String> {
        self.str(name)
            .ok_or_else(|| format!("action \"{action}\" requires {name}"))
    }
}

fn check_text(name: &str, s: &str, kind: Kind) -> Result<(), String> {
    if s.is_empty() {
        return Err(format!("{name} must not be empty"));
    }
    if s.contains('\0') {
        return Err(format!("{name} must not contain NUL"));
    }
    match kind {
        Kind::Path | Kind::Paths if s.starts_with('-') => Err(format!(
            "{name} starts with '-' and would read as an option; write it as ./{s}"
        )),
        Kind::Word | Kind::Words if s.starts_with('-') => {
            Err(format!("{name} must not start with '-'"))
        }
        Kind::Id if !etude_core::journal::valid_journal_id(s) => {
            Err(format!("{name} is not an operation id"))
        }
        Kind::PlanId
            if !s.strip_prefix("p-").is_some_and(|hex| {
                hex.len() == 16
                    && hex
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }) =>
        {
            Err(format!("{name} is not a plan id (p- and 16 hex digits)"))
        }
        _ => Ok(()),
    }
}

fn check(param: &Param, value: &Value) -> Result<(), String> {
    let name = param.name;
    match (param.kind, value) {
        (Kind::Path | Kind::Word | Kind::Id | Kind::PlanId, Value::Str(s)) => {
            check_text(name, s, param.kind)
        }
        (Kind::Enum(values), Value::Str(s)) if values.contains(&s.as_str()) => Ok(()),
        (Kind::Enum(values), _) => Err(format!("{name} must be one of {}", values.join(", "))),
        (Kind::Bool, Value::Bool(_)) => Ok(()),
        (Kind::Count, Value::Num(raw)) => match raw.parse::<u32>() {
            Ok(_) => Ok(()),
            Err(_) => Err(format!(
                "{name} must be a whole number from 0 to {}",
                u32::MAX
            )),
        },
        (Kind::Words, Value::Str(s)) => check_text(name, s, Kind::Words),
        (Kind::Paths | Kind::Words, Value::Arr(items)) => {
            if matches!(param.kind, Kind::Paths) && items.is_empty() {
                return Err(format!("{name} must list at least one path"));
            }
            for item in items {
                match item {
                    Value::Str(s) => check_text(name, s, param.kind)?,
                    _ => return Err(format!("{name} must be a list of strings")),
                }
            }
            Ok(())
        }
        (Kind::Path | Kind::Word | Kind::Id | Kind::PlanId, _) => {
            Err(format!("{name} must be a string"))
        }
        (Kind::Paths, _) => Err(format!("{name} must be a list of strings")),
        (Kind::Words, _) => Err(format!("{name} must be a string or a list of strings")),
        (Kind::Bool, _) => Err(format!("{name} must be true or false")),
        (Kind::Count, _) => Err(format!("{name} must be a whole number")),
    }
}

fn typed<'a>(tool: &Tool, arguments: Option<&'a Value>) -> Result<Args<'a>, String> {
    let fields: &[(String, Value)] = match arguments {
        None | Some(Value::Null) => &[],
        Some(Value::Obj(fields)) => fields,
        Some(_) => return Err("arguments must be an object".into()),
    };
    let mut out = Vec::new();
    for (key, value) in fields {
        let param = tool
            .params
            .iter()
            .find(|p| p.name == key)
            .ok_or_else(|| format!("{} takes no argument {}", tool.name, j::str(key)))?;
        check(param, value)?;
        out.push((param.name, value));
    }
    for required in tool.required {
        if !out.iter().any(|(k, _)| k == required) {
            return Err(format!("{} requires {required}", tool.name));
        }
    }
    Ok(Args(out))
}

/// Ensure a user-supplied positional path cannot be parsed by a child CLI as
/// a subcommand word (`undo`, `gc`, `pop`, `help`, `version`, `contract`, etc.)
/// or an option.
///
/// Absolute paths (`/...`), explicit relative paths (`./...`, `../...`, `.`,
/// `..`), and tilde paths (`~/...`, `~`) never match any subcommand word or
/// option. Any other relative path is prefixed with `./`, naming the exact
/// same filesystem entry structurally.
fn positional_path(path: &str) -> String {
    if path.starts_with('/')
        || path.starts_with("./")
        || path.starts_with("../")
        || path.starts_with("~/")
        || matches!(path, "." | ".." | "~")
    {
        path.to_owned()
    } else {
        format!("./{path}")
    }
}

/// The argument vector for this binary that does what `tool` was asked.
fn command_line(tool: &Tool, a: &Args) -> Result<Vec<String>, String> {
    let s = |v: &str| v.to_owned();
    let mut argv: Vec<String> = Vec::new();
    let mut trailing_positionals: Vec<String> = Vec::new();
    match tool.name {
        "etudes_sweep" => {
            let action = a.str("action").unwrap_or("plan");
            argv.push(s("sweep"));
            let shaping = ["scheme", "depth", "since", "map"];
            match action {
                "apply" if a.has("plan_id") => {
                    a.only(action, &["plan_id", "only", "yes", "remember"])?;
                    if !a.flag("yes") {
                        return Err("action \"apply\" moves files; it requires yes: true".into());
                    }
                    argv.extend([s("apply"), s("--plan-id"), s(a.need("plan_id", action)?)]);
                    if let Some(only) = a.str("only") {
                        argv.extend([s("--only"), s(only)]);
                    }
                    argv.push(s("--yes"));
                    if a.flag("remember") {
                        argv.push(s("--remember"));
                    }
                }
                "plan" | "apply" => {
                    if action == "plan" {
                        a.only(
                            action,
                            &[
                                "path",
                                "scheme",
                                "depth",
                                "since",
                                "map",
                                "save_plan",
                                "intent",
                                "proposer",
                                "no_memory",
                            ],
                        )?;
                        if a.has("proposer") && !a.flag("save_plan") {
                            return Err(
                                "proposer applies to action \"plan\" with save_plan: true".into()
                            );
                        }
                    } else {
                        if a.has("remember") {
                            return Err(
                                "remember applies to action \"apply\" with plan_id: it saves how a saved proposed plan differed from sweep's grouping".into(),
                            );
                        }
                        a.only(
                            action,
                            &[
                                "path",
                                "scheme",
                                "depth",
                                "since",
                                "map",
                                "only",
                                "yes",
                                "no_memory",
                            ],
                        )?;
                        if !a.flag("yes") {
                            return Err(
                                "action \"apply\" moves files; it requires yes: true".into()
                            );
                        }
                        argv.push(s("apply"));
                    }
                    argv.push(positional_path(a.need("path", action)?));
                    for name in shaping {
                        for value in a.strings(name) {
                            argv.push(format!("--{name}"));
                            argv.push(s(value));
                        }
                        if let Some(Value::Num(n)) = a.value(name) {
                            argv.push(format!("--{name}"));
                            argv.push(n.clone());
                        }
                    }
                    if let Some(only) = a.str("only") {
                        argv.extend([s("--only"), s(only)]);
                    }
                    if action == "apply" {
                        argv.push(s("--yes"));
                    }
                    if a.flag("save_plan") {
                        argv.push(s("--plan"));
                    }
                    if let Some(intent) = a.str("intent") {
                        argv.extend([s("--intent"), s(intent)]);
                    }
                    if let Some(proposer) = a.str("proposer") {
                        argv.extend([s("--proposer"), s(proposer)]);
                    }
                    if a.flag("no_memory") {
                        argv.push(s("--no-memory"));
                    }
                }
                _ => {
                    a.only(action, &["path", "id"])?;
                    argv.push(s(action));
                    match (a.str("path"), a.str("id")) {
                        (Some(_), Some(_)) => {
                            return Err(format!("action \"{action}\" takes path or id, not both"));
                        }
                        (None, Some(id)) => argv.extend([s("--id"), s(id)]),
                        (Some(path), None) => argv.push(positional_path(path)),
                        (None, None) if action == "status" => {
                            return Err("action \"status\" requires path or id".into());
                        }
                        (None, None) => {}
                    }
                }
            }
        }
        "etudes_stash" => {
            let action = a.str("action").unwrap_or("stash");
            argv.push(s("stash"));
            match action {
                "stash" => {
                    a.only(
                        action,
                        &[
                            "path",
                            "for_duration",
                            "reason",
                            "ttl",
                            "allow_home",
                            "no_gc",
                        ],
                    )?;
                    argv.push(positional_path(a.need("path", action)?));
                    if let Some(d) = a.str("for_duration") {
                        argv.extend([s("--for"), s(d)]);
                    }
                    if let Some(reason) = a.str("reason") {
                        argv.extend([s("--reason"), s(reason)]);
                    }
                    if let Some(ttl) = a.str("ttl") {
                        argv.extend([s("--ttl"), s(ttl)]);
                    }
                    if a.flag("allow_home") {
                        argv.push(s("--allow-home"));
                    }
                    if a.flag("no_gc") {
                        argv.push(s("--no-gc"));
                    }
                }
                "select" => {
                    a.only(
                        action,
                        &["paths", "for_duration", "reason", "ttl", "into", "no_gc"],
                    )?;
                    argv.push(s("select"));
                    if a.flag("no_gc") {
                        argv.push(s("--no-gc"));
                    }
                    if let Some(d) = a.str("for_duration") {
                        argv.extend([s("--for"), s(d)]);
                    }
                    if let Some(reason) = a.str("reason") {
                        argv.extend([s("--reason"), s(reason)]);
                    }
                    if let Some(ttl) = a.str("ttl") {
                        argv.extend([s("--ttl"), s(ttl)]);
                    }
                    if let Some(into) = a.str("into") {
                        argv.extend([s("--into"), s(into)]);
                    }
                    let paths = a.strings("paths");
                    if paths.is_empty() {
                        return Err("action \"select\" requires paths".into());
                    }
                    trailing_positionals.extend(paths.into_iter().map(positional_path));
                }
                "list" => {
                    a.only(action, &["path", "show_origins"])?;
                    argv.push(s("status"));
                    match a.str("path") {
                        Some(path) => argv.push(positional_path(path)),
                        None => argv.push(s("--all")),
                    }
                    if a.flag("show_origins") {
                        argv.push(s("--show-origins"));
                    }
                }
                "inspect" => {
                    a.only(action, &["id"])?;
                    argv.extend([s("inspect"), s("--id"), s(a.need("id", action)?)]);
                }
                "gc" => {
                    a.only(action, &["dry_run"])?;
                    argv.push(s("gc"));
                    if a.flag("dry_run") {
                        argv.push(s("--dry-run"));
                    }
                }
                _ => {
                    a.only(action, &["path", "id", "item", "file", "latest", "if_due"])?;
                    argv.push(s("pop"));
                    if let Some(id) = a.str("id") {
                        if a.has("path") || a.flag("latest") {
                            return Err("pop takes id, or path and latest, not both".into());
                        }
                        argv.extend([s("--id"), s(id)]);
                        match (a.str("item"), a.str("file")) {
                            (Some(_), Some(_)) => {
                                return Err("pop takes item or file, not both".into());
                            }
                            (Some(item), None) => argv.extend([s("--item"), s(item)]),
                            (None, Some(file)) => argv.extend([s("--file"), s(file)]),
                            (None, None) => {}
                        }
                    } else {
                        if a.has("item") || a.has("file") {
                            return Err("item and file require id".into());
                        }
                        if let Some(path) = a.str("path") {
                            argv.push(positional_path(path));
                        }
                        if a.flag("latest") {
                            argv.push(s("--latest"));
                        }
                    }
                    if a.flag("if_due") {
                        argv.push(s("--if-due"));
                    }
                }
            }
        }
        "etudes_unpack" => {
            let action = a.str("action").unwrap_or("list");
            argv.push(s("unpack"));
            trailing_positionals.push(positional_path(a.need("archive", action)?));
            if action == "list" {
                a.only(action, &["archive", "glob"])?;
                argv.push(s("--list"));
                for pattern in a.strings("glob") {
                    argv.extend([s("--glob"), s(pattern)]);
                }
            } else {
                a.only(
                    action,
                    &["archive", "into", "max_size", "only", "no_journal"],
                )?;
                if a.flag("no_journal") {
                    argv.push(s("--no-journal"));
                }
                if let Some(into) = a.str("into") {
                    argv.extend([s("--into"), s(into)]);
                }
                if let Some(max) = a.str("max_size") {
                    argv.extend([s("--max-size"), s(max)]);
                }
                for pattern in a.strings("only") {
                    argv.extend([s("--only"), s(pattern)]);
                }
            }
        }
        "etudes_pack" => {
            argv.push(s("pack"));
            trailing_positionals.push(positional_path(a.need("source", "pack")?));
            if let Some(output) = a.str("output") {
                argv.extend([s("--output"), s(output)]);
            }
            if a.flag("dry_run") {
                argv.push(s("--dry-run"));
            }
            if a.flag("no_gitignore") {
                argv.push(s("--no-gitignore"));
            }
            if a.flag("no_journal") {
                argv.push(s("--no-journal"));
            }
            for glob in a.strings("exclude") {
                argv.extend([s("--exclude"), s(glob)]);
            }
        }
        "etudes_history" => {
            argv.push(s("history"));
            if let Some(Value::Num(n)) = a.value("limit") {
                argv.extend([s("--limit"), n.clone()]);
            }
            if let Some(tool) = a.str("tool") {
                argv.extend([s("--tool"), s(tool)]);
            }
        }
        _ => {
            argv.push(s("undo"));
            if let Some(id) = a.str("id") {
                argv.extend([s("--id"), s(id)]);
            }
        }
    }
    argv.push(s("--json"));
    if !trailing_positionals.is_empty() {
        argv.push(s("--"));
        argv.extend(trailing_positionals);
    }
    Ok(argv)
}

// --- the server ------------------------------------------------------------

fn response(id: &Value, result: &str) -> String {
    j::obj(&[
        ("jsonrpc", j::str("2.0")),
        ("id", id.encode()),
        ("result", result.to_owned()),
    ])
}

fn error(id: &Value, code: i32, message: &str) -> String {
    j::obj(&[
        ("jsonrpc", j::str("2.0")),
        ("id", id.encode()),
        (
            "error",
            j::obj(&[("code", j::num(code)), ("message", j::str(message))]),
        ),
    ])
}

/// This binary, by a name that is not a tool's: a symlink named `sweep` would
/// otherwise run sweep with `sweep` as its first argument.
fn this_binary() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find this binary: {e}"))?;
    not_a_tool_name(std::fs::canonicalize(&exe).unwrap_or(exe))
}

fn not_a_tool_name(exe: PathBuf) -> Result<PathBuf, String> {
    match exe.file_name().and_then(|n| n.to_str()) {
        Some("sweep" | "stash" | "unpack" | "pack") => Err(format!(
            "this binary is named {}; run the server as `etudes mcp`",
            exe.display()
        )),
        _ => Ok(exe),
    }
}

fn text_item(text: &str) -> String {
    j::obj(&[("type", j::str("text")), ("text", j::str(text))])
}

fn call_result(texts: &[String], is_error: bool) -> String {
    j::obj(&[
        ("content", j::arr(texts.iter().map(|t| text_item(t)))),
        ("isError", j::bool(is_error)),
    ])
}

fn run_tool(exe: &std::path::Path, argv: &[String]) -> String {
    let output = Command::new(exe)
        .args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    let output = match output {
        Ok(output) => output,
        Err(e) => {
            return call_result(&[format!("etudes: could not run the tool: {e}")], true);
        }
    };
    let stdout = String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr)
        .trim_end()
        .to_owned();
    // Exit 0 is done and exit 1 is nothing_to_do (e.g. an empty stash list or
    // an already-clean folder). Only refusals (2), errors (3) or signals are
    // MCP tool errors.
    let failed = !matches!(output.status.code(), Some(0 | 1));
    let mut texts = Vec::new();
    if !stdout.is_empty() {
        texts.push(stdout);
    }
    if !stderr.is_empty() {
        texts.push(stderr);
    }
    if texts.is_empty() {
        texts.push(match output.status.code() {
            Some(code) => format!("exit status {code}"),
            None => "the tool was stopped by a signal".into(),
        });
    }
    call_result(&texts, failed)
}

/// Answer one message. `None` for a notification or a client's response.
fn handle(message: &str, exe: &std::path::Path) -> Option<String> {
    let null = Value::Null;
    let request = match jsonv::parse(message) {
        Ok(value) => value,
        Err(why) => return Some(error(&null, PARSE_ERROR, &format!("parse error: {why}"))),
    };
    let Value::Obj(_) = request else {
        return Some(error(
            &null,
            INVALID_REQUEST,
            "a request is one JSON object (batches are not supported)",
        ));
    };
    let id = request.get("id");
    if let Some(id) = id
        && !matches!(id, Value::Str(_) | Value::Num(_) | Value::Null)
    {
        return Some(error(
            &null,
            INVALID_REQUEST,
            "id must be a string or number",
        ));
    }
    let reply_id = id.unwrap_or(&null);
    if request.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(error(reply_id, INVALID_REQUEST, "jsonrpc must be \"2.0\""));
    }
    let method = match request.get("method") {
        Some(Value::Str(method)) => method.as_str(),
        // A client's reply to a request: this server sends none, so ignore it.
        None if id.is_some()
            && (request.get("result").is_some() || request.get("error").is_some()) =>
        {
            return None;
        }
        _ => return Some(error(reply_id, INVALID_REQUEST, "method must be a string")),
    };
    // A notification gets no response, whatever it names.
    let id = id?;
    // Per MCP Specification 2025-06-18 (`schema/2025-06-18/schema.json`):
    // `PingRequest` and `ListToolsRequest` mark `params` optional
    // (`required: ["method"]`), whereas `InitializeRequest` and
    // `CallToolRequest` mark `params` required (`required: ["method", "params"]`,
    // type `object`). Accept `"params": null` as omitted where `params` is
    // optional, and preserve `METHOD_NOT_FOUND` for unknown methods.
    let params = request.get("params");
    if let Some(params) = params
        && !matches!(params, Value::Obj(_) | Value::Arr(_) | Value::Null)
    {
        return Some(error(id, INVALID_PARAMS, "params must be an object"));
    }
    Some(match method {
        "initialize" => {
            let Some(Value::Obj(_)) = params else {
                return Some(error(
                    id,
                    INVALID_PARAMS,
                    "initialize requires params object",
                ));
            };
            let asked = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str);
            let version = asked
                .filter(|v| SUPPORTED_PROTOCOLS.contains(v))
                .unwrap_or(FALLBACK_PROTOCOL);
            response(
                id,
                &j::obj(&[
                    ("protocolVersion", j::str(version)),
                    ("capabilities", j::obj(&[("tools", j::obj(&[]))])),
                    (
                        "serverInfo",
                        j::obj(&[("name", j::str("etudes")), ("version", j::str(VERSION))]),
                    ),
                ]),
            )
        }
        "ping" => {
            if matches!(params, Some(Value::Arr(_))) {
                return Some(error(id, INVALID_PARAMS, "params must be an object"));
            }
            response(id, "{}")
        }
        "tools/list" => {
            if matches!(params, Some(Value::Arr(_))) {
                return Some(error(id, INVALID_PARAMS, "params must be an object"));
            }
            response(id, &j::obj(&[("tools", schema())]))
        }
        "tools/call" => {
            let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
                return Some(error(id, INVALID_PARAMS, "tools/call needs params.name"));
            };
            let Some(tool) = TOOLS.iter().find(|t| t.name == name) else {
                return Some(error(
                    id,
                    INVALID_PARAMS,
                    &format!("unknown tool {}", j::str(name)),
                ));
            };
            let argv = typed(tool, params.and_then(|p| p.get("arguments")))
                .and_then(|args| command_line(tool, &args));
            match argv {
                Ok(argv) => response(id, &run_tool(exe, &argv)),
                Err(why) => error(id, INVALID_PARAMS, &why),
            }
        }
        _ => error(
            id,
            METHOD_NOT_FOUND,
            &format!("method not found: {}", j::str(method)),
        ),
    })
}

/// `etudes mcp`.
pub fn serve(args: &[OsString]) -> ExitCode {
    if !args.is_empty() {
        eprintln!("etudes: mcp takes no arguments. Nothing was changed.");
        return ExitCode::from(2);
    }
    let exe = match this_binary() {
        Ok(exe) => exe,
        Err(why) => {
            eprintln!("etudes: {why}");
            return ExitCode::from(2);
        }
    };
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut input)
            .take(jsonv::MAX_MESSAGE_BYTES as u64 + 1)
            .read_until(b'\n', &mut line);
        match read {
            Ok(0) => return ExitCode::SUCCESS,
            Ok(_) => {}
            Err(e) => {
                eprintln!("etudes mcp: cannot read stdin: {e}");
                return ExitCode::from(3);
            }
        }
        let reply = if line.len() > jsonv::MAX_MESSAGE_BYTES && line.last() != Some(&b'\n') {
            // Drop the rest of the oversized line in bounded chunks before answering it.
            loop {
                match input.fill_buf() {
                    Ok([]) => break,
                    Ok(buf) => {
                        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                            input.consume(pos + 1);
                            break;
                        }
                        let len = buf.len();
                        input.consume(len);
                    }
                    Err(_) => return ExitCode::from(3),
                }
            }
            Some(error(&Value::Null, PARSE_ERROR, "message too large"))
        } else {
            match std::str::from_utf8(&line) {
                Ok(text) if text.trim().is_empty() => None,
                Ok(text) => handle(text.trim(), &exe),
                Err(_) => Some(error(&Value::Null, PARSE_ERROR, "message is not UTF-8")),
            }
        };
        if let Some(reply) = reply
            && writeln!(out, "{reply}").and_then(|_| out.flush()).is_err()
        {
            // The client has gone; nothing left to answer.
            return ExitCode::SUCCESS;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(tool: &str, args: &str) -> Result<Vec<String>, String> {
        let tool = TOOLS.iter().find(|t| t.name == tool).unwrap();
        let args = jsonv::parse(args).unwrap();
        typed(tool, Some(&args)).and_then(|a| command_line(tool, &a))
    }

    #[test]
    fn arguments_become_one_argv_and_never_options() {
        assert_eq!(
            line(
                "etudes_sweep",
                r#"{"path":"/x","depth":2,"map":["a=B","c=D"]}"#
            )
            .unwrap(),
            [
                "sweep", "/x", "--depth", "2", "--map", "a=B", "--map", "c=D", "--json"
            ]
        );
        assert_eq!(
            line(
                "etudes_sweep",
                r#"{"path":"/x","action":"apply","yes":true,"only":"PDFs"}"#
            )
            .unwrap(),
            ["sweep", "apply", "/x", "--only", "PDFs", "--yes", "--json"]
        );
        assert!(line("etudes_sweep", r#"{"path":"/x","action":"apply"}"#).is_err());
        assert!(line("etudes_sweep", r#"{"path":"--yes"}"#).is_err());
        assert!(line("etudes_sweep", r#"{"path":"/x","only":"a"}"#).is_err());
        assert!(line("etudes_sweep", r#"{"path":"/x","depth":-1}"#).is_err());
        assert!(line("etudes_sweep", r#"{"path":"/x","depth":"1"}"#).is_err());
        assert!(line("etudes_sweep", r#"{"path":"/x","bogus":1}"#).is_err());
        assert!(line("etudes_sweep", r#"{"action":"status"}"#).is_err());
        assert_eq!(
            line("etudes_sweep", r#"{"action":"undo","id":"1-2-3-ab"}"#).unwrap(),
            ["sweep", "undo", "--id", "1-2-3-ab", "--json"]
        );
        assert!(line("etudes_sweep", r#"{"action":"undo","id":"../x"}"#).is_err());
        assert_eq!(
            line(
                "etudes_sweep",
                r#"{"path":"/x","save_plan":true,"intent":"tidy pdfs","no_memory":true}"#
            )
            .unwrap(),
            [
                "sweep",
                "/x",
                "--plan",
                "--intent",
                "tidy pdfs",
                "--no-memory",
                "--json"
            ]
        );
        assert_eq!(
            line(
                "etudes_sweep",
                r#"{"action":"apply","plan_id":"p-0123456789abcdef","yes":true,"remember":true}"#
            )
            .unwrap(),
            [
                "sweep",
                "apply",
                "--plan-id",
                "p-0123456789abcdef",
                "--yes",
                "--remember",
                "--json"
            ]
        );
        assert_eq!(
            line(
                "etudes_sweep",
                r#"{"action":"apply","path":"/x","no_memory":true,"yes":true}"#
            )
            .unwrap(),
            ["sweep", "apply", "/x", "--yes", "--no-memory", "--json"]
        );
        for bad in [
            r#"{"action":"apply","plan_id":"p-0123456789abcdef"}"#,
            r#"{"action":"apply","plan_id":"p-0123","yes":true}"#,
            r#"{"action":"apply","plan_id":"p-0123456789abcdef","path":"/x","yes":true}"#,
            r#"{"action":"apply","plan_id":"p-0123456789abcdef","no_memory":true,"yes":true}"#,
            r#"{"action":"apply","path":"/x","remember":true,"yes":true}"#,
            r#"{"path":"/x","plan_id":"p-0123456789abcdef"}"#,
            r#"{"path":"/x","remember":true}"#,
            r#"{"path":"/x","intent":"--yes"}"#,
            r#"{"action":"undo","save_plan":true}"#,
        ] {
            assert!(line("etudes_sweep", bad).is_err(), "{bad}");
        }
        assert_eq!(
            line(
                "etudes_stash",
                r#"{"action":"select","paths":["/a","/b"],"into":"/h"}"#
            )
            .unwrap(),
            [
                "stash", "select", "--into", "/h", "--json", "--", "/a", "/b"
            ]
        );
        assert!(line("etudes_stash", r#"{"action":"select","paths":["-rf"]}"#).is_err());
        assert!(line("etudes_stash", r#"{"action":"select","paths":[]}"#).is_err());
        assert!(line("etudes_stash", r#"{"action":"pop","item":"i-1"}"#).is_err());
        assert_eq!(
            line("etudes_stash", r#"{"action":"list"}"#).unwrap(),
            ["stash", "status", "--all", "--json"]
        );
        assert_eq!(
            line("etudes_unpack", r#"{"archive":"/a.zip"}"#).unwrap(),
            ["unpack", "--list", "--json", "--", "/a.zip"]
        );
        assert!(line("etudes_unpack", r#"{"archive":"/a.zip","into":"/d"}"#).is_err());
        assert_eq!(
            line("etudes_history", r#"{"limit":3,"tool":"stash"}"#).unwrap(),
            ["history", "--limit", "3", "--tool", "stash", "--json"]
        );
        assert_eq!(line("etudes_undo", "{}").unwrap(), ["undo", "--json"]);
        for tool in ["unpack", "pack"] {
            assert_eq!(
                line("etudes_history", &format!(r#"{{"tool":"{tool}"}}"#)).unwrap(),
                ["history", "--tool", tool, "--json"]
            );
        }
        assert!(line("etudes_history", r#"{"tool":"zip"}"#).is_err());
        assert_eq!(
            line("etudes_stash", r#"{"action":"list","show_origins":true}"#).unwrap(),
            ["stash", "status", "--all", "--show-origins", "--json"]
        );
        assert_eq!(
            line("etudes_stash", r#"{"action":"list","show_origins":false}"#).unwrap(),
            ["stash", "status", "--all", "--json"]
        );
        assert!(line("etudes_stash", r#"{"action":"pop","show_origins":true}"#).is_err());
        assert_eq!(
            line(
                "etudes_stash",
                r#"{"action":"stash","path":"/d","no_gc":true}"#
            )
            .unwrap(),
            ["stash", "/d", "--no-gc", "--json"]
        );
        assert!(line("etudes_stash", r#"{"action":"gc","no_gc":true}"#).is_err());
        assert_eq!(
            line(
                "etudes_sweep",
                r#"{"path":"/x","save_plan":true,"intent":"a into B","proposer":"none"}"#
            )
            .unwrap(),
            [
                "sweep",
                "/x",
                "--plan",
                "--intent",
                "a into B",
                "--proposer",
                "none",
                "--json"
            ]
        );
        // Never a program: only the two names, and only with a saved plan.
        assert!(
            line(
                "etudes_sweep",
                r#"{"path":"/x","save_plan":true,"proposer":"/bin/sh"}"#
            )
            .is_err()
        );
        assert!(line("etudes_sweep", r#"{"path":"/x","proposer":"builtin"}"#).is_err());
        assert_eq!(
            line(
                "etudes_unpack",
                r#"{"archive":"/a.zip","action":"extract","no_journal":true}"#
            )
            .unwrap(),
            ["unpack", "--no-journal", "--json", "--", "/a.zip"]
        );
        assert!(line("etudes_unpack", r#"{"archive":"/a.zip","no_journal":true}"#).is_err());
        assert_eq!(
            line("etudes_pack", r#"{"source":"/s","no_journal":true}"#).unwrap(),
            ["pack", "--no-journal", "--json", "--", "/s"]
        );
    }

    #[test]
    fn stash_reason_ttl_file_and_gc_become_flags() {
        assert_eq!(
            line(
                "etudes_stash",
                r#"{"action":"stash","path":"/d","reason":"screen share","ttl":"7d"}"#
            )
            .unwrap(),
            [
                "stash",
                "/d",
                "--reason",
                "screen share",
                "--ttl",
                "7d",
                "--json"
            ]
        );
        assert_eq!(
            line(
                "etudes_stash",
                r#"{"action":"select","paths":["/a"],"ttl":"1h","reason":"r"}"#
            )
            .unwrap(),
            [
                "stash", "select", "--reason", "r", "--ttl", "1h", "--json", "--", "/a"
            ]
        );
        assert_eq!(
            line(
                "etudes_stash",
                r#"{"action":"pop","id":"1-2-3-ab","file":"notes.txt"}"#
            )
            .unwrap(),
            [
                "stash",
                "pop",
                "--id",
                "1-2-3-ab",
                "--file",
                "notes.txt",
                "--json"
            ]
        );
        assert_eq!(
            line("etudes_stash", r#"{"action":"gc","dry_run":true}"#).unwrap(),
            ["stash", "gc", "--dry-run", "--json"]
        );
        assert_eq!(
            line("etudes_stash", r#"{"action":"gc"}"#).unwrap(),
            ["stash", "gc", "--json"]
        );
        assert!(line("etudes_stash", r#"{"action":"gc","path":"/d"}"#).is_err());
        assert!(line("etudes_stash", r#"{"action":"pop","file":"a"}"#).is_err());
        assert!(
            line(
                "etudes_stash",
                r#"{"action":"pop","id":"1-2-3-ab","file":"a","item":"i"}"#
            )
            .is_err()
        );
        assert!(
            line(
                "etudes_stash",
                r#"{"action":"pop","id":"1-2-3-ab","file":"-a"}"#
            )
            .is_err()
        );
        assert!(line("etudes_stash", r#"{"action":"list","reason":"x"}"#).is_err());
        assert!(
            line(
                "etudes_stash",
                r#"{"action":"stash","path":"/d","ttl":"-1d"}"#
            )
            .is_err()
        );
        assert!(line("etudes_stash", r#"{"action":"gc","dry_run":"yes"}"#).is_err());
    }

    #[test]
    fn unpack_glob_and_only_become_repeated_flags() {
        assert_eq!(
            line(
                "etudes_unpack",
                r#"{"archive":"/a.zip","glob":["**/*.md","docs/*"]}"#
            )
            .unwrap(),
            [
                "unpack", "--list", "--glob", "**/*.md", "--glob", "docs/*", "--json", "--",
                "/a.zip"
            ]
        );
        assert_eq!(
            line(
                "etudes_unpack",
                r#"{"archive":"/a.zip","action":"extract","into":"/o","only":"src"}"#
            )
            .unwrap(),
            [
                "unpack", "--into", "/o", "--only", "src", "--json", "--", "/a.zip"
            ]
        );
        assert!(line("etudes_unpack", r#"{"archive":"/a.zip","only":"src"}"#).is_err());
        assert!(
            line(
                "etudes_unpack",
                r#"{"archive":"/a.zip","action":"extract","glob":"x"}"#
            )
            .is_err()
        );
        assert!(line("etudes_unpack", r#"{"archive":"/a.zip","glob":"-x"}"#).is_err());
    }

    #[test]
    fn pack_arguments_become_flags_after_the_source() {
        assert_eq!(
            line("etudes_pack", r#"{"source":"/s"}"#).unwrap(),
            ["pack", "--json", "--", "/s"]
        );
        assert_eq!(
            line(
                "etudes_pack",
                r#"{"source":"/s","output":"/o.tar","dry_run":true,"no_gitignore":true,"exclude":["*.log","build"]}"#
            )
            .unwrap(),
            [
                "pack", "--output", "/o.tar", "--dry-run", "--no-gitignore", "--exclude", "*.log",
                "--exclude", "build", "--json", "--", "/s"
            ]
        );
        assert!(line("etudes_pack", r#"{"output":"/o.tar"}"#).is_err());
        assert!(line("etudes_pack", r#"{"source":"--yes"}"#).is_err());
        assert!(line("etudes_pack", r#"{"source":"/s","exclude":"-x"}"#).is_err());
        assert!(line("etudes_pack", r#"{"source":"/s","into":"/d"}"#).is_err());
    }

    #[test]
    fn reserved_subcommand_words_in_paths_never_reach_argv_as_subcommands() {
        let words = [
            "undo", "gc", "pop", "help", "version", "contract", "apply", "status", "forget",
            "verify", "lesson", "review", "propose", "select", "restore", "list", "inspect",
        ];
        for word in words {
            let expected = format!("./{word}");
            // etudes_sweep: plan, apply, status, undo
            assert_eq!(
                line("etudes_sweep", &format!(r#"{{"path":"{word}"}}"#)).unwrap(),
                ["sweep", &expected, "--json"]
            );
            assert_eq!(
                line(
                    "etudes_sweep",
                    &format!(r#"{{"action":"apply","path":"{word}","yes":true}}"#)
                )
                .unwrap(),
                ["sweep", "apply", &expected, "--yes", "--json"]
            );
            assert_eq!(
                line(
                    "etudes_sweep",
                    &format!(r#"{{"action":"status","path":"{word}"}}"#)
                )
                .unwrap(),
                ["sweep", "status", &expected, "--json"]
            );
            assert_eq!(
                line(
                    "etudes_sweep",
                    &format!(r#"{{"action":"undo","path":"{word}"}}"#)
                )
                .unwrap(),
                ["sweep", "undo", &expected, "--json"]
            );
            // etudes_stash: stash, select, list, pop
            assert_eq!(
                line(
                    "etudes_stash",
                    &format!(r#"{{"action":"stash","path":"{word}"}}"#)
                )
                .unwrap(),
                ["stash", &expected, "--json"]
            );
            assert_eq!(
                line(
                    "etudes_stash",
                    &format!(r#"{{"action":"select","paths":["{word}"]}}"#)
                )
                .unwrap(),
                ["stash", "select", "--json", "--", &expected]
            );
            assert_eq!(
                line(
                    "etudes_stash",
                    &format!(r#"{{"action":"list","path":"{word}"}}"#)
                )
                .unwrap(),
                ["stash", "status", &expected, "--json"]
            );
            assert_eq!(
                line(
                    "etudes_stash",
                    &format!(r#"{{"action":"pop","path":"{word}"}}"#)
                )
                .unwrap(),
                ["stash", "pop", &expected, "--json"]
            );
            // etudes_unpack: list and extract
            assert_eq!(
                line("etudes_unpack", &format!(r#"{{"archive":"{word}"}}"#)).unwrap(),
                ["unpack", "--list", "--json", "--", &expected]
            );
            assert_eq!(
                line(
                    "etudes_unpack",
                    &format!(r#"{{"archive":"{word}","action":"extract"}}"#)
                )
                .unwrap(),
                ["unpack", "--json", "--", &expected]
            );
            // etudes_pack
            assert_eq!(
                line("etudes_pack", &format!(r#"{{"source":"{word}"}}"#)).unwrap(),
                ["pack", "--json", "--", &expected]
            );
        }
        // Explicit relative, parent, home, and dot paths stay unchanged.
        for kept in [".", "..", "~", "~/desk", "./undo", "../undo", "/undo"] {
            assert_eq!(positional_path(kept), kept);
        }
    }

    #[test]
    fn params_null_is_accepted_where_optional_and_fallback_uses_newest_protocol() {
        let exe = std::path::Path::new("/nonexistent/etudes-test-binary");
        // Optional params: null is accepted on ping and tools/list.
        let ping = jsonv::parse(
            &handle(
                r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":null}"#,
                exe,
            )
            .unwrap(),
        )
        .unwrap();
        assert!(ping.get("error").is_none(), "{ping:?}");
        assert!(ping.get("result").is_some(), "{ping:?}");

        let list = jsonv::parse(
            &handle(
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":null}"#,
                exe,
            )
            .unwrap(),
        )
        .unwrap();
        assert!(list.get("error").is_none(), "{list:?}");
        assert!(
            list.get("result").and_then(|r| r.get("tools")).is_some(),
            "{list:?}"
        );

        // Unknown method with params: null still reports METHOD_NOT_FOUND (-32601).
        let unknown = jsonv::parse(
            &handle(
                r#"{"jsonrpc":"2.0","id":3,"method":"resources/list","params":null}"#,
                exe,
            )
            .unwrap(),
        )
        .unwrap();
        assert!(matches!(
            unknown.get("error").and_then(|e| e.get("code")),
            Some(Value::Num(n)) if n == "-32601"
        ));

        // Required params: null is rejected on initialize and tools/call (-32602).
        for req in [
            r#"{"jsonrpc":"2.0","id":4,"method":"initialize","params":null}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":null}"#,
        ] {
            let reply = jsonv::parse(&handle(req, exe).unwrap()).unwrap();
            assert!(
                matches!(
                    reply.get("error").and_then(|e| e.get("code")),
                    Some(Value::Num(n)) if n == "-32602"
                ),
                "{req} -> {reply:?}"
            );
        }

        // Unknown protocolVersion falls back to newest supported version (2025-06-18).
        let init = jsonv::parse(
            &handle(
                r#"{"jsonrpc":"2.0","id":6,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#,
                exe,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            init.get("result")
                .and_then(|r| r.get("protocolVersion"))
                .and_then(Value::as_str),
            Some("2025-06-18")
        );
    }

    #[test]
    fn an_enum_outside_its_values_is_invalid_params_and_runs_nothing() {
        // A path that cannot run: a call that got past the check would come
        // back as a result ("could not run the tool"), not as an error.
        let exe = std::path::Path::new("/nonexistent/etudes-test-binary");
        let ask = |arguments: &str| {
            handle(
                &format!(
                    r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{{"name":"etudes_sweep","arguments":{arguments}}}}}"#
                ),
                exe,
            )
            .unwrap()
        };
        for bad in [
            r#"{"path":"/x","action":"destroy"}"#,
            r#"{"path":"/x","scheme":"Folders"}"#,
            r#"{"path":"/x","proposer":""}"#,
            r#"{"path":"/x","action":3}"#,
        ] {
            let reply = jsonv::parse(&ask(bad)).unwrap();
            let code = reply
                .get("error")
                .and_then(|e| e.get("code"))
                .cloned()
                .unwrap_or(Value::Null);
            assert!(
                matches!(&code, Value::Num(n) if n == "-32602"),
                "{bad} gave {reply:?}"
            );
            assert!(reply.get("result").is_none(), "{bad} ran the tool");
        }
        for good in [
            r#"{"path":"/x","action":"plan"}"#,
            r#"{"path":"/x","scheme":"tags","map":["a=B"]}"#,
            r#"{"path":"/x","save_plan":true,"proposer":"none"}"#,
        ] {
            let reply = jsonv::parse(&ask(good)).unwrap();
            assert!(reply.get("error").is_none(), "{good} gave {reply:?}");
            assert!(reply.get("result").is_some(), "{good} gave {reply:?}");
        }
    }

    #[test]
    fn the_server_refuses_to_run_as_a_tool_name() {
        for tool in ["sweep", "stash", "unpack", "pack"] {
            let exe = PathBuf::from(format!("/opt/etudes/bin/{tool}"));
            let why = not_a_tool_name(exe).unwrap_err();
            assert!(why.contains("etudes mcp"), "{tool}: {why}");
        }
        for name in ["etudes", "etudes-mcp", "sweeper", "pack.bak"] {
            let exe = PathBuf::from(format!("/opt/etudes/bin/{name}"));
            assert_eq!(not_a_tool_name(exe.clone()), Ok(exe));
        }
    }

    #[test]
    fn the_schema_is_json_the_reader_accepts() {
        let parsed = jsonv::parse(&schema()).unwrap();
        let Value::Arr(tools) = parsed else {
            panic!("not an array")
        };
        assert_eq!(tools.len(), TOOLS.len());
    }
}
