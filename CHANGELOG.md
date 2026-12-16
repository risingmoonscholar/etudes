# Changelog

All notable changes to this project are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

The Fixed lists are long because the adversarial harness and two independent
reviewers were pointed at the tools before anyone else could be.

## [Unreleased]

### Fixed

- **sweep:** a folder that differs from a group's folder only by case, such as `images` beside `Images`, no longer stops an apply on a volume that ignores case. The plan now uses the folder that is there, under its own spelling. Before, an apply could move earlier groups and then stop part way, or refuse a fresh saved plan as `plan_stale`. A proposal that names a folder under another spelling is refused before anything moves.
- **sweep:** on a volume that keeps case, `images` and `Images` are two folders, and sweep now treats them so. A saved preference for one no longer takes the other group's files, and a proposal or `--map` route that names both, or names one beside the other, is no longer refused. Whether the folder ignores case is read from the folder itself, without writing to it.
- **sweep:** an `--intent` that names a folder already there takes that folder's own spelling when the volume opens it under the name as typed. A folder stored with a decomposed accent, such as `Café`, was refused as "differs only by spelling" with no name the caller could type.
- **sweep:** a folder that cannot be listed while sweep checks a destination's spelling now refuses the apply before anything moves. Before, the check was skipped and the apply could stop part way.
- **sweep:** an apply refused for a folder spelled two ways says so, names both, and says nothing moved. Before, it reported a changed folder or two files with one destination. `apply --only` takes a group by any spelling the volume opens its folder under.
- **sweep:** with `--intent`, a built-in proposal that does not pass sweep's check now refuses the run and saves no plan. Before, sweep saved its own plan without the intent and reported success. Sweep capability declaration version 23.
- **sweep:** an `--intent` that matches no file sweep can place now refuses the run and saves no plan. Before, sweep saved its own plan, reported `done` with a `plan_id`, and said so only in `details.proposer.note`. The same holds when a file the intent chose cannot go where asked because its name is taken there: the run is refused and names the reason.
- **sweep:** an intent that names a folder can select files by extension: `pdfs into Papers` takes the PDFs. A bare `pdfs` still makes no folder.
- **sweep:** a file that holds the name of one group's folder no longer refuses an `--intent` about other files. That group stays where it is and is reported as blocked, as in sweep's own plan.
- **sweep:** an apply now checks every destination folder before it moves anything: a name held by a file or a link refuses the apply with nothing moved. Before, earlier groups moved and the apply stopped part way.
- **sweep:** nothing is filed into a package (`Tool.app`, `Deck.key`), a media library (`.fcpbundle`, `.band`, `.logicx`) or a folder sweep can see holds a project, whichever rule names it. Sweep's own plan leaves a group out when its folder here holds a project file, and the scan names that folder as the reason its files stay. `--map` and a saved route that name one are refused. A saved preference that names one is set aside in that folder. The built-in proposer no longer offers one because a file shares a word with its name, and a proposal that names one, or asks to create a folder with a package's name, is refused. An apply checks again before it moves anything. Before, `--intent` or `--proposer builtin` could move `tool.pkg` inside `Fake Tool.app`, and a plain scan could file PDFs into a `Documents` folder that was a project.
- **sweep:** where `papers` and `Papers` are both there, an `--intent` that names one takes that one. Before, it took whichever sorted first.
- **sweep:** a group folder of sweep's own that holds a project file no longer refuses an `--intent` about other files. That group's files stay where they are, also when the intent asks for what sweep's own plan already does, and with `--proposer builtin`. A group whose folder name a file holds, or a file whose name is taken in its group's folder, is left out of such a plan the same way.
- **stash:** on macOS, `stash pop ID FILE` finds a held file whose name is stored with a decomposed accent when you type it composed, such as `Café menu.pdf`. Before, it said no item had that name.
- **stash:** an item stash never moves, such as `node_modules`, is counted in `details.system_skipped` and named in the text, and the result no longer says `clear: true` or "already clear" while it is still there.
- **sweep:** a personal record is left alone however the words of its name are joined: hyphens, dashes, spaces or dots, one or several, or none, as in `tax-return-2024.pdf`, `bank - statement.pdf`, `BirthCertificate.pdf` or `Pay Stub.pdf`. `driver's license`, `driver license` and the `licence` spellings are held too. Before, only `_` (and a space for a few words) was read, and these names were moved. Single words such as `ssn` are not looked for across words run together, so `Class Notes.pdf` is still an ordinary file. Other spellings, such as `W 2 2024.pdf`, are still moved.
- **sweep:** files named for account recovery (`recovery-codes`, `backup codes`, `recovery key`, `seed phrase`, joined by a space, hyphen, underscore, dot or nothing) are left alone as credentials. `github-recovery-codes.txt` was planned into Documents. The words must stand alone: `recovery-codec.txt` and `backup codebook.pdf` are ordinary files.
- **sweep:** an apply into a destination folder you cannot add files to, such as one set read-only, now refuses before anything moves (exit 2, `permission_denied`), names the folder, and says to plan and apply again once it is writable: a saved plan is out of date by then. Before, earlier groups moved and the apply stopped part way.
- **sweep:** a part of an `--intent` that chose no file, such as `receipts into Money` beside `pdfs into Papers`, is named on stderr and listed in `details.proposer.unused_intent`; when nothing could read the intent, every part is listed. Before, it was dropped without a word. An `--intent` without `--plan` is now said to be recorded and not read.
- **sweep:** after a proposal, a file it did not place is said to be not placed by the proposal. Before, it could be explained by its extension, such as three screenshots said to wait for an `Images` folder.
- **sweep:** a file a saved `skip` rule keeps is no longer also counted as waiting for a folder, so the reason prints once. `details.left_alone.held_by_folder` lists each folder that kept a group's files out, with the count.
- **sweep:** a proposal that names a folder sweep cannot list is told that, not that the folder is a project folder.
- **sweep, stash:** on macOS, a move to another disk that does not offer a full flush (`F_FULLFSYNC` failing with `ENOTSUP`) now falls back to a plain flush on every Rust release, and a folder whose sync is not offered with that error no longer stops the move. Before, a build where Rust gave that error no kind of its own failed the move; the original stayed where it was.
- **sweep:** `unknown_extensions` and `routing_hint.extensions` list only text that can be an extension. A trailing dot or the tail of a sentence is no longer counted.
- **stash:** a pop no longer fails when another folder's undo record is removed while the pop chooses which stash to restore, for example by `stash gc`. That record drops out of the choice and the pop restores the stash asked for. Before, the pop stopped with "cannot restore: no such file or directory" and restored nothing. When the pop had read the removed record and it may have been the one to restore, the newest for `--latest` or a newer stash of the same folder, the pop still restores nothing and says it was removed.
- **etudes:** the MCP descriptions of `etudes_history` and `etudes_undo` say what `reversible` means, where an operation id comes from, and which result shape undo returns.
- **stash:** a folder left in place because it holds a project file, such as `Cargo.toml`, is now counted in `details.projects_skipped` and named in the text. The result no longer says `clear: true` or "The selected folder is clear" while that folder is still there. The status stays `done`, because leaving a project is stash's rule and not a failure; `clear` is false. A folder holding only a project is no longer called "already clear". What stash moves is unchanged.
- **stash:** a pop after `stash pop ID FILE` restored one item no longer says that item was restored "by an earlier run that did not finish". It says the item was already restored before this run, which is true whether a pop of one item or a pop that stopped part way restored it.
- **etudes:** the `etudes_sweep` description says `path` is left out when `plan_id` is given. It said `path` was required for apply, and giving both is refused.
- **etudes:** `etudes history` and the `etudes_history` description say what the state `completed` means: every item in the record was moved or made. It does not mean nothing was left behind. A stash that left a locked file in place is `completed` in history and `incomplete` in its own result, and its `clear` is false.
- **etudes:** the `etudes_undo` description, `etudes undo --help`, `pack --help` and the undo guide say what undo of an unpack or pack checks: each file's device, inode, size, modified second and SHA-256, and each folder's device and inode. A file whose bytes are the same but whose modified time changed counts as changed. Before, they named only the SHA-256 and "identity". The check itself is unchanged.

## [0.6.0] candidate

The five release tags (`sweep-v0.6.0`, `stash-v0.6.0`, `unpack-v0.6.0`, `pack-v0.6.0` and `etudes-v0.6.0`) are not published, and no release date or completed independent review is claimed here. This candidate adds pack and the `etudes` binary. Its capability declarations are sweep 19, stash 16, unpack 12 and pack 3. Changes made while it was prepared were declared under earlier numbers that were never published; each entry below names the declaration the change ships in.

### Added

