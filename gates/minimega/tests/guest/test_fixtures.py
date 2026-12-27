#!/usr/bin/env python3
"""Offline host tests for minimega.fixtures.common.v1 (gates/minimega/fixtures/common/).

Stdlib only. Run from the repository root:
    python3 gates/minimega/tests/guest/test_fixtures.py

The canonical node/role expectations are embedded so the test passes fully
offline. Set MINIMEGA_CHECK_NIX=1 (or MINIMEGA_REGISTRY_JSON=<path>) to also
cross-check against `nix eval --json --file gates/minimega/registry.nix`.
"""

from __future__ import annotations

import copy
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

TEST_DIR = Path(__file__).resolve().parent
MINIMEGA_DIR = TEST_DIR.parents[1]
REPO_ROOT = TEST_DIR.parents[3]
sys.path.insert(0, str(MINIMEGA_DIR))

from fixtures.common import api as fixtures  # noqa: E402

FAILURES: list[str] = []
CHECKS = 0


def check(condition: bool, message: str) -> None:
    global CHECKS
    CHECKS += 1
    if not condition:
        FAILURES.append(message)


def expect_fixture_error(fn, code: str, *, label: str, contains: str | None = None) -> None:
    try:
        fn()
    except fixtures.FixtureError as exc:
        check(exc.code == code, f"{label}: expected code {code}, got {exc.code} ({exc.message})")
        if contains is not None:
            check(contains in exc.message, f"{label}: message missing {contains!r}: {exc.message!r}")
    except Exception as exc:  # noqa: BLE001
        check(False, f"{label}: expected FixtureError({code}), got {type(exc).__name__}: {exc}")
    else:
        check(False, f"{label}: expected FixtureError({code}) but no error was raised")


def assert_valid(label: str, fn) -> None:
    try:
        fn()
        check(True, f"{label}: valid case did not raise")
    except Exception as exc:  # noqa: BLE001
        check(False, f"{label}: unexpected {type(exc).__name__}: {exc}")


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
ROLE_NAMES = {
    "minimega-control",
    "minimega-da",
    "minimega-fossil",
    "minimega-venti",
    "minimega-cpu",
    "minimega-gpu",
    "minimega-term",
}


def _copy_common(dst: Path) -> Path:
    shutil.copytree(fixtures.COMMON_DIR, dst)
    return dst


