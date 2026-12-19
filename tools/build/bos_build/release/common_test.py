#!/usr/bin/env python3
"""Tests for release common helpers."""

import io
import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from typing import cast
from unittest import mock

import requests

from ..core.context import Context
from ..core.products import get_product_descriptor
from ..lib.env import EnvConfig
from . import common
from .appcast import AppcastModule
from .common import (
    generate_release_notes,
    generate_appcast_item,
    get_download_path_mapping,
    list_all_versions,
    list_legacy_versions,
    validate_release_metadata,
)
from .download import DownloadModule
from .github import GithubModule, download_file
from .list import ListModule
from .publish import PublishModule

ARTIFACT = {
    "url": "https://cdn.browseros.com/releases/0.31.0/win/BrowserOS_v0.31.0_x64_installer.exe",
    "sparkle_signature": "c2lnbmF0dXJl",
    "sparkle_length": 12345,
}


class GenerateAppcastItemTest(unittest.TestCase):
    def test_windows_item_has_os_attr_and_no_min_system_version(self):
        item = generate_appcast_item(
            ARTIFACT, "0.31.0", "7778.97", "2026-06-11T00:00:00Z", platform="win"
        )
        self.assertIn('sparkle:os="windows"', item)
        self.assertIn('sparkle:edSignature="c2lnbmF0dXJl"', item)
        self.assertIn('length="12345"', item)
        self.assertIn("<sparkle:version>7778.97</sparkle:version>", item)
        self.assertIn(
            "<sparkle:shortVersionString>0.31.0</sparkle:shortVersionString>", item
        )
        self.assertNotIn("minimumSystemVersion", item)

    def test_macos_item_unchanged_by_default(self):
        item = generate_appcast_item(
            ARTIFACT, "0.31.0", "7778.97", "2026-06-11T00:00:00Z"
        )
        self.assertIn(
            "<sparkle:minimumSystemVersion>10.15</sparkle:minimumSystemVersion>",
            item,
        )
        self.assertNotIn("sparkle:os=", item)


def _release_metadata(
    platform: str,
    artifact_keys: set[str],
    *,
    product: str = "browserclaw",
    version: str = "0.49.0",
    source_sha: str = "a" * 40,
    run_id: str = "123",
    run_attempt: str = "1",
) -> dict:
    prefix = "BrowserOS_neo" if product == "browserclaw" else "BrowserOS"
    return {
        "product": product,
        "version": version,
        "platform": platform,
        "source_sha": source_sha,
        "patches_sha": "d" * 40,
        "workflow_run_id": run_id,
        "workflow_run_attempt": run_attempt,
        "artifacts": {
            key: {
                "filename": f"{prefix}_{key}",
                "url": f"https://cdn.browseros.com/{prefix}_{key}",
            }
            for key in artifact_keys
        },
    }


