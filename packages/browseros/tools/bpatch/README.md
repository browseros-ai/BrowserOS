# bpatch

## What It Is

`bpatch` manages the BrowserOS Chromium patch store with one model: a checkout's patched state is `base + store`. `apply` converges a checkout to that state with minimal file writes, preserving unchanged file mtimes so incremental Chromium builds survive ordinary patch updates. `extract` folds checkout commits back into net per-file diffs against the store base, so create/delete and modify/revert history noise does not become store state. Checkout state lives in git commit trailers; there is no long-lived `.bpatch` state file.

The tool is built for three operators: a human doing the daily loop, cron applying unattended store updates, and an agent walking a Chromium base upgrade through conflicts and repin.

## Quick Start

Install `bpatch` with `make install` from `packages/browseros/tools/bpatch`.
Use Git 2.40 or newer. Base upgrades use `git merge-tree --write-tree --merge-base`. Set `PREFIX` to choose the final binary directory, for example `make install PREFIX=/usr/local/bin`.

For a partial clone of the patch store, use Git 2.45 or newer so the stamped revision check stays local. Git 2.40–2.44 can attempt a lazy fetch and report an error when the stamp comes from another repository. A full clone avoids that limitation.

With Git access to `browseros-ai/chromium-patches`, start at the public repo root. Fetch the private clone for this worktree and display the store path without changing your machine config.

```bash
cd packages/browseros
uv run browseros patches ensure
bpatch --store "$PWD/chromium/chromium_patches" ls
```

