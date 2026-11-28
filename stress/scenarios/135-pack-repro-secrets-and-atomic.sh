#!/usr/bin/env bash
# pack: one reproducible archive, with secrets refused and nothing replaced.
#
# 1. Packing the same tree twice, with every file's modification time changed
#    in between, gives bit-for-bit the same .tar.gz: the same SHA-256 by
#    shasum, and the sha256 pack reports is the archive's real digest.
# 2. $UNPACK extracts the archive to exactly the files pack's manifest names,
#    byte for byte, and those are exactly the source's files minus .git, the
#    .gitignore'd ones and the symlinks.
# 3. .gitignore rules decide by default; .git/ is always left out;
#    --no-gitignore packs the ignored files (but never .git).
# 4. A .env, an id_rsa, and a renamed file that starts with a PEM private key
#    each refuse (exit 2, secrets_found) and write no archive and no temporary
#    file; .env.example packs; --exclude leaves a secret out and the pack
#    succeeds.
# 5. An existing destination is refused (exit 2, destination_exists) and its
#    bytes are unchanged; an output inside the source is refused (exit 2) and
#    nothing is written; symlinks are counted and skipped, never followed.
# Everything is synthetic, in a temp dir, and removed on exit.
source "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
exec </dev/null
require python3 "reads the JSON results and the archives" || exit 0
require shasum "computes the archive digests" || exit 0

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
mkdir -p "$W/out"
cd "$W/out" || exit 1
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
sha() { shasum -a 256 "$1" 2>/dev/null | cut -d' ' -f1; }
# files DIR: "path sha256" for every regular file under DIR, sorted, no links.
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

S="$W/src"
mkdir -p "$S/src/lib" "$S/docs" "$S/.git/objects" "$S/build" "$W/outside"
printf 'fn main() {}\n' >"$S/src/main.rs"
printf 'pub fn lib() {}\n' >"$S/src/lib/mod.rs"
printf '# Guide\n' >"$S/docs/guide.md"
printf 'readme\n' >"$S/README.md"
printf '#!/bin/sh\necho run\n' >"$S/run.sh"; chmod 755 "$S/run.sh"
printf 'API_URL=https://example.invalid\n' >"$S/.env.example"
printf 'build/\n*.log\n' >"$S/.gitignore"
printf 'artifact\n' >"$S/build/out.bin"
printf 'noise\n' >"$S/debug.log"
printf 'ref: refs/heads/main\n' >"$S/.git/HEAD"
printf 'blob\n' >"$S/.git/objects/aa"
printf 'outside secret, never to be packed\n' >"$W/outside/private.txt"
ln -s "$W/outside" "$S/linked-dir"
ln -s "$W/outside/private.txt" "$S/linked-file"

# --- 1. reproducible bytes --------------------------------------------------------
"$PACK" "$S" -o "$W/out/one.tar.gz" --json >"$W/one.json" 2>"$W/err"
assert_eq 0 "$?" "pack exits 0"
set_mtime_relative 400000 $(find "$S" -type f)
set_mtime_relative -3600 "$S/README.md" "$S/src/main.rs"
"$PACK" "$S" -o "$W/out/two.tar.gz" --json >"$W/two.json" 2>"$W/err"
assert_eq 0 "$?" "pack exits 0 again after every mtime changed"
if cmp -s "$W/out/one.tar.gz" "$W/out/two.tar.gz"; then
  pass "the two archives are bit-for-bit identical"
else
  fail "the archives differ after only mtimes changed"
fi
A1=$(sha "$W/out/one.tar.gz"); A2=$(sha "$W/out/two.tar.gz")
assert_eq "$A1" "$A2" "the two archives have the same SHA-256"
assert_eq "$A1 $A2" "$(field "$W/one.json" 'r["details"]["sha256"]') $(field "$W/two.json" 'r["details"]["sha256"]')" \
  "the sha256 pack reports is the archive's real digest"
assert_eq "tar.gz" "$(field "$W/one.json" 'r["details"]["format"]')" "the format is tar.gz"
assert_eq "2 True" "$(field "$W/one.json" 'str(r["details"]["skipped_symlinks"]) + " " + str(r["details"]["skipped_ignored"] >= 1)')" \
  "pack counts the two symlinks it skipped and the ignored entries"

# --- 2. round trip through unpack --------------------------------------------------
"$UNPACK" "$W/out/one.tar.gz" --into "$W/rt" --json >"$W/rt.json" 2>"$W/err"
assert_eq 0 "$?" "unpack extracts pack's archive"
files "$W/rt" >"$W/rt-files.txt"
python3 - "$W/one.json" >"$W/manifest-files.txt" <<'PY'
import json, sys
print("\n".join(sorted(f"{f['path']} {f['sha256']}" for f in json.load(open(sys.argv[1]))["details"]["files"])))
PY
if cmp -s "$W/rt-files.txt" "$W/manifest-files.txt"; then
  pass "unpack reproduces every file in pack's manifest, byte for byte, and nothing more"
else
  fail "the round trip differs from the manifest: $(diff "$W/manifest-files.txt" "$W/rt-files.txt" | head -c 300)"
fi
files "$S" | grep -v -e '^\.git/' -e '^build/' -e '^debug\.log ' >"$W/want-files.txt"
if cmp -s "$W/want-files.txt" "$W/rt-files.txt"; then
  pass "the archive holds exactly the source minus .git, ignored files and symlinks"
else
  fail "the archive is not the source minus .git and ignored files: $(diff "$W/want-files.txt" "$W/rt-files.txt" | head -c 300)"
