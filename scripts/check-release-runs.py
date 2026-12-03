#!/usr/bin/env python3
"""Refuse to tag a commit whose changelog runs were made from other source.

    scripts/check-release-runs.py [REV]

REV defaults to HEAD: the commit about to be tagged. For each of the five
tools, it reads the version from crates/<tool>-cli/Cargo.toml at REV and the
run record scripts/release-runs.py wrote for it,
site/changelog/logs/<tool>-<version>/record.json. The record's after build
must be REV, or a commit with the same tool source as REV.

"Same tool source" is scripts/build-site.py's own same_tool_source(), called
here, not copied: the tool's crate and every crate it depends on by path, the
workspace manifest and lockfile, and the toolchain and Cargo configuration
files. pages.yml builds the site at the tag commit, and build-site.py refuses
an entry whose tag's source differs from its after build. This runs the same
comparison before the tag exists, so a release cannot be tagged on a commit
that its own site build would refuse.

Needs the history that holds each record's after commit. Exit 0 when every
record matches, 1 otherwise. Standard library only.
"""
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
TOOLS = ("sweep", "stash", "unpack", "pack", "etudes")


def load_build_site():
    spec = importlib.util.spec_from_file_location("build_site", ROOT / "scripts/build-site.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def git(*args):
    done = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True)
    if done.returncode != 0:
        raise ValueError(f"git {' '.join(args)}: {done.stderr.strip()}")
    return done.stdout


def rerun_command(tool, version, record):
    before = (record.get("builds") or {}).get("before") or {}
    ref = before.get("tag") or before.get("rev")
    where = f"--before {ref} --after HEAD" if ref else "--after HEAD"
    return f"scripts/release-runs.py {tool} {version} {where}"


def check(rev, read, same_source):
    """Problems, and notes, for the five records at commit REV.

    READ(path) is a file's text at REV, or None. SAME_SOURCE(tool, a, b) is
    build-site.py's same_tool_source.
    """
    problems, notes = [], []
    for tool in TOOLS:
        manifest = read(f"crates/{tool}-cli/Cargo.toml")
        if manifest is None:
            problems.append(f"{tool}: crates/{tool}-cli/Cargo.toml is missing at {rev[:7]}")
            continue
        version = tomllib.loads(manifest)["package"]["version"]
        path = f"site/changelog/logs/{tool}-{version}/record.json"
        text = read(path)
        if text is None:
            problems.append(f"{tool} {version}: no run record at {path}. Run "
                            f"scripts/release-runs.py {tool} {version} ... (RELEASING.md)")
            continue
        record = json.loads(text)
        after = ((record.get("builds") or {}).get("after") or {}).get("rev")
        if not after:
            problems.append(f"{tool} {version}: {path} names no after build")
        elif after == rev:
            notes.append(f"{tool} {version}: the runs were made at {rev[:7]}")
        elif same_source(tool, after, rev):
            notes.append(f"{tool} {version}: the runs were made at {after[:7]}, "
                         f"which has the same {tool} source as {rev[:7]}")
        else:
            problems.append(f"{tool} {version}: the runs were made at {after[:7]}, and the {tool} "
                            f"source has changed since. Run {rerun_command(tool, version, record)}")
    return problems, notes


def main(argv):
    if len(argv) > 2 or (len(argv) == 2 and argv[1].startswith("-")):
        print(__doc__.split("\n\n")[1], file=sys.stderr)
        return 2
    try:
        rev = git("rev-parse", "--verify", f"{argv[1] if len(argv) == 2 else 'HEAD'}^{{commit}}").strip()
        build_site = load_build_site()

        def read(path):
            done = subprocess.run(["git", "show", f"{rev}:{path}"], cwd=ROOT,
                                  capture_output=True, text=True)
            return done.stdout if done.returncode == 0 else None

        problems, notes = check(rev, read, build_site.same_tool_source)
    except (OSError, ValueError, KeyError, json.JSONDecodeError, tomllib.TOMLDecodeError) as error:
        print(f"FAIL release runs: {error}", file=sys.stderr)
        return 1
    except Exception as error:  # build_site.BuildError: history missing
        if type(error).__name__ != "BuildError":
            raise
        print(f"FAIL release runs: {error}", file=sys.stderr)
        return 1
    for note in notes:
        print(f"ok   {note}")
    if problems:
        for problem in problems:
            print(f"FAIL {problem}", file=sys.stderr)
        print("Freeze the source, run every failing command above, render the film again, "
              "commit, and run this again on the new commit before tagging it (RELEASING.md).",
              file=sys.stderr)
        return 1
    print(f"PASS every release run record matches the source at {rev[:7]}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
