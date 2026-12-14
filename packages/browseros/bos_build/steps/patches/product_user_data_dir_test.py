#!/usr/bin/env python3
"""Tests for product user-data directory patches."""

import hashlib
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

from ...lib.patch_metadata import read_patch_text
from ...lib.paths import default_patch_root, get_patches_dir
from ...lib.testing import check_patch


PATCHES = get_patches_dir(default_patch_root())
INSTALL_MODES = "chrome/install_static/chromium_install_modes.h"


def setUpModule() -> None:
    if not default_patch_root().exists():
        raise unittest.SkipTest(
            "Private Chromium patches unavailable. Run 'browseros patches ensure'."
        )


def _patch(relative_path: str) -> str:
    return read_patch_text(PATCHES / relative_path)


def _patched_install_modes() -> str:
    """Apply the real identity patch to its pinned upstream fixture, offline.

    Unified-diff context can truncate unchanged COM initializers. Validate the
    complete resulting header so shared upstream IIDs remain covered alongside
    product-specific registrations, regardless of hunk boundaries.
    """
    patch = _patch(INSTALL_MODES)
    fixture = Path(__file__).with_name("fixtures") / "chromium_install_modes.h.txt"
    # Git may check out text with CRLF on Windows; blob IDs describe LF bytes.
    upstream = fixture.read_text(encoding="utf-8").encode("utf-8")
    # Bind the fixture to the patch preimage, so an upstream refresh cannot
    # silently validate against an older header that still happens to apply.
    blob = hashlib.sha1(
        b"blob " + str(len(upstream)).encode() + b"\0" + upstream,
        usedforsecurity=False,
    ).hexdigest()
    check_patch(
        INSTALL_MODES,
        f"\nindex {blob}.." in patch,
        "refresh the install modes fixture for this patch base",
    )

    # Only this disposable directory is writable; no Chromium checkout or
    # network is needed by the existing identity assertions.
    with tempfile.TemporaryDirectory() as temporary:
        destination = Path(temporary) / INSTALL_MODES
        destination.parent.mkdir(parents=True)
        destination.write_bytes(upstream)
        result = subprocess.run(
            ["git", "apply", "-"],
            input=patch.encode("utf-8"),
            cwd=temporary,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        check_patch(
            INSTALL_MODES,
            result.returncode == 0,
            f"git apply on the upstream fixture exited {result.returncode}",
        )
        return read_patch_text(destination)


def _product_identity_branches(source: str) -> tuple[str, str]:
    """Return the BrowserClaw and BrowserOS compile-time identity branches."""
    match = re.search(
        r"#if BUILDFLAG\(BROWSEROS_PRODUCT_BROWSERCLAW\)\n"
        r"(?P<browserclaw>.*?)\n#else\n(?P<browseros>.*?)\n#endif",
        source,
        re.DOTALL,
    )
    if match is None:
        raise AssertionError(f"{INSTALL_MODES}: missing BrowserClaw buildflag branch")
    return match.group("browserclaw"), match.group("browseros")


def _field_initializer(source: str, field: str) -> str:
    """Return a field's string literal or GUID aggregate initializer."""
    match = re.search(
        rf"\.{re.escape(field)}\s*=\s*"
        r'(?P<value>L?"[^"]*"|\{.*?\}\s*\}),',
        source,
        re.DOTALL,
    )
    if match is None:
        raise AssertionError(f"{INSTALL_MODES}: missing initializer for {field}")
    value = match.group("value")
    return value if value.startswith(('L"', '"')) else re.sub(r"\s+", "", value)


def _guid(source: str, field: str) -> str:
    """Return a GUID initializer in canonical text form."""
    initializer = _field_initializer(source, field)
    literal = re.search(r"\{([0-9A-Fa-f-]{36})\}", initializer)
    if literal is not None:
        return literal.group(1).upper()

    values = [int(token, 16) for token in re.findall(r"0x[0-9A-Fa-f]+", initializer)]
    if len(values) != 11:
        raise AssertionError(f"{INSTALL_MODES}: invalid GUID initializer for {field}")
    return (
        f"{values[0]:08X}-{values[1]:04X}-{values[2]:04X}-"
        f"{values[3]:02X}{values[4]:02X}-"
        + "".join(f"{value:02X}" for value in values[5:])
    )


class ProductUserDataDirPatchTest(unittest.TestCase):
    def test_mac_profile_root_comes_from_browseros_product_gn_arg(self) -> None:
        build = _patch("chrome/BUILD.gn")
        plist = _patch("chrome/app/app-Info.plist")
        buildflags = _patch("chrome/browser/browseros/buildflags.gni")

        check_patch(
            "chrome/BUILD.gn",
            '"BROWSEROS_PRODUCT_DIR_NAME=$browseros_product_dir_name"' in build,
            "missing product directory define",
        )
        check_patch(
            "chrome/app/app-Info.plist",
            re.search(
                r"\+\t<key>CrProductDirName</key>\n"
                r"\+\t<string>\$\{BROWSEROS_PRODUCT_DIR_NAME\}</string>",
                plist,
            )
            is not None,
            "missing product directory substitution",
        )
        check_patch(
            "chrome/browser/browseros/buildflags.gni",
            re.search(
                r"\+if \(browseros_product_browserclaw\) \{\n"
                r'\+  browseros_product_dir_name = "BrowserClaw"\n'
                r"\+\} else \{\n"
                r'\+  browseros_product_dir_name = "BrowserOS"\n'
                r"\+\}",
                buildflags,
            )
            is not None,
            "incorrect macOS profile directory selection",
        )

    def test_linux_profile_roots_are_product_specific(self) -> None:
        linux_paths = _patch("chrome/common/chrome_paths_linux.cc")

        check_patch(
            "chrome/common/chrome_paths_linux.cc",
            re.search(
                r"\+#elif BUILDFLAG\(BROWSEROS_PRODUCT_BROWSERCLAW\)\n"
                r'\+  std::string data_dir_basename = "browser-claw";\n'
                r" #else\n"
                r'-  std::string data_dir_basename = "chromium";\n'
                r'\+  std::string data_dir_basename = "browser-os";',
                linux_paths,
            )
            is not None,
            "incorrect Linux profile directory selection",
        )

    def test_windows_profile_roots_are_product_specific(self) -> None:
        install_modes = _patched_install_modes()
        browserclaw, browseros = _product_identity_branches(install_modes)

        check_patch(
            INSTALL_MODES,
            install_modes.count("#if BUILDFLAG(BROWSEROS_PRODUCT_BROWSERCLAW)") == 1,
            "expected one BrowserClaw buildflag branch",
        )
        check_patch(
            INSTALL_MODES,
            'inline constexpr wchar_t kProductPathName[] = L"BrowserClaw";'
            in browserclaw,
            "incorrect BrowserClaw path name",
        )
        check_patch(
            INSTALL_MODES,
            'inline constexpr wchar_t kProductPathName[] = L"BrowserOS";' in browseros,
            "incorrect BrowserOS path name",
        )
        for symbol in ("GetProduct", "browseros_product.h"):
            check_patch(
                INSTALL_MODES, symbol not in install_modes, f"unexpected {symbol}"
            )

    def test_windows_install_identity_branches_are_complete(self) -> None:
        install_modes = _patched_install_modes()
        browserclaw, browseros = _product_identity_branches(install_modes)
        identity_struct = re.search(
            r"struct ProductInstallIdentity \{(?P<body>.*?)\n\};",
            install_modes,
            re.DOTALL,
        )

        if identity_struct is None:
            self.fail(f"{INSTALL_MODES}: missing ProductInstallIdentity structure")
        for field in (
            "app_guid",
            "elevator_iid",
            "tracing_service_iid",
            "legacy_command_execute_clsid",
        ):
            check_patch(
                INSTALL_MODES,
                field not in identity_struct.group("body"),
                f"unexpected product-specific {field}",
            )
        declaration = "inline constexpr ProductInstallIdentity kProductInstallIdentity"
        for product, branch in (("BrowserClaw", browserclaw), ("BrowserOS", browseros)):
            check_patch(
                INSTALL_MODES,
                branch.count(declaration) == 1,
                f"expected one {product} identity declaration",
            )

        expected_fields = {
            "base_app_name": ('L"BrowserOS neo"', 'L"BrowserOS"'),
            "base_app_id": ('L"BrowserClaw"', 'L"BrowserOS"'),
            "browser_prog_id_prefix": ('L"BClawHTML"', 'L"BOSHTML"'),
            "browser_prog_id_description": (
                'L"BrowserOS neo HTML Document"',
                'L"BrowserOS HTML Document"',
            ),
            "direct_launch_url_scheme": ('"browserclaw"', '"browseros"'),
            "pdf_prog_id_prefix": ('L"BClawPDF"', 'L"BOSPDF"'),
            "pdf_prog_id_description": (
                'L"BrowserOS neo PDF Document"',
                'L"BrowserOS PDF Document"',
            ),
            "active_setup_guid": (
                'L"{E9E65674-914E-4A29-83A9-A98D407446EC}"',
                'L"{0EF5669B-7FD7-4138-A91F-E466631ADE97}"',
            ),
        }
        for field, (browserclaw_value, browseros_value) in expected_fields.items():
            with self.subTest(field=field, product="browserclaw"):
                check_patch(
                    INSTALL_MODES,
                    _field_initializer(browserclaw, field) == browserclaw_value,
                    f"incorrect BrowserClaw {field}",
                )
            with self.subTest(field=field, product="browseros"):
                check_patch(
                    INSTALL_MODES,
                    _field_initializer(browseros, field) == browseros_value,
                    f"incorrect BrowserOS {field}",
                )

        check_patch(
            INSTALL_MODES, 'L"924012147-"' in browserclaw, "wrong BrowserClaw SID"
        )
        check_patch(INSTALL_MODES, 'L"924012148-"' in browseros, "wrong BrowserOS SID")

        for field in (
            "base_app_name",
            "base_app_id",
            "browser_prog_id_prefix",
            "browser_prog_id_description",
            "direct_launch_url_scheme",
            "pdf_prog_id_prefix",
            "pdf_prog_id_description",
            "active_setup_guid",
            "toast_activator_clsid",
            "elevator_clsid",
            "tracing_service_clsid",
            "sandbox_sid_prefix",
        ):
            check_patch(
                INSTALL_MODES,
                f"kProductInstallIdentity.{field}" in install_modes,
                f"missing identity reference for {field}",
            )

    def test_windows_install_clsids_are_product_specific(self) -> None:
        install_modes = _patched_install_modes()
        browserclaw, browseros = _product_identity_branches(install_modes)
        guid_fields = (
            "active_setup_guid",
            "toast_activator_clsid",
            "elevator_clsid",
            "tracing_service_clsid",
        )
        browserclaw_guids = {_guid(browserclaw, field) for field in guid_fields}
        browseros_guids = {_guid(browseros, field) for field in guid_fields}

        check_patch(
            INSTALL_MODES,
            browserclaw_guids.isdisjoint(browseros_guids),
            "product GUIDs overlap",
        )
        expected_clsids = {
            "toast_activator_clsid": (
                "D0A19C03-EE25-463B-B38F-08516D2B1A79",
                "E76CCE76-27A7-46D3-9EED-CC8C5ED7BE72",
            ),
            "elevator_clsid": (
                "0AC4EA74-A61A-4807-AFE5-03701D2B97DD",
                "29ED629C-1F0E-47D1-A684-9397ACDB71AB",
            ),
            "tracing_service_clsid": (
                "9F3CA910-142B-4C2C-A61E-B2335E2E67FD",
                "C39C8575-9F42-4599-96F1-19DB7AEB51AF",
            ),
        }
        for field, (
            browserclaw_clsid,
            browseros_clsid,
        ) in expected_clsids.items():
            with self.subTest(field=field, product="browserclaw"):
                check_patch(
                    INSTALL_MODES,
                    _guid(browserclaw, field) == browserclaw_clsid,
                    f"incorrect BrowserClaw {field}",
                )
            with self.subTest(field=field, product="browseros"):
                check_patch(
                    INSTALL_MODES,
                    _guid(browseros, field) == browseros_clsid,
                    f"incorrect BrowserOS {field}",
                )

    def test_windows_install_shared_identity_matches_implemented_interfaces(
        self,
    ) -> None:
        install_modes = _patched_install_modes()
        browserclaw, browseros = _product_identity_branches(install_modes)

        check_patch(
            INSTALL_MODES,
            install_modes.count('.app_guid = L"",') == 1,
            "expected one empty application GUID",
        )
        check_patch(
            INSTALL_MODES,
            re.search(r'\.app_guid\s*=\s*L"\{', install_modes) is None,
            "unexpected application GUID literal",
        )

        expected_iids = {
            "elevator_iid": "BB19A0E5-00C6-4966-94B2-5AFEC6FED93A",
            # Chromium 155's ISystemTraceSessionChromium; the previous IID is
            # retained upstream only for cleanup. See fixtures/README.md.
            "tracing_service_iid": "E0B03E2D-7682-4D83-B9FF-4574AF720500",
        }
        for field, expected_iid in expected_iids.items():
            with self.subTest(field=field):
                check_patch(
                    INSTALL_MODES,
                    field not in browserclaw and field not in browseros,
                    f"{field} must be shared between products",
                )
                check_patch(
                    INSTALL_MODES,
                    install_modes.count(f".{field} =") == 1,
                    f"expected one shared {field}",
                )
                check_patch(
                    INSTALL_MODES,
                    _guid(install_modes, field) == expected_iid,
                    f"incorrect shared {field}",
                )


if __name__ == "__main__":
    unittest.main()
