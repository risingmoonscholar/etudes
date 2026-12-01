#!/usr/bin/env bash
# unpack --list --glob and --only, on archives built here by Python, never by
# unpack itself.
#
# 1. `--list --json --glob "*.md"` shows only the matching members and writes
#    nothing; a glob that matches nothing exits 1 and writes nothing.
# 2. `--only "docs/*.md"` extracts only the matching files, with their bytes,
#    and nothing else. Where this host can set com.apple.quarantine on the
#    archive, every extracted file and folder carries it. `--only` that
#    matches nothing exits 1 and creates no destination.
# 3. The whole archive is judged before any selection: a Zip Slip member
#    (../escape.txt) or a symlink that points outside, each OUTSIDE the
#    --only selection, still refuses the whole archive (exit 2, unsafe_input),
#    creates no destination and writes nothing outside it. Both are checked
#    for zip and for tar.
# Everything is synthetic, in a temp dir, and removed on exit.
source "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
exec </dev/null
require python3 "builds the archives and reads the JSON results" || exit 0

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
mkdir -p "$W/run"
cd "$W/run" || exit 1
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

# build ARCHIVE MEMBERS_JSON: members are [name, kind, data], kind file|dir|link.
build() {
  python3 - "$1" "$2" <<'PY'
import io, json, stat, sys, tarfile, zipfile
path, members = sys.argv[1], json.loads(sys.argv[2])
if path.endswith(".zip"):
    with zipfile.ZipFile(path, "w") as z:
        for name, kind, data in members:
            info = zipfile.ZipInfo(name)
            info.create_system = 3
            mode = {"dir": stat.S_IFDIR | 0o755, "link": stat.S_IFLNK | 0o777}.get(kind, stat.S_IFREG | 0o644)
            info.external_attr = mode << 16
            z.writestr(info, b"" if kind == "dir" else data.encode())
else:
    with tarfile.open(path, "w") as t:
        for name, kind, data in members:
            info = tarfile.TarInfo(name)
            if kind == "dir":
                info.type, info.mode = tarfile.DIRTYPE, 0o755
                t.addfile(info)
            elif kind == "link":
                info.type, info.linkname = tarfile.SYMTYPE, data
                t.addfile(info)
            else:
                body = data.encode()
                info.size, info.mode = len(body), 0o644
                t.addfile(info, io.BytesIO(body))
PY
}

# No single wrapper folder, so member paths are what the patterns see.
PROJECT='[["README.txt","file","readme"],
 ["CHANGES.md","file","changes"],
 ["NOTES.md","file","notes"],
 ["docs/guide.md","file","the guide"],
 ["docs/howto.md","file","how to"],
 ["docs/deep/notes.md","file","deep notes"],
 ["src/main.rs","file","fn main() {}"]]'
build "$W/run/p.zip" "$PROJECT" || fail "could not build p.zip"
build "$W/run/p.tar" "$PROJECT" || fail "could not build p.tar"

# --- 1. --list --glob -----------------------------------------------------------
for a in p.zip p.tar; do
  snapshot_tree "$W/run" "$W/l0.txt"
  "$UNPACK" "$W/run/$a" --list --json --glob "*.md" >"$W/list.json" 2>"$W/err"
  assert_eq 0 "$?" "$a: --list --glob '*.md' exits 0"
  assert_eq "['CHANGES.md', 'NOTES.md']" \
    "$(field "$W/list.json" 'sorted(r["details"]["paths"])')" "$a: --glob '*.md' lists the top-level .md members; * never crosses /"
  assert_eq 2 "$(field "$W/list.json" 'r["details"]["matched"]')" "$a: matched counts the two"
  "$UNPACK" "$W/run/$a" --list --json --glob "**/*.md" >"$W/deep.json" 2>"$W/err"
  assert_eq 0 "$?" "$a: --list --glob '**/*.md' exits 0"
  assert_eq "['CHANGES.md', 'NOTES.md', 'docs/deep/notes.md', 'docs/guide.md', 'docs/howto.md']" \
    "$(field "$W/deep.json" 'sorted(r["details"]["paths"])')" "$a: --glob '**/*.md' lists every .md member at any depth"
  "$UNPACK" "$W/run/$a" --list --json --glob "*.exe" >"$W/none.json" 2>"$W/err"
  assert_eq 1 "$?" "$a: a glob that matches nothing exits 1"
  assert_eq "nothing_to_do []" "$(field "$W/none.json" 'r["status"] + " " + str(r["details"]["paths"])')" \
    "$a: no match is nothing_to_do with no paths"
  snapshot_tree "$W/run" "$W/l1.txt"
  assert_snapshot_eq "$W/l0.txt" "$W/l1.txt" "$a: listing wrote nothing"
