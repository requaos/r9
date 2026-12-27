#!/usr/bin/env python3
"""Integration pins for the frozen CLI normalization and selection rules."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(REPO))

from gates.minimega.runner.cli import normalized_invocation  # noqa: E402
from gates.minimega.runner.contracts import validate_invocation  # noqa: E402
from gates.minimega.runner.registry import (  # noqa: E402
    SelectionError,
    load_registry,
    load_suites,
    validate_selection,
)


def check(condition: bool, message: str) -> None:
    if not condition:
        raise AssertionError(message)


def main() -> int:
    registry = load_registry(repo=REPO)
    suites = load_suites(repo=REPO)
    check(len(registry["experiments"]) == 68, "68 registered experiments")
    check(len(suites["suites"]["all"]["members"]) == 67, "all has the 67 functional experiments")
    check(suites["suites"]["control"]["members"] == ["control.native-cc"], "control suite")

    cases = [
        dict(command="run", selector="perm.pair-share", experiment_id="perm.pair-share", arch="aarch64", attempts=1),
        dict(command="run", selector="perm.pair-share", experiment_id="perm.pair-share", arch="aarch64", attempts=2),
        dict(command="suite", selector="migration", suite_id="migration", arch="x86_64", attempts=1),
        dict(command="suite", selector="migration", suite_id="migration", arch="x86_64", attempts=2),
        dict(command="plan", selector="perm.pair-share", experiment_id="perm.pair-share", arch="aarch64", attempts=1, dry_run=True, plan=True),
        dict(command="doctor", selector="all", arch="aarch64", attempts=1, dry_run=True, plan=False),
        dict(command="list", selector="all", arch="aarch64", attempts=1, dry_run=True, plan=False, output="tsv"),
    ]
    for case in cases:
        inv = normalized_invocation(**case)
        errors = validate_invocation(inv)
        check(not errors, f"normalization invalid for {case}: {errors}")
        check(inv["schemaVersion"] == "minimega.runner-cli.v1", "schema version")
    two = normalized_invocation(
        command="run", selector="perm.pair-share", experiment_id="perm.pair-share", arch="aarch64", attempts=2, two_x=True
    )
    check(two["twoX"] is True and two["attempts"] == 2, "-2x normalization")
    try:
        normalized_invocation(
            command="run", selector="perm.pair-share", experiment_id="perm.pair-share", arch="aarch64", attempts=1, two_x=True
        )
    except SelectionError as exc:
        check(exc.name == "invalid_invocation", "2x with attempts=1 rejected")
    else:
        raise AssertionError("2x with attempts=1 must fail")

    for bad in (
        dict(experiment_id="nope.nope", arch="aarch64"),
        dict(experiment_id="perm.pair-share", arch="riscv64"),
        dict(suite_id="nope", arch="aarch64"),
    ):
        try:
            validate_selection(registry, suites, **bad)
        except SelectionError:
            pass
        else:
            raise AssertionError(f"selection must fail closed: {bad}")

    for suite in suites["suiteOrder"]:
        members = validate_selection(registry, suites, suite_id=suite, arch="aarch64")
        check(bool(members), f"suite {suite} nonempty")
        for entry in members:
            check(bool(entry["assertions"]), f"{entry['id']} has assertions")

    # CLI list is deterministic and nonempty without any venue or build.
    proc = subprocess.run(
        [sys.executable, str(REPO / "gates/minimega/runner/cli.py"), "list", "--output", "json"],
        cwd=str(REPO),
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    check(proc.returncode == 0, f"mm-list rc={proc.returncode}: {proc.stderr}")
    data = json.loads(proc.stdout)
    check(len(data["experiments"]) == 68, "mm-list JSON has all experiments")

    # Missing native architecture fails by name.
    proc = subprocess.run(
        [
            sys.executable,
            str(REPO / "gates/minimega/runner/cli.py"),
            "doctor",
            "--arch",
            "x86_64",
            "--output",
            "json",
        ],
        cwd=str(REPO),
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    check(proc.returncode != 0, "x86_64 doctor must not pass on an aarch64-darwin host")
    doc = json.loads(proc.stdout)
    check(doc["status"] == "blocked", "x86_64 doctor blocked")
    check(any("venue_missing:x86_64" in item or "capability_missing" in item for item in doc["missing"]), "named blocker")
    print("PASS: minimega CLI normalization/selection contracts")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
