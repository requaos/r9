#!/usr/bin/env python3
"""Offline stdlib tests for gates/minimega/mm/render.py."""

from __future__ import annotations

import copy
import json
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

TESTS_DIR = Path(__file__).resolve().parent
MM_DIR = TESTS_DIR.parent
RENDER = MM_DIR / "render.py"
FIXTURES = TESTS_DIR / "fixtures"

sys.path.insert(0, str(TESTS_DIR))
from _schema import validate_rendered_plan  # noqa: E402

FORBIDDEN = re.compile(
    r"(?i)(^|[\s;])clear\s+(all|vm\s+config|namespace\s+all)([\s;]|$)"
)


def load_fixture(name: str) -> dict:
    return json.loads((FIXTURES / name).read_text())


def run_render(
    plan,
    *,
    out: Path,
    run_id: str = "run-01",
    namespace: str = "mm-run-01",
    venue_root: str = "/venue/run-01",
    qemu_system: str = "/usr/bin/qemu-system-aarch64",
    extra: list[str] | None = None,
    plan_path: Path | None = None,
):
    if plan_path is None:
        plan_path = out.parent / "plan.json"
        out.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(plan, str):
            plan_path.write_text(plan)
        else:
            plan_path.write_text(json.dumps(plan))
    cmd = [
        sys.executable,
        str(RENDER),
        "--plan",
        str(plan_path),
        "--out",
        str(out),
        "--run-id",
        run_id,
        "--namespace",
        namespace,
        "--venue-root",
        venue_root,
        "--qemu-system",
        qemu_system,
    ]
    if extra:
        cmd.extend(extra)
    return subprocess.run(cmd, capture_output=True, text=True)


def command_lines(text: str) -> list[str]:
    return [
        line
        for line in text.splitlines()
        if line.strip() and not line.lstrip().startswith("#")
    ]


