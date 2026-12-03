"""The release supply chain: install.sh, packaging, the formula and the workflows.

install.sh runs end to end against a fake release served from a temporary
folder, with a stub `etudes` in the tarballs, so these run on any Unix with
sh, tar and Python. Here wget and gh are stubs; real GNU Wget, BusyBox wget
and an old gh need containers, and are run by hand, outside this suite.
"""
from contextlib import redirect_stderr, redirect_stdout
import functools
import hashlib
import http.server
import importlib.util
from io import StringIO
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import threading
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
INSTALL = ROOT / "scripts/install.sh"
PACKAGE = ROOT / "scripts/package-release.sh"
WORKFLOWS = ROOT / ".github/workflows"
TARGETS = ("aarch64-apple-darwin", "x86_64-apple-darwin",
           "x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl")
STUB_ETUDES = '#!/bin/sh\necho "$(basename "$0") 0.6.0"\n'
# The tools install.sh runs, for a PATH that holds only these and the stubs.
TOOLS = ("sh", "uname", "sysctl", "mktemp", "rm", "tr", "awk", "sed", "grep", "cut",
         "head", "cat", "mkdir", "cp", "chmod", "mv", "ln", "tar", "gzip", "basename",
         "sha256sum", "shasum", "perl", "env", "dirname", "readlink", "ls")


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def release_row(tag, draft=False, prerelease=False, body=""):
    return {"url": f"https://api.example/{tag}", "author": {"login": "someone", "id": 1},
            "tag_name": tag, "target_commitish": "main", "name": tag, "draft": draft,
            "prerelease": prerelease, "assets": [{"name": "x", "uploader": {"login": "u"}}],
            "body": body}


def make_release(root, version="0.6.0", corrupt=None):
    """A fake releases tree under ROOT: download/etudes-vV/ and api/releases."""
    stage = root / "stage"
    stage.mkdir()
    binary = stage / "etudes"
    binary.write_text(STUB_ETUDES)
    binary.chmod(0o755)
    out = root / "download" / f"etudes-v{version}"
    for target in TARGETS:
        subprocess.run(["sh", str(PACKAGE), version, target, str(binary), str(out)],
                       check=True, capture_output=True)
    lines = []
    for target in TARGETS:
        name = f"etudes-{version}-{target}.tar.gz"
        digest = hashlib.sha256((out / name).read_bytes()).hexdigest()
        if corrupt:
            digest = "0" * 64
        lines.append(f"{digest}  {name}\n")
    (out / f"etudes-{version}-SHA256SUMS").write_text("".join(lines))
    listing = [
        release_row("etudes-v0.9.0", prerelease=True),
        release_row("etudes-v0.8.0", draft=True),
        release_row("sweep-v0.7.0"),
        # A quote and a comma inside a string value must not read as a member.
        release_row(f"etudes-v{version}", body='notes, "tag_name": "etudes-v9.9.9", "draft": false'),
        release_row("etudes-v0.5.10"),
    ]
    (root / "api").mkdir()
    (root / "api/releases").write_text(json.dumps(listing))
    return out


class Server:
    def __init__(self, root):
        handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(root))
        handler.log_message = lambda *args: None
        self.httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.url = f"http://127.0.0.1:{self.httpd.server_address[1]}"
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def close(self):
        self.httpd.shutdown()
        self.httpd.server_close()


def stub(folder, name, text):
    path = folder / name
    # Never write through a link to a real tool.
    if path.is_symlink() or path.exists():
        path.unlink()
    path.write_text(text)
    path.chmod(0o755)
    return path


class InstallScriptTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="etudes-install-test-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.home = self.tmp / "home"
        self.home.mkdir()
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        self.dest = self.home / ".local/bin"

    def path_with(self, *extra):
        """A PATH of stubs and symlinks to the basic tools, plus EXTRA tools."""
        for name in TOOLS + extra:
            found = shutil.which(name, path="/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin")
            if found and not (self.bin / name).exists():
                (self.bin / name).symlink_to(found)
        return str(self.bin)

    def serve(self, **kwargs):
        (self.tmp / "site").mkdir()
        make_release(self.tmp / "site", **kwargs)
        server = Server(self.tmp / "site")
        self.addCleanup(server.close)
        return server.url

    def run_install(self, env_extra, path):
        env = {"HOME": str(self.home), "PATH": path, **env_extra}
        return subprocess.run(["sh", str(INSTALL)], env=env, capture_output=True, text=True,
                              timeout=60)

    def local_env(self, url, **extra):
        return {"ETUDES_RELEASES_URL": url, "ETUDES_API_URL": f"{url}/api", **extra}

    def test_installs_the_newest_published_etudes_release_with_links(self):
        url = self.serve()
        done = self.run_install(self.local_env(url), self.path_with("curl"))
        self.assertEqual(done.returncode, 0, done.stderr + done.stdout)
        self.assertIn("installing etudes 0.6.0", done.stdout)
        self.assertIn("sha256 matches", done.stdout)
        self.assertTrue((self.dest / "etudes").is_file())
        for tool in ("sweep", "stash", "unpack", "pack"):
            link = self.dest / tool
            self.assertTrue(link.is_symlink(), tool)
            self.assertEqual(os.readlink(link), "etudes")
            ran = subprocess.run([str(link), "--version"], capture_output=True, text=True)
            self.assertEqual(ran.stdout.strip(), f"{tool} 0.6.0")

    def test_a_file_that_is_not_a_link_is_left_alone(self):
        url = self.serve()
        self.dest.mkdir(parents=True)
        (self.dest / "sweep").write_text("mine\n")
        done = self.run_install(self.local_env(url), self.path_with("curl"))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual((self.dest / "sweep").read_text(), "mine\n")
        self.assertIn(f"left {self.dest}/sweep alone", done.stdout)
        self.assertTrue((self.dest / "stash").is_symlink())

    def test_checksum_mismatch_installs_nothing(self):
        url = self.serve(corrupt=True)
        done = self.run_install(self.local_env(url), self.path_with("curl"))
        self.assertEqual(done.returncode, 1)
        self.assertIn("checksum mismatch for etudes-0.6.0-", done.stderr)
        self.assertIn("Nothing was installed", done.stderr)
        self.assertFalse(self.dest.exists())

    def test_gh_older_than_2_49_is_named_and_the_install_continues(self):
        url = self.serve()
        stub(self.bin, "gh", '#!/bin/sh\n'
             'if [ "$1" = attestation ]; then echo "unknown command \\"attestation\\" for \\"gh\\"" >&2; exit 1; fi\n'
             'exit 0\n')
        done = self.run_install(self.local_env(url), self.path_with("curl"))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("attestation not checked: gh is older than 2.49", done.stdout)
        self.assertTrue((self.dest / "etudes").is_file())

    def test_a_failed_attestation_shows_gh_and_installs_nothing(self):
        url = self.serve()
        stub(self.bin, "gh", '#!/bin/sh\n'
             'case "$*" in *--help*) exit 0 ;; "auth status") exit 0 ;; esac\n'
             'echo "no attestations found for subject" >&2; exit 1\n')
        done = self.run_install(self.local_env(url), self.path_with("curl"))
        self.assertEqual(done.returncode, 1)
        self.assertIn("no attestations found for subject", done.stderr)
        self.assertIn("gh attestation verify failed", done.stderr)
        self.assertFalse((self.dest / "etudes").exists())

    def test_a_verified_attestation_names_the_signer_workflow(self):
        url = self.serve()
        stub(self.bin, "gh", '#!/bin/sh\n'
             'case "$*" in *--help*) exit 0 ;; "auth status") exit 0 ;; esac\n'
             f'echo "$*" > {self.tmp}/gh-args\nexit 0\n')
        done = self.run_install(self.local_env(url), self.path_with("curl"))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("attestation verified", done.stdout)
        args = (self.tmp / "gh-args").read_text()
        self.assertIn("--repo risingmoonscholar/etudes", args)
        self.assertIn("--signer-workflow risingmoonscholar/etudes/.github/workflows/release.yml", args)

    def wget_stub(self, extra_stderr=""):
        """A wget that serves https://example.invalid/ from the fake release."""
        site = self.tmp / "site"
        return stub(self.bin, "wget", f'''#!/bin/sh
out=""; url=""
while [ $# -gt 0 ]; do
  case "$1" in -O) out=$2; shift 2 ;; -*) shift ;; *) url=$1; shift ;; esac
done
path=${{url#https://example.invalid/}}
path=${{path%%\\?*}}
printf '  HTTP/1.1 302 Found\\n{extra_stderr}  HTTP/1.1 200 OK\\n' >&2
[ -f "{site}/$path" ] || exit 8
cp "{site}/$path" "$out"
''')

    def https_env(self):
        return {"ETUDES_RELEASES_URL": "https://example.invalid",
                "ETUDES_API_URL": "https://example.invalid/api"}

    def test_wget_installs_when_redirects_stay_https(self):
        (self.tmp / "site").mkdir()
        make_release(self.tmp / "site")
        self.wget_stub("  Location: https://objects.example/x\\n")
        done = self.run_install(self.https_env(), self.path_with())
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertNotIn("not limited to https", done.stdout)
        self.assertTrue((self.dest / "etudes").is_file())

    def test_wget_refuses_a_redirect_to_http(self):
        (self.tmp / "site").mkdir()
        make_release(self.tmp / "site")
        self.wget_stub("  Location: http://objects.example/x\\n")
        done = self.run_install(self.https_env(), self.path_with())
        self.assertEqual(done.returncode, 1)
        self.assertIn("redirected to http://objects.example/x, which is not https", done.stderr)
        self.assertFalse((self.dest / "etudes").exists())

    def test_wget_that_skips_tls_certificate_checks_is_refused(self):
        (self.tmp / "site").mkdir()
        make_release(self.tmp / "site")
        self.wget_stub("wget: note: TLS certificate validation not implemented\\n")
        done = self.run_install(self.https_env(), self.path_with())
        self.assertEqual(done.returncode, 1)
        self.assertIn("does not check TLS certificates", done.stderr)
        self.assertFalse((self.dest / "etudes").exists())

    def test_no_published_etudes_release_names_etudes_version(self):
        (self.tmp / "site").mkdir()
        make_release(self.tmp / "site")
        (self.tmp / "site/api/releases").write_text(json.dumps([release_row("sweep-v0.6.0")]))
        server = Server(self.tmp / "site")
        self.addCleanup(server.close)
        done = self.run_install(self.local_env(server.url), self.path_with("curl"))
        self.assertEqual(done.returncode, 1)
        self.assertIn("lists no published etudes release", done.stderr)
        self.assertIn("ETUDES_VERSION", done.stderr)

    def test_an_unreachable_api_names_the_rate_limit_and_etudes_version(self):
        (self.tmp / "site").mkdir()
        make_release(self.tmp / "site")
        (self.tmp / "site/api/releases").unlink()
        server = Server(self.tmp / "site")
        self.addCleanup(server.close)
        done = self.run_install(self.local_env(server.url), self.path_with("curl"))
        self.assertEqual(done.returncode, 1)
        self.assertIn("60 API requests an hour", done.stderr)

    def test_curl_limits_redirects_to_https_for_an_https_source(self):
        text = INSTALL.read_text()
        self.assertIn('curl --proto "$protos" --proto-redir "$protos"', text)
        self.assertIn('protos="=https"', text)

    def test_a_truncated_download_runs_nothing(self):
        # Everything runs from main(), called on the last line. Every prefix
        # of the script that stops before that line defines functions only.
        text = INSTALL.read_text()
        self.assertEqual(text.rstrip("\n").splitlines()[-1], 'main "$@"')
        lines = text.splitlines(keepends=True)
        marker = self.tmp / "ran"
        stub(self.bin, "uname", f"#!/bin/sh\ntouch {marker}\necho Linux\n")
        path = self.path_with("curl", "touch")
        for cut in range(len(lines) - 1):
            done = subprocess.run(["sh", "-s"], input="".join(lines[:cut]), env={
                "HOME": str(self.home), "PATH": path}, capture_output=True, text=True)
            self.assertNotIn("etudes-install:", done.stdout + done.stderr, cut)
            self.assertFalse(marker.exists(), f"a script cut after line {cut} ran uname")


