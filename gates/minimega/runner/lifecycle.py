"""Namespace, disk, VM materialization, launch, collection, and cleanup lifecycle.

The module talks to a Venue object (`runner.venue.Venue` or a test fake) and
never issues minimega global state clears. Every namespace must match the owned
`mm-...` pattern and every disk lives inside the per-attempt venue run directory.
"""

from __future__ import annotations

import json
import os
import posixpath
import re
import secrets
import shlex
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Iterator

from . import plan as plan_module
from .contracts import validate_plan
from .evidence import EvidenceError, check_artifact_path
from .plan import repo_root

RUN_ID_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")
NODE_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")
NAMESPACE_RE = re.compile(r"^mm-[A-Za-z0-9][A-Za-z0-9._-]*$")
RESERVED_NAMESPACES = {"minimega", "default", "all"}
FORBIDDEN_GLOBAL_CLEAR_RE = re.compile(
    r"(?i)(?<![A-Za-z0-9_.-])clear\s+(?:all|namespace\s+all|vm\s+config)(?![A-Za-z0-9_.-])"
)
NAMESPACE_CLEAR_RE = re.compile(r"(?i)(?<![A-Za-z0-9_.-])clear\s+namespace\s+([^\s;]+)")


class LifecycleError(RuntimeError):
    def __init__(self, name: str, detail: str = ""):
        self.name = name
        self.detail = detail
        super().__init__(f"{name}: {detail}" if detail else name)


@dataclass
class Materialized:
    venue_root: str
    namespace: str
    run_id: str
    experiment_id: str = ""
    arch: str = ""
    disks: list[dict[str, Any]] = field(default_factory=list)
    node_paths: dict[str, dict[str, str]] = field(default_factory=dict)
    mm_path: str = ""
    serial_paths: dict[str, str] = field(default_factory=dict)
    images: list[dict[str, Any]] = field(default_factory=list)
    plan_path: str = ""
    qemu_system: str = ""
    build_attrs: list[str] = field(default_factory=list)
    cc_response_dir: str = ""

    @property
    def nodes(self) -> dict[str, dict[str, str]]:
        return self.node_paths

    def result_disks(self) -> list[dict[str, Any]]:
        return [dict(disk) for disk in self.disks]

    def to_dict(self) -> dict[str, Any]:
        return {
            "venueRoot": self.venue_root,
            "namespace": self.namespace,
            "runId": self.run_id,
            "experimentId": self.experiment_id,
            "arch": self.arch,
            "disks": self.disks,
            "nodes": self.node_paths,
            "mmPath": self.mm_path,
            "serialPaths": self.serial_paths,
            "images": self.images,
            "qemuSystem": self.qemu_system,
            "ccResponseDir": self.cc_response_dir,
        }


def _quote_tokens(tokens: list[str]) -> str:
    return " ".join(shlex.quote(str(token)) for token in tokens)


def make_run_id(experiment_id: str, attempt: int, arch: str) -> str:
    """Build a unique safe run token for one attempt (letters/numbers/._-)."""
    exp = str(experiment_id or "").strip()
    if not exp:
        raise LifecycleError("invalid_run_id", "empty experiment id")
    if not isinstance(attempt, int) or isinstance(attempt, bool) or attempt < 1:
        raise LifecycleError("invalid_run_id", f"attempt must be a positive integer: {attempt!r}")
    arch_text = str(arch or "").strip()
    if not arch_text or not re.fullmatch(r"[A-Za-z0-9._-]+", arch_text):
        raise LifecycleError("invalid_run_id", f"unsafe arch: {arch!r}")
    slug = re.sub(r"[^A-Za-z0-9._-]+", "-", exp).strip("._-") or "exp"
    if len(slug) > 48:
        slug = slug[:48].rstrip("._-") or "exp"
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    token = secrets.token_hex(3)
    run_id = f"{slug}-a{attempt}-{arch_text}-{stamp}-{token}"
    if not RUN_ID_RE.fullmatch(run_id) or ".." in run_id:
        raise LifecycleError("invalid_run_id", run_id)
    return run_id


def make_namespace(run_id: str) -> str:
    run = str(run_id or "")
    if not RUN_ID_RE.fullmatch(run) or ".." in run:
        raise LifecycleError("invalid_run_id", run)
    return validate_owned_namespace(f"mm-{run}")


