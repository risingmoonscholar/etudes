# Testing and checking the claims

Back to the [README](../README.md).

## Run the tests

The workspace tests cover sweep, stash, unpack, pack and the multi-call
`etudes` binary. Run the suite and its network-denial check with these commands.

```sh
cargo test --all                # 1217 tests
scripts/no-network-test.sh      # all but the process-control test under socket denial
```

The second one proves the sandbox works *before* running the suite: a control
program that opens a TCP connection must succeed unsandboxed and be denied
under the profile. On macOS, all tests except the SIGTERM process-control
witness run under denial; Seatbelt hides child enumeration from that test, so
the script runs it separately outside denial. That witness makes no network
calls. Two more tests are skipped there: one runs stash with no key, and the
other checks the no-key helper on a harmless program. Both set up their own
keychain block, which cannot be set up inside another one; the keychain run
covers them. The denied suite checks the code paths these fixtures exercise. A pass
does not establish what an untested invocation of a system tool can do.

On macOS it uses `sandbox-exec`. On Linux it uses
`unshare --user --map-current-user --net` (`unshare(1)`, `user_namespaces(7)`,
`network_namespaces(7)`), creating an unprivileged user namespace first so
`CLONE_NEWNET` succeeds with an isolated empty network stack while keeping the
caller's real non-root UID/GID (unlike `unshare -rn`, which maps to UID 0 and
would trip the root guard and `CAP_DAC_OVERRIDE`). On Ubuntu 24.04 and similar
kernels where AppArmor restricts unprivileged user namespaces by default
(`kernel.apparmor_restrict_unprivileged_userns=1`), or inside containers whose
seccomp profile blocks `unshare(2)`, the script exits `2` saying the claim
cannot be made on this host, rather than passing. A witness that quietly passes
where it cannot observe anything is worse than no witness.

The `etude-core` library declares **zero dependencies** for its classification
and planning code. The tests use the workspace fixture generator.

### Linux stress fixtures

