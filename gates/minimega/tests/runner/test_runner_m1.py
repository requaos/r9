#!/usr/bin/env python3
"""Offline M1 runner/venue host test entry point (stdlib only, no Nix/Lima/VM).

Run explicitly: ``python3 gates/minimega/tests/runner/test_runner_m1.py`` or via
unittest for either directory:
``python3 -m unittest discover -s gates/minimega/tests/runner -p 'test_*.py'``
and ``python3 -m unittest discover -s gates/minimega/tests/venue -p 'test_*.py'``.
"""

from __future__ import annotations

import sys
from pathlib import Path

TEST_DIR = Path(__file__).resolve().parent
VENUE_DIR = TEST_DIR.parent / "venue"
REPO_ROOT = TEST_DIR.parents[3]
for entry in (str(REPO_ROOT), str(TEST_DIR), str(VENUE_DIR)):
    if entry not in sys.path:
        sys.path.insert(0, entry)

import test_doctor  # noqa: E402
import test_evidence  # noqa: E402
import test_lifecycle  # noqa: E402
import test_rendered_plan_contract  # noqa: E402


def main() -> int:
    failed = 0
    for module in (test_evidence, test_doctor, test_lifecycle, test_rendered_plan_contract):
        rc = module.main()
        if rc != 0:
            failed += 1
    if failed:
        print(f"FAIL: {failed} test module(s) failed")
        return 1
    print("PASS: minimega M1 runner/venue host tests (evidence, doctor, lifecycle, rendered-plan contract)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
