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
            for phase in ("stage", "published", "different", "landed", "modified", "context", "complete"):
                src = root / f"{tool}-{phase}.blendx"
                data = b"0123456789abcdef" * 4096
                with src.open("xb") as f:
                    f.write(data)
                src.chmod(0o600)
                os.utime(src, ns=(1600000001123456789,) * 2)
                env = dict(os.environ, ETUDE_STATE_DIR=str(tmp / f"state-{tool}-{phase}"),
                           ETUDE_JOURNAL_KEY=secrets.token_hex(32))
                def run(args, extra=None):
                    return subprocess.run([binaries / tool, *args, "--json"],
                                          env=env | (extra or {}), capture_output=True)

                apply = (["apply", root, "--since", "0", "--map", f"blendx={mount.name}", "--yes"]
                         if tool == "sweep" else ["select", src, "--into", mount])
                injection = dict(LD_PRELOAD=str(hook), TEST_COPY_PHASE=phase,
                                 TEST_COPY_ITEM=src.name, TEST_COPY_MOUNT=str(mount))
                applied = run(apply, injection if phase != "complete" else None)
                landed = list(mount.rglob(src.name))
                stages = list(mount.rglob(".etude-stage-*"))
                if phase == "modified":
                    assert applied.returncode == 3 and src.read_bytes() == data and not landed and not stages, applied
                    src.unlink()
                    for path in sorted(mount.rglob("*"), reverse=True):
                        path.rmdir()
                    print(f"{tool} rejected the modified copy", flush=True)
                    continue
                if phase in ("complete", "context"):
                    if phase == "context":
                        assert b"destination SELinux context" in applied.stderr, applied
                    assert applied.returncode == 0, applied
                    notice = "readable by everyone on this computer at the destination"
                    assert notice.encode() in applied.stderr
                    item, = json.loads(applied.stdout)["details"]["move_notices"]
                    assert (item["entry_index"], item["message"]) == (0, notice)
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
                restored = run([reverse, root] if tool == "sweep" else [reverse, "--latest"])
                if phase == "stage":
                    assert restored.returncode == 3 and stages[0].is_file(), restored
                    assert f"rm -- '{stages[0]}'".encode() in restored.stderr, restored
                    stages[0].unlink()
                elif phase == "different":
                    assert restored.returncode == 3 and landed[0].read_bytes() != data, restored
                    assert f"cmp -- '{src}' '{landed[0]}'".encode() in restored.stderr, restored
                    landed[0].unlink()
                else:
                    assert restored.returncode == 0 and not landed[0].exists(), restored
                    if phase == "published":
                        assert b"removed the identical destination copy" in restored.stderr
                        # A second restore must leave a newly created identical file alone.
                        landed[0].parent.mkdir(parents=True, exist_ok=True)
                        landed[0].write_bytes(data)
                        again = run([reverse, root] if tool == "sweep" else [reverse, "--latest"])
                        assert again.returncode == 1 and landed[0].read_bytes() == data, again
                        landed[0].unlink()
                assert src.read_bytes() == data
                src.unlink()
                for path in sorted(mount.rglob("*"), reverse=True):
                    path.rmdir()
                print(f"{tool} {phase} -> {reverse} passed", flush=True)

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
            popped = subprocess.run([binaries / "stash", "pop", "--latest", "--json"],
                                    capture_output=True, env=env, check=True)
            notice, = json.loads(popped.stdout)["details"]["move_notices"]
            assert notice["message"] == "readable by everyone on this computer at the destination"
            assert notice["message"].encode() in popped.stderr and notice["entry_index"] == 0
            assert item.read_bytes() == b"return trip"
            item.unlink()
            print("stash pop reported wider read access on restore", flush=True)


if __name__ == "__main__":
    main()
