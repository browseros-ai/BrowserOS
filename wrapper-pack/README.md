# wrapper-pack — binary-only fallback for BrowserOS neo (Agent 30 §3.4)

Assembled by **W2-15 (2026-12-13)** from Waves-1 agents 06/07/15/17/19/
22/30/31/32. This is the shippable local mitigation that sits **in
front of / beside** stock neo `:9010` when no maintained fork of the
0.0.104 binary's source exists (Agent 30 §3.4 trigger). It mitigates;
it does not fix upstream. Per-agent READMEs state limits vs the native
(server) patch each component substitutes for.

## Components

| # | Folder | Fixes (issues) | Origin |
|---|---|---|---|
| 1 | `01-gate/` | 1, 2, 7 queue/cap/typed errors | `neo-guard.js` verbatim Agent 07 clone copy; `open_gate.py` verbatim Agent 17; `wrapper.js.example` distilled from Agent 07 patch |
| 2 | `02-retry/` | 1, 2 retry-storms | NEW ladder (Agent 32 §1.2 / Agent 30 §3.4), Python + JS mirror |
| 3 | `03-router/` | 2, 5, 6, 10 off-browser reads | `fetch_docs.py` verbatim Agent 15; `discover.py` verbatim Agent 22; NEW `read_slice.py` glue (Agent 31 fixed-read contract locally) |
| 4 | `04-groupid/` | 4, 9 restart session loss | NEW recorder shim (Agent 32 §4.1) |
| 5 | `05-human-help/` | 8 dead-end handoff | NEW client poller; `human_help.py` verbatim Agent 19 server prototype |
| 6 | `06-config-snippets/` | 2, 4 timer coincidence / watchdog | TEXT ONLY, NOT APPLIED (Agent 06 fixes #1/#2/#4) |

Plus: `config.example.toml` (every knob → env map, Agent 30 §3.4),
`AGENTS-rules.md` (Agent 32 BROWSER RULES prompt block), `tests/`
(one-command smoke runner, fakes only).

## Quick start (operator; nothing here auto-applies)

1. Read `AGENTS-rules.md` — embed the block in browser subagent prompts.
2. Route reads through `03-router` first (`.md`/API/local files);
   reserve neo for interaction, sliced (GUIDE §2). `route_url()` decides.
3. Put `01-gate` in front of `:9010` (see `wrapper.js.example`) and
   point the agent MCP entry at the guard (06 snippet option A).
4. Wrap neo calls in the `02-retry` ladder with shape-changing fallbacks.
5. Record session on first tabs call via `04-groupid`; poll human help
   via `05-human-help` (warn parent first, one short wait).
6. Apply `06-config-snippets` BY HAND only after verifying your
   LiteLLM/OpenCode versions — gateway timeout above neo's 60s is the
   single highest-leverage config change (Agent 06).

## Verify (fakes only — no neo, no network, no installs)

```bash
python3 tests/run_smoke.py     # 8 suites: 79 fake-transport tests + 8 config-text checks
```

## What this does NOT fix

Server-side queue/cap, settle policy + `partial` handles (`Unknown
page`), structured timeouts with queue depth, restart persistence,
always-truncated read contract, markdown fastpath, durable human-help,
profile stamping — see parent `report.md` §when-to-use-vs-native.
DONE in fallback mode = **WRAPPER-VERIFIED**, never bare DONE
(Agent 30 §4).