class ReceiptSelectionTest(unittest.TestCase):
    def setUp(self):
        self.ctx = mock.Mock(
            spec=Context,
            release_version="0.49.0",
            product=get_product_descriptor("browserclaw"),
            github_repo="owner/repo",
            env=mock.Mock(
                r2_bucket="bucket", r2_cdn_base_url="https://cdn.browseros.com"
            ),
        )
        self.receipts = {
            "linux": _release_metadata("linux", {"x64_appimage", "x64_deb"}),
            "macos": _release_metadata("macos", {"arm64"}),
            "win": _release_metadata("win", {"x64_installer", "x64_zip"}),
        }
        self.receipts["macos"]["artifacts"]["arm64"]["url"] = (
            "http://cdn.browseros.com/old.dmg"
        )
        win = self.receipts["win"]
        win["sparkle_version"] = "10000.0.49.0"
        win["artifacts"]["x64_installer"].update(sparkle_signature="sig", size=5)
        self.reads = []

        def get_object(Bucket, Key):
            self.reads.append(Key)
            receipt = self.receipts[Key.split("/")[-2]]
            return {"Body": io.BytesIO(json.dumps(receipt).encode())}

        self.store = mock.Mock()
        self.store.get_object.side_effect = get_object
        self.enterContext(
            mock.patch("bos_build.lib.r2.get_r2_client", return_value=self.store)
        )

    def test_download_reads_only_linux_and_follows_only_https_redirects(self):
        self.receipts["linux"]["artifacts"].pop("x64_appimage")
        url = "https://cdn.browseros.com/BrowserOS_neo_x64_deb"
        for scheme in ("https", "http"):
            redirect = requests.Response()
            redirect.status_code = 302
            redirect.url = url
            redirect.headers["Location"] = f"{scheme}://cdn.browseros.com/redirect"
            redirect.raw = io.BytesIO(b"")
            body = requests.Response()
            body.status_code = 200
            body.raw = io.BytesIO(b"package")
            self.reads.clear()
            with (
                self.subTest(scheme=scheme),
                tempfile.TemporaryDirectory() as tmp,
                mock.patch(
                    "requests.adapters.HTTPAdapter.send", side_effect=[redirect, body]
                ) as send,
            ):
                cmd = DownloadModule(os_filter="linux", output_dir=Path(tmp))
                path = Path(tmp) / "0.49.0" / "BrowserOS_neo_x64_deb"
                if scheme == "https":
                    cmd.execute(self.ctx)
                    self.assertEqual(path.read_bytes(), b"package")
                else:
                    with self.assertRaises(ValueError):
                        cmd.execute(self.ctx)
                    self.assertFalse(path.exists())
                self.assertEqual(
                    self.reads, ["releases/browserclaw/0.49.0/linux/release.json"]
                )
                self.assertEqual(
                    [call.args[0].url for call in send.call_args_list],
                    [url, redirect.headers["Location"]] if scheme == "https" else [url],
                )

    def test_selected_http_receipt_blocks_requests_and_publication(self):
        with (
            tempfile.TemporaryDirectory() as tmp,
            mock.patch("requests.adapters.HTTPAdapter.send") as send,
            mock.patch(
                "bos_build.release.publish.get_r2_client", return_value=self.store
            ),
        ):
            with self.assertRaises(ValueError):
                DownloadModule(os_filter="macos", output_dir=Path(tmp)).execute(
                    self.ctx
                )
            with self.assertRaises(ValueError):
                PublishModule(platforms=["macos"]).execute(self.ctx)
            send.assert_not_called()
            self.store.copy_object.assert_not_called()

    def test_promotion_reads_only_linux(self):
        with mock.patch(
            "bos_build.release.publish.get_r2_client", return_value=self.store
        ):
            PublishModule(platforms=["linux"]).execute(self.ctx)
        self.assertEqual(self.store.copy_object.call_count, 2)
        self.assertEqual(self.reads, ["releases/browserclaw/0.49.0/linux/release.json"])

    def test_draft_reads_only_linux(self):
        with (
            mock.patch(
                "bos_build.release.github.create_github_release",
                return_value=(True, "created"),
            ) as create,
            mock.patch("bos_build.release.github.verify_github_release_target"),
            mock.patch(
                "bos_build.release.github.inspect_github_release",
                side_effect=subprocess.CalledProcessError(
                    1, "gh", stderr="release not found"
                ),
            ),
        ):
            GithubModule(platforms="linux", skip_upload=True).execute(self.ctx)
        self.assertIn(
            "https://cdn.browseros.com/BrowserOS_neo_x64_deb", create.call_args.args[3]
        )
        self.assertEqual(self.reads, ["releases/browserclaw/0.49.0/linux/release.json"])

    def test_appcast_reads_only_selected_windows_receipt(self):
        publisher = mock.Mock()
        AppcastModule(
            product_id="browserclaw", platforms="windows", publisher=publisher
        ).execute(self.ctx)
        self.assertIn(
            "https://cdn.browseros.com/BrowserOS_neo_x64_installer",
            publisher.publish.call_args.args[1],
        )
        self.assertEqual(self.reads, ["releases/browserclaw/0.49.0/win/release.json"])

    def test_listing_retains_historical_filenames_and_omits_insecure_links(self):
        lines = []
        with mock.patch("bos_build.release.list.log_info", side_effect=lines.append):
            ListModule().execute(self.ctx)
        output = "\n".join(lines)
        self.assertIn("BrowserOS_neo_arm64", output)
        self.assertIn("https://cdn.browseros.com/BrowserOS_neo_x64_deb", output)
        self.assertNotIn("http://", output)

    def test_http_never_reaches_curl_notes_or_appcast_snippets(self):
        artifact = self.receipts["macos"]["artifacts"]["arm64"]
        with mock.patch("subprocess.run") as run:
            self.assertFalse(download_file(artifact["url"], Path("old.dmg")))
            run.assert_not_called()
            self.assertTrue(download_file(ARTIFACT["url"], Path("installer.exe")))
            command = run.call_args.args[0]
            self.assertEqual(command[command.index("--proto-redir") + 1], "=https")
        with self.assertRaises(ValueError):
            generate_release_notes("0.49.0", self.receipts)
        with self.assertRaises(ValueError):
            generate_appcast_item(artifact, "0.49.0", "10000.0.49.0", "")


