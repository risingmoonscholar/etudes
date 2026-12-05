# Security

Études runs with the permissions of one local user. Sweep organizes files, stash
holds them for later, unpack extracts archives, and pack creates archives.
The checks below cover accidental disclosure, changed files and untrusted
archive input. Code already running as you can read your files, change them
between checks, or use your journal key.

## What holds

### Network and processes

The built-in tools work locally. They install no daemon, menu-bar app or login
item. `etudes mcp` serves requests on standard input and output when started.
It runs the local `etudes` executable for tool calls. Stash has no scheduler
that wakes up when a deadline passes.

The classification engine, `etude-core`, has no normal or build dependencies.
A test checks the resolved dependency tree. Another checks the built sweep
binary for known networking symbols. On macOS, `scripts/no-network-test.sh`
first requires a TCP connection to succeed outside the sandbox and fail inside
it. It then runs the tests with network access denied. It exits 2 if it cannot
establish the control. It runs one unpack process-control test outside the
network sandbox because that test needs to observe a child process.

The suite exercises unpack's system `unzip`, `tar` and `gunzip`, its `df`
free-space query, pack's `gzip`, MCP dispatch and test proposer executables.
The suite does not require a successful real login keychain operation through
`/usr/bin/security`, or force the macOS package check to fall back to `mdls`.
The developer diagnostic `journal-dump` uses `ps` in its process watchers.
The sandbox establishes only that the exercised paths work under denial.
An executable you supply to `sweep --proposer` inherits your environment and
permissions. Sweep places no network restriction on it.

### Journal keys

`etude-keep` seals each journal write with XChaCha20-Poly1305, a 256-bit key
and a fresh random 192-bit nonce. It chooses the key in this order.

1. If set, `ETUDE_JOURNAL_KEY` must contain exactly 64 ASCII hex digits. An
   invalid value stops the operation. Supply random key material and retain it
   for undo. There is no password derivation. The tools do not save this key.
   Environment inspection, child processes and shell tracing can expose it.
2. If the state directory contains `journal.key`, the reader checks the file
   type, permissions and identity. An invalid file stops key lookup. Anyone
   who obtains this file along with the journals can decrypt them.
3. Otherwise, on **macOS**, the tools use the login keychain via
   `/usr/bin/security`. Creating a key includes a read-back check. If the
   keychain is unavailable and the state directory has no undo records, the
   first write creates a random local `journal.key` with mode 0600. On
   **Linux**, `/usr/bin/security` and D-Bus / Secret Service are not used; if
   the state directory (`$XDG_STATE_HOME/etudes`, default
   `~/.local/state/etudes`) has no undo records, the first journalled run
   creates a random `journal.key` with mode 0600 (readable only by you) and
   reads it back before use. In either case, creating `journal.key` reports
   the path on standard error and the counter `journal_key_files_created` in
   its JSON result. Existing records prevent minting a second key.

There is no plaintext journal fallback. Where accepted, `--no-journal` skips
the record and removes undo for that operation. Key loss also removes undo.
[Journal storage and key recovery](docs/undo-and-journals.md)

### Undo

Sweep undo and stash pop move recorded items back. When choosing the latest
operation, undo refuses an unreadable or non-regular journal or an ambiguous
ordering, including a tie in modification times that would decide the choice.
The journal reader compares the discovered file with the opened file before
and after reading. This detects replacements and changes during the read.
It does not serialize concurrent undo operations. `stash pop` also refuses
when it cannot establish the requested batch from the journals.

Pack and unpack create new output. For a journalled run, each obtains the
key and tests the state directory by creating and removing an empty file
before packing or extracting. An unusable key returns exit 2 with
`journal_key_unavailable`. A failed directory probe returns exit 3 with
`journal_write_failed`. Neither publishes output. `pack --dry-run`,
`unpack --list` and `--no-journal` do not acquire this key.

Both tools record the published output so the journal identifies what actually
appeared. A successful journalled creation (exit 0) has an undo record. If
publication succeeds but saving the final record fails, the output stays. A
full disk can cause this, as can an access rule other than the file's own mode
that stops the output being read back. The result is `incomplete`, exit 3,
with `journal_write_failed` and `details.undo.recorded` set to `false`. A
failed save removes its partial temporary file.

An archive can hold a file whose mode denies even its owner the read, and a
umask can give a new archive such a mode. To hash that file, the tool adds
the owner-read bit without following a link, reads the file, checks that the
same file is still at that path and puts the mode back exactly. `etudes undo`
does the same when it checks the file. Between those two steps the file is
readable by its owner only. If the process is killed in that interval, the
owner-read bit stays set.

