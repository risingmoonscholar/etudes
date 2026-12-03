#!/usr/bin/env bash
# 10,000 files in one flat directory (the "camera roll dumped straight onto
# Desktop" shape), at a size fixtures never reach. Two things get measured:
#
#   1. Real wall-clock for plan / apply / undo, so "usable at scale" has a
#      number instead of a guess. The journal fsyncs once per moved file
#      (see etude-core/src/journal.rs record_done) for crash-safety, which is
#      the right tradeoff for durability but means apply cost is dominated by
#      sync latency, not CPU. That should show up here as a roughly-linear
#      apply time far slower than plan or undo.
#
#   2. Whether classification holds up on real camera filenames at scale.
#      JEITA CP-3461B / CIPA DC-009-2010 section 4.3.1, read directly (not a
#      summary): a DCF file number is a 4-digit number between "0001" and
#      "9999"; "0000" is explicitly excluded. That is 9999 values, not
#      10,000. This generates exactly that range, IMG_0001..IMG_9999, one
#      file short of the round 10k this scenario is named for -- the extra
#      slot is IMG_0000, which is not DCF-conforming and would not exercise
#      what this scenario tests. It replaces the IMG_%05d (five digits) this
#      scenario used to write, which no camera produces (issue #11,
#      CONTRIBUTING.md). A guard in classify.rs now excludes a numeric marker
#      on a DCF-shaped name, so this is a regression witness for that guard,
#      not a live reproduction.
source "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"

W=$(workdir) || exit 1
cleanup() {
  [ -n "${W:-}" ] && [ -e "$W" ] || return 0
  t0=$(monotonic_ns)
  rm -rf "$W"
  t1=$(monotonic_ns)
  printf '    cleanup: %ss\n' "$(elapsed_seconds "$t0" "$t1")" >&2
}
trap cleanup EXIT
D="$W/flat"; mkdir -p "$D"
# Measure organization and journaling throughput, not this runner's login
# keychain availability. The supplied ephemeral key still exercises sealed,
# fsync-backed journals and makes the load case portable.
export ETUDE_JOURNAL_KEY="$(python3 -c 'import secrets; print(secrets.token_hex(32))')"

N="${STRESS_SCALE_N:-9999}"
if [ "$N" -lt 1 ] || [ "$N" -gt 9999 ]; then
  fail "STRESS_SCALE_N must be between 1 and 9999 (got $N)"
  exit 0
fi
printf -v LAST_DCF '%04d' "$N"
echo "    building $N DCF-conforming files (IMG_0001..IMG_${LAST_DCF})..." >&2
t0=$(monotonic_ns)
for i in $(seq 1 $N); do
  printf -v padded '%04d' "$i"
  : > "$D/IMG_${padded}.jpg"
done
t1=$(monotonic_ns)
BUILD_S=$(elapsed_seconds "$t0" "$t1")
printf '    (fixture build: %ss for %d files)\n' "$BUILD_S" "$N" >&2

BEFORE_COUNT=$(find "$D" -type f | wc -l | tr -d ' ')
BEFORE_MANIFEST="$W/before.json"
AFTER_PLAN_MANIFEST="$W/after-plan.json"
AFTER_UNDO_MANIFEST="$W/after-undo.json"
snapshot_tree "$D" "$BEFORE_MANIFEST"
assert_eq "$N" "$BEFORE_COUNT" "fixture tree has exactly $N files before anything runs"

# --- plan --------------------------------------------------------------
t0=$(monotonic_ns)
PLAN_JSON=$("$SWEEP" "$D" --json 2>"$W/plan.err")
PLAN_EC=$?
t1=$(monotonic_ns)
PLAN_S=$(elapsed_seconds "$t0" "$t1")
rm -f "$W/plan.err"

assert_eq 0 "$PLAN_EC" "plan exits 0 on the $N-file flat directory"
snapshot_tree "$D" "$AFTER_PLAN_MANIFEST"
assert_snapshot_eq "$BEFORE_MANIFEST" "$AFTER_PLAN_MANIFEST" "planning changed no path or byte in the $N-file fixture"

