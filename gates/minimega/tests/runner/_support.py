"""Shared offline test doubles and fixtures for runner/venue tests."""

from __future__ import annotations

import json
import os
import shutil
import stat
import subprocess
from pathlib import Path
from typing import Any

from gates.minimega.runner.venue import MINIMEGA_COMMIT

RENDERER_SCRIPT = r'''#!/usr/bin/env python3
import argparse
import json
import os
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("--plan", required=True)
parser.add_argument("--out", required=True)
parser.add_argument("--run-id", required=True)
parser.add_argument("--namespace", required=True)
parser.add_argument("--venue-root", required=True)
parser.add_argument("--qemu-system", required=True)
args = parser.parse_args()
plan = json.loads(Path(args.plan).read_text(encoding="utf-8"))
extra = os.environ.get("R9_TEST_MM_EXTRA", "")
lines = [
    f"# rendered {plan['experimentId']} run={args.run_id} ns={args.namespace}",
    f"# venue-root={args.venue_root} qemu={args.qemu_system}",
    f"namespace create {args.namespace}",
]
for node in plan.get("nodes", []):
    lines.append(f"vm config name {node['name']}")
if extra:
    lines.append(extra)
Path(args.out).parent.mkdir(parents=True, exist_ok=True)
Path(args.out).write_text("\n".join(lines) + "\n", encoding="utf-8")
'''


def make_fake_repo(base: Path, renderer_script: str | None = None) -> Path:
    repo = base / "repo"
    renderer = repo / "gates/minimega/mm/render.py"
    renderer.parent.mkdir(parents=True, exist_ok=True)
    renderer.write_text(renderer_script if renderer_script is not None else RENDERER_SCRIPT, encoding="utf-8")
    return repo


class FakeVenue:
    """Local-filesystem venue double that records every privileged operation."""

    def __init__(
        self,
        workroot: Path,
        *,
        bin_dir: Path | None = None,
        extra_env: dict[str, str] | None = None,
        name: str = "fake-venue",
        kind: str = "local",
        native_arch: str = "aarch64",
    ):
        self.name = name
        self.kind = kind
        self.native_arch = native_arch
        self.workroot = str(workroot)
        self.bin_dir = bin_dir
        self.extra_env = dict(extra_env or {})
        self.shell_scripts: list[str] = []
        self.copy_tos: list[tuple[str, str]] = []
        self.copy_froms: list[tuple[str, str]] = []
        self.minimega_calls: list[tuple[Any, ...]] = []
        self.cleanup_calls: list[str] = []
        self.cleanup_should_fail = False
        self.cleanup_fail_message = "injected cleanup failure"
        self.minimega_files_root = str(workroot.parent / "minimega-files")
        self.minimega_state_root = str(workroot.parent / "minimega-state")

    def shell(self, script: str, *, timeout: float | None = 300, check: bool = True) -> subprocess.CompletedProcess[str]:
        self.shell_scripts.append(script)
        env = os.environ.copy()
        env.update(self.extra_env)
        if self.bin_dir is not None:
            env["PATH"] = str(self.bin_dir) + ":" + env.get("PATH", "")
        proc = subprocess.run(
            ["bash", "-c", script],
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=timeout,
            env=env,
            check=False,
        )
        if check and proc.returncode != 0:
            raise RuntimeError(f"fake venue shell failed rc={proc.returncode}: {proc.stderr or proc.stdout}")
        return proc

    def copy_to(self, local: Path, remote: str) -> None:
        local = Path(local)
        destination = Path(remote)
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(local, destination)
        self.copy_tos.append((str(local), str(remote)))

    def copy_from(self, remote: str, local: Path) -> None:
        local = Path(local)
        local.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(Path(remote), local)
        self.copy_froms.append((str(remote), str(local)))

    def minimega_read_file(self, venue_path: str, namespace: str, *, timeout: float | None = 600) -> str:
        call = ("read_file", venue_path, namespace, timeout)
        self.minimega_calls.append(call)
        return "read ok"

    def minimega_cmd(
        self,
        cli: Any,
        *,
        namespace: str | None = None,
        timeout: float | None = 120,
        check: bool = True,
    ) -> subprocess.CompletedProcess[str]:
        self.minimega_calls.append(("cmd", cli, namespace, timeout))
        return subprocess.CompletedProcess(["minimega"], 0, "", "")

    def cleanup_namespace(self, namespace: str) -> None:
        self.cleanup_calls.append(namespace)
        if self.cleanup_should_fail:
            raise RuntimeError(self.cleanup_fail_message)


class FakeVenueCmdOnly(FakeVenue):
    minimega_read_file = None  # type: ignore[assignment]