class ReleaseContractTest(unittest.TestCase):
    def setUp(self) -> None:
        self.metadata = {
            "macos": _release_metadata(
                "macos",
                {"arm64", "x64", "universal"},
            ),
            "win": _release_metadata(
                "win",
                {"x64_installer", "x64_zip"},
            ),
            "linux": _release_metadata(
                "linux",
                {"x64_appimage", "x64_deb"},
            ),
        }

    def test_all_universal_contract_selects_exactly_seven_current_run_assets(self):
        selected = validate_release_metadata(
            self.metadata,
            version="0.49.0",
            product_id="browserclaw",
            platforms="all",
            macos_arch="universal",
            source_sha="a" * 40,
            workflow_run_id="123",
            workflow_run_attempt="1",
        )

        self.assertEqual(set(selected), {"macos", "win", "linux"})
        self.assertEqual(
            sum(len(release["artifacts"]) for release in selected.values()),
            7,
        )

    def test_stale_run_provenance_is_rejected(self):
        with self.assertRaisesRegex(RuntimeError, "workflow_run_id"):
            validate_release_metadata(
                self.metadata,
                version="0.49.0",
                product_id="browserclaw",
                platforms="all",
                macos_arch="universal",
                source_sha="a" * 40,
                workflow_run_id="999",
                workflow_run_attempt="1",
            )

    def test_linux_selection_requires_its_exact_architecture_pairs(self):
        for selection, expected_keys in (
            ("arm64", {"arm64_appimage", "arm64_deb"}),
            ("all", {"x64_appimage", "x64_deb", "arm64_appimage", "arm64_deb"}),
        ):
            with self.subTest(selection=selection):
                metadata = {"linux": _release_metadata("linux", expected_keys)}
                contract = dict(
                    version="0.49.0",
                    product_id="browserclaw",
                    platforms="linux",
                    macos_arch="universal",
                    linux_arch=selection,
                    source_sha="a" * 40,
                    workflow_run_id="123",
                )
                selected = validate_release_metadata(metadata, **contract)
                self.assertEqual(set(selected), {"linux"})
                self.assertEqual(set(selected["linux"]["artifacts"]), expected_keys)

                del metadata["linux"]["artifacts"]["arm64_deb"]
                with self.assertRaisesRegex(RuntimeError, "artifact keys"):
                    validate_release_metadata(metadata, **contract)

                metadata["linux"] = self.metadata["linux"]
                with self.assertRaisesRegex(RuntimeError, "artifact keys"):
                    validate_release_metadata(metadata, **contract)

    def test_linux_selection_rejects_unknown_architectures(self):
        with self.assertRaisesRegex(ValueError, "Linux architecture"):
            validate_release_metadata(
                self.metadata,
                version="0.49.0",
                product_id="browserclaw",
                platforms="linux",
                macos_arch="universal",
                linux_arch="arm64;true",
            )

    def test_linux_retry_receipt_can_bind_a_run_but_cannot_claim_one_attempt(self):
        release = _release_metadata(
            "linux",
            {
                "x64_appimage",
                "x64_deb",
                "arm64_appimage",
                "arm64_deb",
            },
        )
        del release["workflow_run_attempt"]
        for key, artifact in release["artifacts"].items():
            artifact["workflow_run_attempt"] = "2" if key.startswith("arm64") else "1"
        contract = dict(
            version="0.49.0",
            product_id="browserclaw",
            platforms="linux",
            macos_arch="universal",
            linux_arch="all",
            workflow_run_id="123",
        )
        self.assertEqual(
            validate_release_metadata({"linux": release}, **contract),
            {"linux": release},
        )
        with self.assertRaisesRegex(RuntimeError, "workflow_run_attempt"):
            validate_release_metadata(
                {"linux": release}, workflow_run_attempt="2", **contract
            )

    def test_one_run_accepts_platforms_from_different_rerun_attempts(self):
        self.metadata["win"]["workflow_run_attempt"] = "2"

        selected = validate_release_metadata(
            self.metadata,
            version="0.49.0",
            product_id="browserclaw",
            platforms="all",
            macos_arch="universal",
            source_sha="a" * 40,
            workflow_run_id="123",
        )

        self.assertEqual(selected["linux"]["workflow_run_attempt"], "1")
        self.assertEqual(selected["win"]["workflow_run_attempt"], "2")

    def test_missing_or_extra_artifact_keys_are_rejected(self):
        del self.metadata["win"]["artifacts"]["x64_zip"]
        self.metadata["win"]["artifacts"]["arm64_zip"] = {
            "filename": "stale.zip",
            "url": "https://cdn.browseros.com/stale.zip",
        }

        with self.assertRaisesRegex(RuntimeError, "artifact keys"):
            validate_release_metadata(
                self.metadata,
                version="0.49.0",
                product_id="browserclaw",
                platforms="all",
                macos_arch="universal",
            )

    def test_partial_platform_contract_excludes_stale_other_platforms(self):
        selected = validate_release_metadata(
            self.metadata,
            version="0.49.0",
            product_id="browserclaw",
            platforms="windows",
            macos_arch="universal",
        )

        self.assertEqual(set(selected), {"win"})

    def test_macos_arm64_contract_selects_only_the_exact_arm64_receipt(self):
        self.metadata["macos"] = _release_metadata("macos", {"arm64"})
        contract = dict(
            version="0.49.0",
            product_id="browserclaw",
            platforms="macos",
            macos_arch="arm64",
            source_sha="a" * 40,
            workflow_run_id="123",
        )

        selected = validate_release_metadata(self.metadata, **contract)

        self.assertEqual(set(selected), {"macos"})
        self.assertEqual(set(selected["macos"]["artifacts"]), {"arm64"})

        # A universal receipt left by another build is not an arm64 draft.
        universal = {
            **self.metadata,
            "macos": _release_metadata("macos", {"arm64", "x64", "universal"}),
        }
        with self.assertRaisesRegex(RuntimeError, "artifact keys"):
            validate_release_metadata(universal, **contract)

        foreign = {
            **self.metadata,
            "macos": _release_metadata("macos", {"arm64"}, source_sha="b" * 40),
        }
        with self.assertRaisesRegex(RuntimeError, "source_sha"):
            validate_release_metadata(foreign, **contract)

    def test_release_notes_use_product_display_name(self):
        notes = generate_release_notes(
            "0.49.0",
            {"win": self.metadata["win"]},
            get_product_descriptor("browserclaw"),
        )

        self.assertIn("## BrowserOS neo v0.49.0", notes)
        self.assertIn(f"Chromium patches: `{'d' * 40}`", notes)
        self.assertNotIn("## BrowserOS v", notes)

    def test_historical_notes_omit_patch_evidence_but_mixed_receipts_fail(self):
        del self.metadata["win"]["patches_sha"]
        notes = generate_release_notes("0.49.0", {"win": self.metadata["win"]})
        self.assertNotIn("Chromium patches", notes)
        with self.assertRaisesRegex(ValueError, "patches_sha"):
            generate_release_notes("0.49.0", self.metadata)