def test_manifest_hashes_and_tamper() -> None:
    manifest = fixtures.verify_manifest()
    check(manifest.get("schemaVersion") == fixtures.FIXTURES_COMMON_VERSION, "manifest schemaVersion")
    files = manifest.get("files", [])
    check(isinstance(files, list) and len(files) >= 8, "manifest lists fixture files")
    listed = {entry["path"]: entry for entry in files}
    for expected_rel in (
        "data/personas.json",
        "data/groups.json",
        "data/certs.json",
        "data/image_roles.json",
        "data/topologies.json",
        "data/policies/pair_share.nix",
        "data/policies/team_explicit_deny.nix",
        "data/policies/discovery_relay.json",
        "examples/pair_share_guest.rc",
        "examples/relay_flood_guest.rc",
    ):
        check(expected_rel in listed, f"manifest includes {expected_rel}")
        if expected_rel in listed:
            raw = (fixtures.COMMON_DIR / expected_rel).read_bytes()
            check(hashlib.sha256(raw).hexdigest() == listed[expected_rel]["sha256"].lower(), f"manifest hash matches {expected_rel}")
            check(len(raw) == listed[expected_rel].get("bytes"), f"manifest bytes matches {expected_rel}")
    check(fixtures.load_manifest().get("schemaVersion") == fixtures.FIXTURES_COMMON_VERSION, "load_manifest returns manifest")

    with tempfile.TemporaryDirectory(prefix="mm-fixtures-test-") as tmp:
        base = Path(tmp)

        tampered = _copy_common(base / "tampered")
        target = tampered / "data" / "personas.json"
        target.write_bytes(target.read_bytes() + b"\n")
        expect_fixture_error(
            lambda: fixtures.verify_manifest(tampered),
            "manifest-hash-mismatch",
            label="tamper data hash detection",
        )
        expect_fixture_error(
            lambda: fixtures.load_personas(tampered),
            "manifest-hash-mismatch",
            label="loader verifies manifest before reading",
        )

        missing = _copy_common(base / "missing")
        (missing / "data" / "groups.json").unlink()
        expect_fixture_error(
            lambda: fixtures.verify_manifest(missing),
            "manifest-missing-file",
            label="missing fixture file",
        )

        extra = _copy_common(base / "extra")
        (extra / "data" / "rogue.json").write_text("{}\n", encoding="utf-8")
        expect_fixture_error(
            lambda: fixtures.verify_manifest(extra),
            "manifest-unlisted-file",
            label="unlisted fixture file",
        )

        bad_version = _copy_common(base / "bad-version")
        mpath = bad_version / "manifest.json"
        raw_manifest = json.loads(mpath.read_text(encoding="utf-8"))
        raw_manifest["schemaVersion"] = "minimega.fixtures.common.v0"
        mpath.write_text(json.dumps(raw_manifest), encoding="utf-8")
        expect_fixture_error(
            lambda: fixtures.verify_manifest(bad_version),
            "invalid-manifest",
            label="manifest version mismatch",
        )

        bad_size = _copy_common(base / "bad-size")
        mpath = bad_size / "manifest.json"
        raw_manifest = json.loads(mpath.read_text(encoding="utf-8"))
        for entry in raw_manifest["files"]:
            if entry["path"] == "data/personas.json":
                entry["bytes"] = entry["bytes"] + 1
        mpath.write_text(json.dumps(raw_manifest), encoding="utf-8")
        expect_fixture_error(
            lambda: fixtures.verify_manifest(bad_size),
            "manifest-size-mismatch",
            label="manifest byte-count mismatch",
        )

        example_tampered = _copy_common(base / "example-tampered")
        epath = example_tampered / "examples" / "pair_share_guest.rc"
        epath.write_bytes(epath.read_bytes() + b"\n")
        expect_fixture_error(
            lambda: fixtures.verify_manifest(example_tampered),
            "manifest-hash-mismatch",
            label="example hash tamper detection",
        )

        bad_json = _copy_common(base / "bad-json")
        target = bad_json / "data" / "topologies.json"
        target.write_text("{not json", encoding="utf-8")
        raw_manifest = json.loads((bad_json / "manifest.json").read_text(encoding="utf-8"))
        data = target.read_bytes()
        for entry in raw_manifest["files"]:
            if entry["path"] == "data/topologies.json":
                entry["sha256"] = hashlib.sha256(data).hexdigest()
                entry["bytes"] = len(data)
        (bad_json / "manifest.json").write_text(json.dumps(raw_manifest), encoding="utf-8")
        expect_fixture_error(
            lambda: fixtures.load_topologies(bad_json),
            "invalid-fixture-json",
            label="invalid fixture JSON",
        )


