# Releasing Études

0.6.0 is a release candidate. It has five artifacts. The four standalone tools
use `sweep-v0.6.0`, `stash-v0.6.0`, `unpack-v0.6.0` and `pack-v0.6.0`.
The combined binary and the Homebrew formula use `etudes-v0.6.0`.

## Prepare a candidate

Use a branch and pull request, including for documentation changes. The five
CLI manifests under `crates/{sweep,stash,unpack,pack,etudes}-cli/` carry
literal package versions. Update them together with the workspace version,
internal dependency versions, lockfile, README pins, Homebrew tag and
changelog. Keep the candidate notice until the tags are published.

Run the normal CI checks. Capture fresh demo transcripts with
`scripts/capture-demos.sh`. It writes `site/transcripts.json` and the copy in
`site/demo/index.html`. Verify the site and the release with Python 3.11 or newer.

```sh
python3 scripts/check-site.py
python3 -m unittest discover -s scripts -p 'test_check_release.py' -v
python3 scripts/check-release.py --candidate
```

The release check installs each binary into a temporary directory and checks
its version. It applies and undoes a sweep, stashes and restores files, and
extracts a ZIP made by macOS `/usr/bin/zip`. A second unpack must refuse the
existing destination. Pack must create an archive with the expected member
name and bytes. The installed `etudes` must undo that pack by ID, remove the
archive and leave the source intact. The tools use a temporary home, state
directory and journal key.

The ZIP fixture has Unix file-type bits. An archive written with Python
`ZipFile.writestr` without those bits has been refused because its typed
listing contained no recognized member row.

Keep the tested revision and logs. Complete the required independent review
before publishing.

## The changelog entry

A site entry lives in `site/changelog/<tool>-<version>.json`. It shows the same
commands run before and after a change, with their output and exit codes.
The page, entry image and film text draw from those runs. Write the label,
headline, lead, next-command note and film by hand.

The site build reads tag state and date from Git. An entry without its
`<tool>-v<version>` tag shows “Release candidate” with no date. Once the tag
exists, its source must match the after build. The comparison covers the
tool's crate, its path dependencies, the workspace manifest and lockfile,
and toolchain and Cargo configuration files. A mismatch fails the build.
An annotated tag supplies the release date from its tagger date. A lightweight
tag shows “Tagged” without a date and fails the release checks for a current pin.

1. In `site/changelog/<tool>-<version>.fixture`, specify the shell lines that
   make the test folder, the commands and the whole output lines the page shows. Use `site/changelog/stash-0.5.4.fixture` as an example.
2. While the release is in review, run it on the candidate, for example
   `scripts/release-runs.py sweep 0.6.0 --before sweep-v0.5.5 --after HEAD`.
   Write the label, headline, lead and next note in the JSON. Commit the entry
   and its logs in `site/changelog/logs/sweep-0.6.0/`.
3. After the annotated tags are created, the site shows the release date for
   each entry whose tool source matches its tag. If the source changed, run
   the fixture on the tagged source and commit the new entry and logs.

   ```sh
   scripts/release-runs.py sweep 0.6.0 --before sweep-v0.5.5 --after sweep-v0.6.0
   ```

4. A tool's first release has no build before it. Put `"intro": true` in its
   fixture, name only the `after` side under `show` and `result`, and run it
   with `--after` alone. The page shows one panel, headed “First release”.
   `site/changelog/pack-0.6.0.fixture` is an example.

   ```sh
   scripts/release-runs.py pack 0.6.0 --after HEAD
   ```

5. A command can use a value an earlier run printed, such as an ID that
   differs on every run. Give the earlier run a `capture` with a name and a
   regular expression with one group, and write `<name>` in the later
   command. `site/changelog/sweep-0.6.0.fixture` takes a plan ID this way.
6. A release of several tools has one entry for the release and one for each
   tool. The release entry is the combined binary's, such as
   `etudes-0.6.0`. Each tool's fixture says `"release": "etudes-0.6.0"`, and
   its entry is then shown under the release: on the home page, on the
   changelog page and on the release's own page. The release entry is the
   one What's new shows.
