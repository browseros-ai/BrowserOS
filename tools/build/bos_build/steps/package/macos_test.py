#!/usr/bin/env python3
"""Tests for macOS DMG packaging."""

import os
import shutil
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

from . import macos as macos_module
from ...core.context import ArtifactRegistry, Context
from ...lib.notarization import NOTARYTOOL_WAIT_TIMEOUT
from ..sign import macos as signing
from .evidence import verified_package
from .macos import DmgAppearance, notarize_dmg, resolve_dmg_appearance, sign_dmg


def _completed(cmd, returncode=0, stdout=""):
    return subprocess.CompletedProcess(cmd, returncode, stdout=stdout, stderr="")


class MacOSPackageKeychainTest(unittest.TestCase):
    def test_sign_dmg_passes_fingerprint_and_keychain_to_codesign(self):
        with tempfile.TemporaryDirectory() as tmp:
            dmg_path = Path(tmp) / "BrowserOS.dmg"
            dmg_path.write_text("dmg")
            keychain = Path(tmp) / "ci.keychain-db"
            fingerprint = "0123456789abcdef0123456789abcdef01234567"
            calls = []

            def run(cmd, cwd=None, check=True):
                calls.append(cmd)
                return _completed(cmd)

            with mock.patch.object(macos_module, "run_command", run):
                self.assertTrue(sign_dmg(dmg_path, fingerprint, keychain))

            sign_cmd = calls[0]
            self.assertEqual(sign_cmd[0], "codesign")
            self.assertEqual(sign_cmd[sign_cmd.index("--sign") + 1], fingerprint)
            self.assertIn("--keychain", sign_cmd)
            self.assertEqual(
                sign_cmd[sign_cmd.index("--keychain") + 1],
                str(keychain),
            )

    def test_notarize_dmg_passes_keychain_and_bounded_wait_to_notarytool(self):
        with tempfile.TemporaryDirectory() as tmp:
            dmg_path = Path(tmp) / "BrowserOS.dmg"
            dmg_path.write_text("dmg")
            keychain = Path(tmp) / "ci.keychain-db"
            calls = []

            def run(cmd, cwd=None, check=True):
                calls.append(cmd)
                if cmd[:3] == ["xcrun", "notarytool", "submit"]:
                    return _completed(cmd, stdout="status: Accepted\n")
                return _completed(cmd)

            with mock.patch.object(macos_module, "run_command", run):
                self.assertTrue(
                    notarize_dmg(
                        dmg_path,
                        "notarytool-profile",
                        keychain,
                    )
                )

            submit = calls[0]
            self.assertEqual(submit[:3], ["xcrun", "notarytool", "submit"])
            self.assertIn("--keychain", submit)
            self.assertEqual(
                submit[submit.index("--keychain") + 1],
                str(keychain),
            )
            self.assertEqual(
                submit[submit.index("--timeout") + 1],
                NOTARYTOOL_WAIT_TIMEOUT,
            )

    def test_notarize_dmg_bounds_direct_credentials_fallback(self):
        with tempfile.TemporaryDirectory() as tmp:
            dmg_path = Path(tmp) / "BrowserOS.dmg"
            dmg_path.write_text("dmg")
            calls = []
            submit_count = 0

            def run(cmd, cwd=None, check=True):
                nonlocal submit_count
                calls.append(cmd)
                if cmd[:3] == ["xcrun", "notarytool", "submit"]:
                    submit_count += 1
                    if submit_count == 1:
                        return _completed(cmd, returncode=1)
                    return _completed(cmd, stdout="status: Accepted\n")
                return _completed(cmd)

            with mock.patch.object(macos_module, "run_command", run):
                self.assertTrue(
                    notarize_dmg(
                        dmg_path,
                        notarization_env={
                            "apple_id": "release@example.com",
                            "team_id": "TEAMID",
                            "notarization_pwd": "app-password",
                        },
                    )
                )

            submit_calls = [
                call for call in calls if call[:3] == ["xcrun", "notarytool", "submit"]
            ]
            self.assertEqual(len(submit_calls), 2)
            for submit in submit_calls:
                self.assertEqual(
                    submit[submit.index("--timeout") + 1],
                    NOTARYTOOL_WAIT_TIMEOUT,
                )