For these records, `etudes undo` checks the entire surviving output before
deleting anything. For each regular file it compares device, inode, size,
modification time to the second, a hash of the file's edges and a full
SHA-256. For a recorded symlink it hashes the link text. For a directory it
checks device, inode and the names of its children. A changed item, a
replacement with identical bytes, or an added child causes exit 3 with nothing
removed. An already missing item is allowed. Undo leaves the input archive
or source folder alone.

Deletion is a second pass. Undo checks each item's metadata again immediately
before removing it. It does not hash the bytes again. An in-place edit after
the hash check can be deleted if the metadata still matches. A change detected
during deletion can leave the undo partly complete. Directories are removed
with `rmdir`, so a new child prevents removal of its parent.

### What JSON reveals

Sweep's plan JSON reports counts by category for files it classifies as
personal records. It omits those paths. The same output can name the root,
group members and ungrouped files. Redaction depends on the command. Pack
can list relative paths and per-file hashes, and unpack can list member names.
Stash has separate rules for disclosing origins.

## Sweep

### What sweep reads

The scanner uses `symlink_metadata` for directory entries and project markers.
It counts and skips links during traversal. A symlink can mark a project
without sweep reading its target.

Before a journalled move run, sweep fingerprints each planned regular file.
It reads up to 4 KiB at the start and up to 4 KiB of the remaining bytes at
the end. Files up to 8 KiB are read in full. Directories and symlinks are
fingerprinted from metadata. This hash detects accidental changes and cannot
authenticate a file. `--no-journal` skips this read. A same-volume rename
does not read the payload. A cross-volume move reads the whole file to copy
it and verifies the byte count before removing the original.

`--inspect-content` needs separate consent at a terminal. `--yes` does not
grant it. Without consent, sweep continues without this inspection. The
inspector reads selected plain-text formats and can only add files to the
set left alone. It has no PDF, Office or archive parser.

### When contents influence a destination

`sweep PATH --plan --intent TEXT` selects the built-in proposer by default.
`--plan --proposer builtin` also selects it. `--proposer none` records the
intent without running it. An ordinary scan, apply or plan with neither
option does not run the proposer. The flag is the consent for this read.

Sweep gives the proposer only eligible items. Files held as personal records,
project files, packages, downloads in progress, recent files, symlinks and
hidden items are excluded. For eligible regular files with a recognized text,
Markdown, code, data or log extension, the proposer can open the file with
`O_NOFOLLOW` and read the first 4,096 bytes. It discards a prefix containing
a NUL. Other file types are judged by name.

The built-in proposer counts keyword matches in names and text locally. It
has no model, weights, training, subprocess or persistent state of its own.
A new destination name comes from the intent, an existing folder or a saved
preference. It never copies words from the file into the plan, output or
`--remember` preferences. An assignment can reveal which topic matched.
`details.proposer.content_files_read` counts usable text prefixes. The plan
summary changes when that count is nonzero. The read receipt also records
prefix read attempts, including discarded reads, under `proposer_text_prefixes`.

An external proposer receives eligible names, sizes, proposed groups, visible
folder names, saved preferences and the intent over standard input. The
request contains no file bytes. Both proposers return an ordinary proposal
that sweep validates against the bound plan. Accepting a proposal moves
nothing. Applying the plan uses the normal move and journal checks.

The standalone `etudes proposer` reads its request from standard input.
By default it has no file paths to open. With `--root DIR` it can read the
same text prefixes for plain filenames in the request directly under DIR.
Here the caller supplies the item list.

### Apply and undo moves

**Folder and item identity.** Before each move, apply checks the destination
folder's device and inode against the identity seen during planning or when
it created the folder. It also checks the source folder and item. Undo checks
the original source folder against the journal before moving a file back.
A detected folder replacement stops further moves.

**On macOS.** Sweep opens both folders without following a link in the final
component, checks their identities on the open descriptors, and checks the
source item's identity inside its open folder. Rename, the link-then-unlink
fallback, and cross-volume copy and source removal operate relative to those
descriptors. Replacing a folder path with a symlink cannot redirect these
operations. On macOS, unless `--include-tagged` was given, apply checks for a Finder
tag just after each move and uses the same checks to return a tagged file. A file it cannot return stays at its destination and is
reported.

**Checks by path.** Finder tag and locked-flag checks still use paths. macOS
also refuses a rename if the file becomes locked after the check. Off macOS,
folder identity checks and the move itself use paths. A replacement between
the check and the move can change the result.

**Remaining races.** An open folder can itself be moved. The file then leaves
or lands in that folder at its new location. On undo, a folder that apply
created has a recorded identity. For a pre-existing destination, undo takes
its identity when checking the moved file and cannot detect an earlier swap
from that folder check. Undo uses the recorded inode for a rename. A
cross-volume copy has a new inode, so undo binds it to its identity at undo's
check.

