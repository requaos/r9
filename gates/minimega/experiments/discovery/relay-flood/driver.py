"""Host driver for disc.relay-flood against native minimega cc.

The driver loads and validates the frozen discovery-relay fixture, checks the
rendered relay-4 plan (four nodes, VLANs 121/122/123 and multi-interface
addresses), generates per-run certified mesh feeds on cpu01 through domctl,
then runs the real wire-level probe concurrently on cpu01..cpu04 through
`ctx.cc.for_node(node)` and `GuestSession`.

The probe executes production `beacon` and `discover` with real factotum
mesh_id/mesh_peer keys: A emits hop limit 3, B relays shim hop 2, C relays 1,
D sends 0 (and C's receiver drops the zero-hop shim), B/C/D suppress duplicate
nonces and loop storming, and the logs must show a real authenticated
Noise_IK registration (healthy /srv projection), not merely a failed dial.
"""

from __future__ import annotations

import re
import sys
import threading
from pathlib import Path
from typing import Any

_REPO_ROOT = Path(__file__).resolve().parents[5]
if str(_REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(_REPO_ROOT))

from gates.minimega.fixtures.common import api as fixtures_api
from gates.minimega.guest import api as guest_api

EXPERIMENT_ID = "disc.relay-flood"
EXPECTED_IDS = ("A1", "A2")
REQUIRED_NODES = ("cpu01", "cpu02", "cpu03", "cpu04")
REQUIRED_TOPOLOGY = "relay-4"
REQUIRED_TIMEOUT_SEC = 600
RELAY_DOMAIN = "lab.r9"
EXPECTED_VLANS = {
    "cpu01": (121,),
    "cpu02": (121, 122),
    "cpu03": (122, 123),
    "cpu04": (123,),
}
EXPECTED_EDGES = (
    ("cpu01", "cpu02"),
    ("cpu02", "cpu03"),
    ("cpu03", "cpu04"),
)
ROLE_BY_NODE = {"cpu01": "A", "cpu02": "B", "cpu03": "C", "cpu04": "D"}
ROLE_ORDER = ("A", "B", "C", "D")
EXPECTED_SERIALS = {"A": 1, "B": 2, "C": 3, "D": 4}
GUEST_SCRIPT_REL_PATH = "scripts/relay_flood_probe.rc"
SETUP_SCRIPT_REL_PATH = "scripts/relay_flood_setup.rc"
KEY_REL_DIR = "keys"
PROBE_RUN_SEC = 6
FORBIDDEN_GUEST_VALUES = ("!priv=", "!sign=", "!psk=")
MAX_DETAIL = 480
HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
HEX32_RE = re.compile(r"^[0-9a-f]{32}$")
HEX304_RE = re.compile(r"^[0-9a-f]{304}$")

_SENSITIVE_RE = re.compile(
    r"((?:!?\s*(?:priv|sign|psk|passphrase|secret|token))\s*=\s*)([^\s]+)",
    re.IGNORECASE,
)
_LONG_HEX_RE = re.compile(r"\b[0-9a-fA-F]{32,}\b")
_CONTROL_RE = re.compile(r"[\x00-\x1f\x7f]+")


def _safe_detail(text: Any, limit: int = MAX_DETAIL) -> str:
    """Bound and redact a diagnostic before it reaches evidence or markers."""
    value = str(text) if text is not None else ""
    value = _CONTROL_RE.sub(" ", value)
    value = _SENSITIVE_RE.sub(r"\1[redacted]", value)
    value = _LONG_HEX_RE.sub("[redacted]", value)
    value = re.sub(r"\s+", " ", value).strip()
    if not value:
        value = "-"
    if len(value) > limit:
        value = value[: max(0, limit - 3)] + "..."
    return value


