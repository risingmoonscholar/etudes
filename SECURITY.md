# Security

Written from the code, not from intent. Every claim here names the thing that
enforces it, so you can check rather than trust.

This replaces `docs/sweep/THREAT-MODEL.md`, which claimed `openat` with
`O_NOFOLLOW`, a path-scrubbing panic handler, `cargo vet`, reproducible builds
and published checksums. None of those exist, and none ever did. A privacy
tool asserting security machinery it does not have is worse than one that says
nothing, so that file is deleted rather than corrected.

## What holds

**No network.** `etude-core` declares zero dependencies, asserted by a test
against the manifest. `scripts/no-network-test.sh` runs the suite under
`sandbox-exec` with `socket(2)` denied, and proves the sandbox works first: a
control program that opens a TCP connection must succeed unsandboxed and be
denied under the profile. It is macOS-only, and exits `2` on any other host
rather than passing — a witness that quietly passes where it cannot observe is
worse than no witness.

The suite witnesses the code paths it exercises. It does not exercise the
`security`, `unzip`, `gunzip` or `tar` subprocess call sites.

**Apply reads a small part of regular-file contents when journalling.** Before
the first move, journalled apply fingerprints each planned regular-file source
by reading the first up to 4 KiB and, when bytes remain beyond that, up to 4 KiB
from the end. Files up to 8 KiB are read in full. Directories and symlinks are
identified from metadata and are not opened for this fingerprint. The hash
detects accidental changes; it is not an integrity check. With `--no-journal`,
this fingerprint read is skipped. A cross-volume move still reads the full
source to copy and verify it; same-volume rename does not read its payload.
`--inspect-content` is separate and off by default; it needs consent at a
prompt separate from `--yes`. Its plain-text inspection can only move a file
*into* "left alone" — it never influences a destination. There is no PDF,
Office or archive parsing.

**The built-in proposer reads the start of some text files, when asked.**
`sweep PATH --plan --intent TEXT` with no `--proposer`, or `--proposer
builtin`, runs a proposer that is part of sweep. It is the one path where file
contents influence a destination, so its limits are stated here in full:

- It is opt-in by flag. A scan, an apply, `--plan` without `--intent`, and
  `--proposer none` never run it. There is no prompt, because the flag is the
  request; `--proposer none` records an intent without it.
- It is given the plan's eligible items and nothing else. A personal record, a
  project file, a package, a download in progress, a recent file, a symlink
  and a hidden item are held before it runs, so it never opens one.
- It reads at most the first 4,096 bytes of an eligible regular file whose
  extension is plain text, Markdown, code, JSON, CSV or a log, opened without
  following a link. A file that holds a NUL byte is not used. Every other file
  is judged by its name.
- It runs in the sweep process. There is no subprocess, no network, no model,
  no weights and no training, and it keeps no state between runs.
- A folder name never comes from a file's contents. It comes from the intent,
  from a folder that exists, or from a saved preference. No word read from a
  file is printed, saved in a plan, or saved by `--remember`. What a caller
  can learn is one fact for each file: that it matched a keyword the caller
  supplied.
- Its answer is an ordinary proposal, checked by `etude_core::proposal::propose`
  like a stranger's. It can move nothing: only `sweep apply` moves files, with
  the same plan binding and encrypted undo as any apply.
- The plan summary stops saying `no contents read to decide` when it read any
  file, `details.proposer.content_files_read` counts them, and the read
  receipt counts them under `proposer_text_prefixes`.

**Symlinks are not followed during traversal.** The scanner reads entry
metadata with `symlink_metadata`, which does not resolve the target
(`crates/etude-core/src/scan.rs`). A symlink is counted and skipped, never
walked. The marker check is deliberately written the same way, after two
earlier versions got it wrong in opposite directions — one dropped symlinked
markers, one resolved a target outside the scan root.

**Journals are encrypted.** XChaCha20-Poly1305 from RustCrypto, a 256-bit key
from the login keychain by default, a fresh random 192-bit nonce per write.
`ETUDE_JOURNAL_KEY` explicitly supplies the same 256-bit key material without
accessing the keychain. It requires exactly 64 ASCII hex digits and rejects
invalid values without fallback. It is not a password derivation interface;
the caller must generate a random key and retain it securely for undo.
Supplied keys can be exposed through environment inspection, inherited child
processes, or shell tracing. They are not stored by the tools and cannot be
destroyed by `sweep forget`. See [docs/undo-and-journals.md](docs/undo-and-journals.md) for generation and restoration.
Neither key source permits an unencrypted journal. Explicit `--no-journal`
writes no journal and removes undo.

