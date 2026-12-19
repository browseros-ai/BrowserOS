#!/usr/bin/env python3
"""Build CLI - Modular build system for BrowserOS"""

import os
import re
import subprocess
from dataclasses import dataclass, replace
from pathlib import Path
from typing import Callable, List, Optional, Sequence, Tuple

import typer

from ..core.context import Context
from ..core.patch_source import select_build_patch_source
from ..core.checkout_lock import CheckoutLockError, ChromiumCheckoutLock
from ..core.products import get_product_descriptor
from ..lib import paths
from ..lib.versions import load_semantic_version
from ..core.pipeline import validate_pipeline, show_available_modules
from ..core.planner import (
    Profile,
    Switches,
    VALID_ARCHITECTURES,
    load_profile,
    plan_runs,
    preflight,
    required_env,
    slice_runs_from,
    validate_package_inputs,
)
from ..core.resume import (
    ResumeValidationError,
    attach_resume_state,
    validate_resume_before_execution,
)
from ..core.resolver import resolve_config, resolve_pipeline
from ..lib.notify import slack_subscriber
from ..patchkit.checkout import release_patches_sha
from ..products import DEFAULT_PRODUCT_ID
from ..products.resource_sources import (
    published_component_env,
    published_upload_requires_pins,
    requires_published_pins,
)
from ..release.lane import write_lane_manifest
from ..core.runner import StepExecutionError, run as run_pipeline
from ..core.step import (
    all_steps,
    phase_steps,
)
from ..lib.utils import (
    get_platform,
    get_platform_arch,
    log_error,
    log_info,
    log_warning,
    IS_WINDOWS,
)

# All of these derive from step registration metadata (core/step.py);
# pipeline order within a phase comes from steps/__init__.py import order.
AVAILABLE_MODULES = all_steps()

EXECUTION_ORDER = [
    (phase, phase_steps(phase))
    for phase in ("setup", "prep", "build", "sign", "package", "upload")
]