def _load_fixture() -> tuple[dict[str, Any] | None, str]:
    try:
        relay = fixtures_api.load_discovery_relay()
        fixtures_api.validate_discovery_relay(relay)
        topologies = fixtures_api.load_topologies()
        fixtures_api.validate_topologies(topologies)
        policy = fixtures_api.load_policy_fixture("pair_share")
    except fixtures_api.FixtureError as exc:
        return None, _safe_detail(f"fixture-error:{exc.code}:{exc.message}")
    except Exception as exc:  # noqa: BLE001 - fail closed with a named detail
        return None, _safe_detail(f"fixture-error:{type(exc).__name__}:{exc}")

    beacon = relay.get("beacon", {})
    relay_rules = relay.get("relay", {})
    expected = relay.get("expected", {})
    group_acl = relay.get("groupAcl", {})
    profiles = topologies.get("profiles", {})
    relay_profile = profiles.get("relay-4", {}) if isinstance(profiles, dict) else {}
    summary = policy.get("summary", {}) if isinstance(policy, dict) else {}
    groups64 = summary.get("groups64", {}) if isinstance(summary, dict) else {}
    pair_bit = groups64.get("pair_ab") if isinstance(groups64, dict) else None
    pair_mask = (1 << pair_bit) if isinstance(pair_bit, int) and not isinstance(pair_bit, bool) else None

    checks = [
        ("experimentId", relay.get("experimentId"), EXPERIMENT_ID),
        ("topology", relay.get("topology"), REQUIRED_TOPOLOGY),
        ("chain", relay.get("chain"), list(REQUIRED_NODES)),
        ("edges", relay.get("edges"), [list(edge) for edge in EXPECTED_EDGES]),
        ("roles", relay.get("roles"), {role: node for role, node in zip(("A", "B", "C", "D"), REQUIRED_NODES)}),
        ("emitter", beacon.get("emitter"), "cpu01"),
        ("emitterRole", beacon.get("emitterRole"), "A"),
        ("multicastGroup", beacon.get("multicastGroup"), "239.9.9.9!9999"),
        ("ttl", beacon.get("ttl"), 2),
        ("initialHopLimit", beacon.get("initialHopLimit"), 3),
        ("wireSizeBytes", beacon.get("wireSizeBytes"), 208),
        ("tbsSizeBytes", beacon.get("tbsSizeBytes"), 144),
        ("hopLimitFieldOffset", beacon.get("hopLimitFieldOffset"), 94),
        ("hopLimitDecrementPerRelay", beacon.get("hopLimitDecrementPerRelay"), 1),
        ("dropAtZero", beacon.get("dropAtZero"), True),
        ("duplicateSuppression", relay_rules.get("duplicateSuppression"), True),
        ("duplicateWindowSec", relay_rules.get("duplicateWindowSec"), 60),
        ("duplicateKey", relay_rules.get("duplicateKey"), ["node_id", "nonce"]),
        ("loopPrevention", relay_rules.get("loopPrevention"), True),
        ("rateLimitPerEmitter", relay_rules.get("rateLimitPerEmitter"), True),
        ("forwardsOnZeroHopLimit", relay_rules.get("forwardsOnZeroHopLimit"), False),
        ("receivers", expected.get("receivers"), ["cpu02", "cpu03", "cpu04"]),
        ("duplicateDropAt", expected.get("duplicateDropAt"), "cpu03"),
        ("noLoops", expected.get("noLoops"), True),
        ("hopLimitExhaustedAt", expected.get("hopLimitExhaustedAt"), "cpu04"),
        ("droppedForwardAtZero", expected.get("droppedForwardAtZero"), ["cpu04"]),
        ("requiredGroup", group_acl.get("requiredGroup"), "pair_ab"),
        ("expectedError", group_acl.get("expectedError"), "Eperm"),
        ("pairAbMaskFromPolicy", pair_mask, 0x0004),
        ("relayProfileChain", relay_profile.get("chain"), list(REQUIRED_NODES)),
        ("relayProfileEdges", relay_profile.get("edges"), [list(edge) for edge in EXPECTED_EDGES]),
        ("relayProfileEmitter", relay_profile.get("emitter"), "cpu01"),
        ("relayProfileHopLimit", relay_profile.get("initialHopLimit"), 3),
        ("relayProfileDuplicateDropAt", relay_profile.get("duplicateDropAt"), "cpu03"),
    ]
    for name, actual, wanted in checks:
        if actual != wanted:
            return None, _safe_detail(f"fixture-mismatch:{name}:got={actual!r}:want={wanted!r}")
    try:
        mask_text = str(group_acl.get("requiredGroupMask", ""))
        if int(mask_text, 16) != 0x0004:
            return None, _safe_detail(
                f"fixture-mismatch:requiredGroupMask:got={mask_text!r}:want=0x0004"
            )
    except ValueError:
        return None, _safe_detail(
            f"fixture-mismatch:requiredGroupMask:got={group_acl.get('requiredGroupMask')!r}"
        )
    return relay, (
        "fixture-valid:chain=cpu01-cpu02-cpu03-cpu04:hop_limit=3:"
        "wire=208/tbs=144:duplicate_window=60:duplicate_drop=cpu03:"
        "group_mask=0x0004:multicast=239.9.9.9!9999"
    )


