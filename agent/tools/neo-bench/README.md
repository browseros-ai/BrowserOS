# neo-bench

MCP latency benchmark for Neo's single `run` tool. It measures the full path a host or agent
pays for one browser operation — HTTP round trip, quickjs script parse/run, SDK dispatch and the
reply back — and how much collapses when a multi-call agent pattern becomes one macro call.

Pure Bun/TypeScript, no dependencies, no network. Scenarios use embedded `data:text/html`
fixtures so browser runs need no external site.

## Quick start

```sh
# 1. Harness self-test, no Neo server needed (synthetic latency model; NOT a measurement)
bun src/cli.ts --mock --runs 5 --md /tmp/mock-bench.md

# 2. Offline real neo-server over its fake browser (Rust crate in ../crates/neo-sdk/tools/neo-bench-server)
cargo run --release --manifest-path ../../crates/neo-sdk/tools/neo-bench-server/Cargo.toml
# prints {"mcpUrl":"http://127.0.0.1:<port>/mcp","hostApi":"...","hostTokenFile":"...","memoryUrl":"http://127.0.0.1:<port>/memory"}
bun src/cli.ts --url http://127.0.0.1:<port>/mcp --no-browser \
  --host-api http://127.0.0.1:<hostport> --host-token-file /tmp/.../host-token \
  --memory-url http://127.0.0.1:<memport>/memory \
  --runs 20 --json out/offline.json --md out/offline.md

# 2b. Memory-only stress scenarios (JS heap/task/trace churn, plus browser tab/DOM/CDP stress)
bun src/cli.ts --url http://127.0.0.1:<port>/mcp --memory-only --no-browser \
  --memory-url http://127.0.0.1:<memport>/memory --runs 5 --md out/memory.md

# 3. A running Neo (BrowserOS desktop app or `neo-server` on :9200)
bun src/cli.ts --url http://127.0.0.1:9200/mcp --runs 20 --warmup 5 \
  --json out/live.json --md out/live.md

# 4. Parallel concurrency sweep (fixed iterations per level, independent MCP clients)
bun src/cli.ts --url http://127.0.0.1:<port>/mcp --no-browser --parallel \
  --levels 1,2,4,8,16 --par-runs 24 --memory-url http://127.0.0.1:<memport>/memory \
  --json out/parallel.json --md out/parallel.md
# (--concurrency 1,2,4,8,16 is accepted as the levels list when --parallel is set)
```

The benchmark exits non-zero when any measured scenario fails (a skipped scenario does not
fail the run, and `--only` with a browser group plus `--no-browser` is all-skipped by design).

## Targets

| Target | What it measures | Browser? |
|---|---|---|
| `--mock` | Harness/report self-test only. Local `Bun.serve` with a fixed latency model (`baseMs`, `perCharMs`, snapshot/goto/action costs). | no |
| `neo-bench-server` | Real `neo-server` MCP router + quickjs + dispatcher over `test_support::FakeCdp`. No real CDP responses, so browser scenarios skip; transport, task and tab-fact scenarios run. | fake |
| Live `neo-server` / BrowserOS app | Full path including Chromium CDP and page JS execution. | yes |

Browser scenarios (`needsBrowser: true` in `scenarios.ts`) are skipped with `--no-browser`, but on a
live Neo they run against the embedded fixtures. `neo-bench` opens its task tabs under the `bench-*`
task names and closes them in teardown.

## Flags

