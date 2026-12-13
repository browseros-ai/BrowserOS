"""Smoke tests for groupid_recorder.py with fake tabs results.

No network, no neo. Run: python3 -m unittest test_groupid_recorder -v
"""
import json
import tempfile
import unittest
from pathlib import Path

from groupid_recorder import (
    SessionConflictError,
    SessionRecorder,
    extract_group_session,
)


class FakeTabs:
    """Scripted tabs callable: each entry is a result dict or an exception."""
    def __init__(self, script):
        self.script = list(script)
        self.calls = 0

    def __call__(self):
        self.calls += 1
        item = self.script.pop(0)
        if isinstance(item, Exception):
            raise item
        return item


class RecorderTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.path = Path(self.tmp.name) / "session.json"

    def tearDown(self):
        self.tmp.cleanup()

    def test_first_success_records_and_persists(self):
        rec = SessionRecorder(self.path, agent_id="agent-1")
        tabs = FakeTabs([{"groupId": "g-123", "sessionId": "s-9"}])
        out = rec.wrap_call(tabs)
        self.assertEqual(out["groupId"], "g-123")  # result passed through
        loaded = SessionRecorder(self.path).load()  # later agent/process
        self.assertEqual(loaded["groupId"], "g-123")
        self.assertEqual(loaded["sessionId"], "s-9")
        self.assertEqual(loaded["agentId"], "agent-1")
        self.assertTrue(loaded["startedAt"])
        self.assertIn("g-123", rec.header_line())

    def test_failed_first_call_records_nothing_then_retry_records(self):
        rec = SessionRecorder(self.path)
        tabs = FakeTabs([RuntimeError("504 Gateway Timeout"),
                         {"group_id": "g-2", "session_id": "s-2"}])
        with self.assertRaises(RuntimeError):
            rec.wrap_call(tabs)
        self.assertIsNone(rec.load())
        self.assertIsNone(rec.replay_group_id())
        rec.wrap_call(tabs)  # snake_case keys also accepted
        self.assertEqual(rec.replay_group_id(), "g-2")

    def test_conflicting_group_refused_until_force(self):
        rec = SessionRecorder(self.path)
        rec.record_from_result({"groupId": "g-A", "sessionId": "s-A"})
        with self.assertRaises(SessionConflictError):
            rec.record_from_result({"groupId": "g-B", "sessionId": "s-B"})
        self.assertEqual(rec.replay_group_id(), "g-A")  # unchanged
        rec.record_from_result({"groupId": "g-B", "sessionId": "s-B"}, force=True)
        self.assertEqual(rec.replay_group_id(), "g-B")
        history = rec.load()["history"]
        self.assertEqual([h["groupId"] for h in history], ["g-A", "g-B"])

    def test_same_group_rerecord_refreshes_session_keeps_start(self):
        rec = SessionRecorder(self.path)
        first = rec.record_from_result({"groupId": "g-1", "session": "s-old"})
        second = rec.record_from_result({"groupId": "g-1", "session": "s-new"})
        self.assertEqual(second["startedAt"], first["startedAt"])
        self.assertEqual(second["sessionId"], "s-new")

    def test_missing_group_id_refused(self):
        rec = SessionRecorder(self.path)
        with self.assertRaises(ValueError):
            rec.record_from_result({"sessionId": "s-only"})
        self.assertIsNone(rec.load())

    def test_boot_change_detection(self):
        rec = SessionRecorder(self.path)
        rec.record_from_result({"groupId": "g-1", "bootId": 1})
        self.assertFalse(rec.check_boot(1))
        self.assertTrue(rec.check_boot(2))     # restarted
        self.assertFalse(rec.check_boot(2))    # already absorbed
        self.assertFalse(rec.check_boot(None))

    def test_object_result_and_nested_extraction(self):
        class Obj:  # agent31-style attribute result
            group_id = "g-obj"
            session_id = "s-obj"
            boot_id = 7
        found = extract_group_session(Obj())
        self.assertEqual(found["groupId"], "g-obj")
        self.assertEqual(extract_group_session({"result": {"gid": "g-n"}})["groupId"], "g-n")

    def test_file_is_valid_json_with_stable_schema_keys(self):
        rec = SessionRecorder(self.path, agent_id="a")
        rec.record_from_result({"groupId": "g-1"})
        data = json.loads(self.path.read_text(encoding="utf-8"))
        for key in ("groupId", "sessionId", "profile", "agentId",
                    "startedAt", "updatedAt", "bootId", "source", "history"):
            self.assertIn(key, data)


if __name__ == "__main__":
    unittest.main()