7. Render the release film. It shows the brand slate, the release entry's
   headline and runs with one caption each, then each tool's entry: its
   transition slate, headline and runs. Write the captions in the release
   entry's `film.captions`, one for each run and one for `next`. Every other
   word and line in the film comes from the entries.

   ```sh
   scripts/render-release-film etudes-0.6.0
   ```

   It writes `site/films/etudes-0.6.0.mp4` and a poster JPEG, which the
   entry's `film.mov` and `film.still` name. It needs `swiftc` and `ffmpeg`,
   runs locally only, and opens no window. Render it again after the entries
   change.

   The film has a sound track made by etudes-audio, which is private: set
   `ETUDES_AUDIO` to a folder holding its `kit` and `room` binaries, such as
   a checkout's `target/release`. Every sound marks a moment in the picture
   (a scene, a typed key, an output line, a finished run), timed from the
   same render, so picture and sound cannot drift. The patches are in
   `scripts/film-sound/`, the score in `scripts/release-film-sound.py`, and
   the MP4's comment names the etudes-audio commit that made the sound.
   Without etudes-audio, `SILENT=1` renders the picture alone.
8. Render the entry image for sharing.

   ```sh
   scripts/render-entry-image sweep-0.6.0 ~/Desktop/sweep-0.6.0-entry.jpg
   ```

The capture script isolates every run.

- The script refuses, before it builds anything, a sweep or stash ref that does
  not read `ETUDE_JOURNAL_KEY` (anything before 0.5.3). Those builds fetch
  their journal key from the login keychain with `/usr/bin/security`.
- Every command runs under `sandbox-exec` with a profile that denies running
  `/usr/bin/security` and denies writing anywhere outside the run's scratch
  folder. A `security` that only refuses is also first on `PATH`.
- Each run has a fake `HOME`, a throwaway `ETUDE_STATE_DIR` and a random
  `ETUDE_JOURNAL_KEY`.
- The builds use temporary worktrees, removed after. `--target-dir DIR` keeps
  the Cargo build between runs.

The logs replace the scratch folder's path with `<scratch>` and preserve the
rest of each command's output.
`scripts/check-site.py` fails on a log that still names a machine's folder.

After changing only the fixture's `show` lines or labels,
`scripts/release-runs.py sweep 0.6.0 --cuts-only` writes the entry again from
the committed logs without building.

`scripts/check-site.py` derives every entry again from its fixture and logs
and fails on any difference, so an output line or exit code edited by hand in
the JSON is caught. It also checks that an untagged after build is an ancestor
of `HEAD`. The image renderer runs locally on macOS with `swiftc`.

## Publish and verify

After the required review and publication authorization, check the release
commit. From that revision, create and push the five annotated tags.

```sh
for tool in sweep stash unpack pack etudes; do
  git tag -a "$tool-v0.6.0" -m "$tool 0.6.0" || exit 1
done
git push --atomic origin sweep-v0.6.0 stash-v0.6.0 unpack-v0.6.0 pack-v0.6.0 etudes-v0.6.0
```

Keep each published tag on its original commit.

If a release tag was pushed as a lightweight tag, recreate it as an annotated
tag on the same commit. For example, to repair the sweep tag:

```sh
release_commit=$(git rev-parse 'sweep-v0.6.0^{commit}')
git tag -d sweep-v0.6.0
git tag -a sweep-v0.6.0 "$release_commit" -m "sweep 0.6.0"
git push origin :refs/tags/sweep-v0.6.0
git push origin sweep-v0.6.0
```

`scripts/check-site.py` and `scripts/check-release.py --published` both fail on
a lightweight tag for the version being released, and print these steps.

Verify the exact advertised pins from the public remote.

```sh
python3 scripts/check-release.py --published
```

This first requires all advertised tags to exist remotely. It then installs
from those tags using the committed lockfiles and runs the same smoke tests.
A missing or lightweight tag, install failure, wrong binary version or wrong
filesystem result fails the check. The faster `--published --tags-only` mode
checks that the tags exist and are annotated. Retain the published check
output with the release evidence. Update the candidate wording and release
date and publish the release notes after verifying the tags.

## Homebrew formula

The formula in `packaging/homebrew/etudes.rb` builds `crates/etudes-cli`.
It installs `etudes` and four symlinks named `sweep`, `stash`, `unpack` and
`pack`. After tagging, replace its all-zero `revision:` with the full commit
SHA from this command.

```sh
git rev-parse 'etudes-v0.6.0^{commit}'
```

Use the pinned formula in the tap. Run `brew audit --new --formula` on the tap
formula, install it, and run `brew test etudes` before publishing the tap
update. The formula test checks the combined binary, all four symlinks and
all four tool subcommands.
