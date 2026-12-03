#!/usr/bin/env python3
"""Pin each binary's contract and falsify it with synthetic filesystem probes.

No result counters are witnesses here. Snapshots, source digests, real restored
bytes and binary symbols are observed independently of the tool's stdout.
These finite probes do not prove absence of reads or subprocess networking.
"""

import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import secrets
import signal
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import zipfile


ROOT = Path(__file__).resolve().parent.parent


def require(condition, claim):
    if not condition:
        raise AssertionError(claim)


def snapshot(root):
    """lstat links; never walk or read their targets. Hash synthetic bytes."""
    rows = {}
    for path in sorted(root.rglob("*")):
        metadata = path.lstat()
        kind = stat.S_IFMT(metadata.st_mode)
        value = None
        if stat.S_ISREG(metadata.st_mode):
            value = hashlib.sha256(path.read_bytes()).hexdigest()
        elif stat.S_ISLNK(metadata.st_mode):
            value = os.readlink(path)
        rows[str(path.relative_to(root))] = (
            kind, stat.S_IMODE(metadata.st_mode), metadata.st_size,
            metadata.st_mtime_ns, value,
        )
    return rows


def canonical(contract):
    result = dict(contract)
    result["operation_id"] = "<per-invocation>"
    result["tool_version"] = "<manifest-version>"
    if isinstance(result.get("details"), dict) and result["details"].get("kind") == "capability_contract":
        result["details"] = canonical(result["details"])
    return result


def pinned_encoding(value):
    # Python equality considers 0 == False and 30.0 == 30. Preserve JSON types
    # as well as values when pinning a machine interface.
    return json.dumps(value, sort_keys=True, separators=(",", ":"))


def negative_controls(tool, binary):
    """Prove the witness rejects both declaration drift and behaviour drift."""
    with tempfile.TemporaryDirectory(prefix="etudes-contract-controls-") as directory:
        root = Path(directory).resolve()
        for mutation, expected in (
            ("schema", "without a schema_version bump"),
            ("schema_type", "without a schema_version bump"),
            ("result_schema", "without a schema_version bump"),
            ("receipt_type", "without a schema_version bump"),
            ("behaviour", "archive list left mutations behind" if tool == "unpack"
             else "pack changed paths outside its archive" if tool == "pack"
             else "tool mutated outside its selected tree"),
        ):
            wrapper = root / f"mutant-{mutation}"
            # This wrapper keeps the real binary's stdout and exit status. The
            # behaviour mutant advertises the exact valid contract but changes
            # a file outside the permitted effects after a real operation.
            wrapper.write_text(
                "#!/usr/bin/env python3\n"
                "import json, pathlib, subprocess, sys\n"
                f"real = {str(binary.resolve())!r}\n"
                "result = subprocess.run([real, *sys.argv[1:]], stdin=subprocess.DEVNULL, capture_output=True)\n"
                "output = result.stdout\n"
                f"mutation = {mutation!r}\n"
                "if sys.argv[1:2] == ['contract'] and mutation == 'schema' and result.returncode == 0:\n"
                "    data = json.loads(output)\n"
                "    del data['details']['overwrite']\n"
                "    output = json.dumps(data).encode()\n"
                "elif sys.argv[1:2] == ['contract'] and mutation == 'schema_type' and result.returncode == 0:\n"
                "    data = json.loads(output)\n"
                "    data['details']['evidence']['access_verified'] = 0\n"
                "    output = json.dumps(data).encode()\n"
                "elif '--json' in sys.argv and mutation == 'result_schema':\n"
                "    data = json.loads(output)\n"
                "    del data['recovery']\n"
                "    output = json.dumps(data).encode()\n"
                "elif '--json' in sys.argv and mutation == 'receipt_type':\n"
                "    data = json.loads(output)\n"
                "    data['observations']['scope'] = []\n"
                "    output = json.dumps(data).encode()\n"
                "elif sys.argv[1:2] != ['contract'] and mutation == 'behaviour':\n"
                "    sentinel = pathlib.Path.cwd() / 'outside/sentinel'\n"
                "    if sentinel.is_file(): sentinel.write_bytes(b'outside mutation')\n"
                "    if '--list' in sys.argv:\n"
                "        pathlib.Path(sys.argv[1]).write_bytes(b'archive mutation')\n"
                "sys.stdout.buffer.write(output)\n"
                "sys.stderr.buffer.write(result.stderr)\n"
                "sys.exit(result.returncode)\n"
            )
            wrapper.chmod(0o700)
            work = root / mutation
            work.mkdir()
            probe = Probe(tool, wrapper, work)
            try:
                probe.query()
                if tool == "unpack":
                    probe.unpack()
                elif tool == "pack":
                    probe.pack()
                else:
                    probe.custody()
            except AssertionError as error:
                require(expected in str(error),
                        f"{mutation} control failed for an unrelated reason: {error}")
            else:
                raise AssertionError(f"witness accepted the {mutation} mutant")


# --- the no-network symbol witness -------------------------------------------
#
# A dynamically linked binary (Mach-O, or an ELF with a program interpreter)
# imports libc's socket functions by name, so `nm -u` lists them. A static
# musl binary imports nothing: `nm -u` is empty, and the libc code it uses is
# linked in, each function under its own name. So a static ELF is judged by its
# defined symbols instead.
#
# The names are the functions that make a network socket or resolve a name.
# In musl v1.2.5 each is defined in its own file under src/network/
# (socket.c, connect.c, bind.c, listen.c, accept.c, accept4.c, getaddrinfo.c,
# gethostbyname.c, gethostbyname2.c, gethostbyname_r.c, getnameinfo.c,
# res_query.c, res_send.c, res_msend.c, lookup_name.c, dns_parse.c):
#   https://git.musl-libc.org/cgit/musl/tree/src/network?h=v1.2.5
# A static link pulls an archive member in only when something references a
# symbol it defines, so these names are in the binary exactly when that code
# is. Rust's *-linux-musl targets bundle musl 1.2.5 from Rust 1.93:
#   https://blog.rust-lang.org/2025/12/05/Updating-musl-1.2.5/
#
# Calls that use a socket made elsewhere are not on the list. Rust's standard
# library links socketpair, recv, recvmsg and sendmsg into every static musl
# build of these tools (seen in the 0.6.0 aarch64 build), for the descriptors
# it passes while starting a child process. musl's recv is
# recvfrom(fd, buf, len, flags, 0, 0) (src/network/recv.c), so recvfrom is
# linked too. socketpair(2) returns two sockets connected to each other, both
# held by the caller, and on Linux supports only AF_UNIX and AF_TIPC
# (https://man7.org/linux/man-pages/man2/socketpair.2.html). A socket that
# reaches another host still needs socket(), and a host name the resolver.
#
# Not proven by any of this: a raw syscall(2) that opens a socket without
# libc's wrapper, or networking done by a program the binary runs.
NETWORK_IMPORTS = frozenset({
    "socket", "connect", "bind", "listen", "accept", "accept4",
    "getaddrinfo", "gethostbyname", "gethostbyname2", "gethostbyname_r", "getnameinfo",
    "res_query", "res_send", "SSL_connect", "SSL_new",
})
MUSL_NETWORK_DEFINITIONS = NETWORK_IMPORTS | {"__res_msend", "__lookup_name", "__dns_parse"}
# Every Rust program on musl calls these through libc, so a static binary whose
# symbol table lacks them has been stripped or is not musl, and the absence of
# a networking name in it would prove nothing.
MUSL_ANCHORS = frozenset({"__libc_start_main", "write", "read", "close", "mmap"})
PT_INTERP = 3


def binary_kind(path):
    """'macho', 'elf-dynamic' or 'elf-static', from the file's own headers."""
    with open(path, "rb") as handle:
        header = handle.read(64)
        if header[:4] in (b"\xcf\xfa\xed\xfe", b"\xce\xfa\xed\xfe", b"\xca\xfe\xba\xbe"):
            return "macho"
        require(header[:4] == b"\x7fELF", f"{path} is neither Mach-O nor ELF")
        # ELF header and program headers: elf(5).
        require(header[4] == 2, "only 64-bit ELF is shipped")
        order = "<" if header[5] == 1 else ">"
        phoff = int.from_bytes(header[0x20:0x28], "little" if order == "<" else "big")
        phentsize = int.from_bytes(header[0x36:0x38], "little" if order == "<" else "big")
        phnum = int.from_bytes(header[0x38:0x3a], "little" if order == "<" else "big")
        handle.seek(phoff)
        table = handle.read(phentsize * phnum)
    for index in range(phnum):
        entry = table[index * phentsize:index * phentsize + 4]
        if int.from_bytes(entry, "little" if order == "<" else "big") == PT_INTERP:
            return "elf-dynamic"
    return "elf-static"


def nm_names(binary, *flags):
    result = subprocess.run(["nm", *flags, binary], stdin=subprocess.DEVNULL,
                            capture_output=True, timeout=60)
    require(result.returncode == 0, "nm could not inspect the binary")
    # A glibc import reads socket@GLIBC_2.17; the name is before the @.
    return {line.split()[-1].split("@")[0]
            for line in result.stdout.decode().splitlines() if line.strip()}


def network_symbol_witness(binary):
    """Fail if BINARY links a networking function by name; say how it was judged."""
    kind = binary_kind(binary)
    if kind == "elf-static":
        names = nm_names(binary, "--defined-only")
        require(len(names) > 1000, "nm saw too few defined symbols in a static binary; "
                "it may be stripped, and the witness cannot judge it")
        missing = sorted(MUSL_ANCHORS - names)
        require(not missing, "a static binary without musl's own symbols (" + ", ".join(missing)
                + "); the witness cannot judge it")
        found = sorted(MUSL_NETWORK_DEFINITIONS & names)
        require(not found, "binary links networking code: " + ", ".join(found))
        return f"static ELF: {len(names)} defined symbols, no musl networking definitions"
    names = nm_names(binary, "-u")
    if kind == "macho":
        # Mach-O prefixes C names with an underscore.
        names = {name.removeprefix("_") for name in names}
    require(len(names) > 20, "nm saw too few symbols; witness is broken")
    found = sorted(NETWORK_IMPORTS & names)
    require(not found, "binary links direct networking symbols: " + ", ".join(found))
    return f"{kind}: {len(names)} imported symbols, none of them networking"


