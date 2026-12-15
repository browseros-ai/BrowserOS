"""Series execution validates its complete input list before applying patches."""

import io
import subprocess
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

from ...core.context import Context
from ...lib.testing import MockBrowserOSRoot
from .series_patches import apply_series_patches_impl


class SeriesInputTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        package = MockBrowserOSRoot(self.root / "package")
        self.ctx = Context(root_dir=package.root, chromium_src=self.root / "src")
        self.series = self.ctx.get_series_patches_dir()
        (self.series / "first.patch").write_text("first")
        (self.series / "second.patch").write_text("second")
        (self.series / "series").write_text("# common\nfirst.patch # inline note\n")

    def test_common_and_platform_patch_order_is_preserved(self):
        (self.series / "series.macos").write_text("\nsecond.patch\n")
        with (
            mock.patch(
                "bos_build.steps.patches.series_patches.get_platform",
                return_value="macos",
            ),
            mock.patch(
                "bos_build.steps.patches.series_patches.apply_single_patch",
                return_value=(True, ""),
            ) as apply,
        ):
            applied, failed = apply_series_patches_impl(self.ctx)
        self.assertEqual(
            applied, [self.series / "first.patch", self.series / "second.patch"]
        )
        self.assertEqual(failed, [])
        self.assertEqual([call.args[0] for call in apply.call_args_list], applied)

    def test_series_failure_identifies_patch_and_stage_without_git_output(self):
        src = self.ctx.chromium_src
        src.mkdir()
        subprocess.run(["git", "init", "-q"], cwd=src, check=True)
        patch = self.series / "first.patch"
        patch.write_text(
            "--- a/synthetic-marker\n+++ b/synthetic-marker\n"
            "@@ -1 +1 @@\n-old\n+new\n"
        )
        for dry_run, stage in ((True, "--check"), (False, "--3way")):
            with self.subTest(dry_run=dry_run):
                output = io.StringIO()
                with redirect_stderr(output), redirect_stdout(output):
                    result = apply_series_patches_impl(self.ctx, dry_run=dry_run)
                self.assertEqual(result, ([], [patch]))
                self.assertNotIn("synthetic-marker", output.getvalue())
                self.assertIn("first.patch", output.getvalue())
                self.assertIn(stage, output.getvalue())

    def test_outside_platform_entry_stops_before_valid_common_patch(self):
        (self.root / "outside.patch").write_text("outside")
        (self.series / "series.macos").write_text("../outside.patch\n")
        with (
            mock.patch(
                "bos_build.steps.patches.series_patches.get_platform",
                return_value="macos",
            ),
            mock.patch(
                "bos_build.steps.patches.series_patches.apply_single_patch"
            ) as apply,
        ):
            with self.assertRaisesRegex(
                ValueError, "Series patch path must stay within"
            ):
                apply_series_patches_impl(self.ctx)
            apply.assert_not_called()

    def test_link_outside_series_directory_is_rejected_at_execution(self):
        outside = self.root / "outside.patch"
        outside.write_text("outside")
        (self.series / "link.patch").symlink_to(outside)
        (self.series / "series").write_text("first.patch\nlink.patch\n")
        with mock.patch(
            "bos_build.steps.patches.series_patches.apply_single_patch"
        ) as apply:
            with self.assertRaisesRegex(
                ValueError, "Series patch path must stay within"
            ):
                apply_series_patches_impl(self.ctx)
            apply.assert_not_called()


if __name__ == "__main__":
    unittest.main()
