#!/usr/bin/env bash
# A developer's and an agent's Desktop and Downloads, modelled synthetically
# (every name and byte is made up), through sweep, stash, unpack, pack and
# etudes.
#
# 1. A Desktop of agent sprawl -- .json, .jsonl, .log, .py, .html, .md, .png,
#    .patch, .result, .stdout, .sha256 and .bundle files, subfolders, hidden
#    files, names that end in a dot (report.), a sentence with a dot in it
#    (notes. linear, jira, and notion) and names with no extension -- scans
#    cleanly: exit 0, no panic, exactly the Documents, Images and Scripts
#    groups, no dotted or extensionless name in any group, hidden items
#    skipped, and nothing moved.
# 2. `sweep --plan --intent "group python scripts and markdown notes" --json`
#    runs the built-in proposer (it reads text files), saves a plan_id and
#    moves nothing. `sweep apply --plan-id ID --remember --yes` moves the
#    notes into Notes and the scripts into Scripts and saves preferences;
#    `etudes undo` then puts every file back, byte for byte, and removes the
#    folders the apply made.
# 3. In Downloads, unpack extracts a .zip, a .tgz, a .tar and a .gz, each to
#    the bytes that went in, and refuses a .dmg (exit 2, unsupported_format)
#    creating nothing. `etudes history --tool unpack --json` lists the four
#    extractions by their undo ids, reversible, naming no file. `etudes undo`
#    removes an untouched extraction and leaves its archive; it refuses
#    (exit 3, output_changed) an extraction with an edited file and one with
#    an added file, and removes nothing from either.
# 4. `pack .` inside a project folder writes ../NAME.tar.gz beside it, leaving
#    out .git and what .gitignore ignores; a second pack of the same folder
#    goes to a chosen -o path. `etudes history --tool pack --json` lists both.
#    `etudes undo` refuses (exit 3, output_changed) the archive that was
#    changed and keeps its bytes, then removes the unchanged one, and the
#    project folder is never touched.
# 5. A folder named `images` is already there and a saved preference sends
#    .pdf to `images`. The plan applies to the end. Where the volume ignores
#    case, the one folder takes all six files under its own spelling; where it
#    keeps case, `images` takes the PDFs and `Images` the PNGs. stash holds
#    the sorted items and returns them, and `etudes undo` puts every file
#    back. An intent that names a folder with a composed accent finds the
#    folder stored decomposed, where the volume treats the two as one name.
# 6. An intent that matches no file is refused and saves no plan. `pdfs into
#    Papers` takes the PDFs though a file holds the name of the PNG group's
#    folder; that group, a recovery-codes file and PDFs named tax-return-2024,
#    birth-certificate and "bank - statement" stay, a file is not put
#    inside an app whose name shares a word with it, and undo restores.
# 7. stash pop by name returns a file whose name holds an accent, typed
#    composed where the volume treats both forms as one name, and etudes
#    undo returns the rest.
# 8. A package or a project folder is one item whichever rule names it:
#    sweep's own plan leaves out the group whose folder holds a project file,
#    `--map` into a project folder or a package name is refused, a saved
#    preference that names a project folder is set aside, the apply puts
#    nothing inside either, and undo restores.
# 9. An `Images` folder the user cannot add files to (mode 555) refuses the
#    apply before anything moves (exit 2, permission_denied), and the PDFs
#    stay too, and it says to plan again; made writable, a fresh plan
#    applies and undo restores.
#    An intent with a part that matches no file names that part in
#    details.proposer.unused_intent and keeps the part that did.
# 10. On macOS, files on a FAT32 disk image mounted inside the swept folder
#    are moved across volumes (copied, flushed to disk, then removed), land
#    byte for byte, and `etudes undo` puts each back on its own volume.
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
  detach_registered_mounts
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
# files DIR: "path sha256" for every regular file under DIR, sorted.
files() {
  python3 - "$1" <<'PY'
import hashlib, os, sys
root = sys.argv[1]
rows = []
for d, ds, fs in os.walk(root):
    for f in fs:
        p = os.path.join(d, f)
        if os.path.isfile(p) and not os.path.islink(p):
            rows.append(f"{os.path.relpath(p, root)} {hashlib.sha256(open(p, 'rb').read()).hexdigest()}")
print("\n".join(sorted(rows)))
PY
}

# --- the Desktop --------------------------------------------------------------
D="$W/Desktop"
mkdir -p "$D/run-logs/inner" "$D/old screenshots" "$D/.agent-cache"
for name in "report." "draft." "trace." "note." "notes. linear, jira, and notion" \
            "Makefile-ish" "README-plain"; do
  printf 'synthetic text for %s\n' "$name" >"$D/$name"
done
printf 'hidden setting\n' >"$D/.agent-config"
printf 'hidden cache\n' >"$D/.agent-cache/blob"
printf 'inner log\n' >"$D/run-logs/inner/a.log"
printf 'PNGold' >"$D/old screenshots/shot-0.png"
for i in 1 2 3; do
  printf '{"run":%d,"ok":true}\n' "$i" >"$D/run-$i.json"
  printf '{"event":"tool_call","n":%d}\n' "$i" >"$D/events-$i.jsonl"
  printf 'agent log line %d\n' "$i" >"$D/agent-$i.log"
  printf 'import sys\nprint("python script %d")\n' "$i" >"$D/script_$i.py"
  printf '<!doctype html><title>page %d</title>\n' "$i" >"$D/page-$i.html"
  printf '# Meeting note %d\n\nmarkdown notes for the week\n' "$i" >"$D/note-$i.md"
  printf '\x89PNG synthetic %d' "$i" >"$D/shot-$i.png"
  printf 'diff --git a/x b/x\n+line %d\n' "$i" >"$D/fix-$i.patch"
  printf 'result %d\n' "$i" >"$D/task-$i.result"
  printf 'stdout %d\n' "$i" >"$D/task-$i.stdout"
  printf '%064d  file-%d\n' 0 "$i" >"$D/file-$i.sha256"
  printf 'git bundle %d\n' "$i" >"$D/repo-$i.bundle"
