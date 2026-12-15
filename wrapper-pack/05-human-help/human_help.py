"""Issue 8 prototype: durable, pollable human-help requests for BrowserOS neo.

Reference implementation (stdlib-only Python) of the API specified in
``API-SPEC.md``. It models exactly the behaviour the Rust server
(``crates/neo-sdk/neo-takeover`` + the ``request_human_help`` /
``await_human_help`` MCP tools in ``apps/claw-server``, as observed in the
0.0.104 binary) needs:

* ``request_human_help`` returns *immediately* with a durable ``requestId``
  (``waitMs=0`` default; a brief wait is opt-in for old callers).
* ``poll_human_help`` / ``list_human_help`` are non-blocking, so one agent
  loop is never head-of-line blocked by a wait (see report.md §Constraints).
* Every view carries explicit ``status`` + ``elapsedMs`` + ``remainingMs``.
  An unanswered request past its deadline becomes terminal ``expired``
  (with ``legacyStatus == "timed_out"`` for backward compatibility and the
  ``pageId``/``url`` a parent needs to re-issue or surface the block).
* Requests live in a server-side store keyed by ``requestId`` — *not* by MCP
  session — so a new session can adopt an in-flight request by id or via
  ``list_human_help``. An optional JSON file store makes them survive a
  server restart.

Backward compatibility: ``waiting`` / ``resolved`` / ``cancelled`` /
``timed_out`` keep their meanings. ``timed_out`` is no longer the primary
status (``expired`` is, per the Issue 8 spec) but is always emitted as
``legacyStatus`` on expired views, and ``list_human_help(status="timed_out")``
still works. The legacy human-readable messages are preserved verbatim
where they existed ("Still waiting for a human (Ns so far)…", "No open
human-help request is waiting…").

This module never talks to a real browser. Page lookup is behind the
``PageTransport`` protocol; production wires it to the tab registry,
tests wire it to a fake. ``resolve_request`` models the cockpit hand-back.
"""

from __future__ import annotations

import json
import os
import threading
import time
import uuid
from dataclasses import dataclass
from typing import Optional, Protocol

# --------------------------------------------------------------------------
# Constants / vocabulary
# --------------------------------------------------------------------------

KINDS = ("login", "captcha", "approval", "other")

# Stored (internal) statuses. "pending" is stored; the API view is "waiting".
PENDING = "pending"
RESOLVED = "resolved"
CANCELLED = "cancelled"
EXPIRED = "expired"
SUPERSEDED = "superseded"

VIEW_STATUS = {PENDING: "waiting"}  # everything else passes through

DEFAULT_TTL_MS = 240_000          # request deadline if caller does not say
MIN_TTL_MS = 1_000
MAX_TTL_MS = 900_000              # 15 min hard cap on a human-help request
DEFAULT_WAIT_MS = 30_000          # per await_human_help chunk
MAX_WAIT_MS = 120_000             # hard cap per await chunk (bounded wait)
_WAIT_SLICE_S = 0.01              # real seconds per condition wake-up slice

LEGACY_NO_OPEN_MESSAGE = (
    "No open human-help request is waiting (it was never opened or has "
    "already ended). A human did not hand control back here, so do not "
    "assume the block is cleared: decide whether to ask again with "
    "request_human_help or stop."
)


# --------------------------------------------------------------------------
# Errors (typed, JSON-serialisable via .to_dict())
# --------------------------------------------------------------------------

class HumanHelpError(Exception):
    def __init__(self, code: str, message: str, *, retryable: bool = False,
                 page_id: Optional[int] = None, request_id: Optional[str] = None):
        super().__init__(message)
        self.code = code
        self.message = message
        self.retryable = retryable
        self.page_id = page_id
        self.request_id = request_id

    def to_dict(self) -> dict:
        d = {"code": self.code, "message": self.message, "retryable": self.retryable}
        if self.page_id is not None:
            d["pageId"] = self.page_id
        if self.request_id is not None:
            d["requestId"] = self.request_id
        return d


class NoOpenRequestError(HumanHelpError):
    """Legacy await_human_help-with-nothing-open case (message preserved)."""

    def __init__(self):
        super().__init__("no_open_request", LEGACY_NO_OPEN_MESSAGE, retryable=False)


# --------------------------------------------------------------------------
# Clock / id / transport injection points
# --------------------------------------------------------------------------

class SystemClock:
    def now_ms(self) -> int:
        return int(time.time() * 1000)


class FakeClock:
    """Manual clock for tests: time only moves when the test says so."""

    def __init__(self, start_ms: int = 1_700_000_000_000):
        self._now = start_ms
        self._lock = threading.Lock()

    def now_ms(self) -> int:
        with self._lock:
            return self._now

    def advance_ms(self, delta_ms: int) -> int:
        with self._lock:
            self._now += delta_ms
            return self._now


