"""human_help_poller.py — CLIENT-side poller for human-help (wrapper-pack 05, NEW).

Agent 19's prototype (``human_help.py``, copied verbatim beside this
file) is the SERVER-side reference: durable ``requestId``, non-blocking
poll/list, lazy expiry. This module is the other half — the client an
agent actually drives when the server only exposes today's blocking
``request_human_help``/``await_human_help`` tools (0.0.104):

    poller = HumanHelpPoller(call_tool)          # call_tool(name, args)->dict
    view = poller.request(page=1378, reason="Sign in", kind="login",
                          resume_hint="then create the entry")
    view = poller.wait(view["requestId"], max_wait_s=60)   # ONE short wait
    # still waiting? record + stop (GUIDE §5.3) — poller.wait returns the
    # waiting view; it never silently stacks 75s+150s blind waits.

Design (GUIDE §5 codified):
  * ``request`` defaults to ``waitMs=0`` (non-blocking) against a v2
    server; against a legacy blocking server it passes the caller's
    explicit short ``wait_ms`` through unchanged. Either way the
    returned requestId (if any) is appended to a durable LOCAL log
    (JSON file, atomic replace) so a later agent/process can adopt it.
  * ``poll`` is a single non-blocking status check (``poll_human_help``
    when available; falls back to ``await_human_help`` with waitMs=0).
  * ``wait`` loops poll -> sleep(pollAfterMs hint, capped) -> poll until
    terminal or ``max_wait_s`` (default 60, hard cap 120 per GUIDE) —
    then returns the still-waiting view instead of blocking forever.
  * ``adopt`` re-attaches by requestId from the local log or by listing
    (``list_human_help``); a new session never has to re-ask blindly.

Transport seam: ``call_tool(name, args) -> dict`` where the dict may be
(a) the parsed view directly, (b) an MCP result ``{"content": [{"type":
"text", "text": "<json>"}]}``, or (c) ``{"requestId": ...}``-style thin
legacy responses. ``ServiceToolAdapter`` below bridges Agent 19's
``HumanHelpService`` to that seam for tests/fakes — no network needed.

``sleeper``/``clock`` are injectable; smoke tests advance a FakeClock
and record sleeps instead of waiting in real time. Stdlib only.
"""
from __future__ import annotations

import json
import os
import time
from pathlib import Path
from typing import Callable, Optional

__all__ = [
    "HumanHelpPoller",
    "ServiceToolAdapter",
    "HelpExpiredError",
    "unmcp",
]

MAX_WAIT_S = 120.0        # GUIDE §5.3 hard cap per wait() — short waits only
DEFAULT_MAX_WAIT_S = 60.0
_TERMINAL = ("resolved", "cancelled", "expired", "superseded")


class HelpExpiredError(Exception):
    """The request passed its deadline unanswered. Carries the view so the
    caller can record page/url/resume steps (GUIDE §5.4) and stop."""

    def __init__(self, view: dict):
        self.view = view
        super().__init__(
            f"human_help_expired: request {view.get('requestId')} for page "
            f"{view.get('pageId')} ({view.get('url') or 'unknown url'}) "
            "expired unanswered; decide whether to ask again or stop")


def unmcp(result) -> dict:
    """Normalize a tool result to a plain dict view.

    Accepts: dict view | MCP {"content":[{"text": "<json>"}]} |
    JSON string. Anything else is wrapped as {"raw": result} so callers
    still see exactly what came back (forensics over guessing)."""
    if isinstance(result, str):
        try:
            parsed = json.loads(result)
            return parsed if isinstance(parsed, dict) else {"raw": parsed}
        except json.JSONDecodeError:
            return {"raw": result}
    if isinstance(result, dict):
        content = result.get("content")
        if isinstance(content, list) and content and isinstance(content[0], dict):
            text = content[0].get("text")
            if isinstance(text, str):
                try:
                    parsed = json.loads(text)
                    if isinstance(parsed, dict):
                        return parsed
                except json.JSONDecodeError:
                    pass
        return result
    return {"raw": result}


