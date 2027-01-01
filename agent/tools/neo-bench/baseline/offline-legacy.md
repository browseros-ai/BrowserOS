# neo-bench report: neo-server debug over FakeCdp, legacy protocol, warm, pinned CPU0/CPU1

- URL: `http://127.0.0.1:36855/mcp` (legacy protocol)
- Generated: 2026-12-31T19:45:56.143Z
- Mode: 25 measured runs, 5 warmup, warm (setup once), no-browser (skips browser scenarios), concurrency 1
- Environment: bun 1.4.4, linux
- Handshake: initialize 4.2 ms, tools/list 1.6 ms (6583 description chars), server 0.1.0, protocol 2025-11-25
- Totals: 27 scenarios, 8 ok, 0 failed, 19 skipped, 200 measured calls

## Latency by scenario

Iteration latency is the sum of every `run` call in one scenario iteration (chain scenarios have two calls). `value chars` is the JSON length returned to the model per iteration, a proxy for tokens read back.

| Group | Scenario | Calls/iter | p50 ms | p95 ms | p99 ms | mean ms | value chars | text chars | Status |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| transport | `transport.noop` | 1 | 72.4 | 121.5 | 150.9 | 79.0 | 1 | 1 | ok |
| transport | `transport.result_1k` | 1 | 73.7 | 118.1 | 120.3 | 83.1 | 3681 | 3681 | ok |
| transport | `transport.console_50` | 1 | 70.3 | 71.9 | 71.9 | 70.1 | 4 | 403 | ok |
| transport | `transport.error` | 1 | 69.6 | 72.1 | 72.3 | 69.6 | 0 | 58 | ok |
| transport | `transport.tools_list` | 1 | 0.6 | 0.9 | 1.0 | 0.6 | 6583 | 6583 | ok |
| tabs | `tabs.context_pages` | 1 | 68.9 | 70.7 | 71.6 | 69.0 | 2 | 2 | ok |
| tabs | `tabs.open_close` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| tabs | `task.create_close` | 1 | 71.2 | 74.2 | 74.9 | 71.5 | 2 | 2 | ok |
| tabs | `task.lookup_warm` | 1 | 70.1 | 72.9 | 73.0 | 70.2 | 1 | 1 | ok |
| tabs | `task.create_page_close` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| navigate | `nav.goto_warm` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| navigate | `nav.cold_tab` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| chain | `chain.nav_snapshot_2calls` | 2 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| macro | `macro.go_1call` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| macro | `macro.open_1call` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| snapshot | `snap.default` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| snapshot | `snap.full` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| snapshot | `snap.delta` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| snapshot | `snap.links_urls` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| chain | `chain.look_act_look_2calls` | 2 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| macro | `macro.batch_1call` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| chain | `chain.form_2calls` | 2 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| macro | `macro.fill_form_1call` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| chain | `chain.extract_table_2calls` | 2 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| macro | `macro.extract_table_1call` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| macro | `macro.extract_links_1call` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |
| tabs | `tab.find_page_sync` | 1 | n/a | n/a | n/a | n/a | 0 | 0 | skipped |

## Per-step (client-side) breakdown

Each scenario iteration is broken into its script steps, i.e. the tool calls or phases a host pays for. Internal SDK operations are timed server-side under **Trace operation breakdown** below when a host API was supplied.

| Scenario | Step | Samples | p50 ms | p95 ms | mean ms |
|---|---|---:|---:|---:|---:|
| `transport.noop` | noop | 25 | 72.4 | 121.5 | 79.0 |
| `transport.result_1k` | result_1k | 25 | 73.7 | 118.1 | 83.1 |
| `transport.console_50` | console_50 | 25 | 70.3 | 71.9 | 70.1 |
| `transport.error` | throw | 25 | 69.6 | 72.1 | 69.6 |
| `transport.tools_list` | tools_list | 25 | 0.6 | 0.9 | 0.6 |
| `tabs.context_pages` | pages | 25 | 68.9 | 70.7 | 69.0 |
| `task.create_close` | create_close | 25 | 71.2 | 74.2 | 71.5 |
| `task.lookup_warm` | lookup | 25 | 70.1 | 72.9 | 70.2 |

## Reply phase breakdown

Mean milliseconds per call: request sent to response headers, headers to body read, body read to JSON parse.

