#!/usr/bin/env python3
"""Offline host tests for the per-attempt namespace/disk/VM lifecycle."""

from __future__ import annotations

import json
import os
import re
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

TEST_DIR = Path(__file__).resolve().parent
REPO_ROOT = TEST_DIR.parents[3]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))
if str(TEST_DIR) not in sys.path:
    sys.path.insert(0, str(TEST_DIR))

from gates.minimega.runner import lifecycle  # noqa: E402
from gates.minimega.runner.evidence import AttemptEvidence, EvidenceError  # noqa: E402
from gates.minimega.runner.lifecycle import (  # noqa: E402
    FORBIDDEN_GLOBAL_CLEAR_RE,
    LifecycleError,
    Materialized,
    collect_artifacts,
    cleanup,
    expand_template,
    launch,
    make_namespace,
    make_run_id,
    materialize,
    namespace_cleanup_commands,
    validate_mm_text,
    validate_owned_namespace,
)
from _support import (  # noqa: E402
    FakeVenue,
    FakeVenueCmdOnly,
    make_aarch64_plan,
    make_fake_repo,
    make_fdtput_stub,
    make_iso_builder_stub,
    make_x86_64_plan,
)


def load_valid_plan() -> dict:
    path = REPO_ROOT / "gates/minimega/tests/registry/valid-plan.json"
    return json.loads(path.read_text(encoding="utf-8"))


class LifecycleTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="r9-mm-lifecycle-test-")
        self.base = Path(self.tmp.name)
        self.workroot = self.base / "venue"
        self.bin_dir = self.base / "bin"
        self.fdtput_log = self.base / "fdtput.log"
        make_fdtput_stub(self.bin_dir, self.fdtput_log)
        self.repo = make_fake_repo(self.base)
        dtb = self.repo / "target/kernel/aarch64/lib/virt-gicv3.dtb"
        dtb.parent.mkdir(parents=True, exist_ok=True)
        dtb.write_text("DTB-FROM-PLAN", encoding="utf-8")
        self.venue = FakeVenue(self.workroot, bin_dir=self.bin_dir)
        self.evidence_root = self.base / "evidence"
        self.plan = make_aarch64_plan(load_valid_plan())
        self.run_id = "run-01"
        self.namespace = make_namespace(self.run_id)
        self.outputs = self._make_aarch64_outputs()

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def _make_aarch64_outputs(self) -> dict[str, str]:
        build = self.base / "build-aarch64"
        outputs: dict[str, str] = {}
        for node in self.plan["nodes"]:
            name = node["name"]
            image_dir = build / f"image-{name}"
            image_dir.mkdir(parents=True, exist_ok=True)
            (image_dir / "root.img").write_text(f"image-{name}", encoding="utf-8")
            outputs[f"minimega-image-aarch64-{name}"] = str(image_dir)
        kernel = build / "kernel"
        kernel.mkdir(parents=True, exist_ok=True)
        (kernel / "kernel-virt.elf").write_text("KERNEL", encoding="utf-8")
        outputs["kernel-virt-minimega"] = str(kernel)
        initrd = build / "initrd"
        initrd.mkdir(parents=True, exist_ok=True)
        (initrd / "boot-fossil.paq").write_text("INITRD", encoding="utf-8")
        outputs["initrd-fossil-a64"] = str(initrd)
        return outputs

    def _new_evidence(self, run_id: str) -> AttemptEvidence:
        return AttemptEvidence(self.evidence_root, self.plan["experimentId"], run_id)

    def _materialize(self, run_id: str | None = None, namespace: str | None = None, venue=None, plan=None):
        run = run_id or self.run_id
        ns = namespace or make_namespace(run)
        evidence = self._new_evidence(run)
        mat = materialize(
            venue or self.venue,
            plan or self.plan,
            run,
            ns,
            evidence,
            build_outputs=self.outputs,
            repo=self.repo,
            qemu_system="/usr/bin/qemu-system-test",
        )
        return mat, evidence

    def test_run_id_namespace_template_and_cleanup_commands(self) -> None:
        first = make_run_id("perm.pair-share", 1, "aarch64")
        second = make_run_id("perm.pair-share", 2, "aarch64")
        self.assertNotEqual(first, second)
        for token in (first, second):
            self.assertRegex(token, r"^[A-Za-z0-9._-]+$")
            self.assertIn("aarch64", token)
            self.assertNotIn("..", token)
        with self.assertRaises(LifecycleError):
            make_run_id("", 1, "aarch64")
        with self.assertRaises(LifecycleError):
            make_run_id("perm.x", 0, "aarch64")

        ns = make_namespace(first)
        self.assertTrue(ns.startswith("mm-"))
        self.assertEqual(validate_owned_namespace(ns), ns)
        for unsafe in ("", "minimega", "default", "all", "mm-", "foo", "mm-a/b", "mm-..", "-mm-x", "mm-a b"):
            with self.subTest(unsafe=unsafe):
                with self.assertRaises(LifecycleError):
                    validate_owned_namespace(unsafe)
                with self.assertRaises(LifecycleError):
                    namespace_cleanup_commands(unsafe)
        commands = namespace_cleanup_commands(ns)
        self.assertEqual(commands, [f"clear namespace {ns}"])
        for command in commands:
            self.assertIsNone(FORBIDDEN_GLOBAL_CLEAR_RE.search(command))
            self.assertNotIn("clear all", command)
            self.assertNotIn("clear vm config", command)

        self.assertEqual(expand_template("disks/{runId}/{node}.qcow2", "r1", "cpu01"), "disks/r1/cpu01.qcow2")
        self.assertEqual(expand_template("runs/{runId}/cpu01-{node}.img", "r1", "cpu01"), "runs/r1/cpu01-cpu01.img")
        for bad in ("/abs/{runId}/{node}", "../{runId}/{node}", "disks/../{runId}/{node}", "disks/{runId}/{unknown}", ""):
            with self.subTest(bad=bad):
                with self.assertRaises(LifecycleError):
                    expand_template(bad, "r1", "cpu01")

    def test_materialize_aarch64_full_flow(self) -> None:
        mat, evidence = self._materialize()
        self.assertEqual(mat.venue_root, f"{self.venue.workroot}/{self.run_id}")
        self.assertTrue(Path(mat.venue_root).is_dir())
        self.assertEqual(mat.namespace, self.namespace)
        self.assertEqual(mat.run_id, self.run_id)
        self.assertEqual(mat.experiment_id, "perm.pair-share")
        self.assertEqual(mat.arch, "aarch64")
        self.assertEqual(mat.mm_path, f"{mat.venue_root}/topology.mm")
        self.assertTrue(Path(mat.mm_path).is_file())
        self.assertEqual(mat.qemu_system, "/usr/bin/qemu-system-test")
        self.assertEqual(mat.serial_paths["fossil01"], f"{mat.venue_root}/serial/fossil01.log")
        self.assertEqual(mat.nodes, mat.node_paths)

        # Disks: unique per node, expanded inside the owned run dir, root.img copied.
        self.assertEqual(len(mat.disks), 2)
        paths = [disk["path"] for disk in mat.disks]
        self.assertEqual(len(paths), len(set(paths)))
        for disk in mat.disks:
            self.assertTrue(disk["writable"])
            self.assertTrue(disk["owned"])
            self.assertIn(self.run_id, disk["path"])
            self.assertIn(disk["node"], disk["path"])
            self.assertTrue(disk["path"].startswith(mat.venue_root + "/"))
            self.assertEqual(Path(disk["path"]).read_text(), f"image-{disk['node']}")
        self.assertIn("disks/fossil01-root.qcow2", next(d["path"] for d in mat.disks if d["node"] == "fossil01"))
        self.assertIn("disks/cpu01-root.qcow2", next(d["path"] for d in mat.disks if d["node"] == "cpu01"))

        # Boot artifacts and DTB patch inside the venue.
        for node in ("fossil01", "cpu01"):
            paths_for_node = mat.node_paths[node]
            self.assertEqual(Path(paths_for_node["kernel"]).read_text(), "KERNEL")
            self.assertEqual(Path(paths_for_node["initrd"]).read_text(), "INITRD")
            self.assertEqual(Path(paths_for_node["dtb"]).read_text(), "DTB-FROM-PLAN")
            self.assertTrue(Path(paths_for_node["kernel"]).is_file())
        fdtput_text = self.fdtput_log.read_text(encoding="utf-8")
        self.assertIn("/chosen bootargs console=ttyAMA0", fdtput_text)
        self.assertIn("/chosen linux,initrd-start 0 48000000", fdtput_text)
        expected_end = format(0x48000000 + len("INITRD"), "x")
        self.assertIn(f"/chosen linux,initrd-end 0 {expected_end}", fdtput_text)
        # Patched twice (one per node).
        self.assertEqual(len(fdtput_text.strip().splitlines()), 6)

        # Rendered topology and evidence metadata.
        rendered = Path(mat.mm_path).read_text()
        self.assertIn(self.namespace, rendered)
        self.assertIn(self.run_id, rendered)
        self.assertIn(mat.venue_root, rendered)
        self.assertIn("/usr/bin/qemu-system-test", rendered)
        self.assertIsNone(FORBIDDEN_GLOBAL_CLEAR_RE.search(rendered))
        self.assertEqual((evidence.path / "topology.mm").read_text(), rendered)

        images = json.loads((evidence.path / "images.json").read_text())
        self.assertEqual(images["runId"], self.run_id)
        self.assertEqual(images["arch"], "aarch64")
        self.assertEqual(images["images"], self.plan["images"])
        self.assertIn("fossil01", images["nodes"])
        self.assertEqual(images["nodes"]["fossil01"]["imageAttr"], "minimega-image-aarch64-fossil01")
        experiment = json.loads((evidence.path / "experiment.json").read_text())
        self.assertEqual(experiment["experimentId"], "perm.pair-share")
        self.assertEqual(experiment["runId"], self.run_id)
        self.assertEqual(experiment["namespace"], self.namespace)
        self.assertEqual(experiment["arch"], "aarch64")
        self.assertEqual(experiment["venueRoot"], mat.venue_root)
        self.assertEqual(experiment["disks"], mat.disks)
        self.assertEqual(experiment["plan"], self.plan)

        # No writable disks, keys, or boot artifacts copied into evidence.
        evidence_files = sorted(p.relative_to(evidence.path).as_posix() for p in evidence.path.rglob("*") if p.is_file())
        self.assertIn("experiment.json", evidence_files)
        self.assertIn("images.json", evidence_files)
        self.assertIn("topology.mm", evidence_files)
        for name in evidence_files:
            self.assertNotRegex(name, r"\.(img|raw|qcow2|qcow|sock|pem|key|priv)$")
            self.assertNotIn("disks/", name)
            self.assertNotIn("keys/", name)
        self.assertFalse(any(p.read_text(errors="ignore") == "image-fossil01" for p in evidence.path.rglob("*") if p.is_file()))

        # Launch records the owned namespace and rendered path.
        result = launch(self.venue, self.plan, mat, timeout=123)
        self.assertEqual(result, "read ok")
        self.assertIn(("read_file", mat.mm_path, self.namespace, 123), self.venue.minimega_calls)
        for script in self.venue.shell_scripts:
            self.assertIsNone(FORBIDDEN_GLOBAL_CLEAR_RE.search(script), script)

        # A second materialize for the same run refuses the non-fresh directory.
        with self.assertRaises(LifecycleError) as ctx:
            materialize(
                self.venue,
                self.plan,
                self.run_id,
                self.namespace,
                AttemptEvidence(self.evidence_root, "perm.pair-share", "run-fresh-check"),
                build_outputs=self.outputs,
                repo=self.repo,
                qemu_system="/usr/bin/qemu-system-test",
            )
        self.assertEqual(ctx.exception.name, "run_dir_exists")
        self.assertTrue(Path(mat.mm_path).is_file())

    def test_materialize_x86_64_iso_flow(self) -> None:
        plan = make_x86_64_plan()
        venue = FakeVenue(self.workroot, bin_dir=self.bin_dir)
        self.assertEqual(self.plan["arch"], "aarch64")
        build = self.base / "build-x86_64"
        image_dir = build / "image-cpu01"
        image_dir.mkdir(parents=True)
        (image_dir / "root.img").write_text("x86-image", encoding="utf-8")
        kernel_dir = build / "kernel"
        kernel_dir.mkdir(parents=True)
        (kernel_dir / "kernel-x64.elf").write_text("X64-KERNEL", encoding="utf-8")
        initrd_dir = build / "initrd"
        initrd_dir.mkdir(parents=True)
        (initrd_dir / "boot-fossil.paq").write_text("X64-INITRD", encoding="utf-8")
        iso_log = self.base / "iso.log"
        iso_builder = make_iso_builder_stub(build / "iso-builder/bin/r9-iso-builder", iso_log)
        outputs = {
            "minimega-image-x86_64-cpu01": str(image_dir),
            "kernel-x64-minimega": str(kernel_dir),
            "initrd-fossil-x64": str(initrd_dir),
            "iso-builder": str(iso_builder),
        }
        run_id = "run-x64"
        namespace = make_namespace(run_id)
        evidence = AttemptEvidence(self.evidence_root, plan["experimentId"], run_id)
        mat = materialize(
            venue,
            plan,
            run_id,
            namespace,
            evidence,
            build_outputs=outputs,
            repo=self.repo,
            qemu_system="/usr/bin/qemu-system-x86_64",
        )
        node = mat.node_paths["cpu01"]
        self.assertIn("iso", node)
        self.assertNotIn("dtb", node)
        self.assertEqual(Path(node["kernel"]).read_text(), "X64-KERNEL")
        self.assertEqual(Path(node["initrd"]).read_text(), "X64-INITRD")
        iso_text = Path(node["iso"]).read_text()
        self.assertIn("ISO kernel=", iso_text)
        self.assertIn("--append=console=ttyS0", iso_text)
        self.assertIn("bootfs.paq", iso_text)
        self.assertFalse(self.fdtput_log.exists())
        self.assertEqual(Path(mat.disks[0]["path"]).read_text(), "x86-image")
        for script in venue.shell_scripts:
            self.assertIsNone(FORBIDDEN_GLOBAL_CLEAR_RE.search(script), script)
        cleanup(venue, mat)

    def test_renderer_global_clear_rejected(self) -> None:
        for extra in ("clear all", "clear namespace all", "clear vm config", "CLEAR ALL", "clear vm config; vm flush"):
            with self.subTest(extra=extra):
                venue = FakeVenue(self.workroot, bin_dir=self.bin_dir)
                run_id = f"run-bad-{abs(hash(extra)) % 100000}"
                evidence = AttemptEvidence(self.evidence_root, self.plan["experimentId"], run_id)
                with mock.patch.dict(os.environ, {"R9_TEST_MM_EXTRA": extra}):
                    with self.assertRaises(LifecycleError) as ctx:
                        materialize(
                            venue,
                            self.plan,
                            run_id,
                            make_namespace(run_id),
                            evidence,
                            build_outputs=self.outputs,
                            repo=self.repo,
                            qemu_system="/usr/bin/qemu-system-test",
                        )
                self.assertEqual(ctx.exception.name, "global_clear_forbidden")
                self.assertFalse((Path(venue.workroot) / run_id).exists())
                self.assertFalse((evidence.path / "topology.mm").exists())

        validate_mm_text("namespace create mm-run-01\nvm launch kvm cpu01\n", "mm-run-01")
        with self.assertRaises(LifecycleError):
            validate_mm_text("clear namespace mm-other-run\n", "mm-run-01")
        with self.assertRaises(LifecycleError):
            validate_mm_text("clear namespace all\n", "mm-run-01")
        with self.assertRaises(LifecycleError):
            validate_mm_text("clear vm config\n", "mm-run-01")
        with self.assertRaises(LifecycleError):
            validate_mm_text("", "mm-run-01")

    def test_invalid_plan_and_unsafe_namespace_and_missing_renderer(self) -> None:
        bad_plan = json.loads(
            (REPO_ROOT / "gates/minimega/tests/registry/invalid-global-clear-plan.json").read_text(encoding="utf-8")
        )
        evidence = AttemptEvidence(self.evidence_root, "perm.pair-share", "run-invalid-plan")
        with self.assertRaises(LifecycleError) as ctx:
            materialize(self.venue, bad_plan, "run-invalid-plan", "mm-run-invalid-plan", evidence, build_outputs=self.outputs, repo=self.repo)
        self.assertEqual(ctx.exception.name, "plan_invalid")

        with self.assertRaises(LifecycleError) as ctx:
            materialize(self.venue, self.plan, "run-unsafe-ns", "default", evidence, build_outputs=self.outputs, repo=self.repo)
        self.assertEqual(ctx.exception.name, "unsafe_namespace")

        empty_repo = self.base / "empty-renderer-repo"
        (empty_repo / "target/kernel/aarch64/lib").mkdir(parents=True)
        (empty_repo / "target/kernel/aarch64/lib/virt-gicv3.dtb").write_text("DTB", encoding="utf-8")
        evidence2 = AttemptEvidence(self.evidence_root, "perm.pair-share", "run-no-renderer")
        with self.assertRaises(LifecycleError) as ctx:
            materialize(self.venue, self.plan, "run-no-renderer", "mm-run-no-renderer", evidence2, build_outputs=self.outputs, repo=empty_repo)
        self.assertEqual(ctx.exception.name, "renderer_missing")

        # Existing run dir is refused before any writes.
        existing_root = self.base / "existing-venue" / "run-existing"
        existing_root.mkdir(parents=True)
        marker = existing_root / "marker.txt"
        marker.write_text("keep", encoding="utf-8")
        venue2 = FakeVenue(self.base / "existing-venue", bin_dir=self.bin_dir)
        evidence3 = AttemptEvidence(self.evidence_root, "perm.pair-share", "run-existing")
        with self.assertRaises(LifecycleError) as ctx:
            materialize(
                venue2,
                self.plan,
                "run-existing",
                "mm-run-existing",
                evidence3,
                build_outputs=self.outputs,
                repo=self.repo,
                qemu_system="/usr/bin/qemu-system-test",
            )
        self.assertEqual(ctx.exception.name, "run_dir_exists")
        self.assertEqual(marker.read_text(), "keep")

    def test_default_build_outputs_uses_nix_build(self) -> None:
        run_id = "run-nixbuild"
        evidence = AttemptEvidence(self.evidence_root, self.plan["experimentId"], run_id)
        with mock.patch.object(lifecycle.plan_module, "nix_build", return_value=self.outputs) as built:
            mat = materialize(
                self.venue,
                self.plan,
                run_id,
                make_namespace(run_id),
                evidence,
                repo=self.repo,
                qemu_system="/usr/bin/qemu-system-test",
            )
        self.assertTrue(built.called)
        called_repo, called_attrs = built.call_args.args
        self.assertEqual(Path(called_repo), self.repo)
        self.assertIn("minimega-image-aarch64-fossil01", called_attrs)
        self.assertIn("kernel-virt-minimega", called_attrs)
        self.assertIn("initrd-fossil-a64", called_attrs)
        self.assertTrue(Path(mat.mm_path).is_file())
        cleanup(self.venue, mat)

    def test_launch_cmd_fallback_and_unowned_mm_path(self) -> None:
        venue = FakeVenueCmdOnly(self.workroot, bin_dir=self.bin_dir)
        mat, _ = self._materialize(run_id="run-cmd", venue=venue)
        launch(venue, self.plan, mat, timeout=77)
        read_calls = [call for call in venue.minimega_calls if call[0] == "cmd"]
        self.assertEqual(len(read_calls), 1)
        self.assertIn("read", str(read_calls[0][1]))
        self.assertIn(mat.mm_path, str(read_calls[0][1]))
        self.assertEqual(read_calls[0][2], "mm-run-cmd")
        bad = Materialized(
            venue_root=mat.venue_root,
            namespace=mat.namespace,
            run_id=mat.run_id,
            mm_path="/tmp/other/topology.mm",
        )
        with self.assertRaises(LifecycleError) as ctx:
            launch(venue, self.plan, bad)
        self.assertEqual(ctx.exception.name, "mm_path_unowned")

    def test_cleanup_owned_namespace_and_run_dir(self) -> None:
        mat, _ = self._materialize(run_id="run-clean")
        sibling = Path(self.venue.workroot) / "sibling-run"
        sibling.mkdir(parents=True)
        (sibling / "keep.txt").write_text("other run", encoding="utf-8")

        report = cleanup(self.venue, mat)
        self.assertTrue(report["ok"], report)
        self.assertTrue(report["namespaceCleared"])
        self.assertTrue(report["runDirRemoved"])
        self.assertEqual(self.venue.cleanup_calls, ["mm-run-clean"])
        self.assertFalse(Path(mat.venue_root).exists())
        self.assertEqual((sibling / "keep.txt").read_text(), "other run")
        for script in self.venue.shell_scripts:
            self.assertIsNone(FORBIDDEN_GLOBAL_CLEAR_RE.search(script), script)

        # Idempotent second cleanup.
        again = cleanup(self.venue, mat)
        self.assertTrue(again["ok"], again)
        self.assertEqual(self.venue.cleanup_calls, ["mm-run-clean", "mm-run-clean"])
        self.assertEqual((sibling / "keep.txt").read_text(), "other run")

        # keep_run_dir preserves the run scratch after clearing the namespace.
        mat2, _ = self._materialize(run_id="run-keep")
        kept = cleanup(self.venue, mat2, keep_run_dir=True)
        self.assertTrue(kept["ok"], kept)
        self.assertTrue(kept["keptRunDir"])
        self.assertFalse(kept["runDirRemoved"])
        self.assertTrue(Path(mat2.venue_root).is_dir())
        self.assertIn("mm-run-keep", self.venue.cleanup_calls)

        # Failed namespace cleanup is reported, not raised, and runner can mark the leg failed.
        mat3, _ = self._materialize(run_id="run-failclean")
        self.venue.cleanup_should_fail = True
        failed = cleanup(self.venue, mat3)
        self.assertFalse(failed["ok"])
        self.assertFalse(failed["namespaceCleared"])
        self.assertTrue(any("cleanup_namespace" in err for err in failed["errors"]))
        self.assertEqual("run-failclean", mat3.run_id)
        self.venue.cleanup_should_fail = False

        # Unsafe namespace is refused without touching namespace or run dir.
        unsafe_dir = Path(self.venue.workroot) / "run-unsafe"
        unsafe_dir.mkdir(parents=True)
        (unsafe_dir / "marker").write_text("keep", encoding="utf-8")
        unsafe = Materialized(
            venue_root=str(unsafe_dir),
            namespace="default",
            run_id="run-unsafe",
        )
        before_calls = list(self.venue.cleanup_calls)
        refused = cleanup(self.venue, unsafe)
        self.assertFalse(refused["ok"])
        self.assertEqual(self.venue.cleanup_calls, before_calls)
        self.assertTrue(unsafe_dir.is_dir())
        self.assertEqual((unsafe_dir / "marker").read_text(), "keep")

    def test_collect_artifacts_allowlisted(self) -> None:
        mat, evidence = self._materialize(run_id="run-collect")
        for node, path in mat.serial_paths.items():
            Path(path).parent.mkdir(parents=True, exist_ok=True)
            Path(path).write_text(f"serial {node}\n", encoding="utf-8")
        response_root = Path(self.venue.minimega_files_root) / mat.namespace / "miniccc_responses"
        safe_response = response_root / "1" / "vm-uuid" / "stdout.txt"
        safe_response.parent.mkdir(parents=True, exist_ok=True)
        safe_response.write_text("command stdout\n", encoding="utf-8")
        meta_response = response_root / "1" / "vm-uuid" / "meta.json"
        meta_response.write_text('{"exit": 0}\n', encoding="utf-8")
        (response_root / "keys").mkdir(parents=True)
        (response_root / "keys" / "server.pem").write_text("SECRET", encoding="utf-8")
        (response_root / "root.img").write_text("DISK", encoding="utf-8")
        (response_root / "1" / "vm-uuid" / "id_rsa").write_text("KEY", encoding="utf-8")
        (response_root / "1" / "vm-uuid" / "control.sock").write_text("SOCK", encoding="utf-8")
        qemu_root = Path(self.venue.minimega_state_root) / "namespaces" / mat.namespace / "vm-uuid"
        qemu_root.mkdir(parents=True, exist_ok=True)
        (qemu_root / "qemu.log").write_text("qemu log\n", encoding="utf-8")
        (qemu_root / "disk.img").write_text("DISK", encoding="utf-8")
        (qemu_root / "keys").mkdir()
        (qemu_root / "keys" / "secret.log").write_text("SECRET LOG", encoding="utf-8")

        copied_calls: list[tuple[str, str]] = []

        def injected_copy(remote: str, local: Path) -> None:
            copied_calls.append((remote, str(local)))
            self.venue.copy_from(remote, local)

        report = collect_artifacts(self.venue, mat, evidence, copy_from=injected_copy)
        self.assertTrue(report["ok"], report)
        self.assertEqual(report["errors"], [])
        self.assertEqual(sorted(report["serial"]), ["serial/cpu01.log", "serial/fossil01.log"])
        self.assertIn("cc-responses/1/vm-uuid/stdout.txt", report["cc_responses"])
        self.assertIn("cc-responses/1/vm-uuid/meta.json", report["cc_responses"])
        self.assertIn("serial/qemu/vm-uuid/qemu.log", report["qemu_logs"])
        self.assertTrue(copied_calls)

        evidence_files = sorted(p.relative_to(evidence.path).as_posix() for p in evidence.path.rglob("*") if p.is_file())
        self.assertIn("serial/fossil01.log", evidence_files)
        self.assertIn("serial/cpu01.log", evidence_files)
        self.assertIn("cc-responses/1/vm-uuid/stdout.txt", evidence_files)
        self.assertIn("cc-responses/1/vm-uuid/meta.json", evidence_files)
        self.assertIn("serial/qemu/vm-uuid/qemu.log", evidence_files)
        self.assertEqual((evidence.path / "serial" / "fossil01.log").read_text(), "serial fossil01\n")
        for name in evidence_files:
            self.assertNotRegex(name, r"\.(img|raw|qcow2|sock|pem|key|priv)$")
            self.assertNotIn("keys/", name)
            self.assertNotIn("id_rsa", name)
        skipped = " ".join(report["skipped"])
        self.assertIn("keys/server.pem", skipped)
        self.assertIn("root.img", skipped)
        self.assertIn("id_rsa", skipped)
        self.assertIn("control.sock", skipped)
        self.assertIn("keys/secret.log", skipped)

        # Missing serial paths are reported, not raised (unless strict=True).
        mat_missing, evidence_missing = self._materialize(run_id="run-collect-missing")
        cleanup(self.venue, mat_missing)
        missing = collect_artifacts(self.venue, mat_missing, evidence_missing)
        self.assertFalse(missing["ok"])
        self.assertTrue(missing["errors"])
        with self.assertRaises(LifecycleError):
            collect_artifacts(self.venue, mat_missing, evidence_missing, strict=True)

    def test_result_disks_shape(self) -> None:
        mat, _ = self._materialize(run_id="run-disks")
        disks = mat.result_disks()
        self.assertEqual(len(disks), 2)
        for disk in disks:
            self.assertEqual(set(disk.keys()), {"node", "path", "writable", "owned"})
            self.assertTrue(disk["writable"])
            self.assertTrue(disk["owned"])
        cleanup(self.venue, mat)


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
        name = test.id().split("LifecycleTests.", 1)[-1]
        if result.wasSuccessful():
            print(f"PASS: lifecycle/{name}")
        else:
            failed += 1
            print(f"FAIL: lifecycle/{name}")
            for _, trace in result.failures + result.errors:
                print(trace)
    if failed:
        print(f"FAIL: {failed} lifecycle test(s) failed")
        return 1
    print(f"PASS: lifecycle tests ({count} tests)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
