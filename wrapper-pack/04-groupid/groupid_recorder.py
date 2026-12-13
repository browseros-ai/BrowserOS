"""groupid_recorder.py — first-tabs-call session recorder (wrapper-pack 04, NEW).

Why (Agent 32 GUIDE §4.1, Agent 30 §3.4, Issue 4/9): after a watchdog
restart your tabs "read as another agent's" unless you re-pass the
``groupId`` from your first ``tabs`` call. Agents that kept the id only
in memory lost their pages. This shim persists it on first success:

    recorder = SessionRecorder("progress/session.json", agent_id="lockin-1")
    result = recorder.wrap_call(lambda: tabs_list())   # records on success
    # ... server restarts ...
    gid = recorder.replay_group_id()                  # re-pass on tabs action="new"
    changed = recorder.check_boot(new_boot_id)        # restart detection if known

Contract:
  * Record ONLY on success: a failed first call raises before writing,
    so a later retry can still become the recorded first success.
  * First-write-wins: a second successful tabs result with a DIFFERENT
    groupId does not silently overwrite. ``record_from_result(...,
    force=True)`` is the explicit escape hatch (and appends both to
    ``history``). Same-group re-records just refresh session/profile.
  * Atomic JSON write (tmp + os.replace, the JsonFileStore pattern from
    Agent 19's prototype) — a crash mid-write never leaves torn JSON.
  * The file is the interface: later agents (any language) read the
    same JSON. Schema is documented in README.md and is stable.
  * Tolerant extraction: accepts dicts with groupId/group_id/gid and
    session/sessionId/session_id, or objects with those attributes
    (Agent 31 fake results, MCP tool results unwrapped by callers).

Stdlib only; no neo contact in this module itself (caller supplies the
tabs callable). Single-writer assumption: one agent process owns its
session file; concurrent writers to the same path are out of scope.
"""
from __future__ import annotations

import json
import os
import threading
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable, Optional, TypeVar

__all__ = ["SessionRecorder", "extract_group_session", "SessionConflictError"]

T = TypeVar("T")

_GROUP_KEYS = ("groupId", "group_id", "gid", "group")
_SESSION_KEYS = ("sessionId", "session_id", "session", "sessionID")
_PROFILE_KEYS = ("profileId", "profile_id", "profile")
_BOOT_KEYS = ("bootId", "boot_id", "boot")


class SessionConflictError(Exception):
    """A later tabs result disagrees with the recorded groupId and
    ``force=True`` was not given. Carries both ids for forensics —
    treat as 'you are probably looking through another session'."""


def _pick(obj: Any, keys: tuple) -> Optional[Any]:
    if isinstance(obj, dict):
        for k in keys:
            if obj.get(k) not in (None, ""):
                return obj[k]
        # unwrap one MCP-ish level: {"content": [...]} is caller's job,
        # but a nested {"group": {...}} / {"result": {...}} is common.
        for nest in ("result", "group", "data"):
            inner = obj.get(nest)
            if isinstance(inner, dict):
                found = _pick(inner, keys)
                if found is not None:
                    return found
        return None
    for k in keys:
        v = getattr(obj, k, None)
        if v not in (None, ""):
            return v
    return None


def extract_group_session(result: Any) -> dict:
    """Pull groupId/sessionId/profile/boot from a tabs result (dict or object).
    Missing fields come back as None — never guess."""
    return {
        "groupId": _pick(result, _GROUP_KEYS),
        "sessionId": _pick(result, _SESSION_KEYS),
        "profile": _pick(result, _PROFILE_KEYS),
        "bootId": _pick(result, _BOOT_KEYS),
    }


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


