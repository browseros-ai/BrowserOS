"""Smoke tests for human_help_poller.py against Agent 19's reference
service with FakeClock/FakeTransport + recording sleeper. No network,
no browser, no real waits. Run: python3 -m unittest test_human_help_poller -v
"""
import tempfile
import unittest
from pathlib import Path

from human_help import (
    FakeClock,
    FakeTransport,
    HumanHelpService,
    MemoryStore,
    PageInfo,
    SequentialIds,
)
from human_help_poller import (
    HelpExpiredError,
    HumanHelpPoller,
    ServiceToolAdapter,
    unmcp,
)

PAGE = PageInfo(page_id=1378, url="https://vault.example/#/login", title="Vault")


def make_poller(log_path=None):
    clock = FakeClock()
    svc = HumanHelpService(
        store=MemoryStore(), clock=clock,
        transport=FakeTransport({1378: PAGE}),
        id_factory=SequentialIds())
    adapter = ServiceToolAdapter(svc)
    sleeps = []

    def fake_sleep(seconds):
        sleeps.append(seconds)
        clock.advance_ms(int(seconds * 1000))  # sleeping advances fake time

    poller = HumanHelpPoller(adapter, log_path=log_path,
                             sleeper=fake_sleep, clock=lambda: clock.now_ms() / 1000.0)
    return poller, svc, clock, adapter, sleeps


class PollerTest(unittest.TestCase):
    def test_request_is_nonblocking_with_durable_id(self):
        poller, svc, clock, adapter, sleeps = make_poller()
        view = poller.request(page=1378, reason="Sign in", kind="login",
                              resume_hint="then create the entry")
        self.assertEqual(view["status"], "waiting")
        self.assertTrue(view["requestId"].startswith("hh_"))
        self.assertEqual(adapter.calls[0][1]["waitMs"], 0)  # never blocks by default
        self.assertEqual(sleeps, [])

    def test_poll_waiting_then_resolved_via_service(self):
        poller, svc, clock, adapter, sleeps = make_poller()
        created = poller.request(page=1378, reason="Sign in", kind="login")
        waiting = poller.poll(created["requestId"])
        self.assertEqual(waiting["status"], "waiting")
        svc.resolve_request(created["requestId"], note="human signed in")
        resolved = poller.poll(created["requestId"])
        self.assertEqual(resolved["status"], "resolved")

    def test_wait_returns_resolved_after_sleeps(self):
        poller, svc, clock, adapter, sleeps = make_poller()
        created = poller.request(page=1378, reason="Sign in", kind="login")
        # human resolves after ~10s of fake time: hook into sleeper via clock check
        orig_poll = poller.poll
        state = {"polls": 0}

        def poll_then_resolve(rid):
            state["polls"] += 1
            if state["polls"] == 3:
                svc.resolve_request(rid, note="done")
            return orig_poll(rid)

        poller.poll = poll_then_resolve
        final = poller.wait(created["requestId"], max_wait_s=60)
        self.assertEqual(final["status"], "resolved")
        self.assertGreaterEqual(len(sleeps), 2)
        self.assertTrue(all(s <= 5.0 + 1e-9 for s in sleeps))  # 5s pollAfterMs hint

    def test_wait_budget_exhausted_returns_still_waiting_not_silent_end(self):
        poller, svc, clock, adapter, sleeps = make_poller()
        created = poller.request(page=1378, reason="Sign in", kind="login")
        final = poller.wait(created["requestId"], max_wait_s=12)
        self.assertEqual(final["status"], "waiting")  # resumable by id, recorded
        self.assertEqual(final["requestId"], created["requestId"])
        total_slept = sum(sleeps)
        self.assertLessEqual(total_slept, 12.0 + 1e-9)

    def test_expiry_is_typed_and_stop_worthy(self):
        poller, svc, clock, adapter, sleeps = make_poller()
        created = poller.request(page=1378, reason="Sign in", kind="login",
                                 ttl_ms=8_000)
        clock.advance_ms(9_000)  # past deadline
        view = poller.poll(created["requestId"])
        self.assertEqual(view["status"], "expired")
        self.assertEqual(view.get("legacyStatus"), "timed_out")
        with self.assertRaises(HelpExpiredError) as ctx:
            poller.wait(created["requestId"], max_wait_s=5, raise_on_expired=True)
        self.assertEqual(ctx.exception.view["requestId"], created["requestId"])

    def test_local_log_adoption_by_new_poller_instance(self):
        with tempfile.TemporaryDirectory() as td:
            log = str(Path(td) / "help-log.json")
            p1, svc, clock, adapter, _ = make_poller(log_path=log)
            created = p1.request(page=1378, reason="Sign in", kind="login")
            # new session, same log file, fresh adapter calls audit
            p2, _, _, _, _ = make_poller(log_path=log)
            p2._call = adapter  # same backend service
            adopted = p2.adopt()
            self.assertIsNotNone(adopted)
            self.assertEqual(adopted["requestId"], created["requestId"])
            self.assertEqual(adopted["status"], "waiting")

    def test_list_pending_and_adopt_via_server_list(self):
        poller, svc, clock, adapter, sleeps = make_poller()
        created = poller.request(page=1378, reason="Sign in", kind="login")
        pending = poller.list_pending()
        self.assertEqual(len(pending), 1)
        self.assertEqual(pending[0]["requestId"], created["requestId"])
        adopted = poller.adopt(created["requestId"])
        self.assertEqual(adopted["status"], "waiting")

    def test_unmcp_shapes(self):
        self.assertEqual(unmcp({"content": [{"type": "text",
                                             "text": '{"requestId": "hh_1"}'}]})["requestId"], "hh_1")
        self.assertEqual(unmcp('{"status": "waiting"}')["status"], "waiting")
        self.assertEqual(unmcp({"status": "resolved"})["status"], "resolved")
        self.assertEqual(unmcp("plain text")["raw"], "plain text")


if __name__ == "__main__":
    unittest.main()