def _validate_registry(ctx: Any) -> tuple[bool, str]:
    entry = getattr(ctx, "entry", None)
    if not isinstance(entry, dict):
        return False, "registry-mismatch:entry-not-object"
    entry_id = entry.get("id")
    if entry_id != EXPERIMENT_ID:
        return False, _safe_detail(f"registry-mismatch:id:got={entry_id!r}")
    raw_assertions = entry.get("assertions")
    if not isinstance(raw_assertions, list):
        return False, "registry-mismatch:assertions-not-list"
    ids = [
        item.get("id")
        for item in raw_assertions
        if isinstance(item, dict)
    ]
    if ids != list(EXPECTED_IDS):
        return False, _safe_detail(f"registry-mismatch:assertion-ids:got={ids!r}")
    if entry.get("topology") != REQUIRED_TOPOLOGY:
        return False, _safe_detail(f"registry-mismatch:topology:got={entry.get('topology')!r}")
    if entry.get("requiredNodes") != list(REQUIRED_NODES):
        return False, _safe_detail(
            f"registry-mismatch:requiredNodes:got={entry.get('requiredNodes')!r}"
        )
    timeout_sec = entry.get("timeoutSec")
    if timeout_sec != REQUIRED_TIMEOUT_SEC or isinstance(timeout_sec, bool):
        return False, _safe_detail(f"registry-mismatch:timeoutSec:got={timeout_sec!r}")
    return True, "registry-valid:assertions=A1,A2:topology=relay-4:nodes=cpu01..cpu04:timeout=600"


def _prefix_to_mask(prefix: int) -> str:
    if prefix < 0 or prefix > 32:
        raise ValueError(prefix)
    bits = (0xFFFFFFFF << (32 - prefix)) & 0xFFFFFFFF if prefix else 0
    return ".".join(str((bits >> shift) & 0xFF) for shift in (24, 16, 8, 0))


def _network_interface(
    node: str,
    net: dict[str, Any],
    host_index: int,
) -> tuple[str, str]:
    """Return (ip, mask) from existing network metadata or VLAN convention."""
    for key in ("address", "ip", "ipv4", "cidr"):
        raw = net.get(key)
        if isinstance(raw, str) and raw.strip():
            text = raw.strip()
            if "/" in text:
                ip, prefix = text.split("/", 1)
                try:
                    return ip, _prefix_to_mask(int(prefix))
                except ValueError:
                    raise fixtures_api.FixtureError(
                        "plan-mismatch",
                        f"invalid address prefix for {node}: {raw!r}",
                    )
            mask = net.get("mask")
            if isinstance(mask, str) and mask:
                return text, mask
            return text, "255.255.255.0"
    vlan = net.get("vlanId")
    if not isinstance(vlan, int) or isinstance(vlan, bool) or not (1 <= vlan <= 254):
        raise fixtures_api.FixtureError(
            "plan-mismatch",
            f"vlanId cannot map to a 10.<vlan> link address for {node}: {vlan!r}",
        )
    return f"10.{vlan}.0.{host_index}", "255.255.255.0"


def _validate_plan(
    ctx: Any, relay: dict[str, Any]
) -> tuple[bool, dict[str, int], dict[str, list[tuple[str, str]]], str]:
    plan = getattr(ctx, "plan", None)
    if not isinstance(plan, dict):
        return False, {}, {}, "plan-mismatch:plan-not-object"
    if plan.get("topology") != REQUIRED_TOPOLOGY:
        return False, {}, {}, _safe_detail(f"plan-mismatch:topology:got={plan.get('topology')!r}")
    raw_nodes = plan.get("nodes")
    if not isinstance(raw_nodes, list):
        return False, {}, {}, "plan-mismatch:nodes-not-list"
    by_name: dict[str, dict[str, Any]] = {}
    for item in raw_nodes:
        if not isinstance(item, dict):
            return False, {}, {}, "plan-mismatch:node-not-object"
        name = item.get("name")
        if not isinstance(name, str) or not name:
            return False, {}, {}, "plan-mismatch:node-name-invalid"
        if name in by_name:
            return False, {}, {}, _safe_detail(f"plan-mismatch:duplicate-node:{name}")
        by_name[name] = item
    if set(by_name) != set(REQUIRED_NODES):
        return False, {}, {}, _safe_detail(
            f"plan-mismatch:nodes:got={sorted(by_name)}:want={list(REQUIRED_NODES)}"
        )
    link_counts: dict[str, int] = {}
    interfaces: dict[str, list[tuple[str, str]]] = {}
    for position, node in enumerate(REQUIRED_NODES, start=1):
        networks = by_name[node].get("networks")
        if not isinstance(networks, list) or not networks:
            return False, {}, {}, _safe_detail(f"plan-mismatch:networks:{node}")
        vlans: list[int] = []
        node_interfaces: list[tuple[str, str]] = []
        for net in networks:
            if not isinstance(net, dict):
                return False, {}, {}, _safe_detail(f"plan-mismatch:network-not-object:{node}")
            vlan_id = net.get("vlanId")
            if not isinstance(vlan_id, int) or isinstance(vlan_id, bool):
                return False, {}, {}, _safe_detail(f"plan-mismatch:vlanId:{node}")
            vlans.append(vlan_id)
            try:
                node_interfaces.append(_network_interface(node, net, position))
            except fixtures_api.FixtureError as exc:
                return False, {}, {}, _safe_detail(f"{exc.code}:{exc.message}")
        if sorted(vlans) != sorted(EXPECTED_VLANS[node]):
            return False, {}, {}, _safe_detail(
                f"plan-mismatch:vlans:{node}:got={sorted(vlans)}:"
                f"want={sorted(EXPECTED_VLANS[node])}"
            )
        link_counts[node] = len(vlans)
        interfaces[node] = node_interfaces
    chain_ok = relay.get("chain") == list(REQUIRED_NODES)
    if not chain_ok:
        return False, {}, {}, "plan-mismatch:fixture-chain"
    return True, link_counts, interfaces, (
        "plan-valid:topology=relay-4:nodes=cpu01,cpu02,cpu03,cpu04:"
        "vlans=link-ab=121,link-bc=122,link-cd=123:multi-interface=true"
    )


