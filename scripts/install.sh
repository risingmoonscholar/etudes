#!/bin/sh
# Install the etudes binary from a GitHub release.
#
#   curl -fsSL https://risingmoonscholar.github.io/etudes/install.sh | sh
#
# It needs curl, and without it says how to install curl and installs
# nothing. It downloads one tarball and the release's SHA256SUMS, checks the
# tarball's SHA-256 against it and refuses on any mismatch. If the GitHub CLI
# is installed, new enough (2.51 or later, the first with
# `gh attestation verify --signer-workflow`) and signed in, it also checks the
# build-provenance attestation, and refuses if that fails. It says whether
# that check ran. Nothing else is downloaded, nothing is run from the download
# except `etudes --version` after it is installed, and sudo is never used. It
# puts etudes in the install folder with sweep, stash, unpack and pack links
# to it, as the Homebrew formula does.
#
# Everything is inside main(), called on the last line, so a download cut
# short runs nothing.
#
# Settings, all optional:
#   ETUDES_VERSION       a version such as 0.6.0. Default: the newest
#                        published etudes-v* release, read from the GitHub API.
#   ETUDES_INSTALL_DIR   where to put etudes. Default: ~/.local/bin.
#   ETUDES_RELEASES_URL  the releases page to download from, for a mirror or
#                        a test. Default:
#                        https://github.com/risingmoonscholar/etudes/releases
#   ETUDES_API_URL       the repository's API URL, read for the newest
#                        release. Default:
#                        https://api.github.com/repos/risingmoonscholar/etudes
#
# Supported: macOS on Apple silicon and Intel, Linux on x86_64 and aarch64.
# On Windows, run it inside WSL, where it installs the Linux build.

REPO=risingmoonscholar/etudes
TOOLS="sweep stash unpack pack"

say() { printf 'etudes-install: %s\n' "$*"; }
fail() { printf 'etudes-install: error: %s\n' "$*" >&2; exit 1; }

# --- where this is running ----------------------------------------------------

detect_target() {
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
}

# --- downloading ----------------------------------------------------------------

# The page that says how to download and check a build by hand.
BY_HAND=https://github.com/$REPO#download-and-check-a-build-by-hand

# curl or nothing, checked before anything is downloaded or written. curl
# refuses a redirect to http (--proto-redir, curl(1)). wget cannot: GNU Wget's
# --https-only applies "in recursive mode" only (wget 1.24.5, doc/wget.texi),
# and BusyBox wget follows any Location (busybox 1.36.1, networking/wget.c).
require_curl() {
  command -v curl >/dev/null 2>&1 && return 0
  printf 'etudes-install: error: %s\n' "needs curl to download the release, and curl is not installed." >&2
  printf 'etudes-install: %s\n' "Install curl as root with your system's package manager, then run this again:" >&2
  printf '  %s\n' \
    "apt-get install curl     Debian, Ubuntu" \
    "dnf install curl         Fedora, RHEL" \
    "apk add curl             Alpine" \
    "pacman -S curl           Arch" \
    "zypper install curl      openSUSE" >&2
  printf 'etudes-install: %s\n' \
    "Or download the tarball and SHA256SUMS and check them by hand: $BY_HAND" \
    "Nothing was installed." >&2
  exit 1
}

# An https source must stay https through every redirect: --proto limits the
# first request and --proto-redir every redirect (curl(1)). A mirror or test
# that names an http:// or file:// URL is fetched as it says.
choose_protocols() {
  case "$RELEASES $API" in
    "https://"*" https://"*) protos="=https" ;;
    *)
      protos="=https,http,file"
      say "a source is not https ($RELEASES, $API): downloads are not limited to https"
      ;;
  esac
}

fetch() { # URL FILE
  curl --proto "$protos" --proto-redir "$protos" --tlsv1.2 -fsSL -o "$2" "$1"
}

choose_sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256() { sha256sum "$1" | cut -d ' ' -f 1; }
  elif command -v shasum >/dev/null 2>&1; then
    sha256() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
  else
    fail "needs sha256sum or shasum to check the download"
  fi
}

