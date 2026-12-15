#!/usr/bin/env python3
"""Tests for feature registry IO helpers."""

import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from typing import cast

import yaml

from bos_build.core.context import Context
from bos_build.patchkit.features_io import (
    add_files_to_feature,
    canonical_features_path,
    load_features_yaml,
    patch_backed_features,
    save_features_yaml,
)


class FeaturesIOTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.features_file = canonical_features_path(self.root)

    def test_registry_keeps_boolean_flags_without_changing_other_yaml_readers(self):
        self.features_file.parent.mkdir(parents=True)
        for tag in ("", "!!str ", "!!bool "):
            with self.subTest(tag=tag):
                self.features_file.write_text(
                    f"features:\n  off: {{store: {tag}false}}\n"
                    f"  on: {{store: {tag}true}}\n"
                )
                features = load_features_yaml(self.features_file)["features"]
                self.assertIs(features["off"]["store"], False)
                self.assertIs(features["on"]["store"], True)
                self.assertEqual(list(patch_backed_features(features)), ["on"])
        self.assertEqual(yaml.safe_load("off: yes"), {False: True})

    def test_tagged_empty_bodies_and_invalid_store_flags_are_rejected(self):
        self.features_file.parent.mkdir(parents=True)
        for body in (
            "!!null ''",
            '!!null ""',
            "{store: !!bool off}",
            "{store: !!bool 'false'}",
        ):
            with self.subTest(body=body):
                self.features_file.write_text(f"features:\n  synthetic: {body}\n")
                with self.assertRaisesRegex(ValueError, "feature #1"):
                    load_features_yaml(self.features_file)

    def test_registry_keeps_safe_loader_and_redacted_errors(self):
        self.features_file.parent.mkdir(parents=True)
        for tag in ("!unknown", "!!bool", "!!timestamp"):
            with self.subTest(tag=tag):
                self.features_file.write_text(f"features: {tag} synthetic-marker\n")
                with self.assertRaises(ValueError) as caught:
                    load_features_yaml(self.features_file)
                self.assertIn("line 1, column 11", str(caught.exception))
                self.assertNotIn("synthetic-marker", str(caught.exception))
                self.assertIsNone(caught.exception.__context__)

    def _ctx(self) -> Context:
        return cast(
            Context,
            SimpleNamespace(get_features_yaml_path=lambda: self.features_file),
        )

    def test_round_trip(self):
        data = {
            "version": "1.0",
            "features": {"foo": {"description": "d", "files": ["a.cc"]}},
        }
        save_features_yaml(self.features_file, data)
        self.assertEqual(load_features_yaml(self.features_file), data)

    def test_add_files_creates_feature(self):
        save_features_yaml(self.features_file, {"version": "1.0", "features": {}})

        added = add_files_to_feature(self._ctx(), "foo", "desc", ["a.cc", "b.cc"])

        self.assertEqual(added, 2)
        data = load_features_yaml(self.features_file)
        self.assertEqual(data["features"]["foo"]["files"], ["a.cc", "b.cc"])
        self.assertEqual(data["features"]["foo"]["description"], "desc")

    def test_add_files_skips_duplicates(self):
        save_features_yaml(
            self.features_file,
            {
                "version": "1.0",
                "features": {"foo": {"description": "d", "files": ["a.cc"]}},
            },
        )

        added = add_files_to_feature(self._ctx(), "foo", "d", ["a.cc", "b.cc"])

        self.assertEqual(added, 1)
        data = load_features_yaml(self.features_file)
        self.assertEqual(sorted(data["features"]["foo"]["files"]), ["a.cc", "b.cc"])

    def test_patch_backed_features_skips_store_false(self):
        features = {
            "resources": {
                "store": False,
                "description": "resource: generated output",
                "files": ["chrome/generated.txt"],
            },
            "patches": {"description": "feat: patch", "files": ["chrome/a.cc"]},
            "default-store": {"description": "fix: default", "files": ["chrome/b.cc"]},
        }

        self.assertEqual(
            list(patch_backed_features(features)),
            ["patches", "default-store"],
        )


if __name__ == "__main__":
    unittest.main()