The build CLI reads the [whole patch clone](../../README.md#directory-structure). Point `bpatch` one level deeper, at the per-file Chromium patches.

```text
packages/browseros/chromium/    private Git clone, ignored by BrowserOS
├── CHROMIUM_VERSION
├── BASE_COMMIT
├── chromium_patches/           bpatch --store
│   ├── .store.yaml
│   └── .features.yaml
├── v8_patches/
└── series_patches/
```

Choose how `bpatch` will find the store after you switch to your Chromium source checkout.

- **Per worktree.** From `packages/browseros`, run `export PATCH_STORE="$PWD/chromium/chromium_patches"`. Then add `--store "$PATCH_STORE"` to each command, for example `bpatch --store "$PATCH_STORE" status`. The flag applies to one invocation.
- **Persistent default.** From `packages/browseros` in a long-lived worktree, run `bpatch init chromium/chromium_patches`. This saves the absolute path in `~/.config/bpatch/config.toml`. The examples below that omit `--store` assume this setup.

Checkout aliases are optional and live in the same config file:

```toml
# ~/.config/bpatch/config.toml
store = "/Users/dev/BrowserOS/packages/browseros/chromium/chromium_patches"

[checkouts]
ch1 = "/Users/dev/ch1-src"
ch2 = "/Users/dev/ch2-src"
```

Without a checkout selector, `bpatch` discovers the checkout from the current directory as before.

List the machine-level paths from anywhere:

```console
$ bpatch ls
config     /Users/dev/.config/bpatch/config.toml
store      /Users/dev/BrowserOS/packages/browseros/chromium/chromium_patches
checkouts
  ch1              /Users/dev/ch1-src
  ch2              /Users/dev/ch2-src
```

Run the daily loop from the upstream Chromium source checkout, or select it with `-C`. When extracting changes, create a branch inside the private clone first. Commit the resulting patches and open the patch PR there.

Daily loop:

```console
$ bpatch status
base     148.0.7204.1 (9f8e7d6)
store    ~/BrowserOS/packages/browseros/chromium/chromium_patches @ 8c1f2ab   (2 revs ahead)
applied  store @ 55e0d3c  ·  41 feature commits  ·  last: feat: llmchat
tree     clean — no drift

$ bpatch diff
apply would touch 3 files · 1 feature:
  llmchat   M chrome/browser/ui/llmchat/panel.cc
            M chrome/browser/ui/llmchat/panel.h
            A chrome/browser/ui/llmchat/resize_util.cc
rebuild scope: no BUILD.gn / *.gni / include-fanout files touched → small incremental

$ bpatch apply
apply: store 8c1f2ab (delta vs applied 55e0d3c: 3 files)
  ✓ 3 files written · 3,161 store-managed files untouched (content + mtime preserved)
  ✓ commit 7ab19c2 "feat: llmchat #2"   [Bpatch-Store-Rev: 8c1f2ab]
converged. → incremental build will recompile ~1 target dir

$ bpatch annotate
claimed 41 -> 12 feature commits
resources 214 -> 1 commit "resource: bos_build outputs"
next: bpatch extract <annotated-rev-range> to fold feature commits into the store
```

The same checkout-scoped commands can target an alias or path from any directory:

```console
$ bpatch status ch1
$ bpatch diff ch1
$ bpatch apply ch1
$ bpatch -C ch1 extract HEAD~1..HEAD
```

## Verbs

Global flags:

| Flag | Meaning |
| --- | --- |
| `--store <STORE>` | Use this `chromium_patches` directory instead of `~/.config/bpatch/config.toml` for store-reading commands. |
| `-C, --checkout <CHECKOUT>` | Use a checkout alias or path instead of discovering from cwd. |
| `--json` | Emit one JSON object, suppress progress and prompts. |

| Verb | Flags | Exit codes | Use |
| --- | --- | --- | --- |
| `bpatch init [STORE]` | global flags | `0`, `1` | Write `store = "<abs path>"` to `~/.config/bpatch/config.toml`, preserving other config keys and comments. |
| `bpatch status` | global flags | `0`, `3`, `1` | Show checkout base, store rev, applied trailers, and drift. |
| `bpatch diff` | global flags | `0`, `3`, `1` | Preview changes by feature, rebuild scope, pending store stamps and preserved checkout paths. |
| `bpatch apply` | `--pull`, global flags | `0`, `2`, `3`, `1` | Converge the checkout or report conflicts/drift. Use `--pull` only on a branch with an upstream. |
| `bpatch annotate` | `--rest <NAME>`, `--triage`, global flags | `0`, `2`, `3`, `1` | Commit dirty bos_build output into feature commits, one resource commit for `store:false` groups, and report unclaimed leftovers. |
| `bpatch extract [SPEC]` | `--feature <FEATURE>`, `--commit`, `--repin`, global flags | `0`, `3`, `1` | Extract `<rev>` or `<rev1>..<rev2>` into the store, or repin existing store patches to the checkout base. |
| `bpatch feature list` | global flags | `0`, `1` | List features, owned patch counts, and last applied sequence numbers. |
| `bpatch feature add <NAME> [PATH...]` | `--path <PATH>`, `--desc <DESCRIPTION>`, `--store=false`, `--from-dirty`, `--commit`, global flags | `0`, `1` | Append paths to `.features.yaml`, or claim currently unclaimed dirty paths into a feature/resource group. |
| `bpatch alias add <NAME> <PATH>` | global flags | `0`, `1` | Add or update a checkout alias in `~/.config/bpatch/config.toml`. |
| `bpatch alias list` | global flags | `0`, `1` | List checkout aliases. |
| `bpatch alias remove <NAME>` | global flags | `0`, `1` | Remove a checkout alias. |
| `bpatch ls` | `--store`, `--json` | `0`, `1` | List the configured patch store and registered checkout aliases without discovering a checkout. |
| `bpatch abort` | global flags | `0`, `1` | Remove a pending conflict session. |
| `bpatch continue` | `--materialize`, global flags | `0`, `2`, `1` | Materialize conflict markers or finish a conflict session after resolution. |

`extract` also has a hidden `--accept-suggestions` flag used by integration tests and scripted TTY bypasses; normal non-interactive routing should use `--feature <FEATURE>` or accept the `needs-feature` JSON result.

`ls` is machine-level and does not accept `-C/--checkout`. It reads the configured store and aliases from `~/.config/bpatch/config.toml`; `--store <STORE>` only overrides the displayed store path for that invocation.

`status`, `diff`, `apply`, `abort`, and `continue` also accept an optional positional checkout selector, for example `bpatch apply ch1`. Use `-C/--checkout` for verbs with their own positional arguments, such as `extract`.

### Switching patch stores

When the current store lacks the stamped revision, `status` and `diff` say the checkout was stamped from another repo. On the same Chromium base, `apply` enforces the new store's declarations, including modes and deletions, even if an annotation changed a file after the stamp. Paths excluded with `store: false` stay outside this comparison.

For paths absent from the new store, `apply` compares the recorded checkout tree with the new store. It reverts a dropped patch only when a feature apply last changed the path on the first-parent history through the stamp and no later edit superseded it. A state-only stamp records the revision without claiming files.

`diff` and `apply` group preserved paths by the last commit to touch them. Text shows a count and up to three paths per group. The JSON `preserved` list includes every path. A clean preview can report `changes` with zero files when only the stamp needs updating. After `apply` records it, a repeat reports `converged`.

During migration, `diff --json` reports `result` as `"drift"` (process exit 0) when local changes or an untracked file block the write. It still shows the planned changes. `apply` refuses with exit 3. Both commands refuse with exit 3 if migration would displace a preserved tracked file or use a stamp from a different Chromium base.

When the stamped revision is available, `diff` keeps its file-only result. It reports `converged` for zero changed files and `changes` otherwise, even with local drift or a metadata-only advance.

## Exit Codes

| Code | Meaning |
| --- | --- |
| `0` | Initialized, converged, applied, extracted, repinned, listed, added, aborted, or completed. |
| `2` | Conflicts are pending or conflict files remain unresolved. |
| `3` | Drift/refusal or `extract` needs a feature decision. |
| `1` | CLI, git, lock, config, or unexpected error. |

With `--json`, commands emit a single object. Successful `status` and `diff` previews include `result` and omit `exit`. Use the process exit code for these previews. Migration refusals that stop planning include `result`, `reason` and `exit`.

## Annotating bos_build Output

`annotate` is for a Chromium checkout dirtied by bos_build's patch/build pipeline. It classifies dirty paths with the same ownership rules as the store:

- paths with patch files or `store: true` feature entries become feature commits;
- paths owned by `store: false` feature entries become one `resource: bos_build outputs` commit;
- unclaimed paths are left dirty, reported with `bpatch feature add ...` suggestions, and return exit 3.

```console
$ bpatch annotate
claimed 3088 -> 41 feature commits
resources 214 -> 1 commit "resource: bos_build outputs"
unclaimed 2 (left in working tree):
  chrome/browser/browseros/wallet/service.cc                 suggest: bpatch feature add wallet chrome/browser/browseros/wallet/ --desc "feat: wallet"
exit 3

$ bpatch annotate --rest wip-frame-experiments
rest 2 -> 1 commit "wip: wip-frame-experiments"
```

Use `--triage --json` when an agent needs the unclaimed-path plan without opening an editor. Annotate commits carry `Bpatch-Base` and `Bpatch-Annotated`; they intentionally do not claim a store revision. After feature commits are reviewed, fold them back with `bpatch extract <rev-range>`.

Start in `packages/browseros` with a clean Chromium source checkout at the pinned base. Create a branch in the private clone before editing it. Run the resource steps, then claim their outputs in this worktree's store. The global `--store` selects the directory to edit. The feature flag `--store=false` marks the files as generated resources.

```console
$ uv run browseros build --modules download_resources,resources,bundled_extensions,chromium_replace,string_replaces --chromium-src ~/chromium/src
$ bpatch --store "$PWD/chromium/chromium_patches" -C ~/chromium/src feature add build-resources --store=false --from-dirty
scanned 217 dirty paths · collapsed to 9 dirs + 12 files · 214 new, 3 already claimed
updated feature "build-resources" in .features.yaml
next: --commit to commit the store repo
```

## Troubleshooting

If `status`, `diff`, or `apply` cannot find a Chromium checkout, point `-C` at the upstream source tree containing the base commit. From `packages/browseros`, you can select both paths explicitly.

```bash
bpatch --store "$PWD/chromium/chromium_patches" -C ~/chromium/src status
```

## Cron Recipe

Dedicate one BrowserOS worktree and one Chromium source checkout to this job. Set `BROWSEROS_ROOT` and `CHROMIUM_SRC` to their absolute paths. Give the job Git read access to the private repo and put `uv`, `bpatch`, `jq` and `autoninja` on its `PATH`. This example assumes a configured macOS arm64 debug build.

**Prevent overlapping runs.** Configure the scheduler to skip or queue the next run until the entire script exits. Reserve both the managed store and the source checkout from before `patches ensure` through the end of `autoninja`. Other jobs and manual work must use their own pair. The `bpatch` checkout lock covers only `apply`. A second refresh could change the store while the first apply reads it, or a second apply could change source during compilation.

The script also uses an atomic `mkdir` to reject a duplicate launch for this dedicated pair. If a killed job leaves the lock directory behind, confirm that all three commands have stopped before removing it.

```bash
#!/bin/bash
set -euo pipefail
lock_dir="$BROWSEROS_ROOT/.bpatch-refresh.lock"
mkdir "$lock_dir"
trap 'rmdir "$lock_dir"' EXIT

cd "$BROWSEROS_ROOT/packages/browseros"
uv run browseros patches ensure --ref main
result=$(bpatch --store "$PWD/chromium/chromium_patches" -C "$CHROMIUM_SRC" apply --json)
printf '%s\n' "$result"
if jq -e '.files_changed > 0' <<<"$result" >/dev/null; then
  cd "$CHROMIUM_SRC"
  autoninja -C out/Default_browseros_arm64 chrome
fi
```

`patches ensure` can detach HEAD when it advances the clone, so apply without `--pull`. The explicit `--ref main` stops the script before apply if the clone contains local changes or unpublished commits. Without a ref, the command can preserve local work and exit successfully. A converged checkout reports `files_changed: 0` and skips the build.

## Agent Upgrade Guide

```console
[agent] ❯ git checkout 149.0.7250.0 && gclient sync        # new base, tool-agnostic
[agent] ❯ bpatch apply --json
{"result":"conflicts","base":"149.0.7250.0","merged":3161,"conflicts":[
  {"file":"chrome/browser/ui/browser_command_controller.cc","feature":"claw-commands","kind":"content"},
  {"file":"chrome/app/chrome_main_delegate.cc","feature":"bootstrap","kind":"content"}],
 "worktree_touched":false,"exit":2}

# nothing on disk changed yet — abort here would cost zero.
[agent] ❯ bpatch continue --materialize
2 files written with conflict markers; 3,161 clean files staged for convergence

[agent edits the 2 files, resolves markers]

[agent] ❯ bpatch continue
  ✓ converged on base 149.0.7250.0 · 41 feature commits authored
    [Bpatch-Store-Rev: 8c1f2ab · Bpatch-Base: 149.0.7250.0]

[agent] ❯ bpatch extract --repin
re-diffed 3,163 patches against base 149.0.7250.0 (2 content changes from conflict fixes)
store base pin: 148.0.7204.1 → 149.0.7250.0
next: bpatch extract --commit   (store repo commit: "chore: repin to 149.0.7250.0")
```

Before `continue --materialize`, `bpatch abort` only deletes the session file; the worktree has not been touched. A pending conflict session blocks `bpatch apply`; finish with `bpatch continue` or clear it with `bpatch abort`. When git plumbing fails during materialization or conflict completion, error messages include the exact `git read-tree`, `git update-index`, or recovery command to run manually.

## Store Layout

`chromium_patches/` contains:

| Path | Meaning |
| --- | --- |
| `<chromium/path>` | One git-style unified diff per Chromium-relative path, mirrored under the Chromium tree layout. |
| `.features.yaml` | Hidden canonical feature registry inside the store. Mutations append blocks so existing comments and bytes are preserved. |
| `.store.yaml` | Hidden base pin metadata: `base_commit` and `base_version`. |

Use `ls -a` to see the store metadata files. They are dot-prefixed so generic patch-tree walkers see only Chromium patch files when they scan visible entries.

`.features.yaml` entries can own exact files or directory prefixes ending in `/`. `extract` matches exact paths first, then prefixes, then reports or creates the nearest feature decision.

Set `store: false` on feature groups for build-owned resources that should be committed by `annotate` but skipped by `extract`, `apply`, `status`, and `diff` store-convergence math:

```yaml
features:
  build-resources:
    description: "resource: bos_build outputs"
    store: false
    files:
      - chrome/BROWSEROS_VERSION
      - chrome/app/theme/chromium/
```

## Cutover Notes From `tools/patch`

The old Go tool has been removed from the repo. The private clone's `chromium_patches/.features.yaml`
is now the single feature registry for both bpatch and bos_build's Python patch
reader.

| Old `tools/patch` behavior | New `bpatch` path |
| --- | --- |
| `status` | `bpatch status` |
| `diff` | `bpatch diff` |
| `apply` / checkout catch-up | `bpatch apply` |
| annotate dirty bos_build output | `bpatch annotate` |
| refresh a managed store before applying | [Cron recipe](#cron-recipe) |
| `extract` | `bpatch extract <rev>` or `bpatch extract <rev1>..<rev2>` |
| feature inventory | `bpatch feature list` |
| feature creation/top-up | `bpatch feature add <name> <path> [--desc ...]` or `bpatch feature add <name> --from-dirty` |
| checkout aliases | `bpatch alias add <name> <path>`, then `bpatch apply <name>` or `bpatch -C <name> ...` |
| machine path listing | `bpatch ls` |
| conflict abort | `bpatch abort` |
| conflict continue | `bpatch continue` or `bpatch continue --materialize` |
| base repin/rebase-store flow | `bpatch extract --repin` |

Not carried over in v1:

- `.bpatch` state files; state is recovered from commit trailers and git trees.
- `publish`, `add`, `remove`, and `skip` flows.
- Branch-rebuild refresh machinery; convergence is tree-based and minimal-touch on same-base updates.
- `feature move`; feature mutation is append-only for now.

## Known V1 Limits

- Renames materialize as delete+add.
- Delete-kind merge conflicts refuse loudly at materialization.
- First extract/repin normalizes legacy abbreviated `index` lines per file as content changes touch them; change counts ignore `index` lines.