def _load_probe_source() -> str:
    return Path(__file__).with_name("probe.rc").read_text(encoding="utf-8")


def _load_setup_source() -> str:
    return Path(__file__).with_name("setup.rc").read_text(encoding="utf-8")


def _tokens(line: str) -> dict[str, str]:
    fields: dict[str, str] = {}
    for token in line.split():
        if "=" in token:
            key, value = token.split("=", 1)
            fields.setdefault(key, value)
    return fields


def _cert_serial(cert_hex: str) -> int:
    raw = bytes.fromhex(cert_hex)
    if len(raw) != 152:
        raise ValueError(f"cert length {len(raw)}")
    return int.from_bytes(raw[90:94], "little")


def _validate_feed_contract(
    feed_text: str,
    role: str,
    node_ids: dict[str, str],
) -> tuple[bool, int | None, str]:
    """Validate the generated ctl feed contract (certified mesh_id/peer/psk)."""
    lines = [line.strip() for line in feed_text.splitlines() if line.strip()]
    if not lines:
        return False, None, "feed-contract-failed:empty"
    ca_ok = False
    id_line: dict[str, str] | None = None
    domain_psk_ok = False
    peers: dict[str, dict[str, str]] = {}
    for line in lines:
        if not line.startswith("key "):
            return False, None, "feed-contract-failed:non-key-line"
        fields = _tokens(line)
        proto = fields.get("proto")
        if fields.get("dom") != RELAY_DOMAIN:
            return False, None, "feed-contract-failed:domain-mismatch"
        if proto == "mesh_ca":
            if fields.get("pub") and HEX64_RE.fullmatch(fields["pub"]):
                ca_ok = True
        elif proto == "mesh_id":
            id_line = fields
        elif proto == "mesh_peer":
            node = fields.get("node")
            if node is None:
                if fields.get("!psk") and HEX64_RE.fullmatch(fields["!psk"]):
                    domain_psk_ok = True
            else:
                peers[node] = fields
        else:
            return False, None, f"feed-contract-failed:unknown-proto:{proto}"
    if not ca_ok:
        return False, None, "feed-contract-failed:mesh-ca"
    if not domain_psk_ok:
        return False, None, "feed-contract-failed:domain-psk"
    if id_line is None:
        return False, None, "feed-contract-failed:certified-mesh-id"
    expected_role = "server" if role == "A" else "client"
    if id_line.get("role") != expected_role:
        return False, None, f"feed-contract-failed:mesh-id-role:want={expected_role}"
    if not id_line.get("!priv") or not HEX64_RE.fullmatch(id_line["!priv"]):
        return False, None, "feed-contract-failed:mesh-id-priv"
    cert_hex = id_line.get("cert") or ""
    if not HEX304_RE.fullmatch(cert_hex):
        return False, None, "feed-contract-failed:mesh-id-cert"
    try:
        own_serial = _cert_serial(cert_hex)
    except ValueError:
        return False, None, "feed-contract-failed:mesh-id-cert-length"
    if own_serial != EXPECTED_SERIALS[role]:
        return False, None, (
            f"feed-contract-failed:mesh-id-serial:got={own_serial}:"
            f"want={EXPECTED_SERIALS[role]}"
        )
    for peer_role in ROLE_ORDER:
        if peer_role == role:
            continue
        peer_node = node_ids.get(peer_role, "")
        fields = peers.get(peer_node)
        if fields is None:
            return False, None, f"feed-contract-failed:missing-peer:{peer_role}"
        for field in ("rs", "sign"):
            if not fields.get(field) or not HEX64_RE.fullmatch(fields[field]):
                return False, None, f"feed-contract-failed:peer-{field}:{peer_role}"
        if not fields.get("!psk") or not HEX64_RE.fullmatch(fields["!psk"]):
            return False, None, f"feed-contract-failed:peer-psk:{peer_role}"
        peer_cert = fields.get("cert") or ""
        if not HEX304_RE.fullmatch(peer_cert):
            return False, None, f"feed-contract-failed:peer-cert:{peer_role}"
        try:
            peer_serial = _cert_serial(peer_cert)
        except ValueError:
            return False, None, f"feed-contract-failed:peer-cert-length:{peer_role}"
        if peer_serial != EXPECTED_SERIALS[peer_role]:
            return False, None, f"feed-contract-failed:peer-serial:{peer_role}"
    return True, own_serial, "feed-valid:ca=mesh_ca:certified-mesh-id:cert-bound-peers:rs-sign-psk"


