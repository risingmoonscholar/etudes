#!/usr/bin/env python3
"""Refuse to publish a Pages artifact newer or older than the latest stable releases.

The page states each tool's version, and its install commands name the
etudes-v<version> release, where <version> is crates/etudes-cli/Cargo.toml.
Every one of those must be the newest published stable release.

A version is five releases, published one at a time (RELEASING.md), and each
publish starts pages.yml. While the page is ahead of what is published, and
behind nothing, the release is in progress: this prints what it waits for,
writes deploy=false to $GITHUB_OUTPUT and exits 0, so that run deploys nothing.
The run for the last of the five finds everything published, writes
deploy=true and exits 0. A page behind a published release, a malformed page
or a failed lookup exits 1.
"""
import json
import os
from pathlib import Path
import re
import sys
import tomllib
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
RELEASES_API = "https://api.github.com/repos/risingmoonscholar/etudes/releases"
# The tools whose versions the page states. The etudes binary's release is
# checked as well: the install commands name etudes-v<version>, so check_page
# requires that release to be the newest published etudes one.
TOOLS = ("sweep", "stash", "unpack", "pack")
TAG = re.compile(r"^refs/tags/(?:(sweep|stash|unpack|pack|etudes)-v|v)(\d+)\.(\d+)\.(\d+)$")
# v0.5.1 is the last confirmed shared workspace release. Later releases use
# per-tool tags; a new generic tag must not silently advance a tool that was
# omitted from that release.
LEGACY_SHARED_TAG_CUTOFF = (0, 5, 1)
# The tools those shared releases held. pack did not exist then, so a shared
# tag never supplies a pack version.
LEGACY_SHARED_TOOLS = ("sweep", "stash", "unpack")
VERSION = re.compile(r"\d+\.\d+\.\d+")


class Pending(ValueError):
    """The page is ahead of the published releases and behind none of them."""


def published_versions(releases):
    """{tool: [(key, version), ...]} for the four tools and etudes."""
    versions = {tool: [] for tool in (*TOOLS, "etudes")}
    if not isinstance(releases, list):
        raise ValueError("GitHub releases response must be a list")
    for release in releases:
        if not isinstance(release, dict):
            continue
        # GitHub supplies both booleans on every Release object. Missing or
        # malformed values must not make an unclassified release publishable.
        if release.get("draft") is not False or release.get("prerelease") is not False:
            continue
        tag_name = release.get("tag_name")
        if not isinstance(tag_name, str):
            continue
        match = TAG.fullmatch(f"refs/tags/{tag_name}")
        if match:
            tool, *parts = match.groups()
            version = ".".join(parts)
            entry = (tuple(map(int, parts)), version)
            if tool is None and tuple(map(int, parts)) <= LEGACY_SHARED_TAG_CUTOFF:
                # Historical monorepo release tags apply to every workspace
                # tool only through the confirmed transition point.
                for release_tool in LEGACY_SHARED_TOOLS:
                    versions[release_tool].append(entry)
            elif tool in versions:
                versions[tool].append(entry)
    return versions


def latest_published_versions(releases):
    versions = published_versions(releases)
    missing = [tool for tool in TOOLS if not versions[tool]]
    if missing:
        raise ValueError("no stable published release found for: " + ", ".join(missing))
    return {tool: max(versions[tool])[1] for tool in TOOLS}


def fetch_published_releases():
    """Read every public release, excluding drafts and prereleases in the gate."""
    releases = []
    page = 1
    while True:
        request = urllib.request.Request(
            f"{RELEASES_API}?per_page=100&page={page}",
            headers={
                "Accept": "application/vnd.github+json",
                "User-Agent": "etudes-pages-release-gate",
                "X-GitHub-Api-Version": "2022-11-28",
            },
        )
        token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
        if token:
            request.add_header("Authorization", f"Bearer {token}")
        with urllib.request.urlopen(request, timeout=20) as response:
            batch = json.loads(response.read())
        if not isinstance(batch, list):
            raise ValueError("GitHub releases response must be a list")
        releases.extend(batch)
        if len(batch) < 100:
            return releases
        page += 1