def test_personas_groups_certs_locked() -> None:
    personas = fixtures.load_personas()
    groups = fixtures.load_groups()
    certs = fixtures.load_certs()
    assert_valid("validate_groups", lambda: fixtures.validate_groups(groups))
    assert_valid("validate_personas", lambda: fixtures.validate_personas(personas, groups, certs))

    entries = personas["personas"]
    expected = {
        "glenda": (1000, "lab.r9", 0xFFFFFFFFFFFFFFFF, "da01", None),
        "larry": (1001, "lab.r9", 0x0005, "cpu01", 101),
        "curly": (1002, "lab.r9", 0x0005, "cpu02", 102),
        "moe": (1003, "lab.r9", 0x0003, "cpu03", 103),
        "bob": (1004, "lab.r9", 0x0008, "cpu04", 104),
        "eve": (1005, "lab.r9", 0x0000, "cpu05", 105),
        "dan": (1006, "lab.r9", 0x002F, "da01", 106),
        "alice": (2001, "partner.r9", 0x0010, "cpu06", 2101),
    }
    for name in ("glenda", "larry", "curly", "moe", "bob", "eve", "dan", "alice"):
        uid, domain, mask, node, serial = expected[name]
        persona = entries[name]
        check(persona["uid"] == uid, f"persona {name} uid {uid}")
        check(persona["domain"] == domain, f"persona {name} domain {domain}")
        check(int(persona["groupsMask"], 16) == mask, f"persona {name} groupsMask {mask:#x}")
        check(persona["primaryNode"] == node, f"persona {name} primaryNode {node}")
        check(persona["certSerial"] == serial, f"persona {name} certSerial {serial}")
    check(entries["larry"]["groups"] == ["dev", "pair_ab"], "larry groups dev|pair_ab")
    check(entries["curly"]["groups"] == ["dev", "pair_ab"], "curly groups dev|pair_ab")
    check(entries["moe"]["groups"] == ["dev", "stooges"], "moe groups dev|stooges")
    check(entries["bob"]["groups"] == ["audit"], "bob groups audit")
    check(entries["eve"]["groups"] == [], "eve has zero group bits")
    check(set(entries["dan"]["groups"]) == {"dev", "stooges", "pair_ab", "audit", "secops"}, "dan groups set")
    check("AUTHORITY" in entries["dan"]["flags"] and "AUTHORITY" in entries["glenda"]["flags"], "dan/glenda authority flags")
    check(entries["larry"]["additionalNodes"] == ["term01"], "larry extra node term01")
    check(entries["moe"]["additionalNodes"] == ["term02"], "moe extra node term02")
    check(entries["alice"]["providerSlot"] == 1 and entries["alice"]["claims"] == "0x10", "alice partner metadata")
    check(personas["personaNodes"] == PERSONA_NODES, "personaNodes canonical mapping")
    check(personas["terminalPersonas"] == {"term01": "larry", "term02": "moe"}, "term01/term02 persona mapping")
    check(personas["unregisteredLocalUid"] == 9999, "unregistered local UID 9999")

    group_entries = groups["groups"]
    expected_masks = {
        "dev": 0x0001,
        "stooges": 0x0002,
        "pair_ab": 0x0004,
        "audit": 0x0008,
        "archive": 0x0010,
        "secops": 0x0020,
        "pair_lm": 0x0040,
    }
    for group, mask in expected_masks.items():
        check(group in group_entries, f"group {group} present")
        check(int(group_entries[group]["mask"], 16) == mask, f"group {group} mask {mask:#06x}")
        check(group_entries[group]["bit"] == mask.bit_length() - 1, f"group {group} bit index")
    check(len({int(meta["mask"], 16) for meta in group_entries.values()}) == len(group_entries), "group masks unique")
    check(group_entries["pair_ab"]["mask"] == "0x0004", "pair_ab locked to 0x0004")
    check(group_entries["pair_lm"]["mask"] == "0x0040", "pair_lm corrected to 0x0040")
    check(group_entries["pair_lm"].get("dynamic") is True, "pair_lm dynamic marker")
    dynamic = groups["dynamicAllocation"]
    check(dynamic["mask"] == "0x0040" and dynamic["pairAbMask"] == "0x0004", "dynamic allocation masks")
    check(dynamic["replacementSerials"] == {"larry": 201, "moe": 203}, "dynamic replacement serials")
    retired = {entry["id"]: entry for entry in groups["retiredVariants"]}
    check(retired["symmetric-curly-team-write"]["present"] is False, "old symmetric Curly-write team variant absent")
    check(retired["dynamic-pair-lm-0x0004"]["present"] is False, "old pair_lm 0x0004 variant absent")
    check(all(entry["present"] is False for entry in retired.values()), "all retired variants absent")

    authorities = certs["authorities"]
    check(authorities["lab.r9"]["kid"] == 1 and authorities["lab.r9"]["root"] == "glenda", "lab.r9 authority metadata")
    check(
        authorities["partner.r9"]["kid"] == 1
        and authorities["partner.r9"]["scheme"] == "FROST"
        and authorities["partner.r9"]["threshold"] == 2
        and authorities["partner.r9"]["participants"] == 3,
        "partner.r9 FROST authority metadata",
    )
    cert_entries = {entry["name"]: entry for entry in certs["certificates"]}
    check(set(cert_entries.keys()) == set(entries.keys()), "cert metadata covers personas")
    for name, uid, domain, mask, node, serial in (
        ("larry", 1001, "lab.r9", 0x5, "cpu01", 101),
        ("curly", 1002, "lab.r9", 0x5, "cpu02", 102),
        ("moe", 1003, "lab.r9", 0x3, "cpu03", 103),
        ("bob", 1004, "lab.r9", 0x8, "cpu04", 104),
        ("eve", 1005, "lab.r9", 0x0, "cpu05", 105),
        ("dan", 1006, "lab.r9", 0x2F, "da01", 106),
        ("alice", 2001, "partner.r9", 0x10, "cpu06", 2101),
    ):
        cert = cert_entries[name]
        check(cert["uid"] == uid, f"cert {name} uid")
        check(cert["domain"] == domain and cert["kid"] == 1, f"cert {name} domain/kid")
        check(int(cert["groupsMask"], 16) == mask, f"cert {name} groupsMask")
        check(cert["serial"] == serial and cert["node"] == node, f"cert {name} serial/node")
        for key in ("name", "domain", "kid", "uid", "groupsMask", "serial", "flags", "node"):
            check(key in cert, f"cert {name} metadata key {key}")
    check(cert_entries["glenda"]["serial"] is None and "AUTHORITY" in cert_entries["glenda"]["flags"], "glenda root metadata")
    check(cert_entries["dan"]["flags"] == ["NODE", "USER", "AUTHORITY"], "dan cert flags")
    check(cert_entries["alice"]["providerSlot"] == 1, "alice cert provider slot")

    # Negative validator checks in-memory.
    bad_groups = copy.deepcopy(groups)
    bad_groups["groups"]["pair_lm"]["mask"] = "0x0004"
    expect_fixture_error(lambda: fixtures.validate_groups(bad_groups), "groups-invalid", label="pair_lm 0x0004 rejected")
    bad_groups = copy.deepcopy(groups)
    bad_groups["retiredVariants"][0]["present"] = True
    expect_fixture_error(lambda: fixtures.validate_groups(bad_groups), "groups-invalid", label="retired variant present rejected")
    bad_personas = copy.deepcopy(personas)
    bad_personas["personas"]["larry"]["uid"] = 1999
    expect_fixture_error(
        lambda: fixtures.validate_personas(bad_personas, groups, certs),
        "personas-invalid",
        label="wrong persona UID rejected",
    )
    bad_personas = copy.deepcopy(personas)
    bad_personas["personas"]["curly"]["groupsMask"] = "0x0001"
    expect_fixture_error(
        lambda: fixtures.validate_personas(bad_personas, groups, certs),
        "personas-invalid",
        label="persona mask/groups mismatch rejected",
    )
    bad_certs = copy.deepcopy(certs)
    bad_certs["certificates"][1]["serial"] = 999
    expect_fixture_error(
        lambda: fixtures.validate_personas(personas, groups, bad_certs),
        "certs-invalid",
        label="cert serial mismatch rejected",
    )