def _prepare_credentials(ctx: Any) -> tuple[dict[str, Any] | None, str]:
    try:
        setup_source = _load_setup_source()
    except Exception as exc:  # noqa: BLE001
        return None, _safe_detail(f"setup-source-error:{type(exc).__name__}:{exc}")
    try:
        bound = ctx.cc.for_node("cpu01")
        session = guest_api.GuestSession(
            bound,
            node="cpu01",
            experiment_id=EXPERIMENT_ID,
            forbidden_values=FORBIDDEN_GUEST_VALUES,
        )
        run = session.collect_script(
            SETUP_SCRIPT_REL_PATH,
            script_source=setup_source,
            script_args=[RELAY_DOMAIN],
            stage_lib=True,
        )
        guest_api.bind_guest_markers(
            run.markers,
            expected_ids=("setup",),
            allow_unexpected=False,
        )
    except guest_api.GuestApiError as exc:
        return None, _safe_detail(f"setup-error:{exc.code}:{exc.message}")
    except Exception as exc:  # noqa: BLE001
        return None, _safe_detail(f"setup-error:{type(exc).__name__}:{exc}")
    node_ids: dict[str, str] = {}
    for line in run.stdout.splitlines():
        stripped = line.strip()
        if stripped.startswith("RELAYFLOOD_META "):
            for token in stripped.split()[1:]:
                if "=" in token:
                    role, value = token.split("=", 1)
                    if role in ROLE_ORDER and HEX32_RE.fullmatch(value):
                        node_ids[role] = value
    if set(node_ids) != set(ROLE_ORDER):
        return None, _safe_detail(
            f"setup-error:meta-missing:got={sorted(node_ids)}"
        )
    feeds: dict[str, str] = {}
    serials: dict[str, int] = {}
    serial_hex: dict[str, str] = {}
    for role in ROLE_ORDER:
        guest_path = f"/tmp/relay-flood-keys/{role.lower()}.feed"
        try:
            raw = bound.recv_file(guest_path)
        except Exception as exc:  # noqa: BLE001
            return None, _safe_detail(f"setup-recv-error:{role}:{type(exc).__name__}:{exc}")
        if isinstance(raw, (bytes, bytearray)):
            feed_text = bytes(raw).decode("utf-8", "replace")
        elif isinstance(raw, str):
            feed_text = raw
        else:
            return None, _safe_detail(f"setup-recv-error:{role}:type={type(raw).__name__}")
        ok, serial, detail = _validate_feed_contract(feed_text, role, node_ids)
        if not ok or serial is None:
            return None, _safe_detail(f"{detail}:role={role}")
        feeds[role] = feed_text
        serials[role] = serial
        serial_hex[role] = serial.to_bytes(4, "little").hex()
    return {
        "node_ids": node_ids,
        "feeds": feeds,
        "serials": serials,
        "serial_hex": serial_hex,
    }, (
        "credentials-valid:ca=mesh_ca:nodes=4:feeds=4:"
        "certified_mesh_id=true:peer_cert_binding=true"
    )


