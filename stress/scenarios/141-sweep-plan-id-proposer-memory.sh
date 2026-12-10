#!/usr/bin/env bash
# sweep's saved plan ids, --intent, the --proposer hook and saved preferences,
# end to end through the release binary.
#
# 1. `sweep DIR --plan --json` saves a plan and returns details.plan_id. A
#    planned file then changes, and `sweep apply --plan-id ID --yes` refuses
#    with plan_stale (exit 2) and moves nothing.
# 2. A fresh plan applies with the shorthand `sweep --apply ID --yes`, and
#    `sweep undo` puts every file back exactly.
# 3. `--intent` with a friendly `--proposer` that routes the reports into a
#    new folder (mode allow_create) saves a checked plan that records the
#    intent and moves nothing; the proposer's request never names a held file.
#    Applying it creates the folder, and `sweep undo` removes it again.
# 4. A hostile proposer that guesses an id past the list (the held tax return
#    has none), climbs out of the folder, or aims at a hidden folder is
#    refused (exit 2): nothing moves and no plan is cached.
# 5. `apply --plan-id --remember` saves how a proposed plan differed from
#    sweep's grouping in sweep-preferences.toml. The next scan routes by it;
#    a saved rule naming the held tax return still cannot move it; and
#    `--no-memory` plans as if no preferences were saved.
# Everything is synthetic, in a temp dir, and removed on exit.
source "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
exec </dev/null
require python3 "reads the JSON results" || exit 0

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

T="$W/desk"
mkdir -p "$T/Reading"
for i in 1 2 3; do printf "synthetic report $i" >"$T/report-$i.pdf"; done
printf 'synthetic tax' >"$T/tax return 2024.pdf"
printf 'synthetic notes' >"$T/notes.xyz"
T=$(cd "$T" && pwd -P)
age() { set_mtime_relative 864000 "$T"/*.pdf "$T"/*.xyz; }
age
PLANS="$ETUDE_STATE_DIR/plans"
plans_now() { find "$PLANS" -type f 2>/dev/null | sort; }

# save_plan OUT [ARGS...]: sweep DIR --plan --json ARGS; prints the plan id.
save_plan() {
  local out=$1; shift
  "$SWEEP" "$T" --plan --json "$@" >"$out" 2>"$W/save.err"
}

# proposer NAME DECISIONS EXIT: a proposer that records its request and
# answers with DECISIONS, cited against the request's plan digest.
mkdir -p "$W/bin"
proposer() {
  cat >"$W/bin/$1" <<SH
#!/bin/sh
request=\$(cat)
printf '%s' "\$request" > '$W/bin/$1.request'
digest=\$(printf '%s' "\$request" | sed -n 's/.*"plan_digest":"\\([0-9a-f]*\\)".*/\\1/p')
printf '{"schema_version":1,"plan_digest":"%s","rest":"leave","decisions":[%s]}' "\$digest" '$2'
exit $3
SH
  chmod 700 "$W/bin/$1"
}

# --- 1. a changed file makes a saved plan stale ------------------------------
save_plan "$W/p1.json"
assert_eq 0 "$?" "sweep DIR --plan --json saves a plan"
ID1=$(field "$W/p1.json" 'r["details"]["plan_id"]')
case "$ID1" in p-????????????????) pass "the plan id is p- and 16 hex digits" ;; *) fail "odd plan id '$ID1'" ;; esac
printf 'changed after planning' >"$T/report-2.pdf"
age
snapshot_tree "$T" "$W/orig.txt"
"$SWEEP" apply --plan-id "$ID1" --yes --json >"$W/stale.json" 2>"$W/stale.err"; code=$?
assert_eq 2 "$code" "apply --plan-id over a changed file refuses (exit 2)"
assert_eq plan_stale "$(field "$W/stale.json" 'r["reason"]["code"]')" "the refusal is plan_stale"
assert_no_panic "stale apply" "$(cat "$W/stale.err")"
snapshot_tree "$T" "$W/after-stale.txt"
assert_snapshot_eq "$W/orig.txt" "$W/after-stale.txt" "the stale plan moved nothing"

# --- 2. a fresh plan, the --apply shorthand, and undo -------------------------
save_plan "$W/p2.json"
assert_eq 0 "$?" "a fresh plan is saved"
ID2=$(field "$W/p2.json" 'r["details"]["plan_id"]')
[ "$ID2" != "$ID1" ] && pass "the fresh plan has a new id" || fail "the fresh plan reused the stale id"
"$SWEEP" --apply "$ID2" --yes --json >"$W/apply2.json" 2>"$W/err"
assert_eq 0 "$?" "sweep --apply ID --yes exits 0"
assert_eq "apply_saved_plan" "$(field "$W/apply2.json" 'r["scope"]["operation"]')" "the apply ran the saved plan"
n=$(ls "$T/Documents" 2>/dev/null | wc -l | tr -d ' ')
assert_eq 3 "$n" "the three reports moved into Documents"
[ -f "$T/tax return 2024.pdf" ] && pass "the tax return stayed where it was" || fail "the tax return moved"
"$SWEEP" undo "$T" >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "sweep undo exits 0"
snapshot_tree "$T" "$W/after-undo2.txt"
assert_snapshot_eq "$W/orig.txt" "$W/after-undo2.txt" "undo put every file back exactly"

