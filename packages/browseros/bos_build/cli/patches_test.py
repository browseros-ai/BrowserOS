"""Run the public patches CLI against a private pair of local Git repositories."""

import os
import subprocess
import tempfile
import unittest
from contextlib import chdir
from pathlib import Path
from unittest import mock

from typer.testing import CliRunner

from bos_build.browseros import app
from bos_build.lib import paths
from bos_build.lib.git import git_output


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
        # Fixture setup must never inherit a hook's index or real checkout.
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        env.update(
            BROWSEROS_PATCHES_REPO=str(self.remote),
            GIT_CONFIG_GLOBAL=os.devnull,
            GIT_CONFIG_NOSYSTEM="1",
            GIT_ALLOW_PROTOCOL="file",
            LC_ALL="C",
        )
        self.enterContext(mock.patch.dict(os.environ, env, clear=True))
        git(Path(tmp), "init", "-q", "-b", "main", str(self.remote))
        self.seed = commit(self.remote, "seed")

    def ensure(self, expected: str, *args: str, exit_code: int = 0) -> str:
        result = CliRunner().invoke(app, ["patches", "ensure", *args])
        self.assertEqual(result.exit_code, exit_code, result.output or result.exception)
        self.assertTrue(result.stdout, result.output)
        self.assertEqual(result.stdout.splitlines()[-1], f"patches={expected}")
        self.assertEqual(git(self.checkout, "rev-parse", "HEAD"), expected)
        return result.output

    def test_clones_override_at_main_and_repeats_without_moving(self):
        git(self.remote, "switch", "-qc", "other")
        commit(self.remote, "other")
        self.ensure(self.seed)
        self.assertEqual((self.checkout / "patch").read_text(), "seed")
        self.ensure(self.seed)

    def test_relative_override_uses_the_callers_directory_on_every_run(self):
        with (
            chdir(self.remote.parent),
            mock.patch.dict(os.environ, BROWSEROS_PATCHES_REPO="upstream"),
        ):
            self.ensure(self.seed)
            tip = commit(self.remote, "updated")
            self.ensure(tip)
            self.assertEqual(git(self.checkout, "rev-parse", "origin/main"), tip)

    def test_clones_explicit_branch_without_main(self):
        git(self.remote, "branch", "-m", "release")
        self.ensure(self.seed, "--ref", "release")
        self.ensure(commit(self.remote, "next"), "--ref", "release")

    def test_clones_explicit_commit_without_main(self):
        git(self.remote, "branch", "-m", "trunk")
        commit(self.remote, "newer")
        self.ensure(self.seed, "--ref", self.seed)
        self.assertEqual((self.checkout / "patch").read_text(), "seed")

    def test_invalid_initial_pin_leaves_no_partial_checkout(self):
        result = CliRunner().invoke(app, ["patches", "ensure", "--ref", "missing"])
        self.assertEqual(result.exit_code, 1)
        self.assertIn("missing", result.output)
        self.assertFalse(self.checkout.exists())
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
        self.ensure(self.seed)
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

    def test_refreshes_stale_tracking_names_without_moving_local_branches(self):
        git(self.remote, "branch", "topic")
        self.ensure(self.seed)
        git(self.checkout, "switch", "-qc", "topic")
        git(self.checkout, "tag", "local-tag")
        git(self.checkout, "config", "fetch.pruneTags", "true")
        git(self.remote, "branch", "-m", "topic", "topic/next")
        tip = commit(self.remote, "advance")
        self.ensure(tip, "--ref", tip)
        self.assertEqual(git(self.checkout, "rev-parse", "origin/main"), tip)
        self.assertEqual(
            git(self.checkout, "rev-parse", "origin/topic/next"), self.seed
        )
        git(self.remote, "branch", "-m", "topic/next", "topic")
        self.ensure(commit(self.remote, "advance again"))
        self.assertEqual(git(self.checkout, "rev-parse", "origin/topic"), self.seed)
        self.assertEqual(git(self.checkout, "rev-parse", "topic"), self.seed)
        self.assertEqual(git(self.checkout, "rev-parse", "local-tag"), self.seed)

    def test_stale_tracking_tip_cannot_hide_a_now_unpublished_branch(self):
        git(self.remote, "switch", "-qc", "topic")
        local = commit(self.remote, "removed upstream")
        git(self.remote, "switch", "-q", "main")
        self.ensure(self.seed)
        git(self.checkout, "branch", "mine", "origin/topic")
        git(self.remote, "branch", "-D", "topic")
        git(self.remote, "branch", "topic/next")
        self.assert_held(commit(self.remote, "advance"), "removed upstream")
        self.assertEqual(git(self.checkout, "rev-parse", "origin/topic"), local)

    def test_ignores_inherited_git_repository_and_index(self):
        self.ensure(self.seed)
        other = self.checkout.parent / "other"
        git(self.remote, "clone", "-q", str(self.remote), str(other))
        updated = commit(self.remote, "upstream")
        env = {
            "GIT_DIR": str(other / ".git"),
            "GIT_INDEX_FILE": str(other / ".git/index"),
        }
        result = CliRunner().invoke(app, ["patches", "ensure"], env=env)
        self.assertEqual(result.exit_code, 0, result.output)
        self.assertEqual(git(other, "rev-parse", "HEAD"), self.seed)
        self.assertEqual(git(other, "status", "--porcelain"), "")
        self.assertEqual(git(self.checkout, "rev-parse", "HEAD"), updated)
        self.assertEqual(git(self.checkout, "status", "--porcelain"), "")

    def test_refuses_a_linked_worktree_before_fetch(self):
        primary = self.remote.parent / "primary"
        git(self.remote, "clone", "-q", str(self.remote), str(primary))
        git(primary, "worktree", "add", "-q", "--detach", str(self.checkout))
        commit(self.remote, "new version")
        result = CliRunner().invoke(app, ["patches", "ensure"])
        self.assertEqual(result.exit_code, 1, result.output)
        self.assertIn("separate", result.output)
        self.assertEqual(git(primary, "rev-parse", "origin/main"), self.seed)
        self.assertEqual(git(self.checkout, "rev-parse", "HEAD"), self.seed)

    def test_ignores_counted_checkout_config_but_preserves_transport(self):
        self.ensure(self.seed)
        updated = commit(self.remote, "upstream")
        env = {
            "GIT_CONFIG_COUNT": "3",
            "GIT_CONFIG_KEY_0": "core.bare",
            "GIT_CONFIG_VALUE_0": "true",
            "GIT_CONFIG_KEY_1": f"url.{self.remote.as_uri()}.insteadOf",
            "GIT_CONFIG_VALUE_1": "test:patches",
            "GIT_CONFIG_KEY_2": "core.workTree",
            "GIT_CONFIG_VALUE_2": str(self.remote),
        }
        with mock.patch.dict(os.environ, env, BROWSEROS_PATCHES_REPO="test:patches"):
            result = CliRunner().invoke(app, ["patches", "ensure"])
            config = git_output(self.checkout, "config", "--list")
        self.assertEqual(result.exit_code, 0, result.output)
        self.assertEqual(git(self.checkout, "rev-parse", "HEAD"), updated)
        self.assertNotIn("core.bare=true", config)
        self.assertNotIn("core.worktree=", config)

    def test_redacts_credentials_from_failed_git_trace(self):
        env = {
            "BROWSEROS_PATCHES_REPO": "https://user:dummy@hidden-token@localhost/patches",
            "GIT_TRACE": "1",
        }
        result = CliRunner().invoke(app, ["patches", "ensure"], env=env)
        self.assertEqual(result.exit_code, 1)
        self.assertNotIn("dummy", result.output)
        self.assertNotIn("hidden-token", result.output)
        self.assertIn("not allowed", result.output)

    def test_filters_parent_git_parameters_without_changing_quoted_values(self):
        self.ensure(self.seed)
        # Git uses both 'key=value' and 'key'='value' forms to pass -c to hooks.
        params = (
            "'core.bare=true' "
            r"'http.extraHeader'='X-Test: a '\''quoted'\'' core.bare value' "
            "'core.workTree'='other checkout'"
        )
        with mock.patch.dict(os.environ, GIT_CONFIG_PARAMETERS=params):
            config = git_output(self.checkout, "config", "--list").splitlines()
        self.assertNotIn("core.bare=true", config)
        self.assertNotIn("core.worktree=other checkout", config)
        self.assertIn("http.extraheader=X-Test: a 'quoted' core.bare value", config)

    def test_preserves_edits_hidden_by_index_flags(self):
        self.ensure(self.seed)
        git(self.remote, "commit", "-q", "--allow-empty", "-m", "advance")
        for flag in ("assume-unchanged", "skip-worktree"):
            with self.subTest(flag=flag):
                git(self.checkout, "update-index", f"--{flag}", "patch")
                (self.checkout / "patch").write_text("local edit")
                self.assertIn(f"{flag} on patch", self.ensure(self.seed))
                self.assertIn(
                    flag, self.ensure(self.seed, "--ref", "main", exit_code=1)
                )
                self.assertEqual((self.checkout / "patch").read_text(), "local edit")
                git(self.checkout, "update-index", f"--no-{flag}", "patch")

    def test_holds_clean_flagged_paths_without_clearing_flags(self):
        self.ensure(self.seed)
        tip = commit(self.remote, "advance")
        for flag in ("assume-unchanged", "skip-worktree"):
            git(self.checkout, "update-index", f"--{flag}", "patch")
            self.assert_held(tip, f"{flag} on patch")
            git(self.checkout, "update-index", f"--no-{flag}", "patch")
        self.ensure(tip)

    def test_dirty_check_leaves_the_index_byte_for_byte_unchanged(self):
        self.ensure(self.seed)
        index = self.checkout / ".git/index"
        before = index.read_bytes()
        os.utime(self.checkout / "patch", (100, 100))
        (self.checkout / "notes").write_text("local")
        self.assertIn("notes", self.ensure(self.seed))
        self.assertEqual(index.read_bytes(), before)

    def test_unpublished_commit_keeps_remote_tracking_refs_and_objects(self):
        self.ensure(self.seed)
        local = commit(self.checkout, "local")
        commit(self.remote, "remote")
        before = git(self.checkout, "show-ref")
        objects = git(self.checkout, "count-objects", "-v")
        self.assertIn("unpushed", self.ensure(local))
        self.assertIn("unpushed", self.ensure(local, "--ref", "main", exit_code=1))
        self.assertEqual(git(self.checkout, "show-ref"), before)
        self.assertEqual(git(self.checkout, "count-objects", "-v"), objects)

    def test_pins_a_new_tag_only_commit_without_moving_a_local_tag(self):
        self.ensure(self.seed)
        git(self.checkout, "tag", "saved", self.seed)
        git(self.remote, "switch", "-q", "--detach")
        tagged = commit(self.remote, "tagged only")
        git(self.remote, "tag", "-a", "saved", "-m", "published")
        git(self.remote, "switch", "-q", "main")
        self.ensure(tagged, "--ref", tagged)
        self.ensure(self.seed, "--ref", self.seed)
        self.assertEqual(git(self.checkout, "rev-parse", "refs/tags/saved"), self.seed)

    def test_applies_an_override_without_repointing_origin(self):
        self.ensure(self.seed)
        alternate = self.remote.parent / "alternate"
        git(self.remote.parent, "init", "-q", "-b", "main", str(alternate))
        pin = commit(alternate, "from alternate")
        with mock.patch.dict(os.environ, BROWSEROS_PATCHES_REPO=str(alternate)):
            self.ensure(pin, "--ref", pin)
        self.assertEqual(
            git(self.checkout, "remote", "get-url", "origin"), str(self.remote)
        )
        self.assertEqual(git(self.checkout, "rev-parse", "origin/main"), self.seed)

    def checkout_state(self):
        return (
            git(self.checkout, "symbolic-ref", "HEAD"),
            git(self.checkout, "show-ref", "--head"),
            git(self.checkout, "reflog", "show", "--all", "--format=%H %gs"),
            git(self.checkout, "count-objects", "-v"),
            (self.checkout / ".git/index").read_bytes(),
            (self.checkout / "patch").read_bytes(),
        )

    def assert_held(self, tip: str, reason: str):
        before = self.checkout_state()
        for args, code in [((), 0), (("--ref", tip), 1)]:
            with self.subTest(args=args):
                self.assertIn(reason, self.ensure(self.seed, *args, exit_code=code))
                self.assertEqual(self.checkout_state(), before)

    def add_ignored_and_upstream(self, local: str, incoming: str) -> str:
        self.ensure(self.seed)
        (self.checkout / ".git/info/exclude").write_text("*\n")
        (self.checkout / local).parent.mkdir(exist_ok=True)
        (self.checkout / local).write_text("mine")
        (self.remote / incoming).parent.mkdir(exist_ok=True)
        (self.remote / incoming).write_text("upstream")
        git(self.remote, "add", incoming)
        return commit(self.remote, "starts tracking incoming path")

    def test_ignored_collision_reports_the_file_and_keeps_head(self):
        self.assert_held(self.add_ignored_and_upstream("draft", "draft"), "draft")
        self.assertEqual((self.checkout / "draft").read_text(), "mine")

    def test_ignored_collision_uses_the_checkout_filesystem_for_case(self):
        tip = self.add_ignored_and_upstream("draft", "Draft")
        if (self.checkout / "Draft").exists():
            self.assert_held(tip, "draft")
        else:
            self.ensure(tip)
            self.assertEqual((self.checkout / "Draft").read_text(), "upstream")
        self.assertEqual((self.checkout / "draft").read_text(), "mine")

    def test_ignored_file_blocks_an_incoming_directory(self):
        tip = self.add_ignored_and_upstream("draft", "draft/file")
        self.assert_held(tip, "draft")
        self.assertEqual((self.checkout / "draft").read_text(), "mine")

    def test_ignored_directory_contents_block_an_incoming_file(self):
        tip = self.add_ignored_and_upstream("draft/file", "draft")
        self.assert_held(tip, "draft/file")
        self.assertEqual((self.checkout / "draft/file").read_text(), "mine")

    @unittest.skipIf(os.name == "nt", "Windows forbids CR and LF in filenames")
    def test_ignored_cr_and_incoming_lf_are_different_paths(self):
        tip = self.add_ignored_and_upstream("note\rfile", "note\nfile")
        self.ensure(tip)
        self.assertEqual((self.checkout / "note\rfile").read_text(), "mine")
        self.assertEqual((self.checkout / "note\nfile").read_text(), "upstream")

    def test_rejects_a_pin_known_only_to_the_local_object_store(self):
        self.ensure(self.seed)
        git(self.checkout, "switch", "-q", "--detach")
        local = commit(self.checkout, "local tag")
        git(self.checkout, "tag", "memo")
        git(self.checkout, "switch", "-q", "main")
        result = CliRunner().invoke(app, ["patches", "ensure", "--ref", local])
        self.assertEqual(result.exit_code, 1, result.output)
        self.assertIn(local, result.output)
        self.assertEqual(git(self.checkout, "rev-parse", "HEAD"), self.seed)
        self.assertEqual(git(self.checkout, "rev-parse", "memo"), local)

    def test_refuses_a_junction_to_another_clone(self):
        self.ensure(self.seed)
        commit(self.remote, "upstream")
        # Simulate only the Windows junction check so this also runs on POSIX.
        for junction in (self.checkout, self.checkout / ".git"):
            with mock.patch.object(
                Path,
                "is_junction",
                autospec=True,
                side_effect=lambda path: path == junction,
            ):
                result = CliRunner().invoke(app, ["patches", "ensure"])
            self.assertEqual(result.exit_code, 1, result.output)
            self.assertIn("separate Git clone", result.output)
            self.assertEqual(git(self.checkout, "rev-parse", "HEAD"), self.seed)
            self.assertEqual(git(self.checkout, "rev-parse", "origin/main"), self.seed)
