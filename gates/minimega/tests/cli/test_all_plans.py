#!/usr/bin/env python3
"""Evaluate every registered experiment plan for both target architectures."""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(REPO))

from gates.minimega.runner.contracts import validate_plan  # noqa: E402
from gates.minimega.runner.plan import evaluate_plan  # noqa: E402
from gates.minimega.runner.registry import load_registry  # noqa: E402


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--arch", choices=["aarch64", "x86_64"], action="append")
    parser.add_argument("--experiment", action="append")
    args = parser.parse_args()
    archs = args.arch or ["aarch64", "x86_64"]
    registry = load_registry(repo=REPO)
    entries = registry["experiments"]
    if args.experiment:
        entries = [e for e in entries if e["id"] in set(args.experiment)]
        if not entries:
            raise SystemExit("no matching experiments")
    checked = 0
    failures: list[str] = []
    for arch in archs:
        for entry in entries:
            try:
                plan = evaluate_plan(entry["id"], arch, repo=REPO)
                errors = validate_plan(plan)
                if errors:
                    raise ValueError("; ".join(errors))
                checked += 1
                print(f"PASS plan {entry['id']} {arch} nodes={len(plan['nodes'])}")
            except Exception as exc:  # noqa: BLE001
                failures.append(f"{entry['id']} {arch}: {type(exc).__name__}: {exc}")
                print(f"FAIL plan {entry['id']} {arch}: {type(exc).__name__}: {exc}", file=sys.stderr)
    if failures:
        print(f"FAIL: {len(failures)} plan failures, {checked} passed", file=sys.stderr)
        return 1
    print(f"PASS: all {checked} plans evaluated and validated")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
