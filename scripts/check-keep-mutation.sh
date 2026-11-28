#!/usr/bin/env bash
# Prove the journal-key tests can fail. Each fault below removes one guarantee
# crates/etude-keep/src/lib.rs makes about where the key that seals every undo
# record comes from, and the named test in `cargo test -p etude-keep` must turn
# red because of it -- not by a build error, and not in some other test.
#
#   1. A key file others can read is accepted (the 0o077 check in check_private).
#   2. A symlinked journal.key is not refused by name (read_key_file).
#   3. A second key is minted although undo records exist (split brain).
#   4. ETUDE_JOURNAL_KEY loses its precedence, or an invalid one falls back.
#   5. The read-only lookup behind key_if_present() mints a key when none exists.
#
# A pattern that no longer matches stops the script. The source is restored on
# any exit. Zero external tools: bash, python3, cargo.
. "$(dirname "${BASH_SOURCE[0]}")/rust-mutation.sh"

keep=crates/etude-keep/src/lib.rs
mutation_files "$keep"
mutation_baseline -p etude-keep

expect_caught "a key file others can read is accepted" "$keep" \
  'if mode & 0o077 != 0 {' \
  'if false && mode & 0o077 != 0 {' \
  a_key_file_others_can_read_is_refused -- -p etude-keep

expect_caught "a symlinked key file is not refused as a link" "$keep" \
  $'    if before.file_type().is_symlink() {\n        return Err(key_file_error(\n            &path,\n            "is a symbolic link; replace it with the key itself",\n        ));\n    }\n' \
  '' \
  a_symlinked_key_file_is_refused_not_followed -- -p etude-keep

expect_caught "a second key minted beside existing undo records" "$keep" \
  'if has_journals(dir)? {' \
  'if has_journals(dir)? && false {' \
  existing_journals_without_a_reachable_key_refuse_rather_than_split -- -p etude-keep

expect_caught "the stored key wins over ETUDE_JOURNAL_KEY" "$keep" \
  'Ok(value) => supplied_key(&value),' \
  'Ok(value) => keychain().or_else(|_| supplied_key(&value)),' \
  the_supplied_key_wins_over_a_key_file_and_the_keychain -- -p etude-keep

expect_caught "an invalid ETUDE_JOURNAL_KEY falls back to the stored key" "$keep" \
  'Ok(value) => supplied_key(&value),' \
  'Ok(value) => supplied_key(&value).or_else(|_| keychain()),' \
  invalid_supplied_keys_never_fall_back_or_panic -- -p etude-keep

expect_caught "the read-only lookup consults stores before ETUDE_JOURNAL_KEY" "$keep" \
  'Ok(value) => supplied_key(&value).map(Some),' \
  'Ok(value) => existing_key().or_else(|_| supplied_key(&value).map(Some)),' \
  read_only_lookup_never_calls_a_key_creator -- -p etude-keep

expect_caught "the read-only lookup mints a key file when none exists" "$keep" \
  'None => keychain(),' \
  'None => keychain().and_then(|found| match found { Some(key) => Ok(Some(key)), None => create_key_file(dir).map(|(key, _)| Some(key)) }),' \
  the_read_only_lookup_never_creates_a_key -- -p etude-keep

mutation_verdict "keep mutation"
