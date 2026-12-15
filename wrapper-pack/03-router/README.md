# 03-router — read-slicing / GitHub-API router (Agent 15 + 22 copies, NEW glue)

**What it fixes (client side, mostly off-browser):** Issues 2, 5, 6, 10.
`fetch_docs.py` (verbatim Agent 15 copy) routes reads off the rendered
browser: `.md` mirror → `llms.txt` → GitHub raw/API (exact stars,
releases, license, issue bodies as Markdown) → HTML text fallback, with
manifest + `degraded` flag instead of silent loss. `discover.py`
(verbatim Agent 22 copy) routes *discovery*: HN Algolia + GitHub search
APIs first, DuckDuckGo single-shot with cooldown (bot challenge = STOP,
exit 2), Bing sanity-checked, Reddit only via compliant OAuth/websearch
guidance. `read_slice.py` (NEW glue) adds: `route_url()` channel hint
before touching a browser (reuses `fetch_docs.build_attempts`; docs-shaped
URLs → md-mirror, bulk lists → download-locally, GitHub → API/raw, else
neo-sliced-read) and local sliced reads over downloaded files in Agent
31's fixed contract (`offset/next_offset/total_length/truncated/eof`,
exact-offset `grep_local`, loud coverage notes) — so MB files are grepped
locally, never via in-page reads that time out.

**Run / smoke (all fakes, no network):**
```bash
python3 -m unittest test_router   # 15 tests: routing, 600k-char slicing, fetch_docs w/ monkeypatched fetch, discover w/ fake fetch
python3 fetch_docs.py <url> --out out/   # real use: network fetch, no browser
```

**Limits vs native patch:** fetch-as-markdown is a client fastpath — the
server still has no markdown extraction / always-truncated contract
(Issues 5–6 native halves). HTML fallback loses exact integers (star
counts render as ``15.6k``) — `degraded:true` in the manifest means
retry via API, never cite. Unauthenticated GitHub API quota (60/h/IP)
exhausts on shared NAT; set `GITHUB_TOKEN`. JS-rendered/auth-gated
content still needs neo (sliced), and curl/title proof is liveness
only, never rendered-content proof (GUIDE §2.3).
