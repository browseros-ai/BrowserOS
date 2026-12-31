# Offline baseline — neo-server debug over FakeCdp

Measured 2026-12-31 UTC on the remote VPS `instabox-mylaptop` (Debian 13, 4 vCPU AMD EPYC,
7.8 GB RAM) from upstream `d14b96e48` plus this branch's changes (one-call macros in
`neo_prelude.js`, `TCP_NODELAY` on the agent listener, this harness). Raw reports:

| File | Protocol | Calls | Result |
|---|---|---:|---|
| [`offline-legacy.md`](baseline/offline-legacy.md) / [`offline-legacy.json`](baseline/offline-legacy.json) | legacy `2025-11-25` (SSE replies) | 200 | 8 ok, 0 failed, 19 skipped |
| [`offline-modern.md`](baseline/offline-modern.md) / [`offline-modern.json`](baseline/offline-modern.json) | stateless `2026-07-28` (JSON replies) | 200 | 8 ok, 0 failed, 19 skipped |

## What was measured

- **Real server, fake browser.** `neo-bench-server` starts the actual `neo-server` MCP router,
  run service, QuickJS runtime and dispatcher with `FakeCdp` (`test-support`), and a host API
  with a throwaway token. Transport, script execution, task and tab-fact scenarios run
  end-to-end; the 19 scenarios that need DOM, navigation or snapshots skip with `--no-browser`.
- **Debug build.** The VPS `/data` volume was at 96% full during shared multi-agent builds, so no
  release build was made there; the binary is `cargo build --offline` debug with `debug = false`
  and `incremental = false` in its own workspace. Absolute milliseconds will be lower in release;
  the shape (per-call floor vs. SDK operations vs. tools/list) is what this baseline records.
- **CPU pinning required.** The VM exposes an AMD EPYC TSC clocksource whose per-vCPU readings
  drift: unpinned, `process.hrtime.bigint()`, `performance.now()` and `Date.now()` stepped
  backwards by 5–18 ms across `fetch` awaits (6 negative deltas in 30 calls). Pinning the client
  to CPU 0 (`taskset -c 0`) and the server to CPU 1 (`taskset -c 1`) gave zero backwards steps;
  the harness also clamps phase durations at 0 and keeps `ms = headersMs + bodyMs + parseMs`.
  Other agents' cargo builds were running on the remaining cores for part of the legacy pass
  (visible as a few tail spikes); the modern pass was tighter.

## Results (25 measured iterations, 5 warmup, concurrency 1)

Each browser-free scenario is one `run` tool call per iteration (except `tools/list`, which is
one raw `tools/list` request). Times are client wall-clock milliseconds.

| Scenario | Legacy p50 | Legacy p95 | Legacy mean | Modern p50 | Modern p95 | Modern mean | Returned value chars |
|---|---:|---:|---:|---:|---:|---:|---:|
| `transport.noop` (`return 1`) | 72.4 | 121.5 | 79.0 | 72.9 | 79.6 | 73.6 | 1 |
| `transport.result_1k` | 73.7 | 118.1 | 83.1 | 76.6 | 79.9 | 76.3 | 3,681 |
| `transport.console_50` | 70.3 | 71.9 | 70.1 | 74.3 | 77.7 | 74.2 | 4 |
| `transport.error` (thrown script) | 69.6 | 72.1 | 69.6 | 76.5 | 83.0 | 77.3 | 0 |
| `transport.tools_list` | **0.55** | 0.9 | 0.6 | **0.59** | 0.8 | 0.6 | 6,583 (description) |
| `tabs.context_pages` | 68.9 | 70.7 | 69.0 | 73.0 | 75.2 | 73.2 | 2 |
| `task.create_close` | 71.2 | 74.2 | 71.5 | 78.9 | 84.2 | 78.6 | 2 |
| `task.lookup_warm` | 70.1 | 72.9 | 70.2 | 77.7 | 83.8 | 78.3 | 1 |

Handshake: legacy `initialize` 4.2 ms + `tools/list` 1.6 ms; modern `tools/list` 6.2 ms (no
`initialize`). Tool description is **6,583 chars** on both.

## Where the ~70 ms `run` floor sits

- HTTP transport is cheap: `tools/list` returns 7.5 KB of JSON in **0.6 ms** on both protocols
  (and `curl` saw 1.3 ms time-to-first-byte for the same 7.5 KB SSE reply on the pinned host).
  Legacy replies arrive as SSE headers in ~2 ms and body ~68–77 ms later; modern replies arrive
  as one JSON response with headers at ~73–78 ms. Either way the wait is the same, so it is not
  Nagle/delayed-ACK transport latency after the `TCP_NODELAY` patch.
- Server-side trace (`GET /v1/runs/{id}` from the host API) records **52–80 ms** for the run of
  the *last* measured iteration of each scenario, including `transport.noop` with **0 operations**.
  The same record's SDK operations (`neo.task`, `neo.createTask`, `task.close`) total **0 ms**
  each (the VPS epoch timestamps quantize to 4 ms, so sub-ms operations read 0).
- Therefore the floor is the server's per-`run` overhead (run service + QuickJS/prelude work +
  dispatcher around execution), not HTTP framing, not per-operation dispatch, and not the fixed
  host/JSON cost. Engine 1 (`speed/mcp-runtime`) is already changing `run_service.rs` /
  `run_script.rs` and added `runs.warm_realms()`; re-run this baseline after that lands.
- A second `run` call in an agent chain pays that full floor again (~70 ms here, plus a much
  larger LLM round trip that this harness does not model). That is the case for the one-call
  macros in `neo_prelude.js`: 2 calls → 1 call saves one floor plus one model turn.

## Reproduce

On `instabox-mylaptop` under a copy of this tree (needs `/data` space for the debug build):

```sh
cd agent/crates/neo-sdk/tools/neo-bench-server
export PATH=/opt/rust/rustup/toolchains/1.99.0-x86_64-unknown-linux-gnu/bin:$PATH
export CARGO_TARGET_DIR=/data/neo-test/target CARGO_BUILD_JOBS=2
cargo build --offline            # debug, ~1–2 min once neo-server deps are warm

taskset -c 1 env NEO_BENCH_STATE_DIR=/data/neo-test/tmp/state \
  nohup /data/neo-test/target/debug/neo-bench-server \
  > /data/neo-test/tmp/server.json 2>/data/neo-test/tmp/server.err &

cd ../../../../tools/neo-bench
# values from the printed JSON line:
taskset -c 0 /usr/local/bin/bun src/cli.ts \
  --url <mcpUrl> --host-api <hostApi> --host-token-file <hostTokenFile> \
  --no-browser --runs 25 --warmup 5 \
  --label "neo-server debug over FakeCdp, legacy, pinned" \
  --json out/legacy.json --md out/legacy.md
# add --protocol modern for the stateless 2026-07-28 pass
```

Stop the server and delete its temp state dir afterwards. On a real browser host (BrowserOS
desktop app or `neo-server` on `:9200`), drop `--no-browser` to exercise the 19 page scenarios,
including the `chain.*` vs `macro.*` pairs.