def test_image_roles() -> None:
    data = fixtures.load_image_roles()
    assert_valid("validate_image_roles", lambda: fixtures.validate_image_roles(data))
    check(data["requiredCapabilities"] == fixtures.REQUIRED_IMAGE_CAPABILITIES, "image requiredCapabilities")
    check(data["requiredServiceSettings"]["services.ccAgent.enable"] == "always", "ccAgent always setting")
    check("/tmp" in data["requiredWritablePaths"], "/tmp writable requirement")
    roles = data["roles"]
    check(set(roles.keys()) == ROLE_NAMES, "registry imageRoles names locked")
    for role, meta in roles.items():
        caps = set(meta["capabilities"])
        check({"dev_vport", "r9-cc", "writable-/tmp", "ccAgent:always"} <= caps, f"{role} required capabilities")
        check("ccAgent" in meta["services"], f"{role} ccAgent service")
        check(bool(meta["packages"]) and bool(meta["description"]), f"{role} packages/description")
    check(set(data["nodeRoleMap"].keys()) == set(CANONICAL_NODES), "nodeRoleMap covers canonical nodes")
    check(all(role in roles for role in data["nodeRoleMap"].values()), "nodeRoleMap values are known roles")

    bad = copy.deepcopy(data)
    bad["roles"]["minimega-cpu"]["capabilities"].remove("dev_vport")
    expect_fixture_error(lambda: fixtures.validate_image_roles(bad), "image-roles-invalid", label="missing dev_vport rejected")
    bad = copy.deepcopy(data)
    bad["roles"]["minimega-cpu"]["capabilities"].remove("ccAgent:always")
    expect_fixture_error(lambda: fixtures.validate_image_roles(bad), "image-roles-invalid", label="missing ccAgent:always rejected")
    bad = copy.deepcopy(data)
    bad["requiredServiceSettings"]["services.ccAgent.enable"] = "manual"
    expect_fixture_error(lambda: fixtures.validate_image_roles(bad), "image-roles-invalid", label="ccAgent not always rejected")
    bad = copy.deepcopy(data)
    bad["nodeRoleMap"]["cpu01"] = "minimega-missing"
    expect_fixture_error(lambda: fixtures.validate_image_roles(bad), "image-roles-invalid", label="unknown node role rejected")


