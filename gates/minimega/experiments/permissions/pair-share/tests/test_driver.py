#!/usr/bin/env python3
"""Offline host tests for the perm.pair-share driver (stdlib only)."""

from __future__ import annotations

import importlib.util
import json
import sys
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True

TEST_DIR = Path(__file__).resolve().parent
PAIR_DIR = TEST_DIR.parent
MINIMEGA_DIR = PAIR_DIR.parents[2]
REPO_ROOT = PAIR_DIR.parents[4]
for entry in (str(REPO_ROOT), str(MINIMEGA_DIR)):
    if entry not in sys.path:
        sys.path.insert(0, entry)


def _load_driver():
    path = PAIR_DIR / "driver.py"
    spec = importlib.util.spec_from_file_location("minimega_pair_share_driver_test", path)
    if spec is None or spec.loader is None:
        raise ImportError(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


driver = _load_driver()

from gates.minimega.runner.contracts import validate_result  # noqa: E402
from gates.minimega.runner.driver import DriverContext  # noqa: E402

PAYLOAD = "Confidential_AB_Payload_9481"
DEFAULT_RESULT_PATH = "/tmp/minimega-guest-results/perm.pair-share.jsonl"
NODES = ["fossil01", "cpu01", "cpu02", "cpu03", "cpu05"]
NODE_ROLES = {
    "fossil01": "fossil",
    "cpu01": "larry",
    "cpu02": "curly",
    "cpu03": "moe",
    "cpu05": "eve",
}
ROLE_ASSERTIONS = {
    "larry": ["A1"],
    "curly": ["A1"],
    "moe": ["A2", "A3"],
    "eve": ["A2", "A3"],
}
FOSSIL_LEGS = [
    "leg.rc",
    "leg.node-identity",
    "leg.tmp-writable",
    "leg.mesh-network",
    "leg.mesh-identity",
    "leg.domctl",
    "leg.fossilsrv",
    "leg.policy-source",
    "leg.policy-compile",
]
PERSONA_LEGS = [
    "leg.rc",
    "leg.node-identity",
    "leg.tmp-writable",
    "leg.mesh-network",
    "leg.mesh-identity",
    "leg.9p-client",
]


class FakeVenue:
    name = "fake-native"
    kind = "local"
    native_arch = "aarch64"
    _capabilities = ["native-minimega", "native-cc", "kvm"]


class FakeEvidence:
    def __init__(self) -> None:
        self.logs: list[str] = []

    def log(self, message: str) -> None:
        self.logs.append(message)


class FakeBoundNode:
    def __init__(self, client: "FakeCc", node: str):
        self.client = client
        self.node = node
        self.staged: dict[str, bytes] = {}

    def stage_file(self, rel_path: str, data: bytes | bytearray | str) -> None:
        if self.client.stage_error is not None:
            raise self.client.stage_error
        if isinstance(data, str):
            payload = data.encode("utf-8")
        else:
            payload = bytes(data)
        self.staged[rel_path] = payload

    def exec(self, command: str):
        self.client.exec_calls.append((self.node, command))
        error = self.client.exec_errors.get(self.node)
        if error is not None:
            raise error
        responder = self.client.responders.get(self.node)
        if callable(responder):
            return responder(self, command)
        if responder is not None:
            return responder
        return self.client.default_response

    def recv_file(self, guest_path: str):
        self.client.recv_calls.append((self.node, guest_path))
        error = self.client.recv_errors.get(self.node)
        if error is not None:
            raise error
        files = self.client.result_files.get(self.node, {})
        if guest_path in files:
            return files[guest_path]
        raise FileNotFoundError(guest_path)


class FakeCc:
    def __init__(
        self,
        responders: dict[str, object] | None = None,
        *,
        result_files: dict[str, dict[str, str]] | None = None,
        exec_errors: dict[str, Exception] | None = None,
        recv_errors: dict[str, Exception] | None = None,
        for_node_errors: dict[str, Exception] | None = None,
        stage_error: Exception | None = None,
    ):
        self.responders = dict(responders or {})
        self.result_files = {k: dict(v) for k, v in (result_files or {}).items()}
        self.exec_errors = dict(exec_errors or {})
        self.recv_errors = dict(recv_errors or {})
        self.for_node_errors = dict(for_node_errors or {})
        self.stage_error = stage_error
        self.default_response = (0, "MMASSERT1 api.no-assertions FAIL zero-assertions-recorded\nMMRESULT1 FAIL\n", "")
        self.exec_calls: list[tuple[str, str]] = []
        self.recv_calls: list[tuple[str, str]] = []
        self.bound: dict[str, FakeBoundNode] = {}

    def for_node(self, node: str) -> FakeBoundNode:
        if node in self.for_node_errors:
            raise self.for_node_errors[node]
        if node not in self.bound:
            self.bound[node] = FakeBoundNode(self, node)
        return self.bound[node]


def marker_lines(legs: list[str], assertions: dict[str, tuple[str, str]], result: str = "PASS") -> str:
    lines = []
    for leg in legs:
        lines.append(f"MMASSERT1 {leg} PASS required-leg-present:{leg}")
    for aid, (status, detail) in assertions.items():
        lines.append(f"MMASSERT1 {aid} {status} {detail}")
    lines.append(f"MMRESULT1 {result}")
    return "\n".join(lines) + "\n"


def passing_responders() -> dict[str, object]:
    responders: dict[str, object] = {}
    for node in NODES:
        role = NODE_ROLES[node]
        if role == "fossil":
            responders[node] = (0, marker_lines(FOSSIL_LEGS, {}), "")
        else:
            assertions = {aid: ("PASS", f"{role}-probe-ok:{aid}") for aid in ROLE_ASSERTIONS[role]}
            responders[node] = (0, marker_lines(PERSONA_LEGS, assertions), "")
    return responders


def result_file_records(
    legs: list[str], assertions: dict[str, tuple[str, str]]
) -> str:
    version = "minimega.guest-result.v1"
    records = []
    for leg in legs:
        records.append(
            {
                "schemaVersion": version,
                "kind": "assertion",
                "id": leg,
                "status": "pass",
                "detail": f"required-leg-present:{leg}",
            }
        )
    for aid, (status, detail) in assertions.items():
        records.append(
            {
                "schemaVersion": version,
                "kind": "assertion",
                "id": aid,
                "status": status.lower(),
                "detail": detail,
            }
        )
    records.append({"schemaVersion": version, "kind": "result", "status": "pass"})
    return "\n".join(json.dumps(record) for record in records) + "\n"


def make_ctx(
    cc: object,
    *,
    assertions: list[str] | None = None,
    required_nodes: list[str] | None = None,
    plan_nodes: list[str] | None = None,
    topology: str = "mesh-13",
    entry_topology: str = "mesh-13",
) -> DriverContext:
    assertion_ids = list(assertions or ["A1", "A2", "A3"])
    entry = {
        "id": "perm.pair-share",
        "assertions": [{"id": aid, "text": aid} for aid in assertion_ids],
        "requiredNodes": list(required_nodes if required_nodes is not None else NODES),
        "topology": entry_topology,
        "benchmarks": [],
    }
    nodes = list(plan_nodes if plan_nodes is not None else NODES)
    plan = {
        "schemaVersion": "minimega.rendered-plan.v1",
        "experimentId": "perm.pair-share",
        "arch": "aarch64",
        "topology": topology,
        "topologyProfiles": ["mesh-13"],
        "namespaceTemplate": "mm-{runId}",
        "renderPath": "topology.mm",
        "nodes": [
            {
                "name": name,
                "role": "fossil" if name == "fossil01" else "cpu",
                "arch": "aarch64",
                "disks": [
                    {
                        "pathTemplate": f"disks/{{runId}}/{name}/root.img",
                        "sizeMiB": 1024,
                        "writable": True,
                        "unique": True,
                        "role": "root",
                    }
                ],
            }
            for name in nodes
        ],
        "teardown": {
            "namespaceScopedOnly": True,
            "globalClearAllowed": False,
            "cleanupCommands": ["clear namespace {namespace}"],
        },
    }
    return DriverContext(
        entry=entry,
        arch="aarch64",
        attempt_id="a1",
        run_id="run-1",
        namespace="mm-pair-share-run-1",
        venue=FakeVenue(),
        evidence=FakeEvidence(),
        plan=plan,
        cc=cc,
        repo=REPO_ROOT,
    )


class PairShareDriverTests(unittest.TestCase):
    def test_success_binds_every_assertion_and_required_leg_with_real_markers(self) -> None:
        cc = FakeCc(passing_responders())
        ctx = make_ctx(cc)
        driver.run(ctx)
        result = ctx.finalize()
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "green")
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertEqual(set(by_id), {"A1", "A2", "A3"})
        for aid in ("A1", "A2", "A3"):
            self.assertEqual(by_id[aid]["status"], "pass")
        leg_names = {leg["name"] for leg in result["requiredLegs"]}
        for node in NODES:
            role = NODE_ROLES[node]
            legs = FOSSIL_LEGS if role == "fossil" else PERSONA_LEGS
            for marker in legs:
                short = marker[4:]
                self.assertIn(f"{node}.{short}", leg_names)
        self.assertTrue(all(leg["status"] == "pass" for leg in result["requiredLegs"]))
        self.assertEqual({node for node, _ in cc.exec_calls}, set(NODES))
        for node in NODES:
            bound = cc.bound[node]
            self.assertIn("lib/minimega-guest-api.rc", bound.staged)
            self.assertEqual(
                bound.staged["lib/minimega-guest-api.rc"],
                (MINIMEGA_DIR / "guest" / "lib.rc").read_bytes(),
            )
        policy = driver.fixtures.load_policy_source("pair_share").encode("utf-8")
        self.assertEqual(cc.bound["fossil01"].staged["policies/pair_share.nix"], policy)
        groups = driver.fixtures.load_groups()["groups"]
        mask = groups["pair_ab"]["mask"]
        personas = driver.fixtures.load_personas()["personas"]
        for role in ("larry", "curly", "moe", "eve"):
            node = personas[role]["primaryNode"]
            script = cc.bound[node].staged[f"scripts/pair_share_{role}.rc"].decode("utf-8")
            self.assertIn(f"attach native:{personas[role]['uid']}", script)
            self.assertIn(mask, script)
        serialized = json.dumps(result)
        self.assertNotIn(PAYLOAD, serialized)
        for log in ctx.evidence.logs:
            self.assertNotIn(PAYLOAD, log)

    def test_guest_failed_assertion_is_reported_as_fail_not_green(self) -> None:
        responders = passing_responders()
        assertions = {
            "A2": ("FAIL", "probe-failed:moe-walk-allowed:persona=moe"),
            "A3": ("PASS", "moe-no-leak-ok"),
        }
        responders["cpu03"] = (0, marker_lines(PERSONA_LEGS, assertions, result="FAIL"), "")
        cc = FakeCc(responders)
        ctx = make_ctx(cc)
        driver.run(ctx)
        result = ctx.finalize()
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "red")
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertEqual(set(by_id), {"A1", "A2", "A3"})
        self.assertEqual(by_id["A1"]["status"], "pass")
        self.assertEqual(by_id["A2"]["status"], "fail")
        self.assertIn("probe-failed:moe-walk-allowed", by_id["A2"]["detail"])
        self.assertEqual(by_id["A3"]["status"], "pass")
        self.assertIsNone(result["blocker"])

    def test_missing_required_leg_is_named_blocker_and_never_green(self) -> None:
        responders = passing_responders()
        missing_detail = "missing-required-leg:9p-client:/bin/9pcon:/bin/auxtools"
        for node in ("cpu03", "cpu05"):
            role = NODE_ROLES[node]
            assertions = {
                aid: (
                    "FAIL",
                    f"probe-unimplemented:missing-required-leg:9p-client:persona={role}:pair_ab=0x0004",
                )
                for aid in ROLE_ASSERTIONS[role]
            }
            lines = []
            for marker in PERSONA_LEGS:
                if marker == "leg.9p-client":
                    lines.append(f"MMASSERT1 {marker} FAIL {missing_detail}")
                else:
                    lines.append(f"MMASSERT1 {marker} PASS required-leg-present:{marker}")
            for aid, (status, detail) in assertions.items():
                lines.append(f"MMASSERT1 {aid} {status} {detail}")
            lines.append("MMRESULT1 FAIL")
            responders[node] = (0, "\n".join(lines) + "\n", "")
        cc = FakeCc(responders)
        ctx = make_ctx(cc)
        driver.run(ctx)
        result = ctx.finalize()
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "blocked")
        self.assertIsNotNone(result["blocker"])
        self.assertEqual(result["blocker"]["name"], "missing-required-leg")
        self.assertIn("9p-client", result["blocker"]["reason"])
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertEqual(by_id["A1"]["status"], "pass")
        self.assertEqual(by_id["A2"]["status"], "blocked")
        self.assertEqual(by_id["A3"]["status"], "blocked")
        self.assertIn("probe-unimplemented:missing-required-leg:9p-client", by_id["A2"]["detail"])
        self.assertTrue(any("missing-required-leg:9p-client" in item for item in result["limitations"]))

    def test_role_assertion_pass_is_downgraded_when_its_required_leg_is_blocked(self) -> None:
        responders = passing_responders()
        assertions = {aid: ("PASS", f"moe-probe-ok:{aid}") for aid in ("A2", "A3")}
        lines = []
        for marker in PERSONA_LEGS:
            if marker == "leg.mesh-network":
                lines.append("MMASSERT1 leg.mesh-network FAIL missing-required-leg:mesh-network:/net/ipifc")
            else:
                lines.append(f"MMASSERT1 {marker} PASS ok:{marker}")
        for aid, (status, detail) in assertions.items():
            lines.append(f"MMASSERT1 {aid} {status} {detail}")
        lines.append("MMRESULT1 FAIL")
        responders["cpu03"] = (0, "\n".join(lines) + "\n", "")
        cc = FakeCc(responders)
        ctx = make_ctx(cc)
        driver.run(ctx)
        result = ctx.finalize()
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "blocked")
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertEqual(by_id["A2"]["status"], "blocked")
        self.assertIn("required-leg-not-satisfied:", by_id["A2"]["detail"])
        self.assertEqual(by_id["A3"]["status"], "blocked")

    def test_secret_leak_fails_closed_without_echoing_payload(self) -> None:
        leak_cases = [
            (
                "stdout",
                {**passing_responders(), "cpu05": (0, f"leak {PAYLOAD}\n" + marker_lines(PERSONA_LEGS, {"A2": ("PASS", "ok"), "A3": ("PASS", "ok")}), "")},
            ),
            (
                "marker-detail",
                {**passing_responders(), "cpu05": (0, marker_lines(PERSONA_LEGS, {"A2": ("PASS", f"saw {PAYLOAD}"), "A3": ("PASS", "ok")}), "")},
            ),
        ]
        for label, responders in leak_cases:
            with self.subTest(label=label):
                cc = FakeCc(responders)
                ctx = make_ctx(cc)
                driver.run(ctx)
                result = ctx.finalize()
                self.assertEqual(validate_result(result), [])
                self.assertEqual(result["status"], "red")
                by_id = {item["id"]: item for item in result["functional"]["assertions"]}
                self.assertEqual(by_id["A2"]["status"], "fail")
                self.assertEqual(by_id["A3"]["status"], "fail")
                self.assertIn("secret-leaked", by_id["A2"]["detail"])
                serialized = json.dumps(result)
                self.assertNotIn(PAYLOAD, serialized)
                for log in ctx.evidence.logs:
                    self.assertNotIn(PAYLOAD, log)

    def test_secret_leak_in_result_file_fallback_fails_closed(self) -> None:
        responders = passing_responders()
        responders["cpu05"] = (0, "booting probe without stdout markers\n", "")
        assertions = {
            "A2": ("PASS", f"leak {PAYLOAD}"),
            "A3": ("PASS", "ok"),
        }
        records = result_file_records(PERSONA_LEGS, assertions)
        cc = FakeCc(responders, result_files={"cpu05": {DEFAULT_RESULT_PATH: records}})
        ctx = make_ctx(cc)
        driver.run(ctx)
        result = ctx.finalize()
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "red")
        self.assertNotIn(PAYLOAD, json.dumps(result))
        self.assertIn("secret-leaked", json.dumps(result["functional"]["assertions"]))

    def test_transport_exceptions_do_not_escape_and_report_all_ids(self) -> None:
        responders = passing_responders()
        cc = FakeCc(responders, exec_errors={"cpu03": RuntimeError("cc down")})
        ctx = make_ctx(cc)
        driver.run(ctx)
        result = ctx.finalize()
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "red")
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertEqual(set(by_id), {"A1", "A2", "A3"})
        self.assertEqual(by_id["A2"]["status"], "fail")
        self.assertIn("exec-failed", by_id["A2"]["detail"])
        self.assertTrue(result["requiredLegs"])
        self.assertIn("cpu03.rc", {leg["name"] for leg in result["requiredLegs"]})

    def test_missing_for_node_adapter_fails_closed_for_every_assertion(self) -> None:
        cc = object()
        ctx = make_ctx(cc)
        driver.run(ctx)
        result = ctx.finalize()
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "red")
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertEqual(set(by_id), {"A1", "A2", "A3"})
        self.assertTrue(all(item["status"] == "fail" for item in by_id.values()))
        self.assertTrue(any("cc-for-node-unavailable" in item["detail"] for item in by_id.values()))
        self.assertTrue(result["requiredLegs"])

    def test_fixture_failure_fails_closed_before_guest_commands(self) -> None:
        cc = FakeCc(passing_responders())
        ctx = make_ctx(cc)
        with mock.patch.object(
            driver,
            "_load_fixture_bundle",
            side_effect=driver.fixtures.FixtureError("manifest-hash-mismatch", "tampered"),
        ):
            driver.run(ctx)
        result = ctx.finalize()
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "red")
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertEqual(set(by_id), {"A1", "A2", "A3"})
        self.assertTrue(all(item["status"] == "fail" for item in by_id.values()))
        self.assertEqual(cc.exec_calls, [])
        self.assertEqual(result["requiredLegs"][0]["name"], "fixtures")
        self.assertIn("fixture-invalid:manifest-hash-mismatch", result["requiredLegs"][0]["detail"])

    def test_missing_required_plan_node_fails_closed(self) -> None:
        cc = FakeCc(passing_responders())
        ctx = make_ctx(cc, plan_nodes=["fossil01", "cpu01", "cpu02", "cpu03"])
        driver.run(ctx)
        result = ctx.finalize()
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "red")
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertEqual(set(by_id), {"A1", "A2", "A3"})
        self.assertTrue(all("missing-required-node:cpu05" in item["detail"] for item in by_id.values()))
        self.assertEqual(cc.exec_calls, [])

    def test_guest_result_jsonl_fallback_binds_evidence(self) -> None:
        responders: dict[str, object] = {}
        result_files: dict[str, dict[str, str]] = {}
        for node in NODES:
            role = NODE_ROLES[node]
            responders[node] = (0, "guest script logged without stdout markers\n", "")
            if role == "fossil":
                result_files[node] = {
                    DEFAULT_RESULT_PATH: result_file_records(FOSSIL_LEGS, {})
                }
            else:
                assertions = {
                    aid: ("PASS", f"{role}-jsonl-ok:{aid}") for aid in ROLE_ASSERTIONS[role]
                }
                result_files[node] = {
                    DEFAULT_RESULT_PATH: result_file_records(PERSONA_LEGS, assertions)
                }
        cc = FakeCc(responders, result_files=result_files)
        ctx = make_ctx(cc)
        driver.run(ctx)
        result = ctx.finalize()
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "green")
        self.assertEqual({node for node, _ in cc.recv_calls}, set(NODES))
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertTrue(all(item["status"] == "pass" for item in by_id.values()))
        self.assertIn("jsonl-ok", by_id["A1"]["detail"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
