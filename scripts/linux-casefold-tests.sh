#!/usr/bin/env bash
# The folder-spelling tests on a real ext4 volume, twice: in a directory that
# keeps case, and in one that ignores it. The Linux jobs in
# .github/workflows/ci.yml run this.
#
# ext4 ignores case per directory. The file system needs the `casefold`
# feature, and a directory takes part once its `F` attribute is set while it
# is empty:
#   ext4(5), "casefold": "This ext4 feature provides file system level
#     character encoding support for directories with the casefold (+F) flag
#     enabled."
#   chattr(1), "F": "This attribute can only be changed in empty directories
#     on file systems with the casefold feature enabled."
#   mke2fs(8), "encoding=": "Enable the casefold feature in the super block
#     and set encoding-name as the encoding to be used."
# Names in such a directory are compared after Unicode canonical
# decomposition, so a composed and a decomposed accent are one name too
# (https://docs.kernel.org/admin-guide/ext4.html, "Case-insensitive file name
# lookups"): "The comparison algorithm is implemented by normalizing the
# strings to the Canonical decomposition form, as defined by Unicode, followed
# by a byte per byte comparison."
#
# Whether a new folder inside such a directory ignores case as well is not
# taken from a document: the script looks, and fails if it does not, because
# every test here works in a folder it makes under TMPDIR.
#
# The kernel must be built with Unicode support for the mount to succeed.
# GitHub-hosted Ubuntu runners are; a kernel that is not fails here, loudly,
# and is never counted as a pass.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

sudo apt-get update -qq
sudo apt-get install -y -qq e2fsprogs >/dev/null

work=$(mktemp -d)
mount_point="$work/volume"
mkdir "$mount_point"
truncate -s 512M "$work/image"
mkfs.ext4 -q -O casefold -E encoding=utf8 "$work/image"
loop=$(sudo losetup --find --show "$work/image")
cleanup() {
  sudo umount "$mount_point" 2>/dev/null || true
  sudo losetup -d "$loop" 2>/dev/null || true
}
trap cleanup EXIT
sudo mount -t ext4 "$loop" "$mount_point"
[ "$(findmnt -no FSTYPE "$mount_point")" = ext4 ]

sudo mkdir "$mount_point/kept" "$mount_point/ignored"
sudo chattr +F "$mount_point/ignored"
sudo chown "$(id -u):$(id -g)" "$mount_point/kept" "$mount_point/ignored"

# What each directory does, looked at, in a folder made inside it as the
# tests make theirs.
mkdir "$mount_point/kept/probe" "$mount_point/ignored/probe"
touch "$mount_point/kept/probe/name" "$mount_point/ignored/probe/name"
if [ -e "$mount_point/kept/probe/NAME" ]; then
  echo "FAIL the plain ext4 directory ignores case" >&2
  exit 1
fi
if [ ! -e "$mount_point/ignored/probe/NAME" ]; then
  echo "FAIL a folder made inside the +F directory keeps case" >&2
  exit 1
fi
composed=$(printf 'caf\303\251')
decomposed=$(printf 'cafe\314\201')
touch "$mount_point/ignored/probe/$composed"
if [ ! -e "$mount_point/ignored/probe/$decomposed" ]; then
  echo "FAIL the +F directory keeps a composed and a decomposed accent apart" >&2
  exit 1
fi
rm -r "$mount_point/kept/probe" "$mount_point/ignored/probe"
echo "ok   ext4: one directory keeps case; one ignores case and composition"

tests=(
  "-p etude-core --lib -- spelling case_probe"
  "-p etude-core --test proposal"
  "-p sweep-cli --test folder_spelling"
)
cargo test --no-run -p etude-core -p sweep-cli
for directory in kept ignored; do
  for test in "${tests[@]}"; do
    # shellcheck disable=SC2086
    TMPDIR="$mount_point/$directory" cargo test $test
  done
  echo "ok   folder-spelling tests where case is $directory"
done
