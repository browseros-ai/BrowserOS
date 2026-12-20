"""Bind finished packages to their build inputs across separate CLI invocations."""

import hashlib
import json
import os
from dataclasses import asdict, dataclass
from pathlib import Path
from tempfile import NamedTemporaryFile

from ...core.context import Context
from ...products.resource_sources import published_component_versions


def _sidecar(path: Path) -> Path:
    # Several architectures share one directory. Each producer owns its outputs,
    # even when a later upload discovers the whole set by filename.
    return path.with_name(f".{path.name}.build.json")


@dataclass(frozen=True)
class PackageEvidence:
    """Local, per-file build record independent of any merged upload receipt."""

    product: str
    version: str
    resource_mode: str
    source_sha: str
    patches_sha: str
    filename: str
    size: int
    sha256: str
    # Older local records could be issued without patch or installer production.
    schema: str = "browseros-package-build-v2"

    def record(self, ctx: Context) -> dict[str, object]:
        record = asdict(self)
        if self.filename.endswith(".dmg"):
            record["schema"] = "browseros-verified-dmg-v2"
            if self.resource_mode == "published":
                record["component_versions"] = published_component_versions(
                    self.product, ctx.env
                )
        return record


def published_source_sha() -> str:
    """Use the same public revision for a published-resource package and its receipt."""
    return os.environ.get(
        "BROWSEROS_BUILD_SOURCE_SHA", os.environ.get("GITHUB_SHA", "")
    )


def _identity(ctx: Context, path: Path, patches_sha: str) -> PackageEvidence:
    with path.open("rb") as stream:
        checksum = hashlib.file_digest(stream, "sha256").hexdigest()
    return PackageEvidence(
        product=ctx.product.id,
        version=ctx.get_semantic_version(),
        resource_mode=ctx.resource_mode,
        source_sha=(
            ctx.source_sha if ctx.resource_mode == "source" else published_source_sha()
        ),
        patches_sha=patches_sha,
        filename=path.name,
        size=path.stat().st_size,
        sha256=checksum,
    )


def clear_package_evidence(path: Path) -> None:
    _sidecar(path).unlink(missing_ok=True)


def record_package_evidence(ctx: Context, *paths: Path) -> None:
    """Only packagers can attest new bytes, after signing and stapling finish."""
    if not ctx.patches_sha:
        # Local development builds may use an uncommitted patch tree. Never
        # let such a build inherit evidence from an earlier release.
        for path in paths:
            clear_package_evidence(path)
        return

    patches_sha = ctx.verified_patches_sha()
    for path in paths:
        identity = _identity(ctx, path, patches_sha)
        with NamedTemporaryFile(dir=path.parent, delete_on_close=False) as temp:
            temp.write(json.dumps(identity.record(ctx), sort_keys=True).encode())
            temp.close()
            Path(temp.name).replace(_sidecar(path))


def verified_package(ctx: Context, path: Path, patches_sha: str) -> tuple[int, str]:
    """Rehash disk artifacts before a retry can issue any receipt or lane."""
    try:
        saved = json.loads(_sidecar(path).read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        raise ValueError(
            f"Missing or invalid build evidence for {path.name}. Rebuild it."
        ) from exc
    actual = _identity(ctx, path, patches_sha)
    if saved != actual.record(ctx):
        raise ValueError(f"Build evidence mismatch for {path.name}. Rebuild it.")
    return actual.size, actual.sha256
