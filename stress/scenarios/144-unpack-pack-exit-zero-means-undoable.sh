#!/usr/bin/env bash
# For unpack and pack, exit 0 means `etudes undo` can take the work back.
# An agent reads the exit code, not the warning text, so the code carries it.
#
# 1. With a journal key that cannot be used, unpack and pack refuse (exit 2,
#    journal_key_unavailable, retry after_change, subject journal) before
#    anything is written: the whole work folder is unchanged, down to hidden
#    temporary names, stderr says "Nothing was changed." and names
#    --no-journal, and the supplied key is not echoed.
# 2. With the same unusable key, --no-journal works (exit 0,
#    details.undo.recorded false, reason no_journal) and `pack --dry-run`
#    exits 0: neither asks for a key.
# 3. With a good key and a file where the state folder belongs, both refuse
#    before anything is written (exit 3, status refused,
#    journal_write_failed): the work folder is unchanged, stderr says
#    "Nothing was changed." and names --no-journal, and the blocking file
#    keeps its bytes.
# 4. With a good key and a usable state folder, the record can still fail
#    after publication. Here a file size limit smaller than one record stands
#    in for a disk that fills: the small archive and its files fit, the
#    record does not. The extraction and the archive stay; the run is not a
#    success (exit 3, status incomplete, journal_write_failed,
#    details.undo.recorded false, reason record_not_saved, no recovery id, no
#    record and no partial record in the state folder); the text run exits 3
#    too and prints no `etudes undo` step.
# 5. With a good key and a usable state folder, both exit 0 with an undo id,
#    and `etudes undo` of each removes what was made and leaves the source.
# 6. An archive holding files whose modes let nobody read them, even their
#    owner, is still undoable: unpack exits 0 with an undo id, the files keep
#    the modes the archive gave them, and `etudes undo` removes the folder.
#    A file edited after extraction, unreadable or not, still stops undo.
#    The same holds for an archive pack publishes under umask 777.
# Everything is synthetic, in a temp dir, and removed on exit.
source "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
exec </dev/null
require python3 "builds the archive and reads the JSON results" || exit 0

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
GOOD_KEY="$(python3 -c 'import secrets;print(secrets.token_hex(32))')"
BAD_KEY="not-a-usable-key"
export ETUDE_JOURNAL_KEY="$GOOD_KEY"
mkdir -p "$HOME"

# field FILE EXPRESSION: evaluate a Python expression over the parsed JSON `r`.
field() {
  python3 - "$1" "$2" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
print(eval(sys.argv[2], {"r": r}))
PY
}
REASON='(r["status"], r["reason"]["code"], r["reason"]["retry"], r["reason"]["subject"]["kind"])'

# --- fixtures -------------------------------------------------------------------
A="$W/work"
mkdir -p "$A/proj/src"
printf 'fn main() {}\n' >"$A/proj/src/main.rs"
printf 'synthetic readme\n' >"$A/proj/README.md"
python3 - "$A/in.zip" <<'PY'
import stat, sys, zipfile
with zipfile.ZipFile(sys.argv[1], "w") as z:
    for name, data in (("a.txt", "synthetic a\n"), ("deep/b.txt", "synthetic b\n")):
        info = zipfile.ZipInfo(name)
        info.create_system = 3
        info.external_attr = (stat.S_IFREG | 0o644) << 16
        z.writestr(info, data)
PY
A=$(cd "$A" && pwd -P)
snapshot_tree "$A" "$W/orig.txt"
snapshot_tree "$A/proj" "$W/proj-orig.txt"
ZIP_SHA=$(shasum -a 256 "$A/in.zip" | cut -d' ' -f1)

