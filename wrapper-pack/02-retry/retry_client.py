"""retry_client.py — sequential retry/backoff ladder for neo 504 /
page_target_changed (wrapper-pack component 02, NEW in W2-15).

Implements the client-side fallback ladder from Agent 32 GUIDE §1.2 and
Agent 30 §3.4 ("retry-with-backoff on page_target_changed / 504"):

    primary fails (retryable)
      -> wait 5 s, retry SAME shape once
      -> wait 15 s, switch to fallback shape #1 (e.g. sequential 1-open,
         granular tabs/navigate/read, or waitForSelector-style probe)
      -> wait 30 s, switch to fallback shape #2 (e.g. .md mirror /
         GitHub API / curl — see 03-router)
      -> exhausted: raise RetryExhaustedError with the verbatim errors

Rules baked in (GUIDE §1.2):
  * Max 2 attempts in the primary shape, then the SHAPE changes — never
    a 4th identical attempt, never a retry storm.
  * Total budget defaults to ~50 s of sleeps (5+15+30) plus call time;
    callers pass smaller ``scale`` in tests / larger for stubborn pages
    and must still stop and mark UNVERIFIED (GUIDE caps ~2 min/page).
  * Non-retryable errors (budget-cap, invalid input, our typed
    ``retryable=False``) abort immediately — retrying cannot help.
  * ``sleeper`` and ``jitter`` are injectable so smoke tests run in
    milliseconds with a recording fake instead of real waits.

Error classification understands, in order:
  1. typed attributes (``retryable`` bool, ``code`` starting ``NEO_`` /
     ``queue_timeout``) — e.g. errors from 01-gate neo-guard.js/OpenGate
     surfaced to Python, or agent31 ``NeoError``;
  2. verbatim upstream strings: ``page_target_changed``,
     ``504``/gateway timeout, ``run exceeded``, ``timed out``,
     ``queue_timeout``, ``Unknown page`` (dead handle -> switch shape,
     do NOT retry same handle);
  3. everything else is non-retryable by default (fail fast, loud).

``Unknown page`` is classified as shape-switch (not same-shape retry):
the handle is dead, so attempt 2 in the same shape would just re-raise.
The ladder therefore skips straight to the next shape. See README.md.

Sync API is primary (most agent scripts are sequential Python). An
async twin (``arun_with_ladder``) is included for asyncio callers.
Stdlib only. No network, no neo contact in this module itself.
"""
from __future__ import annotations

import asyncio
import random
import time
from dataclasses import dataclass, field
from typing import Awaitable, Callable, Optional, Sequence, TypeVar

__all__ = [
    "RetryPolicy",
    "RetryExhaustedError",
    "AttemptRecord",
    "classify_error",
    "run_with_ladder",
    "arun_with_ladder",
    "RETRYABLE",
    "SWITCH_SHAPE",
    "NON_RETRYABLE",
]

T = TypeVar("T")

RETRYABLE = "retryable"        # same shape may be retried after backoff
SWITCH_SHAPE = "switch_shape"  # same shape is useless; change shape now
NON_RETRYABLE = "non_retryable"


@dataclass(frozen=True)
class RetryPolicy:
    """Backoff ladder. ``delays_s`` is the sleep BEFORE retry i+1.

    Default (5, 15, 30) is GUIDE §1.2 verbatim. ``scale`` multiplies all
    delays (tests use ~0.001; production uses 1.0). ``max_primary_attempts``
    caps identical-shape retries (GUIDE: attempt 1 + one same-shape
    retry, then switch). ``jitter_s`` adds uniform random jitter in
    [0, jitter_s] to stagger agents (GUIDE §1.2 "never retry-sync").
    """

    delays_s: tuple = (5.0, 15.0, 30.0)
    scale: float = 1.0
    max_primary_attempts: int = 2
    jitter_s: float = 0.0

    def delay_for(self, retry_index: int, jitter_fn=None) -> float:
        """Sleep before retry ``retry_index`` (0-based). Last delay repeats
        if there are more shape switches than delays."""
        base = self.delays_s[min(retry_index, len(self.delays_s) - 1)] if self.delays_s else 0.0
        wait = base * self.scale
        if self.jitter_s > 0:
            wait += (jitter_fn or random.uniform)(0.0, self.jitter_s * self.scale)
        return wait

    @property
    def total_sleep_s(self) -> float:
        return sum(self.delays_s) * self.scale


