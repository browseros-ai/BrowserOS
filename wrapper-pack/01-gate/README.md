# 01-gate — neo-guard wrapper gate (reuse, Agent 07 + Agent 17)

**What it fixes (client/wrapper side):** Issues 1, 2, 7 contention.
`neo-guard.js` (verbatim copy of Agent 07's patched
`server/neo-guard.js`, zero deps) sits in front of the inner neo MCP
server and adds: FIFO queue with concurrent-open cap (default 2),
per-call budget with typed stage-attributed errors
(`queue/navigation/settle/read`, `requestId`, `retryable`,
`NEO_PAGE_TARGET_CHANGED` wrapping), and no reconnect-retry of
timeouts. `wrapper.js.example` shows the 3 integration points.
`open_gate.py` + `test_open_gate.py` (verbatim Agent 17 copies) are
the Python executable spec of the same gate (per-session sublimit +
round-robin fairness) for Python clients and for the future Rust port.

**Run / smoke (fakes only, no neo, no install):**
```bash
node --test neo-guard.test.js        # 14 tests (import path adjusted: module now beside test)
python3 -m unittest test_open_gate   # 14 tests
```

**Limits vs native (server) patch — read Agent 07 report §Risks:**
- Per-wrapper-process gate: N wrappers × cap 2 still multiply. True fix
  is server-side (Agent 17/05 queue in the Rust run service).
- Wrapper budget raise does NOT extend neo's own 60s server maximum;
  over-cap surfaces as typed error, not success.
- Stage attribution is heuristic string inference on the wrapper path.
- Python default cap is 3 (Agent 17); wrapper-pack recommendation is
  `NEO_MAX_CONCURRENT_OPENS=2` to match Agent 32's ≤2-agents rule.
- Does not fix settle invalidation (`Unknown page`, Issue 3) — it only
  stops queue/slot leaks from cascading it.
