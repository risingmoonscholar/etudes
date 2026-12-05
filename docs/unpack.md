# unpack

Unpack opens an archive without the surprises. Back to the [README](../README.md).

By default a successful extraction saves an encrypted undo record.
`etudes undo ID` removes the extracted folder while its remaining files are
unchanged and nothing has been added. A changed or added item leaves the
folder in place and gives exit 3. The source archive stays untouched.
`--no-journal` skips the record. An unusable journal key stops extraction before publication with exit 2
and `journal_key_unavailable`. An unwritable state folder stops it with
exit 3, status `refused` and `journal_write_failed`. If the record cannot be saved
after publication, the folder stays and unpack exits 3 with status
`incomplete` and reason `journal_write_failed`. See [undo and journals](undo-and-journals.md).

## An audited transaction

**Unpack publishes an audited transaction.** Extraction happens in a private
0700 staging directory beside the destination. Before tidying and again before
the final rename, a tree audit checks every actual member, including implicit
directories, for containment and type. Only directories and ordinary files
are accepted; links, special files, setuid/setgid modes and unreadable members
refuse publication. The requested destination appears with one rename after
the final audit. Failed runs remove staging; if removal fails, the diagnostic
names the remaining staging path or explicitly says its state is unverified.
Unpack holds the staging folder open while it works. If the destination's
parent is moved during extraction, the staging folder moves with it; unpack
finds it where it went, checks by device and inode that it is the same folder,
and removes it there. A folder that took the old name is not touched. If unpack
cannot find the staging folder again, it does not say nothing was left: it
names the old place and the hidden folder to look for.

SIGKILL itself still leaves a private folder until a later extraction into the same
destination under the same parent. That run removes the folder only when its name is exactly
`.{name}.unpack-{32 lowercase hex digits}.partial`, it is a real directory
owned by this user, its lock file names that very directory by device and inode,
and that lock can be taken. The extractor inherits the lock, so a surviving writer
also prevents removal. A symlink, a copy, a folder from an older version, a live
extraction and anything else unproved stay in place. Stderr names each folder
removed and each folder with that exact name left in place, and `--json` counts
them under `effects`. A failed removal is reported and does not block the new
extraction. On a volume without advisory locks, extraction works as before and its
leftover is never removed. See [staging recovery evidence](release-evidence/unpack-staging-recovery.md).

**Unpack's size budget is a monitored soft limit.** `--max-size N[G|M]` replaces
the default of half the target volume's free space. System extractors write
directly, so unpack measures logical file bytes every 100 ms and after exit,
then kills and reaps an over-budget extractor and measures again. Refusals
report the final exact byte total, limit and overshoot, with the code
`size_limit_exceeded`. `--max-size 0` is refused: the limit must be a whole number
above 0. Options may come before or after the archive. A relative path gets the
same free-space floor and limit as an absolute one. Read errors stop the
transaction instead of silently undercounting. This is not a hard write cap,
and filesystem allocation, metadata and the private archive copy are outside
that logical-byte measurement.

On 2026-10-06, macOS 27.0.1 arm64, the maximum measured overshoot in
`80-finder-unpack` was **16,777,215 bytes**: a 16,777,216-byte payload against a
one-byte limit. The scenario runs ZIP, tar and gzip with one-byte and 1 MiB
limits, three repetitions each (18 trials), and prints
`MEASURED_MAX_OVERSHOOT_BYTES`. Reproduce with `bash stress/run.sh 80-finder-unpack`.
This maximum describes that fixture on that host; larger or faster extractions
can overshoot further. There is no guaranteed maximum overshoot.

## System tools and child environment

