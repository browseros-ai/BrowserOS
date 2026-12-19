#!/usr/bin/env python3
"""CLI tests for --show-plan / --skip / --from and modules profiles.

Every invocation scrubs CHROMIUM_SRC/ARCH from the environment, so a
passing projection test proves the path never needs a chromium checkout.
"""

import json
import multiprocessing
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import typer
from typer.testing import CliRunner

from bos_build.browseros import app
from bos_build.cli.build import (
    _execute_runs,
    _parse_toolchain_ids,
    _resolve_preset,
    _resolve_source_sha,
)
from bos_build.core.checkout_lock import ChromiumCheckoutLock
from bos_build.core.planner import Switches, plan
from bos_build.core.resume import ResumeState
from bos_build.lib.git import git_output
from bos_build.lib.testing import TEST_PATCH_ROOT, MockBrowserOSRoot, MockChromium
from bos_build.lib.utils import get_platform, get_platform_arch
from bos_build.release.lane import LaneManifest
from bos_build.release.prepared_resources import PreparedResourcesManifest
from bos_build.steps.package.evidence import record_package_evidence
from bos_build.steps.package.macos import MacOSPackageModule
from bos_build.steps.sign.sparkle import SparkleSignModule
from bos_build.steps.storage.upload import UploadModule

runner = CliRunner()
ANSI_RE = re.compile(r"\x1b\[[0-9;]*m")


def invoke(*args: str):
    return runner.invoke(app, ["build", *args])


def combined(result) -> str:
    """stdout + stderr across click versions (8.2 split them)."""
    out = result.output
    try:
        out += result.stderr
    except (ValueError, AttributeError):
        pass
    return out


def plain_output(result) -> str:
    return ANSI_RE.sub("", combined(result))


def scrubbed_env(*extra: str):
    drop = {"CHROMIUM_SRC", "ARCH", *extra}
    clean = {k: v for k, v in os.environ.items() if k not in drop}
    return mock.patch.dict(os.environ, clean, clear=True)


def _hold_checkout_lock(chromium_src: str, ready, release) -> None:
    with ChromiumCheckoutLock(
        Path(chromium_src),
        product="browserclaw",
        command=("test-holder",),
    ):
        ready.set()
        release.wait(15)


def plan_lines(output: str):
    """Parse the numbered step lines back into a step list."""
    steps = []
    for line in output.splitlines():
        head, sep, tail = line.strip().partition(". ")
        if sep and head.isdigit():
            steps.append(tail)
    return steps


class _PinnedSourceTest(unittest.TestCase):
    def setUp(self):
        # Run the real metadata validators even on a public checkout.
        self.enterContext(
            mock.patch(
                "bos_build.lib.paths.default_patch_root", return_value=TEST_PATCH_ROOT
            )
        )


class _ProfileMixin(_PinnedSourceTest):
    def _preset_kwargs(self, **overrides):
        kwargs = dict(
            preset=None,
            profile=None,
            product=None,
            arch=None,
            clean=None,
            provision=None,
            download=None,
            resource_mode=None,
            prepared_resources=None,
            sign=None,
            upload=None,
            build_type=None,
            skip=None,
            from_=None,
            chromium_src=None,
            source_sha=None,
            extra_gn_args=("symbol_level=2",),
        )
        kwargs.update(overrides)
        return kwargs

    def _profile(self, text: str) -> Path:
        with tempfile.NamedTemporaryFile("w", suffix=".yaml", delete=False) as f:
            f.write(text)
            path = Path(f.name)
        self.addCleanup(path.unlink)
        return path


