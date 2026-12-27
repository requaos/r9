"""mm-doctor: native venue, capability, and image profile preflight checks."""

from __future__ import annotations

import platform
import re
import shlex
from pathlib import Path
from typing import Any

from .plan import repo_root
from .registry import ARCHES, SelectionError
from .venue import MINIMEGA_COMMIT, Venue, VenueConfig, VenueError, resolve_venue

BASELINE_REQUIRED = ["native-minimega", "native-cc", "kvm"]

# Capabilities whose checks are always part of the base native venue gate.
_BASE_CAPS = set(BASELINE_REQUIRED)


def _check(capability: str, ok: bool, detail: str, *, required: bool = False, name: str | None = None) -> dict[str, Any]:
    return {
        "capability": capability,
        "name": name or (capability if ok else f"capability_missing:{capability}"),
        "status": "pass" if ok else "missing",
        "required": required,
        "detail": detail,
    }


def _missing_name(capability: str) -> str:
    if capability == "nested-r9sl":
        return "capability_missing:/dev/vm/clone"
    return f"capability_missing:{capability}"


def _profile_text(repo: Path, relative: str) -> str:
    path = repo / relative
    return path.read_text(encoding="utf-8") if path.is_file() else ""


def _image_sources_ok(repo: Path, arch: str) -> tuple[bool, str]:
    nodes_dir = repo / "gates/minimega/images/nodes"
    nodes = sorted(nodes_dir.glob("*.nix")) if nodes_dir.is_dir() else []
    if not nodes:
        return False, f"missing node image modules under {nodes_dir}"
    bad = [p.name for p in nodes if "ccAgent.enable" not in p.read_text(encoding="utf-8")]
    profile = "aarch64/lib/config_virtmm.toml" if arch == "aarch64" else "x86_64/lib/config_q35mm.toml"
    text = _profile_text(repo, profile)
    if not text:
        return False, f"missing kernel profile {profile}"
    dev_match = re.search(r"dev\s*=\s*\[([^\]]*)\]", text)
    if not dev_match or "vport" not in dev_match.group(1):
        return False, f"kernel profile {profile} lacks dev_vport/vport"
    if bad:
        return False, f"node image modules without ccAgent.enable: {bad}"
    return True, f"{len(nodes)} node image modules under {nodes_dir}; {profile} carries vport"


