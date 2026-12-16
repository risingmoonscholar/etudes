//! `etudes --tool-schema` and `etudes mcp`: typed tool definitions, and a
//! stdio JSON-RPC session that runs the real tools.

mod common;

use common::{Base, KEY_A, etudes, query, text};
use std::io::Write;
use std::process::{Command, Stdio};

fn schema() -> String {
    let out = etudes().arg("--tool-schema").output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    text(&out.stdout)
}

#[test]
fn the_tool_schema_is_typed_and_names_every_tool() {
    let json = schema();
    assert_eq!(
        query(&json, "[t['name'] for t in value]"),
        "['etudes_sweep', 'etudes_stash', 'etudes_unpack', 'etudes_pack', 'etudes_history', 'etudes_undo']"
    );
    assert_eq!(
        query(
            &json,
            "all(t['description'] and t['inputSchema']['type']=='object' and t['inputSchema']['additionalProperties'] is False for t in value)"
        ),
        "True"
    );
    let by_name = "{t['name']: t['inputSchema'] for t in value}";
    assert_eq!(
        query(
            &json,
            &format!("{by_name}['etudes_sweep']['properties']['action']['enum']")
        ),
        "['plan', 'apply', 'status', 'undo']"
    );
    assert_eq!(
        query(
            &json,
            &format!("{by_name}['etudes_sweep']['properties']['scheme']['enum']")
        ),
        "['folders', 'existing', 'tags']"
    );
    assert_eq!(
        query(
            &json,
            &format!("sorted({by_name}['etudes_sweep']['properties'])")
        ),
        "['action', 'depth', 'id', 'intent', 'map', 'no_memory', 'only', 'path', 'plan_id', 'proposer', 'remember', 'save_plan', 'scheme', 'since', 'yes']"
    );
    assert_eq!(
        query(
            &json,
            &format!("{by_name}['etudes_stash']['properties']['action']['enum']")
        ),
        "['stash', 'select', 'list', 'inspect', 'pop', 'gc']"
    );
    assert_eq!(
        query(&json, &format!("{by_name}['etudes_stash']['required']")),
        "['action']"
    );
    assert_eq!(
        query(
            &json,
            &format!("sorted({by_name}['etudes_stash']['properties'])")
        ),
        "['action', 'allow_home', 'dry_run', 'file', 'for_duration', 'id', 'if_due', 'into', 'item', 'latest', 'no_gc', 'path', 'paths', 'reason', 'show_origins', 'ttl']"
    );
    assert_eq!(
        query(
            &json,
            &format!("{by_name}['etudes_stash']['properties']['paths']['type']")
        ),
        "array"
    );
    assert_eq!(
        query(
            &json,
            &format!(
                "({by_name}['etudes_unpack']['required'], {by_name}['etudes_unpack']['properties']['action']['enum'])"
            )
        ),
        "(['archive'], ['list', 'extract'])"
    );
    assert_eq!(
        query(
            &json,
            &format!("sorted({by_name}['etudes_unpack']['properties'])")
        ),
        "['action', 'archive', 'glob', 'into', 'max_size', 'no_journal', 'only']"
    );
    assert_eq!(
        query(
            &json,
            &format!(
                "[{by_name}['etudes_stash']['properties'][k]['type'] for k in ('reason', 'ttl', 'file', 'dry_run')]"
            )
        ),
        "['string', 'string', 'string', 'boolean']"
    );
    assert_eq!(
        query(
            &json,
            &format!(
                "({by_name}['etudes_history']['properties']['limit']['type'], {by_name}['etudes_history']['properties']['tool']['enum'])"
            )
        ),
        "('integer', ['sweep', 'stash', 'unpack', 'pack'])"
    );
    assert_eq!(
        query(
            &json,
            &format!("list({by_name}['etudes_undo']['properties'])")
        ),
        "['id']"
    );
    // Both spellings print the same thing.
    let spelled = etudes().arg("tool-schema").output().unwrap();
    assert_eq!(text(&spelled.stdout), json);
}