# --- which release ---------------------------------------------------------------

# The newest published etudes-v* release, from the GitHub API's list of
# releases (GET /repos/{owner}/{repo}/releases), with no redirect to parse.
# Not /releases/latest: the API sorts that by created_at, "the date of the
# commit used for the release", and the five releases of a version share one
# commit. The list is newest first, so the newest etudes release is on the
# first page.
#
# The JSON is read without trusting the order of members: an object is "an
# unordered collection" of them (RFC 8259, section 1). sed hides escaped
# backslashes and quotes, so every " left opens or closes a string, and awk
# splits on it: even fields are strings, odd fields the punctuation and
# literals between them. Depth counts { and [. A release is an object at depth
# 2, in the top-level array, and only its own tag_name, draft and prerelease
# are read, in any order, when its closing brace is reached.
latest_version() {
  if ! fetch "$API/releases?per_page=100" "$work/releases.json"; then
    fail "could not list the releases at $API/releases (the reason is above). Without signing in, GitHub allows 60 API requests an hour from one address; if that is the cause, wait an hour or set ETUDES_VERSION, for example ETUDES_VERSION=0.6.0."
  fi
  version=$(sed -e 's/\\\\/@@/g' -e 's/\\"/@@/g' "$work/releases.json" | awk -F'"' '
    function newer(a, b,   x, y, i) {
      if (b == "") return 1
      split(a, x, "."); split(b, y, ".")
      for (i = 1; i <= 3; i++) if (x[i] + 0 != y[i] + 0) return x[i] + 0 > y[i] + 0
      return 0
    }
    # A value for the member named by want: "s:" a string, "l:" a literal.
    function take(v) {
      if (want != "") member[want] = v
      want = ""
    }
    function flush() {
      if (word != "") take("l:" word)
      word = ""
    }
    {
      for (i = 1; i <= NF; i++) {
        if (i % 2 == 0) {
          if (want != "") take("s:" $i)
          else key = $i
          continue
        }
        n = length($i)
        for (j = 1; j <= n; j++) {
          c = substr($i, j, 1)
          if (c == "{" || c == "[") {
            flush(); want = ""
            depth++
            if (depth == 2 && c == "{") { member["tag_name"] = ""; member["draft"] = ""; member["prerelease"] = "" }
          } else if (c == "}" || c == "]") {
            flush()
            if (depth == 2 && c == "}") {
              tag = member["tag_name"]
              if (member["draft"] == "l:false" && member["prerelease"] == "l:false" && tag ~ /^s:etudes-v[0-9]+\.[0-9]+\.[0-9]+$/) {
                v = substr(tag, 11)
                if (newer(v, best)) best = v
              }
            }
            depth--
          } else if (c == ":") {
            flush()
            if (depth == 2 && (key == "tag_name" || key == "draft" || key == "prerelease")) want = key
            key = ""
          } else if (c == ",") {
            flush(); want = ""; key = ""
          } else if (c != " " && c != "\t" && c != "\r") {
            word = word c
          }
        }
        flush()
      }
    }
    END { print best }')
  [ -n "$version" ] || fail "$API/releases lists no published etudes release. Set ETUDES_VERSION, for example ETUDES_VERSION=0.6.0."
}

# --- attestation -------------------------------------------------------------------

check_attestation() { # TARBALL
  if ! command -v gh >/dev/null 2>&1; then
    say "attestation not checked: gh is not installed (https://cli.github.com)"
    return 0
  fi
  # --signer-workflow first appeared in GitHub CLI 2.51.0 (cli/cli v2.51.0,
  # pkg/cmd/attestation/verify/verify.go; v2.50.0 has no such flag). gh 2.49
  # and 2.50 have `gh attestation verify` without it, and an older gh has no
  # attestation command, so the flag is looked for in the help itself.
  if ! gh attestation verify --help 2>&1 | grep -q -e '--signer-workflow'; then
    say "attestation not checked: gh is older than 2.51, the first with gh attestation verify --signer-workflow"
    return 0
  fi
  if ! gh auth status >/dev/null 2>&1; then
    say "attestation not checked: gh is installed but not signed in (gh auth login)"
    return 0
  fi
  if gh attestation verify "$1" --repo "$REPO" \
       --signer-workflow "$REPO/.github/workflows/release.yml" >/dev/null 2>"$work/gh-stderr"; then
    say "attestation verified with gh: built by $REPO's release workflow"
  else
    cat "$work/gh-stderr" >&2
    fail "gh attestation verify failed for ${1##*/}. Nothing was installed."
  fi
}

# --- install ----------------------------------------------------------------------

# A link NAME -> etudes beside it, added to $linked. An existing link is
# replaced; anything else with that name is left alone and named.
link_tool() { # NAME
  if [ -e "$INSTALL_DIR/$1" ] && [ ! -L "$INSTALL_DIR/$1" ]; then
    say "left $INSTALL_DIR/$1 alone: it is not a link. 'etudes $1' runs the same tool."
    return 0
  fi
  ln -sfn etudes "$INSTALL_DIR/$1"
  linked="$linked $1"
}

# "a", "a and b", "a, b and c".
english_list() { # WORD...
  case $# in
    0) return 0 ;;
    1) printf '%s' "$1" ;;
    *)
      first=$1
      shift
      printf '%s' "$first"
      while [ $# -gt 1 ]; do printf ', %s' "$1"; shift; done
      printf ' and %s' "$1"
      ;;
  esac
}

