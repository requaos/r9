#!/usr/bin/env python3
"""Frozen common fixture loader/validator API for minimega.fixtures.common.v1.

Stdlib-only. Every loader verifies `manifest.json` SHA-256 hashes before
reading fixture data and fails closed on any missing, extra, or modified file.
Policy Nix sources are validated structurally here; M1 does not compile or sign
them (scenario drivers host-sign via domctl later).
"""

from __future__ import annotations

import hashlib
import json
import re
from pathlib import Path
from typing import Any

FIXTURES_COMMON_VERSION = "minimega.fixtures.common.v1"
COMMON_DIR = Path(__file__).resolve().parent
MANIFEST_FILE = "manifest.json"
HASHED_DIRS = ("data", "examples")

POLICY_FILES = {
    "pair_share": "data/policies/pair_share.nix",
    "team_explicit_deny": "data/policies/team_explicit_deny.nix",
}
POLICY_ALIASES = {
    "pair_share": "pair_share",
    "pair-share": "pair_share",
    "pair_ab": "pair_share",
    "pair-ab": "pair_share",
    "team_explicit_deny": "team_explicit_deny",
    "team-explicit-deny": "team_explicit_deny",
}

REQUIRED_GROUPS = {
    "dev": 0x0001,
    "stooges": 0x0002,
    "pair_ab": 0x0004,
    "audit": 0x0008,
    "archive": 0x0010,
    "secops": 0x0020,
    "pair_lm": 0x0040,
}

REQUIRED_PERSONAS = {
    "glenda": 1000,
    "larry": 1001,
    "curly": 1002,
    "moe": 1003,
    "bob": 1004,
    "eve": 1005,
    "dan": 1006,
    "alice": 2001,
}

PERSONA_NODES = {
    "larry": "cpu01",
    "curly": "cpu02",
    "moe": "cpu03",
    "bob": "cpu04",
    "eve": "cpu05",
    "alice": "cpu06",
    "dan": "da01",
    "glenda": "da01",
}

CANONICAL_RELAY_CHAIN = ["cpu01", "cpu02", "cpu03", "cpu04"]

REQUIRED_IMAGE_CAPABILITIES = ["dev_vport", "r9-cc", "writable-/tmp", "ccAgent:always"]
REQUIRED_IMAGE_ROLES = [
    "minimega-control",
    "minimega-da",
    "minimega-fossil",
    "minimega-venti",
    "minimega-cpu",
    "minimega-gpu",
    "minimega-term",
]

REQUIRED_POLICY_ROLES = [
    "owner_larry",
    "pair_ab",
    "owner_moe",
    "stooges",
    "guest_public",
    "rbac_admin",
]

RETIRED_GROUP_VARIANTS = {
    "symmetric-curly-team-write",
    "dynamic-pair-lm-0x0004",
}


class FixtureError(Exception):
    """Named fail-closed fixture manifest/validation error."""

    def __init__(self, code: str, message: str):
        self.code = code
        self.message = message
        super().__init__(f"{code}: {message}")


def _fail(code: str, message: str) -> None:
    raise FixtureError(code, message)


def _require(condition: bool, code: str, message: str) -> None:
    if not condition:
        _fail(code, message)


def _resolve_root(root: str | Path | None) -> Path:
    base = Path(root) if root is not None else COMMON_DIR
    if not base.is_dir():
        _fail("invalid-manifest", f"fixture root is not a directory: {base}")
    return base


def _safe_rel_path(path: Any) -> str:
    if (
        not isinstance(path, str)
        or not path
        or path.startswith("/")
        or "\\" in path
        or "\x00" in path
    ):
        _fail("invalid-manifest", f"manifest path is invalid: {path!r}")
    segments = path.split("/")
    if any(segment in ("", ".", "..") for segment in segments):
        _fail("invalid-manifest", f"manifest path escapes root: {path!r}")
    return path


def _parse_manifest(base: Path) -> dict[str, Any]:
    manifest_path = base / MANIFEST_FILE
    try:
        raw = manifest_path.read_text(encoding="utf-8")
    except OSError as exc:
        _fail("invalid-manifest", f"cannot read {manifest_path}: {exc}")
    try:
        manifest = json.loads(raw)
    except json.JSONDecodeError as exc:
        _fail("invalid-manifest", f"manifest is not valid JSON: {exc.msg}")
    if not isinstance(manifest, dict):
        _fail("invalid-manifest", "manifest must be a JSON object")
    if manifest.get("schemaVersion") != FIXTURES_COMMON_VERSION:
        _fail(
            "invalid-manifest",
            f"manifest schemaVersion must be {FIXTURES_COMMON_VERSION!r}",
        )
    files = manifest.get("files")
    if not isinstance(files, list) or not files:
        _fail("invalid-manifest", "manifest.files must be a nonempty list")
    seen: set[str] = set()
    for index, entry in enumerate(files):
        if not isinstance(entry, dict):
            _fail("invalid-manifest", f"manifest.files[{index}] must be an object")
        path = _safe_rel_path(entry.get("path"))
        if path in seen:
            _fail("invalid-manifest", f"duplicate manifest path: {path}")
        seen.add(path)
        sha = entry.get("sha256")
        if not isinstance(sha, str) or re.fullmatch(r"[0-9a-fA-F]{64}", sha) is None:
            _fail("invalid-manifest", f"manifest.files[{index}].sha256 is invalid")
        if "bytes" in entry:
            size = entry["bytes"]
            if not isinstance(size, int) or isinstance(size, bool) or size < 0:
                _fail("invalid-manifest", f"manifest.files[{index}].bytes is invalid")
    return manifest