done
D=$(cd "$D" && pwd -P)
find "$D" -mindepth 1 -exec python3 -c 'import os,sys,time
t=time.time()-864000
[os.utime(p,(t,t),follow_symlinks=False) for p in sys.argv[1:]]' {} +
snapshot_tree "$D" "$W/desk-orig.txt"
ODD='["report.", "draft.", "trace.", "note.", "notes. linear, jira, and notion", "Makefile-ish", "README-plain"]'

# --- 1. the scan ----------------------------------------------------------------
"$SWEEP" "$D" --json >"$W/scan.json" 2>"$W/scan.err"; code=$?
assert_eq 0 "$code" "a scan of the agent Desktop exits 0"
assert_no_panic "scan" "$(cat "$W/scan.err")"
"$SWEEP" "$D" >"$W/scan.txt" 2>"$W/scan-text.err"; code=$?
assert_eq 0 "$code" "the text scan exits 0"
assert_no_panic "text scan" "$(cat "$W/scan.txt" "$W/scan-text.err")"
assert_eq "[('Documents', 6), ('Images', 3), ('Scripts', 3)]" \
  "$(field "$W/scan.json" 'sorted((g["name"], g["count"]) for g in r["details"]["groups"])')" \
  "the scan proposes exactly Documents 6, Images 3 and Scripts 3"
assert_eq "[]" "$(field "$W/scan.json" "sorted(m for g in r['details']['groups'] for m in g['members'] if m.rsplit('/', 1)[-1] in $ODD)")" \
  "no dotted or extensionless name is in any group"
assert_eq "[]" "$(field "$W/scan.json" "sorted(m for g in r['details']['groups'] for m in g['members'] if '/.' in m or '/run-logs/' in m or '/old screenshots/' in m)")" \
  "no hidden item and nothing inside a subfolder is in any group"
assert_eq "[]" "$(field "$W/scan.json" 'sorted(k for k in r["details"]["left_alone"]["unknown_extensions"] if not k or " " in k or "," in k)')" \
  "a trailing dot or the tail of a sentence is not counted as an extension"
assert_eq 2 "$(field "$W/scan.json" 'r["details"]["skipped"]["hidden"]')" \
  "the hidden file and the hidden folder are skipped"
if grep -qE '^  (Documents|Images|Scripts) ' "$W/scan.txt" && \
   ! grep -qE '^  [^ ]*(linear|jira|notion|report\.|draft\.)' "$W/scan.txt"; then
  pass "the text scan shows the three groups and no group named after an odd name"
else
  fail "the text scan shows a bogus group or lost the real ones: $(head -c 600 "$W/scan.txt")"
fi
snapshot_tree "$D" "$W/desk-after-scan.txt"
assert_snapshot_eq "$W/desk-orig.txt" "$W/desk-after-scan.txt" "the scans moved nothing"

# --- 2. the built-in proposer, a plan id, --remember and etudes undo ------------
INTENT="group python scripts and markdown notes"
"$SWEEP" "$D" --plan --intent "$INTENT" --json >"$W/plan.json" 2>"$W/plan.err"; code=$?
assert_eq 0 "$code" "sweep --plan --intent saves a plan"
assert_no_panic "plan" "$(cat "$W/plan.err")"
ID=$(field "$W/plan.json" 'r["details"]["plan_id"]')
case "$ID" in p-????????????????) pass "the plan id is p- and 16 hex digits" ;; *) fail "odd plan id '$ID'" ;; esac
assert_eq "$INTENT" "$(field "$W/plan.json" 'r["details"].get("intent")')" "the plan records the intent"
assert_eq "builtin True True" \
  "$(field "$W/plan.json" '(lambda p: " ".join(map(str, (p["name"], p["used"], p["content_files_read"] >= 1))))(r["details"]["proposer"])')" \
  "the built-in proposer ran and read the start of some text files"
assert_eq "['note-1.md', 'note-2.md', 'note-3.md']" \
  "$(field "$W/plan.json" 'sorted(m.rsplit("/", 1)[-1] for g in r["details"]["groups"] if g["name"] == "Notes" for m in g["members"] if m.endswith(".md"))')" \
  "the markdown notes are planned into Notes"
assert_eq "['script_1.py', 'script_2.py', 'script_3.py']" \
  "$(field "$W/plan.json" 'sorted(m.rsplit("/", 1)[-1] for g in r["details"]["groups"] if g["name"] == "Scripts" for m in g["members"])')" \
  "the python scripts are planned into Scripts"
assert_eq "[]" "$(field "$W/plan.json" "sorted(m for g in r['details']['groups'] for m in g['members'] if '/.' in m)")" \
  "no hidden item is in the plan"
snapshot_tree "$D" "$W/desk-after-plan.txt"
assert_snapshot_eq "$W/desk-orig.txt" "$W/desk-after-plan.txt" "planning with the proposer moved nothing"

"$SWEEP" apply --plan-id "$ID" --remember --yes --json >"$W/apply.json" 2>"$W/apply.err"; code=$?
assert_eq 0 "$code" "apply --plan-id --remember --yes exits 0"
assert_no_panic "apply" "$(cat "$W/apply.err")"
for f in Notes/note-1.md Notes/note-2.md Notes/note-3.md Scripts/script_1.py Scripts/script_3.py; do
  [ -f "$D/$f" ] || fail "the apply did not put $f in place"
done
[ -f "$D/Notes/note-2.md" ] && [ -f "$D/Scripts/script_2.py" ] && \
  pass "the apply moved the notes into Notes and the scripts into Scripts"
