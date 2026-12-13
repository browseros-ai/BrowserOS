#!/usr/bin/env python3
"""discover.py — discovery routing for research agents (Issue 10 study).

Wraps the endpoints that empirically WORK without a browser, with a proper
User-Agent, timeouts, and rate-limit courtesy. Deliberately NOT included:
Brave HTML (429 bot wall observed), unauthenticated Reddit .json (403
observed; needs an approved OAuth app), and any captcha-solving/retry-loop
against DuckDuckGo (a 202 challenge is a STOP signal, not a retry prompt).

Usage:
  python3 discover.py hn "coolify" [--comments] [--by-date] [--limit 10]
  python3 discover.py gh repos "dokploy in:name"
  python3 discover.py gh issues "multiple servers" [--repo Dokploy/dokploy]
  python3 discover.py gh code "dokploy swarm"        # needs GITHUB_TOKEN
  python3 discover.py ddg "dokploy production multiple servers"   # single-shot
  python3 discover.py bing "dokploy production multiple servers"  # sanity-checked
  python3 discover.py reddit "coolify production"    # guidance / OAuth if set

Env:
  GITHUB_TOKEN           optional; required for code search, raises limits
  REDDIT_CLIENT_ID/SECRET optional; app-only OAuth for reddit command
  DISCOVER_UA            optional User-Agent override

Exit codes: 0 ok | 2 blocked/challenge | 3 auth required | 4 rate-limited
"""
import argparse, base64, html, json, os, re, sys, time
import urllib.parse, urllib.request, urllib.error

UA = os.environ.get("DISCOVER_UA",
                    "Agent22-DiscoveryStudy/1.0 (Issue10 research; stdlib-client)")
TIMEOUT = 25

def fetch(url, headers=None, data=None, method=None):
    """GET (or POST) with UA; returns (status, headers, body_bytes). HTTPError
    is returned, not raised, so callers can map 401/403/429 precisely."""
    h = {"User-Agent": UA, "Accept": "application/json, text/html;q=0.9"}
    h.update(headers or {})
    req = urllib.request.Request(url, data=data, headers=h, method=method)
    try:
        with urllib.request.urlopen(req, timeout=TIMEOUT) as r:
            return r.status, dict(r.headers), r.read()
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers or {}), e.read()
    except Exception as e:  # DNS/timeout/etc.
        print(f"ERROR network: {e}", file=sys.stderr); sys.exit(1)

def jget(url, headers=None):
    st, hd, body = fetch(url, headers)
    try:
        return st, hd, json.loads(body.decode("utf-8", "replace"))
    except Exception:
        print(f"ERROR non-JSON response (HTTP {st})", file=sys.stderr); sys.exit(1)

# ---------------------------------------------------------------- HN Algolia
def cmd_hn(a):
    """HN's own search backend (hn.algolia.com) — the official, free API.
    `site:news.ycombinator.com X` via a search engine is unnecessary: this
    IS the site's search. Stories: tags=story; comments: tags=comment."""
    ep = "search_by_date" if a.by_date else "search"
    params = {"query": a.query, "tags": "comment" if a.comments else "story",
              "hitsPerPage": a.limit}
    url = f"https://hn.algolia.com/api/v1/{ep}?" + urllib.parse.urlencode(params)
    st, hd, d = jget(url)
    if st != 200:
        print(f"HN API HTTP {st}"); return 4 if st == 429 else 1
    print(f"# HN Algolia ({'comments' if a.comments else 'stories'}"
          f"{', by date' if a.by_date else ''}) nbHits={d.get('nbHits')} "
          f"query={a.query!r}")
    for h in d.get("hits", []):
        when = (h.get("created_at") or "")[:10]
        if a.comments:
            text = re.sub(r"<[^>]+>", " ", h.get("comment_text") or "")
            text = html.unescape(re.sub(r"\s+", " ", text)).strip()
            print(f"- [{when}] story={h.get('story_id')} "
                  f"https://news.ycombinator.com/item?id={h.get('story_id')}"
                  f"\n  {text[:220]}")
        else:
            print(f"- pts={h.get('points')} comments={h.get('num_comments')} "
                  f"[{when}] {h.get('title')}"
                  f"\n  https://news.ycombinator.com/item?id={h.get('objectID')}"
                  f"  url={h.get('url')}")
    return 0

