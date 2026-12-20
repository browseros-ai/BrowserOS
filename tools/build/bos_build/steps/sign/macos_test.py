#!/usr/bin/env python3
"""Tests for macOS app signing discovery."""

import hashlib
import os
import plistlib
import subprocess
import tempfile
import traceback
import unittest
from contextlib import redirect_stderr, redirect_stdout
from datetime import datetime
from io import StringIO
from pathlib import Path
from types import SimpleNamespace
from typing import cast
from unittest import mock

import yaml

from ...core.context import Context
from ...lib import logger
from ...lib.env import EnvConfig
from ...lib.paths import get_browser_root
from ...lib.testing import TEST_PATCH_ROOT
from ...core.products import get_product_descriptor
from ...lib.notarization import NOTARYTOOL_WAIT_TIMEOUT
from . import macos as macos_module
from .macos import (
    SERVER_RESOURCES_SOURCE_REL,
    MacOSSignModule,
    check_environment,
    find_components_to_sign,
    notarize_app,
    sign_component,
    unlock_keychain,
    verify_server_resources_bundle,
    verify_signature,
)


def _write_exec(path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/bin/sh\n")
    path.chmod(path.stat().st_mode | 0o755)


def _write_file(path: Path, content: str = "data\n") -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content)


def _env(**values):
    env = type("Env", (), {})()
    for name, value in values.items():
        setattr(env, name, value)
    return env


PASSKEY_TEAM_ID = "8YMKWU47S5"
PASSKEY_BUNDLE_ID = "com.browseros.BrowserOS"
PASSKEY_BUNDLE_IDS = {
    "browseros": PASSKEY_BUNDLE_ID,
    "browserclaw": "com.browseros.BrowserClaw",
}


def _passkey_profile(
    *,
    team_id: str = PASSKEY_TEAM_ID,
    bundle_id: str = PASSKEY_BUNDLE_ID,
    browser_capability: bool = True,
) -> dict:
    """Return the allowlist shape Apple embeds in a provisioning profile."""
    return {
        "ProvisionsAllDevices": True,
        "ExpirationDate": datetime(2099, 1, 1),
        "DeveloperCertificates": [b"previous", b"current"],
        "Entitlements": {
            "com.apple.application-identifier": f"{team_id}.{bundle_id}",
            "com.apple.developer.team-identifier": team_id,
            "keychain-access-groups": [f"{team_id}.{bundle_id}.*"],
            macos_module.BROWSER_PASSKEY_ENTITLEMENT: browser_capability,
        }
    }


