#!/usr/bin/env python3
"""Tests for release artifact upload metadata helpers."""

import unittest
import tempfile
import hashlib
import io
import json
import os
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from bos_build.core.context import Context
from bos_build.core.planner import preflight
from bos_build.core.products import get_product_descriptor
from bos_build.core.resume import (
    ResumeState,
    validate_resume_before_execution,
    write_step_checkpoint,
)
from bos_build.lib.env import EnvConfig
from bos_build.release.prepared_resources import PreparedResourcesManifest
from bos_build.steps.package.evidence import record_package_evidence
from bos_build.steps.package.linux_packaging import LinuxPackagingError
from bos_build.steps.sign.sparkle import SparkleSignModule
from bos_build.steps.storage.upload import (
    _get_artifact_key,
    UploadModule,
    generate_release_json,
    merge_release_metadata,
    upload_release_artifacts,
)


def _first_receipt_write(_client, _key, _bucket, update):
    """Stand in for the R2 CAS helper when no receipt exists yet."""
    return update(None)


def _upload_ctx(
    dist_dir: Path,
    *,
    product_id: str = "browseros",
    architecture: str = "x64",
) -> Context:
    ctx = Context(
        artifact_only=True,
        product=get_product_descriptor(product_id),
        architecture=architecture,
        semantic_version="1.2.3",
        browseros_version_parts=(1, 2, 3, 0),
        patches_sha="c" * 40,
    )
    ctx.verified_patches_sha = lambda: ctx.patches_sha
    ctx.get_dist_dir = lambda: dist_dir
    return ctx


class _ReleaseStore:
    exceptions = SimpleNamespace(NoSuchKey=KeyError)

    def __init__(self):
        self.objects = {}
        self.writes = []
        self.race_key = ""

    def list_objects_v2(self, *, Bucket, Prefix, MaxKeys):
        keys = [k for k in self.objects if k.startswith(Prefix)][:MaxKeys]
        return {"KeyCount": len(keys), "Contents": [{"Key": k} for k in keys]}

    def get_object(self, *, Bucket, Key):
        return {"Body": io.BytesIO(self.objects[Key]), "ETag": "existing"}

    def upload_file(self, path, bucket, key):
        self.put_object(Bucket=bucket, Key=key, Body=Path(path).read_bytes())

    def put_object(self, *, Bucket, Key, Body, IfNoneMatch=None, **kwargs):
        self.writes.append((Key, IfNoneMatch))
        if Key == self.race_key:
            self.objects[Key] = b"other writer"
        if IfNoneMatch == "*" and Key in self.objects:
            raise RuntimeError("Precondition failed")
        self.objects[Key] = Body if isinstance(Body, bytes) else Body.read()


class MacOSStagingTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.store = _ReleaseStore()
        self.enterContext(
            mock.patch.dict(
                os.environ,
                {
                    "BROWSEROS_SERVER_RESOURCE_VERSION": "0.0.168",
                    "BUNDLED_PRODUCT_EXTENSION_VERSION": "0.0.161.0",
                    "ONBOARDING_RESOURCE_VERSION": "0.0.2",
                },
                clear=True,
            )
        )
        self.enterContext(
            mock.patch.object(EnvConfig, "has_r2_config", return_value=True)
        )
        self.enterContext(
            mock.patch("bos_build.steps.storage.upload.IS_MACOS", lambda: True)
        )
        self.enterContext(
            mock.patch(
                "bos_build.steps.storage.upload.get_r2_client", return_value=self.store
            )
        )
        self.enterContext(
            mock.patch("bos_build.lib.r2.get_r2_client", return_value=self.store)
        )
        self.ctx = _upload_ctx(self.root, architecture="universal")
        self.prefix = "releases/browseros/1.2.3/macos/"
        self.signatures = {}
        for arch in ("arm64", "x64", "universal"):
            path = self.root / f"BrowserOS_v1.2.3_{arch}.dmg"
            path.write_bytes(arch.encode())
            record_package_evidence(self.ctx, path)
            self.signatures[path.name] = ("signature", len(arch))
        self.ctx.artifact_registry.add("sparkle_signatures", self.signatures)

    def test_stages_only_fresh_objects_and_one_complete_https_receipt_last(self):
        self.store.objects["releases/browserclaw/1.2.3/macos/release.json"] = b"neo"
        self.store.objects["releases/browseros/1.2.3/linux/release.json"] = b"sibling"
        preflight(["upload"], ctx=self.ctx)
        self.assertFalse(self.store.writes)
        UploadModule().execute(self.ctx)
        self.assertEqual(
            self.store.writes,
            [
                (self.prefix + name, "*")
                for name in [*sorted(self.signatures), "release.json"]
            ],
        )
        release = json.loads(self.store.objects[self.prefix + "release.json"])
        self.assertEqual(release, self.ctx.artifact_registry.get("release_metadata"))
        self.assertEqual(release["component_versions"]["agent"], "0.0.161.0")
        self.assertEqual(set(release["artifacts"]), {"arm64", "x64", "universal"})
        for arch, item in release["artifacts"].items():
            key = self.prefix + item["filename"]
            self.assertEqual(item["url"], "https://cdn.browseros.com/" + key)
            self.assertEqual(self.store.objects[key], arch.encode())

    def _checkpoint_signatures(self, *, legacy=False):
        steps = ("sparkle_sign", "upload")
        self.ctx.chromium_src = self.root
        self.ctx.resume_state = ResumeState(
            (("universal", steps),), "upload", {}, "candidate", strict=True
        )
        signer = SparkleSignModule()
        if not legacy:
            with mock.patch(
                "bos_build.steps.sign.sparkle.sparkle_sign_file",
                side_effect=lambda path, env: (
                    hashlib.sha256(path.read_bytes()).hexdigest(),
                    path.stat().st_size,
                ),
            ):
                signer.execute(self.ctx)
        write_step_checkpoint(self.ctx, signer, steps)

    def _resume_upload(self, directory):
        ctx = _upload_ctx(directory, architecture="universal")
        ctx.chromium_src = self.root
        ctx.resume_state = self.ctx.resume_state
        validate_resume_before_execution([(ctx, ("upload",))])
        UploadModule().execute(ctx)

    def _second_release_dir(self, changed=None):
        other = Path(self.enterContext(tempfile.TemporaryDirectory()))
        for name in self.signatures:
            data = (self.root / name).read_bytes()
            (other / name).write_bytes(data.upper() if name == changed else data)
            record_package_evidence(self.ctx, other / name)
        return other

    def test_restored_signatures_accept_original_or_identical_copies(self):
        self._checkpoint_signatures()
        for directory in (self.root, self._second_release_dir()):
            with self.subTest(directory=directory):
                self.store.objects.clear()
                self.store.writes.clear()
                self._resume_upload(directory)
                self.assertEqual(len(self.store.writes), 4)
                self.assertEqual(
                    self.store.writes[-1], (self.prefix + "release.json", "*")
                )
                receipt = json.loads(self.store.objects[self.prefix + "release.json"])
                for item in receipt["artifacts"].values():
                    self.assertEqual(item["sparkle_signature"], item["sha256"])

    def test_legacy_signatures_without_package_digests_cannot_authorize_upload(self):
        self._checkpoint_signatures(legacy=True)
        with self.assertRaisesRegex(ValueError, "Sparkle"):
            self._resume_upload(self.root)
        self.assertFalse(self.store.writes)
        self.assertFalse((self.root / "release.json").exists())

    def test_restored_signatures_reject_repackaged_image_before_deferred_receipt(self):
        self._checkpoint_signatures()
        path = self.root / "BrowserOS_v1.2.3_universal.dmg"
        path.write_bytes(path.read_bytes().upper())
        record_package_evidence(self.ctx, path)
        with mock.patch.dict(os.environ, {"BROWSEROS_DEFER_R2_UPLOAD": "1"}):
            with self.assertRaisesRegex(ValueError, "Sparkle"):
                self._resume_upload(self.root)
        self.assertFalse((self.root / "release.json").exists())
        self.assertFalse(self.store.writes)

    def test_restored_signatures_reject_changed_bytes_with_valid_new_evidence(self):
        self._checkpoint_signatures()
        for name in self.signatures:
            with self.subTest(name=name):
                self.store.objects.clear()
                self.store.writes.clear()
                other = self._second_release_dir(changed=name)
                original = (self.root / name).read_bytes()
                self.assertNotEqual((other / name).read_bytes(), original)
                self.assertEqual((other / name).stat().st_size, len(original))
                with self.assertRaisesRegex(ValueError, "Sparkle"):
                    self._resume_upload(other)
                self.assertFalse(self.store.writes)
                self.assertFalse((other / "release.json").exists())

    def test_preflight_and_write_both_refuse_occupied_destinations(self):
        for prefix in (self.prefix, "releases/1.2.3/macos/"):
            for name in ("release.json", "BrowserOS_v1.2.3_x64.dmg"):
                with self.subTest(prefix=prefix, name=name):
                    self.store.objects = {prefix + name: b"preserve"}
                    with self.assertRaises(ValueError):
                        preflight(["upload"], ctx=self.ctx)
                    with self.assertRaises(ValueError):
                        UploadModule().execute(self.ctx)
                    self.assertFalse(self.store.writes)
                    self.assertEqual(self.store.objects, {prefix + name: b"preserve"})

    def test_unavailable_listing_cannot_establish_freshness(self):
        with mock.patch.object(
            self.store, "list_objects_v2", side_effect=PermissionError
        ):
            with self.assertRaises(ValueError):
                preflight(["upload"], ctx=self.ctx)
            self.assertFalse(self.store.writes)

    def test_concurrent_writer_wins_without_replacement(self):
        for name in ("BrowserOS_v1.2.3_arm64.dmg", "release.json"):
            with self.subTest(name=name):
                self.store.objects.clear()
                self.store.race_key = self.prefix + name
                with self.assertRaises(RuntimeError):
                    UploadModule().execute(self.ctx)
                self.assertEqual(
                    self.store.objects[self.store.race_key], b"other writer"
                )
                self.assertFalse(self.ctx.artifact_registry.has("release_metadata"))

    def test_universal_upload_requires_all_images(self):
        (self.root / "BrowserOS_v1.2.3_universal.dmg").unlink()
        with self.assertRaises(ValueError):
            UploadModule().execute(self.ctx)
        self.assertFalse(self.store.writes)

    def test_optional_metadata_cannot_collapse_the_universal_receipt(self):
        metadata = {
            name: {
                "sparkle_signature": signature,
                "sparkle_length": length,
                "release_key": "arm64",
            }
            for name, (signature, length) in self.signatures.items()
        }
        upload_release_artifacts(self.ctx, metadata)
        release = json.loads(self.store.objects[self.prefix + "release.json"])
        self.assertEqual(set(release["artifacts"]), {"arm64", "x64", "universal"})

    def test_single_arch_upload_rejects_mixed_or_unrequested_signed_images(self):
        self.ctx.architecture = "arm64"
        for present in (
            ("arm64", "x64", "universal"),
            ("arm64", "universal"),
            ("arm64", "x64"),
            ("x64",),
            (),
        ):
            with self.subTest(present=present):
                for arch in ("arm64", "x64", "universal"):
                    path = self.root / f"BrowserOS_v1.2.3_{arch}.dmg"
                    if arch in present:
                        path.write_bytes(arch.encode())
                    else:
                        path.unlink(missing_ok=True)
                with self.assertRaises(ValueError):
                    UploadModule().execute(self.ctx)
                self.assertFalse(self.store.writes)
                self.assertFalse((self.root / "release.json").exists())

    def test_retry_rejects_evidence_from_before_nested_code_verification(self):
        sidecar = self.root / ".BrowserOS_v1.2.3_x64.dmg.build.json"
        record = json.loads(sidecar.read_text())
        record["schema"] = "browseros-verified-dmg-v1"
        sidecar.write_text(json.dumps(record))
        with self.assertRaisesRegex(ValueError, "Build evidence mismatch"):
            UploadModule().execute(self.ctx)
        self.assertFalse(self.store.writes)
        self.assertFalse((self.root / "release.json").exists())

    def test_single_arch_upload_requires_its_own_signature_and_length(self):
        self.ctx.architecture = "x64"
        for arch in ("arm64", "universal"):
            (self.root / f"BrowserOS_v1.2.3_{arch}.dmg").unlink()
        name = "BrowserOS_v1.2.3_x64.dmg"
        del self.signatures[name]
        for invalid in (
            None,
            ("", 3),
            ("   ", 3),
            (1, 3),
            ("signature", 2),
            ("signature", 3.0),
        ):
            with self.subTest(invalid=invalid):
                if invalid:
                    self.signatures[name] = invalid
                with self.assertRaises(ValueError):
                    UploadModule().execute(self.ctx)
                self.assertFalse(self.store.writes)
                self.assertFalse((self.root / "release.json").exists())
        self.signatures[name] = ("signature", 3)
        UploadModule().execute(self.ctx)
        self.assertEqual(
            self.store.writes,
            [(self.prefix + name, "*"), (self.prefix + "release.json", "*")],
        )

    def test_multi_arch_plan_cannot_stage_only_its_first_run(self):
        self.ctx.architecture = "arm64"
        for arch in ("x64", "universal"):
            (self.root / f"BrowserOS_v1.2.3_{arch}.dmg").unlink()
        for plan in (("arm64", "x64"), ("universal",)):
            with self.subTest(plan=plan):
                self.ctx.plan_architectures = plan
                with self.assertRaises(ValueError):
                    UploadModule().execute(self.ctx)
                self.assertFalse(self.store.writes)

    def test_universal_upload_requires_complete_sparkle_signatures(self):
        name = "BrowserOS_v1.2.3_universal.dmg"
        del self.signatures[name]
        with self.assertRaises(ValueError):
            UploadModule().execute(self.ctx)
        self.signatures[name] = ("signature", 1)
        with self.assertRaises(ValueError):
            UploadModule().execute(self.ctx)
        self.assertFalse(self.store.writes)

    def test_published_universal_receipt_rejects_missing_or_mutable_versions(self):
        for invalid in ("latest", ""):
            with self.subTest(version=invalid):
                os.environ["ONBOARDING_RESOURCE_VERSION"] = invalid
                with self.assertRaises(ValueError):
                    generate_release_json(self.ctx, [], "macos")
                with self.assertRaises(ValueError):
                    UploadModule().execute(self.ctx)
                self.assertFalse(self.store.writes)

    def test_http_override_is_rejected_before_upload(self):
        os.environ["R2_CDN_BASE_URL"] = "http://cdn.browseros.com"
        with self.assertRaises(ValueError):
            preflight(["upload"], ctx=self.ctx)
        with self.assertRaises(ValueError):
            UploadModule().execute(self.ctx)
        self.assertFalse(self.store.writes)


