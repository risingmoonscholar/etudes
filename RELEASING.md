# Releasing Études

0.6.0 is a release candidate. It has five artifacts. The four standalone tools
use `sweep-v0.6.0`, `stash-v0.6.0`, `unpack-v0.6.0` and `pack-v0.6.0`.
The combined binary and the Homebrew formula use `etudes-v0.6.0`.

## Prepare a candidate

Use a branch and pull request, including for documentation changes. The five
CLI manifests under `crates/{sweep,stash,unpack,pack,etudes}-cli/` carry
literal package versions. Update them together with the workspace version,
internal dependency versions, lockfile, README pins and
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

The `etudes-v0.6.0` tag starts `.github/workflows/release.yml`, described in
[The release workflow](#the-release-workflow). It makes five draft releases.
Publish them as described in [Publish the drafts](#publish-the-drafts).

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

## The release workflow

`.github/workflows/release.yml` runs when an `etudes-v*` tag is pushed. Run by
hand from the Actions tab (`workflow_dispatch`), it is a dry run: it builds,
tests, signs and checks, but attests nothing and creates no release.

1. **version and tags.** The five crate versions must match. On a tag push,
   all five tags must exist, be annotated and name the pushed commit.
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
   the signing secrets. It imports the certificate into a temporary keychain,
   signs both macOS binaries with `codesign --options runtime --timestamp`,
   and checks `codesign --verify --strict`, the hardened runtime flag, the
   timestamp and the team ID. Both binaries go to the notary service in one ZIP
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
   On a tag push, a missing secret fails the job, so an unsigned macOS binary
   is never released. In a dry run without the secrets, signing is skipped
   and says so.
4. **checksums, witness, formula and attestations.** It checks that each
   tarball holds `etudes`, `LICENSE`, `NOTICE` and `README.md`, and runs the
   no-network witness again on the Linux binaries taken from their tarballs.
   It writes `etudes-<version>-SHA256SUMS` and the Homebrew formula. On a tag
   push, `actions/attest-build-provenance` attests the four tarballs and
   `install.sh`.
5. **draft releases**, on a tag push only. It creates five draft releases with
   `gh release create --draft --verify-tag`: `sweep-v0.6.0`, `stash-v0.6.0`,
   `unpack-v0.6.0` and `pack-v0.6.0` with notes and no assets, and
   `etudes-v0.6.0` with the four tarballs, SHA256SUMS and `install.sh`. The
   titles and first paragraphs come from `site/changelog/<tool>-<version>.json`
   through `scripts/release-notes.py`. A rerun replaces a draft's assets, and
   never changes a published release.

Every action is pinned to a full commit SHA. No job has a build cache, and
each asks for only the permissions it uses.

### Why the workflow makes drafts

`pages.yml` deploys the site on `release: published`. A release published
with the workflow's own `GITHUB_TOKEN` would not start it: GitHub says that
"events triggered by the `GITHUB_TOKEN` will not create a new workflow run"
([Triggering a workflow from a workflow](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/trigger-a-workflow#triggering-a-workflow-from-a-workflow)).
A person publishes the drafts, and that publish event starts `pages.yml`.

### Publish the drafts

Read the five drafts, then publish them with your own `gh` login. Publish the
four tools first and `etudes` last.

```sh
for tool in sweep stash unpack pack; do
  gh release edit "$tool-v0.6.0" --draft=false --latest=false
done
gh release edit etudes-v0.6.0 --draft=false --latest
```

`--latest` matters. The install script installs the release GitHub marks
latest, and refuses one that is not an `etudes-v*` release.
`scripts/check-pages-release.py` refuses to deploy until all four tools have a
published release at the page's versions. A deploy started before the last
tool release is published can fail there; the deploy started by the last
publish passes.

Then run `python3 scripts/check-release.py --published`, and check a download
from the published release:

```sh
curl -fsSL https://risingmoonscholar.github.io/etudes/install.sh | sh
gh attestation verify etudes-0.6.0-aarch64-apple-darwin.tar.gz --repo risingmoonscholar/etudes
```

## Secrets and one-time setup

Create a GitHub environment named `release`, under Settings → Environments.
Add the six secrets below as environment secrets there. Repository secrets
also work, but environment secrets reach only the jobs that name
`environment: release`. Add yourself as a required reviewer, so that each
signing run and each draft run waits for your approval.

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

Then run the workflow once by hand from the Actions tab. It signs and
notarizes without making a release.

### Protect the tags and main

Branch protection on `main` keeps release commits reviewed. A tag ruleset for
`*-v*` (Settings → Rules → Rulesets) that restricts creation, update and
deletion to you keeps a release tag from being pushed or moved by anyone
else, which matters because a tag push is what signs a build.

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
no token for another repository. After publishing, write it again from the
published checksums, check it and commit it to the tap:

```sh
gh release download etudes-v0.6.0 -p 'etudes-0.6.0-SHA256SUMS'
python3 scripts/homebrew-formula.py 0.6.0 etudes-0.6.0-SHA256SUMS --out ../homebrew-etudes/Formula/etudes.rb
cd ../homebrew-etudes
brew style Formula/etudes.rb
brew audit --new --strict --formula risingmoonscholar/etudes/etudes
brew install risingmoonscholar/etudes/etudes && brew test etudes
git add Formula/etudes.rb && git commit -m "etudes 0.6.0" && git push
```

`brew audit --new` fetches the URLs, so run it after the release is published.
