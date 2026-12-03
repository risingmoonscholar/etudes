#!/usr/bin/env bash
# The Linux test suite, as CI runs it. The Linux jobs in .github/workflows/ci.yml
# and the Linux build jobs in .github/workflows/release.yml both run this, so a
# release binary's target is tested exactly as every push is.
#
#   scripts/linux-test-suite.sh [--target TRIPLE] [--second-fs] [--no-privileged]
#
#   --target TRIPLE  build and run the tests for TRIPLE, such as
#                    x86_64-unknown-linux-musl. A static musl test binary runs
#                    natively on the glibc host it was built on.
#   --second-fs      mount a 64 MiB tmpfs at /mnt/etude-second-fs with sudo and
#                    require the cross-device tests to run on it.
#   --no-privileged  skip the locked-item tests that need sudo and
#                    CAP_LINUX_IMMUTABLE (for a container without sudo).
#
# 1. `cargo test --all` with umask 0002.
# 2. The locked-item tests again with CAP_LINUX_IMMUTABLE. GitHub-hosted Ubuntu
#    runners provide passwordless sudo
#    (https://docs.github.com/en/actions/reference/runners/github-hosted-runners).
#    The tests are built first as the unprivileged runner user; util-linux
#    setpriv(1) then drops back to the runner's non-root uid/gid while keeping
#    only CAP_LINUX_IMMUTABLE via ambient capabilities (capabilities(7)).
#    ETUDE_REQUIRE_LINUX_IMMUTABLE_TESTS=1 turns any skip into a hard failure.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

target=()
second_fs=0
privileged=1
while [ $# -gt 0 ]; do
  case "$1" in
    --target) target=(--target "$2"); shift 2 ;;
    --second-fs) second_fs=1; shift ;;
    --no-privileged) privileged=0; shift ;;
    *) echo "usage: $0 [--target TRIPLE] [--second-fs] [--no-privileged]" >&2; exit 2 ;;
  esac
done

if [ "$second_fs" = 1 ]; then
  sudo mkdir -p /mnt/etude-second-fs
  if ! mountpoint -q /mnt/etude-second-fs; then
    sudo mount -t tmpfs -o "size=64m,uid=$(id -u),gid=$(id -g)" tmpfs /mnt/etude-second-fs
  fi
  export ETUDE_TEST_SECOND_FS=/mnt/etude-second-fs
  export ETUDE_REQUIRE_LINUX_CROSS_DEVICE_TESTS=1
fi

(
  umask 0002
  cargo test --all ${target[@]+"${target[@]}"}
)

if [ "$privileged" = 0 ]; then
  echo "locked-item tests with CAP_LINUX_IMMUTABLE: not run (--no-privileged)"
  exit 0
fi

locked=(
  "-p etude-core --lib linux_iflags"
  "-p etude-core --test immutable_flag"
  "-p etude-cli-support --lib problems::tests::parent_lock_advice"
  "-p sweep-cli --test locked_items"
  "-p stash-cli --test locked_items"
)
for args in "${locked[@]}"; do
  # shellcheck disable=SC2086 # each entry is a list of cargo arguments
  set -- $args
  if [ "$3" = --lib ]; then
    cargo test --no-run ${target[@]+"${target[@]}"} -p "$2" --lib
  else
    cargo test --no-run ${target[@]+"${target[@]}"} -p "$2" --test "$4"
  fi
done

CARGO_BIN="$(command -v cargo)"
for args in "${locked[@]}"; do
  # shellcheck disable=SC2086 # each entry is a list of cargo arguments
  sudo setpriv \
    --reuid="$(id -u)" \
    --regid="$(id -g)" \
    --init-groups \
    --inh-caps=+linux_immutable \
    --ambient-caps=+linux_immutable \
    -- env "PATH=$PATH" \
       "HOME=$HOME" \
       "CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}" \
       "RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}" \
       ${CARGO_TARGET_DIR:+"CARGO_TARGET_DIR=$CARGO_TARGET_DIR"} \
       ETUDE_REQUIRE_LINUX_IMMUTABLE_TESTS=1 \
       "$CARGO_BIN" test --offline ${target[@]+"${target[@]}"} $args
done
