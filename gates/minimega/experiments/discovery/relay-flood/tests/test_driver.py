#!/usr/bin/env python3
"""Stdlib-only host unit tests for the disc.relay-flood driver.

Run from the repository root:
    python3 gates/minimega/experiments/discovery/relay-flood/tests/test_driver.py
"""

from __future__ import annotations

import importlib.util
import shlex
import sys
import unittest
from dataclasses import dataclass
from pathlib import Path

RELAY_DIR = Path(__file__).resolve().parents[1]
REPO_ROOT = Path(__file__).resolve().parents[6]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from gates.minimega.guest import api as guest_api  # noqa: E402
from gates.minimega.runner.contracts import validate_result  # noqa: E402
from gates.minimega.runner.driver import DriverContext  # noqa: E402

_SPEC = importlib.util.spec_from_file_location("relay_flood_driver", RELAY_DIR / "driver.py")
assert _SPEC is not None and _SPEC.loader is not None
driver = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(driver)

EXPECTED_NODES = ["cpu01", "cpu02", "cpu03", "cpu04"]
EXPECTED_ROLES = {"cpu01": "A", "cpu02": "B", "cpu03": "C", "cpu04": "D"}
EXPECTED_LINKS = {"cpu01": "1", "cpu02": "2", "cpu03": "2", "cpu04": "1"}


class FakeVenue:
    name = "fake-venue"
    kind = "local"
    native_arch = "x86_64"
    _capabilities = ["native-minimega", "native-cc", "kvm"]


class FakeEvidence:
    def __init__(self) -> None:
        self.logs: list[str] = []

    def log(self, message: str) -> None:
        self.logs.append(message)


@dataclass
class FakeExecResult:
    exit_code: int
    stdout: str = ""
    stderr: str = ""


class FakeBoundCc:
    def __init__(self, owner: "FakeCc", node: str):
        self.owner = owner
        self.node = node

    def exec(self, command: str) -> FakeExecResult:
        self.owner.exec_calls.append((self.node, command))
        if self.owner.exec_error is not None:
            exc = self.owner.exec_error
            if isinstance(exc, dict):
                exc = exc.get(self.node)
            if exc is not None:
                raise exc
        return self.owner.handler(self.node, command)

    def stage_file(self, rel_path: str, data: bytes | bytearray | str) -> str:
        payload = bytes(data) if isinstance(data, (bytes, bytearray)) else data.encode("utf-8")
        self.owner.staged.setdefault(self.node, []).append((rel_path, payload))
        return f"/tmp/miniccc/files/{rel_path}"

    def recv_file(self, guest_path: str) -> bytes | str:
        self.owner.recv_calls.append((self.node, guest_path))
        if self.owner.recv_handler is None:
            raise FileNotFoundError(guest_path)
        return self.owner.recv_handler(self.node, guest_path)


class FakeCc:
    def __init__(
        self,
        handler=None,
        *,
        recv_handler=None,
        exec_error=None,
        for_node_error=None,
    ):
        self.handler = handler or fail_markers_handler
        self.recv_handler = recv_handler
        self.exec_error = exec_error
        self.for_node_error = for_node_error
        self.for_node_calls: list[str] = []
        self.exec_calls: list[tuple[str, str]] = []
        self.recv_calls: list[tuple[str, str]] = []
        self.staged: dict[str, list[tuple[str, bytes]]] = {}

    def for_node(self, node: str) -> FakeBoundCc:
        self.for_node_calls.append(node)
        if self.for_node_error is not None:
            exc = self.for_node_error
            if isinstance(exc, dict):
                exc = exc.get(node)
            if exc is not None:
                raise exc
        return FakeBoundCc(self, node)


def fail_markers_handler(node: str, command: str) -> FakeExecResult:
    return FakeExecResult(
        1,
        f"MMASSERT1 A1 FAIL missing-required-leg:beacon:{node}\n"
        f"MMASSERT1 A2 FAIL missing-required-leg:beacon:{node}\n"
        "MMRESULT1 FAIL\n",
    )