class Probe:
    def __init__(self, tool, binary, directory):
        self.tool = tool
        self.binary = str(binary.resolve())
        self.directory = directory
        self.state = directory / "state"
        self.state.mkdir()
        self.environment = dict(os.environ)
        self.environment.update(
            ETUDE_STATE_DIR=str(self.state),
            ETUDE_JOURNAL_KEY=secrets.token_hex(32),
            SWEEP_GRACE_SECS="0",
            TMPDIR=str(directory),
        )

    def run(self, *arguments, codes=(0,), environment=None):
        result = subprocess.run(
            [self.binary, *map(str, arguments)], cwd=self.directory,
            env=environment or self.environment, stdin=subprocess.DEVNULL, capture_output=True, timeout=30,
        )
        # Do not put the secret, or any environment values, in a failure report.
        require(result.returncode in codes,
                f"{self.tool}: {arguments[0] if arguments else 'default'} "
                f"exited {result.returncode}, expected {codes}")
        require(self.environment["ETUDE_JOURNAL_KEY"].encode() not in
                result.stdout + result.stderr, "a supplied key was disclosed")
        if "--json" in arguments:
            self.envelope(json.loads(result.stdout))
        return result

    def query(self):
        for owner in ("sweep", "stash"):
            old = self.state / f"{owner}-old.journal"
            old.write_bytes(b"synthetic expired journal; contract must not prune")
            os.utime(old, (1, 1))
        before = snapshot(self.directory)
        environment = dict(self.environment, ETUDE_JOURNAL_KEY="malformed-do-not-echo")
        output = self.run("contract", "--json", environment=environment)
        require(b"malformed-do-not-echo" not in output.stdout + output.stderr,
                "contract disclosed a supplied environment value")
        envelope = json.loads(output.stdout)
        self.envelope(envelope)
        contract = envelope["details"]
        require(contract["tool"] == self.tool, "wrong tool in contract")
        require(contract["kind"] == "capability_contract", "wrong contract kind")
        require(contract["status"] == "done", "contract status must be done")
        require(isinstance(contract["operation_id"], str) and contract["operation_id"],
                "operation_id must be a nonempty string")
        require(contract["contract_query"] ==
                {"operation": "contract", "reads": [], "writes": []},
                "contract must declare no application filesystem access")
        require(snapshot(self.directory) == before,
                "contract mutated files, migrated state or pruned expired journals")
        plain_envelope = json.loads(self.run("contract").stdout)
        plain = plain_envelope["details"]
        require(canonical(plain) == canonical(contract), "plain contract disagrees")
        require(plain["operation_id"] != contract["operation_id"],
                "operation_id was reused")
        for arguments in (("--yes",), ("--json", "extra"), ("--json", "--json")):
            self.run("contract", *arguments, codes=(2,), environment=environment)
        require(snapshot(self.directory) == before,
                "invalid contract request had filesystem side effects")
        version = self.run("--version").stdout.decode().strip().split()[-1]
        require(contract["tool_version"] == version, "contract tool_version is stale")
        require(type(contract["schema_version"]) is int, "schema version must be an integer")
        pin = ROOT / "docs/contracts" / f"v{contract['schema_version']}" / f"{self.tool}.json"
        require(pin.is_file(), "schema version has no retained contract pin")
        require(pinned_encoding(canonical(envelope)) == pinned_encoding(json.loads(pin.read_text())),
                "contract schema or semantics changed without a schema_version bump; "
                "retain the old pin and add a new version")
        current_fixture = ROOT / "docs/contracts/v1" / f"{self.tool}.json"
        require(current_fixture.read_bytes() == pin.read_bytes(), "published contract fixture differs from versioned pin")
        historical_hashes = {'sweep': '9260c537fe634784dbf1230f69326ae3fd052cb4d804d973dadbe170e0d4f72d', 'stash': 'f394ed9f0b45a357c580e6394a6c6a0b5768ded1f3909edbff8efa43b8d8e0d8', 'unpack': '714024469ed4adad5b4a255ef2e1bbe629cce92f20bd8a081d167ed10213d583', 'pack': '21265d7ca4b51f71f6cbaa505aaecaac3129e3927f08843b64f6e22d66021af6'}
        if self.tool in historical_hashes:
            historical = ROOT / "docs/contracts/history/v1" / f"{self.tool}.json"
            require(hashlib.sha256(historical.read_bytes()).hexdigest() == historical_hashes[self.tool], "historical v1 contract pin changed")
        self.contract = contract
        self.result_probes()
        # The query immutability probe has finished; remove its fake journals.
        for path in self.state.glob("*.journal"):
            path.unlink()

    def envelope(self, value):
        pin = ROOT / "docs/contracts" / f"v{value['schema_version']}" / "envelope.json"
        require(pin.is_file(), "result schema has no version pin")
        shape = json.loads(pin.read_text())
        require(sorted(value) == sorted(shape["fields"]),
                "result fields changed without a schema_version bump")
        require(value["status"] in shape["statuses"], "invalid result status")
        require(type(value["schema_version"]) is int, "invalid result schema version")
        require(isinstance(value["tool_version"], str), "invalid tool version")
        require(isinstance(value["operation_id"], str) and value["operation_id"], "invalid operation id")
        for field in ("scope", "observations", "effects", "recovery", "disclosure", "details"):
            require(type(value[field]) is dict, f"invalid {field} object")
        for field, members in shape["objects"].items():
            require(sorted(value[field]) == sorted(members), f"{field} changed without a schema_version bump")
            for member, kind in members.items():
                require(type(value[field][member]).__name__ == kind, f"{field}.{member} type changed without a schema_version bump")
        for domain in (value["scope"]["domains"], value["scope"]["startup"]):
            require(sorted(domain) == sorted(shape["domain_fields"]), "scope domains changed without a schema_version bump")
            for member, kind in shape["domain_fields"].items():
                require(type(domain[member]).__name__ == kind, "scope domain type changed without a schema_version bump")
            require(all(type(item) is str for field in ("reads", "writes") for item in domain[field]), "invalid scope domain item")
        for counter in value["effects"]["counters"]:
            require(sorted(counter) == ["count", "name"] and type(counter["name"]) is str and type(counter["count"]) is int and counter["count"] >= 0, "effects counter changed without a schema_version bump")
        require(type(value["verification"]) is list, "invalid verification array")
        for claim in value["verification"]:
            require(sorted(claim) == ["claim", "status"] and type(claim["claim"]) is str, "verification fields changed without a schema_version bump")
            require(claim["status"] in ("pass", "fail", "unproven"), "invalid verification verdict")
        receipt = value["observations"]
        require(receipt["unproven"], "receipt must disclose coverage limits")
        for row in receipt["categories"]:
            require(sorted(row) == ["attempted", "category", "failed", "observed", "verified"], "receipt fields drift")
            require(type(row["category"]) is str and all(type(row[key]) is int and row[key] >= 0 for key in ("attempted", "observed", "verified", "failed")), "invalid receipt category or count type")
            require(row["attempted"] == row["observed"] + row["failed"], "receipt outcomes do not partition attempts")
            require(0 <= row["verified"] <= row["observed"], "verification exceeds observed reads")
        require("not evidence" in value["disclosure"]["zero_counters"], "zero counter overclaims")
        self.reason(value, shape.get("reason"))

    def reason(self, value, rule):
        """Every result says whether to retry. A tool that leaves a refusal
        unclassified prints `"reason": null`; that must never pass."""
        reason = value["reason"]
        require(reason is not None,
                f"a {value['status']} result has no reason (reason is null); "
                "a caller cannot tell whether to retry")
        if rule is None:
            return
        require(type(reason) is dict, "invalid reason object")
        require(set(rule["required"]) <= set(reason) <= set(rule["required"] + rule["optional"]),
                "reason fields changed without a schema_version bump")
        require(type(reason["code"]) is str and reason["code"], "invalid reason code")
        require(reason["retry"] in rule["retry_values"], "invalid reason retry class")
        if reason["retry"] in rule["subject_required_for"]:
            require(type(reason.get("subject")) is dict and
                    type(reason["subject"].get("kind")) is str and reason["subject"]["kind"],
                    f"reason {reason['code']} has retry class {reason['retry']} but names no subject kind")
        if value["status"] in ("refused", "error"):
            require(reason["retry"] != "not_needed",
                    f"a {value['status']} result claims no retry is needed")
        # Status and reason must tell one story. A caller that reads only the
        # reason must never see success beside a result that did not finish.
        status, code = value["status"], reason["code"]
        if status == "done":
            require(code == "done", f"a done result carries reason {code}")
        elif status == "nothing_to_do":
            require(code in ("nothing_to_do", *LOOKUP_FOUND_NOTHING),
                    f"a nothing_to_do result carries reason {code}")
        else:
            require(code not in ("done", "nothing_to_do"),
                    f"a result with status {status} carries the success reason {code}")
        waiting_plan = (self.tool == "sweep" and status == "nothing_to_do" and
                        code == "nothing_to_do" and reason["retry"] == "later" and
                        reason.get("subject", {}).get("kind") == "input")
        require(waiting_plan or
                (reason["retry"] == "not_needed") == (code in ("done", "nothing_to_do")),
                f"reason {code} has retry class {reason['retry']}")

    def result_probes(self):
        for command in ("help", "--version"):
            result = self.run(command, "--json")
            require(json.loads(result.stdout)["status"] == "done", "informational result claims failure")
        empty = self.directory / "empty-tree"
        empty.mkdir()
        if self.tool != "unpack":
            result = self.run(empty, "--json", codes=(1,))
            value = json.loads(result.stdout)
            require(value["status"] == "nothing_to_do", "empty operation is not reported")
            require(value["reason"] == {"code": "nothing_to_do", "retry": "not_needed"},
                    "empty operation must not ask the caller to wait")
        if self.tool == "sweep":
            recent = self.directory / "recent-tree"
            recent.mkdir()
            for i in range(5):
                (recent / f"report-{i}.pdf").write_bytes(b"recent fixture")
            result = self.run(recent, "--since", "3600", "--json", codes=(1,))
            value = json.loads(result.stdout)
            require(value["reason"]["retry"] == "later",
                    "a folder held only by the grace window must say retry later")
            require(value["reason"]["subject"]["kind"] == "input",
                    "retry later must identify the input")
            (recent / "tax_return.pdf").write_bytes(b"held for another reason")
            result = self.run(recent, "--since", "3600", "--json", codes=(1,))
            require(json.loads(result.stdout)["reason"]["retry"] == "not_needed",
                    "mixed holds must not promise waiting alone will release the folder")
            lone = self.directory / "lone-recent-tree"
            lone.mkdir()
            (lone / "notes.xyz").write_bytes(b"would not group")
            result = self.run(lone, "--since", "3600", "--json", codes=(1,))
            require(json.loads(result.stdout)["reason"]["retry"] == "not_needed",
                    "a file that would not group must not be told to wait")
            if sys.platform == "darwin":
                self.finder_aliases()
                self.locked_items()
        missing = self.directory / "does-not-exist"
        output = self.run(missing, "--json", codes=(2, 3))
        envelope = json.loads(output.stdout)
        self.envelope(envelope)
        require(envelope["status"] in ("refused", "error"), "error result claims success")
        invalid = self.run("--unknown", "--json", codes=(2,))
        self.envelope(json.loads(invalid.stdout))

    def finder_aliases(self):
        tree = self.directory / "alias-tree"
        tree.mkdir()
        alias = tree / "photo-alias.jpg"
        alias.write_bytes(b"opaque alias data must not be read or resolved")
        flags = bytearray(32)
        flags[8:10] = (0x8000).to_bytes(2, "big")
        subprocess.run(["xattr", "-wx", "com.apple.FinderInfo", flags.hex(), str(alias)],
                       stdin=subprocess.DEVNULL, check=True, capture_output=True)
        ordinary = tree / "ordinary.jpg"
        ordinary.write_bytes(b"ordinary fixture")
        flags[8:10] = (0x4000).to_bytes(2, "big")
        subprocess.run(["xattr", "-wx", "com.apple.FinderInfo", flags.hex(), str(ordinary)],
                       stdin=subprocess.DEVNULL, check=True, capture_output=True)
        (tree / "link.jpg").symlink_to(alias)
        before = snapshot(tree)
        for options in ((), ("--include-tagged",), ("--scheme", "tags", "--map", "jpg=Pictures")):
            result = self.run(tree, *options, "--json", codes=(0, 1))
            value = json.loads(result.stdout)
            require(value["details"]["skipped"].get("aliases_skipped") == 1,
                    "Finder aliases must have a separate skip count")
            require(value["details"]["skipped"]["symlinks"] == 1,
                    "Finder aliases must not inflate the symlink count")
            require(value["details"]["scanned"] == 1,
                    "only the unflagged ordinary file is a candidate")
            for row in value["observations"]["categories"]:
                if row["category"] == "fingerprint_bytes":
                    require(row["observed"] == 0,
                            "alias scan read fingerprint bytes")
        human = self.run(tree, codes=(1,)).stdout.decode()
        require("1 Finder alias skipped by flag" in human,
                "human summary must disclose the alias count")
        require(snapshot(tree) == before, "alias scan changed the fixture")

    def locked_items(self):
        tree = self.directory / "locked-tree"
        tree.mkdir()
        locked = tree / "locked.jpg"
        locked.write_bytes(b"locked fixture")
        for i in range(3):
            (tree / f"ordinary-{i}.jpg").write_bytes(b"ordinary fixture")
        subprocess.run(["chflags", "uchg", str(locked)], stdin=subprocess.DEVNULL, check=True)
        try:
            before = snapshot(tree)
            for options in ((), ("--scheme", "tags", "--map", "jpg=Pictures")):
                result = self.run(tree, *options, "--json", codes=(0, 1))
                value = json.loads(result.stdout)
                require(value["details"]["skipped"].get("locked_skipped") == 1,
                        "locked items must have a separate skip count")
                require(value["details"]["scanned"] == 3,
                        "only unlocked files are candidates")
            human = self.run(tree, codes=(0, 1)).stdout.decode()
            require("1 item is locked or headed for a locked folder, and stays in place" in human,
                    "human summary must disclose the locked count")
            require(snapshot(tree) == before, "locked scan changed the fixture")
        finally:
            subprocess.run(["chflags", "nouchg", str(locked)], stdin=subprocess.DEVNULL, check=True)

    def read_category(self, result, name):
        categories = json.loads(result.stdout)["observations"]["categories"]
        require(any(row["category"] == name and row["observed"] > 0 for row in categories),
                f"receipt omitted successful {name} reads in the exercised fixture")
        receipt = pinned_encoding(json.loads(result.stdout)["observations"])
        require("synthetic private text" not in receipt and "synthetic archive payload" not in receipt,
                "receipt disclosed fixture content")

    def operation(self, name):
        return next(row for row in self.contract["mutation_scope"]["operations"]
                    if row["operation"] == name)

    def network(self):
        require(self.contract["network"]["policy"] == "none", "network policy drift")
        network_symbol_witness(self.binary)
        require(self.contract["network"]["subprocess_network_verified"] is False,
                "a symbol scan does not verify subprocess network behaviour")
        require(self.contract["evidence"]["access_verified"] is False,
                "a declaration cannot certify absence of access")

    def custody(self):
        tree = self.directory / "selected"
        tree.mkdir()
        outside = self.directory / "outside"
        outside.mkdir()
        (outside / "sentinel").write_bytes(b"outside scope")
        names = ["Screenshot 2025-01-01 at 1.00.00 PM.png",
                 "Screenshot 2025-01-01 at 1.01.00 PM.png",
                 "Screenshot 2025-01-01 at 1.02.00 PM.png"]
        for name in names:
            (tree / name).write_bytes(b"synthetic private text 123-45-6789")
        sensitive = tree / "Tax return 2024.pdf"
        sensitive.write_bytes(b"synthetic sensitive-name fixture")
        hidden = tree / ".credential"
        hidden.write_bytes(b"synthetic hidden fixture")
        (tree / "link").symlink_to(outside / "sentinel")
        before = snapshot(tree)
        outside_before = snapshot(outside)
        require(self.contract["observation_scope"]["default_user_content"] == "metadata_only",
                "custody metadata scope changed")
        require(self.contract["overwrite"]["user_destinations"] == "refused",
                "custody overwrite policy changed")
        require(self.contract["deletion"]["user_payloads"] ==
                ("expired_opt_in_ttl_batches_only;_by_stash_gc_or_at_the_end_of_a_stash_or_select_unless_--no-gc"
                 if self.tool == "stash" else "never"),
                "custody payload deletion policy changed")
        require(self.contract["reversibility"]["mode"] == "conditional_journal_restore",
                "custody recovery declaration changed")
        if self.tool == "sweep":
            require(self.operation("scan")["writes"] == [], "scan declared mutation")
            self.run(tree, "--since", "0", "--json")
            require(snapshot(tree) == before, "scan changed selected files")
            # Noninteractive consent is declined; the metadata plan still runs.
            self.run(tree, "--since", "0", "--inspect-content", "--json")
            require(snapshot(tree) == before, "refused inspection mutated files")
            require("selected_tree_entries" in self.operation("apply")["writes"],
                    "apply moved entries outside its declared mutation scope")
            result = self.run("apply", tree, "--yes", "--since", "0", "--json")
            self.read_category(result, "fingerprint_bytes")
            for name in names:
                require((tree / "Screenshots" / name).read_bytes() ==
                        b"synthetic private text 123-45-6789", "sweep move lost bytes")
            require(sensitive.read_bytes() == b"synthetic sensitive-name fixture",
                    "sweep moved or changed a sensitive file")
            require((tree / "link").is_symlink(), "sweep moved a symlink")
            # Existing file at the restore path must survive the attempted undo.
            collision = tree / names[0]
            collision.write_bytes(b"occupied restore path")
            self.run("undo", tree, codes=(0, 3))
            require(collision.read_bytes() == b"occupied restore path", "undo overwrote a file")
            require((tree / "Screenshots" / names[0]).exists(), "collision deleted held payload")
            collision.unlink()
            self.run("undo", tree)
        else:
            require("selected_tree_entries" in self.operation("stash")["writes"],
                    "stash moved entries outside its declared mutation scope")
            result = self.run(tree, "--for", "1d", "--json")
            self.read_category(result, "fingerprint_bytes")
            holding = list(tree.glob(".stash-*"))
            require(len(holding) == 1, "stash did not create exactly one holding directory")
            require((holding[0] / sensitive.name).read_bytes() ==
                    b"synthetic sensitive-name fixture", "stash did not hold a sensitive file")
            require((holding[0] / "link").is_symlink(), "stash followed a symlink")
            held = snapshot(tree)
            state_before = snapshot(self.state)
            self.run("status", tree, "--json")
            require(snapshot(tree) == held and snapshot(self.state) == state_before,
                    "status changed the tree or journals")
            # A batch stashed without --ttl never expires: gc deletes nothing.
            result = self.run("gc", "--json", codes=(1,))
            require(json.loads(result.stdout)["details"]["purged_items"] == 0,
                    "gc claimed to purge a batch stashed without --ttl")
            require(snapshot(tree) == held and snapshot(self.state) == state_before,
                    "gc touched a batch stashed without --ttl")
            self.origins_and_lazy_purge(tree, held)
            self.run("pop", tree, "--if-due", codes=(2,))
            require(snapshot(tree) == held, "early pop moved files")
            collision = tree / names[0]
            collision.write_bytes(b"occupied restore path")
            self.run("pop", tree, codes=(3,))
            require(collision.read_bytes() == b"occupied restore path", "pop overwrote a file")
            require((holding[0] / names[0]).exists(), "collision deleted held payload")
            collision.unlink()
            self.run("pop", tree)
        require(snapshot(tree) == before, "journal recovery did not restore exact synthetic files")
        require(snapshot(outside) == outside_before, "tool mutated outside its selected tree")
        require(hidden.read_bytes() == b"synthetic hidden fixture", "tool touched a hidden item")
        journals = list(self.state.glob(f"{self.tool}-*.journal"))
        require(journals, "persistent state missing from declared journal namespace")
        require(self.contract["persistent_state"]["journal_namespace"] == self.tool,
                "journal namespace declaration disagrees")
        for journal in journals:
            require(names[0].encode() not in journal.read_bytes(), "journal contains plaintext paths")
        no_journal = self.directory / "no-journal"
        no_journal.mkdir()
        for name in names:
            (no_journal / name).write_bytes(b"opaque payload")
        state_before = snapshot(self.state)
        if self.tool == "sweep":
            self.run("apply", no_journal, "--yes", "--since", "0", "--no-journal")
        else:
            self.run(no_journal, "--no-journal")
        require(snapshot(self.state) == state_before, "--no-journal still wrote persistent state")
        require("--no-journal" in self.contract["reversibility"]["disabled_by"],
                "contract omits unjournaled recovery loss")

    def origins_and_lazy_purge(self, tree, held):
        """stash only. Origins are shown only when asked for, and a later stash
        purges an expired --ttl batch and nothing else."""
        require("held_entries_of_expired_opt_in_ttl_batches" in self.operation("stash")["writes"],
                "a stash's purge of expired --ttl batches is not declared")
        rows = json.loads(self.run("status", "--all", "--json").stdout)["details"]
        require(all(row["root"] == "<redacted>" and "origins" not in row for row in rows["stashes"])
                and rows["paths_shown"] is False,
                "status --all disclosed a path without being asked")
        state_before = snapshot(self.state)
        shown = json.loads(self.run("status", "--all", "--show-origins", "--json").stdout)["details"]
        require(shown["origins_shown"] is True and
                [row["root"] for row in shown["stashes"]] == [str(tree.resolve())] and
                shown["stashes"][0]["origins"] == [str(tree.resolve())],
                "--show-origins did not give the stash's folder and origin folders")
        require(not any(name in json.dumps(shown) for name in ("Screenshot", "Tax return")),
                "--show-origins named a stashed item")
        require(snapshot(tree) == held and snapshot(self.state) == state_before,
                "status --show-origins changed the tree or journals")
        doomed, later, plain = (self.directory / name for name in ("ttl-now", "ttl-later", "no-ttl-2"))
        for folder in (doomed, later, plain):
            folder.mkdir()
            (folder / "payload.bin").write_bytes(b"opaque payload")
        first = json.loads(self.run(doomed, "--ttl", "0m", "--json").stdout)["details"]
        require(first["purged_expired"] == {"ran": True, "batches": 0, "items": 0,
                                             "freed_bytes": 0, "skipped": 0},
                "a stash purged something when nothing had expired, or purged itself")
        require(len(list(doomed.glob(".stash-*/payload.bin"))) == 1,
                "a --ttl 0m stash deleted what it had just stashed")
        # --no-gc: an expired batch is left for an explicit gc.
        kept = json.loads(self.run(later, "--ttl", "1w", "--no-gc", "--json").stdout)["details"]
        require(kept["purged_expired"]["ran"] is False and
                len(list(doomed.glob(".stash-*/payload.bin"))) == 1,
                "--no-gc still purged an expired batch")
        last = json.loads(self.run(plain, "--json").stdout)["details"]
        require(last["purged_expired"] == {"ran": True, "batches": 1, "items": 1,
                                            "freed_bytes": len(b"opaque payload"), "skipped": 0},
                "a stash did not report the expired --ttl batch it purged")
        require(not list(doomed.glob(".stash-*")), "the expired batch's holding folder is still there")
        require(len(list(later.glob(".stash-*/payload.bin"))) == 1 and
                len(list(plain.glob(".stash-*/payload.bin"))) == 1 and snapshot(tree) == held,
                "the purge at the end of a stash touched a batch that had not expired")
        for folder in (later, plain):
            self.run("pop", folder)

    def tags(self):
        """`sweep --scheme tags`: the declared tag scopes, and that the tool only
        adds tags, from an exported plan, moving nothing and restoring on undo.
        Tag values are written and read with the system's xattr and plutil."""
        attribute = "com.apple.metadata:_kMDItemUserTags"
        require("finder_tag_names" in self.operation("scan")["reads"],
                "the tag scheme's tag-name reads are not declared on scan")
        require("selected_tree_finder_tags" in self.operation("apply_exported_plan")["writes"],
                "apply of a tag plan omits its tag writes")
        require("selected_tree_finder_tags" in self.operation("undo")["writes"],
                "undo of a tag plan omits its tag writes")
        require("selected_tree_finder_tags" not in self.operation("scan")["writes"],
                "a scan declares tag writes")
        tree = self.directory / "tag-tree"
        tree.mkdir()
        names = ["one.pdf", "two.pdf", "three.pdf"]
        for name in names:
            (tree / name).write_bytes(b"synthetic payload")
        before_value = subprocess.run(
            ["plutil", "-convert", "binary1", "-o", "-", "-"], input=b'["Red\\n6","Old"]',
            capture_output=True, check=True).stdout
        subprocess.run(["xattr", "-wx", attribute, before_value.hex(), str(tree / "one.pdf")], check=True)

        def tag_bytes():
            rows = {}
            for name in names:
                shown = subprocess.run(["xattr", "-px", attribute, str(tree / name)],
                                       capture_output=True)
                rows[name] = bytes.fromhex(shown.stdout.decode().replace("\n", "").replace(" ", "")) \
                    if shown.returncode == 0 else None
            return rows

        def tag_names(name):
            raw = tag_bytes()[name]
            shown = subprocess.run(["plutil", "-convert", "json", "-o", "-", "-"], input=raw,
                                   capture_output=True, check=True).stdout
            return json.loads(shown)

        files_before, tags_before = snapshot(tree), tag_bytes()
        plan = self.directory / "tag-plan.bin"
        scan = self.run(tree, "--scheme", "tags", "--map", "pdf=Work", "--since", "0",
                        "--export-plan", plan, "--json")
        require(snapshot(tree) == files_before and tag_bytes() == tags_before,
                "planning a tag change wrote to the tree")
        detail = json.loads(scan.stdout)["details"]
        require(detail["new_tags"] == ["Work"] and detail["tags"][0]["files"] == 3,
                "the tag plan does not list its tag, count and new flag")
        live = self.run("apply", tree, "--scheme", "tags", "--map", "pdf=Work", "--yes",
                        "--since", "0", codes=(2,))
        require(tag_bytes() == tags_before, "the live apply path wrote tags")
        digest = detail["binding"]["plan_digest"]
        self.run("apply", "--plan", plan, "--plan-digest", digest, "--yes", "--json")
        require(snapshot(tree) == files_before, "a tag apply moved or changed a file")
        require(tag_names("one.pdf") == ["Red\n6", "Old", "Work"], "a tag apply did not only add")
        require(tag_names("two.pdf") == ["Work"], "a tag apply did not tag an untagged file")
        self.run("undo", tree)
        require(tag_bytes() == tags_before, "undo did not restore the exact previous tags")
        require(snapshot(tree) == files_before, "undo changed a file")

    def unpack(self):
        require(self.contract["deletion"]["source_entries"] == "never",
                "unpack source deletion declaration drift")
        require(self.contract["persistent_state"]["journal_namespace"] == "unpack",
                "unpack's undo record namespace is not declared")
        require("journal_store" in self.operation("extract")["writes"] and
                "journal_store" not in self.operation("list")["writes"],
                "the undo record is not declared on extract alone")
        require("--no-journal" in self.contract["reversibility"]["disabled_by"],
                "contract omits unjournaled recovery loss")
        require("private_archive_copy" in self.operation("list")["writes"],
                "list omits its private archive-copy mutation")
        payload = b"synthetic archive payload\n"
        formats = self.contract["formats"]["archive_extraction"]
        # Independent fixture encoding: not generated from the production table.
        encodings = {".zip": "zip", ".jar": "zip", ".tar": "tar",
                     ".tar.gz": "w:gz", ".tgz": "w:gz",
                     ".tar.bz2": "w:bz2", ".tbz": "w:bz2",
                     ".tar.xz": "w:xz", ".txz": "w:xz", ".gz": "gzip"}
        require(set(formats["supported"]) == set(encodings), "exact archive formats drifted")
        for number, (suffix, encoding) in enumerate(encodings.items()):
            archive = self.directory / ("payload" + suffix)
            destination = self.directory / f"out-{number}"
            if encoding == "zip":
                with zipfile.ZipFile(archive, "w") as writer:
                    entry = zipfile.ZipInfo("payload")
                    entry.create_system = 3
                    entry.external_attr = (stat.S_IFREG | 0o600) << 16
                    writer.writestr(entry, payload)
            elif encoding == "gzip":
                archive.write_bytes(gzip.compress(payload))
            else:
                with tarfile.open(archive, "w" if encoding == "tar" else encoding) as writer:
                    entry = tarfile.TarInfo("payload")
                    entry.size = len(payload)
                    entry.mode = 0o600
                    writer.addfile(entry, io.BytesIO(payload))
            digest = hashlib.sha256(archive.read_bytes()).digest()
            before = snapshot(self.directory)
            result = self.run(archive, "--list", "--json")
            self.read_category(result, "archive_bytes")
            self.read_category(result, "os_random_bytes")
            require(snapshot(self.directory) == before, "archive list left mutations behind")
            journals_before = set(self.state.glob("*"))
            extracted = json.loads(self.run(archive, "--into", destination, "--json").stdout)
            after = snapshot(self.directory)
            changed = {key for key in before.keys() | after.keys()
                       if before.get(key) != after.get(key)}
            # The state folder is inside this probe's folder; the one new
            # record there is judged by itself just below.
            require(all(key == destination.name or key.startswith(destination.name + "/")
                        or key == "state" or key.startswith("state/")
                        for key in changed), "extraction changed paths outside its destination")
            made = set(self.state.glob("*")) - journals_before
            undo = extracted["details"]["undo"]
            require(undo["recorded"] is True and
                    {path.name for path in made} == {f"unpack-{undo['id']}.journal"} and
                    extracted["recovery"]["operation"] == undo["id"],
                    "extraction did not save exactly one undo record under its declared namespace")
            record = next(iter(made))
            require(stat.S_IMODE(record.stat().st_mode) == 0o600 and
                    b"payload" not in record.read_bytes() and
                    destination.name.encode() not in record.read_bytes(),
                    "the undo record is not private or holds a plaintext path")
            require((destination / "payload").read_bytes() == payload,
                    f"declared {suffix} support failed real extraction")
            require(hashlib.sha256(archive.read_bytes()).digest() == digest,
                    "extraction changed the source archive")
            published = snapshot(destination)
            self.run(archive, "--into", destination, codes=(2,))
            require(snapshot(destination) == published, "unpack overwrote an existing destination")
            require(not list(self.directory.glob(".unpack-*")), "staging cleanup left artifacts")
        require(all(name.startswith("unpack-") and name.endswith(".journal")
                    for name in snapshot(self.state)) and
                len(snapshot(self.state)) == len(encodings),
                "unpack wrote undeclared persistent state")
        archive = self.directory / "payload.zip"
        state_before = snapshot(self.state)
        quiet = json.loads(self.run(archive, "--into", self.directory / "out-unrecorded",
                                    "--no-journal", "--json").stdout)
        require(snapshot(self.state) == state_before and
                quiet["details"]["undo"] == {"recorded": False, "reason": "no_journal"} and
                quiet["recovery"]["operation"] == "",
                "--no-journal still wrote persistent state or claimed an undo record")
        require(".dmg" in formats["unsupported"] and formats["unlisted"] == "unsupported",
                "unsupported formats were omitted")
        for suffix in [*formats["unsupported"], ".unknown"]:
            archive = self.directory / ("unsupported" + suffix)
            archive.write_bytes(b"not a supported format")
            before = snapshot(self.directory)
            output = self.run(archive, codes=(2,))
            text = output.stderr.decode()
            require("refused" in text if suffix == ".dmg" else "is not supported" in text,
                    f"{suffix} was not named unsupported")
            require(snapshot(self.directory) == before, "unsupported format had filesystem effects")

    def pack(self):
        """Pack real trees and judge the archive with Python's own tarfile."""
        require(self.contract["deletion"]["source_entries"] == "never",
                "pack source deletion declaration drift")
        require(self.contract["persistent_state"]["journal_namespace"] == "pack",
                "pack's undo record namespace is not declared")
        require("journal_store" in self.operation("pack")["writes"],
                "the undo record is not declared on pack")
        require("--no-journal" in self.contract["reversibility"]["disabled_by"],
                "contract omits unjournaled recovery loss")
        require(self.contract["overwrite"]["user_destinations"] == "refused",
                "pack overwrite declaration drift")
        require(self.operation("dry_run")["writes"] == [], "a dry run declares writes")
        formats = self.contract["formats"]["archive_creation"]
        # Independent reading modes: not generated from the production table.
        readers = {".tar.gz": "r:gz", ".tgz": "r:gz", ".tar": "r:"}
        require(set(formats["supported"]) == set(readers), "exact archive formats drifted")
        outside = self.directory / "outside"
        outside.mkdir()
        (outside / "sentinel").write_bytes(b"outside the source and the archive")
        source = self.directory / "source"
        payload = {
            "a.txt": b"synthetic private text\n",
            "sub/b.bin": os.urandom(3000),
            "tool.sh": b"#!/bin/sh\n",
            ".gitignore": b"*.log\n",
            ("d" * 70) + "/" + ("long" * 10) + ".txt": b"a pax path\n",
        }
        for name, data in payload.items():
            (source / name).parent.mkdir(parents=True, exist_ok=True)
            (source / name).write_bytes(data)
        (source / "tool.sh").chmod(0o700)
        (source / "sub/b.bin").chmod(0o600)
        (source / "ignored.log").write_bytes(b"left out by .gitignore")
        # A folder .gitignore empties is left out; a folder empty in SOURCE stays.
        (source / "logs/deep").mkdir(parents=True)
        (source / "logs/deep/run.log").write_bytes(b"left out by .gitignore")
        (source / "hollow").mkdir()
        (source / ".git").mkdir()
        (source / ".git/HEAD").write_bytes(b"ref: refs/heads/main\n")
        (source / "link").symlink_to("a.txt")
        expected_names = set(payload) | {"sub", "d" * 70, "hollow"}
        for number, (suffix, mode) in enumerate(readers.items()):
            archive = self.directory / f"packed-{number}{suffix}"
            source_before = snapshot(source)
            before = snapshot(self.directory)
            journals_before = set(self.state.glob("*"))
            result = self.run(source, "-o", archive, "--json")
            self.read_category(result, "selected_tree_bytes")
            self.read_category(result, "secret_prefix_bytes")
            after = snapshot(self.directory)
            # The state folder is inside this probe's folder; the one new
            # record there is judged by itself just below.
            changed = {key for key in before.keys() | after.keys()
                       if before.get(key) != after.get(key)
                       and key != "state" and not key.startswith("state/")}
            require(changed == {archive.name}, "pack changed paths outside its archive")
            made = set(self.state.glob("*")) - journals_before
            packed = json.loads(result.stdout)
            undo = packed["details"]["undo"]
            require(undo["recorded"] is True and
                    {path.name for path in made} == {f"pack-{undo['id']}.journal"} and
                    packed["recovery"]["operation"] == undo["id"],
                    "pack did not save exactly one undo record under its declared namespace")
            record = next(iter(made))
            require(stat.S_IMODE(record.stat().st_mode) == 0o600 and
                    archive.name.encode() not in record.read_bytes(),
                    "the undo record is not private or holds a plaintext path")
            require(snapshot(source) == source_before, "pack changed its source")
            data = archive.read_bytes()
            details = json.loads(result.stdout)["details"]
            require(details["sha256"] == hashlib.sha256(data).hexdigest() and details["bytes"] == len(data),
                    "reported sha256 or size is not the archive's")
            with tarfile.open(archive, mode) as reader:
                members = reader.getmembers()
                require({m.name for m in members} == expected_names,
                        "packed members drifted: an ignored, .git or symlink entry, or a missing file")
                require([m.name for m in members] == sorted(m.name for m in members),
                        "members are not in path order")
                for m in members:
                    require((m.mtime, m.uid, m.gid, m.uname, m.gname) == (0, 0, 0, "", ""),
                            "archive metadata is not normalized")
                    require(m.mode == (0o755 if m.isdir() or m.name == "tool.sh" else 0o644),
                            "archive modes are not normalized")
                    if m.isfile():
                        require(reader.extractfile(m).read() == payload[m.name],
                                "a packed file's bytes differ from its source")
            for path in source.rglob("*"):
                if not path.is_symlink():
                    os.utime(path, (1, 1))
            repeat = self.directory / f"repeat-{number}{suffix}"
            state_before = snapshot(self.state)
            self.run(source, "-o", repeat, "--no-journal")
            require(snapshot(self.state) == state_before, "--no-journal still wrote persistent state")
            require(repeat.read_bytes() == data, "pack is not reproducible across mtimes")
            repeat.unlink()
            self.run(source, "-o", archive, codes=(2,))
            require(archive.read_bytes() == data, "pack overwrote an existing destination")
            dry = self.directory / f"dry-{number}{suffix}"
            before = snapshot(self.directory)
            self.run(source, "-o", dry, "--dry-run", "--json")
            require(snapshot(self.directory) == before,
                    "pack changed paths outside its archive in a dry run, or recorded one")
            require(not list(self.directory.glob(".*.pack-*.partial")), "a temporary archive was left behind")
        (source / ".env").write_bytes(b"SYNTHETIC_TOKEN=1\n")
        before = snapshot(self.directory)
        self.run(source, "-o", self.directory / "secret.tar.gz", codes=(2,))
        require(snapshot(self.directory) == before, "a refused secret had filesystem effects")
        (source / ".env").unlink()
        for secret in ("kubeconfig", ".kube/config", "prod.kubeconfig"):
            require(any(secret in name or name.endswith(secret.split(".")[-1])
                        for name in self.contract["secret_refusal"]["names"]),
                    f"{secret} is refused but not declared")
            (source / secret).parent.mkdir(exist_ok=True)
            (source / secret).write_bytes(b"apiVersion: v1\nkind: Config\n")
            before = snapshot(self.directory)
            self.run(source, "-o", self.directory / "secret.tar.gz", codes=(2,))
            require(snapshot(self.directory) == before, f"a refused {secret} had filesystem effects")
            (source / secret).unlink()
        (source / ".kube").rmdir()
        require(formats["unlisted"] == "unsupported", "unlisted formats are not refused")
        for suffix in [*formats["unsupported"], ".unknown"]:
            before = snapshot(self.directory)
            output = self.run(source, "-o", self.directory / ("unsupported" + suffix), codes=(2,))
            require("is not a name pack can write" in output.stderr.decode(),
                    f"{suffix} was not named unsupported")
            require(snapshot(self.directory) == before, "unsupported format had filesystem effects")
        require(all(name.startswith("pack-") and name.endswith(".journal")
                    for name in snapshot(self.state)) and
                len(snapshot(self.state)) == len(readers),
                "pack wrote undeclared persistent state")