class PackagingTests(unittest.TestCase):
    def package(self, readme):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts").mkdir()
            shutil.copy(PACKAGE, root / "scripts/package-release.sh")
            for name in ("LICENSE", "NOTICE"):
                shutil.copy(ROOT / name, root / name)
            (root / "README.md").write_text(readme)
            binary = stub(root, "etudes-bin", STUB_ETUDES)
            done = subprocess.run(["sh", str(root / "scripts/package-release.sh"), "0.6.0",
                                   "x86_64-unknown-linux-musl", str(binary), str(root / "out")],
                                  capture_output=True, text=True)
            shipped = None
            if done.returncode == 0:
                listing = subprocess.run(["tar", "-xzOf", str(root / "out/etudes-0.6.0-x86_64-unknown-linux-musl.tar.gz"),
                                          "etudes-0.6.0-x86_64-unknown-linux-musl/README.md"],
                                         capture_output=True, text=True, check=True)
                shipped = listing.stdout
            return done, shipped

    def test_the_shipped_readme_has_no_candidate_text(self):
        done, shipped = self.package((ROOT / "README.md").read_text())
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertNotRegex(shipped, re.compile("candidate", re.I))
        self.assertNotIn("newest published release is", shipped)
        self.assertIn("brew install risingmoonscholar/etudes/etudes", shipped)

    def test_candidate_text_outside_a_block_is_refused(self):
        done, _ = self.package("# x\n\n**0.6.0 is a release candidate.**\n")
        self.assertEqual(done.returncode, 1)
        self.assertIn("still says 'candidate'", done.stderr)

    def test_an_unbalanced_block_is_refused(self):
        for readme in ("<!-- release-candidate -->\nx\n",
                       "x\n<!-- /release-candidate -->\n",
                       "<!-- release-candidate -->\n<!-- release-candidate -->\n"):
            with self.subTest(readme=readme):
                done, _ = self.package(readme)
                self.assertEqual(done.returncode, 1)
                self.assertIn("unbalanced", done.stderr)