| Flag | Default | Meaning |
|---|---|---|
| `--url` | `$NEO_MCP_URL` or `http://127.0.0.1:9200/mcp` | MCP endpoint |
| `--protocol` | `legacy` | `legacy` = `initialize` 2025-11-25; `modern` = stateless 2026-07-28 (no handshake) |
| `--runs` | `10` | measured iterations per scenario |
| `--warmup` | `3` | warmup iterations before measuring |
| `--cold` | off | run setup + teardown inside every iteration (fresh task/tab/context each time) |
| `--only` | all | comma list of scenario ids, groups or prefixes/substrings |
| `--no-browser` | off | skip scenarios that need a page |
| `--concurrency` | `1` | N concurrent clients per scenario; adds wall time and calls/sec to the report. With `--parallel`, accepts a comma list as the levels list. |
| `--parallel` | off | run the parallel concurrency sweep (`PARALLEL_SCENARIOS`) instead of the scenario catalogue and emit a `parallel` report section |
| `--levels` | `1,2,4,8,16` | parallel sweep concurrency levels (with `--parallel`) |
| `--par-runs` | `max(runs,16)` | fixed scenario iterations per parallel level (same total work at every level) |
| `--timeout` | `120000` | per-request timeout in ms |
| `--host-api` + `--host-token-file` | off | fetch `GET /v1/runs/{id}?wait=5` for server-side operation breakdown |
| `--memory-url` | `$NEO_BENCH_MEMORY_URL` | `memoryUrl` printed by `neo-bench-server`; resets/collects its memory window around each scenario or parallel level |
| `--memory-only` | off | run only `memoryOnly` stress scenarios (not valid with `--parallel`) |
| `--include-memory-only` | off | add the `memoryOnly` stress scenarios to the normal catalogue (exclusive with `--memory-only`) |
| `--json` / `--md` | stdout | report files (parent dirs created) |
| `--label` | none | suffix in report title |
| `--keep-samples` | off | include per-iteration call records in JSON |
| `--no-notes` | off | omit the hand-written notes block |

## What the report contains

- **Handshake** — `initialize`, `notifications/initialized` and `tools/list` wall time; the tool
  description size a host injects into context. Modern protocol pays only `tools/list`.
- **Latency by scenario** — p50/p90/p95/p99, mean, stdev per iteration (warm and cold runs), call
  count per iteration, and `value chars` / `text chars`: the JSON length returned to the model
  and the text-block length (a token proxy).
- **Round-trip savings** — each `macro.*` scenario compared against its declared pre-macro
  chain (`baseline`): calls saved, median ms saved. The model turn a saved round trip avoids is
  far larger than the measured server milliseconds and is not included.
- **Per-step breakdown** — client-side wall time per script step label (the calls a host pays).
- **Reply phase breakdown** — request → headers, headers → body read, body → JSON parse.
- **Trace operation breakdown** (needs `--host-api`) — for the last measured iteration, the
  server's `durationMs` for each run and the duration of every internal SDK operation (`name`,
  count, total/mean/max), from the host API trace record.
- **Parallel concurrency sweep** (with `--parallel`) — for each parallel scenario and each
  concurrency level: fixed iteration count, independent MCP clients (workers), wall ms,
  iterations/sec and calls/sec (ops/sec), per-call latency p50/p95/p99/mean, per-iteration wall,
  error and failed-call counts with error samples, phase means, and comparisons against the
  concurrency-1 reference (throughput speedup, parallel efficiency %, per-call latency overhead
  %, wall-time saved %). With `--host-api` each level also samples up to 8 runs for server vs
  client overhead and SDK operation durations.
- **Memory** (with `--memory-url`) — `neo-bench-server` samples its own process (`/proc/self`
  RSS, `VmHWM`, anon/file, threads/fds, `smaps_rollup` Pss/Anonymous/Private_Dirty, cgroup
  `memory.current`/`memory.peak`) and Neo's `/v1/metrics` gauges every
  `NEO_BENCH_MEMORY_INTERVAL_MS` (default 200 ms) off the request path; for the benchmark process
  only, Neo's own gauge snapshot cadence (`NEO_MEMORY_SAMPLE_INTERVAL_MS`, production default
  5000 ms) is aligned to that same interval so `/v1/metrics` shows fresh gauges, and the memory
  endpoint takes a fresh sample on reset/read so baselines and peaks do not trail the wall. The client resets the
  server's window before measured work and reads it after, reporting baseline/peak RSS and delta,
  peak cgroup, JS heap active/ready peaks, realm/run and queue depths (JS runs queued, confirm
  queue, holder feed, request ledger), pressure state, and refused-busy/OOM/transition/error
  counts per scenario and per parallel level, plus a report-level rollup. Latency measurement is
  untouched. Fields are present in JSON (`ScenarioResult.memory`, `ParallelLevelResult.memory`,
  `RunReport.memory`) only when `--memory-url` is supplied; requests to the memory endpoint fail
  soft (the benchmark still reports latency).

JSON output is the same data in machine-readable form (`RunReport` in `src/runner.ts`,
`ParallelReport` in `src/parallel.ts`). Old runs (without `--parallel`) keep the previous JSON
shape: no `parallel` field and no `mode.parallel`.