# --- 1. an unusable key refuses before anything is written ----------------------
ETUDE_JOURNAL_KEY="$BAD_KEY" "$UNPACK" "$A/in.zip" --into "$A/out" --json >"$W/u-bad.json" 2>"$W/u-bad.err"; code=$?
assert_eq 2 "$code" "unpack with an unusable key exits 2"
assert_no_panic "unpack, unusable key" "$(cat "$W/u-bad.err")"
assert_eq "('refused', 'journal_key_unavailable', 'after_change', 'journal')" "$(field "$W/u-bad.json" "$REASON")" \
  "unpack's refusal is journal_key_unavailable, after_change, about the journal"
snapshot_tree "$A" "$W/after-u-bad.txt"
assert_snapshot_eq "$W/orig.txt" "$W/after-u-bad.txt" "the refused unpack wrote nothing, hidden names included"
if grep -q 'Nothing was changed\.' "$W/u-bad.err" && grep -q -- '--no-journal' "$W/u-bad.err"; then
  pass "unpack says nothing was changed and names --no-journal"
else
  fail "unpack's refusal does not say what to do: $(head -c 400 "$W/u-bad.err")"
fi

ETUDE_JOURNAL_KEY="$BAD_KEY" "$PACK" "$A/proj" -o "$A/proj.tar.gz" --json >"$W/p-bad.json" 2>"$W/p-bad.err"; code=$?
assert_eq 2 "$code" "pack with an unusable key exits 2"
assert_no_panic "pack, unusable key" "$(cat "$W/p-bad.err")"
assert_eq "('refused', 'journal_key_unavailable', 'after_change', 'journal')" "$(field "$W/p-bad.json" "$REASON")" \
  "pack's refusal is journal_key_unavailable, after_change, about the journal"
snapshot_tree "$A" "$W/after-p-bad.txt"
assert_snapshot_eq "$W/orig.txt" "$W/after-p-bad.txt" "the refused pack wrote nothing, hidden names included"
if grep -q 'Nothing was changed\.' "$W/p-bad.err" && grep -q -- '--no-journal' "$W/p-bad.err"; then
  pass "pack says nothing was changed and names --no-journal"
else
  fail "pack's refusal does not say what to do: $(head -c 400 "$W/p-bad.err")"
fi
if grep -q "$BAD_KEY" "$W/u-bad.json" "$W/u-bad.err" "$W/p-bad.json" "$W/p-bad.err"; then
  fail "a refusal echoed the supplied key"
else
  pass "no refusal echoes the supplied key"
fi
[ ! -e "$W/state" ] && pass "a refused run made no state folder" || fail "a refused run made the state folder"

# --- 2. working without undo asks for no key -------------------------------------
ETUDE_JOURNAL_KEY="$BAD_KEY" "$UNPACK" "$A/in.zip" --into "$A/out-nj" --no-journal --json >"$W/u-nj.json" 2>"$W/u-nj.err"; code=$?
assert_eq 0 "$code" "unpack --no-journal with an unusable key exits 0"
assert_eq "{'recorded': False, 'reason': 'no_journal'}" "$(field "$W/u-nj.json" 'r["details"]["undo"]')" \
  "unpack --no-journal says no record was kept, by request"
assert_eq "synthetic b" "$(cat "$A/out-nj/deep/b.txt" 2>/dev/null)" "unpack --no-journal extracted the bytes"
ETUDE_JOURNAL_KEY="$BAD_KEY" "$PACK" "$A/proj" -o "$A/nj.tar.gz" --no-journal --json >"$W/p-nj.json" 2>"$W/p-nj.err"; code=$?
assert_eq 0 "$code" "pack --no-journal with an unusable key exits 0"
assert_eq "{'recorded': False, 'reason': 'no_journal'}" "$(field "$W/p-nj.json" 'r["details"]["undo"]')" \
  "pack --no-journal says no record was kept, by request"
[ -s "$A/nj.tar.gz" ] && pass "pack --no-journal wrote the archive" || fail "pack --no-journal wrote no archive"
ETUDE_JOURNAL_KEY="$BAD_KEY" "$PACK" "$A/proj" -o "$A/dry.tar.gz" --dry-run --json >"$W/p-dry.json" 2>"$W/p-dry.err"; code=$?
assert_eq 0 "$code" "pack --dry-run with an unusable key exits 0"
[ ! -e "$A/dry.tar.gz" ] && pass "the dry run wrote nothing" || fail "the dry run wrote an archive"
[ ! -e "$W/state" ] && pass "none of these made a state folder" || fail "a run without undo made the state folder"

