"""Server-side concurrency cap for browser target creation (Issue 7, server half).

Reference prototype (stdlib asyncio only). The production server is a Rust
tokio binary (see report.md); ``open_gate.rs`` in this folder is the same
algorithm expressed for that codebase. This file is the executable spec:
it is what the tests in ``test_open_gate.py`` exercise.

Problem (Issues 1/2/7 in browseros-neo-mcp-issues-2026-12-13.md):
every subagent is told to ``Promise.all`` ~5 ``browser.open()`` calls, and
3-4 subagents run at once against ONE Chromium, so 15-20 CDP targets are
created/navigated concurrently. Targets change underneath calls
(``page_target_changed``), handles orphan (``Unknown page``), and the
gateway surfaces opaque 504s.

Fix: gate the open/goto critical path (CDP ``Target.createTarget`` /
``Page.navigate`` for a fresh target) behind a fair semaphore.

Semantics
---------
* ``NEO_MAX_CONCURRENT_OPENS`` (default 3): max simultaneous in-flight
  opens/gotos across ALL sessions. ``0`` disables the cap entirely
  (pre-fix behaviour, opt-out / backward-compatible escape hatch).
* Excess calls wait in a queue. Waiting longer than
  ``NEO_OPEN_QUEUE_TIMEOUT_MS`` (default 30000) raises the typed,
  retryable :class:`QueueTimeoutError` (``code == "queue_timeout"``)
  instead of corrupting a target. Per-call timeout override is supported;
  ``0`` means "try once, do not wait", ``math.inf`` means wait forever.
* Fairness (per-session sublimit + round-robin): a session may hold at
  most ``NEO_MAX_OPENS_PER_SESSION`` slots (default ``ceil(cap/2)``)
  *while other sessions are waiting*; freed slots are handed out
  round-robin across waiting sessions (oldest waiter per session first).
  A lone session is work-conserving: if nobody else is waiting it may
  borrow up to the global cap, so single-agent sequential AND
  single-agent fan-out use are unchanged in outcome (they only queue
  when the browser is genuinely saturated).
* Sequential single-agent use never queues (active < cap, queue empty),
  so the common case costs one counter increment.

Integration point in the real server: wrap the dispatch that creates /
navigates a fresh target -- i.e. ``browser.open`` / ``page.goto`` on the
``run`` path, ``tabs action=new`` and ``navigate`` on the granular path --
all of which funnel into CDP ``Target.createTarget`` (see report.md).
The gate must be acquired before target creation and released when
open/goto returns (page settled or failed); reads/snapshots of an
already-open page are NOT gated.
"""

from __future__ import annotations

import asyncio
import math
import os
import time
from collections import Counter, deque
from contextlib import asynccontextmanager
from dataclasses import dataclass, field

__all__ = ["OpenGate", "QueueTimeoutError", "GateToken", "parse_config"]

DEFAULT_CAP = 3
DEFAULT_QUEUE_TIMEOUT_MS = 30_000


class QueueTimeoutError(Exception):
    """Typed, retryable error raised when an open waits too long for a slot.

    Serializes to the shape the issues doc asks for (Issue 1 rec. 2 /
    Issue 2 rec. 1): stable ``code``, ``retryable`` flag, queue depth and
    a backoff hint, so orchestrators can back off instead of retry-storming.
    The message keeps the existing server style
    (``<code>: <detail>; retry the call``, cf. ``page_target_changed``).
    """

    code = "queue_timeout"
    retryable = True

    def __init__(self, *, session_id, waited_ms, timeout_ms, queue_depth, cap):
        self.session_id = session_id
        self.waited_ms = waited_ms
        self.timeout_ms = timeout_ms
        self.queue_depth = queue_depth
        self.cap = cap
        # Small jitter-free hint: wait at least ~2x the per-call timeout
        # slice clients typically used, capped. Documented, deterministic.
        self.suggested_retry_after_ms = int(min(5_000, max(250, timeout_ms)))
        super().__init__(
            f"queue_timeout: waited {waited_ms:.0f}ms for an open slot "
            f"(cap={cap}, queue_depth={queue_depth}); retry the call"
        )

    def to_dict(self):
        return {
            "error": self.code,
            "code": self.code,
            "retryable": self.retryable,
            "message": str(self),
            "session": self.session_id,
            "waited_ms": round(self.waited_ms, 1),
            "timeout_ms": self.timeout_ms,
            "queue_depth": self.queue_depth,
            "cap": self.cap,
            "suggested_retry_after_ms": self.suggested_retry_after_ms,
        }


