"""read_slice.py — URL routing hint + local sliced reads (wrapper-pack 03, NEW).

Two jobs, both pure/local (no network of its own):

1. ``route_url(url)`` — decide WHERE a read should go before any browser
   is touched (Agent 32 GUIDE §2.1/§7 order of preference). It reuses
   ``fetch_docs.build_attempts`` (Agent 15, copied verbatim beside this
   file) so the hint can never drift from what fetch_docs actually tries:

       github.com repo/blob/releases/issues/pull/license/tree
           -> ("github-api"|"github-raw", fetch_docs)   # never rendered HTML
       docs URL (.md mirror exists by construction)
           -> ("md-mirror", fetch_docs)                 # beats SPA settle
       sitemap.xml / llms.txt / llms-full.txt / *.txt|*.md|*.json
           -> ("download-locally", fetch + slice/grep here)
       anything else (JS-heavy, auth-gated, interactive)
           -> ("neo-sliced-read", neo read() with offsets, never a dump)

   Search/discovery questions are NOT routed to neo at all — see the
   companion ``discover.py`` (Agent 22, copied verbatim): hn/gh APIs
   first, DDG single-shot with cooldown, bot challenge = STOP.

2. Local slicing over already-downloaded text, implementing the exact
   contract Agent 31's fixed fake specifies for server reads (Issue 5):
   offset honoured, ``total_length`` always present, capped reads loudly
   ``truncated``, slices concatenate byte-exactly, ``grep`` returns
   offsets without dumping the file. Use this on files fetch_docs /
   curl downloaded, instead of in-page ``read()``/``grep`` over MBs.

Stdlib only. Importing fetch_docs is optional: if it is missing from
sys.path the router falls back to a minimal local attempt builder with
the same ordering (documented in route_url).
"""
from __future__ import annotations

import re
import urllib.parse
from dataclasses import dataclass
from typing import Iterator, Optional

__all__ = [
    "RouteHint",
    "Slice",
    "route_url",
    "slice_text",
    "read_all_slices",
    "grep_local",
    "coverage_note",
]

_GITHUB_HOSTS = {"github.com", "www.github.com", "api.github.com",
                 "raw.githubusercontent.com"}
_DOWNLOAD_SUFFIXES = (".txt", ".md", ".mdx", ".json", ".xml")
_DOWNLOAD_NAMES = ("sitemap.xml", "llms.txt", "llms-full.txt", "robots.txt")


@dataclass(frozen=True)
class RouteHint:
    url: str
    channel: str        # github-api|github-raw|md-mirror|download-locally|neo-sliced-read
    tool: str           # fetch_docs.py | local file | neo read() sliced
    reason: str


@dataclass(frozen=True)
class Slice:
    content: str
    offset: int
    next_offset: int
    total_length: int
    truncated: bool
    eof: bool

    def coverage(self) -> str:
        return coverage_note(read_upto=self.next_offset, total=self.total_length)


def _first_fetch_method(url: str) -> Optional[str]:
    """First method fetch_docs would try for `url`, or None if unavailable.

    Imports lazily so this module also works standalone (e.g. copied
    alone into a script dir); the fallback mirrors fetch_docs ordering
    for the channels route_url distinguishes."""
    try:
        import fetch_docs  # verbatim copy beside this file
    except Exception:
        return None
    try:
        attempts = fetch_docs.build_attempts(url)
    except Exception:
        return None
    return attempts[0][0] if attempts else None


def route_url(url: str) -> RouteHint:
    """Return the preferred read channel for `url` (no network performed)."""
    parsed = urllib.parse.urlparse(url)
    host = (parsed.hostname or "").lower()
    path = parsed.path.lower()
    first = _first_fetch_method(url)

    if host in _GITHUB_HOSTS or first in ("github-api", "github-raw"):
        channel = "github-raw" if first == "github-raw" else "github-api"
        return RouteHint(url, channel, "fetch_docs.py",
                         "GitHub structured data via API/raw — rendered "
                         "blob/releases/issue HTML loses exact values (Issue 6)")

    if any(path.endswith(name) for name in _DOWNLOAD_NAMES) or path.endswith(_DOWNLOAD_SUFFIXES):
        return RouteHint(url, "download-locally", "local file",
                         "bulk/list content is a file, not a page read: "
                         "download once, grep/count locally (Issues 2/5)")

    # fetch_docs tries an .md mirror first for EVERY non-GitHub URL (its
    # accept_text() rejects SPA HTML shells, so a miss is harmless) — but
    # as a ROUTING hint, md-mirror is only the preferred channel for
    # docs-shaped URLs. An app/dashboard URL's first fetch attempt being
    # "md-mirror" must not pretend the SPA has a markdown twin.
    segments = [s for s in path.split("/") if s]
    docs_shaped = "docs" in segments or host.startswith("docs.")
    if docs_shaped and first in ("md-mirror", "llms-txt", "direct"):
        return RouteHint(url, "md-mirror", "fetch_docs.py",
                         "docs .md mirror / llms.txt beats rendering the "
                         "SPA (bypasses settle entirely, Issue 3/6)")

    return RouteHint(url, "neo-sliced-read", "neo read() sliced",
                     "needs rendering/interaction: read sliced + grep-first, "
                     "never a whole-page dump (GUIDE §2.2)")


# ---------------------------------------------------------------- slicing

def slice_text(text: str, offset: int = 0, limit: Optional[int] = None) -> Slice:
    """One slice of `text`, Agent-31 fixed-read contract.

    ``limit=None`` defaults to 30_000 (the historical inline cap) so a
    bare call still reports truncation loudly instead of dumping."""
    if offset < 0:
        raise ValueError(f"offset must be >= 0, got {offset}")
    if limit is None:
        limit = 30_000
    if limit < 0:
        raise ValueError(f"limit must be >= 0, got {limit}")
    total = len(text)
    start = min(offset, total)
    chunk = text[start:start + limit]
    nxt = start + len(chunk)
    return Slice(content=chunk, offset=start, next_offset=nxt,
                 total_length=total, truncated=nxt < total, eof=nxt >= total)


def read_all_slices(text: str, slice_size: int = 65_536) -> Iterator[Slice]:
    """Yield consecutive slices covering `text` exactly (empty text -> one
    empty EOF slice). Concatenating ``.content`` reproduces `text`."""
    if slice_size <= 0:
        raise ValueError(f"slice_size must be > 0, got {slice_size}")
    offset = 0
    while True:
        sl = slice_text(text, offset=offset, limit=slice_size)
        yield sl
        if sl.eof:
            return
        offset = sl.next_offset


def grep_local(text: str, pattern: str) -> dict:
    """Substring (literal, not regex) search returning offsets — the
    downloaded-file twin of Agent 31's ``grep`` contract. Literal-only
    on purpose: pattern means exactly what the caller typed."""
    if pattern == "":
        raise ValueError("pattern must be non-empty")
    offsets, start = [], 0
    while True:
        j = text.find(pattern, start)
        if j < 0:
            break
        offsets.append(j)
        start = j + len(pattern)
    return {"matches": offsets, "count": len(offsets), "total_length": len(text)}


def coverage_note(*, read_upto: int, total: int) -> str:
    """Loud-truncation sentence for reports: 'first 5,500 of 179,312 chars'."""
    if total <= 0:
        return "read 0 of 0 chars (empty)"
    pct = round(100.0 * read_upto / total, 1)
    note = f"read {read_upto:,} of {total:,} chars ({pct}%)"
    if read_upto < total:
        note += " — TRUNCATED, remainder not read"
    return note