def load_manifest(root: str | Path | None = None) -> dict[str, Any]:
    """Load and structurally validate manifest.json without hash verification."""
    return _parse_manifest(_resolve_root(root))


def verify_manifest(root: str | Path | None = None) -> dict[str, Any]:
    """Fail closed unless every hashed fixture file matches manifest.json."""
    base = _resolve_root(root)
    manifest = _parse_manifest(base)
    listed: set[str] = set()
    for entry in manifest["files"]:
        rel = entry["path"]
        listed.add(rel)
        target = base / rel
        if not target.is_file():
            _fail("manifest-missing-file", f"manifest lists missing file: {rel}")
        try:
            data = target.read_bytes()
        except OSError as exc:
            _fail("manifest-missing-file", f"cannot read {rel}: {exc}")
        actual = hashlib.sha256(data).hexdigest()
        expected = entry["sha256"].lower()
        if actual != expected:
            _fail(
                "manifest-hash-mismatch",
                f"{rel}: expected sha256 {expected}, got {actual}",
            )
        if "bytes" in entry and entry["bytes"] != len(data):
            _fail(
                "manifest-size-mismatch",
                f"{rel}: expected {entry['bytes']} bytes, got {len(data)}",
            )
    for dirname in HASHED_DIRS:
        directory = base / dirname
        if not directory.is_dir():
            continue
        for path in sorted(directory.rglob("*")):
            if not path.is_file():
                continue
            rel = path.relative_to(base).as_posix()
            if rel not in listed:
                _fail("manifest-unlisted-file", f"unlisted fixture file present: {rel}")
    return manifest


def _verified_rel(base: Path, rel: str) -> None:
    manifest = verify_manifest(base)
    paths = {entry["path"] for entry in manifest["files"]}
    if rel not in paths:
        _fail("manifest-unlisted-file", f"fixture file is not in manifest: {rel}")