def main(
    preset: Optional[str] = typer.Option(
        None,
        "--preset",
        help="Pipeline preset: release or debug (planner composes the steps)",
    ),
    profile: Optional[Path] = typer.Option(
        None,
        "--profile",
        help="Profile file of saved switches (bos_build/profiles/*.yaml or a path)",
    ),
    product: Optional[str] = typer.Option(
        None,
        "--product",
        "-p",
        help="Product to build (browseros, browserclaw)",
    ),
    modules: Optional[str] = typer.Option(
        None,
        "--modules",
        "-m",
        help="Comma-separated list of modules to run",
    ),
    list_modules: bool = typer.Option(
        False,
        "--list",
        "-l",
        help="List all available modules and exit",
    ),
    # Pipeline phase flags (auto-ordered execution)
    setup: bool = typer.Option(
        False,
        "--setup",
        help="Run setup phase (clean, git_setup, sparkle_setup/winsparkle_setup)",
    ),
    prep: bool = typer.Option(
        False,
        "--prep",
        help="Run prep phase (resources, chromium_replace, string_replaces, patches, configure)",
    ),
    build: bool = typer.Option(
        False,
        "--build",
        help="Run build phase (compile)",
    ),
    package: bool = typer.Option(
        False,
        "--package",
        help="Run package phase (platform-specific: package_macos/windows/linux)",
    ),
    # Tri-state toggles: phase flag when used alone (--sign / --upload);
    # switch override in preset/profile mode (--no-sign / --no-upload).
    sign: Optional[bool] = typer.Option(
        None,
        "--sign/--no-sign",
        help="Phase mode: run sign phase. Preset mode: toggle signing",
    ),
    upload: Optional[bool] = typer.Option(
        None,
        "--upload/--no-upload",
        help="Phase mode: run upload phase. Preset mode: toggle upload",
    ),
    clean: Optional[bool] = typer.Option(
        None,
        "--clean/--no-clean",
        help="Preset mode: toggle the clean step",
    ),
    provision: Optional[str] = typer.Option(
        None,
        "--provision",
        help="Preset mode: chromium provisioning (none, full, shallow)",
    ),
    download: Optional[bool] = typer.Option(
        None,
        "--download/--no-download",
        help="Preset mode: toggle downloading server resources from R2",
    ),
    resource_mode: Optional[str] = typer.Option(
        None,
        "--resource-mode",
        help="Preset mode: resource provider (published or source)",
    ),
    prepared_resources: Optional[Path] = typer.Option(
        None,
        "--prepared-resources",
        help="Validated common-resource directory for source mode",
    ),
    source_sha: Optional[str] = typer.Option(
        None,
        "--source-sha",
        help="Bind source mode to HEAD while allowing only browser version changes",
    ),
    lane_manifest: Optional[Path] = typer.Option(
        None,
        "--lane-manifest",
        help="Write release-lane evidence after a successful source build",
    ),
    toolchain_id: Optional[List[str]] = typer.Option(
        None,
        "--toolchain-id",
        help="Add NAME=VALUE runner identity to the lane manifest (repeatable)",
    ),
    skip: Optional[str] = typer.Option(
        None,
        "--skip",
        help="Preset mode: comma-separated steps to subtract from the composed "
        "plan (unions with the profile's skip:)",
    ),
    from_: Optional[str] = typer.Option(
        None,
        "--from",
        help="Preset mode: resume from this step (slices the composed plan)",
    ),
    show_plan: bool = typer.Option(
        False,
        "--show-plan",
        help="Print the composed step list + required env vars and exit "
        "(needs no chromium checkout)",
    ),
    # Global options
    arch: Optional[str] = typer.Option(
        None,
        "--arch",
        "-a",
        help="Architecture (arm64, x64, universal)",
    ),
    build_type: Optional[str] = typer.Option(
        None,
        "--build-type",
        "-t",
        help="Build type for --modules/phase mode (debug or release)",
    ),
    chromium_src: Optional[Path] = typer.Option(
        None,
        "--chromium-src",
        "-S",
        help="Path to Chromium source directory",
    ),
    patch_root: Optional[Path] = typer.Option(
        None,
        "--patch-root",
        help="Override the Chromium patch store (default: browser/chromium). "
        "Build recipes and product resources stay in this repository.",
    ),
    lock_wait: bool = typer.Option(
        False,
        "--lock-wait",
        help="Wait for another BrowserOS build using the same Chromium checkout "
        "instead of failing fast",
    ),
    gn_arg: Optional[List[str]] = typer.Option(
        None,
        "--gn-arg",
        help="Append a GN arg to args.gn after all flags (key=value, repeatable). "
        "Written last, so it wins. GN syntax applies: bools/ints are bare, "
        "strings need embedded quotes (--gn-arg 'target_cpu=\"arm64\"'). "
        "Per-invocation only — never persisted; use a flags file for durable "
        "changes.",
    ),
):
    """BrowserOS Build System - Modular pipeline executor

    Build BrowserOS with a preset (planner-composed), phase flags, or
    explicit modules.

    \b
    Presets (Recommended - one pipeline definition, switches select):
      browseros build --preset release --product browseros --arch arm64
      browseros build --preset release --product browserclaw --no-upload
      browseros build --profile nightly-ci --arch x64
      browseros build --preset debug

    \b
    Plan Visibility & Subtraction:
      browseros build --preset release --show-plan
      browseros build --preset release --skip upload,series_patches
      browseros build --preset release --from sign_macos

    \b
    Phase Flags (Auto-Ordered):
      browseros build --setup --build --sign --package
      browseros build --build --sign           # Skip setup

    \b
    Explicit Modules (Power Users):
      browseros build --modules clean,compile,sign_macos

    \b
    List Available:
      browseros build --list                   # Show all modules and phases
    """

    if list_modules:
        show_available_modules(AVAILABLE_MODULES)
        return

    try:
        extra_gn_args = _parse_gn_args(gn_arg)
        toolchain = _parse_toolchain_ids(toolchain_id)
    except ValueError as e:
        log_error(str(e))
        raise typer.Exit(1)

    has_preset = preset is not None or profile is not None
    has_modules = modules is not None
    # --sign/--upload given affirmatively without a preset are phase flags
    phase_sign = sign is True and not has_preset
    phase_upload = upload is True and not has_preset
    has_flags = any([setup, prep, build, package, phase_sign, phase_upload])

    options_provided = sum([has_preset, has_modules, has_flags])

    if options_provided == 0:
        typer.echo(
            "Error: Specify --preset/--profile, --modules, or phase flags (--setup, --build, etc.)\n"
        )
        typer.echo("Use --help for usage information")
        typer.echo("Use --list to see available modules")
        raise typer.Exit(1)

    if options_provided > 1:
        log_error("Specify only ONE of: --preset/--profile, --modules, or phase flags")
        log_error("Examples:")
        log_error("  browseros build --preset release --product browserclaw")
        log_error("  browseros build --setup --build --sign")
        log_error("  browseros build --modules clean,compile")
        raise typer.Exit(1)

    if (skip is not None or from_ is not None) and not has_preset:
        log_error(
            "--skip/--from apply to preset/profile mode — they subtract from "
            "the planner-composed pipeline; edit --modules lists directly"
        )
        raise typer.Exit(1)

    if (
        resource_mode is not None
        or prepared_resources is not None
        or source_sha is not None
    ) and not has_preset:
        log_error(
            "--resource-mode/--prepared-resources/--source-sha require "
            "preset/profile mode"
        )
        raise typer.Exit(1)
    if lane_manifest is not None and not has_preset:
        log_error("--lane-manifest requires preset/profile mode")
        raise typer.Exit(1)
    if lane_manifest is not None:
        try:
            patch_root = paths.require_lane_patch_root(patch_root)
        except ValueError as exc:
            log_error(str(exc))
            raise typer.Exit(1)
    if toolchain and lane_manifest is None:
        log_error("--toolchain-id requires --lane-manifest")
        raise typer.Exit(1)

    # Plan projection happens before the banner and before anything touches
    # the chromium checkout, so --show-plan works on a machine without one.
    if has_preset:
        projection = _resolve_preset(
            preset=preset,
            profile=profile,
            product=product,
            arch=arch,
            clean=clean,
            provision=provision,
            download=download,
            resource_mode=resource_mode,
            prepared_resources=prepared_resources,
            source_sha=source_sha,
            sign=sign,
            upload=upload,
            build_type=build_type,
            skip=skip,
            from_=from_,
            chromium_src=chromium_src,
            patch_root=patch_root,
            extra_gn_args=extra_gn_args,
        )
        if show_plan:
            _print_plan(projection)
            return
    else:
        cli_args = {
            "chromium_src": chromium_src,
            "patch_root": patch_root,
            "arch": arch,
            "build_type": build_type,
            "product": product,
            "modules": modules,
            "setup": setup,
            "prep": prep,
            "build": build,
            "sign": phase_sign,
            "package": package,
            "upload": phase_upload,
            "extra_gn_args": extra_gn_args,
        }
        try:
            patch_header = _patch_source_header(patch_root, build_type or "debug")
            pipeline = resolve_pipeline(
                cli_args, execution_order=EXECUTION_ORDER, quiet=show_plan
            )
        except ValueError as e:
            log_error(str(e))
            raise typer.Exit(1)
        if show_plan:
            validate_pipeline(pipeline, AVAILABLE_MODULES)
            from ..lib.env import EnvConfig

            label_arch = arch or EnvConfig().arch or get_platform_arch()
            if label_arch not in VALID_ARCHITECTURES:
                log_error(
                    f"Invalid architecture '{label_arch}'. "
                    f"Valid: {', '.join(VALID_ARCHITECTURES)}"
                )
                raise typer.Exit(1)
            header = ["Direct pipeline (--modules/phase flags)", *patch_header]
            if extra_gn_args:
                header.append(f"GN arg overrides: {', '.join(extra_gn_args)}")
            _print_plan(
                _PlanProjection(
                    header=header,
                    arch_plans=[(label_arch, pipeline)],
                    plan_env=_modules_plan_env(
                        product or DEFAULT_PRODUCT_ID, label_arch, pipeline
                    ),
                )
            )
            return

    log_info("🚀 BrowserOS Build System")
    log_info("=" * 70)

    root_dir = paths.get_browser_root()

    if has_preset:
        runs = projection.build_runs()
    else:
        try:
            arch_ctxs = resolve_config(cli_args)
        except ValueError as e:
            log_error(str(e))
            raise typer.Exit(1)
        runs = [(ctx, pipeline) for ctx in arch_ctxs]

    if lane_manifest is not None and any(
        ctx.resource_mode != "source" for ctx, _ in runs
    ):
        log_error("--lane-manifest requires source resource mode")
        raise typer.Exit(1)

    try:
        _pin_build_inputs(runs, lane_manifest is not None)
        _execute_runs_with_checkout_lock(
            runs,
            lock_wait=lock_wait,
            has_flags=has_flags,
            prep=prep,
            root_dir=root_dir,
        )
        if lane_manifest is not None:
            write_lane_manifest(
                [ctx for ctx, _ in runs], lane_manifest, toolchain
            )
    except (CheckoutLockError, ValueError) as e:
        log_error(str(e))
        raise typer.Exit(1)