def pass_markers_handler(node: str, command: str) -> FakeExecResult:
    return FakeExecResult(
        0,
        "MMASSERT1 A1 PASS four-node relay hop limit honored\n"
        "MMASSERT1 A2 PASS duplicate beacons suppressed no loops\n"
        "MMRESULT1 PASS\n",
    )


def markers_handler(a1: str, a2: str, result: str = "FAIL", exit_code: int = 1):
    def handler(node: str, command: str) -> FakeExecResult:
        return FakeExecResult(
            exit_code,
            f"MMASSERT1 {a1}\nMMASSERT1 {a2}\nMMRESULT1 {result}\n",
        )

    return handler


def make_entry(**overrides):
    entry = {
        "id": "disc.relay-flood",
        "assertions": [
            {"id": "A1", "text": "Four-node A-B-C-D relay honors the hop limit."},
            {"id": "A2", "text": "Duplicate beacons are suppressed and no forwarding loops form."},
        ],
        "topology": "relay-4",
        "requiredNodes": ["cpu01", "cpu02", "cpu03", "cpu04"],
        "timeoutSec": 600,
        "benchmarks": [],
    }
    entry.update(overrides)
    return entry


def make_plan():
    return {
        "topology": "relay-4",
        "nodes": [
            {"name": "cpu01", "networks": [{"vlanId": 121, "role": "relay-ab"}]},
            {
                "name": "cpu02",
                "networks": [
                    {"vlanId": 121, "role": "relay-ab"},
                    {"vlanId": 122, "role": "relay-bc"},
                ],
            },
            {
                "name": "cpu03",
                "networks": [
                    {"vlanId": 122, "role": "relay-bc"},
                    {"vlanId": 123, "role": "relay-cd"},
                ],
            },
            {"name": "cpu04", "networks": [{"vlanId": 123, "role": "relay-cd"}]},
        ],
    }


def run_driver(cc, *, entry=None, plan=None):
    evidence = FakeEvidence()
    ctx = DriverContext(
        entry=entry or make_entry(),
        arch="x86_64",
        attempt_id="attempt-1",
        run_id="run-1",
        namespace="mm-relay-test",
        venue=FakeVenue(),
        evidence=evidence,
        plan=plan or make_plan(),
        cc=cc,
        repo=REPO_ROOT,
    )
    driver.run(ctx)
    result = ctx.finalize(default_namespace="mm-relay-test")
    return ctx, result, evidence


def assertions_by_id(result):
    return {item["id"]: item for item in result["functional"]["assertions"]}


def legs_by_name(result):
    return {item["name"]: item for item in result["requiredLegs"]}


