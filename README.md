<!-- Two images, not <picture>: GitHub's own CSS hides the one that does not match its theme (the #gh-…-mode-only suffix).
     A <picture> follows the computer's theme whenever GitHub's script has not rewritten it, and showed the dark banner on a light page.
     Keep both images out of a link, or the suffix no longer ends the link GitHub wraps around each one. -->
<p align="center">
<img src="docs/images/readme/banner-light.svg#gh-light-mode-only" width="830" alt="BrowserOS neo: a browser for your agents to do your chores.">
<img src="docs/images/readme/banner-dark.svg#gh-dark-mode-only" width="830" alt="BrowserOS neo: a browser for your agents to do your chores.">
</p>

<p align="center">
Put Claude Code, Codex, Cursor, and OpenCode to work on your real tasks. <strong>BrowserOS neo</strong> connects to the agents you already use, lets them use your logged-in sessions and helps you get things done!
</p>

<p align="center">
<a href="https://github.com/browseros-ai/BrowserOS"><img src="https://img.shields.io/github/stars/browseros-ai/BrowserOS?style=flat&logo=github&label=stars&color=0254ec" alt="GitHub stars"></a>
<a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-555" alt="AGPL-3.0"></a>
<a href="https://discord.gg/YKwjt5vuKr"><img src="https://img.shields.io/badge/Discord-555?logo=discord&logoColor=white" alt="Discord"></a>
<a href="https://x.com/browserOS_ai"><img src="https://img.shields.io/badge/X-555?logo=x&logoColor=white" alt="X"></a>
<a href="https://docs.browseros.com"><img src="https://img.shields.io/badge/docs-read-0254ec" alt="Docs"></a>
</p>

<p align="center">
<a href="https://cdn.browseros.com/download/BrowserOS_neo.dmg"><img src="https://img.shields.io/badge/Download-macOS-0254ec?style=for-the-badge&logo=apple&logoColor=white&labelColor=0254ec" alt="Download for macOS"></a>
<a href="https://cdn.browseros.com/download/BrowserOS_neo_installer.exe"><img src="https://img.shields.io/badge/Download-Windows-000000?style=for-the-badge&labelColor=000000" alt="Download for Windows"></a>
<a href="https://cdn.browseros.com/download/BrowserOS_neo.AppImage"><img src="https://img.shields.io/badge/Download-AppImage-000000?style=for-the-badge&logo=linux&logoColor=white&labelColor=000000" alt="Download for Linux (AppImage)"></a>
<a href="https://cdn.browseros.com/download/BrowserOS_neo.deb"><img src="https://img.shields.io/badge/Download-.deb-000000?style=for-the-badge&logo=debian&logoColor=white&labelColor=000000" alt="Download for Linux (DEB)"></a>
</p>

<p align="center">
<a href="https://github.com/browseros-ai/BrowserOS/releases?q=tag%3Aext-browserclaw%2Fv0">BrowserOS neo app releases</a> ·
<a href="https://github.com/browseros-ai/BrowserOS/releases?q=tag%3Aclaw-server%2Fv0">BrowserOS neo server releases</a> ·
<a href="https://github.com/browseros-ai/BrowserOS/releases?q=tag%3Aext-agent%2Fv0">Original BrowserOS app releases</a> ·
<a href="https://github.com/browseros-ai/BrowserOS/releases?q=tag%3Aagent-server%2Fv0">Original BrowserOS server releases</a> ·
<a href="https://github.com/browseros-ai/BrowserOS/releases">All releases</a>
</p>

<p align="center">
<img src="docs/images/readme/neo-in-action.gif" width="830" alt="Codex asks BrowserOS neo to pick a flight; neo opens its own tab group and selects it.">
</p>

## Quick start

1. **Install.** Use a button above, or Homebrew:

   ```sh
   brew tap browseros-ai/tap
   brew install --cask browseros-neo
   ```

2. (optional) **Import from Chrome.** One click brings your logins, bookmarks and extensions.
3. **Automatically connects to your agents.** neo finds Claude Code, Codex, Cursor, VS Code and more on your machine and connects to them automatically.
4. **Start getting things done!** Give a task to your agent and you just watch.
   > Book me the cheapest flight to London.


## What you get

- **Signed in as you.** Agents work in your real accounts, not a blank sandbox.
- **Their own tabs.** Every agent gets its own tab group. Run many at once. Your tabs stay yours.
- **You can watch.** Follow each step live, or replay any session later.
- **Hand-off.** Stuck at a login? neo notifies you, you help, the agent carries on.
- **Fewer tokens.** neo reads a page as short text, not as screenshots.
- **Local.** Sessions, screenshots and history stay on your machine.

<p align="center">
<img src="docs/images/readme/how-it-works.png" width="830" alt="How BrowserOS neo works: it connects to your LLM apps, runs many agents side by side, keeps your data on your computer, and agents act in your signed-in session.">
</p>

## What agents do with it

