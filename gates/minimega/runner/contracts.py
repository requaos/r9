"""Versioned contract loading and a small stdlib JSON Schema validator.

The harness deliberately has no host Python package dependencies: the Nix apps
run with the pinned Python 3 and the schemas in gates/minimega/schema remain the
single source of truth.
"""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

RESULT_VERSION = "minimega.result.v1"
PLAN_VERSION = "minimega.rendered-plan.v1"
CLI_VERSION = "minimega.runner-cli.v1"

SCHEMA_DIR = Path(__file__).resolve().parent.parent / "schema"

_TYPE_CHECKS = {
    "object": lambda v: isinstance(v, dict),
    "array": lambda v: isinstance(v, list),
    "string": lambda v: isinstance(v, str),
    "integer": lambda v: isinstance(v, int) and not isinstance(v, bool),
    "number": lambda v: isinstance(v, (int, float)) and not isinstance(v, bool),
    "boolean": lambda v: isinstance(v, bool),
    "null": lambda v: v is None,
}


class SchemaError(ValueError):
    """Raised when a value does not satisfy a contract."""


def load_schema(name: str) -> dict[str, Any]:
    path = SCHEMA_DIR / name
    with path.open("r", encoding="utf-8") as handle:
        return json.load(handle)


def _resolve_ref(root: dict[str, Any], ref: str) -> dict[str, Any]:
    if ref == "#":
        return root
    if not ref.startswith("#/"):
        raise SchemaError(f"unsupported $ref {ref!r}")
    node: Any = root
    for part in ref[2:].split("/"):
        node = node[part]
    return node


def _type_matches(value: Any, expected: Any) -> bool:
    if isinstance(expected, list):
        return any(_type_matches(value, entry) for entry in expected)
    check = _TYPE_CHECKS.get(expected)
    if check is None:
        raise SchemaError(f"unsupported schema type {expected!r}")
    return check(value)


def validate(value: Any, schema: dict[str, Any], root: dict[str, Any] | None = None, path: str = "$") -> list[str]:
    """Return a list of validation errors (empty means valid)."""
    if root is None:
        root = schema
    errors: list[str] = []
    if "$ref" in schema:
        return validate(value, _resolve_ref(root, schema["$ref"]), root, path)
    if "type" in schema and not _type_matches(value, schema["type"]):
        return [f"{path}: expected type {schema['type']!r}, got {type(value).__name__}"]
    if "const" in schema and value != schema["const"]:
        errors.append(f"{path}: expected const {schema['const']!r}, got {value!r}")
    if "enum" in schema and value not in schema["enum"]:
        errors.append(f"{path}: {value!r} not in {schema['enum']!r}")

    if isinstance(value, str):
        if "minLength" in schema and len(value) < schema["minLength"]:
            errors.append(f"{path}: shorter than {schema['minLength']}")
        if "maxLength" in schema and len(value) > schema["maxLength"]:
            errors.append(f"{path}: longer than {schema['maxLength']}")
        if "pattern" in schema and not re.search(schema["pattern"], value):
            errors.append(f"{path}: does not match pattern {schema['pattern']!r}")
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        if "minimum" in schema and value < schema["minimum"]:
            errors.append(f"{path}: below minimum {schema['minimum']}")
        if "maximum" in schema and value > schema["maximum"]:
            errors.append(f"{path}: above maximum {schema['maximum']}")
    if isinstance(value, list):
        if "minItems" in schema and len(value) < schema["minItems"]:
            errors.append(f"{path}: fewer than {schema['minItems']} items")
        if "maxItems" in schema and len(value) > schema["maxItems"]:
            errors.append(f"{path}: more than {schema['maxItems']} items")
        if schema.get("uniqueItems"):
            encoded = [json.dumps(item, sort_keys=True) for item in value]
            if len(encoded) != len(set(encoded)):
                errors.append(f"{path}: items are not unique")
        if "items" in schema:
            for index, item in enumerate(value):
                errors.extend(validate(item, schema["items"], root, f"{path}[{index}]"))
    if isinstance(value, dict):
        for key in schema.get("required", []):
            if key not in value:
                errors.append(f"{path}: missing required property {key!r}")
        properties = schema.get("properties", {})
        if schema.get("additionalProperties") is False:
            extras = sorted(set(value) - set(properties))
            if extras:
                errors.append(f"{path}: unexpected properties {extras}")
        for key, item in value.items():
            if key in properties:
                errors.extend(validate(item, properties[key], root, f"{path}.{key}"))

    if "allOf" in schema:
        for entry in schema["allOf"]:
            errors.extend(validate(value, entry, root, path))
    if "anyOf" in schema:
        if not any(not validate(value, entry, root, path) for entry in schema["anyOf"]):
            errors.append(f"{path}: does not match any anyOf arm")
    if "oneOf" in schema:
        matches = sum(1 for entry in schema["oneOf"] if not validate(value, entry, root, path))
        if matches != 1:
            errors.append(f"{path}: expected exactly one oneOf match, got {matches}")
    if "if" in schema:
        condition = not validate(value, schema["if"], root, path)
        if condition and "then" in schema:
            errors.extend(validate(value, schema["then"], root, path))
        if not condition and "else" in schema:
            errors.extend(validate(value, schema["else"], root, path))
    if "not" in schema and not validate(value, schema["not"], root, path):
        errors.append(f"{path}: matched a forbidden schema")
    return errors