## Stash

Stash moves items into a hidden holding folder. The files themselves remain
readable to their owner. A return deadline (`--for`) is a reminder.
Restoration requires a command such as `stash pop`.

`--ttl` separately authorizes permanent deletion after expiry. `stash gc`
checks expired batches. A successful journalled stash or selection runs the
same purge unless given `--no-gc`. This automatic purge skips the batch just
created, uses only an existing key and does not run after a refusal, plan
export or `--no-journal`. Status and list never purge. A batch without
`--ttl` is never eligible.

Before purging, stash checks that the real holding folder is a directory
named `.stash-…` directly under the recorded root, and that each remaining
item's parent resolves inside it. It unlinks files and links and recursively
removes held directories, including their contents. These are path checks.
Deletion cannot be undone. Automatic purge reports `details.purged_expired`.
Explicit `stash gc --dry-run` reports what it would delete.

## Unpack

Unpack opens the source archive without following a final symlink and copies
it once. Listings and extraction use that private copy. Replacing or rewriting
the original after preflight cannot change the bytes the extractor reads.
Normally the mode-0600 copy is unlinked before any archive bytes are written
and passed to child processes by a read-only descriptor. Where the descriptor
path cannot be opened, unpack keeps a randomly named private file. Code
running as you can find or alter the named copy. A killed process can leave
it behind.

The system tools decode archive members. Unpack checks their listings before
extracting, including members outside a requested `--only` selection.

| Refused in a ZIP or tar listing | Reason |
|---|---|
| Symbolic or hard links | A link can point outside the destination or direct a later write there. |
| Device nodes, FIFOs and sockets | Extracting these would create special filesystem objects. |
| Setuid or setgid mode | The file would carry privileged permission bits. |
| Traversal, absolute, drive or UNC paths | The member name can escape the destination. |
| Missing or inconsistent type information | A name alone cannot establish that a member is safe to create. |

Listing and extraction are separate parses. A deceptive listing or a bug in
a system parser can cause a write the listing did not predict. Unpack runs
the system tools with your permissions. Its staging audit happens after
extraction and cannot contain writes while the extractor runs.

Unpack measures logical bytes in staging during extraction and after the
child exits. The default limit is half the free space, clamped to 1–64 GiB,
or 64 GiB if free space is unknown. `--max-size` sets a different limit.
A writer can overshoot between checks and while stopping. There is no CPU
or elapsed-time limit. Nested archives remain files. A later extraction has
its own budget.

Before publication, unpack audits the staged tree for containment, ordinary
file types, link counts and privileged modes. On macOS, if the input carries
a quarantine attribute, unpack applies it to each output file and directory
and verifies it by reading it back. It publishes with `renamex_np(RENAME_EXCL)` where supported. An existing destination,
including an empty directory, causes refusal. On volumes without exclusive
rename, unpack claims the destination with `mkdir`, then renames staging
onto it. The claimed folder is briefly visible and empty. If another writer
adds a file, publication fails and leaves the folder and its contents intact.
The final rename uses a path. A same-user process can replace the claimed
folder in that interval.

Cleanup of abandoned staging checks the expected name, an owned real
directory, and an owned, singly linked regular lock file of the expected
length. It verifies the directory device and inode in the marker and takes
the lock. Code running as you can forge the marker for another folder or
swap the path after the last check. Cleanup can then remove that folder.

## Pack

Pack walks the selected tree with `symlink_metadata`. It skips symlinks
without archiving or following them. It always omits entries named `.git`
and non-directory entries named `.DS_Store` or starting with `._`. It
applies `--exclude` and, by default, rules in `.gitignore` files. Selected
FIFOs, sockets or devices cause refusal. `--dry-run` performs the walk and
secret checks without writing an archive.

Before writing, pack checks the relative names of selected regular files,
ignoring ASCII case. A match refuses the entire archive.

| Name check | Matches |
|---|---|
| Environment files | `.env` and `.env.*`, except the exact variants `example`, `sample`, `template` and `dist` |
| Keys and keystores | `id_rsa`, `id_dsa`, `id_ecdsa`, `id_ed25519`, or a name with a nonempty stem before `.pem`, `.key`, `.p12`, `.pfx`, `.jks` or `.ppk` |
| Credentials | `.npmrc`, `.pypirc`, `.netrc`, `.htpasswd`, `credentials.json`, `secrets.yaml`, `secrets.yml`, `secrets.json`, `service-account*.json`, and `.aws/credentials` at any depth |
| Kubernetes configuration | `kubeconfig`, any name ending in `.kubeconfig`, and `.kube/config` at any depth |

