#!/bin/sh
# M8: run the test suite with networking structurally impossible.
#
# - On macOS (Darwin), Seatbelt (`sandbox-exec -f scripts/no-network.sb`)
#   denies socket access; the process-control witness runs outside denial
#   because Seatbelt hides child processes from the observer.
# - On Linux, `unshare --user --map-current-user --net` creates a new user
#   namespace first and then an isolated network namespace with no external
#   interfaces or routes (unshare(1), user_namespaces(7), network_namespaces(7)).
#   `--map-current-user` (-c) preserves the caller's non-root UID/GID instead
#   of mapping to UID 0 (`-r`), which would trigger `etude-core`'s root refusal
#   and grant `CAP_DAC_OVERRIDE` over read-only test directories.
#
# `deny.toml` stops a networking crate entering the tree and the symbol scan
# checks the shipped binary, but both inspect the code. This runs the tests with
# networking denied at the OS boundary.
#
# The script PROVES THE SANDBOX WORKS before trusting it. A sandbox that
# silently stopped denying network would turn this into a green light that
# checks nothing, which is worse than having no check at all.
#
# Usage:  scripts/no-network-test.sh
# Exit:   0 all green under denial · 1 suite failed · 2 sandbox not trustworthy

set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OS=$(uname -s)
PROFILE="$ROOT/scripts/no-network.sb"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

run_denied() {
    if [ "$OS" = Darwin ]; then
        sandbox-exec -f "$PROFILE" "$@"
    else
        unshare --user --map-current-user --net "$@"
    fi
}

case "$OS" in
    Darwin)
        if [ ! -f "$PROFILE" ]; then
            echo "no-network: missing $PROFILE" >&2
            exit 2
        fi
        command -v sandbox-exec >/dev/null 2>&1 || {
            echo "no-network: sandbox-exec unavailable; cannot make this claim on this host" >&2
            exit 2
        }
        ;;
    Linux)
        command -v unshare >/dev/null 2>&1 || {
            echo "no-network: unshare(1) unavailable; cannot make this claim on this host" >&2
            exit 2
        }
        if ! unshare --user --map-current-user --net true >/dev/null 2>&1; then
            echo "no-network: unprivileged user+network namespaces (unshare --user --map-current-user --net) are unavailable on this host" >&2
            echo "            (check kernel.unprivileged_userns_clone, Ubuntu 24.04 kernel.apparmor_restrict_unprivileged_userns, or container seccomp)" >&2
            exit 2
        fi
        ;;
    *)
        echo "no-network: unsupported OS '$OS'; cannot make this claim on this host" >&2
        exit 2
        ;;
esac

# ---------------------------------------------------------------- step 1 of 3
# Build a control program that deliberately opens a socket.
echo "==> proving the sandbox actually denies network"
cat > "$WORK/probe.rs" <<'PROBE'
use std::net::TcpStream;
fn main() {
    match TcpStream::connect("1.1.1.1:53") {
        Ok(_) => std::process::exit(1),  // reached the network
        Err(_) => std::process::exit(0), // denied, as required
    }
}
PROBE
rustc -O -o "$WORK/probe" "$WORK/probe.rs" 2>/dev/null || {
    echo "no-network: could not build the control probe" >&2
    exit 2
}

# The probe must SUCCEED at connecting when unsandboxed. If it cannot reach the
# network anyway, the sandbox proves nothing and this host cannot witness it.
if "$WORK/probe"; then
    echo "no-network: host has no network access, so denial proves nothing" >&2
    echo "            run this on a machine that is online" >&2
    exit 2
fi

# And it must FAIL when sandboxed. This is the load-bearing check.
if ! run_denied "$WORK/probe"; then
    echo "no-network: sandbox did NOT block a socket. the isolation is broken" >&2
    exit 2
fi
echo "    ok: control probe connects unsandboxed, is denied under OS network isolation"

# ---------------------------------------------------------------- step 2 of 3
# Build first, outside the sandbox. Compilation may legitimately touch the
# registry; the claim is about sweep at RUN time, not about cargo.
echo "==> building (outside the sandbox; the claim is about runtime)"
cargo build --tests --quiet

# ---------------------------------------------------------------- step 3 of 3
status=0
if [ "$OS" = Darwin ]; then
  echo "==> running the suite with networking denied (excluding process-control witness)"
  # Seatbelt hides child-process enumeration from this one process-control
  # test, which makes no network calls. Keep every other test under denial,
  # then run the focused witness outside the sandbox with that exception clear.
  # The fenced tests run a tool with no key inside their own keychain fence.
  # A sandbox cannot apply a different profile inside this one, so they fail
  # closed here; they are skipped by exact name because the keychain-fence CI
  # step (scripts/keychain-fenced-test.sh) runs them. This profile also denies
  # the keychain program, so nothing in this run can reach the keychain.
  run_denied cargo test --offline --quiet -- \
    --skip sigterm_stops_extractor_cleans_staging_and_reports_final_result \
    --skip status_by_id_does_not_migrate_legacy_state \
    --skip fenced_tool_runs_with_no_key \
    --skip history_changes_no_record_and_mints_no_key \
    --skip history_with_no_records_reads_no_key_and_makes_nothing \
    --skip undo_with_nothing_on_record_says_so --exact || {
      status=$?
      echo "FAIL: the denied suite failed before the process-control test." >&2
      exit "$status"
    }
  echo "==> running the process-control test outside network denial (no network calls)"
  cargo test --offline --quiet -p unpack-cli --test sigterm -- \
    sigterm_stops_extractor_cleans_staging_and_reports_final_result || {
      status=$?
      echo "FAIL: the process-control test failed outside network denial." >&2
      exit "$status"
    }
else
  echo "==> running the full suite inside an isolated network namespace"
  run_denied cargo test --offline --quiet || status=$?
fi

if [ $status -eq 0 ]; then
    echo
  if [ "$OS" = Darwin ]; then
    echo "PASS: all other tests completed with socket access denied by the OS."
    echo "      The process-control test ran outside denial; it makes no network calls."
  else
    echo "PASS: the full suite completed inside an isolated Linux network namespace."
    echo "      A network call anywhere in the workspace would have failed a test."
  fi
else
    echo "FAIL: the suite did not pass under network denial." >&2
fi
exit $status