# --- 3. --intent and a friendly proposer that creates a folder ---------------
DECIDE='{"item":"i-000000","folder":"Quarterly","mode":"allow_create"},{"item":"i-000001","folder":"Quarterly","mode":"allow_create"},{"item":"i-000002","folder":"Quarterly","mode":"allow_create"}'
proposer friendly "$DECIDE" 0
save_plan "$W/p3.json" --intent "quarterly reports together" --proposer "$W/bin/friendly"
assert_eq 0 "$?" "--intent with a friendly --proposer saves a plan"
assert_eq "quarterly reports together" "$(field "$W/p3.json" 'r["details"].get("intent")')" "the plan records the intent"
assert_eq "3 0 ['Quarterly']" "$(field "$W/p3.json" '" ".join(str(r["details"]["proposer"][k]) for k in ("moves", "skipped", "created_folders"))')" \
  "the plan says the proposer placed 3, skipped none, and will create Quarterly"
[ ! -e "$T/Quarterly" ] && pass "planning created no folder" || fail "planning created Quarterly"
snapshot_tree "$T" "$W/after-p3.txt"
assert_snapshot_eq "$W/orig.txt" "$W/after-p3.txt" "planning with a proposer moved nothing"
if [ -f "$W/bin/friendly.request" ]; then
  grep -q 'quarterly reports together' "$W/bin/friendly.request" && pass "the proposer was told the intent" \
    || fail "the proposer's request lacks the intent"
  grep -q 'tax return' "$W/bin/friendly.request" && fail "the proposer's request named the held tax return" \
    || pass "the proposer's request names no held file"
else
  fail "the proposer was never run"
fi
ID3=$(field "$W/p3.json" 'r["details"]["plan_id"]')
"$SWEEP" apply --plan-id "$ID3" --yes --json >"$W/apply3.json" 2>"$W/err"
assert_eq 0 "$?" "the proposed plan applies"
n=$(ls "$T/Quarterly" 2>/dev/null | wc -l | tr -d ' ')
assert_eq 3 "$n" "the three reports are in the new Quarterly folder"
"$SWEEP" undo "$T" >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "undo of the proposed plan exits 0"
[ ! -e "$T/Quarterly" ] && pass "undo removed the folder the plan created" || fail "undo left Quarterly behind"
snapshot_tree "$T" "$W/after-undo3.txt"
assert_snapshot_eq "$W/orig.txt" "$W/after-undo3.txt" "after undo the folder is exactly as before"

# --- 4. hostile proposers ---------------------------------------------------------
plans_now >"$W/plans-before.txt"
for spec in \
  'guesses|{"item":"i-000004","folder":"Stolen","mode":"allow_create"}|0|unknown_item' \
  'climbs|{"item":"i-000000","folder":"../outside","mode":"allow_create"}|0|destination_outside_root' \
  'hides|{"item":"i-000000","folder":".stash","mode":"allow_create"}|0|destination_outside_root'; do
  IFS='|' read -r name decisions exit_code want <<<"$spec"
  proposer "$name" "$decisions" "$exit_code"
  "$SWEEP" "$T" --plan --proposer "$W/bin/$name" --json >"$W/hostile.json" 2>"$W/hostile.err"; code=$?
  assert_eq 2 "$code" "a proposer that $name is refused (exit 2)"
  assert_eq "$want" "$(field "$W/hostile.json" 'r["reason"]["code"]')" "the $name refusal is $want"
  assert_no_panic "hostile $name" "$(cat "$W/hostile.err")"
  snapshot_tree "$T" "$W/after-hostile.txt"
  assert_snapshot_eq "$W/orig.txt" "$W/after-hostile.txt" "the $name proposer moved nothing"
  plans_now >"$W/plans-after.txt"
  cmp -s "$W/plans-before.txt" "$W/plans-after.txt" && pass "the $name proposer cached no plan" \
    || fail "the $name proposer left a cached plan"
done
[ ! -e "$W/outside" ] && [ ! -e "$T/Stolen" ] && [ ! -e "$T/.stash" ] && pass "no hostile folder was created" \
  || fail "a hostile proposer created a folder"

# --- 5. --remember, the next scan, safety holds, --no-memory ------------------
save_plan "$W/p5.json"
assert_eq 0 "$?" "a plan to propose against"
ID5=$(field "$W/p5.json" 'r["details"]["plan_id"]')
python3 - "$W/p5.json" "$W/proposal.json" <<'PY'
import json, sys
plan = json.load(open(sys.argv[1]))["details"]
decisions = [{"item": i["id"], "folder": "Reading", "mode": "require_existing"}
             for i in plan["items"] if i["name"].startswith("report-")]
json.dump({"schema_version": 1, "plan_digest": plan["plan_digest"], "rest": "leave",
           "decisions": decisions}, open(sys.argv[2], "w"))
