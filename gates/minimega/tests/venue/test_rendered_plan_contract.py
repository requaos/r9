#!/usr/bin/env python3
"""Offline contract tests for rendered minimega plans (fixtures plus optional backend)."""

from __future__ import annotations

import copy
import json
import shutil
import sys
import unittest
from pathlib import Path

TEST_DIR = Path(__file__).resolve().parent
REPO_ROOT = TEST_DIR.parents[3]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from gates.minimega.runner.contracts import validate_plan  # noqa: E402


def load_valid_plan() -> dict:
    path = REPO_ROOT / "gates/minimega/tests/registry/valid-plan.json"
    return json.loads(path.read_text(encoding="utf-8"))


class RenderedPlanContractTests(unittest.TestCase):
    def setUp(self) -> None:
        self.plan = load_valid_plan()

    def assertInvalid(self, mutate, fragment: str | None = None) -> None:
        candidate = copy.deepcopy(self.plan)
        mutate(candidate)
        errors = validate_plan(candidate)
        self.assertTrue(errors, "plan mutation should fail validation")
        if fragment is not None:
            self.assertTrue(
                any(fragment in error for error in errors),
                f"expected fragment {fragment!r} in errors: {errors}",
            )

    def test_valid_fixture_passes(self) -> None:
        self.assertEqual(validate_plan(self.plan), [])

    def test_unique_node_names(self) -> None:
        self.assertInvalid(lambda p: p["nodes"][1].update({"name": "fossil01"}), "duplicate node names")
        self.assertInvalid(lambda p: p["nodes"][1]["disks"][0].update({"pathTemplate": "x/{runId}/cpu01.img"}) or p["nodes"][1].update({"name": "fossil01"}))

    def test_unique_disk_templates_across_nodes(self) -> None:
        first = self.plan["nodes"][0]["disks"][0]["pathTemplate"]
        self.assertInvalid(
            lambda p: p["nodes"][1]["disks"][0].update({"pathTemplate": first}),
            "shared by",
        )
        self.assertInvalid(
            lambda p: (
                p["nodes"][0]["disks"][0].update({"pathTemplate": "disks/{runId}/{node}-root.qcow2"}),
                p["nodes"][1]["disks"][0].update({"pathTemplate": "disks/{runId}/{node}-root.qcow2"}),
            ),
            "shared by",
        )

    def test_namespace_requires_run_id_and_not_global(self) -> None:
        self.assertInvalid(lambda p: p.update({"namespaceTemplate": "mm-static"}))
        self.assertInvalid(lambda p: p.update({"namespaceTemplate": "default"}))
        self.assertInvalid(lambda p: p.update({"namespaceTemplate": "minimega"}))
        for valid in ("mm-{runId}", "mm-{experimentId}-{runId}"):
            candidate = copy.deepcopy(self.plan)
            candidate["namespaceTemplate"] = valid
            self.assertEqual(validate_plan(candidate), [], valid)

    def test_backchannel_is_native_ron_gob_cc_required(self) -> None:
        for key, bad in (
            ("kind", "ndjson"),
            ("kind", "mmcc"),
            ("virtioPortName", "mmcc"),
            ("virtioPortName", "cc0"),
            ("required", False),
        ):
            self.assertInvalid(lambda p, k=key, v=bad: p["nodes"][0]["backchannel"].update({k: v}))
        self.assertInvalid(lambda p: p["nodes"][0]["backchannel"].pop("required"))
        self.assertInvalid(lambda p: p["nodes"][0].pop("backchannel"))

    def test_global_clear_forbidden_in_commands_payloads_and_teardown(self) -> None:
        forbidden_commands = [
            "clear all",
            "clear namespace all",
            "clear vm config",
            "CLEAR ALL",
            "vm flush; clear all",
            "clear vm config; namespace create x",
        ]
        for field in ("commands", "mmPayloads"):
            for command in forbidden_commands:
                with self.subTest(field=field, command=command):
                    self.assertInvalid(lambda p, f=field, c=command: p[f].append(c))
        for command in forbidden_commands:
            with self.subTest(field="teardown.cleanupCommands", command=command):
                self.assertInvalid(
                    lambda p, c=command: p["teardown"]["cleanupCommands"].append(c),
                )
        self.assertInvalid(lambda p: p["teardown"].update({"globalClearAllowed": True}))
        self.assertInvalid(lambda p: p["teardown"].update({"namespaceScopedOnly": False}))
        self.assertInvalid(lambda p: p["nodes"][0].update({"bootString": "console=ttyAMA0 clear all"}))

    def test_disk_constraints(self) -> None:
        self.assertInvalid(lambda p: p["nodes"][0]["disks"][0].update({"writable": False}))
        self.assertInvalid(lambda p: p["nodes"][0]["disks"][0].update({"unique": False}))
        self.assertInvalid(lambda p: p["nodes"][0]["disks"][0].update({"pathTemplate": "/tmp/{runId}/fossil01-root.qcow2"}))
        self.assertInvalid(lambda p: p["nodes"][0]["disks"][0].update({"pathTemplate": "../escape/{runId}/fossil01-root.qcow2"}))
        self.assertInvalid(lambda p: p["nodes"][0]["disks"][0].update({"pathTemplate": "disks/fossil01-root.qcow2"}))
        self.assertInvalid(lambda p: p["nodes"][0]["disks"][0].update({"pathTemplate": "disks/{runId}/root.qcow2"}))
        self.assertInvalid(lambda p: p["nodes"][0]["disks"][0].update({"pathTemplate": "disks/{runId}/{node}-root.qcow2", "role": ""}))
        self.assertInvalid(lambda p: p["nodes"][0].update({"disks": []}))
        # {node} templates are accepted when each node has a distinct template.
        candidate = copy.deepcopy(self.plan)
        candidate["nodes"][0]["disks"][0]["pathTemplate"] = "disks/{runId}/fossil01-{node}-root.qcow2"
        candidate["nodes"][1]["disks"][0]["pathTemplate"] = "disks/{runId}/cpu01-{node}-root.qcow2"
        self.assertEqual(validate_plan(candidate), [])

    def test_capabilities_and_images_nonempty(self) -> None:
        self.assertInvalid(lambda p: p.update({"capabilitiesRequired": []}))
        self.assertInvalid(lambda p: p.pop("capabilitiesRequired"))
        self.assertInvalid(lambda p: p.update({"images": []}))
        self.assertInvalid(lambda p: p.pop("images"))
        self.assertInvalid(lambda p: p.update({"capabilitiesProfile": {"name": "", "capabilities": ["kvm"]}}))
        self.assertInvalid(lambda p: p.update({"capabilitiesProfile": {"name": "p"}}))

    def test_arch_topology_and_schema_extras(self) -> None:
        self.assertInvalid(lambda p: p["nodes"][0].update({"arch": "x86_64"}))
        self.assertInvalid(lambda p: p.update({"arch": "riscv64"}))
        self.assertInvalid(lambda p: p.update({"topology": "ring"}))
        self.assertInvalid(lambda p: p.update({"schemaVersion": "minimega.rendered-plan.v2"}))
        self.assertInvalid(lambda p: p.update({"experimentId": "invalid"}))
        self.assertInvalid(lambda p: p.update({"attemptId": "bad/id"}))
        self.assertInvalid(lambda p: p.update({"extra": True}))
        self.assertInvalid(lambda p: p["nodes"][0].update({"memoryMiB": 0}))
        self.assertInvalid(lambda p: p["nodes"][0]["networks"][0].update({"vlanId": 0}))
        self.assertInvalid(lambda p: p["nodes"][0]["networks"][0].update({"vlanId": 4095}))

    def test_rendered_plan_from_backend_if_available(self) -> None:
        eval_file = REPO_ROOT / "gates/minimega/mm/eval.nix"
        if not eval_file.is_file():
            self.skipTest("mm backend eval.nix not present yet; fixture contract exercised")
        if shutil.which("nix") is None:
            self.skipTest("nix not available; fixture contract exercised")
        from gates.minimega.runner.plan import evaluate_plan

        for arch in ("aarch64", "x86_64"):
            plan = evaluate_plan("control.native-cc", arch, repo=REPO_ROOT)
            self.assertEqual(validate_plan(plan), [])
            self.assertEqual(plan["experimentId"], "control.native-cc")
            self.assertEqual(plan["arch"], arch)
            self.assertIn("{runId}", plan["namespaceTemplate"])


def _iter_tests(suite):
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            yield from _iter_tests(item)
        else:
            yield item


def main() -> int:
    loader = unittest.TestLoader()
    suite = loader.loadTestsFromModule(sys.modules[__name__])
    failed = 0
    skipped = 0
    count = 0
    for test in _iter_tests(suite):
        count += 1
        result = unittest.TestResult()
        test.run(result)
        name = test.id().split("RenderedPlanContractTests.", 1)[-1]
        if result.wasSuccessful():
            if result.skipped:
                skipped += 1
                print(f"PASS: venue/{name} (fixture contracts; {result.skipped[0][1].strip()})")
            else:
                print(f"PASS: venue/{name}")
        else:
            failed += 1
            print(f"FAIL: venue/{name}")
            for _, trace in result.failures + result.errors:
                print(trace)
    if failed:
        print(f"FAIL: {failed} rendered-plan contract test(s) failed")
        return 1
    print(f"PASS: venue tests ({count} tests, {skipped} backend-skip)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
