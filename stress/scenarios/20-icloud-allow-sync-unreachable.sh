#!/usr/bin/env bash
# The most common cloud-synced folder on a real Mac is iCloud Drive, and on
# a Mac with "Desktop & Documents" sync turned on (a very common default),
# the user's actual Desktop lives at:
#
#   ~/Library/Mobile Documents/com~apple~CloudDocs/Desktop
#
# sweep advertises one escape hatch for "this folder is cloud-synced":
# --allow-sync. It works for Dropbox and Google Drive (checked below as a
# control). This scenario checks whether it also works for the sync
# provider it will actually meet most often on this OS.
source "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"

W=$(workdir) || exit 1
trap 'rm -rf "$W" "${W}.before-plans.json" "${W}.after-plans.json"' EXIT

# Build the exact real macOS path shape for each provider, all under our own
# scratch tree so nothing touches a real home directory.
ICLOUD="$W/Library/Mobile Documents/com~apple~CloudDocs/Desktop"
DROPBOX="$W/Dropbox/Projects"
GDRIVE="$W/Google Drive/My Drive"
mkdir -p "$ICLOUD" "$DROPBOX" "$GDRIVE"

for d in "$ICLOUD" "$DROPBOX" "$GDRIVE"; do
  for i in 0 1 2 3 4; do : > "$d/deck_notes_$i.pdf"; done
done
BEFORE_PLANS="${W}.before-plans.json"
snapshot_tree "$W" "$BEFORE_PLANS"

# --- Baseline: all three are correctly detected and refused by default ---
assert_exit 2 "iCloud Desktop is refused by default (no --allow-sync)"    -- "$SWEEP" "$ICLOUD"
assert_exit 2 "Dropbox is refused by default (no --allow-sync)"           -- "$SWEEP" "$DROPBOX"
assert_exit 2 "Google Drive is refused by default (no --allow-sync)"      -- "$SWEEP" "$GDRIVE"

# --- The escape hatch: works for the other two providers ---
assert_exit 0 "Dropbox proceeds with --allow-sync"      -- "$SWEEP" "$DROPBOX" --allow-sync
assert_exit 0 "Google Drive proceeds with --allow-sync" -- "$SWEEP" "$GDRIVE" --allow-sync

# --- The actual claim under test ---
icloud_out=$("$SWEEP" "$ICLOUD" --allow-sync 2>&1)
icloud_code=$?
if [ "$icloud_code" = "0" ]; then
  pass "iCloud Desktop proceeds with --allow-sync, same as Dropbox and Google Drive"
else
  fail "REAL DEFECT: --allow-sync cannot unlock iCloud Drive at all. \
sweep '$ICLOUD' --allow-sync exited $icloud_code (wanted 0) with: ${icloud_out%%$'\n'*}. \
iCloud Drive always contains a path component literally named 'Library'. \
scan.rs's NEVER_ENTER system-location check refuses that UNCONDITIONALLY, \
before is_synced()/allow_sync is ever consulted. The sync-specific refusal \
and its documented override never get a chance to run for the one sync \
provider built into every Mac. A user with iCloud Desktop sync on \
(a common default) cannot run sweep on their own Desktop, with any flag."
fi

# Confirm the failure text is specifically the system-location refusal, not
# the sync refusal, proof the two code paths never actually meet for this
# input, not just a wording coincidence.
if [ "$icloud_code" != "0" ]; then
  case "$icloud_out" in
    *"inside a folder named Library"*|*"a folder named Library"*)
      pass "diagnostic: confirmed as RefusedSystemLocation, not RefusedSyncRoot. allow_sync structurally cannot reach this branch" ;;
    *)
      fail "diagnostic: refusal text changed shape ('$icloud_out'). re-check whether this is still the same root cause" ;;
  esac
fi

# These were all plan-only invocations. A count would miss a rename, duplicate,
# or overwritten payload, so compare the complete scratch-tree manifest.
AFTER_PLANS="${W}.after-plans.json"
snapshot_tree "$W" "$AFTER_PLANS"
assert_snapshot_eq "$BEFORE_PLANS" "$AFTER_PLANS" "provider plan-only runs changed no path, byte, link, or directory"

# --- the fail-open a review caught, pinned so it cannot come back -------------
#
# An earlier fix for this scenario made $HOME a safety input: it refused
# "$HOME/Library" rather than a Library component, so a wrong HOME silently
# unprotected the real one. The checks above never set HOME and so passed
# either way, which made them a weak witness for the thing they were named
# after. These do set it, and they set it wrong on purpose.

WRONG_HOME="$W/not-the-home"
mkdir -p "$WRONG_HOME"
mkdir -p "$W/Library/Preferences"
for i in 1 2 3; do : > "$W/Library/Preferences/Screenshot 2026-01-0$i at 9.0$i.11 AM.png"; done

library_exit=2
library_result=refused
if [ "$(uname -s)" = Linux ]; then
  library_exit=0
  library_result=accepted
fi
for h in "$WRONG_HOME" "" "../.." ; do
  label=${h:-"<empty>"}
  out=$(HOME="$h" "$SWEEP" "$W/Library/Preferences" --quiet 2>&1); code=$?
  if [ "$code" = "$library_exit" ]; then
    pass "a Library is $library_result with HOME=$label"
  else
    fail "HOME=$label gave exit $code for $W/Library/Preferences, expected $library_exit: ${out%%$'\n'*}"
  fi
done

out=$(env -u HOME "$SWEEP" "$W/Library/Preferences" --quiet 2>&1); code=$?
if [ "$code" = "$library_exit" ]; then
  pass "a Library is $library_result with HOME unset"
else
  fail "HOME unset gave exit $code for a Library, expected $library_exit"
fi

# And the carve-out must not depend on HOME either, or it is the same bug wearing
# the opposite sign.
out=$(HOME="$WRONG_HOME" "$SWEEP" "$ICLOUD" --allow-sync --quiet 2>&1); code=$?
if [ "$code" = "0" ]; then
  pass "iCloud stays reachable even with HOME pointing somewhere else"
else
  fail "iCloud became unreachable when HOME was wrong (exit $code): ${out%%$'\n'*}"
fi
