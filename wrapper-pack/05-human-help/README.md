# 05-human-help — human-help poller, client side (NEW poller + Agent 19 copy)

**What it fixes (client side):** Issue 8 dead-end handoffs.
`human_help.py` (verbatim Agent 19 copy) is the server-side reference
prototype: immediate durable `requestId`, non-blocking poll/list,
lazy `expired` (with `legacyStatus:"timed_out"` compat). 
`human_help_poller.py` (NEW) is the client an agent drives today:
`request()` (non-blocking `waitMs=0` default, requestId appended to a
durable local JSON log), `poll()` (single non-blocking check, falls
back to `await(waitMs=0)` on legacy servers), `wait()` (ONE bounded
poll loop — ≤60s default, 120s hard cap, sleeps the server's
`pollAfterMs` hint; returns the still-waiting view instead of stacking
blind 75s+150s waits per GUIDE §5.3), `adopt()` (explicit id → local
log → server list, for new sessions), `list_pending()`. Expired views
raise `HelpExpiredError` only on request. `ServiceToolAdapter` bridges
Agent 19's service to the poller's `call_tool` seam for tests/fakes.

**Run / smoke (Agent 19 service + FakeClock/FakeTransport, no browser):**
```bash
python3 -m unittest test_human_help_poller   # 8 tests
```

**Limits vs native patch:** against stock 0.0.104 (blocking,
session-keyed, no list) the poller degrades honestly — local log +
short explicit waits are mitigation, not durability; only Agent 19's
server v2 (durable ids, poll/list tools, cockpit resolve) fixes
Issue 8 properly. The poller never invents a handoff: `waiting` after
budget-out and `expired` are returned loudly for the agent to record
(GUIDE §5.4) and surface to the parent.
