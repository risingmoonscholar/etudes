# sweep

Sweep sorts a messy folder into groups. It shows a plan and moves nothing until you run `sweep apply`. Back to the [README](../README.md).

## A plan, before anything moves

```console
$ sweep ~/Desktop
3 files had no group.
To choose a folder for each of the .fig, .psd, .sketch files in ~/Desktop, read:
  sweep propose --help

Scanned 108 items  ·  filesystem and Finder organization metadata  ·  no contents read to decide  ·  sweep 0.5.5

  Screenshots      34 files   named "Screenshot ..."
  Photos, Jan 15   27 files   camera names, taken within 3 days
  Installers        3 files   .dmg and .pkg
  Archives          3 files   .tar, .zip
  Documents        17 files   .docx, .md, .pdf, .txt
  Images            3 files   .jpg
  Scripts           3 files   .sh

  14 files look like personal records and were not touched
  1 file changed too recently to judge and was left alone
  3 files matched no group and were left where they are

  skipped 1 hidden item and 3 symlinks

Nothing has been moved.  Nothing left this machine.
Note: this listing is in your terminal scrollback.
sweep cannot tell if a file is still in use by a program. Check the plan before you apply it.
Review: sweep review ~/Desktop
        This scans again, shows each group, and moves only the groups you accept.
Apply:  sweep apply ~/Desktop --yes
        This scans again and moves what it finds then. That can differ from this plan.
Save:   sweep ~/Desktop --export-plan ~/sweep.plan
        This scans again and saves that plan to ~/sweep.plan, outside this folder. It prints the command that moves only that plan.
Applying reads the first and last 4 KiB of each file it moves, so undo can tell if one changed.
```

Nothing moved, because nothing has been confirmed yet. The tax documents, the
medical records and the driver's licence are the files reported as personal
records, and no flag moves them. The 3 files with no group are counted first,
with a step that runs as printed.

Every step prints the folder so that it works when pasted into bash or zsh. A
name with a space or a quote is put in single quotes. A name with a tab, a
newline, an escape or another control character is printed in the `$'…'` form,
for example `sweep apply $'in\x09box' --yes`. `--quiet` prints `<path>` in
place of the folder instead, because it promises not to print names; type the
folder yourself there.

## Two limits to know before you apply

**`sweep apply FOLDER --yes` does not apply the plan you saw.** It scans the
folder again, makes a new plan and moves what that plan says. If files changed
after the preview, it can move different files. `sweep review` also scans
again, but it shows each group before anything moves.

To apply exactly the plan you preview, save it and apply the saved plan:

1. Run `sweep ~/Desktop --export-plan ~/sweep.plan`. It shows the plan and
   saves it to `~/sweep.plan`, a new file outside the folder. The Save step
   above gives you that line. It gives `/tmp/sweep.plan` when you scan your
   home folder or a folder that holds it. When the name is taken, it gives
   `sweep-2.plan`, then `sweep-3.plan`, and so on.
2. Check that plan.
3. Run the line it prints:
   `sweep apply --plan ~/sweep.plan --plan-digest SHA --yes`, with the real
   digest. That apply moves only the saved plan. It refuses if anything the
   scan looked at has changed.

When a scan with `--inspect-content` read file contents, the footer says that
apply and review do not read them, so only the saved plan keeps that check.
See [Applying an observed plan](plan-binding.md).

**A file's age does not prove that no program is using it.** The one-day
guard (`--since`, default `1d`) only skips files changed in the last day. A
file that has not changed for longer can still be open in a program, for
example a document an app holds open, or a file a running program reads.
Sweep cannot tell, and it moves such a file like any other. Check the plan
before you apply it, and quit programs that use files in the folder.

## What sweep refuses to touch

The current organization mode is named `--scheme folders` (and is the default
when the flag is omitted). A user exclusion has the highest precedence: review
can skip a group, and `apply --only NAME` selects only the named group. Safety
holds come next and remove files from every grouping rule. Built-in grouping
then claims eligible files; an agent `--map` can claim only what those built-in
rules leave behind. This is the policy order, not a claim that sweep detects
every filesystem state. The schemes are `folders`, `existing` and `tags`.

