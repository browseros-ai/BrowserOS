#!/usr/bin/env python3
"""Tests for strict resume checkpoints."""

import json
import os
import subprocess
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from unittest import mock

from .context import Context
from .planner import load_profile, plan_runs, validate_package_inputs
from .products import get_product_descriptor
from .resume import (
    ResumeValidationError,
    _context_for_arch,
    attach_resume_state,
    checkpoint_path,
    make_resume_state,
    validate_resume_before_execution,
    validate_universal_inputs,
    write_step_checkpoint,
)
from .step import Step, get_step
from ..lib.testing import MockBrowserOSRoot, MockChromium


class _CompileStep(Step):
    name = "compile"
    produces = ["built_app"]


class _SignStep(Step):
    name = "sign_macos"
    produces = ["signed_app"]


class _PatchesStep(Step):
    name = "patches"


class _ChromiumReplaceStep(Step):
    name = "chromium_replace"


class _StringReplacesStep(Step):
    name = "string_replaces"


class ResumeCheckpointTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)
        self.repo_root = self.base / "repo"
        self.browseros = MockBrowserOSRoot(self.repo_root)
        (self.browseros.root / ".gitignore").write_text("/chromium/\n")
        self._init_repo(self.repo_root)
        self.chromium = MockChromium(self.base / "chromium").with_git()
        self.env = mock.patch.dict(
            os.environ,
            {
                "BROWSEROS_SERVER_RESOURCE_VERSION": "0.0.138",
                "BROWSERCLAW_SERVER_RESOURCE_VERSION": "0.0.138",
                "BUNDLED_PRODUCT_EXTENSION_VERSION": "0.0.132.0",
                "ONBOARDING_RESOURCE_VERSION": "0.0.36",
            },
        )
        self.env.start()
        self.addCleanup(self.env.stop)
        self.plan = (("x64", ("compile", "sign_macos")),)

    def _init_repo(self, root: Path) -> None:
        subprocess.run(
            ["git", "init", "--initial-branch=main"],
            cwd=root,
            check=True,
            capture_output=True,
        )
        subprocess.run(["git", "config", "user.name", "Resume test"], cwd=root, check=True)
        subprocess.run(
            ["git", "config", "user.email", "resume@example.invalid"],
            cwd=root,
            check=True,
        )
        subprocess.run(["git", "add", "."], cwd=root, check=True)
        subprocess.run(
            ["git", "commit", "-m", "initial"],
            cwd=root,
            check=True,
            capture_output=True,
        )

    def _context(
        self,
        resume_from: str = "sign_macos",
        plan: tuple[tuple[str, tuple[str, ...]], ...] | None = None,
        patch_root: Path | None = None,
        product: str = "browseros",
    ) -> Context:
        ctx = Context(
            root_dir=self.browseros.root,
            patch_root=patch_root,
            chromium_src=self.chromium.src,
            architecture="x64",
            plan_architectures=("x64",),
            build_type="release",
            product=get_product_descriptor(product),
        )
        ctx.resume_state = make_resume_state(
            ctx,
            plan or self.plan,
            resume_from=resume_from,
            strict=True,
        )
        return ctx

    def _write_compile_checkpoint(self) -> tuple[Context, Path]:
        ctx = self._context()
        app = ctx.get_app_path()
        app.parent.mkdir(parents=True)
        app.write_bytes(b"browser")
        ctx.artifact_registry.add("built_app", app)
        write_step_checkpoint(ctx, _CompileStep(), self.plan[0][1])
        return ctx, app

    def test_valid_checkpoint_restores_required_artifact(self):
        _ctx, app = self._write_compile_checkpoint()
        resumed = self._context()

        validate_resume_before_execution([(resumed, ("sign_macos",))])

        self.assertEqual(resumed.artifact_registry.get("built_app"), app)

    def test_release_resume_requires_the_original_patch_commit_even_for_equal_trees(self):
        ctx, _ = self._write_compile_checkpoint()
        resumed = self._context()
        resumed.patches_sha = "b" * 40
        with self.assertRaisesRegex(ResumeValidationError, "patches_sha mismatch"):
            validate_resume_before_execution([(resumed, ("sign_macos",))])
        ctx.patches_sha = "a" * 40
        write_step_checkpoint(ctx, _CompileStep(), self.plan[0][1])
        with self.assertRaisesRegex(ResumeValidationError, "patches_sha mismatch"):
            validate_resume_before_execution([(resumed, ("sign_macos",))])
        resumed.patches_sha = ctx.patches_sha
        validate_resume_before_execution([(resumed, ("sign_macos",))])

    def test_published_checkpoint_records_product_owned_onboarding_pin(self):
        ctx = self._context()

        self.assertEqual(
            ctx.resume_state.candidate["resources"]["component_versions"],
            {
                "server": "0.0.138",
                "agent": "0.0.132.0",
                "app-onboard": "0.0.36",
            },
        )

    def _release_context(self, product, plan, resume_from):
        ctx = self._context(resume_from, plan, product=product)
        ctx.patches_sha = "b" * 40
        return ctx

    def _record_windows_inputs(self, ctx, steps):
        out = ctx.chromium_src / ctx.out_dir
        out.mkdir(parents=True, exist_ok=True)
        installer = out / "mini_installer.exe"
        chrome = out / "chrome.exe"
        for step in steps:
            if step == "compile":
                chrome.write_bytes(b"compiled")
                ctx.artifact_registry.add("built_app", chrome)
            if step in ("sign_windows", "mini_installer"):
                installer.write_bytes(b"installer-B")
                key = "signed_installer" if step == "sign_windows" else "mini_installer"
                ctx.artifact_registry.add(key, installer)
                if step == "sign_windows":
                    chrome.write_bytes(b"signed")
            write_step_checkpoint(ctx, get_step(step)(), steps)
        return installer

    def test_release_resume_checks_signed_and_unsigned_installer_bytes(self):
        for product in ("browseros", "browserclaw"):
            for producer in ("sign_windows", "mini_installer"):
                with self.subTest(product=product, producer=producer):
                    steps = ("series_patches", "patches", "compile", producer, "package_windows")
                    plan = (("x64", steps),)
                    validate_package_inputs(plan)
                    ctx = self._release_context(product, plan, "package_windows")
                    installer = self._record_windows_inputs(ctx, steps[:-1])
                    resumed = self._release_context(product, plan, "package_windows")
                    runs = [(resumed, steps[-1:])]
                    validate_resume_before_execution(runs)
                    key = "signed_installer" if producer == "sign_windows" else "mini_installer"
                    self.assertEqual(resumed.artifact_registry.get(key), installer)
                    installer.write_bytes(b"installer-A")
                    with self.assertRaisesRegex(ResumeValidationError, "checksum mismatch"):
                        validate_resume_before_execution(runs)

    def test_old_unsigned_checkpoint_without_installer_evidence_is_rejected(self):
        steps = ("series_patches", "patches", "compile", "mini_installer", "package_windows")
        ctx = self._release_context("browseros", (("x64", steps),), "package_windows")
        self._record_windows_inputs(ctx, steps[:-1])
        path = checkpoint_path(ctx, "mini_installer")
        checkpoint = json.loads(path.read_text())
        checkpoint["registry"] = []
        path.write_text(json.dumps(checkpoint))
        with self.assertRaisesRegex(ResumeValidationError, "missing attested mini_installer"):
            validate_resume_before_execution([(ctx, steps[-1:])])

    def test_release_resume_needs_a_verified_prepared_tree(self):
        steps = ("series_patches", "patches", "compile", "mini_installer", "package_windows")
        ctx = self._release_context("browseros", (("x64", steps),), "compile")
        self._record_windows_inputs(ctx, steps[:2])
        runs = [(ctx, steps[2:])]
        validate_resume_before_execution(runs)
        changed = self.chromium.add_file("unexpected.cc", "changed tree")
        with self.assertRaisesRegex(ResumeValidationError, "Chromium mutation digest"):
            validate_resume_before_execution(runs)
        changed.unlink()
        path = checkpoint_path(ctx, "patches")
        checkpoint = json.loads(path.read_text())
        checkpoint["snapshots"] = []
        path.write_text(json.dumps(checkpoint))
        with self.assertRaisesRegex(ResumeValidationError, "missing prepared Chromium tree"):
            validate_resume_before_execution(runs)

    def test_universal_resume_checks_shared_prep_and_signed_apps(self):
        plan = (
            ("arm64", ("series_patches", "patches", "compile", "sign_macos")),
            ("x64", ("compile", "sign_macos")),
            ("universal", ("merge_universal", "sign_macos", "package_macos")),
        )
        validate_package_inputs(plan)
        for product in ("browseros", "browserclaw"):
            base = self._release_context(product, plan, "merge_universal")
            for arch, steps in plan[:-1]:
                ctx = _context_for_arch(base, arch)
                self._record_mac_inputs(ctx, steps)
            merge = _context_for_arch(base, "universal")
            runs = [(merge, plan[-1][1])]
            validate_resume_before_execution(runs)
            validate_universal_inputs(merge, ("arm64", "x64"))
            ctx.get_app_path().write_bytes(b"replaced")
            with self.assertRaisesRegex(ResumeValidationError, "signed_app checksum"):
                validate_resume_before_execution(runs)

    def test_resume_checks_last_resource_copy_and_both_architecture_inputs(self):
        plan = (
            ("arm64", ("patches", "resources", "compile", "sign_macos")),
            ("x64", ("resources", "compile", "sign_macos")),
            ("universal", ("merge_universal", "sign_macos", "upload")),
        )
        destination = "chrome/browser/browseros/server/resources"
        operations = []
        inputs = []
        for arch in ("arm64", "x64"):
            source = f"resources/binaries/darwin-{arch}/resources"
            server = self.browseros.root / source / "bin/browseros_server"
            server.parent.mkdir(parents=True)
            server.write_text(arch)
            inputs.append(server)
            operations.append({
                "source": source,
                "destination": destination,
                "arch": [arch],
                "managed": True,
                "required": True,
                "clear_destination": True,
            })
        self.browseros.write_copy_config({"copy_operations": operations})
        patched = self.chromium.add_file("patched.cc", "original")
        self.chromium.add_file(f"{destination}/previous", "pre-copy tree")
        base = self._release_context("browseros", plan, "merge_universal")
        apps = []
        for arch, steps in plan:
            ctx = _context_for_arch(base, arch)
            self._record_mac_inputs(ctx, steps)
            apps.append(ctx.get_app_path())
        live = self.chromium.src / destination / "bin/browseros_server"
        self.assertEqual(live.read_text(), "x64")
        for start in ("merge_universal", "upload"):
            with self.subTest(start=start):
                ctx = self._release_context("browseros", plan, start)
                merge = _context_for_arch(ctx, "universal")
                runs = [(merge, (start,))]
                validate_resume_before_execution(runs)
                for path, error in (
                    (live, "x64/resources: managed_resource checksum"),
                    (inputs[0], "arm64/resources: resource_input checksum"),
                    (inputs[1], "x64/resources: resource_input checksum"),
                    (apps[0], "arm64/sign_macos: signed_app checksum"),
                    (apps[1], "x64/sign_macos: signed_app checksum"),
                    (patched, "Chromium mutation digest mismatch"),
                ):
                    with self.subTest(path=path):
                        original = path.read_bytes()
                        path.write_bytes(b"tampered")
                        with self.assertRaisesRegex(ResumeValidationError, error):
                            validate_resume_before_execution(runs)
                        path.write_bytes(original)
        path = checkpoint_path(_context_for_arch(base, "x64"), "resources")
        document = json.loads(path.read_text())
        document["snapshots"] = []
        path.write_text(json.dumps(document))
        with self.assertRaisesRegex(ResumeValidationError, "resource"):
            validate_resume_before_execution(runs)

    def _record_mac_inputs(self, ctx, steps):
        app = ctx.get_app_path()
        app.parent.mkdir(parents=True, exist_ok=True)
        for step in steps:
            if step == "upload":
                break
            if step == "resources":
                get_step(step)().execute(ctx)
            if step in ("compile", "merge_universal"):
                app.write_bytes(b"compiled")
                ctx.artifact_registry.add("built_app", app)
            if step == "sign_macos":
                app.write_text(f"signed {ctx.architecture}")
                ctx.artifact_registry.add("signed_app", app)
            write_step_checkpoint(ctx, get_step(step)(), steps)

    def test_modified_artifact_fails_before_resume(self):
        _ctx, app = self._write_compile_checkpoint()
        app.write_bytes(b"stale")
        resumed = self._context()

        with self.assertRaisesRegex(ResumeValidationError, "checksum mismatch"):
            validate_resume_before_execution([(resumed, ("sign_macos",))])

    def test_cross_architecture_checkpoint_fails(self):
        ctx, _app = self._write_compile_checkpoint()
        path = checkpoint_path(ctx, "compile")
        document = json.loads(path.read_text(encoding="utf-8"))
        document["architecture"] = "arm64"
        path.write_text(json.dumps(document), encoding="utf-8")
        resumed = self._context()

        with self.assertRaisesRegex(ResumeValidationError, "architecture mismatch"):
            validate_resume_before_execution([(resumed, ("sign_macos",))])

    def test_corrupt_checkpoint_fails(self):
        ctx, _app = self._write_compile_checkpoint()
        checkpoint_path(ctx, "compile").write_text("{", encoding="utf-8")
        resumed = self._context()

        with self.assertRaisesRegex(ResumeValidationError, "corrupt"):
            validate_resume_before_execution([(resumed, ("sign_macos",))])

    def test_source_identity_mismatch_fails(self):
        _ctx, _app = self._write_compile_checkpoint()
        version = self.browseros.root / "BROWSEROS_VERSION"
        version.write_text(version.read_text() + "\n")
        resumed = self._context()

        with self.assertRaisesRegex(ResumeValidationError, "BrowserOS source"):
            validate_resume_before_execution([(resumed, ("sign_macos",))])

    def test_ignored_default_patch_edit_invalidates_resume(self):
        self._write_compile_checkpoint()
        self.browseros.add_patch("chrome/example.cc", "edited patch")

        with self.assertRaisesRegex(ResumeValidationError, "Chromium pin"):
            validate_resume_before_execution([(self._context(), ("sign_macos",))])

    def test_external_patch_edits_invalidate_resume_without_main_changes(self):
        package = MockBrowserOSRoot(
            self.base / "external", chromium_version="158.0.8127.18"
        )
        patch = package.add_patch("chrome/example.cc", "first patch")
        package.with_v8_store()
        v8 = package.patch_root / "v8_patches"
        (v8 / "example.cc").write_text("first V8 patch")
        ctx = self._context(patch_root=package.patch_root)
        self.assertTrue(ctx.resume_state.enabled, ctx.resume_state.unresumable_reason)
        app = ctx.get_app_path()
        app.parent.mkdir(parents=True)
        app.write_bytes(b"browser")
        ctx.artifact_registry.add("built_app", app)
        write_step_checkpoint(ctx, _CompileStep(), self.plan[0][1])
        unchanged = self._context(patch_root=package.patch_root)
        validate_resume_before_execution([(unchanged, ("sign_macos",))])

        for path in (
            patch,
            package.patch_root / "chromium_patches/.features.yaml",
            package.patch_root / "series_patches/series",
            v8 / "example.cc",
            v8 / ".store.yaml",
            package.patch_root / "CHROMIUM_VERSION",
        ):
            with self.subTest(path=path):
                original = path.read_text()
                path.write_text(original + "\n")
                resumed = self._context(patch_root=package.patch_root)
                self.assertEqual(
                    ctx.resume_state.candidate["browseros_source"],
                    resumed.resume_state.candidate["browseros_source"],
                )
                with self.assertRaisesRegex(ResumeValidationError, "Chromium pin"):
                    validate_resume_before_execution([(resumed, ("sign_macos",))])
                path.write_text(original)

    def test_unpinned_published_resources_make_strict_resume_unprovable(self):
        with mock.patch.dict(os.environ, {}, clear=True):
            resumed = self._context()

        with self.assertRaisesRegex(ResumeValidationError, "exact component pins"):
            validate_resume_before_execution([(resumed, ("sign_macos",))])

    def test_fresh_universal_release_requires_exact_pins_before_arm64(self):
        profile = Path(__file__).parents[1] / "profiles/release-ci.yaml"
        switches = replace(load_profile(profile).switches, architectures=("universal",))
        plan = plan_runs(switches, "macos")
        runs = [
            (
                Context(
                    root_dir=self.browseros.root,
                    chromium_src=self.chromium.src,
                    architecture=arch,
                    plan_architectures=switches.architectures,
                    build_type="release",
                ),
                steps,
            )
            for arch, steps in plan
        ]
        for override in (
            {"BROWSEROS_SERVER_RESOURCE_VERSION": ""},
            {"BUNDLED_PRODUCT_EXTENSION_VERSION": "1.2.3"},
            {"ONBOARDING_RESOURCE_VERSION": "latest"},
        ):
            with self.subTest(override=override), mock.patch.dict(os.environ, override):
                attach_resume_state(runs, plan, resume_from=None, strict=False)
                with self.assertRaises(ResumeValidationError):
                    validate_resume_before_execution(runs)

        attach_resume_state(runs, plan, resume_from=None, strict=False)
        validate_resume_before_execution(runs)
        for ctx, _steps in runs:
            self.assertTrue(ctx.resume_state.enabled)
            self.assertEqual(
                ctx.resume_state.candidate["resources"]["component_versions"],
                {"server": "0.0.138", "agent": "0.0.132.0", "app-onboard": "0.0.36"},
            )
        with self.assertRaisesRegex(ResumeValidationError, "checkpoint"):
            validate_universal_inputs(runs[-1][0], ("arm64", "x64"))

    def test_upload_resume_rejects_mistyped_sparkle_metadata(self):
        steps = ("sparkle_sign", "upload")
        plan = (("x64", steps),)
        ctx = self._context("upload", plan)
        filename = ctx.get_artifact_name("dmg")
        ctx.artifact_registry.add("sparkle_signatures", {filename: ("signature", 5)})
        write_step_checkpoint(ctx, get_step("sparkle_sign")(), steps)
        path = checkpoint_path(ctx, "sparkle_sign")
        document = json.loads(path.read_text())
        for pair in ([None, 5], ["signature", 5.1]):
            with self.subTest(pair=pair):
                document["registry"][0]["value"][filename] = pair
                path.write_text(json.dumps(document))
                resumed = self._context("upload", plan)
                with self.assertRaisesRegex(ResumeValidationError, "Sparkle"):
                    validate_resume_before_execution([(resumed, ("upload",))])

    def test_sliced_resume_checkpoint_records_full_plan(self):
        plan = (("x64", ("compile", "sign_macos", "package")),)
        ctx = self._context(resume_from="sign_macos", plan=plan)
        app = ctx.get_app_path()
        app.parent.mkdir(parents=True)
        app.write_bytes(b"browser")
        ctx.artifact_registry.add("built_app", app)
        write_step_checkpoint(ctx, _CompileStep(), plan[0][1])
        ctx.artifact_registry.add("signed_app", app)
        write_step_checkpoint(ctx, _SignStep(), ("sign_macos", "package"))

        document = json.loads(
            checkpoint_path(ctx, "sign_macos").read_text(encoding="utf-8")
        )
        self.assertEqual(document["run_steps"], list(plan[0][1]))
        resumed = self._context(resume_from="package", plan=plan)

        validate_resume_before_execution([(resumed, ("package",))])

    def test_later_chromium_mutation_checkpoint_supersedes_earlier_digest(self):
        plan = (("x64", ("chromium_replace", "string_replaces", "configure")),)
        ctx = self._context(resume_from="configure", plan=plan)
        target = self.chromium.src / "chrome" / "browser" / "browseros" / "patched.cc"
        target.parent.mkdir(parents=True)
        target.write_text("first")
        write_step_checkpoint(ctx, _ChromiumReplaceStep(), plan[0][1])
        target.write_text("second")
        write_step_checkpoint(ctx, _StringReplacesStep(), plan[0][1])
        resumed = self._context(resume_from="configure", plan=plan)

        validate_resume_before_execution([(resumed, ("configure",))])

    def _assert_v8_mutation_rejected(self, mutate, *, dirty=True, untracked=False):
        v8 = MockChromium(self.base / "v8-fixture").with_git()
        destination = self.chromium.src / "v8"
        v8.src.rename(destination)
        v8.src = destination
        base = v8._git("rev-parse", "HEAD").stdout.strip()
        self.chromium._git("update-index", "--add", "--cacheinfo", "160000", base, "v8")
        self.chromium._git("commit", "-m", "pin V8")
        target = v8.src / ("untracked.cc" if untracked else "chrome/VERSION")
        if dirty or untracked:
            target.write_text("patched V8")
        plan = (("x64", ("patches", "configure")),)
        ctx = self._context(resume_from="configure", plan=plan)
        write_step_checkpoint(ctx, _PatchesStep(), plan[0][1])
        validate_resume_before_execution(
            [(self._context(resume_from="configure", plan=plan), ("configure",))]
        )
        mutate(v8, target)
        resumed = self._context(resume_from="configure", plan=plan)
        with self.assertRaisesRegex(
            ResumeValidationError, "Chromium mutation digest mismatch"
        ):
            validate_resume_before_execution([(resumed, ("configure",))])

    def test_resume_rejects_changed_v8_bytes_in_already_dirty_checkout(self):
        self._assert_v8_mutation_rejected(
            lambda _v8, path: path.write_text("different V8")
        )

    def test_resume_rejects_changed_v8_head_even_with_identical_files(self):
        self._assert_v8_mutation_rejected(
            lambda v8, _path: v8.commit_all("advance HEAD", allow_empty=True),
            dirty=False,
        )

    def test_resume_rejects_changed_untracked_v8_bytes(self):
        self._assert_v8_mutation_rejected(
            lambda _v8, path: path.write_text("changed untracked"), untracked=True
        )

    def test_resume_rejects_deleted_v8_source(self):
        self._assert_v8_mutation_rejected(lambda _v8, path: path.unlink())

    def test_resume_rejects_changed_v8_file_mode(self):
        self._assert_v8_mutation_rejected(lambda _v8, path: path.chmod(0o755))

    def test_latest_chromium_mutation_checkpoint_still_detects_stale_tree(self):
        plan = (("x64", ("chromium_replace", "string_replaces", "configure")),)
        ctx = self._context(resume_from="configure", plan=plan)
        target = self.chromium.src / "chrome" / "browser" / "browseros" / "patched.cc"
        target.parent.mkdir(parents=True)
        target.write_text("first")
        write_step_checkpoint(ctx, _ChromiumReplaceStep(), plan[0][1])
        target.write_text("second")
        write_step_checkpoint(ctx, _StringReplacesStep(), plan[0][1])
        target.write_text("stale")
        resumed = self._context(resume_from="configure", plan=plan)

        with self.assertRaisesRegex(
            ResumeValidationError, "Chromium mutation digest mismatch"
        ):
            validate_resume_before_execution([(resumed, ("configure",))])


if __name__ == "__main__":
    unittest.main()