def test_topologies_and_relay() -> None:
    topologies = fixtures.load_topologies()
    assert_valid(
        "validate_topologies with canonical lists",
        lambda: fixtures.validate_topologies(
            topologies,
            canonical_nodes=CANONICAL_NODES,
            compatibility12=COMPATIBILITY_12,
        ),
    )
    check(topologies["canonicalNodes"] == CANONICAL_NODES, "mesh-13 canonical nodes match registry")
    check(topologies["compatibility12Profile"] == COMPATIBILITY_12, "mesh-12 compatibility profile match registry")
    check(len(topologies["canonicalNodes"]) == 13 and len(topologies["compatibility12Profile"]) == 12, "node profile sizes 13/12")
    profiles = topologies["profiles"]
    check(profiles["mesh-13"]["nodes"] == CANONICAL_NODES, "mesh-13 profile nodes")
    check(profiles["mesh-12"]["nodes"] == COMPATIBILITY_12, "mesh-12 profile nodes")
    check(profiles["mesh-12"]["omittedNodes"] == ["term02"], "mesh-12 omits term02")
    check(profiles["single"]["nodes"] == ["cpu01"], "single profile cpu01")
    relay_topo = profiles["relay-4"]
    check(relay_topo["nodes"] == ["cpu01", "cpu02", "cpu03", "cpu04"], "relay-4 nodes cpu01..cpu04")
    check(relay_topo["letters"] == {"A": "cpu01", "B": "cpu02", "C": "cpu03", "D": "cpu04"}, "relay-4 A-B-C-D letters")
    check(relay_topo["chain"] == ["cpu01", "cpu02", "cpu03", "cpu04"], "relay-4 chain")
    check(
        relay_topo["edges"]
        == [["cpu01", "cpu02"], ["cpu02", "cpu03"], ["cpu03", "cpu04"]],
        "relay-4 linear edges",
    )
    expect_fixture_error(
        lambda: fixtures.validate_topologies(topologies, canonical_nodes=CANONICAL_NODES + ["extra"]),
        "topology-invalid",
        label="divergent canonical list rejected",
    )
    bad_topo = copy.deepcopy(topologies)
    bad_topo["profiles"]["mesh-12"]["nodes"] = list(CANONICAL_NODES)
    expect_fixture_error(lambda: fixtures.validate_topologies(bad_topo), "topology-invalid", label="mesh-12 divergence rejected")
    bad_topo = copy.deepcopy(topologies)
    bad_topo["profiles"]["relay-4"]["edges"] = [["cpu01", "cpu03"], ["cpu02", "cpu03"], ["cpu03", "cpu04"]]
    expect_fixture_error(lambda: fixtures.validate_topologies(bad_topo), "topology-invalid", label="non-linear relay edges rejected")

    relay = fixtures.load_discovery_relay()
    assert_valid("validate_discovery_relay", lambda: fixtures.validate_discovery_relay(relay))
    check(relay["topology"] == "relay-4" and relay["experimentId"] == "disc.relay-flood", "relay fixture identity")
    check(relay["roles"] == {"A": "cpu01", "B": "cpu02", "C": "cpu03", "D": "cpu04"}, "relay roles A-D")
    check(relay["chain"] == ["cpu01", "cpu02", "cpu03", "cpu04"], "relay chain locked")
    check(relay["beacon"]["emitter"] == "cpu01" and relay["beacon"]["initialHopLimit"] == 3, "relay beacon emitter/hop limit")
    check(relay["beacon"]["wireSizeBytes"] == 208 and relay["beacon"]["tbsSizeBytes"] == 144, "MeshBeaconV1 sizes")
    check(relay["beacon"]["multicastGroup"] == "239.9.9.9!9999" and relay["beacon"]["ttl"] == 2, "relay multicast/TTL")
    check(relay["relay"]["duplicateSuppression"] is True and relay["relay"]["duplicateWindowSec"] == 60, "duplicate suppression")
    check(relay["relay"]["loopPrevention"] is True and relay["relay"]["forwardsOnZeroHopLimit"] is False, "loop/hop-limit forwarding")
    check(relay["expected"]["receivers"] == ["cpu02", "cpu03", "cpu04"], "expected receivers B-D")
    check(relay["expected"]["duplicateDropAt"] == "cpu03" and relay["expected"]["noLoops"] is True, "duplicate drop at C / no loops")
    check(relay["groupAcl"] == {"requiredGroup": "pair_ab", "requiredGroupMask": "0x0004", "expectedError": "Eperm"}, "relay group ACL")
    bad_relay = copy.deepcopy(relay)
    bad_relay["beacon"]["initialHopLimit"] = 2
    expect_fixture_error(lambda: fixtures.validate_discovery_relay(bad_relay), "relay-fixture-invalid", label="relay hop limit tamper rejected")
    bad_relay = copy.deepcopy(relay)
    bad_relay["relay"]["duplicateWindowSec"] = 30
    expect_fixture_error(lambda: fixtures.validate_discovery_relay(bad_relay), "relay-fixture-invalid", label="relay duplicate window tamper rejected")
    bad_relay = copy.deepcopy(relay)
    bad_relay["chain"] = ["cpu01", "cpu02", "cpu04", "cpu03"]
    expect_fixture_error(lambda: fixtures.validate_discovery_relay(bad_relay), "relay-fixture-invalid", label="relay chain tamper rejected")


