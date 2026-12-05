"""Exercise the shipped parser and its output mode together, in a private folder."""
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile


def check(tool, command, root):
    source = "source"
    archive = "ordinary.tar"
    option = {"pack": "--exclude", "unpack": "--into", "sweep": "--scheme",
              "stash": "--reason", "etudes": "--id"}[tool]
    prefix = ["undo"] if tool == "etudes" else []
    cases = [
        ([option, "--json"], 2, True),
        (["--json", option, "--"], 2, True),
        ([option, "--", "--json"], 2, False),
        (["--json", "--", "--", "--"], 2, True),
        (["--", "--", "--json"], 2, False),
        (["--unknown", "--json"], 2, True),
        (["--help", "--json"], 0, True),
        # Asking for help wins over any other mistake on the line.
        (["--help", "--unknown", "--json"], 0, True),
        ([option, "-h", "--json"], 0, True),
        ([b"bad\xff", "--json"], 2, True),
    ]
    if tool in ("pack", "sweep", "unpack"):
        cases.append((["help", option, "--json"], 0, True))
    if tool == "pack":
        cases += [
            ([source, "--exclude", "--", "--dry-run", "--json"], 2, False),
            ([source, "--exclude=--json", "--dry-run"], 0, False),
            ([source, "--exclude=--", "--dry-run", "--json"], 0, True),
        ]
    if tool == "unpack":
        cases += [
            (["--into", "--no-journal", "--", archive], 2, False),
            (["--list", "--glob=--json", "--", archive], 1, False),
            (["--list", "--json", "--glob=--", "--", archive], 1, True),
        ]
    if tool == "stash":
        cases += [(["select", "--into", "--json"], 2, True),
                  (["select", "--json", "--into", "--"], 2, True)]
    for args, code, machine in cases:
        result = subprocess.run([*command, *prefix, *args], cwd=root, capture_output=True)
        assert result.returncode == code, (command, args, result)
        if machine:
            # loads requires one complete JSON document and rejects trailing prose.
            assert isinstance(json.loads(result.stdout), dict), (command, args, result)
        else:
            assert not result.stdout.lstrip().startswith(b"{"), (command, args, result)
        assert {p.name for p in root.iterdir()} == {archive, source}, (command, args)
        assert (root / source / "item").read_bytes() == b"x"

    if tool == "unpack":
        result = subprocess.run([*command, "--into=--no-journal", "--json", "--", archive],
                                cwd=root, check=True, capture_output=True)
        assert json.loads(result.stdout)["recovery"]["operation"], result
        output = root / "--no-journal"
        assert (output / "item").read_bytes() == b"x"
        (output / "item").unlink()
        output.rmdir()
    if tool == "etudes":
        for args in [
            ["history", "--limit", "--json"], ["history", "--json", "--tool", "--"],
            ["proposer", "--root", "--json"], ["--json"], ["mcp", "--json"],
            ["--tool-schema", "--json"], ["unknown", "--json"],
        ]:
            result = subprocess.run([*command, *args], cwd=root, capture_output=True)
            assert result.returncode == 2 and json.loads(result.stdout)["status"] == "refused", result


if __name__ == "__main__":
    tool, binary = sys.argv[1:]
    binary = str(Path(binary).resolve())
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "source").mkdir()
        (root / "source/item").write_bytes(b"x")
        with tarfile.open(root / "ordinary.tar", "w") as tar:
            item = tarfile.TarInfo("item")
            item.size = 1
            tar.addfile(item, io.BytesIO(b"x"))
        check(tool, [binary], root)
        if tool == "etudes":
            for dispatched in ["pack", "sweep", "stash", "unpack"]:
                check(dispatched, [binary, dispatched], root)
