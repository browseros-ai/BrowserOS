#!/usr/bin/env python3
"""Tests for Windows signing path discovery."""

import unittest
from tempfile import TemporaryDirectory
from pathlib import Path
from types import SimpleNamespace
from typing import cast
from unittest import mock

from bos_build.core.context import Context
from bos_build.core.products import get_product_descriptor
from bos_build.lib.env import EnvConfig
from . import windows as windows_module
from .windows import (
    WindowsSignModule,
    check_signing_environment,
    get_browseros_server_binary_paths,
    get_existing_browseros_server_binary_paths,
    get_missing_required_browseros_server_binary_paths,
    get_packaged_browser_binary_paths,
    sign_with_codesigntool,
)

RELEASE_MANIFEST = """\
[GENERAL]
#
# Chrome Application dir entries, sorted alphabetically.
#
chrome.exe: %(ChromeDir)s\\
chrome_proxy.exe: %(ChromeDir)s\\
*.*.*.*.manifest: %(VersionDir)s\\
chrome.dll: %(VersionDir)s\\
chrome_elf.dll: %(VersionDir)s\\
chrome_child.dll: %(VersionDir)s\\
resources.pak: %(VersionDir)s\\
WinSparkle.dll: %(VersionDir)s\\
BrowserOSServer\\default\\resources\\bin\\*.*: %(VersionDir)s\\BrowserOSServer\\default\\resources\\bin\\

[FFMPEG]
ffmpeg.dll: %(VersionDir)s\\

[GOOGLE_CHROME]
elevation_service.exe: %(VersionDir)s\\
WidevineCdm\\_platform_specific\\win_x64\\widevinecdm.dll: %(VersionDir)s\\WidevineCdm\\_platform_specific\\win_x64\\
"""


