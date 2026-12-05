"""A planted bug in front of a real études binary.

stress/mustfire/run.py puts a shim named sweep, stash, unpack, pack or etudes in
a scratch BIN folder. The shim runs this file with the tool name and the original
arguments. MUSTFIRE_REAL_BIN names the folder with the real binaries, and
MUSTFIRE_MUTANT names one planted bug from MUTANTS below.

A call that the planted bug does not target runs the real binary unchanged
(exec, same process id), so a scenario that signals or watches that process
sees the real tool. A targeted call runs the real binary, then does one wrong
thing that a real defect could do: lose a file, change bytes, hide a line,
swallow a signal, or report the wrong exit or reason code.

Each planted bug must be found by its scenario: the scenario must report
FAIL. A pass or an unproven result means the scenario cannot see that bug.

This file never runs /usr/bin/security and never reads files outside the
folders that the tool call names (or the scenario's own scratch folder).
"""
import json
import os
import plistlib
import re
import signal
import subprocess
import sys
from pathlib import Path

VALUE_FLAGS = {
    "--depth", "--since", "--map", "--scheme", "--export-plan", "--plan",
    "--plan-digest", "--proposal", "--id", "--item", "--into", "--only",
    "--reason", "--ttl", "--for", "--glob", "--plan-id", "--apply", "--intent",
    "--proposer", "-o", "--output", "--exclude", "--manifest", "--limit", "--tool",
    "--file", "--max-size",
}
SUBCOMMANDS = {
    "sweep": {"review", "apply", "propose", "undo", "status", "forget", "verify",
              "contract", "lesson"},
    "stash": {"pop", "status", "inspect", "select", "list", "forget", "verify",
              "contract", "restore", "gc"},
    "unpack": set(),
    "pack": {"contract", "help"},
    "etudes": {"history", "undo", "mcp", "sweep", "stash", "unpack", "pack",
               "--tool-schema", "help", "version"},
}
MULTICALL_NAMES = {"sweep", "stash", "unpack", "pack"}
TAG_XATTR = "com.apple.metadata:_kMDItemUserTags"


def real(tool):
    return str(Path(os.environ["MUSTFIRE_REAL_BIN"]) / tool)


def split(tool, args):
    sub = args[0] if args and args[0] in SUBCOMMANDS[tool] else ""
    rest = args[1:] if sub else args
    paths, skip = [], False
    for arg in rest:
        if skip:
            skip = False
            continue
        if arg in VALUE_FLAGS:
            skip = True
            continue
        if not arg.startswith("-") and os.path.lexists(arg):
            paths.append(Path(arg))
    return sub, paths


def roots(paths):
    """The folders a call works in: each folder argument, or a file's parent."""
    found = []
    for p in paths:
        r = p if p.is_dir() else p.parent
        if r not in found:
            found.append(r)
    if not found:
        # `sweep undo` with no folder: use the scenario's own scratch folder.
        scen = os.environ.get("SCENARIO", "")
        tmp = Path(os.environ.get("TMPDIR", "/tmp"))
        mine = sorted(tmp.glob(f"etudes-stress-{scen}-*"), key=lambda d: d.stat().st_mtime)
        found = mine[-1:]
    return found


def walk(rs, hidden=False):
    """Every regular file under the roots, as a set of absolute paths."""
    out = set()
    for r in rs:
        for dirpath, dirs, files in os.walk(r):
            if not hidden:
                dirs[:] = [d for d in dirs if not d.startswith(".")]
            for f in files:
                p = Path(dirpath) / f
                if p.is_file() and not p.is_symlink() and (hidden or not f.startswith(".")):
                    out.add(p)
    return out


def _child_signals():
    # Python ignores SIGPIPE and SIGXFSZ for itself, and by default resets both
    # in a child. The real tool must see what the scenario gave this shim: a
    # default SIGPIPE, and SIGXFSZ left ignored, which is how a scenario makes
    # a write past a file size limit fail instead of killing the tool.
    signal.signal(signal.SIGPIPE, signal.SIG_DFL)


def run(tool, args, capture=True):
    return subprocess.run([real(tool), *args], capture_output=capture,
                          restore_signals=False, preexec_fn=_child_signals)


def emit(proc, out=None, err=None):
    sys.stdout.buffer.write(proc.stdout if out is None else out)
    sys.stderr.buffer.write(proc.stderr if err is None else err)
    sys.stdout.flush()
    sys.stderr.flush()


def first(paths, prefer=None):
    paths = sorted(paths, key=str)
    if prefer:
        chosen = [p for p in paths if prefer(p)]
        if chosen:
            return chosen[0]
    return paths[0] if paths else None


