# Shared by check-keep-mutation.sh, check-pack-mutation.sh and
# check-gc-mutation.sh: plant one literal fault at a time in Rust source and
# require that a named test turns red because of it.
#
# The rules every caller inherits:
#   - Each fault's old text must occur exactly once in its file. A pattern
#     that no longer matches stops the script: a fault that did not apply
#     proves nothing.
#   - The untouched tree must pass first, so a red test is the fault's doing.
#   - A fault that survives, or that fails only by breaking the build or by
#     failing some other test, counts as missed, and any miss fails the run.
#   - Every file is restored from a copy taken before the first fault, on any
#     exit, including an interrupt.
#
# Source it, call mutation_files with every file a fault touches, then
# mutation_baseline, then expect_caught once per fault, then mutation_verdict.

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
export PATH="$HOME/.cargo/bin:$PATH"

mutation_name=$(basename "$0" .sh)
mutation_work=$(mktemp -d "${TMPDIR:-/tmp}/etudes-${mutation_name}.XXXXXX")
mutation_tracked=()
mutation_caught=()
mutation_missed=()

mutation_restore_all() {
  local file
  for file in ${mutation_tracked[@]+"${mutation_tracked[@]}"}; do
    cp "$mutation_work/saved/$file" "$file"
  done
}

mutation_on_exit() {
  local status=$?
  mutation_restore_all
  local file
  for file in ${mutation_tracked[@]+"${mutation_tracked[@]}"}; do
    if ! cmp -s "$mutation_work/saved/$file" "$file"; then
      echo "$mutation_name: could not restore $file; its original is in $mutation_work/saved" >&2
      exit 1
    fi
  done
  rm -rf "$mutation_work"
  exit "$status"
}
trap mutation_on_exit EXIT
trap 'exit 130' INT TERM

# mutation_files FILE...: every file any fault will touch, saved before the first.
mutation_files() {
  local file
  for file in "$@"; do
    [ -f "$file" ] || { echo "$mutation_name: $file does not exist" >&2; exit 1; }
    mkdir -p "$mutation_work/saved/$(dirname "$file")"
    cp "$file" "$mutation_work/saved/$file"
    mutation_tracked+=("$file")
  done
}

# mutation_baseline CARGO-TEST-ARGS...: the untouched tree must be green.
mutation_baseline() {
  if ! cargo test "$@" </dev/null >"$mutation_work/baseline.log" 2>&1; then
    echo "$mutation_name: cargo test $* fails before any fault is planted:" >&2
    tail -30 "$mutation_work/baseline.log" >&2
    exit 1
  fi
}

# expect_caught NAME FILE OLD NEW TEST -- CARGO-TEST-ARGS...
# Replace OLD (literal, exactly once) with NEW in FILE, run cargo test, and
# require that test TEST is reported FAILED.
expect_caught() {
  local name="$1" file="$2" old="$3" new="$4" test="$5"
  shift 5
  [ "${1:-}" = "--" ] && shift
  mutation_restore_all
  OLD="$old" NEW="$new" FILE="$file" python3 - <<'PY' || exit 1
import os, sys
path, old, new = os.environ["FILE"], os.environ["OLD"], os.environ["NEW"]
text = open(path, encoding="utf-8").read()
count = text.count(old)
if count != 1:
    sys.exit(f"planted fault did not apply: {old!r} occurs {count} times in {path}, not once")
open(path, "w", encoding="utf-8").write(text.replace(old, new))
PY
  if cmp -s "$mutation_work/saved/$file" "$file"; then
    echo "$name: the fault did not change $file" >&2
    exit 1
  fi
  local output status
  set +e
  # --no-fail-fast: another test target that also catches the fault (pack's
  # contract witness, say) must not stop cargo before the named test runs.
  output=$(cargo test --no-fail-fast "$@" </dev/null 2>&1)
  status=$?
  set -e
  mutation_restore_all
  # A here-string, not a pipe: grep -q stops at the first match, and under
  # pipefail the writer's broken pipe would turn a match into a failure.
  local line="^test ([A-Za-z0-9_]+::)*${test} \.\.\. FAILED"
  if [ "$status" -eq 0 ]; then
    echo "SURVIVED  $name: every test still passes"
    mutation_missed+=("$name")
  elif grep -qE "$line" <<<"$output"; then
    echo "caught    $name, by $test"
    mutation_caught+=("$name")
  else
    echo "MISSED    $name: cargo test failed, but not in $test:"
    printf '%s\n' "$output" | grep -E "^error|FAILED|panicked" | head -10
    mutation_missed+=("$name")
  fi
}

mutation_verdict() {
  local what="$1"
  echo
  if [ "${#mutation_missed[@]}" -gt 0 ]; then
    echo "FAIL $what: ${#mutation_missed[@]} of $(( ${#mutation_caught[@]} + ${#mutation_missed[@]} )) planted faults were not caught:" >&2
    printf '  - %s\n' "${mutation_missed[@]}" >&2
    exit 1
  fi
  echo "ok $what: all ${#mutation_caught[@]} planted faults were caught"
}
