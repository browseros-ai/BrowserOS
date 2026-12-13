# Orchestration rules for agents sharing one BrowserOS neo browser

Distilled from Issues 7/10/11 (agents 16/22/23/32) and the shipped caps in this
tree (0002 stamp, 0003 open-gate, 0006 sliced reads). These rules are for
*clients* (agents + parent); they complement, and must match, the server
behaviour in this tree.

## Concurrency (Issue 7 — the `Promise.all` caveat)

- Solo, one agent may fan out ~5 opens with `Promise.all`. **That budget is
  for the whole browser, not per agent.** With other agents active, total
  concurrent opens across ALL agents sharing the browser should stay ≤5;
  take only a 1–2 page share when others are busy.
- Shipped enforcement layers (defence in depth, defaults):
  - server open-gate (`NEO_MAX_CONCURRENT_OPENS`, default 3; `queue_timeout`
    typed error after 30 s, per-session sublimit, fairness) — 0003;
  - LiteLLM gateway semaphore (`max_concurrent_requests: 4`) with
    `timeout: 120` > neo's 60 s run budget — 0001 config fragment;
  - JS wrapper guard (per-wrapper FIFO cap 2) — separate component, 0001b.
- If you see `page_target_changed` / 504 / `Unknown page`: drop to sequential
  (one open/read at a time, reuse one page), back off briefly, retry. The
  fixed server queues past the cap instead of colliding — do not manufacture
  the collision yourself.

## Session hygiene (Issues 4/9)

- Record `backend` `groupId` from your first successful `tabs` call and keep
  passing it. After a server restart/reconnect, reattach by groupId; the
  stamp (`neoStamp.serverBootId`, 0002) and the typed `server_restarted`
  error (0005) tell you a restart happened — they are not "page gone".
- Read the stamp line / `_meta["com.browseros.neo/stamp"]`: it carries
  server boot, session/convo, profile, page, group and ownership. Two
  sessions sharing the one `Default` profile cookie jar is normal (named
  sessions are labels, not isolated jars) — distinguish work by stamp, not
  by assumed profile isolation.
- `tabs action="list"` with your `groupId` reclaims your group's tabs when
  you own the group; borrowed groups never reclaim.

## Reading large / SPA pages (Issues 3/5/6)

- Prefer, in order: `.md` mirrors / `llms.txt` → GitHub API/raw →
  local slicing of downloaded files → sliced neo reads → rendered reads.
  Exact values (stars, license text) live in embedded JSON/API, not in
  snapshot text.
- Neo reads: page with `maxChars`/`from`/`to` until `hasMore` is false;
  every return carries `contentLength`+`truncated`. A missing selector is
  `selector_not_found`, never silently the whole page. Grep: absence is
  only proven when `grepTruncated` is false.
- SPAs that never settle: use settle modes, don't wait for "quiet" —
  `dom-ready` for polling/websocket apps, `none` + targeted
  `waitForSelector`/`waitForText` when you know what you need. A settle
  ceiling returns a valid partial handle (0004), never `Unknown page`.

## Discovery routing (Issue 10)

- Code/repo discovery: GitHub API. Tech/news discovery: HN Algolia API.
  General web: the websearch tool. Reddit: websearch + neo/OAuth.
- DDG: at most one spaced shot — burst queries trigger bot challenges
  (first shot passes, the rest are challenged). A challenge means STOP
  that route, fall back, don't retry-storm.

## Human help (Issue 8)

- `request_human_help` returns a durable request id immediately; poll/list
  by id from any session (0008 port; poller in `wrapper-pack/05`). A
  `waiting` view is resumable; `expired` is terminal but pollable and
  carries page context + `legacyStatus`. Never treat a bounded wait
  returning as "the human said no".

## Deliverable-first verification (Issue 11)

- An empty reply is a failure, not a success: the parent verifies
  deliverables **on disk** (files exist, sizes/hashes, test logs) before
  marking any agent done. Workers: write the deliverable file early, then
  refine it; end with a verbatim-evidence summary, not prose claims.
- Parent checklist per worker: report file present → artifacts present →
  hashes/diff vs claim → test output read → tracker ticked same turn.
