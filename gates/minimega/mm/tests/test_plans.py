#!/usr/bin/env python3
"""Dry-run Nix plan evaluation tests for gates/minimega/mm/eval.nix.

The tests call the real LaunchPlan/r9Image evaluator with a synthetic flake
package overlay for the integration-owned kernel/initrd/iso-builder attrs
(their store paths are placeholders here; nothing is built).  Set
MM_TEST_ALL=1 or pass --all to evaluate every registered experiment on both
architectures.
"""

from __future__ import annotations

import json
import os
import platform
import subprocess
import sys
import unittest
from pathlib import Path

TESTS_DIR = Path(__file__).resolve().parent
MM_DIR = TESTS_DIR.parent
MINIMEGA_DIR = MM_DIR.parent
REPO_ROOT = MINIMEGA_DIR.parents[1]

sys.path.insert(0, str(TESTS_DIR))
from _schema import validate_rendered_plan  # noqa: E402


def default_host_system(arch: str) -> str:
    system = platform.system()
    machine = platform.machine().lower()
    if system == "Darwin":
        return "aarch64-darwin"
    if system == "Linux":
        if machine in ("aarch64", "arm64"):
            return "aarch64-linux"
        return "x86_64-linux"
    return "x86_64-linux"


def eval_plans(
    specs: list[tuple[str, str | None]],
    arch: str,
    host_system: str | None = None,
) -> dict:
    host = host_system or default_host_system(arch)
    payload = [
        {"id": exp_id, "topology": topology}
        for exp_id, topology in specs
    ]
    package_keys = sorted({host, "x86_64-linux"})
    package_entries = "\n".join(
        f'      {json.dumps(key)} = packagesFor {json.dumps(key)};'
        for key in package_keys
    )
    nix_expr = f"""
let
  repoPath = {json.dumps(str(REPO_ROOT))};
  flake0 = builtins.getFlake ("path:" + repoPath);
  lib = flake0.inputs.nixpkgs.lib;
  fakePkg = name: {{ outPath = "/nix/store/00000000000000000000000000000000-" + name; }};
  packagesFor = _system: {{
    "kernel-virt-minimega" = fakePkg "kernel-virt-minimega";
    "kernel-x64-minimega" = fakePkg "kernel-x64-minimega";
    "initrd-fossil-a64" = fakePkg "initrd-fossil-a64";
    "initrd-fossil-x64" = fakePkg "initrd-fossil-x64";
    "iso-builder" = fakePkg "iso-builder";
  }};
  fakeFlake = {{
    r9Image = flake0.r9Image;
    packages = {{
{package_entries}
    }};
  }};
  evalPlan = import (builtins.toPath (repoPath + "/gates/minimega/mm/eval.nix"));
  specs = builtins.fromJSON {json.dumps(json.dumps(payload))};
  plans = map (spec: {{
    name = spec.id;
    value = evalPlan {{
      inherit lib;
      flake = fakeFlake;
      hostSystem = {json.dumps(host)};
      experimentId = spec.id;
      arch = {json.dumps(arch)};
      topology = if spec.topology == null then null else spec.topology;
    }};
  }}) specs;
in builtins.listToAttrs plans
"""
    proc = subprocess.run(
        ["nix", "eval", "--impure", "--json", "--expr", nix_expr],
        cwd=str(REPO_ROOT),
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"nix eval failed for {arch} ({host}):\nSTDOUT:\n{proc.stdout[-2000:]}\nSTDERR:\n{proc.stderr[-4000:]}"
        )
    return json.loads(proc.stdout)