class ShowPlanPresetTest(_ProfileMixin):
    def _mac_plan(self, *args: str, env=None) -> str:
        with (
            mock.patch("bos_build.core.planner.get_platform", return_value="macos"),
            mock.patch.dict(os.environ, env or {}, clear=True),
        ):
            result = invoke(*args, "--show-plan")
        self.assertEqual(result.exit_code, 0, combined(result))
        return plain_output(result)

    def test_published_universal_shows_only_selected_pin_statuses(self):
        release = ("--profile", "release-ci", "--arch", "universal")
        for product, sibling in (
            ("browseros", "browserclaw"),
            ("browserclaw", "browseros"),
        ):
            server = f"{product.upper()}_SERVER_RESOURCE_VERSION"
            for start in ((), ("--from", "upload")):
                with self.subTest(product=product, start=start):
                    output = self._mac_plan(
                        *release,
                        "--product",
                        product,
                        *start,
                        env={
                            server: "private-pin-value",
                            "BUNDLED_PRODUCT_EXTENSION_VERSION": "",
                        },
                    )
                    self.assertEqual(output.count(f"{server}  ✓ set"), 1)
                    self.assertIn(
                        "BUNDLED_PRODUCT_EXTENSION_VERSION  ✗ MISSING", output
                    )
                    self.assertIn("ONBOARDING_RESOURCE_VERSION  ✗ MISSING", output)
                    self.assertNotIn(
                        f"{sibling.upper()}_SERVER_RESOURCE_VERSION", output
                    )
                    self.assertNotIn("private-pin-value", output)

    def test_published_universal_pins_stay_out_of_other_plans(self):
        release = ("--profile", "release-ci", "--arch")
        for args in (
            (*release, "arm64"),
            (*release, "universal", "--resource-mode", "source"),
            ("--modules", "compile", "--arch", "universal"),
        ):
            with self.subTest(args=args):
                output = self._mac_plan(*args)
                self.assertNotIn("SERVER_RESOURCE_VERSION", output)
                self.assertNotIn("BUNDLED_PRODUCT_EXTENSION_VERSION", output)
                self.assertNotIn("ONBOARDING_RESOURCE_VERSION", output)

    def test_universal_upload_preview_shows_pin_statuses_in_both_module_modes(self):
        profile = self._profile(
            "product: browseros\narch: universal\nbuild_type: release\n"
            "modules: [sparkle_sign, upload]\n"
        )
        pins = (
            "BROWSEROS_SERVER_RESOURCE_VERSION",
            "BUNDLED_PRODUCT_EXTENSION_VERSION",
            "ONBOARDING_RESOURCE_VERSION",
        )
        direct = ("--modules", "sparkle_sign,upload", "--build-type", "release")
        for args in (
            (*direct, "--arch", "universal", "--product", "browseros"),
            ("--profile", str(profile)),
        ):
            for present in (False, True):
                with self.subTest(args=args, present=present):
                    env = {"ARCH": "x64", "SPARKLE_PRIVATE_KEY": "hidden-key"}
                    if present:
                        env.update(dict.fromkeys(pins, "hidden-pin"))
                    output = self._mac_plan(*args, env=env)
                    self.assertEqual(plan_lines(output), ["sparkle_sign", "upload"])
                    self.assertIn("SPARKLE_PRIVATE_KEY  ✓ set", output)
                    marker = "✓ set" if present else "✗ MISSING"
                    for pin in pins:
                        self.assertEqual(output.count(f"{pin}  {marker}"), 1)
                    self.assertNotIn("BROWSERCLAW_SERVER_RESOURCE_VERSION", output)
                    self.assertNotIn("hidden-", output)

    def test_upload_preview_uses_effective_product_architecture_and_steps(self):
        upload = self._profile("product: browserclaw\narch: arm64\nmodules: [upload]\n")
        profile = ("--profile", str(upload))
        universal = ("--arch", "universal")
        env = {"ARCH": "universal"}
        for args in (
            ("--modules", "upload"),
            (*profile, *universal, "--product", "browseros"),
        ):
            with self.subTest(args=args):
                output = self._mac_plan(*args, env=env)
                self.assertIn("BROWSEROS_SERVER_RESOURCE_VERSION  ✗ MISSING", output)
        for args in (
            ("--modules", "upload", "--arch", "x64"),
            ("--modules", "upload", "--product", "browserclaw"),
            ("--modules", "sparkle_sign"),
            (*profile, *universal),
            (*profile, "--product", "browseros"),
            ("--profile", str(self._profile("arch: universal\nmodules: [compile]\n"))),
        ):
            with self.subTest(args=args):
                output = self._mac_plan(*args, env=env)
                self.assertNotIn("SERVER_RESOURCE_VERSION", output)
                self.assertNotIn("BUNDLED_PRODUCT_EXTENSION_VERSION", output)
                self.assertNotIn("ONBOARDING_RESOURCE_VERSION", output)

    def test_exits_zero_without_chromium(self):
        with scrubbed_env():
            result = invoke("--preset", "release", "--show-plan")
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertIn("compile", plan_lines(result.output))
        self.assertIn("Required env", result.output)

    def test_matches_planner_output(self):
        with scrubbed_env():
            result = invoke("--preset", "release", "--arch", "x64", "--show-plan")
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertEqual(
            plan_lines(result.output),
            plan(Switches(preset="release"), "x64", get_platform()),
        )

    def test_skip_reflected(self):
        with scrubbed_env():
            result = invoke("--preset", "release", "--skip", "upload", "--show-plan")
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertNotIn("upload", plan_lines(result.output))

    def test_from_reflected(self):
        with scrubbed_env():
            result = invoke("--preset", "release", "--from", "configure", "--show-plan")
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertEqual(plan_lines(result.output)[0], "configure")

    def test_multi_arch_profile_prints_block_per_arch(self):
        path = self._profile("preset: release\narch: [x64, arm64]\n")
        with scrubbed_env():
            result = invoke("--profile", str(path), "--show-plan")
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertIn("x64 (", result.output)
        self.assertIn("arm64 (", result.output)

    def test_resource_mode_switch_reflected(self):
        path = self._profile("preset: release\nresource_mode: source\n")
        with scrubbed_env():
            result = invoke("--profile", str(path), "--show-plan")
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertIn("resource_mode=source", result.output)
        self.assertIn("prepare_common_resources", plan_lines(result.output))

    def test_prepared_resources_requires_source_mode(self):
        with scrubbed_env():
            result = invoke(
                "--preset",
                "release",
                "--prepared-resources",
                "/tmp/prepared",
                "--show-plan",
            )
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("source mode", combined(result))

    def test_source_sha_requires_source_mode(self):
        with scrubbed_env():
            result = invoke(
                "--preset",
                "release",
                "--source-sha",
                "a" * 40,
                "--show-plan",
            )
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("source mode", combined(result))

    def test_profile_skip_unions_with_cli_skip(self):
        path = self._profile("preset: release\nskip: [upload]\n")
        with scrubbed_env():
            result = invoke(
                "--profile", str(path), "--skip", "series_patches", "--show-plan"
            )
        self.assertEqual(result.exit_code, 0, combined(result))
        steps = plan_lines(result.output)
        self.assertNotIn("upload", steps)
        self.assertNotIn("series_patches", steps)

    def test_unknown_skip_name_fails_listing_valid(self):
        with scrubbed_env():
            result = invoke("--preset", "release", "--skip", "uplod", "--show-plan")
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("Valid steps", combined(result))

    def test_from_step_not_in_plan_fails(self):
        # debug plans never contain series_patches
        with scrubbed_env():
            result = invoke(
                "--preset", "debug", "--from", "series_patches", "--show-plan"
            )
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("not in the composed plan", combined(result))

    def test_env_markers_never_show_values(self):
        signing_env = (
            "MACOS_CERTIFICATE_NAME",
            "PROD_MACOS_NOTARIZATION_APPLE_ID",
            "PROD_MACOS_NOTARIZATION_TEAM_ID",
            "PROD_MACOS_NOTARIZATION_PWD",
        )
        with scrubbed_env(*signing_env):
            os.environ["MACOS_CERTIFICATE_NAME"] = "super-secret-cert"
            result = invoke("--modules", "sign_macos", "--show-plan")
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertIn("MACOS_CERTIFICATE_NAME  ✓ set", result.output)
        self.assertIn("✗ MISSING", result.output)
        self.assertNotIn("super-secret-cert", result.output)


