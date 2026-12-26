# Contributing to BrowserOS neo

Thanks for being here. Whether you are fixing a bug, building a feature, improving docs, or just poking around, we are glad to have you.

You can build and test BrowserOS neo from this public repo. Building the Chromium browser also requires access to the private patch store.

## Pick your path

| Path | You would work on | Stack | Cost to set up |
|---|---|---|---|
| **[BrowserOS neo](agent/CONTRIBUTING.md)** | The cockpit new tab, the MCP surface agents connect to, session replay | TypeScript, React, Rust | ~15 minutes |
| **[Browser](#browser-development)** | Chromium patches, the build system, platform features | C++, Python | Patch access, ~100 GB disk, hours |

Most contributors start with BrowserOS neo, which lives in `agent`.

## Before you start

**Use Bun.** It is the only supported package manager and runtime for the agent monorepo. `agent/package.json` pins the version and sets every alternative to `please-use-bun`, so npm, yarn and pnpm are rejected outright.

Install it by following [the Bun installation guide](https://bun.sh/docs/installation). CI installs the exact pinned version by reading that same `package.json`, so matching it locally keeps you on the same dependency resolution. Check yours with `bun --version`.

The BrowserOS neo guide lists what else it needs.

## Browser development

**Outside contributors** can work on [BrowserOS neo](agent/CONTRIBUTING.md) without fetching Chromium or any private patches.

**Team members** need Python 3.12+, [uv](https://docs.astral.sh/uv/) and Git access to the private `browseros-ai/chromium-patches` repository to build the browser. Fetch the patches and check the build plan before downloading Chromium. Run this from the repo root in each worktree.

```bash
cd tools/build
uv sync
uv run browseros patches ensure
uv run browseros build --preset debug --product browserclaw --show-plan
```

The plan prints the patch root (`browser/chromium/`) and the pinned Chromium version. Keep the Chromium source checkout in a separate directory.

For a full build, allow roughly 100 GB of disk space and 16 GB of RAM. Install Xcode command line tools on macOS, `build-essential` on Linux, or Visual Studio Build Tools on Windows.

Follow [Chromium: Get the Code](https://www.chromium.org/developers/how-tos/get-the-code/) for your platform to install `depot_tools` and fetch the source.

From the same `tools/build` directory, point the debug build at your Chromium source checkout.

```bash
uv run browseros build --preset debug --product browserclaw --chromium-src ~/chromium/src
```

Builds take one to three hours on modern hardware. `browseros build` produces one binary for one product on one platform; releasing is a separate workflow. For the full picture, read [`tools/build/bos_build/README.md`](tools/build/bos_build/README.md).

## Opening a pull request

- **Title in [Conventional Commits](https://www.conventionalcommits.org/) format.** A CI check enforces this.
- **Say what changed and why.** The why is the part reviewers cannot get from the diff.
- **Screenshots or a short video for anything visual.**
- **Link the issue** it closes, for example `Fixes #123`.

Run the checks before you push:

```bash
cd agent
bun run check     # lint, typecheck and fallow in one pass
bun test          # the TypeScript suites
```

### Sign the CLA

On your first pull request a bot will ask you to sign the Contributor License Agreement. Read [CLA.md](CLA.md), then comment on your PR with exactly:

```
I have read the CLA Document and I hereby sign the CLA
```

The bot records it once and will not ask again.

## CI on pull requests and main

A PR changing only `browser/BROWSEROS_VERSION` runs Build System Tests (including Windows Git bootstrap), Public source and the CLA workflow. It doesn't trigger Tests. Title validation runs on open and edit.

| Change | PR into `main` | Matching push to `main` |
|---|---|---|
| `agent/**` | Code Quality and affected [Tests](.github/workflows/test.yml) for JavaScript, build, release, Rust formatting and Clippy | All four deferred suites below |
| Claw server, `agent/crates/**` or workspace Cargo files | No Windows server smoke test | [Claw server on Windows](.github/workflows/claw-server-windows.yml) builds and smoke-tests the server |
| SDK image inputs, including crates | [Neo SDK image](.github/workflows/neo-sdk-image.yml) preflight and script tests only | Native image builds, acceptance tests and slimviewer encoder checks on both amd64 and arm64 |
| Crates or browser test tools | No live or spec run | [Neo SDK live suites](.github/workflows/neo-sdk-live.yml) and [Neo spec suite](.github/workflows/neo-spec.yml) |

An SDK crate change normally matches all four rows. Image and spec exclude the CAPTCHA testbed. See each workflow for exact path filters.

A green **Tests / gate** means discovery succeeded and every selected suite passed. Check the run summary, as discovery may select zero fast suites. PRs defer `claw-server`, `claw-sdk-quality`, `claw-mcp` and `sdk-desktop-fixtures`. Edits to `test.yml` also run all four on `main`.

### What can hold up a merge?

The base branch's rules determine which checks GitHub requires. The path-specific Tests gate and an app review like Graphify can both be optional. A merge client may still wait for every check. If the branch requires resolved conversations, address and resolve open threads, including those from apps.

For a PR into `main`, replace the example number and inspect the current requirements with GitHub CLI.

```bash
repo=browseros-ai/BrowserOS
pr=4132
gh pr checks "$pr" -R "$repo" --required
gh api "repos/$repo/branches/main" --jq .protection.required_status_checks
gh api "repos/$repo/rules/branches/main" --paginate
```

`no required checks reported` (exit 1) means none of the reported checks are required. Check classic protection and active rulesets for requirements that haven't reported yet. An empty list covers just that source. Query errors or limited access leave requirements unknown.

### Time a PR update

We aim for **under 300 seconds** from the earliest PR run's `createdAt` to the last repository job's `completedAt` or final commit status, whichever comes later. Include queue time, dependencies, gate and summary. Track app waits and retries separately. Use the same `repo` and `pr` as above and match results to one head SHA.

```bash
head=$(gh pr view "$pr" -R "$repo" --json headRefOid --jq .headRefOid) &&
  gh run list -R "$repo" --commit "$head" --event pull_request --json createdAt,workflowName,databaseId
gh pr view "$pr" -R "$repo" --json headRefOid,statusCheckRollup
```

### Validate risky changes before merge

For forks, [set up the agent](agent/CONTRIBUTING.md#setup) and run the relevant checks from `agent/`. For MCP, [set `BROWSEROS_BINARY`](agent/contracts/claw-mcp/README.md#run-the-tests) before `bun run test:claw-mcp-contract`. The suite skips when the variable is unset. For Rust or spec changes, run `cargo test --workspace --locked` or [`bun run test:neo-spec --ci`](agent/crates/neo-sdk/neo-playwright-tests/README.md#ci). Share results on the PR.

Authorized maintainers can choose the relevant command below. Replace the example branch with a **trusted branch in this repository**. Never dispatch untrusted fork code. A manual `test.yml` run covers every suite. Image validation keeps the defaults (`publish=false`, empty `confirm`).

```bash
repo=browseros-ai/BrowserOS
branch=your-trusted-branch
gh workflow run test.yml -R "$repo" --ref "$branch"                  # MCP or Rust
gh workflow run claw-server-windows.yml -R "$repo" --ref "$branch"   # Windows
gh workflow run neo-sdk-live.yml -R "$repo" --ref "$branch"          # Live SDK
gh workflow run neo-spec.yml -R "$repo" --ref "$branch"              # Spec expectations
gh workflow run neo-sdk-image.yml -R "$repo" --ref "$branch" -f publish=false
```

A dispatch tests the branch tip without merging in `main`. Take `RUN_ID` from the Actions run URL. Verify that `gh run view RUN_ID -R "$repo" --json headSha` matches the PR's current `headRefOid`. Revalidate if the head changes. A manual check on that SHA can delay clients that wait for all checks.

### Verify the squash merge

The merging maintainer checks the **squash commit** on `main`. Replace the PR number, then use the matching run's `databaseId` for `RUN_ID`.

```bash
repo=browseros-ai/BrowserOS
pr=4116
sha=$(gh pr view "$pr" -R "$repo" --json mergeCommit --jq '.mergeCommit.oid // empty') &&
  test -n "$sha" &&
  gh run list -R "$repo" --branch main --event push --commit "$sha" --json workflowName,databaseId,status,conclusion
gh run view RUN_ID -R "$repo" --log-failed
gh run download RUN_ID -R "$repo" --dir artifacts-RUN_ID
```

Verify each expected job ran. Missing or cancelled runs leave coverage unknown. Check path filters and the push event, report the gap and arrange trusted validation at that SHA. On failure, link the logs and available artifacts on the PR and follow through to a fix or revert.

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
