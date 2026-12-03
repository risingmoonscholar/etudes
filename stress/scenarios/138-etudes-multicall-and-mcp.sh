#!/usr/bin/env bash
# The multi-call etudes binary, driven the way an agent drives it.
#
# 1. A symlink named sweep, stash, unpack or pack that points at $ETUDES runs
#    that tool, and `etudes <tool>` runs the very same code: the same refusal
#    exits with the same code and the same words on stderr, and both match the
#    standalone binary. A real plan through both doors names the same groups.
# 2. `etudes history --json` lists real sweep and stash operations, newest
#    first, names no file and changes nothing. `etudes undo` reverses the
#    newest reversible one of either tool, then the next, then says there is
#    nothing left (exit 1).
# 3. A newer record that cannot be read (sealed under another key) is a
#    barrier: `etudes undo` exits 3 with journal_unreadable and touches no
#    file and no record.
# 4. `etudes mcp` answers a scripted stdio JSON-RPC session: initialize,
#    tools/list, tools/call across tools. Every stdout line is one JSON-RPC
#    reply and nothing else; a path shaped like an option and an apply without
#    yes: true are -32602 and move nothing; a tool's exit 1 (nothing_to_do) is
#    isError false; its exit 3 is isError true.
# Everything is synthetic, in a temp dir, and removed on exit.
source "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
exec </dev/null
require python3 "reads the JSON results" || exit 0
require zip "the MCP session lists a zip" || exit 0

W=$(workdir) || exit 1
case "$W" in
  "${TMPDIR:-/tmp}"/*|/private/var/folders/*|/tmp/*|/private/tmp/*) ;;
  *) echo "refusing to use $W" >&2; exit 1 ;;
esac
[ -d "$W" ] || { echo "workdir missing: $W" >&2; exit 1; }
cleanup() {
  case "$W" in
    "${TMPDIR:-/tmp}"/*|/private/var/folders/*|/tmp/*|/private/tmp/*) rm -rf "$W" ;;
  esac
  eval "$_stress_state_cleanup"
}
trap cleanup EXIT
cd "$W" || exit 1
export HOME="$W/home" ETUDE_STATE_DIR="$W/state"
export ETUDE_JOURNAL_KEY="$(python3 -c 'import secrets;print(secrets.token_hex(32))')"
mkdir -p "$HOME" "$ETUDE_STATE_DIR"

# field FILE EXPRESSION: evaluate a Python expression over the parsed JSON `r`.
field() {
  python3 - "$1" "$2" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
print(eval(sys.argv[2], {"r": r}))
PY
}

# desk NAME: a folder of three old screenshots that sweep groups as Images.
desk() {
  mkdir -p "$W/$1"
  for n in 1 2 3; do printf "shot $n of $1" >"$W/$1/shot-$n.png"; done
  set_mtime_relative 864000 "$W/$1"/shot-*.png
}

# --- 1. symlink dispatch and subcommand dispatch are one tool ---------------
mkdir -p "$W/links"
for t in sweep stash unpack pack; do ln -s "$ETUDES" "$W/links/$t"; done
for t in sweep stash unpack pack; do
  case "$t" in sweep) standalone=$SWEEP ;; stash) standalone=$STASH ;;
               unpack) standalone=$UNPACK ;; pack) standalone=$PACK ;; esac
  for bad in --frobnicate "$W/no-such-thing"; do
    "$W/links/$t" "$bad" >"$W/link.out" 2>"$W/link.err"; lc=$?
    "$ETUDES" "$t" "$bad" >"$W/sub.out" 2>"$W/sub.err"; sc=$?
    "$standalone" "$bad" >"$W/alone.out" 2>"$W/alone.err"; ac=$?
    label="$t ${bad##*/}"
    case "$bad" in --*) want=2 ;; *) want=3 ;; esac
    assert_eq "$want $want $want" "$lc $sc $ac" "$label: symlink, subcommand and standalone refuse with exit $want"
    if cmp -s "$W/link.err" "$W/sub.err" && cmp -s "$W/link.err" "$W/alone.err" && [ -s "$W/link.err" ]; then
      pass "$label: the three doors print the same refusal"
    else
      fail "$label: refusals differ: link='$(head -c 120 "$W/link.err")' sub='$(head -c 120 "$W/sub.err")' alone='$(head -c 120 "$W/alone.err")'"
    fi
    assert_no_panic "$label" "$(cat "$W/link.err" "$W/sub.err")"
  done