# ------------------------------------------------------------------- GitHub
def gh_headers():
    h = {"Accept": "application/vnd.github+json",
         "X-GitHub-Api-Version": "2022-11-28"}
    if os.environ.get("GITHUB_TOKEN"):
        h["Authorization"] = f"Bearer {os.environ['GITHUB_TOKEN']}"
    return h

def cmd_gh(a):
    """api.github.com search. Unauthenticated search = 10/min per IP
    (x-ratelimit-limit: 10 observed live) — this client sends one request
    per invocation and prints remaining quota so callers can pace."""
    q = a.query
    if a.repo and a.kind == "issues":
        q = f"repo:{a.repo} {q}"
    url = ("https://api.github.com/search/" + urllib.parse.quote(a.kind) +
           "?" + urllib.parse.urlencode({"q": q, "per_page": a.limit}))
    st, hd, body = fetch(url, gh_headers())
    rem = hd.get("x-ratelimit-remaining") or hd.get("X-RateLimit-Remaining")
    try:
        d = json.loads(body.decode("utf-8", "replace"))
    except Exception:
        print(f"GitHub HTTP {st} (non-JSON)"); return 1
    if st == 401:
        print("GitHub code search requires authentication. Set GITHUB_TOKEN "
              "(fine-grained, read-only is enough) and retry.")
        return 3
    if st in (403, 429):
        why = d.get("message", "")
        print(f"GitHub rate-limited/blocked HTTP {st}: {why} "
              f"(remaining={rem}). Pace requests; 1/min is plenty.")
        return 4
    if st != 200:
        print(f"GitHub HTTP {st}: {d.get('message','')[:160]} quota-left={rem}")
        return 1
    print(f"# GitHub {a.kind} total_count={d.get('total_count')} "
          f"quota-left={rem} q={q!r}")
    for it in d.get("items", []):
        if a.kind == "repositories":
            print(f"- {it.get('full_name')} stars={it.get('stargazers_count')} "
                  f"{it.get('html_url')}\n  {(it.get('description') or '')[:140]}")
        elif a.kind == "issues":
            print(f"- {it.get('html_url')} [{it.get('state')}] {it.get('title')}")
        else:  # code
            print(f"- {it.get('html_url')}")
    return 0

# ------------------------------------------------------------- DDG (1 shot)
DDG_STATE = os.path.join("/tmp", "discover-ddg-last")

def cmd_ddg(a):
    """SINGLE-SHOT DuckDuckGo HTML. Empirically (~2026-12-13 probes):
    bursts get HTTP 202 'Select all squares containing a duck' challenges
    on residential and datacenter IPs alike; one spaced request can pass.
    This client refuses to run within a cooldown window and NEVER retries
    a challenge — fall back to hn/gh/websearch-tool instead."""
    gap = a.min_gap
    if os.path.exists(DDG_STATE):
        age = time.time() - os.path.getmtime(DDG_STATE)
        if age < gap:
            print(f"DDG cooldown: last request {age:.0f}s ago (< {gap}s). "
                  f"Wait, or use another source (hn/gh/bing). Refusing to hammer.")
            return 2
    url = "https://html.duckduckgo.com/html/?" + urllib.parse.urlencode({"q": a.query})
    st, hd, body = fetch(url, {"Accept": "text/html"})
    open(DDG_STATE, "w").write(str(time.time()))
    t = body.decode("utf-8", "replace")
    if st == 202 or "Select all squares" in t or "anomaly" in t.lower():
        print("BLOCKED: DuckDuckGo bot challenge (HTTP 202). STOP — do not "
              "retry-loop. Route this question to hn/gh/websearch instead.")
        return 2
    hits = re.findall(r'class="result__a"[^>]*href="([^"]+)"[^>]*>(.*?)</a>', t, re.S)
    print(f"# DDG html HTTP {st} results={len(hits)} q={a.query!r}")
    for href, title in hits[:a.limit]:
        href = html.unescape(href)
        m = urllib.parse.parse_qs(urllib.parse.urlparse(href).query)
        real = m.get("uddg", [href])[0]
        print(f"- {re.sub(r'<[^>]+>','',html.unescape(title)).strip()}\n  {real}")
    return 0 if hits else 2

