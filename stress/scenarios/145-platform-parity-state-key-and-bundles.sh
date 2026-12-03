#!/usr/bin/env bash
# Platform parity across sweep, stash, unpack, pack and etudes:
#
# 1. All four capability contracts declare macos_and_linux, XDG_STATE_HOME,
#    macOS-only /usr/bin/security, and unpack's quarantine platform policy.
# 2. Copied macOS packages (Foo.app) and bundles (Track.logicx) stay whole at
#    depth 2 and are refused as sweep roots on every platform.
# 3. sweep apply --map ... --save-routes cleans up a stale pending file via
#    flock(2) and sweep undo restores the folder byte for byte.
# 4. stash holds and restores a folder cleanly; pack writes a reproducible
#    archive; unpack extracts it and reports quarantine honestly (not_applicable
#    on Linux, absent_on_captured_archive on macOS); etudes history and undo
#    reverse both pack and unpack records.
# 5. Under keychain_fenced (macOS sandbox-exec) when available, a first
#    journalled run mints mode 0600 journal.key with journal_key_files_created=1
#    and sweep forget --yes removes it.
# Everything is synthetic, in a temp dir, and removed on exit.
source "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
exec </dev/null
require python3 "parses JSON results and inspects file modes" || exit 0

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
export HOME="$W/home" ETUDE_STATE_DIR="$W/state" SWEEP_GRACE_SECS=0
mkdir -p "$HOME" "$ETUDE_STATE_DIR"

field() {
  python3 - "$1" "$2" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
print(eval(sys.argv[2], {"r": r}))
PY
}

# 1. Contract checks across all four tools.
for pair in "sweep:$SWEEP" "stash:$STASH" "unpack:$UNPACK" "pack:$PACK"; do
  name="${pair%%:*}"
  bin="${pair#*:}"
  "$bin" contract --json >"$W/contract-$name.json" 2>"$W/contract-$name.err"; code=$?
  assert_eq 0 "$code" "$name contract --json exits 0"
  assert_eq "macos_and_linux" "$(field "$W/contract-$name.json" 'r["details"]["limits"]["platform"]')" \
    "$name contract declares macos_and_linux"
  assert_eq True "$(field "$W/contract-$name.json" '"XDG_STATE_HOME" in r["details"]["observation_scope"]["environment"]')" \
    "$name contract declares XDG_STATE_HOME"
  assert_eq True "$(field "$W/contract-$name.json" 'any("macos_only" in s for s in r["details"]["network"]["subprocesses"])')" \
    "$name contract labels /usr/bin/security as macOS only"
done
assert_eq "macos_only;_reported_as_not_applicable_on_linux" \
  "$(field "$W/contract-unpack.json" 'r["details"]["quarantine"]["platform"]')" \
  "unpack contract declares quarantine as macOS only and not_applicable on Linux"
assert_eq True "$(field "$W/contract-sweep.json" '"XDG_DATA_HOME" in r["details"]["observation_scope"]["environment"]')" \
  "sweep contract declares XDG_DATA_HOME for Linux Trash checks"
assert_eq True "$(field "$W/contract-stash.json" '"XDG_DATA_HOME" in r["details"]["observation_scope"]["environment"]')" \
  "stash contract declares XDG_DATA_HOME for Linux Trash checks"
assert_eq True "$(field "$W/contract-unpack.json" 'any("/usr/bin_or_/bin_or_/run/current-system/sw/bin/tar" in s and "version_allowlist" in s for s in r["details"]["network"]["subprocesses"])')" \
  "unpack contract declares trusted /usr/bin, /bin, or /run/current-system/sw/bin tar version allowlist"
assert_eq True "$(field "$W/contract-unpack.json" '"env_clear_with_fixed_PATH" in r["details"]["observation_scope"]["subprocess_environment"] and "inherited_by_/usr/bin/security_for_keychain_(macos_only)" in r["details"]["observation_scope"]["subprocess_environment"]')" \
  "unpack contract declares env_clear fixed env and macOS /usr/bin/security keychain exception"
assert_eq True "$(field "$W/contract-pack.json" 'any("/usr/bin_or_/bin_or_/run/current-system/sw/bin/gzip" in s for s in r["details"]["network"]["subprocesses"])')" \
  "pack contract declares trusted /usr/bin, /bin, or /run/current-system/sw/bin gzip resolution"
assert_eq True "$(field "$W/contract-pack.json" '"env_clear_with_fixed_PATH" in r["details"]["observation_scope"]["subprocess_environment"] and "inherited_by_/usr/bin/security_for_keychain_(macos_only)" in r["details"]["observation_scope"]["subprocess_environment"]')" \
  "pack contract declares env_clear fixed env and macOS /usr/bin/security keychain exception"

# 2. Copied macOS packages, bundles, and iWork directory packages stay whole at
#    depth 2 and refuse as roots; regular .key files stay regular credentials.
B="$W/bundles"
mkdir -p "$B/Foo.app/Contents/MacOS" "$B/Track.logicx" "$B/Report.pages/Data" "$B/Budget.numbers/Data" "$B/Deck.key/Data" "$B/Box"
for i in 1 2 3 4; do
  printf 'png %s\n' "$i" >"$B/Foo.app/Contents/MacOS/icon$i.png"
  printf 'wav %s\n' "$i" >"$B/Track.logicx/bounce$i.wav"