class RendererTests(unittest.TestCase):
    def test_fixtures_validate_against_schema(self):
        for name in (
            "control-single-aarch64.json",
            "relay-4-aarch64.json",
            "relay-4-x86_64.json",
        ):
            errs = validate_rendered_plan(load_fixture(name))
            self.assertEqual(errs, [], f"{name}: {errs}")

    def test_control_single_aarch64(self):
        plan = load_fixture("control-single-aarch64.json")
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            out = tmp_path / "topology.mm"
            venue = "/venue/run-01"
            res = run_render(plan, out=out, venue_root=venue)
            self.assertEqual(res.returncode, 0, res.stderr)
            text = out.read_text()
            self.assertNotRegex(text, FORBIDDEN)
            self.assertNotIn("clear", text.lower())
            lines = command_lines(text)
            self.assertTrue(lines)
            for line in lines:
                self.assertTrue(line.startswith("namespace mm-run-01 "), line)
            self.assertNotIn("{runId}", text)
            self.assertNotIn("{node}", text)
            self.assertIn("vm config machine virt", text)
            self.assertNotIn("vm config machine virt,gic-version=3", text)
            self.assertIn(
                'vm config qemu-override "-M virt" "-M virt,gic-version=3"', text
            )
            self.assertIn("vm config cpu host", text)
            self.assertIn("vm config memory 1024", text)
            self.assertIn("vm config vcpus 2", text)
            self.assertIn("vm config snapshot false", text)
            self.assertIn("vm config backchannel true", text)
            self.assertIn("vm config qemu /usr/bin/qemu-system-aarch64", text)
            self.assertIn(
                "vm config qemu-override virtio-serial-pci,id=virtio-serial virtio-serial-pci,disable-legacy=on,id=virtio-serial",
                text,
            )
            self.assertIn("vm config kernel /venue/run-01/nodes/cpu01/kernel.elf", text)
            self.assertIn("-enable-kvm", text)
            self.assertIn(
                "-serial file:/venue/run-01/serial/cpu01.log", text
            )
            self.assertIn(
                "-dtb /venue/run-01/nodes/cpu01/virt-patched.dtb", text
            )
            self.assertIn(
                "-device loader,file=/venue/run-01/nodes/cpu01/boot-fossil.paq,addr=0x48000000",
                text,
            )
            self.assertIn(
                "vm config disks /venue/run-01/disks/run-01/cpu01/root.img,virtio,writeback",
                text,
            )
            self.assertNotIn("vm config net", text)
            self.assertNotIn("vm config cdrom", text)
            self.assertNotIn("vm start all", text)
            self.assertNotRegex(text, r"vm config disk(?!s)\b")
            self.assertEqual(text.count("vm launch kvm cpu01"), 1)
            self.assertEqual(text.count("vm start cpu01"), 1)
            self.assertLess(
                text.index("vm launch kvm cpu01"), text.index("vm start cpu01")
            )

            # deterministic
            out2 = tmp_path / "topology-2.mm"
            res2 = run_render(plan, out=out2, venue_root=venue)
            self.assertEqual(res2.returncode, 0, res2.stderr)
            self.assertEqual(out.read_text(), out2.read_text())

    def test_relay4_aarch64_unique_and_deterministic(self):
        plan = load_fixture("relay-4-aarch64.json")
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            out = tmp_path / "topology.mm"
            venue = "/venue/relay-01"
            res = run_render(plan, out=out, venue_root=venue)
            self.assertEqual(res.returncode, 0, res.stderr)
            text = out.read_text()
            self.assertNotRegex(text, FORBIDDEN)
            self.assertNotIn("clear", text.lower())
            names = ["cpu01", "cpu02", "cpu03", "cpu04"]
            for name in names:
                self.assertEqual(text.count(f"vm launch kvm {name}"), 1)
                self.assertEqual(text.count(f"vm start {name}"), 1)
                self.assertIn(f"{venue}/nodes/{name}/kernel.elf", text)
                self.assertIn(f"{venue}/nodes/{name}/virt-patched.dtb", text)
                self.assertIn(f"{venue}/nodes/{name}/boot-fossil.paq", text)
                self.assertIn(f"{venue}/serial/{name}.log", text)
            # disks expanded and unique; serial paths unique
            disk_paths = re.findall(r"vm config disks (\S+),virtio,writeback", text)
            self.assertEqual(len(disk_paths), 4)
            self.assertEqual(len(set(disk_paths)), 4)
            for name in names:
                self.assertIn(f"{venue}/disks/run-01/{name}/root.img", disk_paths)
            serial_paths = re.findall(r"-serial file:(\S+)", text)
            self.assertEqual(len(serial_paths), 4)
            self.assertEqual(len(set(serial_paths)), 4)
            self.assertEqual(text.count("vm config backchannel true"), 4)
            self.assertEqual(text.count("-enable-kvm"), 4)
            self.assertEqual(text.count("-device loader,file="), 4)
            self.assertIn("mega_bridge,121,virtio-net-pci-non-transitional", text)
            self.assertIn("mega_bridge,122,virtio-net-pci-non-transitional", text)
            self.assertIn("mega_bridge,123,virtio-net-pci-non-transitional", text)
            self.assertNotIn("vm start all", text)
            launches = [text.index(f"vm launch kvm {n}") for n in names]
            starts = [text.index(f"vm start {n}") for n in names]
            self.assertLess(max(launches), min(starts))
            for name in names:
                self.assertLess(lines_index(text, f"vm launch kvm {name}"),
                                lines_index(text, f"vm start {name}"))

    def test_relay4_x86_64_iso_channel(self):
        plan = load_fixture("relay-4-x86_64.json")
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            out = tmp_path / "topology.mm"
            venue = "/venue/x64-01"
            res = run_render(
                plan,
                out=out,
                venue_root=venue,
                qemu_system="/usr/bin/qemu-system-x86_64",
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            text = out.read_text()
            self.assertNotRegex(text, FORBIDDEN)
            self.assertNotIn("clear", text.lower())
            self.assertIn("vm config machine q35", text)
            self.assertNotIn("virt,gic-version", text)
            self.assertNotIn("-M virt", text)
            self.assertNotIn("vm config kernel", text)
            self.assertNotIn("vm config initrd", text)
            self.assertNotIn("vm config append", text)
            self.assertNotIn("-dtb", text)
            self.assertNotIn("loader,file=", text)
            self.assertNotIn("media=cdrom,if=none", text)
            self.assertNotIn("bus=xhci.0", text)
            self.assertIn("virtio-serial-pci,disable-legacy=on", text)
            names = ["cpu01", "cpu02", "cpu03", "cpu04"]
            for name in names:
                self.assertIn(
                    f"vm config cdrom {venue}/nodes/{name}/boot.iso", text
                )
                self.assertEqual(text.count(f"vm launch kvm {name}"), 1)
                self.assertEqual(text.count(f"vm start {name}"), 1)
                self.assertIn(f"-serial file:{venue}/serial/{name}.log", text)
            self.assertEqual(text.count("vm config backchannel true"), 4)
            disk_paths = re.findall(r"vm config disks (\S+),virtio,writeback", text)
            self.assertEqual(len(set(disk_paths)), 4)
            self.assertIn("mega_bridge,121,virtio-net-pci-non-transitional", text)
            self.assertIn("mega_bridge,123,virtio-net-pci-non-transitional", text)

    def test_custom_serial_dir_and_node_token_template(self):
        plan = load_fixture("relay-4-aarch64.json")
        for node in plan["nodes"]:
            node["disks"][0]["pathTemplate"] = "disks/{runId}/{node}/root.img"
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            out = tmp_path / "out" / "topology.mm"
            serial_dir = str(tmp_path / "serials")
            venue = str(tmp_path / "venue")
            res = run_render(
                plan,
                out=out,
                venue_root=venue,
                namespace="mm-custom-7",
                run_id="custom-7",
                extra=["--serial-dir", serial_dir],
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            text = out.read_text()
            for name in ("cpu01", "cpu02", "cpu03", "cpu04"):
                self.assertIn(f"-serial file:{serial_dir}/{name}.log", text)
                self.assertIn(
                    f"{venue}/disks/custom-7/{name}/root.img,virtio,writeback", text
                )
            for line in command_lines(text):
                self.assertTrue(line.startswith("namespace mm-custom-7 "), line)

    def test_path_with_spaces_is_quoted_for_minicli(self):
        plan = load_fixture("control-single-aarch64.json")
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "topology.mm"
            venue = "/venue/run with space"
            res = run_render(plan, out=out, venue_root=venue)
            self.assertEqual(res.returncode, 0, res.stderr)
            text = out.read_text()
            self.assertIn('"file:/venue/run with space/serial/cpu01.log"', text)
            self.assertIn(
                '"/venue/run with space/disks/run-01/cpu01/root.img,virtio,writeback"',
                text,
            )

    def test_rejects_malformed_and_forbidden_plans(self):
        base = load_fixture("relay-4-aarch64.json")
        cases = []

        def add(name, mutate):
            plan = copy.deepcopy(base)
            mutate(plan)
            cases.append((name, plan))

        add("missing_nodes", lambda p: p.pop("nodes"))
        add("empty_nodes", lambda p: p.__setitem__("nodes", []))
        add("bad_schema_version", lambda p: p.__setitem__("schemaVersion", "v0"))
        add("bad_arch", lambda p: p.__setitem__("arch", "riscv64"))
        add("bad_topology", lambda p: p.__setitem__("topology", "mesh-99"))
        add("bad_namespace_template", lambda p: p.__setitem__("namespaceTemplate", "mm-fixed"))
        add("global_clear_flag", lambda p: p["teardown"].__setitem__("globalClearAllowed", True))
        add("namespace_not_scoped", lambda p: p["teardown"].__setitem__("namespaceScopedOnly", False))
        add("cleanup_clear_all", lambda p: p["teardown"].__setitem__("cleanupCommands", ["clear all"]))
        add("cleanup_clear_vm_config", lambda p: p["teardown"].__setitem__("cleanupCommands", ["clear vm config"]))
        add("cleanup_clear_namespace_all", lambda p: p["teardown"].__setitem__("cleanupCommands", ["clear namespace all"]))
        add("commands_clear_all", lambda p: p.__setitem__("commands", ["vm config net 121; clear all"]))
        add("mm_payload_clear_vm_config", lambda p: p.__setitem__("mmPayloads", ["clear vm config"]))
        add("bootstring_clear", lambda p: p["nodes"][0].__setitem__("bootString", "bootargs=x clear all"))
        add("backchannel_private", lambda p: p["nodes"][0]["backchannel"].__setitem__("kind", "private-ndjson"))
        add("backchannel_optional", lambda p: p["nodes"][0]["backchannel"].__setitem__("required", False))
        add("backchannel_wrong_port", lambda p: p["nodes"][0]["backchannel"].__setitem__("virtioPortName", "cc-agent"))
        add("backchannel_missing", lambda p: p["nodes"][1].pop("backchannel"))
        add("duplicate_node_name", lambda p: p["nodes"][1].__setitem__("name", "cpu01"))
        add("bad_node_name", lambda p: p["nodes"][0].__setitem__("name", "../cpu01"))
        add("wildcard_node_name", lambda p: p["nodes"][0].__setitem__("name", "all"))
        add("mixed_node_arch", lambda p: p["nodes"][1].__setitem__("arch", "x86_64"))
        add("missing_node_image", lambda p: p["nodes"][0].pop("image"))
        add("missing_node_kernel", lambda p: p["nodes"][0].pop("kernel"))
        add("missing_node_initrd", lambda p: p["nodes"][0].pop("initrd"))
        add("bad_memory", lambda p: p["nodes"][0].__setitem__("memoryMiB", 0))
        add("bad_vcpus", lambda p: p["nodes"][0].__setitem__("vcpus", True))
        add("disk_writable_false", lambda p: p["nodes"][0]["disks"][0].__setitem__("writable", False))
        add("disk_unique_false", lambda p: p["nodes"][0]["disks"][0].__setitem__("unique", False))
        add("disk_size_zero", lambda p: p["nodes"][0]["disks"][0].__setitem__("sizeMiB", 0))
        add("disk_missing_runid", lambda p: p["nodes"][0]["disks"][0].__setitem__("pathTemplate", "disks/cpu01/root.img"))
        add("disk_absolute", lambda p: p["nodes"][0]["disks"][0].__setitem__("pathTemplate", "/tmp/{runId}/cpu01/root.img"))
        add("disk_traversal", lambda p: p["nodes"][0]["disks"][0].__setitem__("pathTemplate", "../{runId}/cpu01/root.img"))
        add("disk_unknown_token", lambda p: p["nodes"][0]["disks"][0].__setitem__("pathTemplate", "disks/{runId}/{node}/{other}/root.img"))
        add("disk_without_node", lambda p: p["nodes"][0]["disks"][0].__setitem__("pathTemplate", "disks/{runId}/shared/root.img"))
        add("disk_comma", lambda p: p["nodes"][0]["disks"][0].__setitem__("pathTemplate", "disks/{runId}/cpu01/a,b/root.img"))

        def duplicate_within_node(p):
            p["nodes"][0]["disks"].append(copy.deepcopy(p["nodes"][0]["disks"][0]))

        add("duplicate_disk_template_same_node", duplicate_within_node)

        def shared_disk_path(p):
            p["nodes"][1]["disks"][0]["pathTemplate"] = "disks/{runId}/cpu01/root.img"

        add("shared_disk_literal_path", shared_disk_path)

        def shared_disk_token(p):
            # schema-valid literal node template on two nodes with the same node token
            p["nodes"][0]["disks"][0]["pathTemplate"] = "disks/{runId}/cpu01/root.img"
            p["nodes"][1]["disks"][0]["pathTemplate"] = "disks/{runId}/cpu01/root.img"

        add("shared_disk_template", shared_disk_token)
        add("vlan_zero", lambda p: p["nodes"][0]["networks"][0].__setitem__("vlanId", 0))
        add("vlan_too_high", lambda p: p["nodes"][0]["networks"][0].__setitem__("vlanId", 4095))
        add("multi_node_empty_networks", lambda p: p["nodes"][1].__setitem__("networks", []))
        add("all_multi_node_networks_empty", lambda p: [n.__setitem__("networks", []) for n in p["nodes"]])
        add("empty_images", lambda p: p.__setitem__("images", []))
        add("image_arch_mismatch", lambda p: p["images"][0].__setitem__("arch", "x86_64"))
        add("empty_capabilities", lambda p: p.__setitem__("capabilitiesRequired", []))
        add("missing_teardown", lambda p: p.pop("teardown"))

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            for idx, (name, plan) in enumerate(cases):
                out = tmp_path / f"bad-{idx}.mm"
                res = run_render(plan, out=out)
                self.assertNotEqual(res.returncode, 0, f"case {name} unexpectedly passed")
                self.assertIn("render.py: error:", res.stderr, f"case {name}: {res.stderr}")
                self.assertFalse(out.exists(), f"case {name} wrote output")

            # malformed JSON and missing plan file
            out = tmp_path / "bad-json.mm"
            res = run_render("{not json", out=out)
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("render.py: error:", res.stderr)
            out_missing = tmp_path / "missing.mm"
            res = run_render(None, out=out_missing, plan_path=tmp_path / "absent.json")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("render.py: error:", res.stderr)

    def test_rejects_bad_cli_context(self):
        plan = load_fixture("control-single-aarch64.json")
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            out = tmp_path / "out.mm"
            bad_contexts = [
                {"namespace": "default"},
                {"namespace": "global"},
                {"namespace": "minimega"},
                {"namespace": "mm/run"},
                {"namespace": ""},
                {"run_id": "../escape"},
                {"run_id": "bad id"},
                {"venue_root": "relative/venue"},
                {"venue_root": "/tmp/../escape"},
                {"qemu_system": ""},
                {"extra": ["--serial-dir", "relative/serial"]},
                {"extra": ["--serial-dir", "/tmp/../serial"]},
            ]
            for idx, kwargs in enumerate(bad_contexts):
                res = run_render(plan, out=tmp_path / f"bad-{idx}.mm", **kwargs)
                self.assertNotEqual(res.returncode, 0, f"context {kwargs} passed")
                self.assertIn("render.py: error:", res.stderr)


def lines_index(text: str, needle: str) -> int:
    for idx, line in enumerate(text.splitlines()):
        if needle in line:
            return idx
    raise AssertionError(f"missing {needle!r}")


if __name__ == "__main__":
    unittest.main()