- **etudes:** a new binary, released for the first time. `etudes sweep`, `etudes stash`, `etudes unpack` and `etudes pack` run the same code as the separate tools, and a symlink named `sweep`, `stash`, `unpack` or `pack` that points at `etudes` runs that tool. `etudes history` and `etudes undo` work across all four tools (below). `etudes mcp` serves the four tools, history and undo to an agent as six typed MCP tools (`etudes_sweep`, `etudes_stash`, `etudes_unpack`, `etudes_pack`, `etudes_history`, `etudes_undo`), as JSON-RPC over standard input and output; it opens no network port. `etudes --tool-schema` prints the same tool definitions as JSON. [Agent guide](docs/agents.md)
- **etudes:** `etudes history` and `etudes undo` cover sweep, stash, unpack and pack. `etudes history [--json] [--limit N] [--tool sweep|stash|unpack|pack]` lists all four in one list, newest first, still without a file name; for unpack and pack, `moved` counts the files and folders made. `etudes undo [ID]` removes the folder an unpack extracted, or the archive (and `--manifest` file) a pack wrote, only while every recorded item is unchanged and nothing was added. If a file was edited or replaced, or a file the tool did not make is in the extracted folder, it removes nothing and exits 3 with the reason `output_changed`. An item that is already gone does not stop it. The source archive and the packed folder are never touched. The MCP tool `etudes_history` takes `tool: "unpack"` and `"pack"`.
- **unpack, pack:** each writes an encrypted undo record after it publishes: `unpack-ID.journal` or `pack-ID.journal` in the state folder, sealed with the same key as sweep's and stash's. The record holds, for every file made, its device, inode, size, modified second and the SHA-256 of the whole file. The result gives the id as `details.undo.id` and `recovery.operation`, and prints the `etudes undo ID` step. `--no-journal` keeps no record; `unpack --list` and `pack --dry-run` record nothing. Exit 0 means `etudes undo` can take the work back, unless `--no-journal` was given. The journal key is taken before anything is written: a key that cannot be used refuses with exit 2 and `journal_key_unavailable`, as for sweep and stash, and nothing is extracted or packed. The state folder is checked next, also before anything is written: one that cannot hold a record refuses with exit 3 and `journal_write_failed`, with nothing extracted or packed. If the record still cannot be written after the output is in place (the disk fills), the output stays, and the run ends with status `incomplete`, exit 3 and `journal_write_failed`; `details.undo.recorded` is `false`. An archive can hold a file whose mode lets nobody read it, even its owner. Unpack still records it, and `etudes undo` can still check it: the owner-read bit is added while the file is hashed, and the mode is put back exactly. Unpack capability declaration version 12; pack capability declaration version 3.
- **stash:** `stash status --show-origins` (also `stash list`, and `show_origins` on the MCP tool) shows each stash's folder and the folders its held items came from, to any caller that asks, an agent included. It never names an item. Without the flag, roots stay `<redacted>`, and `--paths` still answers only to a terminal.
- **stash:** a `stash` or `stash select` that succeeds now ends by purging expired `--ttl` batches, as `stash gc` does, with the same checks. It never purges the batch it has just made or a batch without `--ttl`. `--no-gc` skips it. The JSON result reports `details.purged_expired` (`ran`, `batches`, `items`, `freed_bytes`, `skipped`). `stash status` and `stash list` still change nothing. Stash capability declaration version 16.
- **sweep:** a built-in proposer. `sweep PATH --plan --intent TEXT` with no `--proposer` now runs it; before, an intent was only recorded. It is local and deterministic: no model, no training, no network. It is given only the files the plan may already move. It looks at the words in their names, at most the first 4 KiB of text, Markdown, code, JSON, CSV and log files, the words of the intent, the existing folder names and the saved preferences. `invoices into Finance` sends matching files to `Finance`; a word alone means a folder of that name. A folder name never comes from a file's contents. Sweep checks the proposal like any other, and the plan applies and undoes like any other. `--proposer builtin` runs it without an intent, and `--proposer none` runs no proposer and reads no file. The plan summary says `and the contents of some text files` when any were read. `etudes proposer [--root DIR]` is the same proposer as a `--proposer` program. Sweep capability declaration version 19.
- **pack:** `pack .` from inside the folder now writes `../NAME.tar.gz`, beside the folder, where it used to refuse because `./NAME.tar.gz` is inside SOURCE. An explicit `-o` inside SOURCE is still refused.
- **pack:** `kubeconfig`, `*.kubeconfig` and `.kube/config` are refused as credentials.
- **etudes:** `etudes_sweep` takes `proposer` (`"builtin"` or `"none"`) with `save_plan`; `etudes_stash` takes `show_origins` for `list` and `no_gc` for `stash` and `select`; `etudes_unpack` and `etudes_pack` take `no_journal`.
- **stash:** `--reason TEXT` on `stash` and `stash select` records why, sealed in the undo record (1 to 256 bytes, no control characters). Records written before this load with no reason.
- **stash:** `stash status` and `stash list` show, for each batch, the bytes it still holds (regular files, counted without following links), its age and its reason, in text and in `--json` (`bytes`, `bytes_complete`, `age_seconds`, `reason`, `expires_at`, `expired`). They still change nothing.
- **stash:** `stash restore ID FILE` (also `stash pop ID FILE` and `stash pop --id ID --file FILE`) brings back one item named by its file name or its path inside the stashed folder. When two held items share the name, nothing is restored, and the message lists `--item` steps for each. `--item` works as before.
- **stash:** `--ttl DURATION` on `stash` and `stash select`, and `stash gc [--dry-run]`, which permanently deletes what an expired `--ttl` batch holds and removes its record. A batch stashed without `--ttl` never expires; `--for` stays a reminder. `gc` deletes nothing through a link or outside the batch's own holding folder, skips a damaged record, reports `purged_batches`, `purged_items` and `freed_bytes`, and exits 1 when nothing has expired. Stash capability declaration version 16.
- **unpack:** `--list --glob PATTERN` shows only matching members, and `--only PATTERN` extracts only matching members or the contents of a matching folder. Both repeat. Patterns take `*`, `?`, `**` and `[abc]`/`[!a-z]`, matched by unpack itself. The whole archive is still judged first, and a selection goes through the same private staging, audits, quarantine and one-rename publish; a selection that matches nothing exits 1 and creates nothing. Unpack capability declaration version 10.
- **sweep:** `sweep PATH --plan` saves the plan in sweep's private plan cache (`plans/` in the state folder, mode 0700, files 0600) and prints `Apply: sweep apply --plan-id ID --yes`; `--json` returns `details.plan_id` and `details.plan_digest`. `sweep apply --plan-id ID --yes`, also written `sweep --apply ID --yes`, applies exactly that plan: the full digest and every file identity are checked first, a changed tree refuses with `plan_stale` and moves nothing, undo is recorded as for any apply, and the plan leaves the cache once it applied cleanly. Saved plans last 24 hours and at most 64 are kept. `sweep propose --plan-id ID --proposal P` reads from the cache and saves the new plan there; `--export-plan` and `--plan FILE --plan-digest SHA` work as before.
- **sweep:** a proposal decision may say `"mode": "allow_create"`: the folder may be missing, and apply creates it for the first file that moves in, records it in the journal, and undo removes it when it is empty. It is still one plain visible name directly under the plan root; a file or link holding the name refuses.
- **sweep:** `--intent TEXT` records what you want in the plan (`details.intent`), and `--proposer EXECUTABLE` with `--plan` asks another program where the eligible files go. Sweep runs it directly, never through a shell, sends one JSON request (the plan digest, intent, the root's visible folders, the eligible items and the saved preferences, never file contents) and checks the answer exactly as `sweep propose` does. A proposer that fails, says too much, takes over two minutes, answers with malformed JSON or names a file that is not eligible (no personal record, project file, download in progress, recent file, symlink or hidden item ever is) is refused, and nothing is moved or saved.
- **sweep:** saved preferences in `sweep-preferences.toml` (`schema_version = 1`, `[[rules]]` with `extension` and/or `name_contains`, `action = "move"` with `folder`, or `action = "skip"`). `sweep apply --plan-id ID --remember --yes` (or `--plan F --plan-digest SHA --remember --yes`) saves one plain rule for each decision where a proposed plan differed from sweep's own grouping, only after every planned move succeeded; undo keeps them. Later `--scheme folders` plans apply the rules after every safety hold and before the built-in groups, and say how many files they placed or left (`details.memory`); `--no-memory` plans without them. The file is plain text you can read and edit: no model, weights or training. Sweep capability declaration version 19.
- **etudes:** `etudes_stash` takes `reason`, `ttl`, `file` and `action: "gc"` with `dry_run`; `etudes_unpack` takes `glob` for `list` and `only` for `extract`.
- **etudes:** `etudes_sweep` takes `save_plan`, `intent` and `no_memory` for `plan`, and `plan_id` with `remember` (or `no_memory` from a path) for `apply`.
- **pack:** a new tool. `pack SOURCE [-o FILE]` packs a folder into one archive that is the same, byte for byte, every time the folder holds the same names, bytes and executable bits: a POSIX ustar stream written by pack itself (PAX headers for a path over 100 bytes or a file of 8 GiB or more), entries sorted by path, time, owner and group zeroed, user and group names empty, modes 0755 for folders and executables and 0644 for everything else, no extended attributes. `.tar.gz` and `.tgz` (the default is `./SOURCE-NAME.tar.gz`) go through `/usr/bin/gzip -n` with an empty environment; `.tar` is written as is; any other suffix exits 2 with `unsupported_format`. `.git`, `.DS_Store`, `._*` files and symlinks (counted, never followed) are always left out; root and nested `.gitignore` files are honoured unless `--no-gitignore`; `--exclude GLOB` repeats. Before anything is written, a file that looks like a secret refuses the run with the new reason `secrets_found` and names each one: `.env` and `.env.*` (not `.env.example`, `.sample`, `.template` or `.dist`), private keys (`*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.jks`, `*.ppk`, `id_rsa`, `id_dsa`, `id_ecdsa`, `id_ed25519`; never `*.pub`), credential files (`.npmrc`, `.pypirc`, `.netrc`, `.htpasswd`, `credentials.json`, `service-account*.json`, `.aws/credentials`, `secrets.yaml`, `secrets.yml`, `secrets.json`), and any file whose first 64 bytes begin a PEM private key. A FIFO, socket or device, a name that is not UTF-8, and an output inside SOURCE refuse with `unsafe_input`. The archive is written to a private 0600 file beside the destination, flushed, and published with `renamex_np(RENAME_EXCL)` (or link and unlink), so it never replaces a file; an existing name exits 2 with `destination_exists`. A file that changes while it is read refuses with the new reason `input_changed` and publishes nothing. `--dry-run` walks and judges everything and writes nothing. `--json` returns the manifest (`archive`, `format`, `sha256`, `bytes`, `entries`, `files` with each `path`, `size`, `mode` and `sha256`, `skipped_ignored`, `skipped_excluded`, `skipped_symlinks`, `dry_run`), and `--manifest FILE` also publishes it to FILE. A folder with nothing to pack exits 1. Pack capability declaration version 1. No new dependencies: the SHA-256 is etude-core's, now also streaming.
- **etudes:** `etudes pack`, a `pack` symlink to `etudes`, and the MCP tool `etudes_pack` (`source`, `output`, `dry_run`, `no_gitignore`, `exclude`). The Homebrew formula links `pack` too.

### Changed

- **stash:** before `stash gc` deletes a held item, it records that deletion has started. If cleanup is interrupted or recursive deletion fails, `stash inspect` identifies the item as `partly_purged` and shows whether it is still held. `stash pop` leaves a possibly incomplete item in holding and reports it as skipped.
- **sweep:** `--plan --intent TEXT` can now change the saved plan, and can read the first 4 KiB of eligible text files to do it (see the built-in proposer above). To record an intent and keep sweep's own grouping, as before, add `--proposer none`.
- **stash:** a stash can now delete what an earlier `--ttl` stash holds once that time has passed, without `stash gc` being run. Add `--no-gc` to keep deletion to the explicit command.
- **pack:** a folder left with nothing in it because `.gitignore` or `--exclude` took all of its contents is no longer packed as an empty folder. A folder that is empty in SOURCE is still packed. An archive of a tree with such folders has different bytes than before.
- **sweep:** `sweep forget` also removes unpack's and pack's undo records. They hold no files, and they could not be read again once the key is destroyed. It still keeps every stash record.
- **unpack, pack:** both now read the journal key (which can create one in the login keychain) and write to the state folder, unless `--no-journal` is given. Both read back what they published once, in full, to record its SHA-256.
- **sweep, stash, unpack, pack:** on a machine where the login keychain cannot be used (an SSH session, CI) and `ETUDE_JOURNAL_KEY` is not set, the first journalled run now makes a random key file, `journal.key` (mode 0600), in the state folder and keeps undo; 0.5.5 refused with exit 2 and `journal_key_unavailable`. Later runs read that file before trying the keychain. The run that makes the file says where it is on standard error, and its `--json` result has the effects counter `journal_key_files_created` with count 1. The key then sits beside the records it protects, so anyone who can read the state folder can read them; set `ETUDE_JOURNAL_KEY` to keep the key elsewhere. When the state folder already holds undo records and no key can be had, the tools still refuse, so a second key never strands those records.

## [0.5.5] - 2026-11-13

The capability declarations shipped in 0.5.5 are sweep 18, stash 15 and unpack 9. A version named inside an entry is the one that entry introduced.

### Added

- **sweep:** `--save-routes` on `sweep apply` with `--map` remembers the routes. After an apply that moved every planned file, sweep appends each new route to the existing-folder profile, prints `Saved route .EXT → FOLDER`, and says undo moves the files back but keeps the route. Only a route to a folder that already exists, directly inside the scanned folder and not hidden, is saved, and saving needs an undo journal; it cannot be used with `--scheme tags`, `--no-journal` or `--plan`, and each `--map` route needs a selected group of at least one eligible file. A route that clashes with a saved one is refused before anything moves. Your own text and comments in the profile stay; when every route is already saved the file is not touched. The profile is written to a locked temporary file in the same folder, flushed and renamed into place, with mode 0600; a temporary file left by a killed run is removed only when it is a regular file with sweep's name, owned by you, and no writer holds its lock. A refused, failed or partial apply saves nothing, and `--json` reports why in `details.routes_saved`. If the save fails after the files moved, the result is `incomplete` with the new reason `profile_write_failed`, and the message prints the exact lines to add to the profile by hand. Refusals: a missing `--map` folder exits 3 with `missing_input`; an unreadable or invalid profile exits 2 with `profile_invalid`; a state folder that cannot be written exits 3 with `permission_denied`; a full disk exits 3 with `insufficient_space`; another write failure exits 3 with `profile_write_failed`; a clash exits 2 with `invalid_arguments`.
- **sweep:** a scan that leaves files with no group now says so first and gives a step that runs as printed. When an extension has at least three such files, the step is a scan with `--map` that routes them to a new folder named `Routed Files` (or `Routed Files 1`, `2` and so on when that name is taken), a name for you to replace with your own folder; otherwise the step is `sweep propose --help`. It never names a folder or file the tool found itself. `--quiet` drops the text, and `--json` keeps it as `details.routing_hint`. `--map` and `--save-routes` lead the flags in `sweep --help`. Capability declaration version 15 (sweep) lists the routing flags, the profile path and format, the hint and `propose` under `routing`, and declares the profile write.
- **sweep:** `--scheme existing` now creates a saved route's folder when it is missing, the same way as a `--map` folder. Scripts no longer get exit 2 `profile_invalid` for a missing route folder. Sweep creates the folder only when the run moves at least one file into it. The plan lists it before anything moves: the text says "sweep creates the folder NAME for your saved route", with a name that starts or ends with a space in single quotes, and the group's signal, in text and `--json`, reads `.EXT (saved route, new folder sweep creates)`. The journal records the folder, and undo removes it if it is empty after the files go back. If an apply stops after some files moved, the message names each folder it created and says undo removes it once it is empty. A route whose extension has no files in the folder is ignored and creates nothing. A file or a link that holds a route's folder name still refuses with `profile_invalid`; the message names it without quotes, says nothing moved, and gives one step.
- **sweep:** a saved route now moves any number of matching files, one or two included. Before, fewer than three stayed where they were, and the plan listed them as having no group (`no_clear_group_paths` and `unknown_extensions` in `--json`) with advice to read `sweep propose --help`. A routed file still never goes to a built-in group.
- **sweep:** the three-file floor now applies only when sweep would make a new folder. When a built-in group's folder, such as `Documents`, is already a direct folder of the selected directory, one or two files of that kind move into it. Before, they stayed. A `--map` folder that is already there works the same way. Two files with no folder of their own still stay. When a link or a file holds the folder's name, the line says so and that sweep moves nothing into it. Otherwise the plan now adds a line such as "2 files would go to Documents: sweep makes a new folder only for 3 or more files, and moves any number into a Documents folder that is already here". At `--depth 2`, files already inside such a folder are reported as in place; before, apply refused because a file of that name was already there. `--save-routes` now says each route needs at least one eligible file, not three.
- **sweep:** a routes profile that starts with a UTF-8 byte order mark, which some macOS editors write, is read. It used to be refused as "the file needs one schema_version = 1 entry". A file holding only the mark is refused the same way as an empty file. Saving routes keeps the mark and every other byte you wrote.
- **unpack:** a later extraction into the same destination removes a folder left by a killed extraction, and says so by path on stderr. It does so only after checking the exact name, that the folder is a real directory this user owns, that its lock file names that very folder by device and inode, and that the lock is free. A running extraction holds the lock, and so does an extractor that outlives a killed unpack. A symlink, a copy of a leftover, a folder from an older version and anything else unproved stay in place, and each is named with a step that works. A name that only resembles a leftover is not touched or mentioned. A folder under a read-only parent keeps its contents, and the printed step makes the parent writable first. A failed removal does not block the extraction. `--json` adds counters `leftover_folders_removed` and `leftover_folders_kept` under `effects` when not zero. A volume without advisory locks extracts as before; its leftovers are never removed. SIGKILL itself still leaves the folder until a later run. Unpack capability declaration version 8 adds these reads and this deletion. See [staging recovery evidence](docs/release-evidence/unpack-staging-recovery.md).
- One shared progress layer for every tool. `--progress-json` now also covers `sweep undo`, `stash`, `stash select`, `stash pop` and `restore`, and `unpack` extraction and `--list`, with the same flag, schema and writer, and human milestones come from the same layer. The schema stays at version 1 and sweep's records keep their fields. `planning` with `planned` zero now means the count is not known yet, a combination the schema never wrote. The terminal record now agrees with the result: an apply or pop whose result reads `incomplete` ends in `error`, where an apply ended in `done`. `stash`, `stash select`, `stash pop`, `restore`, `sweep undo` and `unpack` used to refuse `--progress-json` with exit 2 and now accept it. Capability declarations are now version 14 (sweep), 13 (stash) and 8 (unpack); progress adds no read or write domain. See [structured progress](docs/progress.md).
- `unpack` reports progress without parsing extractor output: planned members from its judged listing, found in private staging by the walk its soft limit already makes, with the newest not counted until the extractor exits. Redirected runs of 100 or more members now print the shared milestones on stderr. On 100,000 files of 4,096 bytes, the median of five complete runs of a stored ZIP was 14.40 s before, 14.55 s after without the flag and 14.20 s with it, inside the spread of the runs.
- **Site:** the site has a home page and docs pages. The home page says what each tool does, how to install it with the version in its `Cargo.toml`, three commands for each, captured output for sweep and stash, and a before-and-after of what sweep 0.5.5 changes. The demo page moved from the site root to `demo/`; the release pages and the GIFs keep their addresses. Each tool and each shared rule gets a docs page built from the docs in this repository, with the doc tree on the left and an "On this page" list on the right; at phone width the tree folds into a menu. The site sources moved from `demo/` to `site/`. `scripts/check-site.py` fails when the site does not build, a link or anchor on it goes nowhere, a home page install line names a version its `Cargo.toml` does not, its output differs from the captured runs, or its What's new footer still says a build is not tagged once that tag is in the clone.

### Safety fixes

- **sweep, stash:** on macOS each move now goes into the destination folder that passed the check, not into whatever its path names at the moment of the rename. The folder is opened without following a link, its device and inode are checked on the open folder, and the rename, the cross-volume copy and the link-then-unlink fallback are made relative to it. A folder swapped for a link, or replaced, during apply is refused with the existing "destination folder identity changed" error (`DestinationDirectoryChanged`) instead of being followed outside the root. Undo's move back, and the return of an item found tagged after its move, work the same way. The folder is opened for search only, so a write-only folder (mode 0300) still takes a move. No exit code or count changes. Not covered: a checked folder moved as a whole after the check, other systems, and hostile code running as you (the source side is covered by the entry below); see [SECURITY.md](SECURITY.md).
- **sweep, stash:** files and folders with the locked flag (Finder's Locked box, `chflags uchg` or `schg`) are left in place and counted under `skipped.locked_skipped`. They are never moved or tagged. Apply checks again before each move and counts an item locked after the scan as `held_locked`. A locked root or destination folder refuses the plan as `plan_stale` before any move. Every message says how to clear the flag: the `schg` flag gets its own step, because only an administrator can clear it. `plan_stale` now says the plan cannot run as made: clear any lock, then plan again.
- **sweep:** Finder aliases are skipped. Sweep reads only the alias flag in the FinderInfo attribute, never resolves the alias and never reads its contents. The plan gains `details.skipped.aliases_skipped` and the summary gains one line. The sweep contract is version 13 and the stash contract is version 12. The plan file gains an optional section for a nonzero alias count; other plans encode as before.
- **sweep, stash:** on macOS a move now takes the item from the folder that was checked, not from whatever its path leads to. Before, only the destination folder was held this way, and a source folder swapped for a link to somewhere else just before the move made the move take a file from that other place. The source folder is now opened without following a link and checked against the device and inode recorded before the first move, the item is checked inside it, and the move, its link-then-unlink fallback and the copy to another disk all go through the opened folders. Undo takes each file back out of the folder apply moved it into the same way. That folder is held to the identity apply recorded only when apply created it; a folder that already existed is held to its identity when undo checks the file. A renamed file is held to the inode its journal recorded. A refused move stops with `plan_stale`, as a changed destination folder does, and says `FOLDER was moved or replaced while sweep was working, so nothing more was moved out of it` (stash says the same), or `so it was not moved` when the item itself was replaced. The library error reads `refused: source folder identity changed or was unavailable: PATH; nothing moved for this file`. Files moved before the swap stay moved, and the message gives the undo step as before. The Finder tag check and the locked-flag check still read by path: macOS cannot read a tag through a folder descriptor. On other systems the source folder and item are checked by path just before the move.
- **sweep, stash:** a move that failed after its copy to another disk landed, or after its second name was made, could leave that copy in the destination while the message said "Nothing was moved", and undo could not see it. The failed move now removes its copy before it reports. The original is never removed first. A copy is removed only while it is still the file the move made. If the copy cannot be removed, or the original vanished during the move so the copy is the only one, the copy stays. The message names it, says undo cannot see it, gives the `rm` step for when the original is still there, and says to keep it when the original is gone. It says this whether or not other files moved first, and `--json` adds `details.copy_left`.
- **sweep:** when `sweep undo` could not open an undo record with the current key, it said to keep that record, because the right key opens it again. But 30 days after the record was written, the next sweep run deleted it anyway, and `sweep undo` then said there was nothing to undo while the files were still moved. Sweep now drops a record older than 30 days only if it opens with the current key. A record that does not open is kept, so the right key can still undo it; `sweep forget` still removes it. Old records are now dropped only by a run that already uses the key for its own work: `sweep apply`, `review`, an exported-plan apply, or `sweep undo`. A scan, `status` or `verify` no longer drops records and never reads the key to do it. So a record past 30 days is dropped by the next sweep run that opens records. An apply drops them before it moves anything. An undo drops them after the undo, so the run that brings the right key still finds the record. This also means an old record that opens can be undone if that undo is the first apply or undo after its 30 days.
- **stash, sweep:** a stash kept longer than 30 days (`stash --for 6w`, or one left overdue) lost its undo record the next time sweep ran, because sweep dropped every record older than 30 days, from any tool. `stash pop` then said there was no stash, while the files sat in the hidden `.stash-` folder. Sweep now leaves stash records alone, and a stash record is kept for as long as its stash holds anything. Once a stash is popped, its record expires 30 days after the pop: `stash pop` removes old records that open with the current key and hold nothing, and says how many on stderr. It does so after the pop, so `stash pop --id ID` of a stash popped more than 30 days ago still says it was already popped; the next pop then answers that the id is unknown. A stash record that does not open with the current key is never removed by the tools, because it may still restore files: not by `stash pop`, sweep, or `sweep forget`. `stash status --all` names it as unreadable. `sweep forget` now says how many stash records there are, why they are kept, and prints the `rm` step to remove one by hand once its files are back. Without `--yes` it then stops before destroying the shared key, as before. With `--yes` it says the same, and before it destroys the keychain key it says that those stash records will no longer open and their files stay in the hidden `.stash-` folders, and to pop each first to keep them. With `ETUDE_JOURNAL_KEY` set, forget destroys no key and says so. Sweep's own records still expire after 30 days. Capability declarations are now version 16 (sweep) and 14 (stash).
- Clearing a leftover routes-profile pending file never removes a file that has another hard link. Docs now say that journal records are ordered behind their moves, that a power cut can leave the newest move without its record and that undo reconciles it, and `SECURITY.md` states that code running as you can forge unpack's staging marker.

### Error messages

- **A crash is gone.** `sweep`, `stash` and `unpack` panicked on a command-line argument that is not valid UTF-8, outside their panic guard, so there was no result and no documented exit code. Such an argument, as a path or a flag value, is now refused with exit 2, status `refused` and reason `invalid_arguments`. The message names the argument by position and shows it with invalid bytes and control characters replaced by `?`, and says nothing was changed. `--json` gives the usual envelope.
- **sweep:** a folder held back only because its files are too recent still reports `nothing_to_do`, and the reason now says retry `later`, on both a scan and `sweep apply`, when those files would form a group once the window passes. Hidden files and links in the folder do not change that. An empty folder, one held for any other reason, a file that would not group, or a file whose modified time cannot be read keeps `not_needed`. The words match: "Run again later" prints only when the reason says `later`, and a lone recent file is told it would not form a group on its own.
- **sweep, stash:** a folder, extension, scheme or duration you typed is shown as you typed it in messages, not as `"Blend\"er"` with debug quotes and backslashes. Control characters and line breaks in a name still show as `?`. This covers `--map` refusals, tag names, `--since`, `--depth`, `stash --for` and proposal files.
- **sweep:** the steps under a plan said `Apply:  sweep apply PATH --yes`, which read as "apply this plan". That command scans again and can move different files. Each step, and `sweep help`, now says that it scans again. A new `Save:` step gives an `--export-plan` command with a file outside the folder (`~/sweep.plan`, or `/tmp/sweep.plan` for a scan of your home folder) that works when pasted, and the next free name (`sweep-2.plan`, …) once that one is taken. After an export, folder and tag plans print the exact apply with the real digest; a tag plan says it adds only its tags and moves nothing. A stale plan's "Make a new plan" step now keeps the plan's scheme and `--map` routes, so a tag plan is not remade as a folder plan. The plan and `sweep review` say sweep cannot tell if a file is still in use by a program. `--json`, exit codes and the declaration are unchanged.
- **sweep:** `sweep undo` of an apply that saved routes says the routes stay in the profile, names the profile and says to delete a route's `[[routes]]` block to drop it. The journal does not record that routes were saved, so the line prints when the profile holds a route for an extension and folder that this undo restored.
- **sweep:** each apply is its own operation, so two applies of one folder need two undos. After the first, `sweep undo` printed only "Restored N files." and the folder could look fully restored. Undo now says what the next `sweep undo FOLDER` will reach, after the Restored line: "Another apply of this folder can still be undone. To undo it, run: sweep undo 'FOLDER'", with the count when more than one remains. When this undo left files behind, the other apply is named by its `sweep undo --id ID` step. When an undo record does not open, undo says it cannot tell, and says when the folder step will stop at that record. `sweep undo` with no folder does the same for the folder it undid. `--json` adds `details.remaining_reversible` (`null` when unknown) and `details.records_not_opened`.
- **stash:** a folder with a locked item in it is not called clear. Stash moves the rest, says the folder is NOT clear, and exits 3 with status `incomplete`. A folder that holds only locked items moves nothing, so its status is `refused`; it also exits 3 with `permission_denied`.
- **stash:** `stash select` of only a locked item moved nothing but read `incomplete`. It now reads `refused` with `permission_denied`, the same as a folder holding only locked items; it still exits 3. A stash whose every item was held at move time also reads `refused`.
- **stash:** `stash status` in a folder with nothing stashed points to a stash in another folder, and its steps now work when pasted. Before, it printed the path unquoted, so `stash pop /path/my desk` split a name with a space into two words and pop refused with exit 2, a single quote left the shell waiting, and a control character reached the terminal raw. The path is now quoted, as sweep and unpack already do. When that folder holds two or more stashes, status says how many and prints `See them with: stash status FOLDER` and `Restore the newest with: stash pop FOLDER --latest`, not a bare pop that refuses. A folder is offered only through a live undo record whose holding folder is still there. In a folder whose holding folder has no undo record (made with `--no-journal`, or the record is gone), status no longer prints `stash pop FOLDER`, which answered "no stash from FOLDER": it says stash pop cannot restore it, names the holding folder, and says to move the items back by hand. A stashed folder that was moved or renamed is found by the device and inode its record kept, not by name: status in the new place says where the stash was made and prints `mv NEW OLD` and `stash pop --id ID`, and gives no step when something else now sits at the old place. A new folder made where a stashed folder used to be no longer offers `stash pop --id ID`, which failed again the same way; status and pop say the stashed folder is not there any more and that moving it back is the way to restore it. When the holding folder is gone and files with the items' names, sizes and times are in the folder, status says so and gives `stash pop --id ID` to check them against the record and clear it; pop then says the items are "already back in place; the undo record now says so." Files with only the same names are not taken for the items, and status says stash pop cannot restore that stash. `--json` adds `holding`, `undo_record`, `moved_from`, `operation_id`, `way_back`, `named_by_record` and `not_restorable_here` where they apply. Exit codes are unchanged. Stress scenario 133 runs every printed step as printed, in bash and zsh, for names with a space, a quote and an escape character.
- **stash:** two `stash pop` of one stash at the same time both moved the same items back, and the slower one then printed a message that was false, because every file was home: "could not restore into FOLDER: no such file or directory. Fix that, then run: stash pop --id ID", or that items "were already home from an interrupted restore". Sometimes both exited 3, and `stash status` still listed a record with 0 items. Now `stash pop` takes an advisory lock on the stash's undo record and holds it until it returns, and reads the record again under the lock. `stash` holds the same lock from its first recorded move. A pop of a stash that another `stash pop` or a running `stash` holds says "stash: a `stash` or `stash pop` is running on this stash now. Waiting for it to finish." and "Press Ctrl-C to stop waiting; that changes nothing." on stderr, and waits. A record that changed while pop or status read it is read again, not called damaged. `stash status` of a stash that a running `stash` or `stash pop` holds says "a `stash` or `stash pop` is running on it now; so far N of M are in its holding folder" and gives `stash status --id ID` to see it again when that finishes; `stash status --id ID --json` waits for that run instead. These waits have no time limit: a script that runs `stash pop` or `stash status --id ID --json` while another run holds the stash waits until that run ends. When `stash pop --latest` or a pop by folder only reads a record to choose a stash and a run is writing it, pop says "a `stash` or `stash pop` is writing an undo record that this pop reads to choose a stash. Waiting for it to finish." A waiting pop never restores a stash made after it started: it says "the stash this pop would restore now was made after this pop started, so nothing was restored." If the other pop restored everything, it says "Nothing to restore. Another `stash pop` restored this stash." and exits 1 with `nothing_to_do`, as for a stash already popped; `--json` agrees. If the other pop stopped part way, it restores what is still held. No new reason code. Where the record's volume has no advisory locks, pop works as before. Stress scenario 135 stops the first pop part way and checks that the second waits and restores nothing until the first resumes.
- **stash:** `stash status --id ID --json` gives `"resume_or_undo": null` when `stash pop` cannot restore the stash from where its record says, because there is no step to give. In 0.5.4 the key always held `stash pop --id ID`; a script that reads it must accept `null`.
- **unpack:** a safe ZIP is no longer called damaged when two or more unpack runs work at the same time. unpack gives `unzip` its private copy of the archive as `/dev/fd/N`. On macOS, `unzip` can fail to open that path while another program opens a `/dev/fd` path with the same number. unpack then said the archive "could not be read as a ZIP", "could not be fully extracted", or "lists its names but not what kind of item each one is". In a test of 1,000 extractions of a safe ZIP, four at a time, 3 of 31 runs had one such refusal, in 0.5.4. Now unpack starts `unzip` again, up to 3 times in total, only when `unzip` exits 9 and prints its own whole "cannot find or open" line for that path, and only if nothing was written. A member name that holds the same words does not count. `tar` and `gunzip` still run once. If all 3 attempts fail, unpack exits 3 with the new reason `private_copy_unopened`, retry `later`, subject `input`, and says: "could not check ARCHIVE: the system unzip could not open unpack's private copy of it. The archive was not found to be damaged. Nothing was extracted. Run the same command again." With `--list` the sentence "Nothing was extracted." is left out. During extraction the message starts "could not extract" and says what was left behind. A damaged archive still gets "could not be read as a ZIP" and `archive_unreadable`, after one attempt. Unpack capability declaration version 9 lists the new code for `extract` and `list`.
- **sweep, stash:** when two undo records have the same time, the refusal now names each record and gives a step that works. Before, `sweep undo`, `sweep undo FOLDER`, `sweep status` and `stash pop PATH` said "two records carry the same time" and "Set ETUDE_STATE_DIR to another folder, or fix this one", with no step, and the same words were printed for an entry that is not a regular file. Now a tie counts only between records the command could choose (with work left; for `sweep undo FOLDER`, of that folder; for `stash pop --latest`, live stashes in scope), and `sweep undo` and `sweep undo FOLDER` then say "2 undo records that can still be undone have the same time, so sweep cannot tell which one is newer. Nothing was moved." and print `sweep undo --id ID` for each record (`stash pop --latest`: `stash pop --id ID`). They still guess nothing and exit 3, now with the new reason `journal_times_tied`, retry `after_change`, subject `journal`, and `details.same_time_records` lists each id with its step. `sweep status` lists tied records, marks each one and adds `same_time_as` to its row; `stash pop PATH` no longer refuses on a tie, because it chooses by folder, not by time. An entry that is not a regular file is named, with a `mv -i` step that sets it aside. Capability declarations: sweep 18, stash 15.
- **unpack:** when the destination's parent folder was moved while unpack extracted, unpack failed and said "Nothing was left behind." while its hidden `.NAME.unpack-….partial` folder, with every file extracted so far, had moved with the parent. unpack now holds that folder open, finds it where it went, checks by device and inode that the name there is the same folder, and removes it, so the sentence is true. A folder that took the old name is not touched. When a failed reservation finds that the name no longer holds the folder it just made, it removes nothing there. If unpack cannot find the folder again, it no longer says nothing was left: it names the old place and the hidden folder to look for. Stress scenario 134 moves the parent, moves it and puts a file at its old name, deletes the private folder, and takes away the parent's permissions, each with unpack and its extractor stopped. A folder under a parent that cannot be read is still named at its path as one unpack could not remove or check.
- **sweep:** when two `sweep apply FOLDER --yes` ran on one folder at the same time and the loser had saved its undo record before the winner moved the files, the loser said "Nothing was moved, so there is nothing to undo." but kept a record that `sweep status` listed as `interrupted planned=N moved=0` and damaged ("This undo record is damaged, so these counts may be low. Files may still be moved."). One `sweep undo` still restored every file. Now an apply that fails with no move done and no copy left behind, before any move or at a move whose source was gone or whose destination was taken, rewrites its record with no entries, so `sweep status` lists it as `refused planned=0 moved=0`. A loser whose files were moved away by the other run is now refused as a stale plan, exactly like a loser that finds a destination taken: it exits 2 with `plan_stale`, retry `after_change`, and says "FOLDER changed just now, perhaps by another run. Nothing was moved. Scan and apply again." Before, it exited 3 with `operation_incomplete`, which read as an apply stopped part-way. A loser that moved at least one file still exits 3 with `operation_incomplete`. A move that failed for any other reason keeps its record as before, because it may have taken effect. A record that ever held a done move is never rewritten, and a folder the run made that is still there stays in the record for undo. stash runs the same code: a `stash FOLDER` that loses the same race now exits 2 with `plan_stale` instead of 3 with `missing_input`. A plain `stash FOLDER` that loses a race to another run now says "FOLDER changed just now, perhaps by another run. Nothing was moved. Run it again." Before, it said the folder "changed since this plan was made, or this plan already ran" and printed `stash FOLDER --export-plan NEW_PLAN_FILE`, which named a plan the person never made and, pasted, saved a plan to a file named NEW_PLAN_FILE and stashed nothing. A run of a saved plan with `--plan FILE` keeps the plan words. Stress scenario 136 stops the first apply after its record is saved and before its first move, runs a second apply to the end, then lets the first continue.
- **sweep:** `sweep status FOLDER` and `sweep status --id ID` run while a `sweep apply` was still moving files said "interrupted planned=4244 moved=754" and "This undo record is damaged, so these counts may be low. Files may still be moved.", and gave a `sweep undo --id` step. Nothing was interrupted or damaged: the apply was still running and had not yet recorded its newest move. Now `sweep apply` holds an advisory lock on its own undo record from its first recorded move until it returns, and `sweep status` tests that lock without waiting. A held record is listed as `in_progress` with the counts recorded so far and the line "sweep is working on this record now. These counts are what it has recorded so far.", with no undo step; `--json` gives state `in_progress`, `damaged` false and `command` null. Sweep declaration 18 lists the new state. Between saving the record and its first move an apply holds nothing, and status reads the record as before. Where the state folder's volume has no advisory locks, status works as before. Stress scenario 136 stops an apply after recorded moves and checks status by folder, by id and in `--json`.
- **sweep:** two `sweep undo` of one apply at the same time both moved the same files back, and printed messages that were false, because every file was home. A second undo that started while the first was stopped part way did not wait: it restored the rest, and the first then said "1972 files were already home from an interrupted restore" while the second said "25 files were already restored by an earlier run that did not finish." Run together, the loser often exited 3 with "could not put every file back … no such file or directory", "a file appeared at the destination after the plan was made", or "original place is taken by another file … Move the other file away, then run: sweep undo", sometimes both exited 3, one said "1 undo record could not be opened", and `sweep status` could be left at `partly_reversed planned=0 moved=1 reversed=1997` with every file home. Now `sweep undo` takes an advisory lock on the undo record it chose and holds it until it returns, and reads the record again under the lock. A second undo of the same apply says "sweep: another `sweep apply` or `sweep undo` is working on these files now. Waiting for it to finish." and "Press Ctrl-C to stop waiting; that changes nothing." on stderr, and waits. If the other undo restored every file, it says "Nothing to undo. Another `sweep undo` restored these files.", says what the next undo of the folder reaches as any undo does, and exits 1 with `nothing_to_do`; `--json` agrees. If the other undo stopped part way, it restores what is still moved. An undo that finds a record changing while it chooses which one to undo waits for the undo writing it instead of calling the record unopened. If that undo restored the apply this one was asked for, it says so as above and does not go on to undo an older apply. An apply newer than that one with files still moved, such as one whose apply was killed, is still undone, by folder or with no folder, but never an apply made after the undo was started, such as one that finished while it waited; that one is named with "An apply made after this undo started was left alone. To undo it, run: sweep undo --id ID". An undo that did not wait takes no account of when it started. This holds for `sweep undo FOLDER`, `sweep undo` and `sweep undo --id ID`. No new reason code. Where the state folder's volume has no advisory locks, undo works as before. Stress scenario 137 stops the first undo part way, confirms the stop from the kernel, and checks that the second waits and restores nothing until the first resumes, and, with two applies of one folder, that the second leaves the older apply for a third undo. This wait has no time limit: a script that runs `sweep undo` while another undo of the same apply runs waits until that undo ends.
- **sweep:** `sweep status` and `sweep status --id ID` run while an apply or undo of that record was writing it said "the undo record … cannot be opened (…). It cannot be repaired." and exited 3, for a record that was not damaged: the record changed while it was read. Status now reads it again for about a second while it changes. If it is still changing, status says an apply or undo is writing it at this moment, that it is not damaged and nothing was changed, and to run the same command again when that finishes. The exit code and reason (3, `journal_unreadable`, retry `after_change`) are unchanged.
- **sweep:** `sweep undo` said "N files were already home from an interrupted restore" also when you had moved the files back by hand and no restore was interrupted. The record cannot tell the two apart, so undo now says "N files were already back in place; the undo record now says so.", the words `stash pop` uses.
- **sweep:** for a folder whose name holds a tab, a newline, an escape or another control character, the steps under a plan printed `<path>` in place of the folder: `Review: sweep review <path>`, `Apply:  sweep apply <path> --yes` and `Save:   sweep <path> --export-plan …`. Pasted, the shell read `<path>` as redirects, and could make a file named `--yes`. These steps, and a `--map`, `--depth`, `--since` or `--scheme` value or exported plan file with such a character, now print the name in the `$'…'` form the undo step already uses, which works when pasted. `--quiet` still prints `<path>`, because it promises not to print names. Stress scenario 101 pastes each step for a folder named with a tab and an escape.

### Other changes

- On macOS each journal record is ordered behind its move with a barrier sync instead of a full drive flush, and a finished apply or undo is flushed once (issue #12). On 9,999 small files apply measured 50.3–56.7 s before and 19.4–21.3 s after, undo 43.2 s before and 4.6–9.4 s after. Done records still reach the disk in the order of their moves. After a power cut, every surviving move except the newest has its record; the newest move may lack one, or a record may survive without its move, and undo reconciles both.
- **Tests:** a process killed between the hard link and the unlink of the link-then-unlink move recovers on undo, with one copy at the original path and the original bytes.
- An apply or tag apply that stops with an error now flushes the journal records it wrote, as a finished run does.
- The sweep capability declaration is version 18 and the stash declaration is version 15. Sweep version 17 is on top of version 16: exported plans mark a saved route's group with a new tag (8). A plan written by an earlier version still reads. A plan that holds a saved-route group needs version 17 or later: an earlier sweep cannot read it and refuses it as an invalid or unsupported plan binding. Sweep version 18 and stash version 15 add the refusal code `journal_times_tied` for `sweep undo` and `stash pop`.
- **Docs:** the README is shorter and in plain words: what the three tools are, how to install them, first commands, and where the docs are. `SECURITY.md` now says that the tools install no background program, menu-bar app or login item, and that `stash` never moves files back on its own. `docs/unpack.md` says that unpack has no undo.

## [0.5.4] - 2026-11-04

sweep, stash and unpack.

### Added

- `sweep undo --id ID` reverses one apply. It opens only that record, so a record that will not open cannot block it, and it reaches an older apply of the same folder. It uses the same checks as `sweep undo`, so it never overwrites a file.

### Safety fixes

- A failed read of the login keychain no longer counts as "no key". It used to create a new key that replaced the real one, which made every undo record unreadable. Only the keychain's "item not found" answer means first run now.
- A relative path such as `unpack a.zip` now gets the same free-space floor and size limit as an absolute path.

### Error messages

Every failure now says what failed, whether anything moved, and a next step that works when you run it. Printed undo and pop steps name the folder or the id, so they cannot act on other work. Exit 0 means the whole request was done. `schema_version` stays 4.

- **A wrong step is gone.** A failed apply that moved nothing used to say `sweep undo` reverses what did happen, and following it could reverse an earlier apply of another folder. It now says nothing was moved and there is nothing to undo.
- **A crash is gone.** `unpack` on a read-only destination panicked. It now names the folder and exits 3 with `permission_denied`.
- **`unpack`:** a bare relative path such as `unpack a.zip`, or a relative `--into`, skipped the 256 MB free-space floor and took the 64 GB ceiling as its size limit, because the free-space check failed on an empty folder name. It now gets the same floor and limit as an absolute path.
- **`unpack`:** options may come before the archive. `--max-size 0` is refused. Damaged, empty and password-protected archives each get their own message, and the leftover folder is named in full if it cannot be removed.
- **`sweep`:** a scan says when a file holds a group folder's name and does not offer an apply that would refuse. It still exits 0, and `--json` adds `details.blocked_folders`.
- **`sweep undo`, `stash pop`:** when files are not where they were left, the message covers both a moved folder and a deleted one. `sweep undo` with no folder and `stash pop --latest` keep stopping at that record, so they also point to another folder's apply or another stash. A record that cannot be opened no longer claims to know where the files are.
- **`sweep undo`, `sweep undo FOLDER`, `sweep status FOLDER`:** the refusal for a record that will not open now lists the records that do, newest first and up to five, each with its folder and its `sweep undo --id ID` step, and says how many more exist. If none opens, it says so and prints no step. `--json` adds `details.records_that_open`.
- **`sweep status`:** each row's step is now `sweep undo --id ID`, so it reverses that row and not another apply of the folder. `sweep apply` prints the undo record id.
- **`stash`:** refuses your home folder unless you pass `--allow-home`.
- Folder names you typed are shown in full. Names of files the tool found itself stay hidden.
- Singular and plural counts are right in all three tools.

New reason codes: `journal_write_failed`, `profile_invalid`, `archive_unreadable`, `size_limit_exceeded`, `extraction_stopped`. `journal_unreadable` and `journal_key_unavailable` now have retry class `after_change`, not `later`: waiting does not fix a wrong key or a damaged record.

**Breaking for scripts and agents.** Each line is old -> new.

| Command and condition | Exit | Status or reason |
|---|---|---|
| any apply or stash failure that moved nothing | unchanged | status `incomplete` -> `refused` |
| undo or pop that leaves any item behind, including files that are gone | 0 -> 3 | `done` -> `incomplete`, `operation_incomplete` |
| `sweep status PATH`, missing folder | 1 -> 3 | `nothing_to_do` -> `error`, `missing_input` |
| `stash status PATH`, missing folder | 2 -> 3 | `refused` -> `error` |
| `stash pop PATH`, missing folder or a file | 1 -> 3 | `nothing_to_do` -> `error` |
| `sweep status`, `details.command` | unchanged | `sweep undo 'FOLDER'` -> `sweep undo --id ID` |
| `sweep undo FILE`, `sweep status FILE`, `stash status FILE` | 1 -> 3 | `nothing_to_do` -> `missing_input` |
| `stash select --into`, missing folder | 2 -> 3 | `unsafe_input` -> `missing_input` |
| `sweep review` with no terminal | 0 -> 2 | refused |
| `sweep apply --only NAME`, unknown group | 1 -> 2 | `nothing_to_do` -> `invalid_arguments` |
| stray word on `sweep apply`, `undo`, `forget`, `verify`, `version`, or a scan | 0 -> 2 | `invalid_arguments` |
| `sweep PATH --scheme existing`, no profile | 0 -> 2 | `profile_missing` |
| bad `ETUDE_JOURNAL_KEY`, every command | always 2; `sweep status` 3 -> 2, `stash status PATH` 0 -> 2 | `journal_key_unavailable` everywhere |
| undo record cannot be saved | unchanged | `journal_unreadable` or `operation_incomplete` -> `journal_write_failed` |
| `--plan` file missing, `stash` | 2 -> 3 | `plan_stale` -> `missing_input` |
| `--plan` file unreadable | 2 -> 3 | `stash`: `plan_stale` -> `permission_denied` |
| `--plan` empty, a folder, another tool's plan, a mistyped digest; `stash --plan --for` | unchanged | `plan_stale` -> `invalid_arguments` |
| `--export-plan`, parent folder missing | `sweep` 2 -> 3 | `permission_denied` -> `missing_input` |
| `--export-plan`, file exists | `stash` 3 -> 2 | `permission_denied` -> `destination_exists` |
| `--export-plan`, inside the scanned folder | `stash` 3 -> 2 | `permission_denied` -> `invalid_arguments` |
| `--export-plan`, disk full | `sweep` 2 -> 3 | `permission_denied` -> `insufficient_space` |
| apply on a full disk or read-only disk | unchanged | `operation_incomplete` -> `insufficient_space` or `permission_denied` |
| `sweep forget` with a supplied key | 2 -> 0 | undo records were removed, so it is not a refusal |
| repeated `--for`, `--into` or `--max-size` | 0 -> 2 | `invalid_arguments` |
| broken or malformed profile, or a route in it | unchanged | `profile_missing` or `invalid_arguments` -> `profile_invalid` |
| `--map` with `--scheme existing` | unchanged | `profile_missing` -> `invalid_arguments` |
| `sweep propose`, folder absent | unchanged | `profile_missing` -> `missing_input` |
| `sweep apply --plan`, profile changed | unchanged | `profile_missing` -> `plan_stale` |
| `stash` on a download folder | unchanged | `unsafe_input` -> `download_in_flight` |
| `stash select --from0 FOLDER` | 3 -> 2 | `internal_error` -> `invalid_arguments` |
| `stash status a b` | unchanged | `missing_input` -> `invalid_arguments` |
| `stash status --paths` without `--all` | 1 -> 2 | `invalid_arguments` |
| `stash pop --id ID --item NOPE` | 1 -> 2 | `nothing_to_do` -> `unknown_item` |
| `unpack`, damaged or not an archive | unchanged | `unsafe_input` or `internal_error` -> `archive_unreadable` |
| `unpack`, empty ZIP | 3 -> 1 | `unsafe_input` -> `nothing_to_do` |
| `unpack`, password-protected | 3 -> 2 | `internal_error` -> `unsupported_format` |
| `unpack`, `.rar`, `.7z`, `.pkg` or no suffix | 3 -> 2 | `error` -> `refused` |
| `unpack a.zip.part`, `.crdownload` | 3 -> 2 | `unsupported_format` -> `download_in_flight` |
| `unpack`, over the size limit | unchanged | `insufficient_space` -> `size_limit_exceeded` |
| `unpack`, stop signal | unchanged | `operation_incomplete` -> `extraction_stopped` |
| `unpack --into`, parent folder missing | unchanged | `internal_error` -> `missing_input` |
| `unpack`, destination is a broken link | unchanged | `internal_error` -> `destination_exists` |
| `unpack`, archive is a folder | unchanged | `unsafe_input` -> `missing_input` |
| `unpack`, read-only destination | panic -> 3 | `internal_error` -> `permission_denied` |

### Other changes

Journal append reuses one handle per apply and writes each frame together; release runs on 10,000 small files (9,998 moves) measured apply 74.83/101.72 s before and 60.07/55.56 s after, undo 65.91/79.88 s before and 99.22/55.82 s after.
- **sweep, stash:** a folder the system will not let the tool read now exits 3 with `permission_denied`, names the folder, and says what to do next: macOS privacy settings or file permissions, depending on the error. Before this, `stash` said the folder was already clear, `sweep review` said it needed no organising, and `sweep --export-plan` said "plan has incomplete observations; replan required; replan required". For scripts and agents: a scan of a folder that cannot be read at all used to exit 1 with status `incomplete`, and now exits 3 with status `error`. The reason stays `permission_denied`.
- **stash:** a folder is no longer called clear when an item in it could not be read. Stash says the item stayed and exits 3.
- **unpack:** errors now show the archive and destination names you gave, with control characters replaced. Names from inside an archive stay hidden. A denied archive no longer says "not a file", and a missing one says "no such file".
- **sweep:** `sweep status PATH` with no history now says so. It used to print nothing.
- **sweep, stash, unpack:** a permission failure while moving files or preparing a target says what to do next. A plan error no longer repeats "replan required".
- **stash:** an unknown flag or a second folder after the folder is now refused with exit 2. `stash FOLDER --dry-run` used to ignore the flag and move everything. Only a flag before the folder was checked.
- **stash:** `stash pop FOLDER` with more than one batch now exits 2 with `invalid_arguments` and lists the batch ids. It used to exit 3 with `journal_unreadable` and call a healthy journal malformed.
- **sweep:** the scan prints the exact next command, with the path and flags it was given. After `--export-plan` it prints the bound plan command. The old footer dropped flags such as `--depth`, so apply planned a different set of files.
- `--help` and `-h` now answer from any position on all three tools, before a `--`. `sweep apply --help` used to be refused, and `sweep status --help` printed nothing and exited 1.
- **unpack:** a killed extraction no longer leaves a copy of the archive in the temporary folder. The private copy has no name on disk before any bytes are written to it, so the system frees it when unpack and the extractor exit. A kill in the roughly 80 microseconds around creation can leave an empty file. Under App Sandbox, which refuses `/dev/fd` for files the process created, the copy keeps its private name and a kill can still leave it.
- **unpack:** a large tar no longer fails while the size check races the renames macOS tar makes. This was new in the 0.5.4 candidate: a 1,000-file tar passed 6 of 6 runs on 0.5.3, failed 5 of 6 before this fix, and passed 6 of 6 after it. Once the extractor has stopped, any failed read still fails the extraction.
- **unpack:** several extractions at the same time no longer refuse each other's safe zip files. This was new in the 0.5.4 candidate: 4 runs at a time refused a safe zip in 11 of 3,000 runs before this fix and 0 of 6,000 after it. Two runs can still get the same descriptor number, so the failure is rare, not impossible; it ends in a refusal with an error.
- **sweep:** when two applies overlap on one folder, the loser now records a refused attempt and reports a conflict, even if it fails after the plan check and before its journal exists. Before this fix, that loser left no record and could print a bare error. The check that every file is still present passed in the failed runs.
- Apply re-checks member eligibility before any change and again before each move or tag write, and refuses invalid tag entries in exported plans. A member found ineligible before anything moved is a refusal; one found ineligible after a move stops the apply as incomplete, with the journal holding what moved for `sweep undo`.

### Changes since 0.5.3

- Undo keeps empty created folders needed by another live journal, so stash can restore into them.
- Undo leaves tags without a completed write record because matching bytes cannot prove who added them.
- Tag undo checks file identity and leaves replacement files alone; older tag journals retain their original behavior.
- Journals with tag methods or newer base entry states use a header that older readers refuse.
- Apply removes empty created folders after a late tag causes the only item to stay at its origin.

- **sweep:** sweep holds Finder-tagged items by default and reports a count, not
  names or paths. The promise now reads: sweep decides from filesystem and
  Finder organization metadata only, never reads file contents to decide, and
  when it moves a file reads the first and last 4 KiB so undo can tell if that
  file changed. Finder comments are never read, and tag names are read only by
  `--scheme tags`, below. `--include-tagged`
  organises tagged items, prints a warning on stderr every time, and keeps the
  tag through a same-volume move. A tagged item whose move would cross volumes
  stays where it is, because the cross-volume copy does not carry the tag. Apply
  checks each item's tag again just before and just after the rename: a tag added
  late holds the item or moves it back, and if the original place has been taken
  the item stays, is counted as one that could not be returned, and the run ends
  incomplete (exit 3). A run that held every item reports `nothing_to_do`.
  Results gain `held_tagged`, `held_cross_volume`, `tagged_not_returned` and
  `hold_record_failed` in `details`, and the plan gains `tagged_skipped` and
  `include_tagged`. Journals gain optional `held`, `returned` and `stranded`
  progress frames; plan files gain an optional trailing section for the tag
  policy. Files written before this load unchanged.
- **sweep:** `sweep --scheme tags --map EXT=TAG` adds Finder tags and moves
  nothing (macOS only). Every tag name comes from the caller; sweep invents
  none. The plan lists each tag with its file count and marks a tag new when no
  file in the scanned folder carries it, because Finder's own tag list cannot be
  read. Tags are written only by `sweep apply --plan FILE --plan-digest SHA
  --yes`; planning, exporting, the live `sweep apply PATH` and `sweep review`
  write none. A tag is only added: the file keeps its tags in order and gains the
  new one, and a file that has it is left alone. Tagged files are tagged without
  `--include-tagged`, which is refused with this scheme. A file whose tag
  attribute cannot be read or parsed is listed and given nothing. The journal
  records each file's tag attribute before the first write, `sweep undo` writes
  those exact bytes back, a file whose tags changed since apply is left and
  named, and `sweep status` reports the operation. Sweep contract
  version 11 adds the domains `finder_tag_names` and
  `selected_tree_finder_tags` and a `tag_scheme` section. Plan files gain an
  optional trailing section and a group kind, and journals gain a `tag` entry
  method with two trailing fields; plans and journals that move files encode
  exactly as before.
- **stash:** stash sets `include_tagged` explicitly and clears tagged items. It
  reports the folder clear only when nothing was left behind; a tagged item
  that would have to cross volumes is left in place, the result says the folder
  is NOT clear, and the run ends incomplete (exit 3).
- **sweep:** `sweep undo` finishes after being killed at the last step. If it
  was killed after the last file went back, the empty folder that `sweep apply`
  created stayed, and a second `sweep undo` said there was nothing to undo.
  The second run now removes that folder and finishes. Only a folder the
  journal records apply created is removed, and only when it is still the same
  folder and empty; a folder with anything in it, or one that was replaced, is
  left alone. No file is deleted or overwritten.
- **sweep:** `sweep propose --plan FILE --plan-digest SHA --proposal FILE
  --export-plan OUT --json` places individual files. A plan export now lists the
  files it is willing to move in `details.items` (`id`, `name`, `size`, `group`).
  A proposal names an item and an existing folder under the plan root, or skips
  it; sweep checks each decision against the plan's own scan and writes a new
  bound plan, which `sweep apply --plan` applies and `sweep undo` reverses.
  Propose moves nothing and reads no file contents. Personal-looking, recent,
  in-flight, project, package, link and hidden files are not listed and cannot be
  named. One bad decision refuses the whole proposal. Limits: 1 MiB, 5,000
  decisions. The current sweep contract, version 11, includes the `propose`
  operation and the refusal codes `unknown_item` and `item_assigned_twice` (retry `never`,
  subject `item`). The plan file now also records the real paths of files no
  group claimed, and covers them in the plan digest.
- **Verification:** a stress scenario applies a `sweep propose` plan and kills the
  apply part-way, after the tool is stopped and the stop is confirmed. `sweep
  status` reports the interrupted apply, and `sweep undo` restores every original
  path and byte. Skipped files, unnamed files, a personal-looking file, a hidden
  file and a symlink stay in place throughout. Two controls show it can fail.
- **Verification:** `scripts/check-proposal-mutation.sh` plants four faults in a
  throwaway copy of the tree and requires a check to catch each: a changed
  refusal code, a removed duplicate-item check, a removed digest check, and a
  widened eligible list.
- **sweep:** `--scheme existing` routes eligible files using a versioned,
  reviewable profile to folders already present in the selected directory.
  A missing destination is named and refused instead of falling through to a
  built-in folder; ambiguous routes identify the profile, and safety refusals
  still win. Routed files are claimed once even when they also match a built-in
  detector. At depth 2, files already directly inside their destination are
  reported in place; deeper files remain eligible for promotion. Exported plans
  require replanning if the profile changes.
- **stash:** independent journalled batches return an opaque `stash_id`.
  Restore the chosen batch with `stash pop --id ID`; `operation_id` identifies
  only the invocation. Receipts expose no holding path; selection still carries
  `holding_root: "<redacted>"`, which is not a restore selector.
  `stash inspect --id ID` lists opaque item ids for partial restoration with
  `stash pop --id ID --item ITEM`.
- **stash folder restore:** `stash pop <folder>` (or `stash pop` in that folder)
  requires one live matching batch and authenticates all stash journals first.
  An unreadable older journal, completed or live and even from another folder,
  blocks selection of a newer batch: exit 3 with an unreadable-journal/cannot-restore
  diagnostic, leaving files and journal bytes unchanged. Use the selected batch's
  `--id` and its original key for exact restoration; isolate different keys with
  separate `ETUDE_STATE_DIR` directories.
- **sweep and stash:** exported plans bind the reviewed filesystem observations;
  stale plans refuse and require replanning.
- **unpack:** refuses to replace a destination folder created while extraction
  is running, even when that folder is empty. On volumes without a no-replace
  rename, it claims the destination before publication; the destination is
  visible and empty for an instant. If another process adds files there,
  publication refuses, preserves those files and reports the retained folder.
- **sweep and stash:** every apply checks that destinations stay inside the plan's
  root, including hand-built plans. Invalid folder names and destination folders
  that resolve outside the root are refused. Explicit stash selections can still
  gather files from several parent folders into holding folders inside the root.
- **unpack:** preserves the source archive's quarantine attribute on the final
  tree and verifies exact readback before publication; preservation failure refuses.
- **unpack:** refuses invalid arguments before it reads the archive or creates
  anything: unknown options, an option missing its value, a `--into` or
  `--max-size` value that looks like another option, a `--max-size` that is not
  a number or overflows, and extra positional arguments. It names the bad input
  and exits 2.
- **unpack:** on SIGTERM during extraction it stops and reaps the system
  extractor, removes its private staging directory, reports that it was stopped
  and exits 2. SIGKILL cannot be caught and is unchanged.
- **sweep and stash:** before each apply move, the destination folder must still
  be the real directory recorded at planning (or created by this apply). Before
  each undo move-back, the original source folder is checked against the
  identity recorded in the journal. A replaced folder stops the operation before
  any further file moves, with a named refusal. The check does not stop a swap
  in the instant between the check and the move, and does not defend against
  hostile code running as the same user.
- **sweep:** apply refuses a destination folder that appeared after the plan was
  made, instead of adopting it. Undo removes only empty destination folders that
  the apply created and that are still the same folder; a folder that existed
  before is kept.
- **sweep and stash:** with `--no-journal`, apply no longer reads the first and
  last 4 KiB of each file, since there is no undo to use it. A move across
  volumes still reads the whole file to copy and verify it.
- **sweep:** the scan output now says that applying reads the first and last
  4 KiB of each file it moves, so undo can tell whether a file changed. The
  README states when sweep reads file bytes.
- **Breaking for JSON consumers:** result envelopes use `schema_version: 4`.
  Agents that parse JSON must check the schema version and read operation
  fields under `details`; fields that were previously at the top level moved
  there. The envelope also reports scope, observations, effects, verification,
  recovery, disclosure and reason. Capability-contract schema versions are
  separate.
- **sweep, stash and unpack:** every `--json` result has a top-level `reason`
  with a stable `code` and a `retry` class: `not_needed`, `never`,
  `after_change` or `later`. For `after_change` and `later`, `reason.subject.kind`
  names what has to change or what to wait for. Each tool lists its codes under
  `refusal_codes` in `TOOL contract --json`. Exit codes are unchanged.
- **sweep and stash:** `sweep status --id ID --json`, `sweep status PATH --json`
  and `stash status --id ID --json` look up a recorded operation without moving
  anything. They report its state and its planned, moved and reversed counts,
  and no file names. An unknown id is exit 1 with the code `unknown_operation`.
  Results of commands that move files carry the id as `recovery.operation`.
- **sweep, stash and unpack:** a path that does not exist is reported as
  `missing_input` with retry class `after_change`. `sweep` reported a missing
  folder as `internal_error`, and all three tools reported a path that runs
  through a regular file as `internal_error`; both said `never`. Exit codes are
  unchanged.
- **sweep and stash:** a result's `status` and `reason` now agree. `sweep undo`
  and `stash pop` that leave a file behind because its original path is
  occupied still exit 0 with status `incomplete`, and now carry the code
  `operation_incomplete` instead of `done`. A `sweep` scan that could not read
  part of the folder carries `permission_denied` instead of `done` or
  `nothing_to_do`.
- **sweep:** `sweep status` reports an apply that was cut short and then undone
  as `reversed`. `partly_reversed` means some files are still moved. An apply
  that stops part-way names its journal in `recovery.operation`.
- **sweep and stash:** status has a fifth state, `refused`: a record with no
  entries, left by an apply that was turned away before it moved anything. It
  was reported as `completed`. Its counts are all zero and it offers no undo
  command.
- **stash:** `stash pop --id` and `stash inspect --id` with an unknown id return
  `unknown_operation`, as `stash status --id` does. Exit codes are unchanged.
- **Contracts:** each tool's `refusal_codes` lists only codes that tool can
  return. `folder_busy`, `recent_files`, `empty_selection` and `user_cancelled`
  are removed, and `download_in_flight` is removed from unpack. The capability
  declarations are now version 11 (sweep), 10 (stash) and 6 (unpack).
- **Known gaps in `reason`:** the contract check proves 16 of sweep's 18 listed
  codes, 11 of stash's 15 and 9 of unpack's 10, and names the rest as unproven:
  `internal_error` for all three, `journal_key_unavailable` for sweep and stash,
  and `destination_exists` and `destination_outside_root` for stash. A folder
  that holds only recent files reports `nothing_to_do`; a "try again later"
  code for it is a possible later
  addition. Two `sweep apply` runs on one folder at once are not held apart,
  and the one that loses ends in one of two ways. Either it is refused before
  it moves anything (exit 2, `plan_stale`; plan again), or it stops part-way
  (exit 3, `operation_incomplete`, with a `recovery.operation` id that status
  reports as `interrupted`; run `sweep undo`, then plan again). After the
  part-way ending, repeat `sweep undo` on the folder until nothing is left to
  undo. It restores the apply that recorded the remaining moves first, then
  the stopped apply, even if the stopped apply's journal is newest. Every
  original path and byte comes back. A journal that really lost several move
  records is still refused without touching files.
  `unpack` reports a `.part` or `.download` name as `unsupported_format`.

## [0.5.3] - 2026-09-26

sweep, stash and unpack.

The sweep, stash and unpack 0.5.3 tags and releases are published. The earlier
unpack 0.5.2 entry below was source-only and was never published.

- **sweep:** project documents found in child directories now hold related
  sibling assets, while unrelated documents and screenshots remain eligible.
  Content-inspection buffers erase the full allocation on drop, with a test
  that observes the destructor path.
- **sweep and stash:** `ETUDE_JOURNAL_KEY` allows encrypted undo when the login
  keychain is unavailable. Invalid supplied keys refuse without fallback.
  Retain the same key for subsequent undo; an external key cannot be destroyed
  by `sweep forget`. Journal loading also checks the opened file's identity.
- **unpack:** refuses dangerous ZIP/TAR member types, checks ZIP central and
  local records, and runs listing and extraction against a private archive
  copy. System extractor paths are fixed. Cleanup reports what remains when
  removal fails instead of claiming nothing was left behind.
- **Verification:** additional undo assertions and standalone stress scenario
  exit codes expose failures to callers. Release installation checks distinguish
  local candidates from public tags and exercise the installed binaries.
- **sweep, stash:** long apply/undo/stash/pop operations report bounded item
  progress on stderr. JSON stays on stdout and small operations stay quiet; the
  existing per-entry journal writes remain unchanged when journaling is enabled.
- **sweep:** the macOS cross-device copy refuses an occupied destination,
  including NFC/NFD-equivalent names. A forced-EXDEV test on the real APFS
  normalization behavior proves both original files survive the refusal.

The extraction budget remains a polled soft limit. Extraction now uses private
staging and atomic publication, so an interrupted extraction never publishes a
partial requested destination. Complete structured mutation receipts are not
part of the 0.5.3 candidates. Existing journal encryption and the 0/1/2/3
exit-code convention remain unchanged.

## [unpack 0.5.2 source changes] - 2026-08-23 (not published)

The earlier entry was dated 2026-08-23, but no `unpack-v0.5.2` tag or release
was published. Its changes were included in the 0.5.3 release above.

### Fixed

- **A symlink in an archive is refused, not extracted.** Measured before the
  fix: `unpack lone.zip` printed "Checked 2 paths before writing anything"
  and then landed `shortcut -> /etc/passwd` in the target. The listing it
  judged (`unzip -Z1`, `tar -tf`) reports names only, so a member's TYPE was
  invisible to every check. Both formats reproduced it.

### Added

- Preflight now judges member TYPE from the verbose listing's mode string,
  refusing symlinks, hard links, device nodes, FIFOs, sockets, and
  setuid/setgid bits — alongside the traversal and depth checks it already
  made. Each refusal names the member, states the rule, and offers a
  recourse, the same shape the `.dmg` refusal has always had.
- An archive whose verbose listing fails while its plain listing works is
  refused: a check that cannot run is not a check that passed.

SECURITY.md gains an unpack section stating what this buys and what it does
not — a lying listing, nested archives, CPU-time bombs and parser bugs in
the system tools are all outside it, and the claim is "refuses every
dangerous member its listing declares", never "safe unarchive".

## [stash 0.5.2] - 2026-08-23

stash's first independent move: the deadline becomes a contract an agent can
build on, while stash itself stays a tool that only acts when asked -- no
daemon, no timer, nothing at login. The agent is the automation layer; stash
is the custody layer. Same division sweep 0.5.2 shipped.

### Added

- `stash pop --if-due`: pops only past the deadline. Early is exit 2
  (refused by the clock), nothing stashed is exit 1 -- distinct, so a
  launchd job can tell "fire again later" from "delete yourself". A typo of
  the flag is refused rather than falling through to a plain early pop,
  which required giving stash the per-command flag table sweep already had.
- `stash status --all`: every stash this machine's journals know, with a
  stable id, ISO-8601 deadline and overdue flag. Roots are REDACTED unless
  `--paths` is passed -- the flag advertises the read's reach in the
  invocation string itself, because `status --all` reads as narrow in an
  agent's audit log while enumerating paths machine-wide.
- `id` and `due_iso` in per-root `status --json`.
- A plain early `pop` says, in one line, that it is early. It never asks
  and never refuses: deciding later includes deciding now.
- `--paths` answers only to a person at a terminal: a non-interactive caller
  gets exit 2 and the reasoning, never the paths. `journal-dump` -- the
  decrypted pathname history of every move -- now refuses non-interactive
  callers the same way. The principle and the full list of gated surfaces
  are in SECURITY.md: where a command's reach exceeds the folder it was
  pointed at, refuse and say why.

## [sweep 0.5.2] - 2026-08-23

From here the tools version separately. sweep is the one maturing; stash and
unpack are static and keep 0.5.1 until they themselves change. A sweep-only
release is tagged `sweep-vN` so the tag says what moved.

### Added

- **`--map EXT=Folder`** (repeatable): an agent -- or a person -- routes an
  extension sweep has no rule for into a named folder, this run only. Maps
  run last and claim only files every built-in pass declined: no map outranks
  a refusal, the personal/project/grace/in-flight holds all win, and the
  three-file floor applies so `--map` cannot be a one-file move command.
  All-or-nothing validation; `--map` with `--no-journal` is refused outright.

  If the folder does not already exist, the output says so in as many words:
  *the folder name "X" was chosen by your agent, not derived from your
  files*. That is the one sanctioned exception to the rule that destination
  names come from the filesystem, and it announces itself every time.

- **`unknown_extensions`** in `--json` under `left_alone`: counts per
  extension among the files sweep had no rule for. The agent's eyes --
  it sees the shape of what sweep declined without another copy of the names.

- The scan summary line now ends with `· sweep 0.5.2`, so a screenshot
  identifies its own version. A tester's stale build produced folders no
  current binary can produce, and nothing in his screenshot could say why.

## [0.5.1] - 2026-08-21

### Fixed

- **A loose project document no longer takes the whole folder hostage.** The
  first professional to test sweep ran it on a Downloads folder holding one
  stray `.flp` and the entire sweep exited 2 -- the file had merely been
  downloaded there, but it went through the same top-level check as
  `Cargo.toml`, which genuinely does mark a project root.

  The two marker kinds now part ways at the scan root. A ROOT marker
  (`project.godot`, `Cargo.toml`, ...) still refuses the folder whole: it
  marks a project by definition. A DOCUMENT marker (`.flp`, `.blend`,
  `.als`, ...) holds instead: the document stays put, and so does every file
  in the families it could reference -- Media, Images, Scripts, Data --
  disclosed with the document's name. Documents, Archives and Installers
  beside it still sort.

  The reference surface IS the protection, so a flat project folder (an
  `.als` beside its bounces, no subfolders) keeps its layout too: every
  bounce is Media and every bounce stays. The refusal it replaces protected
  that case by locking the tester's Downloads folder.

  Screenshot-named files are exempt from the hold. macOS puts screenshots on
  the Desktop, the folder most likely to also hold a stray project file, and
  a project referencing "Screenshot 2026-08-12 at 9.15.11 AM.png" is not a
  real layout.

  Two new `--json` keys under `left_alone`: `project_documents`,
  `held_near_document`. Child directories are unchanged -- a folder holding
  either kind of marker is still stepped over.

## [0.5.0] - 2026-08-20

Sweep refuses more than it used to, and group names changed, so scripts
written against 0.4.0 need reading before upgrading. See **Migrating** at the
end of this entry.

### Added

- **Sweep steps over your projects.** A folder holding a project file --
  `project.godot`, `Cargo.toml`, `package.json`, `.flp`, `.blend`, `.ptx`,
  `.als`, 25 markers in all -- is left alone rather than sorted. A Godot
  `.tscn` references its siblings as `res://scripts/main.gd`, absolute from
  the project root, so moving any file inside one breaks every reference to
  it. The list was read off real projects on a real disk; an earlier version
  assembled from vendor documentation was missing `project.godot`, and a real
  18,724-file Godot project produced a plan.
- **Bundles are stepped over as a unit.** `.fcpbundle`, `.band`, `.logicx`,
  and anything macOS reports as a package including a Pages document. The
  folder holding one is ordinary and still gets swept -- a year of invoices
  beside a video library is not made unsweepable by the library.
- **Downloads still arriving are held back**, as files (`.part`,
  `.crdownload`, `.download`) and as directories -- Safari writes
  `movie.mp4.download/` with the partial data inside it.
- **A grace window.** Anything changed in the last day is left alone: a file
  you are working on right now is not a file to be filed. Keyed on mtime and
  never atime, because Spotlight and Time Machine touch atime just by looking,
  which would freeze a folder permanently.
- `sweep --since N[h|d]` sets that window. `--since 0` turns it off. An
  unreadable value is an error rather than a silent fallback to the default:
  a wrong window changes which files are held back, so `--since 6hh` must not
  quietly produce the ordinary 24h result.
- Three counts in `--json`: `projects_skipped`, `downloads_skipped`,
  `packages_skipped`. Additive; nothing was removed.

### Fixed

- `sweep apply` and `sweep review` say what they left behind. `apply` reported
  "Moved 4 files." over a six-file folder with nothing explaining the other
  two, so the only available reading was that sweep tried them and failed.
  The plain scan and `--json` were already correct, which meant the
  agent-facing output was honest and the human-facing one was not.
- A flag before the path no longer sends the scan somewhere else.
  `sweep --depth 2 ~/Downloads` scanned the *current* directory, never looked
  at the path, and exited 0 with no warning -- a confident report about a
  folder the user did not name. `sweep review --depth 2 DIR` took `2`, the
  value of `--depth`, as the path. `apply` was correct, and the fix that made
  it correct had never reached the other two.

### Migrating from 0.4.0

- **Group names changed** in the same cycle. `--only acme` and anything else
  scripted against a coined name stops working; groups are now the seven type
  families listed under Unreleased above.
- **Some applies that used to move files now move fewer, or none.** A folder
  of fresh downloads can produce exit 1 where 0.4.0 would have sorted it. Pass
  `--since 0` for the old behaviour.
- **A scan pointed at a project folder now exits 2** rather than proposing a
  plan. That is the point of the release, but a script that treated exit 2 as
  a crash needs updating: 2 has always meant refused, distinct from 3 for
  error.

### Known limits

- A project *document* -- `.blend`, `.flp`, `.als` -- references its assets
  relative to itself and freely upward. Stepping over the folder holding one
  is right for a `project.godot` that marks a project root by definition, and
  not enough for a `.blend` in `scenes/` pointing at `../textures/`. Filed as
  #49 with four reproductions. The complete rule was built and rejected: one
  `.flp` made an entire Downloads folder unsweepable.
- A Final Cut library configured to keep media outside the bundle cannot be
  protected without reading the library's own database, which sweep does not
  do.

### Changed

- Groups are named for what files **are**, not for words they mention. Seven
  type families -- `Images` `Documents` `Scripts` `Installers` `Archives`
  `Media` `Data` -- decided by extension.

  `Data` is tabular only: csv, tsv, xlsx, xls, parquet, numbers. json and
  plist are configuration more often than data, and `sqlite` travels with
  companion files, so all three are left alone. `Scripts` is interpreted
  files only, and is named that rather than `Code` because the name marks
  the boundary: compiled-language source is not a script and does not
  belong in an automatic move.

  The rule this replaces grouped any word appearing in five or more filenames
  and named the folder after it, guarded by a hand-written stoplist. On the
  first real Downloads folder it met it produced a folder called `apple`, out
  of a receipt, an agreement, a script and an export that shared a word.
  Frequency is not category, and the stoplist could not have saved it: the set
  of words that are not categories is the whole vocabulary minus a few dozen.

  Its lifetime record on data this project did not author was zero true
  positives and one false positive; both groups it produced in the fixture had
  been planted to demonstrate it.

  Group names are the tool's public vocabulary, so `--only acme` and anything
  else scripted against a coined name stops working.

- Extensions the table does not know are left where they are rather than swept
  into a catch-all. The table is the whole mechanism -- the OS is not
  consulted -- and unknown means untouched: filing formats sweep cannot name
  would mean maintaining a list of every app's private extension forever.
- `.app` bundles are left untouched. An application in Downloads is not an
  installer, and moving one under a folder named `Installers` would be an
  inference about intent rather than a fact about type.

## [0.4.0] - 2026-08-18

Exit codes moved, so this is a minor bump rather than a patch. Anyone who
installed from git during 0.3.0's long tail has a binary that behaves
differently from one installed now, and both reported the same version -- which
is the reason for tagging from here on.

### Added

- `unpack --max-size N[G|M]`: raise the bound on what one extraction may write.

### Changed

- `unpack` stops an extraction that writes more than half the free space on the
  target volume, and removes what it wrote. The bound is on bytes landing on
  disk, never on the size an archive declares: forging four bytes makes
  `unzip -Z`, `tar -tvf` and `gzip -l` each understate a member by three orders
  of magnitude, and the forged zip then extracts in full with `unzip` exiting 0.
  A large legitimate archive and a decompression bomb are the same event to this
  check; it bounds damage rather than detecting intent.
- `unpack` refuses `.dmg` by design rather than as an unimplemented case, and
  exits 2 (refused) rather than 3 (error). Opening one means asking the kernel
  to mount a stranger's filesystem image, which no size check covers. The
  message names `hdiutil attach` so the decision stays with the user.
- `stash pop` exits 0 rather than 3 after successfully restoring from a journal
  whose tail was cut. A cut tail is the ordinary outcome of any interrupted run,
  so exiting non-zero made routine crash recovery read as failure to any script
  checking the code. The damage is still disclosed on stderr.

### Fixed

- A journal whose final record was cut short keeps the records before it, and
  says its tail was lost. Voiding the whole file over a partial frame stranded
  every file the intact records described; one CI failure lost 130 that way over
  a 4-byte tail. A frame that is complete but fails to authenticate is alteration
  rather than an interrupted write, and is still refused.
- A journal missing *several* records restores nothing and says so, on every
  route that looks for one. One unrecorded move is a crash between the move and
  its record and is recoverable; several means records were lost, and reversing
  only the reachable ones would strand the rest under an exit code that reads as
  success.

## [0.3.0] - 2026-08-10

### Added

- `sweep`: analyses a folder by name signal and proposes groups. `apply`
  moves them, `undo` reverses, `verify` prints the tool's own privacy posture.
  Files that look like personal records are never moved, in any mode.
- `sweep review`: walk each group, rename or skip, then apply.
- `--inspect-content`: reads plain text files so sweep can refuse *more*
  files. Content findings can only widen refusal; they never name a group or
  affect where anything moves. Consent is asked for separately from `--yes`.
- `stash`: moves everything in a folder into one hidden holding directory and
  brings it back with `stash pop`. The deadline lives in the directory name, so
  there is no second state store to drift.
- `unpack`: one command for `.zip .tar .tar.gz .tgz .tar.bz2 .tar.xz .gz
  .dmg`, extracting into its own directory. Nothing is parsed in-process; the
  system tools do the work. Every archive is listed and judged before anything
  is written, and member paths that escape the target are refused.
- Encrypted undo journal (XChaCha20-Poly1305), keyed from the login keychain.
  There is no plaintext fallback: if sealing is unavailable the tool refuses.
  Journals are pruned after 30 days.
- `--json` on all three tools, for callers that are not people.
- `--version` on all three tools.
- A no-network witness: a symbol scan of the shipped binary, plus
  `scripts/no-network-test.sh`. This script runs the whole suite under a
  macOS sandbox profile that denies sockets. It proves the sandbox denies
  them before trusting the result.
- Apache-2.0 licence and NOTICE.

### Changed

- One repo, one shared core: `etude-core` holds the engine and has zero
  dependencies, which is what makes the no-network claim cheap to check.
  Content inspection lives in `etude-read` and the cipher in `etude-keep`.
- Journals are namespaced by tool, so `sweep undo` cannot reverse a `stash`.

### Fixed

- `sweep verify` claimed content inspection did more than it does.
- `mkfx` exits cleanly instead of panicking, and the repository URL is real.
- Symlinks are fingerprinted by the link, not by the target, so a link into the
  folder being emptied no longer reads as modified and refuses to restore.
- Directories and package bundles (`.app`, `.photoslibrary`) move as whole
  units instead of panicking on a hash that cannot be taken.
- Human-readable deadlines round rather than truncate, and a count of one reads
  as one.
- `stash status` in a folder with no stash now names the stash elsewhere that
  `stash pop` would restore, instead of reporting nothing stashed.
- A mistyped leading flag (`stash --dry-run`) is refused instead of being taken
  as consent to stash the current directory.
- A move within one device is a single atomic syscall (`renamex_np` with
  `RENAME_EXCL`) rather than `link` then `unlink`. A crash between those two
  used to leave one file reachable by two names, and undo could not clean it up
  without guessing whether the second name was sweep's or the user's.
- `undo` records each reversal as it makes it, so a killed run resumes where it
  stopped instead of walking everything again and never converging.
- `undo` takes an optional folder, so applying to two folders in a row leaves
  both reversible. Previously only the newest journal was reachable.
- A folder that cannot be read is reported instead of being silently dropped
  from a count that implied it was complete.
- A journal whose final record was cut short keeps the records before it, and
  says its tail was lost. Voiding the whole file over a partial frame stranded
  every file the intact records described; one CI failure lost 130 that way
  over a 4-byte tail. A frame that is complete but fails to authenticate is
  alteration rather than an interrupted write, and is still refused.
- A journal missing *several* records restores nothing and says so. One
  unrecorded move is a crash between the move and its record and is
  recoverable; several means records were lost, and reversing only the
  reachable ones would strand the rest under a success exit. Both `sweep` and
  `stash`, on every route that looks for a journal.
- Two filenames macOS considers identical are caught at plan time, and the tool
  asks the filesystem whether it folds case instead of assuming.
- `sweep` can reach an iCloud Desktop, and `--allow-sync` reaches apply rather
  than only the scan.
- `sweep forget` no longer destroys the key `stash` relies on.
- A misspelled scan flag is refused. `sweep PATH --explainn` used to print an
  ordinary scan, so the reader believed they were seeing `--explain` output;
  `--jsonn` returned prose to whatever was going to parse it.
- `etude-read` proves its buffer erase without reading freed memory, which was
  a segfault on Linux.
- Every command checks its flags, from one table beside the dispatch rather
  than a list per command. `sweep forget --frobnicate` used to destroy a
  journal on a typo, and `undo` and `verify` ignored flags outright. Single
  dash flags were ignored everywhere. A flag given to the wrong command names
  the command it belongs to.
- `--only` and `--depth` refuse a value that is another flag, instead of
  taking it as a group name or a depth and reporting the confusing result.
- `unpack` refuses a leading flag rather than reading it as an archive name,
  which makes the exit-code contract uniform across the three tools.
- The journal directory moved from `~/.local/state/etudes`, a Linux
  convention on a macOS-only tool, to `~/Library/Application Support/etudes`,
  the location Apple's own documentation specifies. An existing journal is
  moved forward automatically the first time `sweep` or `stash` runs.
