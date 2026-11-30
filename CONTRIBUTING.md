# Contributing to BrowserOS neo

Thanks for being here. Whether you are fixing a bug, building a feature, improving docs, or just poking around, we are glad to have you.

BrowserOS neo ships from this one repo, and there are two places you can work. Pick the one that matches what you want to change.

## Pick your path

| Path | You would work on | Stack | Cost to set up |
|---|---|---|---|
| **[BrowserOS neo](packages/browseros-agent/CONTRIBUTING.md)** | The cockpit new tab, the MCP surface agents connect to, session replay | TypeScript, React, Rust | ~15 minutes |
| **Browser** | Chromium patches, the build system, platform features | C++, Python | ~100GB disk, hours |

Most contributors start with BrowserOS neo, which lives in `packages/browseros-agent`.

## Before you start

**Use Bun.** It is the only supported package manager and runtime for the agent monorepo. `packages/browseros-agent/package.json` pins the version and sets every alternative to `please-use-bun`, so npm, yarn and pnpm are rejected outright.

Install it by following [the Bun installation guide](https://bun.sh/docs/installation). CI installs the exact pinned version by reading that same `package.json`, so matching it locally keeps you on the same dependency resolution. Check yours with `bun --version`.

The BrowserOS neo guide lists what else it needs.

## Rust build caching

Optional, and only worth it if you keep several worktrees of this repo. If you build in one checkout, skip this section entirely.

Cargo keys build output by filesystem path, so every worktree compiles its own complete copy of the dependency graph. Nothing reclaims that: the Cargo Book's [`[cache]` docs](https://doc.rust-lang.org/cargo/reference/config.html#cache) note that automatic cache tracking "is currently only implemented for the global cache in Cargo's home directory" and that "support for tracking build artifacts is not yet implemented" ([cargo#13136](https://github.com/rust-lang/cargo/issues/13136)). There is no size cap and no garbage collection. On one contributor machine the agent platform's Rust output reached 38GB spread over five ad-hoc layouts, one of them a pool stranded by a worktree that no longer existed.

Two layers fix two different problems. They get conflated constantly, so keep them apart.

### Layer one: sccache, shared across every worktree

[sccache](https://github.com/mozilla/sccache) wraps rustc and caches compilations by content. It is safe to share because it keys on a hash of the compiler inputs: source file contents, arguments, working directory, environment, externs and target spec. Change any of them and the key changes, so another worktree gets a cache miss rather than your artifact.

A shared `target/` or a shared `build-dir` is the opposite. Those are keyed by path, and cargo will hand one tree another tree's stale rlib. That is not hypothetical here: a stale `claw-api` rlib once produced phantom `E0609` "no field" errors against a DTO whose source plainly had the field.

**Point cargo at it** in your own `~/.cargo/config.toml`, and give the cache a size cap, which is the only hard ceiling in this design:

```toml
# ~/.cargo/config.toml
[build]
rustc-wrapper = "sccache"
```

```toml
# macOS: ~/Library/Application Support/Mozilla.sccache/config
# Linux:  ~/.config/sccache/config
[cache.disk]
size = 21474836480  # 20GB
```

**Then two environment variables that most sccache guides leave out.** Without them you will conclude the tool is broken: cargo fails outright on the first, and cross-worktree hit rates sit at zero without the second.

```bash
# In your shell profile. Cargo sets CARGO_INCREMENTAL=1 for workspace members in
# the debug profile and sccache exits with an error on it. `cache` caches those
# crates anyway; `1` lets the build through but leaves them uncached.
export SCCACHE_ALLOW_INCREMENTAL=cache
```

#### `SCCACHE_BASEDIRS`, and the mistake that makes it a no-op

Start with what you get for free: registry and git dependencies already hit across worktrees with `SCCACHE_BASEDIRS` unset, because their source already lives at one shared path under `$CARGO_HOME/registry`. Dependencies are the bulk of the compile, so most of the win needs no configuration at all. What `SCCACHE_BASEDIRS` adds is this repo's own workspace lib crates, which otherwise never hit across trees.

It works by stripping a base prefix from paths before hashing, and that is where the obvious reading goes wrong. **Listing a common parent does nothing.** Strip the directory your checkouts happen to sit under and what remains still differs per tree, so the paths still fail to match. Every checkout root has to appear in the list in its own right. Measured on a two-crate workspace built at two paths with the cache wiped between runs, the workspace lib crate went from a 0% hit rate, both with the variable unset and with only the common parent listed, to 100% once both checkout roots were listed.

Absolute paths only, colon separated (semicolons on Windows). The longest matching prefix wins, so a parent that sneaks into the list is harmless; what matters is that the roots are there too:

```bash
export SCCACHE_BASEDIRS="$HOME/code/BrowserOS:$HOME/code/worktrees/BrowserOS/my-tree"
```

Maintaining that by hand gets old, so generate it from wherever your checkouts live. In zsh:

```zsh
typeset -a roots
roots=( $HOME/code/*(N/) $HOME/code/worktrees/*/*(N/) )
export SCCACHE_BASEDIRS="${(j.:.)roots}"
```

**The sccache server reads this once at startup, not per compile.** Create a worktree and nothing changes until you restart the server, which is the usual explanation for a mysteriously cold cache on a tree you just made:

```bash
sccache --stop-server   # the next invocation starts a fresh server and re-reads the list
```

One last consequence: a hit can return a crate compiled under a different directory, so debug info and panic messages may name that directory unless you remap it with `--remap-path-prefix`.

### Layer two: a per-worktree build directory

This is the layer that keeps you correct. [`build.build-dir`](https://doc.rust-lang.org/cargo/reference/config.html#buildbuild-dir) has been stable since Cargo 1.91 and supports path templating, so each worktree gets its own directory with no environment variable and no shell hook:

```toml
# ~/.cargo/config.toml
[build]
rustc-wrapper = "sccache"
build-dir = "{cargo-cache-home}/build/{workspace-path-hash}"
```

`{workspace-path-hash}` resolves to a hash of the manifest path, which is what makes this per-worktree automatically.

**Use the config file, not an exported `CARGO_BUILD_BUILD_DIR`.** The dev supervisor spawns its own cargo, and an exported variable only reaches the shell that exported it, so environment-variable isolation silently stops applying the moment the dev stack starts. A config file is re-read on every cargo invocation, including the ones tooling spawns.

Two templating limits to save you a confusing afternoon: `build-dir` expands only `{workspace-root}`, `{cargo-cache-home}` and `{workspace-path-hash}`, and it is not shell-expanded, so `~` and `$HOME` do not work. `build.target-dir` supports no templating at all.

The dev watcher is unaffected either way. `packages/browseros-agent/tools/dev/cmd/watch.go` deliberately pins both `CARGO_TARGET_DIR` and `CARGO_BUILD_BUILD_DIR` to `target/dev-watch` so that a developer's own build-dir cannot move its intermediates somewhere shared. Cargo locks a build directory for the whole build, so sharing one buys lock contention on top of staleness.

### Check that it works

```bash
cd packages/browseros-agent
sccache --show-stats      # requests, hits, misses, and cache size against the cap
bun run build:rust
sccache --show-stats      # compile requests and cache hits should both have moved
```

Then confirm each worktree really is getting its own directory. Run this from two different worktrees; the hashed names must differ:

```bash
ls "${CARGO_HOME:-$HOME/.cargo}/build"
```

### What it does not do

- **Nothing that invokes the system linker is cached.** sccache says so itself: `bin`, `dylib`, `cdylib` and `proc-macro` crates always reach the linker, however `SCCACHE_BASEDIRS` is set.
- **Dependencies are where the win is.** sccache caches registry and git dependency compilations by content, which is the scope [`packages/browseros-agent/tools/remote-builds/README.md`](packages/browseros-agent/tools/remote-builds/README.md) documents for the shared build pool. Workspace lib crates hit across trees only once `SCCACHE_BASEDIRS` enumerates your checkout roots; without that they reach rustc every time.
- **It is not a disk quota.** The size cap covers the sccache cache only. Per-worktree build directories still grow without limit, because cargo does not collect them.

### When disk gets tight

```bash
# What is actually holding the space
du -sh "${CARGO_HOME:-$HOME/.cargo}/build"/* | sort -h | tail

# Drop one worktree's build directory; cargo rebuilds it on the next build
rm -rf "${CARGO_HOME:-$HOME/.cargo}/build/<hash>"
```

For a scheduled sweep, [`cargo-clean-all`](https://github.com/dnlmlr/cargo-clean-all) finds every cargo project under a directory and reports what it can free before deleting, with `--keep-days` and `--keep-size` filters:

```bash
cargo install cargo-clean-all
cargo clean-all --keep-days 7 ~
```

`cargo-sweep` used to be the tool for this. Its README now states that it is unmaintained and points at `cargo-clean-all`.

### Keep all of it on your machine

Everything above belongs in your own `~/.cargo/config.toml` and shell profile. **Do not add a `.cargo/config.toml` to this repository.** CI caches Rust builds with `Swatinem/rust-cache@v2`, which captures workspace `target/` directories, so a committed `build-dir` pointing outside `target/` would move intermediates where that cache cannot see them and every CI run would rebuild from scratch. This repo has already been through that once, and the cache keys still carry a comment about it. Where CI genuinely needs a separate build directory, it pins one inside `target/` on purpose.

## Browser development

Building the Chromium fork is a different kind of work from the agent platform. Only go here if you are changing the browser itself rather than what runs inside it.

**You will need** roughly 100GB of free disk for the Chromium source, 16GB or more of RAM, Python 3.12+ with [uv](https://docs.astral.sh/uv/), and your platform's toolchain: Xcode command line tools on macOS, `build-essential` on Linux, or Visual Studio Build Tools on Windows.

**Get the Chromium source first.** Follow [Chromium: Get the Code](https://www.chromium.org/developers/how-tos/get-the-code/) for your platform. It sets up `depot_tools` and fetches the tree, which usually takes a few hours.

**Then build:**

```bash
cd packages/browseros
uv sync                                   # once
cp .env.example .env                      # once, then fill in what you need

# a debug build of BrowserOS neo
uv run browseros build --preset debug --product browserclaw --chromium-src /path/to/chromium/src

# see exactly what a build would run, without running it
uv run browseros build --preset release --show-plan
```

Builds take one to three hours on modern hardware. `browseros build` produces one binary for one product on one platform; releasing is a separate workflow. For the full picture, read [`packages/browseros/bos_build/README.md`](packages/browseros/bos_build/README.md).

## Opening a pull request

- **Title in [Conventional Commits](https://www.conventionalcommits.org/) format.** A CI check enforces this.
- **Say what changed and why.** The why is the part reviewers cannot get from the diff.
- **Screenshots or a short video for anything visual.**
- **Link the issue** it closes, for example `Fixes #123`.

Run the checks before you push:

```bash
cd packages/browseros-agent
bun run check     # lint, typecheck and fallow in one pass
bun test          # the TypeScript suites
```

### Sign the CLA

On your first pull request a bot will ask you to sign the Contributor License Agreement. Read [CLA.md](CLA.md), then comment on your PR with exactly:

```
I have read the CLA Document and I hereby sign the CLA
```

The bot records it once and will not ask again.

## Other ways to help

You do not need to write code to be useful here.

- **Report a bug.** [Open an issue](https://github.com/browseros-ai/BrowserOS/issues/new/choose) with what you did, what you expected, what happened instead, and your OS and version. Screenshots or a recording help a lot.
- **Suggest a feature.** Start with the [issue chooser](https://github.com/browseros-ai/BrowserOS/issues/new/choose) or talk it through on [Discord](https://discord.gg/YKwjt5vuKr) first.
- **Improve the docs.** The site lives in [`docs/`](docs/) and is written in MDX. Fixing a wrong step you just hit is one of the most valuable contributions there is.
- **Test on your setup.** Different OS, different agent, unusual hardware. Edge cases are found by people who have them.

## Getting help

- **[Discord](https://discord.gg/YKwjt5vuKr)** and **[Slack](https://dub.sh/browserOS-slack)** for real-time questions
- **[GitHub Discussions](https://github.com/browseros-ai/BrowserOS/discussions)** for longer ones
- **[GitHub Issues](https://github.com/browseros-ai/BrowserOS/issues)** for bugs
- **Security issues:** do not open an issue. Follow [SECURITY.md](.github/SECURITY.md) and open a private advisory.

## License

By contributing, you agree that your contributions are licensed under AGPL-3.0.

---

Built with ❤️ from San Francisco