def _result_assertion(
    run: Any,
) -> tuple[bool, str, dict[str, tuple[bool, str]]]:
    """Bind parsed guest markers strictly to A1/A2 and preserve both details."""
    bind_error: guest_api.GuestApiError | None = None
    try:
        guest_api.bind_guest_markers(
            run.markers,
            expected_ids=EXPECTED_IDS,
            allow_unexpected=False,
        )
    except guest_api.GuestApiError as exc:
        bind_error = exc

    assertions = {aid: (False, "not-reported") for aid in EXPECTED_IDS}
    by_id = {item.id: item for item in run.markers.assertions}
    actual_ids = [item.id for item in run.markers.assertions]
    exact_ids = len(actual_ids) == len(EXPECTED_IDS) and set(actual_ids) == set(EXPECTED_IDS)

    if bind_error is None:
        for aid in EXPECTED_IDS:
            marker = by_id[aid]
            assertions[aid] = (True, _safe_detail(marker.detail or "pass"))
        leg_detail = _safe_detail(
            f"guest-markers-pass:source={run.markers_source}:exit={run.exit_code}"
        )
        return True, leg_detail, assertions

    leg_detail = _safe_detail(f"bind-error:{bind_error.code}:{bind_error.message}")
    bind_detail = _safe_detail(f"bind-error:{bind_error.code}:{bind_error.message}")
    for aid in EXPECTED_IDS:
        detail = bind_detail
        if exact_ids and by_id.get(aid) is not None and by_id[aid].status == "fail":
            detail = _safe_detail(by_id[aid].detail or f"failed-assertion:{aid}")
        assertions[aid] = (False, detail)
    return False, leg_detail, assertions


def _run_node_probe(
    ctx: Any,
    node: str,
    role: str,
    links: int,
    args: list[str],
    session: guest_api.GuestSession,
    feed_path: str,
) -> dict[str, Any]:
    result: dict[str, Any] = {
        "node": node,
        "leg_ok": False,
        "leg_detail": "",
        "assertions": {aid: (False, "not-run") for aid in EXPECTED_IDS},
    }
    try:
        script_args = list(args)
        script_args[16] = feed_path
        run = session.collect_script(
            GUEST_SCRIPT_REL_PATH,
            script_source=None,
            script_args=script_args,
            stage_lib=False,
        )
    except guest_api.GuestApiError as exc:
        detail = _safe_detail(f"guest-error:{node}:{exc.code}:{exc.message}")
        result["leg_detail"] = detail
        for aid in EXPECTED_IDS:
            result["assertions"][aid] = (False, detail)
        ctx.log(f"guest {node} role={role}: {_safe_detail(detail, 240)}")
        return result
    except Exception as exc:  # noqa: BLE001 - transport failure becomes named detail
        detail = _safe_detail(f"guest-transport:{node}:{type(exc).__name__}:{exc}")
        result["leg_detail"] = detail
        for aid in EXPECTED_IDS:
            result["assertions"][aid] = (False, detail)
        ctx.log(f"guest {node} role={role}: {_safe_detail(detail, 240)}")
        return result

    leg_ok, leg_detail, assertions = _result_assertion(run)
    result["leg_ok"] = leg_ok
    result["leg_detail"] = leg_detail
    result["assertions"] = assertions
    ctx.log(
        f"guest {node} role={role} links={links} exit={run.exit_code} "
        f"source={run.markers_source} leg_ok={leg_ok} detail={_safe_detail(leg_detail, 240)}"
    )
    return result


def _summarize_nodes(outcomes: list[tuple[str, bool, str]]) -> str:
    if not outcomes:
        return "no-node-results"
    if all(ok for _, ok, _ in outcomes):
        details = {detail for _, _, detail in outcomes}
        suffix = next(iter(details)) if len(details) == 1 else "pass"
        return _safe_detail(
            f"nodes={','.join(node for node, _, _ in outcomes)}:pass:{suffix}"
        )
    details = {detail for _, _, detail in outcomes}
    if len(details) == 1 and not any(ok for _, ok, _ in outcomes):
        return _safe_detail(
            f"nodes={','.join(node for node, _, _ in outcomes)}:fail:{next(iter(details))}"
        )
    status_prefix = ",".join(
        f"{node}:{'pass' if ok else 'fail'}" for node, ok, _ in outcomes
    )
    parts = [
        f"{node}={'pass' if ok else 'fail'}:{detail}"
        for node, ok, detail in outcomes
    ]
    return _safe_detail(f"nodes={status_prefix} | " + " | ".join(parts))


