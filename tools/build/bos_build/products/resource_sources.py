#!/usr/bin/env python3
"""Product-owned source resource declarations."""

from collections.abc import Sequence
from dataclasses import dataclass

from ..lib.env import EnvConfig


@dataclass(frozen=True)
class SourceResources:
    """Product-owned inputs selected before shared resource staging."""

    product_id: str
    server_component: str
    extension_component: str
    extension_name: str
    onboarding_component: str
    external_extension_names: tuple[str, ...] = ("bugreporter",)


SOURCE_RESOURCES = {
    "browseros": SourceResources(
        product_id="browseros",
        server_component="server",
        extension_component="agent",
        extension_name="agent",
        onboarding_component="app-onboard",
    ),
    "browserclaw": SourceResources(
        product_id="browserclaw",
        server_component="claw-server-rust",
        extension_component="browserclaw",
        extension_name="browserclaw",
        onboarding_component="claw-onboard",
    ),
}


def source_resources_for_product(product_id: str) -> SourceResources:
    """Return source resource ownership for one product."""
    try:
        return SOURCE_RESOURCES[product_id]
    except KeyError as exc:
        valid = ", ".join(sorted(SOURCE_RESOURCES))
        raise ValueError(f"Unknown product '{product_id}'. Valid: {valid}") from exc


def requires_published_pins(
    resource_mode: str, full_arch_plans: Sequence[tuple[str, Sequence[str]]]
) -> bool:
    return resource_mode == "published" and any(
        "merge_universal" in steps for _, steps in full_arch_plans
    )


def published_upload_requires_pins(product_id: str, architecture: str) -> bool:
    return product_id == "browseros" and architecture == "universal"


def published_component_env(product_id: str) -> dict[str, str]:
    source = source_resources_for_product(product_id)
    return {
        source.server_component: (
            "BROWSEROS_SERVER_RESOURCE_VERSION"
            if product_id == "browseros"
            else "BROWSERCLAW_SERVER_RESOURCE_VERSION"
        ),
        source.extension_component: "BUNDLED_PRODUCT_EXTENSION_VERSION",
        source.onboarding_component: "ONBOARDING_RESOURCE_VERSION",
    }


def published_component_versions(product_id: str, env: EnvConfig) -> dict[str, str | None]:
    return {
        component: getattr(env, variable.lower())
        for component, variable in published_component_env(product_id).items()
    }
