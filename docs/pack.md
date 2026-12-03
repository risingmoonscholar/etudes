# pack

Pack copies the contents of a folder into one archive. The source stays in place. Back to the [README](../README.md).

```sh
pack project --dry-run                      # list the files that would go in
pack project                                # write ./project.tar.gz
pack project -o release.tar --manifest release.json --json
```

The default is `SOURCE-NAME.tar.gz` in the working folder. If you run pack
from the source or one of its subfolders, the default is beside the source.
For example, `pack .` inside `project` writes `../project.tar.gz`.
An explicit `-o FILE` or `--output FILE` must be outside the source. The suffix
chooses the format. Use `.tar` for plain tar and `.tar.gz` or `.tgz` for gzip.

## What goes in

Paths start at the contents of the source folder. Pack skips every `.git`
entry, `.DS_Store` and `._*` files, and symbolic links. It never follows a
link. A source that is itself a link is refused. A FIFO, socket, device or
name that cannot be represented as UTF-8 also stops the run.

Pack reads `.gitignore` in the source and in each folder it enters. Later
matches win, including `!` rules that bring a name back. Pack never enters
an ignored directory, so a rule inside it cannot bring back a file. The
`.gitignore` files themselves can go in the archive. Use `--no-gitignore`
to skip reading the rules. Add `--exclude '*.log'` to leave out a name at
any depth, or use a pattern with a slash to match a relative path. The flag
can be repeated. Pack keeps an empty directory, but drops one emptied by
ignore or exclude rules. If no regular file remains, it writes nothing.

## Why a file can stop the whole archive

Pack checks only regular files that would be included. A match stops the
whole run before it writes the archive, including on a dry run. The reason
is `secrets_found`. The result gives the count and up to 100 matching paths
with a reason for each. Exclude the file or add it to `.gitignore` to proceed.

The name check ignores ASCII letter case. It checks the path relative to
the source. These names can match at any depth.

| Kind | Names that match |
| --- | --- |
| Environment files | `.env` and `.env.*`, except `.env.example`, `.env.sample`, `.env.template` and `.env.dist` |
| Private keys and key stores | `id_rsa`, `id_dsa`, `id_ecdsa`, `id_ed25519`, and names with a nonempty stem ending in `.pem`, `.key`, `.p12`, `.pfx`, `.jks` or `.ppk` |
| Credentials | `.npmrc`, `.pypirc`, `.netrc`, `.htpasswd`, `credentials.json`, `service-account*.json`, `secrets.yaml`, `secrets.yml`, `secrets.json`, `kubeconfig` and `*.kubeconfig` (including `.kubeconfig` itself) |
| Credentials at a particular path | A file named `credentials` directly inside `.aws`, or `config` directly inside `.kube` |

A name ending in `.pub` passes the name check. The content check still applies
to it and to the four environment templates. The first 64 bytes must start
with the exact bytes `-----BEGIN ` (including the space) and contain
`PRIVATE KEY-----` to trigger a refusal. These checks cover names and PEM
headers only. A token in an ordinary text file or a key header later in a
file can go into the archive.

## Archive bytes and manifest

The same included paths, file bytes and executable bits produce the same
archive bytes for the same format. Compressed output also depends on the
gzip implementation. Pack sorts relative paths by UTF-8 bytes, sets the
timestamp, owner and group to zero, and omits extended attributes and ACLs.
Directories and files with any executable bit get mode `0755`. Other files
get `0644`. Pack writes the tar stream itself in Rust and resolves `gzip`
only from `/usr/bin`, `/bin`, or NixOS `/run/current-system/sw/bin` (never
`$PATH`). Gzip runs with `-n -6 -c` and a cleared, fixed child environment
(`env_clear()`, then `PATH` set to those trusted directories and `LC_ALL=C`,
eliminating `GZIP` and all other inherited variables) so the header omits the
source name and time. Both GNU/BSD `gzip` and BusyBox `gzip` are supported. On
macOS, `/usr/bin/security` (invoked for the login keychain unless `--no-journal`,
`ETUDE_JOURNAL_KEY`, or `journal.key` supplies the key) inherits the caller's
environment.

Pack writes a private temporary file beside the destination, then publishes
the complete archive atomically. It never replaces an existing name, even
if another writer takes the name while pack is working.

With `--json`, read `details.sha256` and `details.bytes` for the archive.
Each entry in `details.files` gives a relative path, size, mode and SHA-256.
`--manifest FILE` writes those manifest fields to a separate JSON file after
the archive is published. Its destination must also be vacant. If writing
the manifest fails at that point, the archive stays. For example, if another
writer takes the manifest name, pack returns exit 2, status `incomplete`
and reason `destination_exists`. A dry run checks the
names and headers and lists the files. It writes nothing, returns null for
the hashes and archive byte count, and refuses `--manifest`.

## Undo and exit codes

By default a pack that creates an archive and exits 0 has saved an encrypted
undo record. Run the command in `details.undo.command` or pass the persistent
`details.undo.id` to `etudes undo`. Undo removes the archive and its optional
manifest while their recorded identities and contents still match. If either
has changed or been replaced, it removes neither and exits 3 with
`output_changed`. It never removes the source.

| Exit | Meaning |
| --- | --- |
| 0 | `done`. The archive was written or the requested dry run finished. An explicit `--no-journal` skips the undo record and returns `details.undo.recorded: false`. |
| 1 | `nothing_to_do`. There are no files to pack. |
| 2 | A refusal, such as `secrets_found`, `unsafe_input`, `destination_exists`, `input_changed`, `unsupported_format`, `invalid_arguments` or `unknown_option`. An unusable journal key gives `journal_key_unavailable` before publication. |
| 3 | A failure such as `missing_input`, `permission_denied`, `insufficient_space` or `internal_error`. Read the status to see how far pack got. |

Pack checks the state folder before writing the archive. If it cannot write
there, it exits 3 with status `refused` and reason `journal_write_failed`.
If saving the record fails **after publication**, the archive stays.
Pack exits 3 with status `incomplete`, the same reason, and
`details.undo.reason` set to `record_not_saved`. Undo cannot remove that
output. Fix the key or state folder for future runs, or choose
`--no-journal` to create an archive without undo.

`pack contract --json` lists the reason codes and retry classes under
`details.refusal_codes`. See [JSON and exit codes](json-and-exit-codes.md)
and [undo and journals](undo-and-journals.md).