def probe_capabilities(venue: Venue, arch: str, repo: Path) -> dict[str, Any]:
    info = getattr(venue, "_probe_info", None) or venue.probe()  # type: ignore[attr-defined]
    observed: dict[str, str] = {}
    checks: list[dict[str, Any]] = []

    version_ok = False
    version_detail = ""
    try:
        version = venue.minimega_version()
        version_ok = MINIMEGA_COMMIT in version
        version_detail = version.splitlines()[0] if version else "empty version output"
    except Exception as exc:  # noqa: BLE001 - missing probes fail by name
        version_detail = str(exc)
    checks.append(
        _check(
            "native-minimega",
            version_ok,
            f"pinned minimega {MINIMEGA_COMMIT}: {version_detail}",
            required=True,
            name="native-minimega" if version_ok else "capability_missing:pinned-minimega",
        )
    )
    if version_ok:
        observed["native-minimega"] = version_detail

    checks.append(_check("kvm", bool(info.get("kvm")), f"/dev/kvm present={info.get('kvm')}", required=True))
    if info.get("kvm"):
        observed["kvm"] = "native /dev/kvm"

    image_ok, image_detail = _image_sources_ok(repo, arch)
    checks.append(_check("native-cc", image_ok, image_detail, required=True))
    if image_ok:
        observed["native-cc"] = image_detail

    # packet capture: minimega capture CLI plus a bridge backend (OVS or local bridge)
    pcap_ok = False
    pcap_detail = ""
    try:
        probe = venue.minimega_cmd("capture pcap snaplen", timeout=60, check=False)
        pcap_ok = probe.returncode == 0 and "error" not in (probe.stdout + probe.stderr).lower()
        pcap_detail = f"capture API rc={probe.returncode}, ovs={info.get('ovs')}"
        pcap_ok = pcap_ok and bool(info.get("ovs") or platform.system() == "Linux")
    except Exception as exc:  # noqa: BLE001 - missing probes fail by name
        pcap_detail = str(exc)
    checks.append(_check("packet-capture", pcap_ok, pcap_detail, required=False))
    if pcap_ok:
        observed["packet-capture"] = pcap_detail

    nested_ok = bool(info.get("vm_clone"))
    nested_detail = f"/dev/vm/clone present={nested_ok}"
    checks.append(
        _check(
            "nested-r9sl",
            nested_ok,
            nested_detail,
            required=False,
            name="nested-r9sl" if nested_ok else "capability_missing:/dev/vm/clone",
        )
    )
    if nested_ok:
        observed["nested-r9sl"] = nested_detail

    qemu = f"qemu-system-{arch}"
    venus_ok = False
    venus_detail = ""
    try:
        probe = venue.shell(
            f"if command -v {shlex.quote(qemu)} >/dev/null 2>&1; then {shlex.quote(qemu)} -device virtio-gpu-gl-pci,help 2>&1; fi",
            timeout=60,
            check=False,
        )
        text = (probe.stdout + probe.stderr).lower()
        venus_ok = "venus" in text and "virtio-gpu-gl-pci" in text
        venus_detail = "qemu virtio-gpu-gl-pci venus property" if venus_ok else "qemu lacks virtio-gpu-gl-pci venus support"
    except Exception as exc:  # noqa: BLE001 - missing probes fail by name
        venus_detail = str(exc)
    checks.append(_check("venus", venus_ok, venus_detail, required=False))
    if venus_ok:
        observed["venus"] = venus_detail
        observed["gpu-venue"] = venus_detail
    checks.append(_check("gpu-venue", venus_ok, venus_detail, required=False))

    display_ok = False
    display_detail = ""
    try:
        probe = venue.shell(
            f"if command -v {shlex.quote(qemu)} >/dev/null 2>&1; then "
            f"{shlex.quote(qemu)} -device virtio-keyboard-pci,help >/dev/null 2>&1 && "
            f"{shlex.quote(qemu)} -device virtio-tablet-pci,help >/dev/null 2>&1; fi",
            timeout=60,
            check=False,
        )
        display_ok = probe.returncode == 0
        display_detail = "virtio keyboard/tablet input devices present" if display_ok else "input devices unavailable"
    except Exception as exc:  # noqa: BLE001 - missing probes fail by name
        display_detail = str(exc)
    checks.append(_check("display-input", display_ok, display_detail, required=False))
    if display_ok:
        observed["display-input"] = display_detail

    # Sized venues: query CPU/memory inside the venue (/proc/meminfo is KiB).
    cpus = 0
    mem_gib = 0.0
    try:
        out = venue.shell("nproc; awk '/MemTotal/ {print $2}' /proc/meminfo", timeout=30, check=False).stdout
        nums: list[int] = []
        for line in out.splitlines():
            values = re.findall(r"\d+", line)
            if values:
                nums.append(int(values[-1]))
        cpus = nums[0] if nums else 0
        mem_gib = nums[1] / 1024 / 1024 if len(nums) > 1 else 0.0
    except Exception:  # noqa: BLE001 - missing probes fail by name
        pass
    try:
        tc_ok = venue.shell("command -v tc >/dev/null && command -v ip >/dev/null", timeout=30, check=False).returncode == 0
    except Exception:  # noqa: BLE001 - missing probes fail by name
        tc_ok = False
    checks.append(_check("network-fault", tc_ok, f"tc/ip available={tc_ok}", required=False))
    if tc_ok:
        observed["network-fault"] = "tc/ip present"
    fleet_ok = cpus >= 28 and mem_gib >= 26.0
    checks.append(
        _check(
            "fleet-venue",
            fleet_ok,
            f"venue cpus={cpus}, mem={mem_gib:.1f} GiB; fleet needs >=28 vCPU / >=26 GiB",
            required=False,
        )
    )
    if fleet_ok:
        observed["fleet-venue"] = f"{cpus} cpus, {mem_gib:.1f} GiB"
    infer_ok = cpus >= 4 and mem_gib >= 16.0
    checks.append(
        _check(
            "inference-venue",
            infer_ok,
            f"venue cpus={cpus}, mem={mem_gib:.1f} GiB; inference fixture venue needs >=4 vCPU / >=16 GiB",
            required=False,
        )
    )
    if infer_ok:
        observed["inference-venue"] = f"{cpus} cpus, {mem_gib:.1f} GiB"

    return {
        "venue": {
            "name": venue.name,
            "kind": venue.kind,
            "nativeArch": venue.native_arch,
            "capabilities": sorted(observed),
        },
        "observed": observed,
        "checks": checks,
    }