class WindowsSignPathsTest(unittest.TestCase):
    def test_browseros_and_claw_server_binaries_are_expected_for_signing(self):
        build_output_dir = Path("/tmp/out/Default")

        self.assertEqual(
            get_browseros_server_binary_paths(build_output_dir),
            [
                build_output_dir
                / "BrowserOSServer"
                / "default"
                / "resources"
                / "bin"
                / "browseros_server.exe",
                build_output_dir
                / "BrowserClawServer"
                / "default"
                / "resources"
                / "bin"
                / "browseros-claw-server.exe",
            ],
        )

    def test_missing_optional_claw_binary_is_not_required_before_packaging(self):
        with TemporaryDirectory() as tmp:
            build_output_dir = Path(tmp)
            self._write_binary(
                build_output_dir
                / "BrowserOSServer"
                / "default"
                / "resources"
                / "bin"
                / "browseros_server.exe"
            )

            self.assertEqual(
                get_existing_browseros_server_binary_paths(build_output_dir),
                [
                    build_output_dir
                    / "BrowserOSServer"
                    / "default"
                    / "resources"
                    / "bin"
                    / "browseros_server.exe"
                ],
            )
            self.assertEqual(
                get_missing_required_browseros_server_binary_paths(build_output_dir),
                [],
            )

    def test_missing_claw_binary_is_required_once_root_is_packaged(self):
        with TemporaryDirectory() as tmp:
            build_output_dir = Path(tmp)
            self._write_binary(
                build_output_dir
                / "BrowserOSServer"
                / "default"
                / "resources"
                / "bin"
                / "browseros_server.exe"
            )
            (
                build_output_dir / "BrowserClawServer" / "default" / "resources" / "bin"
            ).mkdir(parents=True)

            self.assertEqual(
                get_missing_required_browseros_server_binary_paths(build_output_dir),
                [
                    build_output_dir
                    / "BrowserClawServer"
                    / "default"
                    / "resources"
                    / "bin"
                    / "browseros-claw-server.exe"
                ],
            )

    def test_sign_executables_fails_when_required_server_binary_missing(self):
        with TemporaryDirectory() as tmp:
            build_output_dir = Path(tmp)
            self._write_binary(build_output_dir / "chrome.exe")

            with self.assertRaisesRegex(RuntimeError, "browseros_server.exe"):
                WindowsSignModule()._sign_executables(
                    build_output_dir, self._ctx("browseros")
                )

    def test_missing_chrome_is_fatal_for_each_product(self):
        for product_id in ("browseros", "browserclaw"):
            with self.subTest(product=product_id), TemporaryDirectory() as tmp:
                build_output_dir = Path(tmp)
                for binary in get_browseros_server_binary_paths(
                    build_output_dir, product_id
                ):
                    self._write_binary(binary)

                with mock.patch(
                    "bos_build.steps.sign.windows.sign_with_codesigntool"
                ) as sign:
                    with self.assertRaisesRegex(
                        RuntimeError, "Missing primary browser executable:.*chrome.exe"
                    ):
                        WindowsSignModule()._sign_executables(
                            build_output_dir, self._ctx(product_id)
                        )

                sign.assert_not_called()

    def test_browserclaw_requires_claw_binary(self):
        with TemporaryDirectory() as tmp:
            build_output_dir = Path(tmp)
            self._write_binary(build_output_dir / "chrome.exe")

            with self.assertRaisesRegex(RuntimeError, "browseros-claw-server.exe"):
                WindowsSignModule()._sign_executables(
                    build_output_dir, self._ctx("browserclaw")
                )

    def test_packaged_browser_binaries_follow_the_release_manifest(self):
        with TemporaryDirectory() as tmp:
            build_output_dir = Path(tmp) / "out"
            manifest = self._write_manifest(Path(tmp))
            for name in (
                "chrome.exe",
                "chrome_proxy.exe",
                "chrome.dll",
                "chrome_elf.dll",
                "WinSparkle.dll",
                "ffmpeg.dll",
                "setup.exe",
                "resources.pak",
                "1.2.3.4.manifest",
                "elevation_service.exe",
                "unit_tests.exe",
                "BrowserOSServer/default/resources/bin/browseros_server.exe",
                "BrowserOSServer/default/resources/bin/config.json",
                "WidevineCdm/_platform_specific/win_x64/widevinecdm.dll",
            ):
                self._write_binary(build_output_dir / name)

            paths = get_packaged_browser_binary_paths(build_output_dir, manifest)

            self.assertEqual(
                [path.relative_to(build_output_dir).as_posix() for path in paths],
                [
                    "chrome.exe",
                    "chrome_proxy.exe",
                    "chrome.dll",
                    "chrome_elf.dll",
                    "WinSparkle.dll",
                    "BrowserOSServer/default/resources/bin/browseros_server.exe",
                    "ffmpeg.dll",
                    "setup.exe",
                ],
            )

    def test_missing_release_manifest_is_fatal(self):
        with TemporaryDirectory() as tmp:
            with self.assertRaisesRegex(RuntimeError, "release manifest not found"):
                get_packaged_browser_binary_paths(Path(tmp), Path(tmp) / "missing")

    def test_sign_executables_signs_packaged_dlls_and_keeps_vendor_signatures(self):
        with TemporaryDirectory() as tmp:
            chromium_src = Path(tmp) / "src"
            build_output_dir = chromium_src / "out" / "Default"
            self._write_manifest(chromium_src)
            for name in (
                "chrome.exe",
                "chrome.dll",
                "chrome_elf.dll",
                "WinSparkle.dll",
                "setup.exe",
            ):
                self._write_binary(build_output_dir / name)
            for binary in get_browseros_server_binary_paths(
                build_output_dir, "browseros"
            ):
                self._write_binary(binary)

            def already_signed(binary: Path) -> bool:
                return binary.name == "WinSparkle.dll"

            with (
                mock.patch.object(
                    windows_module, "has_valid_signature", side_effect=already_signed
                ),
                mock.patch.object(
                    windows_module, "sign_with_codesigntool", return_value=True
                ) as sign,
            ):
                WindowsSignModule()._sign_executables(
                    build_output_dir, self._ctx("browseros", chromium_src)
                )

            signed = [path.name for path in sign.call_args.args[0]]
            self.assertEqual(signed[0], "chrome.exe")
            self.assertIn("chrome.dll", signed)
            self.assertIn("chrome_elf.dll", signed)
            self.assertIn("setup.exe", signed)
            self.assertNotIn("WinSparkle.dll", signed)
            self.assertEqual(len(signed), len(set(signed)))

    def test_missing_setup_exe_is_fatal(self):
        with TemporaryDirectory() as tmp:
            chromium_src = Path(tmp) / "src"
            build_output_dir = chromium_src / "out" / "Default"
            self._write_manifest(chromium_src)
            self._write_binary(build_output_dir / "chrome.exe")
            for binary in get_browseros_server_binary_paths(
                build_output_dir, "browseros"
            ):
                self._write_binary(binary)

            with mock.patch.object(windows_module, "sign_with_codesigntool") as sign:
                with self.assertRaisesRegex(
                    RuntimeError, "Missing installer setup executable:.*setup.exe"
                ):
                    WindowsSignModule()._sign_executables(
                        build_output_dir, self._ctx("browseros", chromium_src)
                    )

            sign.assert_not_called()

    def test_execute_builds_setup_before_signing_and_packs_it_after(self):
        with TemporaryDirectory() as tmp:
            chromium_src = Path(tmp) / "src"
            build_output_dir = chromium_src / "out" / "Default"
            self._write_manifest(chromium_src)
            self._write_binary(build_output_dir / "chrome.exe")
            for binary in get_browseros_server_binary_paths(
                build_output_dir, "browseros"
            ):
                self._write_binary(binary)
            self.assertFalse((build_output_dir / "setup.exe").exists())

            events: list[tuple[str, str | list[str]]] = []

            def build_target(_ctx, target: str) -> bool:
                events.append(("build", target))
                if target == windows_module.SETUP_TARGET:
                    self._write_binary(build_output_dir / "setup.exe")
                elif target == "mini_installer":
                    self._write_binary(build_output_dir / "mini_installer.exe")
                return True

            def sign(binaries, _env=None) -> bool:
                events.append(("sign", [path.name for path in binaries]))
                return True

            ctx = self._ctx("browseros", chromium_src)
            ctx.out_dir = "out/Default"
            ctx.artifact_registry = mock.Mock()

            with (
                mock.patch(
                    "bos_build.steps.compile.build_target", side_effect=build_target
                ),
                mock.patch.object(
                    windows_module, "has_valid_signature", return_value=False
                ),
                mock.patch.object(
                    windows_module, "sign_with_codesigntool", side_effect=sign
                ),
            ):
                WindowsSignModule().execute(ctx)

            self.assertEqual(events[0], ("build", windows_module.SETUP_TARGET))
            self.assertEqual(events[1][0], "sign")
            self.assertIn("setup.exe", events[1][1])
            self.assertEqual(events[2], ("build", "mini_installer"))
            self.assertEqual(events[3], ("sign", ["mini_installer.exe"]))
            ctx.artifact_registry.add.assert_called_once_with(
                "signed_installer", build_output_dir / "mini_installer.exe"
            )

    def _write_manifest(self, chromium_src: Path) -> Path:
        manifest = chromium_src / "chrome/installer/mini_installer/chrome.release"
        manifest.parent.mkdir(parents=True, exist_ok=True)
        manifest.write_text(RELEASE_MANIFEST, encoding="utf-8")
        return manifest

    def _write_binary(self, path: Path) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"binary")

    def _ctx(self, product: str, chromium_src: Path = Path()):
        return cast(
            Context,
            SimpleNamespace(
                product=get_product_descriptor(product),
                env=mock.Mock(),
                chromium_src=chromium_src,
            ),
        )


