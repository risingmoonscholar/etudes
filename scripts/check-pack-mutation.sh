#!/usr/bin/env bash
# Prove the pack tests can fail. Each fault below removes one thing pack
# promises about what it refuses, what it writes and where, and the named test
# in `cargo test -p pack-cli` must turn red because of it -- not by a build
# error, and not in some other test.
#
#   1. A .env file is no longer refused as a secret (by name, or at the call).
#   2. A PEM private key under an innocent name is no longer refused by its
#      first 64 bytes (the prefix test, its 64-byte bound, or the call).
#   3. Headers carry a real mtime, or modes are not normalized to 0644/0755.
#   4. Publication drops RENAME_EXCL and replaces an existing destination.
#   5. .git is no longer always left out of the walk.
#
# A pattern that no longer matches stops the script. The sources are restored
# on any exit. Zero external tools: bash, python3, cargo.
. "$(dirname "${BASH_SOURCE[0]}")/rust-mutation.sh"

secrets=crates/pack-cli/src/secrets.rs
lib=crates/pack-cli/src/lib.rs
tar=crates/pack-cli/src/tar.rs
archive=crates/pack-cli/src/archive.rs
publish=crates/pack-cli/src/publish.rs
walk=crates/pack-cli/src/walk.rs
mutation_files "$secrets" "$lib" "$tar" "$archive" "$publish" "$walk"
mutation_baseline -p pack-cli

expect_caught ".env is not a secret by name" "$secrets" \
  'if name == ".env" {' \
  'if false && name == ".env" {' \
  environment_files_but_not_their_templates -- -p pack-cli

expect_caught "the name test is never consulted" "$lib" \
  'if let Some(why) = secrets::by_name(&item.path) {' \
  'if let Some(why) = secrets::by_name(&item.path).filter(|_| false) {' \
  files_that_look_like_secrets_refuse_and_write_nothing -- -p pack-cli

expect_caught "a PEM private-key prefix is not recognized" "$secrets" \
  $'    prefix.starts_with(b"-----BEGIN ")\n' \
  $'    false && prefix.starts_with(b"-----BEGIN ")\n' \
  a_pem_private_key_is_found_by_its_first_bytes -- -p pack-cli

expect_caught "the PEM test looks past its first 64 bytes" "$secrets" \
  'let prefix = &prefix[..prefix.len().min(PREFIX_BYTES)];' \
  '' \
  a_pem_private_key_is_found_by_its_first_bytes -- -p pack-cli

expect_caught "the content test is never consulted" "$lib" \
  'if secrets::by_prefix(&prefix[..read]) {' \
  'if false && secrets::by_prefix(&prefix[..read]) {' \
  files_that_look_like_secrets_refuse_and_write_nothing -- -p pack-cli

expect_caught "headers carry a non-zero mtime" "$tar" \
  'octal(&mut block[136..148], 0); // mtime' \
  'octal(&mut block[136..148], 1_700_000_000); // mtime' \
  a_short_file_is_one_normalized_ustar_block -- -p pack-cli

expect_caught "an executable file is not normalized to 0755" "$tar" \
  'Kind::File if executable => 0o755,' \
  'Kind::File if executable => 0o775,' \
  modes_are_normalized_to_two_values -- -p pack-cli

expect_caught "the archive keeps each file's own mode" "$archive" \
  'let mode = tar::normalized_mode(kind, item.executable);' \
  'let mode = std::fs::symlink_metadata(&item.absolute).map(|meta| std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o7777).unwrap_or(tar::normalized_mode(kind, item.executable));' \
  the_tar_holds_normalized_sorted_entries -- -p pack-cli

expect_caught "publication replaces an existing destination" "$publish" \
  'renamex_np(from.as_ptr(), to.as_ptr(), 4)' \
  'renamex_np(from.as_ptr(), to.as_ptr(), 0)' \
  the_temporary_file_is_private_and_published_without_replacing -- -p pack-cli

expect_caught ".git is walked like any folder" "$walk" \
  'if text == ".git" {' \
  'if false && text == ".git" {' \
  gitignore_rules_decide_by_default_and_git_is_always_left_out -- -p pack-cli

mutation_verdict "pack mutation"