class HumanHelpPoller:
    def __init__(self, call_tool: Callable[[str, dict], object], *,
                 log_path: Optional[str] = None,
                 sleeper: Callable[[float], None] = time.sleep,
                 clock: Callable[[], float] = time.monotonic,
                 default_poll_after_s: float = 5.0):
        self._call = call_tool
        self.log_path = Path(log_path) if log_path else None
        self._sleep = sleeper
        self._clock = clock
        self._default_poll_after_s = default_poll_after_s

    # -- local durable log -------------------------------------------------

    def _log_append(self, entry: dict) -> None:
        if self.log_path is None:
            return
        existing = []
        if self.log_path.exists():
            try:
                existing = json.loads(self.log_path.read_text(encoding="utf-8")) or []
            except (json.JSONDecodeError, OSError):
                existing = []
        existing.append(entry)
        self.log_path.parent.mkdir(parents=True, exist_ok=True)
        tmp = str(self.log_path) + ".tmp"
        with open(tmp, "w", encoding="utf-8") as fh:
            json.dump(existing, fh, indent=2, sort_keys=True)
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp, self.log_path)

    def logged_requests(self) -> list:
        if self.log_path is None or not self.log_path.exists():
            return []
        try:
            return json.loads(self.log_path.read_text(encoding="utf-8")) or []
        except (json.JSONDecodeError, OSError):
            return []

    def logged_request_id(self) -> Optional[str]:
        """Most recent requestId in the local log (last resort adoption)."""
        for entry in reversed(self.logged_requests()):
            if entry.get("requestId"):
                return entry["requestId"]
        return None

    # -- operations ----------------------------------------------------------

    def request(self, *, page: int, reason: str, kind: str = "other",
                details: Optional[str] = None, resume_hint: Optional[str] = None,
                wait_ms: int = 0, ttl_ms: Optional[int] = None,
                supersede: bool = False) -> dict:
        """Open a help request. Non-blocking by default (v2 semantics);
        against a legacy blocking server pass an explicit short wait_ms.
        The requestId (when returned) is logged locally for adoption."""
        args = {"page": page, "reason": reason, "kind": kind, "waitMs": int(wait_ms)}
        if details is not None:
            args["details"] = details
        if resume_hint is not None:
            args["resumeHint"] = resume_hint
        if ttl_ms is not None:
            args["ttlMs"] = int(ttl_ms)
        if supersede:
            args["supersede"] = True
        view = unmcp(self._call("request_human_help", args))
        rid = view.get("requestId") or view.get("request_id")
        if rid:
            view = {**view, "requestId": rid}
            self._log_append({
                "requestId": rid, "pageId": page, "reason": reason,
                "kind": kind, "resumeHint": resume_hint,
                "loggedAt": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            })
        return view

    def poll(self, request_id: str) -> dict:
        """One non-blocking status check. Falls back to await(waitMs=0)
        when the server has no poll tool (legacy 0.0.104 shape)."""
        try:
            view = unmcp(self._call("poll_human_help", {"requestId": request_id}))
        except Exception:
            view = unmcp(self._call(
                "await_human_help", {"requestId": request_id, "waitMs": 0}))
        if not view.get("requestId") and not view.get("raw"):
            view = {**view, "requestId": request_id}
        return view

    def wait(self, request_id: str, *, max_wait_s: float = DEFAULT_MAX_WAIT_S,
             raise_on_expired: bool = False) -> dict:
        """Bounded poll loop: poll, sleep the server's pollAfterMs hint
        (capped by remaining budget), repeat until terminal or budget out.

        Returns the final view. ``expired`` raises HelpExpiredError only
        when ``raise_on_expired=True`` (default returns the expired view
        so callers record-and-stop in their own words). Never waits
        past ``MAX_WAIT_S`` in one call — GUIDE §5.3."""
        budget = max(0.0, min(MAX_WAIT_S, float(max_wait_s)))
        deadline = self._clock() + budget
        view = self.poll(request_id)
        while self._status(view) == "waiting":
            remaining = deadline - self._clock()
            if remaining <= 0:
                break
            hint_s = self._poll_after_s(view)
            self._sleep(min(hint_s, remaining))
            view = self.poll(request_id)
        if self._status(view) == "expired" and raise_on_expired:
            raise HelpExpiredError(view)
        return view

    def list_pending(self, *, page_id: Optional[int] = None, limit: int = 50) -> list:
        """Waiting requests discoverable by any session (v2 list tool).
        Returns [] against legacy servers without it (caller then falls
        back to the local log via adopt())."""
        args = {"status": "waiting", "limit": int(limit)}
        if page_id is not None:
            args["pageId"] = int(page_id)
        try:
            view = unmcp(self._call("list_human_help", args))
        except Exception:
            return []
        reqs = view.get("requests")
        return reqs if isinstance(reqs, list) else []

    def adopt(self, request_id: Optional[str] = None) -> Optional[dict]:
        """Re-attach to an in-flight request: explicit id > local log >
        server list. Returns the current view or None if nothing found.
        This is the new-session path GUIDE §5.4 assumes exists."""
        rid = request_id or self.logged_request_id()
        if rid:
            try:
                return self.poll(rid)
            except Exception:
                pass  # fall through to listing
        pending = self.list_pending()
        if pending:
            first = pending[0]
            return first if isinstance(first, dict) else unmcp(first)
        return None

    # -- helpers -------------------------------------------------------------

    @staticmethod
    def _status(view: dict) -> str:
        status = view.get("status")
        if status:
            return str(status)
        # legacy free-text shapes: "Still waiting…" / timed_out text
        message = str(view.get("message", "")).lower()
        if "still waiting" in message:
            return "waiting"
        if view.get("legacyStatus") or "timed_out" in message:
            return "expired"
        return "waiting" if view.get("requestId") else "unknown"

    def _poll_after_s(self, view: dict) -> float:
        hint_ms = view.get("pollAfterMs")
        if isinstance(hint_ms, (int, float)) and hint_ms > 0:
            return min(30.0, hint_ms / 1000.0)
        return self._default_poll_after_s


# --------------------------------------------------------------------- fake bridge

class ServiceToolAdapter:
    """Bridge Agent 19's HumanHelpService (or any object with
    create_request/poll_request/list_requests) to the call_tool seam.
    Used by smoke tests and local simulations; production wires a real
    MCP client call instead. Never touches a browser itself — the
    service's PageTransport seam does (fake in tests)."""

    def __init__(self, service):
        self._service = service
        self.calls: list = []  # (name, args) audit for tests

    def __call__(self, name: str, args: dict) -> dict:
        self.calls.append((name, dict(args)))
        svc = self._service
        if name == "request_human_help":
            return svc.create_request(
                page_id=int(args["page"]), reason=args["reason"],
                details=args.get("details"), resume_hint=args.get("resumeHint"),
                kind=args.get("kind", "other"), ttl_ms=args.get("ttlMs"),
                wait_ms=int(args.get("waitMs", 0)),
                supersede=bool(args.get("supersede", False)))
        if name == "poll_human_help":
            return svc.poll_request(args["requestId"])
        if name == "await_human_help":
            return svc.await_request(request_id=args.get("requestId"),
                                     wait_ms=int(args.get("waitMs", 0)))
        if name == "list_human_help":
            return svc.list_requests(status=args.get("status"),
                                     page_id=args.get("pageId"),
                                     limit=int(args.get("limit", 50)))
        raise KeyError(f"unknown tool {name!r}")