class SequentialIds:
    """Deterministic ids for tests: hh_0000…001, hh_0000…002, …"""

    def __init__(self):
        self._n = 0
        self._lock = threading.Lock()

    def new_id(self) -> str:
        with self._lock:
            self._n += 1
            return f"hh_{self._n:032x}"


class UuidIds:
    def new_id(self) -> str:
        return f"hh_{uuid.uuid4().hex}"


@dataclass(frozen=True)
class PageInfo:
    page_id: int
    url: Optional[str] = None
    title: Optional[str] = None


class PageTransport(Protocol):
    def resolve_page(self, page_id: int) -> PageInfo:
        """Return url/title for a page id, or raise HumanHelpError."""
        ...


class FakeTransport:
    """Test transport: a fixed page table. Records nothing, waits for nobody."""

    def __init__(self, pages: dict[int, PageInfo]):
        self._pages = dict(pages)

    def resolve_page(self, page_id: int) -> PageInfo:
        try:
            return self._pages[page_id]
        except KeyError:
            raise HumanHelpError(
                "page_not_found",
                f"request_human_help: page {page_id} is not one of your open pages.",
                retryable=True, page_id=page_id,
            ) from None


# --------------------------------------------------------------------------
# Stores
# --------------------------------------------------------------------------

class MemoryStore:
    """Process-local store. Shared between service instances in one process,
    which models the real server: one store in the server process, many
    MCP sessions talking to it (adoption needs no session affinity)."""

    def __init__(self):
        self._records: list[dict] = []

    def load(self) -> list[dict]:
        return [dict(r) for r in self._records]

    def save(self, records: list[dict]) -> None:
        self._records = [dict(r) for r in records]


class JsonFileStore:
    """Durable store: whole request table as JSON, atomically replaced.
    Fine at human-help volumes (a handful of live records)."""

    def __init__(self, path: str):
        self._path = path

    def load(self) -> list[dict]:
        if not os.path.exists(self._path):
            return []
        with open(self._path, "r", encoding="utf-8") as fh:
            return json.load(fh)

    def save(self, records: list[dict]) -> None:
        tmp = self._path + ".tmp"
        with open(tmp, "w", encoding="utf-8") as fh:
            json.dump(records, fh, indent=2, sort_keys=True)
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp, self._path)


# --------------------------------------------------------------------------
# Service
# --------------------------------------------------------------------------

