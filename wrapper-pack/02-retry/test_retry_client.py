"""Smoke tests for retry_client.py with fake shapes + recording sleeper.

No network, no neo, no real waits (scale=0.001). Run:
    python3 -m unittest test_retry_client -v
"""
import asyncio
import unittest

from retry_client import (
    NON_RETRYABLE,
    RETRYABLE,
    SWITCH_SHAPE,
    RetryExhaustedError,
    RetryPolicy,
    arun_with_ladder,
    classify_error,
    run_with_ladder,
)

FAST = RetryPolicy(scale=0.001)  # 5ms/15ms/30ms ladder steps


class FakeSleep:
    def __init__(self):
        self.calls = []

    def __call__(self, seconds):
        self.calls.append(round(seconds, 6))


def flaky(failures, result="ok", error="page_target_changed: t1; retry the call"):
    """Shape failing `failures` times with `error`, then returning result."""
    state = {"n": 0}

    def shape():
        state["n"] += 1
        if state["n"] <= failures:
            raise RuntimeError(error)
        return result

    shape.state = state
    return shape


def always(error):
    def shape():
        raise RuntimeError(error)
    return shape


class ClassifyTest(unittest.TestCase):
    def test_verbatim_retryable_strings(self):
        for msg in (
            "page_target_changed: tab 12 replaced; retry the call",
            "504 Gateway Timeout",
            "run exceeded 60000ms",
            "MCP error -32001: AbortError: This operation was aborted",
        ):
            self.assertEqual(classify_error(RuntimeError(msg)), RETRYABLE, msg)

    def test_unknown_page_switches_shape(self):
        self.assertEqual(
            classify_error(RuntimeError("Unknown page 1375")), SWITCH_SHAPE)

    def test_unrelated_error_non_retryable(self):
        self.assertEqual(
            classify_error(RuntimeError("selector .missing not found")),
            NON_RETRYABLE)

    def test_typed_retryable_false_wins_over_string(self):
        err = RuntimeError("504 Gateway Timeout")
        err.retryable = False
        err.code = "NEO_BUDGET_CAP_EXCEEDED"
        self.assertEqual(classify_error(err), NON_RETRYABLE)

    def test_typed_retryable_true(self):
        err = RuntimeError("whatever upstream said")
        err.retryable = True
        err.code = "NEO_TIMEOUT"
        self.assertEqual(classify_error(err), RETRYABLE)


class LadderTest(unittest.TestCase):
    def test_primary_succeeds_first_try_no_sleep(self):
        sleep = FakeSleep()
        out = run_with_ladder([lambda: "ok"], policy=FAST, sleeper=sleep)
        self.assertEqual(out, "ok")
        self.assertEqual(sleep.calls, [])

    def test_same_shape_retry_once_then_success(self):
        sleep = FakeSleep()
        shape = flaky(1, result="second-try")
        out = run_with_ladder([shape], policy=FAST, sleeper=sleep)
        self.assertEqual(out, "second-try")
        self.assertEqual(shape.state["n"], 2)
        self.assertEqual(sleep.calls, [0.005])  # 5s * 0.001

    def test_switches_shape_after_two_primary_attempts(self):
        sleep = FakeSleep()
        primary = flaky(99)
        fallback = lambda: "via-fallback"  # noqa: E731
        out = run_with_ladder([primary, fallback], policy=FAST, sleeper=sleep)
        self.assertEqual(out, "via-fallback")
        self.assertEqual(primary.state["n"], 2)  # never a 3rd same-shape try
        self.assertEqual(sleep.calls, [0.005, 0.015])

    def test_exhaustion_carries_verbatim_log(self):
        sleep = FakeSleep()
        with self.assertRaises(RetryExhaustedError) as ctx:
            run_with_ladder(
                [always("page_target_changed: a; retry the call"),
                 always("504 Gateway Timeout")],
                policy=FAST, sleeper=sleep)
        err = ctx.exception
        self.assertEqual(len(err.attempts), 3)  # 2 primary + 1 fallback
        self.assertEqual(err.verbatim_errors[0],
                         "page_target_changed: a; retry the call")
        self.assertEqual(sleep.calls, [0.005, 0.015])

    def test_unknown_page_skips_second_primary_attempt(self):
        sleep = FakeSleep()
        primary = flaky(99, error="Unknown page 1375")
        out = run_with_ladder([primary, lambda: "fresh-tab"],
                              policy=FAST, sleeper=sleep)
        self.assertEqual(out, "fresh-tab")
        self.assertEqual(primary.state["n"], 1)  # dead handle: no same-shape retry
        self.assertEqual(sleep.calls, [0.005])

    def test_non_retryable_aborts_immediately_unwrapped(self):
        sleep = FakeSleep()
        boom = RuntimeError("selector .missing not found")
        called = []

        def primary():
            raise boom

        with self.assertRaises(RuntimeError) as ctx:
            run_with_ladder([primary, lambda: called.append(1)],
                            policy=FAST, sleeper=sleep)
        self.assertIs(ctx.exception, boom)  # original identity preserved
        self.assertEqual(sleep.calls, [])
        self.assertEqual(called, [])

    def test_requires_at_least_one_shape(self):
        with self.assertRaises(ValueError):
            run_with_ladder([], policy=FAST, sleeper=FakeSleep())

    def test_jitter_injected_deterministically(self):
        sleep = FakeSleep()
        policy = RetryPolicy(scale=0.001, jitter_s=2.0)
        shape = flaky(1)
        run_with_ladder([shape], policy=policy, sleeper=sleep,
                        jitter_fn=lambda lo, hi: hi)
        self.assertEqual(sleep.calls, [0.007])  # (5 + 2) * 0.001

    def test_async_twin_switches_shape(self):
        calls = []

        async def primary():
            calls.append("p")
            raise RuntimeError("504 Gateway Timeout")

        async def fallback():
            calls.append("f")
            return "async-ok"

        slept = []

        async def fake_sleep(seconds):
            slept.append(round(seconds, 6))

        out = asyncio.run(arun_with_ladder(
            [primary, fallback], policy=FAST, sleeper=fake_sleep))
        self.assertEqual(out, "async-ok")
        self.assertEqual(calls, ["p", "p", "f"])
        self.assertEqual(slept, [0.005, 0.015])


if __name__ == "__main__":
    unittest.main()
