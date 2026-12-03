# Stress-suite release account

**Release status (updated 2026-10-22): the 0.5.3 tags exist**, with tag commit
dates of 2026-09-26 (`sweep-v0.5.3`, `stash-v0.5.3`, `unpack-v0.5.3`).
The sections below record the candidate as it stood on 2026-09-24 and 2026-09-25;
their statements that no 0.5.3 tag exists were true on those dates and are kept
as history. The current scenario inventory is in `stress/catalog.json`. The full
run on 2026-10-16 was 1063 passed, 0 failed, 5 unproven.

## Candidate changes

The candidate prevents macOS cross-device fallback from overwriting a
normalization-equivalent destination, with a deterministic EXDEV test against
the host's real APFS NFC/NFD alias. It also reports bounded progress for long
apply, undo, stash, and stash-pop operations on stderr while keeping JSON
stdout clean. Small operations remain quiet. The 9,999-file case records the
actual cost and verifies that progress reaches completion; it does not claim a
performance optimization.

## Candidate evidence (2026-09-24 and 2026-09-25)

The 2026-09-24 full stress run completed on Apple Silicon macOS at candidate commit
`146e60509f9cc5aedad79ad1ac71c4237641528d` (run
`20260924T095419Z-86516`). Its per-scenario summary is retained in
[`release-evidence/0.5.3-stress-20260924.json`](release-evidence/0.5.3-stress-20260924.json).

| Tier | Passed | Failed | Unproven | Explanation |
| --- | ---: | ---: | ---: | --- |
| Fast | 629 | 0 | 0 | Includes the deterministic NFC/NFD fallback witness. |
| Load | 105 | 0 | 0 | The 9,999-file apply and undo completed with progress through the final item. |
| Platform | 10 | 0 | 7 | Disk-image cases could not create the required images with `hdiutil` on this host. |
| **Total** | **744** | **0** | **7** | No failed cases; seven platform capabilities remain unproven here. |