def _pin_build_inputs(runs: List[Tuple[Context, List[str]]], writing_lane: bool) -> None:
    """Freeze one patch revision before any architecture starts producing bytes."""
    required = writing_lane or any("upload" in steps for _, steps in runs)
    packaging = any(name.startswith("package_") for _, steps in runs for name in steps)
    if not runs or not (required or packaging):
        return

    first = runs[0][0]
    try:
        if packaging:
            # Repackaging an arbitrary binary from disk cannot establish its
            # origin. A sliced preset proves skipped steps via resume checkpoints.
            state = first.resume_state
            plans = state.full_arch_plans if state else [
                (ctx.architecture, steps) for ctx, steps in runs
            ]
            validate_package_inputs(plans)
        patches_sha = release_patches_sha(first.get_patch_root())
    except ValueError:
        if required:
            raise
        # Local builds may use uncommitted patches. Clean --no-upload builds
        # still save evidence so the upload can run in a separate process.
        patches_sha = ""
    for ctx, _ in runs:
        ctx.patches_sha = patches_sha


def _execute_runs_with_checkout_lock(
    runs: List[Tuple[Context, List[str]]],
    *,
    lock_wait: bool,
    has_flags: bool,
    prep: bool,
    root_dir: Path,
) -> None:
    if not runs:
        raise typer.Exit(1)

    summary_ctx = runs[0][0]
    log_info(f"🔒 Acquiring Chromium checkout lock: {summary_ctx.chromium_src}")
    with ChromiumCheckoutLock(
        summary_ctx.chromium_src,
        product=summary_ctx.product.id,
        wait=lock_wait,
    ) as checkout_lock:
        log_info(f"🔒 Chromium checkout lock acquired: {checkout_lock.lock_path}")

        _execute_runs(
            runs,
            has_flags=has_flags,
            prep=prep,
            root_dir=root_dir,
        )


