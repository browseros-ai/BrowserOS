"""Tests for the Issue-7 open gate prototype.

Fake/slow targets stand in for CDP ``Target.createTarget`` + settle:
each fake open sleeps, then returns a page handle whose id must stay
stable (a subsequent snapshot-by-id must resolve) -- the fake raises
``page_target_changed`` only if handed a handle whose target changed,
which the gate is supposed to make impossible by capping simultaneous
target creation. Run: ``python3 -m unittest -v test_open_gate``
(stdlib only, no server, no network).
"""

import asyncio
import math
import unittest

from open_gate import OpenGate, QueueTimeoutError, parse_config


class FakeBrowser:
    """Slow fake target factory recording simultaneous in-flight opens."""

    def __init__(self, delay=0.05):
        self.delay = delay
        self.in_flight = 0
        self.max_simultaneous = 0
        self._next_page = 1000
        self.pages = {}  # page_id -> {"url":..., "target_id":...}
        self.target_changed_errors = 0

    async def open(self, url, delay=None):
        self.in_flight += 1
        self.max_simultaneous = max(self.max_simultaneous, self.in_flight)
        try:
            await asyncio.sleep(self.delay if delay is None else delay)
            self._next_page += 1
            page_id = self._next_page
            target_id = f"target-{page_id}"
            self.pages[page_id] = {"url": url, "target_id": target_id}
            return page_id
        finally:
            self.in_flight -= 1

    def snapshot(self, page_id):
        """Mimics neo snapshot-by-id: fails if the target changed/gone."""
        page = self.pages.get(page_id)
        if page is None or page["target_id"] != f"target-{page_id}":
            self.target_changed_errors += 1
            raise RuntimeError(f"page_target_changed: page {page_id}; retry the call")
        return f"snapshot[{page_id}]={page['url']}"


class TestCap(unittest.IsolatedAsyncioTestCase):
    async def test_10_concurrent_opens_cap2_max_simultaneous_2_all_complete(self):
        gate = OpenGate(max_concurrent=2, queue_timeout_s=5.0)
        fake = FakeBrowser(delay=0.08)

        async def one(i):
            page_id = await gate.execute(f"sess-{i % 3}", lambda: fake.open(f"https://example.test/{i}"))
            return fake.snapshot(page_id)  # must resolve: no target change

        results = await asyncio.gather(*(one(i) for i in range(10)))
        self.assertEqual(len(results), 10)
        self.assertEqual(fake.max_simultaneous, 2)
        self.assertEqual(gate.max_active_observed, 2)
        self.assertEqual(len(fake.pages), 10)
        self.assertEqual(fake.target_changed_errors, 0)
        self.assertEqual(gate.snapshot()["waiting"], 0)
        self.assertEqual(gate.snapshot()["active"], 0)
        print(f"\n[cap2] max_simultaneous={fake.max_simultaneous} pages={len(results)} snap={results[0]}")

    async def test_unlimited_cap0_old_behaviour(self):
        gate = OpenGate(max_concurrent=0)
        fake = FakeBrowser(delay=0.08)
        await asyncio.gather(*(gate.execute("s", lambda i=i: fake.open(f"https://x/{i}")) for i in range(10)))
        self.assertEqual(fake.max_simultaneous, 10)  # pre-fix behaviour preserved
        self.assertTrue(gate.snapshot()["unlimited"])

    async def test_sequential_single_agent_unchanged(self):
        gate = OpenGate()  # default cap=3
        fake = FakeBrowser(delay=0.01)
        pages = []
        for i in range(5):
            pages.append(await gate.execute("only-agent", lambda i=i: fake.open(f"https://x/{i}")))
        self.assertEqual(fake.max_simultaneous, 1)
        self.assertEqual(gate.granted, 5)
        self.assertEqual(gate.queue_timeouts, 0)
        self.assertEqual([fake.snapshot(p) for p in pages], [f"snapshot[{p}]=https://x/{i}" for i, p in enumerate(pages)])