The focused NFC/NFD case passed 8 assertions. It injects EXDEV at the rename
boundary while using the real APFS normalization alias; the exclusive copy
fails on the occupied destination and preserves the source and existing file.
This is a deterministic witness for [issue #103](https://github.com/risingmoonscholar/etudes/issues/103),
not evidence that this host can mount a separate filesystem image.

The focused 9,999-file run (`20260924T095906Z-45093`) passed 13 assertions:
build 0.494 s, plan 2.121 s, apply 47.340 s, undo 45.718 s, verify 0.347 s,
cleanup 0.294 s. The full run's scale case measured 88.424 s including its
scenario setup and checks. These measurements establish visible progress and
current latency; journal optimization remains a separate, profile-led question
tracked by [issue #12](https://github.com/risingmoonscholar/etudes/issues/12).

Local candidate installation checks passed for sweep, stash, and unpack at
current `main` commit `c6c7656161552bb3125a59c836d1d634949cba51`; the
release-gate unit tests also passed 5/5 there. Cargo used its local cache in
offline mode because this shell could not resolve crates.io. The exact current
check record is retained in
[`release-evidence/0.5.3-candidate-checks-c6c76561-20260924.json`](release-evidence/0.5.3-candidate-checks-c6c76561-20260924.json).
Earlier PR-head evidence remains in
[`release-evidence/0.5.3-candidate-checks-20260924.json`](release-evidence/0.5.3-candidate-checks-20260924.json).
These checks build and exercise candidate binaries locally; they do not verify
published tags. The latest Rust product-code commit is
`b0ce5ac13a875d08c6630b23ef9ca051d2afd4be`; later branch commits also add
release-gate scripts, tests, and Pages workflow wiring, alongside demo/evidence
and documentation updates.

After the demo and evidence corrections, the candidate install check passed at
local review commit `0c06cb2dfd581129fe4272431eaf66744db4eb72`; all three tools
installed and passed their synthetic operation and recovery or refusal checks.
That check record contains 12 Pages-gate unit tests and an unverified remote tag
lookup because the shell could not resolve GitHub. The later Pages-gate result
is separate: at `42f7465`, its 14 unit tests passed and it rejected the current
page against live tags before upload. The claims check, all seven transcript
reproductions, and the focused NFC/NFD `EXDEV` fallback test also passed. The
candidate checks are retained in
[`release-evidence/0.5.3-candidate-checks-0c06cb2-20260924.json`](release-evidence/0.5.3-candidate-checks-0c06cb2-20260924.json).
The live Pages-gate result is retained in
[`release-evidence/0.5.3-pages-gate-20260924.json`](release-evidence/0.5.3-pages-gate-20260924.json).
The direct published-tag check failed as expected: all three proposed 0.5.3
tags are absent, so installing from those tags was not attempted. Its result is
retained in
[`release-evidence/0.5.3-published-tags-20260924.json`](release-evidence/0.5.3-published-tags-20260924.json).
The gate treats shared workspace tags only through `v0.5.1`; newer releases
must publish per-tool tags so one tool cannot be advanced by another tool's
release. A follow-up independent review found no remaining selector defect.

## Repository and release gates

PR #104 has merged to `main` as `2a5dda216b707616637aaa70309d76ddba354d51`.
The candidate work merged through PR #105 as
`5d641ed11797b19e16d1d0c3eada956a3791353d`; this closes issue #103 with the
deterministic NFC/NFD fallback evidence above.

A read-only independent review, run in a sandbox, examined product commit `b0ce5ac` and the local demo/evidence branch
against `main` at `c6c7656`. It found no definite product defect in the macOS
fallback or progress code, and identified two definite demo-evidence wording
defects: a stale stress summary and a transcript field that called combined
stdout/stderr `stdout`. Those were corrected in local commits `a088e1c` and
`5cee578`; a follow-up confirmed the stress totals and exit-code legend are
distinct. The review ran `cargo test --all` (278 passed, 1 ignored), but did not
rerun the stress suite or candidate-install checks. It is not Factory
certification, and it does not verify published tags. No Factory observer
result is claimed.

A second read-only independent review at `02a779d` again found no defect in the #103
fallback or #12 progress implementation. It did find that the 9,999-file
scenario had merged output streams, so it could not prove progress-channel
separation or the output bound. The scenario now checks each stream and the
ten-line limit; the follow-up review found these corrections sound. The review record is
[`release-evidence/0.5.3-independent-review-02a779d-20260925.json`](release-evidence/0.5.3-independent-review-02a779d-20260925.json).

The 0.5.3 tags were absent during these September 24–25 checks, so those checks
could not verify installation or behavior from the tags. The tags now exist
with commit dates of 2026-09-26; these candidate checks do not verify them.

The seven unproven platform cases are case-sensitive collision, cross-device
copy and mtime, cross-volume EXDEV, exFAT fallback, full volume, read-only
volume, and undo recovery after a volume hazard. They require a host capable of
creating and mounting the test disk images; they are not recorded as passes.

## Live Pages mismatch

On 2026-09-25, an independent read-only check fetched the public
tags and hosted transcript manifest successfully. All three proposed 0.5.3
tags remain absent; the latest public versions are sweep 0.5.2, stash 0.5.2,
and unpack 0.5.1. However, the hosted Pages transcript manifest reports 0.5.3
for all three tools at capture commit `b0ce5ac`. The public demo therefore
advertises an unpublished candidate. This is not merely a pending release gate:
the Pages site already carries candidate version claims.

The local Pages gate rejects the **checkout's** manifest against live stable
GitHub Releases; it does not fetch the hosted page. A separate read-only
independent review fetched the hosted manifest and confirmed the same 0.5.3
claim. The release-only workflow does not remove or correct already-hosted
files. It only gates future deployments after the branch reaches the default
branch. PR #107 is pushed and ready for review, but not merged; until it is,
`origin/main`'s workflow can still deploy on demo-path pushes or manual
dispatch. The earlier live-state review is retained in
[`release-evidence/0.5.3-independent-release-review-20260925.json`](release-evidence/0.5.3-independent-release-review-20260925.json).
The current code and evidence review is retained in
[`release-evidence/0.5.3-independent-review-02a779d-20260925.json`](release-evidence/0.5.3-independent-review-02a779d-20260925.json).

## Local rerun (2026-09-25)

At product checkout `02a779dbd1f1836ffaec0e927797aadb24c7cc90`, all three tools
were installed locally and passed version, synthetic operation, and
recovery/refusal checks. The claims check and all seven transcript
reproductions passed. The exact results are retained in
[`release-evidence/0.5.3-candidate-checks-02a779d-20260925.json`](release-evidence/0.5.3-candidate-checks-02a779d-20260925.json).
These were local candidate builds. The 0.5.3 tags were absent on 2026-09-25,
so these checks did not install from them.

After review found that the 9,999-file scenario combined stdout and stderr, I
changed it to assert that apply and undo progress stays on stderr, is bounded
to ten lines, and reaches the final item. The updated 9,999-file run passed all
15 assertions with no unproven cases: apply took 42.266 seconds and undo
42.187 seconds on this Apple Silicon Mac. Its passing assertion output is
retained in
[`release-evidence/0.5.3-progress-scale-9999-transcript-20260925.txt`](release-evidence/0.5.3-progress-scale-9999-transcript-20260925.txt),
with timings and run identifiers in
[`release-evidence/0.5.3-progress-scale-20260925.json`](release-evidence/0.5.3-progress-scale-20260925.json).


## Release-version Pages ratchet

After the live deployment mismatch was confirmed, the Pages workflow was tightened
in the candidate branch: only a per-tool stable GitHub Release or stable
promotion can trigger deployment. The job checks the release event and exact
per-tool version tag, checks out the release event's immutable commit, and
compares the page manifest with GitHub's explicitly stable Release records
before artifact upload. Demo-only
pushes and manual dispatches cannot deploy through this workflow; drafts and
prereleases are excluded. Workflow tests cover trigger, tag pinning, gate
ordering, and release-status exclusions. This wiring is in PR #107, which is
ready for review but not merged, so `origin/main` is not protected yet. The
existing hosted 0.5.3 manifest remains unchanged until a deployment changes it.
