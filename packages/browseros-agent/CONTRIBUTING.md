# Contributing to BrowserOS neo

The agent platform for [BrowserOS neo](../../README.md), the browser your agents drive. Start at the [root contributing guide](../../CONTRIBUTING.md) if you have not already, then come back here.

## What you will be working on

BrowserOS neo is two pieces that run together.

| Project | What it is | Stack |
|---|---|---|
| [`apps/claw-app`](apps/claw-app/) | The cockpit. The new tab where you watch agents work, replay sessions, and manage connections | WXT + React extension, Tailwind v4, base-ui and Radix primitives, shadcn (base-vega), TanStack Query and Table, xyflow, Rive |
| [`apps/claw-server`](apps/claw-server/) | The backend. The MCP endpoint agents connect to, plus the API behind the cockpit | Rust. axum for HTTP, sea-orm with migrations, rmcp for MCP, clap, posthog-rs |

`claw-server` builds on shared crates in [`crates/`](crates/): `browseros-cdp` for Chrome DevTools Protocol bindings, `browseros-core` for primitives, `browseros-mcp` for the MCP server, `claw-api` for wire types, and `harness-integrations` for the managed AI coding harness integrations.

The wire types are generated on both sides. [`packages/claw-api`](packages/claw-api/) holds the TypeScript DTOs and [`packages/claw-api-client`](packages/claw-api-client/) the contract-typed HTTP client, both generated from the same contract as the Rust `claw-api` crate. Do not hand edit generated files; run `bun run codegen:claw-api` instead.

## Prerequisites

