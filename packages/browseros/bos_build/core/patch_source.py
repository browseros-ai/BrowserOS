"""Validate an external Chromium patch package before build steps can use it.

The upstream pin, canonical store, ownership map, and platform series are one
input. Product resources and build configuration belong to the build package.
"""

from collections.abc import Iterator
from pathlib import Path, PureWindowsPath
import re
import subprocess

from ..lib import paths
from ..lib.patch_metadata import load_patch_yaml, read_patch_text
from ..lib.versions import load_chromium_version, validate_release_chromium_version


def select_build_patch_source(
    package_root: Path, override: Path | None, build_type: str
) -> tuple[Path, str, dict[str, str]]:
    """Apply the same source policy to plan projection and build execution.

    Projection runs before Context construction and needs no Chromium source tree.
    The public package owns the release floor even with a local patch override.
    """
    root = (override or paths.default_patch_root(package_root)).expanduser().resolve()
    version, parts = load_external_patch_version(root)
    validate_release_chromium_version(package_root, version, build_type)
    return root, version, parts


def load_external_patch_version(root: Path) -> tuple[str, dict[str, str]]:
    """Validate the selected package's pin, store metadata, and series layout."""
    paths.require_patch_root(root)
    try:
        # Local overrides may resolve a link. Links inside the package would
        # let mutable bytes escape the directory fingerprint used for resume.
        for name in (
            "CHROMIUM_VERSION",
            "BASE_COMMIT",
            "chromium_patches",
            "v8_patches",
            "series_patches",
        ):
            path = root / name
            _reject_symlink(path)
            if path.is_dir():
                for child in path.rglob("*"):
                    _reject_symlink(child)
        version, parts = load_chromium_version(root)
        if not re.fullmatch(r"\d+\.\d+\.\d+\.\d+", version):
            raise ValueError("CHROMIUM_VERSION must contain a four-part version")
        base = read_patch_text(root / "BASE_COMMIT").strip()
        if not re.fullmatch(r"[0-9a-f]{40}", base):
            raise ValueError("BASE_COMMIT must contain a full commit SHA")
        store = root / "chromium_patches"
        metadata = load_patch_yaml(store / ".store.yaml")
        if not isinstance(metadata, dict) or (
            metadata.get("base_commit") != base
            or metadata.get("base_version") != version
        ):
            raise ValueError("BASE_COMMIT, CHROMIUM_VERSION, and .store.yaml disagree")
        _validate_ownership(store)
        load_v8_patch_base(root)
        series_dir = root / "series_patches"
        if not (series_dir / "series").is_file():
            raise ValueError("series_patches/series is missing")
        # Validate every platform here, using the execution parser, so a package
        # cannot consume patch bytes outside the tree bound to resume identity.
        for series in (series_dir / "series", *sorted(series_dir.glob("series.*"))):
            list(parse_series(series))
    except (OSError, ValueError) as exc:
        raise ValueError(f"Invalid Chromium patch root {root}: {exc}") from exc
    return version, parts


def parse_series(series_path: Path) -> Iterator[str]:
    """Read ordered patch names confined to the series directory.

    Common and platform files share blank-line and comment handling. Validate
    both POSIX and Windows path forms so a package stays portable and cannot
    reference patch bytes outside its package when moved between build hosts.
    """
    root = series_path.parent.resolve()
    for number, line in enumerate(read_patch_text(series_path).splitlines(), 1):
        entry = line.strip()
        if not entry or entry.startswith("#"):
            continue
        entry = entry.split(" #", 1)[0].strip()
        path = PureWindowsPath(entry)
        if (
            path.drive
            or path.root
            or ".." in path.parts
            or not (root / entry).resolve().is_relative_to(root)
        ):
            raise ValueError(
                f"Series patch path must stay within {root} ({series_path}, line {number})"
            )
        yield entry


def _reject_symlink(path: Path) -> None:
    if path.is_symlink():
        raise ValueError(f"symlinks are not supported in patch inputs: {path}")


def _validate_ownership(store: Path) -> None:
    data = load_patch_yaml(store / ".features.yaml")
    features = data.get("features") if isinstance(data, dict) else None
    if not isinstance(features, dict) or any(
        not isinstance(name, str)
        or not isinstance(feature, dict)
        or not isinstance(feature.get("files"), list)
        or not all(isinstance(path, str) for path in feature["files"])
        for name, feature in features.items()
    ):
        raise ValueError(
            f"{store}/.features.yaml must contain a feature map with file lists"
        )


def load_v8_patch_base(root: Path) -> str | None:
    """Validate the optional nested store without requiring a source checkout."""
    store = root / "v8_patches"
    if not store.exists():
        return None
    try:
        data = load_patch_yaml(store / ".store.yaml")
        if not isinstance(data, dict):
            raise ValueError(".store.yaml must contain a mapping")
        base, version = data.get("base_commit"), data.get("base_version")
        if not isinstance(base, str) or not re.fullmatch(r"[0-9a-f]{40}", base):
            raise ValueError(".store.yaml base_commit must contain a full commit SHA")
        if not isinstance(version, str) or not re.fullmatch(
            r"\d+\.\d+\.\d+\.\d+", version
        ):
            raise ValueError(".store.yaml base_version must contain a four-part version")
        _validate_ownership(store)
    except (OSError, ValueError) as exc:
        raise ValueError(f"Invalid V8 patch store {store}: {exc}") from exc
    return base


def validate_v8_gitlink(
    root: Path, chromium_src: Path, *, allow_missing_base: bool = False
) -> None:
    """Check a locally available Chromium pin before preparation mutates source."""
    v8_base = load_v8_patch_base(root)
    if v8_base is None:
        return
    base = read_patch_text(root / "BASE_COMMIT").strip()
    if not (chromium_src / ".git").exists():
        available = False
    else:
        available = (
            subprocess.run(
                ["git", "cat-file", "-e", f"{base}^{{commit}}"],
                cwd=chromium_src,
                capture_output=True,
            ).returncode
            == 0
        )
    if not available:
        if allow_missing_base:
            return
        raise ValueError(f"Chromium patch base {base} is unavailable for V8 validation")
    pin = subprocess.run(
        ["git", "ls-tree", base, "--", "v8"],
        cwd=chromium_src,
        capture_output=True,
        text=True,
    )
    if pin.returncode != 0 or pin.stdout.split() != ["160000", "commit", v8_base, "v8"]:
        raise ValueError("v8_patches base does not match Chromium's pinned V8 gitlink")