class CleanWithoutProvisionTest(_ProfileMixin):
    def test_rejected_before_resolving_checkout_or_running_steps(self):
        for preset, clean_args in (
            ("release", ()),
            ("release", ("--clean",)),
            ("debug", ("--clean",)),
        ):
            for plan_args in ((), ("--show-plan",)):
                with (
                    self.subTest(preset=preset, clean=clean_args, plan=plan_args),
                    scrubbed_env(),
                    mock.patch(
                        "bos_build.cli.build._resolve_chromium_src",
                        side_effect=AssertionError("must reject before checkout access"),
                    ) as resolve_src,
                    mock.patch("bos_build.cli.build.run_pipeline") as run_pipeline,
                ):
                    result = invoke(
                        "--preset",
                        preset,
                        "--provision",
                        "none",
                        *clean_args,
                        *plan_args,
                    )
                    self.assertEqual(result.exit_code, 1, combined(result))
                    output = combined(result)
                    self.assertIn("--provision none", output)
                    self.assertIn("toolchains", output)
                    self.assertIn("--no-clean", output)
                    resolve_src.assert_not_called()
                    run_pipeline.assert_not_called()

    def test_profile_clean_without_provision_is_rejected(self):
        path = self._profile("preset: release\nprovision: none\n")
        with scrubbed_env():
            result = invoke("--profile", str(path), "--show-plan")
        self.assertEqual(result.exit_code, 1, combined(result))
        self.assertIn("--no-clean", combined(result))

    def test_plan_without_clean_is_allowed(self):
        for args in (
            ("--preset", "release", "--no-clean"),
            ("--preset", "release", "--skip", "clean"),
            ("--preset", "release", "--from", "configure"),
            ("--preset", "debug"),
        ):
            with self.subTest(args=args), scrubbed_env():
                result = invoke(*args, "--provision", "none", "--show-plan")
            self.assertEqual(result.exit_code, 0, combined(result))
            self.assertNotIn("clean", plan_lines(result.output))
            self.assertIn("compile", plan_lines(result.output))

    def test_profile_skip_clean_is_allowed(self):
        path = self._profile("preset: release\nprovision: none\nskip: [clean]\n")
        with scrubbed_env():
            result = invoke("--profile", str(path), "--show-plan")
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertNotIn("clean", plan_lines(result.output))

    def test_resume_rejected_when_later_architecture_still_cleans(self):
        path = self._profile(
            "preset: release\nprovision: none\narch: [x64, arm64]\n"
        )
        with scrubbed_env():
            result = invoke(
                "--profile", str(path), "--from", "compile", "--show-plan"
            )
        self.assertEqual(result.exit_code, 1, combined(result))
        self.assertIn("--no-clean", combined(result))

    def test_universal_resume_after_shared_clean_is_allowed(self):
        with (
            scrubbed_env(),
            mock.patch("bos_build.core.planner.get_platform", return_value="macos"),
            mock.patch("bos_build.cli.build.get_platform", return_value="macos"),
        ):
            result = invoke(
                "--preset", "release", "--provision", "none",
                "--arch", "universal", "--from", "compile", "--show-plan",
            )
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertNotIn("clean", plan_lines(result.output))
        self.assertIn("merge_universal", plan_lines(result.output))


class EmptyPlanTest(_PinnedSourceTest):
    def _host_debug_plan(self):
        return plan(Switches(preset="debug"), get_platform_arch(), get_platform())

    def test_all_steps_skipped_fails_before_chromium(self):
        with scrubbed_env():
            result = invoke(
                "--preset", "debug", "--skip", ",".join(self._host_debug_plan())
            )
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("empty", combined(result).lower())

    def test_show_plan_displays_zero_steps(self):
        with scrubbed_env():
            result = invoke(
                "--preset",
                "debug",
                "--skip",
                ",".join(self._host_debug_plan()),
                "--show-plan",
            )
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertIn("(0 steps)", result.output)


class ModeGuardTest(_PinnedSourceTest):
    def test_skip_requires_preset_mode(self):
        with scrubbed_env():
            result = invoke("--modules", "clean,compile", "--skip", "clean")
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("preset", combined(result).lower())

    def test_from_requires_preset_mode(self):
        with scrubbed_env():
            result = invoke("--build", "--from", "compile")
        self.assertNotEqual(result.exit_code, 0)

    def test_show_plan_without_mode_keeps_mode_error(self):
        with scrubbed_env():
            result = invoke("--show-plan")
        self.assertNotEqual(result.exit_code, 0)

    def test_direct_modules_show_plan(self):
        with scrubbed_env():
            result = invoke("--modules", "clean,compile", "--show-plan")
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertEqual(plan_lines(result.output), ["clean", "compile"])
        self.assertNotIn("DIRECT MODE", result.output)

    def test_direct_unknown_module_fails_show_plan(self):
        with scrubbed_env():
            result = invoke("--modules", "clean,nonsense", "--show-plan")
        self.assertNotEqual(result.exit_code, 0)

    def test_direct_invalid_arch_fails_show_plan(self):
        with scrubbed_env():
            result = invoke("--modules", "clean", "--arch", "bogus", "--show-plan")
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("Invalid architecture", combined(result))

    def test_lane_manifest_requires_preset_source_mode(self):
        with scrubbed_env():
            result = invoke(
                "--modules", "clean", "--lane-manifest", "/tmp/lane.json"
            )
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("preset", combined(result).lower())

    def test_toolchain_identity_requires_lane_manifest(self):
        with scrubbed_env():
            result = invoke(
                "--preset",
                "debug",
                "--toolchain-id",
                "runner=warp",
                "--show-plan",
            )
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("lane-manifest", combined(result))

    def test_toolchain_identity_parser_rejects_duplicates_and_empty_values(self):
        self.assertEqual(
            _parse_toolchain_ids(["runner=warp", "image=macos-15"]),
            {"runner": "warp", "image": "macos-15"},
        )
        for values in (["runner="], ["=warp"], ["runner=a", "runner=b"]):
            with self.subTest(values=values), self.assertRaises(ValueError):
                _parse_toolchain_ids(values)