# --- 3. a store that cannot be written refuses before anything is written ---------
BLOCK="$W/state-file"
printf 'a file where the state folder belongs' >"$BLOCK"
snapshot_tree "$A" "$W/before-block.txt"
STORE='(r["status"], r["reason"]["code"], r["reason"]["retry"], r["reason"]["subject"]["kind"])'
for tool in unpack pack; do
  if [ "$tool" = unpack ]; then
    ETUDE_STATE_DIR="$BLOCK" "$UNPACK" "$A/in.zip" --into "$A/out-block" --json >"$W/$tool-block.json" 2>"$W/$tool-block.err"; code=$?
  else
    ETUDE_STATE_DIR="$BLOCK" "$PACK" "$A/proj" -o "$A/block.tar.gz" --json >"$W/$tool-block.json" 2>"$W/$tool-block.err"; code=$?
  fi
  assert_eq 3 "$code" "$tool with a store that cannot be written exits 3"
  assert_no_panic "$tool, blocked store" "$(cat "$W/$tool-block.err")"
  assert_eq "('refused', 'journal_write_failed', 'after_change', 'journal')" "$(field "$W/$tool-block.json" "$STORE")" \
    "$tool's refusal is journal_write_failed, refused, about the journal"
  snapshot_tree "$A" "$W/after-$tool-block.txt"
  assert_snapshot_eq "$W/before-block.txt" "$W/after-$tool-block.txt" "$tool wrote nothing when the store cannot be written"
  if grep -q 'Nothing was changed\.' "$W/$tool-block.err" && grep -q -- '--no-journal' "$W/$tool-block.err"; then
    pass "$tool says nothing was changed and names --no-journal"
  else
    fail "$tool's store refusal does not say what to do: $(head -c 400 "$W/$tool-block.err")"
  fi
done
assert_eq "a file where the state folder belongs" "$(cat "$BLOCK")" "the file where the state folder belongs keeps its bytes"

# --- 4. a record that still cannot be written: the output stays, the run is not a success
INCOMPLETE='(r["status"], r["reason"]["code"], r["reason"]["subject"]["kind"], r["details"]["undo"], r["recovery"]["operation"])'
WANT="('incomplete', 'journal_write_failed', 'journal', {'recorded': False, 'reason': 'record_not_saved'}, '')"
# limited COMMAND...: run with a 2048-byte file size limit. A write past it
# fails as a write to a full disk does. One record is over 4096 bytes. The
# result goes through a pipe, which the limit does not apply to; under
# pipefail the pipeline's exit is the tool's.
limited() { (ulimit -f 2 && trap '' XFSZ && exec "$@"); }
python3 - "$A/small.zip" <<'PY'
import stat, sys, zipfile
with zipfile.ZipFile(sys.argv[1], "w") as z:
    info = zipfile.ZipInfo("a.txt")
    info.create_system = 3
    info.external_attr = (stat.S_IFREG | 0o644) << 16
    z.writestr(info, "synthetic a\n")
PY
if ! (ulimit -f 2) 2>/dev/null; then
  unproven "a record that cannot be written after publication" "this shell cannot lower the file size limit"
