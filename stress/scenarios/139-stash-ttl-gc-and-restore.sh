#!/usr/bin/env bash
# stash --reason, --ttl, list, restore by name and gc, against real batches.
#
# 1. `stash select --reason TEXT --ttl 0m` makes a batch that has already
#    expired; a plain `stash select` makes a batch with no ttl, and a third
#    batch has --ttl 1w and has not expired. The reason is sealed: its bytes
#    appear in no journal and nowhere in the state folder.
# 2. `stash list --all --json` reports bytes, age_seconds, reason, expires_at
#    and expired for each batch, and changes nothing: the expired batch is
#    still held, byte for byte, after the listing.
# 3. `stash restore ID FILE` brings one file home by name. A basename two held
#    items share is refused (exit 2) with each `--item` choice named, and
#    nothing moves; a longer path then picks one.
# 4. `stash gc --dry-run` names the expired batch and touches nothing.
#    `stash gc` deletes only what the expired batch still holds, and its
#    journal; the batch without --ttl and the unexpired one are untouched, are
#    still listed, and the untagged one pops back with its bytes. A second gc
#    has nothing to do (exit 1).
# 5. An expired batch whose holding folder was swapped for a symlink is
#    refused by gc (exit 2, unsafe_input), and the folder the link points at
#    keeps every file.
# 6. A stash ends by purging expired --ttl batches unless --no-gc. The stash
#    that makes an already-expired batch does not purge it. --no-gc leaves it.
#    The next plain stash deletes exactly what it holds and its journal, says
#    so in details.purged_expired, and leaves the batch without --ttl and the
#    swapped-symlink batch of step 5 alone (that one is counted as skipped,
#    and every file its link points at is intact).
# Steps 1 to 5 pass --no-gc where a later stash would otherwise purge the
# batch the step is about.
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
# holding DIR: the one hidden holding folder stash made in DIR.
holding() {
  local h
  for h in "$1"/.stash-*; do [ -e "$h" ] || [ -L "$h" ] && { printf '%s' "$h"; return 0; }; done
  return 1
}
# snap LABEL: one manifest of every folder this scenario owns.
snap() {
  local d
  for d in tree keep later state; do snapshot_tree "$W/$d" "$W/snap-$1-$d.txt"; done
}
same_as() {  # same_as A B LABEL
  local d ok=1
  for d in tree keep later state; do cmp -s "$W/snap-$1-$d.txt" "$W/snap-$2-$d.txt" || ok=0; done
  [ "$ok" = 1 ] && pass "$3" || fail "$3: a manifest changed between '$1' and '$2'"
}

REASON_MARKER="etudes-ttl-reason-7a43d80cf619"
REASON="renewal paperwork $REASON_MARKER for the visa office"
mkdir -p "$W/tree/x" "$W/tree/y" "$W/keep" "$W/later"
printf 'from x' >"$W/tree/x/same.txt"
printf 'from y' >"$W/tree/y/same.txt"
printf 'only one of me' >"$W/tree/solo.txt"
printf 'keep these bytes' >"$W/keep/kept.txt"
printf 'not yet' >"$W/later/soon.txt"
snapshot_tree "$W/tree" "$W/tree-orig.txt"
snapshot_tree "$W/keep" "$W/keep-orig.txt"

# --- 1. three batches; the reason is sealed ---------------------------------
"$STASH" select "$W/tree/x/same.txt" "$W/tree/y/same.txt" "$W/tree/solo.txt" \
  --reason "$REASON" --ttl 0m --json >"$W/expired.json" 2>"$W/err"
assert_eq 0 "$?" "stash select --reason --ttl 0m exits 0"
EXPIRED=$(field "$W/expired.json" 'r["details"]["stash_id"]')
assert_eq "$REASON int" "$(field "$W/expired.json" 'r["details"]["reason"] + " " + type(r["details"]["expires_at"]).__name__')" \
  "the select records the reason and an expiry time"