class LaneManifestCliTest(unittest.TestCase):
    """Run real source planning and evidence writing around a stubbed native build."""

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(scrubbed_env())
        self.package = MockBrowserOSRoot(
            self.root, chromium_version="158.0.8127.18"
        )
        self.enterContext(
            mock.patch("bos_build.lib.paths.get_browser_root", return_value=self.package.root)
        )
        (self.root / ".gitignore").write_text("/browser/chromium/\n")
        self.candidate = self._commit(self.root, "public")
        self.destination = self.root / "lane.json"
        self.execute = self.enterContext(
            mock.patch("bos_build.cli.build._execute_runs_with_checkout_lock")
        )

    def _commit(self, repo, message):
        git_output(repo, "init", "-q")
        git_output(repo, "add", "-A")
        git_output(
            repo, "-c", "user.name=Test", "-c", "user.email=test@example.org",
            "commit", "--no-gpg-sign", "--allow-empty", "-qm", message,
        )
        return git_output(repo, "rev-parse", "HEAD")

    def _build(self):
        return invoke(
            "--preset", "release", "--resource-mode", "source",
            "--prepared-resources", str(self.root),
            "--chromium-src", str(self.root), "--lane-manifest", str(self.destination),
            "--toolchain-id", "runner=warp", "--no-upload",
        )

    def test_successful_source_build_writes_lane_manifest(self):
        patches_sha = self._commit(self.package.patch_root, "patches")
        common = PreparedResourcesManifest(
            product="browseros", parent_sha="1" * 40, source_sha=self.candidate,
            browser_version="0.31.0", component_versions={"server": "0.0.128"}, files={},
        )
        (self.root / "prepared-resources.json").write_text(common.to_json())
        installer = self.root / "BrowserOS_v0.31.0_x64_installer.exe"
        installer.write_bytes(b"fixture")
        self.execute.side_effect = lambda runs, **_: record_package_evidence(
            runs[-1][0], installer
        )
        with (
            mock.patch("bos_build.release.lane.get_platform", return_value="windows"),
            mock.patch("bos_build.release.lane.detect_artifacts", return_value=[installer]),
        ):
            result = self._build()

        self.assertEqual(result.exit_code, 0, combined(result))
        lane = LaneManifest.from_path(self.destination)
        self.assertEqual(lane.candidate_sha, self.candidate)
        self.assertEqual(lane.patches_sha, patches_sha)
        self.assertEqual(lane.toolchain["runner"], "warp")

    def test_plain_folder_cannot_inherit_the_public_commit(self):
        result = self._build()
        self.assertEqual(result.exit_code, 1, combined(result))
        self.assertIn("separate Git clone", combined(result))
        self.execute.assert_not_called()

    def test_partial_local_builds_do_not_issue_evidence(self):
        self._commit(self.package.patch_root, "patches")
        for product in ("browseros", "browserclaw"):
            args = (
                "--preset", "release", "--product", product, "--arch", "x64",
                "--chromium-src", str(self.root), "--patch-root", str(self.package.patch_root),
                "--skip", "series_patches,patches",
            )
            local = invoke(*args, "--no-upload")
            self.assertEqual(local.exit_code, 0, combined(local))
            runs = self.execute.call_args.args[0]
            self.assertEqual(runs[0][0].patches_sha, "")
            self.execute.reset_mock()
            release = invoke(*args, "--upload")
            self.assertEqual(release.exit_code, 1, combined(release))
            self.assertIn("before compile", combined(release))
            self.execute.assert_not_called()

    def test_upload_only_rechecks_the_clean_no_upload_build_in_a_new_context(self):
        first = self._commit(self.package.patch_root, "build")

        def run_fixture(runs, **_):
            ctx, steps = runs[0]
            ctx.get_dist_dir = lambda: self.root
            if "upload" in steps:
                if "sparkle_sign" in steps:
                    SparkleSignModule().execute(ctx)
                UploadModule().execute(ctx)
                return
            ctx.artifact_registry.add("signed_app", ctx.get_app_path())
            with mock.patch.object(
                MacOSPackageModule, "_create_signed_notarized_dmg",
                side_effect=lambda app, path, *_: path.write_bytes(b"fixture"),
            ):
                MacOSPackageModule().execute(ctx)

        self.execute.side_effect = run_fixture
        args = (
            "--chromium-src", str(self.root),
            "--patch-root", str(self.package.patch_root),
        )
        receipt = self.root / "release.json"
        with (
            mock.patch.dict(os.environ, {"BROWSEROS_DEFER_R2_UPLOAD": "1"}),
            mock.patch("bos_build.core.resolver.get_platform_arch", return_value="x64"),
            mock.patch(
                "bos_build.steps.sign.sparkle.sparkle_sign_file",
                return_value=("signature", len(b"fixture")),
            ),
            mock.patch("bos_build.steps.storage.upload.IS_MACOS", return_value=True),
            mock.patch("bos_build.steps.storage.upload.get_r2_client") as client,
        ):
            for product in ("browseros", "browserclaw"):
                product_args = (*args, "--product", product)
                built = invoke(
                    "--preset", "release", "--no-upload", "--arch", "x64", *product_args
                )
                self.assertEqual(built.exit_code, 0, combined(built))
                self.assertFalse(receipt.exists())
                retry = invoke("--modules", "upload", *product_args)
                if product == "browseros":
                    self.assertEqual(retry.exit_code, 1, combined(retry))
                    self.assertIn("Sparkle", combined(retry))
                    self.assertFalse(receipt.exists())
                    retry = invoke("--modules", "sparkle_sign,upload", *product_args)
                self.assertEqual(retry.exit_code, 0, combined(retry))
                self.assertEqual(json.loads(receipt.read_text())["patches_sha"], first)
                receipt.unlink()

            self._commit(self.package.patch_root, "different commit, identical tree")
            for product in ("browseros", "browserclaw"):
                product_args = (*args, "--product", product)
                retry = invoke("--modules", "upload", *product_args)
                self.assertEqual(retry.exit_code, 1, combined(retry))
                self.assertIn("Build evidence mismatch", combined(retry))
                self.assertFalse(receipt.exists())
                for steps in ("package_macos,upload", "package_macos,compile,upload"):
                    repack = invoke("--modules", steps, *product_args)
                    self.assertEqual(repack.exit_code, 1, combined(repack))
                    self.assertIn("compile or verified resume", combined(repack))
            client.assert_not_called()

    def test_lane_rejects_uncommitted_changes_before_execution(self):
        self._commit(self.package.patch_root, "patches")
        (self.package.patch_root / "series_patches" / "series").write_text("# edit\n")
        result = self._build()
        self.assertEqual(result.exit_code, 1, combined(result))
        self.assertIn("uncommitted changes", combined(result))
        self.execute.assert_not_called()

    def test_upload_rejects_uncommitted_patch_inputs_before_build(self):
        (self.package.patch_root / ".gitignore").write_text("*.patch\n")
        self._commit(self.package.patch_root, "patches")
        self.package.add_patch("extra.patch", "local edit")
        self.assertEqual(git_output(self.package.patch_root, "status", "--porcelain"), "")
        result = invoke(
            "--preset", "release", "--upload", "--chromium-src", str(self.root),
            "--patch-root", str(self.package.patch_root),
        )
        self.assertEqual(result.exit_code, 1, combined(result))
        self.assertIn("ignored patch inputs", combined(result))
        self.assertNotIn("extra.patch", combined(result))
        self.execute.assert_not_called()

    def test_lane_rejects_patch_revision_change_during_execution(self):
        self._commit(self.package.patch_root, "patches")
        self.execute.side_effect = lambda *args, **kwargs: self._commit(
            self.package.patch_root, "moved"
        )
        result = self._build()
        self.assertEqual(result.exit_code, 1, combined(result))
        self.assertIn("changed during the build", combined(result))
        self.assertFalse(self.destination.exists())


