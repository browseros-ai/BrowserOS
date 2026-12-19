"""Check published macOS inputs before scheduling the signing runner."""

import os

import requests

from ..lib.env import EnvConfig
from ..lib.paths import get_package_root
from ..products.resource_sources import published_component_versions
from ..release.components import validate_component_pins
from ..release.feeds.render import strict_extension_manifest_versions
from ..release.feeds.spec import CDN_BASE_URL, extension_by_name
from ..release.resource_pins import RESOURCE_FAMILIES


def main() -> None:
    if os.environ.get("RESOURCE_MODE") == "source":
        return
    product = os.environ.get("PRODUCTS") or "browseros"
    arch = os.environ.get("ARCH") or "universal"
    env = EnvConfig()
    if arch == "arm64" and not any(
        (
            env.browseros_server_resource_version,
            env.bundled_product_extension_version,
            env.onboarding_resource_version,
        )
    ):
        return
    if product == "all":
        raise ValueError("Choose one product per pinned or universal macOS build")
    pins = validate_component_pins(published_component_versions(product, env))
    if (
        product != "browseros"
        or arch != "universal"
        or os.environ["DIRECT_DISPATCH"] != "true"
    ):
        return

    manifest = get_package_root().parents[1] / "updates/extensions/bundled-manifest.xml"
    versions = strict_extension_manifest_versions(
        manifest.read_text(encoding="utf-8"), include_all_extensions=False
    )
    if not versions:
        raise ValueError("Invalid tracked bundled extension manifest")
    reporter = extension_by_name("bugreporter")
    families = {family.name: family for family in RESOURCE_FAMILIES}
    server = families["browseros_server"]
    onboarding = families["browseros_onboard"]
    for key in (
        server.version_key(pins["server"], "darwin-arm64"),
        server.version_key(pins["server"], "darwin-x64"),
        onboarding.version_key(pins["app-onboard"], "universal"),
        extension_by_name("agent").crx_key(pins["agent"]),
        reporter.crx_key(versions[reporter.extension_id]),
    ):
        response = requests.head(f"{CDN_BASE_URL}/{key}", timeout=15)
        if (
            response.status_code != 200
            or int(response.headers.get("Content-Length", 0)) <= 0
        ):
            raise RuntimeError(
                f"Unavailable published component: {key} (HTTP {response.status_code})"
            )


if __name__ == "__main__":
    main()