PY
"$SWEEP" propose --plan-id "$ID5" --proposal "$W/proposal.json" --json >"$W/propose.json" 2>"$W/err"
assert_eq 0 "$?" "sweep propose --plan-id saves a proposed plan"
ID6=$(field "$W/propose.json" 'r["details"]["plan_id"]')
"$SWEEP" apply --plan-id "$ID6" --remember --yes --json >"$W/remember.json" 2>"$W/err"
assert_eq 0 "$?" "apply --plan-id --remember exits 0"
PREFS="$ETUDE_STATE_DIR/sweep-preferences.toml"
if [ -f "$PREFS" ] && grep -q 'extension = "pdf"' "$PREFS" && grep -q 'folder = "Reading"' "$PREFS"; then
  pass "--remember saved the pdf-to-Reading rule in sweep-preferences.toml"
else
  fail "sweep-preferences.toml lacks the remembered rule: $(cat "$PREFS" 2>/dev/null | head -c 200)"
fi
"$SWEEP" undo "$T" >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "undo of the remembered apply exits 0"
"$SWEEP" "$T" --json >"$W/memory.json" 2>"$W/err"
assert_eq 0 "$?" "the next scan exits 0"
assert_eq "Reading True" "$(field "$W/memory.json" '" ".join([g["name"] for g in r["details"]["groups"]] + [str(r["details"]["memory"]["used"])])')" \
  "the next scan routes the reports to Reading by the saved preference"
grep -q 'tax return' "$W/memory.json" && fail "the scan names the held tax return" || pass "the scan still holds the tax return unnamed"
cat >"$PREFS" <<'TOML'
schema_version = 1
[[rules]]
name_contains = "tax"
action = "move"
folder = "Taxes"
[[rules]]
extension = "pdf"
action = "move"
folder = "Reading"
TOML
"$SWEEP" apply "$T" --yes --json >"$W/hold.json" 2>"$W/err"
assert_eq 0 "$?" "apply with a rule naming the tax return exits 0"
[ -f "$T/tax return 2024.pdf" ] && [ ! -e "$T/Taxes" ] && pass "the safety hold beat the saved preference" \
  || fail "a saved preference moved the held tax return"
[ -f "$T/Reading/report-1.pdf" ] && pass "the other preference still routed the reports" || fail "the reports did not reach Reading"
"$SWEEP" undo "$T" >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "undo exits 0"
"$SWEEP" "$T" --no-memory --json >"$W/nomem.json" 2>"$W/err"
assert_eq 0 "$?" "--no-memory scan exits 0"
assert_eq "Documents False" "$(field "$W/nomem.json" '" ".join([g["name"] for g in r["details"]["groups"]] + [str(r["details"]["memory"]["used"])])')" \
  "--no-memory plans by sweep's own grouping, ignoring saved preferences"
snapshot_tree "$T" "$W/final.txt"
assert_snapshot_eq "$W/orig.txt" "$W/final.txt" "the folder ends exactly as it began"

# --- a folder that differs from a group folder only by case ---------------------
C="$W/case"
mkdir -p "$C/images"
for i in 1 2 3; do
  printf 'pdf %d' "$i" >"$C/report-$i.pdf"
  printf 'png %d' "$i" >"$C/picture-$i.png"
done
find "$C" -type f -exec touch -t 202001010000 {} +
"$SWEEP" "$C" --plan --json --no-memory >"$W/case.json" 2>"$W/err"
assert_eq 0 "$?" "a plan beside an images folder in another case exits 0"
IDC=$(field "$W/case.json" 'r["details"]["plan_id"]')
"$SWEEP" apply --plan-id "$IDC" --yes --json >"$W/case-apply.json" 2>"$W/err"
assert_eq 0 "$?" "that plan applies in full, not part way"
assert_eq "6" "$(find "$C" -mindepth 2 -type f | wc -l | tr -d ' ')" "all six files moved into their folders"
snapshot_tree "$C" "$W/case-before.txt"
"$STASH" "$C" >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "stash, which shares sweep's apply, takes the folder"
"$STASH" pop "$C" >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "stash pop exits 0"
snapshot_tree "$C" "$W/case-after.txt"
assert_snapshot_eq "$W/case-before.txt" "$W/case-after.txt" "the stash round trip leaves the folder as it was"

# --- an intent that cannot be applied saves no plan -----------------------------
I="$W/intent"
mkdir -p "$I"
for i in 1 2 3; do printf 'pdf %d' "$i" >"$I/report-$i.pdf"; done
printf 'a file, not a folder' >"$I/Finance"
find "$I" -type f -exec touch -t 202001010000 {} +
"$SWEEP" "$I" --plan --intent "report into Finance" --json --no-memory >"$W/refused.json" 2>"$W/err"
assert_eq 2 "$?" "an intent whose proposal fails the check exits 2"
assert_eq "refused False" "$(field "$W/refused.json" '" ".join([r["status"], str("plan_id" in r.get("details", {}))])')" \
  "it reports refused and gives no plan id"
