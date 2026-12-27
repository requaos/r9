"""Evaluate and validate rendered minimega plans through the Nix planner."""

from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path
from typing import Any

from .contracts import validate_plan
from .venue import VenueError


class PlanError(RuntimeError):
    def __init__(self, name: str, detail: str = ""):
        self.name = name
        self.detail = detail
        super().__init__(f"{name}: {detail}" if detail else name)


def repo_root() -> Path:
    return Path(os.environ.get("R9_MM_REPO", Path(__file__).resolve().parents[3])).resolve()


def flake_ref(repo: Path) -> str:
    """Use a git-backed flake ref for worktrees so untracked evidence never changes derivations."""
    repo = Path(repo).resolve()
    if (repo / ".git").exists():
        return f"git+file://{repo}"
    return f"path:{repo}"


def evaluate_plan(
    experiment_id: str,
    arch: str,
    *,
    repo: Path | None = None,
    run_id_template: str = "{runId}",
    namespace_template: str = "mm-{runId}",
    topology: str | None = None,
) -> dict[str, Any]:
    repo = (repo or repo_root()).resolve()
    eval_file = repo / "gates/minimega/mm/eval.nix"
    if not eval_file.is_file():
        raise PlanError("plan_backend_missing", str(eval_file))
    args = {
        "lib": "(flake.inputs.nixpkgs.lib)",
        "flake": "flake",
        "hostSystem": "builtins.currentSystem",
        "experimentId": json.dumps(experiment_id),
        "arch": json.dumps(arch),
        "runIdTemplate": json.dumps(run_id_template),
        "namespaceTemplate": json.dumps(namespace_template),
    }
    if topology is not None:
        args["topology"] = json.dumps(topology)
    argset = " ".join(f"{key} = {value};" for key, value in args.items())
    expr = (
        "let flake = builtins.getFlake "
        + json.dumps(flake_ref(repo))
        + f"; in import {json.dumps(str(eval_file))} {{ {argset} }}"
    )
    proc = subprocess.run(
        ["nix", "eval", "--impure", "--json", "--expr", expr],
        cwd=str(repo),
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout).strip()
        raise PlanError("plan_eval_failed", detail[-1500:])
    try:
        plan = json.loads(proc.stdout)
    except json.JSONDecodeError as exc:
        raise PlanError("plan_eval_bad_json", str(exc)) from exc
    errors = validate_plan(plan)
    if errors:
        raise PlanError("plan_schema_invalid", "; ".join(errors))
    return plan


def build_attrs(plan: dict[str, Any]) -> list[str]:
    arch = plan["arch"]
    attrs = [f"minimega-image-{arch}-{node['name']}" for node in plan["nodes"]]
    attrs.append("kernel-virt-minimega" if arch == "aarch64" else "kernel-x64-minimega")
    attrs.append("initrd-fossil-a64" if arch == "aarch64" else "initrd-fossil-x64")
    if arch == "x86_64":
        attrs.append("iso-builder")
    return sorted(set(attrs))


def nix_build(repo: Path, attrs: list[str], *, timeout: float | None = 7200) -> dict[str, str]:
    outputs: dict[str, str] = {}
    for attr in attrs:
        proc = subprocess.run(
            ["nix", "build", "--no-link", "--print-out-paths", f"{flake_ref(repo)}#{attr}"],
            cwd=str(repo),
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=timeout,
            check=False,
        )
        if proc.returncode != 0:
            detail = (proc.stderr or proc.stdout).strip()
            raise VenueError("plan_build_failed", f"{attr}: {detail[-1500:]}")
        lines = [line.strip() for line in proc.stdout.splitlines() if line.strip()]
        store_paths = [line for line in lines if line.startswith("/nix/store/")]
        if store_paths:
            outputs[attr] = store_paths[-1]
    return outputs