class TestQueueTimeout(unittest.IsolatedAsyncioTestCase):
    async def test_timeout_is_typed_retryable_and_holder_unaffected(self):
        gate = OpenGate(max_concurrent=1, queue_timeout_s=5.0)
        holder = await gate.acquire("holder")
        with self.assertRaises(QueueTimeoutError) as ctx:
            await gate.acquire("waiter", timeout=0.05)
        err = ctx.exception
        self.assertEqual(err.code, "queue_timeout")
        self.assertTrue(err.retryable)
        self.assertIn("queue_timeout", str(err))
        self.assertGreaterEqual(err.waited_ms, 40)
        d = err.to_dict()
        self.assertEqual(d["code"], "queue_timeout")
        self.assertTrue(d["retryable"])
        self.assertEqual(d["cap"], 1)
        self.assertIn("suggested_retry_after_ms", d)
        # Holder still valid; waiter left no residue in the queue.
        self.assertEqual(gate.snapshot()["active"], 1)
        self.assertEqual(gate.snapshot()["waiting"], 0)
        gate.release(holder)
        token = await gate.acquire("waiter", timeout=1.0)  # retry succeeds
        gate.release(token)
        print(f"\n[timeout] {err} | dict={d}")

    async def test_zero_timeout_fails_fast_when_full(self):
        gate = OpenGate(max_concurrent=1)
        holder = await gate.acquire("a")
        with self.assertRaises(QueueTimeoutError):
            await gate.acquire("b", timeout=0)
        gate.release(holder)

    async def test_wait_forever_timeout_override(self):
        gate = OpenGate(max_concurrent=1, queue_timeout_s=0.01)  # tiny default
        holder = await gate.acquire("a")
        async def waiter():
            return await gate.acquire("b", timeout=math.inf)
        task = asyncio.create_task(waiter())
        await asyncio.sleep(0.05)
        self.assertFalse(task.done())  # default timeout does NOT apply
        gate.release(holder)
        token = await asyncio.wait_for(task, 1.0)
        gate.release(token)

    async def test_cancelled_waiter_removed(self):
        gate = OpenGate(max_concurrent=1, queue_timeout_s=5.0)
        holder = await gate.acquire("a")
        task = asyncio.create_task(gate.acquire("b"))
        await asyncio.sleep(0.03)
        self.assertEqual(gate.snapshot()["waiting"], 1)
        task.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await task
        self.assertEqual(gate.snapshot()["waiting"], 0)
        gate.release(holder)
        token = await gate.acquire("c", timeout=1.0)
        gate.release(token)


class TestFairness(unittest.IsolatedAsyncioTestCase):
    async def test_greedy_session_cannot_starve_victim(self):
        # cap=2, per-session sublimit=1: greedy floods 8 slow opens,
        # victim arrives later with 1. Round-robin must hand victim a
        # freed slot promptly instead of letting greedy's queue drain first.
        gate = OpenGate(max_concurrent=2, queue_timeout_s=5.0, per_session_limit=1)
        fake = FakeBrowser()
        completion_order = []

        async def greedy(i):
            await gate.execute("greedy", lambda: fake.open(f"https://g/{i}", delay=0.06))
            completion_order.append(f"greedy-{i}")

        async def victim():
            await gate.execute("victim", lambda: fake.open("https://v/0", delay=0.06))
            completion_order.append("victim-0")

        greedy_tasks = [asyncio.create_task(greedy(i)) for i in range(8)]
        await asyncio.sleep(0.02)  # greedy occupies slots + queue first
        victim_task = asyncio.create_task(victim())
        await asyncio.gather(*greedy_tasks, victim_task)

        pos = completion_order.index("victim-0")
        print(f"\n[fairness] order={completion_order} victim_pos={pos}")
        self.assertLess(pos, 4, f"victim starved: position {pos} in {completion_order}")
        self.assertEqual(fake.max_simultaneous, 2)
        self.assertEqual(fake.target_changed_errors, 0)

    async def test_lone_session_may_borrow_full_cap(self):
        # Work-conserving: with no other session waiting, one session can
        # use the whole cap (single-agent Promise.all pattern still works).
        gate = OpenGate(max_concurrent=3, queue_timeout_s=5.0)  # per-session derived=2
        fake = FakeBrowser(delay=0.05)
        await asyncio.gather(*(gate.execute("solo", lambda i=i: fake.open(f"https://s/{i}")) for i in range(6)))
        self.assertEqual(fake.max_simultaneous, 3)


class TestConfig(unittest.TestCase):
    def test_defaults(self):
        cfg = parse_config({})
        self.assertEqual(cfg["max_concurrent_opens"], 3)
        self.assertEqual(cfg["queue_timeout_ms"], 30_000)
        self.assertEqual(cfg["max_opens_per_session"], 2)
        self.assertEqual(cfg["warnings"], [])

    def test_env_overrides_and_unlimited(self):
        cfg = parse_config({"NEO_MAX_CONCURRENT_OPENS": "0"})
        self.assertEqual(cfg["max_concurrent_opens"], 0)
        self.assertIsNone(cfg["max_opens_per_session"])
        cfg = parse_config({"NEO_MAX_CONCURRENT_OPENS": "2", "NEO_OPEN_QUEUE_TIMEOUT_MS": "500"})
        self.assertEqual((cfg["max_concurrent_opens"], cfg["queue_timeout_ms"]), (2, 500))

    def test_invalid_env_falls_back_with_warning(self):
        cfg = parse_config({"NEO_MAX_CONCURRENT_OPENS": "banana", "NEO_OPEN_QUEUE_TIMEOUT_MS": "-5"})
        self.assertEqual(cfg["max_concurrent_opens"], 3)
        self.assertEqual(cfg["queue_timeout_ms"], 30_000)
        self.assertEqual(len(cfg["warnings"]), 2)

    def test_from_env_gate(self):
        gate = OpenGate.from_env({"NEO_MAX_CONCURRENT_OPENS": "4"})
        self.assertEqual((gate.cap, gate.per_session_limit), (4, 2))

    def test_constructor_validation(self):
        with self.assertRaises(ValueError):
            OpenGate(max_concurrent=-1)
        with self.assertRaises(ValueError):
            OpenGate(per_session_limit=0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