def check_inline_copy(payload, html):
    match = re.search(
        r'<script type="application/json" id="transcripts-inline">(.*?)</script>',
        html, re.DOTALL,
    )
    if not match:
        raise ValueError("site/demo/index.html has no inline transcript copy")
    try:
        inline = json.loads(match.group(1))
    except json.JSONDecodeError as error:
        raise ValueError(f"inline transcript copy is invalid JSON: {error}") from error
    if inline != payload:
        raise ValueError("inline transcripts differ from site/transcripts.json")


def key(version):
    return tuple(map(int, version.split(".")))


def check_page(payload, releases, html=None, etudes_version=None):
    """The latest published versions, when the page matches them.

    Raises Pending when the page is ahead of the published releases and
    behind none: the rest of this version's releases are not published yet.
    Raises ValueError for anything else that does not match. ETUDES_VERSION,
    when given, is the etudes release the install commands name.
    """
    if not isinstance(payload, dict):
        raise ValueError("transcripts.json root must be an object")
    if html is not None:
        check_inline_copy(payload, html)
    versions = payload.get("versions")
    if not isinstance(versions, dict):
        raise ValueError("transcripts.json has no per-tool versions")
    collected = published_versions(releases)
    latest = {tool: max(found)[1] for tool, found in collected.items() if found}
    wanted = {tool: versions.get(tool) for tool in TOOLS}
    if etudes_version is not None:
        wanted["etudes"] = etudes_version
    mismatches, ahead_only = [], True
    for tool, want in wanted.items():
        have = latest.get(tool)
        if want == have:
            continue
        if have is None:
            mismatches.append(f"no stable published release found for: {tool} "
                              f"(page has {want!r})")
        else:
            mismatches.append(f"{tool}: page has {want!r}, latest stable release is {have}")
        if not (isinstance(want, str) and VERSION.fullmatch(want)
                and (have is None or key(want) > key(have))):
            ahead_only = False
    if payload.get("version") != latest.get("sweep"):
        mismatches.append(
            f"legacy page version is {payload.get('version')!r}, "
            f"latest stable sweep release is {latest.get('sweep')}"
        )
        if payload.get("version") != wanted["sweep"]:
            ahead_only = False
    if mismatches:
        error = Pending if ahead_only else ValueError
        raise error("page does not match the latest stable tool versions:\n  "
                    + "\n  ".join(mismatches))
    return {tool: latest[tool] for tool in wanted}


def etudes_version():
    manifest = tomllib.loads((ROOT / "crates/etudes-cli/Cargo.toml").read_text())
    return manifest["package"]["version"]


def set_output(deploy):
    path = os.environ.get("GITHUB_OUTPUT")
    if path:
        with open(path, "a") as output:
            output.write(f"deploy={'true' if deploy else 'false'}\n")


def main():
    try:
        payload = json.loads((ROOT / "site/transcripts.json").read_text())
        html = (ROOT / "site/demo/index.html").read_text()
        published = check_page(payload, fetch_published_releases(), html, etudes_version())
    except Pending as pending:
        print(f"WAIT Pages release gate: not deploying yet, the release is partly published. "
              f"This run deploys nothing; the run for the last release to be published "
              f"deploys. {pending}")
        set_output(False)
        return 0
    except (OSError, json.JSONDecodeError, ValueError, KeyError, tomllib.TOMLDecodeError) as error:
        print(f"FAIL Pages release gate: stable release lookup or validation failed: {error}",
              file=sys.stderr)
        set_output(False)
        return 1
    print("PASS Pages release gate: page matches latest stable release versions "
          + ", ".join(f"{tool} {version}" for tool, version in published.items()))
    set_output(True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
