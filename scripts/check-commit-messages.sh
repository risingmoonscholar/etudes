#!/bin/sh
# Keep AI model, vendor and co-author names out of commit messages and
# identities. Two checks, both run in CI on every push and pull request and by
# the pre-push hook:
#
#   scripts/check-commit-messages.sh            all history of HEAD: no
#                                               co-author trailer and no
#                                               "claude", the same rule as the
#                                               "no claude signature in history"
#                                               gate in scripts/publish.sh
#   scripts/check-commit-messages.sh A..B       new commits A..B: the stricter
#                                               rule, which also names other
#                                               vendors and their models
#
# GitHub writes "Merge pull request #N from owner/branch" itself, after review,
# so merge subject lines are not held to the stricter rule.
set -eu
range=${1:-}
history='co-authored-by|claude|anthropic'
strict='co-authored-by|claude|anthropic|openai|gemini|codex|gpt-[0-9]|generated with'
# Read the log first, so a bad range fails here instead of inside a pipe.
log() { git log --format='%h%x09%an <%ae>%x09%cn <%ce>%n%B' "$@"; }
fail=0
all=$(log HEAD)
bad=$(printf '%s\n' "$all" | grep -inE "$history" || true)
if [ -n "$bad" ]; then
  echo "history of HEAD names a co-author or model:" >&2; echo "$bad" >&2; fail=1
fi
if [ -n "$range" ]; then
  new=$(log "$range")
  bad=$(printf '%s\n' "$new" | grep -vE '^Merge (pull request|branch|remote-tracking branch) ' \
    | grep -inE "$strict" || true)
  if [ -n "$bad" ]; then
    echo "new commits in $range name a model, vendor or co-author:" >&2; echo "$bad" >&2; fail=1
  fi
fi
[ "$fail" = 0 ] || { echo "Reword those commits before they leave this machine." >&2; exit 1; }
echo "ok: commit messages name no model, vendor or co-author${range:+ (new: $range)}"
