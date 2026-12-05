#!/usr/bin/env python3
"""Install and exercise candidates or the exact public tags advertised in README.

--candidate builds this checkout; it is not evidence of publication or review.
--published first checks remote tags, then installs from those tags into a fresh
temporary root. No user installation or real folder is changed.
"""
import argparse
from functools import partial
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
REPO = "https://github.com/risingmoonscholar/etudes"
TOOLS = ("sweep", "stash", "unpack", "pack", "etudes")


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def pins(readme):
    result = {}
    for tool in TOOLS:
        matches = re.findall(
            rf"^cargo install --locked --git {re.escape(REPO)} --tag "
            rf"({tool}-v\d+\.\d+\.\d+) {tool}-cli$", readme, re.M)
        require(len(matches) == 1, f"expected one locked tagged install for {tool}")
        result[tool] = matches[0]
    return result


def check_tags(expected, listing):
    refs = {line.split()[1] for line in listing.splitlines() if len(line.split()) == 2}
    missing = [tag for tag in expected.values() if f"refs/tags/{tag}" not in refs]
    require(not missing, "unpublished tags: " + ", ".join(missing))


def check_annotated(expected, listing):
    """The tags being released were made with git tag -a.

    LISTING is `git ls-remote --tags` without --refs: an annotated tag also
    lists its peeled line, refs/tags/<tag>^{}; a lightweight tag does not.
    The site's release date is the tagger date, which only an annotated tag
    has. Only the pinned (current) tags are checked, so older lightweight tags
    do not fail this.
    """
    refs = {line.split()[1] for line in listing.splitlines() if len(line.split()) == 2}
    light = [tag for tag in expected.values()
             if f"refs/tags/{tag}" in refs and f"refs/tags/{tag}^{{}}" not in refs]
    require(not light,
            "lightweight release tags: " + ", ".join(light) + ". Recreate each as an annotated tag "
            "on the same commit: git tag -d TAG && git tag -a TAG <its commit> -m 'TOOL VERSION', "
            "then git push origin :refs/tags/TAG && git push origin TAG. Same commit, type only "
            "(see RELEASING.md)")


def run(argv, env=None, expected=0, cwd=ROOT):
    result = subprocess.run([str(a) for a in argv], cwd=cwd, env=env,
                            text=True, capture_output=True)
    require(result.returncode == expected,
            f"{argv[0]} exited {result.returncode}, expected {expected}\n"
            + result.stdout + result.stderr)
    return result.stdout


def check_version(tool, binary, version, invoke):
    reported = invoke([binary, "--version"]).strip()
    require(reported == f"{tool} {version}", f"unexpected version: {reported}")


def smoke(tool, binary, work, invoke):
    folder = work / tool
    folder.mkdir()
    originals = {f"note-{n}.txt": f"synthetic fixture {n}\n" for n in range(3)}
    for name, content in originals.items():
        path = folder / name
        path.write_text(content)
        os.utime(path, (1_600_000_000, 1_600_000_000))
    if tool == "sweep":
        json.loads(invoke([binary, folder, "--json"]))
        invoke([binary, "apply", folder, "--yes"])
        require(not any((folder / name).exists() for name in originals),
                "sweep reported success without moving the fixture")
        invoke([binary, "undo", folder])
    elif tool == "stash":
        invoke([binary, folder, "--for", "3d"])
        require(not any((folder / name).exists() for name in originals),
                "stash reported success without holding the fixture")
        invoke([binary, "pop", folder])
    else:
        archive = folder / "fixture.zip"
        member = folder / "ordinary.txt"
        member.write_text("synthetic archive\n")
        # Use an actual macOS archive writer, as the product's existing ZIP
        # integration tests do. This preserves regular-file mode information.
        invoke(["/usr/bin/zip", "-j", archive, member])
        destination = folder / "extracted"
        invoke([binary, archive, "--into", destination])
        require((destination / "ordinary.txt").read_text() == "synthetic archive\n",
                "extracted bytes differ")
        invoke([binary, archive, "--into", destination], expected=2)
    for name, content in originals.items():
        require((folder / name).read_text() == content, f"{tool}: original not restored: {name}")


