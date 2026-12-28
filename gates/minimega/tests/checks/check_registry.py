#!/usr/bin/env python3
"""Sandbox-safe registry/suite/app generation check used by Nix flake checks."""

from __future__ import annotations

import json
import os
import sys
from pathlib import Path


def load_env(name: str):
    path = os.environ.get(name)
    if not path:
        raise SystemExit(f"missing env {name}")
    with open(path, "r", encoding="utf-8") as handle:
        return json.load(handle)


def main() -> int:
    registry = load_env("MINIMEGA_REGISTRY_JSON")
    suites = load_env("MINIMEGA_SUITES_JSON")
    retired = load_env("MINIMEGA_RETIRED_JSON")
    apps = load_env("MINIMEGA_APPS_JSON")
    errors: list[str] = []
    entries = registry["experiments"]
    ids = [e["id"] for e in entries]
    if len(entries) != 68:
        errors.append(f"expected 68 registry entries, got {len(entries)}")
    if len(ids) != len(set(ids)):
        errors.append("duplicate experiment IDs")
    if "control.native-cc" not in ids:
        errors.append("missing control.native-cc")
    if len([i for i in ids if i != "control.native-cc"]) != 67:
        errors.append("source scenario count is not 67")
    nodes = set(registry["canonicalNodes"])
    if len(nodes) != 13:
        errors.append(f"canonical node count is {len(nodes)}")
    app_names = [e["appName"] for e in entries]
    if len(app_names) != len(set(app_names)):
        errors.append("duplicate experiment appName")
    for entry in entries:
        exp_id = entry["id"]
        if entry["appName"] != exp_id.replace(".", "-"):
            errors.append(f"{exp_id}: appName mismatch")
        if not entry.get("assertions"):
            errors.append(f"{exp_id}: empty assertions")
        if not entry.get("architectures"):
            errors.append(f"{exp_id}: empty architectures")
        if not entry.get("capabilities"):
            errors.append(f"{exp_id}: empty capabilities")
        if not entry.get("requiredNodes") or not set(entry["requiredNodes"]) <= nodes:
            errors.append(f"{exp_id}: invalid requiredNodes")
        if not entry.get("timeoutSec", 0) > 0:
            errors.append(f"{exp_id}: invalid timeoutSec")
        cleanup = entry.get("cleanup", {})
        if cleanup.get("globalClearAllowed") is not False:
            errors.append(f"{exp_id}: globalClearAllowed must be false")
        if entry.get("repeatPolicy", {}).get("requiredAttempts") != 2:
            errors.append(f"{exp_id}: repeatPolicy requiredAttempts must be 2")
        impl = entry.get("implementation", {})
        if impl.get("status") not in ("defined", "runnable", "green", "blocked"):
            errors.append(f"{exp_id}: invalid implementation status")
        if impl.get("status") == "blocked" and not impl.get("blocker"):
            errors.append(f"{exp_id}: blocked requires blocker")
        if not entry.get("definition", "").endswith("/experiment.nix"):
            errors.append(f"{exp_id}: definition path")
        for source in entry.get("sources", []):
            if not (source.get("path") or source.get("external")):
                errors.append(f"{exp_id}: empty source ref")

    suite_map = suites["suites"]
    expected_counts = {
        "control": 1,
        "permissions.sharing": 5,
        "permissions.leases": 4,
        "permissions.federation": 5,
        "permissions.isolation": 2,
        "permissions.messaging": 7,
        "permissions.authority": 3,
        "permissions": 26,
        "discovery": 9,
        "migration.proc": 5,
        "migration.gpu": 2,
        "migration.vm": 1,
        "migration": 8,
        "cpusrv": 3,
        "domctl-rbac": 7,
        "roadssrv": 3,
        "gpui": 5,
        "fleet": 1,
        "vm": 1,
        "inference": 1,
        "telemetry": 3,
        "all": 67,
    }
    for name, count in expected_counts.items():
        if name not in suite_map:
            errors.append(f"missing suite {name}")
            continue
        members = suite_map[name]["members"]
        if len(members) != count:
            errors.append(f"suite {name}: expected {count} members, got {len(members)}")
        if not members or len(members) != len(set(members)):
            errors.append(f"suite {name}: empty or duplicate members")
        unknown = [m for m in members if m not in ids]
        if unknown:
            errors.append(f"suite {name}: unknown members {unknown}")
    if "control.native-cc" in suite_map["all"]["members"]:
        errors.append("all must exclude the control infrastructure gate")
    if not isinstance(retired, list) or not retired:
        errors.append("retired list empty")
    retired_ids = {row.get("id") or row.get("label") for row in retired}
    if retired_ids & set(ids):
        errors.append("retired definition collides with accepted ID")

    expected_apps = {"mm", "mm-list", "mm-doctor", "mm-plan"}
    for entry in entries:
        expected_apps |= {
            f"mm-{entry['appName']}",
            f"mm-{entry['appName']}-2x",
            f"mm-{entry['appName']}-plan",
        }
    for name, suite in suite_map.items():
        expected_apps |= {
            f"mm-{suite['appName']}",
            f"mm-{suite['appName']}-2x",
            f"mm-{suite['appName']}-plan",
        }
    actual_apps = set(apps)
    missing = sorted(expected_apps - actual_apps)
    if missing:
        errors.append(f"missing Nix apps: {missing[:10]}")
    if errors:
        for err in errors:
            print(f"FAIL: {err}", file=sys.stderr)
        return 1
    print(f"PASS: minimega registry/suites/apps check ({len(entries)} experiments, {len(suite_map)} suites, {len(actual_apps)} apps)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
