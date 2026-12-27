"""Venue adapters and namespace-scoped minimega command helpers."""

from __future__ import annotations

import json
import locale
import os
import platform
import re
import shlex
import shutil
import subprocess
import tempfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

MINIMEGA_COMMIT = "3284a63ba8f1486c46a88be06f8abb3fc7d15d53"
ARCH_MAP = {"arm64": "aarch64", "aarch64": "aarch64", "x86_64": "x86_64", "amd64": "x86_64"}

# minicli quoting, matching pkg/minicli/input.go at the pinned commit.
_NEEDS_QUOTE = re.compile(r"[\s\"'\\#]")


class VenueError(RuntimeError):
    def __init__(self, name: str, detail: str = ""):
        self.name = name
        self.detail = detail
        super().__init__(f"{name}: {detail}" if detail else name)


def minicli_quote(token: str) -> str:
    if token == "" or _NEEDS_QUOTE.search(token):
        escaped = (
            token.replace("\\", "\\\\")
            .replace('"', '\\"')
            .replace("\r", "\\r")
            .replace("\n", "\\n")
            .replace("\t", "\\t")
        )
        return f'"{escaped}"'
    return token


def minicli_join(tokens: list[str]) -> str:
    return " ".join(minicli_quote(token) for token in tokens)


@dataclass
class VenueConfig:
    kind: str = "auto"
    target: str = ""
    minimega: str = ""
    workroot: str = ""
    evidence_root: str = field(default_factory=lambda: os.environ.get("R9_MM_EVIDENCE_ROOT", "target/minimega"))


