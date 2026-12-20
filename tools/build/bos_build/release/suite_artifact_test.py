#!/usr/bin/env python3
"""Immutable suite browser artifact publication tests."""

import hashlib
import io
import json
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path

from bos_build.release.suite_artifact import (
    R2ImmutableObjectBackend,
    publish_suite_browser_artifact,
)
from bos_build.release.suite_test import suite_record, product_record


class _PreconditionFailed(Exception):
    response = {
        "Error": {"Code": "PreconditionFailed"},
        "ResponseMetadata": {"HTTPStatusCode": 412},
    }


class _FakeR2Client:
    def __init__(self) -> None:
        self.objects: dict[str, tuple[bytes, dict[str, str]]] = {}
        self.puts: list[str] = []

    def put_object(self, *, Bucket, Key, Body, Metadata, IfNoneMatch, **kwargs):
        del Bucket, kwargs
        if IfNoneMatch != "*":
            raise AssertionError("immutable upload requires IfNoneMatch")
        if Key in self.objects:
            raise _PreconditionFailed
        self.objects[Key] = (bytes(Body), dict(Metadata))
        self.puts.append(Key)

    def get_object(self, *, Bucket, Key):
        del Bucket
        content, metadata = self.objects[Key]
        return {"Body": io.BytesIO(content), "Metadata": dict(metadata)}


def _write_artifact(root: Path, *, product: str = "browseros") -> None:
    record = suite_record()
    filename = (
        f"BrowserOS_v{record.browser_version}_arm64.dmg"
        if product == "browseros"
        else f"BrowserOS_neo_v{record.browser_version}_arm64.dmg"
    )
    content = f"signed-{product}".encode()
    components = (
        {
            "server": record.component_versions["server"],
            "agent": record.component_versions["agent"],
            "app-onboard": record.component_versions["app-onboard"],
        }
        if product == "browseros"
        else {
            "claw-server-rust": record.component_versions["claw-server-rust"],
            "browserclaw": record.component_versions["browserclaw"],
            "claw-onboard": record.component_versions["claw-onboard"],
        }
    )
    (root / filename).write_bytes(content)
    base_url = f"https://cdn.browseros.com/releases/{product}/{record.browser_version}"
    (root / "release.json").write_text(
        json.dumps(
            {
                "product": product,
                "platform": "macos",
                "version": record.browser_version,
                "source_sha": record.source_sha,
                "reservation_sha": record.reservation_sha,
                "component_versions": components,
                "artifacts": {
                    "arm64": {
                        "filename": filename,
                        "url": f"{base_url}/macos/{filename}",
                        "size": len(content),
                        "sha256": hashlib.sha256(content).hexdigest(),
                        "sparkle_signature": "signature",
                        "sparkle_length": len(content),
                    }
                },
            },
            indent=2,
        ),
        encoding="utf-8",
    )


class SuiteArtifactPublicationTest(unittest.TestCase):
    def test_only_the_validated_receipt_is_published(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write_artifact(root)
            path = root / "release.json"
            validated = path.read_bytes()

            class ReceiptSwap(_FakeR2Client):
                def put_object(self, **kwargs):
                    if kwargs["Key"].endswith(".dmg"):
                        path.write_bytes(validated.replace(b"https://", b"http://"))
                    super().put_object(**kwargs)

            client = ReceiptSwap()
            published = publish_suite_browser_artifact(
                product_record("browseros", state="merged"),
                "browseros", root, R2ImmutableObjectBackend(client, "bucket"),
            )
            self.assertEqual(client.objects[published.receipt_key][0], validated)

    def test_rejects_invalid_deferred_artifacts_before_any_write(self):
        record = product_record("browseros", state="merged")
        for case in ("http", "x64", "mixed", "wrong_url", "signature", "length"):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                _write_artifact(root)
                receipt = root / "release.json"
                document = json.loads(receipt.read_bytes())
                artifact = document["artifacts"]["arm64"]
                arm = root / artifact["filename"]
                x64 = root / arm.name.replace("_arm64", "_x64")
                if case == "http":
                    artifact["url"] = artifact["url"].replace("https:", "http:")
                elif case == "x64":
                    arm.rename(x64)
                    artifact["filename"] = x64.name
                    artifact["url"] = artifact["url"].replace(arm.name, x64.name)
                elif case == "mixed":
                    x64.write_bytes(b"signed-x64")
                elif case == "wrong_url":
                    artifact["url"] = artifact["url"].replace(arm.name, x64.name)
                elif case == "signature":
                    artifact["sparkle_signature"] = " "
                elif case == "length":
                    artifact["sparkle_length"] = float(artifact["size"])
                receipt.write_text(json.dumps(document))
                client = _FakeR2Client()
                with self.assertRaises(ValueError):
                    publish_suite_browser_artifact(
                        record, "browseros", root, R2ImmutableObjectBackend(client, "bucket")
                    )
                self.assertEqual(client.puts, [])

    def test_identical_retry_verifies_objects_without_overwriting(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            _write_artifact(root)
            client = _FakeR2Client()
            backend = R2ImmutableObjectBackend(client, "bucket")
            record = replace(suite_record(state="merged"), draft=False)

            first = publish_suite_browser_artifact(record, "browseros", root, backend)
            second = publish_suite_browser_artifact(record, "browseros", root, backend)

        self.assertEqual(first, second)
        self.assertEqual(client.puts, [first.artifact_key, first.receipt_key])

    def test_conflicting_versioned_bytes_fail_without_overwrite(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            _write_artifact(root)
            client = _FakeR2Client()
            backend = R2ImmutableObjectBackend(client, "bucket")
            record = replace(suite_record(state="merged"), draft=False)
            publication = publish_suite_browser_artifact(
                record, "browseros", root, backend
            )
            original = client.objects[publication.artifact_key]
            client.objects[publication.artifact_key] = (
                b"conflicting-public-bytes",
                original[1],
            )

            with self.assertRaisesRegex(RuntimeError, "conflicts"):
                publish_suite_browser_artifact(record, "browseros", root, backend)

        self.assertEqual(
            client.puts, [publication.artifact_key, publication.receipt_key]
        )

    def test_receipt_must_match_merged_transaction(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            _write_artifact(root, product="browserclaw")
            record = replace(suite_record(state="merged"), draft=False)
            receipt_path = root / "release.json"
            receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
            receipt["reservation_sha"] = "f" * 40
            receipt_path.write_text(json.dumps(receipt), encoding="utf-8")

            with self.assertRaisesRegex(ValueError, "reservation_sha"):
                publish_suite_browser_artifact(
                    record,
                    "browserclaw",
                    root,
                    R2ImmutableObjectBackend(_FakeR2Client(), "bucket"),
                )

    def test_product_transaction_cannot_publish_sibling_artifact(self):
        for product, sibling in (
            ("browseros", "browserclaw"),
            ("browserclaw", "browseros"),
        ):
            with (
                self.subTest(product=product),
                tempfile.TemporaryDirectory() as temp_dir,
            ):
                root = Path(temp_dir)
                _write_artifact(root, product=product)
                record = product_record(product, state="merged")
                client = _FakeR2Client()
                backend = R2ImmutableObjectBackend(client, "bucket")
                with self.assertRaisesRegex(ValueError, "Unknown suite product"):
                    publish_suite_browser_artifact(record, sibling, root, backend)
                self.assertEqual(client.puts, [])
                publication = publish_suite_browser_artifact(
                    record, product, root, backend
                )
                self.assertEqual(publication.product, product)


if __name__ == "__main__":
    unittest.main()