Unpack resolves `unzip`, `tar`, `gzip`, and `df` only from fixed
administrator-controlled directories (`/usr/bin`, `/bin`, and NixOS
`/run/current-system/sw/bin`, in that order), never from `$PATH`, and checks
that each resolved path is a regular executable file. Bare `.gz` files are
decompressed by invoking the resolved `gzip` directly with `-d -c` rather than
the `gunzip` wrapper script. Every archive and `df` child runs with a cleared,
fixed environment (`env_clear()`, then `PATH` set to those trusted directories
and `LC_ALL=C`), eliminating inherited variables such as `TAR_OPTIONS`, `GZIP`,
`GZIP_BINDIR`, `BZIP`, `BZIP2`, `XZ_OPT`, `XZ_DEFAULTS`, `UNZIP`, `UNZIPOPT`,
`ZIPINFO`, and `ZIPINFOOPT` and preventing `ETUDE_JOURNAL_KEY` from leaking to
external tools. An Info-ZIP `unzip` built with Unicode support, as on
Linux, is run with `-UU`: in the `C` locale it would otherwise write a name
marked UTF-8, such as `café.txt`, as `caf#U00e9.txt`. With `-UU` it uses each
member's standard name, as macOS `unzip` always does. A name marked UTF-8 keeps
its stored bytes, except that UnZip still converts names from DOS and OS/2
hosts by its own code-page tables on Debian and Alpine. A UTF-8 name carried
only in an Info-ZIP Unicode Path extra field is not used: the member is listed
and written under its standard name. The listing unpack audits and the files
`unzip` writes come from the same options, so they agree either way. On macOS, `/usr/bin/security` (invoked for the login keychain
unless `--no-journal`, `ETUDE_JOURNAL_KEY`, or `journal.key` supplies the key)
is the sole child exception and inherits the caller's environment.

Unpack identifies `tar` by an allowlist: it runs the resolved `tar --version`
in that fixed environment (cached per process) and accepts only GNU `tar` or
`bsdtar`. BusyBox `tar` (whether symlinked or hardlinked) and any other `tar`
implementation are refused with per-distro install hints (`apk add tar`,
`apt install tar`, or `dnf install tar`). BusyBox `unzip` is refused with
install hints; BusyBox `gzip` remains supported. Typed `tar` listings pass
`--numeric-owner` (and `--quoting-style=escape` for GNU `tar`), verify raw line
counts against plain `-tf` output before decoding, and decode C/octal `LC_ALL=C`
escape sequences before glob matching, depth checking, or row comparison.

## Download quarantine on extracted archives (macOS only)

On macOS, unpack captures `com.apple.quarantine` from the same no-follow source
descriptor used to copy the archive. On Linux, `com.apple.quarantine` does not
exist: unpack does not claim to have checked it and reports
`"quarantine": "not_applicable"` in `--json` output. On macOS, a change to that
attribute during copying refuses the operation. After junk removal and wrapper
flattening, unpack applies the captured opaque value to every final file and
directory, including the destination root, and reads it back before publishing.
Attribute values are never printed. A source without that attribute does not
cause unpack to add one.

On macOS 27.0.1 (26A434), synthetic raw-extractor probes observed `/usr/bin/unzip
-o -q` and `/usr/bin/tar -xf/-xzf/-xjf/-xJf` propagating the archive mark; repeated
observations can include a changed mark rather than exact equality. `/usr/bin/gunzip
-c` with stdout redirected to a file omitted it. The unmodified unpack binary
anchored by copying the archive: ZIP/JAR and all TAR suffixes produced changed
payload marks and no marked destination root; bare GZIP omitted the mark entirely.
The complete extraction path is measured separately from the raw extractor.
`crates/unpack-cli/tests/quarantine_matrix.py` probes all ten supported suffixes,
with marked and unmarked sources, and checks final payload bytes and attributes.

macOS can represent attributes as `._` AppleDouble companions on exFAT. These
companions are retained when needed to store the final quarantine state. Unpack
refuses publication and removes staging if the captured attribute cannot be set
or read back exactly; it never reports a successful downgrade to unmarked output.
A native extended-attribute filesystem is not required when the OS's companion
representation supports exact readback. The quarantine receipt reports read
attempts and verified comparisons, without recording the attribute value.

Sources: Apple's [getxattr(2)](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/getxattr.2.html)
and [fsetxattr(2)](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/fsetxattr.2.html)
document descriptor access, absent attributes, and unsupported storage. Extractor
propagation and exFAT storage are measured behavior, rather than promises inferred
from these manuals. The unpack capability declaration is version 13 and the result
envelope is version 4. `docs/contracts/v13/unpack.json` is the canonical pin and
`v1/unpack.json` mirrors it; earlier pins stay immutable. `unpack contract --json`
prints the current declaration.