done
for tool in sweep stash; do
  "$ETUDES" "$tool" contract --json >"$W/move-contract.json"
  assert_eq "True" "$(field "$W/move-contract.json" 'all(w in r["details"]["move_notices"] for w in ("readable", "writable", "executable", "SELinux", "retained"))')" "$tool declares gained permissions, changed contexts and retained copies"
done
desk door
"$W/links/sweep" "$W/door" --json >"$W/door-link.json" 2>"$W/err"; lc=$?
"$ETUDES" sweep "$W/door" --json >"$W/door-sub.json" 2>"$W/err"; sc=$?
assert_eq "0 0" "$lc $sc" "a real plan through the symlink and the subcommand exits 0"
GROUPS_OF='sorted((g["name"], g["count"]) for g in r["details"]["groups"])'
assert_eq "$(field "$W/door-link.json" "$GROUPS_OF")" "$(field "$W/door-sub.json" "$GROUPS_OF")" \
  "the symlink and the subcommand plan the same groups"
assert_eq "[('Images', 3)]" "$(field "$W/door-sub.json" "$GROUPS_OF")" "the plan groups the three screenshots"

# --- 4. an MCP session over stdio --------------------------------------------
# A fresh state folder, so history starts empty and nothing above leaks in.
export ETUDE_STATE_DIR="$W/state-mcp"; mkdir -p "$ETUDE_STATE_DIR"
desk mcpdesk
mkdir -p "$W/empty" "$W/zipsrc"
printf 'zipped' >"$W/zipsrc/inside.txt"
(cd "$W/zipsrc" && zip -q "$W/one.zip" inside.txt)
snapshot_tree "$W/mcpdesk" "$W/mcp-before.txt"
python3 - "$W" >"$W/mcp-in.jsonl" <<'PY'
import json, sys
w = sys.argv[1]
def call(i, name, arguments):
    return {"jsonrpc": "2.0", "id": i, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}}