def _execute_runs(
    runs: List[Tuple[Context, List[str]]],
    *,
    has_flags: bool,
    prep: bool,
    root_dir: Path,
) -> None:
    if has_flags:
        log_info("\n📋 Execution Plan (auto-ordered):")
        log_info("-" * 70)
        if prep:
            log_warning(
                "⚠️  --prep does NOT apply series_patches. Run 'browseros build -m series_patches' separately if needed."
            )
        log_info(f"  Pipeline: {' → '.join(runs[0][1])}")
        log_info("-" * 70)

    for _, run_steps in runs:
        validate_pipeline(run_steps, AVAILABLE_MODULES)

    # Whole-pipeline static preflight (env from step metadata, platform,
    # per-step static checks) for EVERY arch before any run starts — a
    # misconfigured second arch must not surface after hours of arch one.
    try:
        validate_resume_before_execution(runs)
        for run_ctx, run_steps in runs:
            preflight(run_steps, ctx=run_ctx)
    except (ResumeValidationError, ValueError) as e:
        log_error(str(e))
        raise typer.Exit(1)

    if IS_WINDOWS():
        os.environ["DEPOT_TOOLS_WIN_TOOLCHAIN"] = "0"
        log_info("Set DEPOT_TOOLS_WIN_TOOLCHAIN=0 for Windows build")

    # Print build summary using the first context — versions and paths
    # are identical across per-arch contexts.
    summary_ctx = runs[0][0]
    log_info(f"📍 Root: {root_dir}")
    log_info(f"📍 Chromium: {summary_ctx.chromium_src}")
    if len(runs) > 1:
        log_info(
            f"📍 Architectures: {[c.architecture for c, _ in runs]} (multi-arch loop)"
        )
    else:
        log_info(f"📍 Architecture: {summary_ctx.architecture}")
    log_info(f"📍 Product: {summary_ctx.product.id}")
    log_info(f"📍 Build type: {summary_ctx.build_type}")
    if summary_ctx.extra_gn_args:
        log_info(f"📍 GN arg overrides: {', '.join(summary_ctx.extra_gn_args)}")
        if not any("configure" in run_steps for _, run_steps in runs):
            log_warning(
                "⚠️  --gn-arg has no effect: no run in this plan includes the "
                "configure step, so args.gn is reused as-is"
            )
    log_info(f"📍 Semantic version: {summary_ctx.semantic_version}")
    log_info(f"📍 Chromium version: {summary_ctx.chromium_version}")
    log_info(f"📍 Build offset: {summary_ctx.browseros_build_offset}")
    if len(runs) > 1:
        # Runs may be heterogeneous (universal), so show each run's steps
        for run_ctx, run_steps in runs:
            log_info(f"📍 Pipeline[{run_ctx.architecture}]: {' → '.join(run_steps)}")
    else:
        log_info(f"📍 Pipeline: {' → '.join(runs[0][1])}")
    log_info("=" * 70)

    # Execute once per architecture. Steps see a normal single-arch ctx;
    # only this loop knows about multi-arch.
    multi_arch = len(runs) > 1
    for i, (arch_ctx, run_steps) in enumerate(runs, start=1):
        if multi_arch:
            log_info("\n" + "#" * 70)
            log_info(f"# Architecture {i}/{len(runs)}: {arch_ctx.architecture}")
            log_info(f"# Output: {arch_ctx.out_dir}")
            log_info("#" * 70)

        try:
            run_pipeline(
                arch_ctx,
                run_steps,
                name="build",
                subscribers=(slack_subscriber(arch_ctx),),
                available=AVAILABLE_MODULES,
            )
        except StepExecutionError as e:
            log_error(str(e))
            raise typer.Exit(1)
        except KeyboardInterrupt:
            raise typer.Exit(130)