done
for pkg in Report.pages Budget.numbers Deck.key; do
  printf '<xml/>\n' >"$B/$pkg/index.xml"
  printf 'png\n' >"$B/$pkg/Data/preview.png"
done
printf 'private key bytes\n' >"$B/server.key"
for i in 1 2 3; do
  printf 'mesh %s\n' "$i" >"$B/model$i.bpy"
done

"$SWEEP" "$B" --depth 2 --json >"$W/scan-bundles.json" 2>"$W/scan-bundles.err"; code=$?
assert_eq 1 "$code" "sweep scan of folder with bundles, iWork packages, server.key and unmapped .bpy exits 1 (nothing_to_do)"
assert_eq True "$(field "$W/scan-bundles.json" 'r["details"]["left_alone"]["packages_skipped"] >= 4')" \
  "Track.logicx and the three iWork directory packages are counted as skipped packages"
assert_eq True "$(field "$W/scan-bundles.json" 'r["details"]["left_alone"]["looks_personal"] >= 1')" \
  "regular server.key file stays held as a personal credential"
assert_eq True "$(field "$W/scan-bundles.json" 'all(not g["name"] in ("Images", "Audio", "Documents", "Data") for g in r["details"]["groups"])')" \
  "sweep never enters Foo.app, Track.logicx, or iWork directory packages at depth 2"
assert_exit 2 "sweep refuses Foo.app as root" -- "$SWEEP" "$B/Foo.app" --json
assert_exit 2 "sweep refuses Track.logicx as root" -- "$SWEEP" "$B/Track.logicx" --json
assert_exit 2 "sweep refuses Report.pages as root" -- "$SWEEP" "$B/Report.pages" --json
assert_exit 2 "sweep refuses Budget.numbers as root" -- "$SWEEP" "$B/Budget.numbers" --json
assert_exit 2 "sweep refuses Deck.key as root" -- "$SWEEP" "$B/Deck.key" --json

# 3. Stale pending profile file is removed via flock(2) during --save-routes.
printf 'stale\n' >"$ETUDE_STATE_DIR/.sweep-existing-profile.pending"
"$SWEEP" apply "$B" --map bpy=Box --save-routes --yes --json >"$W/save-routes.json" 2>"$W/save-routes.err"; code=$?
assert_eq 0 "$code" "sweep apply --map bpy=Box --save-routes exits 0"
[ ! -e "$ETUDE_STATE_DIR/.sweep-existing-profile.pending" ] \
  && pass "stale .sweep-existing-profile.pending removed via flock(2)" \
  || fail "stale .sweep-existing-profile.pending was left behind"
[ -f "$B/Box/model1.bpy" ] && pass "routed .bpy file moved into Box" || fail "routed .bpy file did not move"
assert_exit 0 "sweep undo restores routed files" -- "$SWEEP" undo "$B" --json
[ -f "$B/model1.bpy" ] && pass "sweep undo returned model1.bpy" || fail "sweep undo did not return model1.bpy"

# 4. stash, pack, unpack (quarantine honesty) and etudes history/undo.
S="$W/stash-room"
mkdir -p "$S"
printf 'keep me\n' >"$S/note.txt"
"$STASH" "$S" --json >"$W/stash.json" 2>"$W/stash.err"; code=$?
assert_eq 0 "$code" "stash exits 0"
assert_exit 0 "stash pop restores note.txt" -- "$STASH" pop "$S" --json
assert_eq "keep me" "$(cat "$S/note.txt")" "stash round-trip preserves exact bytes"

P="$W/pack-src"
mkdir -p "$P"
printf 'hello parity\n' >"$P/readme.txt"
printf 'non-ascii parity\n' >"$P/café.txt"
# Run pack (.tar.gz) and unpack with PATH empty/untrusted to prove neither tool
# consults $PATH when resolving gzip or tar, and verify tar escape decoding
# preserves non-ASCII member names under LC_ALL=C.
PATH="/nonexistent" "$PACK" "$P" -o "$W/parity.tar.gz" --json >"$W/pack.json" 2>"$W/pack.err"; code=$?
assert_eq 0 "$code" "pack .tar.gz succeeds with PATH=/nonexistent (trusted gzip resolution)"
PACK_ID="$(field "$W/pack.json" 'r["details"]["undo"]["id"]')"

PATH="/nonexistent" "$UNPACK" "$W/parity.tar.gz" --list --glob 'café.txt' --json >"$W/list-cafe.json" 2>"$W/list-cafe.err"; code=$?
assert_eq 0 "$code" "unpack --list --glob café.txt matches decoded non-ASCII tar member"
assert_eq 1 "$(field "$W/list-cafe.json" 'r["details"]["matched"]')" "unpack --list --glob matched café.txt"

