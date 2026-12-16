# BrowserOS

Start with [CONTRIBUTING.md](CONTRIBUTING.md) for setup and pull requests. Public-only work (`agent/`, docs, and public build or product files) requires no `browser/chromium/` checkout or private repo access.

- **Agent, extensions, servers, or Neo SDK** — Follow the [agent workspace rules](agent/CLAUDE.md) and any `CLAUDE.md` along the path to the files you change. For the neo cockpit and MCP server, use the [neo setup guide](agent/CONTRIBUTING.md).
- **Browser builds and Chromium patches** — Read the [browser setup guide](tools/build/README.md) before working with Chromium. Run the CLI from `tools/build/`. Public product assets live under `browser/products/`. Follow [Chromium patch branches](#chromium-patch-branches) before editing patches or running a build that reads `browser/chromium/`. For build and release tooling, follow the [bos_build guide](tools/build/bos_build/README.md).
- **User docs** — Follow the [docs workflow](.claude/skills/write-docs/SKILL.md) when adding or updating a feature page.

## Chromium patch branches

Keep three trees separate: this public worktree, the ignored standalone `browseros-ai/chromium-patches` clone at `browser/chromium/` (own `.git/` directory), and Chromium source (`--chromium-src`). Where worktree pairing is enabled, new worktrees start with `browser/chromium/` on this worktree's exact branch (including any suffix)—tracking `origin/<branch>` if present, else started from `origin/main` with no automatic push.

Before editing patches or building against a paired `browser/chromium/`, verify from the BrowserOS root:

```sh
outer=$(git symbolic-ref --quiet HEAD) &&
[ ! -L browser ] && [ ! -L browser/chromium ] && [ -d browser/chromium/.git ] && [ ! -L browser/chromium/.git ] &&
root="$(pwd -P)/browser/chromium" &&
[ "$(git -C browser/chromium rev-parse --path-format=absolute --show-toplevel)" = "$root" ] &&
[ "$(git -C browser/chromium rev-parse --path-format=absolute --git-common-dir)" = "$root/.git" ] &&
git -C browser/chromium remote get-url origin | grep -iEq '^(https://github\.com/|ssh://git@github\.com/|git@github\.com:)browseros-ai/chromium-patches(\.git)?$' &&
patch=$(git -C browser/chromium symbolic-ref --quiet HEAD) &&
[ "$patch" = "$outer" ] &&
printf 'verified: %s\n' "${patch#refs/heads/}"
```

- **Verified** — Work directly on that branch and skip `browseros patches ensure` (on a clean checkout it can select remote `main` and detach `HEAD`, and `--ref` can reject a local-only branch or detach `HEAD`). For [`bpatch`](tools/bpatch/README.md), capture `export PATCH_STORE="$PWD/browser/chromium/chromium_patches"` at the BrowserOS root before changing directories and pass `--store "$PATCH_STORE"` on every invocation (the global default can point to another clone; leave global `bpatch` config untouched). Open the patch PR from `browser/chromium/` separately and merge it before a dependent BrowserOS PR.
- **Missing expected pair** — Stop and inspect why `browser/chromium/` is absent before editing or running `patches ensure`.
- **Ordinary unpaired worktree (`browser/chromium/` absent)** — With private access, confirm `browser/` is a real directory and `browser/chromium` is genuinely absent (including dangling links) before creating the initial clone from the BrowserOS root: `[ -d browser ] && [ ! -L browser ] && [ ! -e browser/chromium ] && [ ! -L browser/chromium ] && (cd tools/build && uv sync && uv run browseros patches ensure)`. If that guard fails, stop and preserve existing work.
  - **Build-only** — Use that `main` checkout as-is.
  - **Patch edits** — Unless `browser/chromium/` is already on `<branch>` (a fresh `patches ensure` checks out `main`), switch from the BrowserOS root—track `origin/<branch>` if present, else `git -C browser/chromium switch --no-track -c <branch> origin/main`—then re-verify.
- **Present or unsafe path, verification failed** — Stop even if `browser/chromium/` is missing, and preserve existing edits, untracked files, and unpushed commits. Confirm `browser/chromium/.git` is a real directory before running git there so git never walks up to this repo; resolve a missing/symlinked `browser/`, empty dir, dangling or live symlink, linked worktree, unexpected origin, detached `HEAD`, or branch mismatch before proceeding.
