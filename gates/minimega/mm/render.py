#!/usr/bin/env python3
"""Render a minimega .mm topology from a minimega.rendered-plan.v1 JSON plan.

The renderer is deliberately offline and deterministic: it validates the plan
and emits absolute venue-root paths under --venue-root without requiring the
artifacts to exist yet.  The runner materializes the kernel/DTB/initrd/ISO and
unique writable root disks at the paths emitted here (see README.md).
"""

from __future__ import annotations

import argparse
import json
import posixpath
import re
import sys
from pathlib import Path, PurePosixPath

ARCHES = ("aarch64", "x86_64")
TOPOLOGIES = ("single", "mesh-13", "mesh-12", "relay-4")
PLAN_VERSION = "minimega.rendered-plan.v1"

FORBIDDEN_CLEAR_RE = re.compile(
    r"(?i)(^|[\s;])clear\s+(all|vm\s+config|namespace\s+all)([\s;]|$)"
)
CONTROL_RE = re.compile(r"[\x00-\x1f\x7f]")
SAFE_NAME_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")
NAMESPACE_RE = re.compile(r"^[A-Za-z0-9._-]+$")
UNRESOLVED_TOKEN_RE = re.compile(r"\{[A-Za-z0-9_.-]+\}")

# minimega's default VM configuration adds a pci-bridge, places NICs and the
# backchannel virtio-serial behind it, and creates a traditional virtio-serial
# device.  r9's aarch64 PCI walk only scans bus 0 (so bus-1 devices are
# invisible) and r9 refuses transitional virtio device ids.  These overrides
# translate minimega's generated QEMU argv into the layout the r9 kernels bind:
#   * virtio-serial-pci gets disable-legacy=on (modern 1af4:1043).
#   * aarch64 only: NICs/backchannel move from pci.1 to root bus slots 0x1..,
#     the helper xhci/bridge move to 0x1d/0x1f, and the empty CD-ROM drive
#     minimega emits is made harmless with if=none.
#   * x86_64 q35 keeps the devices behind pci.1 (r9 walks bridges on q35).
COMMON_OVERRIDES = (
    ("virtio-serial-pci,id=virtio-serial", "virtio-serial-pci,disable-legacy=on,id=virtio-serial"),
)
AARCH64_OVERRIDES = (
    ("-drive media=cdrom", "-drive media=cdrom,if=none"),
    ("-M virt", "-M virt,gic-version=3"),
    ("bus=usb-bus.0", "bus=xhci.0"),
    ("qemu-xhci,id=xhci", "qemu-xhci,id=xhci,addr=0x1d"),
    ("pci-bridge,id=pci.1,chassis_nr=1", "pci-bridge,id=pci.1,chassis_nr=1,addr=0x1f"),
    (",bus=pci.1,addr=", ",addr="),
)


class RenderError(Exception):
    pass


def fail(message: str) -> None:
    raise RenderError(message)


def no_control(value: str, what: str) -> None:
    if CONTROL_RE.search(value):
        fail(f"{what} contains control characters")


def require_nonempty_str(value, what: str) -> str:
    if not isinstance(value, str):
        fail(f"{what} must be a string")
    if value == "":
        fail(f"{what} must be nonempty")
    no_control(value, what)
    return value


def reject_dotdot(path: str, what: str) -> None:
    parts = PurePosixPath(path).parts
    if ".." in parts:
        fail(f"{what} must not contain '..': {path!r}")


def validate_abs_dir(value: str, what: str, allow_root: bool = False) -> str:
    require_nonempty_str(value, what)
    if not value.startswith("/"):
        fail(f"{what} must be an absolute path: {value!r}")
    reject_dotdot(value, what)
    normalized = posixpath.normpath(value)
    if not normalized.startswith("/"):
        fail(f"{what} must be an absolute path: {value!r}")
    if normalized == "/" and not allow_root:
        fail(f"{what} must not be '/'")
    return normalized