class SessionRecorder:
    def __init__(self, path, *, agent_id: Optional[str] = None):
        self.path = Path(path)
        self.agent_id = agent_id
        self._lock = threading.Lock()

    # -- persistence -----------------------------------------------------

    def _load_unlocked(self) -> Optional[dict]:
        if not self.path.exists():
            return None
        try:
            return json.loads(self.path.read_text(encoding="utf-8"))
        except (json.JSONDecodeError, OSError):
            return None  # torn/corrupt file: treat as unrecorded, callsites decide

    def load(self) -> Optional[dict]:
        with self._lock:
            return self._load_unlocked()

    def _save_unlocked(self, record: dict) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = str(self.path) + ".tmp"
        with open(tmp, "w", encoding="utf-8") as fh:
            json.dump(record, fh, indent=2, sort_keys=True)
            fh.write("\n")
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp, self.path)

    # -- recording --------------------------------------------------------

    def record_from_result(self, result: Any, *, profile: Any = None,
                           boot_id: Any = None, source: str = "tabs",
                           force: bool = False) -> dict:
        """Record group/session from a successful tabs result.

        Returns the stored record. Raises :class:`SessionConflictError`
        if a different groupId was already recorded and ``force`` is
        False; raises ValueError if the result carries no groupId at
        all (recording an empty id would poison restart recovery)."""
        found = extract_group_session(result)
        group_id = found["groupId"]
        if group_id in (None, ""):
            raise ValueError(
                f"tabs result carries no groupId; refusing to record: {result!r}")
        with self._lock:
            existing = self._load_unlocked()
            now = _now_iso()
            entry = {
                "ts": now, "groupId": group_id,
                "sessionId": found["sessionId"], "event": source,
            }
            if existing is None:
                record = {
                    "groupId": group_id,
                    "sessionId": found["sessionId"],
                    "profile": profile if profile is not None else found["profile"],
                    "agentId": self.agent_id,
                    "startedAt": now,
                    "updatedAt": now,
                    "bootId": boot_id if boot_id is not None else found["bootId"],
                    "source": source,
                    "history": [entry],
                }
                self._save_unlocked(record)
                return record
            if existing.get("groupId") != group_id and not force:
                raise SessionConflictError(
                    f"recorded groupId {existing.get('groupId')!r} != new "
                    f"{group_id!r} (sessionId={found['sessionId']!r}); "
                    "pass force=True to overwrite deliberately")
            existing["history"] = list(existing.get("history") or []) + [entry]
            existing["updatedAt"] = now
            if force and existing.get("groupId") != group_id:
                existing["groupId"] = group_id
                existing["sessionId"] = found["sessionId"]
            elif found["sessionId"] not in (None, ""):
                existing["sessionId"] = found["sessionId"]
            if profile is not None:
                existing["profile"] = profile
            boot = boot_id if boot_id is not None else found["bootId"]
            if boot is not None:
                existing["bootId"] = boot
            self._save_unlocked(existing)
            return existing

    def wrap_call(self, fn: Callable[[], T], **record_kwargs) -> T:
        """Call ``fn()`` (a tabs list/new); record from its result on
        success only. Exceptions propagate and record nothing."""
        result = fn()  # raises -> nothing recorded, by design
        self.record_from_result(result, **record_kwargs)
        return result

    # -- replay / restart detection ---------------------------------------

    def replay_group_id(self) -> Optional[str]:
        """The groupId to re-pass on ``tabs action="new"`` after a
        reconnect/restart, or None if never successfully recorded."""
        rec = self.load()
        return rec.get("groupId") if rec else None

    def check_boot(self, boot_id: Any) -> bool:
        """True if `boot_id` differs from the recorded one (server restarted
        under us). Updates the recorded boot id when known; the caller
        should then re-verify URL/auth before trusting any page (GUIDE §4.2)."""
        if boot_id in (None, ""):
            return False
        with self._lock:
            rec = self._load_unlocked()
            if rec is None or rec.get("bootId") in (None, ""):
                return False
            if rec["bootId"] == boot_id:
                return False
            rec["bootId"] = boot_id
            rec["updatedAt"] = _now_iso()
            rec["history"] = list(rec.get("history") or []) + [{
                "ts": rec["updatedAt"], "groupId": rec.get("groupId"),
                "sessionId": rec.get("sessionId"),
                "event": f"boot_changed->{boot_id}",
            }]
            self._save_unlocked(rec)
            return True

    def header_line(self) -> str:
        """GUIDE §4.1 session header for progress files/reports."""
        rec = self.load()
        if rec is None:
            return "session: <not recorded yet — call tabs first>"
        return (
            f"session: groupId={rec.get('groupId')} "
            f"sessionId={rec.get('sessionId')} profile={rec.get('profile')} "
            f"agent={rec.get('agentId')} started={rec.get('startedAt')}"
        )