class FormulaTests(unittest.TestCase):
    def test_the_formula_starts_with_the_frozen_string_literal_comment(self):
        formula = load("homebrew_formula", ROOT / "scripts/homebrew-formula.py")
        sums = {f"etudes-0.6.0-{t}.tar.gz": "a" * 64 for t in TARGETS}
        text = formula.formula("0.6.0", sums)
        self.assertTrue(text.startswith("# frozen_string_literal: true\n\n"))


ATTEST_LINE = ("--signer-workflow risingmoonscholar/etudes/.github/workflows/release.yml")


class AttestationClaimTests(unittest.TestCase):
    def test_every_published_gh_line_pins_the_signer_workflow(self):
        notes = load("release_notes", ROOT / "scripts/release-notes.py")
        sources = {
            "README.md": (ROOT / "README.md").read_text(),
            "scripts/build-site.py": (ROOT / "scripts/build-site.py").read_text(),
            "release notes": notes.notes("etudes", "0.6.0"),
            "RELEASING.md": (ROOT / "RELEASING.md").read_text(),
        }
        for name, text in sources.items():
            with self.subTest(source=name):
                self.assertIn("gh attestation verify", text)
                for match in re.finditer("gh attestation verify", text):
                    self.assertIn(ATTEST_LINE, text[match.start():match.start() + 250])


def steps_of(text, job):
    """{step name or uses: step text} for one job of a workflow."""
    lines = text.splitlines()
    start = lines.index(f"  {job}:")
    steps, current = [], None
    for line in lines[start + 1:]:
        if re.match(r"^  [a-z-]+:$", line):
            break
        if line.startswith("      - "):
            current = [line]
            steps.append(current)
        elif current is not None and (line.startswith("        ") or not line.strip()):
            current.append(line)
        elif current is not None and not line.startswith("      "):
            current = None
    return ["\n".join(step) for step in steps]