# Golden copy of the pre-productization DOWNLOAD_PATH_MAPPING constant —
# get_download_path_mapping(browseros) must stay byte-identical to it.
BROWSEROS_DOWNLOAD_GOLDEN = {
    "macos": {
        "arm64": "download/BrowserOS-arm64.dmg",
        "x64": "download/BrowserOS-x86_64.dmg",
        "universal": "download/BrowserOS.dmg",
    },
    "win": {
        "x64_installer": "download/BrowserOS_installer.exe",
    },
    "linux": {
        "x64_appimage": "download/BrowserOS.AppImage",
        "x64_deb": "download/BrowserOS.deb",
        "arm64_appimage": "download/BrowserOS-arm64.AppImage",
        "arm64_deb": "download/BrowserOS-arm64.deb",
    },
}

BROWSERCLAW_DOWNLOAD_GOLDEN = {
    "macos": {
        "arm64": "download/BrowserOS_neo-arm64.dmg",
        "x64": "download/BrowserOS_neo-x86_64.dmg",
        "universal": "download/BrowserOS_neo.dmg",
    },
    "win": {
        "x64_installer": "download/BrowserOS_neo_installer.exe",
    },
    "linux": {
        "x64_appimage": "download/BrowserOS_neo.AppImage",
        "x64_deb": "download/BrowserOS_neo.deb",
        "arm64_appimage": "download/BrowserOS_neo-arm64.AppImage",
        "arm64_deb": "download/BrowserOS_neo-arm64.deb",
    },
}


