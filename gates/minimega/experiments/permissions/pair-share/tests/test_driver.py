#!/usr/bin/env python3
"""Offline host tests for the perm.pair-share driver (stdlib only)."""

from __future__ import annotations

import importlib.util
import json
import os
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
OLD_PROBE_MARKER = "probe-" "unimplemented"
OLD_LEG_MARKER = "missing-" "required-leg"
PAYLOAD_BLAKE3 = "16c4bb5e7d17f339177d06ed6abdcb20451f2d66d213177c85ca81753350d299"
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
EXPECTED_NODE = "aa" * 16
EXPECTED_PEER = "bb" * 16
READINESS_OK = (
    "9P2000.aead msize 65536\n"
    "attached fid 1 qid Qid { path: 1, vers: 0, type: 128 }\n"
    "stat / mode 755 length 0\n"
    "clunked 1\n"
    "quit\n"
)
FAKE_IMAGE = b"R9VENTI1" + b"\x00" * 256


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


class FakeProcess:
    def __init__(self, pid: int, command: str):
        self.pid = pid
        self.command = command


class FakeBackgroundHandle:
    def __init__(self, pid: int, command_id: int, argv: list[str], node: str):
        self.pid = pid
        self.command_id = command_id
        self.prefix = f"mm-{node}-bg"
        self.argv = list(argv)
        self.node = node


class FakeBoundNode:
    def __init__(self, client: "FakeCc", node: str):
        self.client = client
        self.node = node
        self.staged: dict[str, bytes] = {}

    def stage_file(self, rel_path: str, data: bytes | bytearray | str) -> str:
        if self.client.stage_error is not None:
            raise self.client.stage_error
        if isinstance(data, str):
            payload = data.encode("utf-8")
        else:
            payload = bytes(data)
        self.staged[rel_path] = payload
        self.client.staged_order.append((self.node, rel_path))
        self.client.events.append(("stage", self.node, rel_path))
        return f"/tmp/miniccc/files/{rel_path}"

    def exec(self, command: str):
        self.client.exec_calls.append((self.node, command))
        self.client.events.append(("exec", self.node, command))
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

    def process_list(self):
        return self.client.process_list(self.node)

    def kill_pid(self, pid: int):
        return self.client.kill_pid(self.node, pid)

    def kill_all(self):
        self.client.kill_all(node=self.node)
        raise AssertionError("driver must never call kill_all")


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
        background_error: Exception | None = None,
        leave_pid_alive: bool = False,
    ):
        self.responders = dict(responders or {})
        self.result_files = {k: dict(v) for k, v in (result_files or {}).items()}
        self.exec_errors = dict(exec_errors or {})
        self.recv_errors = dict(recv_errors or {})
        self.for_node_errors = dict(for_node_errors or {})
        self.stage_error = stage_error
        self.background_error = background_error
        self.leave_pid_alive = leave_pid_alive
        self.default_response = (0, "MMASSERT1 api.no-assertions FAIL zero-assertions-recorded\nMMRESULT1 FAIL\n", "")
        self.exec_calls: list[tuple[str, str]] = []
        self.recv_calls: list[tuple[str, str]] = []
        self.staged_order: list[tuple[str, str]] = []
        self.events: list[tuple[object, ...]] = []
        self.background_calls: list[tuple[str, list[str]]] = []
        self.kill_calls: list[tuple[str, int]] = []
        self.kill_all_calls: list[str] = []
        self.processes: dict[str, list[FakeProcess]] = {}
        self.bound: dict[str, FakeBoundNode] = {}
        self._next_pid = 4242

    def for_node(self, node: str) -> FakeBoundNode:
        if node in self.for_node_errors:
            raise self.for_node_errors[node]
        if node not in self.bound:
            self.bound[node] = FakeBoundNode(self, node)
        return self.bound[node]

    def background(self, node: str, argv: list[str]) -> FakeBackgroundHandle:
        self.background_calls.append((node, list(argv)))
        self.events.append(("background", node, tuple(argv)))
        if self.background_error is not None:
            raise self.background_error
        pid = self._next_pid
        self._next_pid += 1
        self.processes.setdefault(node, []).append(FakeProcess(pid, " ".join(argv)))
        return FakeBackgroundHandle(pid, 7, argv, node)

    def process_list(self, node: str) -> list[FakeProcess]:
        return list(self.processes.get(node, []))

    def kill_pid(self, node: str, pid: int) -> None:
        self.kill_calls.append((node, pid))
        self.events.append(("kill", node, pid))
        if not self.leave_pid_alive:
            self.processes[node] = [p for p in self.processes.get(node, []) if p.pid != pid]

    def kill_all(self, node: str = "") -> None:
        self.kill_all_calls.append(node)
        raise AssertionError("driver must never call kill_all")


