"""Load the M1.1 rendered-plan schema and its stdlib validator."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path

TESTS_DIR = Path(__file__).resolve().parent
MM_DIR = TESTS_DIR.parent
MINIMEGA_DIR = MM_DIR.parent
REPO_ROOT = MINIMEGA_DIR.parents[1]

SCHEMA_PATH = MINIMEGA_DIR / "schema" / "rendered-plan.schema.json"
REGISTRY_TEST_PATH = MINIMEGA_DIR / "tests" / "registry" / "test_registry.py"


def _load_registry_validator():
    spec = importlib.util.spec_from_file_location(
        "minimega_registry_test_support", REGISTRY_TEST_PATH
    )
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


_VALIDATOR = _load_registry_validator()
SCHEMA = json.loads(SCHEMA_PATH.read_text())


def validate_rendered_plan(plan: dict) -> list[str]:
    errs = _VALIDATOR.validate_schema(SCHEMA, plan, SCHEMA)
    errs = list(errs) + list(_VALIDATOR.plan_semantic_errors(plan))
    return errs
