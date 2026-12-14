"""Read private patch metadata without copying source excerpts into job logs."""

from pathlib import Path
from typing import Any

import yaml


def read_patch_text(path: Path) -> str:
    """Report unreadable metadata by file and offset without echoing bad bytes."""
    try:
        return path.read_text(encoding="utf-8")
    except UnicodeDecodeError as exc:
        message = f"Invalid UTF-8 in {path} at byte {exc.start}"
    except OSError as exc:
        message = f"Cannot read {path}: {exc.strerror}"
    raise ValueError(message)


def load_patch_yaml(path: Path) -> Any:
    """Keep the parser's location, never its snippet or the raw exception chain."""
    text = read_patch_text(path)
    try:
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
    data = load_patch_yaml(path)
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
        if spec.get("files") is None:
            spec["files"] = []
        files = spec["files"]
        if not isinstance(files, list) or not all(
            isinstance(item, str) for item in files
        ):
            raise ValueError(f"{location} files must be a list of paths")
    return data
