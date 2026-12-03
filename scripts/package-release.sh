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
cp "$root/LICENSE" "$root/NOTICE" "$root/README.md" "$stage/$name/"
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