@dataclass
class GateToken:
    token_id: int
    session_id: str
    _released: bool = field(default=False, repr=False)


@dataclass
class _Waiter:
    session_id: str
    future: "asyncio.Future[GateToken]"
    enqueued_at: float
    seq: int


def _parse_int(raw, default):
    try:
        return int(str(raw).strip()), True
    except (TypeError, ValueError):
        return default, False


def parse_config(env=None):
    """Parse gate config from an env mapping. Invalid values fall back to
    defaults (and are reported in ``warnings``) rather than crashing the
    server at boot -- a mis-typed cap must not take the browser down."""
    env = os.environ if env is None else env
    warnings = []

    cap_raw = env.get("NEO_MAX_CONCURRENT_OPENS")
    if cap_raw is None or str(cap_raw).strip() == "":
        cap = DEFAULT_CAP
    else:
        cap, ok = _parse_int(cap_raw, DEFAULT_CAP)
        if not ok or cap < 0:
            warnings.append(
                f"NEO_MAX_CONCURRENT_OPENS={cap_raw!r} invalid; using default {DEFAULT_CAP}"
            )
            cap = DEFAULT_CAP

    timeout_raw = env.get("NEO_OPEN_QUEUE_TIMEOUT_MS")
    if timeout_raw is None or str(timeout_raw).strip() == "":
        timeout_ms = DEFAULT_QUEUE_TIMEOUT_MS
    else:
        timeout_ms, ok = _parse_int(timeout_raw, DEFAULT_QUEUE_TIMEOUT_MS)
        if not ok or timeout_ms < 0:
            warnings.append(
                f"NEO_OPEN_QUEUE_TIMEOUT_MS={timeout_raw!r} invalid; using default {DEFAULT_QUEUE_TIMEOUT_MS}"
            )
            timeout_ms = DEFAULT_QUEUE_TIMEOUT_MS

    per_session_raw = env.get("NEO_MAX_OPENS_PER_SESSION")
    if per_session_raw is None or str(per_session_raw).strip() == "":
        per_session = max(1, (cap + 1) // 2) if cap > 0 else None
    else:
        per_session, ok = _parse_int(per_session_raw, -1)
        if not ok or per_session < 1:
            warnings.append(
                f"NEO_MAX_OPENS_PER_SESSION={per_session_raw!r} invalid; using derived value"
            )
            per_session = max(1, (cap + 1) // 2) if cap > 0 else None

    if cap > 0 and per_session is not None and per_session > cap:
        warnings.append(
            f"NEO_MAX_OPENS_PER_SESSION={per_session} > cap={cap}; clamping to cap"
        )
        per_session = cap

    return {
        "max_concurrent_opens": cap,
        "queue_timeout_ms": timeout_ms,
        "max_opens_per_session": per_session,
        "warnings": warnings,
    }


class OpenGate:
    """Fair semaphore around the open/goto critical path.

    All state mutation happens synchronously between awaits (single
    event-loop thread), so grants/releases are atomic w.r.t. other
    tasks: ``active`` can never exceed ``cap``. The Rust port keeps the
    same invariant with a Mutex held only for counter/queue updates,
    never across an await of user code.
    """

    def __init__(self, max_concurrent=DEFAULT_CAP, queue_timeout_s=30.0,
                 per_session_limit=None):
        if not isinstance(max_concurrent, int) or max_concurrent < 0:
            raise ValueError(f"max_concurrent must be an int >= 0, got {max_concurrent!r}")
        if queue_timeout_s is not None and queue_timeout_s < 0:
            raise ValueError(f"queue_timeout_s must be >= 0 or inf, got {queue_timeout_s!r}")
        if per_session_limit is not None and per_session_limit < 1:
            raise ValueError(f"per_session_limit must be >= 1, got {per_session_limit!r}")
        self.cap = max_concurrent
        self.queue_timeout_s = queue_timeout_s
        if max_concurrent == 0:
            self.per_session_limit = None  # unlimited: no sublimit either
        elif per_session_limit is None:
            self.per_session_limit = max(1, (max_concurrent + 1) // 2)
        else:
            self.per_session_limit = min(per_session_limit, max_concurrent)

        self._active = 0
        self._active_by_session = Counter()
        self._waiters = []  # list[_Waiter], arrival order
        self._session_order = []  # sessions in first-seen order (round-robin base)
        self._last_granted_session = None
        self._next_token_id = 1
        self._next_seq = 1
        self.config_warnings = []

        # Observability (Issue 2 rec. 1: expose queue depth / stage).
        self.granted = 0
        self.queue_timeouts = 0
        self.max_active_observed = 0

    @classmethod
    def from_env(cls, env=None):
        cfg = parse_config(env)
        gate = cls(
            max_concurrent=cfg["max_concurrent_opens"],
            queue_timeout_s=cfg["queue_timeout_ms"] / 1000.0,
            per_session_limit=cfg["max_opens_per_session"],
        )
        gate.config_warnings = cfg["warnings"]
        return gate

    # -- internal helpers (all synchronous; no awaits inside) -----------

    def _note_session(self, session_id):
        if session_id not in self._session_order:
            self._session_order.append(session_id)

    def _forget_session_if_idle(self, session_id):
        if self._active_by_session.get(session_id, 0) == 0 and not any(
            w.session_id == session_id for w in self._waiters
        ):
            self._active_by_session.pop(session_id, None)
            if session_id in self._session_order:
                self._session_order.remove(session_id)
            if self._last_granted_session == session_id:
                self._last_granted_session = None

    def _grant(self, session_id):
        token = GateToken(token_id=self._next_token_id, session_id=session_id)
        self._next_token_id += 1
        self._active += 1
        self._active_by_session[session_id] += 1
        self._last_granted_session = session_id
        self._note_session(session_id)
        self.granted += 1
        self.max_active_observed = max(self.max_active_observed, self._active)
        return token

    def _oldest_waiter_for(self, session_id):
        for w in self._waiters:
            if w.session_id == session_id:
                return w
        return None

    def _pick_next_waiter(self):
        """Round-robin across waiting sessions, oldest waiter first.

        Sessions at their per-session sublimit are skipped while any
        session below its sublimit is waiting; if ALL waiting sessions
        are at their sublimit, fall back to round-robin order anyway
        (work-conserving borrow -- a free slot is never wasted).
        """
        if not self._waiters:
            return None
        waiting_sessions = [
            s for s in self._session_order
            if any(w.session_id == s for w in self._waiters)
        ]
        # Defensive: sessions missing from order (should not happen).
        for w in self._waiters:
            if w.session_id not in waiting_sessions:
                waiting_sessions.append(w.session_id)
        if self._last_granted_session in waiting_sessions:
            i = waiting_sessions.index(self._last_granted_session)
            rotated = waiting_sessions[i + 1:] + waiting_sessions[:i + 1]
        else:
            rotated = waiting_sessions
        for s in rotated:
            if self._active_by_session.get(s, 0) < self.per_session_limit:
                return self._oldest_waiter_for(s)
        return self._oldest_waiter_for(rotated[0])

    def _try_schedule(self):
        if self.cap == 0:
            return
        while self._active < self.cap and self._waiters:
            waiter = self._pick_next_waiter()
            if waiter is None:
                return
            self._waiters.remove(waiter)
            token = self._grant(waiter.session_id)
            if not waiter.future.done():
                waiter.future.set_result(token)

    def _remove_waiter(self, waiter):
        try:
            self._waiters.remove(waiter)
        except ValueError:
            pass
        self._forget_session_if_idle(waiter.session_id)

    # -- public API -------------------------------------------------------

    async def acquire(self, session_id="default", timeout=None):
        """Acquire an open slot for ``session_id``.

        ``timeout`` (seconds) overrides the gate default for this call:
        ``0`` = fail immediately if no slot is free, ``math.inf`` = wait
        forever. Raises :class:`QueueTimeoutError` on timeout.
        """
        if timeout is not None and timeout < 0:
            raise ValueError(f"timeout must be >= 0 or inf, got {timeout!r}")
        effective = self.queue_timeout_s if timeout is None else timeout
        loop_time = time.monotonic

        if self.cap == 0:  # unlimited: old behaviour, opt-out
            return self._grant(session_id)

        # Fast path: slot free and (below per-session sublimit OR nobody
        # waiting at all -> work-conserving borrow for a lone session).
        if self._active < self.cap and (
            self._active_by_session.get(session_id, 0) < self.per_session_limit
            or not self._waiters
        ):
            return self._grant(session_id)

        waiter = _Waiter(
            session_id=session_id,
            future=asyncio.get_running_loop().create_future(),
            enqueued_at=loop_time(),
            seq=self._next_seq,
        )
        self._next_seq += 1
        self._waiters.append(waiter)
        self._note_session(session_id)
        # A slot may be free but reserved by fairness for a queued
        # session; scheduling may also immediately grant us (borrow).
        self._try_schedule()
        if waiter.future.done():
            return waiter.future.result()

        if effective == 0:
            depth = len(self._waiters)  # includes self, before removal
            self._remove_waiter(waiter)
            self.queue_timeouts += 1
            raise QueueTimeoutError(
                session_id=session_id, waited_ms=0.0,
                timeout_ms=int(effective * 1000), queue_depth=depth,
                cap=self.cap,
            )

        try:
            if math.isinf(effective):
                return await waiter.future
            return await asyncio.wait_for(waiter.future, effective)
        except asyncio.TimeoutError:
            if waiter.future.done() and not waiter.future.cancelled():
                return waiter.future.result()  # grant won the race
            depth = len(self._waiters)  # includes self, before removal
            self._remove_waiter(waiter)
            self.queue_timeouts += 1
            waited_ms = (loop_time() - waiter.enqueued_at) * 1000.0
            raise QueueTimeoutError(
                session_id=session_id, waited_ms=waited_ms,
                timeout_ms=int(effective * 1000),
                queue_depth=depth, cap=self.cap,
            ) from None
        except asyncio.CancelledError:
            if waiter.future.done() and not waiter.future.cancelled():
                self.release(waiter.future.result())  # granted, then cancelled
            else:
                self._remove_waiter(waiter)
            raise

    def release(self, token):
        """Release a token from :meth:`acquire`. Idempotent per token."""
        if token is None or token._released:
            return
        token._released = True
        self._active -= 1
        self._active_by_session[token.session_id] -= 1
        if self._active_by_session[token.session_id] <= 0:
            self._active_by_session.pop(token.session_id, None)
        self._try_schedule()
        self._forget_session_if_idle(token.session_id)

    @asynccontextmanager
    async def slot(self, session_id="default", timeout=None):
        token = await self.acquire(session_id=session_id, timeout=timeout)
        try:
            yield token
        finally:
            self.release(token)

    async def execute(self, session_id, fn, timeout=None):
        """Run ``fn()`` (an async open/goto) under the gate. This is the
        exact shape of the server wiring: ``await gate.execute(sid, lambda:
        create_target_and_navigate(url))``."""
        async with self.slot(session_id=session_id, timeout=timeout):
            return await fn()

    def snapshot(self):
        """Queue-depth / stage visibility for status endpoints and logs."""
        by_session_waiting = Counter(w.session_id for w in self._waiters)
        return {
            "cap": self.cap,
            "unlimited": self.cap == 0,
            "per_session_limit": self.per_session_limit,
            "active": self._active,
            "active_by_session": dict(self._active_by_session),
            "waiting": len(self._waiters),
            "waiting_by_session": dict(by_session_waiting),
            "granted_total": self.granted,
            "queue_timeouts_total": self.queue_timeouts,
            "max_active_observed": self.max_active_observed,
        }