msgs = [
    {"jsonrpc": "2.0", "id": 1, "method": "initialize",
     "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "stress", "version": "1"}}},
    {"jsonrpc": "2.0", "method": "notifications/initialized"},
    {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
    call(3, "etudes_sweep", {"path": f"{w}/mcpdesk"}),
    call(4, "etudes_sweep", {"path": f"{w}/empty"}),
    call(5, "etudes_pack", {"source": f"{w}/no-such-folder"}),
    call(6, "etudes_unpack", {"archive": "-rf"}),
    call(7, "etudes_sweep", {"path": f"{w}/mcpdesk", "action": "apply"}),
    call(8, "etudes_sweep", {"path": f"{w}/mcpdesk", "action": "apply", "yes": False}),
    call(9, "etudes_unpack", {"archive": f"{w}/one.zip"}),
    call(10, "etudes_history", {}),
    call(11, "etudes_stash", {"action": "list"}),
]
for m in msgs:
    print(json.dumps(m))
PY
"$ETUDES" mcp <"$W/mcp-in.jsonl" >"$W/mcp-out.jsonl" 2>"$W/mcp.err"
assert_eq 0 "$?" "etudes mcp exits 0 when stdin ends"
assert_no_panic "etudes mcp" "$(cat "$W/mcp.err")"
python3 - "$W/mcp-out.jsonl" >"$W/mcp-verdict.txt" <<'PY'
import json, sys
raw = open(sys.argv[1], "rb").read()
lines = raw.split(b"\n")
if lines and lines[-1] == b"":
    lines.pop()
bad, replies = [], {}
for n, line in enumerate(lines, 1):
    try:
        obj = json.loads(line)
    except ValueError:
        bad.append(f"line {n} is not JSON: {line[:60]!r}")
        continue
    if not isinstance(obj, dict) or obj.get("jsonrpc") != "2.0" or "id" not in obj \
            or ("result" in obj) == ("error" in obj):
        bad.append(f"line {n} is not one JSON-RPC reply")
        continue
    replies[obj["id"]] = obj
def text(i):
    return [json.loads(c["text"]) if c["text"].startswith("{") else c["text"]
            for c in replies[i]["result"]["content"]]
def out(key, value):
    print(f"{key}={value}")
out("bad", "; ".join(bad) or "none")
out("ids", sorted(replies))
out("lines", len(lines))
out("server", replies[1]["result"]["serverInfo"]["name"])
out("tools", sorted(t["name"] for t in replies[2]["result"]["tools"]))
out("plan", (replies[3]["result"]["isError"], text(3)[0]["status"],
             [g["name"] for g in text(3)[0]["details"]["groups"]]))
out("nothing", (replies[4]["result"]["isError"], text(4)[0]["status"]))
out("missing", (replies[5]["result"]["isError"], text(5)[0]["reason"]["code"]))
for i in (6, 7, 8):
    out(f"err{i}", replies[i].get("error", {}).get("code"))
out("list", (replies[9]["result"]["isError"], text(9)[0]["status"]))
out("history", (replies[10]["result"]["isError"], text(10)[0]["operations"]))
out("stashlist", (replies[11]["result"]["isError"], text(11)[0]["status"]))
PY
v() { sed -n "s/^$1=//p" "$W/mcp-verdict.txt"; }
assert_eq none "$(v bad)" "every stdout line of etudes mcp is one JSON-RPC reply and nothing else"
assert_eq "[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]" "$(v ids)" "every request got a reply and the notification got none"
assert_eq 11 "$(v lines)" "stdout holds exactly the 11 replies"
assert_eq etudes "$(v server)" "initialize names the etudes server"
assert_eq "['etudes_history', 'etudes_pack', 'etudes_stash', 'etudes_sweep', 'etudes_undo', 'etudes_unpack']" \
  "$(v tools)" "tools/list names every tool"
assert_eq "(False, 'done', ['Images'])" "$(v plan)" "tools/call sweep plan returns the plan, not an error"
assert_eq "(False, 'nothing_to_do')" "$(v nothing)" "a tool's exit 1 (nothing_to_do) is isError false"
assert_eq "(True, 'missing_input')" "$(v missing)" "a tool's exit 3 (missing_input) is isError true"
assert_eq -32602 "$(v err6)" "a path shaped like an option is invalid params (-32602)"
assert_eq -32602 "$(v err7)" "apply without yes is invalid params (-32602)"
assert_eq -32602 "$(v err8)" "apply with yes: false is invalid params (-32602)"
assert_eq "(False, 'done')" "$(v list)" "tools/call unpack lists a zip"
assert_eq "(False, [])" "$(v history)" "tools/call history on an empty state folder lists nothing"
assert_eq "(False, 'nothing_to_do')" "$(v stashlist)" "tools/call stash list with nothing stashed is nothing_to_do, not an error"
snapshot_tree "$W/mcpdesk" "$W/mcp-after.txt"
assert_snapshot_eq "$W/mcp-before.txt" "$W/mcp-after.txt" "the MCP session moved nothing"
[ ! -e "$W/-rf" ] && pass "the option-shaped path created nothing" || fail "the option-shaped path created $W/-rf"

# --- 2. history and undo across real sweep and stash operations -------------
export ETUDE_STATE_DIR="$W/state-history"; mkdir -p "$ETUDE_STATE_DIR"
desk hdesk
mkdir -p "$W/hshare"; printf 'quarterly figures' >"$W/hshare/figures.txt"
snapshot_tree "$W/hdesk" "$W/hdesk-orig.txt"
snapshot_tree "$W/hshare" "$W/hshare-orig.txt"
"$SWEEP" apply "$W/hdesk" --yes >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "sweep apply groups the desk"
"$STASH" "$W/hshare" >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "stash holds the share folder"
[ ! -e "$W/hshare/figures.txt" ] && pass "the stashed file is out of sight" || fail "stash left figures.txt in place"
for d in hdesk hshare "$(basename "$ETUDE_STATE_DIR")"; do snapshot_tree "$W/$d" "$W/h0-$d.txt"; done
"$ETUDES" history --json >"$W/history.json" 2>"$W/history.err"; hc=$?
"$ETUDES" history >"$W/history.txt" 2>>"$W/history.err"; hh=$?
for d in hdesk hshare "$(basename "$ETUDE_STATE_DIR")"; do snapshot_tree "$W/$d" "$W/h1-$d.txt"; done
assert_eq "0 0" "$hc $hh" "etudes history (json and text) exits 0"
for d in hdesk hshare "$(basename "$ETUDE_STATE_DIR")"; do
  assert_snapshot_eq "$W/h0-$d.txt" "$W/h1-$d.txt" "etudes history changes nothing in $d"
done
assert_eq "['stash', 'sweep']" "$(field "$W/history.json" '[o["tool"] for o in r["operations"]]')" \
  "history lists the stash then the sweep, newest first"
assert_eq "[True, True]" "$(field "$W/history.json" '[o["reversible"] for o in r["operations"]]')" \
  "both operations are reversible"
assert_eq "[1, 3]" "$(field "$W/history.json" '[o["moved"] for o in r["operations"]]')" \
  "history counts 1 item stashed and 3 files swept"
leak=$(grep -l -e 'shot-' -e 'figures' -e 'hdesk' -e 'hshare' -e "$W" "$W/history.json" "$W/history.txt" "$W/history.err" 2>/dev/null || true)
assert_eq "" "$leak" "history names no file and no folder"

"$ETUDES" undo --json >"$W/undo1.json" 2>"$W/err"
assert_eq 0 "$?" "the first etudes undo exits 0"
snapshot_tree "$W/hshare" "$W/hshare-now.txt"
assert_snapshot_eq "$W/hshare-orig.txt" "$W/hshare-now.txt" "the first undo reversed the newest operation, the stash"
[ -f "$W/hdesk/Images/shot-1.png" ] && pass "the first undo left the older sweep in place" \
  || fail "the first undo also moved the swept files"
"$ETUDES" undo >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "the second etudes undo exits 0"
snapshot_tree "$W/hdesk" "$W/hdesk-now.txt"
assert_snapshot_eq "$W/hdesk-orig.txt" "$W/hdesk-now.txt" "the second undo reversed the sweep exactly"
"$ETUDES" undo --json >"$W/undo3.json" 2>"$W/err"
assert_eq 1 "$?" "a third etudes undo has nothing to undo (exit 1)"
"$ETUDES" history --json >"$W/history2.json" 2>"$W/err"
assert_eq "[False, False]" "$(field "$W/history2.json" '[o["reversible"] for o in r["operations"]]')" \
  "history then shows neither operation as reversible"

# --- 3. an unreadable newer record blocks undo -------------------------------
export ETUDE_STATE_DIR="$W/state-barrier"; mkdir -p "$ETUDE_STATE_DIR"
desk bdesk
mkdir -p "$W/bshare"; printf 'other key' >"$W/bshare/sealed.txt"
"$SWEEP" apply "$W/bdesk" --yes >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "sweep apply under the harness key"
OTHER_KEY="$(python3 -c 'import secrets;print(secrets.token_hex(32))')"
ETUDE_JOURNAL_KEY="$OTHER_KEY" "$STASH" select "$W/bshare/sealed.txt" >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "stash select under another key writes a newer record"
snapshot_tree "$W/bdesk" "$W/b0-desk.txt"
snapshot_tree "$W/bshare" "$W/b0-share.txt"
snapshot_tree "$ETUDE_STATE_DIR" "$W/b0-state.txt"
"$ETUDES" undo --json >"$W/barrier.json" 2>"$W/barrier.err"; bc=$?
assert_eq 3 "$bc" "etudes undo past an unreadable newer record exits 3"
assert_eq journal_unreadable "$(field "$W/barrier.json" 'r["reason"]')" "the refusal says journal_unreadable"
assert_no_panic "etudes undo barrier" "$(cat "$W/barrier.err")"
snapshot_tree "$W/bdesk" "$W/b1-desk.txt"
snapshot_tree "$W/bshare" "$W/b1-share.txt"
snapshot_tree "$ETUDE_STATE_DIR" "$W/b1-state.txt"
assert_snapshot_eq "$W/b0-desk.txt" "$W/b1-desk.txt" "the older readable sweep was not reversed past the barrier"
assert_snapshot_eq "$W/b0-share.txt" "$W/b1-share.txt" "the unreadable stash was not touched"
assert_snapshot_eq "$W/b0-state.txt" "$W/b1-state.txt" "no record was changed"
"$ETUDES" history --json >"$W/bhistory.json" 2>"$W/err"
assert_eq 3 "$?" "history with an unreadable record exits 3"
assert_eq "1 ['sweep']" "$(field "$W/bhistory.json" 'str(r["unreadable"]["count"]) + " " + str([o["tool"] for o in r["operations"]])')" \
  "history reports the one unreadable record beside the readable sweep"