- **Sales.** Select leads in Salesforce and copy them into your outreach sheet.
- **Coding.** Deploy a function on AWS and check that the update went live.
- **Research.** Compare Reddit and X posts and save the sources behind your answer.
- **Finance.** Check bills in Brex against purchase orders and flag extra charges.

## Benchmarks

About **63% faster** and **40% fewer tokens** than the browsers built into Claude and ChatGPT, and it finishes about **96%** of tasks. These figures are approximate, and the full benchmark write-up is not published yet.

| Tool | Time per task | Tokens per task | Tasks finished |
| :-- | --: | --: | --: |
| **BrowserOS neo** | **~102 s** | **~21.6k** | **~96%** |
| Claude’s built-in browser | ~264 s | ~35.4k | n/a |
| ChatGPT’s built-in browser | ~276 s | ~35.8k | n/a |
| `chrome-devtools-mcp` | ~192 s | ~29.4k | ~84% |
| `playwright-mcp` | ~214 s | ~31.2k | ~76% |

## Why not something else?

| Instead of | The catch | With neo |
| :-- | :-- | :-- |
| **Headless drivers**<br>Playwright MCP, agent-browser | A fresh Chrome with no logins. Fine for CI, not for your inbox. | Your logins, imported from Chrome in one click. |
| **Cloud browsers**<br>Browserbase, browser-use | Datacenter IPs get blocked, and signing in is a chore. | Runs on your machine, at `127.0.0.1`. |
| **AI browsers**<br>Atlas, Comet, Dia | Each works only with its own AI. | Works with the agent you already pay for. |

## FAQ

<details>
<summary><strong>Which agents work with neo?</strong></summary>

Any agent that speaks MCP. Claude Code, Codex, Cursor, OpenCode, Antigravity, VS Code and Zed connect in one click. Claude Desktop takes a one-file extension, and anything else connects with the endpoint URL. [Setup guide](https://docs.browseros.com/neo/mcp).
</details>

<details>
<summary><strong>Can I keep using my browser while agents work?</strong></summary>

Yes. Agents work in their own tab group. Your tabs stay yours.
</details>

<details>
<summary><strong>Does anything leave my machine?</strong></summary>

Sessions, screenshots and history stay on your disk. neo sends anonymous usage events (never URLs, page content or prompts); one toggle in Settings turns them off. [Full policy](https://docs.browseros.com/neo/privacy).
</details>

<details>
<summary><strong>Do my Chrome extensions and bookmarks work?</strong></summary>

Yes. neo is a Chromium fork, so extensions work, and bookmarks, passwords and settings import in one click.
</details>

## Community and contributing

[Website](https://www.browseros.com) · [Docs](https://docs.browseros.com) · [Discord](https://discord.gg/YKwjt5vuKr) · [Slack](https://dub.sh/browserOS-slack) · [X](https://x.com/browserOS_ai) · [Report a bug](https://github.com/browseros-ai/BrowserOS/issues) · [Enterprise](mailto:founders@browseros.com?subject=Enterprise%3A%20BrowserOS%20neo)

We would love your help. The [Contributing guide](CONTRIBUTING.md) routes you: the neo app (TypeScript, React, Rust) sets up in about 15 minutes; the browser (C++, Python) needs about 100 GB of disk.

> [!TIP]
> **Support open-source agent browsing.** [Star the repo](https://github.com/browseros-ai/BrowserOS) and watch releases to hear when agents can do something new.
>
> [![Star BrowserOS on GitHub](https://img.shields.io/github/stars/browseros-ai/BrowserOS?style=social)](https://github.com/browseros-ai/BrowserOS)

---

<p align="center">
<strong>Built with ❤️ in San Francisco</strong><br>
Thank you to everyone who uses neo, files bugs, sends PRs, and stars the repo.
</p>

<p align="center">
<sub>Created by — come say hi</sub><br>
<a href="https://x.com/nv_sonti"><img src="https://img.shields.io/badge/Nikhil-%40nv__sonti-555?style=flat&logo=x&logoColor=white&labelColor=24292f" alt="Nikhil on X (@nv_sonti)"></a>
<a href="https://x.com/ThatNithin"><img src="https://img.shields.io/badge/Nithin-%40ThatNithin-555?style=flat&logo=x&logoColor=white&labelColor=24292f" alt="Nithin on X (@ThatNithin)"></a>
<a href="https://x.com/dani_akash_"><img src="https://img.shields.io/badge/Dani-%40dani__akash__-555?style=flat&logo=x&logoColor=white&labelColor=24292f" alt="Dani on X (@dani_akash_)"></a>
<a href="https://x.com/GretherMurray"><img src="https://img.shields.io/badge/Theo-%40GretherMurray-555?style=flat&logo=x&logoColor=white&labelColor=24292f" alt="Theo on X (@GretherMurray)"></a>
</p>

<p align="center">
<sub>Credits: <a href="https://www.chromium.org/">Chromium</a> and <a href="https://github.com/ungoogled-software/ungoogled-chromium">ungoogled-chromium</a> · <a href="LICENSE">AGPL-3.0</a> · © 2026 Felafax, Inc.</sub>
</p>
