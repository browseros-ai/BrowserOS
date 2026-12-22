# Build CLI Reference

Everything `browseros build` can do beyond the common invocations in
[`../README.md`](../README.md). Run these from `tools/build` with the virtual
environment active, or prefix each `browseros` command with `uv run`.
[Fetch the patches](#chromium-patch-root) before planning a browser build.
To run a build that omits `--chromium-src`, set `CHROMIUM_SRC` to the
absolute path of the upstream `src/` directory.

## Seeing and tweaking a plan

The composed plan is always a projection of `plan()` in `core/planner.py` —
generated, never hand-copied, so it cannot drift from what actually runs.

```bash
# Print the composed steps + required env vars and exit
# (works without a chromium checkout)
browseros build --preset release --show-plan

# Comment out steps, as an operation: subtract from the composed plan
browseros build --preset release --skip upload,series_patches

# Resume a checkpointed macOS build originally run with just --preset release
browseros build --preset release --from sign_macos

# One-off GN overrides while iterating (appended last, so they win)
browseros build --preset debug --gn-arg symbol_level=2 --gn-arg dcheck_always_on=true
```

### `--provision none` and cleaning

Use `--no-clean` when building against an already prepared Chromium checkout
with `--provision none`. The release preset enables cleaning by default; its
source reset deletes hook-managed toolchains such as clang and Rust. With no
provisioning step to restore them, the CLI rejects this combination before
touching the checkout, including with `--show-plan`.

To clean and restore the toolchains, use `--provision full` or
`--provision shallow`. `--skip clean` and `--from` remain valid with
`--provision none` when the resulting plan contains no clean step.

### `--skip`

Subtracts **after** composition, so it never re-triggers composition rules —
skipping `sign_windows` will not add `mini_installer`. CLI `--skip` and a
profile's `skip:` list union. Unknown step names fail loudly; a valid step
absent from this plan is a no-op, so a saved `skip:` keeps working as presets
evolve. It is subtraction from the canonical plan, never a copy of it.

### `--from`

Append `--from <step>` to the original command. Keep the same flags,
source, patch contents, configuration and component versions. The build
checks the full plan against saved checkpoints, then starts at the
requested step. For example, keep `--arch universal` and add
`--from merge_universal` to retry the merge without recompiling.

Published universal macOS builds require exact component versions before
the first architecture starts. Keep the same pins when you resume.
Set `BUNDLED_PRODUCT_EXTENSION_VERSION`, `ONBOARDING_RESOURCE_VERSION`
and the product's server version (`BROWSEROS_SERVER_RESOURCE_VERSION` or
`BROWSERCLAW_SERVER_RESOURCE_VERSION`). A preview with `--show-plan`
prints the remaining steps without validating the checkpoints.

CLI-only: a resume is a one-off, so there is no `from:` profile key.

### `--gn-arg`

Repeatable, valid in any mode. Appends GN overrides **after** the flags file and
the product args, so last write wins and `configure` honors them without editing
the committed `config/gn/*.gn` files.

Values are verbatim GN: bools and ints bare, strings with embedded quotes
(`--gn-arg 'target_cpu="arm64"'`). CLI-only by design — a profile that wants
different flags should use a different flags file.

Only the `configure` step writes `args.gn`. A plan that skips it (for example
`--from compile`) reuses the existing file untouched, including any overrides a
previous invocation wrote there.

## Chromium patch root