done

# --- 2. --only ------------------------------------------------------------------
QUARANTINE="0083;00000000;stress-133;"
can_quarantine=0
if command -v xattr >/dev/null 2>&1 && xattr -w com.apple.quarantine "$QUARANTINE" "$W/run/p.zip" 2>/dev/null \
    && [ "$(xattr -p com.apple.quarantine "$W/run/p.zip" 2>/dev/null)" = "$QUARANTINE" ]; then
  can_quarantine=1
fi
"$UNPACK" "$W/run/p.zip" --into "$W/run/sel" --only "docs/*.md" --json >"$W/only.json" 2>"$W/err"
assert_eq 0 "$?" "--only 'docs/*.md' exits 0"
python3 - "$W/run/sel" >"$W/sel.txt" <<'PY'
import os, sys
root = sys.argv[1]
for d, ds, fs in os.walk(root):
    for f in fs:
        p = os.path.join(d, f)
        print(os.path.relpath(p, root), open(p).read())
PY
assert_eq "$(printf 'docs/guide.md the guide\ndocs/howto.md how to')" "$(sort "$W/sel.txt")" \
  "--only extracted exactly the two matching files, with their bytes"
assert_eq 2 "$(field "$W/only.json" 'r["details"]["entries"]')" "--only reports two entries"
if [ "$can_quarantine" = 1 ]; then
  missing=""
  for p in "$W/run/sel" "$W/run/sel/docs" "$W/run/sel/docs/guide.md" "$W/run/sel/docs/howto.md"; do
    [ "$(xattr -p com.apple.quarantine "$p" 2>/dev/null)" = "$QUARANTINE" ] || missing="$missing ${p#"$W/run/"}"
  done
  assert_eq "" "$missing" "every extracted file and folder carries the archive's quarantine"
else
  unproven "every extracted file carries the archive's quarantine" "this host cannot set com.apple.quarantine"
fi
snapshot_tree "$W/run" "$W/o0.txt"
"$UNPACK" "$W/run/p.tar" --into "$W/run/nomatch" --only "*.exe" --json >"$W/nomatch.json" 2>"$W/err"
assert_eq 1 "$?" "--only that matches nothing exits 1"
assert_eq "nothing_to_do 0" "$(field "$W/nomatch.json" 'r["status"] + " " + str(r["details"]["extracted"])')" \
  "no match is nothing_to_do with nothing extracted"
[ ! -e "$W/run/nomatch" ] && pass "--only that matches nothing creates no destination" \
  || fail "--only that matches nothing created $W/run/nomatch"
snapshot_tree "$W/run" "$W/o1.txt"
assert_snapshot_eq "$W/o0.txt" "$W/o1.txt" "--only that matches nothing wrote nothing"

# --- 3. the whole archive is judged first -------------------------------------
for kind in slip link; do
  for ext in zip tar; do
    case "$kind" in
      slip) bad='["../escape.txt","file","escaped"]' ;;
      link) bad='["elsewhere","link","../../outside-target"]' ;;
    esac
    a="$W/run/$kind.$ext"
    build "$a" "[[\"docs/ok.md\",\"file\",\"fine\"],[\"other.txt\",\"file\",\"x\"],$bad]" \
      || fail "could not build $kind.$ext"
    snapshot_tree "$W/run" "$W/u0.txt"
    "$UNPACK" "$a" --into "$W/run/out-$kind-$ext" --only "docs/*.md" --json >"$W/bad.json" 2>"$W/bad.err"; code=$?
    assert_eq 2 "$code" "$kind.$ext: an unsafe member outside --only refuses the whole archive (exit 2)"
    assert_eq unsafe_input "$(field "$W/bad.json" 'r["reason"]["code"]')" "$kind.$ext: the refusal is unsafe_input"
    assert_no_panic "$kind.$ext" "$(cat "$W/bad.err")"
    [ ! -e "$W/run/out-$kind-$ext" ] && pass "$kind.$ext: no destination was created" \
      || fail "$kind.$ext: the refused archive created $W/run/out-$kind-$ext"
    [ ! -e "$W/escape.txt" ] && [ ! -e "$W/run/escape.txt" ] && pass "$kind.$ext: nothing escaped the destination" \
      || fail "$kind.$ext: escape.txt was written outside the destination"
    snapshot_tree "$W/run" "$W/u1.txt"
    assert_snapshot_eq "$W/u0.txt" "$W/u1.txt" "$kind.$ext: the refusal wrote nothing beside the archive"
  done
done
