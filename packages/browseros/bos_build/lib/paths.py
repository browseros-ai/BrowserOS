#!/usr/bin/env python3
"""
Paths for the public build package and its private Chromium patch checkout.

IMPORTANT: This module must have NO local imports to avoid circular dependencies.
It is imported by both context.py and env.py at module load time.
"""

import re
from functools import lru_cache
from pathlib import Path


# Symlink validation and the Git cleanliness check must cover the same inputs.
PATCH_INPUTS = (
    "CHROMIUM_VERSION",
    "BASE_COMMIT",
    "chromium_patches",
    "v8_patches",
    "series_patches",
)


@lru_cache(maxsize=1)
def get_package_root() -> Path:
    """Find browseros package root by walking up looking for pyproject.toml.

    Walks up from this file's location looking for a pyproject.toml that
    contains the browseros package definition.

    Returns:
        Path to the browseros package root (e.g., packages/browseros/)

    Raises:
        RuntimeError: If package root cannot be found
    """
    current = Path(__file__).resolve().parent

    while current != current.parent:
        pyproject = current / "pyproject.toml"
        if pyproject.exists():
            content = pyproject.read_text()
            # Match name = "browseros" with flexible whitespace
            if re.search(r'^name\s*=\s*["\']browseros["\']', content, re.MULTILINE):
                return current
        current = current.parent

    raise RuntimeError(
        "Could not find browseros package root. "
        "Expected to find pyproject.toml with name = 'browseros' "
        f"in ancestors of {Path(__file__).resolve()}"
    )


def default_patch_root(package_root: Path | None = None) -> Path:
    """Locate the per-worktree patch clone, even before patches ensure creates it."""
    return (package_root or get_package_root()) / "chromium"


def require_patch_root(root: Path) -> Path:
    """Check only at a store reader, so unrelated commands work in public clones."""
    if not root.is_dir():
        raise ValueError(
            f"Missing Chromium patch root {root}. Run 'browseros patches ensure'."
        )
    return root


def require_lane_patch_root(override: Path | None) -> Path:
    """A release lane must use the managed directory itself, even by default."""
    managed = default_patch_root()
    # Resolving both paths first would allow a link at chromium/ to authorize
    # its own destination. Ancestor aliases (such as /var on macOS) are fine.
    if managed.is_symlink() or managed.is_junction():
        raise ValueError(f"--lane-manifest requires a real directory at {managed}")
    if override is not None:
        selected = override.expanduser().absolute()
        selected_path = selected.parent.resolve() / selected.name
        if selected_path != managed.parent.resolve() / managed.name:
            raise ValueError("--lane-manifest does not support an external --patch-root")
    return require_patch_root(managed)


def get_patches_dir(patch_root: Path) -> Path:
    """Directory shared by patch application, extraction and the patch doctor."""
    return patch_root / "chromium_patches"


def get_feature_registry_path(patch_root: Path) -> Path:
    """Return the canonical bpatch feature registry in the selected patch store."""
    return get_patches_dir(patch_root) / ".features.yaml"