class CheckoutLockCliTest(_PinnedSourceTest):
    def test_build_fails_fast_when_checkout_is_locked(self):
        with tempfile.TemporaryDirectory() as tmp:
            m = MockChromium(Path(tmp))
            ctx = multiprocessing.get_context("spawn")
            ready = ctx.Event()
            release = ctx.Event()
            proc = ctx.Process(
                target=_hold_checkout_lock,
                args=(str(m.src), ready, release),
            )
            proc.start()
            try:
                self.assertTrue(ready.wait(5), f"lock holder exited: {proc.exitcode}")
                with scrubbed_env():
                    result = invoke("--modules", "clean", "--chromium-src", str(m.src))
                self.assertNotEqual(result.exit_code, 0)
                output = plain_output(result)
                self.assertIn("Chromium checkout is already locked", output)
                self.assertIn("product=browserclaw", output)
                self.assertIn("--lock-wait", output)
            finally:
                release.set()
                proc.join(5)
                if proc.is_alive():
                    proc.kill()
                    proc.join(5)
            self.assertEqual(proc.exitcode, 0)


class ResumeValidationCliTest(_PinnedSourceTest):
    def _ctx(self, tmp: Path, resume_state=None):
        return SimpleNamespace(
            chromium_src=tmp,
            product=SimpleNamespace(id="browseros"),
            architecture="x64",
            build_type="release",
            extra_gn_args=(),
            semantic_version="0.31.0",
            chromium_version="137.0.7151.69",
            browseros_build_offset="80",
            resource_mode="published",
            resume_state=resume_state,
        )

    def _resume_state(self, strict: bool) -> ResumeState:
        return ResumeState(
            full_arch_plans=(("x64", ("compile", "sign_macos")),),
            resume_from="sign_macos",
            candidate={"schema": "test"},
            candidate_digest="digest",
            strict=strict,
        )

    def test_strict_resume_missing_checkpoint_stops_before_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            ctx = self._ctx(Path(tmp), self._resume_state(strict=True))
            with (
                mock.patch("bos_build.cli.build.run_pipeline") as run_pipeline,
                self.assertRaises(typer.Exit),
            ):
                _execute_runs(
                    [(ctx, ["sign_macos"])],
                    has_flags=False,
                    prep=False,
                    root_dir=Path(tmp),
                )

        run_pipeline.assert_not_called()

    def test_nonstrict_resume_state_does_not_require_checkpoints(self):
        with tempfile.TemporaryDirectory() as tmp:
            ctx = self._ctx(Path(tmp), self._resume_state(strict=False))
            with (
                mock.patch("bos_build.cli.build.preflight"),
                mock.patch("bos_build.cli.build.slack_subscriber", return_value=lambda event: None),
                mock.patch("bos_build.cli.build.run_pipeline") as run_pipeline,
            ):
                _execute_runs(
                    [(ctx, ["compile"])],
                    has_flags=False,
                    prep=False,
                    root_dir=Path(tmp),
                )

        run_pipeline.assert_called_once()

    def test_context_without_resume_state_keeps_direct_execution(self):
        with tempfile.TemporaryDirectory() as tmp:
            ctx = self._ctx(Path(tmp), resume_state=None)
            with (
                mock.patch("bos_build.cli.build.preflight"),
                mock.patch("bos_build.cli.build.slack_subscriber", return_value=lambda event: None),
                mock.patch("bos_build.cli.build.run_pipeline") as run_pipeline,
            ):
                _execute_runs(
                    [(ctx, ["compile"])],
                    has_flags=False,
                    prep=False,
                    root_dir=Path(tmp),
                )

        run_pipeline.assert_called_once()


class ModulesProfileCliTest(_ProfileMixin):
    def test_show_plan_prints_enumerated_list(self):
        path = self._profile("modules: [clean, compile]\nbuild_type: release\n")
        with scrubbed_env():
            result = invoke("--profile", str(path), "--show-plan")
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertEqual(plan_lines(result.output), ["clean", "compile"])
        self.assertIn("you own this list", result.output)

    def test_planner_flags_rejected(self):
        path = self._profile("modules: [clean]\n")
        for flags in (
            ("--preset", "release"),
            ("--sign",),
            ("--no-upload",),
            ("--skip", "clean"),
            ("--from", "clean"),
        ):
            with scrubbed_env():
                result = invoke("--profile", str(path), *flags, "--show-plan")
            self.assertNotEqual(result.exit_code, 0, flags)
            self.assertIn("modules", combined(result))

    def test_build_type_override_allowed(self):
        path = self._profile("modules: [clean]\nbuild_type: release\n")
        with scrubbed_env():
            result = invoke(
                "--profile", str(path), "--build-type", "debug", "--show-plan"
            )
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertIn("build_type=debug", result.output)

    def test_invalid_build_type_override_rejected(self):
        path = self._profile("modules: [clean]\n")
        with scrubbed_env():
            result = invoke(
                "--profile", str(path), "--build-type", "fast", "--show-plan"
            )
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("Invalid build type", combined(result))

    def test_arch_label_honors_env_like_the_run_will(self):
        path = self._profile("modules: [clean]\n")
        with scrubbed_env():
            os.environ["ARCH"] = "x64"
            result = invoke("--profile", str(path), "--show-plan")
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertIn("arch=x64", result.output)
        self.assertIn("x64 (", result.output)

    def test_invalid_profile_arch_fails_show_plan(self):
        path = self._profile("modules: [clean]\narch: bogus\n")
        with scrubbed_env():
            result = invoke("--profile", str(path), "--show-plan")
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("Invalid architecture", combined(result))

    def test_unknown_module_in_profile_fails(self):
        path = self._profile("modules: [clean, nonsense]\n")
        with scrubbed_env():
            result = invoke("--profile", str(path), "--show-plan")
        self.assertNotEqual(result.exit_code, 0)

    def test_build_type_rejected_for_switch_profiles(self):
        path = self._profile("preset: release\n")
        with scrubbed_env():
            result = invoke(
                "--profile", str(path), "--build-type", "release", "--show-plan"
            )
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("owned by the preset", combined(result))


