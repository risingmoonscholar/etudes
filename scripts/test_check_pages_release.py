import importlib.util
import json
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location(
    "check_pages_release", Path(__file__).with_name("check-pages-release.py"))
release = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(release)


def release_row(tag_name, draft=False, prerelease=False):
    return {"tag_name": tag_name, "draft": draft, "prerelease": prerelease}


def tags(sweep="0.5.2", stash="0.5.2", unpack="0.5.1", pack="0.6.0"):
    entries = [
        release_row(f"sweep-v{sweep}"),
        release_row(f"stash-v{stash}"),
        release_row(f"pack-v{pack}"),
        release_row("v0.4.0"),
        release_row("v0.5.0"),
        release_row("v0.5.1"),
    ]
    if unpack != "0.5.1":
        entries.append(release_row(f"unpack-v{unpack}"))
    return entries


def page(sweep="0.5.2", stash="0.5.2", unpack="0.5.1", pack="0.6.0"):
    return {"version": sweep,
            "versions": {"sweep": sweep, "stash": stash, "unpack": unpack, "pack": pack}}


WORKFLOW = Path(__file__).parents[1] / ".github/workflows/pages.yml"


def workflow_lines():
    return WORKFLOW.read_text().splitlines()


def job_lines(name):
    lines = workflow_lines()
    start = lines.index(f"  {name}:")
    end = next((i for i in range(start + 1, len(lines))
                if lines[i].startswith("  ") and not lines[i].startswith("   ")
                and lines[i].strip() and not lines[i].lstrip().startswith("#")), len(lines))
    return lines[start:end]


def named_steps(job="gate"):
    lines = job_lines(job)
    steps_start = lines.index("    steps:") + 1
    steps = []
    for line in lines[steps_start:]:
        if line.startswith("      - "):
            steps.append([line])
        elif steps and (line.startswith("        ") or not line.strip()):
            steps[-1].append(line)
        elif line and not line.startswith("      "):
            break
    return steps


def step_containing(steps, marker):
    for step in steps:
        if any(marker in line for line in step):
            return "\n".join(step)
    raise AssertionError(f"Pages workflow has no step containing {marker!r}")


def significant(lines):
    return [line for line in lines if line.strip() and not line.lstrip().startswith("#")]