def mm_quote(value: str) -> str:
    """Quote one token for minimega's minicli lexer."""
    if value == "" or any(ch.isspace() for ch in value) or any(
        ch in value for ch in "\"'\\#"
    ):
        escaped = (
            value.replace("\\", "\\\\")
            .replace('"', '\\"')
            .replace("\r", "\\r")
            .replace("\n", "\\n")
            .replace("\t", "\\t")
        )
        return f'"{escaped}"'
    return value


def mm_cmd(namespace: str, *tokens: str) -> str:
    return " ".join(mm_quote(tok) for tok in ("namespace", namespace) + tokens)


def check_no_global_clear(value: str, what: str) -> None:
    if not isinstance(value, str):
        fail(f"{what} must be a string")
    require_nonempty_str(value, what)
    if FORBIDDEN_CLEAR_RE.search(value):
        fail(f"{what} contains a forbidden global clear command: {value!r}")
    lowered = value.lower()
    if "clear namespace all" in lowered:
        fail(f"{what} contains a forbidden global namespace clear: {value!r}")


def validate_namespace_template(value, what: str) -> None:
    require_nonempty_str(value, what)
    if "{runId}" not in value:
        fail(f"{what} must contain {{runId}}")
    if value in ("default", "global"):
        fail(f"{what} must not be the default/global namespace")
    if not re.fullmatch(r"[A-Za-z0-9._/{}-]*", value):
        fail(f"{what} contains unsupported characters: {value!r}")


def validate_node_name(name, what: str) -> str:
    require_nonempty_str(name, what)
    if not SAFE_NAME_RE.fullmatch(name):
        fail(f"{what} is not a safe minimega name: {name!r}")
    if name in ("all",):
        fail(f"{what} must not be the reserved wildcard name 'all'")
    if len(name) > 253:
        fail(f"{what} is too long")
    return name


def expand_disk_path(
    template: str,
    run_id: str,
    node_name: str,
    venue_root: str,
    what: str,
    seen_templates_in_node: set[str],
) -> str:
    require_nonempty_str(template, what)
    if template.startswith("/"):
        fail(f"{what} must be relative to the venue root: {template!r}")
    reject_dotdot(template, what)
    if "{runId}" not in template:
        fail(f"{what} must contain {{runId}}: {template!r}")
    if "{node}" not in template and node_name not in template:
        fail(f"{what} must identify the node via {{node}} or its literal name: {template!r}")
    if template in seen_templates_in_node:
        fail(f"{what} duplicates a disk path template on node {node_name!r}: {template!r}")
    seen_templates_in_node.add(template)
    expanded = template.replace("{runId}", run_id).replace("{node}", node_name)
    if UNRESOLVED_TOKEN_RE.search(expanded):
        fail(f"{what} carries an unresolved token: {template!r}")
    if expanded.startswith("/"):
        fail(f"{what} expanded to an absolute path: {expanded!r}")
    if "," in expanded:
        fail(f"{what} expanded path must not contain a comma: {expanded!r}")
    reject_dotdot(expanded, what)
    normalized_rel = posixpath.normpath(expanded)
    if normalized_rel in (".", "") or normalized_rel.startswith("../"):
        fail(f"{what} expanded to an unsafe path: {expanded!r}")
    absolute = posixpath.normpath(posixpath.join(venue_root, normalized_rel))
    if not absolute.startswith(venue_root + "/"):
        fail(f"{what} escapes the venue root: {template!r}")
    return absolute


