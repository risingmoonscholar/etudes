# Contributing to Études

## Set up a test shell

Use macOS, the Xcode Command Line Tools, stable Rust with rustfmt and Clippy,
and Python 3.11 or later. Run the following from the repository root. It opens a shell
with a temporary home, a private state directory and a random journal key.
Run the checks below in that shell. Exit it when finished.

```sh
export PATH="$HOME/.cargo/bin:$PATH"
scratch=$(mktemp -d)
mkdir -p "$scratch/home" "$scratch/state"
env HOME="$scratch/home" ETUDE_STATE_DIR="$scratch/state" \
    ETUDE_JOURNAL_KEY="$(python3 -c 'import secrets; print(secrets.token_hex(32))')" \
    CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
    bash --noprofile --norc
rm -rf -- "$scratch"
```

## Before opening a pull request

Build the workspace, check formatting and lints, then run the tests. The test
wrapper also checks whether the suite left files in its temporary directory.

```sh
cargo build --workspace
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
bash scripts/check-temp-leak.sh -- cargo test --all
python3 scripts/check-test-keys.py
python3 scripts/check-tool-contracts.py
bash scripts/check-claims.sh
```

Tests never use the login keychain. A test that runs a tool starts it through
the shared helper in `crates/etude-cli-support/test-support/test_tool.rs`, which
gives the run a throwaway journal key, state folder and home folder.
`check-test-keys.py` fails when a test starts a tool any other way.

CI runs formatting, Clippy and the Rust tests on macOS and Linux. macOS is the
supported platform. Run the socket-denial check on an online Mac. It verifies
that the host can open a connection before it tests the sandbox.

```sh
bash scripts/no-network-test.sh
```

For a tool or harness change, run the fast stress tier on macOS. It exercises
everyday tool operations. The load tier covers scale and resource pressure.
The platform tier covers host features such as mounted disk images. Pull
requests run the fast tier unless every changed file is on the
[skip list](scripts/stress-ci-scope.sh). CI reports the reason for a skip.
Pushes, scheduled runs and manual runs select all three tiers. [CI workflow](.github/workflows/ci.yml)

```sh
python3 scripts/check-agent-demo.py --base origin/main
python3 scripts/check-stress-catalog.py
python3 scripts/check-stress-taste.py
python3 scripts/test_stress_rules.py
STRESS_TIER=fast bash scripts/check-temp-leak.sh -- bash scripts/stress-ratchet.sh
```

Run the planted bugs for the scenario you changed against release binaries.
The final argument selects scenarios by name. This example checks scenario
138. Omit the argument to run every planted bug. See the [testing guide](docs/testing.md)
and the [planted-bug guide](stress/mustfire/README.md) for details.

```sh
cargo build --release --workspace
BIN="$PWD/target/release" python3 stress/mustfire/run.py 138-
```

CI also plants faults in its checkout to test ZIP extraction, progress
reporting, journal keys, pack and stash garbage collection.

## Change requirements

- **Cite platform behaviour.** Give each specification section a sources list for its platform claims so a reviewer can check each one against the manual or standard. If only a secondary source is available, identify it and mark the claim unverified.
- **Build test corpora from documented behaviour or observed files.** A fixture based on the implementation's assumptions can repeat its mistake. For example, a DCF filename starts with four permitted characters followed by a number from 0001 through 9999. A fixture named `ABCD10000.JPG` cannot establish what a DCF camera produces. [DCF 2.0, §4.3.1](https://www.jeita.or.jp/cgi-bin/standard_e/pdf.cgi?jk_n=51&jk_pdf_file=CP-3461A_e.pdf#page=21)
- **Open a pull request for every change**, including a one-line documentation edit. Reviewers can then check exactly what will land. After resolving a rebase, rerun the checks on the resolved tree.
- **Exercise each changed tool in a new or updated stress scenario.** Run the actual binary against a disposable fixture and assert what the user would see or what happened to the files. Each scenario numbered 138 or higher needs a planted bug in [the case list](stress/mustfire/cases.json) that makes that scenario report a failed assertion.
- **Keep stress results comparable.** Give each scenario a contract, capability, tier and disposition in the [catalog](stress/catalog.json). Record its measured passing assertion floor in the [baseline](stress/baseline.json) and any expected unproven count in [the pins](stress/unproven.json). Preserve existing floors. If the fixture cannot reproduce the condition, report it as unproven.
- **Version a changed capability contract.** Bump the tool's declaration version, add its pin under `docs/contracts/vN/`, and update the current copy under `v1/`. Retain the previous declaration so callers can identify what changed. [Capability contracts](docs/contracts/README.md)
- **Add a changelog entry.** Describe the change from the user's point of view so readers can tell what the release changes for them. [Changelog](CHANGELOG.md)

For a new or changed stress case, answer these questions in the scenario
header or the pull request.

1. Which user operation and failure does this represent?
2. What proves the fixture and any intervention actually occurred?
3. Which exact result or filesystem state passes the case?
4. Which deliberately broken counterpart would it reject?
5. What bounds its time and resources?
6. Which existing contract does it replace, or which distinct gap does it fill?

## Issues and security reports

Write a bug report with the steps to reproduce the problem, what you expected,
what happened and the effect on the user. Keep design proposals and names of
agents, models and vendors out of public reports. The [issue checker](scripts/check-issues.py)
checks reports, comments and their edit history. Issues filed by the project's
agent end with this line.

> Filed by Night Watch, an agent running the Witness checks on this repo.

Report suspected vulnerabilities through GitHub's private vulnerability
reporting form. The [security policy](SECURITY.md) gives the reporting details.