class UploadMetadataTest(unittest.TestCase):
    def setUp(self):
        self.enterContext(mock.patch.dict(os.environ, clear=True))
        self.enterContext(
            mock.patch.object(EnvConfig, "has_r2_config", return_value=True)
        )

    def test_unverified_repackage_cannot_inherit_an_earlier_record(self):
        with (
            tempfile.TemporaryDirectory() as tmp,
            mock.patch.dict("os.environ", {"BROWSEROS_DEFER_R2_UPLOAD": "1"}),
            mock.patch("bos_build.steps.storage.upload.IS_MACOS", return_value=True),
        ):
            root = Path(tmp)
            ctx = _upload_ctx(root, architecture="arm64")
            package = root / "BrowserOS_v1.2.3_arm64.dmg"
            package.write_bytes(b"same bytes")
            record_package_evidence(ctx, package)
            ctx.patches_sha = ""
            record_package_evidence(ctx, package)
            with self.assertRaisesRegex(
                ValueError, "Missing or invalid build evidence"
            ):
                upload_release_artifacts(_upload_ctx(root, architecture="arm64"))
            self.assertFalse((root / "release.json").exists())

    def test_retry_requires_the_original_build_pin_and_bytes_before_any_upload(self):
        for product, prefix in (
            ("browseros", "BrowserOS"),
            ("browserclaw", "BrowserOS_neo"),
        ):
            store = _ReleaseStore()
            with (
                self.subTest(product=product),
                tempfile.TemporaryDirectory() as tmp,
                mock.patch.dict("os.environ", {"BROWSEROS_DEFER_R2_UPLOAD": "0"}),
                mock.patch("bos_build.steps.storage.upload.BOTO3_AVAILABLE", True),
                mock.patch(
                    "bos_build.steps.storage.upload.IS_MACOS", return_value=True
                ),
                mock.patch(
                    "bos_build.steps.storage.upload.get_r2_client", return_value=store
                ) as client,
                mock.patch("bos_build.lib.r2.get_r2_client", return_value=store),
            ):
                root = Path(tmp)
                build = _upload_ctx(root, product_id=product, architecture="universal")
                os.environ.update(
                    BROWSEROS_SERVER_RESOURCE_VERSION="0.0.168",
                    BUNDLED_PRODUCT_EXTENSION_VERSION="0.0.161.0",
                    ONBOARDING_RESOURCE_VERSION="0.0.2",
                )
                first = root / f"{prefix}_v1.2.3_arm64.dmg"
                middle = root / f"{prefix}_v1.2.3_universal.dmg"
                last = root / f"{prefix}_v1.2.3_x64.dmg"
                first.write_bytes(b"arm64")
                middle.write_bytes(b"universal")
                last.write_bytes(b"built")
                record_package_evidence(build, first, middle)

                retry = _upload_ctx(root, product_id=product, architecture="universal")
                metadata = {
                    path.name: {
                        "sparkle_signature": "signature",
                        "sparkle_length": path.stat().st_size,
                    }
                    for path in (first, middle, last)
                }
                with self.assertRaisesRegex(
                    ValueError, "Missing or invalid build evidence"
                ):
                    upload_release_artifacts(retry, metadata)
                record_package_evidence(build, last)
                retry.verified_patches_sha = lambda: "d" * 40
                with self.assertRaisesRegex(ValueError, "Build evidence mismatch"):
                    upload_release_artifacts(retry, metadata)
                retry.verified_patches_sha = build.verified_patches_sha
                last.write_bytes(b"swaps")
                with self.assertRaisesRegex(ValueError, "Build evidence mismatch"):
                    upload_release_artifacts(retry, metadata)
                last.write_bytes(b"built")
                with (
                    mock.patch.dict(
                        "os.environ", {"BROWSEROS_BUILD_SOURCE_SHA": "f" * 40}
                    ),
                    self.assertRaisesRegex(ValueError, "Build evidence mismatch"),
                ):
                    upload_release_artifacts(retry, metadata)
                client.assert_not_called()
                self.assertFalse(store.writes)
                self.assertFalse((root / "release.json").exists())

                ok, receipt = upload_release_artifacts(retry, metadata)
                self.assertTrue(ok)
                self.assertEqual(receipt["patches_sha"], build.patches_sha)
                self.assertEqual(
                    receipt["artifacts"]["x64"]["sha256"],
                    hashlib.sha256(b"built").hexdigest(),
                )
                self.assertEqual(
                    [Path(key).name for key, _ in store.writes],
                    [first.name, middle.name, last.name, "release.json"],
                )

    def test_deferred_linux_upload_rejects_partial_registered_pair(self) -> None:
        with (
            tempfile.TemporaryDirectory() as tmp,
            mock.patch("bos_build.steps.storage.upload.IS_MACOS", lambda: False),
            mock.patch("bos_build.steps.storage.upload.IS_WINDOWS", lambda: False),
            mock.patch.dict(
                "os.environ",
                {"BROWSEROS_DEFER_R2_UPLOAD": "1"},
                clear=False,
            ),
        ):
            root = Path(tmp)
            ctx = _upload_ctx(root)
            appimage = root / ctx.get_artifact_name("appimage")
            appimage.write_bytes(b"appimage")
            appimage.chmod(0o755)
            ctx.artifact_registry.add("appimage", appimage)

            with self.assertRaisesRegex(
                LinuxPackagingError,
                "registry is partial",
            ):
                upload_release_artifacts(ctx)

    def test_deferred_linux_upload_uses_only_the_registered_exact_pair(self) -> None:
        with (
            tempfile.TemporaryDirectory() as tmp,
            mock.patch("bos_build.steps.storage.upload.IS_MACOS", lambda: False),
            mock.patch("bos_build.steps.storage.upload.IS_WINDOWS", lambda: False),
            mock.patch.dict(
                "os.environ",
                {"BROWSEROS_DEFER_R2_UPLOAD": "1"},
                clear=False,
            ),
        ):
            root = Path(tmp)
            ctx = _upload_ctx(root)
            appimage = root / ctx.get_artifact_name("appimage")
            deb = root / ctx.get_artifact_name("deb")
            appimage.write_bytes(b"registered-appimage")
            appimage.chmod(0o755)
            deb.write_bytes(b"registered-deb")
            (root / "BrowserOS_v1.2.3_old.AppImage").write_bytes(b"stale")
            (root / "BrowserOS_neo_v1.2.3_x64.AppImage").write_bytes(b"sibling")
            ctx.artifact_registry.add("appimage", appimage)
            ctx.artifact_registry.add("deb", deb)
            record_package_evidence(ctx, appimage, deb)

            success, release = upload_release_artifacts(ctx)

        self.assertTrue(success)
        self.assertEqual(set(release["artifacts"]), {"x64_appimage", "x64_deb"})
        self.assertEqual(
            release["artifacts"]["x64_appimage"]["filename"],
            appimage.name,
        )
        self.assertEqual(release["artifacts"]["x64_deb"]["filename"], deb.name)

    def test_deferred_upload_writes_exact_receipt_without_r2_mutation(self) -> None:
        with (
            tempfile.TemporaryDirectory() as tmp,
            mock.patch("bos_build.steps.storage.upload.BOTO3_AVAILABLE", False),
            mock.patch("bos_build.steps.storage.upload.IS_MACOS", lambda: True),
            mock.patch.dict(
                "os.environ",
                {
                    "BROWSEROS_DEFER_R2_UPLOAD": "1",
                    "BROWSEROS_BUILD_SOURCE_SHA": "a" * 40,
                    "BROWSEROS_BUILD_RESERVATION_SHA": "b" * 40,
                },
                clear=False,
            ),
            mock.patch("bos_build.steps.storage.upload.get_r2_client") as get_client,
            mock.patch(
                "bos_build.steps.storage.upload.upload_file_to_r2"
            ) as upload_file,
        ):
            root = Path(tmp)
            filename = "BrowserOS_v1.2.3_arm64.dmg"
            (root / filename).write_bytes(b"signed-dmg")
            ctx = _upload_ctx(root, architecture="arm64")
            record_package_evidence(ctx, root / filename)

            preflight(["upload"], ctx=ctx)
            success, release = upload_release_artifacts(
                ctx,
                {filename: {"sparkle_signature": "SIG==", "sparkle_length": 10}},
            )
            persisted = json.loads((root / "release.json").read_text(encoding="utf-8"))

        self.assertTrue(success)
        self.assertEqual(release["reservation_sha"], "b" * 40)
        self.assertEqual(persisted, release)
        get_client.assert_not_called()
        upload_file.assert_not_called()

    def test_release_json_records_actions_provenance(self) -> None:
        with (
            tempfile.TemporaryDirectory() as tmp,
            mock.patch.dict(
                "os.environ",
                {
                    "GITHUB_SHA": "a" * 40,
                    "GITHUB_RUN_ID": "30418029456",
                    "GITHUB_RUN_ATTEMPT": "2",
                },
                clear=False,
            ),
        ):
            release = generate_release_json(
                _upload_ctx(Path(tmp)),
                [{"filename": "BrowserOS_v1.2.3_x64.AppImage", "size": 12}],
                "linux",
            )

        self.assertEqual(release["source_sha"], "a" * 40)
        self.assertEqual(release["workflow_run_id"], "30418029456")
        self.assertEqual(release["workflow_run_attempt"], "2")
        self.assertEqual(
            release["artifacts"]["x64_appimage"]["workflow_run_attempt"], "2"
        )

    def test_release_json_uses_explicit_build_source_sha(self) -> None:
        with (
            tempfile.TemporaryDirectory() as tmp,
            mock.patch.dict(
                "os.environ",
                {
                    "BROWSEROS_BUILD_SOURCE_SHA": "b" * 40,
                    "GITHUB_SHA": "a" * 40,
                },
                clear=False,
            ),
        ):
            release = generate_release_json(
                _upload_ctx(Path(tmp)),
                [{"filename": "BrowserOS_v1.2.3_x64.AppImage", "size": 12}],
                "linux",
            )

        self.assertEqual(release["source_sha"], "b" * 40)
        self.assertEqual(release["patches_sha"], "c" * 40)

    def test_published_release_json_records_exact_component_versions(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            ctx = _upload_ctx(Path(tmp))
            os.environ.update(
                BROWSEROS_SERVER_RESOURCE_VERSION="0.0.129",
                BUNDLED_PRODUCT_EXTENSION_VERSION="0.0.125.0",
                ONBOARDING_RESOURCE_VERSION="0.0.15",
            )

            release = generate_release_json(
                ctx,
                [{"filename": "BrowserOS_v1.2.3_x64.AppImage", "size": 12}],
                "linux",
            )

        self.assertEqual(
            release["component_versions"],
            {
                "server": "0.0.129",
                "agent": "0.0.125.0",
                "app-onboard": "0.0.15",
            },
        )

    def test_browserclaw_release_json_records_its_exact_components(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            ctx = _upload_ctx(Path(tmp), product_id="browserclaw")
            os.environ.update(
                BROWSERCLAW_SERVER_RESOURCE_VERSION="0.0.29",
                BUNDLED_PRODUCT_EXTENSION_VERSION="0.2.2.0",
                ONBOARDING_RESOURCE_VERSION="0.0.15",
            )

            release = generate_release_json(
                ctx,
                [{"filename": "BrowserOS_neo_v1.2.3_x64.AppImage", "size": 12}],
                "linux",
            )

        self.assertEqual(
            release["component_versions"],
            {
                "claw-server-rust": "0.0.29",
                "browserclaw": "0.2.2.0",
                "claw-onboard": "0.0.15",
            },
        )

    def test_source_release_json_uses_candidate_provenance_not_github_sha(self) -> None:
        with (
            tempfile.TemporaryDirectory() as tmp,
            mock.patch.dict("os.environ", {"GITHUB_SHA": "9" * 40}, clear=False),
        ):
            ctx = _upload_ctx(Path(tmp))
            ctx.resource_mode = "source"
            ctx.source_sha = "2" * 40
            manifest = PreparedResourcesManifest(
                product="browseros",
                parent_sha="1" * 40,
                source_sha="2" * 40,
                browser_version="1.2.3",
                component_versions={
                    "server": "0.0.128",
                    "agent": "0.0.116.0",
                    "app-onboard": "0.0.12",
                },
                files={},
            )
            ctx.artifact_registry.add("prepared_resources", manifest)

            release = generate_release_json(
                ctx,
                [{"filename": "BrowserOS_v1.2.3_x64.AppImage", "size": 12}],
                "linux",
            )

        self.assertEqual(release["source_sha"], "2" * 40)
        self.assertEqual(release["patches_sha"], "c" * 40)
        self.assertEqual(release["parent_sha"], "1" * 40)
        self.assertEqual(release["component_versions"], manifest.component_versions)
        self.assertEqual(release["common_manifest_digest"], manifest.digest())

    def test_linux_x64_artifacts_use_x64_keys(self) -> None:
        self.assertEqual(
            _get_artifact_key("BrowserOS_v1.2.3_x64.AppImage", "linux"),
            "x64_appimage",
        )
        self.assertEqual(
            _get_artifact_key("BrowserOS_v1.2.3_amd64.deb", "linux"),
            "x64_deb",
        )

    def test_linux_arm64_artifacts_use_arm64_keys(self) -> None:
        self.assertEqual(
            _get_artifact_key("BrowserOS_v1.2.3_arm64.AppImage", "linux"),
            "arm64_appimage",
        )
        self.assertEqual(
            _get_artifact_key("BrowserOS_v1.2.3_arm64.deb", "linux"),
            "arm64_deb",
        )
        self.assertEqual(
            _get_artifact_key("BrowserOS_v1.2.3_aarch64.deb", "linux"),
            "arm64_deb",
        )

    def test_windows_installer_artifacts_use_arch_keys(self) -> None:
        self.assertEqual(
            _get_artifact_key("BrowserOS_v1.2.3_x64_installer.exe", "win"),
            "x64_installer",
        )
        self.assertEqual(
            _get_artifact_key("BrowserOS_v1.2.3_x64_installer.zip", "win"),
            "x64_zip",
        )
        self.assertEqual(
            _get_artifact_key("BrowserOS_v1.2.3_arm64_installer.exe", "win"),
            "arm64_installer",
        )
        self.assertEqual(
            _get_artifact_key("BrowserOS_v1.2.3_arm64_installer.zip", "win"),
            "arm64_zip",
        )

    def test_upload_attaches_macos_dmg_signature_metadata_by_filename(self) -> None:
        with (
            tempfile.TemporaryDirectory() as tmp,
            mock.patch("bos_build.steps.storage.upload.BOTO3_AVAILABLE", True),
            mock.patch("bos_build.steps.storage.upload.IS_MACOS", lambda: True),
            mock.patch("bos_build.steps.storage.upload.IS_WINDOWS", lambda: False),
            mock.patch(
                "bos_build.steps.storage.upload.get_r2_client",
                return_value=_ReleaseStore(),
            ),
        ):
            dist_dir = Path(tmp)
            dmg_name = "BrowserOS_v1.2.3_arm64.dmg"
            (dist_dir / dmg_name).write_bytes(b"dmg")
            ctx = _upload_ctx(dist_dir, architecture="arm64")
            record_package_evidence(ctx, dist_dir / dmg_name)

            success, release = upload_release_artifacts(
                ctx,
                {dmg_name: {"sparkle_signature": "SIG==", "sparkle_length": 3}},
            )

        self.assertTrue(success)
        artifact = release["artifacts"]["arm64"]
        self.assertEqual(artifact["filename"], dmg_name)
        self.assertEqual(artifact["sparkle_signature"], "SIG==")
        self.assertEqual(artifact["sparkle_length"], 3)
        self.assertEqual(artifact["sha256"], hashlib.sha256(b"dmg").hexdigest())
        self.assertEqual(ctx.artifact_registry.get("release_metadata"), release)

    def test_upload_filters_macos_artifacts_to_context_product(self) -> None:
        cases = [
            (
                "browserclaw",
                "BrowserOS_neo_v1.2.3_arm64.dmg",
                "BrowserOS_v1.2.3_arm64.dmg",
            ),
            (
                "browseros",
                "BrowserOS_v1.2.3_arm64.dmg",
                "BrowserOS_neo_v1.2.3_arm64.dmg",
            ),
        ]

        for product_id, selected_name, stale_name in cases:
            store = _ReleaseStore()
            with (
                self.subTest(product_id=product_id),
                tempfile.TemporaryDirectory() as tmp,
                mock.patch("bos_build.steps.storage.upload.BOTO3_AVAILABLE", True),
                mock.patch("bos_build.steps.storage.upload.IS_MACOS", lambda: True),
                mock.patch("bos_build.steps.storage.upload.IS_WINDOWS", lambda: False),
                mock.patch(
                    "bos_build.steps.storage.upload.get_r2_client", return_value=store
                ),
                mock.patch("bos_build.lib.r2.get_r2_client", return_value=store),
            ):
                dist_dir = Path(tmp)
                (dist_dir / selected_name).write_bytes(b"selected")
                (dist_dir / stale_name).write_bytes(b"stale")
                ctx = _upload_ctx(dist_dir, product_id=product_id, architecture="arm64")
                record_package_evidence(ctx, dist_dir / selected_name)

                success, release = upload_release_artifacts(
                    ctx,
                    {
                        selected_name: {
                            "sparkle_signature": "SIG==",
                            "sparkle_length": 8,
                        }
                    },
                )

                self.assertTrue(success)
                self.assertEqual(
                    release["artifacts"]["arm64"]["filename"], selected_name
                )
                path = f"releases/{product_id}/1.2.3/macos/"
                self.assertEqual(
                    list(store.objects), [path + selected_name, path + "release.json"]
                )

    def test_upload_keeps_same_product_macos_arch_artifacts(self) -> None:
        with (
            tempfile.TemporaryDirectory() as tmp,
            mock.patch("bos_build.steps.storage.upload.BOTO3_AVAILABLE", True),
            mock.patch("bos_build.steps.storage.upload.IS_MACOS", lambda: True),
            mock.patch("bos_build.steps.storage.upload.IS_WINDOWS", lambda: False),
            mock.patch(
                "bos_build.steps.storage.upload.get_r2_client", return_value=object()
            ),
            mock.patch(
                "bos_build.steps.storage.upload.get_release_json", return_value=None
            ),
            mock.patch(
                "bos_build.steps.storage.upload.update_json_in_r2",
                side_effect=_first_receipt_write,
            ) as update_receipt,
            mock.patch(
                "bos_build.steps.storage.upload.upload_file_to_r2",
                return_value=True,
            ) as upload_file,
        ):
            dist_dir = Path(tmp)
            product_names = [
                "BrowserOS_neo_v1.2.3_arm64.dmg",
                "BrowserOS_neo_v1.2.3_x64.dmg",
                "BrowserOS_neo_v1.2.3_universal.dmg",
            ]
            for name in product_names:
                (dist_dir / name).write_bytes(name.encode())
            (dist_dir / "BrowserOS_v1.2.3_arm64.dmg").write_bytes(b"stale")
            ctx = _upload_ctx(dist_dir, product_id="browserclaw")
            record_package_evidence(ctx, *(dist_dir / name for name in product_names))

            success, release = upload_release_artifacts(ctx)

        self.assertTrue(success)
        self.assertEqual(set(release["artifacts"]), {"arm64", "x64", "universal"})
        self.assertEqual(
            {artifact["filename"] for artifact in release["artifacts"].values()},
            set(product_names),
        )
        uploaded_names = [
            Path(call.args[1]).name for call in upload_file.call_args_list
        ]
        self.assertEqual(uploaded_names, sorted(product_names))
        self.assertEqual(
            update_receipt.call_args.args[1],
            "releases/browserclaw/1.2.3/macos/release.json",
        )

    def test_merge_release_metadata_preserves_existing_artifacts(self) -> None:
        existing = {
            "platform": "linux",
            "version": "1.2.3",
            "build_date": "old",
            "artifacts": {
                "x64_appimage": {"filename": "BrowserOS_v1.2.3_x64.AppImage"},
                "x64_deb": {"filename": "BrowserOS_v1.2.3_amd64.deb"},
            },
        }
        new = {
            "platform": "linux",
            "version": "1.2.3",
            "build_date": "new",
            "artifacts": {
                "arm64_appimage": {"filename": "BrowserOS_v1.2.3_arm64.AppImage"},
                "arm64_deb": {"filename": "BrowserOS_v1.2.3_arm64.deb"},
            },
        }

        merged = merge_release_metadata(existing, new)

        self.assertEqual(merged["build_date"], "new")
        self.assertEqual(
            sorted(merged["artifacts"]),
            ["arm64_appimage", "arm64_deb", "x64_appimage", "x64_deb"],
        )

    def test_merge_release_metadata_overwrites_matching_artifact_keys(self) -> None:
        existing = {
            "platform": "linux",
            "version": "1.2.3",
            "artifacts": {
                "x64_appimage": {"filename": "old.AppImage", "size": 1},
            },
        }
        new = {
            "platform": "linux",
            "version": "1.2.3",
            "artifacts": {
                "x64_appimage": {"filename": "new.AppImage", "size": 2},
            },
        }

        merged = merge_release_metadata(existing, new)

        self.assertEqual(
            merged["artifacts"]["x64_appimage"]["filename"], "new.AppImage"
        )
        self.assertEqual(merged["artifacts"]["x64_appimage"]["size"], 2)

    def test_merge_release_metadata_keeps_existing_signature_fields(self) -> None:
        existing = {
            "source_sha": "same",
            "artifacts": {
                "arm64": {
                    "filename": "BrowserOS_v1.2.3_arm64.dmg",
                    "sparkle_signature": "SIG==",
                    "sparkle_length": 3,
                }
            },
        }
        new = {
            "source_sha": "same",
            "artifacts": {
                "arm64": {
                    "filename": "BrowserOS_v1.2.3_arm64.dmg",
                    "size": 3,
                    "sha256": "a" * 64,
                }
            },
        }

        merged = merge_release_metadata(existing, new)

        self.assertEqual(merged["artifacts"]["arm64"]["sparkle_signature"], "SIG==")
        self.assertEqual(merged["artifacts"]["arm64"]["sha256"], "a" * 64)

    def test_merge_release_metadata_replaces_an_earlier_run(self) -> None:
        existing = {
            "source_sha": "old",
            "workflow_run_id": "1",
            "workflow_run_attempt": "1",
            "artifacts": {"arm64_deb": {"filename": "stale.deb"}},
        }
        new = {
            "source_sha": "new",
            "workflow_run_id": "2",
            "workflow_run_attempt": "1",
            "artifacts": {"x64_deb": {"filename": "current.deb"}},
        }

        merged = merge_release_metadata(existing, new)

        self.assertEqual(merged, new)
        self.assertNotIn("arm64_deb", merged["artifacts"])

    def test_merge_release_metadata_replaces_an_earlier_attempt(self) -> None:
        existing = {
            "source_sha": "same",
            "workflow_run_id": "2",
            "workflow_run_attempt": "1",
            "artifacts": {"arm64_deb": {"filename": "stale.deb"}},
        }
        new = {
            "source_sha": "same",
            "workflow_run_id": "2",
            "workflow_run_attempt": "2",
            "artifacts": {"x64_deb": {"filename": "current.deb"}},
        }

        merged = merge_release_metadata(existing, new)

        self.assertEqual(merged, new)

    def test_linux_architecture_retry_preserves_successful_sibling_provenance(
        self,
    ) -> None:
        identity = {
            "product": "browserclaw",
            "platform": "linux",
            "version": "1.2.3",
            "source_sha": "a" * 40,
            "patches_sha": "c" * 40,
            "workflow_run_id": "123",
            "component_versions": {
                "claw-server-rust": "0.0.68",
                "browserclaw": "0.2.30",
                "claw-onboard": "0.1.0",
            },
        }
        x64 = {
            **identity,
            "workflow_run_attempt": "1",
            "artifacts": {
                "x64_appimage": {"filename": "neo_x64.AppImage"},
                "x64_deb": {"filename": "neo_amd64.deb"},
            },
        }
        arm64 = {
            **identity,
            "workflow_run_attempt": "2",
            "artifacts": {
                "arm64_appimage": {"filename": "neo_arm64.AppImage"},
                "arm64_deb": {"filename": "neo_arm64.deb"},
            },
        }

        mixed = merge_release_metadata(x64, arm64)
        self.assertEqual(
            set(mixed["artifacts"]),
            {
                "x64_appimage",
                "x64_deb",
                "arm64_appimage",
                "arm64_deb",
            },
        )
        self.assertNotIn("workflow_run_attempt", mixed)
        self.assertEqual(mixed["artifacts"]["x64_deb"]["workflow_run_attempt"], "1")
        self.assertEqual(mixed["artifacts"]["arm64_deb"]["workflow_run_attempt"], "2")

        # Rebuilding both architectures in one new attempt restores a truthful
        # platform-level attempt; a mixed receipt must not invent one.
        arm64["workflow_run_attempt"] = "3"
        x64["workflow_run_attempt"] = "3"
        mixed = merge_release_metadata(mixed, arm64)
        self.assertNotIn("workflow_run_attempt", mixed)
        current = merge_release_metadata(mixed, x64)
        self.assertEqual(current["workflow_run_attempt"], "3")
        self.assertEqual(
            {
                artifact["workflow_run_attempt"]
                for artifact in current["artifacts"].values()
            },
            {"3"},
        )

        # Architecture retries may cross attempts, never release identities.
        for field, changed in (
            ("source_sha", "b" * 40),
            ("patches_sha", "b" * 40),
            ("patches_sha", None),
            ("workflow_run_id", "456"),
            ("component_versions", {"claw-server-rust": "0.0.69"}),
        ):
            with self.subTest(field=field):
                foreign = {**arm64, field: changed}
                self.assertEqual(merge_release_metadata(x64, foreign), foreign)

        for versions in (None, {}, {"claw-server-rust": "0.0.68"}):
            with self.subTest(unpinned_versions=versions):
                before = {
                    **x64,
                    "workflow_run_attempt": "1",
                    "component_versions": versions,
                }
                after = {
                    **arm64,
                    "workflow_run_attempt": "2",
                    "component_versions": versions,
                }
                self.assertEqual(merge_release_metadata(before, after), after)

        for name in identity["component_versions"]:
            for alias in ("latest", "alpha", "../latest"):
                with self.subTest(name=name, alias=alias):
                    versions = {**identity["component_versions"], name: alias}
                    before = {
                        **x64,
                        "workflow_run_attempt": "1",
                        "component_versions": versions,
                    }
                    after = {
                        **arm64,
                        "workflow_run_attempt": "2",
                        "component_versions": versions,
                    }
                    self.assertEqual(merge_release_metadata(before, after), after)


if __name__ == "__main__":
    unittest.main()
