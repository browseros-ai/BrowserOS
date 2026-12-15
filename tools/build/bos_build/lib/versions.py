#!/usr/bin/env python3
"""Version file parsing and derivation for the build context.

Version inputs live in the repo:
- CHROMIUM_VERSION (MAJOR=/MINOR=/BUILD=/PATCH=): the chromium pin
- bos_build/config/BROWSEROS_BUILD_OFFSET: added to chromium BUILD to
  produce the browseros chromium version (keeps our build numbers above
  upstream's for update ordering)
- resources/BROWSEROS_VERSION: the semantic product version
- optional bos_build/config/BROWSEROS_RELEASE_MIN_CHROMIUM_VERSION: the source
  floor required for newly built release artifacts
"""

from pathlib import Path
import re
from typing import Dict, Tuple

from .patch_metadata import read_patch_text
from .utils import join_paths


_CHROMIUM_FIELDS = ("MAJOR", "MINOR", "BUILD", "PATCH")


def chromium_version_parts(version: str) -> dict[str, str]:
    """Split an explicit artifact pin into the same fields as CHROMIUM_VERSION."""
    return dict(zip(_CHROMIUM_FIELDS, version.split("."), strict=True))


def read_chromium_pin(path: Path) -> tuple[str, dict[str, str]]:
    """Parse the pin for builds and standalone provisioning without logging values."""
    parts = {}
    for number, line in enumerate(read_patch_text(path).splitlines(), 1):
        if not line.strip():
            continue
        key, separator, value = line.partition("=")
        key, value = key.strip(), value.strip()
        if not separator or (
            key in _CHROMIUM_FIELDS and not re.fullmatch(r"[0-9]+", value)
        ):
            raise ValueError(f"Invalid Chromium pin in {path} at line {number}")
        parts[key] = value
    for key in _CHROMIUM_FIELDS:
        if key not in parts:
            raise ValueError(f"Missing {key} in {path}")
    return ".".join(parts[key] for key in _CHROMIUM_FIELDS), parts


def load_chromium_version(patch_root: Path) -> Tuple[str, Dict[str, str]]:
    """Parse CHROMIUM_VERSION into ("MAJOR.MINOR.BUILD.PATCH", parts)."""
    version_file = join_paths(patch_root, "CHROMIUM_VERSION")
    return read_chromium_pin(version_file) if version_file.exists() else ("", {})


def validate_release_chromium_version(
    root_dir: Path, version: str, build_type: str
) -> None:
    """Enforce the build package's optional source floor for release artifacts."""
    if build_type != "release":
        return
    policy = root_dir / "bos_build/config/BROWSEROS_RELEASE_MIN_CHROMIUM_VERSION"
    if not policy.exists():
        return
    minimum = policy.read_text(encoding="utf-8").strip()
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+", minimum):
        raise ValueError(
            f"Invalid release Chromium floor in {policy}: expected a four-part version"
        )
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError(f"Invalid selected Chromium version for release: {version!r}")
    # Resetting the product build offset must not let a release use an older
    # patch package. Compare source versions; debug and older layouts
    # without this policy keep their existing behavior.
    if tuple(map(int, version.split("."))) < tuple(map(int, minimum.split("."))):
        raise ValueError(
            f"Release builds require Chromium >= {minimum}; selected {version}. "
            "Select a compatible patch package with --patch-root."
        )


def load_build_offset(root_dir: Path) -> str:
    """Read bos_build/config/BROWSEROS_BUILD_OFFSET."""
    version_file = join_paths(root_dir, "bos_build", "config", "BROWSEROS_BUILD_OFFSET")
    if version_file.exists():
        return version_file.read_text().strip()
    return ""


def load_semantic_version(root_dir: Path) -> str:
    """Read resources/BROWSEROS_VERSION into e.g. "0.31.0".

    PATCH is only included when non-zero; a zero BUILD renders as ".0".
    """
    version_file = join_paths(root_dir, "resources", "BROWSEROS_VERSION")
    if not version_file.exists():
        return ""

    version_dict = {}
    for line in version_file.read_text().strip().split("\n"):
        line = line.strip()
        if not line or "=" not in line:
            continue
        key, value = line.split("=", 1)
        version_dict[key.strip()] = value.strip()

    major = version_dict.get("BROWSEROS_MAJOR", "0")
    minor = version_dict.get("BROWSEROS_MINOR", "0")
    build = version_dict.get("BROWSEROS_BUILD", "0")
    patch = version_dict.get("BROWSEROS_PATCH", "0")

    if patch != "0":
        return f"{major}.{minor}.{build}.{patch}"
    elif build != "0":
        return f"{major}.{minor}.{build}"
    else:
        return f"{major}.{minor}.0"


def derive_browseros_chromium_version(
    version_dict: Dict[str, str], build_offset: str
) -> str:
    """chromium version with BUILD shifted by the browseros offset."""
    if not version_dict or not build_offset:
        return ""
    new_build = int(version_dict["BUILD"]) + int(build_offset)
    return (
        f"{version_dict['MAJOR']}.{version_dict['MINOR']}."
        f"{new_build}.{version_dict['PATCH']}"
    )


# resources/BROWSEROS_VERSION is the single source of update identity. The
# feed version is "10000.MAJOR.MINOR.BUILD.PATCH": carried in the appcast's
# sparkle:version, stamped into CFBundleVersion before signing (what Sparkle
# compares), and mirrored by chrome/browser/win/winsparkle_glue.cc for
# WinSparkle. The fixed 10000 epoch sorts above the retired feed scheme
# (chromium BUILD.PATCH inflated by BROWSEROS_BUILD_OFFSET, ~7950.97 at
# cutover) so already-shipped clients keep seeing new releases as upgrades.
#
# chrome/VERSION deliberately keeps the BUILD+offset scheme on every
# platform: the Windows installer needs a unique, monotonically increasing
# install version per release (versioned install dir + downgrade guard
# against registry versions already shipped in the offset space), and one
# uniform scheme everywhere beats a per-platform split. The updaters no
# longer read it — which also means a release that bumps only the offset is
# invisible to updaters; every release must bump the BrowserOS version.
UPDATE_FEED_EPOCH = 10000


def load_browseros_version_parts(root_dir: Path) -> tuple:
    """Load (major, minor, build, patch) ints from resources/BROWSEROS_VERSION."""
    version_file = join_paths(root_dir, "resources", "BROWSEROS_VERSION")
    if not version_file.exists():
        return ()

    version_dict = {}
    for line in version_file.read_text().strip().split("\n"):
        line = line.strip()
        if not line or "=" not in line:
            continue
        key, value = line.split("=", 1)
        version_dict[key.strip()] = value.strip()

    return tuple(
        int(version_dict.get(f"BROWSEROS_{key}", "0"))
        for key in ("MAJOR", "MINOR", "BUILD", "PATCH")
    )


def update_feed_version(browseros_version_parts: tuple) -> str:
    """Epoch-prefixed feed version compared by Sparkle/WinSparkle."""
    if not browseros_version_parts:
        raise ValueError("resources/BROWSEROS_VERSION was not loaded")

    major, minor, build, patch = browseros_version_parts
    return f"{UPDATE_FEED_EPOCH}.{major}.{minor}.{build}.{patch}"
