"""Check the exact files exposed to upload-artifact, including --no-upload builds."""

import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from ..core.context import Context
from ..core.products import get_product_descriptor
from ..steps.package.evidence import record_package_evidence


class MacOSArtifactsTest(unittest.TestCase):
    def test_actions_only_receives_the_complete_verified_set_for_this_product(self):
        from .macos_artifacts import main

        for product, arch, mode in (
            ("browseros", "universal", "published"),
            ("browserclaw", "arm64", "published"),
            ("browseros", "universal", "source"),
        ):
            with (
                self.subTest(product=product, arch=arch, mode=mode),
                tempfile.TemporaryDirectory() as tmp,
            ):
                root = Path(tmp)
                output = root / "out"
                env = {
                    "BROWSEROS_RELEASES_DIR": str(root / product),
                    "BROWSEROS_BUILD_SOURCE_SHA": "a" * 40,
                    "PATCHES_SHA": "b" * 40,
                    "GITHUB_OUTPUT": str(output),
                    "RESOURCE_MODE": mode,
                    "ARCH": arch,
                }
                with mock.patch.dict(os.environ, env, clear=True):
                    ctx = Context(
                        product=get_product_descriptor(product),
                        artifact_only=True,
                        resource_mode=mode,
                        source_sha=env["BROWSEROS_BUILD_SOURCE_SHA"],
                        patches_sha=env["PATCHES_SHA"],
                    )
                    ctx.verified_patches_sha = lambda: ctx.patches_sha
                    dist = ctx.get_dist_dir()
                    self.assertEqual(dist, root / product / ctx.get_semantic_version())
                    dist.mkdir(parents=True)
                    (dist / "stale.dmg").touch()
                    paths = []
                    for target in (
                        ("arm64", "x64", "universal")
                        if arch == "universal"
                        else (arch,)
                    ):
                        name = ctx.product.artifact_filename(
                            "dmg", ctx.get_semantic_version(), target
                        )
                        path = dist / name
                        path.write_bytes(b"valid")
                        paths.append(path)
                        with self.assertRaises(ValueError):
                            main(product)
                        self.assertFalse(output.exists())
                        record_package_evidence(ctx, path)
                    paths[0].write_bytes(b"changed")
                    with self.assertRaises(ValueError):
                        main(product)
                    self.assertFalse(output.exists())
                    paths[0].write_bytes(b"valid")
                    main(product)
                    self.assertEqual(
                        output.read_text().splitlines(),
                        [product + "<<DMGS", *map(str, paths), "DMGS"],
                    )