A name ending in `.pub` bypasses the name check. For each remaining nonempty
file that passes by name, pack checks the first 64 bytes. A prefix starting
with `-----BEGIN` followed by a space and containing `PRIVATE KEY-----`
also refuses the archive, even under a template or public-key name. These checks cannot find
arbitrary tokens, passwords or private data in ordinary files. The prefix
check and the archive read are separate. Pack opens payload files with
`O_NOFOLLOW` and compares device, inode and size with the walk. Directory
traversal and reads of `.gitignore` still use paths. The walk does not freeze
the source tree, and a same-size in-place edit can change the bytes packed.

Pack refuses an output inside the source and an existing destination. It
writes an exclusive mode-0600 temporary file beside the destination and
syncs it before publication. On macOS it uses `renamex_np(RENAME_EXCL)`.
Where exclusive rename is unsupported it creates a hard link to the complete
file and removes the temporary name. Both operations refuse an occupied
destination. An optional manifest is published separately. If that step
fails, the published archive stays. Pack attempts to record the archive alone
and reports the manifest error.

Pack sorts entries by path bytes, zeros timestamps and ownership, normalizes
permissions and omits extended attributes. For gzip output it pipes its tar
stream to `/usr/bin/gzip -n -6 -c` with an empty environment. These choices
make unchanged inputs reproducible with the same compressor. The reported
SHA-256 allows comparison with a trusted digest. Determinism and an unsigned
digest alone cannot establish authorship or integrity.

## What does not hold

**Journal metadata stays visible.** Each sealed payload is padded to a 4 KiB
boundary. Length reveals the size bucket, and file modification times reveal
activity. Encryption cannot protect against a process that can use your
login session or read the local key file.

**A power cut can separate a move from its record.** The move engine writes
the base journal before moving anything. It records each completed move with
a barrier before the next move and flushes at the end. With ordered writes,
the newest surviving move can lack its progress record, or a record can
survive without its move. Undo reconciles those cases against the filesystem.
This ordering does not protect against disk failure or hostile changes.

**Release verification is limited.** CI runs `cargo deny` on the dependency
tree. The release process provides no `cargo vet` audit, reproducible binary
build, published release checksum or signature. Installing from git requires
trust in the source and the dependencies Cargo builds. There is no panic
handler that scrubs paths.

**Terminal gates limit accidental disclosure.** The following checks inspect
standard input. A process controlling a pseudo-terminal can satisfy them.

| Surface | What requires a terminal |
|---|---|
| `stash status --all --paths` (also `list --all --paths`) | Showing full stash roots when `--show-origins` is absent. |
| `journal-dump FILE` (developer tool) | Printing the decrypted paths in that journal. |
| `sweep --inspect-content` | Giving consent to optional content inspection. |
| `sweep review` | Interactively accepting, skipping or renaming proposed groups. |
| `sweep forget` | Confirming destruction of a shared key when stash records exist and `--yes` was omitted. |

Without stash records, `sweep forget` can proceed without a terminal.
`--yes` explicitly allows it with stash records present. Forget removes
sweep, unpack and pack records. Destroying a stored key can strand stashes
that rely on it. Forget cannot destroy an environment key or copies of a key.

**Stash origins are an explicit disclosure to any caller.** By default
`stash status --all` shows IDs, deadlines and redacted roots. The JSON root
is `<redacted>` and rows omit `origins`. With `--show-origins`, status and
its `list` alias reveal the stash root and up to 50 distinct parent folders
per stash. These fields do not name the held items. The MCP tool
`etudes_stash` accepts the same request with `action: "list"` and
`show_origins: true`. This works without a terminal, including when the
CLI also receives `--paths`. Giving a caller access to that tool gives it
access to those folder names.

## Checking any of this

With the tools on your path, each contract describes its own command's
capabilities. Sweep also reports its compiled privacy settings.

```sh
sweep verify
sweep contract --json
stash contract --json
unpack contract --json
pack contract --json
```

From the repository root, run the workspace tests and the macOS network
check. The latter requires network access for its control connection.

```sh
cargo test --all
scripts/no-network-test.sh
```

The stress harness builds its archive fixtures from scripts. It reports
cases it could not exercise as unproven. To check pack's refusals, compare
archive bytes and run an unpack round trip, select scenario 142.

```sh
bash stress/run.sh 142
```

## Reporting

For a suspected vulnerability, open the repository’s Security tab and choose
[Report a vulnerability](https://github.com/risingmoonscholar/etudes/security/advisories/new).
The report is private. This is a small project with no guaranteed response time.

Report ordinary bugs in [public issues](https://github.com/risingmoonscholar/etudes/issues).