class ReleaseWorkflowTests(unittest.TestCase):
    text = (WORKFLOWS / "release.yml").read_text()

    def test_only_an_etudes_tag_push_or_a_dispatch_starts_it(self):
        on = self.text[self.text.index("\non:\n"):self.text.index("\npermissions: {}")]
        self.assertIn("tags:\n      - 'etudes-v*'", on)
        self.assertNotIn("sweep-v", on)
        self.assertIn("workflow_dispatch:\n    inputs:\n      publish:", on)
        self.assertIn("type: boolean", on)
        self.assertIn("default: false", on)

    def test_publishing_needs_the_tag_main_and_matching_runs(self):
        version = next(s for s in steps_of(self.text, "prepare") if "id: version" in s)
        self.assertIn('[ "$GITHUB_REF" = "refs/tags/etudes-v$version" ]', version)
        self.assertIn("git fetch --no-tags origin +refs/heads/main:refs/remotes/origin/main", version)
        self.assertIn('git merge-base --is-ancestor "$GITHUB_SHA" origin/main', version)
        self.assertIn('python3 scripts/check-release-runs.py "$GITHUB_SHA"', version)
        # publish=true is written last, after every check.
        self.assertGreater(version.index('echo "publish=true"'), version.index("check-release-runs.py"))
        self.assertIn('if [ "$EVENT" != push ] || [ "$attempt" = 20 ]', version)

    def test_signing_secrets_reach_only_the_steps_that_use_them(self):
        sign = self.text[self.text.index("  sign-macos:"):self.text.index("  checksums:")]
        job_head = sign[:sign.index("    steps:")]
        self.assertNotIn("${{ secrets.", job_head)
        users = {"Import the Developer ID": {"MACOS_CERTIFICATE_P12_BASE64", "MACOS_CERTIFICATE_PASSWORD",
                                             "APPLE_TEAM_ID"},
                 "Sign with the hardened runtime": {"APPLE_TEAM_ID"},
                 "Notarize with the App Store Connect": {"APP_STORE_CONNECT_API_KEY_P8_BASE64",
                                                         "APP_STORE_CONNECT_API_KEY_ID",
                                                         "APP_STORE_CONNECT_API_ISSUER_ID"}}
        for step in steps_of(self.text, "sign-macos"):
            values = set(re.findall(r"\$\{\{ secrets\.([A-Z0-9_]+) \}\}", step))
            presence = set(re.findall(r"\$\{\{ secrets\.([A-Z0-9_]+) != '' \}\}", step))
            owner = next((name for name in users if name in step.splitlines()[0]), None)
            with self.subTest(step=step.splitlines()[0]):
                if owner:
                    self.assertEqual(values, users[owner])
                else:
                    self.assertEqual(values, set())
                    if presence:
                        self.assertIn("Are the signing secrets set", step)
        for workflow in ("release.yml", "pages.yml", "ci.yml"):
            text = (WORKFLOWS / workflow).read_text()
            outside = text if workflow != "release.yml" else text.replace(sign, "")
            with self.subTest(workflow=workflow):
                self.assertNotRegex(outside, r"secrets\.(MACOS|APPLE|APP_STORE)")

    def test_no_unused_permission(self):
        self.assertNotIn("artifact-metadata", self.text)

    def test_every_checkout_drops_its_credentials(self):
        for workflow in sorted(WORKFLOWS.glob("*.yml")):
            text = workflow.read_text()
            for match in re.finditer(r"- uses: actions/checkout@[^\n]*\n((?:        [^\n]*\n)*)", text):
                with self.subTest(workflow=workflow.name, at=match.start()):
                    self.assertIn("persist-credentials: false", match.group(1))

    def test_ci_names_linux_as_supported(self):
        ci = (WORKFLOWS / "ci.yml").read_text()
        self.assertNotIn("macOS only", ci)
        self.assertNotIn("non-blocking", ci)

    def test_the_summary_gives_the_publish_order(self):
        publish = next(s for s in steps_of(self.text, "publish") if "GITHUB_STEP_SUMMARY" in s)
        etudes = publish.index("gh release edit etudes-v$VERSION --draft=false --latest")
        tap = publish.index("Formula/etudes.rb")
        tools = publish.index('gh release edit $tool-v$VERSION --draft=false --latest=false')
        self.assertLess(etudes, tap)
        self.assertLess(tap, tools)