**`etudes undo` deletes only what it can show is unchanged.** Unpack and pack
make something new, so undoing them means deleting it. After it publishes,
each tool writes an encrypted record of every item it made: the device, inode,
size and modified second, the first-and-last-4-KiB hash, and the SHA-256 of
the whole file (of the target text, for a link). `etudes undo` reads every
recorded item that is still there and compares all of those. If one differs,
or if a created folder holds anything the record does not, it removes nothing
and exits 3. A copy with the same bytes under a new inode is a different file
and refuses. An item that is already gone holds nothing to lose and does not
refuse. The source archive and the packed folder are never touched.

What this does not give: the check and the delete are separate system calls.
Each item's metadata is checked once more immediately before its delete, but a
file rewritten in place in that interval, with its size and modified time put
back, would be deleted. The window is one item wide. Folders are removed with
`rmdir`, which fails on a folder that is not empty, so a file added during the
undo is not deleted with its folder.

The record is written after publication, because it holds the identity of what
was published. So it can fail when the work has succeeded: the extraction or
archive then stays, the tool says no undo record was saved, and
`details.undo.recorded` is `false`. `--no-journal` keeps no record. Writing a
record acquires the journal key, which can create one in the login keychain,
as for sweep and stash; `--no-journal`, `unpack --list` and `pack --dry-run`
never touch the key.

Undo and pop also refuse when journal discovery or reads fail, when a journal
entry is not a regular file, or when journals have identical modification times
and their order cannot be established. They do not guess which operation is newer.
Journal reads also check the discovered file identity against the opened file
before and after reading, refusing replacements or changes during that interval.
This check does not serialize concurrent undo operations.

Before each apply move, sweep checks that the destination folder is still a real
directory with the device and inode recorded during planning (or immediately
after sweep created it). Before each undo move-back, it checks the original
source folder identity recorded in the journal. A replacement detected by
these checks stops the operation before any further file moves. On macOS the
move itself is made into the folder that passed the check: the folder is opened
without following a link, its device and inode are checked on the open folder,
and the file is renamed, or copied across disks, into that open folder. A
folder replaced, or swapped for a link, after the check is refused, not
followed. An item apply finds tagged after its move goes back to its source
folder the same way, or stays at its destination and is counted as not
returned. The source side is held the same way: on macOS the folder the item
is in is opened without following a link and checked against the device and
inode recorded before the first move, the item's own device and inode are
checked inside that open folder, and the rename, the link-then-unlink fallback, and the cross-disk copy
and removal of the original are all made relative to the two open folders. A
source folder swapped for a link to somewhere else after the check is refused,
and nothing is moved for that file. Undo takes each file back out of the
folder apply moved it into, opened the same way. That folder is held to the
identity apply recorded only if apply created it; a destination folder that
already existed has no recorded identity, so undo holds it to its identity
when undo checks the file, and a swap before that check is not detected. The
file is held to the inode the journal recorded when it was renamed, and to its
identity at undo's check when it was copied across disks. Two checks still go by path: the Finder tag
check, because macOS has no call that reads an extended attribute relative to
a folder descriptor, and the locked-flag check. A lock set after its check
still makes the system refuse the rename. What remains: a checked folder can
still be moved as a whole after the check, and the file then leaves or lands
in it wherever it now is. On other systems both checks are made by path just
before the move, so a swap in that instant is not stopped there. None of this
defends against hostile code running as the same user.

**`--json` discloses less than the human output.** For files that look like
personal records it carries counts by category and never the paths.

**Nothing runs in the background.** The tools install no daemon (a program
that runs in the background), no menu-bar app and no login item. A tool runs
only when you start it. `stash` tells you when files are due back, but it does
not move them back on that date. It moves them back only when you run
`stash pop`.

## unpack: what it refuses, and what that is worth

unpack dispatches to the system `unzip`, `tar` and `gunzip`. It parses no
archive format itself, which is its main defence and also the shape of its
limits.

**Refused at preflight, before anything is written**, each naming the member
and offering a recourse:

| refused | why |
|---|---|
| symlink members | a dispatched extractor cannot be stopped from writing *through* a link, and the link itself points wherever the archive says |
| hard link members | can name an inode outside the target, so writing "inside" changes data outside |
| device nodes, FIFOs, sockets | nothing an archive of files needs; a surface this tool will not open |
| setuid/setgid bits | an extracted file must not carry authority its extractor did not have |
| traversal, absolute and UNC paths | the classic escapes |
| a listing that reports names but not types | a check that cannot run is not a check that passed |

Measured, not assumed: before this existed, `unpack lone.zip` reported
*"Checked 2 paths before writing anything"* and then landed
`shortcut -> /etc/passwd` in the target, because the name-only listing it
used could not see a member's type. Both `bsdtar` and Info-ZIP refused to
write *through* such a link on the machine this was measured on — but that
is version-pinned platform behaviour, not a contract this tool offers, and
the link itself was still delivered.

**What this does not cover, stated plainly:**

- **A listing that lies about types.** Listing and extraction are separate
  parses and can disagree. An archive that conceals a symlink from
  `tar -tvf` could still cause one to be created. Preventing that needs
  containment *during* extraction — libarchive's secure-extraction flags, or
  a sandboxed extractor — which is a different tool than the one that parses
  nothing.
- **Publication on volumes without a no-replace rename.** unpack extracts
  into private staging, audits it, and publishes with `renamex_np(RENAME_EXCL)`
  on macOS. An existing destination, including an empty folder created after
  preflight, is refused. When the volume returns ENOTSUP (for example exFAT),
  unpack first claims the destination with `mkdir`, then renames staging onto
  that folder. The destination is visible and empty for an instant. If another
  process adds files in that interval, publication refuses and leaves those
  files and the claimed folder intact, reporting what remains. A hostile
  process able to remove or replace the claimed folder in that interval is
  outside this protection; publication is not bound to an open folder handle.

- **A hostile process running as you.** unpack copies the archive into a
  freshly created 0700 directory and runs every listing and the extraction
  against that copy, so replacing or rewriting the original path after the
  preflight cannot change what is extracted. That closes the attack from
  another *user*. It does not close it from a process running under your own
  account: 0700 keeps others out and never you, and such a process can list
  the temporary directory and find the copy whatever it is named. A random
  name stops it being predicted, not being found. Closing this needs a handle
  with no name to find -- an unlinked descriptor -- which is a different
  design than a private copy, and this tool does not have it. If another
  process is already running as you, it does not need unpack to do anything.

- **A forged staging marker.** Cleanup of an abandoned staging folder checks
  the exact name, a real directory you own, a lock file that is not a link,
  singly linked, the right length and yours, holding that folder's device and
  inode, and a free lock. Code running as you can write all of that for a
  folder of its choosing, so it can make unpack remove a folder it names. The
  final removal also names the folder by path after the last check, so a swap
  at that moment by code running as you could delete another folder.

- **Nested archives.** A zip inside a zip is just a file here; unpack does
  not recurse, so the bound applies per invocation, not to what you unpack
  next.
- **CPU and time.** The write bound is on bytes landing on disk. A small
  archive that decompresses slowly is not bounded by it.
- **Parser vulnerabilities in the system tools.** Dispatching means their
  bugs are reachable. Keep macOS patched; unpack does not run privileged.

The honest claim is: *unpack refuses every dangerous member its listing
declares, writes nothing when it cannot judge one, and extracts the same
bytes it judged unless something is already running as you.* Not "safe
unarchive", and deliberately not "the checked bytes are the bytes
extracted" without that last clause -- six review rounds went into finding
out that the shorter sentence was not true.

**The attacks are public, on purpose.** `stress/scenarios/` ships in the
clone and builds its hostile archives at run time -- a symlink pointing at
`/etc/passwd`, a setuid bit, a FIFO, member names containing spaces,
newlines, `->`, and strings that mimic a mode column. None of it is novel:
Zip Slip, tar symlink traversal and setuid-in-archive are decades old and
sit in every security curriculum and CVE record. Publishing the scenarios
withholds nothing from anyone and is what lets a reader check the refusal
rather than trust it. A security claim whose tests are private is a claim,
not evidence.