def registry_experiment_ids() -> list[str]:
    proc = subprocess.run(
        ["nix", "eval", "--json", "--file", "gates/minimega/registry.nix"],
        cwd=str(REPO_ROOT),
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        raise RuntimeError(proc.stderr)
    return [e["id"] for e in json.loads(proc.stdout)["experiments"]]


class PlanEvalTests(unittest.TestCase):
    maxDiff = None

    def assert_valid_plan(self, plan: dict, exp_id: str, arch: str):
        self.assertEqual(plan["experimentId"], exp_id)
        self.assertEqual(plan["arch"], arch)
        errs = validate_rendered_plan(plan)
        self.assertEqual(errs, [], f"{exp_id}/{arch}: {errs}")
        self.assertTrue(plan["namespaceTemplate"].count("{runId}") == 1)
        self.assertEqual(plan["renderPath"], "topology.mm")
        self.assertIs(plan["teardown"]["namespaceScopedOnly"], True)
        self.assertIs(plan["teardown"]["globalClearAllowed"], False)
        for cmd in plan["teardown"]["cleanupCommands"]:
            self.assertNotIn("clear all", cmd.lower())
            self.assertNotIn("clear vm config", cmd.lower())
            self.assertNotIn("clear namespace all", cmd.lower())
        self.assertTrue(plan["capabilitiesRequired"])
        self.assertEqual(plan["capabilitiesRequired"], sorted(plan["capabilitiesRequired"]))
        self.assertEqual(plan["capabilitiesProfile"]["name"], f"native-{arch}")
        self.assertEqual(
            plan["capabilitiesProfile"]["capabilities"], plan["capabilitiesRequired"]
        )
        self.assertTrue(plan["images"])
        for image in plan["images"]:
            self.assertEqual(image["arch"], arch)
            self.assertTrue(image["kernel"].endswith(
                "/kernel-virt.elf" if arch == "aarch64" else "/kernel-x64.elf"
            ))
            self.assertTrue(image["initrd"].endswith("/boot-fossil.paq"))
        seen_disk_templates = set()
        seen_names = set()
        for node in plan["nodes"]:
            self.assertNotIn(node["name"], seen_names)
            seen_names.add(node["name"])
            self.assertEqual(node["arch"], arch)
            self.assertEqual(node["image"].rsplit("/", 1)[-1], "root.img")
            self.assertEqual(node["backchannel"], {
                "kind": "native-ron-gob",
                "virtioPortName": "cc",
                "required": True,
            })
            self.assertTrue(node["kernel"].endswith(
                "/kernel-virt.elf" if arch == "aarch64" else "/kernel-x64.elf"
            ))
            self.assertTrue(node["initrd"].endswith("/boot-fossil.paq"))
            self.assertIn("bootargs=fossil!#S/sdF0/data", node["bootString"])
            self.assertNotIn("clear all", node["bootString"].lower())
            self.assertNotIn("clear vm config", node["bootString"].lower())
            self.assertGreater(node["memoryMiB"], 0)
            self.assertGreater(node["vcpus"], 0)
            self.assertTrue(node["disks"])
            for disk in node["disks"]:
                template = disk["pathTemplate"]
                self.assertNotIn(template, seen_disk_templates)
                seen_disk_templates.add(template)
                self.assertIn("{runId}", template)
                self.assertIn(node["name"], template)
                self.assertIn(f"disks/{{runId}}/{node['name']}/root.img", template)
                self.assertIs(disk["writable"], True)
                self.assertIs(disk["unique"], True)
                self.assertGreater(disk["sizeMiB"], 0)
                self.assertEqual(disk["role"], "root")
            for net in node["networks"]:
                self.assertGreaterEqual(net["vlanId"], 1)
                self.assertLessEqual(net["vlanId"], 4094)
                self.assertTrue(net["role"])
            if plan["topology"] == "single":
                self.assertEqual(node["networks"], [])

    def test_sample_plans_aarch64(self):
        specs = [
            ("control.native-cc", None),
            ("perm.pair-share", None),
            ("disc.relay-flood", None),
            ("mig.c1-live-swap", None),
            ("gpui.chat-privacy", None),
            ("fleet.declarative-join-rollback", None),
        ]
        plans = eval_plans(specs, "aarch64")
        for exp_id, _ in specs:
            self.assert_valid_plan(plans[exp_id], exp_id, "aarch64")

        control = plans["control.native-cc"]
        self.assertEqual(control["topology"], "single")
        self.assertEqual(control["topologyProfiles"], ["single"])
        self.assertEqual([n["name"] for n in control["nodes"]], ["cpu01"])
        self.assertEqual(control["nodes"][0]["role"], "control")
        self.assertEqual(control["nodes"][0]["networks"], [])
        self.assertEqual(control["images"][0]["role"], "minimega-control")

        pair = plans["perm.pair-share"]
        self.assertEqual(pair["topology"], "mesh-13")
        self.assertEqual(
            [n["name"] for n in pair["nodes"]],
            ["fossil01", "cpu01", "cpu02", "cpu03", "cpu05"],
        )
        self.assertEqual([i["role"] for i in pair["images"]], ["minimega-fossil", "minimega-cpu"])
        by_name = {n["name"]: n for n in pair["nodes"]}
        self.assertEqual(
            [(n["vlanId"], n["role"]) for n in by_name["fossil01"]["networks"]],
            [(110, "storage"), (120, "mesh")],
        )
        self.assertEqual(
            [(n["vlanId"], n["role"]) for n in by_name["cpu01"]["networks"]],
            [(120, "mesh")],
        )

        relay = plans["disc.relay-flood"]
        self.assertEqual(relay["topology"], "relay-4")
        self.assertEqual(relay["topologyProfiles"], ["relay-4"])
        self.assertEqual(
            [n["name"] for n in relay["nodes"]],
            ["cpu01", "cpu02", "cpu03", "cpu04"],
        )
        relay_nets = {
            n["name"]: [(x["vlanId"], x["role"]) for x in n["networks"]]
            for n in relay["nodes"]
        }
        self.assertEqual(relay_nets["cpu01"], [(121, "relay-ab")])
        self.assertEqual(relay_nets["cpu02"], [(121, "relay-ab"), (122, "relay-bc")])
        self.assertEqual(relay_nets["cpu03"], [(122, "relay-bc"), (123, "relay-cd")])
        self.assertEqual(relay_nets["cpu04"], [(123, "relay-cd")])

        c1 = plans["mig.c1-live-swap"]
        self.assertEqual(
            [n["name"] for n in c1["nodes"]],
            ["fossil01", "venti01", "cpu01", "cpu02"],
        )
        self.assertEqual(
            [i["role"] for i in c1["images"]],
            ["minimega-fossil", "minimega-venti", "minimega-cpu"],
        )
        c1_by = {n["name"]: n for n in c1["nodes"]}
        self.assertEqual(
            [(n["vlanId"], n["role"]) for n in c1_by["venti01"]["networks"]],
            [(110, "storage"), (120, "mesh")],
        )
        self.assertGreaterEqual(len(c1["capabilitiesRequired"]), 4)
        self.assertIn("packet-capture", c1["capabilitiesRequired"])

        gpui = plans["gpui.chat-privacy"]
        self.assertEqual(
            [n["name"] for n in gpui["nodes"]],
            ["term01", "term02", "cpu02", "cpu05"],
        )
        gpui_by = {n["name"]: n for n in gpui["nodes"]}
        self.assertEqual(
            [(n["vlanId"], n["role"]) for n in gpui_by["term01"]["networks"]],
            [(120, "mesh"), (130, "display")],
        )

        fleet = plans["fleet.declarative-join-rollback"]
        self.assertEqual(len(fleet["nodes"]), 13)
        self.assertEqual(fleet["topology"], "mesh-13")
        self.assertEqual(fleet["topologyProfiles"], ["mesh-13", "mesh-12"])
        self.assertIn("fleet-venue", fleet["capabilitiesRequired"])
        self.assertEqual(
            [n["name"] for n in fleet["nodes"]],
            [
                "da01", "fossil01", "venti01", "venti02", "venti03",
                "cpu01", "cpu02", "cpu03", "cpu04", "cpu05", "cpu06",
                "term01", "term02",
            ],
        )
        self.assertEqual(
            {i["role"] for i in fleet["images"]},
            {
                "minimega-da", "minimega-fossil", "minimega-venti",
                "minimega-cpu", "minimega-term",
            },
        )

    def test_mesh12_topology_override(self):
        plans = eval_plans(
            [("fleet.declarative-join-rollback", "mesh-12")], "aarch64"
        )
        plan = plans["fleet.declarative-join-rollback"]
        self.assert_valid_plan(plan, "fleet.declarative-join-rollback", "aarch64")
        self.assertEqual(plan["topology"], "mesh-12")
        self.assertEqual(plan["topologyProfiles"], ["mesh-13", "mesh-12"])
        self.assertEqual(len(plan["nodes"]), 12)
        self.assertNotIn("term02", [n["name"] for n in plan["nodes"]])

    def test_sample_plans_x86_64(self):
        specs = [
            ("control.native-cc", None),
            ("disc.relay-flood", None),
            ("mig.c1-live-swap", None),
            ("fleet.declarative-join-rollback", None),
        ]
        plans = eval_plans(specs, "x86_64", host_system="x86_64-linux")
        for exp_id, _ in specs:
            self.assert_valid_plan(plans[exp_id], exp_id, "x86_64")
        self.assertEqual(
            [n["name"] for n in plans["disc.relay-flood"]["nodes"]],
            ["cpu01", "cpu02", "cpu03", "cpu04"],
        )
        self.assertEqual(plans["control.native-cc"]["topology"], "single")
        self.assertEqual(plans["fleet.declarative-join-rollback"]["arch"], "x86_64")

    def test_rejects_unknown_experiment_and_arch(self):
        with self.assertRaises(RuntimeError):
            eval_plans([("no.such-experiment", None)], "aarch64")
        with self.assertRaises(RuntimeError):
            eval_plans([("control.native-cc", None)], "riscv64")

    def test_every_registered_experiment_when_enabled(self):
        if os.environ.get("MM_TEST_ALL") != "1" and "--all" not in sys.argv:
            self.skipTest("set MM_TEST_ALL=1 or pass --all for the full 68x2 matrix")
        ids = registry_experiment_ids()
        self.assertEqual(len(ids), 68)
        for arch in ("aarch64", "x86_64"):
            host = "x86_64-linux" if arch == "x86_64" else None
            plans = eval_plans([(exp_id, None) for exp_id in ids], arch, host_system=host)
            self.assertEqual(set(plans), set(ids))
            for exp_id in ids:
                with self.subTest(exp_id=exp_id, arch=arch):
                    self.assert_valid_plan(plans[exp_id], exp_id, arch)


if __name__ == "__main__":
    # drop --all before unittest sees it
    args = [a for a in sys.argv[1:] if a != "--all"]
    unittest.main(argv=[sys.argv[0]] + args)