def test_policy_fixtures() -> None:
    for name in ("pair_share", "team_explicit_deny"):
        source = fixtures.load_policy_source(name)
        check("{ mesh.rbac = {" in source, f"{name} policy is a Nix RBAC source")
        for role in ("owner_larry", "pair_ab", "owner_moe", "stooges", "guest_public", "rbac_admin"):
            check(f"{role} = {{" in source, f"{name} source contains role {role}")
        check("principalOverrides" in source, f"{name} has principalOverrides")
        check('"local:1002"' in source, f"{name} includes Curly override")
        check('deny = [ "write" "append" "create" "remove" "wstat" ];' in source, f"{name} explicit Curly write deny")
        check('"local:1003"' in source and 'deny = [ "walk" ];' in source, f"{name} Moe pair_ab deny")
        check('"/usr/larry/shared_ab" = { grant = [ "walk" "read" "stat" "lease_read" ]; };' in source, f"{name} pair_ab read-only grant")
        check("guest_public" in source and "guardrailDeny" in source, f"{name} guest_public guardrail deny")
        check("symmetric-curly-team-write" not in source and "curly_team_write" not in source, f"{name} has no active symmetric write variant")
        fixture = fixtures.load_policy_fixture(name)
        summary = fixture["summary"]
        check(summary["name"] == name, f"{name} fixture summary name")
        check(set(summary["roles"]) == {"owner_larry", "pair_ab", "owner_moe", "stooges", "guest_public", "rbac_admin"}, f"{name} roles validated")
        check(summary["groups64"] == {"dev": 0, "stooges": 1, "pair_ab": 2, "audit": 3}, f"{name} groups64 validated")
        check("local:1001" in summary["memberships"]["pair_ab"] and "local:1002" in summary["memberships"]["pair_ab"], f"{name} pair_ab members")
        check("local:1003" not in summary["memberships"]["pair_ab"] and "local:1005" not in summary["memberships"]["pair_ab"], f"{name} pair_ab outsiders excluded")
        check(summary["memberships"]["stooges"] == ["local:1001", "local:1002", "local:1003"], f"{name} stooges members")

    source = fixtures.load_policy_source("pair_share")
    mutated = source.replace('deny = [ "write" "append" "create" "remove" "wstat" ];', 'deny = [ "walk" ];')
    expect_fixture_error(
        lambda: fixtures.validate_policy_source(mutated),
        "policy-invalid",
        label="missing explicit Curly write deny rejected",
        contains="Curly explicit deny",
    )
    mutated = source.replace(
        '"/usr/larry/shared_ab" = { grant = [ "walk" "read" "stat" "lease_read" ]; };',
        '"/usr/larry/shared_ab" = { grant = [ "walk" "read" "write" "stat" "lease_read" ]; };',
    )
    expect_fixture_error(
        lambda: fixtures.validate_policy_source(mutated),
        "policy-invalid",
        label="pair_ab write grant rejected",
        contains="must not grant write",
    )
    mutated = source.replace('"/usr" = { guardrailDeny = [ "walk" ]; };', '"/usr" = { grant = [ "walk" ]; };')
    expect_fixture_error(
        lambda: fixtures.validate_policy_source(mutated),
        "policy-invalid",
        label="guest_public /usr guardrail deny removal rejected",
    )
    mutated = source.replace("owner_moe = {", "owner_moe_removed = {")
    expect_fixture_error(
        lambda: fixtures.validate_policy_source(mutated),
        "policy-invalid",
        label="missing owner_moe role rejected",
    )
    expected = fixtures.validate_policy_fixtures()
    check(expected["policies"]["pair_share"]["name"] == "pair_share", "validate_policy_fixtures pair_share")
    check(expected["policies"]["team_explicit_deny"]["name"] == "team_explicit_deny", "validate_policy_fixtures team")
    check(expected["discoveryRelay"] == "disc.relay-flood", "validate_policy_fixtures relay")
    expect_fixture_error(
        lambda: fixtures.load_policy_source("not_a_policy"),
        "policy-invalid",
        label="unknown policy name rejected",
    )