class PagesReleaseGateTests(unittest.TestCase):
    def test_all_latest_published_versions_are_allowed(self):
        found = release.check_page(page(), tags())
        self.assertEqual(found, {"sweep": "0.5.2", "stash": "0.5.2", "unpack": "0.5.1", "pack": "0.6.0"})

    def test_shared_monorepo_tag_supplies_unpack_version(self):
        self.assertEqual(
            release.latest_published_versions(tags()),
            {"sweep": "0.5.2", "stash": "0.5.2", "unpack": "0.5.1", "pack": "0.6.0"},
        )

    def test_newer_shared_monorepo_tag_does_not_advance_any_tool(self):
        for newer_shared in ("0.5.2", "0.5.3"):
            with self.subTest(shared_tag=newer_shared):
                listing = tags() + [release_row(f"v{newer_shared}")]
                self.assertEqual(
                    release.latest_published_versions(listing),
                    {"sweep": "0.5.2", "stash": "0.5.2", "unpack": "0.5.1", "pack": "0.6.0"},
                )
                with self.assertRaisesRegex(ValueError, "latest stable tool versions"):
                    release.check_page(
                        page(sweep="0.5.3", stash="0.5.3", unpack="0.5.3"), listing)

    def test_unpublished_candidate_is_rejected_even_if_manifest_version_is_valid(self):
        with self.assertRaisesRegex(ValueError, "latest stable release is 0.5.2"):
            release.check_page(page(sweep="0.5.3", stash="0.5.3", unpack="0.5.3"), tags())

    def test_page_older_than_latest_published_version_is_rejected(self):
        listing = tags(sweep="0.5.3", stash="0.5.3", unpack="0.5.2")
        with self.assertRaisesRegex(ValueError, "page has '0.5.2'"):
            release.check_page(page(), listing)

    def test_selects_newest_semver_tag_not_lexicographic_maximum(self):
        listing = tags() + [release_row("sweep-v0.5.10")]
        self.assertEqual(release.latest_published_versions(listing)["sweep"], "0.5.10")

    def test_missing_tool_stable_release_fails_closed(self):
        listing = [release_row("sweep-v0.5.2"), release_row("stash-v0.5.2")]
        with self.assertRaisesRegex(ValueError, "no stable published release.*unpack"):
            release.check_page(page(), listing)

    def test_a_shared_monorepo_tag_supplies_no_pack_version(self):
        listing = [row for row in tags() if not row["tag_name"].startswith("pack-")]
        with self.assertRaisesRegex(ValueError, "no stable published release.*pack"):
            release.check_page(page(), listing)

    def test_an_etudes_release_is_read_and_changes_no_tool_version(self):
        listing = tags() + [release_row("etudes-v0.9.0")]
        self.assertEqual(
            release.latest_published_versions(listing),
            {"sweep": "0.5.2", "stash": "0.5.2", "unpack": "0.5.1", "pack": "0.6.0"},
        )

    def test_page_must_state_the_published_pack_version(self):
        with self.assertRaisesRegex(ValueError, "pack: page has '0.6.0'"):
            release.check_page(page(), tags(pack="0.6.1"))

    def test_drafts_and_prereleases_do_not_advance_stable_versions(self):
        listing = tags() + [
            release_row("sweep-v0.5.3", prerelease=True),
            release_row("stash-v0.5.3", draft=True),
            release_row("unpack-v0.5.3-rc.1"),
        ]
        self.assertEqual(
            release.latest_published_versions(listing),
            {"sweep": "0.5.2", "stash": "0.5.2", "unpack": "0.5.1", "pack": "0.6.0"},
        )

    def test_release_without_explicit_stable_flags_is_ignored(self):
        listing = tags() + [{"tag_name": "sweep-v0.5.9", "draft": False}]
        self.assertEqual(release.latest_published_versions(listing)["sweep"], "0.5.2")

    def test_missing_per_tool_version_fails(self):
        payload = {"version": "0.5.2", "versions": {"sweep": "0.5.2", "stash": "0.5.2"}}
        with self.assertRaisesRegex(ValueError, "unpack.*latest stable release"):
            release.check_page(payload, tags())

    def test_inline_transcript_must_match_the_hosted_transcript(self):
        payload = page()
        html = ('<script type="application/json" id="transcripts-inline">'
                + json.dumps(payload) + '</script>')
        release.check_page(payload, tags(), html)
        changed = html.replace('0.5.2', '0.5.3')
        with self.assertRaisesRegex(ValueError, "inline transcripts differ"):
            release.check_page(payload, tags(), changed)

    def test_missing_inline_copy_fails(self):
        with self.assertRaisesRegex(ValueError, "no inline transcript copy"):
            release.check_page(page(), tags(), "<html></html>")

    def test_legacy_version_must_match_sweep_tag(self):
        payload = page()
        payload["version"] = "0.5.3"
        with self.assertRaisesRegex(ValueError, "legacy page version"):
            release.check_page(payload, tags())

    def test_invalid_inline_json_fails_closed(self):
        html = ('<script type="application/json" id="transcripts-inline">'
                '{bad json}</script>')
        with self.assertRaisesRegex(ValueError, "invalid JSON"):
            release.check_page(page(), tags(), html)

    def test_non_object_transcripts_root_fails_closed(self):
        with self.assertRaisesRegex(ValueError, "root must be an object"):
            release.check_page([], tags())

    def test_a_partly_published_release_waits_instead_of_failing(self):
        # The page is at 0.6.0 for every tool; only etudes is published.
        listing = tags(sweep="0.5.5", stash="0.5.5", unpack="0.5.5", pack="0.5.9") \
            + [release_row("etudes-v0.6.0")]
        with self.assertRaises(release.Pending):
            release.check_page(page(sweep="0.6.0", stash="0.6.0", unpack="0.6.0", pack="0.6.0"),
                               listing, etudes_version="0.6.0")

    def test_a_tool_with_no_release_yet_waits_when_the_page_names_it(self):
        listing = [row for row in tags() if not row["tag_name"].startswith("pack-")]
        with self.assertRaisesRegex(release.Pending, "no stable published release found for: pack"):
            release.check_page(page(), listing)

    def test_a_page_behind_a_published_release_fails_and_does_not_wait(self):
        with self.assertRaises(ValueError) as caught:
            release.check_page(page(), tags(pack="0.6.1"))
        self.assertNotIsInstance(caught.exception, release.Pending)

    def test_ahead_on_one_tool_and_behind_on_another_fails(self):
        with self.assertRaises(ValueError) as caught:
            release.check_page(page(sweep="0.5.3"), tags(stash="0.5.3"))
        self.assertNotIsInstance(caught.exception, release.Pending)

    def test_the_etudes_release_the_install_commands_name_must_be_published(self):
        with self.assertRaisesRegex(release.Pending, "no stable published release found for: etudes"):
            release.check_page(page(), tags(), etudes_version="0.6.0")
        with self.assertRaisesRegex(release.Pending, "etudes: page has '0.6.0'"):
            release.check_page(page(), tags() + [release_row("etudes-v0.5.9")], etudes_version="0.6.0")
        with self.assertRaises(ValueError) as caught:
            release.check_page(page(), tags() + [release_row("etudes-v0.6.1")], etudes_version="0.6.0")
        self.assertNotIsInstance(caught.exception, release.Pending)
        found = release.check_page(page(), tags() + [release_row("etudes-v0.6.0")], etudes_version="0.6.0")
        self.assertEqual(found["etudes"], "0.6.0")

    def test_five_publishes_deploy_once_in_either_order(self):
        old = tags(sweep="0.5.5", stash="0.5.5", unpack="0.5.5", pack="0.5.9")
        new = page(sweep="0.6.0", stash="0.6.0", unpack="0.6.0", pack="0.6.0")
        for order in (["etudes", "sweep", "stash", "unpack", "pack"],
                      ["sweep", "stash", "unpack", "pack", "etudes"]):
            with self.subTest(order=order):
                listing, outcomes = list(old), []
                for tool in order:
                    listing = listing + [release_row(f"{tool}-v0.6.0")]
                    try:
                        release.check_page(new, listing, etudes_version="0.6.0")
                        outcomes.append("deploy")
                    except release.Pending:
                        outcomes.append("wait")
                self.assertEqual(outcomes, ["wait"] * 4 + ["deploy"])

    def test_main_writes_the_deploy_output(self):
        payload = page()
        html = ('<script type="application/json" id="transcripts-inline">'
                + json.dumps(payload) + '</script>')
        cases = (
            (tags() + [release_row("etudes-v0.6.0")], 0, "deploy=true\n"),
            (tags(), 0, "deploy=false\n"),
            (tags(pack="0.6.1") + [release_row("etudes-v0.6.0")], 1, "deploy=false\n"),
        )
        for listing, code, output in cases:
            with self.subTest(code=code, output=output), tempfile.TemporaryDirectory() as tmp:
                out = Path(tmp) / "output"
                with patch.object(release, "fetch_published_releases", return_value=listing), \
                        patch.object(release, "etudes_version", return_value="0.6.0"), \
                        patch.object(release.Path, "read_text",
                                     side_effect=lambda *a, **k: json.dumps(payload)
                                     if str(a[0]).endswith("transcripts.json") else html,
                                     autospec=True), \
                        patch.dict("os.environ", {"GITHUB_OUTPUT": str(out)}), \
                        redirect_stderr(StringIO()), redirect_stdout(StringIO()):
                    self.assertEqual(release.main(), code)
                self.assertEqual(out.read_text(), output)

    def test_remote_tag_lookup_error_returns_failure(self):
        error = OSError("offline")
        stderr = StringIO()
        with patch.object(release, "fetch_published_releases", side_effect=error), redirect_stderr(stderr):
            self.assertEqual(release.main(), 1)
        self.assertIn("Pages release gate", stderr.getvalue())
        self.assertIn("offline", stderr.getvalue())

    def test_release_api_paginates_and_uses_github_token_when_available(self):
        class Response:
            def __init__(self, data):
                self.data = data

            def __enter__(self):
                return self

            def __exit__(self, *_args):
                return False

            def read(self):
                return json.dumps(self.data).encode()

        first = [release_row(f"v0.4.{n}") for n in range(100)]
        second = [release_row("sweep-v0.5.2")]
        with patch.dict("os.environ", {"GH_TOKEN": "test-token"}, clear=False):
            with patch.object(release.urllib.request, "urlopen",
                              side_effect=[Response(first), Response(second)]) as open_url:
                self.assertEqual(release.fetch_published_releases(), first + second)
        self.assertIn("page=1", open_url.call_args_list[0].args[0].full_url)
        self.assertIn("page=2", open_url.call_args_list[1].args[0].full_url)
        self.assertEqual(open_url.call_args_list[0].args[0].get_header("Authorization"),
                         "Bearer test-token")
        request = open_url.call_args_list[0].args[0]
        self.assertEqual(request.get_header("Accept"), "application/vnd.github+json")
        self.assertEqual(request.get_header("X-github-api-version"), "2022-11-28")