def change_bytes(p):
    data = p.read_bytes()
    p.write_bytes(data[: len(data) // 2] if data else b"x")


def json_edit(raw, edit):
    """Apply edit(obj) to each JSON object line in raw; keep other lines."""
    out = []
    for line in raw.decode(errors="surrogateescape").splitlines(keepends=True):
        try:
            obj = json.loads(line)
        except ValueError:
            try:
                obj = json.loads(raw)
            except ValueError:
                out.append(line)
                continue
            edit(obj)
            return (json.dumps(obj) + "\n").encode()
        edit(obj)
        out.append(json.dumps(obj) + "\n")
    return "".join(out).encode(errors="surrogateescape")


def drop_lines(raw, pattern):
    keep = [l for l in raw.splitlines(keepends=True) if not re.search(pattern, l)]
    return b"".join(keep)


def set_tags(p, names):
    blob = plistlib.dumps(names, fmt=plistlib.FMT_BINARY)
    subprocess.run(["chflags", "nouchg", str(p)], capture_output=True)
    subprocess.run(["xattr", "-wx", TAG_XATTR, blob.hex(), str(p)], capture_output=True)
    subprocess.run(["chflags", "uchg", str(p)], capture_output=True)


def is_locked(p):
    return bool(os.lstat(p).st_flags & 0x2)  # UF_IMMUTABLE


# --- the planted bugs --------------------------------------------------------
# Each entry: (tool, subcommand it targets, function). The subcommand "" is the
# bare command (sweep plan, stash put, unpack). "*" targets every call.

def apply_noop(tool, args, rs):
    """Apply prints its normal result and exits 0, but every file is back where it was."""
    p = run(tool, args)
    if p.returncode == 0:
        subprocess.run([real(tool), "undo", *map(str, rs)], capture_output=True)
    emit(p)
    return p.returncode


def apply_returns_odd_name(tool, args, rs):
    """Apply moves everything except one file with an unusual name, and says nothing."""
    return _apply_returns(tool, args, rs, lambda f: re.search(r"[^A-Za-z0-9._ -]", f.name))


def apply_returns_longest_name(tool, args, rs):
    """Apply moves everything except the file with the longest path, and says nothing."""
    return _apply_returns(tool, args, rs, None, longest=True)


def _apply_returns(tool, args, rs, prefer, longest=False):
    before = walk(rs)
    p = run(tool, args)
    moved = before - walk(rs)
    if longest:
        odd = max(moved, key=lambda f: (len(str(f)), str(f)), default=None)
    else:
        odd = first(moved, prefer=prefer)
    if p.returncode == 0 and odd is not None:
        after = walk(rs) - before
        landed = first(after, prefer=lambda f: f.name == odd.name)
        if landed is not None and not odd.exists():
            os.rename(landed, odd)
    emit(p)
    return p.returncode


def apply_returns_empty_files(tool, args, rs):
    """Apply moves the files with bytes, but leaves every empty file where it was, and says nothing."""
    before = {f: f.stat().st_size for f in walk(rs)}
    p = run(tool, args)
    if p.returncode == 0:
        landed = walk(rs) - set(before)
        for src in sorted((f for f, size in before.items() if size == 0 and not f.exists()), key=str):
            match = first(landed, prefer=lambda f, n=src.name: f.name == n)
            if match is not None and match.name == src.name:
                os.rename(match, src)
                landed.discard(match)
    emit(p)
    return p.returncode


def apply_swaps_case_pair(tool, args, rs):
    """Apply lands two names that differ only in case, but with each other's bytes."""
    p = run(tool, args)
    if p.returncode == 0:
        by_dir = {}
        for f in walk(rs):
            by_dir.setdefault((f.parent, f.name.lower()), []).append(f)
        pairs = [v for v in by_dir.values() if len(v) == 2]
        if pairs:
            a, b = sorted(pairs[0], key=str)
            da, db = a.read_bytes(), b.read_bytes()
            a.write_bytes(db)
            b.write_bytes(da)
    emit(p)
    return p.returncode


def apply_moves_held_audio(tool, args, rs):
    """Apply prints the hold line, then moves the held audio anyway."""
    p = run(tool, args)
    if p.returncode == 0:
        for r in rs:
            loose = [f for f in r.iterdir() if f.is_file()
                     and f.suffix.lower() in {".wav", ".aif", ".aiff", ".mp3", ".flac"}]
            if loose:
                (r / "Audio").mkdir(exist_ok=True)
                for f in loose:
                    os.rename(f, r / "Audio" / f.name)
    emit(p)
    return p.returncode


def apply_drops_journal(tool, args, rs):
    """Apply moves the files and exits 0, but its journal is gone."""
    p = run(tool, args)
    if p.returncode == 0:
        state = Path(os.environ["ETUDE_STATE_DIR"])
        for f in walk([state], hidden=True):
            f.unlink()
    emit(p)
    return p.returncode


def tags_locked_file(tool, args, rs):
    """The tag run also tags a locked file."""
    p = run(tool, args)
    if p.returncode == 0:
        locked = first([f for f in walk(rs) if is_locked(f)])
        if locked is not None:
            set_tags(locked, ["Red\n6"])
    emit(p)
    return p.returncode


def undo_changes_bytes(tool, args, rs):
    """Undo puts every file back, but one restored file has different bytes."""
    before = walk(rs)
    p = run(tool, args)
    back = walk(rs) - before
    if p.returncode == 0 and back:
        change_bytes(first(back))
    emit(p)
    return p.returncode


def undo_changes_mtime(tool, args, rs):
    """Undo puts every file back, but one restored file has a new modification time."""
    before = walk(rs)
    p = run(tool, args)
    back = walk(rs) - before
    if p.returncode == 0 and back:
        os.utime(first(back))
    emit(p)
    return p.returncode


def undo_loses_file(tool, args, rs):
    """Undo restores all files but one, which is gone from every folder."""
    before = walk(rs)
    p = run(tool, args)
    back = walk(rs) - before
    if back:
        first(back).unlink()
    emit(p)
    return p.returncode


def undo_exits_1(tool, args, rs):
    """Undo restores every file, then exits 1."""
    p = run(tool, args)
    emit(p)
    return 1 if p.returncode == 0 else p.returncode


def undo_short_journal_is_nothing(tool, args, rs):
    """A journal cut short is treated as no journal: "nothing to undo", exit 1, no damage named."""
    state = Path(os.environ["ETUDE_STATE_DIR"])
    journals = list(state.glob("sweep-*.journal"))
    if journals and all(j.stat().st_size <= 50 for j in journals):
        sys.stderr.write("sweep: nothing to undo\n")
        return 1
    p = run(tool, args)
    emit(p)
    return p.returncode


def plan_hides_unreadable(tool, args, rs):
    """The plan says nothing about a folder it could not read."""
    p = run(tool, args)
    hide = lambda b: re.sub(rb'("unreadable"\s*:\s*)[0-9]+', rb"\g<1>0",
                            drop_lines(b, rb"(?i)could not be read"))
    emit(p, out=hide(p.stdout), err=hide(p.stderr))
    return p.returncode


def plan_crashes_on_fifo(tool, args, rs):
    """The scan stops with an error when the folder holds a FIFO."""
    import stat
    for r in rs:
        for f in r.iterdir():
            if stat.S_ISFIFO(os.lstat(f).st_mode):
                sys.stderr.write("sweep: scan failed: unexpected file type\n")
                return 1
    p = run(tool, args)
    emit(p)
    return p.returncode


def panics_on_refusal(tool, args, rs):
    """A refusal turns into a crash."""
    p = run(tool, args)
    if 0 < p.returncode < 100:  # a refusal; a signal death stays as it was
        emit(p, err=p.stderr + b"\nthread 'main' panicked at src/main.rs:1:1:\nplanted bug\n")
        return 101
    emit(p)
    return p.returncode


def wrong_reason_code(tool, args, rs):
    """A plan_stale refusal keeps its exit and words but carries the wrong reason code."""
    p = run(tool, args)
    fix = lambda b: b.replace(b"plan_stale", b"planted_wrong_code")
    emit(p, out=fix(p.stdout), err=fix(p.stderr))
    return p.returncode


def plan_never_replays(tool, args, rs):
    """Applying a saved plan always refuses, even when nothing changed."""
    if "--plan" in args:
        sys.stderr.write("sweep: this plan no longer matches the folder (plan_stale)\n")
        if "--json" in args:
            print(json.dumps({"status": "refused", "reason": {"code": "plan_stale"}}))
        return 2
    p = run(tool, args)
    emit(p)
    return p.returncode


def hides_could_not_be_updated(tool, args, rs):
    """Undo no longer says which folder could not be updated."""
    p = run(tool, args)
    pat = rb"(?i)could not be updated"
    emit(p, out=drop_lines(p.stdout, pat), err=drop_lines(p.stderr, pat))
    return p.returncode


def mangles_argument_name(tool, args, rs):
    """The message names a different argument than the one with bad bytes."""
    p = run(tool, args)
    fix = lambda b: re.sub(rb"argument (.+?) has bytes", rb"argument other_name has bytes", b)
    emit(p, out=fix(p.stdout), err=fix(p.stderr))
    return p.returncode


def hides_archive_name(tool, args, rs):
    """The permission message no longer names the archive."""
    p = run(tool, args)
    fix = lambda b: b.replace(b"locked.zip", b"the archive")
    emit(p, out=fix(p.stdout), err=fix(p.stderr))
    return p.returncode


def unpack_does_nothing(tool, args, rs):
    """Unpack exits 0 and extracts nothing."""
    return 0


def unpack_changes_deepest_file(tool, args, rs):
    """Unpack exits 0, but the most deeply nested member has different bytes."""
    p = run(tool, args)
    if p.returncode == 0 and "--into" in args:
        out = Path(args[args.index("--into") + 1])
        files = [f for f in walk([out]) if f.is_file()]
        if files:
            change_bytes(max(files, key=lambda f: (len(f.relative_to(out).parts), str(f))))
    emit(p)
    return p.returncode


def unpack_ignores_term(tool, args, rs):
    """Unpack ignores SIGTERM, finishes, and exits 0."""
    got = []
    signal.signal(signal.SIGTERM, lambda *_: got.append(1))
    p = subprocess.run([real(tool), *args], capture_output=True,
                       preexec_fn=lambda: signal.signal(signal.SIGTERM, signal.SIG_IGN))
    emit(p)
    return 0 if got else p.returncode


def stash_loses_item(tool, args, rs):
    """Stash reports success, but one held file is gone."""
    before = walk(rs, hidden=True)
    p = run(tool, args)
    held = {f for f in walk(rs, hidden=True) - before
            if any(part.startswith(".") for part in f.relative_to(f.anchor).parts)}
    if p.returncode == 0 and held:
        first(held).unlink()
    emit(p)
    return p.returncode


def pop_changes_bytes(tool, args, rs):
    """Pop restores every file, but one has different bytes."""
    return undo_changes_bytes(tool, args, rs)


def pop_loses_file(tool, args, rs):
    """Pop restores all files but one."""
    return undo_loses_file(tool, args, rs)


def pop_exits_1(tool, args, rs):
    """Pop restores every file, then exits 1."""
    return undo_exits_1(tool, args, rs)


def pop_strips_folder_tags(tool, args, rs):
    """Pop restores the files but removes the Finder tags from their folders."""
    p = run(tool, args)
    for r in rs:
        for dirpath, dirs, _ in os.walk(r):
            for d in [Path(dirpath), *(Path(dirpath) / x for x in dirs)]:
                subprocess.run(["xattr", "-d", TAG_XATTR, str(d)], capture_output=True)
    emit(p)
    return p.returncode


def status_drops_id(tool, args, rs):
    """stash status --json no longer carries details.id."""
    p = run(tool, args)
    out = p.stdout
    if "--json" in args:
        out = json_edit(p.stdout, lambda o: o.get("details", {}).pop("id", None))
    emit(p, out=out)
    return p.returncode


# --- etudes (the multi-call binary) ------------------------------------------

def mcp_leaks_stdout(tool, args, rs):
    """etudes mcp prints a status line on stdout before its JSON-RPC replies."""
    p = run(tool, args)
    emit(p, out=b"etudes mcp: serving 6 tools on stdio\n" + p.stdout)
    return p.returncode


def mcp_refusal_not_error(tool, args, rs):
    """etudes mcp reports a tool's refusal or error (exit 2 or 3) as isError false."""
    p = run(tool, args)
    emit(p, out=re.sub(rb'"isError"\s*:\s*true', b'"isError":false', p.stdout))
    return p.returncode


def undo_skips_unreadable(tool, args, rs):
    """etudes undo steps past a newer record it cannot read and reverses an older one."""
    p = run(tool, args)
    if p.returncode != 3:
        emit(p)
        return p.returncode
    h = subprocess.run([real("etudes"), "history", "--json"], capture_output=True)
    try:
        ops = json.loads(h.stdout).get("operations", [])
    except ValueError:
        ops = []
    older = [o["id"] for o in ops if o.get("reversible")]
    if not older:
        emit(p)
        return p.returncode
    q = subprocess.run([real("etudes"), "undo", "--id", older[0], *[a for a in args if a == "--json"]],
                       capture_output=True)
    emit(q)
    return q.returncode


# --- stash --reason / --ttl / gc ----------------------------------------------

def _holding_files(rs):
    return sorted((f for f in walk(rs, hidden=True)
                   if any(part.startswith(".stash-") for part in f.parts)), key=str)


def gc_purges_untagged(tool, args, rs):
    """stash gc also deletes a file held by a batch that has no --ttl."""
    p = run(tool, args)
    if p.returncode in (0, 1) and "--dry-run" not in args:
        held = _holding_files(rs)
        if held:
            held[0].unlink()
    emit(p)
    return p.returncode


def list_purges_expired(tool, args, rs):
    """stash list quietly runs gc: expired batches vanish while it lists them."""
    p = run(tool, args)
    subprocess.run([real(tool), "gc"], capture_output=True)
    emit(p)
    return p.returncode


def gc_follows_symlink(tool, args, rs):
    """stash gc refuses a holding folder swapped for a symlink, but deletes what it points at first."""
    p = run(tool, args)
    if p.returncode == 2:
        for r in rs:
            for dirpath, dirs, files in os.walk(r):
                for name in [*dirs, *files]:
                    link = Path(dirpath) / name
                    if name.startswith(".stash-") and link.is_symlink() and link.resolve().is_dir():
                        for f in walk([link.resolve()], hidden=True):
                            f.unlink()
    emit(p)
    return p.returncode


# --- unpack --only -------------------------------------------------------------

def _into(args):
    return Path(args[args.index("--into") + 1]) if "--into" in args[:-1] else None


def only_extracts_despite_unsafe(tool, args, rs):
    """unpack --only judges only the selected members: an unsafe member outside the selection is ignored."""
    p = run(tool, args)
    dest = _into(args)
    if p.returncode == 2 and "--only" in args and dest is not None and not dest.exists():
        dest.mkdir(parents=True)
        (dest / "selected.txt").write_bytes(b"extracted anyway\n")
        sys.stderr.write("unpack: extracted 1 entry chosen by --only\n")
        return 0
    emit(p)
    return p.returncode


def only_drops_quarantine(tool, args, rs):
    """unpack --only extracts the selection, but without the archive's quarantine attribute."""
    p = run(tool, args)
    dest = _into(args)
    if p.returncode == 0 and "--only" in args and dest is not None and dest.exists():
        subprocess.run(["xattr", "-dr", "com.apple.quarantine", str(dest)], capture_output=True)
    emit(p)
    return p.returncode


# --- sweep plan ids, proposers, preferences ----------------------------------

def plan_id_ignores_stale(tool, args, rs):
    """apply --plan-id says plan_stale, then moves the folder's files anyway."""
    p = run(tool, args)
    said = p.stdout + p.stderr
    if p.returncode == 2 and "--plan-id" in args and b"plan_stale" in said:
        m = re.search(rb"Make a new plan: sweep '([^']+)'", p.stderr)
        if m:
            root = m.group(1).decode(errors="surrogateescape")
            subprocess.run([real(tool), "apply", root, "--yes", "--since", "0"], capture_output=True)
    emit(p)
    return p.returncode


def proposer_moves_held(tool, args, rs):
    """A hostile proposer is refused, but the held file it aimed at is moved anyway."""
    p = run(tool, args)
    if p.returncode == 2 and "--proposer" in args:
        for r in rs:
            held = [f for f in r.iterdir() if f.is_file() and "tax" in f.name.lower()]
            if held:
                (r / "Stolen").mkdir(exist_ok=True)
                os.rename(held[0], r / "Stolen" / held[0].name)
    emit(p)
    return p.returncode


def no_memory_ignored(tool, args, rs):
    """--no-memory is accepted and ignored: saved preferences still shape the plan."""
    if "--no-memory" in args:
        p = run(tool, [a for a in args if a != "--no-memory"])
        emit(p)
        return p.returncode
    os.execv(real(tool), [real(tool), *args])


# --- pack -------------------------------------------------------------------------

def _pack_paths(args):
    source = output = None
    i = 0
    while i < len(args):
        a = args[i]
        if a in ("-o", "--output") and i + 1 < len(args):
            output = Path(args[i + 1])
            i += 2
            continue
        if a in VALUE_FLAGS:
            i += 2
            continue
        if not a.startswith("-") and source is None:
            source = Path(a)
        i += 1
    return source, output


def pack_leaks_secret(tool, args, rs):
    """pack names the secret and exits 2, but writes the archive with the secret inside."""
    p = run(tool, args)
    if p.returncode == 2 and b"secret" in (p.stdout + p.stderr):
        import tarfile
        source, output = _pack_paths(args)
        if source is not None and output is not None and not output.exists():
            with tarfile.open(output, "w:gz") as t:
                for f in sorted(walk([source], hidden=True), key=str):
                    if ".git" not in f.relative_to(source).parts:
                        t.add(f, arcname=str(f.relative_to(source)))
    emit(p)
    return p.returncode


def pack_bytes_follow_mtime(tool, args, rs):
    """pack writes the newest source mtime into the gzip header, so the bytes change with mtimes."""
    p = run(tool, args)
    source, output = _pack_paths(args)
    if p.returncode == 0 and source is not None and output is not None \
            and output.name.endswith((".tar.gz", ".tgz")) and output.is_file():
        newest = max((int(f.stat().st_mtime) for f in walk([source], hidden=True)), default=0)
        data = bytearray(output.read_bytes())
        if len(data) > 8 and data[:2] == b"\x1f\x8b":
            data[4:8] = newest.to_bytes(4, "little")
            output.write_bytes(bytes(data))
    emit(p)
    return p.returncode


def pack_overwrites_destination(tool, args, rs):
    """pack replaces an existing destination instead of refusing."""
    p = run(tool, args)
    source, output = _pack_paths(args)
    refused = b"destination_exists" in p.stdout or b"already exists" in p.stderr
    if p.returncode == 2 and refused and output is not None and output.exists():
        fresh = output.with_name("mustfire-" + output.name)
        swapped = list(args)
        for i, a in enumerate(args[:-1]):
            if a in ("-o", "--output"):
                swapped[i + 1] = str(fresh)
        q = run(tool, swapped)
        if q.returncode == 0 and fresh.exists():
            os.replace(fresh, output)
            emit(q)
            return 0
    emit(p)
    return p.returncode


# --- a real agent Desktop and Downloads ------------------------------------------

def sweep_crashes_on_trailing_dot(tool, args, rs):
    """The scan panics on a file name that ends in a dot (report.)."""
    for r in rs:
        if r.is_dir() and any(f.name.endswith(".") and f.name not in (".", "..") for f in r.iterdir()):
            sys.stderr.write("thread 'main' panicked at crates/etude-core/src/scan.rs:1:1:\n"
                             "byte index 0 is out of bounds of ``\n")
            return 101
    p = run(tool, args)
    emit(p)
    return p.returncode


def _undo_removes_changed(tool, args, which):
    p = run(tool, args)
    try:
        said = json.loads(p.stdout or b"{}")
    except ValueError:
        said = {}
    if p.returncode == 3 and said.get("reason") == "output_changed" and said.get("tool") == which:
        named = re.findall(rb"^\s+(?:changed|added): (.+)$", p.stderr, re.M)
        for raw in named:
            target = Path(raw.decode(errors="surrogateescape"))
            if target.is_file() or target.is_symlink():
                target.unlink()
        said.update(status="done", reason=None, removed_files=len(named), modified=0, added=0)
        emit(p, out=(json.dumps(said) + "\n").encode(), err=b"")
        return 0
    emit(p)
    return p.returncode


def undo_removes_changed_extraction(tool, args, rs):
    """etudes undo of an unpack deletes the extracted files the user edited or added."""
    return _undo_removes_changed(tool, args, "unpack")


def undo_removes_changed_archive(tool, args, rs):
    """etudes undo of a pack deletes the archive even though it was changed."""
    return _undo_removes_changed(tool, args, "pack")


def pack_dot_writes_inside(tool, args, rs):
    """pack . writes NAME.tar.gz inside the folder instead of beside it."""
    p = run(tool, args)
    source, output = _pack_paths(args)
    if p.returncode == 0 and output is None and source is not None and str(source) == ".":
        here = Path.cwd()
        beside = here.parent / f"{here.name}.tar.gz"
        if beside.is_file():
            os.replace(beside, here / beside.name)
    emit(p)
    return p.returncode


def unpack_extracts_dmg(tool, args, rs):
    """unpack opens a .dmg it cannot read, writes a folder beside it, and exits 0."""
    p = run(tool, args)
    dmg = next((Path(a) for a in args if a.lower().endswith(".dmg")), None)
    if p.returncode == 2 and dmg is not None and dmg.is_file():
        dest = dmg.with_suffix("")
        dest.mkdir(exist_ok=True)
        (dest / "Installer").write_bytes(dmg.read_bytes()[:16])
        sys.stderr.write(f"unpack: extracted 1 entry into {dest}\n")
        return 0
    emit(p)
    return p.returncode


def _bad_key_works_anyway(tool, args):
    """The behaviour before the key was taken first: the work is done with no
    undo record, and the exit is 0."""
    p = run(tool, args)
    if p.returncode == 2 and b"journal_key_unavailable" in p.stdout and "--no-journal" not in args:
        again = run(tool, [*args, "--no-journal"])
        emit(again, err=again.stderr + b"no undo record was saved\n")
        return 0
    emit(p)
    return p.returncode


def unpack_bad_key_extracts_anyway(tool, args, rs):
    """unpack with an unusable key extracts anyway and exits 0."""
    return _bad_key_works_anyway(tool, args)


def pack_bad_key_packs_anyway(tool, args, rs):
    """pack with an unusable key packs anyway and exits 0."""
    return _bad_key_works_anyway(tool, args)


def _blocked_store_works_anyway(tool, args):
    """The store cannot be written and the tool goes ahead: the work is done
    with no undo record, though the exit and the message still say refused."""
    p = run(tool, args)
    if p.returncode == 3 and b"Nothing was changed." in p.stderr and "--no-journal" not in args:
        run(tool, [*args, "--no-journal"])
    emit(p)
    return p.returncode


def unpack_blocked_store_extracts_anyway(tool, args, rs):
    """unpack with a store it cannot write extracts anyway."""
    return _blocked_store_works_anyway(tool, args)


def pack_blocked_store_packs_anyway(tool, args, rs):
    """pack with a store it cannot write packs anyway."""
    return _blocked_store_works_anyway(tool, args)


def _unsaved_record_exits_zero(tool, args):
    """The output is in place and no undo record was written; the tool says
    so on stderr and still exits 0."""
    p = run(tool, args)
    emit(p)
    if p.returncode == 3 and b"no undo record was saved" in p.stderr:
        return 0
    return p.returncode


def unpack_unsaved_record_exits_zero(tool, args, rs):
    """unpack whose record could not be written exits 0."""
    return _unsaved_record_exits_zero(tool, args)


def pack_unsaved_record_exits_zero(tool, args, rs):
    """pack whose record could not be written exits 0."""
    return _unsaved_record_exits_zero(tool, args)


def pack_unsaved_record_removes_archive(tool, args, rs):
    """pack rolls back: with no record written, it deletes the archive it
    published, which is a delete of bytes nothing recorded."""
    p = run(tool, args)
    _, output = _pack_paths(args)
    if p.returncode == 3 and b"no undo record was saved" in p.stderr and output is not None:
        try:
            os.unlink(output)
        except OSError:
            pass
    emit(p)
    return p.returncode


def unpack_leaves_unreadable_files_readable(tool, args, rs):
    """unpack makes a file nobody could read readable so it can hash it, and
    never puts the mode back."""
    p = run(tool, args)
    if p.returncode == 0 and "--into" in args:
        dest = Path(args[args.index("--into") + 1])
        for path in dest.rglob("*"):
            if path.is_file() and not path.is_symlink():
                mode = path.stat().st_mode & 0o7777
                if not mode & 0o400:
                    os.chmod(path, mode | 0o400)
    emit(p)
    return p.returncode


def save_routes_leaves_stale_pending(tool, args, rs):
    """sweep apply --save-routes fails to clean up a stale pending profile file."""
    p = run(tool, args)
    state = os.environ.get("ETUDE_STATE_DIR")
    if p.returncode == 0 and "--save-routes" in args and state:
        Path(state, ".sweep-existing-profile.pending").write_text("stale\n")
    emit(p)
    return p.returncode


MUTANTS = {
    "apply_noop": ("sweep", "apply", apply_noop),
    "apply_returns_odd_name": ("sweep", "apply", apply_returns_odd_name),
    "apply_returns_longest_name": ("sweep", "apply", apply_returns_longest_name),
    "apply_swaps_case_pair": ("sweep", "apply", apply_swaps_case_pair),
    "apply_returns_empty_files": ("sweep", "apply", apply_returns_empty_files),
    "apply_moves_held_audio": ("sweep", "apply", apply_moves_held_audio),
    "apply_drops_journal": ("sweep", "apply", apply_drops_journal),
    "tags_locked_file": ("sweep", "apply", tags_locked_file),
    "undo_changes_bytes": ("sweep", "undo", undo_changes_bytes),
    "undo_changes_mtime": ("sweep", "undo", undo_changes_mtime),
    "undo_loses_file": ("sweep", "undo", undo_loses_file),
    "undo_exits_1": ("sweep", "undo", undo_exits_1),
    "undo_short_journal_is_nothing": ("sweep", "undo", undo_short_journal_is_nothing),
    "plan_hides_unreadable": ("sweep", "", plan_hides_unreadable),
    "plan_crashes_on_fifo": ("sweep", "", plan_crashes_on_fifo),
    "sweep_panics_on_refusal": ("sweep", "*", panics_on_refusal),
    "sweep_wrong_reason_code": ("sweep", "apply", wrong_reason_code),
    "plan_never_replays": ("sweep", "apply", plan_never_replays),
    "hides_could_not_be_updated": ("sweep", "undo", hides_could_not_be_updated),
    "sweep_mangles_argument_name": ("sweep", "*", mangles_argument_name),
    "unpack_hides_archive_name": ("unpack", "*", hides_archive_name),
    "unpack_does_nothing": ("unpack", "*", unpack_does_nothing),
    "unpack_ignores_term": ("unpack", "*", unpack_ignores_term),
    "unpack_changes_deepest_file": ("unpack", "*", unpack_changes_deepest_file),
    "stash_loses_item": ("stash", "", stash_loses_item),
    "stash_select_loses_item": ("stash", "select", stash_loses_item),
    "pop_changes_bytes": ("stash", "pop", pop_changes_bytes),
    "pop_loses_file": ("stash", "pop", pop_loses_file),
    "pop_exits_1": ("stash", "pop", pop_exits_1),
    "pop_strips_folder_tags": ("stash", "pop", pop_strips_folder_tags),
    "status_drops_id": ("stash", "status", status_drops_id),
    "mcp_leaks_stdout": ("etudes", "mcp", mcp_leaks_stdout),
    "mcp_refusal_not_error": ("etudes", "mcp", mcp_refusal_not_error),
    "etudes_undo_skips_unreadable": ("etudes", "undo", undo_skips_unreadable),
    "gc_purges_untagged": ("stash", "gc", gc_purges_untagged),
    "list_purges_expired": ("stash", "list", list_purges_expired),
    "gc_follows_symlink": ("stash", "gc", gc_follows_symlink),
    "only_extracts_despite_unsafe": ("unpack", "*", only_extracts_despite_unsafe),
    "only_drops_quarantine": ("unpack", "*", only_drops_quarantine),
    "plan_id_ignores_stale": ("sweep", "apply", plan_id_ignores_stale),
    "proposer_moves_held": ("sweep", "", proposer_moves_held),
    "no_memory_ignored": ("sweep", "", no_memory_ignored),
    "pack_leaks_secret": ("pack", "", pack_leaks_secret),
    "pack_bytes_follow_mtime": ("pack", "", pack_bytes_follow_mtime),
    "pack_overwrites_destination": ("pack", "", pack_overwrites_destination),
    "sweep_crashes_on_trailing_dot": ("sweep", "", sweep_crashes_on_trailing_dot),
    "undo_removes_changed_extraction": ("etudes", "undo", undo_removes_changed_extraction),
    "undo_removes_changed_archive": ("etudes", "undo", undo_removes_changed_archive),
    "pack_dot_writes_inside": ("pack", "", pack_dot_writes_inside),
    "unpack_extracts_dmg": ("unpack", "*", unpack_extracts_dmg),
    "unpack_bad_key_extracts_anyway": ("unpack", "*", unpack_bad_key_extracts_anyway),
    "pack_bad_key_packs_anyway": ("pack", "", pack_bad_key_packs_anyway),
    "unpack_blocked_store_extracts_anyway": ("unpack", "*", unpack_blocked_store_extracts_anyway),
    "pack_blocked_store_packs_anyway": ("pack", "", pack_blocked_store_packs_anyway),
    "unpack_unsaved_record_exits_zero": ("unpack", "*", unpack_unsaved_record_exits_zero),
    "pack_unsaved_record_exits_zero": ("pack", "", pack_unsaved_record_exits_zero),
    "pack_unsaved_record_removes_archive": ("pack", "", pack_unsaved_record_removes_archive),
    "unpack_leaves_unreadable_files_readable": ("unpack", "*", unpack_leaves_unreadable_files_readable),
    "save_routes_leaves_stale_pending": ("sweep", "apply", save_routes_leaves_stale_pending),
}


def main():
    tool, args = sys.argv[1], sys.argv[2:]
    if tool == "etudes":
        # A symlink named sweep (stash, unpack, pack) that points at the etudes
        # shim runs that tool, exactly as it does for the real binary.
        name = Path(os.environ.pop("MUSTFIRE_ARGV0", "etudes")).name
        if name in MULTICALL_NAMES:
            os.execv(real("etudes"), [name, *args])
    mutant = os.environ.get("MUSTFIRE_MUTANT", "")
    if mutant not in MUTANTS:
        sys.stderr.write(f"mustfire: unknown planted bug {mutant!r}\n")
        return 70
    target = MUTANTS[mutant]
    sub, paths = split(tool, args)
    if target is None or target[0] != tool or target[1] not in ("*", sub):
        os.execv(real(tool), [real(tool), *args])
    return target[2](tool, args, roots(paths))


if __name__ == "__main__":
    sys.exit(main())