def _display_only_runs() -> List[Tuple[Context, List[str]]]:
    raise RuntimeError("plan projection is display-only; no run builder attached")


@dataclass(frozen=True)
class _PlanProjection:
    """Composed plan, printable without a chromium checkout.

    build_runs defers Context construction (and thus chromium_src
    resolution) so --show-plan can exit before either happens.
    """

    header: List[str]
    arch_plans: List[Tuple[str, List[str]]]
    build_runs: Callable[[], List[Tuple[Context, List[str]]]] = _display_only_runs
    plan_env: tuple[str, ...] = ()


def _patch_source_header(patch_root: Optional[Path], build_type: str) -> List[str]:
    """Validate selected patch inputs without requiring a Chromium checkout."""
    root, version, _ = select_build_patch_source(
        paths.get_browser_root(), patch_root, build_type
    )
    return [f"Chromium patch root: {root}", f"Chromium version: {version}"]


def _resolve_preset(
    *,
    preset: Optional[str],
    profile: Optional[Path],
    product: Optional[str],
    arch: Optional[str],
    clean: Optional[bool],
    provision: Optional[str],
    download: Optional[bool],
    resource_mode: Optional[str],
    prepared_resources: Optional[Path],
    sign: Optional[bool],
    upload: Optional[bool],
    build_type: Optional[str],
    skip: Optional[str],
    from_: Optional[str],
    chromium_src: Optional[Path],
    patch_root: Optional[Path] = None,
    source_sha: Optional[str] = None,
    extra_gn_args: Tuple[str, ...] = (),
) -> _PlanProjection:
    """Resolve preset/profile + CLI overrides into a plan projection.

    Precedence: CLI > profile > preset defaults, except --skip which
    UNIONS with the profile's skip: (both are commented-out sets). A
    profile carrying modules: routes to the DIRECT-mode machinery.
    """
    try:
        prof = (
            load_profile(_resolve_profile_path(profile))
            if profile
            else Profile(Switches())
        )
        if prof.modules is not None:
            if source_sha is not None:
                raise ValueError("--source-sha does not combine with a modules profile")
            projection = _resolve_modules_profile(
                prof,
                preset=preset,
                product=product,
                arch=arch,
                clean=clean,
                provision=provision,
                download=download,
                resource_mode=resource_mode,
                prepared_resources=prepared_resources,
                sign=sign,
                upload=upload,
                build_type=build_type,
                skip=skip,
                from_=from_,
                chromium_src=chromium_src,
                patch_root=patch_root,
                extra_gn_args=extra_gn_args,
            )
            return projection
        if build_type is not None:
            raise ValueError(
                "--build-type is owned by the preset (release/debug); drop it"
            )
        switches = prof.switches
        overrides = {}
        if preset is not None:
            overrides["preset"] = preset
        if product is not None:
            overrides["product"] = product
        if arch is not None:
            overrides["architectures"] = (arch,)
        if clean is not None:
            overrides["clean"] = clean
        if provision is not None:
            overrides["provision"] = provision
        if download is not None:
            overrides["download"] = download
        if resource_mode is not None:
            overrides["resource_mode"] = resource_mode
        if sign is not None:
            overrides["sign"] = sign
        if upload is not None:
            overrides["upload"] = upload
        switches = replace(switches, **overrides)
        cli_skip = _parse_steps_csv(skip)
        if cli_skip:
            switches = replace(
                switches, skip=tuple(dict.fromkeys((*switches.skip, *cli_skip)))
            )
        switches = switches.resolved()
        patch_header = _patch_source_header(patch_root, switches.build_type)
        if prepared_resources is not None and switches.resource_mode != "source":
            raise ValueError("--prepared-resources requires source mode")
        if source_sha is not None and switches.resource_mode != "source":
            raise ValueError("--source-sha requires source mode")

        # Runs execute sequentially (universal is three runs on one tree),
        # so --from resumes the run timeline, not each run.
        full_arch_plans = plan_runs(switches)
        arch_plans = full_arch_plans
        if from_ is not None:
            arch_plans = slice_runs_from(arch_plans, from_)

        # Check the effective timeline: --skip/--from may remove clean even
        # when the release preset enables it. Without provisioning, its source
        # reset deletes hook-managed toolchains that nothing will restore.
        if switches.provision == "none" and any(
            "clean" in steps for _, steps in arch_plans
        ):
            raise ValueError(
                "--provision none cannot run clean: cleaning removes hook-managed "
                "Chromium toolchains. Use --no-clean, or choose "
                "--provision full or --provision shallow to restore them."
            )

        header = [
            f"Preset plan: preset={switches.preset} product={switches.product} "
            f"platform={get_platform()}",
            f"Switches: clean={switches.clean} provision={switches.provision} "
            f"download={switches.download} sign={switches.sign} "
            f"upload={switches.upload} "
            f"resource_mode={switches.resource_mode}",
            *patch_header,
        ]
        if prepared_resources is not None:
            header.append(f"Prepared resources: {prepared_resources.resolve()}")
        if source_sha is not None:
            header.append(f"Source SHA: {source_sha}")
        if switches.skip:
            header.append(f"Skip: {', '.join(switches.skip)}")
        if from_ is not None:
            header.append(f"From: {from_}")
        if extra_gn_args:
            header.append(f"GN arg overrides: {', '.join(extra_gn_args)}")

        def build_runs() -> List[Tuple[Context, List[str]]]:
            try:
                for run_arch, steps in arch_plans:
                    if not steps:
                        raise ValueError(
                            f"plan for {run_arch} is empty after skip — nothing to run"
                        )
                # Shallow provisioning creates the checkout itself, so the
                # src dir may not exist yet on a fresh runner.
                src = _resolve_chromium_src(
                    chromium_src, allow_missing=switches.provision == "shallow"
                )
                log_info(
                    f"✓ PRESET MODE: preset={switches.preset} "
                    f"product={switches.product}"
                )
                log_info(
                    f"✓ PRESET MODE: clean={switches.clean} "
                    f"provision={switches.provision} download={switches.download} "
                    f"sign={switches.sign} upload={switches.upload} "
                    f"resource_mode={switches.resource_mode}"
                )
                if switches.skip:
                    log_info(f"✓ PRESET MODE: skip={','.join(switches.skip)}")
                if from_ is not None:
                    log_info(f"✓ PRESET MODE: from={from_}")
                if extra_gn_args:
                    log_info(
                        f"✓ PRESET MODE: gn-arg overrides={','.join(extra_gn_args)}"
                    )
                common_dir = prepared_resources.resolve() if prepared_resources else None
                if switches.resource_mode == "source":
                    browser_root = paths.get_browser_root()
                    resolved_source_sha = _resolve_source_sha(
                        browser_root.parent, source_sha
                    )
                    if common_dir is None:
                        common_dir = (
                            browser_root
                            / "resources"
                            / "binaries"
                            / "prepared_common"
                            / switches.product
                            / resolved_source_sha
                            / load_semantic_version(browser_root)
                        )
                else:
                    resolved_source_sha = ""
                runs = [
                    (
                        Context(
                            patch_root=patch_root,
                            chromium_src=src,
                            architecture=run_arch,
                            plan_architectures=tuple(switches.architectures),
                            build_type=switches.build_type,
                            product=get_product_descriptor(switches.product),
                            extra_gn_args=extra_gn_args,
                            resource_mode=switches.resource_mode,
                            prepared_resources=common_dir,
                            prepared_resources_supplied=prepared_resources is not None,
                            source_sha=resolved_source_sha,
                        ),
                        steps,
                    )
                    for run_arch, steps in arch_plans
                ]
                attach_resume_state(
                    runs,
                    full_arch_plans,
                    resume_from=from_,
                    strict=from_ is not None,
                )
                return runs
            except ValueError as e:
                log_error(str(e))
                raise typer.Exit(1)

        plan_env = (
            tuple(published_component_env(switches.product).values())
            if requires_published_pins(switches.resource_mode, full_arch_plans)
            else ()
        )
        return _PlanProjection(header, arch_plans, build_runs, plan_env)
    except ValueError as e:
        log_error(str(e))
        raise typer.Exit(1)