class ReleasingDocTests(unittest.TestCase):
    text = (ROOT / "RELEASING.md").read_text()

    def test_the_tags_are_pushed_four_then_one(self):
        self.assertNotIn("--atomic", self.text)
        four = self.text.index("git push origin sweep-v0.6.0 stash-v0.6.0 unpack-v0.6.0 pack-v0.6.0\n")
        one = self.text.index("git push origin etudes-v0.6.0\n")
        self.assertLess(four, one)
        self.assertIn("more than three tags are pushed at once", self.text)
        self.assertIn("gh workflow run release.yml --ref etudes-v0.6.0 -f publish=true", self.text)

    def test_setup_comes_before_any_tag(self):
        setup = self.text.index("## Before any tag is pushed")
        first_tag = self.text.index('git tag -a "$tool-v0.6.0"')
        section = self.text[setup:self.text.index("## Prepare a candidate")]
        for needed in ("`release` environment", "secrets", "tag ruleset", "Branch protection",
                       "tap repository", "dry run", "fmt, clippy, test (linux x86_64)",
                       "fmt, clippy, test (linux aarch64)"):
            self.assertIn(needed, section)
        self.assertLess(setup, first_tag)

    def test_freeze_record_then_tag(self):
        freeze = self.text[self.text.index("## Freeze, record, then tag"):self.text.index("## Push the tags")]
        order = [freeze.index(s) for s in ("Freeze the source", "release-runs.py etudes 0.6.0",
                                           "render-release-film", "**Commit**",
                                           "check-release-runs.py", "check-site.py",
                                           "**Tag that commit**")]
        self.assertEqual(order, sorted(order))

    def test_publish_order_is_etudes_tap_tools(self):
        publish = self.text[self.text.index("## Publish the drafts"):self.text.index("## Verify")]
        order = [publish.index(s) for s in ("gh release edit etudes-v0.6.0 --draft=false --latest",
                                            "The Homebrew tap", 'gh release edit "$tool-v0.6.0"')]
        self.assertEqual(order, sorted(order))


class ReleaseRunsGateTests(unittest.TestCase):
    gate = load("check_release_runs", ROOT / "scripts/check-release-runs.py")

    def files(self, after):
        files = {}
        for tool in self.gate.TOOLS:
            files[f"crates/{tool}-cli/Cargo.toml"] = '[package]\nname = "x"\nversion = "0.6.0"\n'
            files[f"site/changelog/logs/{tool}-0.6.0/record.json"] = json.dumps(
                {"builds": {"before": {"tag": f"{tool}-v0.5.5"}, "after": {"rev": after.get(tool, "f" * 40)}}})
        return files

    def test_records_made_at_the_commit_pass(self):
        head = "a" * 40
        files = self.files({tool: head for tool in self.gate.TOOLS})
        problems, notes = self.gate.check(head, files.get, lambda *a: self.fail("not called"))
        self.assertEqual(problems, [])
        self.assertEqual(len(notes), 5)

    def test_records_from_other_source_fail_with_the_command_to_run(self):
        head = "a" * 40
        files = self.files({"sweep": "b" * 40, "pack": "c" * 40})
        calls = []

        def same(tool, a, b):
            calls.append((tool, a, b))
            return tool == "pack"
        problems, _ = self.gate.check(head, files.get, same)
        self.assertEqual(len(problems), 4)
        self.assertTrue(any("sweep 0.6.0: the runs were made at bbbbbbb" in p
                            and "release-runs.py sweep 0.6.0 --before sweep-v0.5.5 --after HEAD" in p
                            for p in problems))
        self.assertIn(("pack", "c" * 40, head), calls)
        self.assertFalse(any(p.startswith("pack") for p in problems))

    def test_a_missing_record_fails(self):
        files = self.files({})
        del files["site/changelog/logs/stash-0.6.0/record.json"]
        problems, _ = self.gate.check("a" * 40, files.get, lambda *a: True)
        self.assertTrue(any("stash 0.6.0: no run record" in p for p in problems))

    def test_main_compares_with_build_sites_own_same_tool_source(self):
        calls = []

        class FakeBuildSite:
            @staticmethod
            def same_tool_source(tool, a, b):
                calls.append(tool)
                return True
        with patch.object(self.gate, "load_build_site", return_value=FakeBuildSite), \
                redirect_stdout(StringIO()), redirect_stderr(StringIO()):
            self.assertEqual(self.gate.main(["check-release-runs.py", "HEAD"]), 0)
        real = self.gate.load_build_site().same_tool_source
        self.assertEqual(Path(real.__code__.co_filename).resolve(), ROOT / "scripts/build-site.py")
        self.assertEqual(real.__name__, "same_tool_source")


if __name__ == "__main__":
    unittest.main()