SCANNED=$(grep -o '"scanned":[0-9]*' <<<"$PLAN_JSON" | head -1 | cut -d: -f2)
assert_eq "$N" "$SCANNED" "plan scanned all $N files (none silently dropped)"

GROUP_COUNT=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["details"]["groups"][0]["count"])' <<<"$PLAN_JSON")
PERSONAL=$(grep -o '"looks_personal":[0-9]*' <<<"$PLAN_JSON" | head -1 | cut -d: -f2)

printf '    plan: %ss  (scanned=%s  grouped=%s  looks_personal=%s)\n' \
  "$PLAN_S" "$SCANNED" "$GROUP_COUNT" "$PERSONAL" >&2

# --- the substring false-positive, made almost inevitable by scale -----
# "1099" and "1040" are tax-form markers (classify.rs SENSITIVE_MARKERS) and
# also ordinary 4-digit substrings. Among 10,000 sequential zero-padded
# indices, at least one is expected to collide with each. Confirm whether it
# actually did, and name it if so. A group member vanishing into "personal
# record: tax documents" because its index happened to be 1099 is a real,
# user-visible false positive. It is specific to scale: the reference
# desktop fixture (a few hundred files, hand-picked names) cannot produce it.
if [ "$N" -ge 1099 ] && [ "${PERSONAL:-0}" -gt 0 ]; then
  fail "a DCF-conforming camera file was misclassified as a personal record: $PERSONAL of $N were. IMG_1099.jpg or IMG_1040.jpg would collide with the tax-form markers \"1099\"/\"1040\" by coincidence of their index, and the camera-name guard in classify.rs (is_dcf_camera_stem, see issue #11) is meant to exclude exactly that. grep etude-core/src/classify.rs for is_dcf_camera_stem."
elif [ "$N" -ge 1099 ]; then
  if [ "$N" -eq 9999 ]; then
    pass "every DCF-conforming filename in this run (IMG_0001..IMG_9999, including IMG_1040 and IMG_1099) was correctly left unflagged -- deterministic, not probabilistic: the range is exhaustive, not sampled"
  else
    pass "the reduced fixture includes IMG_1040 and IMG_1099, and neither was misclassified as a personal record"
  fi
else
  unproven "DCF numeric-marker collision coverage" "STRESS_SCALE_N=$N does not include IMG_1099; the default 9999-file run covers it"
fi

# --- apply (real journal, real fsync-per-move) --------------------------
t0=$(monotonic_ns)
APPLY_STDOUT="$W/apply.stdout"
APPLY_STDERR="$W/apply.stderr"
"$SWEEP" apply "$D" --yes >"$APPLY_STDOUT" 2>"$APPLY_STDERR"
APPLY_EC=$?
t1=$(monotonic_ns)
APPLY_S=$(elapsed_seconds "$t0" "$t1")
assert_eq 0 "$APPLY_EC" "apply exits 0 on the $N-file plan"
if ! grep -q '^sweep apply:' "$APPLY_STDOUT"; then
  pass "apply progress stays off stdout"
else
  fail "apply progress leaked onto stdout"
fi
APPLY_PROGRESS_LINES=$(grep -cE '^sweep apply: [0-9]+/[0-9]+ items$' "$APPLY_STDERR" || true)
if [ "$APPLY_PROGRESS_LINES" -gt 0 ] && [ "$APPLY_PROGRESS_LINES" -le 10 ] && \
   grep -Eq "^sweep apply: ${GROUP_COUNT}/${GROUP_COUNT} items$" "$APPLY_STDERR"; then
  pass "large apply reports final-item progress on stderr in at most ten milestones ($APPLY_PROGRESS_LINES)"
else
  fail "apply progress was missing, unbounded, or did not reach the final item on stderr ($APPLY_PROGRESS_LINES lines)"
fi

[ ! -e "$D/IMG_0001.jpg" ] && find "$D" -mindepth 2 -type f -name IMG_0001.jpg | grep -q . \
  && pass "apply moved a representative camera file out of its origin" \
  || fail "apply did not move the representative camera file into a destination directory"