def _preflight_failed(
    ctx: Any,
    detail: str,
) -> None:
    detail = _safe_detail(detail)
    for aid in EXPECTED_IDS:
        ctx.assertion(aid, False, detail)
    for node in REQUIRED_NODES:
        ctx.leg(f"guest.{node}", "fail", f"preflight-failed:{detail}")
    ctx.leg("cleanup", "pass", "no background guest traffic started")


def _run_checked(ctx: Any) -> None:
    registry_ok, registry_detail = _validate_registry(ctx)
    ctx.leg("registry", "pass" if registry_ok else "fail", registry_detail)

    relay: dict[str, Any] | None = None
    fixture_detail: str
    try:
        relay, fixture_detail = _load_fixture()
    except Exception as exc:  # noqa: BLE001
        relay, fixture_detail = None, _safe_detail(f"fixture-error:{type(exc).__name__}:{exc}")
    fixture_ok = relay is not None
    ctx.leg("fixture", "pass" if fixture_ok else "fail", fixture_detail)

    topology_ok = False
    link_counts: dict[str, int] = {}
    interfaces: dict[str, list[tuple[str, str]]] = {}
    topology_detail: str
    if fixture_ok and relay is not None:
        topology_ok, link_counts, interfaces, topology_detail = _validate_plan(ctx, relay)
    else:
        topology_detail = "fixture-invalid:skipped-plan-validation"
    ctx.leg("topology", "pass" if topology_ok else "fail", topology_detail)

    probe_source: str | None = None
    probe_error = ""
    try:
        probe_source = _load_probe_source()
    except Exception as exc:  # noqa: BLE001
        probe_error = _safe_detail(f"probe-source-error:{type(exc).__name__}:{exc}")

    if not (registry_ok and fixture_ok and topology_ok and probe_source is not None):
        if not registry_ok:
            detail = registry_detail
        elif not fixture_ok:
            detail = fixture_detail
        elif not topology_ok:
            detail = topology_detail
        else:
            detail = probe_error or "probe-source-error:missing"
        _preflight_failed(ctx, detail)
        return

    assert relay is not None
    assert probe_source is not None
    credentials, cred_detail = _prepare_credentials(ctx)
    ctx.leg("credentials", "pass" if credentials is not None else "fail", cred_detail)
    if credentials is None:
        ctx.assertion("A1", False, cred_detail)
        ctx.assertion("A2", False, cred_detail)
        for node in REQUIRED_NODES:
            ctx.leg(f"guest.{node}", "fail", f"setup-failed:{cred_detail}")
        ctx.leg("cleanup", "pass", "no background guest traffic started")
        return

    role_by_node = {node: role for role, node in relay["roles"].items()}
    beacon = relay["beacon"]
    relay_rules = relay["relay"]
    expected = relay["expected"]
    group_acl = relay["groupAcl"]

    bound_by_node: dict[str, Any] = {}
    node_errors: dict[str, str] = {}
    for node in REQUIRED_NODES:
        try:
            bound_by_node[node] = ctx.cc.for_node(node)
        except Exception as exc:  # noqa: BLE001
            node_errors[node] = _safe_detail(f"guest-transport:{node}:{type(exc).__name__}:{exc}")

    node_results: dict[str, dict[str, Any]] = {}
    threads: list[threading.Thread] = []
    prepared: dict[str, tuple[guest_api.GuestSession, str]] = {}
    args_by_node: dict[str, list[str]] = {}

    # Stage shared lib/probe/feed files one node at a time; only the guest
    # command execution runs concurrently so host staging paths never race.
    for node in REQUIRED_NODES:
        if node in node_errors:
            continue
        role = role_by_node.get(node, "?")
        links = link_counts[node]
        node_interfaces = interfaces[node]
        ip0, mask0 = node_interfaces[0] if len(node_interfaces) > 0 else ("-", "-")
        ip1, mask1 = node_interfaces[1] if len(node_interfaces) > 1 else ("-", "-")
        args_by_node[node] = [
            node,
            role,
            str(beacon["initialHopLimit"]),
            str(relay_rules["duplicateWindowSec"]),
            str(expected["duplicateDropAt"]),
            str(group_acl["requiredGroupMask"]),
            str(beacon["wireSizeBytes"]),
            str(beacon["tbsSizeBytes"]),
            str(beacon["multicastGroup"]),
            RELAY_DOMAIN,
            str(links),
            str(credentials["serials"][role]),
            credentials["serial_hex"][role],
            credentials["node_ids"][role],
            credentials["node_ids"]["A"],
            str(credentials["serials"]["A"]),
            f"/tmp/miniccc/files/{KEY_REL_DIR}/{role.lower()}.feed",
            ip0,
            mask0,
            ip1,
            mask1,
            str(PROBE_RUN_SEC),
        ]
        try:
            session = guest_api.GuestSession(
                bound_by_node[node],
                node=node,
                experiment_id=EXPERIMENT_ID,
                forbidden_values=FORBIDDEN_GUEST_VALUES,
            )
            session.stage_lib()
            session.stage_bytes(GUEST_SCRIPT_REL_PATH, probe_source)
            feed_path = session.stage_text(
                f"{KEY_REL_DIR}/{role.lower()}.feed",
                credentials["feeds"][role],
            )
            prepared[node] = (session, feed_path)
        except guest_api.GuestApiError as exc:
            detail = _safe_detail(f"guest-error:{node}:{exc.code}:{exc.message}")
            node_results[node] = {
                "node": node,
                "leg_ok": False,
                "leg_detail": detail,
                "assertions": {aid: (False, detail) for aid in EXPECTED_IDS},
            }
            ctx.log(f"guest {node} role={role}: {_safe_detail(detail, 240)}")
        except Exception as exc:  # noqa: BLE001
            detail = _safe_detail(f"guest-transport:{node}:{type(exc).__name__}:{exc}")
            node_results[node] = {
                "node": node,
                "leg_ok": False,
                "leg_detail": detail,
                "assertions": {aid: (False, detail) for aid in EXPECTED_IDS},
            }
            ctx.log(f"guest {node} role={role}: {_safe_detail(detail, 240)}")

    def run_one(node: str) -> None:
        role = role_by_node.get(node, "?")
        links = link_counts[node]
        session, feed_path = prepared[node]
        try:
            node_results[node] = _run_node_probe(
                ctx,
                node,
                role,
                links,
                args_by_node[node],
                session,
                feed_path,
            )
        except Exception as exc:  # noqa: BLE001
            detail = _safe_detail(f"driver-node-error:{node}:{type(exc).__name__}:{exc}")
            node_results[node] = {
                "node": node,
                "leg_ok": False,
                "leg_detail": detail,
                "assertions": {aid: (False, detail) for aid in EXPECTED_IDS},
            }

    for node in REQUIRED_NODES:
        if node in node_errors:
            detail = node_errors[node]
            node_results[node] = {
                "node": node,
                "leg_ok": False,
                "leg_detail": detail,
                "assertions": {aid: (False, detail) for aid in EXPECTED_IDS},
            }
            ctx.log(f"guest {node} role={role_by_node.get(node, '?')}: {_safe_detail(detail, 240)}")
            continue
        if node not in prepared:
            continue
        thread = threading.Thread(target=run_one, args=(node,), name=f"relay-{node}")
        threads.append(thread)
        thread.start()
    for thread in threads:
        thread.join()

    for node in REQUIRED_NODES:
        item = node_results.get(node)
        if item is None:
            item = {
                "node": node,
                "leg_ok": False,
                "leg_detail": "guest-probe-result-missing",
                "assertions": {aid: (False, "guest-probe-result-missing") for aid in EXPECTED_IDS},
            }
            node_results[node] = item
        ctx.leg(
            f"guest.{node}",
            "pass" if item["leg_ok"] else "fail",
            item["leg_detail"] or "guest probe failed",
        )

    for assertion_id in EXPECTED_IDS:
        outcomes = [
            (
                node,
                node_results[node]["assertions"][assertion_id][0],
                node_results[node]["assertions"][assertion_id][1],
            )
            for node in REQUIRED_NODES
        ]
        ok = len(outcomes) == len(REQUIRED_NODES) and all(item[1] for item in outcomes)
        detail = _summarize_nodes(outcomes)
        ctx.assertion(assertion_id, ok, detail)

    ctx.leg(
        "cleanup",
        "pass",
        "guest probes stop beacon/discover/export children before exit; no guest traffic retained",
    )


def run(ctx: Any) -> None:
    """DriverContext entry point for disc.relay-flood."""
    try:
        _run_checked(ctx)
    except Exception as exc:  # noqa: BLE001 - never leave assertions unreported
        detail = _safe_detail(f"driver-error:{type(exc).__name__}:{exc}")
        for assertion_id in EXPECTED_IDS:
            ctx.assertion(assertion_id, False, detail)
        ctx.leg("driver", "fail", detail)
        ctx.leg("cleanup", "pass", "no background guest traffic started")
        try:
            ctx.log(f"driver error: {_safe_detail(detail, 240)}")
        except Exception:
            pass