fi
[ -x "$W/rt/run.sh" ] && pass "the executable stays executable" || fail "run.sh lost its executable bit"

# --- 3. .gitignore, .git, --no-gitignore -------------------------------------------
PATHS='" ".join(sorted(f["path"] for f in r["details"]["files"]))'
P1=$(field "$W/one.json" "$PATHS")
case " $P1 " in
  *" .git/"*|*" build/out.bin "*|*" debug.log "*) fail "the default pack included .git or ignored files: $P1" ;;
  *) pass "by default .git and .gitignore'd files are left out" ;;
esac
case " $P1 " in *" linked-"*|*"private.txt"*) fail "a symlink or its target was packed: $P1" ;;
  *) pass "no symlink and nothing it points at was packed" ;; esac
"$PACK" "$S" -o "$W/out/all.tar.gz" --no-gitignore --json >"$W/all.json" 2>"$W/err"
assert_eq 0 "$?" "pack --no-gitignore exits 0"
P2=$(field "$W/all.json" "$PATHS")
case " $P2 " in *" build/out.bin "*) case " $P2 " in *" debug.log "*) pass "--no-gitignore packs the ignored files" ;;
  *) fail "--no-gitignore left debug.log out" ;; esac ;; *) fail "--no-gitignore left build/out.bin out" ;; esac
case " $P2 " in *" .git/"*) fail "--no-gitignore packed .git" ;; *) pass "--no-gitignore still leaves .git out" ;; esac
python3 - "$W/out/all.tar.gz" >"$W/all-members.txt" <<'PY'
import sys, tarfile
print("\n".join(sorted(m.name for m in tarfile.open(sys.argv[1]))))
PY
grep -q -e '\.git/' -e 'linked-' "$W/all-members.txt" && fail "the archive itself holds .git or a symlink" \
  || pass "the archive's own members hold no .git entry and no symlink"

# --- 4. secrets ---------------------------------------------------------------------
for secret in env id_rsa renamed; do
  case "$secret" in
    env) name=".env"; body='API_TOKEN=not-a-real-token' ;;
    id_rsa) name="id_rsa"; body='not really a key' ;;
    renamed) name="docs/notes-backup.txt"; body=$'-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC\n-----END PRIVATE KEY-----' ;;
  esac
  printf '%s\n' "$body" >"$S/$name"
  snapshot_tree "$W/out" "$W/s0.txt"
  "$PACK" "$S" -o "$W/out/secret.tar.gz" --json >"$W/secret.json" 2>"$W/secret.err"; code=$?
  assert_eq 2 "$code" "a $secret secret refuses the pack (exit 2)"
  assert_eq secrets_found "$(field "$W/secret.json" 'r["reason"]["code"]')" "the $secret refusal is secrets_found"
  grep -qF "$name" "$W/secret.err" && pass "the $secret refusal names the file" || fail "the $secret refusal does not name $name"
  assert_no_panic "$secret" "$(cat "$W/secret.err")"
  [ ! -e "$W/out/secret.tar.gz" ] && pass "the $secret refusal wrote no archive" || fail "the $secret refusal wrote an archive"
  snapshot_tree "$W/out" "$W/s1.txt"
  assert_snapshot_eq "$W/s0.txt" "$W/s1.txt" "the $secret refusal left no temporary file beside the output"
  "$PACK" "$S" -o "$W/out/excluded-$secret.tar.gz" --exclude "$name" --json >"$W/excl.json" 2>"$W/err"
  assert_eq 0 "$?" "--exclude $name lets the pack succeed"
  python3 - "$W/out/excluded-$secret.tar.gz" "$name" <<'PY' && pass "the excluded $secret is not in the archive" || fail "the excluded $secret is in the archive"
import sys, tarfile
names = {m.name.rstrip("/") for m in tarfile.open(sys.argv[1])}
sys.exit(1 if any(n == sys.argv[2] or n.endswith("/" + sys.argv[2]) for n in names) else 0)
PY
  rm -f "$S/$name"
done
case " $P1 " in *" .env.example "*) pass ".env.example is packed, not judged a secret" ;;
  *) fail ".env.example was left out of the archive" ;; esac

# --- 5. never replace, never inside the source ------------------------------------
printf 'precious bytes that pack must not replace' >"$W/out/taken.tar.gz"
before=$(sha "$W/out/taken.tar.gz")
"$PACK" "$S" -o "$W/out/taken.tar.gz" --json >"$W/taken.json" 2>"$W/taken.err"; code=$?
assert_eq 2 "$code" "an existing destination refuses the pack (exit 2)"
assert_eq destination_exists "$(field "$W/taken.json" 'r["reason"]["code"]')" "the refusal is destination_exists"
assert_eq "$before" "$(sha "$W/out/taken.tar.gz")" "the existing destination's bytes are unchanged"
snapshot_tree "$S" "$W/src0.txt"
"$PACK" "$S" -o "$S/inside.tar.gz" --json >"$W/inside.json" 2>"$W/inside.err"; code=$?
assert_eq 2 "$code" "an output inside the source refuses the pack (exit 2)"
assert_no_panic "output inside source" "$(cat "$W/inside.err")"
snapshot_tree "$S" "$W/src1.txt"
assert_snapshot_eq "$W/src0.txt" "$W/src1.txt" "the refusal wrote nothing inside the source"
[ "$(cat "$W/outside/private.txt")" = "outside secret, never to be packed" ] && pass "the symlink targets are untouched" \
  || fail "a symlink target changed"