## Scenario model

`src/scenarios.ts` holds the catalogue. A scenario has `steps` (each is one `run` tool call, or a
`tools/list` call when `kind: 'tools_list'`) with a label and optional expectations:

- `setup` runs once before warmup (warm mode) or before every iteration (`--cold`); setup
  results can be saved into template variables (`save: { taskId: 'taskId' }`).
- `{{var}}` placeholders in later scripts are JSON-quoted template values. Fixtures expose
  `{{fixture.table}}`, `{{fixture.form}}`, `{{fixture.links}}` as `data:text/html` URLs.
- `expectError: true` — the script is expected to fail as a tool error; the call is still timed
  and counted, and a failure to fail fails the scenario.
- `teardown` cleans up the task or tab; ignored errors never mask measured results.
- `baseline: '<scenario id>'` links a macro scenario to the chain it replaces.

Initial scenario groups:

| Group | Scenarios |
|---|---|
| `transport` | noop, ~1 KB JSON return, 50 console lines, script error, `tools/list` |
| `tabs`/`task` | `context.pages()`, open/close tab, create/close task, task lookup, create+page+close |
| `navigate` | warm goto, cold tab goto |
| `snapshot` | default, full, `ariaSnapshot` delta, links/URLs extraction |
| `chain.*` vs `macro.*` | nav+snapshot, look→act→look, form fill, table extraction, link extraction |
| `macro.find_page` | locate a tab by title/url across tasks |
| `memory` | `memoryOnly` stress scenarios excluded from the default latency catalogue: `alloc_peak`, `alloc_churn`, `large_result`, `trace_ops`, `task_churn` (browser-free), plus browser-only `tab_churn`, `dom_snapshot`, `screenshot_stress`, `cdp_large_frame`. Run with `--memory-only`, `--include-memory-only`, or an explicit `--only memory.…` |

### Parallel scenarios (`--parallel`)

`PARALLEL_SCENARIOS` in `src/parallel.ts` (7 scenarios, same `--only` matching) cover concurrent
agent workloads. A level with concurrency N starts N independent MCP clients (own handshake and
task/page work); a shared counter hands each client iterations until the fixed per-level iteration
count is exhausted. Across calls: `parallel.noop`, `parallel.task_create_close`,
`parallel.task_create_lookup_close`, `parallel.multipage_read_chain` (2-call chain).
Inside one script with `Promise.all`: `parallel.promise_all_tasks`. Parallel tab opens:
`parallel.newpage` and `parallel.promise_all_newpage` (both need a real browser; skipped with
`--no-browser`). `parallel.multipage_read_chain` navigates/snapshots/extracts the table fixture in
concurrently running chain iterations.

## Design notes

- The client speaks stateless streamable HTTP (`POST /mcp`, JSON or SSE reply, no session id) and
  parses either content type, so it works against both legacy and 2026-07-28 servers.
- Timing is split client-side with `process.hrtime.bigint()` (via `src/clock.ts`, clamped at 0)
  around fetch and body parse. Server-side numbers come separately from the host API so client
  overhead (HTTP, JSON parse) and SDK overhead (dispatch, quickjs, CDP) can be compared. On a VM
  whose TSC drifts across vCPUs the monotonic clock can step backwards under migration; pin the
  benchmark and server with `taskset -c 0` / `taskset -c 1` for stable micro-timings.
- Modern (`2026-07-28`) requests carry the SEP-2243 routing headers (`Mcp-Method`, `Mcp-Name`)
  and the SEP-2575 `params._meta` client context (`protocolVersion`, `clientCapabilities`,
  `clientInfo`) that rmcp's stateless server validates.
- The mock server is deliberately simple: per call `baseMs + perCharMs * len(code)` plus named
  operation costs. It exists only to test the harness end-to-end and demo reports offline.
- No install step is needed; the tool is intentionally standalone rather than a workspace
  package (like `tools/neo-viewer`, it has no imports from the monorepo).

## Tests

```sh
bun test src
```

Covers quantiles/summaries, JSON and SSE parsing, legacy/modern protocol handshakes, error
envelopes, transport failures, setup/save/cold/skip runner paths, and Markdown rendering.