def _read_json(rel: str, root: str | Path | None = None) -> dict[str, Any]:
    base = _resolve_root(root)
    _verified_rel(base, rel)
    try:
        value = json.loads((base / rel).read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        _fail("invalid-fixture-json", f"cannot parse {rel}: {exc}")
    if not isinstance(value, dict):
        _fail("invalid-fixture-json", f"{rel} must contain a JSON object")
    return value


def _read_text(rel: str, root: str | Path | None = None) -> str:
    base = _resolve_root(root)
    _verified_rel(base, rel)
    try:
        return (base / rel).read_text(encoding="utf-8")
    except OSError as exc:
        _fail("invalid-fixture-json", f"cannot read {rel}: {exc}")


def load_personas(root: str | Path | None = None) -> dict[str, Any]:
    return _read_json("data/personas.json", root)


def load_groups(root: str | Path | None = None) -> dict[str, Any]:
    return _read_json("data/groups.json", root)


def load_certs(root: str | Path | None = None) -> dict[str, Any]:
    return _read_json("data/certs.json", root)


def load_image_roles(root: str | Path | None = None) -> dict[str, Any]:
    return _read_json("data/image_roles.json", root)


def load_topologies(root: str | Path | None = None) -> dict[str, Any]:
    return _read_json("data/topologies.json", root)


def load_discovery_relay(root: str | Path | None = None) -> dict[str, Any]:
    return _read_json("data/policies/discovery_relay.json", root)


def _normalize_policy_name(name: str) -> str:
    key = POLICY_ALIASES.get(name)
    if key is None:
        _fail("policy-invalid", f"unknown policy fixture name: {name!r}")
    return key


def load_policy_source(name: str, root: str | Path | None = None) -> str:
    key = _normalize_policy_name(name)
    return _read_text(POLICY_FILES[key], root)


def load_policy_fixture(name: str, root: str | Path | None = None) -> dict[str, Any]:
    key = _normalize_policy_name(name)
    source = load_policy_source(key, root)
    parsed = validate_policy_source(source, name=key)
    return {"name": key, "path": POLICY_FILES[key], "source": source, "summary": parsed}


def _parse_mask(value: Any, code: str, context: str) -> int:
    if isinstance(value, bool):
        _fail(code, f"{context} must be a hex mask string or integer")
    if isinstance(value, int):
        return value
    if isinstance(value, str) and value.lower().startswith("0x"):
        try:
            return int(value, 16)
        except ValueError:
            pass
    _fail(code, f"{context} is not a valid hex mask: {value!r}")


# ---------------------------------------------------------------------------
# Nix policy source parsing/validation
# ---------------------------------------------------------------------------


def _match_brace(text: str, open_index: int) -> int:
    depth = 0
    index = open_index
    in_string = False
    escaped = False
    while index < len(text):
        ch = text[index]
        if in_string:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_string = False
        else:
            if ch == '"':
                in_string = True
            elif ch == "#":
                newline = text.find("\n", index)
                if newline == -1:
                    break
                index = newline
                continue
            elif ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
                if depth == 0:
                    return index
        index += 1
    _fail("policy-invalid", "unbalanced braces in policy source")
    return -1


def _find_brace_block(text: str, key: str) -> str | None:
    match = re.search(
        r"(?<![A-Za-z0-9_])" + re.escape(key) + r"\s*=\s*\{",
        text,
    )
    if match is None:
        return None
    open_index = match.end() - 1
    close_index = _match_brace(text, open_index)
    return text[open_index + 1 : close_index]


def _skip_ws(text: str, index: int) -> int:
    while index < len(text) and text[index] in " \t\r\n":
        index += 1
    return index


def _top_level_blocks(body: str) -> dict[str, str]:
    blocks: dict[str, str] = {}
    index = 0
    length = len(body)
    while index < length:
        ch = body[index]
        if ch in " \t\r\n,;":
            index += 1
            continue
        if ch == "#":
            newline = body.find("\n", index)
            index = length if newline == -1 else newline + 1
            continue
        if ch == '"':
            cursor = index + 1
            chars: list[str] = []
            while cursor < length:
                if body[cursor] == "\\" and cursor + 1 < length:
                    chars.append(body[cursor + 1])
                    cursor += 2
                    continue
                if body[cursor] == '"':
                    break
                chars.append(body[cursor])
                cursor += 1
            key = "".join(chars)
            index = cursor + 1
        elif ch.isalpha() or ch == "_":
            match = re.match(r"[A-Za-z0-9_-]+", body[index:])
            assert match is not None
            key = match.group(0)
            index += len(key)
        else:
            index += 1
            continue
        index = _skip_ws(body, index)
        if index < length and body[index] == "=":
            index = _skip_ws(body, index + 1)
            if index < length and body[index] == "{":
                close_index = _match_brace(body, index)
                blocks[key] = body[index + 1 : close_index]
                index = close_index + 1
                continue
    return blocks


def _nix_array(block: str, key: str) -> list[str] | None:
    match = re.search(r"(?<![A-Za-z0-9_])" + re.escape(key) + r"\s*=\s*\[([^\]]*)\]", block, re.S)
    if match is None:
        return None
    return re.findall(r'"([^"]*)"', match.group(1))


def _parse_acl_entries(body: str) -> dict[str, dict[str, list[str]]]:
    entries: dict[str, dict[str, list[str]]] = {}
    blocks = _top_level_blocks(body)
    if "acls" in blocks and len(blocks) == 1:
        blocks = _top_level_blocks(blocks["acls"])
    for path, acl_body in blocks.items():
        entry: dict[str, list[str]] = {}
        for key in ("grant", "guardrailDeny", "deny", "narrow"):
            values = _nix_array(acl_body, key)
            if values is not None:
                entry[key] = values
        entries[path] = entry
    return entries


def _parse_policy_source(source: str) -> dict[str, Any]:
    if not isinstance(source, str) or "{ mesh.rbac = {" not in source:
        _fail("policy-invalid", "policy source must contain { mesh.rbac = { ... }; }")
    groups_body = _find_brace_block(source, "groups64")
    if groups_body is None:
        _fail("policy-invalid", "policy source is missing groups64")
    groups64: dict[str, int] = {}
    for name, value in re.findall(r"([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(\d+)", groups_body):
        groups64[name] = int(value)

    roles_body = _find_brace_block(source, "roles")
    if roles_body is None:
        _fail("policy-invalid", "policy source is missing roles")
    roles: dict[str, dict[str, dict[str, list[str]]]] = {}
    for role_name, role_body in _top_level_blocks(roles_body).items():
        acls_body = _find_brace_block(role_body, "acls")
        if acls_body is None:
            _fail("policy-invalid", f"role {role_name} is missing acls")
        roles[role_name] = {"acls": _parse_acl_entries(acls_body)}

    anonymous_body = _find_brace_block(source, "anonymous")
    anonymous: dict[str, Any] = {}
    if anonymous_body is not None:
        enable_match = re.search(r"enable\s*=\s*(true|false)", anonymous_body)
        anonymous["enable"] = enable_match.group(1) == "true" if enable_match else None
        anonymous["permCeiling"] = _nix_array(anonymous_body, "permCeiling") or []
        anon_acls = _find_brace_block(anonymous_body, "acls")
        anonymous["acls"] = _parse_acl_entries(anon_acls) if anon_acls is not None else {}

    memberships_body = _find_brace_block(source, "memberships")
    if memberships_body is None:
        _fail("policy-invalid", "policy source is missing memberships")
    memberships: dict[str, list[str]] = {}
    for name, raw_values in re.findall(
        r"([A-Za-z_][A-Za-z0-9_]*)\s*=\s*\[([^\]]*)\]",
        memberships_body,
        re.S,
    ):
        memberships[name] = re.findall(r'"([^"]*)"', raw_values)

    overrides_body = _find_brace_block(source, "principalOverrides")
    overrides: dict[str, dict[str, dict[str, list[str]]]] = {}
    if overrides_body is not None:
        for principal, principal_body in _top_level_blocks(overrides_body).items():
            overrides[principal] = {"acls": _parse_acl_entries(principal_body)}

    return {
        "groups64": groups64,
        "roles": roles,
        "anonymous": anonymous,
        "memberships": memberships,
        "principalOverrides": overrides,
    }


def validate_policy_source(source: str, *, name: str = "pair_share") -> dict[str, Any]:
    """Validate canonical lab RBAC policy semantics (pair-share/team-deny)."""
    parsed = _parse_policy_source(source)
    code = "policy-invalid"
    groups64 = parsed["groups64"]
    for group, index in (("dev", 0), ("stooges", 1), ("pair_ab", 2), ("audit", 3)):
        _require(groups64.get(group) == index, code, f"groups64.{group} must be {index}")
    roles = parsed["roles"]
    for role in REQUIRED_POLICY_ROLES:
        _require(role in roles, code, f"missing required role: {role}")

    def acl(role: str, path: str) -> dict[str, list[str]]:
        acls = roles.get(role, {}).get("acls", {})
        _require(path in acls, code, f"role {role} is missing acl {path}")
        return acls[path]

    owner_larry_shared = acl("owner_larry", "/usr/larry/shared_ab").get("grant", [])
    for perm in ("walk", "read", "write", "append", "create", "remove", "stat", "wstat"):
        _require(perm in owner_larry_shared, code, f"owner_larry must have {perm} on shared_ab")
    owner_larry_private = acl("owner_larry", "/usr/larry/private").get("grant", [])
    _require("write" in owner_larry_private and "read" in owner_larry_private, code, "owner_larry must read/write private dir")

    pair_acl = acl("pair_ab", "/usr/larry/shared_ab").get("grant", [])
    for perm in ("walk", "read", "stat", "lease_read"):
        _require(perm in pair_acl, code, f"pair_ab role must grant {perm} on shared_ab")
    for forbidden in ("write", "append", "create", "remove", "wstat", "lease_write"):
        _require(forbidden not in pair_acl, code, f"pair_ab role must not grant {forbidden}")
    _require("walk" in acl("pair_ab", "/").get("grant", []), code, "pair_ab needs root walk")
    _require("walk" in acl("pair_ab", "/usr").get("grant", []), code, "pair_ab needs /usr walk")
    _require("walk" in acl("pair_ab", "/usr/larry").get("grant", []), code, "pair_ab needs /usr/larry walk")

    owner_moe = acl("owner_moe", "/usr/moe/collab").get("grant", [])
    _require("write" in owner_moe and "read" in owner_moe, code, "owner_moe must read/write collab")

    stooges_grant = acl("stooges", "/usr/moe/collab").get("grant", [])
    for perm in ("walk", "read", "write", "append", "create", "stat", "lease_read", "lease_write"):
        _require(perm in stooges_grant, code, f"stooges role must grant {perm} on /usr/moe/collab")

    overrides = parsed["principalOverrides"]
    _require("local:1002" in overrides, code, "missing explicit principal override for local:1002")
    curly_deny = overrides.get("local:1002", {}).get("acls", {}).get("/usr/moe/collab", {}).get("deny", [])
    for perm in ("write", "append", "create", "remove", "wstat"):
        _require(perm in curly_deny, code, f"Curly explicit deny must include {perm}")
    _require("local:1003" in overrides, code, "missing explicit principal override for local:1003")
    moe_deny = overrides.get("local:1003", {}).get("acls", {}).get("/usr/larry/shared_ab", {}).get("deny", [])
    _require("walk" in moe_deny, code, "Moe must have explicit deny walk on pair_ab")

    guest_public_usr = acl("guest_public", "/usr")
    _require("walk" in guest_public_usr.get("guardrailDeny", []), code, "guest_public must guardrailDeny /usr walk")
    _require("grant" not in guest_public_usr, code, "guest_public must not grant /usr")
    guest_public_pair = acl("guest_public", "/usr/larry/shared_ab")
    _require("walk" in guest_public_pair.get("guardrailDeny", []), code, "guest_public must guardrailDeny shared_ab walk")
    _require("grant" not in guest_public_pair, code, "guest_public must not grant shared_ab")
    public_grant = acl("guest_public", "/pub").get("grant", [])
    _require({"walk", "read", "stat"} <= set(public_grant), code, "guest_public must read /pub")

    anonymous = parsed["anonymous"]
    _require(anonymous.get("enable") is True, code, "anonymous must be enabled")
    _require({"walk", "read", "stat"} <= set(anonymous.get("permCeiling", [])), code, "anonymous permCeiling mismatch")
    anon_usr = anonymous.get("acls", {}).get("/usr", {})
    _require("walk" in anon_usr.get("guardrailDeny", []), code, "anonymous must guardrailDeny /usr walk")
    anon_pair = anonymous.get("acls", {}).get("/usr/larry/shared_ab", {})
    _require("walk" in anon_pair.get("guardrailDeny", []), code, "anonymous must guardrailDeny shared_ab walk")

    memberships = parsed["memberships"]
    pair_members = set(memberships.get("pair_ab", []))
    _require({"local:1001", "local:1002"} <= pair_members, code, "pair_ab membership must include Larry and Curly")
    _require("local:1003" not in pair_members and "local:1005" not in pair_members, code, "pair_ab must exclude Moe and Eve")
    stooges_members = set(memberships.get("stooges", []))
    _require({"local:1001", "local:1002", "local:1003"} <= stooges_members, code, "stooges membership must include Larry, Curly, Moe")
    _require("local:1005" not in stooges_members, code, "stooges must exclude Eve")
    _require("local:1001" in memberships.get("owner_larry", []), code, "owner_larry membership mismatch")
    _require("local:1003" in memberships.get("owner_moe", []), code, "owner_moe membership mismatch")
    guest_members = set(memberships.get("guest_public", []))
    _require(guest_members == {"local:1005"}, code, "guest_public membership must be Eve only")
    _require("local:1001" in memberships.get("rbac_admin", []), code, "rbac_admin membership mismatch")
    admin_grant = acl("rbac_admin", "/adm/ctl").get("grant", [])
    _require({"walk", "read", "write", "stat"} <= set(admin_grant), code, "rbac_admin /adm/ctl grant mismatch")

    return {
        "name": name,
        "roles": sorted(roles.keys()),
        "groups64": groups64,
        "memberships": {k: list(v) for k, v in memberships.items()},
    }


# ---------------------------------------------------------------------------
# Persona/group/cert/image-role/topology/relay validators
# ---------------------------------------------------------------------------


def validate_groups(data: dict[str, Any]) -> dict[str, Any]:
    code = "groups-invalid"
    _require(data.get("schemaVersion") == FIXTURES_COMMON_VERSION, code, "schemaVersion mismatch")
    groups = data.get("groups")
    _require(isinstance(groups, dict), code, "groups must be an object")
    masks: set[int] = set()
    for name, expected_mask in REQUIRED_GROUPS.items():
        _require(name in groups, code, f"missing canonical group: {name}")
        meta = groups[name]
        _require(isinstance(meta, dict), code, f"group {name} must be an object")
        mask = _parse_mask(meta.get("mask"), code, f"groups.{name}.mask")
        _require(mask == expected_mask, code, f"group {name} mask must be {expected_mask:#06x}, got {mask:#06x}")
        bit = meta.get("bit")
        _require(isinstance(bit, int) and not isinstance(bit, bool), code, f"group {name} bit must be int")
        _require(bit == expected_mask.bit_length() - 1, code, f"group {name} bit index mismatch")
        _require(mask == (1 << bit), code, f"group {name} mask does not match bit {bit}")
        _require(mask not in masks, code, f"group mask collision at {mask:#06x}")
        masks.add(mask)
    _require(groups["pair_lm"].get("dynamic") is True, code, "pair_lm must be marked dynamic")
    dynamic = data.get("dynamicAllocation")
    _require(isinstance(dynamic, dict), code, "dynamicAllocation must be an object")
    _require(dynamic.get("group") == "pair_lm", code, "dynamicAllocation.group must be pair_lm")
    _require(_parse_mask(dynamic.get("mask"), code, "dynamicAllocation.mask") == 0x0040, code, "pair_lm dynamic mask must be 0x0040")
    _require(_parse_mask(dynamic.get("pairAbMask"), code, "dynamicAllocation.pairAbMask") == 0x0004, code, "pair_ab must remain 0x0004")
    _require(dynamic.get("replacementSerials") == {"larry": 201, "moe": 203}, code, "pair_lm replacement serials mismatch")
    _require(dynamic.get("revokesOldSerials") is True, code, "pair_lm must revoke old serials")
    _require(dynamic.get("grantsAccessTo") == ["larry", "moe"], code, "pair_lm grants must be larry and moe")
    _require("curly" in dynamic.get("excludes", []) and "eve" in dynamic.get("excludes", []), code, "pair_lm must exclude curly and eve")

    retired = data.get("retiredVariants")
    _require(isinstance(retired, list), code, "retiredVariants must be a list")
    retired_by_id = {}
    for entry in retired:
        _require(isinstance(entry, dict) and isinstance(entry.get("id"), str), code, "retiredVariants entry malformed")
        retired_by_id[entry["id"]] = entry
        _require(entry.get("present") is False, code, f"retired variant {entry['id']} must be explicitly absent")
    _require(RETIRED_GROUP_VARIANTS <= set(retired_by_id), code, "missing retired variant records")
    return data


def _validate_certs(certs: dict[str, Any], personas: dict[str, Any]) -> None:
    code = "certs-invalid"
    _require(certs.get("schemaVersion") == FIXTURES_COMMON_VERSION, code, "schemaVersion mismatch")
    authorities = certs.get("authorities")
    _require(isinstance(authorities, dict), code, "authorities must be an object")
    lab = authorities.get("lab.r9")
    partner = authorities.get("partner.r9")
    _require(isinstance(lab, dict) and lab.get("kid") == 1, code, "lab.r9 authority kid must be 1")
    _require(lab.get("root") == "glenda" and lab.get("domain") == "lab.r9", code, "lab.r9 authority root/domain mismatch")
    _require(isinstance(partner, dict) and partner.get("kid") == 1, code, "partner.r9 authority kid must be 1")
    _require(partner.get("scheme") == "FROST" and partner.get("threshold") == 2 and partner.get("participants") == 3, code, "partner.r9 must be 2-of-3 FROST")
    _require(partner.get("providerSlot") == 1, code, "partner.r9 providerSlot must be 1")
    _require("16" in partner.get("claimRoleMap", {}), code, "partner.r9 claimRoleMap must map claim 16")

    certificates = certs.get("certificates")
    _require(isinstance(certificates, list), code, "certificates must be a list")
    cert_by_name: dict[str, dict[str, Any]] = {}
    for cert in certificates:
        _require(isinstance(cert, dict) and isinstance(cert.get("name"), str), code, "certificate entry malformed")
        name = cert["name"]
        _require(name not in cert_by_name, code, f"duplicate certificate for {name}")
        cert_by_name[name] = cert
    persona_entries = personas.get("personas", {})
    _require(set(cert_by_name.keys()) == set(persona_entries.keys()), code, "certificate names must match personas")
    for name, persona in persona_entries.items():
        cert = cert_by_name[name]
        for field in ("domain", "uid", "groupsMask", "node"):
            _require(cert.get(field) == persona.get(field) or (field == "node" and cert.get("node") == persona.get("primaryNode")), code, f"certificate {name}.{field} mismatch")
        _require(cert.get("uid") == persona.get("uid"), code, f"certificate {name}.uid mismatch")
        _require(cert.get("groupsMask") == persona.get("groupsMask"), code, f"certificate {name}.groupsMask mismatch")
        _require(cert.get("node") == persona.get("primaryNode"), code, f"certificate {name}.node mismatch")
        _require(cert.get("kid") == authorities[persona["domain"]]["kid"], code, f"certificate {name}.kid mismatch")
        _require(cert.get("serial") == persona.get("certSerial"), code, f"certificate {name}.serial mismatch")
        _require(cert.get("flags") == persona.get("flags"), code, f"certificate {name}.flags mismatch")
        for key in ("name", "domain", "kid", "uid", "groupsMask", "serial", "flags", "node"):
            _require(key in cert, code, f"certificate {name} missing metadata field {key}")


def validate_personas(
    personas: dict[str, Any],
    groups: dict[str, Any],
    certs: dict[str, Any],
) -> dict[str, Any]:
    code = "personas-invalid"
    _require(personas.get("schemaVersion") == FIXTURES_COMMON_VERSION, code, "schemaVersion mismatch")
    entries = personas.get("personas")
    _require(isinstance(entries, dict), code, "personas must be an object")
    groups_by_name = groups.get("groups", {})
    group_masks = {
        name: _parse_mask(meta.get("mask"), "groups-invalid", f"groups.{name}.mask")
        for name, meta in groups_by_name.items()
    }
    expected_masks = {
        "glenda": "0xffffffffffffffff",
        "larry": "0x0000000000000005",
        "curly": "0x0000000000000005",
        "moe": "0x0000000000000003",
        "bob": "0x0000000000000008",
        "eve": "0x0000000000000000",
        "dan": "0x000000000000002f",
        "alice": "0x0000000000000010",
    }
    for name, uid in REQUIRED_PERSONAS.items():
        _require(name in entries, code, f"missing canonical persona: {name}")
        persona = entries[name]
        _require(persona.get("uid") == uid, code, f"persona {name} uid must be {uid}")
        domain = "partner.r9" if name == "alice" else "lab.r9"
        _require(persona.get("domain") == domain, code, f"persona {name} domain must be {domain}")
        mask = _parse_mask(persona.get("groupsMask"), code, f"personas.{name}.groupsMask")
        _require(mask == _parse_mask(expected_masks[name], code, f"expected {name} mask"), code, f"persona {name} groupsMask locked value mismatch")
        listed_groups = persona.get("groups")
        _require(isinstance(listed_groups, list) and all(g in group_masks for g in listed_groups), code, f"persona {name} has unknown group")
        if name == "glenda":
            _require(mask == (1 << 64) - 1, code, "glenda must hold all group bits")
            _require(set(listed_groups) == set(group_masks.keys()), code, "glenda groups list must cover registry")
        else:
            computed = 0
            for group in listed_groups:
                computed |= group_masks[group]
            _require(computed == mask, code, f"persona {name} groups list/mask disagree")
        _require(persona.get("primaryNode") == PERSONA_NODES[name], code, f"persona {name} primaryNode must be {PERSONA_NODES[name]}")
    _require(entries["larry"].get("additionalNodes") == ["term01"], code, "larry additionalNodes must be term01")
    _require(entries["moe"].get("additionalNodes") == ["term02"], code, "moe additionalNodes must be term02")
    _require(entries["dan"].get("additionalNodes") == ["cpu01"], code, "dan additionalNodes must be cpu01")
    _require("AUTHORITY" in entries["dan"].get("flags", []), code, "dan must be AUTHORITY")
    _require("AUTHORITY" in entries["glenda"].get("flags", []), code, "glenda must be AUTHORITY")
    _require(entries["alice"].get("providerSlot") == 1 and entries["alice"].get("claims") == "0x10", code, "alice federation metadata mismatch")
    _require(entries["glenda"].get("certSerial") is None, code, "glenda root certSerial must be null")
    expected_serials = {"larry": 101, "curly": 102, "moe": 103, "bob": 104, "eve": 105, "dan": 106, "alice": 2101}
    for name, serial in expected_serials.items():
        _require(entries[name].get("certSerial") == serial, code, f"persona {name} certSerial must be {serial}")
    persona_nodes = personas.get("personaNodes")
    _require(persona_nodes == PERSONA_NODES, code, "personaNodes mapping mismatch")
    _require(personas.get("terminalPersonas") == {"term01": "larry", "term02": "moe"}, code, "terminalPersonas mapping mismatch")
    _require(personas.get("unregisteredLocalUid") == 9999, code, "unregisteredLocalUid must be 9999")
    _require(personas.get("anonymousUid") == 4294967295, code, "anonymousUid must be 0xffffffff")
    _validate_certs(certs, personas)
    return personas


def validate_image_roles(data: dict[str, Any], registry: dict[str, Any] | None = None) -> dict[str, Any]:
    code = "image-roles-invalid"
    _require(data.get("schemaVersion") == FIXTURES_COMMON_VERSION, code, "schemaVersion mismatch")
    required_caps = data.get("requiredCapabilities")
    _require(required_caps == REQUIRED_IMAGE_CAPABILITIES, code, "requiredCapabilities mismatch")
    settings = data.get("requiredServiceSettings")
    _require(isinstance(settings, dict) and settings.get("services.ccAgent.enable") == "always", code, 'requiredServiceSettings must include services.ccAgent.enable = "always"')
    writable = data.get("requiredWritablePaths")
    _require(isinstance(writable, list) and "/tmp" in writable, code, "requiredWritablePaths must include /tmp")
    roles = data.get("roles")
    _require(isinstance(roles, dict), code, "roles must be an object")
    _require(set(roles.keys()) == set(REQUIRED_IMAGE_ROLES), code, "roles must match canonical registry imageRoles names")
    for role, meta in roles.items():
        _require(isinstance(meta, dict), code, f"role {role} must be an object")
        caps = meta.get("capabilities")
        _require(isinstance(caps, list) and set(REQUIRED_IMAGE_CAPABILITIES) <= set(caps), code, f"role {role} missing required capabilities")
        services = meta.get("services")
        _require(isinstance(services, list) and "ccAgent" in services, code, f"role {role} must include ccAgent service")
        packages = meta.get("packages")
        _require(isinstance(packages, list) and packages and all(isinstance(p, str) and p for p in packages), code, f"role {role} packages invalid")
        _require(isinstance(meta.get("description"), str) and meta.get("description"), code, f"role {role} description missing")
    node_roles = data.get("nodeRoleMap")
    _require(isinstance(node_roles, dict), code, "nodeRoleMap must be an object")
    for node, role in node_roles.items():
        _require(isinstance(node, str) and node, code, "nodeRoleMap node must be nonempty string")
        _require(role in roles, code, f"nodeRoleMap[{node}] unknown role {role!r}")
    if registry is not None:
        reg_roles = registry.get("imageRoles") if isinstance(registry, dict) and "imageRoles" in registry else registry
        _require(isinstance(reg_roles, dict), "registry-mismatch", "registry imageRoles must be an object")
        _require(set(reg_roles.keys()) == set(roles.keys()), "registry-mismatch", "role names differ from registry imageRoles")
        for role, meta in roles.items():
            reg_meta = reg_roles[role]
            for field in ("capabilities", "services", "packages", "description"):
                _require(meta.get(field) == reg_meta.get(field), "registry-mismatch", f"role {role}.{field} differs from registry")
    return data


def validate_topologies(
    data: dict[str, Any],
    *,
    canonical_nodes: list[str] | None = None,
    compatibility12: list[str] | None = None,
) -> dict[str, Any]:
    code = "topology-invalid"
    _require(data.get("schemaVersion") == FIXTURES_COMMON_VERSION, code, "schemaVersion mismatch")
    canonical = data.get("canonicalNodes")
    compat = data.get("compatibility12Profile")
    _require(isinstance(canonical, list) and canonical and all(isinstance(n, str) and n for n in canonical), code, "canonicalNodes must be nonempty strings")
    _require(len(set(canonical)) == len(canonical), code, "canonicalNodes must be unique")
    _require(isinstance(compat, list) and all(isinstance(n, str) and n for n in compat), code, "compatibility12Profile must be list")
    expected_compat = [n for n in canonical if n != "term02"]
    _require(compat == expected_compat, code, "compatibility12Profile must equal canonical nodes without term02")
    if canonical_nodes is not None:
        _require(canonical == list(canonical_nodes), code, "canonicalNodes differ from expected/registry canonical node list")
    if compatibility12 is not None:
        _require(compat == list(compatibility12), code, "compatibility12Profile differs from expected/registry profile")
    profiles = data.get("profiles")
    _require(isinstance(profiles, dict), code, "profiles must be an object")
    for required in ("single", "mesh-13", "mesh-12", "relay-4"):
        _require(required in profiles, code, f"missing topology profile: {required}")
    mesh13 = profiles["mesh-13"]
    _require(mesh13.get("nodes") == canonical, code, "mesh-13 nodes must equal canonicalNodes")
    _require(mesh13.get("launchOnlyRequired") is True, code, "mesh-13 must be launchOnlyRequired")
    mesh12 = profiles["mesh-12"]
    _require(mesh12.get("nodes") == compat, code, "mesh-12 nodes must equal compatibility12Profile")
    _require(mesh12.get("omittedNodes") == ["term02"], code, "mesh-12 omittedNodes must be term02")
    single = profiles["single"]
    _require(isinstance(single.get("nodes"), list) and single["nodes"] and set(single["nodes"]) <= set(canonical), code, "single profile nodes invalid")
    relay = profiles["relay-4"]
    letters = relay.get("letters")
    _require(isinstance(letters, dict) and set(letters.keys()) == {"A", "B", "C", "D"}, code, "relay-4 letters must be A-D")
    chain = relay.get("chain")
    _require(isinstance(chain, list) and len(chain) == 4, code, "relay-4 chain must have four nodes")
    _require(chain == [letters["A"], letters["B"], letters["C"], letters["D"]], code, "relay-4 chain must follow A-B-C-D")
    _require(relay.get("nodes") == chain, code, "relay-4 nodes must equal chain")
    _require(len(set(chain)) == 4 and set(chain) <= set(canonical), code, "relay-4 nodes must be unique canonical nodes")
    edges = relay.get("edges")
    expected_edges = [[chain[0], chain[1]], [chain[1], chain[2]], [chain[2], chain[3]]]
    _require(edges == expected_edges, code, "relay-4 edges must form a linear A-B-C-D chain")
    _require(relay.get("emitter") == chain[0], code, "relay-4 emitter must be node A")
    _require(relay.get("initialHopLimit") == 3, code, "relay-4 initialHopLimit must be 3")
    _require(relay.get("duplicateDropAt") == chain[2], code, "relay-4 duplicateDropAt must be node C")
    return data


def validate_discovery_relay(relay: dict[str, Any]) -> dict[str, Any]:
    code = "relay-fixture-invalid"
    _require(relay.get("schemaVersion") == FIXTURES_COMMON_VERSION, code, "schemaVersion mismatch")
    _require(relay.get("experimentId") == "disc.relay-flood", code, "experimentId must be disc.relay-flood")
    _require(relay.get("topology") == "relay-4", code, "topology must be relay-4")
    roles = relay.get("roles")
    _require(isinstance(roles, dict) and set(roles.keys()) == {"A", "B", "C", "D"}, code, "relay roles must be A-D")
    chain = relay.get("chain")
    expected_chain = [roles["A"], roles["B"], roles["C"], roles["D"]]
    _require(chain == expected_chain, code, "relay chain must be A-B-C-D")
    _require(chain == CANONICAL_RELAY_CHAIN, code, "relay fixture chain must be cpu01..cpu04")
    _require(relay.get("edges") == [[chain[0], chain[1]], [chain[1], chain[2]], [chain[2], chain[3]]], code, "relay edges must be linear A-B-C-D")
    beacon = relay.get("beacon", {})
    _require(beacon.get("emitter") == chain[0] and beacon.get("emitterRole") == "A", code, "beacon emitter must be node A cpu01")
    _require(beacon.get("multicastGroup") == "239.9.9.9!9999", code, "multicast group mismatch")
    _require(beacon.get("ttl") == 2, code, "multicast TTL must be 2")
    _require(beacon.get("initialHopLimit") == 3, code, "initial hop_limit must be 3")
    _require(beacon.get("wireSizeBytes") == 208 and beacon.get("tbsSizeBytes") == 144, code, "MeshBeaconV1 sizes must be 208/144 bytes")
    _require(beacon.get("hopLimitFieldOffset") == 94, code, "hop_limit offset must be 94")
    _require(beacon.get("hopLimitDecrementPerRelay") == 1 and beacon.get("dropAtZero") is True, code, "hop-limit decrement/drop rule mismatch")
    relay_rules = relay.get("relay", {})
    _require(relay_rules.get("duplicateSuppression") is True, code, "duplicateSuppression must be enabled")
    _require(relay_rules.get("duplicateWindowSec") == 60, code, "duplicateWindowSec must be 60")
    _require(relay_rules.get("duplicateKey") == ["node_id", "nonce"], code, "duplicate key must be (node_id, nonce)")
    _require(relay_rules.get("loopPrevention") is True, code, "loopPrevention must be enabled")
    _require(relay_rules.get("rateLimitPerEmitter") is True, code, "rateLimitPerEmitter must be enabled")
    _require(relay_rules.get("forwardsOnZeroHopLimit") is False, code, "relay must not forward at zero hop limit")
    expected = relay.get("expected", {})
    _require(expected.get("receivers") == chain[1:], code, "expected receivers must be B, C, D")
    _require(expected.get("duplicateDropAt") == chain[2], code, "duplicate beacon must drop at node C")
    _require(expected.get("noLoops") is True, code, "expected.noLoops must be true")
    _require(expected.get("hopLimitExhaustedAt") == chain[3], code, "hop limit must exhaust at node D")
    _require(expected.get("droppedForwardAtZero") == [chain[3]], code, "node D must not forward at hop_limit zero")
    group_acl = relay.get("groupAcl", {})
    _require(group_acl.get("requiredGroup") == "pair_ab", code, "group ACL must require pair_ab")
    _require(_parse_mask(group_acl.get("requiredGroupMask"), code, "groupAcl.requiredGroupMask") == 0x0004, code, "group ACL mask must be 0x0004")
    _require(group_acl.get("expectedError") == "Eperm", code, "group ACL expected error must be Eperm")
    return relay


def validate_policy_fixtures(root: str | Path | None = None) -> dict[str, Any]:
    summaries: dict[str, Any] = {}
    for key in POLICY_FILES:
        source = load_policy_source(key, root)
        summaries[key] = validate_policy_source(source, name=key)
    relay = load_discovery_relay(root)
    validate_discovery_relay(relay)
    return {"policies": summaries, "discoveryRelay": relay["experimentId"]}


def validate_all(root: str | Path | None = None) -> dict[str, Any]:
    base = _resolve_root(root)
    manifest = verify_manifest(base)
    personas = load_personas(base)
    groups = load_groups(base)
    certs = load_certs(base)
    image_roles = load_image_roles(base)
    topologies = load_topologies(base)

    validate_groups(groups)
    validate_personas(personas, groups, certs)
    validate_image_roles(image_roles)
    validate_topologies(topologies)
    policies = validate_policy_fixtures(base)

    canonical = set(topologies["canonicalNodes"])
    _require(set(image_roles.get("nodeRoleMap", {}).keys()) == canonical, "image-roles-invalid", "nodeRoleMap must cover canonical nodes")
    for name, persona in personas["personas"].items():
        nodes = [persona.get("primaryNode"), *persona.get("additionalNodes", [])]
        for node in nodes:
            _require(node in canonical, "personas-invalid", f"persona {name} references unknown node {node!r}")
    for node in personas.get("terminalPersonas", {}):
        _require(node in canonical, "personas-invalid", f"terminal persona node {node!r} not canonical")
    return {
        "schemaVersion": FIXTURES_COMMON_VERSION,
        "manifestFiles": len(manifest["files"]),
        "personas": len(personas["personas"]),
        "imageRoles": len(image_roles["roles"]),
        "topologies": sorted(topologies["profiles"].keys()),
        "policies": sorted(policies["policies"].keys()),
        "discoveryRelay": policies["discoveryRelay"],
    }


def cross_check_registry(registry_json: dict[str, Any], root: str | Path | None = None) -> dict[str, Any]:
    """Compare fixture metadata against parsed `nix eval --json registry.nix`."""
    if not isinstance(registry_json, dict):
        _fail("registry-mismatch", "registry JSON must be an object")
    validate_all(root)
    topologies = load_topologies(root)
    image_roles = load_image_roles(root)
    canonical = registry_json.get("canonicalNodes")
    compatibility = registry_json.get("compatibility12Profile")
    if canonical != topologies["canonicalNodes"]:
        _fail("registry-mismatch", "fixture topology canonicalNodes differ from registry.nix")
    if compatibility != topologies["compatibility12Profile"]:
        _fail("registry-mismatch", "fixture topology compatibility12Profile differs from registry.nix")
    profiles = registry_json.get("topologyProfiles")
    if not isinstance(profiles, dict):
        _fail("registry-mismatch", "registry topologyProfiles missing")
    for name in ("single", "mesh-13", "mesh-12", "relay-4"):
        if name not in profiles:
            _fail("registry-mismatch", f"registry missing topology profile {name}")
    validate_image_roles(image_roles, registry_json)
    return {
        "canonicalNodes": len(canonical),
        "compatibility12": len(compatibility),
        "imageRoles": len(image_roles["roles"]),
    }
