#!/usr/bin/env bash
# Prove the stash gc tests can fail. gc is the one path that deletes what a
# stash holds, so each fault below widens what it may delete, and the named
# test in `cargo test -p stash-cli --test ergonomics` must turn red because of
# it -- not by a build error, and not in some other test.
#
#   1. A batch stashed without --ttl (expires_at == None) counts as expired.
#   2. gc_plan no longer refuses a holding folder that is a symlink.
#   3. gc --dry-run deletes what it was only meant to report.
#   4. gc deletes a replacement inside the genuine holding folder.
#
# A pattern that no longer matches stops the script. The sources are restored
# on any exit. Zero external tools: bash, python3, cargo.
. "$(dirname "${BASH_SOURCE[0]}")/rust-mutation.sh"

lib=crates/stash-cli/src/lib.rs
batches=crates/stash-cli/src/batches.rs
mutation_files "$lib" "$batches"
mutation_baseline -p stash-cli --test ergonomics

expect_caught "an untagged batch counts as expired" "$batches" \
  'journal.metadata.expires_at.is_some_and(|at| at <= now)' \
  'journal.metadata.expires_at.is_none_or(|at| at <= now)' \
  gc_purges_only_expired_ttl_batches_and_dry_run_touches_nothing -- -p stash-cli --test ergonomics

expect_caught "a holding folder that is a link is followed" "$lib" \
  'dir_identity(path) == Some((made.device, made.inode))' \
  'path.canonicalize().ok().and_then(|p| dir_identity(&p)) == Some((made.device, made.inode))' \
  gc_never_follows_a_holding_folder_link_to_a_stash_shaped_folder -- -p stash-cli --test ergonomics

expect_caught "gc --dry-run deletes" "$lib" \
  'if dry_run { Ok(()) } else { purge_item(item) }' \
  'if false { Ok(()) } else { purge_item(item) }' \
  gc_purges_only_expired_ttl_batches_and_dry_run_touches_nothing -- -p stash-cli --test ergonomics

expect_caught "gc deletes a changed item" "$lib" \
  'if !etude_core::apply::held_item_matches(entry).unwrap_or(false) {' \
  'if false {' \
  gc_keeps_replaced_items_inside_the_original_holding_folder -- -p stash-cli --test ergonomics

mutation_verdict "gc mutation"