Sweep makes a new folder only for three or more files of one kind, so it does
not guess a folder from one or two files. When the folder is already a direct
folder of the selected directory (for example `Documents`), any number of files
of that kind moves into it, one or two included, and at `--depth 2` files
already inside it are reported as in place. A `--map` folder follows the same
rule. Fewer than three files with no folder of their own stay where they are,
and the plan says which folder would take them.

### Tag files, move nothing

`sweep --scheme tags` (macOS only) adds Finder tags and moves nothing. You name the tag for
each extension with `--map EXT=TAG`. The tag can be one you already use, a new
one an agent proposes, or a new one you asked for. Sweep never makes up a tag.

```console
$ sweep ~/Downloads --scheme tags --map pdf=Receipts --map png=Photos --export-plan ~/plan.bin

  Tags to add
  Receipts    12 files  .pdf
  Photos       4 files  .png   NEW TAG

  1 tag is new: Photos
  A tag is new when no file in the scanned folder carries it.
  Finder's own tag list cannot be read, so a tag you use in Finder but not on a file here also shows as new.

Nothing has been tagged or moved.  Nothing left this machine.

$ sweep apply --plan ~/plan.bin --plan-digest <digest> --yes
```

- **The plan is the gate.** Planning and exporting write no tag and touch no
  file. Tags are written only by `sweep apply --plan FILE --plan-digest SHA
  --yes`, for a plan you have seen. The live `sweep apply PATH` and `sweep review`
  refuse tags, and a plan made before a file's tags changed is refused as stale.
- **Tags are only added.** A file keeps every tag it has, in the same order, and
  the new tag goes after them. A file that already has the tag is left as it is.
  Nothing is moved, renamed, created or deleted.
- **Tagged files are tagged too.** Because a tag change is add-only and moves
  nothing, `--scheme tags` works on files that already carry tags without
  `--include-tagged`. That flag is refused with this scheme.
- **New tags are marked.** The plan, in words and in `--json`, lists each tag
  with its file count and marks each tag no file in the folder carries as new.
  An existing tag is added exactly as the folder spells it, colour included.
- **Unknown tag state is not guessed.** A file whose tag attribute cannot be read
  or parsed is listed and given nothing.
- **Undo restores recorded tag writes.** The journal records each file's tag
  attribute before the first write. Undo restores those exact bytes when a done
  record proves the write completed, the file has the same identity, and its
  tags still match. Replacement files and changed tags are left alone and named.
  A write without a done record is left alone and settled, since matching tag
  bytes cannot prove who wrote them. Older tag journals without file identity
  retain their original tag-byte checks. Apply needs a journal; `--no-journal`
  is refused.
- Sweep reads the tag list of the files it may tag, never their contents and
  never Finder comments. Personal-looking, recent, in-progress, project and
  hidden files are skipped, as in every scheme. `--scheme tags` needs macOS.

### Use folders you already have

`sweep --scheme existing PATH` reads the plain profile
`sweep-existing-profile.toml` in the state folder:
`~/Library/Application Support/etudes/sweep-existing-profile.toml` on macOS,
`$XDG_STATE_HOME/etudes/sweep-existing-profile.toml` (default
`~/.local/state/etudes/sweep-existing-profile.toml`) on Linux, or under
`ETUDE_STATE_DIR` when that variable is set.
Use `sweep apply PATH --map bpy="Blender Files" --save-routes --yes` to remember
validated routes after every planned move succeeds. The destination must already
be a direct visible folder. Conflicts refuse before moving anything; failed or
partial applies save no routes. Saving needs a journal and cannot use tags.
Sweep adds new routes after your own text, privately and atomically, and leaves
the file alone when every route is already saved. Undo moves files back but
keeps saved routes; edit the profile to drop one. You can also add routes
as versioned data you can review before use:

```toml
schema_version = 1

[[routes]]
extension = "bpy"
folder = "Blender Files"

[[routes]]
extension = "pdf"
folder = "Reading"
```