class GnArgOptionTest(_ProfileMixin):
    def test_malformed_gn_arg_rejected(self):
        with scrubbed_env():
            result = invoke("--preset", "debug", "--gn-arg", "bogus", "--show-plan")
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("bogus", combined(result))
        self.assertIn("key=value", combined(result))

    def test_empty_gn_arg_value_rejected(self):
        with scrubbed_env():
            result = invoke(
                "--preset", "debug", "--gn-arg", "symbol_level=", "--show-plan"
            )
        self.assertNotEqual(result.exit_code, 0)
        self.assertIn("symbol_level=", combined(result))

    def test_help_documents_repeatable(self):
        result = invoke("--help")
        self.assertEqual(result.exit_code, 0, combined(result))
        help_text = plain_output(result)
        self.assertIn("--gn-arg", help_text)
        self.assertIn("repeatable", help_text)

    def test_preset_show_plan_lists_overrides(self):
        with scrubbed_env():
            result = invoke(
                "--preset",
                "release",
                "--gn-arg",
                "symbol_level=2",
                "--gn-arg",
                "dcheck_always_on=true",
                "--show-plan",
            )
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertIn(
            "GN arg overrides: symbol_level=2, dcheck_always_on=true", result.output
        )

    def test_direct_show_plan_lists_overrides(self):
        with scrubbed_env():
            result = invoke(
                "--modules",
                "clean,compile",
                "--gn-arg",
                "symbol_level=2",
                "--show-plan",
            )
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertIn("GN arg overrides: symbol_level=2", result.output)

    def test_modules_profile_show_plan_lists_overrides(self):
        path = self._profile("modules: [clean]\n")
        with scrubbed_env():
            result = invoke(
                "--profile", str(path), "--gn-arg", "symbol_level=2", "--show-plan"
            )
        self.assertEqual(result.exit_code, 0, combined(result))
        self.assertIn("GN arg overrides: symbol_level=2", result.output)


class GnArgPlumbingTest(_ProfileMixin):
    """--gn-arg must reach every Context the projections construct."""

    def test_preset_build_runs_carry_extra_gn_args(self):
        with tempfile.TemporaryDirectory() as tmp:
            m = MockChromium(Path(tmp))
            with scrubbed_env():
                projection = _resolve_preset(
                    **self._preset_kwargs(preset="debug", chromium_src=m.src)
                )
                runs = projection.build_runs()
        self.assertTrue(runs)
        for ctx, _steps in runs:
            self.assertEqual(ctx.extra_gn_args, ("symbol_level=2",))

    def test_preset_build_runs_carry_source_resource_identity(self):
        profile_path = self._profile("preset: release\nresource_mode: source\n")
        with tempfile.TemporaryDirectory() as tmp:
            m = MockChromium(Path(tmp))
            prepared = Path(tmp) / "prepared"
            with (
                scrubbed_env(),
                mock.patch(
                    "bos_build.cli.build._resolve_source_sha",
                    return_value="a" * 40,
                ),
            ):
                projection = _resolve_preset(
                    **self._preset_kwargs(
                        profile=profile_path,
                        chromium_src=m.src,
                        prepared_resources=prepared,
                    )
                )
                runs = projection.build_runs()
        self.assertTrue(runs)
        for ctx, _steps in runs:
            self.assertEqual(ctx.resource_mode, "source")
            self.assertEqual(ctx.prepared_resources, prepared.resolve())
            self.assertEqual(ctx.source_sha, "a" * 40)

    def test_source_sha_override_reaches_provenance_validation(self):
        profile_path = self._profile("preset: release\nresource_mode: source\n")
        with tempfile.TemporaryDirectory() as tmp:
            m = MockChromium(Path(tmp))
            with (
                scrubbed_env(),
                mock.patch(
                    "bos_build.cli.build._resolve_source_sha",
                    return_value="a" * 40,
                ) as resolve,
            ):
                projection = _resolve_preset(
                    **self._preset_kwargs(
                        profile=profile_path,
                        chromium_src=m.src,
                        source_sha="a" * 40,
                    )
                )
                projection.build_runs()

        resolve.assert_called_once_with(mock.ANY, "a" * 40)

    def test_modules_profile_build_runs_carry_extra_gn_args(self):
        profile_path = self._profile("modules: [clean]\n")
        with tempfile.TemporaryDirectory() as tmp:
            m = MockChromium(Path(tmp))
            with scrubbed_env():
                projection = _resolve_preset(
                    **self._preset_kwargs(profile=profile_path, chromium_src=m.src)
                )
                runs = projection.build_runs()
        self.assertTrue(runs)
        for ctx, _steps in runs:
            self.assertEqual(ctx.extra_gn_args, ("symbol_level=2",))