class HumanHelpService:
    def __init__(self, *, store, clock, transport, id_factory=None,
                 default_ttl_ms: int = DEFAULT_TTL_MS):
        self._store = store
        self._clock = clock
        self._transport = transport
        self._ids = id_factory or UuidIds()
        self._default_ttl_ms = default_ttl_ms
        self._lock = threading.RLock()
        self._cond = threading.Condition(self._lock)
        self._records: dict[str, dict] = {r["requestId"]: r for r in store.load()}
        with self._lock:
            for rec in self._records.values():   # expire anything stale on boot
                self._touch_locked(rec)
            self._save_locked()

    # -- internal helpers (lock held) --------------------------------------

    def _save_locked(self) -> None:
        self._store.save(list(self._records.values()))

    def _refresh_locked(self) -> None:
        """Re-read the store. Every mutation saves immediately, so the store
        is authoritative; this keeps two service instances over one shared
        store (two server processes / a restarted server) coherent, instead
        of each caching a diverging copy."""
        self._records = {r["requestId"]: r for r in self._store.load()}

    def _touch_locked(self, rec: dict) -> bool:
        """Lazy expiry: pending past deadline -> expired. Returns True if changed."""
        if rec["status"] == PENDING and self._clock.now_ms() >= rec["deadlineAtMs"]:
            rec["status"] = EXPIRED
            rec["updatedAtMs"] = self._clock.now_ms()
            rec["endedAtMs"] = rec["updatedAtMs"]
            return True
        return False

    def _touch_all_locked(self) -> bool:
        changed = False
        for rec in self._records.values():
            changed = self._touch_locked(rec) or changed
        if changed:
            self._save_locked()
            self._cond.notify_all()
        return changed

    def _view(self, rec: dict) -> dict:
        now = self._clock.now_ms()
        stored = rec["status"]
        status = VIEW_STATUS.get(stored, stored)
        elapsed = max(0, now - rec["createdAtMs"])
        view = {
            "requestId": rec["requestId"],
            "status": status,
            "pageId": rec["pageId"],
            "url": rec.get("url"),
            "title": rec.get("title"),
            "kind": rec["kind"],
            "reason": rec["reason"],
            "details": rec.get("details"),
            "resumeHint": rec.get("resumeHint"),
            "createdAtMs": rec["createdAtMs"],
            "updatedAtMs": rec["updatedAtMs"],
            "deadlineAtMs": rec["deadlineAtMs"],
            "elapsedMs": elapsed,
            "remainingMs": None if stored != PENDING else max(0, rec["deadlineAtMs"] - now),
            "originSessionId": rec.get("originSessionId"),
        }
        if rec.get("endedAtMs") is not None:
            view["endedAtMs"] = rec["endedAtMs"]
        if rec.get("resolutionNote") is not None:
            view["resolutionNote"] = rec["resolutionNote"]
        if stored == PENDING:
            secs = elapsed // 1000
            view["message"] = (
                f"Still waiting for a human ({secs}s so far). "
                "Call await_human_help to keep waiting; do nothing else on the page."
            )
            view["pollAfterMs"] = 5_000
        elif stored == EXPIRED:
            # Primary new status + legacy alias so old clients keep working.
            view["legacyStatus"] = "timed_out"
            view["error"] = {
                "code": "human_help_expired",
                "message": (
                    f"No human responded in time for page {rec['pageId']} "
                    f"({rec.get('url') or 'unknown url'}). Decide whether to "
                    "ask again with request_human_help or stop."
                ),
                "retryable": True,
                "pageId": rec["pageId"],
                "requestId": rec["requestId"],
                "url": rec.get("url"),
            }
            view["message"] = view["error"]["message"]
        elif stored == RESOLVED:
            view["message"] = "A human finished and handed control back. Continue the task."
        elif stored == CANCELLED:
            view["message"] = "The human-help wait was stopped. Do not continue this task."
        elif stored == SUPERSEDED:
            view["message"] = "This request was superseded by a newer request for the same page."
        return view

    def _get_locked(self, request_id: str) -> dict:
        rec = self._records.get(request_id)
        if rec is None:
            raise HumanHelpError(
                "request_not_found",
                f"No human-help request with id {request_id} (it was never opened, "
                "or has been pruned). Use list_human_help to see current requests.",
                retryable=False, request_id=request_id)
        return rec

    # -- operations ---------------------------------------------------------

    def create_request(self, *, page_id: int, reason: str, details: Optional[str] = None,
                       resume_hint: Optional[str] = None, kind: str = "other",
                       ttl_ms: Optional[int] = None, wait_ms: int = 0,
                       origin_session_id: Optional[str] = None,
                       supersede: bool = False) -> dict:
        """Create (or de-duplicate) a request. Returns immediately unless
        wait_ms > 0, in which case it behaves like one await chunk."""
        if not isinstance(page_id, int) or isinstance(page_id, bool) or page_id < 1:
            raise HumanHelpError(
                "invalid_input",
                'request_human_help: "page" is required (the id of the page that '
                "needs a person, the same number you pass to snapshot and act).")
        if not reason or not str(reason).strip():
            raise HumanHelpError(
                "invalid_input",
                'request_human_help: "reason" is required (a short line saying '
                "what you need a human to do).", page_id=page_id)
        if kind not in KINDS:
            raise HumanHelpError(
                "invalid_input",
                f'request_human_help: "kind" must be one of {", ".join(KINDS)}.',
                page_id=page_id)
        ttl = self._default_ttl_ms if ttl_ms is None else int(ttl_ms)
        ttl = max(MIN_TTL_MS, min(MAX_TTL_MS, ttl))

        page = self._transport.resolve_page(page_id)  # may raise page_not_found
        now = self._clock.now_ms()
        with self._cond:
            self._refresh_locked()
            self._touch_all_locked()
            existing = next(
                (r for r in self._records.values()
                 if r["pageId"] == page_id and r["status"] == PENDING), None)
            if existing is not None and not supersede:
                view = self._view(existing)
                view["deduplicated"] = True
                return view
            if existing is not None and supersede:
                existing["status"] = SUPERSEDED
                existing["updatedAtMs"] = now
                existing["endedAtMs"] = now
            rec = {
                "requestId": self._ids.new_id(),
                "status": PENDING,
                "pageId": page_id,
                "url": page.url,
                "title": page.title,
                "kind": kind,
                "reason": reason,
                "details": details,
                "resumeHint": resume_hint,
                "createdAtMs": now,
                "updatedAtMs": now,
                "deadlineAtMs": now + ttl,
                "endedAtMs": None,
                "resolutionNote": None,
                "originSessionId": origin_session_id,
            }
            self._records[rec["requestId"]] = rec
            self._save_locked()
            self._cond.notify_all()
            request_id = rec["requestId"]

        if wait_ms and int(wait_ms) > 0:
            return self.await_request(request_id=request_id, wait_ms=int(wait_ms))
        with self._lock:
            return self._view(self._records[request_id])

    def await_request(self, *, request_id: Optional[str] = None,
                      wait_ms: int = DEFAULT_WAIT_MS,
                      origin_session_id: Optional[str] = None) -> dict:
        """Bounded blocking wait. Suspends up to wait_ms (clock time), then
        returns the current view — terminal (resolved/cancelled/expired/
        superseded) or still ``waiting`` with elapsed/requestId intact.
        Never ends silently: every return is a typed view."""
        wait_ms = max(0, min(MAX_WAIT_MS, int(wait_ms)))
        with self._cond:
            self._refresh_locked()
            if request_id is None:
                # Legacy session-keyed fallback: adopt the session's sole
                # pending request, else the preserved legacy error.
                self._touch_all_locked()
                mine = [r for r in self._records.values()
                        if r["status"] == PENDING
                        and (origin_session_id is None
                             or r.get("originSessionId") == origin_session_id)]
                if not mine:
                    raise NoOpenRequestError()
                if len(mine) > 1:
                    raise HumanHelpError(
                        "ambiguous_request",
                        "await_human_help: more than one open request; pass "
                        "requestId (see list_human_help).",
                        retryable=True)
                request_id = mine[0]["requestId"]

            rec = self._get_locked(request_id)
            wait_deadline = self._clock.now_ms() + wait_ms
            while True:
                self._refresh_locked()
                rec = self._get_locked(request_id)
                changed = self._touch_locked(rec)
                if changed:
                    self._save_locked()
                    self._cond.notify_all()
                if rec["status"] != PENDING:
                    return self._view(rec)
                remaining_clock_ms = wait_deadline - self._clock.now_ms()
                if remaining_clock_ms <= 0:
                    return self._view(rec)   # still waiting; resumable by id
                # Sleep in short slices: resolves notify instantly, and a
                # FakeClock jump is noticed within one slice (~10ms real).
                self._cond.wait(timeout=_WAIT_SLICE_S)

    # Non-blocking variant (Issue 8 §3): instant snapshot by requestId.
    def poll_request(self, request_id: str) -> dict:
        with self._lock:
            self._refresh_locked()
            rec = self._get_locked(request_id)
            if self._touch_locked(rec):
                self._save_locked()
            return self._view(rec)

    get_request = poll_request

    def list_requests(self, *, status: Optional[str] = None,
                      page_id: Optional[int] = None,
                      origin_session_id: Optional[str] = None,
                      limit: int = 50) -> dict:
        """All requests (newest first), optionally filtered. Any session may
        list — this is how a new session adopts an in-flight request."""
        aliases = {"pending": "waiting", "timed_out": EXPIRED}
        wanted = aliases.get(status, status) if status else None
        with self._lock:
            self._refresh_locked()
            self._touch_all_locked()
            views = []
            counts = {"waiting": 0, "resolved": 0, "cancelled": 0,
                      "expired": 0, "superseded": 0}
            for rec in sorted(self._records.values(),
                              key=lambda r: r["createdAtMs"], reverse=True):
                view = self._view(rec)
                counts[view["status"]] = counts.get(view["status"], 0) + 1
                if wanted is not None and view["status"] != wanted:
                    continue
                if page_id is not None and view["pageId"] != page_id:
                    continue
                if origin_session_id is not None and view["originSessionId"] != origin_session_id:
                    continue
                views.append(view)
            return {"requests": views[: max(0, int(limit))], "counts": counts}

    # -- cockpit / lifecycle ------------------------------------------------

    def resolve_request(self, request_id: str, note: Optional[str] = None) -> dict:
        """Model of cockpit hand-back. Deadline wins ties: touching first
        means a resolve arriving at/after expiry leaves the request expired."""
        with self._cond:
            self._refresh_locked()
            rec = self._get_locked(request_id)
            self._touch_locked(rec)
            if rec["status"] == PENDING:
                now = self._clock.now_ms()
                rec["status"] = RESOLVED
                rec["updatedAtMs"] = now
                rec["endedAtMs"] = now
                rec["resolutionNote"] = note
                self._save_locked()
                self._cond.notify_all()
            return self._view(rec)

    def cancel_request(self, request_id: str, note: Optional[str] = None) -> dict:
        with self._cond:
            self._refresh_locked()
            rec = self._get_locked(request_id)
            self._touch_locked(rec)
            if rec["status"] == PENDING:
                now = self._clock.now_ms()
                rec["status"] = CANCELLED
                rec["updatedAtMs"] = now
                rec["endedAtMs"] = now
                rec["resolutionNote"] = note
                self._save_locked()
                self._cond.notify_all()
            return self._view(rec)
