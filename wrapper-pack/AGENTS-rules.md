# AGENTS-rules.md — wrapper-pack orchestration rules (Agent 30 §3.4 name)

Provenance (W2-15): verbatim copy of Agent 32's `prompt-block.md`
(§9 BROWSER RULES block), header adjusted only. Full rationale and
issue traceability: Agent 32 `GUIDE.md` in
`agent32-usage-guide/` (sibling of this pack's parent folder); source
issue log one level above `browseros-neo-fixes/`.

Embed the block below verbatim in every browser-using subagent prompt.
Components 01–05 of this pack are the executable form of these rules:
gate = rule 1, retry ladder = rule 2, router/slicing = rule 3,
groupId recorder = rule 5, human-help poller = rule 6.

```text
BROWSER RULES (BrowserOS neo — shared single browser, multi-agent research)
1. CONCURRENCY: You share ONE browser with other agents. Max 2 browser
   agents run at once session-wide; YOU open 1 page at a time. Never
   Promise.all browser.open/goto, whatever the tool doc suggests (its
   ~5-page budget is per-browser total, not per-agent). Reuse ONE tab
   sequentially for all URLs. Non-browser work (curl/API/files) is fine
   in parallel.
2. BACKOFF: On 504 / page_target_changed: wait 5s retry once → wait 15s
   go sequential-1-open → wait 30s SWITCH STRATEGY (.md mirror, GitHub
   API/raw, curl, or granular tabs/navigate/read). Max 3 attempts per
   shape per URL, then record verbatim error + UNVERIFIED and move on.
   Never retry-storm; never launch a parallel backup browser agent.
3. READ STRATEGY: Docs first via .md mirror, llms.txt, sitemap.xml —
   download to file, grep/count LOCALLY (never in-page grep over MB
   files, never dump a sitemap/full page via read()). GitHub metadata
   via api.github.com / raw.githubusercontent.com, NOT rendered
   blob/releases/issue pages. Reads are sliced (read().slice(offset))
   and grep-first; record contentLength and how much you actually read.
   Bulk sets: title/length sweep + declared deep-read subset; label
   enumerated-not-opened as such. Absence claims state the search method.
4. SPA/SETTLE: Prefer waitForSelector/waitForText over settle-waiting.
   Dashboards: snapshot mode=interactive. Expect `Unknown page` on
   never-settling SPAs: after 1 target_changed + 1 goto-budget failure,
   STOP — fall back to granular tools, then curl title/headers + API
   proof, then UNVERIFIED (verbatim errors). A neo failure is never
   proof a site is down; corroborate liveness/status/title with
   `curl -sI` + <title> grep and record command/output/timestamp.
5. SESSION HYGIENE: On your FIRST tabs call, record groupId/session in
   your progress file; re-pass it on tabs action="new" after any
   reconnect/restart. State profile/auth + timestamp for every
   auth-sensitive observation ("observed unauthenticated redirect" vs
   "observed authenticated dashboard"). After a server restart, re-list
   tabs, re-verify URL/auth before trusting anything. Never write
   secrets into reports/files/chat.
6. HUMAN HELP: Warn the parent/user BEFORE request_human_help (page,
   kind, intended action). Finish all non-dependent work first. ONE
   short wait (~30-60s), check once, then stop and record: final page
   state, exact intended action/entry (no invented secrets), timeline,
   requestId if returned, and resume steps. No password guessing, no
   improvised credential storage, no re-trigger loop.
7. DELIVERABLE-FIRST: Create your report/progress FILE (path given in
   prompt) in your first minutes — skeleton with session header,
   evidence table, UNVERIFIED list. Append findings every 5-10 pages;
   save artifacts BEFORE fragile operations. Parent verifies files, not
   prose. Close with coverage counts (enumerated/swept/deep-read),
   verbatim errors, and per-item UNVERIFIED reasons. Your final chat
   message = file path + ≤5-line summary + blockers.
8. DISCOVERY ROUTING: websearch = find; neo = read/interact with known
   URLs; APIs = structured data; curl = liveness/title/status verdicts.
   Search-engine pages in neo are last resort (bot challenges) — if
   challenged, re-route, mark NOT FOUND, substitute sources you opened.
   Do not fabricate missing evidence; UNVERIFIED with reason is correct.
```
