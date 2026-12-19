"""Select exact, verified macOS packages for the Actions artifact."""

import os
import sys
from pathlib import Path

from ..core.context import Context
from ..core.products import get_product_descriptor
from ..steps.package.evidence import verified_package


def main(product: str) -> None:
    ctx = Context(
        artifact_only=True,
        product=get_product_descriptor(product),
        architecture=os.environ["ARCH"],
        resource_mode=os.environ["RESOURCE_MODE"],
        source_sha=os.environ["BROWSEROS_BUILD_SOURCE_SHA"],
    )
    paths = []
    for name in ctx.macos_artifact_names():
        path = ctx.get_dist_dir() / name
        verified_package(ctx, path, os.environ["PATCHES_SHA"])
        paths.append(str(path))
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as output:
        print(f"{product}<<DMGS", *paths, "DMGS", sep="\n", file=output)


if __name__ == "__main__":
    main(sys.argv[1])