main() {
  set -eu
  RELEASES=${ETUDES_RELEASES_URL:-https://github.com/$REPO/releases}
  API=${ETUDES_API_URL:-https://api.github.com/repos/$REPO}
  INSTALL_DIR=${ETUDES_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}

  detect_target
  require_curl
  choose_sha256
  choose_protocols
  work=$(mktemp -d 2>/dev/null || mktemp -d -t etudes-install)
  trap 'rm -rf "$work"' EXIT
  trap 'exit 1' HUP INT TERM

  if [ -n "${ETUDES_VERSION:-}" ]; then
    version=${ETUDES_VERSION#v}
    version=${version#etudes-v}
  else
    latest_version
  fi
  case "$version" in
    *[!0-9.]* | "" | .* | *. | *..*) fail "'$version' is not a version such as 0.6.0" ;;
  esac
  tag="etudes-v$version"
  asset="etudes-$version-$target.tar.gz"
  sums="etudes-$version-SHA256SUMS"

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

  check_attestation "$work/$asset"

  mkdir "$work/unpacked"
  tar -xzf "$work/$asset" -C "$work/unpacked"
  binary="$work/unpacked/etudes-$version-$target/etudes"
  [ -f "$binary" ] && [ ! -L "$binary" ] || fail "$asset does not hold etudes-$version-$target/etudes"

  mkdir -p "$INSTALL_DIR"
  # Copy beside the destination, then rename over it, so a running etudes is
  # never seen half-written.
  cp "$binary" "$INSTALL_DIR/.etudes.$$"
  chmod 755 "$INSTALL_DIR/.etudes.$$"
  mv -f "$INSTALL_DIR/.etudes.$$" "$INSTALL_DIR/etudes"
  installed=$("$INSTALL_DIR/etudes" --version) || fail "the installed binary did not run"
  linked=""
  for tool in $TOOLS; do
    link_tool "$tool"
  done
  # shellcheck disable=SC2086 # one word per linked tool
  if [ -n "$linked" ]; then
    say "installed $installed at $INSTALL_DIR/etudes, with $(english_list $linked) linked to it"
  else
    say "installed $installed at $INSTALL_DIR/etudes, with no tool linked to it"
  fi

  case ":${PATH:-}:" in
    *":$INSTALL_DIR:"*) ;;
    *)
      say "$INSTALL_DIR is not on your PATH. Add it, for example:"
      say "  export PATH=\"$INSTALL_DIR:\$PATH\""
      ;;
  esac
}

main "$@"