class FakeDoctorVenue:
    def __init__(
        self,
        arch: str,
        *,
        root: Path,
        kvm: bool = True,
        vm_clone: bool = False,
        venus: bool = False,
        display: bool = False,
        network_fault: bool = False,
        cpus: int = 8,
        mem_gib: float = 8.0,
        version: str = f"minimega 2.x commit {MINIMEGA_COMMIT}",
        capture_ok: bool = True,
        ovs: bool = True,
    ):
        self.name = f"fake-{arch}"
        self.kind = "local"
        self.native_arch = arch
        self._probe_info = {
            "native_arch": arch,
            "kvm": kvm,
            "vm_clone": vm_clone,
            "fdtput": True,
            "ovs": ovs,
            "minimega_path": "/usr/local/bin/minimega",
        }
        self._version = version
        self._venus = venus
        self._display = display
        self._network_fault = network_fault
        self._cpus = cpus
        self._mem_kib = int(mem_gib * 1024 * 1024)
        self._capture_ok = capture_ok
        self.shell_scripts: list[str] = []

    def minimega_version(self) -> str:
        if self._version is None:
            raise RuntimeError("version unavailable")
        return self._version

    def minimega_cmd(self, cli: Any, *, namespace: str | None = None, timeout: float | None = 120, check: bool = True):
        if not self._capture_ok:
            return subprocess.CompletedProcess(["minimega"], 1, "", "capture error")
        return subprocess.CompletedProcess(["minimega"], 0, "ok\n", "")

    def shell(self, script: str, *, timeout: float | None = 300, check: bool = True):
        self.shell_scripts.append(script)
        if "virtio-gpu-gl-pci" in script:
            if self._venus:
                return subprocess.CompletedProcess(["bash"], 0, "virtio-gpu-gl-pci.venus=on\n", "")
            return subprocess.CompletedProcess(["bash"], 0, "no such property\n", "")
        if "virtio-keyboard-pci" in script:
            rc = 0 if self._display else 1
            return subprocess.CompletedProcess(["bash"], rc, "", "")
        if "nproc" in script:
            return subprocess.CompletedProcess(["bash"], 0, f"{self._cpus}\n{self._mem_kib}\n", "")
        if "command -v tc" in script:
            return subprocess.CompletedProcess(["bash"], 0 if self._network_fault else 1, "", "")
        return subprocess.CompletedProcess(["bash"], 0, "", "")


def make_fake_image_repo(base: Path, arch: str = "aarch64") -> Path:
    repo = base / f"doctor-repo-{arch}"
    nodes = repo / "gates/minimega/images/nodes"
    nodes.mkdir(parents=True, exist_ok=True)
    (nodes / "cpu01.nix").write_text('{ services.ccAgent.enable = "always"; }\n', encoding="utf-8")
    profile = repo / ("aarch64/lib/config_virtmm.toml" if arch == "aarch64" else "x86_64/lib/config_q35mm.toml")
    profile.parent.mkdir(parents=True, exist_ok=True)
    profile.write_text('dev = [ "vport", "fossil" ]\n', encoding="utf-8")
    return repo


def make_fdtput_stub(bin_dir: Path, log_path: Path) -> Path:
    bin_dir.mkdir(parents=True, exist_ok=True)
    script = bin_dir / "fdtput"
    script.write_text(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> " + shlex_quote(str(log_path)) + "\nexit 0\n",
        encoding="utf-8",
    )
    script.chmod(script.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    return script


def make_iso_builder_stub(path: Path, log_path: Path | None = None) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    log_line = ""
    if log_path is not None:
        log_line = "printf '%s\\n' \"$*\" >> " + shlex_quote(str(log_path)) + "\n"
    path.write_text(
        "#!/bin/sh\n"
        "set -eu\n"
        + log_line
        + 'kernel="$1"; outdir="$2"; shift 2\n'
        'mkdir -p "$outdir"\n'
        'printf "ISO kernel=%s args=%s\\n" "$kernel" "$*" > "$outdir/boot.iso"\n',
        encoding="utf-8",
    )
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    return path


def shlex_quote(value: str) -> str:
    import shlex

    return shlex.quote(value)


def make_aarch64_plan(valid_plan: dict[str, Any]) -> dict[str, Any]:
    plan = json.loads(json.dumps(valid_plan))
    plan["namespaceTemplate"] = "mm-{runId}"
    return plan


def make_x86_64_plan() -> dict[str, Any]:
    return {
        "schemaVersion": "minimega.rendered-plan.v1",
        "experimentId": "control.native-cc",
        "attemptId": "attempt-01",
        "arch": "x86_64",
        "topology": "single",
        "topologyProfiles": ["single"],
        "namespaceTemplate": "mm-{runId}",
        "nodes": [
            {
                "name": "cpu01",
                "role": "cpu",
                "arch": "x86_64",
                "image": "minimega-control",
                "kernel": "target/kernel/cpu01-Image",
                "initrd": "target/initrd/cpu01.cpio.gz",
                "bootString": "console=ttyS0",
                "memoryMiB": 512,
                "vcpus": 1,
                "disks": [
                    {
                        "pathTemplate": "disks/{runId}/{node}-root.qcow2",
                        "sizeMiB": 256,
                        "writable": True,
                        "unique": True,
                        "role": "root",
                    }
                ],
                "networks": [],
                "backchannel": {
                    "kind": "native-ron-gob",
                    "virtioPortName": "cc",
                    "required": True,
                },
            }
        ],
        "teardown": {
            "namespaceScopedOnly": True,
            "globalClearAllowed": False,
            "cleanupCommands": [],
        },
        "commands": [],
        "mmPayloads": [],
        "capabilitiesRequired": ["native-minimega", "native-cc", "kvm"],
        "capabilitiesProfile": {
            "name": "single",
            "capabilities": ["native-minimega", "native-cc", "kvm"],
        },
        "images": [
            {"role": "minimega-control", "name": "minimega-control", "arch": "x86_64"},
        ],
    }