class Venue:
    def __init__(self, config: VenueConfig):
        self.config = config
        self.kind = config.kind
        self.target = config.target
        self.native_arch = ""
        self.name = ""
        self.minimega_bin = config.minimega
        self.workroot = config.workroot

    def shell_argv(self, script: str) -> list[str]:
        raise NotImplementedError

    def copy_to_argv(self, source: Path, destination: str) -> list[str]:
        raise NotImplementedError

    def copy_from_argv(self, source: str, destination: Path) -> list[str]:
        raise NotImplementedError

    def _run(self, argv: list[str], *, timeout: float | None = 300, check: bool = True) -> subprocess.CompletedProcess[str]:
        try:
            proc = subprocess.run(
                argv,
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=timeout,
                check=False,
            )
        except FileNotFoundError as exc:
            raise VenueError("venue_tool_missing", f"{argv[0]}: {exc}") from exc
        except subprocess.TimeoutExpired as exc:
            raise VenueError("venue_timeout", f"command timed out: {argv[0]}") from exc
        if check and proc.returncode != 0:
            detail = (proc.stderr or proc.stdout or "").strip()
            raise VenueError("venue_command_failed", f"{argv[0]} rc={proc.returncode}: {detail[:500]}")
        return proc

    def shell(self, script: str, *, timeout: float | None = 300, check: bool = True) -> subprocess.CompletedProcess[str]:
        return self._run(self.shell_argv(script), timeout=timeout, check=check)

    def output(self, script: str, *, timeout: float | None = 300) -> str:
        return self.shell(script, timeout=timeout).stdout.strip()

    def copy_to(self, local: Path, remote: str) -> None:
        local = Path(local)
        self._run(self.copy_to_argv(local, remote), timeout=600)

    def copy_from(self, remote: str, local: Path) -> None:
        local = Path(local)
        local.parent.mkdir(parents=True, exist_ok=True)
        self._run(self.copy_from_argv(remote, local), timeout=600)

    def probe(self) -> dict[str, Any]:
        script = (
            "set -eu; uname -m; command -v minimega || true; "
            "test -c /dev/kvm && echo kvm=yes || echo kvm=no; "
            "test -e /dev/vm/clone && echo vmclone=yes || echo vmclone=no; "
            "command -v fdtput || true; command -v ovs-vsctl || true"
        )
        out = self.shell(script, check=False)
        lines = [line.strip() for line in out.stdout.splitlines() if line.strip()]
        arch_raw = lines[0] if lines else ""
        self.native_arch = ARCH_MAP.get(arch_raw, arch_raw)
        info: dict[str, Any] = {
            "arch_raw": arch_raw,
            "native_arch": self.native_arch,
            "kvm": "kvm=yes" in lines,
            "vm_clone": "vmclone=yes" in lines,
            "fdtput": any(line.endswith("fdtput") for line in lines),
            "ovs": any(line.endswith("ovs-vsctl") for line in lines),
            "minimega_path": self.minimega_bin,
        }
        return info

    def minimega_script(self, cli: str | list[str], namespace: str | None = None) -> str:
        tokens = shlex.split(cli) if isinstance(cli, str) else list(cli)
        argv = ["sudo", self.minimega_bin, "-e"]
        if namespace:
            argv += ["namespace", namespace]
        argv += tokens
        return " ".join(shlex.quote(part) for part in argv)

    def minimega_cmd(self, cli: str | list[str], *, namespace: str | None = None, timeout: float | None = 120, check: bool = True) -> subprocess.CompletedProcess[str]:
        return self.shell(self.minimega_script(cli, namespace), timeout=timeout, check=check)

    def minimega_text(self, cli: str | list[str], *, namespace: str | None = None, timeout: float | None = 120) -> str:
        return self.minimega_cmd(cli, namespace=namespace, timeout=timeout).stdout

    def minimega_read_file(self, venue_path: str, namespace: str, *, timeout: float | None = 600) -> str:
        return self.minimega_cmd(["read", venue_path], namespace=namespace, timeout=timeout).stdout

    def minimega_version(self) -> str:
        return self.minimega_text("version", timeout=30)

    def minimega_namespace_exists(self, namespace: str) -> bool:
        text = self.minimega_text("namespace", timeout=60)
        for line in text.splitlines():
            cells = [cell.strip() for cell in line.split("|")]
            if cells and cells[0] == namespace:
                return True
        return False

    def cleanup_namespace(self, namespace: str) -> None:
        if not namespace or namespace in ("minimega", "default", "all") or namespace.startswith((" ", "-")):
            raise VenueError("unsafe_namespace_cleanup", namespace)
        if not re.fullmatch(r"mm-[A-Za-z0-9._-]+", namespace):
            raise VenueError("unsafe_namespace_cleanup", namespace)
        self.minimega_cmd(["clear", "namespace", namespace], timeout=120, check=False)

    def vm_info(self, namespace: str) -> str:
        return self.minimega_text("vm info", namespace=namespace, timeout=60)

    def cc_clients(self, namespace: str) -> str:
        return self.minimega_text("cc clients", namespace=namespace, timeout=60)

    def list_namespaces(self) -> list[str]:
        text = self.minimega_text("namespace", timeout=60)
        names: list[str] = []
        for line in text.splitlines():
            cells = [cell.strip() for cell in line.split("|")]
            if cells and cells[0] and cells[0] not in ("host", "namespace"):
                names.append(cells[0])
        return names


class LocalVenue(Venue):
    def __init__(self, config: VenueConfig):
        super().__init__(config)
        self.kind = "local"
        self.name = config.target or platform.node() or "local"
        self.native_arch = ARCH_MAP.get(platform.machine(), platform.machine())
        if not self.minimega_bin:
            self.minimega_bin = shutil.which("minimega") or "minimega"
        self.workroot = config.workroot or "/tmp/r9-minimega-runs"

    def shell_argv(self, script: str) -> list[str]:
        return ["bash", "-lc", script]

    def copy_to_argv(self, source: Path, destination: str) -> list[str]:
        return ["bash", "-lc", f"mkdir -p {shlex.quote(str(Path(destination).parent))} && cp {shlex.quote(str(source))} {shlex.quote(destination)}"]

    def copy_from_argv(self, source: str, destination: Path) -> list[str]:
        return ["bash", "-lc", f"cp {shlex.quote(source)} {shlex.quote(str(destination))}"]

    def minimega_script(self, cli: str | list[str], namespace: str | None = None) -> str:
        tokens = shlex.split(cli) if isinstance(cli, str) else list(cli)
        argv = [self.minimega_bin, "-e"]
        if namespace:
            argv += ["namespace", namespace]
        argv += tokens
        return " ".join(shlex.quote(part) for part in argv)


