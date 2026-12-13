# 06-config-snippets — TEXT SNIPPETS ONLY, NOT APPLIED ANYWHERE

Every file here is documentation with a `NOT APPLIED BY W2-15` banner.
W2-15 changed no LiteLLM config, no OpenCode config, no systemd unit,
and no watchdog script. Apply by hand, after verifying field names
against your versions, only with operator intent.

| Snippet | Source | Knob |
|---|---|---|
| `litellm-mcp.yaml.snippet` | Agent 06 fixes #1/#2 | gateway per-server `timeout: 120` (above neo 60s max — breaks the 60/60/60 coincidence so neo's typed error beats the bare 504) + `max_concurrent_requests` (Agent 06: 4–6 gateway-wide; snippet ships 2 to match the 01-gate open cap — reconcile deliberately) |
| `opencode-mcp.json.snippet` | local read-only shape + Agent 06/07 | guarded entry (point at 01-gate wrapper) vs direct :9010 entry, client `timeout` above neo budget |
| `watchdog-probe.sh.snippet` | Agent 06 fix #4 | probe `curl -m 8` → env-raised 20s (or slow-200-is-healthy) + restart journal line (Agent 30 §3.4 restart-visibility) |

**Limits vs native patch:** config raises/aligns timers and caps; it
creates no server queue, no structured errors, no session persistence.
The LiteLLM semaphore acquire sits inside the gateway `wait_for`
(Agent 06) — raising concurrency without the timeout raise just moves
the 504. Snippet keys (`transport`, timeout units, OpenCode schema)
must be verified against the installed versions before any real edit.

**Smoke:** `tests/run_smoke.py` suite `06-config` text-checks banners +
knobs (8 checks). No config was loaded or validated against a live
process by W2-15.
