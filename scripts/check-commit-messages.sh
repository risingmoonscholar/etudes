#!/bin/sh
# Keep AI model, vendor and co-author names out of commit messages and
# identities, in all history of HEAD. Run in CI on every push and pull request,
# and by the pre-push hook:
#
#   scripts/check-commit-messages.sh            all history of HEAD
#   scripts/check-commit-messages.sh A..B       the same, and lists the new
#                                               commits A..B that break it
#
# History was rewritten on 2026-12-03 so that none of it names a vendor, so the
# rule holds for every commit, merge subjects included: a branch named after a
# vendor would leak through GitHub's "Merge pull request #N from owner/branch".
# "cursor" is left out because it is also an ordinary word in replay code.
set -eu
range=${1:-}
names='co-authored-by|claude|anthropic|openai|gemini|codex|copilot|gpt-[0-9]|generated with [[]?claude'
# Read the log first, so a bad range fails here instead of inside a pipe.
log() { git log --format='%h%x09%an <%ae>%x09%cn <%ce>%n%B' "$@"; }
fail=0
all=$(log HEAD)
bad=$(printf '%s\n' "$all" | grep -inE "$names" || true)
if [ -n "$bad" ]; then
  echo "history of HEAD names a co-author or model:" >&2; echo "$bad" >&2; fail=1
fi
if [ -n "$range" ]; then
  new=$(log "$range")
  bad=$(printf '%s\n' "$new" | grep -inE "$names" || true)
  if [ -n "$bad" ]; then
    echo "new commits in $range name a model, vendor or co-author:" >&2; echo "$bad" >&2; fail=1
  fi
fi
[ "$fail" = 0 ] || { echo "Reword those commits before they leave this machine." >&2; exit 1; }
echo "ok: commit messages name no model, vendor or co-author${range:+ (new: $range)}"