[ -f "$D/.agent-config" ] && [ -f "$D/.agent-cache/blob" ] && [ -f "$D/run-logs/inner/a.log" ] && \
  pass "the hidden items and the subfolder's contents stayed" || fail "a hidden item or a subfolder file moved"
PREFS=$(find "$W/home" "$W/state" -name 'sweep-preferences.toml' -type f 2>/dev/null | head -1)
[ -n "$PREFS" ] && [ -s "$PREFS" ] && pass "--remember saved sweep-preferences.toml" \
  || fail "--remember saved no preferences"
snapshot_tree "$D" "$W/desk-after-apply.txt"
assert_snapshot_ne "$W/desk-orig.txt" "$W/desk-after-apply.txt" "the apply changed the Desktop"
"$ETUDES" undo --json >"$W/undo-sweep.json" 2>"$W/undo-sweep.err"; code=$?
assert_eq 0 "$code" "etudes undo of the sweep exits 0"
assert_no_panic "etudes undo of the sweep" "$(cat "$W/undo-sweep.err")"
assert_eq "sweep undo done" "$(field "$W/undo-sweep.json" 'r["scope"]["tool"] + " " + r["scope"]["operation"] + " " + r["status"]')" \
  "etudes undo reversed the newest operation, the sweep"
snapshot_tree "$D" "$W/desk-after-undo.txt"
assert_snapshot_eq "$W/desk-orig.txt" "$W/desk-after-undo.txt" \
  "etudes undo put every file back byte for byte and removed the folders the apply made"

# --- 3. the Downloads archive zoo -----------------------------------------------
DL="$W/Downloads"
mkdir -p "$DL"
DL=$(cd "$DL" && pwd -P)
python3 - "$DL" "$W/expected" <<'PY'
import gzip, io, os, stat, sys, tarfile, zipfile
dl, expected = sys.argv[1], sys.argv[2]
os.makedirs(expected)
members = {
    "agent-run.zip": {"agent-run/transcript.jsonl": b'{"role":"tool"}\n',
                      "agent-run/notes/summary.md": b"# Summary\n",
                      "agent-run/report.": b"a trailing dot\n"},
    "logs.tgz": {"logs/build.log": b"build ok\n", "logs/test/unit.stdout": b"1 passed\n"},
    "traces.tar": {"traces/trace-1.json": b'{"span":1}\n', "traces/trace-2.json": b'{"span":2}\n'},
}
for archive, files in members.items():
    path = os.path.join(dl, archive)
    if archive.endswith(".zip"):
        with zipfile.ZipFile(path, "w") as z:
            for name, data in files.items():
                info = zipfile.ZipInfo(name)
                info.create_system = 3
                info.external_attr = (stat.S_IFREG | 0o644) << 16
                z.writestr(info, data)
    else:
        with tarfile.open(path, "w:gz" if archive.endswith(".tgz") else "w") as t:
            for name, data in files.items():
                info = tarfile.TarInfo(name)
                info.size, info.mode = len(data), 0o644
                t.addfile(info, io.BytesIO(data))
    root = os.path.join(expected, archive.split(".")[0])
    for name, data in files.items():
        rel = name.split("/", 1)[1]
        os.makedirs(os.path.dirname(os.path.join(root, rel)), exist_ok=True)
        open(os.path.join(root, rel), "wb").write(data)
with gzip.open(os.path.join(dl, "session.jsonl.gz"), "wb") as g:
    g.write(b'{"session":"synthetic"}\n')