def test_validate_all_and_optional_registry_crosscheck() -> None:
    summary = fixtures.validate_all()
    check(summary["schemaVersion"] == fixtures.FIXTURES_COMMON_VERSION, "validate_all schemaVersion")
    check(summary["personas"] == 8, "validate_all persona count")
    check(summary["imageRoles"] == 7, "validate_all image role count")
    check(summary["topologies"] == ["mesh-12", "mesh-13", "relay-4", "single"], "validate_all topologies")
    check(summary["policies"] == ["pair_share", "team_explicit_deny"], "validate_all policies")
    check(summary["discoveryRelay"] == "disc.relay-flood", "validate_all relay")

    topologies = fixtures.load_topologies()
    image_roles = fixtures.load_image_roles()
    synthetic_registry = {
        "canonicalNodes": topologies["canonicalNodes"],
        "compatibility12Profile": topologies["compatibility12Profile"],
        "topologyProfiles": {name: "present" for name in ("single", "mesh-13", "mesh-12", "relay-4")},
        "imageRoles": image_roles["roles"],
    }
    assert_valid("cross_check_registry synthetic match", lambda: fixtures.cross_check_registry(synthetic_registry))
    bad_registry = copy.deepcopy(synthetic_registry)
    bad_registry["imageRoles"]["minimega-cpu"]["capabilities"].remove("r9-cc")
    expect_fixture_error(
        lambda: fixtures.cross_check_registry(bad_registry),
        "registry-mismatch",
        label="registry image role mismatch rejected",
    )
    bad_registry = copy.deepcopy(synthetic_registry)
    bad_registry["canonicalNodes"] = list(reversed(CANONICAL_NODES))
    expect_fixture_error(
        lambda: fixtures.cross_check_registry(bad_registry),
        "registry-mismatch",
        label="registry canonical mismatch rejected",
    )

    registry_path = os.environ.get("MINIMEGA_REGISTRY_JSON")
    if registry_path:
        try:
            parsed = json.loads(Path(registry_path).read_text(encoding="utf-8"))
        except Exception as exc:  # noqa: BLE001
            check(False, f"MINIMEGA_REGISTRY_JSON unreadable: {exc}")
        else:
            assert_valid("cross_check_registry from MINIMEGA_REGISTRY_JSON", lambda: fixtures.cross_check_registry(parsed))
    elif os.environ.get("MINIMEGA_CHECK_NIX") == "1":
        nix = shutil.which("nix")
        check(nix is not None, "MINIMEGA_CHECK_NIX=1 requires nix on PATH")
        if nix is not None:
            result = subprocess.run(
                [nix, "eval", "--json", "--file", "gates/minimega/registry.nix"],
                cwd=REPO_ROOT,
                capture_output=True,
                text=True,
                timeout=120,
                check=False,
            )
            check(result.returncode == 0, f"nix eval registry.nix failed: {result.stderr.strip()[:300]}")
            if result.returncode == 0:
                try:
                    registry_json = json.loads(result.stdout)
                except json.JSONDecodeError as exc:
                    check(False, f"nix eval registry.nix returned invalid JSON: {exc}")
                else:
                    assert_valid("cross_check_registry from nix eval", lambda: fixtures.cross_check_registry(registry_json))
    else:
        print("NOTE: nix registry cross-check skipped (set MINIMEGA_CHECK_NIX=1 or MINIMEGA_REGISTRY_JSON=<path> to enable)")


TESTS = [
    test_manifest_hashes_and_tamper,
    test_personas_groups_certs_locked,
    test_image_roles,
    test_topologies_and_relay,
    test_policy_fixtures,
    test_validate_all_and_optional_registry_crosscheck,
]


def main() -> int:
    for test in TESTS:
        try:
            test()
        except Exception as exc:  # noqa: BLE001
            FAILURES.append(f"{test.__name__} raised {type(exc).__name__}: {exc}")
    if FAILURES:
        for failure in FAILURES:
            print(f"FAIL: {failure}", file=sys.stderr)
        print(f"FAIL: minimega common fixture tests ({len(FAILURES)} failures, {CHECKS} checks)", file=sys.stderr)
        return 1
    print(f"PASS: minimega common fixture tests ({CHECKS} checks)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