def validate_owned_namespace(namespace: str) -> str:
    if not isinstance(namespace, str) or not namespace:
        raise LifecycleError("unsafe_namespace", repr(namespace))
    if namespace in RESERVED_NAMESPACES:
        raise LifecycleError("unsafe_namespace", namespace)
    if not namespace.startswith("mm-"):
        raise LifecycleError("unsafe_namespace", namespace)
    if not NAMESPACE_RE.fullmatch(namespace) or ".." in namespace:
        raise LifecycleError("unsafe_namespace", namespace)
    return namespace


def expand_template(template: str, run_id: str, node: str) -> str:
    """Expand a relative disk pathTemplate using runId/node tokens safely."""
    if not isinstance(template, str) or not template:
        raise LifecycleError("invalid_disk_template", repr(template))
    if template.startswith("/") or "\\" in template or "\x00" in template:
        raise LifecycleError("invalid_disk_template", template)
    if not RUN_ID_RE.fullmatch(str(run_id or "")) or ".." in str(run_id or ""):
        raise LifecycleError("invalid_run_id", str(run_id))
    if not NODE_RE.fullmatch(str(node or "")):
        raise LifecycleError("invalid_node", str(node))
    expanded = template.replace("{runId}", run_id).replace("{node}", node)
    if "{" in expanded or "}" in expanded:
        raise LifecycleError("invalid_disk_template", f"unexpanded token in {template!r}")
    parts = [part for part in expanded.split("/") if part not in ("", ".")]
    if not parts or any(part == ".." for part in parts):
        raise LifecycleError("invalid_disk_template", template)
    return "/".join(parts)


def namespace_cleanup_commands(namespace: str) -> list[str]:
    ns = validate_owned_namespace(namespace)
    return [f"clear namespace {ns}"]


def resolve_qemu_system(arch: str, override: str | None = None) -> str:
    """Resolve the qemu binary passed to the topology renderer.

    Precedence: explicit override, R9_MM_QEMU_SYSTEM_<ARCH>, R9_MM_QEMU_SYSTEM,
    then the conventional /usr/bin/qemu-system-<arch> path.
    """
    if override:
        return str(override)
    specific = os.environ.get(f"R9_MM_QEMU_SYSTEM_{str(arch).upper()}")
    if specific:
        return specific
    generic = os.environ.get("R9_MM_QEMU_SYSTEM")
    if generic:
        return generic
    return f"/usr/bin/qemu-system-{arch}"


def validate_mm_text(text: str, namespace: str | None = None) -> str:
    if not isinstance(text, str) or not text.strip():
        raise LifecycleError("empty_topology", "rendered .mm is empty")
    match = FORBIDDEN_GLOBAL_CLEAR_RE.search(text)
    if match:
        raise LifecycleError("global_clear_forbidden", match.group(0))
    for match in NAMESPACE_CLEAR_RE.finditer(text):
        target = match.group(1).strip("\"'")
        if target.lower() == "all":
            raise LifecycleError("global_clear_forbidden", match.group(0))
        if namespace is not None and target != namespace:
            raise LifecycleError("foreign_namespace_clear_forbidden", match.group(0))
    return text


def _resolve_renderer(repo: Path, renderer: Path | str | None) -> Path:
    if renderer is not None:
        path = Path(renderer)
        if not path.is_absolute():
            path = repo / path
    else:
        path = repo / "gates/minimega/mm/render.py"
    if not path.is_file():
        raise LifecycleError("renderer_missing", str(path))
    return path