os.makedirs(os.path.join(expected, "session.jsonl"))
open(os.path.join(expected, "session.jsonl", "session.jsonl"), "wb").write(b'{"session":"synthetic"}\n')
# A disk image header is not an archive unpack reads.
open(os.path.join(dl, "Installer.dmg"), "wb").write(b"koly" + b"\0" * 508)
PY
cd "$DL" || exit 1
for pair in "agent-run.zip:agent-run" "logs.tgz:logs" "traces.tar:traces" "session.jsonl.gz:session.jsonl"; do
  a=${pair%%:*}; dest=${pair#*:}
  "$UNPACK" "$a" --json >"$W/u-$dest.json" 2>"$W/u-$dest.err"; code=$?
  assert_eq 0 "$code" "unpack extracts $a"
  assert_no_panic "unpack $a" "$(cat "$W/u-$dest.err")"
  if [ "$(files "$DL/$dest")" = "$(files "$W/expected/$dest")" ]; then
    pass "$a extracted to exactly the bytes that went in"
  else
    fail "$a extracted to different files: $(diff <(files "$W/expected/$dest") <(files "$DL/$dest") | head -c 300)"
  fi
  assert_eq True "$(field "$W/u-$dest.json" 'r["details"]["undo"]["recorded"]')" "unpack of $a recorded an undo record"
  field "$W/u-$dest.json" 'r["details"]["undo"]["id"]' >"$W/uid-$dest"
done
snapshot_tree "$DL" "$W/dl-before-dmg.txt"
"$UNPACK" Installer.dmg --json >"$W/u-dmg.json" 2>"$W/u-dmg.err"; code=$?
assert_eq 2 "$code" "unpack refuses the .dmg (exit 2)"
assert_eq unsupported_format "$(field "$W/u-dmg.json" 'r["reason"]["code"]')" "the .dmg refusal is unsupported_format"
assert_no_panic "unpack dmg" "$(cat "$W/u-dmg.err")"
snapshot_tree "$DL" "$W/dl-after-dmg.txt"
assert_snapshot_eq "$W/dl-before-dmg.txt" "$W/dl-after-dmg.txt" "the .dmg refusal created nothing"

"$ETUDES" history --tool unpack --json >"$W/hist-unpack.json" 2>"$W/hist.err"; code=$?
assert_eq 0 "$code" "etudes history --tool unpack --json exits 0"
assert_eq "$(cat "$W"/uid-* | sort | tr '\n' ' ')" \
  "$(field "$W/hist-unpack.json" '" ".join(sorted(o["id"] for o in r["operations"])) + " "')" \
  "history lists exactly the four extractions by their undo ids"
assert_eq "['unpack'] [True]" \
  "$(field "$W/hist-unpack.json" 'str(sorted(set(o["tool"] for o in r["operations"]))) + " " + str(sorted(set(o["reversible"] for o in r["operations"])))')" \
  "every listed record is an unpack that can still be reversed"
leak=$(grep -l -e 'agent-run' -e 'transcript' -e 'traces' -e 'Downloads' "$W/hist-unpack.json" 2>/dev/null || true)
assert_eq "" "$leak" "history names no file and no folder"

# An untouched extraction is removed; its archive stays.
ZIP_SHA=$(shasum -a 256 "$DL/agent-run.zip" | cut -d' ' -f1)
"$ETUDES" undo "$(cat "$W/uid-agent-run")" --json >"$W/undo-zip.json" 2>"$W/undo-zip.err"; code=$?
assert_eq 0 "$code" "etudes undo of the untouched zip extraction exits 0"
[ ! -e "$DL/agent-run" ] && pass "undo removed the untouched extraction" || fail "undo left the zip's extraction"
assert_eq "$ZIP_SHA" "$(shasum -a 256 "$DL/agent-run.zip" | cut -d' ' -f1)" "the zip itself is unchanged"
"$ETUDES" undo "$(cat "$W/uid-session.jsonl")" --json >"$W/undo-gz.json" 2>"$W/undo-gz.err"; code=$?
assert_eq 0 "$code" "etudes undo of the untouched .gz extraction exits 0"
[ ! -e "$DL/session.jsonl" ] && [ -f "$DL/session.jsonl.gz" ] && pass "undo removed the .gz extraction and kept the .gz" \
  || fail "undo of the .gz extraction left it or removed the .gz"

# An edited file and an added file each stop the undo.
printf 'edited by the user\n' >"$DL/traces/trace-1.json"
printf 'my own notes\n' >"$DL/logs/mine.md"
for dest in traces logs; do
  snapshot_tree "$DL/$dest" "$W/$dest-before-undo.txt"
  "$ETUDES" undo "$(cat "$W/uid-$dest")" --json >"$W/undo-$dest.json" 2>"$W/undo-$dest.err"; code=$?
  assert_eq 3 "$code" "etudes undo of the changed $dest extraction refuses (exit 3)"
  assert_eq output_changed "$(field "$W/undo-$dest.json" 'r.get("reason")')" "the $dest refusal is output_changed"
  assert_no_panic "undo $dest" "$(cat "$W/undo-$dest.err")"
  snapshot_tree "$DL/$dest" "$W/$dest-after-undo.txt"
  assert_snapshot_eq "$W/$dest-before-undo.txt" "$W/$dest-after-undo.txt" "the refused undo removed nothing from $dest"
done
[ "$(cat "$DL/traces/trace-1.json")" = "edited by the user" ] && pass "the edited file keeps the user's bytes" \
  || fail "the edited extracted file lost the user's bytes"
[ -f "$DL/logs/mine.md" ] && pass "the file the user added is still there" || fail "the user's added file is gone"

# --- 4. pack . and pack -o, history and undo -------------------------------------
K="$DL/agent-kit"
mkdir -p "$K/src" "$K/.git/objects" "$K/out"
printf 'def main():\n    return 0\n' >"$K/src/main.py"
printf '# agent kit\n' >"$K/README.md"
printf '*.log\nout/\n' >"$K/.gitignore"
printf 'noise\n' >"$K/debug.log"
printf 'artifact\n' >"$K/out/build.bin"
printf 'ref: refs/heads/main\n' >"$K/.git/HEAD"
snapshot_tree "$K" "$W/kit-orig.txt"
(cd "$K" && "$PACK" . --json >"$W/pack-dot.json" 2>"$W/pack-dot.err"); code=$?
assert_eq 0 "$code" "pack . inside the project exits 0"
assert_no_panic "pack ." "$(cat "$W/pack-dot.err")"
[ -f "$DL/agent-kit.tar.gz" ] && pass "pack . wrote ../agent-kit.tar.gz beside the project" \
  || fail "pack . did not write ../agent-kit.tar.gz"
[ -z "$(find "$K" -name '*.tar.gz' 2>/dev/null)" ] && pass "pack . wrote nothing inside the project" \
  || fail "pack . left an archive inside the project"
assert_eq "$DL/agent-kit.tar.gz" "$(field "$W/pack-dot.json" 'r["details"]["archive"]')" "pack . reports the archive beside the project"
assert_eq "['.gitignore', 'README.md', 'src/main.py']" \
  "$(field "$W/pack-dot.json" 'sorted(f["path"] for f in r["details"]["files"])')" \
  "pack . leaves out .git and what .gitignore ignores"
python3 - "$DL/agent-kit.tar.gz" <<'PY' && pass "the archive's own members hold no .git, out/ or .log" || fail "the archive holds .git, out/ or a .log"
import sys, tarfile
names = [m.name for m in tarfile.open(sys.argv[1])]
sys.exit(1 if any(".git/" in n or n.startswith("out/") or n.endswith(".log") for n in names) else 0)
PY
mkdir -p "$W/shelf"
"$PACK" "$K" -o "$W/shelf/kit-copy.tar.gz" --json >"$W/pack-o.json" 2>"$W/pack-o.err"; code=$?
assert_eq 0 "$code" "pack DIR -o PATH exits 0"
P1=$(field "$W/pack-dot.json" 'r["details"]["undo"]["id"]')
P2=$(field "$W/pack-o.json" 'r["details"]["undo"]["id"]')
"$ETUDES" history --tool pack --json >"$W/hist-pack.json" 2>"$W/hist.err"; code=$?
assert_eq 0 "$code" "etudes history --tool pack --json exits 0"
assert_eq "$P2 $P1" "$(field "$W/hist-pack.json" '" ".join(o["id"] for o in r["operations"])')" \
  "history lists both packs, newest first"
assert_eq "['pack']" "$(field "$W/hist-pack.json" 'sorted(set(o["tool"] for o in r["operations"]))')" \
  "--tool pack lists only pack records"

printf 'appended' >>"$W/shelf/kit-copy.tar.gz"
CHANGED_SHA=$(shasum -a 256 "$W/shelf/kit-copy.tar.gz" | cut -d' ' -f1)
"$ETUDES" undo "$P2" --json >"$W/undo-p2.json" 2>"$W/undo-p2.err"; code=$?
assert_eq 3 "$code" "etudes undo of the changed archive refuses (exit 3)"
assert_eq output_changed "$(field "$W/undo-p2.json" 'r.get("reason")')" "the refusal is output_changed"
assert_eq "$CHANGED_SHA" "$(shasum -a 256 "$W/shelf/kit-copy.tar.gz" 2>/dev/null | cut -d' ' -f1)" \
  "the changed archive keeps its bytes"
"$ETUDES" undo "$P1" --json >"$W/undo-p1.json" 2>"$W/undo-p1.err"; code=$?
assert_eq 0 "$code" "etudes undo of the unchanged archive exits 0"
[ ! -e "$DL/agent-kit.tar.gz" ] && pass "undo removed the unchanged archive" || fail "undo left the unchanged archive"
snapshot_tree "$K" "$W/kit-after.txt"
assert_snapshot_eq "$W/kit-orig.txt" "$W/kit-after.txt" "the packed project was never touched"

# --- 5. a folder under another spelling, through sweep, stash and etudes undo ---
# What a volume does with `images` and `Images` is looked at, not assumed: one
# folder where case is ignored (the macOS default), two where it is kept.
S="$W/spelling"; mkdir -p "$S/images"
for i in 1 2 3; do
  printf 'pdf %d\n' "$i" >"$S/report-$i.pdf"
  printf 'png %d\n' "$i" >"$S/picture-$i.png"
done
S=$(cd "$S" && pwd -P)
: >"$S/.probe"
if [ -e "$S/.PROBE" ]; then FOLDS=yes; else FOLDS=no; fi
rm -f "$S/.probe"
[ "$FOLDS" = yes ] || mkdir "$S/Images"
find "$S" -mindepth 1 -exec python3 -c 'import os,sys,time
t=time.time()-864000
[os.utime(p,(t,t),follow_symlinks=False) for p in sys.argv[1:]]' {} +
export ETUDE_STATE_DIR="$W/state-spelling"
mkdir -p "$ETUDE_STATE_DIR"
printf 'schema_version = 1\n\n[[rules]]\nextension = "pdf"\naction = "move"\nfolder = "images"\n' \
  >"$ETUDE_STATE_DIR/sweep-preferences.toml"
chmod 600 "$ETUDE_STATE_DIR/sweep-preferences.toml"
snapshot_tree "$S" "$W/spelling-orig.txt"
# names DIR: the sorted names directly inside DIR.
names() { python3 -c 'import os,sys;print(sorted(os.listdir(sys.argv[1])))' "$1"; }

"$SWEEP" "$S" --plan --json >"$W/plan5.json" 2>"$W/plan5.err"; code=$?
assert_eq 0 "$code" "a plan with a saved folder in another case is made"
assert_no_panic "spelling plan" "$(cat "$W/plan5.err")"
ID5=$(field "$W/plan5.json" 'r["details"]["plan_id"]')
"$SWEEP" apply --plan-id "$ID5" --yes --json >"$W/apply5.json" 2>"$W/apply5.err"; code=$?
assert_eq 0 "$code" "the apply runs to the end, with no stop part way"
assert_no_panic "spelling apply" "$(cat "$W/apply5.err")"
if [ "$FOLDS" = yes ]; then
  assert_eq "['picture-1.png', 'picture-2.png', 'picture-3.png', 'report-1.pdf', 'report-2.pdf', 'report-3.pdf']" \
    "$(names "$S/images")" "where case is ignored, the one folder takes all six files under its own spelling"
  assert_eq "['images']" "$(names "$S")" "and no second folder is made"
else
  assert_eq "['report-1.pdf', 'report-2.pdf', 'report-3.pdf']" "$(names "$S/images")" \
    "where case is kept, the saved folder takes only the files its preference names"
  assert_eq "['picture-1.png', 'picture-2.png', 'picture-3.png']" "$(names "$S/Images")" \
    "and the built-in folder keeps its own files"
fi
snapshot_tree "$S" "$W/spelling-sorted.txt"

# stash takes the sorted folder away and brings it back as it was.
"$STASH" "$S" >"$W/stash5.out" 2>"$W/stash5.err"; code=$?
assert_eq 0 "$code" "stash holds the sorted folder's items"
"$STASH" pop "$S" >"$W/pop5.out" 2>"$W/pop5.err"; code=$?
assert_eq 0 "$code" "stash pop returns them"
snapshot_tree "$S" "$W/spelling-popped.txt"
assert_snapshot_eq "$W/spelling-sorted.txt" "$W/spelling-popped.txt" "the folders came back under the same spelling"

U5=$(field "$W/apply5.json" 'r["recovery"]["operation"]')
"$ETUDES" undo "$U5" --json >"$W/undo5.json" 2>"$W/undo5.err"; code=$?
assert_eq 0 "$code" "etudes undo takes the sweep back"
snapshot_tree "$S" "$W/spelling-undone.txt"
assert_snapshot_eq "$W/spelling-orig.txt" "$W/spelling-undone.txt" "every file is back where it was, and the folder that was there stays"

# An intent typed with a composed accent finds a folder stored decomposed.
A="$W/accent"; DEC=$(printf 'Cafe\314\201'); COM=$(printf 'Caf\303\251')
mkdir -p "$A/$DEC"
for i in 1 2 3; do printf 'pdf %d\n' "$i" >"$A/report-$i.pdf"; done
A=$(cd "$A" && pwd -P)
if [ -d "$A/$COM" ]; then ONE=yes; else ONE=no; fi
find "$A" -mindepth 1 -exec python3 -c 'import os,sys,time
t=time.time()-864000
[os.utime(p,(t,t),follow_symlinks=False) for p in sys.argv[1:]]' {} +
"$SWEEP" "$A" --plan --intent "report into $COM" --json >"$W/plan6.json" 2>"$W/plan6.err"; code=$?
assert_eq 0 "$code" "an intent that names the folder with a composed accent is planned, not refused"
ID6=$(field "$W/plan6.json" 'r["details"]["plan_id"]')
"$SWEEP" apply --plan-id "$ID6" --yes --json >"$W/apply6.json" 2>"$W/apply6.err"; code=$?
assert_eq 0 "$code" "and it applies"
if [ "$ONE" = yes ]; then
  assert_eq "['report-1.pdf', 'report-2.pdf', 'report-3.pdf']" "$(names "$A/$DEC")" \
    "where the two accents are one name, the folder there takes the files as it is spelled"
  assert_eq 1 "$(python3 -c 'import os,sys;print(len(os.listdir(sys.argv[1])))' "$A")" "and no second folder is made"
else
  assert_eq "['report-1.pdf', 'report-2.pdf', 'report-3.pdf']" "$(names "$A/$COM")" \
    "where the two accents are two names, the folder the intent wrote takes the files"
  assert_eq "[]" "$(names "$A/$DEC")" "and the other folder is left alone"
fi

# 6. What a second agent session on a messy folder found.
D="$W/found"; mkdir -p "$D"
for i in 1 2 3; do
  printf 'pdf %d\n' "$i" >"$D/scan-$i.pdf"
  printf 'png %d\n' "$i" >"$D/shot-$i.png"
done
printf 'codes\n' >"$D/github-recovery-codes.txt"
printf 'record\n' >"$D/tax-return-2024.pdf"
printf 'record\n' >"$D/birth-certificate.pdf"
printf 'record\n' >"$D/bank - statement.pdf"
printf 'a file, not a folder\n' >"$D/Images"
mkdir -p "$D/Fake Tool.app/Contents"; printf 'x\n' >"$D/tool.xyz"
D=$(cd "$D" && pwd -P)
find "$D" -mindepth 1 -exec python3 -c 'import os,sys,time
t=time.time()-864000
[os.utime(p,(t,t),follow_symlinks=False) for p in sys.argv[1:]]' {} +
snapshot_tree "$D" "$W/found-orig.txt"

"$SWEEP" "$D" --plan --intent "invoices into Finance" --json >"$W/plan7.json" 2>"$W/plan7.err"; code=$?
assert_eq 2 "$code" "an intent that matches no file is refused"
assert_eq refused "$(field "$W/plan7.json" 'r["status"]')" "and says so"
assert_eq False "$(field "$W/plan7.json" '"plan_id" in r.get("details", {})')" "and saves no plan to apply by mistake"
assert_no_panic "unmatched intent" "$(cat "$W/plan7.err")"

"$SWEEP" "$D" --plan --intent "pdfs into Papers" --json >"$W/plan8.json" 2>"$W/plan8.err"; code=$?
assert_eq 0 "$code" "an intent names files by kind, and a file holding another group's folder name does not refuse it"
ID8=$(field "$W/plan8.json" 'r["details"]["plan_id"]')
"$SWEEP" apply --plan-id "$ID8" --yes --json >"$W/apply8.json" 2>"$W/apply8.err"; code=$?
assert_eq 0 "$code" "and the plan applies"
assert_eq "['scan-1.pdf', 'scan-2.pdf', 'scan-3.pdf']" "$(names "$D/Papers")" "the PDFs are in the folder the intent named"
assert_eq "['Fake Tool.app', 'Images', 'Papers', 'bank - statement.pdf', 'birth-certificate.pdf', 'github-recovery-codes.txt', 'shot-1.png', 'shot-2.png', 'shot-3.png', 'tax-return-2024.pdf', 'tool.xyz']" "$(names "$D")" \
  "the recovery codes, the hyphenated tax, identity and bank records and the blocked group stay where they were"
assert_eq "['Contents']" "$(names "$D/Fake Tool.app")" "and no file is put inside the app that shares a word with its name"
U8=$(field "$W/apply8.json" 'r["recovery"]["operation"]')
"$ETUDES" undo "$U8" --json >"$W/undo8.json" 2>"$W/undo8.err"; code=$?
assert_eq 0 "$code" "etudes undo takes it back"
snapshot_tree "$D" "$W/found-undone.txt"
assert_snapshot_eq "$W/found-orig.txt" "$W/found-undone.txt" "every file is back where it was"

# 7. stash pop by name finds a file stored with a decomposed accent when the
#    name is typed composed, where the volume treats the two as one name.
P="$W/popname"; mkdir -p "$P"
printf 'menu\n' >"$P/$(printf 'Cafe\314\201') menu.txt"; printf 'b\n' >"$P/b.txt"
P=$(cd "$P" && pwd -P)
if [ "$ONE" = yes ]; then TYPED="$COM menu.txt"; else TYPED="$DEC menu.txt"; fi
snapshot_tree "$P" "$W/popname-orig.txt"
"$STASH" "$P" --json >"$W/stash7.json" 2>"$W/stash7.err"; code=$?
assert_eq 0 "$code" "stash holds a file with an accent in its name"
SID=$(field "$W/stash7.json" 'r["details"]["stash_id"]')
"$STASH" pop "$SID" "$TYPED" >"$W/pop7.out" 2>"$W/pop7.err"; code=$?
assert_eq 0 "$code" "stash pop by name returns it under the name as typed"
"$ETUDES" undo "$SID" --json >"$W/undo7.json" 2>"$W/undo7.err"; code=$?
assert_eq 0 "$code" "etudes undo returns the rest"
snapshot_tree "$P" "$W/popname-back.txt"
assert_snapshot_eq "$W/popname-orig.txt" "$W/popname-back.txt" "both files are back under the names they had"

# 8. A package or a project folder is one item, whichever rule names it.
U="$W/units"; mkdir -p "$U/Documents" "$U/ledger" "$U/Fake Tool.app/Contents"
printf '{}\n' >"$U/Documents/package.json"; printf '[package]\n' >"$U/ledger/Cargo.toml"
for i in 1 2 3; do
  printf 'pdf %d\n' "$i" >"$U/scan-$i.pdf"
  printf 'png %d\n' "$i" >"$U/shot-$i.png"
  printf 'xyz %d\n' "$i" >"$U/entry-$i.xyz"
done
U=$(cd "$U" && pwd -P)
find "$U" -mindepth 1 -exec python3 -c 'import os,sys,time
t=time.time()-864000
[os.utime(p,(t,t),follow_symlinks=False) for p in sys.argv[1:]]' {} +
export ETUDE_STATE_DIR="$W/state-units"
mkdir -p "$ETUDE_STATE_DIR"
snapshot_tree "$U" "$W/units-orig.txt"

"$SWEEP" "$U" --plan --no-memory >"$W/plan9.out" 2>"$W/plan9.err"; code=$?
assert_eq 0 "$code" "a scan beside a Documents folder that is a project still plans"
case "$(cat "$W/plan9.out")" in
  *"Documents here is a package or a project folder"*) pass "and says why the PDFs stay instead of saying they would move" ;;
  *) fail "the scan does not say why the PDFs stay" ;;
