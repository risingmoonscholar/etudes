#!/usr/bin/env python3
"""Exercise stash/pop and sweep/undo on a provisioned vfat or exFAT mount.

Run as a normal user. Supply an empty writable mount whose *parent* is
a disposable writable folder on a different filesystem, and a binary folder.
"""
import json
import os
from pathlib import Path
import secrets
import signal
import subprocess
import sys
import tempfile


# Stop the actual binary at a sync boundary, after the sync succeeds.
# The final directory barrier runs after exclusive publication and before unlink.
SYNC_HOOK = r"""
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <limits.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/xattr.h>
#include <unistd.h>
int fsync(int fd) {
    int (*sync_file)(int) = dlsym(RTLD_NEXT, "fsync");
    int result = sync_file(fd);
    if (result != 0) return result;
    char proc[64], path[PATH_MAX];
    snprintf(proc, sizeof proc, "/proc/self/fd/%d", fd);
    ssize_t n = readlink(proc, path, sizeof path - 1);
    if (n < 0) return result;
    path[n] = 0;
    const char *name = strrchr(path, '/');
    if (!name) return result;
    struct stat st;
    const char *phase = getenv("TEST_COPY_PHASE");
    if (!strcmp(phase, "landed") || !strcmp(phase, "context")) return result;
    if (!strcmp(phase, "modified")) {
        int copy = openat(fd, getenv("TEST_COPY_ITEM"), O_RDWR | O_NOFOLLOW);
        if (copy >= 0) {
            if (fstat(copy, &st) < 0) abort();
            struct timespec times[2] = {st.st_atim, st.st_mtim};
            times[1].tv_sec += 4; // move outside either filesystem timestamp bucket
            if (pwrite(copy, "X", 1, 32768) != 1 || futimens(copy, times) != 0) abort();
            close(copy);
        }
        return result;
    }
    int stage = !strcmp(getenv("TEST_COPY_PHASE"), "stage");
    if ((stage && !strncmp(name + 1, ".etude-stage-", 13)) ||
        (!stage && fstatat(fd, getenv("TEST_COPY_ITEM"), &st, 0) == 0 && S_ISREG(st.st_mode)
         && !strncmp(path, getenv("TEST_COPY_MOUNT"), strlen(getenv("TEST_COPY_MOUNT")))))
        kill(getpid(), SIGKILL);
    return result;
}
// The test host need not run an enforcing SELinux policy. Supply distinct
// readable source and destination labels for this one test process.
ssize_t fgetxattr(int fd, const char *name, void *buf, size_t size) {
    ssize_t (*get)(int, const char *, void *, size_t) = dlsym(RTLD_NEXT, "fgetxattr");
    if (strcmp(getenv("TEST_COPY_PHASE"), "context") || strcmp(name, "security.selinux"))
        return get(fd, name, buf, size);
    struct stat here, dest;
    if (fstat(fd, &here) || stat(getenv("TEST_COPY_MOUNT"), &dest)) abort();
    const char *label = here.st_dev == dest.st_dev ? "mount_context" : "source_context";
    size_t length = strlen(label) + 1;
    if (size) {
        if (size < length) abort();
        memcpy(buf, label, length);
    }
    return length;
}
int unlinkat(int dir, const char *name, int flags) {
    int (*remove_name)(int, const char *, int) = dlsym(RTLD_NEXT, "unlinkat");
    int result = remove_name(dir, name, flags);
    if (!result && !strcmp(getenv("TEST_COPY_PHASE"), "landed")
        && !strcmp(name, getenv("TEST_COPY_ITEM"))) kill(getpid(), SIGKILL);
    return result;
}
"""