else
  limited "$UNPACK" "$A/small.zip" --into "$A/out-late" --json 2>"$W/u-late.err" | cat >"$W/u-late.json"; code=$?
  assert_eq 3 "$code" "unpack whose record cannot be written exits 3"
  assert_no_panic "unpack, record too large to write" "$(cat "$W/u-late.err")"
  assert_eq "$WANT" "$(field "$W/u-late.json" "$INCOMPLETE")" \
    "unpack reports incomplete, journal_write_failed, no record and no undo id"
  assert_eq "synthetic a" "$(cat "$A/out-late/a.txt" 2>/dev/null)" "the extraction stays"
  grep -q 'no undo record was saved' "$W/u-late.err" && pass "unpack says no undo record was saved" \
    || fail "unpack does not say the record was not saved: $(head -c 400 "$W/u-late.err")"

  limited "$UNPACK" "$A/small.zip" --into "$A/out-late-text" 2>"$W/u-late-text.err" | cat >"$W/u-late.txt"; code=$?
  assert_eq 3 "$code" "the text unpack whose record cannot be written exits 3"
  [ -f "$A/out-late-text/a.txt" ] && pass "the text run's extraction stays" || fail "the text run's extraction is gone"
  grep -q 'etudes undo' "$W/u-late.txt" && fail "the text run offers an undo it does not have" \
    || pass "the text run offers no undo step"

  limited "$PACK" "$A/proj" -o "$A/late.tar.gz" --json 2>"$W/p-late.err" | cat >"$W/p-late.json"; code=$?
  assert_eq 3 "$code" "pack whose record cannot be written exits 3"
  assert_no_panic "pack, record too large to write" "$(cat "$W/p-late.err")"
  assert_eq "$WANT" "$(field "$W/p-late.json" "$INCOMPLETE")" \
    "pack reports incomplete, journal_write_failed, no record and no undo id"
  assert_eq "$(field "$W/p-late.json" 'r["details"]["sha256"]')" "$(shasum -a 256 "$A/late.tar.gz" 2>/dev/null | cut -d' ' -f1)" \
    "the archive stays, with the SHA-256 the result reports"
  grep -q 'no undo record was saved' "$W/p-late.err" && pass "pack says no undo record was saved" \
    || fail "pack does not say the record was not saved: $(head -c 400 "$W/p-late.err")"
  assert_eq 0 "$(find "$W/state" \( -name '*.journal' -o -name '*.journal.tmp' \) 2>/dev/null | wc -l | tr -d ' ')" \
    "no record and no partial record was left in the state folder"
fi

# --- 5. the ordinary run: exit 0, and undo takes it back ---------------------------
"$UNPACK" "$A/in.zip" --into "$A/out-ok" --json >"$W/u-ok.json" 2>"$W/u-ok.err"; code=$?
assert_eq 0 "$code" "unpack with a good key exits 0"
assert_eq True "$(field "$W/u-ok.json" 'r["details"]["undo"]["recorded"] and r["recovery"]["operation"] == r["details"]["undo"]["id"]')" \
  "exit 0 comes with an undo id"
"$ETUDES" undo "$(field "$W/u-ok.json" 'r["details"]["undo"]["id"]')" --json >"$W/undo-u.json" 2>"$W/undo-u.err"; code=$?
assert_eq 0 "$code" "etudes undo of that extraction exits 0"
[ ! -e "$A/out-ok" ] && pass "undo removed the extracted folder" || fail "undo left the extracted folder"
"$PACK" "$A/proj" -o "$A/ok.tar.gz" --json >"$W/p-ok.json" 2>"$W/p-ok.err"; code=$?
assert_eq 0 "$code" "pack with a good key exits 0"
assert_eq True "$(field "$W/p-ok.json" 'r["details"]["undo"]["recorded"] and r["recovery"]["operation"] == r["details"]["undo"]["id"]')" \
  "exit 0 comes with an undo id"
"$ETUDES" undo "$(field "$W/p-ok.json" 'r["details"]["undo"]["id"]')" --json >"$W/undo-p.json" 2>"$W/undo-p.err"; code=$?
assert_eq 0 "$code" "etudes undo of that archive exits 0"
[ ! -e "$A/ok.tar.gz" ] && pass "undo removed the archive" || fail "undo left the archive"
snapshot_tree "$A/proj" "$W/proj-after.txt"
assert_snapshot_eq "$W/proj-orig.txt" "$W/proj-after.txt" "the packed folder was never touched"
assert_eq "$ZIP_SHA" "$(shasum -a 256 "$A/in.zip" 2>/dev/null | cut -d' ' -f1)" "the source archive keeps its bytes"