esac
for folder in "ledger" "Fake Tool.app" "Deck.key"; do
  "$SWEEP" "$U" --plan --no-memory --map "xyz=$folder" --json >"$W/plan10.json" 2>"$W/plan10.err"; code=$?
  assert_eq 2 "$code" "--map into $folder is refused"
  case "$(cat "$W/plan10.err")" in
    *"one item"*) pass "and the refusal says $folder is one item" ;;
    *) fail "the refusal of --map into $folder does not say it is one item" ;;
  esac
done
printf 'schema_version = 1\n\n[[rules]]\nextension = "pdf"\naction = "move"\nfolder = "ledger"\n' \
  >"$ETUDE_STATE_DIR/sweep-preferences.toml"
chmod 600 "$ETUDE_STATE_DIR/sweep-preferences.toml"
"$SWEEP" "$U" --plan --json >"$W/plan11.json" 2>"$W/plan11.err"; code=$?
assert_eq 0 "$code" "a saved preference that names a project folder does not refuse the plan"
assert_eq 1 "$(field "$W/plan11.json" 'r["details"]["memory"]["set_aside"]')" "the rule is set aside here"
assert_eq "['Images']" "$(field "$W/plan11.json" 'sorted(g["name"] for g in r["details"]["groups"])')" \
  "and the plan holds only the group whose folder is not a project"