@dataclass
class AttemptRecord:
    shape_index: int          # 0 = primary, 1.. = fallbacks
    attempt_in_shape: int     # 1-based within that shape
    error: str                # verbatim error string (forensics)
    classification: str       # RETRYABLE | SWITCH_SHAPE | NON_RETRYABLE
    slept_before_s: float     # backoff slept immediately before this attempt


class RetryExhaustedError(Exception):
    """All shapes in the ladder failed. ``attempts`` is the full log —
    surface it verbatim and mark the URL UNVERIFIED (GUIDE §1.2)."""

    def __init__(self, attempts: list[AttemptRecord]):
        self.attempts = attempts
        lines = "; ".join(
            f"shape{a.shape_index}#attempt{a.attempt_in_shape} "
            f"[{a.classification}]: {a.error}" for a in attempts
        )
        super().__init__(
            f"retry ladder exhausted after {len(attempts)} attempt(s): {lines}"
        )

    @property
    def verbatim_errors(self) -> list[str]:
        return [a.error for a in self.attempts]


_RETRYABLE_SUBSTRINGS = (
    "page_target_changed",
    "504",
    "gateway time",
    "run exceeded",
    "goto exceeded",
    "timed out",
    "timeout after",
    "queue_timeout",
    "cdp call timed out",
    "operation was aborted",
    "aborterror",
)
_SWITCH_SUBSTRINGS = ("unknown page",)


def classify_error(exc: BaseException) -> str:
    """Classify an exception as RETRYABLE / SWITCH_SHAPE / NON_RETRYABLE.

    Typed signals win over string matching: an explicit
    ``retryable=False`` (e.g. NEO_BUDGET_CAP_EXCEEDED) is never retried,
    and ``retryable=True`` (e.g. agent31 NeoError with stage/retry_after)
    is retried in-shape. ``queue_timeout`` typed errors are retryable
    but with queue backoff — the ladder's delays already cover that;
    shape-switching after the primary cap still applies.
    """
    retryable = getattr(exc, "retryable", None)
    code = getattr(exc, "code", None)
    if retryable is False or (isinstance(code, str) and code in (
            "NEO_BUDGET_CAP_EXCEEDED", "NEO_INVALID_BUDGET")):
        return NON_RETRYABLE
    message = str(exc)
    lowered = message.lower()
    # Dead handle: retrying the same shape/handle cannot succeed.
    if any(s in lowered for s in _SWITCH_SUBSTRINGS):
        return SWITCH_SHAPE
    if retryable is True:
        return RETRYABLE
    if isinstance(code, str) and code in (
            "NEO_TIMEOUT", "NEO_PAGE_TARGET_CHANGED", "queue_timeout"):
        return RETRYABLE
    if any(s in lowered for s in _RETRYABLE_SUBSTRINGS):
        return RETRYABLE
    return NON_RETRYABLE


# --------------------------------------------------------------------- sync