def validate_plan(plan, args) -> dict:
    """Validate the plan and command context; return normalized render data."""
    if not isinstance(plan, dict):
        fail("plan JSON must be an object")

    required_top = (
        "schemaVersion",
        "experimentId",
        "arch",
        "topology",
        "namespaceTemplate",
        "nodes",
        "teardown",
        "capabilitiesRequired",
        "capabilitiesProfile",
        "images",
    )
    for key in required_top:
        if key not in plan:
            fail(f"plan is missing required field {key!r}")
    if plan["schemaVersion"] != PLAN_VERSION:
        fail(f"unsupported schemaVersion {plan['schemaVersion']!r}")
    experiment_id = require_nonempty_str(plan["experimentId"], "experimentId")
    arch = plan["arch"]
    if arch not in ARCHES:
        fail(f"unsupported plan arch {arch!r}")
    topology = plan["topology"]
    if topology not in TOPOLOGIES:
        fail(f"unsupported topology {topology!r}")
    validate_namespace_template(plan["namespaceTemplate"], "namespaceTemplate")
    if "renderPath" in plan:
        rp = require_nonempty_str(plan["renderPath"], "renderPath")
        if rp.startswith("/") or ".." in PurePosixPath(rp).parts:
            fail(f"renderPath is unsafe: {rp!r}")

    teardown = plan["teardown"]
    if not isinstance(teardown, dict):
        fail("teardown must be an object")
    if teardown.get("namespaceScopedOnly") is not True:
        fail("teardown.namespaceScopedOnly must be true")
    if teardown.get("globalClearAllowed") is not False:
        fail("teardown.globalClearAllowed must be false")
    cleanup = teardown.get("cleanupCommands")
    if not isinstance(cleanup, list):
        fail("teardown.cleanupCommands must be an array")
    for i, cmd in enumerate(cleanup):
        check_no_global_clear(cmd, f"teardown.cleanupCommands[{i}]")

    for optional_cmds in ("commands", "mmPayloads"):
        if optional_cmds in plan:
            values = plan[optional_cmds]
            if not isinstance(values, list):
                fail(f"{optional_cmds} must be an array")
            for i, cmd in enumerate(values):
                check_no_global_clear(cmd, f"{optional_cmds}[{i}]")

    caps_required = plan["capabilitiesRequired"]
    if not isinstance(caps_required, list) or not caps_required:
        fail("capabilitiesRequired must be a nonempty array")
    for i, cap in enumerate(caps_required):
        require_nonempty_str(cap, f"capabilitiesRequired[{i}]")
    cap_profile = plan["capabilitiesProfile"]
    if not isinstance(cap_profile, dict):
        fail("capabilitiesProfile must be an object")
    require_nonempty_str(cap_profile.get("name"), "capabilitiesProfile.name")
    profile_caps = cap_profile.get("capabilities")
    if not isinstance(profile_caps, list):
        fail("capabilitiesProfile.capabilities must be an array")
    for i, cap in enumerate(profile_caps):
        require_nonempty_str(cap, f"capabilitiesProfile.capabilities[{i}]")

    images = plan["images"]
    if not isinstance(images, list) or not images:
        fail("images must be a nonempty array")
    for i, image in enumerate(images):
        if not isinstance(image, dict):
            fail(f"images[{i}] must be an object")
        for key in ("role", "name"):
            require_nonempty_str(image.get(key), f"images[{i}].{key}")
        if image.get("arch") not in ARCHES:
            fail(f"images[{i}].arch is invalid")
        if image.get("arch") != arch:
            fail(f"images[{i}].arch does not match plan arch {arch!r}")
        for key in ("kernel", "initrd"):
            if key in image:
                require_nonempty_str(image[key], f"images[{i}].{key}")

    nodes = plan["nodes"]
    if not isinstance(nodes, list) or not nodes:
        fail("nodes must be a nonempty array")

    namespace = require_nonempty_str(args.namespace, "--namespace")
    if not NAMESPACE_RE.fullmatch(namespace):
        fail(f"--namespace is not a valid minimega namespace name: {namespace!r}")
    if namespace in ("minimega", "default", "global"):
        fail(f"--namespace must be an owned per-run namespace, not {namespace!r}")

    run_id = require_nonempty_str(args.run_id, "--run-id")
    if not SAFE_NAME_RE.fullmatch(run_id) or run_id in (".", ".."):
        fail(f"--run-id is not a safe run identifier: {run_id!r}")

    venue_root = validate_abs_dir(args.venue_root, "--venue-root")
    qemu_system = require_nonempty_str(args.qemu_system, "--qemu-system")
    if ".." in PurePosixPath(qemu_system).parts:
        fail(f"--qemu-system must not contain '..': {qemu_system!r}")
    if args.dtb_dir is not None:
        validate_abs_dir(args.dtb_dir, "--dtb-dir", allow_root=True)
    serial_dir = (
        validate_abs_dir(args.serial_dir, "--serial-dir")
        if args.serial_dir is not None
        else posixpath.join(venue_root, "serial")
    )
    out_path = require_nonempty_str(args.out, "--out")
    if ".." in PurePosixPath(out_path).parts:
        fail(f"--out must not contain '..': {out_path!r}")

    seen_names: set[str] = set()
    seen_disk_paths: dict[str, str] = {}
    seen_serial_paths: set[str] = set()
    normalized_nodes = []
    node_network_states = []

    for idx, node in enumerate(nodes):
        if not isinstance(node, dict):
            fail(f"nodes[{idx}] must be an object")
        for key in (
            "name",
            "role",
            "arch",
            "image",
            "kernel",
            "initrd",
            "memoryMiB",
            "vcpus",
            "disks",
            "networks",
            "backchannel",
        ):
            if key not in node:
                fail(f"nodes[{idx}] is missing required field {key!r}")
        name = validate_node_name(node["name"], f"nodes[{idx}].name")
        if name in seen_names:
            fail(f"duplicate node name {name!r}")
        seen_names.add(name)
        require_nonempty_str(node["role"], f"node {name}.role")
        if node["arch"] not in ARCHES:
            fail(f"node {name}.arch is invalid")
        if node["arch"] != arch:
            fail(f"node {name}.arch {node['arch']!r} does not match plan arch {arch!r}")
        for key in ("image", "kernel", "initrd"):
            require_nonempty_str(node[key], f"node {name}.{key}")
        for key in ("memoryMiB", "vcpus"):
            value = node[key]
            if isinstance(value, bool) or not isinstance(value, int) or value < 1:
                fail(f"node {name}.{key} must be a positive integer")
        if "bootString" in node:
            boot_string = require_nonempty_str(node["bootString"], f"node {name}.bootString")
            check_no_global_clear(boot_string, f"node {name}.bootString")

        backchannel = node["backchannel"]
        if not isinstance(backchannel, dict):
            fail(f"node {name}.backchannel must be an object")
        if (
            backchannel.get("kind") != "native-ron-gob"
            or backchannel.get("virtioPortName") != "cc"
            or backchannel.get("required") is not True
        ):
            fail(f"node {name}.backchannel must be native-ron-gob on port cc and required")

        disks = node["disks"]
        if not isinstance(disks, list) or not disks:
            fail(f"node {name}.disks must be a nonempty array")
        seen_templates: set[str] = set()
        disk_paths = []
        for didx, disk in enumerate(disks):
            if not isinstance(disk, dict):
                fail(f"node {name}.disks[{didx}] must be an object")
            template = disk.get("pathTemplate")
            if not isinstance(template, str):
                fail(f"node {name}.disks[{didx}].pathTemplate must be a string")
            if disk.get("writable") is not True:
                fail(f"node {name}.disks[{didx}].writable must be true")
            if disk.get("unique") is not True:
                fail(f"node {name}.disks[{didx}].unique must be true")
            size = disk.get("sizeMiB")
            if isinstance(size, bool) or not isinstance(size, int) or size < 1:
                fail(f"node {name}.disks[{didx}].sizeMiB must be a positive integer")
            require_nonempty_str(disk.get("role"), f"node {name}.disks[{didx}].role")
            expanded = expand_disk_path(
                template,
                run_id,
                name,
                venue_root,
                f"node {name}.disks[{didx}].pathTemplate",
                seen_templates,
            )
            if expanded in seen_disk_paths:
                fail(
                    f"disk path {expanded!r} is shared between node "
                    f"{seen_disk_paths[expanded]!r} and node {name!r}"
                )
            seen_disk_paths[expanded] = name
            disk_paths.append(expanded)

        networks = node["networks"]
        if not isinstance(networks, list):
            fail(f"node {name}.networks must be an array")
        normalized_networks = []
        seen_network_keys: set[tuple[int, str]] = set()
        for nidx, net in enumerate(networks):
            if not isinstance(net, dict):
                fail(f"node {name}.networks[{nidx}] must be an object")
            vlan = net.get("vlanId")
            if isinstance(vlan, bool) or not isinstance(vlan, int) or vlan < 1 or vlan > 4094:
                fail(f"node {name}.networks[{nidx}].vlanId must be an integer in 1..4094")
            role = require_nonempty_str(net.get("role"), f"node {name}.networks[{nidx}].role")
            key = (vlan, role)
            if key in seen_network_keys:
                fail(f"node {name}.networks[{nidx}] duplicates an existing network entry")
            seen_network_keys.add(key)
            normalized_networks.append({"vlanId": vlan, "role": role})
        node_network_states.append(bool(normalized_networks))

        serial = posixpath.join(serial_dir, f"{name}.log")
        if serial in seen_serial_paths:
            fail(f"duplicate serial capture path {serial!r}")
        seen_serial_paths.add(serial)

        normalized_nodes.append(
            {
                "name": name,
                "role": node["role"],
                "arch": arch,
                "memoryMiB": node["memoryMiB"],
                "vcpus": node["vcpus"],
                "disk_paths": disk_paths,
                "networks": normalized_networks,
                "serial": serial,
            }
        )

    if len(normalized_nodes) > 1 and not all(node_network_states):
        fail(
            "multi-node plans require non-empty networks on every node "
            "(a stale vm config net cannot be cleared without a forbidden clear)"
        )

    return {
        "experimentId": experiment_id,
        "arch": arch,
        "topology": topology,
        "namespace": namespace,
        "runId": run_id,
        "venueRoot": venue_root,
        "qemuSystem": qemu_system,
        "nodes": normalized_nodes,
        "out": out_path,
    }