| Scenario | calls | headers ms | body ms | parse ms | reply bytes/iter |
|---|---:|---:|---:|---:|---:|
| `transport.noop` | 25 | 2.0 | 76.9 | 0.1 | 288 |
| `transport.result_1k` | 25 | 2.3 | 80.7 | 0.1 | 8448 |
| `transport.console_50` | 25 | 1.9 | 68.2 | 0.1 | 746 |
| `transport.error` | 25 | 2.0 | 67.6 | 0.1 | 565 |
| `transport.tools_list` | 25 | 0.3 | 0.3 | 0.0 | 7518 |
| `tabs.context_pages` | 25 | 1.8 | 67.1 | 0.0 | 290 |
| `task.create_close` | 25 | 2.6 | 68.8 | 0.0 | 364 |
| `task.lookup_warm` | 25 | 2.3 | 67.8 | 0.0 | 361 |

## Trace operation breakdown (host API)

Client wall time vs the server run record (`endedAt - startedAt`) and the sum of operation durations by SDK method name, from `GET /v1/runs/{id}` for the last measured iteration. Nested operations (with a `parentId`) are counted inside their parents, so the operations total can exceed the run duration.

| Scenario | runs | server run ms | client calls ms | client-side overhead ms | operations total ms |
|---|---:|---:|---:|---:|---:|
| `transport.noop` | 1 | 140.0 | 157.5 | 17.5 (11.1%) | 0.0 |
| `transport.result_1k` | 1 | 68.0 | 73.9 | 5.9 (8.0%) | 0.0 |
| `transport.console_50` | 1 | 76.0 | 71.1 | 0.0 (0.0%) | 0.0 |
| `transport.error` | 1 | 52.0 | 69.6 | 17.6 (25.3%) | 0.0 |
| `tabs.context_pages` | 1 | 52.0 | 69.1 | 17.1 (24.7%) | 0.0 |
| `task.create_close` | 1 | 80.0 | 71.1 | 0.0 (0.0%) | 0.0 |
| `task.lookup_warm` | 1 | 68.0 | 71.5 | 3.5 (5.0%) | 0.0 |

### `transport.noop` operations

| Operation | Count | total ms | mean ms | max ms |
|---|---:|---:|---:|---:|

### `transport.result_1k` operations

| Operation | Count | total ms | mean ms | max ms |
|---|---:|---:|---:|---:|

### `transport.console_50` operations

| Operation | Count | total ms | mean ms | max ms |
|---|---:|---:|---:|---:|

### `transport.error` operations

| Operation | Count | total ms | mean ms | max ms |
|---|---:|---:|---:|---:|

### `tabs.context_pages` operations

| Operation | Count | total ms | mean ms | max ms |
|---|---:|---:|---:|---:|

### `task.create_close` operations

| Operation | Count | total ms | mean ms | max ms |
|---|---:|---:|---:|---:|
| neo.createTask | 1 | 0.00 | 0.00 | 0.00 |
| task.close | 1 | 0.00 | 0.00 | 0.00 |

### `task.lookup_warm` operations

| Operation | Count | total ms | mean ms | max ms |
|---|---:|---:|---:|---:|
| neo.task | 1 | 0.00 | 0.00 | 0.00 |

## Failures and skipped scenarios

- skipped `tabs.open_close`: needs a real browser; skipped with --no-browser
- skipped `task.create_page_close`: needs a real browser; skipped with --no-browser
- skipped `nav.goto_warm`: needs a real browser; skipped with --no-browser
- skipped `nav.cold_tab`: needs a real browser; skipped with --no-browser
- skipped `chain.nav_snapshot_2calls`: needs a real browser; skipped with --no-browser
- skipped `macro.go_1call`: needs a real browser; skipped with --no-browser
- skipped `macro.open_1call`: needs a real browser; skipped with --no-browser
- skipped `snap.default`: needs a real browser; skipped with --no-browser
- skipped `snap.full`: needs a real browser; skipped with --no-browser
- skipped `snap.delta`: needs a real browser; skipped with --no-browser
- skipped `snap.links_urls`: needs a real browser; skipped with --no-browser
- skipped `chain.look_act_look_2calls`: needs a real browser; skipped with --no-browser
- skipped `macro.batch_1call`: needs a real browser; skipped with --no-browser
- skipped `chain.form_2calls`: needs a real browser; skipped with --no-browser
- skipped `macro.fill_form_1call`: needs a real browser; skipped with --no-browser
- skipped `chain.extract_table_2calls`: needs a real browser; skipped with --no-browser
- skipped `macro.extract_table_1call`: needs a real browser; skipped with --no-browser
- skipped `macro.extract_links_1call`: needs a real browser; skipped with --no-browser
- skipped `tab.find_page_sync`: needs a real browser; skipped with --no-browser

## Notes

Browser scenarios use embedded data-URL fixtures (no network). Chain scenarios are the pre-macro agent shape; macro scenarios require the neo.go / neo.open / neo.fillForm / neo.batch / neo.extractTable / neo.extractLinks / neo.findPage helpers in neo_prelude.js.