def _modules_plan_env(product: str, arch: str, steps: Sequence[str]) -> tuple[str, ...]:
    if "upload" in steps and published_upload_requires_pins(product, arch):
        return tuple(published_component_env(product).values())
    return ()


def _resolve_modules_profile(
    prof: Profile,
    *,
    preset: Optional[str],
    product: Optional[str],
    arch: Optional[str],
    clean: Optional[bool],
    provision: Optional[str],
    download: Optional[bool],
    resource_mode: Optional[str],
    prepared_resources: Optional[Path],
    sign: Optional[bool],
    upload: Optional[bool],
    build_type: Optional[str],
    skip: Optional[str],
    from_: Optional[str],
    chromium_src: Optional[Path],
    patch_root: Optional[Path] = None,
    extra_gn_args: Tuple[str, ...] = (),
) -> _PlanProjection:
    """Project a modules: profile through the DIRECT-mode machinery.

    The profile owns its pipeline, so planner flags (including --skip and
    --from) are rejected; only --product/--arch/--build-type override the
    file (CLI > profile).
    """
    rejected = {
        "--preset": preset,
        "--clean/--no-clean": clean,
        "--provision": provision,
        "--download/--no-download": download,
        "--resource-mode": resource_mode,
        "--prepared-resources": prepared_resources,
        "--sign/--no-sign": sign,
        "--upload/--no-upload": upload,
        "--skip": skip,
        "--from": from_,
    }
    given = sorted(flag for flag, value in rejected.items() if value is not None)
    if given:
        raise ValueError(
            f"{', '.join(given)}: planner flags do not combine with a modules "
            "profile — it owns its pipeline; edit the modules list instead"
        )

    from ..lib.env import EnvConfig

    steps = list(prof.modules or ())
    validate_pipeline(steps, AVAILABLE_MODULES)
    eff_product = product or prof.switches.product
    profile_arch = (
        prof.switches.architectures[0] if prof.switches.architectures else None
    )
    # Fully resolve arch at projection time (CLI > profile > env >
    # platform) so the printed label can never disagree with the run.
    eff_arch = arch or profile_arch or EnvConfig().arch or get_platform_arch()
    if eff_arch not in VALID_ARCHITECTURES:
        raise ValueError(
            f"Invalid architecture '{eff_arch}'. "
            f"Valid: {', '.join(VALID_ARCHITECTURES)}"
        )
    eff_build_type = build_type or prof.build_type or "debug"
    if eff_build_type not in ("debug", "release"):
        raise ValueError(
            f"Invalid build type '{eff_build_type}'. Valid: debug, release"
        )

    header = [
        "Modules profile (enumerated pipeline — you own this list)",
        f"product={eff_product} arch={eff_arch} build_type={eff_build_type}",
        *_patch_source_header(patch_root, eff_build_type),
    ]
    if extra_gn_args:
        header.append(f"GN arg overrides: {', '.join(extra_gn_args)}")

    def build_runs() -> List[Tuple[Context, List[str]]]:
        try:
            arch_ctxs = resolve_config(
                {
                    "chromium_src": chromium_src,
                    "patch_root": patch_root,
                    "arch": eff_arch,
                    "build_type": eff_build_type,
                    "product": eff_product,
                    "extra_gn_args": extra_gn_args,
                }
            )
        except ValueError as e:
            log_error(str(e))
            raise typer.Exit(1)
        return [(ctx, steps) for ctx in arch_ctxs]

    return _PlanProjection(
        header,
        [(eff_arch, steps)],
        build_runs,
        plan_env=_modules_plan_env(eff_product, eff_arch, steps),
    )