ID11=$(field "$W/plan11.json" 'r["details"]["plan_id"]')
"$SWEEP" apply --plan-id "$ID11" --yes --json >"$W/apply11.json" 2>"$W/apply11.err"; code=$?
assert_eq 0 "$code" "and the plan applies"
assert_eq "['Cargo.toml']" "$(names "$U/ledger")" "nothing is put inside the project the preference named"
assert_eq "['package.json']" "$(names "$U/Documents")" "nothing is put inside the Documents project"
assert_eq "['Contents']" "$(names "$U/Fake Tool.app")" "nothing is put inside the app"
assert_eq "['shot-1.png', 'shot-2.png', 'shot-3.png']" "$(names "$U/Images")" "the PNGs moved into Images"
U11=$(field "$W/apply11.json" 'r["recovery"]["operation"]')
"$ETUDES" undo "$U11" --json >"$W/undo11.json" 2>"$W/undo11.err"; code=$?
assert_eq 0 "$code" "etudes undo takes it back"
snapshot_tree "$U" "$W/units-undone.txt"
assert_snapshot_eq "$W/units-orig.txt" "$W/units-undone.txt" "every file is back where it was"

# 9. A destination that takes no new files refuses before anything moves.
R="$W/readonly"; mkdir -p "$R/Images"
for i in 1 2 3; do
  printf 'pdf %d\n' "$i" >"$R/paper-$i.pdf"
  printf 'png %d\n' "$i" >"$R/pic-$i.png"
