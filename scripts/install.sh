#!/bin/sh
# Install the etudes binary from a GitHub release.
#
#   curl -fsSL https://risingmoonscholar.github.io/etudes/install.sh | sh
#
# It downloads one tarball and the release's SHA256SUMS, checks the tarball's
# SHA-256 against it and refuses on any mismatch. If the GitHub CLI is
# installed and signed in, it also checks the build-provenance attestation
# with `gh attestation verify`, and refuses if that fails. It says whether
# that check ran. Nothing else is downloaded, nothing is run from the
# download except `etudes --version` after it is installed, and sudo is never
# used.
#
# Settings, all optional:
#   ETUDES_VERSION       a version such as 0.6.0. Default: the release GitHub
#                        marks as latest, which must be an etudes-v* release.
#   ETUDES_INSTALL_DIR   where to put etudes. Default: ~/.local/bin.
#   ETUDES_RELEASES_URL  the releases page to download from, for a mirror or
#                        a test. Default:
#                        https://github.com/risingmoonscholar/etudes/releases
#
# Supported: macOS on Apple silicon and Intel, Linux on x86_64 and aarch64.
# On Windows, run it inside WSL, where it installs the Linux build.
set -eu

REPO=risingmoonscholar/etudes
DEFAULT_RELEASES="https://github.com/$REPO/releases"
RELEASES=${ETUDES_RELEASES_URL:-$DEFAULT_RELEASES}
INSTALL_DIR=${ETUDES_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}

say() { printf 'etudes-install: %s\n' "$*"; }
fail() { printf 'etudes-install: error: %s\n' "$*" >&2; exit 1; }

# --- where this is running ----------------------------------------------------

os=$(uname -s)
arch=$(uname -m)
case "$os" in
  Darwin)
    platform=apple-darwin
    # A shell under Rosetta 2 reports x86_64 on Apple silicon. Ask the kernel:
    # sysctl.proc_translated is 1 for a translated process
    # (https://developer.apple.com/documentation/apple-silicon/about-the-rosetta-translation-environment).
    if [ "$arch" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then
      arch=arm64
    fi
    ;;
  Linux)
    # WSL reports Linux and runs the Linux build.
    platform=unknown-linux-musl
    ;;
  MINGW* | MSYS* | CYGWIN* | Windows_NT)
    fail "there is no Windows build. Install WSL and run this inside it: it installs the Linux build."
    ;;
  *)
    fail "no build for $os. Builds exist for macOS and Linux."
    ;;
esac
case "$arch" in
  x86_64 | amd64) cpu=x86_64 ;;
  arm64 | aarch64) cpu=aarch64 ;;
  *) fail "no build for $os on $arch. Builds exist for x86_64 and aarch64 (arm64)." ;;
esac
target="$cpu-$platform"

# --- tools --------------------------------------------------------------------

if command -v curl >/dev/null 2>&1; then
  downloader=curl
elif command -v wget >/dev/null 2>&1; then
  downloader=wget
else
  fail "needs curl or wget to download the release"
fi
# HTTPS only for the default source; a mirror or test may use what it names.
if [ "$RELEASES" = "$DEFAULT_RELEASES" ]; then
  curl_proto="=https"
else
  curl_proto="=https,http,file"
fi

fetch() { # URL FILE
  if [ "$downloader" = curl ]; then
    curl --proto "$curl_proto" --tlsv1.2 -fsSL -o "$2" "$1"
  else
    wget -q -O "$2" "$1"
  fi
}

# The URL a redirect ends at, without downloading the page.
final_url() { # URL
  if [ "$downloader" = curl ]; then
    curl --proto "$curl_proto" --tlsv1.2 -fsSL -o /dev/null -w '%{url_effective}' "$1"
  else
    wget -S --spider "$1" 2>&1 | sed -n 's/^ *[Ll]ocation: *//p' | tail -n 1 | tr -d '\r'
  fi
}