class LimaVenue(Venue):
    def __init__(self, config: VenueConfig, instance: str):
        super().__init__(config)
        self.kind = "lima"
        self.target = instance
        self.name = f"lima:{instance}"
        self.workroot = config.workroot or "/home/neilskinner.guest/mm-runs"
        self.minimega_bin = config.minimega or "/home/neilskinner.guest/minimega/bin/minimega"

    def shell_argv(self, script: str) -> list[str]:
        return ["limactl", "shell", self.target, "bash", "-lc", script]

    def copy_to_argv(self, source: Path, destination: str) -> list[str]:
        parent = str(Path(destination).parent)
        self.shell(f"mkdir -p {shlex.quote(parent)}")
        return ["limactl", "copy", str(source), f"{self.target}:{destination}"]

    def copy_from_argv(self, source: str, destination: Path) -> list[str]:
        return ["limactl", "copy", f"{self.target}:{source}", str(destination)]


class SshVenue(Venue):
    def __init__(self, config: VenueConfig, target: str):
        super().__init__(config)
        self.kind = "ssh"
        self.target = target
        self.name = f"ssh:{target}"
        self.workroot = config.workroot or "/tmp/r9-minimega-runs"
        self.minimega_bin = config.minimega or "minimega"

    def shell_argv(self, script: str) -> list[str]:
        return ["ssh", "-o", "BatchMode=yes", self.target, "bash -lc " + shlex.quote(script)]

    def copy_to_argv(self, source: Path, destination: str) -> list[str]:
        parent = str(Path(destination).parent)
        self.shell(f"mkdir -p {shlex.quote(parent)}")
        return ["scp", "-q", str(source), f"{self.target}:{destination}"]

    def copy_from_argv(self, source: str, destination: Path) -> list[str]:
        return ["scp", "-q", f"{self.target}:{source}", str(destination)]


def _parse_venue_spec(spec: str) -> VenueConfig:
    if spec.startswith("lima:"):
        return VenueConfig(kind="lima", target=spec[len("lima:") :])
    if spec.startswith("ssh:"):
        return VenueConfig(kind="ssh", target=spec[len("ssh:") :])
    if spec == "local":
        return VenueConfig(kind="local")
    raise VenueError("venue_invalid", spec)


def resolve_venue(arch: str, config: VenueConfig | None = None) -> Venue:
    """Resolve the venue for arch, failing by name when none matches."""
    if config is None:
        spec = os.environ.get(f"R9_MM_VENUE_{arch.upper()}") or os.environ.get("R9_MM_VENUE")
        if spec:
            config = _parse_venue_spec(spec)
        else:
            config = VenueConfig(kind="auto")
    kind = config.kind
    if kind == "lima":
        instance = config.target or "minimega-arm64"
        venue: Venue = LimaVenue(config, instance)
    elif kind == "ssh":
        if not config.target:
            raise VenueError("venue_invalid", "ssh venue needs a target")
        venue = SshVenue(config, config.target)
    elif kind == "local":
        venue = LocalVenue(config)
    elif kind == "auto":
        host_arch = ARCH_MAP.get(platform.machine(), platform.machine())
        if arch == "aarch64" and platform.system() == "Darwin":
            instance = os.environ.get("R9_MM_LIMA_INSTANCE", "minimega-arm64")
            venue = LimaVenue(config, instance)
        elif arch == host_arch and platform.system() == "Linux":
            venue = LocalVenue(config)
        else:
            raise VenueError("venue_missing", f"{arch}-native venue not configured on {platform.system()}/{host_arch}")
    else:
        raise VenueError("venue_invalid", str(kind))
    try:
        info = venue.probe()
    except VenueError as exc:
        if exc.name == "venue_missing":
            raise
        raise VenueError("venue_unreachable", f"{venue.name}: {exc}") from exc
    if info["native_arch"] != arch:
        raise VenueError(
            "capability_missing:native_arch",
            f"requested {arch}, venue {venue.name} is {info['native_arch']}",
        )
    venue._probe_info = info  # type: ignore[attr-defined]
    return venue