"$STASH" select "$W/keep/kept.txt" --no-gc --json >"$W/kept.json" 2>"$W/err"
assert_eq 0 "$?" "a plain stash select (no --ttl) exits 0"
KEPT=$(field "$W/kept.json" 'r["details"]["stash_id"]')
"$STASH" select "$W/later/soon.txt" --ttl 1w --no-gc --json >"$W/later.json" 2>"$W/err"
assert_eq 0 "$?" "stash select --ttl 1w exits 0"
LATER=$(field "$W/later.json" 'r["details"]["stash_id"]')
for f in x/same.txt y/same.txt solo.txt; do
  [ ! -e "$W/tree/$f" ] || fail "select left $f in place"
done
n=$(find "$ETUDE_STATE_DIR" -name '*.journal' -type f | wc -l | tr -d ' ')
assert_eq 3 "$n" "three journals are on disk"
# A short marker can occur by chance in ciphertext. A longer marker still
# catches a plaintext fragment without treating random bytes as a leak.
leaks=$(python3 - "$ETUDE_STATE_DIR" "$REASON_MARKER" <<'PY'
import pathlib, sys

state = pathlib.Path(sys.argv[1])
marker = sys.argv[2].encode()
print(sum(marker in path.read_bytes() for path in state.rglob("*") if path.is_file()))
PY
) || leaks=unreadable
assert_eq 0 "$leaks" "the reason appears in plaintext in no journal or state file"

# --- 2. list reports and changes nothing ------------------------------------
snap list0
"$STASH" list --all --json >"$W/list.json" 2>"$W/err"
assert_eq 0 "$?" "stash list --all --json exits 0"
snap list1
same_as list0 list1 "stash list changed nothing, the expired batch included"
ROW='{s["id"]: s for s in r["details"]["stashes"]}'
assert_eq "$REASON 26 True int True" \
  "$(field "$W/list.json" "(lambda b: ' '.join(map(str, [b['reason'], b['bytes'], b['expired'], type(b['expires_at']).__name__, type(b['age_seconds']) is int and b['age_seconds'] >= 0])))(($ROW)['$EXPIRED'])")" \
  "list reports the expired batch's reason, bytes, expiry and age"
assert_eq "None 16 False None True" \
  "$(field "$W/list.json" "(lambda b: ' '.join(map(str, [b['reason'], b['bytes'], b['expired'], b['expires_at'], type(b['age_seconds']) is int])))(($ROW)['$KEPT'])")" \
  "list reports the untagged batch with no reason and no expiry"
assert_eq "False int" "$(field "$W/list.json" "(lambda b: str(b['expired']) + ' ' + type(b['expires_at']).__name__)(($ROW)['$LATER'])")" \
  "list reports the 1w batch as not expired"
"$STASH" list --all >"$W/list.txt" 2>"$W/err"
grep -qF "reason: $REASON" "$W/list.txt" && pass "the human list shows the reason" \
  || fail "the human list does not show the reason: $(head -c 200 "$W/list.txt")"

# --- 3. restore one file by name ----------------------------------------------
snap r0
"$STASH" restore "$EXPIRED" same.txt >"$W/amb.out" 2>"$W/amb.err"; code=$?
assert_eq 2 "$code" "restore by a basename two items share is refused (exit 2)"
n=$(grep -c -- "--item item-" "$W/amb.err" || true)
assert_eq 2 "$n" "the refusal names an --item choice for each match"
snap r1
same_as r0 r1 "the ambiguous restore moved nothing"
"$STASH" restore "$EXPIRED" solo.txt >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "stash restore ID solo.txt exits 0"
assert_eq "only one of me" "$(cat "$W/tree/solo.txt" 2>/dev/null)" "solo.txt is home with its bytes"
"$STASH" restore "$EXPIRED" y/same.txt >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "stash restore ID y/same.txt picks one of the pair"
assert_eq "from y" "$(cat "$W/tree/y/same.txt" 2>/dev/null)" "y/same.txt is home with its bytes"
[ ! -e "$W/tree/x/same.txt" ] && pass "x/same.txt is still held" || fail "restoring y also restored x"

