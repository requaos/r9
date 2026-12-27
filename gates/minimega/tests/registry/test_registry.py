#!/usr/bin/env python3
"""Offline host tests for the M1.1 minimega registry, suites, retired list, and schemas.

Uses only the Python 3 standard library plus `nix eval --json --file` for the Nix
data files. Implements a small, honest JSON Schema draft 2020-12 subset validator
for the keywords used by the versioned contracts in gates/minimega/schema/.
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
import traceback
from pathlib import Path

TEST_DIR = Path(__file__).resolve().parent
MINIMEGA_DIR = TEST_DIR.parents[1]
REPO_ROOT = TEST_DIR.parents[3]

CANONICAL_NODES = [
    "da01",
    "fossil01",
    "venti01",
    "venti02",
    "venti03",
    "cpu01",
    "cpu02",
    "cpu03",
    "cpu04",
    "cpu05",
    "cpu06",
    "term01",
    "term02",
]
COMPATIBILITY_12 = [n for n in CANONICAL_NODES if n != "term02"]
NATIVE_CC_COMMIT = "3284a63ba8f1486c46a88be06f8abb3fc7d15d53"

EXPECTED_LEAF_SUITES = {
    "control": [
        "control.native-cc",
    ],
    "permissions.sharing": [
        "perm.pair-share",
        "perm.team-explicit-deny",
        "perm.rbac-reload",
        "perm.group-leadership-rbac",
        "perm.dynamic-group-pair-lm",
    ],
    "permissions.leases": [
        "perm.lease-cohort-revoke",
        "perm.lease-pooled-fence",
        "perm.lease-capability-validation",
        "perm.wire-anti-splicing-replay",
    ],
    "permissions.federation": [
        "perm.federation-registered",
        "perm.federation-unregistered",
        "perm.federation-revocation",
        "perm.domain-reject",
        "perm.domain-dual-mount",
    ],
    "permissions.isolation": [
        "perm.mmu-rfnolegacy",
        "perm.bulkpage-pager",
    ],
    "permissions.messaging": [
        "perm.mail-fossil-acl",
        "perm.mail-upas-acl",
        "perm.mail-live-reload",
        "perm.chat-private-room",
        "perm.chat-public-live-demotion",
        "perm.chat-direct-privacy",
        "perm.chat-dual-visibility",
    ],
    "permissions.authority": [
        "perm.authority-sub-issue",
        "perm.authority-non-escalation",
        "perm.authority-emergency-revoke",
    ],
    "discovery": [
        "disc.wire",
        "disc.relay-flood",
        "disc.noise-ingress",
        "disc.group-acl",
        "disc.staged-degrade",
        "disc.alt-recovery",
        "disc.roaring-crl",
        "disc.dead-reap",
        "disc.roaming-rebind",
    ],
    "migration.proc": [
        "mig.c1-live-swap",
        "mig.c2-negative-security",
        "mig.c3-crl-rollback",
        "mig.c4-rekey-precopy",
        "mig.c8-proactive-drain",
    ],
    "migration.gpu": [
        "mig.c5-infer-stage",
        "mig.c6-rio-roundtrip",
    ],
    "migration.vm": [
        "mig.c7-r9sl-wayland",
    ],
    "cpusrv": [
        "cpu.gen1-cutover-devdraw",
        "cpu.group-admission",
        "cpu.ancestral-revocation",
    ],
    "domctl-rbac": [
        "rbac.cst-mutation",
        "rbac.atomic-publish",
        "rbac.dag-cycle",
        "rbac.stacked-inheritance",
        "rbac.precedence-provider-ceiling",
        "rbac.live-member-drop",
        "rbac.stateless-epoch",
    ],
    "roadssrv": [
        "roads.frost-user-service",
        "roads.flat-leaf-cheater",
        "roads.pop-pairwise-lifecycle",
    ],
    "gpui": [
        "gpui.r9sl-venus-blit",
        "gpui.vdbar-remote-rio",
        "gpui.vdbar-revocation",
        "gpui.chat-privacy",
        "gpui.unified-desktop",
    ],
    "fleet": [
        "fleet.declarative-join-rollback",
    ],
    "vm": [
        "vm.cluster-windows",
    ],
    "inference": [
        "infer.two-node-pipeline",
    ],
    "telemetry": [
        "telemetry.anti-congestion-quiescence",
        "telemetry.live-requota",
        "telemetry.sustained-load",
    ],
}

EXPECTED_LEAF_COUNTS = {
    "control": 1,
    "permissions.sharing": 5,
    "permissions.leases": 4,
    "permissions.federation": 5,
    "permissions.isolation": 2,
    "permissions.messaging": 7,
    "permissions.authority": 3,
    "discovery": 9,
    "migration.proc": 5,
    "migration.gpu": 2,
    "migration.vm": 1,
    "cpusrv": 3,
    "domctl-rbac": 7,
    "roadssrv": 3,
    "gpui": 5,
    "fleet": 1,
    "vm": 1,
    "inference": 1,
    "telemetry": 3,
}

EXPECTED_ACCEPTED_IDS = [
    exp_id
    for suite_name, members in EXPECTED_LEAF_SUITES.items()
    if suite_name != "control"
    for exp_id in members
]
EXPECTED_ALL_IDS = ["control.native-cc"] + EXPECTED_ACCEPTED_IDS
EXPECTED_PERMISSIONS_MEMBERS = [
    exp_id
    for suite_name, members in EXPECTED_LEAF_SUITES.items()
    if suite_name.startswith("permissions.")
    for exp_id in members
]
EXPECTED_MIGRATION_MEMBERS = [
    exp_id
    for suite_name, members in EXPECTED_LEAF_SUITES.items()
    if suite_name.startswith("migration.")
    for exp_id in members
]
EXPECTED_SUITE_MEMBERS = dict(EXPECTED_LEAF_SUITES)
EXPECTED_SUITE_MEMBERS["permissions"] = EXPECTED_PERMISSIONS_MEMBERS
EXPECTED_SUITE_MEMBERS["migration"] = EXPECTED_MIGRATION_MEMBERS
EXPECTED_SUITE_MEMBERS["all"] = EXPECTED_ACCEPTED_IDS
EXPECTED_UMBRELLA_SUITES = { "permissions", "migration", "all" }

EXPECTED_SUITE_ORDER = [
    "control",
    "permissions.sharing",
    "permissions.leases",
    "permissions.federation",
    "permissions.isolation",
    "permissions.messaging",
    "permissions.authority",
    "permissions",
    "discovery",
    "migration.proc",
    "migration.gpu",
    "migration.vm",
    "migration",
    "cpusrv",
    "domctl-rbac",
    "roadssrv",
    "gpui",
    "fleet",
    "vm",
    "inference",
    "telemetry",
    "all",
]

RESERVED_ROUTER_NAMES = {
    "mm",
    "mm-list",
    "mm-doctor",
    "mm-plan",
    "mm-doctor-arch",
}

REQUIRED_VOCABULARY = {
    "native-minimega",
    "native-cc",
    "kvm",
    "packet-capture",
    "venus",
    "nested-r9sl",
    "fleet-venue",
    "display-input",
    "inference-venue",
    "gpu-venue",
}

BASE_CAPABILITIES = { "native-minimega", "native-cc", "kvm" }
IMAGE_REQUIRED_CAPABILITIES = {
    "dev_vport",
    "r9-cc",
    "writable-/tmp",
    "ccAgent:always",
}

REQUIRED_CAPABILITIES_BY_ID = {
    "mig.c1-live-swap": { "packet-capture" },
    "mig.c5-infer-stage": { "venus", "gpu-venue" },
    "mig.c6-rio-roundtrip": { "venus", "gpu-venue" },
    "mig.c7-r9sl-wayland": { "nested-r9sl" },
    "vm.cluster-windows": { "nested-r9sl" },
    "fleet.declarative-join-rollback": { "fleet-venue" },
    "infer.two-node-pipeline": { "inference-venue" },
}
for _id in EXPECTED_ALL_IDS:
    if _id.startswith("gpui."):
        REQUIRED_CAPABILITIES_BY_ID.setdefault(_id, set()).update({ "venus", "display-input" })
    if _id.startswith("telemetry."):
        REQUIRED_CAPABILITIES_BY_ID.setdefault(_id, set()).add("fleet-venue")

GLOBAL_CLEAR_RE = re.compile(
    r"(^|[\s;])([Cc][Ll][Ee][Aa][Rr]\s+([Aa][Ll][Ll]|[Vv][Mm]\s+[Cc][Oo][Nn][Ff][Ii][Gg]))([\s;]|$)"
)


# ---------------------------------------------------------------------------
# Minimal JSON Schema draft 2020-12 subset validator
# ---------------------------------------------------------------------------


def json_equal(a, b):
    if isinstance(a, bool) or isinstance(b, bool):
        return type(a) is type(b) and a == b
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        return a == b
    if type(a) is not type(b):
        return False
    if isinstance(a, list):
        return len(a) == len(b) and all(json_equal(x, y) for x, y in zip(a, b))
    if isinstance(a, dict):
        return set(a.keys()) == set(b.keys()) and all(json_equal(a[k], b[k]) for k in a)
    return a == b


def type_matches(instance, expected):
    if expected == "object":
        return isinstance(instance, dict)
    if expected == "array":
        return isinstance(instance, list)
    if expected == "string":
        return isinstance(instance, str)
    if expected == "boolean":
        return isinstance(instance, bool)
    if expected == "null":
        return instance is None
    if expected == "integer":
        return isinstance(instance, int) and not isinstance(instance, bool)
    if expected == "number":
        return isinstance(instance, (int, float)) and not isinstance(instance, bool)
    raise ValueError(f"unsupported JSON Schema type {expected!r}")


def resolve_local_ref(root, ref):
    if not ref.startswith("#/"):
        raise ValueError(f"unsupported non-local $ref {ref!r}")
    node = root
    for raw_part in ref[2:].split("/"):
        part = raw_part.replace("~1", "/").replace("~0", "~")
        node = node[part]
    return node


def validate_schema(schema, instance, root=None, path="$"):
    """Validate instance against the supported JSON Schema subset; return errors."""
    if root is None:
        root = schema
    errors = []
    if schema is True or schema == {}:
        return errors
    if schema is False:
        return [f"{path}: schema is false"]
    if not isinstance(schema, dict):
        return [f"{path}: invalid schema node {schema!r}"]

    if "$ref" in schema:
        try:
            target = resolve_local_ref(root, schema["$ref"])
            errors.extend(validate_schema(target, instance, root, path))
        except Exception as exc:  # pragma: no cover - defensive
            errors.append(f"{path}: cannot resolve $ref {schema['$ref']!r}: {exc}")

    type_ok = True
    if "type" in schema:
        expected = schema["type"]
        expected_list = expected if isinstance(expected, list) else [expected]
        if not any(type_matches(instance, t) for t in expected_list):
            errors.append(
                f"{path}: expected type {'/'.join(expected_list)}, got {type(instance).__name__}"
            )
            type_ok = False

    if "const" in schema and not json_equal(instance, schema["const"]):
        errors.append(f"{path}: expected const {schema['const']!r}, got {instance!r}")

    if "enum" in schema and not any(json_equal(instance, v) for v in schema["enum"]):
        errors.append(f"{path}: value {instance!r} is not in enum {schema['enum']!r}")

    if not type_ok:
        return errors

    if isinstance(instance, str):
        if "minLength" in schema and len(instance) < schema["minLength"]:
            errors.append(f"{path}: string length {len(instance)} < minLength {schema['minLength']}")
        if "maxLength" in schema and len(instance) > schema["maxLength"]:
            errors.append(f"{path}: string length {len(instance)} > maxLength {schema['maxLength']}")
        if "pattern" in schema and re.search(schema["pattern"], instance) is None:
            errors.append(f"{path}: string {instance!r} does not match pattern {schema['pattern']!r}")

    if isinstance(instance, (int, float)) and not isinstance(instance, bool):
        if "minimum" in schema and instance < schema["minimum"]:
            errors.append(f"{path}: {instance} < minimum {schema['minimum']}")
        if "maximum" in schema and instance > schema["maximum"]:
            errors.append(f"{path}: {instance} > maximum {schema['maximum']}")

    if isinstance(instance, list):
        if "minItems" in schema and len(instance) < schema["minItems"]:
            errors.append(f"{path}: array length {len(instance)} < minItems {schema['minItems']}")
        if "maxItems" in schema and len(instance) > schema["maxItems"]:
            errors.append(f"{path}: array length {len(instance)} > maxItems {schema['maxItems']}")
        if schema.get("uniqueItems") is True:
            seen = {}
            for idx, item in enumerate(instance):
                key = json.dumps(item, sort_keys=True, separators=(",", ":"), ensure_ascii=True)
                if key in seen:
                    errors.append(f"{path}: duplicate array items at indexes {seen[key]} and {idx}")
                else:
                    seen[key] = idx
        if "items" in schema and isinstance(schema["items"], dict):
            for idx, item in enumerate(instance):
                errors.extend(validate_schema(schema["items"], item, root, f"{path}[{idx}]"))

    if isinstance(instance, dict):
        props = schema.get("properties", {})
        if "required" in schema:
            for req in schema["required"]:
                if req not in instance:
                    errors.append(f"{path}: missing required property {req!r}")
        for key, value in instance.items():
            if key in props:
                errors.extend(validate_schema(props[key], value, root, f"{path}.{key}"))
            elif "additionalProperties" in schema:
                extra = schema["additionalProperties"]
                if extra is False:
                    errors.append(f"{path}: additional property {key!r} is not allowed")
                elif isinstance(extra, dict):
                    errors.extend(validate_schema(extra, value, root, f"{path}.{key}"))

    if "allOf" in schema:
        for idx, sub in enumerate(schema["allOf"]):
            errors.extend(validate_schema(sub, instance, root, path))

    if "anyOf" in schema:
        branch_results = [validate_schema(sub, instance, root, path) for sub in schema["anyOf"]]
        if all(branch_results):
            errors.append(f"{path}: does not match anyOf branch")

    if "oneOf" in schema:
        branch_results = [validate_schema(sub, instance, root, path) for sub in schema["oneOf"]]
        matches = sum(1 for result in branch_results if not result)
        if matches != 1:
            errors.append(f"{path}: expected exactly one oneOf match, got {matches}")

    if "not" in schema:
        if not validate_schema(schema["not"], instance, root, path):
            errors.append(f"{path}: matched forbidden not schema")

    if "if" in schema:
        condition_ok = not validate_schema(schema["if"], instance, root, path)
        if condition_ok and "then" in schema:
            errors.extend(validate_schema(schema["then"], instance, root, path))
        elif not condition_ok and "else" in schema:
            errors.extend(validate_schema(schema["else"], instance, root, path))

    return errors


def clone_json(value):
    return json.loads(json.dumps(value))


# ---------------------------------------------------------------------------
# Test helpers
# ---------------------------------------------------------------------------


def eval_nix_json(rel_path):
    full_path = REPO_ROOT / rel_path
    proc = subprocess.run(
        ["nix", "eval", "--json", "--file", str(full_path)],
        cwd=str(REPO_ROOT),
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"nix eval failed for {rel_path} (exit {proc.returncode}):\n{proc.stderr.strip()}"
        )
    return json.loads(proc.stdout)


def load_json(rel_path):
    return json.loads((REPO_ROOT / rel_path).read_text())


def parse_lines_spec(lines):
    match = re.fullmatch(r"(\d+)(?:-(\d+))?", lines)
    if not match:
        return None
    start = int(match.group(1))
    end = int(match.group(2)) if match.group(2) is not None else start
    return start, end


def line_count(path):
    return len(path.read_text().splitlines())


def check_local_path_and_lines(path_str, lines, context, failures):
    if not isinstance(path_str, str) or not path_str:
        failures.append(f"{context}: source path must be a nonempty string")
        return
    if path_str.startswith("/") or ".." in Path(path_str).parts:
        failures.append(f"{context}: source path must be a relative in-repo path: {path_str!r}")
        return
    full_path = (REPO_ROOT / path_str).resolve()
    try:
        full_path.relative_to(REPO_ROOT.resolve())
    except ValueError:
        failures.append(f"{context}: source path escapes repository root: {path_str!r}")
        return
    if not full_path.exists():
        failures.append(f"{context}: source path does not exist: {path_str!r}")
        return
    if lines is None:
        return
    if not isinstance(lines, str):
        failures.append(f"{context}: lines must be a string, got {lines!r}")
        return
    parsed = parse_lines_spec(lines)
    if parsed is None:
        failures.append(f"{context}: invalid lines specification {lines!r}")
        return
    start, end = parsed
    if not full_path.is_file():
        failures.append(f"{context}: line citation on non-file path {path_str!r}")
        return
    count = line_count(full_path)
    if start < 1 or end < start or end > count:
        failures.append(
            f"{context}: lines {lines!r} out of range for {path_str!r} ({count} lines)"
        )


def plan_semantic_errors(plan):
    errors = []
    ns = plan.get("namespaceTemplate")
    if not isinstance(ns, str) or "{runId}" not in ns:
        errors.append("namespaceTemplate must contain {runId}")
    if ns in ("default", "global"):
        errors.append("namespaceTemplate must not be default or global")

    nodes = plan.get("nodes")
    if not isinstance(nodes, list):
        return errors + ["nodes must be a list"]
    seen_names = set()
    seen_paths = {}
    for nidx, node in enumerate(nodes):
        if not isinstance(node, dict):
            errors.append(f"nodes[{nidx}] is not an object")
            continue
        name = node.get("name")
        if name in seen_names:
            errors.append(f"duplicate node name {name!r}")
        seen_names.add(name)
        disks = node.get("disks")
        if not isinstance(disks, list):
            errors.append(f"nodes[{nidx}].disks must be a list")
            continue
        for didx, disk in enumerate(disks):
            if not isinstance(disk, dict):
                errors.append(f"nodes[{nidx}].disks[{didx}] is not an object")
                continue
            template = disk.get("pathTemplate")
            if not isinstance(template, str):
                errors.append(f"nodes[{nidx}].disks[{didx}].pathTemplate is not a string")
                continue
            if "{runId}" not in template:
                errors.append(
                    f"nodes[{nidx}].disks[{didx}].pathTemplate must include {{runId}}: {template!r}"
                )
            if "{node}" not in template and (not isinstance(name, str) or name not in template):
                errors.append(
                    f"nodes[{nidx}].disks[{didx}].pathTemplate must include node name or {{node}}: {template!r}"
                )
            if template in seen_paths:
                errors.append(
                    f"duplicate disk pathTemplate {template!r} on nodes {seen_paths[template]!r} and {name!r}"
                )
            else:
                seen_paths[template] = name
    return errors


# ---------------------------------------------------------------------------
# Main test suite
# ---------------------------------------------------------------------------


def main():
    failures = []

    def check(condition, message):
        if not condition:
            failures.append(message)

    try:
        registry = eval_nix_json("gates/minimega/registry.nix")
        suites_data = eval_nix_json("gates/minimega/suites.nix")
        retired_data = eval_nix_json("gates/minimega/retired.nix")
    except Exception as exc:
        print(f"FAIL: could not evaluate Nix registry files: {exc}")
        return 1

    # ---- Load schema documents and fixtures --------------------------------
    schema_paths = {
        "result": "gates/minimega/schema/result.schema.json",
        "runnerCli": "gates/minimega/schema/runner-cli.schema.json",
        "renderedPlan": "gates/minimega/schema/rendered-plan.schema.json",
        "registry": "gates/minimega/schema/registry.schema.json",
    }
    schemas = {}
    for key, rel_path in schema_paths.items():
        try:
            schemas[key] = load_json(rel_path)
        except Exception as exc:
            failures.append(f"schema {rel_path} does not parse as JSON: {exc}")

    fixtures = {}
    fixture_names = [
        "valid-result.json",
        "valid-plan.json",
        "invalid-empty-assertions-result.json",
        "invalid-global-clear-plan.json",
    ]
    for name in fixture_names:
        rel_path = f"gates/minimega/tests/registry/{name}"
        try:
            fixtures[name] = load_json(rel_path)
        except Exception as exc:
            failures.append(f"fixture {rel_path} does not parse as JSON: {exc}")

    # ---- Registry top-level -------------------------------------------------
    check(registry.get("schemaVersion") == "minimega.registry.v1", "registry schemaVersion mismatch")
    check(registry.get("nativeCcCommit") == NATIVE_CC_COMMIT, "nativeCcCommit must be pinned commit")
    check(
        registry.get("canonicalNodes") == CANONICAL_NODES,
        f"canonicalNodes must equal canonical 13-node list in order, got {registry.get('canonicalNodes')!r}",
    )
    check(
        registry.get("compatibility12Profile") == COMPATIBILITY_12,
        "compatibility12Profile must be canonicalNodes without term02",
    )

    contracts = registry.get("contracts")
    check(isinstance(contracts, dict), "registry.contracts must be an object")
    if isinstance(contracts, dict):
        for key in ("result", "runnerCli", "renderedPlan", "registry"):
            rel = contracts.get(key)
            check(isinstance(rel, str) and rel.startswith("gates/minimega/schema/"),
                  f"contracts.{key} must point at gates/minimega/schema, got {rel!r}")
            if isinstance(rel, str):
                check((REPO_ROOT / rel).is_file(), f"contracts.{key} file missing: {rel}")
        check(contracts.get("result") == schema_paths["result"], "contracts.result path mismatch")
        check(contracts.get("runnerCli") == schema_paths["runnerCli"], "contracts.runnerCli path mismatch")
        check(contracts.get("renderedPlan") == schema_paths["renderedPlan"], "contracts.renderedPlan path mismatch")
        check(contracts.get("registry") == schema_paths["registry"], "contracts.registry path mismatch")

    vocabulary = registry.get("capabilityVocabulary")
    check(isinstance(vocabulary, dict) and len(vocabulary) > 0, "capabilityVocabulary must be nonempty object")
    if isinstance(vocabulary, dict):
        for cap, desc in vocabulary.items():
            check(isinstance(cap, str) and cap, "capabilityVocabulary keys must be nonempty strings")
            check(isinstance(desc, str) and desc, f"capabilityVocabulary[{cap!r}] must have nonempty description")
        check(REQUIRED_VOCABULARY <= set(vocabulary), "capabilityVocabulary missing required capability names")

    image_roles = registry.get("imageRoles")
    check(isinstance(image_roles, dict) and len(image_roles) > 0, "imageRoles must be nonempty object")
    if isinstance(image_roles, dict):
        for role, meta in image_roles.items():
            ctx = f"imageRoles[{role!r}]"
            check(isinstance(meta, dict), f"{ctx} must be an object")
            if not isinstance(meta, dict):
                continue
            caps = meta.get("capabilities")
            check(isinstance(caps, list) and all(isinstance(c, str) for c in caps), f"{ctx}.capabilities must be list")
            if isinstance(caps, list):
                check(IMAGE_REQUIRED_CAPABILITIES <= set(caps),
                      f"{ctx}.capabilities missing required base capabilities: {sorted(IMAGE_REQUIRED_CAPABILITIES - set(caps))}")
            for field in ("services", "packages"):
                val = meta.get(field)
                check(isinstance(val, list) and all(isinstance(x, str) and x for x in val),
                      f"{ctx}.{field} must be list of nonempty strings")
            check(isinstance(meta.get("description"), str) and meta.get("description"),
                  f"{ctx}.description must be nonempty string")

    topology_profiles = registry.get("topologyProfiles")
    check(isinstance(topology_profiles, dict), "registry.topologyProfiles must be an object")
    known_profiles = set(topology_profiles.keys()) if isinstance(topology_profiles, dict) else set()
    check({ "single", "mesh-13", "mesh-12", "relay-4" } <= known_profiles,
          "topologyProfiles must document single, mesh-13, mesh-12, and relay-4")

    # ---- Experiments --------------------------------------------------------
    experiments = registry.get("experiments")
    check(isinstance(experiments, list), "registry.experiments must be a list")
    experiments = experiments if isinstance(experiments, list) else []
    check(len(experiments) == 68, f"experiments must contain 68 entries (67 accepted + control), got {len(experiments)}")

    ids = []
    for idx, entry in enumerate(experiments):
        if not isinstance(entry, dict):
            failures.append(f"experiments[{idx}] is not an object")
            continue
        exp_id = entry.get("id")
        ids.append(exp_id)

    check(len(set(ids)) == len(ids), f"duplicate experiment IDs: {sorted(i for i in set(ids) if ids.count(i) > 1)}")
    check(set(ids) == set(EXPECTED_ALL_IDS),
          f"experiment ID set mismatch; missing={sorted(set(EXPECTED_ALL_IDS) - set(ids))}, extra={sorted(set(ids) - set(EXPECTED_ALL_IDS))}")
    check(len([i for i in ids if i != "control.native-cc"]) == 67, "must have exactly 67 accepted source IDs")

    by_id = {e["id"]: e for e in experiments if isinstance(e, dict) and isinstance(e.get("id"), str)}

    app_names = []
    definitions = []
    for entry in experiments:
        if not isinstance(entry, dict) or not isinstance(entry.get("id"), str):
            continue
        exp_id = entry["id"]
        ctx = f"experiment[{exp_id}]"

        expected_app = exp_id.replace(".", "-")
        app_names.append(entry.get("appName"))
        check(entry.get("appName") == expected_app,
              f"{ctx}: appName must be {expected_app!r}, got {entry.get('appName')!r}")
        check(isinstance(entry.get("title"), str) and entry.get("title").strip(), f"{ctx}: title must be nonempty")

        # Suites: direct leaf membership
        exp_suites = entry.get("suites")
        check(isinstance(exp_suites, list) and len(exp_suites) >= 1, f"{ctx}: suites must be nonempty list")
        if isinstance(exp_suites, list):
            check(len(exp_suites) == 1, f"{ctx}: suites must contain direct leaf membership only, got {exp_suites!r}")
            for suite_name in exp_suites:
                check(suite_name in EXPECTED_LEAF_SUITES, f"{ctx}: unknown/unknown leaf suite {suite_name!r}")
                if suite_name in EXPECTED_LEAF_SUITES:
                    check(exp_id in EXPECTED_LEAF_SUITES[suite_name],
                          f"{ctx}: declared suite {suite_name!r} does not contain this ID per EXPERIMENTS.md")

        # Sources
        sources = entry.get("sources")
        check(isinstance(sources, list) and len(sources) >= 1, f"{ctx}: sources must be nonempty list")
        if isinstance(sources, list):
            for sidx, src in enumerate(sources):
                sctx = f"{ctx}.sources[{sidx}]"
                check(isinstance(src, dict), f"{sctx}: source must be an object")
                if not isinstance(src, dict):
                    continue
                if "external" in src:
                    check(set(src.keys()) == { "external", "path" },
                          f"{sctx}: external source must have only external and path")
                    check(src.get("external") == f"minimega@{NATIVE_CC_COMMIT}",
                          f"{sctx}: external source must pin minimega@{NATIVE_CC_COMMIT}")
                    check(isinstance(src.get("path"), str) and src.get("path"),
                          f"{sctx}: external source path must be nonempty")
                else:
                    check(set(src.keys()) <= { "path", "lines" }, f"{sctx}: unexpected keys {set(src.keys())}")
                    check("path" in src, f"{sctx}: local source missing path")
                    check_local_path_and_lines(src.get("path"), src.get("lines"), sctx, failures)

        # Assertions
        assertions = entry.get("assertions")
        check(isinstance(assertions, list) and len(assertions) >= 1, f"{ctx}: assertions must be nonempty list")
        if isinstance(assertions, list):
            seen_aids = set()
            for aidx, assertion in enumerate(assertions):
                actx = f"{ctx}.assertions[{aidx}]"
                check(isinstance(assertion, dict), f"{actx}: must be object")
                if not isinstance(assertion, dict):
                    continue
                aid = assertion.get("id")
                text = assertion.get("text")
                check(isinstance(aid, str) and aid, f"{actx}: id must be nonempty string")
                check(isinstance(text, str) and text.strip(), f"{actx}: text must be nonempty string")
                check(aid not in seen_aids, f"{ctx}: duplicate assertion id {aid!r}")
                if isinstance(aid, str):
                    seen_aids.add(aid)

        # Artifacts
        required_artifacts = entry.get("requiredArtifacts")
        check(isinstance(required_artifacts, list) and len(required_artifacts) >= 1,
              f"{ctx}: requiredArtifacts must be nonempty list")
        if isinstance(required_artifacts, list):
            check("result.json" in required_artifacts, f"{ctx}: requiredArtifacts must include result.json")
            for artifact in required_artifacts:
                check(isinstance(artifact, str) and artifact, f"{ctx}: artifact must be nonempty string")
                if isinstance(artifact, str):
                    check(not artifact.startswith("/"), f"{ctx}: artifact must be relative: {artifact!r}")
                    check(".." not in Path(artifact).parts, f"{ctx}: artifact must not traverse: {artifact!r}")
                    check(artifact == "result.json" or artifact.endswith("/") or "/" in artifact or "." in artifact,
                          f"{ctx}: suspicious artifact path {artifact!r}")

        # Architectures
        architectures = entry.get("architectures")
        check(architectures == [ "aarch64", "x86_64" ],
              f"{ctx}: architectures must be ['aarch64', 'x86_64'], got {architectures!r}")

        # Capabilities
        capabilities = entry.get("capabilities")
        check(isinstance(capabilities, list) and len(capabilities) >= 1, f"{ctx}: capabilities must be nonempty list")
        if isinstance(capabilities, list):
            check(len(set(capabilities)) == len(capabilities), f"{ctx}: duplicate capabilities")
            for cap in capabilities:
                check(isinstance(cap, str) and cap in vocabulary,
                      f"{ctx}: capability {cap!r} not in capabilityVocabulary")
            cap_set = set(capabilities)
            check(BASE_CAPABILITIES <= cap_set, f"{ctx}: missing base capabilities {sorted(BASE_CAPABILITIES - cap_set)}")
            needed = REQUIRED_CAPABILITIES_BY_ID.get(exp_id, set())
            check(needed <= cap_set, f"{ctx}: missing required capabilities {sorted(needed - cap_set)}")

        # Required nodes
        required_nodes = entry.get("requiredNodes")
        check(isinstance(required_nodes, list) and len(required_nodes) >= 1,
              f"{ctx}: requiredNodes must be nonempty list")
        if isinstance(required_nodes, list):
            check(len(set(required_nodes)) == len(required_nodes), f"{ctx}: duplicate requiredNodes")
            for node in required_nodes:
                check(isinstance(node, str) and node in CANONICAL_NODES,
                      f"{ctx}: required node {node!r} not in canonicalNodes")

        # Topology
        topology = entry.get("topology")
        check(isinstance(topology, str) and topology in known_profiles,
              f"{ctx}: topology {topology!r} not documented in topologyProfiles")
        topo_profiles = entry.get("topologyProfiles")
        check(isinstance(topo_profiles, list) and len(topo_profiles) >= 1,
              f"{ctx}: topologyProfiles must be nonempty list")
        if isinstance(topo_profiles, list):
            check(topology in topo_profiles, f"{ctx}: topologyProfiles must include topology {topology!r}")
            for profile in topo_profiles:
                check(profile in known_profiles, f"{ctx}: unknown topology profile {profile!r}")
        if "profiles" in entry:
            profiles = entry["profiles"]
            check(isinstance(profiles, list) and len(profiles) >= 1, f"{ctx}: profiles must be nonempty list")
            if isinstance(profiles, list):
                for profile in profiles:
                    check(profile in known_profiles, f"{ctx}: unknown profile {profile!r}")
                check(topology in profiles, f"{ctx}: profiles must include topology {topology!r}")

        # Images
        images = entry.get("images")
        check(isinstance(images, list) and len(images) >= 1, f"{ctx}: images must be nonempty list")
        if isinstance(images, list):
            check(len(set(images)) == len(images), f"{ctx}: duplicate images")
            for image in images:
                check(isinstance(image, str) and image in image_roles,
                      f"{ctx}: image role {image!r} not in imageRoles")

        # Fixtures
        fixtures_val = entry.get("fixtures")
        check(isinstance(fixtures_val, list), f"{ctx}: fixtures must be a list")
        if isinstance(fixtures_val, list):
            check(len(set(fixtures_val)) == len(fixtures_val), f"{ctx}: duplicate fixtures")
            for fixture in fixtures_val:
                check(isinstance(fixture, str) and fixture, f"{ctx}: fixture must be nonempty string")
            if exp_id != "control.native-cc":
                check(len(fixtures_val) >= 1, f"{ctx}: non-control experiment should list fixtures")
        elif exp_id == "control.native-cc":
            failures.append(f"{ctx}: fixtures must be a list")

        # Dependencies
        dependencies = entry.get("dependencies")
        check(isinstance(dependencies, list), f"{ctx}: dependencies must be a list")
        if isinstance(dependencies, list):
            check(len(set(dependencies)) == len(dependencies), f"{ctx}: duplicate dependencies")
            for dep in dependencies:
                check(dep in by_id, f"{ctx}: unknown dependency {dep!r}")
                check(dep != exp_id, f"{ctx}: dependency must not be self")
            if exp_id != "control.native-cc":
                check("control.native-cc" in dependencies,
                      f"{ctx}: non-control experiment must depend on control.native-cc")

        # Timeout
        timeout = entry.get("timeoutSec")
        check(isinstance(timeout, int) and not isinstance(timeout, bool) and timeout > 0,
              f"{ctx}: timeoutSec must be a positive integer, got {timeout!r}")

        # Cleanup and repeat
        cleanup = entry.get("cleanup")
        check(cleanup == {
            "strategy": "owned-namespace",
            "globalClearAllowed": False,
            "removeOwnedDisks": True,
        }, f"{ctx}: cleanup policy must be owned-namespace with globalClearAllowed=false, got {cleanup!r}")
        if isinstance(cleanup, dict):
            check(cleanup.get("globalClearAllowed") is False, f"{ctx}: globalClearAllowed must be false")

        repeat = entry.get("repeatPolicy")
        check(isinstance(repeat, dict) and repeat.get("requiredAttempts") == 2
              and repeat.get("freshAttemptNamespace") is True,
              f"{ctx}: repeatPolicy must require 2 fresh-attempt namespaces, got {repeat!r}")

        # Benchmarks
        benchmarks = entry.get("benchmarks")
        check(isinstance(benchmarks, list), f"{ctx}: benchmarks must be a list")
        if isinstance(benchmarks, list):
            for bidx, bench in enumerate(benchmarks):
                bctx = f"{ctx}.benchmarks[{bidx}]"
                check(isinstance(bench, dict), f"{bctx}: must be an object")
                if not isinstance(bench, dict):
                    continue
                check(set(bench.keys()) == { "metric", "unit", "target", "source", "blocking" },
                      f"{bctx}: unexpected/missing benchmark keys {sorted(bench.keys())}")
                for field in ("metric", "unit", "target", "source"):
                    check(isinstance(bench.get(field), str) and bench.get(field).strip(),
                          f"{bctx}.{field} must be nonempty string")
                check(bench.get("blocking") is False, f"{bctx}: blocking must be false at M1")
                src = bench.get("source")
                if isinstance(src, str) and src:
                    if ":" in src:
                        path_part, line_part = src.rsplit(":", 1)
                        if re.fullmatch(r"\d+(?:-\d+)?", line_part):
                            check_local_path_and_lines(path_part, line_part, f"{bctx}.source", failures)
                        else:
                            check_local_path_and_lines(src, None, f"{bctx}.source", failures)
                    else:
                        check_local_path_and_lines(src, None, f"{bctx}.source", failures)

        # Implementation status
        implementation = entry.get("implementation")
        check(isinstance(implementation, dict), f"{ctx}: implementation must be object")
        if isinstance(implementation, dict):
            status = implementation.get("status")
            check(status in { "defined", "runnable", "green", "blocked" },
                  f"{ctx}: invalid implementation status {status!r}")
            allowed_m1_status = (
                { "runnable", "green" }
                if exp_id == "control.native-cc"
                else { "defined", "runnable" }
                if exp_id in ("perm.pair-share", "disc.relay-flood")
                else { "defined" }
            )
            check(status in allowed_m1_status,
                  f"{ctx}: M1 implementation status must be {sorted(allowed_m1_status)}, got {status!r}")
            check(implementation.get("blocker") is None,
                  f"{ctx}: M1 implementation blocker must be null, got {implementation.get('blocker')!r}")
            if status == "blocked":
                check(isinstance(implementation.get("blocker"), str) and implementation.get("blocker"),
                      f"{ctx}: blocked status requires named blocker")

        # Definition scaffold
        definition = entry.get("definition")
        check(isinstance(definition, str) and definition.startswith("experiments/")
              and definition.endswith("/experiment.nix"),
              f"{ctx}: definition must be relative experiments/**/experiment.nix, got {definition!r}")
        if isinstance(definition, str):
            definitions.append(definition)
            check(".." not in Path(definition).parts and not definition.startswith("/"),
                  f"{ctx}: definition path must be safe relative path")
            def_path = MINIMEGA_DIR / definition
            check(def_path.is_file(), f"{ctx}: definition file does not exist: {def_path}")
            if def_path.is_file():
                try:
                    def_path.read_text()
                except Exception as exc:
                    failures.append(f"{ctx}: definition file not readable: {exc}")

    check(len(app_names) == len(set(app_names)), "duplicate experiment appName values")
    check(len(definitions) == len(set(definitions)), "duplicate experiment definition paths")

    # Specific semantic checks required by the contract
    pair_share = by_id.get("perm.pair-share", {})
    check(set(pair_share.get("requiredNodes", [])) == { "fossil01", "cpu01", "cpu02", "cpu03", "cpu05" } or
          set(pair_share.get("requiredNodes", [])) >= { "fossil01", "cpu01", "cpu02", "cpu03", "cpu05" },
          "perm.pair-share must require Fossil, Larry, Curly, Moe, and Eve nodes")
    relay = by_id.get("disc.relay-flood", {})
    check(relay.get("topology") == "relay-4", "disc.relay-flood topology must be relay-4")
    check(set(relay.get("requiredNodes", [])) == { "cpu01", "cpu02", "cpu03", "cpu04" },
          "disc.relay-flood must require four relay nodes")
    control = by_id.get("control.native-cc", {})
    check(control.get("topology") == "single", "control.native-cc topology must be single")
    check(control.get("requiredNodes") == [ "cpu01" ], "control.native-cc requiredNodes must be ['cpu01']")
    control_assertion_text = " ".join(a.get("text", "").lower() for a in control.get("assertions", []))
    for leg in [
        "ron/gob",
        "handshake",
        "readiness",
        "foreground",
        "background",
        "exit",
        "stdout",
        "stderr",
        "command ids",
        "kill/cancel",
        "binary",
        "chunked send/recv",
        "executable modes",
        "response correlation",
        "reconnect",
        "twice",
        "aarch64",
        "x86_64",
    ]:
        check(leg in control_assertion_text, f"control.native-cc assertions must name required leg {leg!r}")

    fleet = by_id.get("fleet.declarative-join-rollback", {})
    check(fleet.get("requiredNodes") == CANONICAL_NODES, "fleet must require all 13 canonical nodes")
    check(set(fleet.get("topologyProfiles", [])) == { "mesh-13", "mesh-12" },
          "fleet topologyProfiles must include mesh-13 and mesh-12")
    check(set(fleet.get("profiles", [])) == { "mesh-13", "mesh-12" },
          "fleet profiles must include mesh-13 and mesh-12")

    c7 = by_id.get("mig.c7-r9sl-wayland", {})
    c7_assertion_text = " ".join(a.get("text", "") for a in c7.get("assertions", []))
    check("/dev/vm/clone" in c7_assertion_text, "mig.c7-r9sl-wayland must name /dev/vm/clone as a required check")
    check("packet-capture" in by_id.get("mig.c1-live-swap", {}).get("capabilities", []),
          "mig.c1-live-swap must require packet-capture")
    c1_text = " ".join(a.get("text", "") for a in by_id.get("mig.c1-live-swap", {}).get("assertions", []))
    check("pcap" in c1_text.lower() and "cpu03" in c1_text and "venti01" in c1_text,
          "mig.c1-live-swap assertions must name both cpu03 and venti01 PCAP verification")

    # Dependency DAG acyclicity
    graph = {
        exp_id: list(e.get("dependencies", []))
        for exp_id, e in by_id.items()
        if isinstance(e.get("dependencies"), list)
    }
    state = {}

    def visit(node, trail):
        if state.get(node) == "visiting":
            failures.append(f"dependency cycle detected: {' -> '.join(trail + [node])}")
            return
        if state.get(node) == "done":
            return
        state[node] = "visiting"
        for dep in graph.get(node, []):
            if dep in graph:
                visit(dep, trail + [node])
        state[node] = "done"

    for node in sorted(graph):
        visit(node, [])

    # ---- Suites -------------------------------------------------------------
    check(suites_data.get("schemaVersion") == "minimega.suites.v1", "suites schemaVersion mismatch")
    suite_order = suites_data.get("suiteOrder")
    check(isinstance(suite_order, list), "suites.suiteOrder must be a list")
    if isinstance(suite_order, list):
        check(len(suite_order) == len(set(suite_order)), "suiteOrder contains duplicates")
        check(suite_order == EXPECTED_SUITE_ORDER,
              f"suiteOrder must be deterministic expected order; got {suite_order!r}")
    suites = suites_data.get("suites")
    check(isinstance(suites, dict), "suites.suites must be an object")
    suites = suites if isinstance(suites, dict) else {}
    check(set(suites.keys()) == set(EXPECTED_SUITE_MEMBERS.keys()),
          f"suite set mismatch; missing={sorted(set(EXPECTED_SUITE_MEMBERS) - set(suites))}, extra={sorted(set(suites) - set(EXPECTED_SUITE_MEMBERS))}")
    if isinstance(suite_order, list):
        check(set(suite_order) == set(suites.keys()),
              "suiteOrder and suites keys must match exactly")

    suite_app_names = []
    for suite_name, suite in suites.items():
        sctx = f"suite[{suite_name}]"
        check(isinstance(suite, dict), f"{sctx} must be object")
        if not isinstance(suite, dict):
            continue
        expected_app = "suite-" + suite_name.replace(".", "-")
        suite_app_names.append(suite.get("appName"))
        check(suite.get("appName") == expected_app,
              f"{sctx}: appName must be {expected_app!r}, got {suite.get('appName')!r}")
        expected_umbrella = suite_name in EXPECTED_UMBRELLA_SUITES
        check(suite.get("umbrella") is expected_umbrella,
              f"{sctx}: umbrella must be {expected_umbrella}, got {suite.get('umbrella')!r}")
        check(isinstance(suite.get("description"), str) and suite.get("description").strip(),
              f"{sctx}: description must be nonempty")
        members = suite.get("members")
        check(isinstance(members, list) and len(members) >= 1, f"{sctx}: members must be nonempty list")
        if isinstance(members, list):
            check(len(members) == len(set(members)), f"{sctx}: duplicate members")
            for member in members:
                check(member in by_id, f"{sctx}: unknown member {member!r}")
                check(isinstance(member, str), f"{sctx}: member must be string")
            if suite_name in EXPECTED_LEAF_SUITES:
                check(len(members) == EXPECTED_LEAF_COUNTS[suite_name],
                      f"{sctx}: expected {EXPECTED_LEAF_COUNTS[suite_name]} members, got {len(members)}")
                check(members == EXPECTED_LEAF_SUITES[suite_name],
                      f"{sctx}: leaf membership/order mismatch from EXPERIMENTS.md")
            else:
                check(members == EXPECTED_SUITE_MEMBERS[suite_name],
                      f"{sctx}: umbrella membership mismatch; expected {len(EXPECTED_SUITE_MEMBERS[suite_name])} members")
            check("control.native-cc" not in members or suite_name in ("control", "all") and suite_name != "all",
                  f"{sctx}: control must not leak into functional suites")
            if suite_name == "all":
                check("control.native-cc" not in members, "all suite must exclude control.native-cc")
                check(len(members) == 67, f"all suite must have 67 accepted experiments, got {len(members)}")
                check(set(members) == set(EXPECTED_ACCEPTED_IDS), "all suite members must equal accepted source IDs")
            if suite_name == "control":
                check(len(members) == 1 and members == ["control.native-cc"],
                      "control suite must contain only control.native-cc")
            if suite_name == "permissions":
                check(len(members) == 26, f"permissions umbrella must have 26 members, got {len(members)}")
            if suite_name == "migration":
                check(len(members) == 8, f"migration umbrella must have 8 members, got {len(members)}")

    # Every experiment is in its declared leaf suite; no experiment has unknown suite.
    for exp_id, entry in by_id.items():
        declared = entry.get("suites", [])
        if isinstance(declared, list) and len(declared) == 1:
            suite_name = declared[0]
            if suite_name in suites:
                check(exp_id in suites[suite_name].get("members", []),
                      f"experiment {exp_id} missing from declared leaf suite {suite_name}")
            else:
                failures.append(f"experiment {exp_id} declares unknown suite {suite_name!r}")
        for suite_name, suite in suites.items():
            if isinstance(suite, dict) and suite_name in EXPECTED_UMBRELLA_SUITES:
                continue
            if isinstance(suite, dict) and exp_id in suite.get("members", []) and declared != [suite_name]:
                failures.append(
                    f"experiment {exp_id} appears in leaf suite {suite_name} but declares {declared!r}"
                )

    # Every experiment covered by at least one leaf suite
    leaf_union = {
        member
        for suite_name, suite in suites.items()
        if suite_name in EXPECTED_LEAF_SUITES and isinstance(suite, dict)
        for member in suite.get("members", [])
    }
    check(leaf_union == set(by_id.keys()), "leaf suites must cover every registered experiment exactly once")

    # App-name collisions across registry app names, suite app names, reserved router names
    check(len(app_names) == len(set(app_names)), "duplicate experiment app names")
    check(len(suite_app_names) == len(set(suite_app_names)), "duplicate suite app names")
    check(isinstance(suite_app_names, list), "suite app names collection failure")
    exp_app_set = {n for n in app_names if isinstance(n, str)}
    suite_app_set = {n for n in suite_app_names if isinstance(n, str)}
    check(exp_app_set.isdisjoint(suite_app_set),
          f"experiment and suite appName collision: {sorted(exp_app_set & suite_app_set)}")
    check(exp_app_set.isdisjoint(RESERVED_ROUTER_NAMES),
          f"experiment appName collides with reserved router names: {sorted(exp_app_set & RESERVED_ROUTER_NAMES)}")
    check(suite_app_set.isdisjoint(RESERVED_ROUTER_NAMES),
          f"suite appName collides with reserved router names: {sorted(suite_app_set & RESERVED_ROUTER_NAMES)}")
    nix_exp_names = set()
    for name in exp_app_set:
        nix_exp_names.add(f"mm-{name}")
        nix_exp_names.add(f"mm-{name}-2x")
    nix_suite_names = set()
    for name in suite_app_set:
        nix_suite_names.add(f"mm-{name}")
        nix_suite_names.add(f"mm-{name}-2x")
    all_nix_names = nix_exp_names | nix_suite_names
    check(len(nix_exp_names) == 2 * len(exp_app_set), "Nix experiment app name collision")
    check(len(nix_suite_names) == 2 * len(suite_app_set), "Nix suite app name collision")
    check(nix_exp_names.isdisjoint(nix_suite_names), "Nix experiment/suite app name collision")
    check(all_nix_names.isdisjoint(RESERVED_ROUTER_NAMES),
          f"Nix app names collide with reserved router names: {sorted(all_nix_names & RESERVED_ROUTER_NAMES)}")

    # ---- Retired ------------------------------------------------------------
    check(isinstance(retired_data, list), "retired.nix must evaluate to a list")
    retired = retired_data if isinstance(retired_data, list) else []
    check(len(retired) == 14, f"retired list should record the 14 EXPERIMENTS.md section 12 rows, got {len(retired)}")
    retired_ids = []
    all_registry_ids = set(ids)
    for ridx, item in enumerate(retired):
        rctx = f"retired[{ridx}]"
        check(isinstance(item, dict), f"{rctx}: must be an object")
        if not isinstance(item, dict):
            continue
        rid = item.get("id")
        retired_ids.append(rid)
        check(isinstance(rid, str) and rid, f"{rctx}: id must be nonempty string")
        check(rid not in all_registry_ids, f"{rctx}: retired id {rid!r} collides with accepted registry ID")
        check(isinstance(item.get("label"), str) and item.get("label").strip(), f"{rctx}: label must be nonempty")
        check(isinstance(item.get("disposition"), str) and item.get("disposition").strip(),
              f"{rctx}: disposition must be nonempty")
        check(isinstance(item.get("reason"), str) and item.get("reason").strip(),
              f"{rctx}: reason must be nonempty")
        check("supersededBy" in item, f"{rctx}: missing supersededBy")
        sup = item.get("supersededBy")
        if sup is not None:
            targets = sup if isinstance(sup, list) else [sup]
            check(isinstance(targets, list) and len(targets) >= 1, f"{rctx}: supersededBy must be nonempty if present")
            for target in targets:
                check(isinstance(target, str) and target in all_registry_ids,
                      f"{rctx}: supersededBy target {target!r} is not a registered accepted ID")
        check("appName" not in item, f"{rctx}: retired entries must not generate apps or carry appName")
    check(len(set(retired_ids)) == len(retired_ids), "retired IDs must be unique")
    check(all(isinstance(r, str) for r in retired_ids), "all retired IDs must be strings")
    check(set(retired_ids).isdisjoint(all_registry_ids), "retired IDs must be disjoint from accepted IDs")

    # ---- Schema documents ---------------------------------------------------
    expected_schema_versions = {
        "result": "minimega.result.v1",
        "runnerCli": "minimega.runner-cli.v1",
        "renderedPlan": "minimega.rendered-plan.v1",
        "registry": "minimega.registry.v1",
    }
    for key, schema in schemas.items():
        expected_version = expected_schema_versions[key]
        check(schema.get("$schema") == "https://json-schema.org/draft/2020-12/schema",
              f"{key} schema must use draft 2020-12")
        check(schema.get("$id") == expected_version, f"{key} schema $id must be {expected_version!r}")
        check(schema.get("version") == expected_version, f"{key} schema version must be {expected_version!r}")
        check(schema.get("type") == "object", f"{key} schema root type must be object")

    result_schema = schemas.get("result", {})
    runner_schema = schemas.get("runnerCli", {})
    plan_schema = schemas.get("renderedPlan", {})
    registry_schema = schemas.get("registry", {})

    if result_schema:
        result_required = set(result_schema.get("required", []))
        for field in [
            "schemaVersion",
            "experimentId",
            "attemptId",
            "arch",
            "venue",
            "startedAt",
            "finishedAt",
            "status",
            "functional",
            "requiredLegs",
            "benchmarks",
            "artifacts",
            "limitations",
            "commit",
            "namespace",
            "disks",
        ]:
            check(field in result_required, f"result schema missing required field {field!r}")
        result_props = result_schema.get("properties", {})
        check(result_props.get("schemaVersion", {}).get("const") == "minimega.result.v1",
              "result schema schemaVersion const mismatch")
        check(result_props.get("status", {}).get("enum") == [ "green", "red", "blocked", "error" ],
              "result schema status enum mismatch")
        check("skipped" not in result_props.get("status", {}).get("enum", []),
              "result schema must not allow skipped status")
        check(result_props.get("functional", {}).get("properties", {}).get("evidenceClass", {}).get("enum")
              == [ "H", "C", "M", "B" ],
              "result schema evidenceClass enum mismatch")
        check(result_props.get("functional", {}).get("properties", {}).get("assertions", {}).get("minItems") == 1,
              "result schema must disallow empty assertions via minItems 1")
        check(result_props.get("requiredLegs", {}).get("minItems") == 1,
              "result schema must require nonempty requiredLegs")
        leg_status = result_props.get("requiredLegs", {}).get("items", {}).get("properties", {}).get("status", {}).get("enum")
        check(leg_status == [ "pass", "fail", "blocked" ], "result schema requiredLegs status enum mismatch")
        check("skip" not in (leg_status or []) and "not-run" not in (leg_status or []),
              "result schema requiredLegs must not allow skip/not-run")
        assertion_status = result_props.get("functional", {}).get("properties", {}).get("assertions", {}).get("items", {}).get("properties", {}).get("status", {}).get("enum")
        check(assertion_status == [ "pass", "fail", "blocked" ], "result schema assertion status enum mismatch")
        check("blocker" not in result_required, "blocker must be optional in result schema")

    if runner_schema:
        runner_props = runner_schema.get("properties", {})
        check(runner_props.get("schemaVersion", {}).get("const") == "minimega.runner-cli.v1",
              "runner schema schemaVersion const mismatch")
        check(runner_props.get("command", {}).get("enum") == [ "run", "plan", "doctor", "list", "suite" ],
              "runner schema command enum mismatch")
        check(runner_props.get("arch", {}).get("enum") == [ "aarch64", "x86_64" ],
              "runner schema arch enum mismatch")
        check(runner_props.get("attempts", {}).get("minimum") == 1 and runner_props.get("attempts", {}).get("maximum") == 2,
              "runner schema attempts must be integer in 1..2")
        check(runner_props.get("outputFormat", {}).get("enum") == [ "json", "tsv" ],
              "runner schema outputFormat enum mismatch")
        check(runner_props.get("venue", {}).get("properties", {}).get("kind", {}).get("enum")
              == [ "auto", "lima", "ssh", "local" ],
              "runner schema venue.kind enum mismatch")
        check("oneOf" in runner_schema, "runner schema must declare selector oneOf")
        for field in ["schemaVersion", "command", "selector", "arch", "attempts", "dryRun", "plan", "outputFormat"]:
            check(field in runner_schema.get("required", []), f"runner schema missing required field {field!r}")

    if plan_schema:
        plan_props = plan_schema.get("properties", {})
        plan_required = set(plan_schema.get("required", []))
        for field in ["schemaVersion", "experimentId", "arch", "topology", "namespaceTemplate", "nodes", "teardown", "capabilitiesRequired", "capabilitiesProfile", "images"]:
            check(field in plan_required, f"plan schema missing required field {field!r}")
        check(plan_props.get("schemaVersion", {}).get("const") == "minimega.rendered-plan.v1",
              "plan schema schemaVersion const mismatch")
        namespace_pattern = plan_props.get("namespaceTemplate", {}).get("pattern", "")
        check("runId" in namespace_pattern
              and re.fullmatch(namespace_pattern, "mm-{runId}") is not None,
              "plan schema namespaceTemplate pattern must require the {runId} token")
        check(plan_props.get("teardown", {}).get("properties", {}).get("globalClearAllowed", {}).get("const") is False,
              "plan schema teardown.globalClearAllowed must be const false")
        check(plan_props.get("teardown", {}).get("properties", {}).get("namespaceScopedOnly", {}).get("const") is True,
              "plan schema teardown.namespaceScopedOnly must be const true")
        node_props = plan_props.get("nodes", {}).get("items", {}).get("properties", {})
        check(plan_props.get("nodes", {}).get("minItems") == 1, "plan schema nodes must be nonempty")
        check(node_props.get("disks", {}).get("minItems") == 1, "plan schema node disks must be nonempty")
        disk_props = node_props.get("disks", {}).get("items", {}).get("properties", {})
        check(disk_props.get("writable", {}).get("const") is True, "plan schema disk writable must be true")
        check(disk_props.get("unique", {}).get("const") is True, "plan schema disk unique must be true")
        disk_pattern = disk_props.get("pathTemplate", {}).get("pattern", "")
        check("runId" in disk_pattern
              and re.fullmatch(disk_pattern, "target/minimega/runs/{runId}/disks/{node}-root.qcow2") is not None
              and re.fullmatch(disk_pattern, "target/minimega/runs/{runId}/disks/fossil01-root.qcow2") is not None,
              "plan schema disk pathTemplate pattern must require {runId} and a node identifier")
        check("node" in disk_pattern or "a-z" in disk_pattern,
              "plan schema disk pathTemplate pattern must require a node identifier")
        backchannel = node_props.get("backchannel", {}).get("properties", {})
        check(backchannel.get("kind", {}).get("const") == "native-ron-gob",
              "plan schema backchannel.kind must be native-ron-gob")
        check(backchannel.get("virtioPortName", {}).get("const") == "cc",
              "plan schema backchannel.virtioPortName must be cc")
        check(backchannel.get("required", {}).get("const") is True,
              "plan schema backchannel.required must be true")

    # ---- Fixture validation with stdlib schema validator -------------------
    if "result" in schemas and "valid-result.json" in fixtures:
        valid_result = fixtures["valid-result.json"]
        errs = validate_schema(result_schema, valid_result, result_schema)
        check(not errs, f"valid-result.json must validate against result schema: {errs}")
        invalid_empty = fixtures.get("invalid-empty-assertions-result.json")
        if invalid_empty is not None:
            errs = validate_schema(result_schema, invalid_empty, result_schema)
            check(bool(errs), "invalid-empty-assertions-result.json must fail result schema")
            check(any("minItems" in e or "assertions" in e for e in errs),
                  f"empty-assertions fixture should fail on empty assertions, got: {errs}")

        def result_case(name, mutate, should_pass):
            candidate = clone_json(valid_result)
            mutate(candidate)
            errs = validate_schema(result_schema, candidate, result_schema)
            if should_pass:
                check(not errs, f"result mutation {name!r} should pass, got {errs}")
            else:
                check(bool(errs), f"result mutation {name!r} should fail schema")

        result_case("green_with_H_evidence",
                    lambda d: d["functional"].__setitem__("evidenceClass", "H"), False)
        result_case("green_with_failed_functional",
                    lambda d: d["functional"].__setitem__("passed", False), False)
        result_case("green_with_blocked_leg",
                    lambda d: d["requiredLegs"][0].__setitem__("status", "blocked"), False)
        result_case("green_with_failed_assertion",
                    lambda d: d["functional"]["assertions"][0].__setitem__("status", "fail"), False)
        result_case("green_with_blocker_object",
                    lambda d: d.__setitem__("blocker", { "name": "venue-missing" }), False)
        result_case("blocked_without_blocker",
                    lambda d: d.__setitem__("status", "blocked"), False)
        result_case("blocked_with_blocker",
                    lambda d: (d.__setitem__("status", "blocked"),
                               d.__setitem__("blocker", { "name": "venue-missing", "reason": "capability absent" })),
                    True)
        result_case("benchmark_fail_still_green",
                    lambda d: (d["benchmarks"][0].__setitem__("measured", 25),
                               d["benchmarks"][0].__setitem__("status", "fail")),
                    True)
        result_case("empty_required_legs",
                    lambda d: d.__setitem__("requiredLegs", []), False)
        result_case("skipped_status",
                    lambda d: d.__setitem__("status", "skipped"), False)
        result_case("leg_skip_status",
                    lambda d: d["requiredLegs"][0].__setitem__("status", "skip"), False)
        result_case("assertion_skip_status",
                    lambda d: d["functional"]["assertions"][0].__setitem__("status", "skip"), False)
        result_case("absolute_artifact",
                    lambda d: d.__setitem__("artifacts", [ "/etc/passwd" ]), False)
        result_case("traversal_artifact",
                    lambda d: d.__setitem__("artifacts", [ "../secret" ]), False)
        result_case("nested_traversal_artifact",
                    lambda d: d.__setitem__("artifacts", [ "foo/../bar" ]), False)
        result_case("global_clear_flag",
                    lambda d: d["namespace"].__setitem__("globalClearUsed", True), False)

    if "renderedPlan" in schemas and "valid-plan.json" in fixtures:
        valid_plan = fixtures["valid-plan.json"]
        errs = validate_schema(plan_schema, valid_plan, plan_schema)
        check(not errs, f"valid-plan.json must validate against rendered-plan schema: {errs}")
        errs = plan_semantic_errors(valid_plan)
        check(not errs, f"valid-plan.json must pass plan semantic checks: {errs}")
        invalid_plan = fixtures.get("invalid-global-clear-plan.json")
        if invalid_plan is not None:
            errs = validate_schema(plan_schema, invalid_plan, plan_schema)
            check(bool(errs), "invalid-global-clear-plan.json must fail rendered-plan schema")
            check(any("globalClearAllowed" in e or "cleanupCommands" in e or "mmPayloads" in e or "not schema" in e for e in errs),
                  f"global-clear-plan fixture should fail clear constraints, got: {errs}")

        def plan_case(name, mutate, should_pass, semantic=False):
            candidate = clone_json(valid_plan)
            mutate(candidate)
            errs = validate_schema(plan_schema, candidate, plan_schema)
            if semantic:
                errs = errs + plan_semantic_errors(candidate)
            if should_pass:
                check(not errs, f"plan mutation {name!r} should pass, got {errs}")
            else:
                check(bool(errs), f"plan mutation {name!r} should fail")

        plan_case("missing_runId_namespace",
                  lambda d: d.__setitem__("namespaceTemplate", "mm-default"), False)
        plan_case("literal_default_namespace",
                  lambda d: d.__setitem__("namespaceTemplate", "default"), False)
        plan_case("global_clear_flag_true",
                  lambda d: d["teardown"].__setitem__("globalClearAllowed", True), False)
        plan_case("cleanup_clear_all",
                  lambda d: d["teardown"].__setitem__("cleanupCommands", [ "clear all" ]), False)
        plan_case("cleanup_clear_vm_config",
                  lambda d: d["teardown"].__setitem__("cleanupCommands", [ "clear vm config" ]), False)
        plan_case("mm_payload_clear_all",
                  lambda d: d.__setitem__("mmPayloads", [ "vm config net 10; clear all" ]), False)
        plan_case("disk_path_missing_node_token",
                  lambda d: d["nodes"][0]["disks"][0].__setitem__("pathTemplate", "runs/{runId}/root.qcow2"), False)
        plan_case("disk_writable_false",
                  lambda d: d["nodes"][0]["disks"][0].__setitem__("writable", False), False)
        plan_case("disk_unique_false",
                  lambda d: d["nodes"][0]["disks"][0].__setitem__("unique", False), False)
        plan_case("backchannel_kind_private",
                  lambda d: d["nodes"][0]["backchannel"].__setitem__("kind", "private-ndjson"), False)
        plan_case("backchannel_port_wrong",
                  lambda d: d["nodes"][0]["backchannel"].__setitem__("virtioPortName", "cc-agent"), False)
        plan_case("duplicate_node_name",
                  lambda d: (d["nodes"][1].__setitem__("name", "fossil01"),
                             d["nodes"][1].__setitem__("role", "cpu")),
                  False, semantic=True)
        plan_case("duplicate_disk_path_template",
                  lambda d: (d["nodes"][1]["disks"][0].__setitem__("pathTemplate", "runs/{runId}/{node}/root.qcow2"),
                             d["nodes"][0]["disks"][0].__setitem__("pathTemplate", "runs/{runId}/{node}/root.qcow2")),
                  False, semantic=True)

    # ---- Runner CLI schema validation --------------------------------------
    if "runnerCli" in schemas:
        base_invocation = {
            "schemaVersion": "minimega.runner-cli.v1",
            "command": "run",
            "experimentId": "perm.pair-share",
            "selector": "perm.pair-share",
            "arch": "aarch64",
            "attempts": 1,
            "dryRun": False,
            "plan": False,
            "twoX": False,
            "venue": { "kind": "auto", "target": "", "minimega": "", "workroot": "" },
            "runDir": "target/minimega/runs/attempt-01",
            "outputFormat": "json",
        }
        errs = validate_schema(runner_schema, base_invocation, runner_schema)
        check(not errs, f"valid runner run invocation must validate: {errs}")

        def runner_case(name, mutate, should_pass):
            candidate = clone_json(base_invocation)
            mutate(candidate)
            errs = validate_schema(runner_schema, candidate, runner_schema)
            if should_pass:
                check(not errs, f"runner mutation {name!r} should pass, got {errs}")
            else:
                check(bool(errs), f"runner mutation {name!r} should fail")

        runner_case("suite_command", lambda d: (d.pop("experimentId"), d.update({
            "command": "suite", "suiteId": "migration", "selector": "migration"
        })), True)
        runner_case("plan_command", lambda d: d.update({
            "command": "plan", "dryRun": True, "plan": True
        }), True)
        runner_case("list_command", lambda d: (d.pop("experimentId"), d.pop("twoX"), d.update({
            "command": "list", "selector": "all", "outputFormat": "tsv"
        })), True)
        runner_case("doctor_command", lambda d: (d.pop("experimentId"), d.pop("twoX"), d.update({
            "command": "doctor", "selector": "all", "attempts": 1
        })), True)
        runner_case("twoX_attempts_2", lambda d: d.update({ "twoX": True, "attempts": 2 }), True)
        runner_case("both_ids", lambda d: d.update({ "suiteId": "migration" }), False)
        runner_case("empty_selector", lambda d: d.update({ "selector": "" }), False)
        runner_case("missing_selector", lambda d: d.pop("selector"), False)
        runner_case("run_without_experiment", lambda d: d.pop("experimentId"), False)
        runner_case("suite_without_suiteId", lambda d: (d.pop("experimentId"), d.update({
            "command": "suite", "selector": "migration"
        })), False)
        runner_case("plan_without_selection", lambda d: (d.pop("experimentId"), d.update({
            "command": "plan", "dryRun": True, "plan": True
        })), False)
        runner_case("attempts_zero", lambda d: d.update({ "attempts": 0 }), False)
        runner_case("attempts_three", lambda d: d.update({ "attempts": 3 }), False)
        runner_case("twoX_with_attempts_1", lambda d: d.update({ "twoX": True, "attempts": 1 }), False)
        runner_case("normal_with_attempts_2", lambda d: d.update({ "twoX": False, "attempts": 2 }), False)
        runner_case("bad_arch", lambda d: d.update({ "arch": "riscv64" }), False)
        runner_case("bad_output_format", lambda d: d.update({ "outputFormat": "yaml" }), False)
        runner_case("bad_venue_kind", lambda d: d.update({ "venue": { "kind": "qemu" } }), False)

    # ---- Registry schema validation ----------------------------------------
    if "registry" in schemas:
        errs = validate_schema(registry_schema, registry, registry_schema)
        check(not errs, f"registry.nix must validate against registry schema: {errs[:10]}")

    # ---- Report -------------------------------------------------------------
    if failures:
        print(f"FAIL: {len(failures)} registry/schema test failure(s)")
        for failure in failures:
            print(f" - {failure}")
        return 1
    print(
        "PASS: minimega registry/schema contracts "
        f"({len(experiments)} experiments, {len(suites)} suites, {len(retired)} retired rows, "
        f"{len(schemas)} JSON schemas)"
    )
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception:
        traceback.print_exc()
        print("FAIL: unhandled exception in registry tests")
        sys.exit(1)