class SignWithCodeSignToolInvocationTest(unittest.TestCase):
    def test_java_invocation_preserves_raw_password_argv_and_redacts_logs(self):
        password = 'pa^$*%!" ss'
        totp_secret = "totpsecret"
        credential_id = "credentialid123"

        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            tool_dir, java, jar = self._write_codesigntool_layout(root)

            binary_dir = root / "bin dir"
            binary_dir.mkdir()
            binary = binary_dir / "browser.exe"
            binary.write_bytes(b"binary")

            env = SimpleNamespace(
                code_sign_tool_exe=None,
                code_sign_tool_path=str(tool_dir),
                esigner_username="signer@example.com",
                esigner_password=password,
                esigner_totp_secret=totp_secret,
                esigner_credential_id=credential_id,
            )
            sign_result = SimpleNamespace(
                stdout=f"signed with {password} and {totp_secret}\n",
                stderr=f"using {credential_id}\n",
                returncode=0,
            )
            verify_result = SimpleNamespace(stdout="Valid\n", stderr="", returncode=0)
            info_logs: list[str] = []
            error_logs: list[str] = []

            with (
                mock.patch.object(
                    windows_module.subprocess,
                    "run",
                    side_effect=[sign_result, verify_result],
                ) as run,
                mock.patch.object(
                    windows_module, "log_info", side_effect=info_logs.append
                ),
                mock.patch.object(
                    windows_module, "log_success", side_effect=info_logs.append
                ),
                mock.patch.object(
                    windows_module, "log_error", side_effect=error_logs.append
                ),
            ):
                self.assertTrue(sign_with_codesigntool([binary], cast(EnvConfig, env)))

            sign_call = run.call_args_list[0]
            sign_cmd = sign_call.args[0]
            self.assertIsInstance(sign_cmd, list)
            self.assertEqual(sign_cmd[:4], [str(java), "-jar", str(jar), "sign"])
            self.assertEqual(sign_call.kwargs["shell"], False)
            self.assertEqual(sign_call.kwargs["cwd"], str(tool_dir))
            self.assertEqual(
                sign_call.kwargs["env"]["CODE_SIGN_TOOL_PATH"], str(tool_dir)
            )

            password_index = sign_cmd.index("-password") + 1
            self.assertEqual(sign_cmd[password_index], password)
            self.assertNotIn(f'"{password}"', sign_cmd)

            running_logs = [line for line in info_logs if line.startswith("Running:")]
            self.assertEqual(len(running_logs), 1)
            self.assertIn("-password ***", running_logs[0])
            self.assertIn("-totp_secret ***", running_logs[0])
            self.assertIn("-credential_id ***", running_logs[0])

            all_logs = "\n".join(info_logs + error_logs)
            self.assertNotIn(password, all_logs)
            self.assertNotIn(totp_secret, all_logs)
            self.assertNotIn(credential_id, all_logs)

    def test_missing_jar_falls_back_to_legacy_shell_string(self):
        password = "passWord123"

        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            tool_dir = root / "tool dir"
            tool_dir.mkdir()
            codesigntool = tool_dir / "CodeSignTool.bat"
            codesigntool.write_text("@echo off\n")
            binary = root / "browser.exe"
            binary.write_bytes(b"binary")

            env = SimpleNamespace(
                code_sign_tool_exe=None,
                code_sign_tool_path=str(tool_dir),
                esigner_username="signer@example.com",
                esigner_password=password,
                esigner_totp_secret="totp",
                esigner_credential_id=None,
            )
            sign_result = SimpleNamespace(stdout="", stderr="", returncode=0)
            verify_result = SimpleNamespace(stdout="Valid\n", stderr="", returncode=0)

            with (
                mock.patch.object(
                    windows_module.subprocess,
                    "run",
                    side_effect=[sign_result, verify_result],
                ) as run,
                mock.patch.object(windows_module, "log_info"),
                mock.patch.object(windows_module, "log_success"),
                mock.patch.object(windows_module, "log_error"),
                mock.patch.object(windows_module, "log_warning") as log_warning,
            ):
                self.assertTrue(sign_with_codesigntool([binary], cast(EnvConfig, env)))

            sign_call = run.call_args_list[0]
            sign_cmd = sign_call.args[0]
            self.assertIsInstance(sign_cmd, str)
            self.assertTrue(sign_cmd.startswith(str(codesigntool)))
            self.assertEqual(sign_call.kwargs["shell"], True)
            self.assertEqual(sign_call.kwargs["cwd"], str(tool_dir))
            self.assertIn(f'-password "{password}"', sign_cmd)
            self.assertTrue(
                any(
                    "falling back to CodeSignTool.bat via cmd.exe" in call.args[0]
                    for call in log_warning.call_args_list
                )
            )

    def test_nonzero_returncode_fails_signing_without_stdout_error(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            tool_dir, _, _ = self._write_codesigntool_layout(root)
            binary = root / "browser.exe"
            binary.write_bytes(b"binary")

            env = self._env(tool_dir)
            sign_result = SimpleNamespace(stdout="", stderr="", returncode=3)

            with (
                mock.patch.object(
                    windows_module.subprocess,
                    "run",
                    return_value=sign_result,
                ) as run,
                mock.patch.object(windows_module, "log_info"),
                mock.patch.object(windows_module, "log_success"),
                mock.patch.object(windows_module, "log_error") as log_error,
            ):
                self.assertFalse(sign_with_codesigntool([binary], cast(EnvConfig, env)))

            self.assertEqual(run.call_count, 1)
            self.assertTrue(
                any(
                    "Failed to sign browser.exe" in call.args[0]
                    for call in log_error.call_args_list
                )
            )

    def test_suspicious_env_values_warn_in_environment_check(self):
        env = SimpleNamespace(
            code_sign_tool_exe=None,
            code_sign_tool_path="C:/CodeSignTool",
            esigner_username=" signer@example.com",
            esigner_password="'password'",
            esigner_totp_secret='"totp"',
        )

        with mock.patch.object(windows_module, "log_warning") as log_warning:
            self.assertTrue(check_signing_environment(cast(EnvConfig, env)))

        messages = [call.args[0] for call in log_warning.call_args_list]
        self.assertIn("ESIGNER_USERNAME has leading or trailing whitespace", messages)
        self.assertIn(
            "ESIGNER_PASSWORD appears to include wrapping quote characters", messages
        )
        self.assertIn(
            "ESIGNER_TOTP_SECRET appears to include wrapping quote characters", messages
        )

    def test_suspicious_env_values_warn_in_validate(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            build_output_dir = root / "out" / "Default"
            build_output_dir.mkdir(parents=True)
            env = SimpleNamespace(
                code_sign_tool_path="C:/CodeSignTool",
                esigner_username="signer@example.com ",
                esigner_password='"password"',
                esigner_totp_secret=" totp",
            )
            ctx = SimpleNamespace(chromium_src=root, out_dir="out/Default", env=env)

            with (
                mock.patch.object(windows_module, "IS_WINDOWS", return_value=True),
                mock.patch.object(windows_module, "log_warning") as log_warning,
            ):
                WindowsSignModule().validate(cast(Context, ctx))

        messages = [call.args[0] for call in log_warning.call_args_list]
        self.assertIn("ESIGNER_USERNAME has leading or trailing whitespace", messages)
        self.assertIn(
            "ESIGNER_PASSWORD appears to include wrapping quote characters", messages
        )
        self.assertIn(
            "ESIGNER_TOTP_SECRET has leading or trailing whitespace", messages
        )

    def _write_codesigntool_layout(self, root: Path) -> tuple[Path, Path, Path]:
        tool_dir = root / "CodeSignTool-v1.3.2-windows"
        java = tool_dir / "jdk-11.0.2" / "bin" / "java.exe"
        jar = tool_dir / "jar" / "code_sign_tool-1.3.2.jar"
        conf = tool_dir / "conf" / "code_sign_tool.properties"
        java.parent.mkdir(parents=True)
        jar.parent.mkdir(parents=True)
        conf.parent.mkdir(parents=True)
        java.write_bytes(b"java")
        jar.write_bytes(b"jar")
        conf.write_text("CLIENT_ID=test\n")
        (tool_dir / "CodeSignTool.bat").write_text("@echo off\n")
        return tool_dir, java, jar

    def _env(self, tool_dir: Path):
        return SimpleNamespace(
            code_sign_tool_exe=None,
            code_sign_tool_path=str(tool_dir),
            esigner_username="signer@example.com",
            esigner_password="password",
            esigner_totp_secret="totp",
            esigner_credential_id=None,
        )


if __name__ == "__main__":
    unittest.main()