# A lookup that found nothing exits 1 with status nothing_to_do, and names
# what was not found. These are the only refusal codes that status may carry.
LOOKUP_FOUND_NOTHING = ("unknown_operation", "missing_input")


class Unreached(Exception):
    """A probe could not set up the condition it needs. Reported as unproven."""


def screenshots(tree, count=3):
    """Three same-kind names: the smallest tree sweep will group and move."""
    tree.mkdir()
    for number in range(1, count + 1):
        (tree / f"Screenshot 2025-01-0{number} at 1.00.00 PM.png").write_bytes(b"synthetic payload")
    return tree


def project(tree):
    screenshots(tree)
    (tree / "Cargo.toml").write_bytes(b"[package]\n")
    return tree


def zip_archive(path, members):
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as writer:
        for name, payload in members:
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = (stat.S_IFREG | 0o600) << 16
            entry.compress_type = zipfile.ZIP_DEFLATED
            writer.writestr(entry, payload)
    return path


def needs_denied_permissions():
    if os.geteuid() == 0:
        raise Unreached("mode bits do not deny the superuser")


def garbage_journal(probe):
    """Bytes the throwaway key cannot open, under a well-formed journal name."""
    (probe.state / f"{probe.tool}-unreadable.journal").write_bytes(b"synthetic bytes, not a sealed journal")
    return probe.run("status", "--id", "unreadable", "--json", codes=(3,))