def check_access(result, before, after, context=False):
    expected = []
    # Fixtures have full destination owner permissions. Check each granted
    # bit and its audience independently of the product's message grouping.
    for bit, word in ((4, "readable"), (2, "writable"), (1, "executable")):
        group_gain = bool((after & ~before) & (bit << 3))
        other_gain = bool((after & ~before) & bit)
        if group_gain or other_gain:
            who = ("everyone on this computer" if group_gain and other_gain else
                   "the file's group" if group_gain else "other users")
            expected.append((word, who))
    actual = []
    notices = json.loads(result.stdout)["details"].get("move_notices", [])
    context_message = "The copy uses the destination SELinux context."
    assert sum(n["message"] == context_message for n in notices) == int(context), notices
    for notice in notices:
        message = notice["message"]
        assert notice["entry_index"] == 0 and message.encode() in result.stderr
        if message == context_message:
            continue
        access, who = message.removesuffix(" at the destination").split(" by ")
        actual.extend((word, who) for word in access.replace(", ", " and ").split(" and "))
    assert sorted(expected) == sorted(actual), (expected, actual)


def main():
    os.umask(0o002)
    mount, binaries = (Path(arg).resolve(strict=True) for arg in sys.argv[1:])
    root = mount.parent
    assert os.getuid() != 0 and root.stat().st_dev != mount.stat().st_dev
    if any(mount.iterdir()) or set(root.iterdir()) != {mount}:
        sys.exit("use an empty mount under a disposable folder containing only that mount")
    with tempfile.TemporaryDirectory() as temp:
        tmp = Path(temp)
        hook = tmp / "sync.so"
        subprocess.run(["cc", "-Wall", "-Werror", "-x", "c", "-shared", "-fPIC",
                        "-", "-ldl", "-o", hook], input=SYNC_HOOK.encode(), check=True)
        for tool, reverse in (("sweep", "undo"), ("stash", "pop")):
            for phase in ("stage", "published", "different", "landed", "modified", "context", "complete", "epoch", "upper", "restored"):
                src = root / f"{tool}-{phase}.blendx"
                data = b"0123456789abcdef" * 4096
                with src.open("xb") as f:
                    f.write(data)
                src.chmod(0o755 if phase == "complete" else 0o600)
                before = src.stat().st_mode
                stamp = {"epoch": 0, "upper": 4_400_000_000_000_000_000}.get(phase, 1600000001123456789)
                os.utime(src, ns=(stamp,) * 2)
                env = dict(os.environ, ETUDE_STATE_DIR=str(tmp / f"state-{tool}-{phase}"),
                           ETUDE_JOURNAL_KEY=secrets.token_hex(32))
                def run(args, extra=None):
                    return subprocess.run([binaries / tool, *args, "--json"],
                                          env=env | (extra or {}), capture_output=True)

                apply = (["apply", root, "--since", "0", "--map", f"blendx={mount.name}", "--yes"]
                         if tool == "sweep" else ["select", src, "--into", mount])
                injection = dict(LD_PRELOAD=str(hook), TEST_COPY_PHASE=phase,
                                 TEST_COPY_ITEM=src.name, TEST_COPY_MOUNT=str(mount))
                applied = run(apply, None if phase in ("complete", "epoch", "upper", "restored") else injection)
                landed = list(mount.rglob(src.name))
                stages = list(mount.rglob(".etude-stage-*"))
                if phase == "modified":
                    assert applied.returncode == 3 and src.read_bytes() == data and not landed and not stages, applied
                    src.unlink()
                    for path in sorted(mount.rglob("*"), reverse=True):
                        path.rmdir()
                    print(f"{tool} rejected the modified copy", flush=True)
                    continue
                if phase in ("complete", "context", "epoch", "upper", "restored"):
                    assert applied.returncode == 0, applied
                    check_access(applied, before, landed[0].stat().st_mode, phase == "context")
                    assert not src.exists() and len(landed) == 1 and not stages
                    assert landed[0].read_bytes() == data
                    assert (landed[0].stat().st_uid, landed[0].stat().st_gid) == (os.getuid(), os.getgid())
                else:
                    assert applied.returncode == -signal.SIGKILL, applied
                    if phase == "landed":
                        assert not src.exists()
                    else:
                        assert src.read_bytes() == data
                    assert (len(stages), len(landed)) == ((1, 0) if phase == "stage" else (0, 1))
                if phase == "different":
                    with landed[0].open("r+b") as f:
                        f.seek(len(data) // 2)
                        f.write(b"X")
                if phase == "restored":
                    killed = run([reverse, root] if tool == "sweep" else [reverse, "--latest"],
                                 injection | {"TEST_COPY_PHASE": "landed"})
                    assert killed.returncode == -signal.SIGKILL, killed
                    assert src.read_bytes() == data and not landed[0].exists()
                restored = run([reverse, root] if tool == "sweep" else [reverse, "--latest"])
                if phase == "stage":
                    assert restored.returncode == 3 and stages[0].is_file(), restored
                    assert f"rm -- '{stages[0]}'".encode() in restored.stderr, restored
                    stages[0].unlink()
                elif phase in ("different", "published"):
                    assert restored.returncode == 0 and landed[0].is_file(), restored
                    assert (landed[0].read_bytes() == data) == (phase == "published")
                    assert f"rm -- '{landed[0]}'".encode() in restored.stderr, restored
                    again = run([reverse, root] if tool == "sweep" else [reverse, "--latest"])
                    assert again.returncode == 1 and landed[0].is_file(), again
                    landed[0].unlink()
                else:
                    assert restored.returncode == 0 and not landed[0].exists(), restored
                assert src.read_bytes() == data
                assert src.stat().st_mode & 0o7777 == before & 0o7777
                src.unlink()
                for path in sorted(mount.rglob("*"), reverse=True):
                    path.rmdir()
                print(f"{tool} {phase} -> {reverse} passed", flush=True)

        # A read-only file on FAT must be restored after chmod on the stage.
        # Its initial writable mode is an implementation detail of the driver.
        with tempfile.TemporaryDirectory(dir=root) as local:
            item = mount / "read-only.txt"
            item.write_bytes(b"read only")
            writable = item.stat().st_mode & 0o7777
            item.chmod(writable & ~0o222)
            mode = item.stat().st_mode & 0o7777
            assert mode & 0o222 == 0
            env = dict(os.environ, ETUDE_STATE_DIR=str(tmp / "readonly-state"),
                       ETUDE_JOURNAL_KEY=secrets.token_hex(32))
            for args in (["select", item, "--into", local], ["pop", "--latest"]):
                result = subprocess.run([binaries / "stash", *args, "--json"], env=env, capture_output=True)
                assert result.returncode == 0, result
            assert item.read_bytes() == b"read only" and item.stat().st_mode & 0o7777 == mode
            item.chmod(writable)
            item.unlink()
            print("stash pop restored the read-only FAT mode", flush=True)

        # Restore a Unix-private copy onto the mount. Widening is reported on pop too.
        with tempfile.TemporaryDirectory(dir=root) as local:
            holding = Path(local)
            item = mount / "return.blendx"
            item.write_bytes(b"return trip")
            env = dict(os.environ, ETUDE_STATE_DIR=str(tmp / "reverse-state"),
                       ETUDE_JOURNAL_KEY=secrets.token_hex(32))
            selected = subprocess.run([binaries / "stash", "select", item, "--into", holding, "--json"],
                                      capture_output=True, env=env)
            assert selected.returncode == 0, selected
            stashed, = holding.rglob(item.name)
            stashed.chmod(0o600)
            # Kill pop while its stage is still in the original source parent.
            reverse = [binaries / "stash", "pop", "--latest", "--json"]
            killed = subprocess.run(reverse, capture_output=True, env=env | dict(
                LD_PRELOAD=str(hook), TEST_COPY_PHASE="stage", TEST_COPY_ITEM=item.name,
                TEST_COPY_MOUNT=str(mount)))
            assert killed.returncode == -signal.SIGKILL, killed
            stage, = mount.glob(".etude-stage-*")
            popped = subprocess.run(reverse, capture_output=True, env=env)
            assert popped.returncode == 3 and stage.is_file(), popped
            assert f"rm -- '{stage}'".encode() in popped.stderr, popped
            check_access(popped, 0o600, item.stat().st_mode)
            # Every entry has now been reversed. The journal still finds
            # this stage until the operator removes it.
            again = subprocess.run(reverse, capture_output=True, env=env)
            assert again.returncode == 3 and f"rm -- '{stage}'".encode() in again.stderr, again
            stage.unlink()
            assert item.read_bytes() == b"return trip"
            item.unlink()
            print("stash pop restored the item and reported the stage in its original folder on both retries", flush=True)


if __name__ == "__main__":
    main()