: "${GROUP_COUNT:=0}"
if [ "$GROUP_COUNT" -gt 0 ]; then
  MS_PER_FILE=$(python3 -c 'import sys; print(float(sys.argv[1]) * 1000 / int(sys.argv[2]))' "$APPLY_S" "$GROUP_COUNT")
else
  MS_PER_FILE="n/a"
fi
printf '    apply: %ss for ~%s moves (%sms/file)  journal: yes\n' \
  "$APPLY_S" "$GROUP_COUNT" "$MS_PER_FILE" >&2

# --- undo -----------------------------------------------------------
t0=$(monotonic_ns)
UNDO_STDOUT="$W/undo.stdout"
UNDO_STDERR="$W/undo.stderr"
"$SWEEP" undo >"$UNDO_STDOUT" 2>"$UNDO_STDERR"
UNDO_EC=$?
t1=$(monotonic_ns)
UNDO_S=$(elapsed_seconds "$t0" "$t1")
assert_eq 0 "$UNDO_EC" "undo exits 0"
if ! grep -q '^sweep undo:' "$UNDO_STDOUT"; then
  pass "undo progress stays off stdout"
else
  fail "undo progress leaked onto stdout"
fi
UNDO_PROGRESS_LINES=$(grep -cE '^sweep undo: [0-9]+/[0-9]+ items$' "$UNDO_STDERR" || true)
if [ "$UNDO_PROGRESS_LINES" -gt 0 ] && [ "$UNDO_PROGRESS_LINES" -le 10 ] && \
   grep -Eq "^sweep undo: ${N}/${N} items$" "$UNDO_STDERR"; then
  pass "large undo reports final-entry progress on stderr in at most ten milestones ($UNDO_PROGRESS_LINES)"
else
  fail "undo progress was missing, unbounded, or did not reach the final journal entry on stderr ($UNDO_PROGRESS_LINES lines)"
fi

snapshot_tree "$D" "$AFTER_UNDO_MANIFEST"
assert_snapshot_eq "$BEFORE_MANIFEST" "$AFTER_UNDO_MANIFEST" "undo restored every original $N-file path and byte"
v0=$(monotonic_ns)
snapshot_tree "$D" "$W/verification.json"
cmp -s "$AFTER_UNDO_MANIFEST" "$W/verification.json" \
  && pass "verification snapshot is stable when repeated" \
  || fail "verification snapshot changed without a filesystem operation"
v1=$(monotonic_ns)
VERIFY_S=$(elapsed_seconds "$v0" "$v1")

printf '    undo:  %ss\n' "$UNDO_S" >&2
printf '    verify: %ss\n' "$VERIFY_S" >&2

# --- the usability verdict, stated plainly ------------------------------
echo "" >&2
echo "    ── scale verdict ──" >&2
printf '    runner:        %s/%s\n' "$(uname -s)" "$(uname -m)" >&2
printf '    measured:      N=%-6s build=%ss  plan=%ss  apply=%ss  undo=%ss  verify=%ss\n' "$N" "$BUILD_S" "$PLAN_S" "$APPLY_S" "$UNDO_S" "$VERIFY_S" >&2
# This is one measured runner result, not a universal throughput claim.
# The 20k cap and 50k refusal have their own boundary scenario.
# Throughput is recorded above, but it is not a correctness exemption. A
# hardware-specific threshold belongs in the historical result table, where it
# cannot allowlist unrelated assertions in this file.
if python3 - "$APPLY_S" "$GROUP_COUNT" <<'PY_TIMING'
import math, sys
elapsed, moved = float(sys.argv[1]), int(sys.argv[2])
assert math.isfinite(elapsed) and elapsed > 0 and moved > 0
PY_TIMING
then pass "apply timing is a positive finite measurement for a nonempty group (${APPLY_S}s for $GROUP_COUNT files)"
else fail "apply timing or moved group was invalid: elapsed=$APPLY_S grouped=$GROUP_COUNT"; fi