def bad_key(probe):
    """A supplied key that is not 64 hex digits gets one answer from every command."""
    tree = screenshots(probe.directory / "tree")
    arguments = ("apply", tree, "--yes", "--since", "0") if probe.tool == "sweep" else (tree,)
    return probe.run(*arguments, "--json", codes=(2,),
                     environment={**probe.environment, "ETUDE_JOURNAL_KEY": "not-a-key"})


def journal_store_is_a_file(probe):
    """The journal cannot be written, so nothing moves. It is not called unreadable."""
    tree = screenshots(probe.directory / "tree")
    before = snapshot(tree)
    blocked = probe.directory / "state-file"
    blocked.write_bytes(b"synthetic file where the journal store belongs")
    arguments = ("apply", tree, "--yes", "--since", "0") if probe.tool == "sweep" else (tree,)
    result = probe.run(*arguments, "--json", codes=(3,),
                       environment={**probe.environment, "ETUDE_STATE_DIR": str(blocked)})
    require(snapshot(tree) == before, "a failed journal write moved or left something")
    require(json.loads(result.stdout)["status"] == "refused",
            "a failed journal write that moved nothing is not refused")
    return result


def restore_into_read_only_folder(probe):
    """A journalled move, then a restore the folder's mode refuses. The restore
    stops part-way; afterwards the same command finishes it."""
    needs_denied_permissions()
    tree = screenshots(probe.directory / "tree")
    before = snapshot(tree)
    move = ("apply", tree, "--yes", "--since", "0") if probe.tool == "sweep" else (tree,)
    back = "undo" if probe.tool == "sweep" else "pop"
    probe.run(*move, "--json")
    tree.chmod(0o500)
    try:
        result = probe.run(back, tree, "--json", codes=(3,))
    finally:
        tree.chmod(0o700)
    probe.run(back, tree, "--json")
    require(snapshot(tree) == before, "an interrupted restore did not resume to the original tree")
    return result


