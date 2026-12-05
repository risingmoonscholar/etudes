"""Fault cases for the release gate; no network or user files are used."""
import importlib.util
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import Mock

spec = importlib.util.spec_from_file_location(
    "check_release", Path(__file__).with_name("check-release.py"))
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)


class ReleaseGate(unittest.TestCase):
    def setUp(self):
        self.expected = {tool: f"{tool}-v0.6.0"
                         for tool in ("sweep", "stash", "unpack", "pack", "etudes")}
        self.readme = "\n".join(
            f"cargo install --locked --git {release.REPO} --tag {tag} {tool}-cli"
            for tool, tag in self.expected.items())

    def test_all_documented_pins_are_required(self):
        self.assertEqual(release.pins(self.readme), self.expected)
        for tool in self.expected:
            with self.subTest(tool=tool), self.assertRaisesRegex(RuntimeError, tool):
                release.pins("\n".join(line for line in self.readme.splitlines()
                                       if not line.endswith(f" {tool}-cli")))

    def test_matching_version_strings_do_not_prove_a_tag_exists(self):
        listing = "\n".join(f"{'a' * 40}\trefs/tags/{tag}"
                            for tag in self.expected.values())
        release.check_tags(self.expected, listing)
        for tag in self.expected.values():
            with self.subTest(tag=tag), self.assertRaisesRegex(RuntimeError, f"unpublished tags: {tag}"):
                release.check_tags(self.expected, listing.replace(f"/{tag}", "/missing"))

    def test_a_similarly_named_tag_does_not_satisfy_the_pin(self):
        listing = "\n".join(f"{'a' * 40}\trefs/tags/{tag}-old"
                            for tag in self.expected.values())
        with self.assertRaisesRegex(RuntimeError, "unpublished tags"):
            release.check_tags(self.expected, listing)

    def test_a_lightweight_release_tag_fails(self):
        annotated = "\n".join(f"{'a' * 40}\trefs/tags/{tag}\n{'b' * 40}\trefs/tags/{tag}^{{}}"
                               for tag in self.expected.values())
        release.check_annotated(self.expected, annotated)
        for tag in self.expected.values():
            light = annotated.replace(f"refs/tags/{tag}^{{}}", "refs/tags/other^{}")
            with self.subTest(tag=tag), self.assertRaisesRegex(RuntimeError, f"lightweight release tags.*{tag}"):
                release.check_annotated(self.expected, light)

    def test_older_lightweight_tags_do_not_fail(self):
        # Only the pinned tags are checked; an older lightweight tag is not.
        listing = "\n".join(f"{'a' * 40}\trefs/tags/{tag}\n{'b' * 40}\trefs/tags/{tag}^{{}}"
                             for tag in self.expected.values())
        listing += f"\n{'c' * 40}\trefs/tags/stash-v0.5.2"
        release.check_annotated(self.expected, listing)

    def test_wrong_installed_version_fails(self):
        for tool in self.expected:
            with self.subTest(tool=tool), self.assertRaisesRegex(RuntimeError, "unexpected version"):
                release.check_version(tool, "unused", "0.6.0", Mock(return_value=f"{tool} 0.5.4\n"))

    def test_zero_exit_without_moving_files_is_not_success(self):
        for tool in ("sweep", "stash"):
            with self.subTest(tool=tool), tempfile.TemporaryDirectory() as directory:
                with self.assertRaisesRegex(RuntimeError, "success without"):
                    release.smoke(tool, "unused", Path(directory), Mock(return_value="{}"))

    def test_pack_must_create_the_archive(self):
        with tempfile.TemporaryDirectory() as directory, self.assertRaisesRegex(RuntimeError, "without creating"):
            release.smoke_pack("pack", "etudes", Path(directory), Mock(return_value="{}"))

    def test_undo_must_remove_the_recorded_archive(self):
        def invoke(args):
            if args[0] == "pack":
                with tarfile.open(args[3], "w:gz") as archive:
                    archive.add(args[1] / "ordinary.txt", arcname="ordinary.txt")
                return '{"details":{"undo":{"id":"packed-id"}}}'
            self.assertEqual(args, ["etudes", "undo", "packed-id"])
            return ""

        with tempfile.TemporaryDirectory() as directory, self.assertRaisesRegex(RuntimeError, "without removing"):
            release.smoke_pack("pack", "etudes", Path(directory), invoke)


if __name__ == "__main__":
    unittest.main()
