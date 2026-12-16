# Undo, status and journals

How the tools record what they did, report it, and reverse it. Back to the [README](../README.md).

## One history and one undo

`etudes history` lists the undo records of sweep, stash, unpack and pack in one
list, newest first. Each row gives an id, the tool, a state, counts, whether
the operation can still be reversed, and when it was made. It never prints a
file name, it changes nothing, and it never creates a key.
`etudes history --tool unpack` shows one tool, and `--json` gives the same
rows to a program.

The state `completed` means every item in the record was moved or made. It
does not mean nothing was left behind. A record holds only the items the run
chose to move, so a stash that left a locked file or a project folder in place
is `completed` too. The result of the run itself says what it left: for stash,
`clear` is false and the counts say why.

`etudes undo ID` reverses the operation with that id. `etudes undo` with no id
reverses the newest operation of any tool that can still be reversed. If a
newer record cannot be read, it stops and asks you to name an id.

Sweep and stash moved files that were already there, so their undo moves the
files back. Unpack and pack made something new, so their undo deletes it: the
folder that unpack extracted, or the archive (and the `--manifest` file) that
pack wrote. The archive you unpacked and the folder you packed are never
touched.

### macOS moves between volumes

Sweep and stash copy into an exclusively created stage named for the operation.
Before publication and during rollback they compare the stage name with the
current identity of the open file. Apple's FAT driver uses the first cluster
as the file ID and assigns a temporary ID to empty files. SQLite handles
this transition on both msdos and exFAT. [Apple FATVolume](https://github.com/apple-oss-distributions/msdosfs/blob/msdosfs-788.100.31/msdos_appex/FATVolume.m#L94-L119),
[SQLite file IDs](https://github.com/sqlite/sqlite/blob/version-3.49.1/src/os_unix.c#L1438-L1455)
and [filesystem selection](https://github.com/sqlite/sqlite/blob/version-3.49.1/src/os_unix.c#L6455-L6460).

The synced copy is published with exclusive rename. On a volume that returns
`ENOTSUP`, the tool first checks that the final name is absent, including
dangling symlinks, then calls `renameat` inside the same open directory.
This fallback relies on the selected destination's writers being trusted.
An interrupted stage can be found by its operation ID during undo or pop.
Rust requests `F_FULLFSYNC` on macOS. Where the volume declines that request,
the copy retries with `fsync`. [Rust file sync implementation](https://github.com/rust-lang/rust/blob/0ef1bc386059596dada8fb65b50425aab2ea637a/library/std/src/sys/fs/unix.rs#L1266-L1275),
[Apple rename(2)](https://github.com/apple-oss-distributions/xnu/blob/xnu-11215.81.4/bsd/man/man2/rename.2)
and [fcntl(2)](https://github.com/apple-oss-distributions/xnu/blob/xnu-11215.81.4/bsd/man/man2/fcntl.2).

### Linux moves between filesystems

Sweep and stash protect files from loss or exposure caused by their own moves.
The move trusts processes running under the same user ID, administrators,
members of groups granted directory write access, and writers authorized by
a selected volume's mount policy. This includes people who already have write
access to the destination file. A writer with that permission can change the file as soon as the move
finishes.

New destination folders are made one level at a time from folders already
opened beneath the root, never by following a path or a symbolic link. If
another process renames one of those open folders out of the root mid-move,
the next new subfolder is made at its new location. That subfolder stays
empty: each file move checks the destination folder's identity first and
refuses. Renaming the folder needs write permission on the folders involved,
so such a process is outside the threat model above.

A cross-filesystem move copies the file's logical bytes. A sparse file may
need space for its full length. The tools stage the copy, check its ownership
and permissions, sync its contents, and publish it under the final name in one
operation. A sync client or indexer opening the final name sees a complete
file. The destination directory is synced before the source is removed. The tools then sync the source directory where supported. An unsupported directory sync (`EINVAL` or `ENOTSUP`) is skipped. Any other source sync failure after unlink adds a durability notice to the completed move. [fsync(2)](https://man7.org/linux/man-pages/man2/fsync.2.html).
Cross-filesystem moves require readable mount information under `/proc/self`
to identify the mounted drivers and their `nosuid` flags.

The first choice is an unnamed file opened with `O_TMPFILE`. Closing the
last descriptor discards an unpublished copy, including after a process kill.
The tools can adjust the ownership while it is unnamed. They publish from
the pinned descriptor with `linkat(AT_EMPTY_PATH)`. Linux 6.10 allows this
for matching credentials. An `ENOENT` triggers a second attempt through
`/proc/self/fd`, which also supports older kernels. [Linux v6.14 file creation](https://github.com/torvalds/linux/blob/v6.14/fs/namei.c#L3859-L3897)
and [v6.10 descriptor lookup](https://github.com/torvalds/linux/blob/v6.10/fs/namei.c#L2425-L2431).

Only an `EOPNOTSUPP` from the unnamed open allows a named stage. In the
destination directory the tools reserve `.etude-stage-<operation-id>-<number>`
using exclusive creation. An occupied staging name belongs to whoever put it
there. The tools try up to 128 names. The msdos driver can truncate different suffixes to one 8.3 name. [Linux v6.14 msdos name formatting](https://github.com/torvalds/linux/blob/v6.14/fs/fat/namei_msdos.c). They check the actual empty stage's
owner, group and initial permissions before writing any source data. Setgid
directories, `grpid` mounts and synthetic ownership can assign a group that
differs from the caller's. Checking this same inode also works when a filesystem
omits its on-disk default from the mount options. A named stage with mismatched
ownership is refused. After the copy is ready, `renameat2(RENAME_NOREPLACE)`
publishes it only if the final name is free. [ext4 group inheritance](https://man7.org/linux/man-pages/man5/ext4.5.html),
[XFS group inheritance](https://man7.org/linux/man-pages/man5/xfs.5.html)
and [exclusive rename](https://man7.org/linux/man-pages/man2/rename.2.html).

**After an interruption.** Throughout named staging the source stays in place.
A kill before publication can leave an empty, partial or complete hidden file.
A kill after publication and before source removal can leave two complete files
at their normal names. Once source removal succeeds, the move has landed and
ordinary journal recovery applies. On an ordinary error the running tool
checks the open inode against the name and rolls back while another copy
remains and the directory permits safe removal.

Apply looks for possible stages in its planned destination directories. Undo
and pop inspect the immediate contents of the recorded destination folders
and folders the operation created. Even a kill during the first item leaves
a discoverable stage. The notice identifies the operation's stage by name
and prints a shell-quoted `rm --` command. Verify that the original is intact
and the previous operation has stopped before removing it. A matching name
alone cannot authorize automatic deletion.

If publication finished before the kill, the original and destination can
both exist as regular files. Even identical files or two links to one inode
could be an `EEXIST` collision, so the journal authorizes neither removal:
undo and pop never delete either copy and do not compare their bytes. For
that first unrecorded move, they keep both files, record a move notice
(`Possible interrupted copy. Both files were kept.`), print both paths with
a shell-quoted `rm --` command to run after manual verification, mark the
unstarted suffix of planned entries as held, save the journal, and continue
restoring earlier recorded moves. On macOS undo does the same for one file
under both names (a link-then-unlink move cut off between the two): another
process may have made the second link, so undo no longer removes it.

**Access checks.** The copy must preserve the Linux owner and group. Linux
vfat, msdos and exFAT supply permissions from the mount. Moving to one of
these volumes accepts that policy, including directory write access on mounts
with mask 0000. Whenever the effective mode grants new group or other read,
write or execute bits, the CLI and JSON (`details.move_notices`) report the
newly granted access (`readable`, `writable`, `executable`, or combinations
of them) and who gained it (`everyone on this computer`, `the file's group`
or `other users` at the destination). After copying, syncing and publishing,
the tools check the completed inode's ownership, effective mode, link count,
size and timestamps (without rereading source or copy bytes) before removing
the original. The sealed base records the original mode. Undo and pop restore the recorded mode, subject to the set-ID rule below, and check it after applying permissions. Without a recorded mode they use the held mode, capped at owner read/write when the holding volume masks permissions. They report the effective mode when it differs from the held copy. The sealed `done` journal frame stays at its released three
fields. The legacy move line stores zero for pre-1970 times. A separate line stores the signed timestamp for readers that support it. Recovery accounts for FAT and exFAT timestamp rounding, range limits
and mount timezone offsets against the original recorded modification time.
[Linux v6.14 magic numbers](https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/magic.h),
[FAT modes](https://github.com/torvalds/linux/blob/v6.14/fs/fat/file.c#L421-L455),
[exFAT modes](https://github.com/torvalds/linux/blob/v6.14/fs/exfat/file.c#L107-L142),
[FAT timestamps](https://github.com/torvalds/linux/blob/v6.14/fs/fat/misc.c#L259-L286)
and [exFAT timestamps](https://github.com/torvalds/linux/blob/v6.14/fs/exfat/misc.c#L61-L101).

On SELinux systems, the copy requests the source creation context before it
writes any data. When policy prevents preservation, the tool reports the
difference and accepts the context the destination enforces. It checks the
source and destination contexts again before unlinking. This follows the
default cross-filesystem policy in GNU mv. [GNU coreutils 9.7 move defaults](https://github.com/coreutils/coreutils/blob/v9.7/src/mv.c#L121-L148)
and [creation context handling](https://github.com/coreutils/coreutils/blob/v9.7/src/copy.c#L1012-L1075).

On filesystems with per-file permissions, the copy must preserve mode.
If either mount has `nosuid`, the tools clear the set-ID bits on the copy. An extended POSIX access ACL on either inode, a Smack label,
an NFSv4 ACL or another unhandled access attribute stops the move. The same
applies if attribute listing is unsupported. Direct probes can detect known
labels and ACLs, but cannot inventory filesystem-specific access attributes.
User extended attributes and source file capabilities are omitted.

On ntfs3 the kernel uses Linux mode and optional POSIX ACLs for regular-file
access. Its Windows security descriptor is available separately and is
omitted. The driver's `$LXUID`, `$LXGID` and `$LXMOD` attributes represent
the ownership and mode the tools already check. CIFS and SMB3 shares enforce
server-side access rules. `cifsacl` projects an ACL into mode bits and
`modefromsid` can obtain mode from a special SID. Neither reproduces the
server's complete ACL on another filesystem. Cross-filesystem moves involving
these shares are refused, including when the client cannot read the descriptor.
[ntfs3 documentation](https://github.com/torvalds/linux/blob/v6.14/Documentation/filesystems/ntfs3.rst),
[ntfs3 inode operations](https://github.com/torvalds/linux/blob/v6.14/fs/ntfs3/file.c#L1385-L1394),
[CIFS permissions](https://man7.org/linux/man-pages/man8/mount.cifs.8.html)
and [SMB mode mapping](https://github.com/torvalds/linux/blob/v6.14/fs/smb/client/inode.c#L1372-L1394).

**Name and timestamp checks.** The same-filesystem fallback links the pinned
source and syncs the destination directory. Both link-and-unlink and
copy-and-unlink require a readable destination directory. They recheck device
and inode immediately before removing a name. Linux `unlinkat` resolves the
name again, leaving a short interval in which a same-UID process can swap it.
On filesystems with per-file permissions, the tools refuse these fallbacks
when an access ACL has a named user entry with write permission, or when the
directory grants write to others without sticky protection. A group-writable
directory such as 0775 is usable. The tools trust the owner of a chosen
sticky directory, who can remove entries there under the sticky rule. Rollback
repeats the protection check. Ordinary exclusive rename remains available in shared and search-only directories.
[Linux v6.14 deletion checks](https://github.com/torvalds/linux/blob/v6.14/fs/namei.c#L3079-L3140),
[sticky directories](https://man7.org/linux/man-pages/man7/inode.7.html)
and [Linux v6.14 ACL entries](https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/posix_acl.h).

Before source removal, the copy must still have one link, the expected
metadata and the same nanosecond ctime sampled just after publication.
Linux v6.10, v6.11 and v6.12 obtained that timestamp from a coarse clock, so
two changes during one tick can have the same ctime. Linux v6.13 supports
multigrain timestamps on participating filesystems. This check detects
changes at the available resolution, within the writer threat model above.
[Linux v6.10](https://github.com/torvalds/linux/blob/v6.10/fs/inode.c#L2495-L2516),
[v6.11](https://github.com/torvalds/linux/blob/v6.11/fs/inode.c#L2606-L2628),
[v6.12](https://github.com/torvalds/linux/blob/v6.12/fs/inode.c#L2644-L2666)
and [v6.13](https://github.com/torvalds/linux/blob/v6.13/fs/inode.c#L2755-L2805).

### Undo of published archives and folders

Undo deletes only what it can show is unchanged. When unpack or pack
publishes, it records each file it made: the device, the inode, the size, the
modified time and the SHA-256 of the whole file. For each folder it made, it
records the device and the inode. Undo then checks every recorded item that is
still there:

- A file matches only when its device, inode, size, modified second and
  SHA-256 all match the record. A file whose bytes are the same but whose
  modified time changed, for example after `touch`, does not match.
- If a file was edited or replaced, or if a file that the tool did not make is
  in the extracted folder, undo removes nothing. It exits 3 with the reason
  `output_changed`, and it names up to five such paths.
- If every item matches, undo deletes the files and then the folders.
- An item that is already gone holds nothing to lose, so it does not stop the
  undo.
- An archive can hold a file whose mode lets nobody read it, even its owner.
  To hash such a file, unpack adds the owner-read bit, reads the file and
  puts the mode back exactly. Undo does the same when it checks the file.

When `unpack` or `pack` exits 0, `etudes undo` can take the work back, unless
you gave `--no-journal`, which keeps no record.

- The journal key is taken before anything is written. If it cannot be used,
  the tool refuses with exit 2 and the reason `journal_key_unavailable`, and
  nothing is extracted or packed. Fix the key, or pass `--no-journal` to work
  without undo.
- The state folder is checked next, also before anything is written. If a
  record could not be saved there, the tool refuses with exit 3 and the reason
  `journal_write_failed`, and nothing is extracted or packed.
- The record is written after the folder or archive is in place, because it
  holds the identity of what was published. That write can still fail, as
  when the disk fills. The extraction or the archive then stays, and the
  tool exits 3 with status `incomplete` and the reason
  `journal_write_failed`. It says that no undo record was saved, and
  `details.undo.recorded` is `false`. Remove the output by hand if you do not
  want it.
 A record of
unpack or pack expires after 30 days, like a record of sweep.

## Ask about an operation

To ask about an operation after the fact, without moving anything:

```sh
sweep status --id ID --json     # one sweep operation, by its id
sweep status PATH --json        # the operations recorded for a folder, each with its own undo step
stash status --id ID --json     # one stash operation, by its id
```

The id is `recovery.operation` in the result of the command that moved the
files. The answer gives a state (`refused`, `completed`, `interrupted`,
`reversed` or `partly_reversed`) and counts of planned, moved and reversed
items. `refused` is an apply that was turned away before it moved anything. It never
lists file names. An id that no journal holds gives exit 1 with the code
`unknown_operation`. `reversed` means nothing is still moved; `partly_reversed`
means some files are back and some are not. In `sweep status`, `in_progress` means a `sweep apply` is
running on that record now; its counts are what it has recorded so far, and it
gives no undo step until the apply returns.

In `sweep status`, `planned`, `moved` and `reversed` are states of each file: each
is a count of the files now in that state.

A result's `status` and `reason` always agree: when the status is `incomplete`,
`refused` or `error`, the reason is never `done` or `nothing_to_do`. An undo or
pop that had to leave a file behind exits 3, with status `incomplete` and the
code `operation_incomplete`. A failure that moved nothing has status `refused`.

When files are not where apply left them, `sweep undo` restores nothing for them
and says what to do. If you moved that folder, move it back and run the printed
command. If you deleted them, there is nothing to restore. `sweep undo` with no
folder keeps stopping at that record rather than reverse a folder you did not
name, so reach another folder's apply by naming it: `sweep undo FOLDER`, or one
apply by its id: `sweep undo --id ID`. In
`stash pop --latest` the same case prints the id of another stash, because `stash
pop --id ID` goes straight to one stash.

Two applies on one folder at once are not held apart. One wins. The other ends
in one of two ways, and timing decides which:

- **Refused before it moved anything** (exit 2, `plan_stale`): the folder
  changed under its plan, including when the other apply moved its files
  first. Nothing of its own needs undoing, and `sweep status` reports its
  record as `refused`. Scan and apply again.
- **Stopped part-way** (exit 3, `operation_incomplete`): it had moved at least
  one file and then collided. `recovery.operation` is an id that `sweep status --id` reports
  as `interrupted`. Its record notes where it stopped, so its undo moves back
  only the files it moved, never a file the other apply put in a place it had
  planned. The one exception is the move it was making when it stopped, if
  the rename or link that makes it failed in a way that could hide whether it
  took effect (a network volume that timed out, say): undo still checks that
  one place, as after a crash. If a different file is there now, undo leaves
  it and lists it as changed. It
  counts that move as never made only when nothing is at the destination and
  the file at the original path is the one recorded; otherwise it leaves the
  entry open. A copy left only under a hidden staging name never reached the
  destination, so that move counts as never made. A 0.5 release refuses to
  read that record rather than undo past where it stopped. Run `sweep undo`
  on the folder before planning again.

If the refused apply cannot record that it was refused, because the state
folder cannot be written, it tries three times, then removes its record. If
the record cannot be removed either, it marks every item in it as left in
place, through the record it still has open. Either way an undo of that
record moves nothing, so it cannot move back a file the other apply moved.
It exits 3 with `journal_write_failed`. If the record can be neither
rewritten, removed nor appended to, it stays as it was: do not undo that id.
A stash whose items were all marked left in place has nothing to restore, and
`stash pop --id ID` removes the empty folder it made.

The refused one says "FOLDER changed just now, perhaps by another run. Nothing
was moved. Scan and apply again." A `stash FOLDER` that loses the same race
before it moves anything also exits 2 with `plan_stale`, and says "Run it
again."

After the part-way ending, run `sweep undo` on the folder until it says there
is nothing left to undo. It reverses the apply that recorded the remaining
moves first, then the stopped apply, restoring every original path and byte.
This works even when the stopped apply's journal is the newest. Journals that
actually lost several move records are still refused without touching files.

Record order and a power cut. Each move's record is ordered behind its move with
a barrier sync, not a full drive flush, and a finished run is flushed once.
After a power cut, every surviving move except the newest has its record. The
newest move may lack one, or a record may survive without its move. `sweep undo`
and `stash pop` reconcile both.

You can undo an older apply before a newer one with `sweep undo --id ID`. It never
overwrites a file. If the newer apply moved those files, it restores none of them,
exits 3 and says to undo the newer one first; `sweep status FOLDER` lists each
apply with its own step. If both applies want the same place, the second to come
back stays where it is and says the place is taken. A folder the newer apply may
still need is kept; run the older step again later to remove it.

Each apply is undone separately. One `sweep undo FOLDER` reverses one apply of
that folder: of the applies that still have something to undo, the one whose
undo record was written last. Every undo writes its record again, so after an
undo that stops part way, by folder or by `--id`, `sweep undo FOLDER` goes back
to that same apply. Two undos of one apply at the same time do not both move
the files: where the state folder's volume supports advisory locks, the second
says another `sweep apply` or `sweep undo` is working on these files and waits. If the first
restored every file, the second says "Nothing to undo. Another `sweep undo`
restored these files." and exits 1 with `nothing_to_do`; if the first stopped
part way, the second restores the rest. `stash pop` does the same for two pops
of one stash. After an undo, sweep looks at what the next `sweep undo FOLDER` will
reach, and says so after the "Restored" line:

```console
Restored 3 files.
Another apply of this folder can still be undone. To undo it, run: sweep undo '/Users/you/Desktop'
```

- When more than one remains, it gives the count: `2 more applies of this
  folder have something left to undo. To undo the next one, run: ...`
- When the next one only left an empty folder, it says that undo removes the
  folder, and gives the same step.
- When the next one's record is missing more than one entry, it says that the
  step refuses it and moves nothing.
- When this undo could not put every file back, the folder step goes back to
  this apply. Another apply of the folder is then named only by its own step,
  `sweep undo --id ID`, to undo it before this one is finished.
- When an undo record does not open, sweep cannot tell whether another apply
  of the folder remains, and says so. A record does not open when it was
  written with another key, or when it was damaged or changed. If the next
  `sweep undo FOLDER` would stop at that record, the line says it stops there
  and moves nothing, and names another apply of the folder that does open by
  its `sweep undo --id ID` step, with what that step does. `sweep status
  FOLDER` also stops at such a record. Bring back the key that wrote it, or
  undo by id.

`sweep undo` with no folder says the same about the folder it undid. When an
undo restored every file and says nothing about another apply, no apply of that
folder is left to undo. `--json` gives the count in
`details.remaining_reversible`, `null` when a record did not open, and the
number of records that did not open in `details.records_not_opened`.

If `sweep undo` is killed after it has put the last file back, the folder that
`sweep apply` created can be left behind, empty. Run `sweep undo` again: it
removes that folder and finishes. It removes only a folder the journal says
apply created, and only if the folder is still the same one and has nothing
in it. A folder needed as an origin or guard by another live journal is kept;
unreadable history also keeps the folder. Undo reports how many empty folders
it retained for journals. A folder with anything inside it, or one that was
replaced, is left alone. Sweep's undo never deletes or overwrites a file.

If you moved files back by hand before running `sweep undo`, undo finds them
in place and says "N files were already back in place; the undo record now says
so." `stash pop` says the same for items. The record cannot tell a hand move
from an interrupted restore, so neither tool claims which one happened.

A `sweep status` that runs while an apply or undo is writing the record it
reads tries again for about a second. If the record is still changing, it says
an apply or undo is writing that record at this moment, that it is not damaged
and nothing was changed, and to run the same command again when that finishes.
It still exits 3 with `journal_unreadable`, retry `after_change`. A record that
a running `sweep apply` holds is listed as `in_progress`, with the line "sweep
is working on this record now. These counts are what it has recorded so far."
and no undo step. `stash status` of a stash that a running `stash` or `stash
pop` holds says "a `stash` or `stash pop` is running on it now; so far N of M
are in its holding folder" and gives `stash status --id ID` to see it again
when that finishes; `stash status --id ID --json` waits for that run instead.
A record that changes while `stash status` reads it is read again for up to 10
seconds. Neither tool calls such a record damaged.

A `sweep undo` or `stash pop` that waited for another run never acts on an
apply or stash made after it started, such as one that finished while it
waited. pop then says "the stash this pop would restore now was made
after this pop started, so nothing was restored."

## Where journals live

Journals are namespaced per tool and share one state directory, so `sweep undo`
and `stash pop` cannot reverse each other's work. The files are named
`sweep-ID.journal`, `stash-ID.journal`, `unpack-ID.journal` and
`pack-ID.journal`.

- **Override (`ETUDE_STATE_DIR`)**: takes precedence on every platform.
- **macOS**: `~/Library/Application Support/etudes` (`XDG_STATE_HOME` is ignored).
- **Linux**: `$XDG_STATE_HOME/etudes`, defaulting to `$HOME/.local/state/etudes`
  when `XDG_STATE_HOME` is unset, empty, or relative, per the
  [XDG Base Directory Specification](https://specifications.freedesktop.org/basedir/0.8/)
  (which places persistent actions history and undo history in `$XDG_STATE_HOME`).
  If an earlier Linux build from source already created
  `~/Library/Application Support/etudes` and the XDG folder does not exist yet,
  the tools keep using the existing folder so undo history is never silently
  orphaned, and print the `mv` command once on standard error.

## Encrypted undo without a login keychain

Both `sweep` and `stash` accept `ETUDE_JOURNAL_KEY`: exactly 64 ASCII hex
characters encoding a randomly generated 256-bit key. When set, it is used
instead of the login keychain. An empty, invalid, or non-Unicode value is
refused; it never falls back to another key or to a plaintext journal.

For a temporary session, generate a key with the operating system's secure
random source, then keep the same environment for apply and restore:

```sh
export ETUDE_JOURNAL_KEY="$(python3 -c 'import secrets; print(secrets.token_hex(32))')"
sweep apply /path/to/folder --yes
sweep undo /path/to/folder
stash /path/to/another-folder --json
# Save details.stash_id from the receipt, then restore that exact batch:
stash pop --id ID
```

Keep a durable copy in your secret manager if you need undo after that shell
closes. Supply that same key through the environment on later runs. Do not
use a password, repeat a short value, or generate a fresh key before undo.
The tools validate the encoding and size; they cannot measure the randomness
of a supplied secret. Do not paste a literal key into command arguments or
shell history, print it in logs, or enable shell tracing while supplying it.
Child processes inherit environment variables, and code running as you may
be able to read them. Unset the variable when the session is finished.

### When no keychain can be used

On Linux there is no login keychain integration (Secret Service / D-Bus is not
used), and on macOS over SSH or in CI the login keychain is often out of reach.
If `ETUDE_JOURNAL_KEY` is not set and the state folder holds no undo records,
the first run that keeps a record makes a random 256-bit key file there,
`journal.key`, readable only by you (mode `0600`), written via a private
temporary file, hard-linked atomically, and read back before use. Later runs
read that file directly (never invoking `/usr/bin/security` on Linux, and
before consulting the keychain on macOS). Read-only commands (`sweep status`,
`stash status`, `etudes history`) never create `journal.key` when absent.

- On Linux, the run that makes the file prints
  `etudes: created journal key at PATH (mode 0600, readable only by you)` on
  standard error (on macOS, `etudes: created local journal key at PATH (0600)`).
  With `--json`, its result has the counter `journal_key_files_created` with
  count 1 in `effects.counters`. A run that made no key file has no such
  counter.
- On Linux, `journal.key` is refused if it is a symlink, not a regular file,
  malformed, or readable by group or others (any `0077` mode bit set).
- The key file sits in the same folder as the records it protects. Anyone who
  can read that folder, or a backup of it, can read the records: the names and
  paths of the files a tool handled and hashes of their contents, not the
  contents themselves. Set `ETUDE_JOURNAL_KEY` (for example from a secret
  manager) to keep the key outside the state folder.
- If the state folder already holds undo records and no key can be had, the
  tool refuses with exit 2 and the reason `journal_key_unavailable`. Making a
  second key would leave those records unreadable.
- `sweep forget` removes `journal.key` when destroying the shared key (after
  asking or requiring `--yes` if stash records exist).

The encrypted journal format and cipher are unchanged. `sweep forget` cannot
destroy a supplied key and refuses key destruction while the variable is set;
you must remove all retained copies yourself. Losing the key loses undo.
Use a separate `ETUDE_STATE_DIR` for each key if you maintain multiple keys.
Bare `sweep undo` and `sweep undo FOLDER` refuse to search past an unreadable newer
journal, even for a named folder. The refusal lists up to five records that do
open, newest first, each with its folder and its `sweep undo --id ID` step, and
says how many more exist. `sweep undo --id ID` opens only that record, so it also
reaches an older apply of the same folder. Do not delete a record that will not
open: under the right key it is still good, and sweep cannot tell a wrong key from
an altered record. Stash folder pop authenticates every stash journal before filtering by
folder. An unreadable older journal also blocks it, even if already completed
or from another folder: exit 3 names the undo record that cannot be opened and
restores nothing, with files and journal bytes unchanged. Without that record the
tool cannot say where its files are now, so it does not claim to. This also applies to `stash pop` in the
current directory. Restore a known batch with `stash pop --id ID` and its original
key; exact-ID selection does not search unrelated journals.

If key acquisition fails, the only way to move files without a journal is
explicit `--no-journal` on `sweep apply` or `stash`. This writes no journal
and removes undo; `stash pop` cannot restore an unjournaled stash. Files then
need to be restored manually.

Undo and pop also refuse when journal discovery or reads fail, when a journal
entry is not a regular file, or when journals have identical modification times
and their order cannot be established. They do not guess which operation is newer.

### Records with the same time

Plain `sweep undo` and `sweep undo FOLDER` choose a record by its modification
time. A tie matters only between records that undo could choose: records that
still have something to undo, and for `sweep undo FOLDER` only records of that
folder. A finished record, or a record of another folder, never stops a choice.
A tie also matters only where undo would choose: between the newest records with
work left. When a newer record is already chosen, for example one that lost its
move entries, undo reports that record, and a tie between older records stops
it only if the search lands on one of them.
When two or more such records have exactly the same time, sweep cannot tell
which one is newer, so it moves nothing and exits 3. The message names each of
those records and gives a step that undoes only that record:

```text
sweep: 2 undo records that can still be undone have the same time, so sweep cannot tell which one is newer. Nothing was moved.
To undo one of them, run: sweep undo --id ID1
Or run: sweep undo --id ID2
To see the folder of a record, run: sweep status --id ID1
```

`sweep undo --id ID` searches no other record, so it works while the times are
the same. With `--json` the reason is `journal_times_tied`, retry
`after_change`, subject `journal`, and `details.same_time_records` lists every
tied id with its `command`. The message prints a step for every tied
record. For `sweep undo FOLDER` the first line says "undo records of this
folder".

`sweep status FOLDER` and `sweep status --id ID` choose nothing, so they still
list the records. A tied row says "This record has the same time as ID", and its
JSON row adds `same_time_as`, the other ids. Tied rows are in id order, and that
order says nothing about which one is newer. Use status to find the id you
want, then undo it by that id.

`stash pop --latest` refuses the same way when the newest live stashes were
made at the same time, or when legacy stash ids, which hold no time, have the
same modification time. Only live stashes count, and with `stash pop PATH
--latest` only that folder's. It prints `stash pop --id ID` for each one. `stash pop
FOLDER` needs exactly one live stash for that folder and uses no order, so a tie
does not block it.

Ties can happen on a volume with coarse timestamps (HFS+, exFAT, some network
shares), or after a tool sets file times.

An entry named like a record that is not a regular file, such as a folder or a
link, gets its own message. It names the entry and gives a step that renames
it, so the tools no longer read it: `mv -i PATH PATH.set-aside`.