def restore_onto_occupied_path(probe):
    """A journalled move, then a restore whose original path is now occupied.
    The occupying file is kept, the held file stays held, and the result must
    say the restore is not finished, with exit 3."""
    tree = screenshots(probe.directory / "tree")
    before = snapshot(tree)
    name = "Screenshot 2025-01-01 at 1.00.00 PM.png"
    move = ("apply", tree, "--yes", "--since", "0") if probe.tool == "sweep" else (tree,)
    back = "undo" if probe.tool == "sweep" else "pop"
    probe.run(*move, "--json")
    (tree / name).write_bytes(b"occupied restore path")
    result = probe.run(back, tree, "--json", codes=(3,))
    require(json.loads(result.stdout)["status"] == "incomplete",
            "a restore that left a file behind is not reported as incomplete")
    require((tree / name).read_bytes() == b"occupied restore path", "a restore overwrote a file")
    require(sum(path.name == name for path in tree.rglob("*")) == 2,
            "a blocked restore lost the held payload")
    (tree / name).unlink()
    probe.run(back, tree, "--json")
    require(snapshot(tree) == before, "a blocked restore did not resume to the original tree")
    return result


def sweep_unreadable_scan(probe):
    """A folder the scan cannot read at all is an error, not a plan with nothing in it."""
    needs_denied_permissions()
    tree = screenshots(probe.directory / "tree")
    tree.chmod(0)
    try:
        result = probe.run(tree, "--json", codes=(3,))
    finally:
        tree.chmod(0o700)
    require(json.loads(result.stdout)["status"] == "error",
            "a scan that could not read its folder is not reported as an error")
    return result


