# 02-retry — sequential retry/backoff ladder (NEW, W2-15)

**What it fixes (client side):** Issues 1–2 retry-storms. Implements
Agent 32 GUIDE §1.2 / Agent 30 §3.4 as code: `run_with_ladder(shapes)`
tries the primary shape, sleeps 5s, retries the same shape **once**,
sleeps 15s, switches to fallback shape #1 (sequential-1-open /
granular tools), sleeps 30s, switches to shape #2 (.md/API/curl via
03-router), then raises `RetryExhaustedError` with the verbatim log
(GUIDE: mark UNVERIFIED, move on — never a 4th same-shape attempt).
`Unknown page` (dead handle) skips the same-shape retry;
`retryable:false` / budget-cap errors abort immediately, unwrapped.
Python (`retry_client.py`, sync + async) is primary; `retry_backoff.js`
is a zero-dep mirror for JS wrapper clients, consuming neo-guard's
typed errors.

**Run / smoke (fake shapes + recording sleeper, no real waits):**
```bash
python3 -m unittest test_retry_client     # 14 tests (scale=0.001)
node --test retry_backoff.test.mjs        # 6 tests
```

**Limits vs native patch:** client discipline only — it cannot stop
OTHER agents stomping (that's 01-gate/server queue), cannot give neo a
bigger budget, and delays are caller policy (`RetryPolicy`), not
server `Retry-After`. Fallback shapes must genuinely change load;
renaming the same call three times defeats it (documented in module).
Pairs with 01-gate: guard `suggestedBackoffMs` is honored by callers
who read it; the ladder's own delays are the fallback when they don't.