class DownloadPathMappingTest(unittest.TestCase):
    def test_browseros_mapping_matches_golden_constant(self):
        self.assertEqual(
            get_download_path_mapping(get_product_descriptor("browseros")),
            BROWSEROS_DOWNLOAD_GOLDEN,
        )

    def test_default_product_mapping_is_browseros(self):
        self.assertEqual(get_download_path_mapping(), BROWSEROS_DOWNLOAD_GOLDEN)

    def test_browserclaw_mapping_fully_prefixed(self):
        self.assertEqual(
            get_download_path_mapping(get_product_descriptor("browserclaw")),
            BROWSERCLAW_DOWNLOAD_GOLDEN,
        )


class _FakeR2Client:
    """Serves canned delimiter-listing pages; records call kwargs."""

    def __init__(self, pages_by_prefix):
        self.pages_by_prefix = pages_by_prefix
        self.calls = []

    def list_objects_v2(self, **kwargs):
        self.calls.append(kwargs)
        pages = self.pages_by_prefix[kwargs["Prefix"]]
        return pages[int(kwargs.get("ContinuationToken", 0))]


def _page(prefix, names, next_token=None):
    page: dict = {"CommonPrefixes": [{"Prefix": f"{prefix}{name}/"} for name in names]}
    if next_token is not None:
        page["IsTruncated"] = True
        page["NextContinuationToken"] = str(next_token)
    return page


def _env(configured=True):
    return cast(
        EnvConfig,
        SimpleNamespace(r2_bucket="bucket", has_r2_config=lambda: configured),
    )


class ListAllVersionsTest(unittest.TestCase):
    def test_lists_productized_versions_newest_first(self):
        prefix = "releases/browseros/"
        client = _FakeR2Client({prefix: [_page(prefix, ["0.30.0", "0.31.0"])]})

        with mock.patch.object(common, "get_r2_client", return_value=client):
            versions = list_all_versions("browseros", _env())

        self.assertEqual(versions, ["0.31.0", "0.30.0"])

    def test_paginates_truncated_listings(self):
        prefix = "releases/browseros/"
        client = _FakeR2Client(
            {
                prefix: [
                    _page(prefix, ["0.29.0"], next_token=1),
                    _page(prefix, ["0.31.0"]),
                ]
            }
        )

        with mock.patch.object(common, "get_r2_client", return_value=client):
            versions = list_all_versions("browseros", _env())

        self.assertEqual(versions, ["0.31.0", "0.29.0"])

    def test_requests_product_release_prefix_with_delimiter(self):
        prefix = "releases/browserclaw/"
        client = _FakeR2Client({prefix: [_page(prefix, [])]})

        with mock.patch.object(common, "get_r2_client", return_value=client):
            list_all_versions("browserclaw", _env())

        self.assertEqual(
            client.calls[0],
            {"Bucket": "bucket", "Prefix": prefix, "Delimiter": "/"},
        )

    def test_returns_empty_without_r2_config(self):
        self.assertEqual(list_all_versions("browseros", _env(configured=False)), [])


class ListLegacyVersionsTest(unittest.TestCase):
    def test_keeps_only_version_shaped_prefixes(self):
        client = _FakeR2Client(
            {
                "releases/": [
                    _page("releases/", ["browseros", "browserclaw", "0.28.4", "0.29.0"])
                ]
            }
        )

        with mock.patch.object(common, "get_r2_client", return_value=client):
            versions = list_legacy_versions(_env())

        self.assertEqual(versions, ["0.29.0", "0.28.4"])

    def test_rejects_decorated_version_names(self):
        client = _FakeR2Client(
            {"releases/": [_page("releases/", ["v0.31.0", "0.31.0-beta", "1.2.3.4"])]}
        )

        with mock.patch.object(common, "get_r2_client", return_value=client):
            versions = list_legacy_versions(_env())

        self.assertEqual(versions, ["1.2.3.4"])

    def test_returns_empty_without_r2_config(self):
        self.assertEqual(list_legacy_versions(_env(configured=False)), [])


if __name__ == "__main__":
    unittest.main()