def stale_plan(probe):
    """Export a plan, change the tree, replay the plan with its own digest."""
    tree = screenshots(probe.directory / "tree")
    plan = probe.directory / "plan.json"
    scan = (tree, "--since", "0") if probe.tool == "sweep" else (tree,)
    exported = json.loads(probe.run(*scan, "--export-plan", plan, "--json").stdout)
    digest = exported["details"]["binding"]["plan_digest"]
    (tree / "arrived after the plan.txt").write_bytes(b"synthetic late arrival")
    before = snapshot(tree)
    replay = ("apply", "--plan", plan, "--plan-digest", digest, "--yes") if probe.tool == "sweep" \
        else ("--plan", plan, "--plan-digest", digest)
    result = probe.run(*replay, "--json", codes=(2,))
    require(snapshot(tree) == before, "a stale plan still moved files")
    return result


def sweep_propose(probe, decisions, setup=None, **overrides):
    """Export a plan, hand `sweep propose` a bad proposal, require a clean refusal.

    The proposal is built from the export's own digest, so the one fault each
    probe plants is the only thing wrong with it. A refusal must move nothing
    and must write no plan."""
    tree = screenshots(probe.directory / "tree")
    (tree / "Reading").mkdir()
    if setup:
        setup(tree)
    plan = probe.directory / "plan.json"
    exported = json.loads(probe.run(tree, "--since", "0", "--export-plan", plan, "--json").stdout)
    proposal = {"schema_version": 1, "rest": "leave", "decisions": decisions,
                "plan_digest": exported["details"]["binding"]["plan_digest"]}
    proposal.update(overrides)
    proposal_file = probe.directory / "proposal.json"
    proposal_file.write_text(json.dumps(proposal))
    out = probe.directory / "out.plan"
    before = snapshot(tree)
    result = probe.run("propose", "--plan", plan, "--plan-digest",
                       exported["details"]["binding"]["plan_digest"],
                       "--proposal", proposal_file, "--export-plan", out, "--json", codes=(2,))
    require(snapshot(tree) == before, "a refused proposal moved or changed files")
    require(not out.exists(), "a refused proposal still wrote a plan")
    return result


def sweep_unknown_item(probe):
    return sweep_propose(probe, [{"item": "i-999999", "folder": "Reading", "mode": "require_existing"}])


def sweep_item_assigned_twice(probe):
    return sweep_propose(probe, [
        {"item": "i-000000", "folder": "Reading", "mode": "require_existing"},
        {"item": "i-000000", "skip": True}])


def sweep_propose_outside_root(probe):
    return sweep_propose(probe, [{"item": "i-000000", "folder": "..", "mode": "require_existing"}])


def sweep_propose_folder_absent(probe):
    return sweep_propose(probe, [{"item": "i-000000", "folder": "Absent", "mode": "require_existing"}])


def sweep_propose_name_taken(probe):
    return sweep_propose(
        probe, [{"item": "i-000000", "folder": "Reading", "mode": "require_existing"}],
        setup=lambda tree: (tree / "Reading" / "Screenshot 2025-01-01 at 1.00.00 PM.png").write_bytes(b"x"))


def sweep_propose_other_plan(probe):
    return sweep_propose(
        probe, [{"item": "i-000000", "folder": "Reading", "mode": "require_existing"}],
        plan_digest="0" * 64)


def sweep_destination_exists(probe):
    tree = probe.directory / "tree"
    for folder in ("a", "b"):
        (tree / folder).mkdir(parents=True)
        (tree / folder / "Screenshot 2026-07-01 at 9.00.00 AM.png").write_bytes(folder.encode())
    for day in (2, 3):
        (tree / f"Screenshot 2026-07-0{day} at 9.00.00 AM.png").write_bytes(b"synthetic payload")
    return probe.run("apply", tree, "--since", "0", "--depth", "2", "--yes", "--json", codes=(2,))


def sweep_profile_missing(probe):
    tree = screenshots(probe.directory / "tree")
    return probe.run(tree, "--scheme", "existing", "--since", "0", "--json", codes=(2,))


def sweep_profile_invalid(probe):
    """A missing route folder is created by apply, so a file holding the name is the refusal."""
    (probe.state / "sweep-existing-profile.toml").write_text(
        'schema_version = 1\n[[routes]]\nextension = "xyz"\nfolder = "Name Held By A File"\n')
    tree = screenshots(probe.directory / "tree")
    (tree / "Name Held By A File").write_bytes(b"synthetic file where the route folder belongs")
    return probe.run(tree, "--scheme", "existing", "--since", "0", "--json", codes=(2,))


def sweep_profile_write_failed(probe):
    """A file stands where the profile's folder belongs: nothing moves and the reason names the profile."""
    tree = probe.directory / "tree"
    (tree / "Box").mkdir(parents=True)
    for name in ("one.bpy", "two.bpy", "three.bpy"):
        (tree / name).write_bytes(b"synthetic payload")
    before = snapshot(tree)
    blocked = probe.directory / "state-file"
    blocked.write_bytes(b"synthetic file where the profile folder belongs")
    result = probe.run("apply", tree, "--since", "0", "--map", "bpy=Box", "--save-routes", "--yes",
                       "--json", codes=(3,),
                       environment={**probe.environment, "ETUDE_STATE_DIR": str(blocked / "state")})
    require(snapshot(tree) == before, "a refused route save moved something")
    envelope = json.loads(result.stdout)
    require(envelope["status"] == "refused", "a refused route save that moved nothing is not refused")
    require(envelope["details"]["routes_saved"]["state"] == "not_saved",
            "a refused route save does not say the route was not saved")
    return result


def export_onto_a_file(probe):
    """A plan is never written over a file that is already there."""
    tree = screenshots(probe.directory / "tree")
    taken = probe.directory / "taken"
    taken.write_bytes(b"synthetic file already at the plan's path")
    scan = (tree, "--since", "0") if probe.tool == "sweep" else (tree,)
    result = probe.run(*scan, "--export-plan", taken, "--json", codes=(2,))
    require(taken.read_bytes() == b"synthetic file already at the plan's path",
            "a refused export overwrote a file")
    return result


def download_in_flight(probe):
    return probe.run(screenshots(probe.directory / "film.mp4.download"), "--json", codes=(2,))


def stash_unknown_item(probe):
    """An item id the stash does not hold is a mistake to fix, not nothing to do."""
    tree = screenshots(probe.directory / "tree")
    before = snapshot(tree)
    stashed = json.loads(probe.run(tree, "--json").stdout)["details"]["stash_id"]
    result = probe.run("pop", "--id", stashed, "--item", "item-absent", "--json", codes=(2,))
    probe.run("pop", "--id", stashed, "--json")
    require(snapshot(tree) == before, "a refused item pop changed what the stash restored")
    return result


def sweep_unsafe_input(probe):
    tree = probe.directory / "tree"
    tree.mkdir()
    for name in ("one.xyz", "two.xyz"):
        (tree / name).write_bytes(b"synthetic payload")
    before = snapshot(tree)
    result = probe.run("apply", tree, "--map", "xyz=Routed", "--no-journal", "--yes",
                       "--since", "0", "--json", codes=(2,))
    require(snapshot(tree) == before, "a refused mapped apply still moved files")
    return result


def sweep_permission_denied(probe):
    needs_denied_permissions()
    locked = probe.directory / "read-only"
    locked.mkdir()
    locked.chmod(0o500)
    try:
        return probe.run(screenshots(probe.directory / "tree"), "--since", "0",
                         "--export-plan", locked / "plan.json", "--json", codes=(3,))
    finally:
        locked.chmod(0o700)