class RelayFloodDriverTests(unittest.TestCase):
    def test_default_probe_executes_all_four_nodes_and_fails_closed(self) -> None:
        cc = FakeCc()
        _ctx, result, _evidence = run_driver(cc)
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "red")
        self.assertFalse(result["functional"]["passed"])
        assertions = assertions_by_id(result)
        self.assertEqual(set(assertions), {"A1", "A2"})
        for aid in ("A1", "A2"):
            self.assertEqual(assertions[aid]["status"], "fail")
            self.assertIn("missing-required-leg", assertions[aid]["detail"])
        self.assertEqual(cc.for_node_calls, EXPECTED_NODES)
        self.assertEqual([node for node, _ in cc.exec_calls], EXPECTED_NODES)
        for node, command in cc.exec_calls:
            argv = shlex.split(command)
            self.assertEqual(argv[0], "/bin/rc")
            self.assertEqual(argv[1], "/tmp/miniccc/files/scripts/relay_flood_probe.rc")
            self.assertEqual(
                argv[2:],
                [
                    node,
                    EXPECTED_ROLES[node],
                    "3",
                    "60",
                    "cpu03",
                    "0x0004",
                    "208",
                    "144",
                    "239.9.9.9!9999",
                    "lab.r9",
                    EXPECTED_LINKS[node],
                ],
            )
        probe_bytes = (RELAY_DIR / "probe.rc").read_bytes()
        lib_bytes = guest_api.guest_lib_path().read_bytes()
        for node in EXPECTED_NODES:
            staged = dict(cc.staged[node])
            self.assertEqual(staged["lib/minimega-guest-api.rc"], lib_bytes)
            self.assertEqual(staged["scripts/relay_flood_probe.rc"], probe_bytes)
        legs = legs_by_name(result)
        self.assertEqual(legs["registry"]["status"], "pass")
        self.assertEqual(legs["fixture"]["status"], "pass")
        self.assertEqual(legs["topology"]["status"], "pass")
        self.assertEqual(legs["cleanup"]["status"], "pass")
        for node in EXPECTED_NODES:
            self.assertEqual(legs[f"guest.{node}"]["status"], "fail")
            self.assertIn("bind-error", legs[f"guest.{node}"]["detail"])

    def test_all_nodes_with_exact_pass_markers_can_pass(self) -> None:
        cc = FakeCc(pass_markers_handler)
        _ctx, result, _evidence = run_driver(cc)
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "green")
        self.assertTrue(result["functional"]["passed"])
        assertions = assertions_by_id(result)
        self.assertEqual([item["id"] for item in result["functional"]["assertions"]], ["A1", "A2"])
        for aid in ("A1", "A2"):
            self.assertEqual(assertions[aid]["status"], "pass")
        legs = legs_by_name(result)
        for node in EXPECTED_NODES:
            self.assertEqual(legs[f"guest.{node}"]["status"], "pass")

    def test_guest_marker_failures_fail_closed_for_both_assertions(self) -> None:
        cc = FakeCc(markers_handler("A1 FAIL probe-unimplemented:M2.3:A1:test", "A2 FAIL probe-unimplemented:M2.3:A2:test"))
        _ctx, result, _evidence = run_driver(cc)
        self.assertEqual(result["status"], "red")
        assertions = assertions_by_id(result)
        self.assertEqual(assertions["A1"]["status"], "fail")
        self.assertIn("probe-unimplemented:M2.3:A1:test", assertions["A1"]["detail"])
        self.assertEqual(assertions["A2"]["status"], "fail")
        self.assertIn("probe-unimplemented:M2.3:A2:test", assertions["A2"]["detail"])
        self.assertFalse(result["functional"]["passed"])

        partial_cc = FakeCc(
            markers_handler("A1 FAIL probe-unimplemented:M2.3:A1:test", "A2 PASS partial")
        )
        _partial_ctx, partial_result, _partial_evidence = run_driver(partial_cc)
        self.assertEqual(partial_result["status"], "red")
        partial_assertions = assertions_by_id(partial_result)
        self.assertEqual(partial_assertions["A1"]["status"], "fail")
        self.assertIn("probe-unimplemented:M2.3:A1:test", partial_assertions["A1"]["detail"])
        self.assertEqual(partial_assertions["A2"]["status"], "fail")
        self.assertIn("bind-error:failed-assertion", partial_assertions["A2"]["detail"])

    def test_one_failing_node_fails_the_global_assertions(self) -> None:
        def handler(node: str, command: str) -> FakeExecResult:
            if node == "cpu03":
                return markers_handler(
                    "A1 FAIL probe-unimplemented:M2.3:A1:cpu03",
                    "A2 FAIL probe-unimplemented:M2.3:A2:cpu03",
                )(node, command)
            return pass_markers_handler(node, command)

        cc = FakeCc(handler)
        _ctx, result, _evidence = run_driver(cc)
        self.assertEqual(result["status"], "red")
        assertions = assertions_by_id(result)
        self.assertEqual(assertions["A1"]["status"], "fail")
        self.assertIn("cpu03", assertions["A1"]["detail"])
        self.assertEqual(assertions["A2"]["status"], "fail")
        self.assertIn("cpu03", assertions["A2"]["detail"])
        legs = legs_by_name(result)
        self.assertEqual(legs["guest.cpu03"]["status"], "fail")
        self.assertEqual(legs["guest.cpu01"]["status"], "pass")

    def test_unexpected_or_missing_expected_ids_fail_closed(self) -> None:
        cases = [
            (
                "unexpected-id",
                lambda node, command: FakeExecResult(
                    0, "MMASSERT1 A1 PASS ok\nMMASSERT1 A3 PASS extra\nMMRESULT1 PASS\n"
                ),
                "missing-expected-assertion",
            ),
            (
                "missing-id",
                lambda node, command: FakeExecResult(
                    0, "MMASSERT1 A1 PASS ok\nMMRESULT1 PASS\n"
                ),
                "missing-expected-assertion",
            ),
            (
                "failed-result-marker",
                lambda node, command: FakeExecResult(
                    1,
                    "MMASSERT1 A1 PASS ok\nMMASSERT1 A2 PASS ok\nMMRESULT1 FAIL\n",
                ),
                "failed-result-marker",
            ),
        ]
        for label, handler, expected_code in cases:
            with self.subTest(label=label):
                cc = FakeCc(handler)
                _ctx, result, _evidence = run_driver(cc)
                self.assertEqual(result["status"], "red")
                assertions = assertions_by_id(result)
                for aid in ("A1", "A2"):
                    self.assertEqual(assertions[aid]["status"], "fail")
                    self.assertIn(expected_code, assertions[aid]["detail"])

    def test_empty_and_malformed_markers_fail_closed(self) -> None:
        cases = [
            ("empty-markers", FakeExecResult(0, "", ""), "empty-markers"),
            (
                "malformed-marker",
                FakeExecResult(0, "MMASSERT1 A1 MAYBE bad\nMMRESULT1 PASS\n", ""),
                "invalid-assertion-status",
            ),
            (
                "unknown-marker",
                FakeExecResult(0, "MMSKIP1 A1 skip\nMMRESULT1 PASS\n", ""),
                "unknown-marker",
            ),
        ]
        for label, response, expected_code in cases:
            with self.subTest(label=label):
                cc = FakeCc(lambda node, command, response=response: response)
                _ctx, result, _evidence = run_driver(cc)
                self.assertEqual(result["status"], "red")
                assertions = assertions_by_id(result)
                for aid in ("A1", "A2"):
                    self.assertEqual(assertions[aid]["status"], "fail")
                    self.assertIn(expected_code, assertions[aid]["detail"])
                legs = legs_by_name(result)
                for node in EXPECTED_NODES:
                    self.assertEqual(legs[f"guest.{node}"]["status"], "fail")

    def test_transport_and_for_node_exceptions_are_handled_and_cleanup_reported(self) -> None:
        cc = FakeCc(pass_markers_handler, exec_error={"cpu02": RuntimeError("transport-down")})
        _ctx, result, evidence = run_driver(cc)
        self.assertEqual(result["status"], "red")
        assertions = assertions_by_id(result)
        for aid in ("A1", "A2"):
            self.assertEqual(assertions[aid]["status"], "fail")
            self.assertIn("cpu02", assertions[aid]["detail"])
            self.assertIn("exec-failed", assertions[aid]["detail"])
        self.assertEqual(cc.for_node_calls, EXPECTED_NODES)
        legs = legs_by_name(result)
        self.assertEqual(legs["guest.cpu02"]["status"], "fail")
        self.assertEqual(legs["guest.cpu04"]["status"], "pass")
        self.assertEqual(legs["cleanup"]["status"], "pass")
        self.assertTrue(evidence.logs)

        cc2 = FakeCc(pass_markers_handler, for_node_error={"cpu03": OSError("cc-down")})
        _ctx2, result2, _evidence2 = run_driver(cc2)
        self.assertEqual(result2["status"], "red")
        assertions2 = assertions_by_id(result2)
        for aid in ("A1", "A2"):
            self.assertEqual(assertions2[aid]["status"], "fail")
            self.assertIn("cpu03", assertions2[aid]["detail"])
            self.assertIn("cc-down", assertions2[aid]["detail"])
        self.assertEqual(cc2.for_node_calls, EXPECTED_NODES)

    def test_secrets_and_large_payloads_are_redacted_and_bounded(self) -> None:
        long_detail = "x" * 1200
        handler = markers_handler(
            "A1 FAIL token=supersecretvalue123:probe-unimplemented:M2.3:A1",
            f"A2 FAIL {long_detail}",
        )
        cc = FakeCc(handler)
        _ctx, result, _evidence = run_driver(cc)
        self.assertEqual(result["status"], "red")
        assertions = assertions_by_id(result)
        self.assertNotIn("supersecretvalue123", assertions["A1"]["detail"])
        self.assertIn("[redacted]", assertions["A1"]["detail"])
        for aid in ("A1", "A2"):
            self.assertLessEqual(len(assertions[aid]["detail"]), driver.MAX_DETAIL)

        secret_cc = FakeCc(
            markers_handler(
                "A1 FAIL !priv=deadbeefdeadbeefdeadbeefdeadbeef",
                "A2 FAIL probe-unimplemented:M2.3:A2",
            )
        )
        _ctx2, result2, _evidence2 = run_driver(secret_cc)
        self.assertEqual(result2["status"], "red")
        assertions2 = assertions_by_id(result2)
        for aid in ("A1", "A2"):
            self.assertEqual(assertions2[aid]["status"], "fail")
            self.assertNotIn("deadbeefdeadbeefdeadbeefdeadbeef", assertions2[aid]["detail"])
            self.assertIn("secret-leaked", assertions2[aid]["detail"])

    def test_registry_and_plan_mismatches_fail_before_guest_execution(self) -> None:
        cc = FakeCc()
        _ctx, result, _evidence = run_driver(
            cc,
            entry=make_entry(requiredNodes=["cpu01", "cpu02", "cpu03"]),
        )
        self.assertEqual(result["status"], "red")
        self.assertEqual(cc.for_node_calls, [])
        self.assertIn("registry-mismatch", assertions_by_id(result)["A1"]["detail"])
        legs = legs_by_name(result)
        for node in EXPECTED_NODES:
            self.assertEqual(legs[f"guest.{node}"]["status"], "fail")
            self.assertIn("preflight-failed", legs[f"guest.{node}"]["detail"])

        bad_plan = make_plan()
        bad_plan["nodes"][2]["networks"] = [{"vlanId": 121, "role": "relay-ab"}]
        cc2 = FakeCc()
        _ctx2, result2, _evidence2 = run_driver(cc2, plan=bad_plan)
        self.assertEqual(result2["status"], "red")
        self.assertEqual(cc2.for_node_calls, [])
        self.assertIn("plan-mismatch", assertions_by_id(result2)["A1"]["detail"])
        self.assertIn("cpu03", assertions_by_id(result2)["A1"]["detail"])

        cc3 = FakeCc()
        bad_entry = make_entry()
        bad_entry["assertions"] = [{"id": "A1", "text": "only one"}]
        _ctx3, result3, _evidence3 = run_driver(cc3, entry=bad_entry)
        self.assertEqual(result3["status"], "red")
        self.assertEqual(cc3.for_node_calls, [])
        self.assertIn("registry-mismatch", assertions_by_id(result3)["A1"]["detail"])

    def test_probe_script_contract_never_claims_pass_or_skips(self) -> None:
        source = (RELAY_DIR / "probe.rc").read_text(encoding="utf-8")
        self.assertTrue(source.startswith("#!/bin/rc\n"))
        self.assertIn(". /tmp/miniccc/files/lib/minimega-guest-api.rc", source)
        self.assertIn("mm_init disc.relay-flood", source)
        self.assertIn("mmfinish", source)
        self.assertEqual(source.count("{"), source.count("}"))
        self.assertNotIn("MMASSERT1", source)
        self.assertNotIn("MMRESULT1", source)
        self.assertNotIn("mmpass", source)
        self.assertNotIn("SKIP", source.upper())
        self.assertNotIn("mmrequire_leg", source)
        for token in (
            "missing-required-leg",
            "probe-unimplemented:M2.3:A1",
            "probe-unimplemented:M2.3:A2",
            "hop_limit",
            "duplicate_loops",
            "cpu03",
            "0x0004",
            "208",
            "144",
            "239.9.9.9!9999",
            "/bin/beacon",
            "/bin/discover",
            "/bin/factotum",
            "/mnt/factotum/ctl",
            "/net/udp/clone",
        ):
            self.assertIn(token, source)
        self.assertIn("exit 1", source)


if __name__ == "__main__":
    unittest.main(verbosity=2)