def _fake_dmgbuild(capture, on_build=None):
    """A stand-in dmgbuild module that records what build_dmg was handed."""
    module = types.ModuleType("dmgbuild")

    def build_dmg(filename, volume_name, settings_file, lookForHiDPI):
        capture["filename"] = filename
        capture["volume_name"] = volume_name
        capture["settings"] = Path(settings_file).read_text()
        capture["hidpi"] = lookForHiDPI
        if on_build is not None:
            on_build()
        Path(filename).write_text("dmg")

    module.build_dmg = build_dmg
    return module


class MountedDmgTest(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.ctx = Context(
            artifact_only=True, build_type="release", architecture="arm64"
        )
        self.app = root / "BrowserOS.app"
        self.app.mkdir()
        self.ctx.get_app_path = lambda: self.app
        self.ctx.get_dist_dir = lambda: root
        self.ctx.patches_sha = "c" * 40
        self.ctx.verified_patches_sha = lambda: self.ctx.patches_sha
        self.ctx.artifact_registry.add("signed_app", self.app)
        self.dmg = root / self.ctx.get_artifact_name("dmg")
        self.enterContext(mock.patch.dict(os.environ, {}, clear=True))
        self.enterContext(mock.patch("os.ST_RDONLY", 1, create=True))
        self.enterContext(
            mock.patch.object(
                signing,
                "check_environment",
                return_value=(
                    True,
                    {"certificate_name": "fixture", "team_id": "fixture"},
                ),
            )
        )
        self.enterContext(
            mock.patch.object(macos_module, "create_dmg", side_effect=self.create)
        )
        self.enterContext(
            mock.patch.object(macos_module, "sign_dmg", return_value=True)
        )
        self.enterContext(
            mock.patch.object(macos_module, "notarize_dmg", side_effect=self.staple)
        )
        self.enterContext(mock.patch.object(macos_module, "run_command", self.run_tool))
        self.enterContext(mock.patch.object(signing, "run_command", self.run_tool))
        self.enterContext(
            mock.patch("os.path.ismount", side_effect=lambda p: p == self.mount)
        )
        self.enterContext(
            mock.patch(
                "os.statvfs", create=True, return_value=types.SimpleNamespace(f_flag=1)
            )
        )
        self.mount = None
        self.commands = []
        self.rejected_tool = ""
        self.rejected_path = ""
        self.missing_execute = ""

    def create(self, *args):
        self.dmg.write_bytes(b"image")
        return True

    def staple(self, *args):
        self.dmg.write_bytes(b"stapled")
        return True

    def run_tool(self, cmd, check=True):
        self.commands.append(cmd)
        if cmd[:2] == ["hdiutil", "attach"]:
            self.assertIn("-readonly", cmd)
            self.assertIn("-nobrowse", cmd)
            self.assertIn("-noautoopen", cmd)
            self.assertIn(str(self.dmg), cmd)
            self.assertEqual(self.dmg.read_bytes(), b"stapled")
            self.mount = Path(cmd[cmd.index("-mountpoint") + 1])
            app = self.mount / self.app.name
            server = "Resources/BrowserOSServer/default/resources/bin/"
            framework = "Frameworks/BrowserOS Framework.framework/"
            sparkle = framework + "Versions/123/Frameworks/Sparkle.framework/"
            for rel in (
                "MacOS/BrowserOS",
                server + "browseros_server",
                server + "third_party/bun",
                sparkle + "Versions/B/Autoupdate",
                framework + "Versions/123/libtest.dylib",
            ):
                path = app / "Contents" / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.touch(mode=0o644 if path.name == self.missing_execute else 0o755)
            helper = app / "Contents" / server / "additional_helper"
            helper.write_bytes(b"\xcf\xfa\xed\xfe")
            helper.chmod(0o755)
            plugin = app / "Contents/Resources/plugin.node"
            plugin.write_bytes(b"\xca\xfe\xba\xbe")
            plugin.chmod(0o644)
            (app / "Contents/Resources/data.txt").write_text("data")
        elif cmd[:2] == ["hdiutil", "detach"]:
            self.assertEqual(Path(cmd[-1]), self.mount)
            shutil.rmtree(Path(cmd[-1]) / self.app.name)
            self.mount = None
        if cmd[0] == self.rejected_tool:
            raise subprocess.CalledProcessError(1, cmd)
        if (
            self.rejected_path
            and self.rejected_path in cmd[-1]
            and cmd[0] == "codesign"
        ):
            if check:
                raise subprocess.CalledProcessError(1, cmd)
            return _completed(cmd, 1)
        return _completed(cmd)

    def test_signed_package_checks_stapled_image_and_each_mounted_component(self):
        macos_module.MacOSPackageModule().execute(self.ctx)
        checked = {Path(c[-1]).name: c for c in self.commands if c[0] == "codesign"}
        for name in (
            self.dmg.name,
            self.app.name,
            "BrowserOS",
            "BrowserOS Framework.framework",
            "Sparkle.framework",
            "Autoupdate",
            "browseros_server",
            "bun",
            "additional_helper",
            "plugin.node",
            "libtest.dylib",
        ):
            self.assertIn(name, checked)
            self.assertIn("--strict", checked[name])
            self.assertIn("--all-architectures", checked[name])
        self.assertIn("--deep", checked[self.app.name])
        self.assertNotIn("data.txt", checked)
        mounted = checked[self.app.name][-1]
        self.assertNotEqual(mounted, str(self.app))
        self.assertIn(["xcrun", "stapler", "validate", mounted], self.commands)
        self.assertTrue(
            any(c[0] == "spctl" and c[-1] == mounted for c in self.commands)
        )
        self.assertIsNone(self.mount)
        verified_package(self.ctx, self.dmg, self.ctx.patches_sha)
        os.environ["ONBOARDING_RESOURCE_VERSION"] = "9.8.7"
        with self.assertRaises(ValueError):
            verified_package(self.ctx, self.dmg, self.ctx.patches_sha)

    def test_failed_verification_detaches_without_issuing_evidence(self):
        for self.rejected_path in (
            ".dmg",
            ".app",
            "Autoupdate",
            "third_party/bun",
            "additional_helper",
            "plugin.node",
        ):
            with self.subTest(failure=self.rejected_path):
                with self.assertRaises((RuntimeError, subprocess.CalledProcessError)):
                    macos_module.MacOSPackageModule().execute(self.ctx)
                self.assertIsNone(self.mount)
                self.assertFalse(self.ctx.artifact_registry.has("dmg"))
                with self.assertRaises(ValueError):
                    verified_package(self.ctx, self.dmg, self.ctx.patches_sha)

    def test_required_programs_must_be_executable_on_mount(self):
        for self.missing_execute in (
            "BrowserOS",
            "browseros_server",
            "bun",
            "Autoupdate",
        ):
            with self.subTest(program=self.missing_execute):
                with self.assertRaises(RuntimeError):
                    macos_module.MacOSPackageModule().execute(self.ctx)
                self.assertIsNone(self.mount)
                self.assertFalse(self.ctx.artifact_registry.has("dmg"))
                with self.assertRaises(ValueError):
                    verified_package(self.ctx, self.dmg, self.ctx.patches_sha)

    def test_writable_mount_is_rejected_and_detached(self):
        with mock.patch("os.statvfs", return_value=types.SimpleNamespace(f_flag=0)):
            with self.assertRaisesRegex(RuntimeError, "read-only"):
                macos_module.MacOSPackageModule().execute(self.ctx)
        self.assertIsNone(self.mount)
        self.assertFalse(self.ctx.artifact_registry.has("dmg"))

    def test_ticket_or_gatekeeper_rejection_invalidates_prior_evidence(self):
        for tool in ("xcrun", "spctl"):
            with self.subTest(tool=tool):
                self.rejected_tool = ""
                macos_module.MacOSPackageModule().execute(self.ctx)
                verified_package(self.ctx, self.dmg, self.ctx.patches_sha)
                self.rejected_tool = tool
                with self.assertRaises(subprocess.CalledProcessError):
                    macos_module.MacOSPackageModule().execute(self.ctx)
                self.assertIsNone(self.mount)
                with self.assertRaises(ValueError):
                    verified_package(self.ctx, self.dmg, self.ctx.patches_sha)

    def test_unsigned_local_image_cannot_be_uploaded_later(self):
        self.ctx.artifact_registry = ArtifactRegistry()
        macos_module.MacOSPackageModule().execute(self.ctx)
        self.assertTrue(self.dmg.is_file())
        with self.assertRaises(ValueError):
            verified_package(self.ctx, self.dmg, self.ctx.patches_sha)


class MacOSDmgLayoutTest(unittest.TestCase):
    def _app_and_background(self, tmp):
        app = Path(tmp) / "BrowserOS neo.app"
        app.mkdir()
        background = Path(tmp) / "background.png"
        background.write_bytes(b"png")
        return app, background

    def test_create_dmg_lays_out_window_when_appearance_present(self):
        with tempfile.TemporaryDirectory() as tmp:
            app, background = self._app_and_background(tmp)
            dmg = Path(tmp) / "out.dmg"
            appearance = DmgAppearance(background=background)
            capture = {}

            with mock.patch.dict(sys.modules, {"dmgbuild": _fake_dmgbuild(capture)}):
                ok = macos_module.create_dmg(
                    app, dmg, "BrowserOS neo", appearance=appearance
                )

            self.assertTrue(ok)
            self.assertEqual(capture["volume_name"], "BrowserOS neo")
            self.assertEqual(capture["filename"], str(dmg))
            self.assertTrue(capture["hidpi"])
            settings = capture["settings"]
            self.assertIn('format = "UDBZ"', settings)
            self.assertIn('"Applications": "/Applications"', settings)
            self.assertIn("'BrowserOS neo.app'", settings)
            self.assertIn("(165, 190)", settings)
            self.assertIn("(475, 190)", settings)

    def test_plain_image_contains_only_app_and_applications_link(self):
        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp) / "App.app"
            app.mkdir()
            dmg = Path(tmp) / "out.dmg"
            stages = []

            def run(cmd):
                if cmd[0] == "ditto":
                    shutil.copytree(cmd[1], cmd[2])
                else:
                    self.assertEqual(cmd[:2], ["hdiutil", "create"])
                    self.assertEqual(cmd[cmd.index("-format") + 1], "UDBZ")
                    self.assertEqual(cmd[cmd.index("-volname") + 1], "BrowserOS")
                    stage = Path(cmd[cmd.index("-srcfolder") + 1])
                    self.assertEqual(
                        sorted(p.name for p in stage.iterdir()),
                        ["App.app", "Applications"],
                    )
                    self.assertEqual(
                        os.readlink(stage / "Applications"), "/Applications"
                    )
                    stages.append(stage)
                return _completed(cmd)

            with mock.patch.object(macos_module, "run_command", run):
                self.assertTrue(macos_module.create_dmg(app, dmg))
            self.assertEqual(len(stages), 1)
            self.assertFalse(stages[0].exists())

    def test_create_dmg_fails_hard_when_layout_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            app, background = self._app_and_background(tmp)
            dmg = Path(tmp) / "out.dmg"
            appearance = DmgAppearance(background=background)
            capture = {}
            run_calls = []

            def boom():
                raise RuntimeError("layout failed")

            with (
                mock.patch.dict(
                    sys.modules, {"dmgbuild": _fake_dmgbuild(capture, on_build=boom)}
                ),
                mock.patch.object(
                    macos_module, "run_command", lambda *a, **k: run_calls.append(a)
                ),
            ):
                ok = macos_module.create_dmg(
                    app,
                    dmg,
                    "BrowserOS neo",
                    appearance=appearance,
                )

            self.assertFalse(ok)
            self.assertEqual(run_calls, [])

    def test_resolve_dmg_appearance_opt_in(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            assets = root / "products" / "browserclaw" / "dmg"
            ctx = types.SimpleNamespace(
                root_dir=root,
                product=types.SimpleNamespace(id="browserclaw"),
                get_dmg_assets_dir=lambda: assets,
            )

            self.assertIsNone(resolve_dmg_appearance(ctx))

            assets.mkdir(parents=True)
            (assets / "background.png").write_bytes(b"png")
            appearance = resolve_dmg_appearance(ctx)
            self.assertIsNotNone(appearance)
            self.assertEqual(appearance.background, assets / "background.png")
            self.assertIsNone(appearance.volume_icon)

            icns = root / "products" / "browserclaw" / "icons" / "mac" / "app.icns"
            icns.parent.mkdir(parents=True)
            icns.write_bytes(b"icns")
            self.assertEqual(resolve_dmg_appearance(ctx).volume_icon, icns)


if __name__ == "__main__":
    unittest.main()