done
R=$(cd "$R" && pwd -P)
find "$R" -mindepth 1 -exec python3 -c 'import os,sys,time
t=time.time()-864000
[os.utime(p,(t,t),follow_symlinks=False) for p in sys.argv[1:]]' {} +
export ETUDE_STATE_DIR="$W/state-readonly"
mkdir -p "$ETUDE_STATE_DIR"
snapshot_tree "$R" "$W/ro-orig.txt"
chmod 555 "$R/Images"
"$SWEEP" "$R" --plan --json >"$W/plan12.json" 2>"$W/plan12.err"; code=$?
assert_eq 0 "$code" "a folder with a read-only Images folder plans"
ID12=$(field "$W/plan12.json" 'r["details"]["plan_id"]')
if [ "$(id -u)" = 0 ]; then
  pass "running as root: every folder takes files, so there is no refusal to see"
else
  "$SWEEP" apply --plan-id "$ID12" --yes --json >"$W/apply12.json" 2>"$W/apply12.err"; code=$?
  assert_eq 2 "$code" "an apply into a read-only Images folder is refused"
  assert_eq permission_denied "$(field "$W/apply12.json" 'r["reason"]["code"]')" "the reason is permission_denied"
  case "$(cat "$W/apply12.err")" in
    *"Nothing was moved"*"then plan and apply again"*) pass "and it says nothing was moved and to plan again" ;;
    *) fail "the refusal does not say nothing was moved and to plan again" ;;
  esac
  chmod 755 "$R/Images"
  snapshot_tree "$R" "$W/ro-refused.txt"
  assert_snapshot_eq "$W/ro-orig.txt" "$W/ro-refused.txt" "nothing moved, the PDFs included"
