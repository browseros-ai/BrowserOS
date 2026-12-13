#!/usr/bin/env python3
"""fetch_docs.py — docs/GitHub "fast path" extractor (stdlib only, no rendering).

Bypasses rendered browsing for research reads that only need text:

  1. ``.md`` mirror       -- append ``.md`` to the source URL (Mintlify/Fumadocs style).
  2. ``llms.txt`` listing -- ``<docs-root>/llms.txt``, then ``/<origin>/llms.txt``,
                             then ``<source>/llms.txt``.
  3. GitHub raw           -- ``github.com/o/r/blob/<branch>/<path>`` maps to
                             ``raw.githubusercontent.com/o/r/<branch>/<path>``.
  4. GitHub API           -- ``github.com/o/r[/releases[/tag/<t>]|/issues/<n>|/pull/<n>]``
                             maps to ``api.github.com/repos/o/r/...`` and is rendered
                             as concise Markdown (exact star counts, release tags,
                             full issue/PR bodies — the fields neo kept losing).
  5. HTML fallback        -- plain fetch + tag stripping (no JS, no settle wait).

GitHub API calls send ``Authorization: Bearer $GITHUB_TOKEN`` when that env
var is set (never logged/written out). Without it, api.github.com allows
60 requests/hour per egress IP; on shared NAT IPs this exhausts quickly,
in which case the manifest records the rate-limit headers, the entry is
flagged ``degraded: true``, and only then does the HTML stripper run.

A ``.md``/``llms.txt`` attempt is only accepted when it returns HTTP 200 with a
non-HTML body, so SPA servers that serve ``index.html`` for every unknown path
do not masquerade as a markdown mirror.

Usage:
    python3 fetch_docs.py URL [URL ...] [--out DIR] [--timeout SECONDS]

Outputs one text/Markdown file per URL plus ``manifest.json`` in the out dir.
Exit code: 0 if every URL succeeded, 1 if any failed.
"""
from __future__ import annotations

import argparse
import base64
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from html.parser import HTMLParser
from pathlib import Path

DEFAULT_UA = "fetch_docs/0.1 (+stdlib; docs-fastpath research)"
GITHUB_HOSTS = {"github.com", "www.github.com"}


# --------------------------------------------------------------------------- #
# Low-level fetch
# --------------------------------------------------------------------------- #
class FetchResult:
    def __init__(self, ok, status, final_url, body, content_type, elapsed_ms, error="", ratelimit=None):
        self.ok, self.status, self.final_url = ok, status, final_url
        self.body, self.content_type = body, content_type
        self.elapsed_ms, self.error = elapsed_ms, error
        self.ratelimit = ratelimit or {}


def _ratelimit(headers) -> dict:
    out = {}
    for name in ("x-ratelimit-limit", "x-ratelimit-remaining", "x-ratelimit-reset"):
        v = headers.get(name) if headers else None
        if v:
            out[name[len("x-ratelimit-"):]] = v
    return out


def fetch(url: str, timeout: float, max_bytes: int, ua: str) -> FetchResult:
    start = time.monotonic()
    headers = {"User-Agent": ua, "Accept": "*/*", "Accept-Encoding": "identity"}
    # Optional authenticated GitHub API access: GITHUB_TOKEN env var, sent only
    # to api.github.com, never written to outputs/manifests. Unauthenticated
    # quota is 60 req/h per egress IP and is exhausted fast on shared/NAT IPs.
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN") or ""
    if token and (urllib.parse.urlparse(url).hostname or "") == "api.github.com":
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            body = resp.read(max_bytes + 1)
            ctype = resp.headers.get_content_type() or ""
            charset = resp.headers.get_param("charset") or "utf-8"
            truncated = len(body) > max_bytes
            if truncated:
                body = body[:max_bytes]
            text = body.decode(charset, errors="replace")
            return FetchResult(True, resp.status, resp.geturl(), text, ctype,
                               _ms(start), ("truncated-at-max-bytes" if truncated else ""),
                               _ratelimit(resp.headers))
    except urllib.error.HTTPError as e:
        snippet = ""
        try:
            snippet = e.read(300).decode("utf-8", errors="replace").strip()
        except Exception:
            pass
        return FetchResult(False, e.code, e.geturl() or url, "", "", _ms(start),
                           f"HTTP {e.code} {e.reason}" + (f": {snippet[:200]}" if snippet else ""),
                           _ratelimit(e.headers))
    except Exception as e:  # URLError, timeout, SSL, ...
        return FetchResult(False, 0, url, "", "", _ms(start), f"{type(e).__name__}: {e}")