def render_plan_mm(
    plan: dict[str, Any],
    *,
    run_id: str,
    namespace: str,
    venue_root: str,
    qemu_system: str,
    repo: Path | None = None,
    renderer: Path | str | None = None,
    timeout: float | None = 180,
) -> str:
    """Invoke gates/minimega/mm/render.py and validate the rendered .mm text."""
    validate_owned_namespace(namespace)
    repo_path = Path(repo) if repo is not None else repo_root()
    renderer_path = _resolve_renderer(repo_path, renderer)
    with tempfile.TemporaryDirectory(prefix="r9-mm-render-") as temp_dir:
        temp = Path(temp_dir)
        plan_path = temp / "plan.json"
        plan_path.write_text(json.dumps(plan, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        out_path = temp / "topology.mm"
        cmd = [
            sys.executable,
            str(renderer_path),
            "--plan",
            str(plan_path),
            "--out",
            str(out_path),
            "--run-id",
            run_id,
            "--namespace",
            namespace,
            "--venue-root",
            venue_root,
            "--qemu-system",
            qemu_system,
        ]
        try:
            proc = subprocess.run(
                cmd,
                cwd=str(repo_path),
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=timeout,
                check=False,
            )
        except (OSError, subprocess.TimeoutExpired) as exc:
            raise LifecycleError("render_failed", str(exc)) from exc
        if proc.returncode != 0:
            detail = (proc.stderr or proc.stdout or "").strip()
            raise LifecycleError("render_failed", f"rc={proc.returncode}: {detail[:1200]}")
        rendered: str | None = None
        if out_path.is_file():
            rendered = out_path.read_text(encoding="utf-8")
        elif out_path.is_dir():
            matches = sorted(out_path.rglob("*.mm"))
            if matches:
                rendered = matches[0].read_text(encoding="utf-8")
        if rendered is None:
            raise LifecycleError("render_output_missing", str(out_path))
        validate_mm_text(rendered, namespace=namespace)
        return rendered


def _lookup_output(outputs: dict[str, Any], attr: str, fallbacks: tuple[str, ...] = ()) -> Any:
    for key in (attr, *fallbacks):
        if key in outputs and outputs[key]:
            return outputs[key]
    raise LifecycleError("build_output_missing", attr)


def _resolve_build_output(
    outputs: dict[str, Any],
    attr: str,
    *,
    kind: str,
    fallbacks: tuple[str, ...] = (),
) -> Path:
    raw_value = _lookup_output(outputs, attr, fallbacks)
    raw = Path(str(raw_value))
    if raw.is_file() and kind != "image-dir":
        return raw
    candidates: list[Path] = []
    if kind == "image":
        if raw.is_file():
            return raw
        candidates = [raw / "root.img", raw / "root.raw", raw / "disk.img"]
    elif kind == "kernel":
        if raw.is_file():
            return raw
        candidates = [
            raw / "kernel-virt.elf",
            raw / "kernel-x64.elf",
            raw / "kernel.elf",
            raw / "Image",
            raw / "aarch64/Image",
            raw / "x86_64/Image",
            raw / "kernel-virt.elf",
        ]
        candidates += sorted(raw.glob("*.elf"))
    elif kind == "initrd":
        if raw.is_file():
            return raw
        candidates = [raw / "boot-fossil.paq", raw / "initrd.paq"]
        candidates += sorted(raw.glob("*.paq"))
    elif kind == "iso-builder":
        if raw.is_file():
            return raw
        candidates = [raw / "bin/r9-iso-builder", raw / "r9-iso-builder", raw / "bin/iso-builder"]
    else:
        raise LifecycleError("build_output_kind_invalid", kind)
    seen: set[Path] = set()
    for candidate in candidates:
        if candidate in seen:
            continue
        seen.add(candidate)
        if candidate.is_file():
            return candidate
    raise LifecycleError("build_output_missing", f"{attr}: no {kind} artifact under {raw}")


def _resolve_dtb_source(node: dict[str, Any], kernel_src: Path, repo: Path) -> Path:
    candidates: list[Path] = []
    plan_kernel = node.get("kernel")
    if isinstance(plan_kernel, str) and plan_kernel:
        pk = Path(plan_kernel)
        if not pk.is_absolute():
            pk = repo / pk
        candidates.append(pk.parent / "aarch64/lib/virt-gicv3.dtb")
    candidates.append(kernel_src.parent / "aarch64/lib/virt-gicv3.dtb")
    if kernel_src.is_dir():
        candidates.append(kernel_src / "aarch64/lib/virt-gicv3.dtb")
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    raise LifecycleError(
        "dtb_missing",
        f"virt-gicv3.dtb not found for {node.get('name')} (looked near {kernel_src} and {plan_kernel!r})",
    )


def _shell_checked(
    venue: Any,
    script: str,
    *,
    name: str,
    timeout: float | None = 300,
) -> Any:
    proc = venue.shell(script, timeout=timeout, check=False)
    if getattr(proc, "returncode", 0) != 0:
        detail = (getattr(proc, "stderr", "") or getattr(proc, "stdout", "") or "").strip()
        raise LifecycleError(name, detail[:1200])
    return proc


def materialize(
    venue: Any,
    plan: dict[str, Any],
    run_id: str,
    namespace: str,
    evidence: Any,
    *,
    build_outputs: dict[str, str] | None = None,
    repo: Path | str | None = None,
    artifact_paths: dict[str, str] | None = None,
    renderer: Path | str | None = None,
    qemu_system: str | None = None,
    timeout: float | None = 300,
) -> Materialized:
    """Prepare isolated venue paths, disks, boot artifacts, and evidence metadata."""
    ns = validate_owned_namespace(namespace)
    if not RUN_ID_RE.fullmatch(str(run_id or "")) or ".." in str(run_id or ""):
        raise LifecycleError("invalid_run_id", str(run_id))
    errors = validate_plan(plan)
    if errors:
        raise LifecycleError("plan_invalid", "; ".join(errors))
    repo_path = Path(repo) if repo is not None else repo_root()
    arch = plan["arch"]
    workroot = str(getattr(venue, "workroot", "") or "").rstrip("/")
    if not workroot:
        raise LifecycleError("venue_workroot_missing", getattr(venue, "name", "venue"))
    venue_root = posixpath.normpath(posixpath.join(workroot, run_id))
    if venue_root in ("/", "", ".", "..") or posixpath.basename(venue_root) != run_id:
        raise LifecycleError("unowned_run_dir", venue_root)
    if not venue_root.startswith("/"):
        raise LifecycleError("venue_workroot_not_absolute", workroot)

    attrs = list(plan_module.build_attrs(plan))
    outputs = artifact_paths if artifact_paths is not None else build_outputs
    if outputs is None:
        try:
            outputs = plan_module.nix_build(repo_path, attrs)
        except Exception as exc:
            raise LifecycleError("build_failed", str(exc)) from exc
    if not isinstance(outputs, dict):
        raise LifecycleError("build_outputs_invalid", type(outputs).__name__)

    kernel_attrs = [attr for attr in attrs if attr.startswith("kernel-")]
    initrd_attrs = [attr for attr in attrs if attr.startswith("initrd-")]
    if not kernel_attrs or not initrd_attrs:
        raise LifecycleError("build_attrs_invalid", ",".join(attrs))
    kernel_attr = kernel_attrs[0]
    initrd_attr = initrd_attrs[0]
    iso_attr = None
    if arch == "x86_64":
        iso_attr = next((attr for attr in attrs if attr == "iso-builder" or attr.startswith("iso-")), "iso-builder")

    nodes = plan["nodes"]
    node_paths: dict[str, dict[str, str]] = {}
    serial_paths: dict[str, str] = {}
    disks: list[dict[str, Any]] = []
    mkdir_dirs: list[str] = [venue_root, f"{venue_root}/nodes", f"{venue_root}/disks", f"{venue_root}/serial"]
    seen_disk_paths: set[str] = set()
    for node in nodes:
        name = str(node["name"])
        if not NODE_RE.fullmatch(name) or ".." in name:
            raise LifecycleError("invalid_node", name)
        node_dir = f"{venue_root}/nodes/{name}"
        mkdir_dirs.append(f"{venue_root}/disks/{name}")
        paths = {
            "dir": node_dir,
            "kernel": f"{node_dir}/kernel.elf",
            "initrd": f"{node_dir}/boot-fossil.paq",
            "serial": f"{venue_root}/serial/{name}.log",
        }
        if arch == "aarch64":
            paths["dtb"] = f"{node_dir}/virt-patched.dtb"
        else:
            paths["iso"] = f"{node_dir}/boot.iso"
        node_paths[name] = paths
        serial_paths[name] = paths["serial"]
        mkdir_dirs.append(node_dir)
        for disk in node.get("disks", []):
            rel = expand_template(disk["pathTemplate"], run_id, name)
            disk_path = posixpath.normpath(posixpath.join(venue_root, rel))
            if disk_path == venue_root or not disk_path.startswith(venue_root.rstrip("/") + "/"):
                raise LifecycleError("unowned_disk_path", disk_path)
            if disk_path in seen_disk_paths:
                raise LifecycleError("duplicate_disk_path", disk_path)
            seen_disk_paths.add(disk_path)
            disks.append({"node": name, "path": disk_path, "writable": True, "owned": True})
            mkdir_dirs.append(posixpath.dirname(disk_path))
    if not disks:
        raise LifecycleError("plan_invalid", "plan has no disks")

    kernel_src = _resolve_build_output(outputs, kernel_attr, kind="kernel")
    initrd_src = _resolve_build_output(outputs, initrd_attr, kind="initrd")
    initrd_size = initrd_src.stat().st_size
    image_srcs: dict[str, Path] = {}
    for node in nodes:
        name = str(node["name"])
        attr = f"minimega-image-{arch}-{name}"
        fallbacks = (str(node.get("image", "")), name)
        image_srcs[name] = _resolve_build_output(outputs, attr, kind="image", fallbacks=fallbacks)
    iso_builder_src: Path | None = None
    if iso_attr:
        iso_builder_src = _resolve_build_output(outputs, iso_attr, kind="iso-builder")
    dtb_srcs: dict[str, Path] = {}
    if arch == "aarch64":
        for node in nodes:
            dtb_srcs[str(node["name"])] = _resolve_dtb_source(node, kernel_src, repo_path)

    qemu_override = qemu_system if qemu_system is not None else getattr(venue, "qemu_system", None)
    qemu = resolve_qemu_system(arch, qemu_override)
    rendered = render_plan_mm(
        plan,
        run_id=run_id,
        namespace=ns,
        venue_root=venue_root,
        qemu_system=qemu,
        repo=repo_path,
        renderer=renderer,
    )

    unique_dirs: list[str] = []
    for directory in mkdir_dirs:
        if directory not in unique_dirs:
            unique_dirs.append(directory)
    create_script = (
        "set -eu\n"
        f"if [ -e {shlex.quote(venue_root)} ]; then echo 'run directory already exists' >&2; exit 17; fi\n"
        f"mkdir -p {_quote_tokens(unique_dirs)}\n"
    )
    proc = venue.shell(create_script, timeout=timeout, check=False)
    if getattr(proc, "returncode", 0) != 0:
        detail = (getattr(proc, "stderr", "") or getattr(proc, "stdout", "") or "").strip()
        if getattr(proc, "returncode", 0) == 17:
            raise LifecycleError("run_dir_exists", venue_root)
        raise LifecycleError("materialize_mkdir_failed", detail[:1200])

    try:
        for node in nodes:
            name = str(node["name"])
            paths = node_paths[name]
            for disk in disks:
                if disk["node"] == name:
                    venue.copy_to(image_srcs[name], disk["path"])
                    _shell_checked(
                        venue,
                        f"chmod u+w {shlex.quote(disk['path'])}",
                        name="disk_chmod_failed",
                        timeout=timeout,
                    )
            venue.copy_to(kernel_src, paths["kernel"])
            venue.copy_to(initrd_src, paths["initrd"])
            boot_string = "" if node.get("bootString") is None else str(node.get("bootString", ""))
            if arch == "aarch64":
                venue.copy_to(dtb_srcs[name], paths["dtb"])
                end_hex = format(0x48000000 + initrd_size, "x")
                patch_script = (
                    "set -eu\n"
                    f"chmod u+w {shlex.quote(paths['dtb'])}\n"
                    f"fdtput -t s {shlex.quote(paths['dtb'])} /chosen bootargs {shlex.quote(boot_string)}\n"
                    f"fdtput -t x {shlex.quote(paths['dtb'])} /chosen linux,initrd-start 0 48000000\n"
                    f"fdtput -t x {shlex.quote(paths['dtb'])} /chosen linux,initrd-end 0 {shlex.quote(end_hex)}\n"
                )
                _shell_checked(venue, patch_script, name="dtb_patch_failed", timeout=timeout)
            else:
                assert iso_builder_src is not None
                builder_remote = f"{paths['dir']}/r9-iso-builder"
                venue.copy_to(iso_builder_src, builder_remote)
                iso_script = (
                    "set -eu\n"
                    f"chmod 755 {shlex.quote(builder_remote)}\n"
                    f"{shlex.quote(builder_remote)} {shlex.quote(paths['kernel'])} {shlex.quote(paths['dir'])} "
                    f"{shlex.quote('--append=' + boot_string)} {shlex.quote(paths['initrd'])} bootfs.paq\n"
                    f"test -f {shlex.quote(paths['iso'])}\n"
                )
                _shell_checked(venue, iso_script, name="iso_build_failed", timeout=timeout)
        with tempfile.TemporaryDirectory(prefix="r9-mm-topology-") as mm_tmp:
            local_mm = Path(mm_tmp) / "topology.mm"
            local_mm.write_text(rendered, encoding="utf-8")
            mm_path = f"{venue_root}/topology.mm"
            venue.copy_to(local_mm, mm_path)
        images_payload = {
            "schemaVersion": "minimega.images.v1",
            "experimentId": plan["experimentId"],
            "arch": arch,
            "runId": run_id,
            "images": list(plan.get("images", [])),
            "buildAttrs": attrs,
            "nodes": {
                name: {
                    "imageAttr": f"minimega-image-{arch}-{name}",
                    **{key: value for key, value in paths.items() if key != "serial"},
                }
                for name, paths in node_paths.items()
            },
        }
        venue_meta = {
            "name": getattr(venue, "name", ""),
            "kind": getattr(venue, "kind", ""),
            "nativeArch": getattr(venue, "native_arch", ""),
            "workroot": getattr(venue, "workroot", ""),
        }
        experiment_payload = {
            "schemaVersion": "minimega.experiment.v1",
            "experimentId": plan["experimentId"],
            "attemptId": plan.get("attemptId", run_id),
            "runId": run_id,
            "arch": arch,
            "topology": plan.get("topology"),
            "namespace": ns,
            "venue": venue_meta,
            "venueRoot": venue_root,
            "qemuSystem": qemu,
            "mmPath": mm_path,
            "disks": disks,
            "nodes": node_paths,
            "images": list(plan.get("images", [])),
            "plan": plan,
        }
        evidence.write_text("topology.mm", rendered)
        evidence.write_json("images.json", images_payload)
        evidence.write_json("experiment.json", experiment_payload)
    except Exception:
        try:
            venue.shell(f"rm -rf {shlex.quote(venue_root)}", timeout=120, check=False)
        except Exception:
            pass
        raise

    cc_files_root = str(getattr(venue, "minimega_files_root", "/tmp/minimega/files")).rstrip("/")
    return Materialized(
        venue_root=venue_root,
        namespace=ns,
        run_id=run_id,
        experiment_id=plan["experimentId"],
        arch=arch,
        disks=disks,
        node_paths=node_paths,
        mm_path=mm_path,
        serial_paths=serial_paths,
        images=list(plan.get("images", [])),
        qemu_system=qemu,
        build_attrs=attrs,
        cc_response_dir=f"{cc_files_root}/{ns}/miniccc_responses",
    )


def launch(venue: Any, plan: dict[str, Any] | None, materialized: Materialized, *, timeout: float | None = 600) -> Any:
    """Read the rendered topology into the owned minimega namespace."""
    ns = validate_owned_namespace(materialized.namespace)
    mm_path = str(materialized.mm_path or "")
    root_prefix = materialized.venue_root.rstrip("/") + "/"
    if not mm_path or not mm_path.startswith(root_prefix):
        raise LifecycleError("mm_path_unowned", mm_path)
    if plan is not None:
        errors = validate_plan(plan)
        if errors:
            raise LifecycleError("plan_invalid", "; ".join(errors))
    read_file = getattr(venue, "minimega_read_file", None)
    if callable(read_file):
        try:
            return read_file(mm_path, ns, timeout=timeout)
        except TypeError:
            return read_file(mm_path, ns)
    minimega_cmd = getattr(venue, "minimega_cmd", None)
    if callable(minimega_cmd):
        try:
            return minimega_cmd(f"read {shlex.quote(mm_path)}", namespace=ns, timeout=timeout)
        except TypeError:
            return minimega_cmd(f"read {shlex.quote(mm_path)}", namespace=ns)
    minimega_text = getattr(venue, "minimega_text", None)
    if callable(minimega_text):
        try:
            return minimega_text(f"read {shlex.quote(mm_path)}", namespace=ns, timeout=timeout)
        except TypeError:
            return minimega_text(f"read {shlex.quote(mm_path)}", namespace=ns)
    raise LifecycleError("venue_launch_unsupported", getattr(venue, "name", "venue"))


def _is_under(root: str, path: str) -> bool:
    root_norm = posixpath.normpath(root)
    path_norm = posixpath.normpath(path)
    if path_norm == root_norm:
        return False
    return path_norm.startswith(root_norm.rstrip("/") + "/")


def _list_remote_files(venue: Any, remote_dir: str, *, timeout: float | None = 60, pattern: str | None = None) -> list[str]:
    if pattern:
        find = f"find {shlex.quote(remote_dir)} -type f -name {shlex.quote(pattern)} -print"
    else:
        find = f"find {shlex.quote(remote_dir)} -type f -print"
    script = f"if [ -d {shlex.quote(remote_dir)} ]; then {find}; fi"
    proc = venue.shell(script, timeout=timeout, check=False)
    if getattr(proc, "returncode", 0) != 0:
        return []
    stdout = getattr(proc, "stdout", "") or ""
    return [line.strip() for line in stdout.splitlines() if line.strip()]


def collect_artifacts(
    venue: Any,
    materialized: Materialized,
    evidence: Any,
    *,
    response_dir: str | None = None,
    qemu_log_dirs: list[str] | None = None,
    serial_paths: dict[str, str] | None = None,
    timeout: float | None = 300,
    strict: bool = False,
    copy_from: Any = None,
) -> dict[str, Any]:
    """Collect only allowlisted serial, cc-response, and qemu log artifacts."""
    ns = validate_owned_namespace(materialized.namespace)
    report: dict[str, Any] = {
        "serial": [],
        "cc_responses": [],
        "qemu_logs": [],
        "errors": [],
        "skipped": [],
        "ok": True,
    }
    copy_from_fn = copy_from if copy_from is not None else getattr(venue, "copy_from", None)
    if not callable(copy_from_fn):
        raise LifecycleError("venue_copy_from_missing", getattr(venue, "name", "venue"))

    def record_error(message: str) -> None:
        report["errors"].append(message)
        if strict:
            raise LifecycleError("collect_failed", message)

    with tempfile.TemporaryDirectory(prefix="r9-mm-collect-") as temp_dir:
        temp = Path(temp_dir)

        paths = serial_paths if serial_paths is not None else materialized.serial_paths
        for node, remote in sorted(paths.items()):
            if not NODE_RE.fullmatch(str(node)) or ".." in str(node):
                report["skipped"].append(f"serial:{node}")
                continue
            rel = f"serial/{node}.log"
            local = temp / "serial" / f"{node}.log"
            try:
                local.parent.mkdir(parents=True, exist_ok=True)
                copy_from_fn(remote, local)
                if not local.is_file():
                    raise LifecycleError("artifact_missing", remote)
                evidence.copy_file(local, rel)
                report["serial"].append(rel)
            except Exception as exc:
                record_error(f"serial:{node}: {exc}")

        files_root = str(getattr(venue, "minimega_files_root", "/tmp/minimega/files")).rstrip("/")
        remote_response_dir = response_dir or materialized.cc_response_dir or f"{files_root}/{ns}/miniccc_responses"
        if ns not in remote_response_dir.split("/"):
            record_error(f"cc-responses: response dir does not name owned namespace {ns}: {remote_response_dir}")
        else:
            cc_local_root = temp / "cc-responses"
            for remote in _list_remote_files(venue, remote_response_dir, timeout=60):
                if not _is_under(remote_response_dir, remote):
                    report["skipped"].append(remote)
                    continue
                rel = posixpath.relpath(posixpath.normpath(remote), posixpath.normpath(remote_response_dir))
                if rel.startswith("../") or rel == "..":
                    report["skipped"].append(remote)
                    continue
                dest_rel = f"cc-responses/{rel}"
                try:
                    check_artifact_path(dest_rel)
                except EvidenceError:
                    report["skipped"].append(dest_rel)
                    continue
                local = cc_local_root / rel
                try:
                    local.parent.mkdir(parents=True, exist_ok=True)
                    copy_from_fn(remote, local)
                    if not local.is_file():
                        raise LifecycleError("artifact_missing", remote)
                except Exception as exc:
                    record_error(f"cc-response:{rel}: {exc}")
            if cc_local_root.exists():
                try:
                    report["cc_responses"].extend(evidence.copy_tree(cc_local_root, "cc-responses"))
                except Exception as exc:
                    record_error(f"cc-responses: {exc}")

        state_root = str(getattr(venue, "minimega_state_root", "/tmp/minimega")).rstrip("/")
        roots = list(qemu_log_dirs) if qemu_log_dirs is not None else [f"{state_root}/namespaces/{ns}"]
        qemu_local_root = temp / "qemu-logs"
        for root in roots:
            for remote in _list_remote_files(venue, root, timeout=60, pattern="*.log"):
                if not _is_under(root, remote):
                    report["skipped"].append(remote)
                    continue
                rel = posixpath.relpath(posixpath.normpath(remote), posixpath.normpath(root))
                if not rel.endswith(".log") or rel.startswith("../") or rel == "..":
                    report["skipped"].append(remote)
                    continue
                dest_rel = f"serial/qemu/{rel}"
                try:
                    check_artifact_path(dest_rel)
                except EvidenceError:
                    report["skipped"].append(dest_rel)
                    continue
                local = qemu_local_root / rel
                try:
                    local.parent.mkdir(parents=True, exist_ok=True)
                    copy_from_fn(remote, local)
                    if not local.is_file():
                        raise LifecycleError("artifact_missing", remote)
                    evidence.copy_file(local, dest_rel)
                    report["qemu_logs"].append(dest_rel)
                except Exception as exc:
                    record_error(f"qemu-log:{rel}: {exc}")

    report["ok"] = not report["errors"]
    return report


def _expected_run_dir(venue: Any, materialized: Materialized) -> str:
    if not RUN_ID_RE.fullmatch(str(materialized.run_id or "")) or ".." in str(materialized.run_id or ""):
        raise LifecycleError("invalid_run_id", str(materialized.run_id))
    workroot = str(getattr(venue, "workroot", "") or "").rstrip("/")
    if not workroot:
        raise LifecycleError("venue_workroot_missing", getattr(venue, "name", "venue"))
    expected = posixpath.normpath(posixpath.join(workroot, materialized.run_id))
    if not expected.startswith("/") or expected in ("/", "", ".", "..") or posixpath.basename(expected) != materialized.run_id:
        raise LifecycleError("unowned_run_dir", expected)
    if posixpath.normpath(str(materialized.venue_root)) != expected:
        raise LifecycleError("unowned_run_dir", f"{materialized.venue_root} != {expected}")
    return expected


def cleanup(venue: Any, materialized: Materialized, *, keep_run_dir: bool = False) -> dict[str, Any]:
    """Clear only the owned namespace and remove only the owned venue run directory."""
    report: dict[str, Any] = {
        "namespace": materialized.namespace,
        "namespaceScoped": True,
        "namespaceCleared": False,
        "runDir": materialized.venue_root,
        "runDirRemoved": False,
        "keptRunDir": bool(keep_run_dir),
        "errors": [],
        "ok": False,
    }
    ns: str | None = None
    try:
        ns = validate_owned_namespace(materialized.namespace)
    except Exception as exc:
        report["errors"].append(f"unsafe_namespace:{materialized.namespace}: {exc}")
    if ns is not None:
        cleanup_fn = getattr(venue, "cleanup_namespace", None)
        if not callable(cleanup_fn):
            report["errors"].append(f"cleanup_namespace unavailable for {ns}")
        else:
            try:
                cleanup_fn(ns)
                report["namespaceCleared"] = True
            except Exception as exc:
                report["errors"].append(f"cleanup_namespace:{ns}: {exc}")

    if keep_run_dir:
        report["keptRunDir"] = True
    elif ns is None:
        report["errors"].append("run_dir: skipped removal because namespace is not owned")
    else:
        try:
            run_dir = _expected_run_dir(venue, materialized)
            proc = venue.shell(f"rm -rf {shlex.quote(run_dir)}", timeout=120, check=False)
            if getattr(proc, "returncode", 0) != 0:
                detail = (getattr(proc, "stderr", "") or getattr(proc, "stdout", "") or "").strip()
                report["errors"].append(f"run_dir_remove_failed:{run_dir}: {detail[:500]}")
            else:
                report["runDirRemoved"] = True
        except Exception as exc:
            report["errors"].append(f"run_dir:{exc}")

    report["ok"] = not report["errors"]
    report["namespace_cleared"] = report["namespaceCleared"]
    report["run_dir_removed"] = report["runDirRemoved"]
    report["kept_run_dir"] = report["keptRunDir"]
    return report


@contextmanager
def run_attempt_lifecycle(
    venue: Any,
    plan: dict[str, Any],
    run_id: str,
    namespace: str,
    evidence: Any,
    *,
    build_outputs: dict[str, str] | None = None,
    repo: Path | str | None = None,
    artifact_paths: dict[str, str] | None = None,
    renderer: Path | str | None = None,
    qemu_system: str | None = None,
    launch_vms: bool = False,
    keep_run_dir: bool = False,
    timeout: float | None = 600,
) -> Iterator[Materialized]:
    materialized = materialize(
        venue,
        plan,
        run_id,
        namespace,
        evidence,
        build_outputs=build_outputs,
        repo=repo,
        artifact_paths=artifact_paths,
        renderer=renderer,
        qemu_system=qemu_system,
    )
    try:
        if launch_vms:
            launch(venue, plan, materialized, timeout=timeout)
        yield materialized
        collect_artifacts(venue, materialized, evidence, timeout=timeout)
    finally:
        cleanup(venue, materialized, keep_run_dir=keep_run_dir)