def smoke_pack(pack, etudes, work, invoke):
    folder = work / "pack"
    folder.mkdir()
    source = folder / "ordinary.txt"
    content = b"synthetic archive member\n"
    source.write_bytes(content)
    archive = work / "packed.tar.gz"
    result = json.loads(invoke([pack, folder, "-o", archive, "--json"]))
    require(archive.is_file(), "pack reported success without creating the archive")
    with tarfile.open(archive, "r:gz") as packed:
        require(packed.getnames() == [source.name], "packed member names differ")
        member = packed.getmember(source.name)
        require(member.isfile() and packed.extractfile(member).read() == content,
                "packed member bytes differ")
    undo_id = result.get("details", {}).get("undo", {}).get("id")
    require(isinstance(undo_id, str) and undo_id, "pack returned no undo id")
    invoke([etudes, "undo", undo_id])
    require(not archive.exists(), "etudes undo reported success without removing the archive")
    require(source.read_bytes() == content, "pack or undo changed the source")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--candidate", action="store_true")
    mode.add_argument("--published", action="store_true")
    parser.add_argument("--tags-only", action="store_true",
                        help="with --published: verify tag existence only, not installation")
    args = parser.parse_args()
    if args.tags_only and not args.published:
        parser.error("--tags-only requires --published")
    expected = pins((ROOT / "README.md").read_text())
    workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]
    versions = {}
    for tool in TOOLS:
        manifest = tomllib.loads((ROOT / f"crates/{tool}-cli/Cargo.toml").read_text())
        versions[tool] = manifest["package"]["version"]
        require(versions[tool] == workspace["version"], f"{tool}: workspace/manifest mismatch")
        require(expected[tool] == f"{tool}-v{versions[tool]}", f"{tool}: manifest/pin mismatch")
    if args.published:
        listing = run(["git", "ls-remote", "--tags", REPO])
        check_tags(expected, listing)
        check_annotated(expected, listing)
        if args.tags_only:
            print("PASS public tags exist and are annotated; installation and review not checked")
            return
    revision = run(["git", "rev-parse", "HEAD"]).strip()
    print(f"mode={'candidate' if args.candidate else 'published'} checkout={revision}", flush=True)
    with tempfile.TemporaryDirectory(prefix="etudes-release-check-") as temporary:
        work = Path(temporary)
        home = work / "home"
        home.mkdir()
        env = dict(os.environ, HOME=str(home), ETUDE_STATE_DIR=str(work / "state"),
                   ETUDE_JOURNAL_KEY=secrets.token_hex(32))
        invoke = partial(run, env=env, cwd=work)
        binaries = {}
        for tool in TOOLS:
            install = work / f"install-{tool}"
            argv = ["cargo", "install", "--locked", "--root", install]
            if args.candidate:
                argv += ["--path", ROOT / f"crates/{tool}-cli"]
            else:
                argv += ["--git", REPO, "--tag", expected[tool], f"{tool}-cli"]
            print(f"installing {tool} {versions[tool]}", flush=True)
            run(argv)
            binaries[tool] = install / "bin" / tool
            check_version(tool, binaries[tool], versions[tool], invoke)
            print(f"PASS {tool}: install and version", flush=True)
        for tool in ("sweep", "stash", "unpack"):
            smoke(tool, binaries[tool], work, invoke)
            print(f"PASS {tool}: synthetic operation and recovery/refusal", flush=True)
        smoke_pack(binaries["pack"], binaries["etudes"], work, invoke)
        print("PASS pack and etudes: archive contents, undo by id and intact source", flush=True)
    print("PASS installation checks; independent review not assessed")


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, OSError, ValueError, tarfile.TarError) as error:
        print(f"FAIL {error}", file=sys.stderr)
        sys.exit(1)