# --- 6. files nobody can read are still undoable --------------------------------
if [ "$(id -u)" = 0 ]; then
  unproven "unreadable members are recorded" "root reads through file modes"
else
  python3 - "$A/locked.tar" <<'PY'
import io, sys, tarfile
with tarfile.open(sys.argv[1], "w") as t:
    for name, mode in (("a.txt", 0o644), ("locked.txt", 0o000), ("write-only.txt", 0o200)):
        info = tarfile.TarInfo(name)
        info.size, info.mode = 12, mode
        t.addfile(info, io.BytesIO(b"synthetic a\n"))
PY
  modes() { stat -f '%Lp' "$1/a.txt" "$1/locked.txt" "$1/write-only.txt" 2>/dev/null | tr '\n' ' '; }
  "$UNPACK" "$A/locked.tar" --into "$A/out-locked" --json >"$W/u-locked.json" 2>"$W/u-locked.err"; code=$?
  assert_eq 0 "$code" "unpack of an archive with unreadable files exits 0"
  assert_eq True "$(field "$W/u-locked.json" 'r["details"]["undo"]["recorded"] and r["recovery"]["operation"] == r["details"]["undo"]["id"]')" \
    "that exit 0 comes with an undo id"
  assert_eq "644 0 200 " "$(modes "$A/out-locked")" "the extracted files keep the archive's modes"
  cat "$A/out-locked/locked.txt" >/dev/null 2>&1 && fail "the unreadable file was left readable" \
    || pass "the unreadable file is still unreadable"
  "$ETUDES" undo "$(field "$W/u-locked.json" 'r["details"]["undo"]["id"]')" --json >"$W/undo-locked.json" 2>"$W/undo-locked.err"; code=$?
  assert_eq 0 "$code" "etudes undo of that extraction exits 0"
  [ ! -e "$A/out-locked" ] && pass "undo removed the folder with the unreadable files" || fail "undo left the folder"

  # An unreadable file that was edited is still a changed file.
  "$UNPACK" "$A/locked.tar" --into "$A/out-edited" --json >"$W/u-edited.json" 2>"$W/u-edited.err"
  chmod 600 "$A/out-edited/locked.txt" && printf 'synthetic b\n' >"$A/out-edited/locked.txt" && chmod 000 "$A/out-edited/locked.txt"
  "$ETUDES" undo "$(field "$W/u-edited.json" 'r["details"]["undo"]["id"]')" --json >"$W/undo-edited.json" 2>"$W/undo-edited.err"; code=$?
  assert_eq 3 "$code" "undo of an extraction whose unreadable file was edited exits 3"
  assert_eq output_changed "$(field "$W/undo-edited.json" 'r.get("reason")')" "that undo reports output_changed"
  assert_eq "644 0 200 " "$(modes "$A/out-edited")" "the refused undo removes nothing and leaves the modes"

  (umask 777; exec "$PACK" "$A/proj" -o "$A/sealed.tar.gz" --json) >"$W/p-sealed.json" 2>"$W/p-sealed.err"; code=$?
  assert_eq 0 "$code" "pack under umask 777 exits 0"
  assert_eq 0 "$(stat -f '%Lp' "$A/sealed.tar.gz" 2>/dev/null)" "the archive keeps the mode the umask gave it"
  "$ETUDES" undo "$(field "$W/p-sealed.json" 'r["details"]["undo"]["id"]')" --json >"$W/undo-sealed.json" 2>"$W/undo-sealed.err"; code=$?
  assert_eq 0 "$code" "etudes undo of that archive exits 0"
  [ ! -e "$A/sealed.tar.gz" ] && pass "undo removed the unreadable archive" || fail "undo left the unreadable archive"
fi
