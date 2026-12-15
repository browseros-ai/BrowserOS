#!/usr/bin/env python3
"""Tests for non-interactive batch patch application."""

import io
import subprocess
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from types import SimpleNamespace
from typing import cast

from bos_build.core.context import Context
from bos_build.patchkit.batch_apply import (
    apply_all_patches,
    check_patch_applies,
    find_patch_files,
)


def _git(cwd: Path, *args: str) -> None:
    subprocess.run(
        ["git", *args],
        cwd=cwd,
        check=True,
        capture_output=True,
        env={
            "GIT_AUTHOR_NAME": "t",
            "GIT_AUTHOR_EMAIL": "t@t",
            "GIT_COMMITTER_NAME": "t",
            "GIT_COMMITTER_EMAIL": "t@t",
            "PATH": "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin",
            "HOME": str(cwd),
        },
    )


def _make_repo(root: Path) -> Path:
    repo = root / "src"
    repo.mkdir()
    _git(repo, "init", "-q")
    (repo / "chrome").mkdir()
    (repo / "chrome" / "a.txt").write_text("line one\nline two\n")
    _git(repo, "add", "-A")
    _git(repo, "commit", "-qm", "base")
    return repo


def _make_patch(repo: Path, patches_dir: Path) -> None:
    """Produce a real git diff patch for chrome/a.txt into patches_dir."""
    (repo / "chrome" / "a.txt").write_text("line one\nline two changed\n")
    diff = subprocess.run(
        ["git", "diff"],
        cwd=repo,
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    _git(repo, "checkout", "--", "chrome/a.txt")
    patch_path = patches_dir / "chrome" / "a.txt"
    patch_path.parent.mkdir(parents=True)
    patch_path.write_text(diff)


class BatchApplyTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.repo = _make_repo(self.root)
        self.patches_dir = self.root / "chromium_patches"
        self.patches_dir.mkdir()

    def _ctx(self) -> Context:
        return cast(
            Context,
            SimpleNamespace(
                chromium_src=self.repo,
                get_patch_root=lambda: self.root,
                get_base_commit_path=lambda: self.root / "BASE_COMMIT",
                get_patches_dir=lambda: self.patches_dir,
            ),
        )

    def test_applies_valid_patch_set(self):
        _make_patch(self.repo, self.patches_dir)

        applied, failed = apply_all_patches(self._ctx())

        self.assertEqual((applied, failed), (1, []))
        self.assertIn("line two changed", (self.repo / "chrome" / "a.txt").read_text())

    def test_corrupt_patch_reports_failure(self):
        bad = self.patches_dir / "chrome" / "a.txt"
        bad.parent.mkdir(parents=True)
        bad.write_text("this is not a patch\n")

        applied, failed = apply_all_patches(self._ctx())

        self.assertEqual(applied, 0)
        self.assertEqual(len(failed), 1)

    def test_batch_failure_identifies_patch_and_stage_without_git_output(self):
        patch = self.patches_dir / "example.patch"
        # Git repeats the missing filename from the diff in its diagnostics.
        patch.write_text(
            "--- a/synthetic-marker\n+++ b/synthetic-marker\n"
            "@@ -1 +1 @@\n-old\n+new\n"
        )
        for dry_run, stage in ((True, "--check"), (False, "--3way")):
            with self.subTest(dry_run=dry_run):
                output = io.StringIO()
                with redirect_stderr(output), redirect_stdout(output):
                    result = apply_all_patches(self._ctx(), dry_run=dry_run)
                self.assertEqual(result, (0, ["example.patch"]))
                self.assertNotIn("synthetic-marker", output.getvalue())
                self.assertIn("example.patch", output.getvalue())
                self.assertIn(stage, output.getvalue())

    def test_missing_patches_dir_is_a_noop(self):
        ctx = cast(
            Context,
            SimpleNamespace(
                chromium_src=self.repo,
                get_patch_root=lambda: self.root,
                get_patches_dir=lambda: self.root / "nope",
            ),
        )
        self.assertEqual(apply_all_patches(ctx), (0, []))

    def test_find_patch_files_skips_markers_and_hidden(self):
        (self.patches_dir / "a.patch").write_text("x")
        (self.patches_dir / "b.deleted").write_text("x")
        (self.patches_dir / "c.binary").write_text("x")
        (self.patches_dir / "d.rename").write_text("x")
        (self.patches_dir / ".hidden").write_text("x")

        names = [p.name for p in find_patch_files(self.patches_dir)]
        self.assertEqual(names, ["a.patch"])

    def test_find_patch_files_skips_root_metadata_but_not_nested_yaml(self):
        (self.patches_dir / ".features.yaml").write_text("x")
        (self.patches_dir / ".store.yaml").write_text("x")
        (self.patches_dir / "features.yaml").write_text("x")
        (self.patches_dir / "store.yaml").write_text("x")
        nested = self.patches_dir / "chrome" / "app"
        nested.mkdir(parents=True)
        (nested / "features.yaml").write_text("x")

        names = [
            str(p.relative_to(self.patches_dir))
            for p in find_patch_files(self.patches_dir)
        ]
        self.assertEqual(names, ["chrome/app/features.yaml"])

    def test_dry_run_reports_without_modifying_tree(self):
        _make_patch(self.repo, self.patches_dir)

        applied, failed = apply_all_patches(self._ctx(), dry_run=True)

        self.assertEqual((applied, failed), (1, []))
        self.assertNotIn(
            "line two changed", (self.repo / "chrome" / "a.txt").read_text()
        )

    def _nested_store(self):
        fixture = self.root / "v8-fixture"
        fixture.mkdir()
        v8_src = _make_repo(fixture)
        v8_src.rename(self.repo / "v8")
        v8_src = self.repo / "v8"
        v8_base = subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=v8_src, text=True
        ).strip()
        _git(self.repo, "update-index", "--add", "--cacheinfo", "160000", v8_base, "v8")
        _git(self.repo, "commit", "-qm", "pin V8")
        chromium_base = subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=self.repo, text=True
        ).strip()
        (self.root / "BASE_COMMIT").write_text(chromium_base)
        v8_store = self.root / "v8_patches"
        v8_store.mkdir()
        (v8_store / ".store.yaml").write_text("base_commit: " + v8_base + "\n")
        _make_patch(v8_src, v8_store)
        _make_patch(self.repo, self.patches_dir)
        return v8_src, v8_store

    def test_applies_both_repository_stores(self):
        v8_src, _store = self._nested_store()
        self.assertEqual(apply_all_patches(self._ctx()), (2, []))
        for repo in (self.repo, v8_src):
            self.assertIn("line two changed", (repo / "chrome/a.txt").read_text())

    def test_nested_dry_run_does_not_change_either_repository(self):
        v8_src, _store = self._nested_store()
        self.assertEqual(apply_all_patches(self._ctx(), dry_run=True), (2, []))
        for repo in (self.repo, v8_src):
            self.assertNotIn("line two changed", (repo / "chrome/a.txt").read_text())

    def test_reset_reapplies_each_store_against_its_own_base(self):
        self._nested_store()
        self.assertEqual(apply_all_patches(self._ctx()), (2, []))
        base = (self.root / "BASE_COMMIT").read_text()
        self.assertEqual(apply_all_patches(self._ctx(), reset_to=base), (2, []))

    def test_wrong_v8_head_blocks_both_stores_in_every_mode(self):
        v8_src, _store = self._nested_store()
        # Identical files let every patch apply; only the revision is wrong.
        _git(v8_src, "commit", "--allow-empty", "-qm", "different V8 revision")
        base = (self.root / "BASE_COMMIT").read_text()
        for options in ({}, {"dry_run": True}, {"reset_to": base}):
            with self.subTest(options=options):
                with self.assertRaisesRegex(
                    RuntimeError, "V8 checkout HEAD does not match"
                ):
                    apply_all_patches(self._ctx(), **options)
                for repo in (self.repo, v8_src):
                    self.assertEqual(
                        (repo / "chrome/a.txt").read_text(), "line one\nline two\n"
                    )

    def test_stale_v8_pin_fails_before_chromium_mutation(self):
        _src, store = self._nested_store()
        (store / ".store.yaml").write_text("base_commit: " + "b" * 40 + "\n")
        with self.assertRaisesRegex(RuntimeError, "pinned V8 gitlink"):
            apply_all_patches(self._ctx())
        self.assertNotIn("line two changed", (self.repo / "chrome/a.txt").read_text())

    def test_v8_patch_failure_blocks_dependent_chromium_patches(self):
        _src, store = self._nested_store()
        (store / "chrome/a.txt").write_text("corrupt patch")
        applied, failed = apply_all_patches(self._ctx())
        self.assertEqual(applied, 0)
        self.assertEqual(failed, ["v8/chrome/a.txt"])
        self.assertNotIn("line two changed", (self.repo / "chrome/a.txt").read_text())


class CheckPatchAppliesTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.repo = _make_repo(self.root)
        self.patches_dir = self.root / "chromium_patches"
        self.patches_dir.mkdir()

    def test_clean_patch_passes_and_tree_untouched(self):
        _make_patch(self.repo, self.patches_dir)

        ok, error = check_patch_applies(
            self.patches_dir / "chrome" / "a.txt", self.repo
        )

        self.assertTrue(ok)
        self.assertIsNone(error)
        self.assertNotIn(
            "line two changed", (self.repo / "chrome" / "a.txt").read_text()
        )

    def test_failing_patch_returns_only_a_safe_check_diagnostic(self):
        bad = self.patches_dir / "chrome" / "a.txt"
        bad.parent.mkdir(parents=True)
        bad.write_text(
            "--- a/synthetic-marker\n+++ b/synthetic-marker\n"
            "@@ -1,1 +1,1 @@\n-no such line\n+replacement\n"
        )

        ok, error = check_patch_applies(bad, self.repo)

        self.assertFalse(ok)
        self.assertIn("git apply --check", error or "")
        self.assertNotIn("synthetic-marker", error or "")


if __name__ == "__main__":
    unittest.main()