A route's folder is a direct, visible folder in the selected directory. When
it is missing, sweep creates it, the same way as a `--map` folder, but only when
the run moves at least one file into it. The plan lists the folder before
anything moves, and undo removes it again if it is empty after the files go
back. A route whose extension has no files here is ignored and creates nothing.
If a file or a link holds the folder's name, sweep refuses before anything
moves and names it. A route moves any number of matching files, one or two
included: a saved route is your own choice, so the three-file floor for new
folders does not apply to it. No built-in rule takes a routed file. Each
extension needs its own destination. Duplicate or invalid routes refuse before anything
moves. Safety refusals still take precedence over the profile; eligible profile
routes take precedence over built-in grouping. A routed file is claimed once,
even when its name also matches a built-in detector such as Screenshots. At
`--depth 2`, files already directly inside their route destination are reported
as in place and are not proposed again; deeper files remain eligible for
promotion into that destination. Sweep records the profile's SHA-256 in an
exported plan, and refuses replay if the profile changes.

| State | Current behavior |
|---|---|
| locked | An unreadable subtree is counted and the scan reports incomplete; visible siblings remain usable. A selected folder that cannot be read at all is an error (exit 3, `permission_denied`) that names the folder and what to do next. |
| immutable | A file or folder with the immutable or append-only flag (macOS: Finder's Locked box, `chflags uchg` or `schg`; Linux: `chattr +i` / `+a` inspected via `statx(2)`/`FS_IOC_GETFLAGS`, or FAT `ATTR_SYS` with `sys_immutable`) is left in place and counted, and the summary says how to clear it (`chflags` on macOS, `chattr` or `fatattr` on Linux). A folder with the flag is not entered. Apply checks again before each move. A locked root or destination folder refuses the plan before any move. |
| invisible | Hidden entries are skipped and counted. Unreadable entries are separately reported as incomplete. |
| alias | Finder aliases (macOS only) are skipped by the kIsAlias flag in FinderInfo, without resolving them or reading their contents. Symlinks are skipped during scans; selected parent aliases are resolved for overlap checks. |
| iCloud placeholder | Dot-prefixed `.icloud` stubs are skipped as hidden entries, not grouped as their missing original file. |
| coordinated write | Recognized in-flight filename suffixes and recent modification times are held. Sweep does not query File Provider coordination, so those checks do not prove that no coordinated write is active. |

The implementation declares the same precedence and state accounting in
`etude_core::plan`; regression tests exercise safety holds against `--map` and
keep the named state inventory reviewable.

The four main plan-level refusal groups are named in the output with counts.
A count with no reason beside it is the defect this project keeps finding in
itself.

**Finder-tagged items (macOS only).** A file or folder with a Finder tag is organisation
you may be using, so sweep leaves it where it is and says how many
(`1 Finder-tagged item was left alone`). It asks only whether a tag is
present: it never reads the tag names (only `--scheme tags` does, to add to
them), never reads Finder comments, and gives a caller a count, not names or
paths. Held tagged items are not counted in the "Scanned N items" total; the
JSON plan reports them separately as `tagged_skipped`. `--include-tagged`
(macOS only; refused on Linux because Finder tags exist only on macOS)
organises tagged items anyway; it prints a warning on stderr every time, and
the tag stays on the item through a move on the same volume. A tagged item that
would have to cross volumes stays where it is, because a cross-volume copy does
not carry the tag.
`sweep apply` checks each item's tag again just before it moves the item and
again just after, so a tag added at the last moment holds the item or moves it
back. `stash` exists to clear a folder, so it takes tagged items too, and says
the folder is clear only when it is.

**Your projects.** A folder holding `project.godot`, `Cargo.toml`, a `.flp`,
a `.blend`, a `.ptx` -- 25 markers in all -- is stepped over rather than
sorted. A Godot `.tscn` references its siblings as `res://scripts/main.gd`,
absolute from the project root, so moving any file inside one breaks every
reference to it. The list was measured against real projects on a real disk,
not assembled from vendor documentation.

**Anything macOS treats as a single item.** A `.fcpbundle`, a `.band`, a
`.logicx`, a `.app`, a Pages document. The folder holding one is ordinary and
still gets swept -- the bundle is stepped over as a unit, not made contagious.

**Downloads still arriving.** `.part`, `.crdownload`, `.download` and friends,
whether they are files or directories. Safari writes `movie.mp4.download/`
with the partial data inside it.

**Anything touched in the last day.** A file you are working on right now is
not a file to be filed. `--since 6h` narrows the window, `--since 0` turns it
off, and an unreadable value is an error rather than a silent fallback to the
default.

```console
$ sweep ~/Downloads

  Documents      12 files   .pdf

  2 files changed too recently to judge and were left alone
  1 download is still in progress and was left alone
  1 folder was left alone because it holds a project file
```

### What it does not protect

By default sweep groups files from filesystem metadata (and Finder organization
metadata on macOS). A move
reads the first and last 4 KiB so undo can tell if the file changed. With
`--plan --intent TEXT` or `--plan --proposer builtin`, the built-in proposer
can read the first 4 KiB of eligible text files when choosing a destination.

If a Finder tag lands on a file while sweep is moving it and the file cannot be moved back because its original
place has been taken, sweep leaves it where it is, counts it as an item it
could not return, and records that in the journal. With `--scheme tags` it reads
each taggable file's tag list and writes it back with one more tag; it moves
nothing.

With `--inspect-content` and terminal consent, sweep can inspect up to 1 MiB
of eligible text to hold back more files. A cross-volume move copies the
whole file.

A project *document* -- a `.blend`, an `.flp`, an `.als` -- references its
assets relative to itself and freely upward, out of its own folder. Since
0.5.4, a document found during the scan also holds related asset families
beside it: a `.blend` in `scenes/` keeps sibling textures in place. Unrelated
documents and screenshots can still be organized. This protection follows
filesystem names and layout; it does not parse the project's references or
promise to discover documents outside the scan's scope.

Similarly, a Final Cut library told to keep its media *outside* the bundle has
no filesystem-level mark saying which library owns that media. That
relationship lives in the library's own database. Sweep protects managed
layouts; it cannot protect an arrangement only the application knows about.

## Undo

`sweep undo FOLDER` undoes one apply of that folder: of the applies that still
have something to undo, the one whose undo record was written last. Every undo
writes its record again, so an undo that stops part way, by folder or by id, is
the one `sweep undo FOLDER` goes back to. Each apply is its own operation, so
each needs its own undo. When you apply to a folder twice, run undo twice. After an undo, sweep
says what the next undo of that folder will reach, and gives a step that does
it. When an undo restored every file and says nothing about another apply, no
apply of that folder is left to undo. When an undo record does not open, sweep
says it cannot tell. When two undo records that undo could choose have the same
time, sweep cannot tell which one is newer, so it moves nothing and prints
`sweep undo --id ID` for each one. Where the state folder's volume supports
advisory locks, one undo of an apply runs at a time: a second undo of the same
apply says another `sweep apply` or `sweep undo` is working on these files, waits for it to
finish, then restores only what is still moved. After such a wait it never undoes
an apply made after it started; it names that apply with a `sweep undo --id ID`
step. Where the volume has no advisory locks, two undos of one apply are not kept
apart. While an apply runs, `sweep status` lists its record as `in_progress`, with
the counts recorded so far and no undo step. `etudes history --tool sweep` lists sweep records. `etudes undo ID` reverses one by ID. See [undo, status and journals](undo-and-journals.md).

## Rules the tools share

**Folder names are visible.** A folder named `Tax return 2024` can appear
in your file manager (Finder and Spotlight on macOS), desktop search and
backups. Sweep uses built-in groups unless you
choose a route, supply a mapping or use a proposer. Interactive review also
lets you choose a name.

**Reading more must mean acting less.** `sweep --inspect-content` is off by
default and needs consent separate from `--yes`. What it reads can only ever
move a file into "left alone". It never influences a destination.

**Apply the plan you exported.** `sweep PATH --export-plan FILE --json` and
`stash PATH --export-plan FILE --json` save explicit private metadata artifacts
without moving anything. Replay with `--plan FILE --plan-digest SHA` binds the
original root, file identities, configuration, tool version and observation
contract. If those observations changed, it refuses before probes, journals or
moves and tells you to make a new plan. Direct apply still creates a fresh proposal in that invocation.
See [plan binding and its metadata limits](plan-binding.md).

**Place individual files.** `sweep propose` reads your folder choice for each
file you name in an exported plan and writes a new plan. It moves nothing. The
export lists the files sweep is willing to move in `details.items`, each with an
`id`, `name`, `size` and the `group` it would join (`null` when no group claims
it). A file that looks personal, changed too recently, is still downloading,
sits in a project folder or package, is a link or is hidden is never listed, so
a proposal cannot name it.

```sh
sweep ~/Desktop --since 0 --export-plan ~/desktop.plan --json
# proposal.json
# {"schema_version":1,"plan_digest":"SHA","rest":"leave","decisions":[
#   {"item":"i-000004","folder":"Reading","mode":"require_existing"},
#   {"item":"i-000005","skip":true}]}
sweep propose --plan ~/desktop.plan --plan-digest SHA --proposal proposal.json \
  --export-plan ~/desktop-proposed.plan --json
sweep apply --plan ~/desktop-proposed.plan --plan-digest SHA2 --yes --json
```

The destination is one plain, visible folder name directly under the root.
`require_existing` needs the folder to be there. Use `allow_create` to let
apply make it for the first file moved into it. A file keeps its name. Files the proposal does not name stay where they
are, and `rest` must say `"leave"`. One bad decision refuses the whole proposal
and writes no plan. A proposal is at most 1 MiB and 5,000 decisions. The plan it
writes applies, and undoes, like any other. `sweep propose` reads no file contents.

## The built-in proposer

`sweep PATH --plan --intent TEXT` asks a proposer that is part of sweep where
the files should go. It runs in the same process, on this machine. It uses no
model and no network, and it learns nothing: the same folder and the same
intent give the same plan.

```sh
sweep ~/Desktop --plan --intent "invoices into Finance, meeting notes"
sweep apply --plan-id ID --yes
```

A clause such as `invoices into Finance` sends the files that match
`invoices` to the folder `Finance`. The words `to`, `in`, `under` and `inside`
work like `into`. A word alone, such as `notes`, means a folder of that name:
the folder that is already there, or a new one. Words that only give an
instruction, such as `tidy` or `everything`, match nothing.

It is given only the files the plan may already move. A personal record, a
project file, a package, a download in progress, a recent file, a symlink and
a hidden item are never in front of it.

For each of those files it looks at:

- the words in the file's name;
- the file's extension, when your intent names a folder for it
  (`pdfs into Papers`); a bare `pdfs` does not make a folder for every PDF;
- at most the first 4 KiB of the file, if it is plain text, Markdown, code,
  JSON, CSV or a log;
- the words of your intent;
- the names of the folders already in the folder you swept;
- your saved preferences in `sweep-preferences.toml`.

A package, such as `Tool.app` or `Deck.key`, and a project folder are each one
item. Neither is offered as a folder, and a proposal that names one is refused.
The same holds outside a proposal. Sweep's own plan leaves a group out when
its folder here is a project folder, and the scan names that folder as the
reason those files stay (`details.left_alone.held_by_folder` in JSON).
`--map` and a saved route that name one are refused, and a saved preference
that names one is set aside in that folder. A proposal that names a folder
sweep cannot list is refused too, since it may hold a project. An apply checks
once more before it moves anything, and also refuses a destination folder you
cannot add files to.

A folder name never comes from the contents of a file. It comes from your
intent, from a folder that exists, or from a saved preference. The contents
only decide which of those folders a file matches. A file that matches
nothing keeps the folder that sweep's own grouping gave it.

Sweep checks the proposal by the same rules as `sweep propose`. If you gave
`--intent` and the proposal does not pass, sweep saves no plan and gives the
reason. For example, a file may hold the name of a folder your intent asks for.
The same goes for an intent that matches no file sweep can place: a plan
without the intent would not be the plan you asked for.
A part of the intent that chose no file, such as `receipts into Money` where
there are no receipts, is named on stderr and listed in
`details.proposer.unused_intent`; the parts that did choose files are kept.
An `--intent` without `--plan` is recorded and not read: only a saved plan runs
a proposer.
The plan it saves applies and undoes like any other plan. The plan summary says
`and the contents of some text files` when any were read, and
`details.proposer` in the JSON result gives the counts.

A folder already there keeps its spelling. On a volume that ignores case (the
macOS default), `images` and `Images` are one folder: sweep uses the one that
is there, and an intent or `--only` that names it either way finds it. On a volume that keeps case (most Linux
folders), they are two folders, and sweep keeps them apart. Sweep finds out
which by looking up a name already in the folder; it writes nothing to do so.

`--proposer none` runs no proposer: the intent is recorded and no file is
read. `--proposer builtin` runs the built-in proposer when you give no intent.
`etudes proposer` is the same proposer as a program for `--proposer`: it
reads a request on standard input and writes a proposal on standard output.
