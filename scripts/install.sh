#!/bin/sh
# Install the etudes binary from a GitHub release.
#
#   curl -fsSL https://risingmoonscholar.github.io/etudes/install.sh | sh
#
# It downloads one tarball and the release's SHA256SUMS, checks the tarball's
# SHA-256 against it and refuses on any mismatch. If the GitHub CLI is
# installed, new enough (2.49 or later, the first with `gh attestation`) and
# signed in, it also checks the build-provenance attestation with
# `gh attestation verify --signer-workflow`, and refuses if that fails. It says
# whether that check ran. Nothing else is downloaded, nothing is run from the
# download except `etudes --version` after it is installed, and sudo is never
# used. It puts etudes in the install folder with sweep, stash, unpack and pack
# links to it, as the Homebrew formula does.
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

# An https source must stay https through every redirect. A mirror or test
# that names an http:// or file:// URL is fetched as it says.
choose_downloader() {
  case "$RELEASES $API" in
    "https://"*" https://"*) https_only=true ;;
    *)
      https_only=false
      say "a source is not https ($RELEASES, $API): downloads are not limited to https"
      ;;
  esac
  if command -v curl >/dev/null 2>&1; then
    downloader=curl
    # --proto limits the first request and --proto-redir every redirect
    # (curl(1)).
    if [ "$https_only" = true ]; then protos="=https"; else protos="=https,http,file"; fi
  elif command -v wget >/dev/null 2>&1; then
    # GNU Wget and BusyBox wget both. Neither has an option that refuses a
    # redirect to http: GNU Wget's --https-only works "in recursive mode"
    # only (wget 1.24.5, doc/wget.texi and src/recur.c), and BusyBox wget
    # follows any Location (busybox 1.36.1, networking/wget.c). Both print
    # every response's headers with -S, even with -q (GNU: src/http.c
    # print_response_line logs LOG_ALWAYS; BusyBox: fgets_trim_sanitize), so
    # the redirects are read from there and refused before the file is used.
    downloader=wget
  else
    fail "needs curl or wget to download the release"
  fi
}

# Every Location header must name https, or be a path on the same server.
# BusyBox wget built with its own TLS code skips certificate checks and says
# "TLS certificate validation not implemented" (networking/wget.c,
# spawn_ssl_client); a download that cannot be authenticated is refused.
check_wget_log() { # LOG URL FILE
  if grep -q 'TLS certificate validation not implemented' "$1"; then
    rm -f "$3"
    fail "this wget does not check TLS certificates. Install curl and run this again. Nothing was installed."
  fi
  bad=$(sed -n 's/^ *[Ll]ocation: *//p' "$1" | tr -d '\r' | grep -v -e '^https://' -e '^/' | head -n 1 || true)
  if [ -n "$bad" ]; then
    rm -f "$3"
    fail "$2 redirected to $bad, which is not https. Nothing was installed."
  fi
}

fetch() { # URL FILE
  if [ "$downloader" = curl ]; then
    curl --proto "$protos" --proto-redir "$protos" --tlsv1.2 -fsSL -o "$2" "$1"
  else
    wget -q -S -O "$2" "$1" 2>"$work/wget.log" || { sed 's/^/  wget: /' "$work/wget.log" >&2; return 1; }
    if [ "$https_only" = true ]; then
      check_wget_log "$work/wget.log" "$1" "$2"
    fi
  fi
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
# commit. Each JSON member is put on its own line; a quote inside a string
# value is escaped as \", so a line that starts with "tag_name", "draft" or
# "prerelease" is a release's own member. The list is newest first, so the
# newest etudes release is on the first page.
latest_version() {
  if ! fetch "$API/releases?per_page=100" "$work/releases.json"; then
    fail "could not list the releases at $API/releases (the reason is above). Without signing in, GitHub allows 60 API requests an hour from one address; if that is the cause, wait an hour or set ETUDES_VERSION, for example ETUDES_VERSION=0.6.0."
  fi
  # shellcheck disable=SC2020 # tr maps each of , { } to a newline
  version=$(tr ',{}' '\n\n\n' <"$work/releases.json" | awk '
    function value(line) {
      sub(/^[ \t]*"[a-z_]*"[ \t]*:[ \t]*/, "", line)
      sub(/[ \t]*$/, "", line)
      gsub(/"/, "", line)
      return line
    }
    function newer(a, b,   x, y, i) {
      if (b == "") return 1
      split(a, x, "."); split(b, y, ".")
      for (i = 1; i <= 3; i++) if (x[i] + 0 != y[i] + 0) return x[i] + 0 > y[i] + 0
      return 0
    }
    /^[ \t]*"tag_name"[ \t]*:/ { tag = value($0); draft = ""; pre = ""; next }
    /^[ \t]*"draft"[ \t]*:/ { draft = value($0) }
    /^[ \t]*"prerelease"[ \t]*:/ { pre = value($0) }
    tag != "" && draft != "" && pre != "" {
      if (draft == "false" && pre == "false" && tag ~ /^etudes-v[0-9]+\.[0-9]+\.[0-9]+$/) {
        v = substr(tag, 9)
        if (newer(v, best)) best = v
      }
      tag = ""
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
  # `gh attestation` first shipped in GitHub CLI 2.49.0; an older gh has no
  # such command and fails its --help.
  if ! gh attestation verify --help >/dev/null 2>&1; then
    say "attestation not checked: gh is older than 2.49"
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

# A link NAME -> etudes beside it. An existing link is replaced; anything
# else with that name is left alone and named.
link_tool() { # NAME
  if [ -e "$INSTALL_DIR/$1" ] && [ ! -L "$INSTALL_DIR/$1" ]; then
    say "left $INSTALL_DIR/$1 alone: it is not a link. 'etudes $1' runs the same tool."
    return 0
  fi
  ln -sfn etudes "$INSTALL_DIR/$1"
}

main() {
  set -eu
  RELEASES=${ETUDES_RELEASES_URL:-https://github.com/$REPO/releases}
  API=${ETUDES_API_URL:-https://api.github.com/repos/$REPO}
  INSTALL_DIR=${ETUDES_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}

  detect_target
  choose_sha256
  work=$(mktemp -d 2>/dev/null || mktemp -d -t etudes-install)
  trap 'rm -rf "$work"' EXIT
  trap 'exit 1' HUP INT TERM
  choose_downloader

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
  for tool in $TOOLS; do
    link_tool "$tool"
  done
  say "installed $installed at $INSTALL_DIR/etudes, with $TOOLS linked to it"

  case ":${PATH:-}:" in
    *":$INSTALL_DIR:"*) ;;
    *)
      say "$INSTALL_DIR is not on your PATH. Add it, for example:"
      say "  export PATH=\"$INSTALL_DIR:\$PATH\""
      ;;
  esac
}

main "$@"