class PatchRootCliTest(_ProfileMixin):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        self.external = MockBrowserOSRoot(
            self.base / "patches", chromium_version="158.0.8127.18"
        )

    def test_missing_default_reports_recovery_before_checkout(self):
        with mock.patch("bos_build.lib.paths.get_browser_root", return_value=self.base):
            result = invoke("--preset", "debug", "--show-plan")
        self.assertEqual(result.exit_code, 1)
        self.assertEqual(len(result.output.splitlines()), 1)
        self.assertIn(str(self.base.resolve() / "chromium"), result.output)
        self.assertIn("browseros patches ensure", result.output)

    def test_lane_manifest_accepts_the_default_folder_and_plan_names_it(self):
        with mock.patch(
            "bos_build.lib.paths.get_browser_root", return_value=self.external.root
        ):
            for args in ((), ("--patch-root", str(self.external.patch_root))):
                with self.subTest(args=args):
                    result = invoke(
                        "--preset",
                        "release",
                        "--resource-mode",
                        "source",
                        "--lane-manifest",
                        str(self.base / "lane.json"),
                        *args,
                        "--show-plan",
                    )
                    self.assertEqual(result.exit_code, 0, combined(result))
                    self.assertIn(
                        f"Chromium patch root: {self.external.patch_root.resolve()}",
                        result.output,
                    )
                    self.assertIn("Chromium version: 158.0.8127.18", result.output)

    def test_lane_rejects_a_linked_managed_folder_even_without_an_override(self):
        managed = self.base / "chromium"
        managed.symlink_to(self.external.patch_root, target_is_directory=True)
        with mock.patch("bos_build.lib.paths.get_browser_root", return_value=self.base):
            for root in (None, managed, self.external.patch_root):
                with self.subTest(root=root):
                    args = ("--patch-root", str(root)) if root else ()
                    result = invoke(
                        "--preset", "release", "--resource-mode", "source",
                        "--lane-manifest", str(self.base / "lane.json"),
                        *args, "--show-plan",
                    )
                    self.assertEqual(result.exit_code, 1, combined(result))
                    self.assertIn("--lane-manifest", result.output)
                    self.assertIn(str(managed), result.output)

            result = invoke(
                "--preset", "debug", "--patch-root", str(managed), "--show-plan"
            )
            self.assertEqual(result.exit_code, 0, combined(result))
            self.assertIn(str(self.external.patch_root.resolve()), result.output)

    def test_plan_and_doctor_keep_bpatch_generated_feature_names_distinct(self):
        # bpatch feature add emits bare keys. Quoting these via safe_dump
        # would mask collisions between on/yes and off/no in a YAML 1.1 reader.
        names = ("off", "on", "yes", "no")
        registry = 'version: "1.0"\nfeatures:\n'
        for name in names:
            path = f"chrome/test-{name}.cc"
            self.external.add_patch(path, "synthetic")
            registry += (
                f'\n  {name}:\n    description: "feat: synthetic {name}"\n'
                f'    files:\n      - "{path}"\n'
            )
        registry += (
            '\n  generated:\n    description: "feat: synthetic generated"\n'
            '    store: false\n    files:\n      - "chrome/VERSION"\n'
        )
        registry_path = self.external.patch_root / "chromium_patches/.features.yaml"
        registry_path.write_text(registry)
        with mock.patch(
            "bos_build.lib.paths.get_browser_root", return_value=self.external.root
        ):
            plan = invoke("--preset", "debug", "--show-plan")
            self.assertEqual(plan.exit_code, 0, combined(plan))
            for name in names:
                with self.subTest(name=name):
                    doctor = runner.invoke(app, ["dev", "doctor", "--feature", name])
                    self.assertEqual(doctor.exit_code, 0, combined(doctor))
            doctor = runner.invoke(app, ["dev", "doctor"])
            self.assertEqual(doctor.exit_code, 0, combined(doctor))

    def test_plan_and_doctor_agree_on_optional_registry_fields(self):
        path = self.external.patch_root / "chromium_patches/.features.yaml"
        with mock.patch(
            "bos_build.lib.paths.get_browser_root", return_value=self.external.root
        ):
            for registry in (
                "",
                "# no features yet\n",
                "---\n",
                "{}",
                "features: null",
                "features: {one: {description: 'feat: example'}}",
                "features: {one: {description: 'feat: example', files: null}}",
                "features: {off: {store: false, files: [chrome/VERSION]}}",
            ):
                with self.subTest(registry=registry):
                    path.write_text(registry)
                    plan = invoke("--preset", "debug", "--show-plan")
                    doctor = runner.invoke(app, ["dev", "doctor"])
                    self.assertEqual(plan.exit_code, 0, combined(plan))
                    self.assertEqual(doctor.exit_code, 0, combined(doctor))

    def test_plan_and_doctor_reject_invalid_registry_shapes(self):
        path = self.external.patch_root / "chromium_patches/.features.yaml"
        with mock.patch(
            "bos_build.lib.paths.get_browser_root", return_value=self.external.root
        ):
            for registry in (
                "null",
                "[]",
                "features: []",
                "features: false",
                "features: {one: null}",
                "features: {one: ''}",
                "features: {one: {store: off}}",
                "features: {one: {store: 'false'}}",
                "features: {one: {store: []}}",
                "features: {one: {files: {}}}",
                "features: {one: {files: false}}",
                "features: {one: {store: false, files: [[]]}}",
            ):
                with self.subTest(registry=registry):
                    path.write_text(registry)
                    plan = invoke("--preset", "debug", "--show-plan")
                    doctor = runner.invoke(app, ["dev", "doctor"])
                    self.assertEqual(plan.exit_code, 1, combined(plan))
                    self.assertEqual(doctor.exit_code, 2, combined(doctor))
                    self.assertIn(".features.yaml", plan.output)
                    self.assertIn(".features.yaml", doctor.output)

    def test_default_plan_reports_metadata_location_without_yaml_excerpts(self):
        self.external.with_v8_store()
        with mock.patch(
            "bos_build.lib.paths.get_browser_root", return_value=self.external.root
        ):
            for store in ("chromium_patches", "v8_patches"):
                for filename in (".store.yaml", ".features.yaml"):
                    path = self.external.patch_root / store / filename
                    with self.subTest(path=path):
                        original = path.read_text()
                        path.write_text("first: value\nsecond: ] # synthetic-marker\n")
                        result = invoke("--preset", "debug", "--show-plan")
                        path.write_text(original)
                        self.assertEqual(result.exit_code, 1, combined(result))
                        self.assertNotIn("synthetic-marker", combined(result))
                        self.assertIn(str(path.resolve()), result.output)
                        self.assertIn("line 2, column 9", result.output)
                        self.assertEqual(len(result.output.splitlines()), 1)

    def test_show_plan_without_checkout_in_every_mode(self):
        profile = self._profile("modules: [clean]\n")
        for selection in (
            ("--preset", "debug"),
            ("--modules", "clean"),
            ("--profile", str(profile)),
        ):
            with (
                self.subTest(selection=selection),
                scrubbed_env(),
                mock.patch(
                    "bos_build.cli.build.Context",
                    side_effect=AssertionError("projection created a Context"),
                ),
            ):
                result = invoke(
                    *selection,
                    "--patch-root", str(self.external.patch_root),
                    "--show-plan",
                )
                self.assertEqual(result.exit_code, 0, combined(result))
                self.assertIn("158.0.8127.18", plain_output(result))
                self.assertIn("Chromium patch root:", plain_output(result))

    def test_external_patch_package_reaches_preset_and_modules_profile(self):
        chromium = MockChromium(self.base / "chromium")
        profile = self._profile("modules: [clean]\n")
        for selection in ({"preset": "debug"}, {"profile": profile}):
            with self.subTest(selection=selection), scrubbed_env():
                projection = _resolve_preset(
                    **self._preset_kwargs(
                        **selection,
                        chromium_src=chromium.src,
                        patch_root=self.external.patch_root,
                    )
                )
                runs = projection.build_runs()
                self.assertTrue(runs)
                for ctx, _steps in runs:
                    self.assertEqual(
                        ctx.get_patch_root(), self.external.patch_root.resolve()
                    )
                    self.assertEqual(ctx.chromium_version, "158.0.8127.18")

    def test_lane_manifest_rejects_external_package_before_execution(self):
        with (
            scrubbed_env(),
            mock.patch(
                "bos_build.cli.build._execute_runs_with_checkout_lock"
            ) as execute,
        ):
            result = invoke(
                "--preset",
                "debug",
                "--patch-root",
                str(self.external.patch_root),
                "--lane-manifest",
                str(self.base / "lane.json"),
            )
        self.assertEqual(result.exit_code, 1)
        self.assertIn("does not support an external --patch-root", plain_output(result))
        execute.assert_not_called()

    def test_invalid_v8_package_rejected_before_execution(self):
        self.external.with_v8_store()
        (self.external.patch_root / "v8_patches/.store.yaml").unlink()
        with (
            scrubbed_env(),
            mock.patch(
                "bos_build.cli.build._execute_runs_with_checkout_lock"
            ) as execute,
        ):
            result = invoke(
                "--preset", "release", "--patch-root", str(self.external.patch_root)
            )
        self.assertEqual(result.exit_code, 1)
        self.assertIn("Invalid V8 patch store", plain_output(result))
        execute.assert_not_called()

    def test_invalid_patch_package_rejected_before_execution(self):
        (self.external.patch_root / "BASE_COMMIT").write_text("b" * 40)
        with (
            scrubbed_env(),
            mock.patch(
                "bos_build.cli.build._execute_runs_with_checkout_lock"
            ) as execute,
        ):
            result = invoke(
                "--modules", "clean", "--patch-root", str(self.external.patch_root)
            )
        self.assertEqual(result.exit_code, 1)
        self.assertIn("disagree", plain_output(result))
        execute.assert_not_called()


class ReleaseFloorCliTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        package = MockBrowserOSRoot(Path(temp.name), chromium_version="155.0.8059.26")
        (
            package.package_root / "bos_build/config/BROWSEROS_RELEASE_MIN_CHROMIUM_VERSION"
        ).write_text("158.0.8127.18\n")
        root = mock.patch(
            "bos_build.lib.paths.get_browser_root", return_value=package.root
        )
        root.start()
        self.addCleanup(root.stop)

    def test_release_old_pin_stops_before_source_operations(self):
        with (
            scrubbed_env(),
            mock.patch(
                "bos_build.cli.build._execute_runs_with_checkout_lock"
            ) as execute,
        ):
            result = invoke("--preset", "release")
        self.assertEqual(result.exit_code, 1)
        self.assertIn(
            "Release builds require Chromium >= 158.0.8127.18", plain_output(result)
        )
        execute.assert_not_called()

    def test_release_plans_reject_old_pin_in_all_modes(self):
        with tempfile.TemporaryDirectory() as temp:
            profile = Path(temp) / "release.yaml"
            profile.write_text("modules: [compile]\nbuild_type: release\n")
            for args in (
                ("--preset", "release"),
                ("--modules", "compile", "--build-type", "release"),
                ("--profile", str(profile)),
            ):
                with self.subTest(args=args), scrubbed_env():
                    result = invoke(*args, "--show-plan")
                    self.assertEqual(result.exit_code, 1)
                    self.assertIn(
                        "Release builds require Chromium", plain_output(result)
                    )

    def test_release_external_floor_pin_plans_without_checkout(self):
        with tempfile.TemporaryDirectory() as temp:
            package = MockBrowserOSRoot(
                Path(temp), chromium_version="158.0.8127.18"
            )
            profile = Path(temp) / "release.yaml"
            profile.write_text("modules: [compile]\nbuild_type: release\n")
            for selection in (
                ("--preset", "release"),
                ("--modules", "compile", "--build-type", "release"),
                ("--profile", str(profile)),
            ):
                with self.subTest(selection=selection), scrubbed_env():
                    result = invoke(
                        *selection,
                        "--patch-root", str(package.patch_root),
                        "--show-plan",
                    )
                    self.assertEqual(result.exit_code, 0, combined(result))
                    self.assertIn("158.0.8127.18", plain_output(result))

    def test_debug_old_pin_still_plans(self):
        with scrubbed_env():
            result = invoke("--preset", "debug", "--show-plan")
        self.assertEqual(result.exit_code, 0, combined(result))


class SourceProvenanceTest(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.version = self.root / "browser/BROWSEROS_VERSION"
        self.offset = (
            self.root / "tools/build/bos_build/config/BROWSEROS_BUILD_OFFSET"
        )
        self.component = (
            self.root / "agent/apps/server/package.json"
        )
        for path, content in (
            (self.version, "BROWSEROS_MAJOR=0\n"),
            (self.offset, "1\n"),
            (self.component, "{}\n"),
        ):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content)
        subprocess.run(
            ["git", "init", "--initial-branch=main"],
            cwd=self.root,
            check=True,
            capture_output=True,
        )
        subprocess.run(
            ["git", "config", "user.name", "Build test"],
            cwd=self.root,
            check=True,
        )
        subprocess.run(
            ["git", "config", "user.email", "build@example.invalid"],
            cwd=self.root,
            check=True,
        )
        subprocess.run(["git", "add", "."], cwd=self.root, check=True)
        subprocess.run(
            ["git", "commit", "-m", "initial"],
            cwd=self.root,
            check=True,
            capture_output=True,
        )
        self.sha = subprocess.run(
            ["git", "rev-parse", "HEAD"],
            cwd=self.root,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()

    def test_clean_source_resolves_without_override(self) -> None:
        self.assertEqual(_resolve_source_sha(self.root), self.sha)

    def test_override_allows_only_browser_version_files(self) -> None:
        self.version.write_text("BROWSEROS_MAJOR=1\n")
        self.offset.write_text("2\n")

        with self.assertRaisesRegex(ValueError, "clean tracked checkout"):
            _resolve_source_sha(self.root)
        self.assertEqual(_resolve_source_sha(self.root, self.sha), self.sha)

        self.component.write_text('{"version":"2"}\n')
        with self.assertRaisesRegex(ValueError, "package.json"):
            _resolve_source_sha(self.root, self.sha)

    def test_override_must_match_head(self) -> None:
        with self.assertRaisesRegex(ValueError, "does not match HEAD"):
            _resolve_source_sha(self.root, "f" * 40)


if __name__ == "__main__":
    unittest.main()