def marker_lines(legs: list[str], assertions: dict[str, tuple[str, str]], result: str = "PASS") -> str:
    lines = []
    for leg in legs:
        lines.append(f"MMASSERT1 {leg} PASS required-leg-present:{leg}")
    for aid, (status, detail) in assertions.items():
        lines.append(f"MMASSERT1 {aid} {status} {detail}")
    lines.append(f"MMRESULT1 {result}")
    return "\n".join(lines) + "\n"


def passing_responder(role: str):
    node = {value: key for key, value in NODE_ROLES.items()}[role]

    def responder(bound: FakeBoundNode, command: str):
        if "pair_share_ready.rc" in command:
            return (0, READINESS_OK, "")
        if role == "fossil":
            return (0, marker_lines(FOSSIL_LEGS, {}), "")
        assertions = {aid: ("PASS", f"{role}-probe-ok:{aid}") for aid in ROLE_ASSERTIONS[role]}
        return (0, marker_lines(PERSONA_LEGS, assertions), "")

    return node, responder


def passing_responders() -> dict[str, object]:
    responders: dict[str, object] = {}
    for role in ("fossil", *("larry", "curly", "moe", "eve")):
        node, responder = passing_responder(role)
        responders[node] = responder
    return responders


def role_responder(role: str, *, stdout: str | None = None, stderr: str = "", markers: bool = True):
    node, base = passing_responder(role)

    def responder(bound: FakeBoundNode, command: str):
        if "pair_share_ready.rc" in command:
            return (0, READINESS_OK, "")
        if stdout is not None:
            return (0, stdout, stderr)
        return base(bound, command)

    return node, responder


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
    pair_share: dict | None = None,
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
        "pairShare": {
            "endpoint": "10.10.0.2:5640",
            "bind": "0.0.0.0:5640",
            "domain": "lab.r9",
            "aname": "fossil",
            "expectedNodeId": EXPECTED_NODE,
            "expectedPeers": [EXPECTED_PEER],
        }
        if pair_share is None
        else pair_share,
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


def run_driver(ctx: DriverContext) -> dict:
    with mock.patch.object(
        driver,
        "_seed_fossil_image",
        return_value=(FAKE_IMAGE, PAYLOAD_BLAKE3),
    ), mock.patch.dict(os.environ, {}, clear=True):
        driver.run(ctx)
    return ctx.finalize()