def stash_not_due_yet(probe):
    tree = screenshots(probe.directory / "tree")
    probe.run(tree, "--for", "1d", "--json")
    held = snapshot(tree)
    result = probe.run("pop", tree, "--if-due", "--json", codes=(2,))
    require(snapshot(tree) == held, "an early pop moved files")
    probe.run("pop", tree, "--json")
    return result


def stash_unsafe_input(probe):
    tree = screenshots(probe.directory / "tree")
    (tree / "link").symlink_to(tree / "Screenshot 2025-01-01 at 1.00.00 PM.png")
    return probe.run("select", tree / "link", "--json", codes=(2,))


def pack_source(probe, name="source"):
    source = probe.directory / name
    source.mkdir()
    (source / "a.txt").write_bytes(b"synthetic payload")
    return source


def pack_destination_exists(probe):
    source = pack_source(probe)
    (probe.directory / "taken.tar.gz").write_bytes(b"not pack's")
    result = probe.run(source, "-o", probe.directory / "taken.tar.gz", "--json", codes=(2,))
    require((probe.directory / "taken.tar.gz").read_bytes() == b"not pack's", "pack replaced a destination")
    return result


def pack_output_inside_source(probe):
    source = pack_source(probe)
    result = probe.run(source, "-o", source / "self.tar", "--json", codes=(2,))
    require(not (source / "self.tar").exists(), "pack wrote inside its source")
    return result


def pack_special_file(probe):
    source = pack_source(probe)
    os.mkfifo(source / "pipe")
    return probe.run(source, "-o", probe.directory / "x.tar", "--json", codes=(2,))


def pack_secrets_found(probe):
    source = pack_source(probe)
    (source / "renamed.txt").write_bytes(b"-----BEGIN RSA PRIVATE KEY-----\nsynthetic\n")
    result = probe.run(source, "-o", probe.directory / "x.tar", "--json", codes=(2,))
    require(not (probe.directory / "x.tar").exists(), "a refused secret wrote an archive")
    return result


def pack_permission_denied(probe):
    needs_denied_permissions()
    source = pack_source(probe)
    locked = source / "locked"
    locked.mkdir()
    locked.chmod(0)
    try:
        return probe.run(source, "-o", probe.directory / "x.tar", "--json", codes=(3,))
    finally:
        locked.chmod(0o700)


def unpack_archive(probe):
    return zip_archive(probe.directory / "payload.zip", [("payload", os.urandom(200_000))])


def output_bad_key(probe):
    """unpack and pack take the key before writing: an unusable one refuses,
    and nothing is extracted, packed or left behind."""
    if probe.tool == "unpack":
        arguments = (unpack_archive(probe),)
    else:
        arguments = (pack_source(probe), "-o", probe.directory / "out.tar.gz")
    before = snapshot(probe.directory)
    result = probe.run(*arguments, "--json", codes=(2,),
                       environment={**probe.environment, "ETUDE_JOURNAL_KEY": "not-a-key"})
    require(snapshot(probe.directory) == before, "a refused key still wrote something")
    require(json.loads(result.stdout)["status"] == "refused", "an unusable key is not refused")
    return result


def output_store_unwritable(probe):
    """The key is fine and the journal store is a file. That is found before
    the work, so nothing is extracted or packed."""
    if probe.tool == "unpack":
        arguments = (unpack_archive(probe),)
    else:
        arguments = (pack_source(probe), "-o", probe.directory / "out.tar.gz")
    blocked = probe.directory / "state-file"
    blocked.write_bytes(b"synthetic file where the journal store belongs")
    before = snapshot(probe.directory)
    result = probe.run(*arguments, "--json", codes=(3,),
                       environment={**probe.environment, "ETUDE_STATE_DIR": str(blocked)})
    require(snapshot(probe.directory) == before,
            "a journal store that cannot be written still let something be written")
    require(json.loads(result.stdout)["status"] == "refused",
            "a store that cannot be written, with nothing done, is not refused")
    return result


def output_record_unwritable(probe):
    """The key and the store are fine, and the record still cannot be written
    after publication. A file size limit smaller than one record stands in for
    a disk that fills: the small output fits, the record does not. The output
    stays, and the run is not a success."""
    import resource
    limit = 2048
    if probe.tool == "unpack":
        archive = zip_archive(probe.directory / "small.zip", [("small.txt", b"abc")])
        require(archive.stat().st_size < limit, "the unsaved-record fixture is not smaller than the limit")
        made, command = probe.directory / "small" / "small.txt", [probe.binary, str(archive), "--json"]
    else:
        made = probe.directory / "out.tar.gz"
        command = [probe.binary, str(pack_source(probe)), "-o", str(made), "--json"]

    def limited():
        # An ignored signal stays ignored across exec, so a write past the
        # limit fails with an error, as a write to a full disk does.
        signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
        resource.setrlimit(resource.RLIMIT_FSIZE, (limit, limit))

    result = subprocess.run(command, cwd=probe.directory, env=probe.environment,
                            stdin=subprocess.DEVNULL, capture_output=True, timeout=30,
                            preexec_fn=limited)
    require(result.returncode == 3, f"{probe.tool}: an unsaved record exited {result.returncode}, expected 3")
    envelope = json.loads(result.stdout)
    probe.envelope(envelope)
    require(made.is_file(), "the published output was taken away without a record of it")
    require(envelope["status"] == "incomplete" and
            envelope["details"]["undo"] == {"recorded": False, "reason": "record_not_saved"} and
            envelope["recovery"]["operation"] == "" and
            not list(probe.state.glob("*.journal")) and
            not list(probe.state.glob("*.journal.tmp")),
            "an unsaved undo record was reported as a success or as an undo, or left a partial record")
    return result


def unpack_unsupported_format(probe):
    archive = probe.directory / "image.dmg"
    archive.write_bytes(b"not a supported format")
    return probe.run(archive, "--json", codes=(2,))


def unpack_size_limit_exceeded(probe):
    result = probe.run(unpack_archive(probe), "--max-size", "10", "--json", codes=(2,))
    require(not (probe.directory / "payload").exists(), "a refused extraction published a destination")
    return result


def unpack_destination_exists(probe):
    archive = unpack_archive(probe)
    (probe.directory / "payload").mkdir()
    return probe.run(archive, "--json", codes=(2,))


def unpack_unsafe_input(probe):
    archive = zip_archive(probe.directory / "escape.zip", [("../escape", b"synthetic payload")])
    result = probe.run(archive, "--json", codes=(2,))
    require(not (probe.directory.parent / "escape").exists(), "an unsafe member was extracted")
    return result


def unpack_permission_denied(probe):
    needs_denied_permissions()
    locked = probe.directory / "locked"
    locked.mkdir()
    archive = zip_archive(locked / "payload.zip", [("payload", b"synthetic payload")])
    locked.chmod(0)
    try:
        return probe.run(archive, "--json", codes=(3,))
    finally:
        locked.chmod(0o700)


def unpack_archive_unreadable(probe):
    archive = probe.directory / "damaged.zip"
    archive.write_bytes(b"not a zip at all")
    result = probe.run(archive, "--json", codes=(3,))
    require(not (probe.directory / "damaged").exists(), "an unreadable archive made a destination")
    return result


def unpack_download_in_flight(probe):
    archive = probe.directory / "payload.zip.part"
    archive.write_bytes(b"half a download")
    return probe.run(archive, "--json", codes=(2,))