class PagesReleaseWorkflowTests(unittest.TestCase):
    def test_deployment_is_triggered_once_by_a_stable_release_or_promotion(self):
        # `published` and `released` both fire for one stable publish; with
        # both listed, every publish deployed twice. `released` alone covers a
        # stable publish and a prerelease promoted to a release.
        lines = workflow_lines()
        events = lines[lines.index("on:"):lines.index("permissions: {}")]
        self.assertEqual(significant(events), ["on:", "  release:", "    types: [released]"])

    def test_live_tag_gate_decides_whether_the_deploy_job_runs(self):
        gate = step_containing(named_steps("gate"), "Refuse unpublished or stale page versions")
        self.assertIn("run: python3 scripts/check-pages-release.py", gate)
        self.assertIn("id: gate", gate)
        self.assertNotIn("continue-on-error", gate)
        gate_job = "\n".join(significant(job_lines("gate")))
        self.assertIn("deploy: ${{ steps.gate.outputs.deploy }}", gate_job)
        self.assertNotIn("upload-pages-artifact", gate_job)
        self.assertNotIn("deploy-pages", gate_job)
        deploy = significant(job_lines("deploy"))
        self.assertIn("    needs: gate", deploy)
        self.assertIn("    if: needs.gate.outputs.deploy == 'true'", deploy)
        step_containing(named_steps("deploy"), "actions/upload-pages-artifact@")
        step_containing(named_steps("deploy"), "actions/deploy-pages@")

    def test_only_the_deploy_job_can_write_pages(self):
        lines = workflow_lines()
        self.assertIn("permissions: {}", lines)
        self.assertNotIn("pages: write", "\n".join(job_lines("gate")))
        self.assertIn("pages: write", "\n".join(job_lines("deploy")))

    def test_deployment_checks_event_action_and_exact_per_tool_tag(self):
        step = step_containing(named_steps("gate"), "Refuse invalid Pages release events")
        self.assertIn('if [ "$GITHUB_EVENT_NAME" != "release" ]; then', step)
        self.assertIn("RELEASE_ACTION: ${{ github.event.action }}", step)
        self.assertIn('"$RELEASE_ACTION" != "released"', step)
        self.assertNotIn('"published"', step)
        # GitHub sets no GITHUB_EVENT_ACTION; reading it refused every release.
        self.assertNotIn("GITHUB_EVENT_ACTION", step)
        self.assertIn(r"^refs/tags/(sweep|stash|unpack|pack|etudes)-v[0-9]+\.[0-9]+\.[0-9]+$", step)
        self.assertIn("exit 1", step)

    def test_checkouts_are_pinned_to_the_release_tag_tree_without_credentials(self):
        for job in ("gate", "deploy"):
            with self.subTest(job=job):
                checkout = step_containing(named_steps(job), "actions/checkout@")
                self.assertIn("ref: ${{ github.sha }}", checkout)
                self.assertIn("commit GitHub associated with this release event", checkout)
                self.assertIn("persist-credentials: false", checkout)
                self.assertNotIn("ref: main", checkout)

    def test_prereleases_do_not_deploy_until_promoted(self):
        lines = job_lines("gate")
        end = next(i for i, line in enumerate(lines) if line.startswith("    runs-on:"))
        joined = " ".join(line.strip() for line in significant(lines[:end]))
        self.assertIn("github.event.release.draft == false", joined)
        self.assertIn("github.event.release.prerelease == false", joined)


if __name__ == "__main__":
    unittest.main()
