"""Registry and suite resolution with fail-closed selections."""

from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[3]
ARCHES = ("aarch64", "x86_64")


class SelectionError(ValueError):
    """A named fail-closed selection or registry error."""

    def __init__(self, name: str, detail: str = ""):
        self.name = name
        self.detail = detail
        super().__init__(f"{name}: {detail}" if detail else name)


def _load_json(path: str) -> dict[str, Any]:
    with open(path, "r", encoding="utf-8") as handle:
        return json.load(handle)


def _nix_json(repo: Path, relative: str) -> dict[str, Any]:
    output = subprocess.check_output(
        ["nix", "eval", "--json", "--file", str(repo / relative)],
        cwd=str(repo),
    )
    return json.loads(output)


def load_registry(registry_path: str | None = None, repo: Path | None = None) -> dict[str, Any]:
    repo = repo or Path(os.environ.get("R9_MM_REPO", REPO_ROOT))
    path = registry_path or os.environ.get("R9_MM_REGISTRY_JSON")
    if path:
        return _load_json(path)
    return _nix_json(repo, "gates/minimega/registry.nix")


def load_suites(suites_path: str | None = None, repo: Path | None = None) -> dict[str, Any]:
    repo = repo or Path(os.environ.get("R9_MM_REPO", REPO_ROOT))
    path = suites_path or os.environ.get("R9_MM_SUITES_JSON")
    if path:
        return _load_json(path)
    return _nix_json(repo, "gates/minimega/suites.nix")


def experiment_map(registry: dict[str, Any]) -> dict[str, dict[str, Any]]:
    entries = registry.get("experiments", [])
    result: dict[str, dict[str, Any]] = {}
    for entry in entries:
        exp_id = entry.get("id", "")
        if not exp_id or exp_id in result:
            raise SelectionError("duplicate_registry_id", exp_id or "<empty>")
        result[exp_id] = entry
    return result


def suite_map(suites: dict[str, Any]) -> dict[str, dict[str, Any]]:
    return suites.get("suites", {})


def suite_members(suites: dict[str, Any], name: str) -> list[str]:
    mapping = suite_map(suites)
    if name not in mapping:
        raise SelectionError("unknown_suite", name)
    members = list(mapping[name].get("members", []))
    if not members:
        raise SelectionError("empty_suite", name)
    if len(members) != len(set(members)):
        raise SelectionError("duplicate_suite_member", name)
    return members


def validate_selection(
    registry: dict[str, Any],
    suites: dict[str, Any],
    *,
    experiment_id: str | None = None,
    suite_id: str | None = None,
    arch: str,
) -> list[dict[str, Any]]:
    if arch not in ARCHES:
        raise SelectionError("unsupported_arch", arch)
    if (experiment_id is None) == (suite_id is None):
        raise SelectionError("selection_required", "exactly one of experiment or suite")
    entries = experiment_map(registry)
    if experiment_id is not None:
        if experiment_id not in entries:
            raise SelectionError("unknown_experiment", experiment_id)
        selected_ids = [experiment_id]
    else:
        selected_ids = suite_members(suites, suite_id or "")
        for member in selected_ids:
            if member not in entries:
                raise SelectionError("unknown_suite_member", f"{suite_id}:{member}")
    if not selected_ids:
        raise SelectionError("empty_selection", suite_id or experiment_id or "")
    selected: list[dict[str, Any]] = []
    for exp_id in selected_ids:
        entry = entries[exp_id]
        if arch not in entry.get("architectures", []):
            raise SelectionError("unsupported_arch", f"{exp_id}:{arch}")
        if not entry.get("assertions"):
            raise SelectionError("zero_assertions", exp_id)
        selected.append(entry)
    return selected


def resolve_driver(entry: dict[str, Any], repo: Path | None = None) -> Path | None:
    repo = repo or Path(os.environ.get("R9_MM_REPO", REPO_ROOT))
    definition = entry.get("definition")
    if not definition:
        return None
    definition_path = Path(definition)
    if not definition_path.is_absolute():
        definition_path = repo / "gates" / "minimega" / definition_path
    if not definition_path.is_file():
        raise SelectionError("definition_missing", str(definition_path))
    candidate = definition_path.parent / "driver.py"
    return candidate if candidate.is_file() else None


def capability_blockers(entry: dict[str, Any], observed: set[str]) -> list[str]:
    required = entry.get("capabilities", [])
    return [f"capability_missing:{cap}" for cap in required if cap not in observed]


def implementation_blocker(entry: dict[str, Any]) -> str | None:
    implementation = entry.get("implementation", {})
    status = implementation.get("status")
    if status in ("runnable", "green"):
        return None
    if status == "blocked":
        return f"implementation_blocked:{entry['id']}:{implementation.get('blocker') or 'unspecified'}"
    return f"implementation_not_runnable:{entry['id']}:{status or 'unknown'}"


def dependency_blocker(entry: dict[str, Any], registry: dict[str, Any]) -> str | None:
    entries = experiment_map(registry)
    for dependency in entry.get("dependencies", []):
        if dependency not in entries:
            return f"dependency_unknown:{entry['id']}:{dependency}"
        status = entries[dependency].get("implementation", {}).get("status")
        if status != "green":
            return f"dependency_not_green:{entry['id']}:{dependency}:{status}"
    return None
