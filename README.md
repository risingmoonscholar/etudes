<h1 align="center">Études</h1>

Études is a set of four command-line tools for files on macOS. You install
and use each tool separately, or all of them as one `etudes` binary.

- **sweep** sorts the files in a folder into groups. It shows you a plan
  first and moves nothing until you apply the plan.
  Sweep decides from filesystem and Finder organization metadata only; it never
  reads file contents to decide. When it moves a file it reads the first and
  last 4 KiB, so undo can tell if that file changed. There is one exception,
  and only when you ask for it: with `--plan --intent TEXT`, a built-in proposer
  reads at most the first 4 KiB of text files the plan may already move, on
  this machine, to place them by what you asked for. `--proposer none` turns it
  off. See [sweep](docs/sweep.md).
- **stash** moves files into a hidden holding folder and does not delete them.
  `stash pop` moves them back. The one exception is a stash you made with
  `--ttl`: once that time has passed, `stash gc` or your next stash deletes
  what it holds. See [stash](docs/stash.md).
- **unpack** extracts an archive into one new folder. If the extraction
  fails, it puts no files in place. See [unpack](docs/unpack.md).
- **pack** packs a folder into one archive that is the same, byte for byte,
  each time. It leaves out what `.gitignore` excludes and refuses to pack a
  file that looks like a secret. `pack .` from inside a folder writes the
  archive beside the folder.

`etudes history` lists what the four tools did, newest first, without a file
name. `etudes undo` reverses one operation: it moves a sweep or a stash back,
and it removes a folder that unpack extracted or an archive that pack made,
but only while every file in it is unchanged and nothing has been added. See
[undo and journals](docs/undo-and-journals.md).

## Install

You need Rust and Cargo. Get them from <https://rustup.rs>.

**Caution: 0.5.5 is a release candidate, not a published release.** The
commands below use the 0.5.5 tags. They will work only when the project
publishes those tags. For the published versions, see
[Releases](https://github.com/risingmoonscholar/etudes/releases).

```sh
cargo install --locked --git https://github.com/risingmoonscholar/etudes --tag sweep-v0.5.5 sweep-cli
cargo install --locked --git https://github.com/risingmoonscholar/etudes --tag stash-v0.5.5 stash-cli
cargo install --locked --git https://github.com/risingmoonscholar/etudes --tag unpack-v0.5.5 unpack-cli
```

The `--tag` flag pins each tool to a tagged version. Without `--tag`, you get
the current state of `main`.

To install this candidate from a clone of this repository, run
`cargo install --path crates/sweep-cli --locked`. For the other tools, use
`crates/stash-cli` or `crates/unpack-cli`.

Cargo puts the tools in `~/.cargo/bin`. To make sure that the tools are
installed, run `sweep --version`. It prints `sweep 0.5.5`.

## First use

```sh
sweep ~/Desktop                 # show the plan; nothing moves
stash ~/Desktop                 # move the folder's contents into a hidden holding folder
stash pop ~/Desktop             # move them back
unpack a.zip --list             # show what is inside; extract nothing
```

To see all the commands and options of a tool, run `sweep help`, `stash help`
or `unpack help`.

## Documentation

- [Documentation site](https://risingmoonscholar.github.io/etudes/): how to
  install, the docs for each tool, and recorded runs.
- [SECURITY.md](SECURITY.md): the security properties of the tools, and the
  properties that the tools do not have.
- [JSON and exit codes](docs/json-and-exit-codes.md),
  [undo and journals](docs/undo-and-journals.md) and
  [testing](docs/testing.md).

The help and some messages of the tools point to this README. These are the
pages that they mean:

- [The profile format for `sweep --scheme existing`](docs/sweep.md#use-folders-you-already-have).
- [The `ETUDE_JOURNAL_KEY` setup for undo without a login keychain](docs/undo-and-journals.md#encrypted-undo-without-a-login-keychain).
- [The size limit of `unpack`](docs/unpack.md#an-audited-transaction). The
  limit is soft. The largest measured amount above it was 16,777,215 bytes.

## License

Apache-2.0. See [LICENSE](LICENSE).