def _parse_steps_csv(value: Optional[str]) -> Tuple[str, ...]:
    if not value:
        return ()
    return tuple(s.strip() for s in value.split(",") if s.strip())


_GN_ARG_RE = re.compile(r"^[a-zA-Z_][a-zA-Z0-9_]*=.+\Z")


def _parse_gn_args(values: Optional[List[str]]) -> Tuple[str, ...]:
    """Validate --gn-arg values as GN key=value; values stay verbatim."""
    args = tuple(values or ())
    for value in args:
        if not _GN_ARG_RE.match(value):
            raise ValueError(
                f"Invalid --gn-arg '{value}': expected key=value, e.g. "
                'symbol_level=2 or target_cpu="arm64"'
            )
    return args


def _parse_toolchain_ids(values: Optional[List[str]]) -> dict[str, str]:
    identity = {}
    for value in values or ():
        name, separator, item = value.partition("=")
        if not separator or not name.strip() or not item.strip():
            raise ValueError(
                f"Invalid --toolchain-id '{value}': expected non-empty NAME=VALUE"
            )
        name = name.strip()
        if name in identity:
            raise ValueError(f"Duplicate --toolchain-id name: {name}")
        identity[name] = item.strip()
    return identity


def _print_plan(projection: _PlanProjection) -> None:
    """Print the composed steps + required env; env values never shown."""
    for line in projection.header:
        typer.echo(line)
    if projection.plan_env:
        _print_required_env("plan", projection.plan_env)
    for arch_name, steps in projection.arch_plans:
        typer.echo("")
        typer.echo(f"{arch_name} ({len(steps)} steps):")
        for i, name in enumerate(steps, start=1):
            typer.echo(f"  {i:2}. {name}")
        _print_required_env(arch_name, required_env(steps))