def validate_result(value: dict[str, Any]) -> list[str]:
    schema = load_schema("result.schema.json")
    errors = validate(value, schema)
    if errors:
        return errors
    if value.get("status") == "green":
        functional = value["functional"]
        if not functional["assertions"]:
            errors.append("$.functional.assertions: a GREEN result requires assertions")
        for assertion in functional["assertions"]:
            if assertion["status"] != "pass":
                errors.append(f"$.functional.assertions[{assertion['id']}]: non-pass assertion on GREEN")
        for leg in value["requiredLegs"]:
            if leg["status"] != "pass":
                errors.append(f"$.requiredLegs[{leg['name']}]: non-pass leg on GREEN")
        if functional["evidenceClass"] not in ("C", "M"):
            errors.append("$.functional.evidenceClass: GREEN needs C or M evidence")
        if value.get("blocker") is not None:
            errors.append("$.blocker: GREEN result may not carry a blocker")
    if value.get("status") == "blocked" and not (value.get("blocker") or {}).get("name"):
        errors.append("$.blocker.name: BLOCKED result must name the blocker")
    return errors


def validate_plan(value: dict[str, Any]) -> list[str]:
    schema = load_schema("rendered-plan.schema.json")
    errors = validate(value, schema)
    if errors:
        return errors
    nodes = value["nodes"]
    names = [node["name"] for node in nodes]
    if len(names) != len(set(names)):
        errors.append("$.nodes: duplicate node names")
    templates: dict[str, list[str]] = {}
    for node in nodes:
        if node["arch"] != value["arch"]:
            errors.append(f"$.nodes[{node['name']}].arch: does not match plan arch")
        for disk in node["disks"]:
            templates.setdefault(disk["pathTemplate"], []).append(node["name"])
            template = disk["pathTemplate"]
            identifies_node = "{node}" in template or re.search(
                rf"(^|/){re.escape(node['name'])}(?:[-._/]|$)", template
            )
            if "{runId}" not in template or not identifies_node:
                errors.append(f"$.nodes[{node['name']}].disks: pathTemplate lacks per-run/per-node identity")
        if node["backchannel"] != {
            "kind": "native-ron-gob",
            "virtioPortName": "cc",
            "required": True,
        }:
            errors.append(f"$.nodes[{node['name']}].backchannel: not native RON/gob cc")
    for template, owners in templates.items():
        if len(owners) > 1:
            errors.append(f"$.nodes: disk pathTemplate {template!r} shared by {owners}")
    if "{runId}" not in value["namespaceTemplate"]:
        errors.append("$.namespaceTemplate: must contain {runId}")
    if value["namespaceTemplate"] in ("minimega", "default"):
        errors.append("$.namespaceTemplate: cannot use the global/default namespace")
    if value["teardown"]["globalClearAllowed"] is not False:
        errors.append("$.teardown.globalClearAllowed: must be false")
    if not value["teardown"]["namespaceScopedOnly"]:
        errors.append("$.teardown.namespaceScopedOnly: must be true")
    forbidden = re.compile(r"(^|[\s;])(clear\s+(all|namespace\s+all)|clear\s+namespace\s+all)([\s;]|$)", re.IGNORECASE)
    for field in ("commands", "mmPayloads"):
        for line in value.get(field, []):
            if forbidden.search(line) or re.search(r"(^|[\s;])clear\s+all([\s;]|$)", line, re.IGNORECASE):
                errors.append(f"$.{field}: global clear forbidden: {line!r}")
    for line in value["teardown"]["cleanupCommands"]:
        if forbidden.search(line) or re.search(r"(^|[\s;])clear\s+all([\s;]|$)", line, re.IGNORECASE):
            errors.append(f"$.teardown.cleanupCommands: global clear forbidden: {line!r}")
    return errors


def validate_invocation(value: dict[str, Any]) -> list[str]:
    schema = load_schema("runner-cli.schema.json")
    errors = validate(value, schema)
    if value.get("command") == "run" and not value.get("experimentId"):
        errors.append("$.experimentId: run requires an experiment")
    if value.get("command") == "suite" and not value.get("suiteId"):
        errors.append("$.suiteId: suite requires a suite")
    if value.get("command") == "plan" and not (value.get("experimentId") or value.get("suiteId")):
        errors.append("$.selector: plan requires an experiment or suite")
    if value.get("twoX") is True and value.get("attempts") != 2:
        errors.append("$.attempts: -2x requires attempts=2")
    if value.get("twoX") is False and value.get("attempts") != 1:
        errors.append("$.attempts: normal app requires attempts=1")
    if not value.get("selector"):
        errors.append("$.selector: empty selection")
    return errors
