# BrowserOS

Start with [CONTRIBUTING.md](CONTRIBUTING.md) for setup and pull requests.

- **Agent, extensions, servers, or Neo SDK** — Follow the [agent workspace rules](packages/browseros-agent/CLAUDE.md) and any `CLAUDE.md` along the path to the files you change. For the neo cockpit and MCP server, use the [neo setup guide](packages/browseros-agent/CONTRIBUTING.md).
- **Browser builds** — Read the [browser setup guide](tools/build/README.md) before working with Chromium. Run the CLI from `tools/build/`. Public product assets live under `browser/products/`. Keep the ignored private clone at `browser/chromium/` separate from Chromium source. For build and release tooling, follow the [bos_build guide](tools/build/bos_build/README.md).
- **User docs** — Follow the [docs workflow](.claude/skills/write-docs/SKILL.md) when adding or updating a feature page.