class PairShareDriverTests(unittest.TestCase):
    def test_success_binds_every_assertion_and_required_leg_with_real_markers(self) -> None:
        cc = FakeCc(passing_responders())
        ctx = make_ctx(cc)
        result = run_driver(ctx)
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "green")
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertEqual(set(by_id), {"A1", "A2", "A3"})
        for aid in ("A1", "A2", "A3"):
            self.assertEqual(by_id[aid]["status"], "pass")
        leg_names = {leg["name"]: leg for leg in result["requiredLegs"]}
        for node in NODES:
            role = NODE_ROLES[node]
            legs = FOSSIL_LEGS if role == "fossil" else PERSONA_LEGS
            for marker in legs:
                short = marker[4:]
                self.assertIn(f"{node}.{short}", leg_names)
                self.assertEqual(leg_names[f"{node}.{short}"]["status"], "pass")
        for host_leg in (
            "fixtures",
            "plan-topology",
            "plan-endpoint",
            "fixture-image",
            "aead-server-start",
            "aead-server-ready",
            "aead-server-alive",
            "aead-server-reap",
        ):
            self.assertIn(host_leg, leg_names)
            self.assertEqual(leg_names[host_leg]["status"], "pass", host_leg)
        self.assertIn("seeded-fixture:canonical-perm-suites-model", leg_names["fixture-image"]["detail"])
        self.assertIn("--rbac", leg_names["aead-server-start"]["detail"])
        self.assertIn("--rbac-key", leg_names["aead-server-start"]["detail"])
        self.assertIn("endpoint=10.10.0.2:5640", leg_names["plan-endpoint"]["detail"])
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
        self.assertIn("scripts/pair_share_ready.rc", cc.bound["cpu01"].staged)
        # The seeded fixture image is staged through native cc on fossil01.
        image_stage = [
            (node, rel)
            for node, rel in cc.staged_order
            if node == "fossil01" and rel.startswith("fixture/pair-share-")
        ]
        self.assertEqual(len(image_stage), 1)
        self.assertEqual(cc.bound["fossil01"].staged[image_stage[0][1]], FAKE_IMAGE)
        # Server was started over native cc background before any persona probe.
        self.assertEqual(len(cc.background_calls), 1)
        bg_node, bg_argv = cc.background_calls[0]
        self.assertEqual(bg_node, "fossil01")
        self.assertIn("--aead-listen", bg_argv)
        self.assertNotIn("--listen", bg_argv)
        self.assertIn("lab.r9", bg_argv)
        self.assertIn("fossil", bg_argv)
        self.assertIn(EXPECTED_PEER, bg_argv)
        self.assertIn("--rbac", bg_argv)
        self.assertIn("--rbac-key", bg_argv)
        self.assertTrue(any(arg.startswith("/tmp/miniccc/files/fixture/pair-share-") for arg in bg_argv))
        self.assertTrue(any(arg.endswith("/pair_share.policy") for arg in bg_argv))
        self.assertTrue(any(arg.endswith("/sign.pub") for arg in bg_argv))
        events = cc.events
        bg_index = next(i for i, e in enumerate(events) if e[0] == "background")
        persona_scripts = [
            i
            for i, e in enumerate(events)
            if e[0] == "exec"
            and any(name in e[2] for name in ("pair_share_larry.rc", "pair_share_curly.rc", "pair_share_moe.rc", "pair_share_eve.rc"))
        ]
        self.assertTrue(persona_scripts)
        self.assertLess(bg_index, min(persona_scripts))
        # Only the recorded server PID was killed and it was waited gone.
        self.assertEqual(cc.kill_calls, [("fossil01", 4242)])
        self.assertEqual(cc.kill_all_calls, [])
        self.assertNotIn(4242, [p.pid for p in cc.process_list("fossil01")])
        self.assertIn("reaped-recorded-pid:4242", leg_names["aead-server-reap"]["detail"])
        # Probes use canonical fixture paths and the authenticated client flags.
        for role in ("larry", "curly", "moe", "eve"):
            node = driver.fixtures.load_personas()["personas"][role]["primaryNode"]
            script = cc.bound[node].staged[f"scripts/pair_share_{role}.rc"].decode("utf-8")
            self.assertIn(f"attach native:{driver.fixtures.load_personas()['personas'][role]['uid']}", script)
            self.assertIn("readhash", script)
            self.assertIn("-N 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'", script)
            if role == "larry":
                self.assertIn("private/notes.txt", script)
            self.assertNotIn(OLD_PROBE_MARKER, script)
            self.assertNotIn(OLD_LEG_MARKER, script)
        self.assertIn("shared_ab/spec.txt", cc.bound["cpu01"].staged["scripts/pair_share_larry.rc"].decode())
        for node, uid in (("cpu03", 1003), ("cpu05", 1005)):
            outsider = cc.bound[node].staged[f"scripts/pair_share_{'moe' if uid == 1003 else 'eve'}.rc"].decode()
            self.assertIn(f"attach native:{uid} usr/larry", outsider)
            self.assertIn("walk shared_ab", outsider)
        # No payload or old blocker text in results or logs.
        serialized = json.dumps(result)
        self.assertNotIn(PAYLOAD, serialized)
        self.assertNotIn(driver.PAYLOAD_HEX, serialized)
        self.assertNotIn(OLD_PROBE_MARKER, serialized)
        for log in ctx.evidence.logs:
            self.assertNotIn(PAYLOAD, log)

    def test_success_does_not_depend_on_endpoint_env(self) -> None:
        cc = FakeCc(passing_responders())
        ctx = make_ctx(cc)
        with mock.patch.object(
            driver, "_seed_fossil_image", return_value=(FAKE_IMAGE, PAYLOAD_BLAKE3)
        ), mock.patch.dict(os.environ, {"R9_PAIR_SHARE_9P_ENDPOINT": ""}):
            driver.run(ctx)
        result = ctx.finalize()
        self.assertEqual(result["status"], "green")
        self.assertNotIn("R9_PAIR_SHARE_9P_ENDPOINT", json.dumps(result))
        readiness = cc.bound["cpu01"].staged["scripts/pair_share_ready.rc"].decode()
        self.assertIn("-a '10.10.0.2:5640'", readiness)
        self.assertIn("-d 'lab.r9'", readiness)
        self.assertIn("-n 'fossil'", readiness)
        self.assertIn("-N 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'", readiness)

    def test_endpoint_plan_env_mismatch_fails_closed(self) -> None:
        cc = FakeCc(passing_responders())
        ctx = make_ctx(cc)
        with mock.patch.object(
            driver, "_seed_fossil_image", return_value=(FAKE_IMAGE, PAYLOAD_BLAKE3)
        ), mock.patch.dict(
            os.environ, {"R9_PAIR_SHARE_9P_ENDPOINT": "10.10.0.9:5640"}, clear=True
        ):
            driver.run(ctx)
        result = ctx.finalize()
        self.assertEqual(result["status"], "red")
        self.assertIn("endpoint-mismatch", json.dumps(result))
        self.assertEqual(cc.exec_calls, [])
        self.assertEqual(cc.background_calls, [])

    def test_missing_plan_endpoint_or_expected_node_fails_closed(self) -> None:
        for pair in (
            {},
            {
                "endpoint": "10.10.0.2:5640",
                "domain": "lab.r9",
                "aname": "fossil",
            },
            {
                "expectedNodeId": EXPECTED_NODE,
                "domain": "lab.r9",
                "aname": "fossil",
            },
        ):
            with self.subTest(pair=pair):
                cc = FakeCc(passing_responders())
                ctx = make_ctx(cc, pair_share=pair)
                result = run_driver(ctx)
                self.assertEqual(result["status"], "red")
                self.assertIn("endpoint-contract", json.dumps(result))
                self.assertEqual(cc.exec_calls, [])
                self.assertEqual(cc.background_calls, [])

    def test_guest_failed_assertion_is_reported_as_fail_not_green(self) -> None:
        responders = passing_responders()
        node, responder = role_responder(
            "moe",
            markers=True,
        )
        assertions = {
            "A2": ("FAIL", "probe-failed:moe-walk-allowed:persona=moe"),
            "A3": ("PASS", "moe-no-leak-ok"),
        }
        responders[node] = lambda bound, command: (
            (0, READINESS_OK, "")
            if "pair_share_ready.rc" in command
            else (0, marker_lines(PERSONA_LEGS, assertions, result="FAIL"), "")
        )
        cc = FakeCc(responders)
        ctx = make_ctx(cc)
        result = run_driver(ctx)
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "red")
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertEqual(set(by_id), {"A1", "A2", "A3"})
        self.assertEqual(by_id["A1"]["status"], "pass")
        self.assertEqual(by_id["A2"]["status"], "fail")
        self.assertIn("probe-failed:moe-walk-allowed", by_id["A2"]["detail"])
        self.assertEqual(by_id["A3"]["status"], "pass")
        self.assertIsNone(result["blocker"])

    def test_missing_prerequisite_is_named_blocker_and_never_green(self) -> None:
        responders = passing_responders()
        missing_detail = "prerequisite-missing:9p-client:/bin/9pcon:/bin/auxtools"
        node, _ = role_responder("moe")
        assertions = {
            aid: (
                "FAIL",
                f"prerequisite-missing:9p-client:persona=moe:pair_ab=0x0004",
            )
            for aid in ROLE_ASSERTIONS["moe"]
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
        responders[node] = lambda bound, command: (
            (0, READINESS_OK, "")
            if "pair_share_ready.rc" in command
            else (0, "\n".join(lines) + "\n", "")
        )
        cc = FakeCc(responders)
        ctx = make_ctx(cc)
        result = run_driver(ctx)
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "blocked")
        self.assertIsNotNone(result["blocker"])
        self.assertEqual(result["blocker"]["name"], "prerequisite-missing")
        self.assertIn("9p-client", result["blocker"]["reason"])
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertEqual(by_id["A1"]["status"], "pass")
        self.assertEqual(by_id["A2"]["status"], "blocked")
        self.assertEqual(by_id["A3"]["status"], "blocked")
        self.assertIn("prerequisite-missing:9p-client", by_id["A2"]["detail"])
        self.assertNotIn(OLD_PROBE_MARKER, json.dumps(result))
        self.assertNotIn(OLD_LEG_MARKER, json.dumps(result))

    def test_role_assertion_pass_is_downgraded_when_its_required_leg_is_blocked(self) -> None:
        responders = passing_responders()
        node, _ = role_responder("moe")
        assertions = {aid: ("PASS", f"moe-probe-ok:{aid}") for aid in ("A2", "A3")}
        lines = []
        for marker in PERSONA_LEGS:
            if marker == "leg.mesh-network":
                lines.append("MMASSERT1 leg.mesh-network FAIL prerequisite-missing:mesh-network:/net/ipifc")
            else:
                lines.append(f"MMASSERT1 {marker} PASS ok:{marker}")
        for aid, (status, detail) in assertions.items():
            lines.append(f"MMASSERT1 {aid} {status} {detail}")
        lines.append("MMRESULT1 FAIL")
        responders[node] = lambda bound, command: (
            (0, READINESS_OK, "")
            if "pair_share_ready.rc" in command
            else (0, "\n".join(lines) + "\n", "")
        )
        cc = FakeCc(responders)
        ctx = make_ctx(cc)
        result = run_driver(ctx)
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
                (0, f"leak {PAYLOAD}\n" + marker_lines(PERSONA_LEGS, {"A2": ("PASS", "ok"), "A3": ("PASS", "ok")}), ""),
            ),
            (
                "marker-detail",
                (0, marker_lines(PERSONA_LEGS, {"A2": ("PASS", f"saw {PAYLOAD}"), "A3": ("PASS", "ok")}), ""),
            ),
        ]
        for label, response in leak_cases:
            with self.subTest(label=label):
                responders = passing_responders()
                node, _ = role_responder("eve")
                responders[node] = lambda bound, command, response=response: (
                    (0, READINESS_OK, "")
                    if "pair_share_ready.rc" in command
                    else response
                )
                cc = FakeCc(responders)
                ctx = make_ctx(cc)
                result = run_driver(ctx)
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
        node, _ = role_responder("eve")
        responders[node] = lambda bound, command: (
            (0, READINESS_OK, "")
            if "pair_share_ready.rc" in command
            else (0, "booting probe without stdout markers\n", "")
        )
        assertions = {
            "A2": ("PASS", f"leak {PAYLOAD}"),
            "A3": ("PASS", "ok"),
        }
        records = result_file_records(PERSONA_LEGS, assertions)
        cc = FakeCc(responders, result_files={"cpu05": {DEFAULT_RESULT_PATH: records}})
        ctx = make_ctx(cc)
        result = run_driver(ctx)
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "red")
        self.assertNotIn(PAYLOAD, json.dumps(result))
        self.assertIn("secret-leaked", json.dumps(result["functional"]["assertions"]))

    def test_transport_exceptions_do_not_escape_and_report_all_ids(self) -> None:
        responders = passing_responders()
        cc = FakeCc(responders, exec_errors={"cpu03": RuntimeError("cc down")})
        ctx = make_ctx(cc)
        result = run_driver(ctx)
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "red")
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertEqual(set(by_id), {"A1", "A2", "A3"})
        self.assertEqual(by_id["A2"]["status"], "fail")
        self.assertIn("exec-failed", by_id["A2"]["detail"])
        self.assertTrue(result["requiredLegs"])
        self.assertIn("cpu03.rc", {leg["name"] for leg in result["requiredLegs"]})
        # The server still gets reaped after a persona transport failure.
        self.assertEqual(cc.kill_calls, [("fossil01", 4242)])
        self.assertEqual(cc.kill_all_calls, [])

    def test_server_start_failure_is_not_green_and_uses_no_kill_all(self) -> None:
        cc = FakeCc(passing_responders(), background_error=RuntimeError("spawn failed"))
        ctx = make_ctx(cc)
        result = run_driver(ctx)
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "red")
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertTrue(all(item["status"] == "fail" for item in by_id.values()))
        legs = {leg["name"]: leg for leg in result["requiredLegs"]}
        self.assertEqual(legs["aead-server-start"]["status"], "fail")
        self.assertIn("server-start-failed", legs["aead-server-start"]["detail"])
        self.assertEqual(cc.kill_calls, [])
        self.assertEqual(cc.kill_all_calls, [])

    def test_server_not_ready_still_reaps_only_recorded_pid(self) -> None:
        responders = passing_responders()
        node, _ = role_responder("larry")
        def responder(bound, command):
            if "pair_share_ready.rc" in command:
                return (1, "error: handshake refused\n", "")
            return passing_responders()[node](bound, command)
        responders[node] = responder
        cc = FakeCc(responders)
        ctx = make_ctx(cc)
        with mock.patch.object(driver, "_SERVER_READY_TIMEOUT", 0.05):
            result = run_driver(ctx)
        self.assertEqual(result["status"], "red")
        legs = {leg["name"]: leg for leg in result["requiredLegs"]}
        self.assertEqual(legs["aead-server-ready"]["status"], "fail")
        self.assertEqual(cc.kill_calls, [("fossil01", 4242)])
        self.assertEqual(cc.kill_all_calls, [])
        self.assertIn("reaped-recorded-pid:4242", legs["aead-server-reap"]["detail"])

    def test_reap_failure_is_reported_and_never_calls_kill_all(self) -> None:
        cc = FakeCc(passing_responders(), leave_pid_alive=True)
        ctx = make_ctx(cc)
        with mock.patch.object(driver, "_SERVER_REAP_TIMEOUT", 0.05):
            result = run_driver(ctx)
        self.assertEqual(result["status"], "red")
        legs = {leg["name"]: leg for leg in result["requiredLegs"]}
        self.assertEqual(legs["aead-server-reap"]["status"], "fail")
        self.assertIn("reap-timeout", legs["aead-server-reap"]["detail"])
        self.assertEqual(cc.kill_calls, [("fossil01", 4242)])
        self.assertEqual(cc.kill_all_calls, [])

    def test_missing_for_node_adapter_fails_closed_for_every_assertion(self) -> None:
        cc = object()
        ctx = make_ctx(cc)
        result = run_driver(ctx)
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
        result = run_driver(ctx)
        self.assertEqual(result["status"], "red")
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertTrue(all("missing-required-node:cpu05" in item["detail"] for item in by_id.values()))
        self.assertEqual(cc.exec_calls, [])

    def test_guest_result_jsonl_fallback_binds_evidence(self) -> None:
        responders: dict[str, object] = {}
        result_files: dict[str, dict[str, str]] = {}
        for role in ("fossil", "larry", "curly", "moe", "eve"):
            node, _ = role_responder(role)
            def responder(bound, command, node=node):
                if "pair_share_ready.rc" in command:
                    return (0, READINESS_OK, "")
                return (0, "guest script logged without stdout markers\n", "")
            responders[node] = responder
            if role == "fossil":
                result_files[node] = {DEFAULT_RESULT_PATH: result_file_records(FOSSIL_LEGS, {})}
            else:
                assertions = {
                    aid: ("PASS", f"{role}-jsonl-ok:{aid}") for aid in ROLE_ASSERTIONS[role]
                }
                result_files[node] = {
                    DEFAULT_RESULT_PATH: result_file_records(PERSONA_LEGS, assertions)
                }
        cc = FakeCc(responders, result_files=result_files)
        ctx = make_ctx(cc)
        result = run_driver(ctx)
        self.assertEqual(validate_result(result), [])
        self.assertEqual(result["status"], "green")
        self.assertEqual({node for node, _ in cc.recv_calls}, set(NODES))
        by_id = {item["id"]: item for item in result["functional"]["assertions"]}
        self.assertTrue(all(item["status"] == "pass" for item in by_id.values()))
        self.assertIn("jsonl-ok", by_id["A1"]["detail"])

    def test_seed_helper_uses_canonical_perm_suites_binary_and_parses_digest(self) -> None:
        captured = {}

        def fake_run(cmd, **kwargs):
            captured["cmd"] = cmd
            out = Path(cmd[cmd.index("--out") + 1])
            out.write_bytes(FAKE_IMAGE)
            return mock.Mock(
                returncode=0,
                stdout=f"image_bytes={len(FAKE_IMAGE)}\npayload_blake3={PAYLOAD_BLAKE3}\n",
                stderr="",
            )

        with mock.patch.object(driver.subprocess, "run", side_effect=fake_run):
            data, digest = driver._seed_fossil_image()
        self.assertEqual(data, FAKE_IMAGE)
        self.assertEqual(digest, PAYLOAD_BLAKE3)
        cmd = captured["cmd"]
        self.assertIn("tools/perm-suites/Cargo.toml", " ".join(cmd))
        self.assertIn("pair-share-seed", cmd)
        self.assertIn("--out", cmd)

    def test_driver_contains_no_old_probe_unimplemented_or_missing_required_leg_text(self) -> None:
        source = (PAIR_DIR / "driver.py").read_text(encoding="utf-8")
        self.assertNotIn(OLD_PROBE_MARKER, source)
        self.assertNotIn(OLD_LEG_MARKER, source)
        self.assertIn("pair-share-seed", source)
        self.assertIn("--aead-listen", source)
        self.assertIn("--expected-peer", source)


if __name__ == "__main__":
    unittest.main(verbosity=2)
