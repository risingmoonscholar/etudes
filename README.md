# Études

Études has four command-line tools for files on macOS and Linux. Install one tool on its
own, or install `etudes` to run all four as subcommands.

- **sweep** shows how it would group files in a folder. Apply the plan to move
  them. [Sweep guide](docs/sweep.md)
- **stash** moves items into a hidden holding folder. `stash pop` brings them
  back. A batch given a `--ttl` can be permanently deleted after it expires,
  by `stash gc` or the next successful stash. [Stash guide](docs/stash.md)
- **unpack** lists an archive or extracts it into a new folder. It checks the
  extracted files before moving the folder into place. [Unpack guide](docs/unpack.md)
- **pack** writes a reproducible tar or gzip-compressed tar archive. It honors
  `.gitignore` and refuses files that look like secrets. Run `pack .` inside
  a folder to write its archive beside it. [Pack guide](docs/pack.md)

`etudes history` lists recorded operations from all four tools, newest first,
without file names. `etudes undo ID` reverses one operation. For pack and
unpack it removes the output if the recorded items are unchanged and nothing
has been added. [Undo and journals](docs/undo-and-journals.md)

## Install

<!-- release-candidate -->
**0.6.0 is a release candidate.** The commands below work once the
`etudes-v0.6.0` release is published. Until then, build it from a clone, as
the last part of this section shows. The newest published release is 0.5.5,
which has sweep, stash and unpack only: see
[Published releases](https://github.com/risingmoonscholar/etudes/releases).
<!-- /release-candidate -->

One binary, `etudes`, runs all four tools. With Homebrew, on macOS or Linux:

```sh
brew install risingmoonscholar/etudes/etudes
```

Or run the install script. It needs curl. It downloads the build for your
machine from the GitHub release and checks its SHA-256 against the release's
checksum file. If GitHub CLI 2.51 or later is installed and signed in, it also
verifies the build's attestation, and it says whether it did. It puts `etudes` in
`~/.local/bin` (set `ETUDES_INSTALL_DIR` to choose another folder), with
`sweep`, `stash`, `unpack` and `pack` linked to it as Homebrew does, and never
uses sudo.

```sh
curl -fsSL https://risingmoonscholar.github.io/etudes/install.sh | sh
```

There are builds for macOS on Apple silicon and Intel, signed with a
Developer ID and notarized by Apple, and for Linux on x86_64 and aarch64, as
static binaries. On Windows, use the Linux build inside WSL.

### Download and check a build by hand

Set `t` to `aarch64-apple-darwin`, `x86_64-apple-darwin`,
`x86_64-unknown-linux-musl` or `aarch64-unknown-linux-musl`. On Linux, use
`sha256sum` in place of `shasum -a 256`. Without curl, download the two files
from the [release page](https://github.com/risingmoonscholar/etudes/releases)
in a browser. The `gh` line, which needs GitHub CLI 2.51 or later, checks
that the tarball has a build-provenance attestation from this repository,
signed by its release workflow, `.github/workflows/release.yml`.

```sh
v=0.6.0 t=aarch64-apple-darwin
base=https://github.com/risingmoonscholar/etudes/releases/download/etudes-v$v
curl -fsSLO "$base/etudes-$v-$t.tar.gz"
curl -fsSLO "$base/etudes-$v-SHA256SUMS"
shasum -a 256 --check --ignore-missing "etudes-$v-SHA256SUMS"
gh attestation verify "etudes-$v-$t.tar.gz" --repo risingmoonscholar/etudes \
  --signer-workflow risingmoonscholar/etudes/.github/workflows/release.yml
tar -xzf "etudes-$v-$t.tar.gz"
mkdir -p ~/.local/bin && cp "etudes-$v-$t/etudes" ~/.local/bin/
```

`etudes --version` prints `etudes 0.6.0`.

To use the tools from an agent in Claude Code or Codex, add it with one command.

```sh
claude mcp add etudes -- etudes mcp
codex mcp add etudes -- etudes mcp
```

For another MCP client, register a local stdio server in its settings. The command is the installed `etudes` binary, and its one
argument is `mcp`. `command -v etudes` prints the binary's absolute path, for
a client with a different search path. `etudes --tool-schema` prints the tool
definitions the client receives. [Agent guide](docs/agents.md)

```sh
etudes mcp
```

### Standalone tools and building from source

Each tool also builds on its own with Rust and Cargo.
[Install Rust](https://rustup.rs). The last line builds the combined
`etudes` binary from source.

```sh
cargo install --locked --git https://github.com/risingmoonscholar/etudes --tag sweep-v0.6.0 sweep-cli
cargo install --locked --git https://github.com/risingmoonscholar/etudes --tag stash-v0.6.0 stash-cli
cargo install --locked --git https://github.com/risingmoonscholar/etudes --tag unpack-v0.6.0 unpack-cli
cargo install --locked --git https://github.com/risingmoonscholar/etudes --tag pack-v0.6.0 pack-cli
cargo install --locked --git https://github.com/risingmoonscholar/etudes --tag etudes-v0.6.0 etudes-cli
```

<!-- release-candidate -->
Until the tags are published, run this from the root of a clone of the
candidate. For a standalone tool, use `crates/sweep-cli`, `crates/stash-cli`,
`crates/unpack-cli` or `crates/pack-cli`.

```sh
cargo install --locked --path crates/etudes-cli
```
<!-- /release-candidate -->

## First use

Try these commands from a directory containing a sample folder named `notes`.
Give it a few ordinary text files. In the last command, replace `ID` with the
operation ID printed by pack.

```sh
etudes sweep notes                 # preview groups
etudes stash notes                 # hold the items
etudes stash pop notes             # bring them back
etudes pack notes                   # write notes.tar.gz
etudes unpack notes.tar.gz --list   # list the archive members
etudes history                      # find the pack operation
etudes undo ID                      # remove that archive
```

## Use from an agent

Use `--json` for structured results. Run `<tool> contract --json` for the
capabilities of sweep, stash, unpack or pack. Start `etudes mcp` for the MCP
server over standard input and output. [Agent guide](docs/agents.md)

## Applying a plan you have seen

`sweep apply ~/Desktop --yes` scans the folder again and moves what it finds
then. It does not apply the plan you saw. To move only a plan you have seen,
see [Applying an observed plan](docs/plan-binding.md).

To see all the commands and options of a tool, run `sweep help`, `stash help`,
`unpack help` or `pack help`. Homebrew and the install script link those
names to `etudes`; `etudes sweep help` and the others work everywhere.

## Documentation

**Default sweep behavior.** Sweep decides from
filesystem and Finder organization metadata only; it never reads file contents
to decide. When it moves a file it reads the first and last 4 KiB, so undo can
tell if that file changed. (On Linux, it decides from filesystem metadata only.)
With `--plan --intent TEXT`, the built-in proposer
can also read the first 4 KiB of eligible text files to choose a folder.
`--proposer none` disables it. The combined binary also exposes it as
`etudes proposer`. [Sweep guide](docs/sweep.md)

- **Existing folders.** The profile for `sweep --scheme existing` maps
  extensions to folder names. [Profile format](docs/sweep.md#use-folders-you-already-have)
- **Journal key.** On macOS the tools use the login keychain; on Linux they
  store a random 256-bit key in `journal.key` (mode `0600`, readable only by
  you) inside `$XDG_STATE_HOME/etudes` (default `~/.local/state/etudes`).
  Supply `ETUDE_JOURNAL_KEY` on either platform to keep the key outside the
  state folder.
  [Key setup](docs/undo-and-journals.md#encrypted-undo-without-a-login-keychain)
- **Unpack size limit.** Unpack can exceed its limit between checks. The
  measured overshoot on the documented fixture reached 16,777,215 bytes.
  [Measurement and limits](docs/unpack.md#an-audited-transaction)

[Documentation site](https://risingmoonscholar.github.io/etudes/) ·
[Security](SECURITY.md) · [JSON and exit codes](docs/json-and-exit-codes.md) ·
[Testing](docs/testing.md)

## License

[Apache-2.0](LICENSE)
