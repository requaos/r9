"""Host driver for disc.relay-flood against native minimega cc.

The driver loads and validates the frozen discovery-relay fixture, checks the
rendered relay-4 plan (four nodes and VLANs 121/122/123), then stages and runs
the frozen minimega.guest-api.v1 probe on cpu01..cpu04 through
`ctx.cc.for_node(node)` and `GuestSession`.

The production `beacon` MeshBeaconV1 serialization exists, but the production
`discover` relay shell sends the original 208-byte frame without decrementing
hop_limit (offset 94) or emitting the outer route shim, and duplicate/replay
drops at cpu03 are silent. The guest probe therefore fails closed with a named
`missing-required-leg:...` or `probe-unimplemented:...` assertion rather than
claiming a PASS without real wire evidence.
"""

from __future__ import annotations

import re
import sys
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
GUEST_SCRIPT_REL_PATH = "scripts/relay_flood_probe.rc"
FORBIDDEN_GUEST_VALUES = ("!priv=", "!sign=", "!psk=")
MAX_DETAIL = 480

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


def _validate_plan(ctx: Any, relay: dict[str, Any]) -> tuple[bool, dict[str, int], str]:
    plan = getattr(ctx, "plan", None)
    if not isinstance(plan, dict):
        return False, {}, "plan-mismatch:plan-not-object"
    if plan.get("topology") != REQUIRED_TOPOLOGY:
        return False, {}, _safe_detail(f"plan-mismatch:topology:got={plan.get('topology')!r}")
    raw_nodes = plan.get("nodes")
    if not isinstance(raw_nodes, list):
        return False, {}, "plan-mismatch:nodes-not-list"
    by_name: dict[str, dict[str, Any]] = {}
    for item in raw_nodes:
        if not isinstance(item, dict):
            return False, {}, "plan-mismatch:node-not-object"
        name = item.get("name")
        if not isinstance(name, str) or not name:
            return False, {}, "plan-mismatch:node-name-invalid"
        if name in by_name:
            return False, {}, _safe_detail(f"plan-mismatch:duplicate-node:{name}")
        by_name[name] = item
    if set(by_name) != set(REQUIRED_NODES):
        return False, {}, _safe_detail(
            f"plan-mismatch:nodes:got={sorted(by_name)}:want={list(REQUIRED_NODES)}"
        )
    link_counts: dict[str, int] = {}
    for node in REQUIRED_NODES:
        networks = by_name[node].get("networks")
        if not isinstance(networks, list) or not networks:
            return False, {}, _safe_detail(f"plan-mismatch:networks:{node}")
        vlans: list[int] = []
        for net in networks:
            if not isinstance(net, dict):
                return False, {}, _safe_detail(f"plan-mismatch:network-not-object:{node}")
            vlan_id = net.get("vlanId")
            if not isinstance(vlan_id, int) or isinstance(vlan_id, bool):
                return False, {}, _safe_detail(f"plan-mismatch:vlanId:{node}")
            vlans.append(vlan_id)
        if sorted(vlans) != sorted(EXPECTED_VLANS[node]):
            return False, {}, _safe_detail(
                f"plan-mismatch:vlans:{node}:got={sorted(vlans)}:"
                f"want={sorted(EXPECTED_VLANS[node])}"
            )
        link_counts[node] = len(vlans)
    chain_ok = relay.get("chain") == list(REQUIRED_NODES)
    if not chain_ok:
        return False, {}, "plan-mismatch:fixture-chain"
    return True, link_counts, (
        "plan-valid:topology=relay-4:nodes=cpu01,cpu02,cpu03,cpu04:"
        "vlans=link-ab=121,link-bc=122,link-cd=123"
    )


def _load_probe_source() -> str:
    return Path(__file__).with_name("probe.rc").read_text(encoding="utf-8")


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
    probe_source: str,
) -> dict[str, Any]:
    result: dict[str, Any] = {
        "node": node,
        "leg_ok": False,
        "leg_detail": "",
        "assertions": {aid: (False, "not-run") for aid in EXPECTED_IDS},
    }
    try:
        bound_cc = ctx.cc.for_node(node)
        session = guest_api.GuestSession(
            bound_cc,
            node=node,
            experiment_id=EXPERIMENT_ID,
            forbidden_values=FORBIDDEN_GUEST_VALUES,
        )
        run = session.collect_script(
            GUEST_SCRIPT_REL_PATH,
            script_source=probe_source,
            script_args=args,
            stage_lib=True,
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
    topology_detail: str
    if fixture_ok and relay is not None:
        topology_ok, link_counts, topology_detail = _validate_plan(ctx, relay)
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
        detail = _safe_detail(detail)
        for aid in EXPECTED_IDS:
            ctx.assertion(aid, False, detail)
        for node in REQUIRED_NODES:
            ctx.leg(f"guest.{node}", "fail", f"preflight-failed:{detail}")
        ctx.leg("cleanup", "pass", "no background guest traffic started")
        return

    assert relay is not None
    assert probe_source is not None
    role_by_node = {node: role for role, node in relay["roles"].items()}
    beacon = relay["beacon"]
    relay_rules = relay["relay"]
    expected = relay["expected"]
    group_acl = relay["groupAcl"]

    node_results: dict[str, dict[str, Any]] = {}
    for node in REQUIRED_NODES:
        role = role_by_node.get(node, "?")
        links = link_counts[node]
        args = [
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
        ]
        node_results[node] = _run_node_probe(ctx, node, role, links, args, probe_source)

    for node in REQUIRED_NODES:
        item = node_results[node]
        ctx.leg(
            f"guest.{node}",
            "pass" if item["leg_ok"] else "fail",
            item["leg_detail"] or "guest probe failed",
        )

    all_details: list[str] = []
    for assertion_id in EXPECTED_IDS:
        outcomes = [
            (
                node,
                node_results[node]["assertions"][assertion_id][0],
                node_results[node]["assertions"][assertion_id][1],
            )
            for node in REQUIRED_NODES
        ]
        all_details.extend(detail for _, _, detail in outcomes)
        ok = len(outcomes) == len(REQUIRED_NODES) and all(item[1] for item in outcomes)
        detail = _summarize_nodes(outcomes)
        ctx.assertion(assertion_id, ok, detail)

    joined_details = " ".join(all_details)
    if "probe-unimplemented" in joined_details:
        ctx.limitation(
            "disc.relay-flood: production discover relay preserves the wire hop_limit and "
            "duplicate drops at cpu03 are not observable; the live probe fails closed "
            "until real four-node relay hop-decrement/drop behavior exists"
        )
    elif "missing-required-leg" in joined_details:
        ctx.limitation(
            "disc.relay-flood: required guest legs for a real four-node relay are missing; "
            "see the failed assertions"
        )

    ctx.leg(
        "cleanup",
        "pass",
        "guest probes are foreground-only; no background guest traffic was started",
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
