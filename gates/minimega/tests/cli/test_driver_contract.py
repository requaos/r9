#!/usr/bin/env python3
"""Contract pins for DriverContext result binding and fail-closed verdicts."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(REPO))

from gates.minimega.runner.contracts import validate_result  # noqa: E402
from gates.minimega.runner.driver import DriverContext  # noqa: E402


class FakeVenue:
    name = "fake"
    kind = "local"
    native_arch = "aarch64"


class FakeEvidence:
    def __init__(self) -> None:
        self.logs: list[str] = []

    def log(self, message: str) -> None:
        self.logs.append(message)


def make_ctx(assertions: list[dict[str, str]]) -> DriverContext:
    entry = {
        "id": "perm.pair-share",
        "assertions": assertions,
        "benchmarks": [
            {"metric": "latency", "unit": "ms", "target": "<=15", "blocking": False}
        ],
    }
    return DriverContext(
        entry=entry,
        arch="aarch64",
        attempt_id="a1",
        run_id="run1",
        namespace="mm-run1",
        venue=FakeVenue(),
        evidence=FakeEvidence(),
        plan={"nodes": [{"name": "cpu01", "disks": [{"pathTemplate": "disks/{runId}/{node}/root.img"}]}]},
        cc=None,
        repo=REPO,
    )


class DriverContractTests(unittest.TestCase):
    def test_green_requires_every_registered_assertion_and_a_leg(self) -> None:
        ctx = make_ctx([{"id": "A1", "text": "one"}, {"id": "A2", "text": "two"}])
        ctx.assertion("A1", True, "ok")
        result = ctx.finalize()
        self.assertEqual(result["status"], "red")
        self.assertEqual(validate_result(result), [])

        ctx = make_ctx([{"id": "A1", "text": "one"}, {"id": "A2", "text": "two"}])
        ctx.assertion("A1", True, "ok")
        ctx.assertion("A2", True, "ok")
        ctx.leg("precondition", "pass", "ok")
        result = ctx.finalize()
        self.assertEqual(result["status"], "green")
        self.assertEqual(validate_result(result), [])

    def test_zero_assertions_or_zero_legs_is_not_green(self) -> None:
        ctx = make_ctx([{"id": "A1", "text": "one"}])
        ctx.assertion("A1", True, "ok")
        result = ctx.finalize()
        self.assertEqual(result["status"], "red")
        self.assertEqual(validate_result(result), [])

        ctx = make_ctx([])
        ctx.leg("precondition", "pass", "ok")
        result = ctx.finalize()
        self.assertEqual(result["status"], "red")
        self.assertEqual(validate_result(result), [])

    def test_blocked_assertion_names_blocker(self) -> None:
        ctx = make_ctx([{"id": "A1", "text": "one"}])
        ctx.blocked("A1", "capability_missing:/dev/vm/clone")
        ctx.leg("precondition", "blocked", "capability_missing:/dev/vm/clone")
        result = ctx.finalize()
        self.assertEqual(result["status"], "blocked")
        self.assertTrue_blocker(result)

    def assertTrue_blocker(self, result: dict) -> None:
        self.assertEqual(validate_result(result), [])
        self.assertIsNotNone(result["blocker"])
        self.assertTrue(result["blocker"]["name"])

    def test_benchmark_is_separate_from_functional_verdict(self) -> None:
        ctx = make_ctx([{"id": "A1", "text": "one"}])
        ctx.assertion("A1", True, "ok")
        ctx.leg("precondition", "pass", "ok")
        ctx.benchmark("latency", "ms", "<=15", 99.0, approved=False, status="fail")
        result = ctx.finalize()
        self.assertEqual(result["status"], "green")
        self.assertEqual(result["benchmarks"][0]["status"], "fail")
        self.assertFalse(result["benchmarks"][0]["venueBudgetApproved"])
        self.assertEqual(validate_result(result), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