def _write_passkey_template(path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    prefix = "${CHROMIUM_TEAM_ID}.${CHROMIUM_BUNDLE_ID}"
    payload = {
        "com.apple.application-identifier": prefix,
        "keychain-access-groups": [
            f"{prefix}.{suffix}"
            for suffix in macos_module.BROWSER_KEYCHAIN_GROUP_SUFFIXES
        ],
        macos_module.BROWSER_PASSKEY_ENTITLEMENT: True,
    }
    path.write_bytes(plistlib.dumps(payload))


class MacOSSignDiscoveryTest(unittest.TestCase):
    def test_discovers_registered_server_binaries_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            app_path = Path(tmp) / "BrowserOS.app"
            server_bin = (
                app_path
                / "Contents"
                / "Resources"
                / "BrowserOSServer"
                / "default"
                / "resources"
                / "bin"
            )
            _write_exec(server_bin / "browseros_server")
            _write_exec(server_bin / "third_party" / "rg")
            _write_exec(server_bin / "third_party" / "codex")
            _write_exec(server_bin / "third_party" / "claude")
            _write_exec(server_bin / "third_party" / "lima" / "bin" / "limactl")
            claw_bin = (
                app_path
                / "Contents"
                / "Resources"
                / "BrowserClawServer"
                / "default"
                / "resources"
                / "bin"
            )
            _write_exec(claw_bin / "browseros-claw-server")
            _write_exec(claw_bin / "not-registered")

            executables = set(find_components_to_sign(app_path)["executables"])

            self.assertIn(server_bin / "browseros_server", executables)
            self.assertIn(server_bin / "third_party" / "rg", executables)
            self.assertIn(claw_bin / "browseros-claw-server", executables)
            self.assertNotIn(server_bin / "third_party" / "codex", executables)
            self.assertNotIn(server_bin / "third_party" / "claude", executables)
            self.assertNotIn(
                server_bin / "third_party" / "lima" / "bin" / "limactl",
                executables,
            )
            self.assertNotIn(claw_bin / "not-registered", executables)


class VerifyServerResourcesBundleTest(unittest.TestCase):
    def _setup(self, tmp: str) -> tuple[Path, Path, Path, Path]:
        chromium_src = Path(tmp) / "src"
        app_path = Path(tmp) / "out" / "BrowserOS.app"
        source_root = chromium_src / "chrome" / "browser" / "browseros" / "server" / "resources"
        bundle_root = (
            app_path
            / "Contents"
            / "Resources"
            / "BrowserOSServer"
            / "default"
            / "resources"
        )
        return chromium_src, app_path, source_root, bundle_root

    def test_reports_files_missing_from_bundle(self):
        with tempfile.TemporaryDirectory() as tmp:
            chromium_src, app_path, source_root, bundle_root = self._setup(tmp)
            _write_exec(source_root / "bin" / "browseros_server")
            _write_exec(source_root / "bin" / "third_party" / "rg")
            _write_exec(bundle_root / "bin" / "browseros_server")

            problems = verify_server_resources_bundle(app_path, chromium_src)

            self.assertEqual(len(problems), 1)
            self.assertIn("bin/third_party/rg", problems[0])

    def test_reports_lost_executable_bit(self):
        with tempfile.TemporaryDirectory() as tmp:
            chromium_src, app_path, source_root, bundle_root = self._setup(tmp)
            _write_exec(source_root / "bin" / "third_party" / "claude")
            _write_file(bundle_root / "bin" / "third_party" / "claude", "#!/bin/sh\n")

            problems = verify_server_resources_bundle(app_path, chromium_src)

            self.assertEqual(len(problems), 1)
            self.assertIn("bin/third_party/claude", problems[0])
            self.assertIn("executable", problems[0])

    def test_passes_when_bundle_matches_source(self):
        with tempfile.TemporaryDirectory() as tmp:
            chromium_src, app_path, source_root, bundle_root = self._setup(tmp)
            _write_exec(source_root / "bin" / "browseros_server")
            _write_exec(source_root / "bin" / "third_party" / "rg")
            _write_file(source_root / "db" / "migrations" / "0000_init.sql")
            _write_exec(bundle_root / "bin" / "browseros_server")
            _write_exec(bundle_root / "bin" / "third_party" / "rg")
            _write_file(bundle_root / "db" / "migrations" / "0000_init.sql")

            self.assertEqual(
                verify_server_resources_bundle(app_path, chromium_src), []
            )

    def test_skips_claw_resource_verification_until_bundle_root_exists(self):
        with tempfile.TemporaryDirectory() as tmp:
            chromium_src = Path(tmp) / "src"
            app_path = Path(tmp) / "out" / "BrowserOS.app"
            source_root = (
                chromium_src
                / "chrome"
                / "browser"
                / "browseros"
                / "claw_server"
                / "resources"
            )
            _write_exec(source_root / "bin" / "browseros-claw-server")

            problems = verify_server_resources_bundle(app_path, chromium_src)

            self.assertEqual(problems, [])

    def test_reports_claw_bundle_root_for_missing_resource_once_packaged(self):
        with tempfile.TemporaryDirectory() as tmp:
            chromium_src = Path(tmp) / "src"
            app_path = Path(tmp) / "out" / "BrowserOS.app"
            source_root = (
                chromium_src
                / "chrome"
                / "browser"
                / "browseros"
                / "claw_server"
                / "resources"
            )
            bundle_root = (
                app_path
                / "Contents"
                / "Resources"
                / "BrowserClawServer"
                / "default"
                / "resources"
            )
            _write_exec(source_root / "bin" / "browseros-claw-server")
            bundle_root.mkdir(parents=True)

            problems = verify_server_resources_bundle(app_path, chromium_src)

            self.assertEqual(len(problems), 1)
            self.assertIn(
                "Contents/Resources/BrowserClawServer/default/resources",
                problems[0],
            )
            self.assertIn("bin/browseros-claw-server", problems[0])

    def test_skips_when_source_dir_absent(self):
        with tempfile.TemporaryDirectory() as tmp:
            chromium_src, app_path, _, bundle_root = self._setup(tmp)
            _write_exec(bundle_root / "bin" / "browseros_server")

            self.assertEqual(
                verify_server_resources_bundle(app_path, chromium_src), []
            )

    def test_bundle_only_extras_are_not_failures(self):
        with tempfile.TemporaryDirectory() as tmp:
            chromium_src, app_path, source_root, bundle_root = self._setup(tmp)
            _write_exec(source_root / "bin" / "browseros_server")
            _write_exec(bundle_root / "bin" / "browseros_server")
            _write_exec(bundle_root / "bin" / "third_party" / "lima" / "limactl")

            self.assertEqual(
                verify_server_resources_bundle(app_path, chromium_src), []
            )

    def test_junk_files_in_source_are_ignored(self):
        with tempfile.TemporaryDirectory() as tmp:
            chromium_src, app_path, source_root, bundle_root = self._setup(tmp)
            _write_exec(source_root / "bin" / "browseros_server")
            _write_file(source_root / "bin" / ".DS_Store", "junk")
            _write_exec(bundle_root / "bin" / "browseros_server")

            self.assertEqual(
                verify_server_resources_bundle(app_path, chromium_src), []
            )

    def test_source_rel_matches_copy_resources_destination(self):
        # The guard reads the staging dir that copy_resources.yaml writes; if
        # that destination moves, the guard must not silently degrade to the
        # skip branch.
        config_path = (
            Path(__file__).resolve().parents[2] / "config" / "copy_resources.yaml"
        )
        config = yaml.safe_load(config_path.read_text())
        destinations = {
            op["destination"]
            for op in config["copy_operations"]
            if op["name"].startswith("BrowserOS Server Resources")
        }

        self.assertEqual(destinations, {SERVER_RESOURCES_SOURCE_REL.as_posix()})

        claw_destinations = {
            op["destination"]
            for op in config["copy_operations"]
            if op["name"].startswith("BrowserOS Claw Server Resources")
            or op["name"].startswith("BrowserOS Claw Rust Server Resources")
        }
        self.assertEqual(
            claw_destinations,
            {"chrome/browser/browseros/claw_server/resources"},
        )


class SignModuleGuardWiringTest(unittest.TestCase):
    def test_module_guard_raises_on_stale_bundle(self):
        with tempfile.TemporaryDirectory() as tmp:
            chromium_src = Path(tmp) / "src"
            app_path = Path(tmp) / "out" / "BrowserOS.app"
            source_root = (
                chromium_src
                / "chrome"
                / "browser"
                / "browseros"
                / "server"
                / "resources"
            )
            _write_exec(source_root / "bin" / "third_party" / "rg")

            ctx = Context(
                patch_root=TEST_PATCH_ROOT,
                chromium_src=chromium_src,
                architecture="arm64",
                build_type="release",
            )

            with self.assertRaises(RuntimeError) as raised:
                MacOSSignModule()._verify_server_resources(app_path, ctx)

            self.assertIn("bin/third_party/rg", str(raised.exception))

    def test_module_guard_accepts_matching_bundle(self):
        with tempfile.TemporaryDirectory() as tmp:
            chromium_src = Path(tmp) / "src"
            app_path = Path(tmp) / "out" / "BrowserOS.app"
            source_root = (
                chromium_src
                / "chrome"
                / "browser"
                / "browseros"
                / "server"
                / "resources"
            )
            bundle_root = (
                app_path
                / "Contents"
                / "Resources"
                / "BrowserOSServer"
                / "default"
                / "resources"
            )
            _write_exec(source_root / "bin" / "third_party" / "rg")
            _write_exec(bundle_root / "bin" / "third_party" / "rg")

            ctx = Context(
                patch_root=TEST_PATCH_ROOT,
                chromium_src=chromium_src,
                architecture="arm64",
                build_type="release",
            )

            MacOSSignModule()._verify_server_resources(app_path, ctx)


class MacOSKeychainSelectionTest(unittest.TestCase):
    def test_unlock_keychain_uses_configured_keychain(self):
        with tempfile.TemporaryDirectory() as tmp:
            keychain = Path(tmp) / "ci.keychain-db"
            keychain.write_text("keychain")
            calls = []
            env = _env(
                macos_keychain_path=str(keychain),
                macos_keychain_password="password",
            )

            with mock.patch.object(
                macos_module, "run_command", _fake_run_command(calls)
            ):
                unlock_keychain(env)

            self.assertEqual(
                calls[0],
                ["security", "unlock-keychain", "-p", "password", str(keychain)],
            )
            self.assertEqual(calls[1][-1], str(keychain))

    def test_unlock_keychain_requires_existing_configured_keychain(self):
        env = _env(
            macos_keychain_path="/tmp/missing-browseros-ci.keychain-db",
            macos_keychain_password="password",
        )

        with self.assertRaisesRegex(RuntimeError, "Configured keychain not found"):
            unlock_keychain(env)

    def test_check_environment_exposes_configured_keychain(self):
        env = _env(
            macos_certificate_name="Developer ID Application",
            macos_notarization_apple_id="dev@example.com",
            macos_notarization_team_id="TEAMID1234",
            macos_notarization_password="notary-password",
            macos_keychain_path="/tmp/browseros-ci.keychain-db",
        )

        ok, values = check_environment(env)

        self.assertTrue(ok)
        self.assertEqual(values["keychain_path"], "/tmp/browseros-ci.keychain-db")
        self.assertEqual(values["keychain_profile"], "notarytool-profile")

    def test_sign_component_passes_fingerprint_and_keychain_to_codesign(self):
        with tempfile.TemporaryDirectory() as tmp:
            component = Path(tmp) / "tool"
            component.write_bytes(b"not-macho")
            keychain = Path(tmp) / "ci.keychain-db"
            fingerprint = "0123456789abcdef0123456789abcdef01234567"
            calls = []

            with (
                mock.patch.object(
                    macos_module, "_run_probe", _fake_probe([], set(), macho=False)
                ),
                mock.patch.object(
                    macos_module, "run_command", _fake_run_command(calls)
                ),
            ):
                ok = sign_component(component, fingerprint, keychain_path=keychain)

            self.assertTrue(ok)
            self.assertEqual(calls[0][calls[0].index("--sign") + 1], fingerprint)
            self.assertIn("--keychain", calls[0])
            self.assertEqual(calls[0][calls[0].index("--keychain") + 1], str(keychain))

    def test_notarize_app_uses_configured_keychain_for_profile(self):
        with tempfile.TemporaryDirectory() as tmp:
            app_path = Path(tmp) / "BrowserOS.app"
            app_path.mkdir()
            keychain = Path(tmp) / "ci.keychain-db"
            calls = []

            def run(cmd, cwd=None, check=True):
                calls.append(cmd)
                if cmd[0] == "ditto":
                    Path(cmd[-1]).write_text("zip")
                if cmd[:3] == ["xcrun", "notarytool", "submit"]:
                    return _completed(cmd, stdout="status: Accepted\n")
                return _completed(cmd)

            env_vars = {
                "apple_id": "dev@example.com",
                "team_id": "TEAMID1234",
                "notarization_pwd": "notary-password",
                "keychain_profile": "notarytool-profile",
            }

            with mock.patch.object(macos_module, "run_command", run):
                self.assertTrue(
                    notarize_app(app_path, Path(tmp), env_vars, keychain_path=keychain)
                )

            store = next(c for c in calls if c[:3] == ["xcrun", "notarytool", "store-credentials"])
            submit = next(c for c in calls if c[:3] == ["xcrun", "notarytool", "submit"])
            for cmd in (store, submit):
                self.assertIn("--keychain", cmd)
                self.assertEqual(cmd[cmd.index("--keychain") + 1], str(keychain))
            self.assertEqual(
                submit[submit.index("--timeout") + 1],
                NOTARYTOOL_WAIT_TIMEOUT,
            )

    def test_notarize_app_bounds_direct_credentials_fallback(self):
        with tempfile.TemporaryDirectory() as tmp:
            app_path = Path(tmp) / "BrowserOS.app"
            app_path.mkdir()
            calls = []

            def run(cmd, cwd=None, check=True):
                calls.append(cmd)
                if cmd[0] == "ditto":
                    Path(cmd[-1]).write_text("zip")
                    return _completed(cmd)
                if cmd[:3] == ["xcrun", "notarytool", "store-credentials"]:
                    return _completed(cmd, returncode=1)
                if cmd[:3] == ["xcrun", "notarytool", "submit"]:
                    return _completed(cmd, stdout="status: Accepted\n")
                return _completed(cmd)

            env_vars = {
                "apple_id": "dev@example.com",
                "team_id": "TEAMID1234",
                "notarization_pwd": "notary-password",
                "keychain_profile": "notarytool-profile",
            }

            with mock.patch.object(macos_module, "run_command", run):
                self.assertTrue(notarize_app(app_path, Path(tmp), env_vars))

            submit = next(
                c for c in calls if c[:3] == ["xcrun", "notarytool", "submit"]
            )
            self.assertIn("--apple-id", submit)
            self.assertEqual(
                submit[submit.index("--timeout") + 1],
                NOTARYTOOL_WAIT_TIMEOUT,
            )

    def test_notarize_app_requires_profile_storage_for_configured_keychain(self):
        with tempfile.TemporaryDirectory() as tmp:
            app_path = Path(tmp) / "BrowserOS.app"
            app_path.mkdir()
            keychain = Path(tmp) / "ci.keychain-db"
            calls = []

            def run(cmd, cwd=None, check=True):
                calls.append(cmd)
                if cmd[0] == "ditto":
                    Path(cmd[-1]).write_text("zip")
                    return _completed(cmd)
                if cmd[:3] == ["xcrun", "notarytool", "store-credentials"]:
                    return _completed(cmd, returncode=1)
                raise AssertionError(f"unexpected command: {cmd}")

            env_vars = {
                "apple_id": "dev@example.com",
                "team_id": "TEAMID1234",
                "notarization_pwd": "notary-password",
                "keychain_profile": "notarytool-profile",
            }

            with mock.patch.object(macos_module, "run_command", run):
                self.assertFalse(
                    notarize_app(app_path, Path(tmp), env_vars, keychain_path=keychain)
                )

            self.assertFalse(
                any(c[:3] == ["xcrun", "notarytool", "submit"] for c in calls)
            )


def _completed(cmd, returncode=0, stdout=""):
    return subprocess.CompletedProcess(cmd, returncode, stdout=stdout, stderr="")


def _fake_probe(archs, plist_archs, macho=True):
    """Stub for macos._run_probe: lipo -archs and otool -l answers."""

    def probe(cmd):
        if cmd[:2] == ["lipo", "-archs"]:
            if not macho:
                return _completed(cmd, returncode=1)
            return _completed(cmd, stdout=" ".join(archs) + "\n")
        if cmd[0] == "otool":
            arch = cmd[2]
            section = "__info_plist" if arch in plist_archs else "__text"
            return _completed(cmd, stdout=f"Section\n  sectname {section}\n")
        raise AssertionError(f"unexpected probe command: {cmd}")

    return probe


def _fake_run_command(calls, fail_predicate=None):
    """Stub for macos.run_command: records calls, materializes lipo outputs."""

    def run(cmd, cwd=None, check=True):
        calls.append(cmd)
        if fail_predicate and fail_predicate(cmd):
            raise subprocess.CalledProcessError(1, cmd)
        if cmd[0] == "lipo" and "-output" in cmd:
            payload = b"signed-fat" if "-create" in cmd else b"thin"
            Path(cmd[cmd.index("-output") + 1]).write_bytes(payload)
        return _completed(cmd)

    return run


class SignComponentPerSliceTest(unittest.TestCase):
    """Fat binaries whose slices disagree on an embedded Info.plist must be
    signed slice-by-slice: codesign on the fat file binds the file-level
    Info.plist into every slice's CodeDirectory, which the plist-less slice
    can never satisfy (Apple notarization rejects it)."""

    def _make_component(self, tmp):
        component = Path(tmp) / "tool"
        component.write_bytes(b"original-fat")
        component.chmod(0o755)
        return component

    def test_asymmetric_fat_signs_each_slice_and_reassembles(self):
        with tempfile.TemporaryDirectory() as tmp:
            component = self._make_component(tmp)
            calls = []
            with (
                mock.patch.object(
                    macos_module,
                    "_run_probe",
                    _fake_probe(["x86_64", "arm64"], {"arm64"}),
                ),
                mock.patch.object(
                    macos_module, "run_command", _fake_run_command(calls)
                ),
            ):
                ok = sign_component(
                    component, "Cert", "com.browseros.tool", "runtime"
                )

            self.assertTrue(ok)
            codesign_calls = [c for c in calls if c[0] == "codesign"]
            self.assertEqual(len(codesign_calls), 2)
            for cmd in codesign_calls:
                self.assertNotEqual(cmd[-1], str(component))
                self.assertIn("--force", cmd)
                self.assertIn("--timestamp", cmd)
                self.assertIn("--identifier", cmd)
                self.assertIn("com.browseros.tool", cmd)
                self.assertIn("--options", cmd)
                self.assertIn("runtime", cmd)
            thin_calls = [c for c in calls if c[0] == "lipo" and "-thin" in c]
            self.assertEqual(
                {c[c.index("-thin") + 1] for c in thin_calls}, {"x86_64", "arm64"}
            )
            create_calls = [c for c in calls if c[0] == "lipo" and "-create" in c]
            self.assertEqual(len(create_calls), 1)
            self.assertEqual(component.read_bytes(), b"signed-fat")
            self.assertTrue(os.access(component, os.X_OK))
            self.assertEqual(
                sorted(p.name for p in Path(tmp).iterdir()), ["tool"]
            )

    def test_symmetric_fat_uses_single_codesign(self):
        for plist_archs in ({"x86_64", "arm64"}, set()):
            with self.subTest(plist_archs=plist_archs):
                with tempfile.TemporaryDirectory() as tmp:
                    component = self._make_component(tmp)
                    calls = []
                    with (
                        mock.patch.object(
                            macos_module,
                            "_run_probe",
                            _fake_probe(["x86_64", "arm64"], plist_archs),
                        ),
                        mock.patch.object(
                            macos_module, "run_command", _fake_run_command(calls)
                        ),
                    ):
                        ok = sign_component(component, "Cert")

                    self.assertTrue(ok)
                    self.assertEqual(len(calls), 1)
                    self.assertEqual(calls[0][0], "codesign")
                    self.assertEqual(calls[0][-1], str(component))
                    self.assertEqual(component.read_bytes(), b"original-fat")

    def test_non_macho_executable_uses_single_codesign(self):
        with tempfile.TemporaryDirectory() as tmp:
            component = self._make_component(tmp)
            calls = []
            with (
                mock.patch.object(
                    macos_module, "_run_probe", _fake_probe([], set(), macho=False)
                ),
                mock.patch.object(
                    macos_module, "run_command", _fake_run_command(calls)
                ),
            ):
                ok = sign_component(component, "Cert")

            self.assertTrue(ok)
            self.assertEqual(len(calls), 1)
            self.assertEqual(calls[0][0], "codesign")
            self.assertEqual(calls[0][-1], str(component))

    def test_thin_single_arch_uses_single_codesign(self):
        with tempfile.TemporaryDirectory() as tmp:
            component = self._make_component(tmp)
            calls = []
            with (
                mock.patch.object(
                    macos_module, "_run_probe", _fake_probe(["arm64"], {"arm64"})
                ),
                mock.patch.object(
                    macos_module, "run_command", _fake_run_command(calls)
                ),
            ):
                ok = sign_component(component, "Cert")

            self.assertTrue(ok)
            self.assertEqual(len(calls), 1)
            self.assertEqual(calls[0][0], "codesign")
            self.assertEqual(calls[0][-1], str(component))

    def test_failing_slice_codesign_keeps_original_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            component = self._make_component(tmp)
            calls = []
            with (
                mock.patch.object(
                    macos_module,
                    "_run_probe",
                    _fake_probe(["x86_64", "arm64"], {"arm64"}),
                ),
                mock.patch.object(
                    macos_module,
                    "run_command",
                    _fake_run_command(
                        calls, fail_predicate=lambda cmd: cmd[0] == "codesign"
                    ),
                ),
            ):
                ok = sign_component(component, "Cert")

            self.assertFalse(ok)
            self.assertEqual(component.read_bytes(), b"original-fat")
            self.assertTrue(os.access(component, os.X_OK))
            self.assertEqual(
                sorted(p.name for p in Path(tmp).iterdir()), ["tool"]
            )


class BrowserPasskeySigningTest(unittest.TestCase):
    def _context(
        self,
        root: Path,
        *,
        product_id: str = "browseros",
        build_type: str = "release",
    ) -> Context:
        return cast(
            Context,
            SimpleNamespace(
                build_type=build_type,
                chromium_src=root / "chromium",
                env=_env(
                    macos_certificate_name=None,
                    macos_browseros_passkey_profile_path=None,
                    macos_browserclaw_passkey_profile_path=None,
                    macos_browserclaw_passkey_required=False,
                ),
                product=get_product_descriptor(product_id),
                root_dir=root / "browseros",
            ),
        )

    def test_profile_accepts_app_specific_wildcard_groups(self):
        macos_module.validate_browser_passkey_profile(
            _passkey_profile(), PASSKEY_TEAM_ID, PASSKEY_BUNDLE_ID
        )

    def test_profile_rejects_wrong_app_and_missing_managed_capability(self):
        cases = (
            (
                _passkey_profile(bundle_id="com.example.Other"),
                "application identifier",
            ),
            (_passkey_profile(browser_capability=False), "does not authorize"),
        )
        for profile, message in cases:
            with self.subTest(message=message):
                with self.assertRaisesRegex(RuntimeError, message):
                    macos_module.validate_browser_passkey_profile(
                        profile, PASSKEY_TEAM_ID, PASSKEY_BUNDLE_ID
                    )

    def test_release_preflight_rejects_team_drift(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            profile_path = root / "BrowserOS.provisionprofile"
            profile_path.write_bytes(b"profile")
            ctx = self._context(root)
            ctx.env = _env(
                macos_browseros_passkey_profile_path=str(profile_path),
                macos_notarization_team_id="WRONGTEAM1",
            )
            branding = (
                ctx.root_dir
                / "products"
                / "browseros"
                / "branding"
                / "chrome"
                / "app"
                / "theme"
                / "chromium"
                / "BRANDING.release"
            )
            branding.parent.mkdir(parents=True)
            branding.write_text(f"MAC_TEAM_ID={PASSKEY_TEAM_ID}\n")

            with (
                mock.patch.object(
                    macos_module,
                    "decode_provisioning_profile",
                    return_value=_passkey_profile(),
                ),
                self.assertRaisesRegex(
                    macos_module.ValidationError, "does not match.*release branding"
                ),
            ):
                MacOSSignModule().preflight(ctx)

    def test_each_product_can_build_without_a_passkey_profile(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for product_id in macos_module.BROWSER_PASSKEY_PRODUCTS:
                with self.subTest(product=product_id, build_type="debug"):
                    MacOSSignModule().preflight(
                        self._context(root, product_id=product_id, build_type="debug")
                    )

                with self.subTest(product=product_id, build_type="release"):
                    MacOSSignModule().preflight(
                        self._context(root, product_id=product_id)
                    )

    def _neo_release(self, root: Path) -> Context:
        self.enterContext(mock.patch.dict(os.environ, {}, clear=True))
        ctx = self._context(root, product_id="browserclaw")
        ctx.root_dir = get_browser_root()
        ctx.get_entitlements_dir = lambda: ctx.root_dir / "entitlements"
        ctx.env = EnvConfig()
        return ctx

    def test_neo_requires_profile_before_build_and_at_signing_when_enabled(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ctx = self._neo_release(root)
            secret = "PROD_MACOS_BROWSERCLAW_PASSKEY_PROFILE_B64"
            for enabled in ("true", "1"):
                os.environ["PROD_MACOS_BROWSERCLAW_PASSKEY_REQUIRED"] = enabled
                with self.subTest(enabled=enabled, phase="preflight"):
                    with self.assertRaisesRegex(macos_module.ValidationError, secret):
                        MacOSSignModule().preflight(ctx)
                with self.subTest(enabled=enabled, phase="sign"):
                    with self.assertRaisesRegex(RuntimeError, secret):
                        macos_module.validate_browser_passkey_signing_inputs(
                            root / "Neo.app", ctx, PASSKEY_TEAM_ID
                        )

    def test_neo_rejects_invalid_policy_only_for_neo_releases(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            neo = self._neo_release(root)
            os.environ["PROD_MACOS_BROWSERCLAW_PASSKEY_REQUIRED"] = "yes"
            for product, build in (("browseros", "release"), ("browserclaw", "debug")):
                ctx = self._context(root, product_id=product, build_type=build)
                ctx.env = EnvConfig()
                MacOSSignModule().preflight(ctx)
            with self.assertRaisesRegex(
                macos_module.ValidationError, "PASSKEY_REQUIRED"
            ):
                MacOSSignModule().preflight(neo)

    def test_neo_optional_fallback_warns_once_in_actions_and_uses_standard_claims(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ctx = self._neo_release(root)
            summary = root / "summary.md"
            app = root / "Neo.app"
            os.environ["GITHUB_ACTIONS"] = "true"
            os.environ["GITHUB_STEP_SUMMARY"] = str(summary)
            for value in ("", "false", "0"):
                os.environ["PROD_MACOS_BROWSERCLAW_PASSKEY_REQUIRED"] = value
                summary.write_text("Existing summary\n")
                with self.subTest(value=value), redirect_stdout(StringIO()) as output:
                    MacOSSignModule().preflight(ctx)
                    inputs = macos_module.validate_browser_passkey_signing_inputs(
                        app, ctx, PASSKEY_TEAM_ID
                    )
                    with macos_module.resolved_app_entitlements(
                        app, root, ctx, inputs
                    ) as path:
                        assert path is not None
                        claims = plistlib.loads(path.read_bytes())
                    self.assertNotIn(macos_module.BROWSER_PASSKEY_ENTITLEMENT, claims)
                    self.assertNotIn("keychain-access-groups", claims)
                    existing, warning = summary.read_text().splitlines()
                    self.assertEqual(existing, "Existing summary")
                    self.assertIn(
                        "BrowserOS neo without macOS platform passkeys", warning
                    )
                    self.assertIn("PROD_MACOS_BROWSERCLAW_PASSKEY_PROFILE_B64", warning)
                    self.assertIn(
                        "::warning::" + warning.removeprefix("- "), output.getvalue()
                    )
                    self.assertEqual(output.getvalue().count("::warning::"), 1)

    def test_configured_missing_profile_is_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for product_id, config in macos_module.BROWSER_PASSKEY_PRODUCTS.items():
                with self.subTest(product=product_id):
                    ctx = self._context(root, product_id=product_id)
                    setattr(ctx.env, config.env_attr, str(root / "missing.profile"))
                    with self.assertRaisesRegex(
                        macos_module.ValidationError,
                        "profile not found",
                    ):
                        MacOSSignModule().preflight(ctx)

    def test_release_preflight_accepts_each_products_own_profile(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for product_id, bundle_id in PASSKEY_BUNDLE_IDS.items():
                with self.subTest(product=product_id):
                    ctx = self._context(root, product_id=product_id)
                    config = macos_module.BROWSER_PASSKEY_PRODUCTS[product_id]
                    profile_path = root / f"{product_id}.provisionprofile"
                    profile_path.write_bytes(b"profile")
                    setattr(ctx.env, config.env_attr, str(profile_path))
                    ctx.env.macos_notarization_team_id = PASSKEY_TEAM_ID
                    branding = (
                        ctx.root_dir
                        / "products"
                        / product_id
                        / "branding"
                        / "chrome"
                        / "app"
                        / "theme"
                        / "chromium"
                        / "BRANDING.release"
                    )
                    branding.parent.mkdir(parents=True)
                    branding.write_text(f"MAC_TEAM_ID={PASSKEY_TEAM_ID}\n")

                    with mock.patch.object(
                        macos_module,
                        "decode_provisioning_profile",
                        return_value=_passkey_profile(bundle_id=bundle_id),
                    ):
                        MacOSSignModule().preflight(ctx)

    def _neo_with_profile(self, root: Path) -> Context:
        ctx = self._neo_release(root)
        profile = root / "neo.provisionprofile"
        profile.write_bytes(
            plistlib.dumps(
                _passkey_profile(bundle_id=PASSKEY_BUNDLE_IDS["browserclaw"])
            )
        )
        profile.chmod(0o600)
        os.environ["PROD_MACOS_BROWSERCLAW_PASSKEY_PROFILE_PATH"] = str(profile)
        os.environ["PROD_MACOS_NOTARIZATION_TEAM_ID"] = PASSKEY_TEAM_ID
        return ctx

    @unittest.skipUnless(os.name == "posix", "Uses a disposable security command")
    def test_preflight_keeps_profile_and_decoder_output_private(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ctx = self._neo_with_profile(root)
            profile = root / "neo.provisionprofile"
            security = root / "security"
            security.write_text(
                "#!/bin/sh\n"
                '[ "$1 $2 $3" = "cms -D -i" ] || exit 2\n'
                'echo "::warning::SENTINEL-diagnostic" >&2\n'
                '/bin/cat "$4"\n'
                'exit "$STATUS"\n'
            )
            security.chmod(0o700)
            summary = root / "summary.md"
            summary.touch()
            os.environ.update(
                PATH=tmp, GITHUB_ACTIONS="true", GITHUB_STEP_SUMMARY=str(summary)
            )
            data = plistlib.loads(profile.read_bytes())
            data["Name"] = "SENTINEL-profile"
            xml = plistlib.dumps(data)
            invalid_number = (
                b'<?xml version="1.0"?><plist><integer>SENTINEL-value</integer></plist>'
            )
            wrong_app = _passkey_profile(bundle_id="SENTINEL-app")
            data["Entitlements"]["com.apple.developer.team-identifier"] = "SENTINEL-team"
            for case, body, status in (
                ("success", xml, 0),
                ("failure", xml, 1),
                ("invalid integer", invalid_number, 0),
                ("broken XML", xml.replace(b"</dict>", b"</SENTINEL-tag>"), 0),
                ("invalid bytes", b"SENTINEL-\xff", 0),
                ("wrong app", plistlib.dumps(wrong_app), 0),
                ("wrong team", plistlib.dumps(data), 0),
            ):
                profile.write_bytes(body)
                os.environ["STATUS"] = str(status)
                with (
                    self.subTest(case=case),
                    redirect_stdout(StringIO()) as out,
                    redirect_stderr(StringIO()) as err,
                    mock.patch.object(logger, "_log_file", StringIO()) as log,
                ):
                    if case == "success":
                        MacOSSignModule().preflight(ctx)
                    else:
                        with self.assertRaises(macos_module.ValidationError) as raised:
                            MacOSSignModule().preflight(ctx)
                        error = "".join(traceback.format_exception(raised.exception))
                        self.assertNotIn("SENTINEL-", error)
                    self.assertNotIn("SENTINEL-", out.getvalue() + err.getvalue())
                    self.assertNotIn("SENTINEL-", log.getvalue())
                    self.assertNotIn("SENTINEL-", summary.read_text())

    def test_neo_preflight_requires_current_distribution_profile_for_ci_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            ctx = self._neo_with_profile(Path(tmp))
            os.environ["MACOS_CERTIFICATE_NAME"] = (
                hashlib.sha1(b"current").hexdigest().upper()
            )
            profile = _passkey_profile(bundle_id=PASSKEY_BUNDLE_IDS["browserclaw"])
            with mock.patch.object(
                macos_module, "decode_provisioning_profile", return_value=profile
            ) as decode:
                MacOSSignModule().preflight(ctx)
                for field, invalid in (
                    ("ProvisionsAllDevices", None),
                    ("ProvisionsAllDevices", False),
                    ("ProvisionsAllDevices", "true"),
                    ("ExpirationDate", datetime(2001, 1, 1)),
                    ("ExpirationDate", "2099-01-01"),
                    ("DeveloperCertificates", []),
                    ("DeveloperCertificates", [b"previous"]),
                    ("DeveloperCertificates", ["invalid"]),
                ):
                    with self.subTest(field=field, value=invalid):
                        decode.return_value = {**profile, field: invalid}
                        if invalid is None:
                            del decode.return_value[field]
                        with self.assertRaises(macos_module.ValidationError):
                            MacOSSignModule().preflight(ctx)

    def test_neo_embeds_readable_profile_and_checks_actual_signing_leaf(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ctx = self._neo_with_profile(root)
            os.environ["PROD_MACOS_BROWSERCLAW_PASSKEY_REQUIRED"] = "true"
            os.environ["MACOS_CERTIFICATE_NAME"] = "Developer ID Application"
            bundle = PASSKEY_BUNDLE_IDS["browserclaw"]
            app = root / "Neo.app"
            framework = ctx.product.mac_framework_name("release")
            _write_file(
                app
                / "Contents"
                / "Frameworks"
                / framework
                / framework.removesuffix(".framework"),
                f"{PASSKEY_TEAM_ID}.{bundle}.webauthn",
            )
            _write_passkey_template(
                ctx.chromium_src / "chrome/app/app-entitlements-browseros.plist"
            )
            leaf = b"current"

            def run(cmd, **kwargs):
                if cmd[:2] == ["security", "cms"]:
                    return _completed(cmd, stdout=Path(cmd[-1]).read_text())
                if "--entitlements" in cmd:
                    return _completed(cmd, stdout=claims)
                for arg in cmd:
                    if arg.startswith("--extract-certificates=") and leaf:
                        Path(arg.split("=", 1)[1] + "0").write_bytes(leaf)
                return _completed(cmd, stdout=f"TeamIdentifier={PASSKEY_TEAM_ID}")

            with mock.patch.object(subprocess, "run", run):
                inputs = macos_module.validate_browser_passkey_signing_inputs(
                    app, ctx, PASSKEY_TEAM_ID
                )
                assert inputs is not None
                with macos_module.resolved_app_entitlements(
                    app, root, ctx, inputs
                ) as path:
                    assert path is not None
                    claims = path.read_text()
                embedded = app / "Contents/embedded.provisionprofile"
                self.assertEqual(
                    embedded.read_bytes(), inputs.profile_path.read_bytes()
                )
                if os.name == "posix":
                    with self.subTest(check="profile permissions"):
                        self.assertEqual(
                            inputs.profile_path.stat().st_mode & 0o777, 0o600
                        )
                        self.assertEqual(embedded.stat().st_mode & 0o777, 0o644)
                macos_module.verify_browser_passkey_signature(app, ctx, PASSKEY_TEAM_ID)
                for leaf in (b"wrong", b""):
                    with self.subTest(leaf=leaf), self.assertRaises(RuntimeError):
                        macos_module.verify_browser_passkey_signature(
                            app, ctx, PASSKEY_TEAM_ID
                        )
                leaf = b"current"
                embedded.write_bytes(plistlib.dumps(_passkey_profile()))
                with self.assertRaisesRegex(RuntimeError, "application identifier"):
                    macos_module.verify_browser_passkey_signature(
                        app, ctx, PASSKEY_TEAM_ID
                    )

    def test_missing_profile_uses_standard_entitlements_and_removes_stale_copy(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ctx = self._context(root)
            ctx.get_entitlements_dir = lambda: root / "entitlements"
            app_path = root / "BrowserOS.app"
            stale_profile = app_path / "Contents" / "embedded.provisionprofile"
            stale_profile.parent.mkdir(parents=True)
            stale_profile.write_bytes(b"stale profile")
            generic_entitlements = (
                ctx.chromium_src / "chrome" / "app" / "app-entitlements.plist"
            )
            generic_entitlements.parent.mkdir(parents=True)
            generic_entitlements.write_text("standard entitlements")

            with macos_module.resolved_app_entitlements(
                app_path, root, ctx, None
            ) as resolved:
                self.assertEqual(resolved, generic_entitlements)
                self.assertFalse(stale_profile.exists())

    def test_resolved_entitlements_embed_profile_and_resolve_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            app_path = root / "BrowserOS.app"
            (app_path / "Contents").mkdir(parents=True)
            profile_path = root / "BrowserOS.provisionprofile"
            profile_path.write_bytes(b"profile payload")
            template_path = root / "app-entitlements-browseros.plist"
            _write_passkey_template(template_path)
            inputs = macos_module.BrowserPasskeySigningInputs(
                team_id=PASSKEY_TEAM_ID,
                bundle_id=PASSKEY_BUNDLE_ID,
                profile_path=profile_path,
                entitlements_template=template_path,
            )

            with macos_module.resolved_app_entitlements(
                app_path, root, None, inputs
            ) as rendered_path:
                self.assertIsNotNone(rendered_path)
                assert rendered_path is not None
                rendered = plistlib.loads(rendered_path.read_bytes())
                macos_module.validate_browser_passkey_entitlements(
                    rendered,
                    PASSKEY_TEAM_ID,
                    PASSKEY_BUNDLE_ID,
                    "test entitlements",
                )
                temporary_path = rendered_path

            self.assertFalse(temporary_path.exists())
            self.assertEqual(
                (app_path / "Contents" / "embedded.provisionprofile").read_bytes(),
                b"profile payload",
            )

    def test_each_compiled_framework_must_contain_its_signing_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for product_id, bundle_id in PASSKEY_BUNDLE_IDS.items():
                with self.subTest(product=product_id):
                    ctx = self._context(root, product_id=product_id)
                    app_path = root / f"{product_id}.app"
                    framework_name = ctx.product.mac_framework_name(ctx.build_type)
                    framework = (
                        app_path
                        / "Contents"
                        / "Frameworks"
                        / framework_name
                        / "Versions"
                        / "Current"
                        / framework_name.removesuffix(".framework")
                    )
                    framework.parent.mkdir(parents=True)
                    framework.write_bytes(
                        f"{PASSKEY_TEAM_ID}.{bundle_id}.webauthn".encode()
                    )

                    macos_module.verify_compiled_browser_passkey_identity(
                        app_path, ctx, PASSKEY_TEAM_ID
                    )
                    with self.assertRaisesRegex(RuntimeError, "WRONGTEAM1"):
                        macos_module.verify_compiled_browser_passkey_identity(
                            app_path, ctx, "WRONGTEAM1"
                        )

    def test_product_profile_path_selection_does_not_cross_app_ids(self):
        env = _env(
            macos_browseros_passkey_profile_path="/profiles/browseros.provisionprofile",
            macos_browserclaw_passkey_profile_path="/profiles/browserclaw.provisionprofile",
            macos_browserclaw_passkey_required=True,
        )
        self.assertEqual(
            macos_module.get_browser_passkey_profile_path(env, "browseros"),
            Path("/profiles/browseros.provisionprofile"),
        )
        self.assertEqual(
            macos_module.get_browser_passkey_profile_path(env, "browserclaw"),
            Path("/profiles/browserclaw.provisionprofile"),
        )

    def test_post_sign_verification_checks_team_claims_and_embedded_profile(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ctx = self._context(root)
            app_path = root / "BrowserOS.app"
            profile_path = app_path / "Contents" / "embedded.provisionprofile"
            profile_path.parent.mkdir(parents=True)
            profile_path.write_bytes(b"profile")
            ctx.env.macos_browseros_passkey_profile_path = str(profile_path)
            claims = dict(_passkey_profile()["Entitlements"])
            claims["keychain-access-groups"] = list(
                macos_module.browser_passkey_groups(PASSKEY_TEAM_ID, PASSKEY_BUNDLE_ID)
            )
            signed_team = PASSKEY_TEAM_ID

            def run(cmd, **kwargs):
                if "--verbose=4" in cmd:
                    return _completed(cmd, stdout=f"TeamIdentifier={signed_team}")
                if "--entitlements" in cmd:
                    return _completed(
                        cmd, stdout=plistlib.dumps(claims).decode("utf-8")
                    )
                self.fail(f"unexpected command: {cmd}")

            with (
                mock.patch.object(subprocess, "run", run),
                mock.patch.object(
                    macos_module,
                    "decode_provisioning_profile",
                    return_value=_passkey_profile(),
                ),
            ):
                macos_module.verify_browser_passkey_signature(
                    app_path, ctx, PASSKEY_TEAM_ID
                )
                signed_team = "SENTINEL-signed-team"
                with self.assertRaises(RuntimeError) as raised:
                    macos_module.verify_browser_passkey_signature(
                        app_path, ctx, PASSKEY_TEAM_ID
                    )
                self.assertNotIn(signed_team, str(raised.exception))


class VerifySignatureComponentTest(unittest.TestCase):
    """The app-level --deep verify seals Resources executables as plain files
    without validating their own signatures; verify_signature must check each
    file-type component directly so a bad slice fails locally, not at Apple."""

    def _build_app(self, tmp):
        app_path = Path(tmp) / "BrowserOS.app"
        rg = (
            app_path
            / "Contents"
            / "Resources"
            / "BrowserOSServer"
            / "default"
            / "resources"
            / "bin"
            / "third_party"
            / "rg"
        )
        _write_exec(rg)
        return app_path, rg

    def test_fails_when_component_signature_invalid(self):
        with tempfile.TemporaryDirectory() as tmp:
            app_path, rg = self._build_app(tmp)
            calls = []

            def run(cmd, cwd=None, check=True):
                calls.append(cmd)
                returncode = 1 if cmd[-1] == str(rg) else 0
                return _completed(cmd, returncode=returncode)

            with mock.patch.object(macos_module, "run_command", run):
                self.assertFalse(verify_signature(app_path))

            self.assertTrue(
                any(c[0] == "codesign" and c[-1] == str(rg) for c in calls)
            )

    def test_passes_and_verifies_each_component(self):
        with tempfile.TemporaryDirectory() as tmp:
            app_path, rg = self._build_app(tmp)
            calls = []

            with mock.patch.object(
                macos_module, "run_command", _fake_run_command(calls)
            ):
                self.assertTrue(verify_signature(app_path))

            self.assertTrue(
                any(
                    c[0] == "codesign" and "--verify" in c and c[-1] == str(rg)
                    for c in calls
                )
            )

    def test_rejects_unlisted_link_outside_app(self):
        with tempfile.TemporaryDirectory() as tmp:
            app_path, rg = self._build_app(tmp)
            outside = Path(tmp) / "other"
            outside.write_bytes(b"\xcf\xfa\xed\xfe")
            (rg.parent / "additional_helper").symlink_to(outside)
            with mock.patch.object(macos_module, "run_command", _fake_run_command([])):
                with self.assertRaises(RuntimeError):
                    verify_signature(app_path)


class HelperEntitlementsSigningTest(unittest.TestCase):
    HELPER_ENTITLEMENTS = {
        "BrowserOS Dev Helper.app": "helper-entitlements.plist",
        "BrowserOS Dev Helper (Renderer).app": "helper-renderer-entitlements.plist",
        "BrowserOS Dev Helper (GPU).app": "helper-gpu-entitlements.plist",
        "BrowserOS Dev Helper (Plugin).app": "helper-plugin-entitlements.plist",
        "BrowserOS Dev Helper (Alerts).app": None,
    }

    def test_each_helper_is_signed_with_its_entitlements(self):
        with tempfile.TemporaryDirectory() as tmp:
            ctx = Context(
                patch_root=TEST_PATCH_ROOT,
                chromium_src=Path(tmp) / "src",
                architecture="arm64",
                build_type="debug",
            )
            app_path = Path(tmp) / "out" / "BrowserOS Dev.app"
            helpers_dir = (
                app_path
                / "Contents"
                / "Frameworks"
                / ctx.product.mac_framework_name(ctx.build_type)
                / "Helpers"
            )
            for helper_name in self.HELPER_ENTITLEMENTS:
                (helpers_dir / helper_name).mkdir(parents=True)
            _write_exec(app_path / "Contents" / "MacOS" / "BrowserOS Dev")
            calls = []

            with mock.patch.object(
                macos_module, "run_command", _fake_run_command(calls)
            ):
                self.assertTrue(
                    macos_module.sign_all_components(
                        app_path, "Developer ID Application", ctx.root_dir, ctx
                    )
                )

            signed = {
                Path(cmd[-1]).name: cmd
                for cmd in calls
                if cmd[0] == "codesign" and "--sign" in cmd
            }
            for helper_name, entitlements_name in self.HELPER_ENTITLEMENTS.items():
                with self.subTest(helper=helper_name):
                    cmd = signed[helper_name]
                    if entitlements_name is None:
                        self.assertNotIn("--entitlements", cmd)
                    else:
                        entitlements = Path(cmd[cmd.index("--entitlements") + 1])
                        self.assertEqual(
                            entitlements,
                            ctx.get_entitlements_dir() / entitlements_name,
                        )

    def test_base_helper_entitlements_only_disable_library_validation(self):
        entitlements_path = (
            Path(__file__).resolve().parents[5]
            / "browser"
            / "entitlements"
            / "helper-entitlements.plist"
        )

        with entitlements_path.open("rb") as handle:
            entitlements = plistlib.load(handle)

        self.assertEqual(
            entitlements,
            {"com.apple.security.cs.disable-library-validation": True},
        )


if __name__ == "__main__":
    unittest.main()
