# Contributing to BrowserOS neo

Thanks for being here. Whether you are fixing a bug, building a feature, improving docs, or just poking around, we are glad to have you.

You can build and test BrowserOS neo from this public repo. Building the Chromium browser also requires access to the private patch store.

## Pick your path

| Path | You would work on | Stack | Cost to set up |
|---|---|---|---|
| **[BrowserOS neo](packages/browseros-agent/CONTRIBUTING.md)** | The cockpit new tab, the MCP surface agents connect to, session replay | TypeScript, React, Rust | ~15 minutes |
| **[Browser](#browser-development)** | Chromium patches, the build system, platform features | C++, Python | Patch access, ~100 GB disk, hours |

Most contributors start with BrowserOS neo, which lives in `packages/browseros-agent`.

## Before you start

**Use Bun.** It is the only supported package manager and runtime for the agent monorepo. `packages/browseros-agent/package.json` pins the version and sets every alternative to `please-use-bun`, so npm, yarn and pnpm are rejected outright.

Install it by following [the Bun installation guide](https://bun.sh/docs/installation). CI installs the exact pinned version by reading that same `package.json`, so matching it locally keeps you on the same dependency resolution. Check yours with `bun --version`.

The BrowserOS neo guide lists what else it needs.

## Browser development

**Outside contributors** can work on [BrowserOS neo](packages/browseros-agent/CONTRIBUTING.md) without fetching Chromium or any private patches.

**Team members** need Python 3.12+, [uv](https://docs.astral.sh/uv/) and Git access to the private `browseros-ai/chromium-patches` repository to build the browser. Fetch the patches and check the build plan before downloading Chromium. Run this from the repo root in each worktree.

```bash
cd packages/browseros
uv sync
uv run browseros patches ensure
# Check the Chromium version without starting a build.
uv run browseros build --preset debug --product browserclaw --show-plan
```

The plan prints the patch root (`packages/browseros/chromium/`) and the pinned Chromium version. Keep the Chromium source checkout in a separate directory.

For a full build, allow roughly 100 GB of disk space and 16 GB of RAM. Install Xcode command line tools on macOS, `build-essential` on Linux, or Visual Studio Build Tools on Windows.

Follow [Chromium: Get the Code](https://www.chromium.org/developers/how-tos/get-the-code/) for your platform to install `depot_tools` and fetch the source.

From the same `packages/browseros` directory, point the debug build at your Chromium source checkout.

```bash
uv run browseros build --preset debug --product browserclaw --chromium-src ~/chromium/src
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