# --------------------------------------------------------------------- Bing
def cmd_bing(a):
    """Bing HTML last-resort. WARNING from probes: HTTP 200 can still be
    garbage (zero relevant results; site: operator ignored for HN). This
    client prints result titles + domains and flags likely-garbage output
    when no top result contains any distinctive query token."""
    url = "https://www.bing.com/search?" + urllib.parse.urlencode(
        {"q": a.query, "count": a.limit})
    st, hd, body = fetch(url, {"Accept": "text/html"})
    t = body.decode("utf-8", "replace")
    items = re.findall(r'<li class="b_algo".*?<h2[^>]*>(.*?)</h2>', t, re.S)
    titles = [re.sub(r"\s+", " ", re.sub("<[^>]+>", "",
              html.unescape(x))).strip() for x in items]
    print(f"# Bing HTML HTTP {st} results={len(titles)} q={a.query!r} "
          f"(unverified — always check domains/titles below)")
    for x in titles[:a.limit]:
        print(f"- {x}")
    toks = [w for w in re.findall(r"[a-z0-9]+", a.query.lower()) if len(w) > 3]
    if titles and not any(any(tok in x.lower() for tok in toks)
                          for x in titles[:5]):
        print("WARNING: no top-5 result contains any query token — likely "
              "garbage/irrelevant results despite HTTP 200. Do not cite.")
        return 2
    return 0

# ------------------------------------------------------------------- Reddit
def cmd_reddit(a):
    """Policy-compliant Reddit discovery. Unauthenticated .json answered
    HTTP 403 (block page) from both test IPs — it is not a usable path.
    With an approved app's credentials (developer.reddit.com) this uses
    app-only OAuth; without them it prints the browser route instead."""
    cid, sec = os.environ.get("REDDIT_CLIENT_ID"), os.environ.get("REDDIT_CLIENT_SECRET")
    if not cid or not sec:
        q = urllib.parse.quote_plus(a.query)
        print("Reddit unauthenticated JSON is blocked (403 observed) and "
              "programmatic access needs an approved OAuth app "
              "(https://www.reddit.com/prefs/apps).\n"
              "Compliant routes:\n"
              f"  1. websearch tool: site:reddit.com {a.query}\n"
              f"  2. neo read:       https://www.reddit.com/search/?q={q}\n"
              "  3. set REDDIT_CLIENT_ID/SECRET (approved app) and re-run.")
        return 3
    token_req = urllib.request.Request(
        "https://www.reddit.com/api/v1/access_token",
        data=urllib.parse.urlencode({"grant_type": "client_credentials"}).encode(),
        headers={"User-Agent": UA,
                 "Authorization": "Basic " + base64.b64encode(
                     f"{cid}:{sec}".encode()).decode()})
    with urllib.request.urlopen(token_req, timeout=TIMEOUT) as r:
        tok = json.load(r)["access_token"]
    url = "https://oauth.reddit.com/search?" + urllib.parse.urlencode(
        {"q": a.query, "limit": a.limit})
    st, hd, d = jget(url, {"Authorization": f"Bearer {tok}"})
    if st != 200:
        print(f"Reddit OAuth search HTTP {st} — check app approval/scopes.")
        return 4 if st in (401, 403, 429) else 1
    print(f"# Reddit (OAuth app-only) q={a.query!r}")
    for c in d.get("data", {}).get("children", []):
        x = c.get("data", {})
        print(f"- r/{x.get('subreddit')} score={x.get('score')} "
              f"https://www.reddit.com{x.get('permalink')}\n  {x.get('title')}")
    return 0

def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    s = p.add_subparsers(dest="cmd", required=True)
    ph = s.add_parser("hn"); ph.add_argument("query")
    ph.add_argument("--comments", action="store_true")
    ph.add_argument("--by-date", action="store_true")
    ph.add_argument("--limit", type=int, default=10); ph.set_defaults(f=cmd_hn)
    pg = s.add_parser("gh"); pg.add_argument("kind", choices=["repositories", "issues", "code"])
    pg.add_argument("query"); pg.add_argument("--repo"); pg.add_argument("--limit", type=int, default=5)
    pg.set_defaults(f=cmd_gh)
    pd = s.add_parser("ddg"); pd.add_argument("query")
    pd.add_argument("--limit", type=int, default=10)
    pd.add_argument("--min-gap", type=int, default=180,
                    help="min seconds between DDG shots (default 180)")
    pd.set_defaults(f=cmd_ddg)
    pb = s.add_parser("bing"); pb.add_argument("query"); pb.add_argument("--limit", type=int, default=10)
    pb.set_defaults(f=cmd_bing)
    pr = s.add_parser("reddit"); pr.add_argument("query"); pr.add_argument("--limit", type=int, default=10)
    pr.set_defaults(f=cmd_reddit)
    a = p.parse_args()
    sys.exit(a.f(a))

if __name__ == "__main__":
    main()
