#!/usr/bin/env python3
"""Print the GitHub Release title and notes for one tool's release.

    scripts/release-notes.py TOOL VERSION --title
    scripts/release-notes.py TOOL VERSION > notes.md

TOOL is etudes, sweep, stash, unpack or pack. The words come from the
changelog entry site/changelog/TOOL-VERSION.json: its headline is the title,
as in "sweep v0.5.5 — continues the sorting you already started", and its
lead opens the notes. The rest says how to install that release. The etudes
release carries the binaries; the four tools are installed from their tags
with Cargo, or used as `etudes TOOL`. .github/workflows/release.yml runs this.
Standard library only.
"""
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
REPO = "risingmoonscholar/etudes"
SITE = "https://risingmoonscholar.github.io/etudes"
TOOLS = ("etudes", "sweep", "stash", "unpack", "pack")
TARGETS = ("aarch64-apple-darwin", "x86_64-apple-darwin",
           "x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl")


def entry(tool, version):
    return json.loads((ROOT / f"site/changelog/{tool}-{version}.json").read_text(encoding="utf-8"))


def title(tool, version):
    headline = entry(tool, version)["headline"]
    # "sweep can now ..." reads "sweep v0.6.0 — can now ...", as earlier releases do.
    headline = headline.removeprefix(f"{tool} ")
    return f"{tool} v{version} — {headline[0].lower() + headline[1:]}"


def markdown(parts):
    return "".join(f"`{p['code']}`" if "code" in p else p["text"] for p in parts)


def notes(tool, version):
    data = entry(tool, version)
    lines = [markdown(data["lead"]), "",
             f"The runs behind this, before and after: {SITE}/changelog/{tool}-{version}/", ""]
    if tool == "etudes":
        lines += [
            "## Install", "",
            "```sh",
            "brew install risingmoonscholar/etudes/etudes",
            "```", "",
            "or",
            "",
            "```sh",
            f"curl -fsSL {SITE}/install.sh | sh",
            "```", "",
            "Builds: macOS on Apple silicon and Intel (signed with a Developer ID and "
            "notarized by Apple), Linux on x86_64 and aarch64 (static, musl). On Windows, "
            "use the Linux build inside WSL.", "",
            "## Check a download by hand", "",
            "The `gh` line checks that the tarball has a build-provenance attestation from "
            f"{REPO}, signed by its release workflow, `.github/workflows/release.yml`.", "",
            "```sh",
            f"curl -fsSLO https://github.com/{REPO}/releases/download/etudes-v{version}/"
            f"etudes-{version}-aarch64-apple-darwin.tar.gz",
            f"curl -fsSLO https://github.com/{REPO}/releases/download/etudes-v{version}/"
            f"etudes-{version}-SHA256SUMS",
            f"shasum -a 256 --check --ignore-missing etudes-{version}-SHA256SUMS",
            f"gh attestation verify etudes-{version}-aarch64-apple-darwin.tar.gz --repo {REPO} \\",
            f"  --signer-workflow {REPO}/.github/workflows/release.yml",
            "```", "",
            "Assets: " + ", ".join(f"`etudes-{version}-{t}.tar.gz`" for t in TARGETS)
            + f" and `etudes-{version}-SHA256SUMS`.",
        ]
    else:
        lines += [
            "## Install", "",
            f"`{tool}` is in the `etudes` binary as `etudes {tool}`; see the "
            f"[etudes v{version} release](https://github.com/{REPO}/releases/tag/etudes-v{version}). "
            "To build it on its own with Cargo:", "",
            "```sh",
            f"cargo install --locked --git https://github.com/{REPO} --tag {tool}-v{version} {tool}-cli",
            "```",
        ]
    return "\n".join(lines) + "\n"


def main(argv):
    if len(argv) not in (3, 4) or argv[1] not in TOOLS or not re.fullmatch(r"\d+\.\d+\.\d+", argv[2]) \
            or (len(argv) == 4 and argv[3] != "--title"):
        print(__doc__.split("\n\n")[1], file=sys.stderr)
        return 2
    try:
        text = title(argv[1], argv[2]) + "\n" if len(argv) == 4 else notes(argv[1], argv[2])
    except (OSError, KeyError, ValueError) as error:
        print(f"release-notes: {error}", file=sys.stderr)
        return 1
    sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