def _ms(start: float) -> int:
    return int((time.monotonic() - start) * 1000)


def looks_like_html(body: str, content_type: str) -> bool:
    if "text/html" in (content_type or ""):
        return True
    head = body.lstrip()[:200].lower()
    return head.startswith("<!doctype html") or head.startswith("<html")


def accept_text(res: FetchResult) -> tuple[bool, str]:
    """Accept a .md/.txt/raw body: 200, non-empty, not an HTML shell."""
    if not res.ok:
        return False, res.error or f"HTTP {res.status}"
    if not res.body.strip():
        return False, "empty body"
    if looks_like_html(res.body, res.content_type):
        return False, "HTML body (SPA shell, not a text mirror)"
    return True, ""


# --------------------------------------------------------------------------- #
# HTML -> text fallback
# --------------------------------------------------------------------------- #
_BLOCK = {"p", "div", "section", "article", "header", "footer", "main", "li",
          "tr", "h1", "h2", "h3", "h4", "h5", "h6", "blockquote", "pre", "table", "ul", "ol"}


class _TextExtractor(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.parts: list[str] = []
        self.title_parts: list[str] = []
        self._skip = 0
        self._in_title = False

    def handle_starttag(self, tag, attrs):
        if tag in ("script", "style", "noscript", "svg"):
            self._skip += 1
        elif tag == "title":
            self._in_title = True
        elif tag == "br" or tag in _BLOCK:
            self.parts.append("\n")
        elif tag == "li":
            self.parts.append("\n- ")

    def handle_endtag(self, tag):
        if tag in ("script", "style", "noscript", "svg") and self._skip:
            self._skip -= 1
        elif tag == "title":
            self._in_title = False
        elif tag in _BLOCK:
            self.parts.append("\n")

    def handle_data(self, data):
        if self._skip:
            return
        if self._in_title:
            self.title_parts.append(data)
        else:
            self.parts.append(data)


def html_to_text(body: str) -> tuple[str, str]:
    p = _TextExtractor()
    try:
        p.feed(body)
    except Exception:
        pass
    title = " ".join("".join(p.title_parts).split()).strip()
    lines = [ln.strip() for ln in "".join(p.parts).splitlines()]
    out: list[str] = []
    for ln in lines:
        if ln or (out and out[-1]):
            out.append(ln)
    return title, "\n".join(out).strip()


# --------------------------------------------------------------------------- #
# GitHub API rendering (dict/list -> concise Markdown)
# --------------------------------------------------------------------------- #
def _kv(lines, label, value):
    if value not in (None, ""):
        lines.append(f"- **{label}:** {value}")


def render_github_api(data, api_url: str) -> str:
    """Render common GitHub API payloads as Markdown; fall back to pretty JSON."""
    head = f"<!-- source: {api_url} (rendered from GitHub API JSON) -->\n\n"

    if isinstance(data, list):
        if data and isinstance(data[0], dict) and "tag_name" in data[0]:
            lines = [head, "# Releases", ""]
            for r in data:
                lines += [f"## {r.get('tag_name')} — {r.get('name') or ''}".rstrip(" —"), ""]
                _kv(lines, "Published", r.get("published_at"))
                _kv(lines, "Prerelease", r.get("prerelease"))
                _kv(lines, "Draft", r.get("draft"))
                _kv(lines, "URL", r.get("html_url"))
                if r.get("body"):
                    lines += ["", r["body"].strip()[:20000], ""]
            return "\n".join(lines)
        if data and isinstance(data[0], dict) and "number" in data[0] and "title" in data[0]:
            lines = [head, "# Issues / pull requests", "",
                     "| # | Kind | State | Title | URL |", "|---|---|---|---|---|"]
            for i in data:
                kind = "PR" if "pull_request" in i else "issue"
                title = str(i.get("title", "")).replace("|", "\\|")
                lines.append(f"| {i.get('number')} | {kind} | {i.get('state')} | {title} | {i.get('html_url')} |")
            return "\n".join(lines) + "\n"
        if data and isinstance(data[0], dict) and "name" in data[0] and "path" in data[0]:
            lines = [head, "# Directory listing", "",
                     "| Name | Type | URL |", "|---|---|---|"]
            for e in data:
                lines.append(f"| {e.get('name')} | {e.get('type')} | {e.get('html_url')} |")
            return "\n".join(lines) + "\n"
        return head + "```json\n" + json.dumps(data, indent=2, ensure_ascii=False) + "\n```\n"

    if isinstance(data, dict):
        # License endpoint: decode base64 content when present.
        if isinstance(data.get("license"), dict) and data.get("content"):
            lines = [head, f"# License — {data['license'].get('spdx_id', '')}", ""]
            if data.get("encoding") == "base64":
                try:
                    lines.append(base64.b64decode(data["content"]).decode("utf-8", "replace"))
                except Exception:
                    lines.append(data["content"])
            else:
                lines.append(data["content"])
            return "\n".join(lines) + "\n"
        # Single release.
        if "tag_name" in data:
            lines = [head, f"# Release {data.get('tag_name')} — {data.get('name') or ''}".rstrip(" —"), ""]
            _kv(lines, "Published", data.get("published_at"))
            _kv(lines, "Prerelease", data.get("prerelease"))
            _kv(lines, "Draft", data.get("draft"))
            _kv(lines, "URL", data.get("html_url"))
            if data.get("body"):
                lines += ["", data["body"].strip()[:20000]]
            return "\n".join(lines) + "\n"
        # Issue / pull request.
        if "number" in data and "title" in data:
            kind = "Pull request" if "pull_request" in data or "/pulls/" in api_url else "Issue"
            lines = [head, f"# {kind} #{data.get('number')}: {data.get('title')}", ""]
            _kv(lines, "State", data.get("state"))
            _kv(lines, "Author", (data.get("user") or {}).get("login"))
            _kv(lines, "Created", data.get("created_at"))
            _kv(lines, "Updated", data.get("updated_at"))
            _kv(lines, "Comments", data.get("comments"))
            _kv(lines, "URL", data.get("html_url"))
            labels = [l.get("name") for l in data.get("labels", []) if isinstance(l, dict)]
            _kv(lines, "Labels", ", ".join(labels) if labels else None)
            if "pull_request" in data or "/pulls/" in api_url:
                _kv(lines, "Additions", data.get("additions"))
                _kv(lines, "Deletions", data.get("deletions"))
                _kv(lines, "Changed files", data.get("changed_files"))
            if data.get("body"):
                lines += ["", "## Body", "", data["body"].strip()]
            return "\n".join(lines) + "\n"
        # Repository.
        if "full_name" in data and "stargazers_count" in data:
            lic = data.get("license") or {}
            lines = [head, f"# {data.get('full_name')}", ""]
            if data.get("description"):
                lines += [data["description"], ""]
            _kv(lines, "Stars (exact)", data.get("stargazers_count"))
            _kv(lines, "Forks", data.get("forks_count"))
            _kv(lines, "Open issues", data.get("open_issues_count"))
            _kv(lines, "Default branch", data.get("default_branch"))
            _kv(lines, "Language", data.get("language"))
            _kv(lines, "License", lic.get("spdx_id") or lic.get("name"))
            _kv(lines, "Created", data.get("created_at"))
            _kv(lines, "Pushed", data.get("pushed_at"))
            _kv(lines, "Updated", data.get("updated_at"))
            _kv(lines, "URL", data.get("html_url"))
            if data.get("topics"):
                _kv(lines, "Topics", ", ".join(data["topics"]))
            return "\n".join(lines) + "\n"
        # Commit.
        if "commit" in data and isinstance(data["commit"], dict):
            lines = [head, f"# Commit {(data.get('sha') or '')[:12]}", ""]
            _kv(lines, "Message", (data["commit"].get("message") or "").splitlines()[:1] and data["commit"]["message"].splitlines()[0])
            _kv(lines, "URL", data.get("html_url"))
            return "\n".join(lines) + "\n"

    return head + "```json\n" + json.dumps(data, indent=2, ensure_ascii=False) + "\n```\n"


# --------------------------------------------------------------------------- #
# Candidate construction
# --------------------------------------------------------------------------- #
def github_candidates(parsed) -> list[tuple[str, str, str]]:
    """Return [(method, url, kind)] for github.com URLs. kind: 'raw'|'api'."""
    parts = [p for p in parsed.path.split("/") if p]
    if len(parts) < 2:
        return []
    owner, repo = parts[0], parts[1]
    rest = parts[2:]
    api = f"https://api.github.com/repos/{owner}/{repo}"
    if rest[:1] == ["blob"] and len(rest) >= 3:
        raw = f"https://raw.githubusercontent.com/{owner}/{repo}/{rest[1]}/" + "/".join(rest[2:])
        return [("github-raw", raw, "text")]
    if rest[:1] == ["tree"] and len(rest) >= 2:
        path = "/".join(rest[2:])
        url = f"{api}/contents/{path}?ref={urllib.parse.quote(rest[1])}" if path else f"{api}/contents?ref={urllib.parse.quote(rest[1])}"
        return [("github-api", url, "api")]
    if rest == ["releases"]:
        return [("github-api", f"{api}/releases?per_page=10", "api")]
    if rest[:1] == ["releases"] and len(rest) >= 3 and rest[1] == "tag":
        return [("github-api", f"{api}/releases/tags/{urllib.parse.quote(rest[2], safe='')}", "api")]
    if rest == ["issues"]:
        return [("github-api", f"{api}/issues?per_page=30", "api")]
    if rest[:1] == ["issues"] and len(rest) >= 2 and rest[1].isdigit():
        return [("github-api", f"{api}/issues/{rest[1]}", "api")]
    if rest[:1] == ["pull"] and len(rest) >= 2 and rest[1].isdigit():
        return [("github-api", f"{api}/pulls/{rest[1]}", "api")]
    if rest[:1] == ["commit"] and len(rest) >= 2:
        return [("github-api", f"{api}/commits/{rest[1]}", "api")]
    if rest[:1] == ["license"]:
        return [("github-api", f"{api}/license", "api")]
    if not rest:
        return [("github-api", api, "api")]
    return []


def llms_candidates(parsed) -> list[str]:
    origin = f"{parsed.scheme}://{parsed.netloc}"
    segs = [p for p in parsed.path.split("/") if p]
    cands: list[str] = []
    if "docs" in segs:
        i = segs.index("docs")
        cands.append(origin + "/" + "/".join(segs[: i + 1]) + "/llms.txt")
    cands.append(origin + "/llms.txt")
    stripped = (parsed.path.rstrip("/") or "/")
    cands.append(origin + stripped.rstrip("/") + "/llms.txt")
    seen, out = set(), []
    for c in cands:
        if c not in seen:
            seen.add(c)
            out.append(c)
    return out


def build_attempts(source: str) -> list[tuple[str, str, str]]:
    """Ordered [(method, url, kind)] to try for one source URL."""
    parsed = urllib.parse.urlparse(source)
    host = (parsed.hostname or "").lower()
    attempts: list[tuple[str, str, str]] = []

    if host == "api.github.com":
        attempts.append(("github-api", source, "api"))
        return attempts
    if host == "raw.githubusercontent.com":
        attempts.append(("direct", source, "text"))
        return attempts
    if host in GITHUB_HOSTS:
        attempts.extend(github_candidates(parsed))
        attempts.append(("html-text", source, "html"))
        return attempts

    path = parsed.path.lower()
    if path.endswith((".md", ".mdx", ".txt", ".json")):
        attempts.append(("direct", source, "text"))
        attempts.append(("html-text", source, "html"))
        return attempts

    # 1) .md mirror (append .md to the path without a trailing slash;
    #    a bare root path uses /index.md instead of corrupting the host)
    md_path = parsed.path.rstrip("/") + ".md" if parsed.path.rstrip("/") else "/index.md"
    md_url = urllib.parse.urlunparse(parsed._replace(path=md_path, query="", fragment=""))
    attempts.append(("md-mirror", md_url, "text"))
    # 2) llms.txt listing
    for cand in llms_candidates(parsed):
        attempts.append(("llms-txt", cand, "text"))
    # 3) HTML -> text fallback
    attempts.append(("html-text", source, "html"))
    return attempts


# --------------------------------------------------------------------------- #
# Per-URL resolution
# --------------------------------------------------------------------------- #
def resolve(source: str, timeout: float, max_bytes: int, ua: str) -> dict:
    started = time.monotonic()
    attempts_log: list[dict] = []
    entry = {
        "source_url": source, "final_url": None, "bytes": 0, "fetched_bytes": 0,
        "method": None, "ok": False, "content_type": None,
        "elapsed_ms": 0, "attempts": [], "error": None, "output": None,
    }
    for method, url, kind in build_attempts(source):
        res = fetch(url, timeout, max_bytes, ua)
        log = {"method": method, "url": url, "status": res.status,
               "elapsed_ms": res.elapsed_ms, "ok": False, "note": res.error or ""}
        if res.ratelimit:
            log["ratelimit"] = res.ratelimit
        output_text: str | None = None

        if kind == "text":
            ok, why = accept_text(res)
            log["note"] = why
            if ok:
                output_text = res.body
        elif kind == "api":
            if res.ok:
                try:
                    data = json.loads(res.body)
                    output_text = render_github_api(data, res.final_url or url)
                except Exception as e:
                    log["note"] = f"JSON parse failed: {e}"
            else:
                log["note"] = res.error
        elif kind == "html":
            if res.ok and res.body.strip():
                title, text = html_to_text(res.body)
                if text:
                    header = f"# {title}\n\n" if title else ""
                    output_text = (header
                                   + f"Source: {source}\nFinal: {res.final_url}\n\n---\n\n" + text + "\n")
                else:
                    log["note"] = "no text extracted from HTML"
            else:
                log["note"] = res.error or "empty body"

        if output_text is not None:
            log["ok"] = True
            log["note"] = res.error if res.error else "accepted"
            attempts_log.append(log)
            entry.update({
                "ok": True, "method": method, "final_url": res.final_url or url,
                "content_type": res.content_type,
                "fetched_bytes": len(res.body.encode("utf-8")),
                "output_text": output_text,
            })
            break
        attempts_log.append(log)

    entry["attempts"] = attempts_log
    # Degraded = a GitHub URL fell through to the HTML stripper after its
    # raw/API attempt failed (e.g. unauthenticated API quota exhausted).
    # HTML text loses exact integers (stars shown as "15.6k") and buries
    # bodies in navigation chrome, so callers should retry, not trust it.
    src_host = (urllib.parse.urlparse(source).hostname or "").lower()
    entry["degraded"] = bool(
        entry["ok"] and entry["method"] == "html-text" and src_host in GITHUB_HOSTS
        and any(a["method"] in ("github-raw", "github-api") and not a["ok"] for a in attempts_log))
    entry["elapsed_ms"] = _ms(started)
    if not entry["ok"]:
        entry["error"] = "; ".join(
            f"{a['method']} {a['url']}: {a['note'] or 'failed'}" for a in attempts_log)
    return entry


def slugify(url: str, idx: int) -> str:
    p = urllib.parse.urlparse(url)
    raw = (p.netloc + p.path).strip("/")
    slug = re.sub(r"[^A-Za-z0-9]+", "-", raw).strip("-").lower()[:90].strip("-")
    return f"{idx:02d}-{slug or 'index'}"


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("urls", nargs="+", help="source URL(s)")
    ap.add_argument("--out", default="out", help="output directory (default: ./out)")
    ap.add_argument("--timeout", type=float, default=20.0, help="per-request timeout seconds")
    ap.add_argument("--max-bytes", type=int, default=10 * 1024 * 1024,
                    help="per-request byte cap over the wire (default 10 MiB)")
    ap.add_argument("--user-agent", default=DEFAULT_UA)
    ap.add_argument("--manifest", default=None, help="manifest path (default: <out>/manifest.json)")
    args = ap.parse_args(argv)

    outdir = Path(args.out)
    outdir.mkdir(parents=True, exist_ok=True)
    manifest_path = Path(args.manifest) if args.manifest else outdir / "manifest.json"

    manifest = []
    all_ok = True
    for i, source in enumerate(args.urls, 1):
        entry = resolve(source, args.timeout, args.max_bytes, args.user_agent)
        if entry["ok"]:
            text = entry.pop("output_text")
            parsed = urllib.parse.urlparse(entry["final_url"] or source)
            if parsed.path.lower().endswith(".txt"):
                ext = ".txt"
            elif parsed.path.lower().endswith(".json") and entry["method"] == "github-api":
                ext = ".md"  # rendered Markdown, not raw JSON
            else:
                ext = ".md"
            fname = slugify(source, i) + ext
            fpath = outdir / fname
            fpath.write_text(text, encoding="utf-8")
            entry["bytes"] = fpath.stat().st_size
            entry["output"] = str(fpath)
            print(f"OK   {entry['method']:12s} {entry['bytes']:>9,} B  {entry['elapsed_ms']:>6,} ms  {source} -> {entry['final_url']}")
        else:
            entry.pop("output_text", None)
            all_ok = False
            print(f"FAIL {'-':12s} {'0':>9} B  {entry['elapsed_ms']:>6,} ms  {source}  ({entry['error'][:160]})")
        manifest.append(entry)

    manifest_path.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"\nmanifest: {manifest_path}  ({len(manifest)} URL(s), {sum(1 for m in manifest if m['ok'])} ok)")
    return 0 if all_ok else 1


if __name__ == "__main__":
    sys.exit(main())
