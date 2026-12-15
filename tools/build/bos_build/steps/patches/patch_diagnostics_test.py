"""Exercise public unittest failure rendering with synthetic patches only."""

import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from . import product_payload_manifest_test as payload
from . import product_user_data_dir_test as identity


class PatchDiagnosticsTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        for module in (payload, identity):
            self.enterContext(mock.patch.object(module, "PATCHES", self.root))

    def _write(self, relative_path: str, contents: str) -> None:
        path = self.root / relative_path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(contents)

    def _check_failure(self, case: unittest.TestCase, path: str, stage: str) -> None:
        # Run the case directly so its module's real-checkout skip never
        # applies. Check the final traceback, including unittest's message.
        result = unittest.TestResult()
        case.run(result)
        self.assertEqual(len(result.failures), 1)
        message = result.failures[0][1]
        self.assertFalse("synthetic-marker" in message)
        self.assertTrue(path in message)
        self.assertTrue(stage in message)

    def test_missing_payload_does_not_print_reconstructed_source(self):
        path = "chrome/installer/mini_installer/chrome.release"
        self._write(path, "@@ -1 +1 @@\n+synthetic-marker\n")
        self._check_failure(
            payload.ProductPayloadManifestPatchTest(
                "test_windows_manifest_carries_bundled_extensions"
            ),
            path,
            "missing bundled extensions entry",
        )

    def test_identity_mismatch_does_not_print_the_diff(self):
        for path in (
            "chrome/BUILD.gn",
            "chrome/app/app-Info.plist",
            "chrome/browser/browseros/buildflags.gni",
        ):
            self._write(path, "+synthetic-marker\n")
        self._check_failure(
            identity.ProductUserDataDirPatchTest(
                "test_mac_profile_root_comes_from_browseros_product_gn_arg"
            ),
            "chrome/BUILD.gn",
            "missing product directory define",
        )

    def test_identity_fixture_failure_does_not_print_git_output(self):
        path = "chrome/install_static/chromium_install_modes.h"
        fixture = Path(__file__).with_name("fixtures") / "chromium_install_modes.h.txt"
        upstream = fixture.read_text(encoding="utf-8").encode("utf-8")
        blob = (
            subprocess.check_output(["git", "hash-object", "--stdin"], input=upstream)
            .decode("ascii")
            .strip()
        )
        self._write(
            path,
            "diff --git a/synthetic-marker b/synthetic-marker\n"
            f"index {blob}..{'a' * 40} 100644\n"
            "--- a/synthetic-marker\n+++ b/synthetic-marker\n"
            "@@ -1 +1 @@\n-old\n+new\n",
        )
        self._check_failure(
            identity.ProductUserDataDirPatchTest(
                "test_windows_profile_roots_are_product_specific"
            ),
            path,
            "git apply on the upstream fixture exited",
        )