# --- 4. gc --dry-run, then gc ------------------------------------------------
snap g0
"$STASH" gc --dry-run --json >"$W/dry.json" 2>"$W/err"
assert_eq 0 "$?" "stash gc --dry-run exits 0"
assert_eq "True 1 1 6 ['$EXPIRED']" \
  "$(field "$W/dry.json" '" ".join(map(str, [r["details"]["dry_run"], r["details"]["purged_batches"], r["details"]["purged_items"], r["details"]["freed_bytes"], [b["id"] for b in r["details"]["batches"]]]))')" \
  "the dry run names only the expired batch, its one held item and its bytes"
snap g1
same_as g0 g1 "stash gc --dry-run touched nothing"
snapshot_tree "$W/keep" "$W/keep-before-gc.txt"
snapshot_tree "$W/later" "$W/later-before-gc.txt"
"$STASH" gc --json >"$W/gc.json" 2>"$W/err"
assert_eq 0 "$?" "stash gc exits 0"
assert_eq "done 1 1" "$(field "$W/gc.json" '" ".join(map(str, [r["status"], r["details"]["purged_batches"], r["details"]["purged_items"]]))')" \
  "gc purged one batch and one item"
if holding "$W/tree" >/dev/null; then fail "the expired holding folder is still in tree"; else pass "the expired holding folder is gone"; fi
n=$(find "$ETUDE_STATE_DIR" -name "*$EXPIRED*" | wc -l | tr -d ' ')
assert_eq 0 "$n" "the expired batch's journal is gone"
snapshot_tree "$W/keep" "$W/keep-after-gc.txt"
snapshot_tree "$W/later" "$W/later-after-gc.txt"
assert_snapshot_eq "$W/keep-before-gc.txt" "$W/keep-after-gc.txt" "gc left the untagged batch exactly as it was"
assert_snapshot_eq "$W/later-before-gc.txt" "$W/later-after-gc.txt" "gc left the unexpired batch exactly as it was"
"$STASH" list --all --json >"$W/list2.json" 2>"$W/err"
assert_eq "$(printf '%s\n' "$KEPT" "$LATER" | sort | tr '\n' ' ')" \
  "$(field "$W/list2.json" '" ".join(sorted(s["id"] for s in r["details"]["stashes"])) + " "')" \
  "after gc, list shows the untagged and unexpired batches only"
"$STASH" gc --json >"$W/gc2.json" 2>"$W/err"
assert_eq 1 "$?" "a second gc has nothing to do (exit 1)"
"$STASH" pop --id "$KEPT" >"$W/out" 2>"$W/err"
assert_eq 0 "$?" "the untagged batch pops after gc"
snapshot_tree "$W/keep" "$W/keep-now.txt"
assert_snapshot_eq "$W/keep-orig.txt" "$W/keep-now.txt" "the untagged batch came back byte for byte"

# --- 5. a holding folder swapped for a symlink -------------------------------
mkdir -p "$W/swap"
printf 'precious' >"$W/swap/victim.txt"
printf 'also precious' >"$W/swap/second.txt"
"$STASH" "$W/swap" --ttl 0m --json >"$W/swap.json" 2>"$W/err"
assert_eq 0 "$?" "stash a folder with --ttl 0m"
H=$(holding "$W/swap") || H=""
if [ -n "$H" ] && [ -d "$H" ] && [ ! -L "$H" ]; then
  mv "$H" "$W/elsewhere" && ln -s "$W/elsewhere" "$H"
  snapshot_tree "$W/elsewhere" "$W/else0.txt"
  "$STASH" gc --json >"$W/gc3.json" 2>"$W/gc3.err"; code=$?
  assert_eq 2 "$code" "gc refuses an expired batch whose holding folder is a symlink (exit 2)"
  assert_eq unsafe_input "$(field "$W/gc3.json" 'r["reason"]["code"]')" "the refusal is unsafe_input"
  assert_no_panic "gc over a swapped holding folder" "$(cat "$W/gc3.err")"
  snapshot_tree "$W/elsewhere" "$W/else1.txt"
  assert_snapshot_eq "$W/else0.txt" "$W/else1.txt" "gc did not follow the symlink; every file it points at is intact"
  [ -L "$H" ] && pass "the symlink itself is left in place" || fail "gc removed or replaced the symlink"