| Tool | Why | Install |
|---|---|---|
| **Bun** | The package manager and runtime. Version pinned in `package.json` | `curl -fsSL https://bun.sh/install \| bash` |
| **Node 22+** | Live browser tests and the Playwright corpus | [Node.js](https://nodejs.org/) |
| **Go** | The dev supervisor is a Go program compiled on every run | `brew install go` |
| **Rust** | `claw-server` is built and run with cargo | `brew install rustup && rustup-init` |
| **BrowserOS neo** | The supervisor launches the installed app | [Download](https://cdn.browseros.com/download/BrowserOS_neo.dmg) |
| **Docker** | Only if you change the API contract. `codegen:claw-api` runs the generator in a pinned container | [Docker Desktop](https://www.docker.com/products/docker-desktop/) |

The interactive dev supervisor is macOS only today. The live-test launcher below supports macOS and Linux; Windows contributors can install dependencies and run checks without launching it.

## Setup

```bash
cd packages/browseros-agent
bun install
cp .env.development.example .env.development
```

Everything in `.env.development` is optional for a first run. It holds analytics keys, Sentry DSNs, and port overrides, none of which you need to get the dev loop working. Copy it and move on.

`bun run dev:setup` does the same install with a frozen lockfile, which is what CI does.

## Run live browser tests

When a test expects `BROWSEROS_CDP_PORT`, run its existing command through:

```sh
bun run test:browser -- cargo test -p neo-playwright --test evaluate_values_live -- --ignored
```

This starts a fresh headless Neo, waits for CDP, supplies the port, runs the command, and
cleans up before returning its exit status. It preserves your command's arguments, working
directory, home, and Cargo settings. Use an explicit shell for a sequence of commands:

```sh
bun run test:browser -- sh -c 'cargo test -p neo-playwright --test pages_live -- --ignored && cargo test -p neo-playwright --test evaluate_values_live -- --ignored'
```

Each invocation owns its browser, temporary profile, and browser home. The packaged server,
updater, and extensions are disabled, so tests do not reconcile your MCP configuration or
shared skills. Cancellation and launcher death trigger cleanup of the browser and command
process groups. Logs and `result.json` remain at the artifact path printed to stderr. A test
failure keeps its original exit code; launcher failures use 125, and interrupts use 130/143.

The default browser is `/Applications/BrowserOS neo.app/Contents/MacOS/BrowserOS neo` on macOS
and `browserclaw` on Linux. Set `NEO_E2E_BROWSER=/absolute/path/to/browser` for a different
build. The helper selects its own unused port; do not start a browser or set a port first.

Use this for standalone browser/CDP tests. `bun run test:neo-spec`, the server's browser tests
(`apps/server/tests/__helpers__`), and the claw-mcp contract suite (`bun run test:claw-mcp-contract`)
already own their browsers and should use their existing launchers. Full app development
uses the watch command below. Tests should not share a running browser across agents:
closing tabs or clearing cookies/cache in one suite can affect another.

## Run it

```bash
bun run dev:claw:watch:new
```

That starts three processes and launches the browser against them:

```
apps/claw-app            wxt                        the cockpit, with hot reload
apps/claw-app            bun run dev:web            the web preview
apps/claw-server         cargo run -p claw-server
```

A file watcher also tracks `apps/claw-server/src`, its `Cargo.toml`, and its test fixtures, and restarts the Rust server whenever they change. The first cargo build takes a while; later ones are incremental.

Stop everything with `bun run dev:stop`.

Claw dev and dogfood modes leave the installed app's agent MCP configurations and shared
skills alone, including in a release build. Connection settings remain readable, but
Connect and Disconnect are disabled in dev. Locally authored skills stay in the dev
instance without being published into agent directories.

### SDK server

```bash
BROWSERCLAW_USE_SDK=1 bun run dev:claw:watch:new
```

This starts the dev browser and runs `neo-server` (`browseros-claw-sdk`) as its
backend. The first Cargo build can take a few minutes. Changes to SDK Rust
sources or embedded JavaScript assets restart the server. After editing the
Playwright engine's TypeScript, run `bun run --filter @browseros/neo-playwright-js build`
to update the watched assets.

Wait for `neo-server ready: MCP at http://127.0.0.1:<port>/mcp`. Connect an MCP
client to that URL to use the single `run` tool. To check it against the running
browser, replace `<port>` with the logged server port:

```bash
python3 crates/neo-sdk/neo-server/docker/smoke_sdk.py --mcp-port <port>
```

The Claw UI still launches the browser. Its server-backed screens require
claw-server's API, so use the MCP client to drive the browser in SDK mode.
The SDK server logs that hosted mode is off because local popups open as
separate windows. Unstamped browser builds report an unknown native version.
Set `CLAW_NATIVE_BROWSEROS_VERSION` to your build's version to test features
that require a specific browser version.

Press Ctrl+C to stop the watch. Leave the flag unset for normal Claw
development, or use it with `bun run dev:claw:watch` to keep the checkout's dev
profile.

### `:new` versus plain

There are two variants and the difference matters more than the name suggests.

| | `bun run dev:claw:watch` | `bun run dev:claw:watch:new` |
|---|---|---|
| Ports | Preferred: CDP 9000, server 9200, extension 9300 | Random, in the 9000 to 9999 range |
| Browser profile | A persistent dev profile per checkout | A fresh temporary directory each run |
| Claw state | `~/.browserclaw-dev`, shared across worktrees | A fresh `browserclaw-dev-*` directory in the system temp directory |
| On start | **Kills anything holding those ports, and any browser already using that profile** | Only its own server port, cleared just before launch |
| Reach for it when | You want your logins and settings to survive a restart | Running more than one at once, testing first-run behaviour, or not wanting to disturb a running instance |

`:new` is the safer default while you are getting oriented, though it is not entirely hands-off: the server process clears its own port immediately before launching, so a process that grabs that port in the gap after it was picked will still be killed. Both variants lock the browser profile and the Claw state directory. Starting another watch with the same Claw state directory waits for its previous watcher to stop its children, even across worktrees. A shutdown timeout returns an error rather than reopening the same database during cleanup.

Plain watch reuses Claw settings and session history across worktrees. To select another Claw state directory, set `BROWSERCLAW_DIR`; it takes precedence for both commands:

```bash
BROWSERCLAW_DIR=~/.browserclaw-copy-prod bun run dev:claw:watch
```

The supervisor logs the selected browser profile and Claw state directory at startup. `dev:cleanup` removes temporary directories, including those created by `:new`, and preserves `~/.browserclaw-dev` and other state outside the temp directories. `--only-temps` also stops watch owners before deleting their directories; it skips explicit port cleanup. Existing state nested inside an older browser profile is left in place; point `BROWSERCLAW_DIR` at it to resume it.

## Test human help across MCP sessions

On a local neo server with human help enabled, call `request_human_help` with a
page, a reason and `waitSeconds: 0`. Save the returned `requestId`. Both help
tools accept that id from another session on the same running server. Share
that id only with the session taking over. Passing
an id always reattaches and never creates a replacement. Without an id,
await uses the caller's session. Waits default to 25 seconds and accept 0–75.

Call `await_human_help` with `{"list": true}` and optionally `page` to discover
unconsumed requests. Listing shows the request ID only to its owning session.
Listing leaves results intact. Poll by id to consume
a terminal result. A server restart clears the in-memory registry.

- `waiting` leaves the page blocked, including after a call interruption.
- `resolved` means a person handed control back.
- `cancelled` means the task was stopped.
- `timed_out` with `reason: expired` means the 20-minute deadline passed.
  `reason: no_open_request` means the handle is unknown or already consumed.

Check the extension for reminders every two minutes while the request is
live. Search the task audit for the request id to correlate tool calls with
`human_help_event` rows for open, resolve, cancel or expiry.

## Rust build caching

Optional, and only worth it if you keep several worktrees of this repo. If you build in one checkout, skip this section entirely.

Cargo keys build output by filesystem path, so every worktree compiles its own complete copy of the dependency graph. Nothing reclaims that: the Cargo Book's [`[cache]` docs](https://doc.rust-lang.org/cargo/reference/config.html#cache) note that automatic cache tracking "is currently only implemented for the global cache in Cargo's home directory" and that "support for tracking build artifacts is not yet implemented" ([cargo#13136](https://github.com/rust-lang/cargo/issues/13136)). There is no size cap and no garbage collection. On one contributor machine this reached 38GB spread over five ad-hoc layouts, one of them a pool stranded by a worktree that no longer existed.

Two layers fix two different problems. They get conflated constantly, so keep them apart.

### Layer one: sccache, shared across every worktree

[sccache](https://github.com/mozilla/sccache) wraps rustc and caches compilations by content. It is safe to share because it keys on a hash of the compiler inputs: source file contents, arguments, working directory, environment, externs and target spec. Change any of them and the key changes, so another worktree gets a cache miss rather than your artifact.

A shared `target/` or a shared `build-dir` is the opposite. Those are keyed by path, and cargo will hand one tree another tree's stale rlib. That is not hypothetical here: a stale `claw-api` rlib once produced phantom `E0609` "no field" errors against a DTO whose source plainly had the field.

**Install it first.** Pointing cargo at a wrapper that is not on your PATH fails every build, so get this far before touching any config:

```bash
brew install sccache   # or, on any platform: cargo install sccache
sccache --version
```

**Then enable it** in your own `~/.cargo/config.toml`, and give the cache a size cap, which is the only hard ceiling in this design:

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

#### If you turn incremental builds back on

Skip this unless you do. `[profile.dev]` in `Cargo.toml` sets `incremental = false`, because incremental state is never pruned and once grew a 4GB `target/` to tens of GB. Debug builds here therefore do not set `CARGO_INCREMENTAL=1`, and sccache has nothing to object to.

`CARGO_INCREMENTAL=1` turns it back on for one shell, and sccache exits with an error when it sees it. If you want both, say which way to go:

```bash
export SCCACHE_ALLOW_INCREMENTAL=cache   # cache those crates too
export SCCACHE_ALLOW_INCREMENTAL=1       # or build anyway, leaving them uncached
```

### Layer two: a per-worktree build directory

This is the layer that keeps you correct. [`build.build-dir`](https://doc.rust-lang.org/cargo/reference/config.html#buildbuild-dir) has been stable since Cargo 1.91 and supports path templating, so each worktree gets its own directory with no environment variable and no shell hook:

```toml
# ~/.cargo/config.toml
[build]
rustc-wrapper = "sccache"
build-dir = "{cargo-cache-home}/build/{workspace-path-hash}"
```

`{workspace-path-hash}` resolves to a hash of the manifest path, which is what makes this per-worktree automatically.

**Prefer the config file to an exported `CARGO_BUILD_BUILD_DIR`.** A config file is re-read on every cargo invocation, including the ones tooling spawns. An export only reaches processes descended from the shell that set it, so an editor launched from the GUI, or a launchd job, never sees it, and isolation that looks right in your terminal quietly stops applying elsewhere.

Two templating limits to save you a confusing afternoon: `build-dir` expands only `{workspace-root}`, `{cargo-cache-home}` and `{workspace-path-hash}`, and it is not shell-expanded, so `~` and `$HOME` do not work. `build.target-dir` supports no templating at all.

The dev watcher looks after itself. `tools/dev/cmd/watch.go` pins `CARGO_TARGET_DIR`, and `CARGO_BUILD_BUILD_DIR` when that is unset, to `target/dev-watch`, so a build-dir coming from your Cargo config cannot move its intermediates somewhere shared. Cargo locks a build directory for a whole build, so sharing one buys lock contention on top of staleness. An exported `CARGO_BUILD_BUILD_DIR` is honoured rather than overridden, since the supervisor only supplies its own when the variable is absent, which is one more reason to keep this in the config file.

### Check that it works

```bash
sccache --show-stats      # requests, hits, misses, and cache size against the cap
bun run build:rust
sccache --show-stats      # compile requests and cache hits should both have moved
```

Then prove the build directories really are per-worktree. `cargo config get build.build-dir` cannot tell you, because it hands back the template string rather than the resolved path, so this has to be build-then-look:

```bash
bun run build:rust
ls -dt "${CARGO_HOME:-$HOME/.cargo}"/build/*/ | head -1
```

`ls -dt` sorts by modification time, so that second line prints the directory the build you just ran wrote into. Run both lines in one worktree, then in another: the two must print different hashes. The same hash twice means the per-worktree build-dir is not in effect, and a glob that matches nothing means the setting is not being applied at all. A first build in a fresh worktree also adds exactly one entry to `ls -d "${CARGO_HOME:-$HOME/.cargo}"/build/*/ | wc -l`.

### What it does not do

- **Nothing that invokes the system linker is cached.** sccache says so itself: `bin`, `dylib`, `cdylib` and `proc-macro` crates always reach the linker, however `SCCACHE_BASEDIRS` is set.
- **Dependencies are where the win is.** sccache caches registry and git dependency compilations by content, which is the scope [`tools/remote-builds/README.md`](tools/remote-builds/README.md) documents for the shared build pool. Workspace lib crates hit across trees only once `SCCACHE_BASEDIRS` enumerates your checkout roots; without that they reach rustc every time.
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

## Before you open a PR

```bash
bun run check        # lint, typecheck and fallow
bun test             # TypeScript suites
bun run test:rust    # the Rust workspace
bun run lint:rust    # clippy, warnings are errors
bun run fmt:rust     # rustfmt check
```

Lint and formatting are Biome. `bun run lint:fix` applies what it can.

If you changed the API contract, regenerate and commit the output:

```bash
bun run codegen:claw-api
bun run test:claw-api-contract
```

## Handy extras

| Command | What it does |
|---|---|
| `bun run dev:claw-onboard` | The onboarding flow on its own |
| `bun run dev:reset` | Wipe the dev profile and start clean |
| `bun run dev:cleanup` | Stop dev processes and free the ports |

## Where things live

```
apps/
  claw-app/              cockpit extension
    entrypoints/         WXT entrypoints
    screens/             one folder per screen
    components/          shared UI
    modules/             cross-cutting infrastructure
    lib/                 utilities
  claw-server/           Rust backend
    src/
    tests/
  claw-onboard/          first-run onboarding (Vite)
crates/                  shared Rust crates
packages/                shared TypeScript packages
tools/dev/               the Go dev supervisor
```

## Getting help

[Discord](https://discord.gg/YKwjt5vuKr) · [Slack](https://dub.sh/browserOS-slack) · [Discussions](https://github.com/browseros-ai/BrowserOS/discussions)

PR conventions, the CLA, and the browser build all live in the [root contributing guide](../../CONTRIBUTING.md).
