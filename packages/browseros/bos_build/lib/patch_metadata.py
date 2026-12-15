"""Read private patch metadata without copying source excerpts into job logs."""

from pathlib import Path
from typing import Any

import yaml
from yaml.constructor import ConstructorError
from yaml.nodes import MappingNode, Node, ScalarNode

_BOOL_TAG = "tag:yaml.org,2002:bool"


def _blank(node: Node) -> bool:
    """An omitted YAML value is distinct from an explicit null in bpatch."""
    return (
        isinstance(node, ScalarNode)
        and node.tag == "tag:yaml.org,2002:null"
        and node.style is None
        and node.value == ""
    )


class _FeatureRegistryLoader(yaml.SafeLoader):
    """Match bpatch's string keys and optional structs only for feature registries."""

    def get_single_data(self) -> Any:
        root = self.get_single_node()
        if root is None or _blank(root):
            return {}
        if isinstance(root, MappingNode):
            for field, entries in root.value:
                if field.value == "features" and isinstance(entries, MappingNode):
                    entries.value = [
                        self._feature_pair(name, spec) for name, spec in entries.value
                    ]
        return self.construct_document(root)

    def _feature_pair(self, name: Node, spec: Node) -> tuple[Node, Node]:
        # bpatch writes unquoted names. Preserve spelling before constructing
        # the dict, when e.g. 01 and 1 would collide. A fresh key node keeps
        # aliases of the same scalar in value positions independently typed.
        if isinstance(name, ScalarNode) and name.tag in self.yaml_constructors:
            name = ScalarNode(self.DEFAULT_SCALAR_TAG, name.value)
        if _blank(spec):
            spec = MappingNode(self.DEFAULT_MAPPING_TAG, [])
        elif isinstance(spec, MappingNode):
            for i, (field, flag) in enumerate(spec.value):
                if field.value != "store" or not isinstance(flag, ScalarNode):
                    continue
                if flag.tag not in (self.DEFAULT_SCALAR_TAG, _BOOL_TAG):
                    continue
                # bpatch reads the plain boolean spelling even with !!str.
                # A tag cannot turn quoted text or "off" into a boolean.
                implicit = (flag.style is None, False)
                tag = self.resolve(ScalarNode, flag.value, implicit)
                if tag != _BOOL_TAG:
                    tag = self.DEFAULT_SCALAR_TAG
                if tag != flag.tag:
                    spec.value[i] = field, ScalarNode(tag, flag.value, style=flag.style)
        return name, spec

    def resolve(self, kind, value, implicit):
        # Only true/false are boolean store flags in bpatch.
        tag = super().resolve(kind, value, implicit)
        if tag == _BOOL_TAG and value.lower() not in ("true", "false"):
            return self.DEFAULT_SCALAR_TAG
        return tag

    def construct_object(self, node, deep=False):
        # Explicit tags can bypass scalar resolution. PyYAML can raise a
        # KeyError containing the input for !!bool or an AttributeError for
        # !!timestamp. Send only the node location to the diagnostic handler.
        try:
            return super().construct_object(node, deep=deep)
        except (LookupError, AttributeError, ValueError, OverflowError):
            raise ConstructorError(
                problem="Invalid registry value", problem_mark=node.start_mark
            ) from None


def read_patch_text(path: Path) -> str:
    """Report unreadable metadata by file and offset without echoing bad bytes."""
    try:
        return path.read_text(encoding="utf-8")
    except UnicodeDecodeError as exc:
        message = f"Invalid UTF-8 in {path} at byte {exc.start}"
    except OSError as exc:
        message = f"Cannot read {path}: {exc.strerror}"
    raise ValueError(message)


def load_patch_yaml(path: Path, *, feature_registry: bool = False) -> Any:
    """Keep the parser's location, never its snippet or the raw exception chain."""
    text = read_patch_text(path)
    try:
        if feature_registry:
            return yaml.load(text, Loader=_FeatureRegistryLoader)
        return yaml.safe_load(text)
    except (yaml.YAMLError, ValueError, OverflowError) as exc:
        # PyYAML marked errors retain the input buffer. Even formatting the
        # exception as a string can disclose the surrounding private lines.
        mark = getattr(exc, "problem_mark", None) or getattr(exc, "context_mark", None)
        location = ""
        if mark is not None:
            location = f" at line {mark.line + 1}, column {mark.column + 1}"
        elif (position := getattr(exc, "position", None)) is not None:
            location = f" at character {position + 1}"
    # Raising outside the handler also keeps the parser out of __context__.
    raise ValueError(f"Invalid YAML in {path}{location}")


def load_feature_registry(path: Path) -> dict:
    """Validate one canonical bpatch registry before filtering or editing it.

    bpatch treats omitted and null features/files as empty. Other falsy
    values are shape errors, including on entries marked store: false.
    """
    data = load_patch_yaml(path, feature_registry=True)
    if not isinstance(data, dict):
        raise ValueError(f"{path}: top level must be a mapping")
    if data.get("features") is None:
        data["features"] = {}
    features = data["features"]
    if not isinstance(features, dict):
        raise ValueError(f"{path}: 'features' must be a mapping")
    for index, (name, spec) in enumerate(features.items(), 1):
        # A malformed key can contain private text. Report its position only.
        location = f"{path}: feature #{index}"
        if not isinstance(name, str):
            raise ValueError(f"{location} name must be a string")
        if not isinstance(spec, dict):
            raise ValueError(f"{location} must be a mapping with description/files")
        if spec.get("store") is not None and not isinstance(spec["store"], bool):
            raise ValueError(f"{location} store must be a boolean")
        if spec.get("files") is None:
            spec["files"] = []
        files = spec["files"]
        if not isinstance(files, list) or not all(
            isinstance(item, str) for item in files
        ):
            raise ValueError(f"{location} files must be a list of paths")
    return data