fi
chmod 755 "$R/Images"
"$SWEEP" "$R" --plan --json >"$W/plan12b.json" 2>"$W/plan12b.err"; code=$?
assert_eq 0 "$code" "made writable, a fresh plan is saved"
ID12=$(field "$W/plan12b.json" 'r["details"]["plan_id"]')
"$SWEEP" apply --plan-id "$ID12" --yes --json >"$W/apply12b.json" 2>"$W/apply12b.err"; code=$?
assert_eq 0 "$code" "and it applies"
assert_eq "['pic-1.png', 'pic-2.png', 'pic-3.png']" "$(names "$R/Images")" "the PNGs moved into Images"
U12=$(field "$W/apply12b.json" 'r["recovery"]["operation"]')
"$ETUDES" undo "$U12" --json >"$W/undo12.json" 2>"$W/undo12.err"; code=$?
assert_eq 0 "$code" "etudes undo takes it back"
snapshot_tree "$R" "$W/ro-undone.txt"
assert_snapshot_eq "$W/ro-orig.txt" "$W/ro-undone.txt" "every file is back where it was"

"$SWEEP" "$R" --plan --json --intent "pdfs into Papers, receipts into Money" >"$W/plan13.json" 2>"$W/plan13.err"; code=$?
assert_eq 0 "$code" "an intent with one part that matches nothing still plans the part that does"
assert_eq "['receipts into Money']" "$(field "$W/plan13.json" 'r["details"]["proposer"]["unused_intent"]')" \
  "the part that matched nothing is named"
"$SWEEP" "$R" --plan --intent "pdfs into Papers, receipts into Money" >"$W/plan13.out" 2>"$W/plan13.err"
case "$(cat "$W/plan13.err")" in
  *"chose no file and did nothing: receipts into Money"*) pass "and said on stderr" ;;
  *) fail "stderr does not name the unused part" ;;
esac
assert_eq "['Images', 'Papers']" "$(field "$W/plan13.json" 'sorted(g["name"] for g in r["details"]["groups"])')" \
  "the PDFs go to Papers and the PNGs keep their group"

# 10. A move across volumes copies, flushes and removes, and undo returns it.
if command -v hdiutil >/dev/null 2>&1; then
  X="$W/crossvol"; mkdir -p "$X/aaa_fat"
  if create_disk_image "$W/fat.dmg" 64m "MS-DOS FAT32" CROSSFAT \
     && hdiutil attach "$W/fat.dmg" -mountpoint "$X/aaa_fat" -nobrowse >/dev/null 2>&1; then
    register_mount "$X/aaa_fat"
    for i in 1 2; do printf 'outer notes %d\n' "$i" >"$X/notes-$i.txt"; done
    for i in 3 4; do printf 'fat notes %d\n' "$i" >"$X/aaa_fat/notes-$i.txt"; done
    X=$(cd "$X" && pwd -P)
    find "$X" -mindepth 1 -name '*.txt' -exec python3 -c 'import os,sys,time
t=time.time()-864000
[os.utime(p,(t,t),follow_symlinks=False) for p in sys.argv[1:]]' {} +
    export ETUDE_STATE_DIR="$W/state-crossvol"
    mkdir -p "$ETUDE_STATE_DIR"
    files "$X" >"$W/cross-orig.txt"
    "$SWEEP" apply "$X" --depth 2 --yes --json >"$W/apply14.json" 2>"$W/apply14.err"; code=$?
    assert_eq 0 "$code" "a group spanning two volumes applies"
    assert_eq "['notes-1.txt', 'notes-2.txt', 'notes-3.txt', 'notes-4.txt']" "$(names "$X/Documents")" \
      "the files on the FAT32 volume were copied across, flushed and removed"
    assert_eq "fat notes 3" "$(cat "$X/Documents/notes-3.txt")" "a file from the other volume landed byte for byte"
    U14=$(field "$W/apply14.json" 'r["recovery"]["operation"]')
    "$ETUDES" undo "$U14" --json >"$W/undo14.json" 2>"$W/undo14.err"; code=$?
    assert_eq 0 "$code" "etudes undo takes the cross-volume move back"
    files "$X" >"$W/cross-undone.txt"
    if cmp -s "$W/cross-orig.txt" "$W/cross-undone.txt"; then
      pass "every file is back on its own volume, byte for byte"
    else
      fail "undo did not restore the cross-volume files: $(diff "$W/cross-orig.txt" "$W/cross-undone.txt" | head -5)"
    fi
  else
    unproven "a move across volumes flushes and undoes" "hdiutil could not make or attach a FAT32 image on this host"
  fi
else
  pass "not macOS: the cross-volume step needs hdiutil, and 60-cross-volume-exdev covers the move elsewhere"
fi
