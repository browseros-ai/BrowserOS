"""Run the public patches CLI against a private pair of local Git repositories."""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from typer.testing import CliRunner

from bos_build.browseros import app
from bos_build.lib import paths


def git(repo: Path, *args: str) -> str:
    return subprocess.check_output(
        ["git", "-c", "user.name=Test", "-c", "user.email=test@example.org", *args],
        cwd=repo,
        text=True,
        stderr=subprocess.PIPE,
    ).strip()


def commit(repo: Path, message: str) -> str:
    (repo / "patch").write_text(message)
    git(repo, "add", "patch")
    git(repo, "commit", "-qm", message)
    return git(repo, "rev-parse", "HEAD")


class PatchesEnsureTest(unittest.TestCase):
    def setUp(self):
        tmp = self.enterContext(tempfile.TemporaryDirectory())
        self.remote = Path(tmp) / "upstream"
        self.checkout = Path(tmp) / "chromium"
        self.enterContext(
            mock.patch.object(paths, "default_patch_root", return_value=self.checkout)
        )
        self.enterContext(
            mock.patch.dict(
                os.environ,
                {
                    "BROWSEROS_PATCHES_REPO": str(self.remote),
                    "GIT_CONFIG_GLOBAL": os.devnull,
                },
            )
        )
        git(Path(tmp), "init", "-q", "-b", "main", str(self.remote))
        self.seed = commit(self.remote, "seed")

    def ensure(self, expected: str, *args: str, exit_code: int = 0) -> str:
        result = CliRunner().invoke(app, ["patches", "ensure", *args])
        self.assertEqual(result.exit_code, exit_code, result.output or result.exception)
        self.assertEqual(result.stdout.splitlines()[-1], f"patches={expected}")
        self.assertEqual(git(self.checkout, "rev-parse", "HEAD"), expected)
        return result.output

    def test_clones_override_at_main_and_repeats_without_moving(self):
        git(self.remote, "switch", "-qc", "other")
        commit(self.remote, "other")
        self.ensure(self.seed)
        self.assertEqual((self.checkout / "patch").read_text(), "seed")
        self.ensure(self.seed)

    def test_updates_clean_checkout_without_rewriting_a_user_branch(self):
        self.ensure(self.seed)
        git(self.checkout, "switch", "-qc", "mine")
        updated = commit(self.remote, "updated")
        self.ensure(updated)
        self.assertEqual(git(self.checkout, "rev-parse", "mine"), self.seed)
        self.assertEqual(git(self.checkout, "branch", "--show-current"), "")
        self.ensure(commit(self.remote, "newer"))

    def test_pins_remote_branch_and_commit_then_returns_to_main(self):
        git(self.remote, "switch", "-qc", "feature/one")
        tip = commit(self.remote, "feature")
        self.ensure(tip, "--ref", "feature/one")
        git(self.checkout, "branch", "feature/one", self.seed)
        self.ensure(commit(self.remote, "next"), "--ref", "feature/one")
        self.assertEqual(git(self.checkout, "rev-parse", "feature/one"), self.seed)
        self.ensure(tip, "--ref", tip)
        self.ensure(self.seed)

    def test_preserves_index_worktree_and_untracked_files_even_when_pinned(self):
        self.ensure(self.seed)
        tip = commit(self.remote, "next")
        patch = self.checkout / "patch"
        patch.write_text("staged")
        git(self.checkout, "add", "patch")
        patch.write_text("edited")
        draft = self.checkout / "draft"
        draft.write_text("untracked")
        for args, code in [((), 0), (("--ref", tip), 1)]:
            output = self.ensure(self.seed, *args, exit_code=code)
            self.assertIn("uncommitted", output)
            self.assertIn("patch", output)
            self.assertIn("draft", output)
            self.assertEqual(git(self.checkout, "show", ":patch"), "staged")
            self.assertEqual(patch.read_text(), "edited")
            self.assertEqual(draft.read_text(), "untracked")
            self.assertEqual(git(self.checkout, "branch", "--show-current"), "main")

    def test_preserves_unpushed_commit_on_user_branch_and_detached_head(self):
        self.ensure(self.seed)
        git(self.checkout, "switch", "-qc", "mine")
        local = commit(self.checkout, "work in progress")
        updated = commit(self.remote, "upstream")
        for branch in ("mine", ""):
            if not branch:
                git(self.checkout, "switch", "--detach", "-q")
                git(self.checkout, "branch", "-d", "mine")
            for args, code in [((), 0), (("--ref", updated), 1)]:
                output = self.ensure(local, *args, exit_code=code)
                self.assertIn("unpushed", output)
                self.assertIn("work in progress", output)
                self.assertEqual(git(self.checkout, "branch", "--show-current"), branch)
                self.assertEqual(
                    (self.checkout / "patch").read_text(), "work in progress"
                )

    def test_non_clone_never_uses_the_surrounding_public_repo(self):
        public = self.checkout.parent
        git(public, "init", "-q", "-b", "public")
        head = commit(public, "public")
        self.checkout.mkdir()
        (self.checkout / "keep").write_text("mine")
        result = CliRunner().invoke(app, ["patches", "ensure"])
        self.assertEqual(result.exit_code, 1, result.output)
        self.assertIn(str(self.checkout), result.output)
        self.assertEqual(git(public, "rev-parse", "HEAD"), head)
        self.assertEqual((self.checkout / "keep").read_text(), "mine")

    def test_refuses_missing_remote_branch_without_moving(self):
        self.ensure(self.seed)
        git(self.checkout, "branch", "local-only")
        result = CliRunner().invoke(app, ["patches", "ensure", "--ref", "local-only"])
        self.assertEqual(result.exit_code, 1)
        self.assertIn("local-only", result.output)
        self.assertIsInstance(result.exception, SystemExit)
        self.assertEqual(git(self.checkout, "rev-parse", "HEAD"), self.seed)

    def test_resolves_numeric_remote_branch_even_with_same_local_name(self):
        self.ensure(self.seed)
        git(self.checkout, "branch", "1580")
        git(self.remote, "switch", "-qc", "1580")
        updated = commit(self.remote, "milestone")
        self.ensure(updated, "--ref", "1580")
        self.assertEqual(git(self.checkout, "rev-parse", "1580"), self.seed)

    def test_preserves_pending_work_during_an_interrupted_merge(self):
        self.ensure(self.seed)
        git(self.remote, "switch", "-qc", "topic")
        tip = commit(self.remote, "incoming")
        self.ensure(self.seed)
        git(self.checkout, "merge", "--no-ff", "--no-commit", tip)
        git(
            self.checkout, "restore", "--source=HEAD", "--staged", "--worktree", "patch"
        )
        output = self.ensure(self.seed)
        self.assertIn("merge", output)
        self.assertIn("merge", self.ensure(self.seed, "--ref", tip, exit_code=1))
        self.assertEqual(git(self.checkout, "rev-parse", "MERGE_HEAD"), tip)

    def test_fetches_new_branches_in_a_single_branch_clone(self):
        git(
            self.remote.parent,
            "clone",
            "-q",
            "--single-branch",
            str(self.remote),
            str(self.checkout),
        )
        git(self.remote, "switch", "-qc", "new")
        self.ensure(commit(self.remote, "new branch"), "--ref", "new")