The fixtures are generated rather than committed, and the reasons are
hygiene and reviewability, NOT secrecy -- an earlier draft of this section
implied otherwise and was wrong. Anyone who runs the script gets the same
archive a committed one would hand them. What differs is that a script is
readable where a blob is not, and that a committed malicious archive lands
on every clone's disk, gets indexed, and can trip endpoint scanners on
machines belonging to people who never ran the tests. Neither reason is a
security property.

## What does not hold, and is not meant to

**Ciphertext length leaks coarsely.** Journals are padded to the next 4 KiB
bucket. The test is named `padding_hides_size_within_bucket_not_across`, which
is exactly the claim: within a bucket, nothing; across buckets, an observer
learns roughly how much work was done. File mtimes leak activity regardless.

**Anyone with your login session has the key.** The keychain protects against
someone reading the disk, not against code running as you. Nothing here
defends against a local attacker who already has your account.

**No supply-chain verification.** `cargo deny` bans dependency categories in
CI. There is no `cargo vet`, no reproducible build, no published checksum, and
no signature. If you install from git you are trusting this repository and
whatever `cargo` resolves.

**A power cut can leave the newest move without its record.** Each journal
record is ordered behind its move with a barrier sync, not a full drive flush,
and a finished run is flushed once. After a power cut, every surviving move
except the newest has its record. The newest move may lack one, or a record
may survive without its move. Undo reconciles both; no file is lost.

**No protection against a filesystem race.** A file that changes between plan
and apply is handled — the apply re-checks — but this is not a hardened
against-an-adversary property, and the stress suite records where it could not
be proven on this machine rather than claiming it passed.

**Refusals are convenience gates, not boundaries.** `--inspect-content` and
`review` require a TTY. That stops accidental non-interactive use; it does not
stop a process driving a pty.

**Machine-wide reads answer only to a person at a terminal.** The operating
rule, applied wherever a command's reach exceeds the folder it was pointed
at: refuse non-interactive callers, and state the reasoning in the refusal.
Currently gated this way:

| surface | what it reveals or does |
|---|---|
| `stash status --all --paths` | every stashed folder's full path |
| `journal-dump` | the decrypted pathname history of every move |
| `sweep --inspect-content` | consent to reading contents at all |
| `sweep review` | interactive renaming |
| `sweep forget`'s key destruction | the key stash also relies on |

A TTY gate is a default-flip, not a boundary: a process driving a pty walks
through, deliberately and auditably. `stash status --all` without `--paths`
stays agent-callable -- ids, ISO deadlines and redacted roots are enough to
build a schedule against, which is the intended delegation surface.

**One machine-wide read has an explicit opt-in instead of a terminal gate.**
`stash status --all --show-origins` (also `stash list`, and
`show_origins: true` on the MCP tool `etudes_stash` with `action: "list"`)
answers any caller, an agent included. Each row then gives the stash's folder
and the folders its held items came from: at most 50 folders for one stash,
and never the name of an item. This is a deliberate exception to the rule
above. An agent that restores a stash needs to know where its items go back
to, and the caller must ask in so many words. It is never the default: with
no flag, every root is `<redacted>` and no row has `origins`. `--paths` is
unchanged and still refuses a caller that is not a terminal. A person who does
not want an agent to learn these folders must not give it the stash tool:
the flag is a statement of intent, not an access control.

**A stash can delete, and only what `--ttl` was given for.** `stash gc` is
explicit. A `stash` or `stash select` that succeeds also ends by doing what
`stash gc` does, unless `--no-gc`. Both go through one function. A stash
without `--ttl` is never a candidate. An expired stash is purged only if every
held path resolves inside its own `.stash-` holding folder directly under the
stash's folder, with no link on the way; items are deleted without following
links. The purge at the end of a stash never deletes the stash that run made,
never creates a key, and does not run after a refusal, an export or
`--no-journal`. `stash status` and `stash list` never delete. The result says
what was deleted in `details.purged_expired`. A deletion by either path cannot
be undone.

## Checking any of this

```sh
cargo test --all                # the suite
scripts/no-network-test.sh      # the same suite, sockets denied by the OS
sweep verify                    # what is compiled in, on this machine
bash stress/run.sh              # the adversarial harness
```

## Reporting

Open an issue. There are no users to coordinate a disclosure with, and
pretending otherwise would be theatre.
