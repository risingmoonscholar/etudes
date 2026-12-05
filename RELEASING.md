# Releasing Études

0.6.0 is a release candidate. It has five artifacts. The four standalone tools
use `sweep-v0.6.0`, `stash-v0.6.0`, `unpack-v0.6.0` and `pack-v0.6.0`.
The combined binary and the Homebrew formula use `etudes-v0.6.0`.

A release goes in this order. Each part is a numbered checklist below; do not
start a part until the one before it is done.

1. [Before any tag is pushed](#before-any-tag-is-pushed): the one-time setup
   and a dry run.
2. [Prepare a candidate](#prepare-a-candidate).
3. [Freeze, record, then tag](#freeze-record-then-tag).
4. [Push the tags](#push-the-tags).
5. [Publish the drafts](#publish-the-drafts): etudes, then the tap, then the
   four tools.
6. [Verify](#verify).

## Before any tag is pushed

A tag push signs and attests a build, so everything that guards it must exist
first. Do all six, in order, before the first `*-v*` tag of a release is
pushed. Steps 1 to 5 are settings only the repository owner can change; no
workflow can do them.

1. **The `release` environment.** Under Settings → Environments, create
   `release`. Add yourself as a required reviewer: GitHub's
   [Deployments and environments](https://docs.github.com/en/actions/reference/workflows-and-actions/deployments-and-environments#required-reviewers)
   says required reviewers "approve workflow jobs that reference the
   environment", so every signing run and every draft run waits for you.
   Under deployment branches and tags, choose selected branches and tags and
   allow the branch `main` (for dry runs) and the tag pattern `etudes-v*`
   (for releases). Nothing else can then reach the signing secrets.
2. **The six secrets**, as environment secrets of `release`. They are listed
   in [Secrets](#secrets), with how to export each one.
3. **A tag ruleset.** Under Settings → Rules → Rulesets, add a tag ruleset for
   `*-v*` that restricts creation, update and deletion to you. A tag push is
   what signs a build, so no one else may push or move a release tag.
4. **Branch protection on `main`.** Require a pull request with review, and
   require these status checks from `.github/workflows/ci.yml`:
   `fmt, clippy, test, no-network (macos)`,
   `fmt, clippy, test (linux x86_64)`, `fmt, clippy, test (linux aarch64)`
   and `dependency policy (cargo deny)`. The two Linux jobs must be required
   checks: Linux is a supported platform, and those jobs are the per-push
   evidence for it. This is a setting, so you have to add them; `ci.yml`
   cannot. `release.yml` releases only a commit that is already on `main`.
5. **The tap repository**, `risingmoonscholar/homebrew-etudes`, public, with
   an empty `Formula` folder. See [Homebrew formula](#homebrew-formula).
6. **A dry run.** From the Actions tab, run the `release` workflow on `main`
   with `publish` left unticked, or:

   ```sh
   gh workflow run release.yml --ref main
   ```

   Approve it when the `release` environment asks. It must pass, and its
   sign and notarize job must sign and notarize: with every secret set, it
   does not skip them. It attests nothing and creates no release.

## Prepare a candidate

Use a branch and pull request, including for documentation changes. The five
CLI manifests under `crates/{sweep,stash,unpack,pack,etudes}-cli/` carry
literal package versions. Update them together with the workspace version,
internal dependency versions, lockfile, README pins and changelog. Keep the
candidate notice until the tags are published. In `README.md`, text that is
true only for a candidate sits between `<!-- release-candidate -->` and
`<!-- /release-candidate -->` lines; `scripts/package-release.sh` leaves it
out of the README in the release tarballs, and refuses a copy that still says
"candidate".

1. Run the normal CI checks.
2. Capture fresh demo transcripts with `scripts/capture-demos.sh`. It writes
   `site/transcripts.json` and the copy in `site/demo/index.html`.
3. Write each tool's changelog entry ([The changelog entry](#the-changelog-entry)).
4. Verify the site and the release with Python 3.11 or newer:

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

## Freeze, record, then tag

Why this order: `pages.yml` builds the site at the tag commit, and
`scripts/build-site.py` refuses a changelog entry whose tag names a commit
with different tool source from the commit its after build ran at. "Tool
source" is the tool's crate, every crate it depends on by path, the workspace
manifest and lockfile, and the toolchain and Cargo configuration files
(`same_tool_source` in `build-site.py`). A run made before the last code
change therefore fails the site build, and it fails after the release is
public, when the only fix is to move a published tag. So the runs are made
last, on the source that ships, and the tag goes on that commit.

1. **Freeze the source.** Merge every code change for the release. From here
   until the tags are pushed, only the changelog commit in step 4 lands.
2. **Run the changelog runs again, all five**, at the frozen commit, the
   head of `main`:

   ```sh
   scripts/release-runs.py sweep 0.6.0 --before sweep-v0.5.5 --after HEAD
   scripts/release-runs.py stash 0.6.0 --before stash-v0.5.5 --after HEAD
   scripts/release-runs.py unpack 0.6.0 --before unpack-v0.5.5 --after HEAD
   scripts/release-runs.py pack 0.6.0 --after HEAD
   scripts/release-runs.py etudes 0.6.0 --after HEAD
   ```

3. **Render the film again**, because its words and lines come from those
   entries: `scripts/render-release-film etudes-0.6.0` (step 7 of
   [The changelog entry](#the-changelog-entry)).
4. **Commit** the entries, logs, film and poster on a branch from that
   commit, and merge the pull request into `main`. It changes no tool source,
   so the runs, made at its parent, still match.
5. **Check the commit you will tag**, the head of `main` after that merge:

   ```sh
   git fetch origin && git checkout --detach origin/main
   python3 scripts/check-release-runs.py
   python3 scripts/check-site.py
   python3 scripts/check-release.py --candidate
   ```

   `scripts/check-release-runs.py` reads every 0.6.0 run record and runs
   `build-site.py`'s own `same_tool_source` between its after build and
   `HEAD`. It fails, and prints the command to run again, for any record
   whose source differs. `release.yml` runs it again on the tagged commit
   and refuses to release if it fails.
6. **Tag that commit**, in [Push the tags](#push-the-tags).

## Push the tags

GitHub creates no push event for a push of more than three tags: "Events will
not be created for tags when more than three tags are pushed at once"
([Events that trigger workflows, `push`](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#push)).
Pushing all five tags together starts nothing. `release.yml` runs on an
`etudes-v*` tag only, so push the four tool tags first, which starts nothing,
and then `etudes-v0.6.0` alone, which starts the release.

1. Create the five annotated tags on the commit checked above:

   ```sh
   for tool in sweep stash unpack pack etudes; do
     git tag -a "$tool-v0.6.0" -m "$tool 0.6.0" || exit 1
   done
   ```

2. Push the four tool tags, then the etudes tag on its own:

   ```sh
   git push origin sweep-v0.6.0 stash-v0.6.0 unpack-v0.6.0 pack-v0.6.0
   git push origin etudes-v0.6.0
   ```

3. Approve the run when the `release` environment asks.

If `etudes-v0.6.0` arrives first, the run waits up to ten minutes for the four
tool tags. If no run starts, run the workflow by hand on the tag with
`publish` ticked. It does everything a tag push does, and the `release`
environment asks for approval in the same way:

```sh
gh workflow run release.yml --ref etudes-v0.6.0 -f publish=true
```

In the Actions tab, that is "Run workflow" with "Use workflow from" set to the
tag `etudes-v0.6.0`. A run with `publish` on a branch is refused.

Keep each published tag on its original commit. If a release tag was pushed as
a lightweight tag, recreate it as an annotated tag on the same commit. For
example, to repair the sweep tag:

```sh
release_commit=$(git rev-parse 'sweep-v0.6.0^{commit}')
git tag -d sweep-v0.6.0
git tag -a sweep-v0.6.0 "$release_commit" -m "sweep 0.6.0"
git push origin :refs/tags/sweep-v0.6.0
git push origin sweep-v0.6.0
```

`scripts/check-site.py`, `scripts/check-release.py --published` and
`release.yml` all fail on a lightweight tag for the version being released.

## Publish the drafts

The workflow leaves five drafts. Read them, then publish them with your own
`gh` login, in this order. The site's install commands name the etudes
release's assets and the tap, so those go first, and the site goes live last.

1. **etudes.**

   ```sh
   gh release edit etudes-v0.6.0 --draft=false --latest
   ```

   `--latest` keeps GitHub's Latest label on the release that carries the
   binaries. The install script does not rely on it: it lists the releases
   and installs the highest published `etudes-v*` one.
2. **The Homebrew tap.** Write the formula from the published checksums, check
   it and push it, as [Homebrew formula](#homebrew-formula) shows.
3. **The four tools.**

   ```sh
   for tool in sweep stash unpack pack; do
     gh release edit "$tool-v0.6.0" --draft=false --latest=false
   done
   ```

Each publish starts `pages.yml`, which runs on `release: released`.
`scripts/check-pages-release.py` deploys only when the page's tool versions
are the newest published tool releases and the `etudes-v<version>` release
its install commands name is published. While the page is still ahead of what
is published, the run deploys nothing and says what it is waiting for. So the
first four runs wait, and the run for the last publish deploys the site, once.
A page behind a published release fails the run.

## Verify

1. The `pages` run for the last publish deployed, and the site shows 0.6.0.
2. Check the advertised pins from the public remote:

   ```sh
   python3 scripts/check-release.py --published
   ```

   This first requires all advertised tags to exist remotely. It then installs
   from those tags using the committed lockfiles and runs the same smoke
   tests. A missing or lightweight tag, install failure, wrong binary version
   or wrong filesystem result fails the check. The faster
   `--published --tags-only` mode checks that the tags exist and are
   annotated. Retain the published check output with the release evidence.
3. Check a download from the published release:

   ```sh
   curl -fsSL https://risingmoonscholar.github.io/etudes/install.sh | sh
   gh release download etudes-v0.6.0 -p 'etudes-0.6.0-aarch64-apple-darwin.tar.gz'
   gh attestation verify etudes-0.6.0-aarch64-apple-darwin.tar.gz --repo risingmoonscholar/etudes \
     --signer-workflow risingmoonscholar/etudes/.github/workflows/release.yml
   ```

4. Remove the candidate wording (the `<!-- release-candidate -->` blocks and
   the notice above) in a pull request.

## The changelog entry

A site entry lives in `site/changelog/<tool>-<version>.json`. It shows the same
commands run before and after a change, with their output and exit codes.
The page, entry image and film text draw from those runs. Write the label,
headline, lead, next-command note and film by hand.

The site build reads tag state and date from Git. An entry without its
`<tool>-v<version>` tag shows “Release candidate” with no date. Once the tag
exists, its source must match the after build: see
[Freeze, record, then tag](#freeze-record-then-tag). A mismatch fails the
build. An annotated tag supplies the release date from its tagger date. A
lightweight tag shows “Tagged” without a date and fails the release checks for
a current pin.

1. In `site/changelog/<tool>-<version>.fixture`, specify the shell lines that
   make the test folder, the commands and the whole output lines the page
   shows. Use `site/changelog/stash-0.5.4.fixture` as an example.
2. While the release is in review, run it on the candidate, for example
   `scripts/release-runs.py sweep 0.6.0 --before sweep-v0.5.5 --after HEAD`.
   Write the label, headline, lead and next note in the JSON. Commit the entry
   and its logs in `site/changelog/logs/sweep-0.6.0/`.
3. Before tagging, run it again on the frozen source, as
   [Freeze, record, then tag](#freeze-record-then-tag) says. The hand-written
   fields are kept.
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

## The release workflow

`.github/workflows/release.yml` runs when an `etudes-v*` tag is pushed, or by
hand. Run by hand on a branch (`workflow_dispatch`, `publish` unticked), it is
a dry run: it builds, tests, signs and checks, but attests nothing and creates
no release. Run by hand on an `etudes-v*` tag with `publish` ticked, it does
what the tag push does.

1. **version and tags.** The five crate versions must match. When publishing,
   the run must be on the `etudes-v<version>` tag; the four tool tags must
   exist (on a tag push it waits up to ten minutes for them), every tag must be
   annotated and name the tagged commit, that commit must be an ancestor of
   `origin/main`, and `scripts/check-release-runs.py` must pass on it.
2. **test and build**, once per target, each on its own CPU:
   `aarch64-apple-darwin` on `macos-15`, `x86_64-apple-darwin` on
   `macos-15-intel`, `x86_64-unknown-linux-musl` on `ubuntu-24.04` and
   `aarch64-unknown-linux-musl` on `ubuntu-24.04-arm`. Each runs the suite CI
   runs: `scripts/linux-test-suite.sh --target <target> --second-fs` on Linux,
   the keychain-fenced suite on macOS. It then builds `etudes` with
   `--locked --release` and checks its version. The no-network witness
   (`scripts/check-tool-contracts.py --network-symbols`) judges the binary, after
   it refuses a small control program that opens a TCP connection. A Mach-O
   binary is judged by its imports (`nm -u`). A static musl binary is judged by
   the musl networking functions it defines, and must be static.
3. **sign and notarize**, in the `release` environment, the only job that sees
   the signing secrets, and within it each secret reaches only the step that
   uses it: import, sign or notarize. It imports the certificate into a
   temporary keychain, signs both macOS binaries with
   `codesign --options runtime --timestamp`, and checks
   `codesign --verify --strict`, the hardened runtime flag, the timestamp and
   the team ID. Both binaries go to the notary service in one ZIP
   (`xcrun notarytool submit --wait`). The status must be `Accepted`, and the
   notary log must hold no error. A ticket cannot be stapled to a bare
   executable: Apple's [Customizing the notarization workflow](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow#Staple-the-ticket-to-your-distribution)
   says "it's not currently possible to staple tickets to them". Gatekeeper
   looks the ticket up online, so the job checks that lookup too, with
   `codesign -R="notarized" --check-notarization` and
   `spctl --assess --type open --context context:primary-signature`, which must
   say `source=Notarized Developer ID`. These checks come from Apple's
   [Testing a Notarised Product](https://developer.apple.com/forums/thread/130560).
   `spctl --assess --type execute` is not used: it refuses every bare
   command-line tool with "the code is valid but does not seem to be an app".
   When publishing, a missing secret fails the job, so an unsigned macOS
   binary is never released. In a dry run without the secrets, signing is
   skipped and says so.
4. **checksums, witness, formula and attestations.** It checks that each
   tarball holds `etudes`, `LICENSE`, `NOTICE` and `README.md`, and runs the
   no-network witness again on the Linux binaries taken from their tarballs.
   It writes `etudes-<version>-SHA256SUMS` and the Homebrew formula. When
   publishing, `actions/attest-build-provenance` attests the four tarballs
   and `install.sh`.
5. **draft releases**, when publishing only. It creates five draft releases
   with `gh release create --draft --verify-tag`: `sweep-v0.6.0`,
   `stash-v0.6.0`, `unpack-v0.6.0` and `pack-v0.6.0` with notes and no
   assets, and `etudes-v0.6.0` with the four tarballs, SHA256SUMS and
   `install.sh`. The titles and first paragraphs come from
   `site/changelog/<tool>-<version>.json` through `scripts/release-notes.py`.
   A rerun replaces a draft's assets, and never changes a published release.

Every action is pinned to a full commit SHA. No job has a build cache, and
each asks for only the permissions it uses.

### Why the workflow makes drafts

`pages.yml` deploys the site on `release: released`. A release published
with the workflow's own `GITHUB_TOKEN` would not start it: GitHub says that
"events triggered by the `GITHUB_TOKEN` will not create a new workflow run"
([Triggering a workflow from a workflow](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/trigger-a-workflow#triggering-a-workflow-from-a-workflow)).
A person publishes the drafts, and those publish events start `pages.yml`.

## Secrets

Add these six as environment secrets of `release`, under Settings →
Environments. Repository secrets also work, but environment secrets reach only
the jobs that name `environment: release`, and only from the branches and tags
that environment allows.

| Secret | What it holds |
| --- | --- |
| `MACOS_CERTIFICATE_P12_BASE64` | The Developer ID Application certificate and its private key, exported as a `.p12` file, base64 encoded |
| `MACOS_CERTIFICATE_PASSWORD` | The password set when the `.p12` was exported |
| `APPLE_TEAM_ID` | The 10-character Apple Developer team ID; the signing identity must be `Developer ID Application: <name> (<team id>)` |
| `APP_STORE_CONNECT_API_KEY_P8_BASE64` | The App Store Connect API key's `.p8` file, base64 encoded |
| `APP_STORE_CONNECT_API_KEY_ID` | That key's ID |
| `APP_STORE_CONNECT_API_ISSUER_ID` | The issuer ID shown above the keys list |

The workflow makes a temporary keychain with a random password for each run
and deletes it at the end, so no keychain password secret is needed.

### Export the Developer ID certificate

On the Mac that holds the Developer ID Application certificate:

1. Open Keychain Access, choose the login keychain and the My Certificates
   category, and find `Developer ID Application: <name> (<team id>)`.
2. Select the certificate with its private key, and choose File → Export
   Items. Save it as a `.p12` file and set a strong password. That password
   is `MACOS_CERTIFICATE_PASSWORD`.
3. Encode it, add it as a secret, then delete the `.p12` file.

```sh
base64 -i DeveloperID.p12 | gh secret set MACOS_CERTIFICATE_P12_BASE64 --env release
gh secret set MACOS_CERTIFICATE_PASSWORD --env release
gh secret set APPLE_TEAM_ID --env release
rm DeveloperID.p12
```

### Create the App Store Connect API key

1. In App Store Connect, open Users and Access → Integrations → App Store
   Connect API, and create a Team key with the Developer role. A Team key
   needs the issuer ID; `notarytool --help` says the issuer is "Required for
   Team API Keys".
2. Download the `.p8` file. It can be downloaded only once. Note the key ID
   and the issuer ID.
3. Add them as secrets, then delete the `.p8` file.

```sh
base64 -i AuthKey_XXXXXXXXXX.p8 | gh secret set APP_STORE_CONNECT_API_KEY_P8_BASE64 --env release
gh secret set APP_STORE_CONNECT_API_KEY_ID --env release
gh secret set APP_STORE_CONNECT_API_ISSUER_ID --env release
rm AuthKey_XXXXXXXXXX.p8
```

## Homebrew formula

The tap is a separate repository, `risingmoonscholar/homebrew-etudes`, with
the formula at `Formula/etudes.rb`. Homebrew's
[How to Create and Maintain a Tap](https://docs.brew.sh/How-to-Create-and-Maintain-a-Tap)
names the repository with the `homebrew-` prefix and installs from it with
`brew install risingmoonscholar/etudes/etudes`. Create it once, public, with
an empty `Formula` folder.

`scripts/homebrew-formula.py` writes the formula from a release's SHA256SUMS.
It names the prebuilt tarball and SHA-256 for each machine in `on_macos`,
`on_linux`, `on_arm` and `on_intel` blocks
([Formula Cookbook](https://docs.brew.sh/Formula-Cookbook#handling-different-system-configurations)).
It installs `etudes` with `sweep`, `stash`, `unpack` and `pack` symlinks to
it. Its test runs every name with `--version`, packs a folder and lists the
archive. The release workflow keeps the generated file as the
`homebrew-formula` artifact. The workflow does not push to the tap, so it needs
no token for another repository. After the etudes release is published, and
before the four tools are, write it again from the published checksums, check
it and commit it to the tap:

```sh
gh release download etudes-v0.6.0 -p 'etudes-0.6.0-SHA256SUMS'
python3 scripts/homebrew-formula.py 0.6.0 etudes-0.6.0-SHA256SUMS --out ../homebrew-etudes/Formula/etudes.rb
cd ../homebrew-etudes
brew style Formula/etudes.rb
brew audit --new --strict --formula risingmoonscholar/etudes/etudes
brew install risingmoonscholar/etudes/etudes && brew test etudes
git add Formula/etudes.rb && git commit -m "etudes 0.6.0" && git push
```

`brew audit --new` fetches the URLs, so run it after the etudes release is
published. Run `brew style` inside the tap: outside a tap's `Formula` folder
it applies Homebrew's own code rules, not the formula rules.
