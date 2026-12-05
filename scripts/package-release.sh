#!/bin/sh
# Package one built etudes binary as a release tarball.
#
#   scripts/package-release.sh VERSION TARGET BINARY OUTDIR
#
# Writes OUTDIR/etudes-VERSION-TARGET.tar.gz holding one folder,
# etudes-VERSION-TARGET/, with the binary, LICENSE, NOTICE and README.md.
# NOTICE goes with the binary because Apache-2.0 section 4(d) asks that a
# redistribution carry the NOTICE file. scripts/install.sh and the Homebrew
# formula both expect this layout. .github/workflows/release.yml runs this.
#
# The README in the tarball is for a published release. README.md marks the
# text that is true only while a version is a candidate ("0.6.0 is a release
# candidate", "until the tags are published") between the lines
# <!-- release-candidate --> and <!-- /release-candidate -->; those blocks are
# left out of the shipped copy, and a copy that still says "candidate" is
# refused.
set -eu
[ $# -eq 4 ] || { echo "usage: $0 VERSION TARGET BINARY OUTDIR" >&2; exit 2; }
version=$1 target=$2 binary=$3 out=$4
root=$(cd "$(dirname "$0")/.." && pwd)
name="etudes-$version-$target"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/$name"
cp "$binary" "$stage/$name/etudes"
chmod 755 "$stage/$name/etudes"
cp "$root/LICENSE" "$root/NOTICE" "$stage/$name/"
awk '
  $0 == "<!-- release-candidate -->" { if (inside) exit 3; inside = 1; next }
  $0 == "<!-- /release-candidate -->" { if (!inside) exit 3; inside = 0; next }
  !inside { print }
  END { if (inside) exit 3 }
' "$root/README.md" > "$stage/$name/README.md" || {
  echo "README.md has an unbalanced <!-- release-candidate --> block" >&2; exit 1; }
if grep -n -i 'candidate' "$stage/$name/README.md" >&2; then
  echo "the shipped README.md still says 'candidate' (above); mark that text with <!-- release-candidate -->" >&2
  exit 1
fi
mkdir -p "$out"
# Owner 0, and no extended attributes: macOS's bsdtar otherwise writes
# LIBARCHIVE.xattr.* PAX headers (com.apple.provenance, say), which GNU tar
# warns about on every member. COPYFILE_DISABLE stops ._ AppleDouble members.
# Flags: bsdtar(1) and GNU tar's manual.
case "$(tar --version 2>/dev/null)" in
  *bsdtar*) flags="--uid 0 --gid 0 --uname root --gname root --no-xattrs --no-acls --no-mac-metadata" ;;
  *) flags="--owner=0 --group=0 --numeric-owner --no-xattrs --no-acls" ;;
esac
# shellcheck disable=SC2086 # $flags is a list of options
COPYFILE_DISABLE=1 tar $flags -czf "$out/$name.tar.gz" -C "$stage" "$name"
echo "$out/$name.tar.gz"
