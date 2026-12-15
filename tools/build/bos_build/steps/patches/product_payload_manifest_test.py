#!/usr/bin/env python3
"""Tests for product payload manifest patches."""

import re
import unittest

from ...lib.patch_metadata import read_patch_text
from ...lib.paths import default_patch_root, get_patches_dir
from ...lib.testing import check_patch


PATCHES = get_patches_dir(default_patch_root())
MANIFEST = "chrome/installer/mini_installer/chrome.release"
BUILD = "chrome/browser/browseros/bundled_extensions/BUILD.gn"


def setUpModule() -> None:
    if not default_patch_root().exists():
        raise unittest.SkipTest(
            "Private Chromium patches unavailable. Run 'browseros patches ensure'."
        )


def _patched_source(relative_path: str) -> str:
    """Reconstruct the changed source regions from a unified diff."""
    source_lines: list[str] = []
    in_hunk = False

    for line in read_patch_text(PATCHES / relative_path).splitlines():
        if line.startswith("@@"):
            in_hunk = True
            continue
        if not in_hunk:
            continue
        if line.startswith("diff --git "):
            in_hunk = False
            continue
        if line.startswith(("+", " ")):
            source_lines.append(line[1:])

    return "\n".join(source_lines)


def _source_literals(source: str) -> set[str]:
    return set(re.findall(r'"([^"\n]+\.(?:crx|json))"', source))


def _conditional_sources(source: str, condition: str) -> set[str]:
    match = re.search(
        rf"if \({re.escape(condition)}\) \{{\n(?P<body>.*?)\n\}}",
        source,
        re.DOTALL,
    )
    if match is None:
        raise AssertionError(f"{BUILD}: missing GN condition for {condition}")
    return _source_literals(match.group("body"))


class ProductPayloadManifestPatchTest(unittest.TestCase):
    def test_windows_manifest_carries_both_server_layouts(self) -> None:
        manifest = _patched_source(MANIFEST)
        browseros_block = "\n".join(
            (
                "BrowserOSServer\\default\\resources\\*.*: %(VersionDir)s\\BrowserOSServer\\default\\resources\\",
                "BrowserOSServer\\default\\resources\\bin\\*.*: %(VersionDir)s\\BrowserOSServer\\default\\resources\\bin\\",
                "BrowserOSServer\\default\\resources\\bin\\third_party\\*.*: %(VersionDir)s\\BrowserOSServer\\default\\resources\\bin\\third_party\\",
                "BrowserOSServer\\default\\resources\\db\\migrations\\*.*: %(VersionDir)s\\BrowserOSServer\\default\\resources\\db\\migrations\\",
                "BrowserOSServer\\default\\resources\\db\\migrations\\meta\\*.*: %(VersionDir)s\\BrowserOSServer\\default\\resources\\db\\migrations\\meta\\",
            )
        )
        browserclaw_block = "\n".join(
            (
                "BrowserClawServer\\default\\resources\\*.*: %(VersionDir)s\\BrowserClawServer\\default\\resources\\",
                "BrowserClawServer\\default\\resources\\bin\\*.*: %(VersionDir)s\\BrowserClawServer\\default\\resources\\bin\\",
                "BrowserClawServer\\default\\resources\\db\\migrations\\*.*: %(VersionDir)s\\BrowserClawServer\\default\\resources\\db\\migrations\\",
                "BrowserClawServer\\default\\resources\\db\\migrations\\meta\\*.*: %(VersionDir)s\\BrowserClawServer\\default\\resources\\db\\migrations\\meta\\",
            )
        )

        check_patch(MANIFEST, browseros_block in manifest, "missing BrowserOS layout")
        check_patch(
            MANIFEST, browserclaw_block in manifest, "missing BrowserClaw layout"
        )
        check_patch(
            MANIFEST,
            "BrowserClawServer\\default\\resources\\bin\\third_party" not in manifest,
            "unexpected BrowserClaw third-party payload",
        )

    def test_windows_manifest_carries_bundled_extensions(self) -> None:
        manifest = _patched_source(MANIFEST)

        check_patch(
            MANIFEST,
            "browseros_extensions\\*.*: %(VersionDir)s\\browseros_extensions\\"
            in manifest.splitlines(),
            "missing bundled extensions entry",
        )

    def test_gn_sources_follow_product_matrix(self) -> None:
        build = _patched_source(BUILD)
        assignment = re.search(
            r"_bundled_extensions_sources = \[(?P<body>.*?)\n\]",
            build,
            re.DOTALL,
        )
        if assignment is None:
            self.fail(f"{BUILD}: missing bundled extension sources assignment")

        manifest = "bundled_extensions.json"
        agent = "bflpfmnmnokmjhmgnolecpppdbdophmk.crx"
        bug_reporter = "adlpneommgkgeanpaekgoaolcpncohkf.crx"
        browserclaw = "pjimfkbpehlcllblajnpfamdfjhhlgkc.crx"
        base_sources = _source_literals(assignment.group("body"))
        browseros_sources = _conditional_sources(
            build,
            "browseros_allow_runtime_product_override || browseros_product_browseros",
        )
        browserclaw_sources = _conditional_sources(
            build,
            "browseros_allow_runtime_product_override || browseros_product_browserclaw",
        )

        check_patch(
            BUILD,
            'import("//chrome/browser/browseros/buildflags.gni")' in build,
            "missing product build flags import",
        )
        check_patch(
            BUILD, base_sources == {manifest, bug_reporter}, "incorrect shared payload"
        )
        check_patch(BUILD, browseros_sources == {agent}, "incorrect BrowserOS sources")
        check_patch(
            BUILD, browserclaw_sources == {browserclaw}, "incorrect BrowserClaw sources"
        )
        check_patch(
            BUILD,
            base_sources | browseros_sources == {manifest, agent, bug_reporter},
            "incorrect BrowserOS payload",
        )
        check_patch(
            BUILD,
            base_sources | browserclaw_sources == {manifest, browserclaw, bug_reporter},
            "incorrect BrowserClaw payload",
        )
        check_patch(
            BUILD,
            base_sources | browseros_sources | browserclaw_sources
            == {manifest, agent, browserclaw, bug_reporter},
            "incorrect runtime override payload",
        )


if __name__ == "__main__":
    unittest.main()
