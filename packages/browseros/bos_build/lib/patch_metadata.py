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
