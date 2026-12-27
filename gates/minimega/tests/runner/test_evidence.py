#!/usr/bin/env python3
"""Offline host tests for evidence layout, allowlists, budgets, summaries, and result schema."""

from __future__ import annotations

import copy
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

TEST_DIR = Path(__file__).resolve().parent
REPO_ROOT = TEST_DIR.parents[3]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from gates.minimega.runner import evidence as evidence_mod  # noqa: E402
from gates.minimega.runner.contracts import validate_result  # noqa: E402
from gates.minimega.runner.evidence import (  # noqa: E402
    ATTEMPT_DIRS,
    MAX_RUN_ARTIFACT_BYTES,
    AttemptEvidence,
    EvidenceError,
    SuiteEvidence,
    check_artifact_path,
    validate_owned_run_dir,
    write_suite_summary,
)


def load_valid_result() -> dict:
    path = REPO_ROOT / "gates/minimega/tests/registry/valid-result.json"
    return json.loads(path.read_text(encoding="utf-8"))


class EvidenceTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="r9-mm-evidence-test-")
        self.root = Path(self.tmp.name)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_layout_directories_and_metadata(self) -> None:
        ev = AttemptEvidence(self.root, "perm.pair-share", "run-01")
        self.assertEqual(ev.path, self.root / "perm.pair-share" / "run-01")
        for dirname in ATTEMPT_DIRS:
            self.assertTrue((ev.path / dirname).is_dir(), dirname)
        self.assertTrue((ev.path / "runner.log").is_file())
        ev.write_json("experiment.json", {"experimentId": "perm.pair-share", "runId": "run-01"})
        ev.write_json("images.json", {"images": []})
        ev.write_text("topology.mm", "namespace create mm-run-01\n")
        self.assertTrue((ev.path / "experiment.json").is_file())
        self.assertTrue((ev.path / "images.json").is_file())
        self.assertEqual((ev.path / "topology.mm").read_text(), "namespace create mm-run-01\n")
        self.assertEqual(
            ev.artifacts(),
            ["experiment.json", "images.json", "topology.mm"],
        )
        # Atomic writes leave no temporary files behind.
        self.assertEqual([p.name for p in ev.path.glob(".*")], [])
        ev.write_text("topology.mm", "namespace create mm-run-01\n# replaced\n")
        self.assertIn("replaced", (ev.path / "topology.mm").read_text())

    def test_allowlist_rejects_unsafe_paths_and_material(self) -> None:
        bad_paths = [
            "/etc/passwd",
            "../escape.txt",
            "serial/../escape.txt",
            "serial/./x.log",
            "not-allowed.txt",
            "serial/",
            "serial//x.log",
            "serial\\x.log",
            "serial/id_rsa",
            "serial/node.key",
            "serial/client.priv",
            "serial/cert.pem",
            "serial/dom.psk",
            "serial/authority.secret",
            "keys/server.txt",
            "serial/keys/server.txt",
            "serial/secrets/token",
            "guest-results/root.img",
            "guest-results/disk.raw",
            "pcaps/data.qcow2",
            "pcaps/data.qcow",
            "serial/qemu.sock",
            "serial/qemu.socket",
            "serial/disks/data.log",
        ]
        for path in bad_paths:
            with self.subTest(path=path):
                with self.assertRaises(EvidenceError):
                    check_artifact_path(path)
        for good in (
            "serial/cpu01.log",
            "cc-responses/cpu01/cmd-1.json",
            "pcaps/cpu03.pcap",
            "guest-results/a.json",
            "result.json",
        ):
            self.assertEqual(check_artifact_path(good), good)

        ev = AttemptEvidence(self.root, "perm.pair-share", "run-bad")
        with self.assertRaises(EvidenceError):
            ev.write_text("../escape.txt", "x")
        with self.assertRaises(EvidenceError):
            ev.write_text("serial/id_rsa", "x")
        with self.assertRaises(EvidenceError):
            ev.write_text("guest-results/root.img", "x")
        src = self.root / "disk.qcow2"
        src.write_text("disk")
        with self.assertRaises(EvidenceError):
            ev.copy_file(src, "guest-results/root.qcow2")
        src_key = self.root / "private.pem"
        src_key.write_text("key")
        with self.assertRaises(EvidenceError):
            ev.copy_file(src_key, "serial/private.pem")

    def test_symlink_and_traversal_rejection(self) -> None:
        ev = AttemptEvidence(self.root, "perm.pair-share", "run-sym")
        src_dir = self.root / "src"
        src_dir.mkdir()
        (src_dir / "ok.json").write_text("{}")
        link = src_dir / "link.json"
        link.symlink_to(src_dir / "ok.json")
        with self.assertRaises(EvidenceError):
            ev.copy_tree(src_dir, "cc-responses")
        src_link = self.root / "symlink-source"
        src_link.symlink_to(src_dir / "ok.json")
        with self.assertRaises(EvidenceError):
            ev.copy_file(src_link, "serial/x.log")
        # Symlinked source directory itself is rejected too.
        dir_link = self.root / "symlink-dir"
        dir_link.symlink_to(src_dir)
        with self.assertRaises(EvidenceError):
            ev.copy_tree(dir_link, "cc-responses")

    def test_size_budgets(self) -> None:
        ev = AttemptEvidence(self.root, "perm.pair-share", "run-budget")
        small = self.root / "small.bin"
        small.write_bytes(b"x" * 64)
        with self.assertRaises(EvidenceError):
            ev.copy_file(small, "guest-results/too-big.log", max_bytes=10)
        ev.copy_file(small, "guest-results/a.log", max_bytes=100)
        second = self.root / "second.bin"
        second.write_bytes(b"y" * 64)
        with mock.patch.object(evidence_mod, "MAX_RUN_ARTIFACT_BYTES", 100):
            with self.assertRaises(EvidenceError):
                ev.copy_file(second, "guest-results/b.log")
        self.assertFalse((ev.path / "guest-results" / "b.log").exists())
        with self.assertRaises(EvidenceError):
            ev.write_text("guest-results/huge.txt", "z" * 65, max_bytes=64)
        with mock.patch.object(evidence_mod, "MAX_ARTIFACT_BYTES", 4):
            with self.assertRaises(EvidenceError):
                ev.write_text("guest-results/module-limit.txt", "x" * 5)

    def test_result_schema_green_validation(self) -> None:
        base = load_valid_result()
        self.assertEqual(validate_result(base), [])

        def expect_invalid(name: str, mutate) -> None:
            candidate = copy.deepcopy(base)
            mutate(candidate)
            self.assertTrue(validate_result(candidate), f"{name} should fail result validation")

        expect_invalid("empty assertions", lambda r: r["functional"].update({"assertions": []}))
        expect_invalid("failed assertion on green", lambda r: r["functional"]["assertions"][0].update({"status": "fail"}))
        expect_invalid("blocked assertion on green", lambda r: r["functional"]["assertions"][0].update({"status": "blocked"}))
        expect_invalid("H evidence on green", lambda r: r["functional"].update({"evidenceClass": "H"}))
        expect_invalid("B evidence on green", lambda r: r["functional"].update({"evidenceClass": "B"}))
        expect_invalid("B evidence on green 2", lambda r: r["functional"].update({"evidenceClass": "B", "passed": True}))
        expect_invalid("blocker on green", lambda r: r.update({"blocker": {"name": "x", "reason": "y"}}))
        expect_invalid("failed leg on green", lambda r: r["requiredLegs"][0].update({"status": "fail"}))
        expect_invalid("skipped status forbidden", lambda r: r["requiredLegs"][0].update({"status": "skipped"}))
        expect_invalid("global clear used", lambda r: r["namespace"].update({"globalClearUsed": True}))
        expect_invalid("unowned disk", lambda r: r["disks"][0].update({"owned": False}))

        blocked = copy.deepcopy(base)
        blocked["status"] = "blocked"
        blocked["functional"]["passed"] = False
        blocked["functional"]["evidenceClass"] = "M"
        blocked["functional"]["assertions"] = [{"id": "A1", "status": "blocked", "detail": "missing"}]
        blocked["requiredLegs"] = [{"name": "preflight", "status": "blocked", "detail": "missing"}]
        for assertion in blocked["functional"]["assertions"]:
            assertion["status"] = "blocked"
        blocked["blocker"] = None
        self.assertTrue(validate_result(blocked), "blocked requires blocker")
        blocked["blocker"] = {}
        self.assertTrue(validate_result(blocked), "blocked requires named blocker")
        blocked["blocker"] = {"name": ""}
        self.assertTrue(validate_result(blocked), "blocked requires nonempty blocker name")
        blocked["blocker"] = {"name": "capability_missing:venus", "reason": "no venus"}
        self.assertEqual(validate_result(blocked), [])

        ev = AttemptEvidence(self.root, "perm.pair-share", "run-valid")
        with self.assertRaises(EvidenceError):
            ev.write_json("result.json", {"schemaVersion": "bad"}, kind="result")
        with self.assertRaises(EvidenceError):
            ev.finish({"schemaVersion": "bad"})

    def test_benchmark_failure_does_not_make_functional_red(self) -> None:
        result = load_valid_result()
        result["benchmarks"] = [
            {
                "metric": "pause",
                "unit": "ms",
                "target": "<= 25",
                "measured": 99,
                "venueBudgetApproved": False,
                "status": "fail",
            }
        ]
        self.assertEqual(validate_result(result), [])
        ev = AttemptEvidence(self.root, "perm.pair-share", "run-bench")
        finished = ev.finish(result)
        self.assertEqual(finished["status"], "green")
        self.assertEqual(finished["functional"]["passed"], True)
        self.assertEqual(finished["benchmarks"][0]["status"], "fail")
        saved = json.loads((ev.path / "result.json").read_text())
        self.assertEqual(saved["status"], "green")
        summary = (ev.path / "summary.md").read_text()
        self.assertIn("status: **GREEN**", summary)
        self.assertIn("Benchmarks (separate from functional verdict)", summary)
        self.assertIn("status=fail", summary)

    def test_attempt_summary_markdown(self) -> None:
        result = load_valid_result()
        ev = AttemptEvidence(self.root, "perm.pair-share", "run-summary")
        finished = ev.finish(result)
        summary = (ev.path / "summary.md").read_text()
        self.assertIn("# perm.pair-share / attempt-01", summary)
        self.assertIn("status: **GREEN**", summary)
        self.assertIn("## Functional assertions", summary)
        self.assertIn("## Required legs", summary)
        self.assertIn("## Benchmarks", summary)
        self.assertIn("## Artifacts", summary)
        saved = json.loads((ev.path / "result.json").read_text())
        self.assertEqual(saved["schemaVersion"], "minimega.result.v1")
        self.assertEqual(saved["artifacts"], [])
        self.assertEqual(finished["status"], "green")

    def test_existing_run_dir_refused(self) -> None:
        ev = AttemptEvidence(self.root, "perm.pair-share", "run-existing")
        ev.write_text("serial/a.log", "x")
        with self.assertRaises(EvidenceError):
            AttemptEvidence(self.root, "perm.pair-share", "run-existing")
        dir_path = self.root / "existing"
        dir_path.mkdir()
        (dir_path / "file").write_text("x")
        with self.assertRaises(EvidenceError):
            validate_owned_run_dir(dir_path)
        empty = self.root / "empty"
        empty.mkdir()
        self.assertEqual(validate_owned_run_dir(empty), empty)
        with self.assertRaises(EvidenceError):
            AttemptEvidence(self.root, "perm.pair-share", "bad/id")
        with self.assertRaises(EvidenceError):
            AttemptEvidence(self.root, "../escape", "run")

    def test_suite_summary_aggregates_failures_and_exit_status(self) -> None:
        directory = self.root / "suite-run"
        green = write_suite_summary(
            directory,
            "permissions.sharing",
            [
                {"attempt": 1, "member": "perm.pair-share", "status": "green", "result_dir": "a/1", "detail": "ok"},
                {"attempt": 1, "member": "perm.rbac-reload", "status": "green", "result_dir": "b/1", "detail": "ok\twith tab"},
            ],
        )
        self.assertEqual(green["status"], "green")
        self.assertEqual(green["exitCode"], 0)
        tsv = (directory / "summary.tsv").read_text()
        self.assertEqual(
            tsv.splitlines()[0],
            "attempt\tmember\tstatus\tresult_dir\tdetail",
        )
        self.assertIn("1\tperm.pair-share\tgreen\ta/1\tok", tsv)
        md = (directory / "summary.md").read_text()
        self.assertIn("status: **GREEN**", md)
        self.assertIn("| attempt | member | status | result_dir | detail |", md)
        self.assertIn("perm.pair-share", md)

        red = write_suite_summary(
            directory,
            "permissions.sharing",
            [
                {"attempt": 1, "member": "perm.pair-share", "status": "green", "result_dir": "a/1", "detail": "ok"},
                {"attempt": 1, "member": "perm.rbac-reload", "status": "red", "result_dir": "b/1", "detail": "failed"},
            ],
        )
        self.assertEqual(red["status"], "red")
        self.assertNotEqual(red["exitCode"], 0)
        self.assertIn("status: **RED**", (directory / "summary.md").read_text())
        self.assertIn("failed: 1", (directory / "summary.md").read_text())

        blocked = write_suite_summary(
            directory,
            "permissions.sharing",
            [{"attempt": 1, "member": "perm.pair-share", "status": "blocked", "result_dir": "a/1", "detail": "venus"}],
        )
        self.assertNotEqual(blocked["exitCode"], 0)
        self.assertEqual(blocked["status"], "red")

        empty = write_suite_summary(directory, "permissions.sharing", [])
        self.assertNotEqual(empty["exitCode"], 0)
        self.assertEqual(empty["status"], "blocked")
        self.assertIn("Empty selection is blocked", (directory / "summary.md").read_text())

        with self.assertRaises(EvidenceError):
            write_suite_summary(directory, "s", [{"attempt": 1, "member": "m", "status": "skipped"}])

    def test_suite_evidence_wrapper(self) -> None:
        suite = SuiteEvidence(self.root / "suites", "migration.proc", "suite-run-1")
        suite.add(1, "mig.c1-live-swap", "green", "a/1", "ok")
        suite.add(1, "mig.c2-negative-security", "red", "b/1", "bad")
        summary = suite.write()
        self.assertEqual(summary["exitCode"], 1)
        self.assertEqual(suite.exit_code, 1)
        self.assertTrue((suite.directory / "summary.tsv").is_file())
        self.assertTrue((suite.directory / "summary.md").is_file())
        with self.assertRaises(EvidenceError):
            SuiteEvidence(self.root / "suites", "migration.proc", "bad/id")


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
    count = 0
    for test in _iter_tests(suite):
        count += 1
        result = unittest.TestResult()
        test.run(result)
        name = test.id().split("EvidenceTests.", 1)[-1]
        if result.wasSuccessful():
            print(f"PASS: evidence/{name}")
        else:
            failed += 1
            print(f"FAIL: evidence/{name}")
            for _, trace in result.failures + result.errors:
                print(trace)
    if failed:
        print(f"FAIL: {failed} evidence test(s) failed")
        return 1
    print(f"PASS: evidence tests ({count} tests)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