Run `stress/run.sh` as an ordinary user. To require the lock scenarios in CI,
give that user `CAP_LINUX_IMMUTABLE` on a filesystem supporting `chattr +i`,
install `chattr` and `lsattr`, and set `ETUDE_REQUIRE_LINUX_IMMUTABLE_TESTS=1`.
The suite sets and clears the flag on a scratch file first. A failed probe
fails a required run. On an unprovisioned host the affected checks are
unproven. The tools inspect immutable flags and print commands for identifying
locked items. [chattr(1)](https://man7.org/linux/man-pages/man1/chattr.1.html),
[lsattr(1)](https://man7.org/linux/man-pages/man1/lsattr.1.html),
[statx(2)](https://man7.org/linux/man-pages/man2/statx.2.html).

The collision fixtures check whether a second spelling resolves to the
first file in the scratch tree. When both names can coexist, apply must
move both payloads under their exact names and undo must restore both.
Case folding can be configured per directory on ext4. The non-UTF-8
fixture uses an actual filename where the filesystem permits its bytes.
[ext4(5)](https://man7.org/linux/man-pages/man5/ext4.5.html),
[pathname(7)](https://man7.org/linux/man-pages/man7/pathname.7.html).

Finder scenarios record native Finder checks as unproven on Linux. They
also plant ordinary `user.*` attributes to check metadata-only planning
and preservation across moves. System-folder message checks use `/etc`.
[xattr(7)](https://man7.org/linux/man-pages/man7/xattr.7.html),
[hier(7)](https://man7.org/linux/man-pages/man7/hier.7.html).

Size, inode, permission and modification-time fixtures use the same
metadata fields on both systems. The unusual-name fixture sets its umask
before creating directories, and scale measurements use a monotonic clock.
[inode(7)](https://man7.org/linux/man-pages/man7/inode.7.html),
[mkdir(2)](https://man7.org/linux/man-pages/man2/mkdir.2.html),
[utimensat(2)](https://man7.org/linux/man-pages/man2/utimensat.2.html),
[clock_gettime(2)](https://man7.org/linux/man-pages/man2/clock_gettime.2.html).

The concurrent undo and pop scenarios read the kernel's process state to
confirm the first process is stopped partway through restoration before
checking the second process. [proc_pid_status(5)](https://man7.org/linux/man-pages/man5/proc_pid_status.5.html),
[flock(2)](https://man7.org/linux/man-pages/man2/flock.2.html).

### Linux cross-filesystem moves

Both Ubuntu CI jobs mount a second filesystem and require the selection test
to run. They run the suite with umask 0002. The group and ENOSPC tests need
additional provisioning.

| Variable | Value to supply in a provisioned CI job |
| --- | --- |
| `ETUDE_TEST_SECOND_FS` | A writable second filesystem outside refused system roots, e.g. `/mnt/other` with Docker's `--tmpfs /mnt/other:rw,size=32m,mode=1777`. The selection test checks the device numbers and runs stash and pop. |
| `ETUDE_REQUIRE_LINUX_CROSS_DEVICE_TESTS` | `1` to make an unusable default second filesystem fail the selection test. An explicitly configured second filesystem also makes setup failure fatal. |
| `ETUDE_TEST_SECOND_GID` | A supplementary group different from the primary group. For example, run as `--user 1000:1000 --group-add 1001` and supply `1001`. This exercises actual ownership, setgid inheritance and interruption. |
| `ETUDE_TEST_SMALL_TMPFS` | A dedicated writable tmpfs smaller than 12 MiB for the ENOSPC test, e.g. `/mnt/small` with `--tmpfs /mnt/small:rw,size=4m,mode=1777`. |

Run as UID 1000 and export the values above. Run `cargo test --all`, then
`cargo test -p etude-core --lib apply::linux::tests -- --ignored` to include
the provisioned tests. The crash tests set `ETUDE_TEST_KILL_COPY_IN` and
`ETUDE_TEST_NAMED_COPY_IN` only for their child processes.

For the FAT recovery check, mount a fresh vfat or exFAT volume at the only
entry in a disposable, writable test folder. Supply its mount path and the
directory containing the Linux binaries to
`python3 scripts/test-linux-move-recovery.py MOUNT BIN_DIR`. The test runs
both tools as the current unprivileged user. It stops the real move process
with SIGKILL at file sync, publication and source unlink, then runs the
ordinary restore commands. Use mount options `uid=1000,gid=1000` and run
once each with `umask=0002` and `umask=0000`. Also run with
`fmask=0133,dmask=0022` to verify that a Unix executable held on the mount
regains mode 0755 and that a read-only file can be restored to the mount.

## Tests never use your keychain

Without a journal key, the tools read the key from the login keychain, and can
add one to it. No test does either. Every test that runs a tool goes through
one shared helper, which gives the run a random key, a throwaway state folder
and a throwaway home folder. A test that must run a tool with no key runs it
where the keychain program is not allowed to start, and fails rather than run
if that cannot be arranged. CI runs the suite inside that same block, after
proving the block stops a harmless program. One test runs outside it: the test
that stops unpack mid-extraction cannot see the extractor from inside the
block, so it runs outside, still with a key from the helper. A separate check
fails the build when a test runs a tool without the helper.

Behind all of that, the tools themselves refuse. A debug build started by
`cargo test` or `cargo run` in this repository stops with exit 101 and says
"the login keychain is off-limits in tests" instead of asking the keychain for
a key, so a test that forgets its key fails loudly. Release builds do not
contain this check.

## Try it without risking a real folder

The fixture generator builds a deliberately adversarial tree: tax forms,
medical records, an identity document, a filename containing a tab, a 200-character
filename, symlinks that point outside the directory. The generator supplies its own file contents.

```sh
cargo run -p fixtures --bin mkfx -- /tmp/demo
cargo run -p sweep-cli --bin sweep -- /tmp/demo
cargo run -p etudes-cli --bin etudes -- pack /tmp/demo --dry-run
# stash keeps an undo journal, so it needs a journal key (see above)
export ETUDE_JOURNAL_KEY="$(python3 -c 'import secrets; print(secrets.token_hex(32))')"
cargo run -p stash-cli --bin stash -- /tmp/demo --for 3d
```

The pack dry run exits 2 with `secrets_found`. The fixture includes a file
named `.ssh/id_rsa` and a PEM private-key header in `notes-d.txt`.

## Filesystem stress tests

The stress harness runs 103 scenarios covering macOS filesystem hazards, crashes mid-apply, races between plan and
apply, exact item-cap boundaries, and real disk images for full, read-only and
case-sensitive volumes.

```sh
bash stress/run.sh        # 103 scenarios
```

Every failed assertion is actionable. Timing is recorded as a measurement, but
it cannot exempt an integrity assertion in the same scenario.

The best story in the tracker is closed: an earlier fix swapped `rename` for
`link` plus `unlink` to stop silent overwrites, and that opened a crash window
where a killed process left one file under two names. It is now a single
atomic rename, and the recovery for old journals knows which link was sweep's
by its position in the journal rather than by guessing from inodes.

There is also an `unproven` count, kept separate from the passes on purpose. A
hazard that could not be exercised on this machine is not a hazard that passed.

Each run writes a compact JSON bundle under `stress/results/` (or
`STRESS_RESULTS_DIR`): one row per case with its contract, capability, tier,
duration, verdict, child exit, and any retained failure evidence. CI uploads
that bundle with failure-only transcripts and assertion records.

A scenario can also run directly against built release binaries:

```sh
BIN="$PWD/target/release" SCENARIO=85-scenario-exit-status bash stress/scenarios/85-scenario-exit-status.sh
bash scripts/check-scenario-outcomes.sh  # compare direct runs, the batch, and the origin/main runner
```

The harness records assertions separately from stdout. Failed assertions produce
exit 1 even after `exit 0`, cleanup, command substitution, or `exec`. Subshells
still have their own shell counters; their assertion records reach the wrapper.
Runs with only unproven assertions exit 2; a run with no assertions fails.

## Layout

```
crates/
  etude-core/    scan, plan, apply, journal-first undo, zero dependencies
  etude-keep/    journal encryption (XChaCha20-Poly1305, supplied, local or keychain key)
  etude-read/    content inspection, mlock'd, zeroed, never persisted
  etude-cli-support/ the progress layer, result envelope, refusal codes and contracts shared by the CLIs
  sweep-cli/     bin: sweep
  stash-cli/     bin: stash
  unpack-cli/    bin: unpack, checks archive members and runs system extractors
  pack-cli/      bin: pack, writes tar and gzip-compressed tar archives
  etudes-cli/    bin: etudes, runs the four tools, history, undo, proposer and MCP
  fixtures/      builds synthetic adversarial trees
```