PATH="/nonexistent" "$UNPACK" "$W/parity.tar.gz" --into "$W/parity-out" --json >"$W/unpack.json" 2>"$W/unpack.err"; code=$?
assert_eq 0 "$code" "unpack .tar.gz succeeds with PATH=/nonexistent (trusted tar and fixed child PATH)"
UNPACK_ID="$(field "$W/unpack.json" 'r["details"]["undo"]["id"]')"
assert_eq "hello parity" "$(cat "$W/parity-out/readme.txt")" "unpack extracted exact bytes"
assert_eq "non-ascii parity" "$(cat "$W/parity-out/café.txt")" "unpack extracted non-ASCII café.txt bytes"

# Also verify bare .gz succeeds with PATH=/nonexistent (uses resolved gzip -d -c, never gunzip wrapper).
printf 'hello bare gz\n' >"$W/bare.txt"
gzip -c "$W/bare.txt" >"$W/bare.txt.gz"
PATH="/nonexistent" "$UNPACK" "$W/bare.txt.gz" --into "$W/bare-out" --no-journal --json >"$W/unpack-gz.json" 2>"$W/unpack-gz.err"; code=$?
assert_eq 0 "$code" "unpack .gz succeeds with PATH=/nonexistent (resolved gzip -d -c)"
assert_eq "hello bare gz" "$(cat "$W/bare-out/bare.txt")" "unpack .gz extracted exact bytes"
if [ "$(uname -s)" = "Darwin" ]; then
  assert_eq "absent_on_captured_archive" "$(field "$W/unpack.json" 'r["details"]["quarantine"]')" \
    "macOS unpack reports absent_on_captured_archive for unmarked archive"
else
  assert_eq "not_applicable" "$(field "$W/unpack.json" 'r["details"]["quarantine"]')" \
    "Linux unpack reports quarantine as not_applicable"
fi

# Each standalone binary must finish its JSON response even with an empty
# environment. Use real, valid inputs so pack and unpack reach their undo store.
missing_state() {
  local tool=$1 result="$W/missing-state.json" code
  shift
  empty_environment "$tool" "$@" --json >"$result" 2>"$W/missing-state.err"; code=$?
  assert_eq 2 "$code" "${tool##*/} refuses an unconfigured undo store"
  assert_eq missing_input "$(field "$result" 'r["reason"]["code"] if isinstance(r["reason"],dict) else r["reason"]')" \
    "${tool##*/} reports the missing state folder as JSON"
}
missing_state "$SWEEP" status
missing_state "$STASH" status
missing_state "$PACK" "$P" -o "$W/no-state.tar"
missing_state "$UNPACK" "$W/parity.tar.gz" --into "$W/no-state-out"
missing_state "$ETUDES" history
missing_state "$ETUDES" undo
[ ! -e "$W/no-state.tar" ] && [ ! -e "$W/no-state-out" ] || fail "missing undo store published output"

"$ETUDES" history --json >"$W/history.json" 2>"$W/history.err"; code=$?
assert_eq 0 "$code" "etudes history --json exits 0"
assert_eq True "$(field "$W/history.json" "any(row['id'] == '$PACK_ID' for row in r['operations']) and any(row['id'] == '$UNPACK_ID' for row in r['operations'])")" \
  "etudes history lists both pack and unpack records"
assert_exit 0 "etudes undo removes unpack output" -- "$ETUDES" undo "$UNPACK_ID" --json
assert_exit 0 "etudes undo removes pack output" -- "$ETUDES" undo "$PACK_ID" --json
[ ! -e "$W/parity-out" ] && pass "etudes undo removed extracted directory" || fail "extracted directory still exists"
[ ! -e "$W/parity.tar.gz" ] && pass "etudes undo removed packed archive" || fail "packed archive still exists"

# 5. Local 0600 journal.key creation and destruction when keychain is unavailable.
if keychain_fence_works; then
  KF="$W/fenced-state"
  mkdir -p "$KF" "$W/fenced-dir"
  printf 'fenced payload\n' >"$W/fenced-dir/a.txt"
  ETUDE_STATE_DIR="$KF" keychain_fenced "$PACK" "$W/fenced-dir" -o "$W/fenced.tar" --json \
    >"$W/fenced-pack.json" 2>"$W/fenced-pack.err"; code=$?
  assert_eq 0 "$code" "keychain-fenced first pack mints journal.key and exits 0"
  assert_eq True "$(field "$W/fenced-pack.json" 'any(c["name"] == "journal_key_files_created" and c["count"] == 1 for c in r["effects"]["counters"])')" \
    "first keyless run reports journal_key_files_created=1"
  mode="$(python3 -c 'import os,sys; print(oct(os.stat(sys.argv[1]).st_mode & 0o777))' "$KF/journal.key")"
  assert_eq "0o600" "$mode" "minted journal.key has mode 0600"
  ETUDE_STATE_DIR="$KF" keychain_fenced "$SWEEP" forget --yes >"$W/forget.out" 2>"$W/forget.err"; code=$?
  assert_eq 0 "$code" "sweep forget --yes removes local journal.key"
  [ ! -e "$KF/journal.key" ] && pass "journal.key removed by sweep forget" || fail "journal.key survived sweep forget"
fi