def run_with_ladder(
    shapes: Sequence[Callable[[], T]],
    *,
    policy: Optional[RetryPolicy] = None,
    sleeper: Callable[[float], None] = time.sleep,
    jitter_fn=None,
) -> T:
    """Run ``shapes[0]`` (primary), then fallbacks ``shapes[1:]`` in order.

    Schedule with the default policy ``(5, 15, 30)``::

        shape0 attempt1 -> fail(retryable) -> sleep 5
        shape0 attempt2 -> fail -> sleep 15
        shape1 attempt1 -> fail -> sleep 30
        shape2 attempt1 -> fail -> RetryExhaustedError

    A ``SWITCH_SHAPE`` failure (e.g. ``Unknown page``) jumps straight to
    the next shape (still sleeping the ladder delay for that step — the
    browser is saturated; charging ahead helps nobody). A
    ``NON_RETRYABLE`` failure re-raises immediately, unwrapped, so
    callers keep the original typed error identity.

    ``shapes`` callables take no arguments; close over URL/params. Each
    fallback must CHANGE LOAD, not just rename the call (GUIDE §1.2):
    sequential-1-open, granular tools, .md/API/curl via 03-router.
    """
    if not shapes:
        raise ValueError("run_with_ladder requires at least one shape callable")
    policy = policy or RetryPolicy()
    attempts: list[AttemptRecord] = []
    retry_index = 0
    slept_before = 0.0

    for shape_index, shape in enumerate(shapes):
        max_attempts = policy.max_primary_attempts if shape_index == 0 else 1
        for attempt_in_shape in range(1, max_attempts + 1):
            try:
                return shape()
            except Exception as exc:  # noqa: BLE001 - classified below
                cls = classify_error(exc)
                attempts.append(AttemptRecord(
                    shape_index=shape_index,
                    attempt_in_shape=attempt_in_shape,
                    error=str(exc),
                    classification=cls,
                    slept_before_s=slept_before,
                ))
                if cls == NON_RETRYABLE:
                    raise
                is_last_overall = (
                    shape_index == len(shapes) - 1
                    and attempt_in_shape == max_attempts
                )
                if is_last_overall:
                    raise RetryExhaustedError(attempts) from exc
                slept_before = policy.delay_for(retry_index, jitter_fn=jitter_fn)
                retry_index += 1
                sleeper(slept_before)
                if cls == SWITCH_SHAPE:
                    break  # leave inner loop: next shape, after the sleep
        # fallthrough: shape exhausted -> next shape (sleep already done
        # unless this was the primary's final same-shape attempt, in
        # which case the sleep above already charged the ladder step)


# --------------------------------------------------------------------- async

async def arun_with_ladder(
    shapes: Sequence[Callable[[], Awaitable[T]]],
    *,
    policy: Optional[RetryPolicy] = None,
    sleeper=None,
    jitter_fn=None,
) -> T:
    """Async twin of :func:`run_with_ladder` (same ladder, ``await`` shapes).
    ``sleeper`` defaults to ``asyncio.sleep``; inject a recording fake in tests."""
    if not shapes:
        raise ValueError("arun_with_ladder requires at least one shape callable")
    policy = policy or RetryPolicy()
    sleep = sleeper if sleeper is not None else asyncio.sleep
    attempts: list[AttemptRecord] = []
    retry_index = 0
    slept_before = 0.0

    for shape_index, shape in enumerate(shapes):
        max_attempts = policy.max_primary_attempts if shape_index == 0 else 1
        for attempt_in_shape in range(1, max_attempts + 1):
            try:
                return await shape()
            except Exception as exc:  # noqa: BLE001 - classified below
                cls = classify_error(exc)
                attempts.append(AttemptRecord(
                    shape_index=shape_index,
                    attempt_in_shape=attempt_in_shape,
                    error=str(exc),
                    classification=cls,
                    slept_before_s=slept_before,
                ))
                if cls == NON_RETRYABLE:
                    raise
                is_last_overall = (
                    shape_index == len(shapes) - 1
                    and attempt_in_shape == max_attempts
                )
                if is_last_overall:
                    raise RetryExhaustedError(attempts) from exc
                slept_before = policy.delay_for(retry_index, jitter_fn=jitter_fn)
                retry_index += 1
                await sleep(slept_before)
                if cls == SWITCH_SHAPE:
                    break