/// Send `lines` to one `etudes mcp`, close stdin, and return its stdout.
fn session(base: &Base, lines: &[String]) -> (String, String, Option<i32>) {
    let mut child = base
        .command(Some(KEY_A))
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for line in lines {
            writeln!(stdin, "{line}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    (text(&out.stdout), text(&out.stderr), out.status.code())
}

fn call(id: u32, tool: &str, arguments: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}}}}}"#
    )
}

fn path_json(p: &std::path::Path) -> String {
    format!("\"{}\"", p.to_str().unwrap())
}

#[test]
fn an_mcp_session_lists_and_runs_the_tools() {
    let base = Base::new("mcp-session");
    let folder = base.sweepable("desk");
    let item = base.stashable("share");
    let archive_dir = base.dir.join("pack");
    std::fs::create_dir_all(archive_dir.join("inner")).unwrap();
    std::fs::write(archive_dir.join("inner/readme.txt"), "hello").unwrap();
    let archive = base.dir.join("pack.tar");
    let tar = Command::new("tar")
        .arg("-cf")
        .arg(&archive)
        .arg("-C")
        .arg(&archive_dir)
        .arg("inner")
        .status()
        .unwrap();
    assert!(tar.success());

    let lines = vec![
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#.to_string(),
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":"ping-1","method":"ping"}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#.to_string(),
        call(3, "etudes_sweep", &format!(r#"{{"path":{},"since":"0"}}"#, path_json(&folder))),
        call(4, "etudes_stash", &format!(r#"{{"action":"select","paths":[{}]}}"#, path_json(&item))),
        call(5, "etudes_history", r#"{"limit":5}"#),
        call(6, "etudes_undo", "{}"),
        call(7, "etudes_unpack", &format!(r#"{{"archive":{}}}"#, path_json(&archive))),
        // Errors.
        r#"{"jsonrpc":"2.0","id":8,"method":"resources/list"}"#.to_string(),
        call(9, "etudes_polish", "{}"),
        call(10, "etudes_sweep", r#"{"path":"--yes"}"#),
        call(11, "etudes_history", r#"{"limit":"five"}"#),
        call(12, "etudes_sweep", &format!(r#"{{"path":{},"action":"apply"}}"#, path_json(&folder))),
        "{not json".to_string(),
        r#"{"jsonrpc":"1.0","id":13,"method":"ping"}"#.to_string(),
        r#"[{"jsonrpc":"2.0","id":14,"method":"ping"}]"#.to_string(),
        // A notification for an unknown method gets no answer at all.
        r#"{"jsonrpc":"2.0","method":"notifications/whatever"}"#.to_string(),
        call(15, "etudes_stash", r#"{"action":"inspect"}"#),
        // Exit 1 (nothing_to_do) is a normal result, not an MCP tool error.
        call(16, "etudes_undo", "{}"),
        // Exit 3 (missing_input) is a real tool failure: isError is True.
        call(
            17,
            "etudes_sweep",
            &format!(r#"{{"path":{}}}"#, path_json(&base.dir.join("no-such-folder"))),
        ),
    ];
    let (stdout, stderr, code) = session(&base, &lines);
    assert_eq!(code, Some(0), "the server exits cleanly at EOF: {stderr}");
    let responses: Vec<&str> = stdout.lines().collect();
    // 21 lines in; two notifications get no answer.
    assert_eq!(responses.len(), 19, "{stdout}");
    let all = format!("[{}]", responses.join(","));
    let by_id = |id: &str, expr: &str| {
        query(
            &all,
            &format!("[r for r in value if r.get('id') == {id}][0]{expr}"),
        )
    };

    assert_eq!(by_id("1", "['result']['protocolVersion']"), "2025-06-18");
    assert_eq!(by_id("1", "['result']['capabilities']"), "{'tools': {}}");
    assert_eq!(by_id("1", "['result']['serverInfo']['name']"), "etudes");
    assert_eq!(by_id("'ping-1'", "['result']"), "{}");

    // tools/list is exactly --tool-schema.
    let listed = by_id("2", "['result']['tools']");
    assert_eq!(listed, query(&schema(), "value"));

    // sweep plan moved nothing, and reported its plan.
    assert_eq!(by_id("3", "['result']['isError']"), "False");
    let plan = by_id("3", "['result']['content'][0]['text']");
    assert_eq!(query(&plan, "value['scope']['operation']"), "scan");
    assert!(
        folder.join("secretname_1.pdf").exists(),
        "a plan moved a file"
    );

    // stash select moved the one item (history below sees it; undo after
    // that brings it back, and the session has run to the end by now).
    assert_eq!(by_id("4", "['result']['isError']"), "False");
    let select = by_id("4", "['result']['content'][0]['text']");
    assert_eq!(query(&select, "value['status']"), "done");

    // history sees the stash.
    let history = by_id("5", "['result']['content'][0]['text']");
    assert_eq!(
        query(
            &history,
            "[(o['tool'], o['reversible']) for o in value['operations']]"
        ),
        "[('stash', True)]"
    );

    // undo brought it back.
    assert_eq!(by_id("6", "['result']['isError']"), "False");
    assert!(item.exists(), "undo did not restore the stash");

    // unpack listed and extracted nothing.
    assert_eq!(by_id("7", "['result']['isError']"), "False");
    let listing = by_id("7", "['result']['content'][0]['text']");
    assert_eq!(query(&listing, "value['scope']['operation']"), "list");
    assert!(!base.dir.join("pack").join("pack").exists());

    assert_eq!(by_id("8", "['error']['code']"), "-32601");
    assert_eq!(by_id("9", "['error']['code']"), "-32602");
    assert!(by_id("9", "['error']['message']").contains("unknown tool"));
    assert_eq!(by_id("10", "['error']['code']"), "-32602");
    assert_eq!(by_id("11", "['error']['code']"), "-32602");
    assert_eq!(by_id("12", "['error']['code']"), "-32602");
    assert!(
        folder.join("secretname_1.pdf").exists(),
        "apply ran without yes"
    );
    assert_eq!(by_id("13", "['error']['code']"), "-32600");
    assert_eq!(by_id("15", "['error']['code']"), "-32602");
    // Exit 1 (nothing_to_do) is not an MCP tool error; exit 3 (missing_input) is.
    assert_eq!(by_id("16", "['result']['isError']"), "False");
    assert_eq!(by_id("17", "['result']['isError']"), "True");
    assert_eq!(
        query(
            &all,
            "sorted(r['error']['code'] for r in value if r.get('id') is None)"
        ),
        "[-32700, -32600]"
    );
    // Nothing but JSON-RPC on stdout.
    assert_eq!(
        query(&all, "all(r['jsonrpc'] == '2.0' for r in value)"),
        "True"
    );
}

#[test]
fn an_unknown_protocol_version_gets_the_fallback_and_eof_ends_the_session() {
    let base = Base::new("mcp-version");
    let (stdout, _, code) = session(
        &base,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":2,"method":"ping","params":null}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/list","params":null}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":4,"method":"initialize","params":null}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":null}"#.to_string(),
        ],
    );
    assert_eq!(code, Some(0));
    let all = format!("[{}]", stdout.lines().collect::<Vec<_>>().join(","));
    let by_id = |id: u32, expr: &str| {
        query(
            &all,
            &format!("[r for r in value if r.get('id') == {id}][0]{expr}"),
        )
    };
    assert_eq!(by_id(1, "['result']['protocolVersion']"), "2025-06-18");
    assert_eq!(by_id(2, "['result']"), "{}");
    assert_eq!(
        query(
            &all,
            "len([r for r in value if r.get('id') == 3][0]['result']['tools']) > 0"
        ),
        "True"
    );
    assert_eq!(by_id(4, "['error']['code']"), "-32602");
    assert_eq!(by_id(5, "['error']['code']"), "-32602");
    let (stdout, _, code) = session(&base, &[]);
    assert_eq!(code, Some(0));
    assert!(stdout.is_empty());
}

#[test]
fn an_mcp_session_runs_reason_ttl_file_restore_gc_and_selective_unpack() {
    let base = Base::new("mcp-p3p4");
    let folder = base.dir.join("held");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("keep.txt"), "keep me").unwrap();
    std::fs::write(folder.join("drop.txt"), "drop me").unwrap();
    let archive_dir = base.dir.join("pack");
    std::fs::create_dir_all(archive_dir.join("inner/docs")).unwrap();
    std::fs::write(archive_dir.join("inner/docs/a.md"), "a").unwrap();
    std::fs::write(archive_dir.join("inner/code.rs"), "fn main() {}").unwrap();
    let archive = base.dir.join("pack.tar");
    assert!(
        Command::new("tar")
            .arg("-cf")
            .arg(&archive)
            .arg("-C")
            .arg(&archive_dir)
            .arg("inner")
            .status()
            .unwrap()
            .success()
    );
    let out = base.dir.join("out");

    // First session: stash with a reason and an already-passed ttl, then list.
    let (stdout, stderr, _) = session(
        &base,
        &[
            call(
                1,
                "etudes_stash",
                &format!(
                    r#"{{"action":"stash","path":{},"reason":"demo","ttl":"0m"}}"#,
                    path_json(&folder)
                ),
            ),
            call(2, "etudes_stash", r#"{"action":"list"}"#),
        ],
    );
    let all = format!("[{}]", stdout.lines().collect::<Vec<_>>().join(","));
    let text_of = |id: u32| {
        query(
            &all,
            &format!(
                "[r for r in value if r.get('id') == {id}][0]['result']['content'][0]['text']"
            ),
        )
    };
    let stashed = text_of(1);
    assert_eq!(
        query(&stashed, "value['details']['reason']"),
        "demo",
        "{stderr}"
    );
    let id = query(&stashed, "value['details']['stash_id']");
    let listed = text_of(2);
    assert_eq!(
        query(
            &listed,
            "[(r['reason'], r['bytes'], r['expired']) for r in value['details']['stashes']]"
        ),
        "[('demo', 14, True)]"
    );

    // Second session: restore one file by name, dry-run gc, gc, then unpack.
    let (stdout, stderr, _) = session(
        &base,
        &[
            call(
                3,
                "etudes_stash",
                &format!(r#"{{"action":"pop","id":"{id}","file":"keep.txt"}}"#),
            ),
            call(4, "etudes_stash", r#"{"action":"gc","dry_run":true}"#),
            call(5, "etudes_stash", r#"{"action":"gc"}"#),
            call(6, "etudes_stash", r#"{"action":"gc"}"#),
            call(
                7,
                "etudes_unpack",
                &format!(r#"{{"archive":{},"glob":"**/*.md"}}"#, path_json(&archive)),
            ),
            call(
                8,
                "etudes_unpack",
                &format!(
                    r#"{{"archive":{},"action":"extract","into":{},"only":["inner/docs"]}}"#,
                    path_json(&archive),
                    path_json(&out)
                ),
            ),
        ],
    );
    let all = format!("[{}]", stdout.lines().collect::<Vec<_>>().join(","));
    let result = |id: u32, expr: &str| {
        query(
            &all,
            &format!("[r for r in value if r.get('id') == {id}][0]['result']{expr}"),
        )
    };
    assert_eq!(result(3, "['isError']"), "False", "{stderr}");
    assert_eq!(
        std::fs::read_to_string(folder.join("keep.txt")).unwrap(),
        "keep me"
    );
    assert!(!folder.join("drop.txt").exists());
    let dry = result(4, "['content'][0]['text']");
    assert_eq!(
        query(
            &dry,
            "(value['details']['dry_run'], value['details']['purged_items'], value['details']['freed_bytes'])"
        ),
        "(True, 1, 7)"
    );
    let purged = result(5, "['content'][0]['text']");
    assert_eq!(
        query(
            &purged,
            "(value['status'], value['details']['purged_batches'], value['details']['purged_items'])"
        ),
        "('done', 1, 1)"
    );
    // Nothing left to purge is nothing_to_do, not an MCP error.
    assert_eq!(result(6, "['isError']"), "False");
    let again = result(6, "['content'][0]['text']");
    assert_eq!(query(&again, "value['status']"), "nothing_to_do");
    assert_eq!(common::files_in(&folder), ["keep.txt"]);

    let listing = result(7, "['content'][0]['text']");
    assert_eq!(
        query(&listing, "value['details']['paths']"),
        "['inner/docs/a.md']"
    );
    assert_eq!(result(8, "['isError']"), "False");
    assert!(out.join("docs/a.md").exists());
    assert!(!out.join("code.rs").exists());
}

#[test]
fn an_mcp_session_saves_a_plan_and_applies_it_by_id_with_remember() {
    let base = Base::new("mcp-plan-id");
    let folder = base.sweepable("desk");
    std::fs::create_dir(folder.join("Reading")).unwrap();
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#.to_string();

    // Plan, saved, with an intent that is recorded and not acted on: the
    // caller's own proposal follows.
    let (stdout, stderr, code) = session(
        &base,
        &[
            init.clone(),
            call(
                2,
                "etudes_sweep",
                &format!(
                    r#"{{"path":{},"since":"0","save_plan":true,"intent":"papers into Reading","proposer":"none"}}"#,
                    path_json(&folder)
                ),
            ),
            call(
                3,
                "etudes_sweep",
                r#"{"action":"apply","plan_id":"p-xyz","yes":true}"#,
            ),
            call(
                4,
                "etudes_sweep",
                &format!(
                    r#"{{"action":"apply","path":{},"remember":true,"yes":true}}"#,
                    path_json(&folder)
                ),
            ),
            call(
                5,
                "etudes_sweep",
                r#"{"action":"apply","plan_id":"p-0123456789abcdef","no_memory":true,"yes":true}"#,
            ),
        ],
    );
    assert_eq!(code, Some(0), "{stderr}");
    let all = format!("[{}]", stdout.lines().collect::<Vec<_>>().join(","));
    let by_id = |id: &str, expr: &str| {
        query(
            &all,
            &format!("[r for r in value if r.get('id') == {id}][0]{expr}"),
        )
    };
    assert_eq!(by_id("2", "['result']['isError']"), "False");
    let plan = by_id("2", "['result']['content'][0]['text']");
    assert_eq!(query(&plan, "value['scope']['operation']"), "save_plan");
    assert_eq!(
        query(&plan, "value['details']['intent']"),
        "papers into Reading"
    );
    let plan_id = query(&plan, "value['details']['plan_id']");
    let digest = query(&plan, "value['details']['plan_digest']");
    assert!(
        plan_id.starts_with("p-") && plan_id.len() == 18,
        "{plan_id}"
    );
    assert!(
        folder.join("secretname_1.pdf").exists(),
        "a plan moved a file"
    );
    for bad in ["3", "4", "5"] {
        assert_eq!(by_id(bad, "['error']['code']"), "-32602", "{bad}: {all}");
    }

    // A caller's proposal over the saved plan: every PDF into Reading.
    let items = query(
        &plan,
        "','.join('{\"item\":\"%s\",\"folder\":\"Reading\",\"mode\":\"require_existing\"}' % i['id'] for i in value['details']['items'])",
    );
    let proposal = base.dir.join("proposal.json");
    std::fs::write(
        &proposal,
        format!(
            r#"{{"schema_version":1,"plan_digest":"{digest}","rest":"leave","decisions":[{items}]}}"#
        ),
    )
    .unwrap();
    let proposed = base.run(
        Some(KEY_A),
        &[
            "sweep",
            "propose",
            "--plan-id",
            &plan_id,
            "--proposal",
            proposal.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(
        proposed.status.code(),
        Some(0),
        "{}",
        text(&proposed.stderr)
    );
    let proposed_id = query(&text(&proposed.stdout), "value['details']['plan_id']");

    // Apply exactly that plan, and remember how it differed.
    let (stdout, stderr, code) = session(
        &base,
        &[
            init,
            call(
                2,
                "etudes_sweep",
                &format!(
                    r#"{{"action":"apply","plan_id":"{proposed_id}","yes":true,"remember":true}}"#
                ),
            ),
        ],
    );
    assert_eq!(code, Some(0), "{stderr}");
    let all = format!("[{}]", stdout.lines().collect::<Vec<_>>().join(","));
    let applied = query(
        &all,
        "[r for r in value if r.get('id') == 2][0]['result']['content'][0]['text']",
    );
    assert_eq!(query(&applied, "value['status']"), "done", "{applied}");
    assert_eq!(
        query(&applied, "value['scope']['operation']"),
        "apply_saved_plan"
    );
    assert_eq!(
        query(&applied, "value['recovery']['mode']"),
        "conditional_journal_restore"
    );
    assert_eq!(
        query(&applied, "value['recovery']['conditions']"),
        "['readable_journal_and_same_key', 'unchanged_items_and_vacant_original_paths', 'journal_not_expired_and_progress_writable']"
    );
    assert_eq!(query(&applied, "value['details']['moved']"), "3");
    assert_eq!(
        query(&applied, "value['details']['preferences_saved']['state']"),
        "saved"
    );
    for i in 1..=3 {
        assert!(folder.join(format!("Reading/secretname_{i}.pdf")).is_file());
    }
    let saved = std::fs::read_to_string(base.state().join("sweep-preferences.toml")).unwrap();
    assert!(
        saved.contains("extension = \"pdf\"\naction = \"move\"\nfolder = \"Reading\""),
        "{saved}"
    );
}

#[test]
fn etudes_pack_packs_dry_runs_and_refuses_secrets_over_mcp() {
    let base = Base::new("mcp-pack");
    let source = base.dir.join("project");
    std::fs::create_dir_all(source.join("src")).unwrap();
    std::fs::write(source.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(source.join("debug.log"), "noise").unwrap();
    std::fs::write(source.join(".gitignore"), "*.log\n").unwrap();
    let leaky = base.dir.join("leaky");
    std::fs::create_dir_all(&leaky).unwrap();
    std::fs::write(leaky.join(".env"), "TOKEN=x\n").unwrap();
    let archive = base.dir.join("project.tar.gz");
    let refused = base.dir.join("leaky.tar.gz");

    let schema = schema();
    assert_eq!(
        query(
            &schema,
            "sorted([t for t in value if t['name']=='etudes_pack'][0]['inputSchema']['properties'])"
        ),
        "['dry_run', 'exclude', 'no_gitignore', 'no_journal', 'output', 'source']"
    );
    assert_eq!(
        query(
            &schema,
            "[t for t in value if t['name']=='etudes_pack'][0]['inputSchema']['required']"
        ),
        "['source']"
    );

    let (stdout, stderr, code) = session(
        &base,
        &[
            call(
                1,
                "etudes_pack",
                &format!(
                    r#"{{"source":{},"output":{},"dry_run":true}}"#,
                    path_json(&source),
                    path_json(&archive)
                ),
            ),
            call(
                2,
                "etudes_pack",
                &format!(
                    r#"{{"source":{},"output":{}}}"#,
                    path_json(&source),
                    path_json(&archive)
                ),
            ),
            call(
                3,
                "etudes_pack",
                &format!(
                    r#"{{"source":{},"output":{}}}"#,
                    path_json(&leaky),
                    path_json(&refused)
                ),
            ),
            call(
                4,
                "etudes_pack",
                &format!(
                    r#"{{"source":{},"output":{},"exclude":".env","no_gitignore":true}}"#,
                    path_json(&leaky),
                    path_json(&refused)
                ),
            ),
            call(5, "etudes_pack", r#"{"source":"--yes"}"#),
        ],
    );
    assert_eq!(code, Some(0), "{stderr}");
    let all = format!("[{}]", stdout.lines().collect::<Vec<_>>().join(","));
    let result = |id: u32, expr: &str| {
        query(
            &all,
            &format!("[r for r in value if r.get('id') == {id}][0]{expr}"),
        )
    };
    let text = |id: u32| result(id, "['result']['content'][0]['text']");

    assert_eq!(result(1, "['result']['isError']"), "False", "{stderr}");
    assert_eq!(
        query(
            &text(1),
            "(value['scope']['operation'], value['details']['dry_run'], [f['path'] for f in value['details']['files']], value['details']['skipped_ignored'])"
        ),
        "('dry_run', True, ['.gitignore', 'src/main.rs'], 1)"
    );

    assert_eq!(result(2, "['result']['isError']"), "False", "{stderr}");
    let packed = text(2);
    assert_eq!(query(&packed, "value['status']"), "done");
    let bytes = std::fs::read(&archive).unwrap();
    assert_eq!(
        query(&packed, "value['details']['sha256']"),
        query(
            &format!("\"{}\"", archive.display()),
            "__import__('hashlib').sha256(open(value,'rb').read()).hexdigest()"
        )
    );
    assert_eq!(
        query(&packed, "value['details']['bytes']"),
        bytes.len().to_string()
    );

    assert_eq!(result(3, "['result']['isError']"), "True");
    assert_eq!(
        query(
            &text(3),
            "(value['status'], value['reason']['code'], value['details']['secrets'][0]['path'])"
        ),
        "('refused', 'secrets_found', '.env')"
    );
    assert!(!refused.exists(), "a refused pack wrote an archive");

    // With the secret excluded, the folder has nothing else to pack.
    assert_eq!(result(4, "['result']['isError']"), "False");
    assert_eq!(query(&text(4), "value['status']"), "nothing_to_do");
    assert!(!refused.exists());

    assert_eq!(result(5, "['error']['code']"), "-32602");
}

#[test]
fn reserved_words_in_mcp_paths_target_local_entries_and_never_run_subcommands() {
    let base = Base::new("mcp-reserved-words");
    // Apply one real sweep first so an injected `sweep undo` would actually
    // move files back if subcommand injection occurred.
    let prior = base.sweepable("prior");
    let applied = base.run(
        Some(KEY_A),
        &[
            "sweep",
            "apply",
            prior.to_str().unwrap(),
            "--since",
            "0",
            "--yes",
            "--json",
        ],
    );
    assert_eq!(applied.status.code(), Some(0), "{}", text(&applied.stderr));
    assert!(prior.join("Documents/secretname_1.pdf").is_file());

    let work = base.dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let words = ["undo", "gc", "pop", "help", "version", "contract"];
    for word in words {
        let dir = work.join(word);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 1..=3 {
            std::fs::write(dir.join(format!("note_{i}.pdf")), format!("data {i}")).unwrap();
        }
    }

    // Also create a real stash with an expired TTL so an injected `stash gc`
    // or `stash pop` would mutate state if subcommand injection occurred.
    let expired_dir = base.dir.join("expired_target");
    std::fs::create_dir_all(&expired_dir).unwrap();
    std::fs::write(expired_dir.join("keep.txt"), "still held").unwrap();
    let stashed = base.run(
        Some(KEY_A),
        &[
            "stash",
            expired_dir.to_str().unwrap(),
            "--ttl",
            "0m",
            "--no-gc",
            "--json",
        ],
    );
    assert_eq!(stashed.status.code(), Some(0), "{}", text(&stashed.stderr));

    // Run MCP with current_dir set to `work`.
    let mut lines = Vec::new();
    let mut next_id = 1_u32;
    let mut sweep_ids = Vec::new();
    let mut pack_ids = Vec::new();
    let mut unpack_ids = Vec::new();
    let mut stash_ids = Vec::new();
    for word in words {
        sweep_ids.push((word, next_id));
        lines.push(call(
            next_id,
            "etudes_sweep",
            &format!(r#"{{"action":"plan","path":"{word}","since":"0"}}"#),
        ));
        next_id += 1;

        pack_ids.push((word, next_id));
        lines.push(call(
            next_id,
            "etudes_pack",
            &format!(r#"{{"source":"{word}","dry_run":true}}"#),
        ));
        next_id += 1;

        // `word` is a directory, not an archive, so unpack must report
        // missing_input ("not a file"), never run help/version/contract!
        unpack_ids.push((word, next_id));
        lines.push(call(
            next_id,
            "etudes_unpack",
            &format!(r#"{{"archive":"{word}"}}"#),
        ));
        next_id += 1;

        // Stash list on `word` checks that folder, never runs gc/pop/help/version/contract.
        stash_ids.push((word, next_id));
        lines.push(call(
            next_id,
            "etudes_stash",
            &format!(r#"{{"action":"list","path":"{word}"}}"#),
        ));
        next_id += 1;
    }
    // Also test stash action=stash on a reserved word folder ("gc"), with no_gc=true,
    // verifying it stashes ./gc rather than running `stash gc`!
    let stash_gc_id = next_id;
    lines.push(call(
        stash_gc_id,
        "etudes_stash",
        r#"{"action":"stash","path":"gc","no_gc":true}"#,
    ));

    let mut child = base
        .command(Some(KEY_A))
        .current_dir(&work)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for line in &lines {
            writeln!(stdin, "{line}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    let all = format!("[{}]", stdout.lines().collect::<Vec<_>>().join(","));
    let envelope = |id: u32| {
        query(
            &all,
            &format!(
                "[r for r in value if r.get('id') == {id}][0]['result']['content'][0]['text']"
            ),
        )
    };

    // Every `etudes_sweep plan path=<word>` planned ./<word> and moved nothing.
    for (word, id) in sweep_ids {
        let env = envelope(id);
        assert_eq!(
            query(&env, "(value['status'], value['scope']['operation'])"),
            "('done', 'scan')",
            "sweep plan {word}: {env}"
        );
        assert!(
            work.join(word).join("note_1.pdf").is_file() || word == "gc",
            "sweep plan {word} moved a file"
        );
    }
    // Prior sweep was NOT undone!
    assert!(
        prior.join("Documents/secretname_1.pdf").is_file(),
        "etudes_sweep plan path=undo must not undo the prior sweep"
    );
    // ./undo itself still has all 3 PDFs unmoved!
    for i in 1..=3 {
        assert!(
            work.join("undo").join(format!("note_{i}.pdf")).is_file(),
            "etudes_sweep plan path=undo moved ./undo/note_{i}.pdf"
        );
    }

    // Every `etudes_pack source=<word> dry_run=true` ran dry_run on ./<word>.
    for (word, id) in pack_ids {
        let env = envelope(id);
        assert_eq!(
            query(
                &env,
                "(value['status'], value['scope']['operation'], value['details']['dry_run'])"
            ),
            "('done', 'dry_run', True)",
            "pack {word}: {env}"
        );
    }

    // Every `etudes_unpack archive=<word>` saw the directory ./<word> as missing_input,
    // never executed contract/help/version.
    for (word, id) in unpack_ids {
        let env = envelope(id);
        assert_eq!(
            query(
                &env,
                "(value['scope']['operation'], value['reason']['code'])"
            ),
            "('list', 'missing_input')",
            "unpack {word}: {env}"
        );
    }

    // Every `etudes_stash list path=<word>` checked ./<word> (nothing stashed there).
    for (word, id) in stash_ids {
        let env = envelope(id);
        assert_eq!(
            query(&env, "(value['status'], value['scope']['operation'])"),
            "('nothing_to_do', 'status')",
            "stash list {word}: {env}"
        );
    }

    // `etudes_stash stash path="gc"` stashed ./gc instead of running `stash gc`,
    // and the previously stashed expired batch was NOT purged!
    let stash_gc_env = envelope(stash_gc_id);
    assert_eq!(
        query(
            &stash_gc_env,
            "(value['status'], value['scope']['operation'])"
        ),
        "('done', 'stash')",
        "stash path=gc: {stash_gc_env}"
    );
    assert!(!work.join("gc/note_1.pdf").exists());
    // Verify the earlier expired stash was untouched (not purged by an injected gc).
    let list_all = base.run(Some(KEY_A), &["stash", "status", "--all", "--json"]);
    let count = query(&text(&list_all.stdout), "len(value['details']['stashes'])");
    assert_eq!(count, "2", "both stashes must still exist (gc did not run)");
}