def unpack_extraction_stopped(probe):
    """Stop a real extraction with SIGTERM once its private staging tree exists.
    An extraction that finishes first is a missed window, not a failure."""
    archive = zip_archive(probe.directory / "large.zip",
                          [(f"member-{number}", bytes(64 * 1024 * 1024)) for number in range(4)])
    process = subprocess.Popen(
        [probe.binary, str(archive), "--json"], cwd=probe.directory, env=probe.environment,
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    deadline = time.monotonic() + 30
    try:
        while process.poll() is None and time.monotonic() < deadline:
            if any(probe.directory.glob(".large.unpack-*.partial")):
                process.send_signal(signal.SIGTERM)
                break
            time.sleep(0.002)
        stdout, stderr = process.communicate(timeout=30)
    finally:
        if process.poll() is None:
            process.kill()
            process.communicate()
    require(probe.environment["ETUDE_JOURNAL_KEY"].encode() not in stdout + stderr,
            "a supplied key was disclosed")
    if process.returncode == 0:
        raise Unreached("the extraction finished before the signal arrived")
    require(process.returncode == 2, f"unpack: stopped extraction exited {process.returncode}, expected 2")
    probe.envelope(json.loads(stdout))
    require(not (probe.directory / "large").exists() and
            not any(probe.directory.glob(".large.unpack-*.partial")),
            "a stopped extraction left a destination or staging tree behind")
    return subprocess.CompletedProcess(process.args, process.returncode, stdout, stderr)


def sweep_same_time_records(probe):
    """Two applies whose records carry the same time: undo must not guess."""
    for name in ("first", "second"):
        probe.run("apply", screenshots(probe.directory / name), "--yes", "--since", "0", "--json")
    records = sorted(probe.state.glob("sweep-*.journal"))
    if len(records) != 2:
        raise Unreached(f"two applies left {len(records)} records")
    for record in records:
        os.utime(record, ns=(1_800_000_000_000_000_000, 1_800_000_000_000_000_000))
    result = probe.run("undo", "--json", codes=(3,))
    tied = [row["operation_id"] for row in json.loads(result.stdout)["details"]["same_time_records"]]
    require(sorted(tied) == [record.name[len("sweep-"):-len(".journal")] for record in records],
            "a tie must name every tied record")
    return result


# Real invocations for each refusal code, each on its own throwaway fixture. A
# probe returns the tool's result; the caller compares its reason with the
# contract. A code with several probes is proven only if none disagrees. Nothing here reads a tool's source or trusts a self-description.
CODE_PROBES = {
    "sweep": {
        "invalid_arguments": lambda p: p.run("apply", screenshots(p.directory / "tree"), "--json", codes=(2,)),
        "unknown_option": lambda p: p.run("--not-an-option", "--json", codes=(2,)),
        "missing_input": (lambda p: p.run(p.directory / "absent", "--json", codes=(3,)),
                          sweep_propose_folder_absent),
        "project_folder": lambda p: p.run(project(p.directory / "tree"), "--json", codes=(2,)),
        "destination_exists": (sweep_destination_exists, sweep_propose_name_taken, export_onto_a_file),
        "destination_outside_root": sweep_propose_outside_root,
        "plan_stale": (stale_plan, sweep_propose_other_plan),
        "profile_missing": sweep_profile_missing,
        "profile_invalid": sweep_profile_invalid,
        "profile_write_failed": sweep_profile_write_failed,
        "download_in_flight": download_in_flight,
        "journal_unreadable": garbage_journal,
        "journal_key_unavailable": bad_key,
        "journal_write_failed": journal_store_is_a_file,
        "journal_times_tied": sweep_same_time_records,
        "unknown_operation": tuple(
            (lambda p, command=command: p.run(command, "--id", "absent", "--json", codes=(1,)))
            for command in ("status", "undo")),
        "unknown_item": sweep_unknown_item,
        "item_assigned_twice": sweep_item_assigned_twice,
        "unsafe_input": sweep_unsafe_input,
        "permission_denied": (sweep_permission_denied, sweep_unreadable_scan),
        "operation_incomplete": (restore_into_read_only_folder, restore_onto_occupied_path),
    },
    "stash": {
        "invalid_arguments": lambda p: p.run(screenshots(p.directory / "tree"), "--for", "soon", "--json", codes=(2,)),
        "unknown_option": lambda p: p.run("--not-an-option", "--json", codes=(2,)),
        "missing_input": lambda p: p.run(p.directory / "absent", "--json", codes=(3,)),
        "project_folder": lambda p: p.run(project(p.directory / "tree"), "--json", codes=(2,)),
        "download_in_flight": download_in_flight,
        "unknown_item": stash_unknown_item,
        "destination_exists": export_onto_a_file,
        "plan_stale": stale_plan,
        "not_due_yet": stash_not_due_yet,
        "journal_unreadable": garbage_journal,
        "journal_key_unavailable": bad_key,
        "journal_write_failed": journal_store_is_a_file,
        "unknown_operation": tuple(
            (lambda p, command=command: p.run(command, "--id", "absent", "--json", codes=(1,)))
            for command in ("status", "pop", "inspect")),
        "unsafe_input": stash_unsafe_input,
        # A machine-wide path listing answers only to a terminal; stdin is closed.
        "permission_denied": lambda p: p.run("status", "--all", "--paths", "--json", codes=(2,)),
        "operation_incomplete": (restore_into_read_only_folder, restore_onto_occupied_path),
    },
    "unpack": {
        "invalid_arguments": lambda p: p.run("--list", "--json", codes=(2,)),
        "unknown_option": lambda p: p.run("--not-an-option", "--json", codes=(2,)),
        "missing_input": lambda p: p.run(p.directory / "absent.zip", "--json", codes=(3,)),
        "unsupported_format": unpack_unsupported_format,
        "size_limit_exceeded": unpack_size_limit_exceeded,
        "archive_unreadable": unpack_archive_unreadable,
        "download_in_flight": unpack_download_in_flight,
        "destination_exists": unpack_destination_exists,
        "unsafe_input": unpack_unsafe_input,
        "permission_denied": unpack_permission_denied,
        "extraction_stopped": unpack_extraction_stopped,
        "journal_key_unavailable": output_bad_key,
        "journal_write_failed": (output_store_unwritable, output_record_unwritable),
    },
    "pack": {
        "invalid_arguments": lambda p: p.run("--json", codes=(2,)),
        "unknown_option": lambda p: p.run("--not-an-option", "--json", codes=(2,)),
        "missing_input": lambda p: p.run(p.directory / "absent", "--json", codes=(3,)),
        "unsupported_format": lambda p: p.run(pack_source(p), "-o", p.directory / "x.zip", "--json", codes=(2,)),
        "destination_exists": pack_destination_exists,
        "unsafe_input": (pack_output_inside_source, pack_special_file),
        "secrets_found": pack_secrets_found,
        "permission_denied": pack_permission_denied,
        "journal_key_unavailable": output_bad_key,
        "journal_write_failed": (output_store_unwritable, output_record_unwritable),
    },
}

# Listed codes this witness cannot make a tool return, and why. Each needs an
# environment these probes do not have; the tool has a code path for it. They
# are reported by name on every run. An entry here is a gap, never a pass.
NO_PROBE = {
    "internal_error": "needs a panic or a failed terminal read; no input reaches it on purpose",
    "destination_outside_root": "needs a plan whose destination leaves its root; argument and digest checks refuse one first",
    "insufficient_space": "needs a full disk; stress scenarios 107 (sweep, stash) and 109 (unpack) fill a disk image to prove it",
    "journal_times_tied": "{tool} reaches it only through legacy or rewritten record ids, which this witness cannot seal; stash-cli's multi_batch tests write them",
    "private_copy_unopened": "needs macOS to refuse /dev/fd/N on every attempt, a race between processes this witness cannot stage; unpack's unit tests close the descriptor to prove it",
    ("pack", "insufficient_space"): "needs a full disk while the archive is written; no stress scenario fills one for pack yet",
    ("pack", "input_changed"): "needs a file to change between the walk and its read, a race this witness cannot stage",
}


def refusal_codes(tool, binary, listed, directory):
    """Make the tool return each code its contract lists, and compare.

    Proven: a real invocation returned that code with the contract's retry
    class and, where the class needs one, the contract's subject kind.
    Unproven: no probe reached it. Mismatched: a probe ran and the tool
    answered with something other than what its contract promises.
    """
    names = [row["code"] for row in listed]
    require(len(set(names)) == len(names), "contract lists a refusal code twice")
    require(set(CODE_PROBES[tool]) <= set(names),
            f"{tool}: a probe exists for a code the contract no longer lists: "
            f"{sorted(set(CODE_PROBES[tool]) - set(names))}")
    proven, unproven, mismatched = [], [], []
    for row in listed:
        code = row["code"]
        attempt = CODE_PROBES[tool].get(code)
        if attempt is None:
            why = NO_PROBE.get((tool, code), NO_PROBE.get(code, "no probe is written for it")).format(tool=tool)
            unproven.append(f"{code} ({why})")
            continue
        attempts = attempt if isinstance(attempt, tuple) else (attempt,)
        reached, missed, wrong = 0, [], []
        for number, one in enumerate(attempts):
            fixture = directory / f"{code}-{number}"
            fixture.mkdir()
            try:
                result = one(Probe(tool, binary, fixture))
                observed = json.loads(result.stdout)["reason"]
            except Unreached as unreached:
                missed.append(str(unreached))
                continue
            except AssertionError as failure:
                wrong.append(f"{code}: {failure}")
                continue
            expected = {"code": code, "retry": row["retry"]}
            actual = {"code": observed["code"], "retry": observed["retry"]}
            if row["subject_kind"] is not None:
                expected["subject.kind"] = row["subject_kind"]
                actual["subject.kind"] = observed.get("subject", {}).get("kind")
            if actual == expected:
                reached += 1
            else:
                wrong.append(f"{code}: contract promises {expected}, the tool returned {actual}")
        if wrong:
            mismatched.extend(wrong)
        elif reached:
            proven.append(code)
        else:
            unproven.append(f"{code} ({'; '.join(missed)})")
    print(f"refusal codes {tool}: {len(proven)} proven, {len(unproven)} unproven, "
          f"{len(mismatched)} mismatched, of {len(listed)} listed")
    print(f"  proven: {', '.join(proven) or 'none'}")
    for line in unproven:
        print(f"  unproven: {line}")
    for line in mismatched:
        print(f"  mismatched: {line}")
    require(not mismatched,
            f"{tool}: refusal codes disagree with the contract: " + "; ".join(mismatched))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tool", choices=("sweep", "stash", "unpack", "pack"))
    parser.add_argument("--bin", type=Path)
    parser.add_argument("--negative-controls", action="store_true")
    parser.add_argument("--network-symbols", type=Path, nargs="+", metavar="BINARY",
                        help="only the no-network symbol witness, for each BINARY "
                             "(Mach-O, dynamic ELF or static musl ELF)")
    parser.add_argument("--expect-network", action="store_true",
                        help="with --network-symbols: a control; pass only if every BINARY "
                             "is refused for linking networking code")
    arguments = parser.parse_args()
    if arguments.network_symbols:
        require(arguments.tool is None and arguments.bin is None,
                "--network-symbols takes binaries, not --tool or --bin")
        for binary in arguments.network_symbols:
            try:
                verdict = network_symbol_witness(str(binary))
            except AssertionError as error:
                require(arguments.expect_network and "links" in str(error),
                        f"{binary}: {error}")
                print(f"ok {binary}: control refused as expected: {error}")
            else:
                require(not arguments.expect_network,
                        f"{binary}: the witness accepted a binary that links networking code")
                print(f"ok {binary}: {verdict}")
        return
    require(not arguments.expect_network, "--expect-network requires --network-symbols")
    if arguments.tool is None:
        require(arguments.bin is None, "--bin requires --tool")
        for tool in ("sweep", "stash", "unpack", "pack"):
            result = subprocess.run(["python3", __file__, "--tool", tool, "--bin", str(ROOT / "target/debug" / tool)], stdin=subprocess.DEVNULL, check=False)
            require(result.returncode == 0, f"{tool} contract witness failed")
        return
    require(arguments.bin is not None, "--tool requires --bin")
    if arguments.negative_controls:
        negative_controls(arguments.tool, arguments.bin)
        print(f"ok {arguments.tool}: witness rejects unversioned schema and scope mutations")
        return
    with tempfile.TemporaryDirectory(prefix="etudes-contract-") as directory:
        probe = Probe(arguments.tool, arguments.bin, Path(directory).resolve())
        probe.query()
        probe.network()
        if arguments.tool == "unpack":
            probe.unpack()
        elif arguments.tool == "pack":
            probe.pack()
        else:
            probe.custody()
            if arguments.tool == "sweep" and sys.platform == "darwin":
                probe.tags()
    with tempfile.TemporaryDirectory(prefix="etudes-contract-codes-") as directory:
        refusal_codes(arguments.tool, arguments.bin, probe.contract["refusal_codes"],
                      Path(directory).resolve())
    print(f"ok {arguments.tool}: contract pin, scope, formats, overwrite, custody and state probes")
    print("unproven: absence of file reads, subprocess networking, and unexercised paths; "
          "no zero counter is access evidence")


if __name__ == "__main__":
    main()
