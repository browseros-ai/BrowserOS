# 04-groupid — groupId recorder shim (NEW, W2-15)

**What it fixes (client side):** Issues 4 + 9 session loss.
`SessionRecorder` persists `{groupId, sessionId, profile, agentId,
startedAt, bootId, history}` to a JSON file **on the first successful
tabs call** (GUIDE §4.1), then `replay_group_id()` supplies the id to
re-pass on `tabs action="new"` after reconnect/restart, and
`check_boot()` detects a server restart when a boot id is known.
Failed first calls record nothing (retry can still record); a
conflicting later groupId raises `SessionConflictError` instead of
silently overwriting (`force=True` is the explicit escape hatch).
Atomic tmp+replace writes; `header_line()` stamps the GUIDE §4.1
session header into progress files. Later agents in ANY language read
the same JSON file — the file is the contract.

**Run / smoke (fake tabs results, tmpdir files, no neo):**
```bash
python3 -m unittest test_groupid_recorder   # 8 tests
```

**Limits vs native patch:** records/replays client-side only — it
cannot make the server persist tab-group→target mappings, expose a
boot id, or stamp profile/session into results (Issues 4/9 native
halves). Without a server boot signal, restart detection is "tabs
suddenly foreign/gone" heuristics. Single-writer-per-file assumption:
one agent process owns its session file. JS wrapper users replicate
the same JSON shape (schema above + in module docstring) in a few
lines around their first `tabs` call.
