# BrowserOS Browser (Chromium Fork)

Custom Chromium build with AI agent integration, enhanced privacy patches, and native MCP support.

> Built with Python 3.12+ · Licensed under [AGPL-3.0](../../LICENSE)

## What This Is

The build CLI in `tools/build/` reads branding and product data from `browser/` and writes logs and releases there. Building the browser also requires the private patch store in `browseros-ai/chromium-patches`. You can develop [BrowserOS neo](../../packages/browseros-agent/CONTRIBUTING.md) without it.

BrowserOS patches add:
- Native AI agent sidebar and new tab integration
- MCP server endpoints baked into the browser
- Enhanced privacy via [ungoogled-chromium](https://github.com/ungoogled-software/ungoogled-chromium) patches
- Custom branding, icons, and entitlements
- Keychain access group management (macOS)
- Sparkle auto-update framework (macOS)

## Prerequisites

| Requirement | Details |
|-------------|---------|
| **Disk space** | ~100 GB for Chromium source + build artifacts |
| **Python** | 3.12+ with [uv](https://docs.astral.sh/uv/) |
| **macOS** | Xcode + Command Line Tools |
| **Linux** | `build-essential`, `clang`, `lld`, and Chromium's [Linux deps](https://chromium.googlesource.com/chromium/src/+/main/docs/linux/build_instructions.md) |
| **Windows** | Visual Studio 2022, Windows SDK |

## Fetch the patches

With Git access to the private repository, run these commands from the public repo root in each worktree.

```bash
cd tools/build
uv sync
uv run browseros patches ensure
uv run browseros build --preset debug --show-plan
```

`patches ensure` clones the patch store into `browser/chromium/` and prints `patches=<sha>`. Rerun it to update a clean clone to remote `main`. It preserves local changes and unpublished commits.

Check `Chromium patch root:` and `Chromium version:` in the plan before fetching source. The plan needs the patches but no Chromium source checkout.

## Directory structure

```text
BrowserOS/                           public repository
├── tools/
│   ├── build/bos_build/             Python build CLI
│   ├── bpatch/                      Rust patch CLI
│   ├── vendor_uploads/
│   └── release_secrets/
└── browser/
    ├── BROWSEROS_VERSION
    ├── logo.png
    ├── products/
    │   ├── browseros/               branding/ and icons/
    │   └── browserclaw/             branding/, icons/ and dmg/
    ├── entitlements/
    ├── docker/
    └── chromium/                    private Git clone, ignored by BrowserOS
        ├── .git/
        ├── README.md
        ├── .gitattributes
        ├── CHROMIUM_VERSION         pinned Chromium version
        ├── BASE_COMMIT              matching Chromium commit
        ├── chromium_patches/        per-file patches
        │   ├── .store.yaml          base commit and version
        │   └── .features.yaml       feature ownership
        ├── v8_patches/              V8 patches
        └── series_patches/          ordered patch series
            ├── series
            ├── series.linux
            ├── series.macos
            ├── series.windows
            └── windows/
```

## Build the browser

Keep the [Chromium source checkout](https://www.chromium.org/developers/how-tos/get-the-code/) separate from the patch clone. From `tools/build`, pass the source directory to `--chromium-src`. The default debug preset checks out the pinned version, so use a checkout without local work.

```bash
uv run browseros build --preset debug --chromium-src ~/chromium/src
```

See the [build guide](bos_build/README.md) for presets and signing. To select a different patch clone, pass its root to [`--patch-root`](bos_build/docs/build-cli.md#chromium-patch-root).

## Change a patch

1. Create a branch in the private clone at `browser/chromium/`.
2. Make and test the change in your Chromium source checkout. From `tools/build`, use [`bpatch extract`](../bpatch/README.md) with `--store "$PWD/../../browser/chromium/chromium_patches"` and `-C ~/chromium/src` to extract the committed change into this worktree.
3. Review and commit the patch in the private clone. Open a PR there. If the change also needs public app or build code, open a separate BrowserOS PR and merge the patch PR first.

## Signing (macOS)

macOS builds require code signing for Keychain access, Gatekeeper, and notarization:

- Entitlements are in `browser/entitlements/` (app, helper, GPU, renderer, etc.)
- Designated requirements pin to Team ID for Keychain persistence across updates
- The signing module is at `bos_build/steps/sign/macos.py`

## Related Resources

- [Chromium Build Instructions](https://chromium.googlesource.com/chromium/src/+/main/docs/linux/build_instructions.md)
- [ungoogled-chromium](https://github.com/ungoogled-software/ungoogled-chromium) — upstream privacy patches
- [BrowserOS Agent Platform](../../packages/browseros-agent/) — the apps and servers that run with the browser