else
  fail "stash made no holding folder in swap"
fi

# --- 6. the purge that ends a stash -------------------------------------------
PURGED='" ".join(map(str, [r["details"]["purged_expired"][k] for k in ("ran", "batches", "items", "freed_bytes", "skipped")]))'
mkdir -p "$W/doomed" "$W/plain" "$W/quiet" "$W/next"
printf 'ten bytes!' >"$W/doomed/gone.txt"
printf 'no ttl here' >"$W/plain/stays.txt"
printf 'q' >"$W/quiet/q.txt"
printf 'n' >"$W/next/n.txt"
# The swapped batch of step 5 is still expired, so --no-gc keeps it out of this.
"$STASH" "$W/doomed" --ttl 0m --no-gc --json >"$W/doomed.json" 2>"$W/err"
assert_eq 0 "$?" "stash a folder with --ttl 0m and --no-gc"
DOOMED=$(field "$W/doomed.json" 'r["details"]["stash_id"]')
assert_eq "False 0 0 0 0" "$(field "$W/doomed.json" "$PURGED")" "--no-gc reports that no purge ran"
"$STASH" "$W/plain" --no-gc --json >"$W/plain.json" 2>"$W/err"
assert_eq 0 "$?" "stash a folder with no --ttl"
snapshot_tree "$W/doomed" "$W/doomed0.txt"
"$STASH" "$W/quiet" --no-gc --json >"$W/quiet.json" 2>"$W/err"
assert_eq 0 "$?" "a later stash with --no-gc exits 0"
snapshot_tree "$W/doomed" "$W/doomed1.txt"
assert_snapshot_eq "$W/doomed0.txt" "$W/doomed1.txt" "--no-gc left the expired batch byte for byte"
snapshot_tree "$W/plain" "$W/plain0.txt"
snapshot_tree "$W/quiet" "$W/quiet0.txt"
[ -d "$W/elsewhere" ] && snapshot_tree "$W/elsewhere" "$W/else2.txt"
"$STASH" "$W/next" --json >"$W/next.json" 2>"$W/next.err"
assert_eq 0 "$?" "a plain stash exits 0"
assert_eq "True 1 1 10 1" "$(field "$W/next.json" "$PURGED")" \
  "the stash purged the one expired batch (1 item, 10 bytes) and skipped the swapped one"
assert_no_panic "the purge that ends a stash" "$(cat "$W/next.err")"
if holding "$W/doomed" >/dev/null; then fail "the expired holding folder is still in doomed"; else pass "the expired batch's holding folder is gone"; fi
n=$(find "$ETUDE_STATE_DIR" -name "*$DOOMED*" | wc -l | tr -d ' ')
assert_eq 0 "$n" "the purged batch's journal is gone"
snapshot_tree "$W/plain" "$W/plain1.txt"
snapshot_tree "$W/quiet" "$W/quiet1.txt"
assert_snapshot_eq "$W/plain0.txt" "$W/plain1.txt" "the purge left the batch without --ttl exactly as it was"
assert_snapshot_eq "$W/quiet0.txt" "$W/quiet1.txt" "the purge left the other batch without --ttl exactly as it was"
if [ -d "$W/elsewhere" ]; then
  snapshot_tree "$W/elsewhere" "$W/else3.txt"
  assert_snapshot_eq "$W/else2.txt" "$W/else3.txt" "the purge did not follow the swapped holding folder's symlink"
else
  fail "the swapped holding folder of step 5 is missing"
fi
assert_eq "n" "$(cat "$(holding "$W/next")/n.txt" 2>/dev/null)" "the stash that ran the purge holds its own file"