def _venue_error_name(arch: str, exc: VenueError) -> str:
    if exc.name == "venue_missing":
        return f"venue_missing:{arch}-native"
    if exc.name.startswith(("venue_", "capability_missing")):
        return exc.name
    return f"venue_missing:{arch}-native"


def _required_capabilities(
    entries: list[dict[str, Any]] | dict[str, Any] | None,
    required: list[str] | None,
) -> list[str]:
    ordered: list[str] = list(BASELINE_REQUIRED)
    for capability in required or []:
        if isinstance(capability, str) and capability and capability not in ordered:
            ordered.append(capability)
    if isinstance(entries, dict):
        entry_list = entries.get("experiments", [])
    else:
        entry_list = entries or []
    for entry in entry_list:
        if not isinstance(entry, dict):
            continue
        caps = list(entry.get("capabilities", [])) + list(entry.get("capabilitiesRequired", []))
        for capability in caps:
            if isinstance(capability, str) and capability and capability not in ordered:
                ordered.append(capability)
    return ordered


def run_doctor(
    arch: str,
    *,
    entries: list[dict[str, Any]] | dict[str, Any] | None = None,
    required: list[str] | None = None,
    venue_config: VenueConfig | None = None,
    repo: Path | None = None,
) -> dict[str, Any]:
    repo = repo or repo_root()
    if arch not in ARCHES:
        raise SelectionError("unsupported_arch", arch)
    checks: list[dict[str, Any]] = []
    observed: dict[str, str] = {}
    venue_summary: dict[str, Any] = {
        "name": f"unresolved:{arch}",
        "kind": (venue_config.kind if venue_config else "auto"),
        "nativeArch": arch,
        "capabilities": [],
    }
    required_caps = _required_capabilities(entries, required)
    venue_failed = False
    try:
        venue = resolve_venue(arch, venue_config)
        venue_summary = {"name": venue.name, "kind": venue.kind, "nativeArch": venue.native_arch, "capabilities": []}
        cap = probe_capabilities(venue, arch, repo)
        checks = list(cap["checks"])
        observed = dict(cap["observed"])
        venue_summary["capabilities"] = sorted(observed)
    except VenueError as exc:
        venue_failed = True
        checks.append(
            {
                "capability": "venue",
                "name": _venue_error_name(arch, exc),
                "status": "missing",
                "required": True,
                "detail": str(exc),
            }
        )

    required_set = set(required_caps)
    for check in checks:
        check["required"] = bool(check.get("capability") in required_set or check.get("capability") == "venue")

    if not venue_failed:
        for capability in required_caps:
            if capability in observed:
                if not any(c["capability"] == capability and c["status"] == "pass" for c in checks):
                    checks.append(_check(capability, True, observed[capability], required=True))
                for check in checks:
                    if check["capability"] == capability and check["status"] == "pass":
                        check["required"] = True
                continue
            existing = [c for c in checks if c["capability"] == capability and c["status"] == "missing"]
            if existing:
                for check in existing:
                    check["required"] = True
            else:
                checks.append(
                    _check(
                        capability,
                        False,
                        "required capability unavailable or not probed on this venue",
                        required=True,
                        name=_missing_name(capability),
                    )
                )

    missing: list[str] = []
    for check in checks:
        if check["required"] and check["status"] != "pass":
            if check["name"] not in missing:
                missing.append(check["name"])
    status = "blocked" if missing else "pass"
    exit_code = 0 if status == "pass" else 2
    return {
        "schemaVersion": "minimega.doctor.v1",
        "arch": arch,
        "status": status,
        "exitCode": exit_code,
        "missing": missing,
        "requiredCapabilities": required_caps,
        "observedCapabilities": sorted(observed),
        "venue": venue_summary,
        "checks": checks,
    }


def doctor_exit_code(result: dict[str, Any]) -> int:
    if "exitCode" in result:
        return int(result["exitCode"])
    return 0 if result.get("status") == "pass" else 2


def format_doctor_text(result: dict[str, Any]) -> str:
    lines = [
        f"mm-doctor: arch={result['arch']} status={result['status']} "
        f"exit={doctor_exit_code(result)} venue={result['venue']['name']}",
    ]
    for check in result["checks"]:
        marker = "ok" if check["status"] == "pass" else "MISSING"
        req = "required" if check["required"] else "optional"
        lines.append(f"  [{marker}] {check['capability']} ({req}): {check['detail']}")
    if result["missing"]:
        lines.append("missing (named blockers): " + ", ".join(result["missing"]))
    return "\n".join(lines)