def _print_required_env(label: str, env_vars: Sequence[str]) -> None:
    typer.echo("")
    if not env_vars:
        typer.echo(f"Required env ({label}): none")
        return
    typer.echo(f"Required env ({label}):")
    for var in env_vars:
        marker = "✓ set" if os.environ.get(var) else "✗ MISSING"
        typer.echo(f"  {var}  {marker}")


def _resolve_profile_path(profile: Path) -> Path:
    """Accept a bare profile name (nightly-ci) or a path to a yaml file."""
    if profile.exists():
        return profile
    candidate = (
        paths.get_package_root() / "bos_build" / "profiles" / f"{profile.name}.yaml"
    )
    if candidate.exists():
        return candidate
    raise ValueError(f"Profile not found: {profile} (also tried {candidate})")


def _resolve_chromium_src(
    chromium_src: Optional[Path], allow_missing: bool = False
) -> Path:
    """chromium_src: CLI > CHROMIUM_SRC env > error (same as direct mode)."""
    from ..lib.env import EnvConfig

    src = chromium_src or EnvConfig().chromium_src
    if not src:
        raise ValueError(
            "chromium_src required!\n"
            "Provide via one of:\n"
            "  --chromium-src PATH\n"
            "  CHROMIUM_SRC environment variable"
        )
    src = Path(src)
    if not src.exists() and not allow_missing:
        raise ValueError(f"chromium_src does not exist: {src}")
    return src


def _resolve_source_sha(repo_root: Path, expected_sha: Optional[str] = None) -> str:
    """Return the checkout commit permitted for source-resource provenance."""
    result = subprocess.run(
        ["git", "rev-parse", "HEAD"],
        cwd=repo_root,
        capture_output=True,
        text=True,
        check=True,
    )
    sha = result.stdout.strip()
    if not re.fullmatch(r"[0-9a-fA-F]{40}", sha):
        raise ValueError("source mode could not resolve a full checkout SHA")
    if expected_sha is not None:
        if not re.fullmatch(r"[0-9a-fA-F]{40}", expected_sha):
            raise ValueError("--source-sha must be a full commit SHA")
        if sha != expected_sha:
            raise ValueError("--source-sha does not match HEAD")
    changed = subprocess.run(
        ["git", "diff", "--name-only", "HEAD", "--"],
        cwd=repo_root,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.splitlines()
    if changed:
        allowed = {
            "browser/BROWSEROS_VERSION",
            "tools/build/bos_build/config/BROWSEROS_BUILD_OFFSET",
        }
        unexpected = sorted(set(changed) - allowed)
        if expected_sha is None or unexpected:
            detail = ", ".join(unexpected or sorted(changed))
            raise ValueError(
                "source mode requires a clean tracked checkout; changed: " + detail
            )
    return sha