def render(data: dict) -> str:
    arch = data["arch"]
    ns = data["namespace"]
    venue_root = data["venueRoot"]
    lines: list[str] = []
    lines.append(
        f"# minimega topology for {data['experimentId']} ({arch}, {data['topology']})"
    )
    lines.append(
        f"# namespace {ns}; run {data['runId']}; venue root {venue_root}"
    )
    lines.append(
        "# generated by gates/minimega/mm/render.py; materialize the node artifacts and unique writable disks under the venue root before reading"
    )
    lines.append("")

    overrides = list(COMMON_OVERRIDES)
    if arch == "aarch64":
        overrides.extend(AARCH64_OVERRIDES)
    for match, replacement in overrides:
        lines.append(mm_cmd(ns, "vm", "config", "qemu-override", match, replacement))
    lines.append("")

    for node in data["nodes"]:
        name = node["name"]
        node_dir = posixpath.join(venue_root, "nodes", name)
        serial = node["serial"]
        lines.append(mm_cmd(ns, "vm", "config", "qemu", data["qemuSystem"]))
        lines.append(
            mm_cmd(
                ns,
                "vm",
                "config",
                "machine",
                "virt" if arch == "aarch64" else "q35",
            )
        )
        lines.append(mm_cmd(ns, "vm", "config", "cpu", "host"))
        lines.append(mm_cmd(ns, "vm", "config", "vga", "none"))
        lines.append(mm_cmd(ns, "vm", "config", "memory", str(node["memoryMiB"])))
        lines.append(mm_cmd(ns, "vm", "config", "vcpus", str(node["vcpus"])))
        lines.append(mm_cmd(ns, "vm", "config", "snapshot", "false"))
        lines.append(mm_cmd(ns, "vm", "config", "backchannel", "true"))
        disk_specs = [f"{path},virtio,writeback" for path in node["disk_paths"]]
        lines.append(mm_cmd(ns, "vm", "config", "disks", *disk_specs))
        if node["networks"]:
            net_specs = [
                f"mega_bridge,{net['vlanId']},virtio-net-pci-non-transitional"
                for net in node["networks"]
            ]
            lines.append(mm_cmd(ns, "vm", "config", "net", *net_specs))
        if arch == "aarch64":
            kernel = posixpath.join(node_dir, "kernel.elf")
            dtb = posixpath.join(node_dir, "virt-patched.dtb")
            initrd = posixpath.join(node_dir, "boot-fossil.paq")
            lines.append(mm_cmd(ns, "vm", "config", "kernel", kernel))
            lines.append(
                mm_cmd(
                    ns,
                    "vm",
                    "config",
                    "qemu-append",
                    "-enable-kvm",
                    "-serial",
                    f"file:{serial}",
                    "-dtb",
                    dtb,
                    "-device",
                    f"loader,file={initrd},addr=0x48000000",
                )
            )
        else:
            iso = posixpath.join(node_dir, "boot.iso")
            lines.append(mm_cmd(ns, "vm", "config", "cdrom", iso))
            lines.append(
                mm_cmd(
                    ns,
                    "vm",
                    "config",
                    "qemu-append",
                    "-enable-kvm",
                    "-serial",
                    f"file:{serial}",
                )
            )
        lines.append(mm_cmd(ns, "vm", "launch", "kvm", name))
        lines.append("")

    for node in data["nodes"]:
        lines.append(mm_cmd(ns, "vm", "start", node["name"]))
    lines.append("")

    text = "\n".join(lines) + "\n"
    if FORBIDDEN_CLEAR_RE.search(text):
        fail("internal error: rendered topology contains a forbidden clear command")
    if re.search(r"(?m)^\s*clear\b", text):
        fail("internal error: rendered topology contains a clear command")
    return text


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(
        description="Render a minimega .mm topology from a rendered-plan JSON file."
    )
    parser.add_argument("--plan", required=True, help="rendered-plan JSON path")
    parser.add_argument("--out", required=True, help="output .mm path")
    parser.add_argument("--run-id", required=True, help="per-run identifier")
    parser.add_argument("--namespace", required=True, help="owned minimega namespace")
    parser.add_argument("--venue-root", required=True, help="absolute venue run root")
    parser.add_argument("--qemu-system", required=True, help="qemu-system binary path")
    parser.add_argument(
        "--dtb-dir",
        default=None,
        help="optional source DTB directory (materialization contract; does not change emitted paths)",
    )
    parser.add_argument(
        "--serial-dir",
        default=None,
        help="optional absolute serial capture directory (default: <venue-root>/serial)",
    )
    args = parser.parse_args(argv)

    try:
        plan_path = require_nonempty_str(args.plan, "--plan")
        if ".." in PurePosixPath(plan_path).parts:
            fail(f"--plan must not contain '..': {plan_path!r}")
        try:
            with open(plan_path, "r", encoding="utf-8") as fh:
                plan = json.load(fh)
        except OSError as exc:
            fail(f"cannot read plan {plan_path!r}: {exc}")
        except json.JSONDecodeError as exc:
            fail(f"plan {plan_path!r} is not valid JSON: {exc}")
        data = validate_plan(plan, args)
        text = render(data)
        out_dir = Path(args.out).parent
        if str(out_dir):
            out_dir.mkdir(parents=True, exist_ok=True)
        with open(args.out, "w", encoding="utf-8", newline="\n") as fh:
            fh.write(text)
    except RenderError as exc:
        print(f"render.py: error: {exc}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