if command -v sha256sum >/dev/null 2>&1; then
  sha256() { sha256sum "$1" | cut -d ' ' -f 1; }
elif command -v shasum >/dev/null 2>&1; then
  sha256() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
else
  fail "needs sha256sum or shasum to check the download"
fi

# --- which release ---------------------------------------------------------------

if [ -n "${ETUDES_VERSION:-}" ]; then
  version=${ETUDES_VERSION#v}
  version=${version#etudes-v}
else
  latest=$(final_url "$RELEASES/latest") || fail "could not reach $RELEASES/latest"
  tag=${latest##*/}
  case "$tag" in
    etudes-v*) version=${tag#etudes-v} ;;
    *) fail "the latest release is '$tag', not an etudes release. Set ETUDES_VERSION, for example ETUDES_VERSION=0.6.0." ;;
  esac
fi
case "$version" in
  *[!0-9.]* | "" | .* | *. | *..*) fail "'$version' is not a version such as 0.6.0" ;;
esac
tag="etudes-v$version"
asset="etudes-$version-$target.tar.gz"
sums="etudes-$version-SHA256SUMS"

# --- download and check ------------------------------------------------------------

work=$(mktemp -d 2>/dev/null || mktemp -d -t etudes-install)
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM

say "installing etudes $version for $target"
fetch "$RELEASES/download/$tag/$sums" "$work/$sums" || fail "could not download $sums from $RELEASES/download/$tag/"
fetch "$RELEASES/download/$tag/$asset" "$work/$asset" || fail "could not download $asset from $RELEASES/download/$tag/"

# A SHA256SUMS line is "<64 hex>  <name>" (or "<64 hex> *<name>").
expected=$(awk -v name="$asset" '$2 == name || $2 == "*" name { print $1 }' "$work/$sums")
case "$expected" in
  "") fail "$sums has no line for $asset" ;;
  *[!0-9a-f]*) fail "$sums has a malformed line for $asset" ;;
esac
[ "${#expected}" -eq 64 ] || fail "$sums has a malformed line for $asset"
actual=$(sha256 "$work/$asset")
if [ "$actual" != "$expected" ]; then
  fail "checksum mismatch for $asset: expected $expected, got $actual. Nothing was installed."
fi
say "sha256 matches $sums"

if command -v gh >/dev/null 2>&1; then
  if gh auth status >/dev/null 2>&1; then
    if gh attestation verify "$work/$asset" --repo "$REPO" \
         --signer-workflow "$REPO/.github/workflows/release.yml" >/dev/null 2>&1; then
      say "attestation verified with gh: built by $REPO's release workflow"
    else
      fail "gh attestation verify failed for $asset. Nothing was installed."
    fi
  else
    say "attestation not checked: gh is installed but not signed in (gh auth login)"
  fi
else
  say "attestation not checked: gh is not installed (https://cli.github.com)"
fi

mkdir "$work/unpacked"
tar -xzf "$work/$asset" -C "$work/unpacked"
binary="$work/unpacked/etudes-$version-$target/etudes"
[ -f "$binary" ] && [ ! -L "$binary" ] || fail "$asset does not hold etudes-$version-$target/etudes"

# --- install ----------------------------------------------------------------------

mkdir -p "$INSTALL_DIR"
# Copy beside the destination, then rename over it, so a running etudes is
# never seen half-written.
cp "$binary" "$INSTALL_DIR/.etudes.$$"
chmod 755 "$INSTALL_DIR/.etudes.$$"
mv -f "$INSTALL_DIR/.etudes.$$" "$INSTALL_DIR/etudes"
installed=$("$INSTALL_DIR/etudes" --version) || fail "the installed binary did not run"
say "installed $installed at $INSTALL_DIR/etudes"

case ":${PATH:-}:" in
  *":$INSTALL_DIR:"*) ;;
  *)
    say "$INSTALL_DIR is not on your PATH. Add it, for example:"
    say "  export PATH=\"$INSTALL_DIR:\$PATH\""
    ;;
esac