The default `--patch-root` is `browser/chromium/`. Run
`browseros patches ensure` in each worktree to clone the private
`browseros-ai/chromium-patches` repository there. Git uses your credentials.
The public repo ignores this clone. See the [full layout](../../README.md#directory-structure).

```text
browser/chromium/    --patch-root
├── CHROMIUM_VERSION
├── BASE_COMMIT
├── chromium_patches/           bpatch --store
├── v8_patches/
└── series_patches/
```

```bash
browseros patches ensure
browseros build --preset debug --show-plan
```

Check the final `patches=<sha>` line and the plan's `Chromium patch root:`
and `Chromium version:` lines. A plan reads the patch files without needing
the upstream source tree. Use `--chromium-src` for that separate tree.

- With a clean clone, `patches ensure` fetches and selects remote `main`.
  Moving to another revision detaches HEAD and leaves local branch tips intact.
  Use `browseros patches ensure --ref <commit-or-branch>` to select a revision.
- If the clone has uncommitted changes or unpublished commits, the command
  leaves them in place. It reports the current revision and succeeds without
  `--ref`. With `--ref` it fails so a pinned build cannot silently use local work.
- Set `BROWSEROS_PATCHES_REPO` to override the Git URL for a clone or update.
  An update leaves the configured `origin` unchanged. To build from a clone
  elsewhere, pass its root to `--patch-root`.

```bash
# Select the default clone explicitly.
browseros build --preset debug --patch-root ../../browser/chromium --show-plan

# Preview a plan without private access using the public test fixture.
browseros build --preset debug --patch-root bos_build/testdata/patch_root --show-plan
```

The fixture is for checking plans only. For a real build, the root must
contain the pin files, Chromium patches and ordered series. The pin files
must agree with `chromium_patches/.store.yaml`. If present, V8 patches run
before Chromium patches and must match the Chromium base's V8 gitlink.
Local builds can follow a symlink to the root. Links inside patch inputs
are rejected. Keep `browser/chromium/` as a plain Git clone with its own `.git/`
directory for `patches ensure`.

`--patch-root` works with presets, profiles, modules and phase flags. It
applies to one build invocation. If you provision source separately for
another root, also pass that root's `CHROMIUM_VERSION` file to
`browseros source ensure` via `--version-file`. Build code, profiles, GN flags,
branding, resources, product version and build offset stay in the public repo.

Changes to the pins or patch contents invalidate resume checkpoints.
`--lane-manifest` requires the default patch directory itself. You can
omit `--patch-root` or pass `--patch-root ../../browser/chromium`. An external clone
or a symlink at `browser/chromium/` fails this check.

Builds that write a lane manifest or run the upload step require a clean
Git clone for the patch store. The CLI reads its commit before running any
architecture and verifies it again when writing release evidence. A copied
directory, uncommitted patch or changed checkout stops the build. Plan
previews can still use the fixture, and local builds without release
evidence can still use uncommitted patches.

Each packager saves a hidden `.<filename>.build.json` beside its finished
output. Keep both files for upload retries, including after a clean
`--no-upload` build. The retry checks the product, version, resource mode,
source SHA, patch commit, size and SHA-256 of every selected file before
writing a receipt or uploading anything. If evidence is missing or stale,
rebuild with the intended inputs. Packaging alone cannot establish the
origin of an existing binary.

To produce release evidence, run `series_patches` and `patches` in that
order before `compile`. Universal macOS builds prepare the shared tree
once before compiling both architectures. On Windows, `sign_windows`
or `mini_installer` must produce the installer after compilation. A preset
resumed with `--from` verifies the skipped steps' original patch commit,
prepared tree and output digests, including the Windows installer. Use
`--no-upload` without a lane manifest for local experiments that skip
these inputs. Such packages cannot be uploaded later.

Source-mode lane manifests record the public `candidate_sha` and the private
`patches_sha`. The latter identifies the Chromium pin and all patch sets.
The [release gate and draft checks](release-ci.md#chromium-patch-evidence)
require that commit across platforms.

## Modules profiles — "you own this list now"

For the rare run that genuinely wants an arbitrary sequence, a profile may carry
`modules:` as an explicit opt-in — a local, commentable file that bypasses the
planner entirely:

```yaml
# my-tail.yaml (local only — never shipped)
modules: [compile, sign_macos, package_macos]
build_type: release   # only valid with modules:; defaults to debug
arch: arm64           # single arch only
```

Planner-owned keys (`preset`, `clean`, `provision`, `download`, `sign`,
`upload`, `resource_mode`, `skip`) and the `--skip` / `--from` flags are
rejected alongside `modules:`. You own the list; edit it directly. Shipped
profiles stay switch-based, and a golden test keeps them from drifting.

The profile above needs an already configured output directory. The
following module and phase examples are **plan previews only**. The
`clean` step deletes the output directory, including `args.gn`, and
`compile` requires it. For a fresh build use a preset, which includes
`configure` before `compile`.

Preview a custom module list or list the available steps.

```bash
browseros build --modules clean,compile,sign_macos --product browseros --show-plan
browseros build --list                                # every available step
```

Preview the order the CLI assigns to phase flags.

```bash
browseros build --setup --build --sign --package --show-plan
browseros build --build --sign --show-plan
```

Note that `--prep` does **not** apply `series_patches`. Run
`browseros build -m series_patches` separately if you need them.

## Remote and ephemeral runners

Set `CHROMIUM_ROOT` to the disposable runner's gclient root. Fetch the
patches before provisioning so the source and build use the same pin.
For a pinned run, replace the fetch below with `uv run browseros patches ensure --ref <commit>`.

```bash
uv sync
uv run browseros patches ensure
uv run browseros source ensure --root "$CHROMIUM_ROOT" --reset
uv run browseros source clean-outputs --root "$CHROMIUM_ROOT" --all-products --arch x64
uv run browseros build --profile release-ci --chromium-src "$CHROMIUM_ROOT/src" --arch x64
```

The complete preparation command holds the checkout lock, fetches the exact
missing pin, resets source and managed dependencies, then runs sync/hooks.
Omit `--reset` to preserve local changes; conflicting checkout/sync operations
fail without silently discarding work. `--step checkout` and `--step sync` remain
partial-operation compatibility commands. Cache restore/save also hold the lock;
archives exclude lock files. Hosted roots remain exclusive to their workflow job.

macOS CI uses `source workspace` through `macos-chromium-workspace.sh`: it refreshes
the persistent base once and holds its lock through every requested product copy.
Per-product output/resource cleanup follows; `release-ci` and `nightly-macos`
then skip source cleanup and provisioning. `source cleanup-workspaces` removes
owned copy contents but retains small ownership markers and lock directories so
waiting processes cannot acquire a replacement lock inode. Local release and
explicit `--modules clean` retain their reset behavior.

## Concurrency

Every build takes an exclusive lock on its Chromium checkout, keyed by the
resolved `src` path and held regardless of product. A second build against the
same checkout fails fast and tells you who holds it. Pass `--lock-wait` to queue
behind it instead.

Release builds run `git reset`, `git clean`, and patch application in one shared
checkout, which is why the lock exists. The lock file sits next to the gclient
root rather than under `src/`, so `git clean` cannot delete it mid-build.

## Products

A product is one file: `products/<id>/product.py` with a
`ProductDescriptor.define()` call — about five irreducible inputs, roughly forty
fields derived by convention, keyword overrides for deviations — plus its server
bundle definitions. Verify with:

```bash
browseros product doctor          # identity uniqueness + branding assets
```
