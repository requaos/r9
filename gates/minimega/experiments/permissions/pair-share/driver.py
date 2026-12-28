"""Host driver for perm.pair-share against native minimega cc.

The driver builds a fresh per-run seeded Fossil image from the canonical
tools/perm-suites fixture model, compiles and signs the canonical RBAC policy
on fossil01, starts the authenticated 9P2000.aead fossilsrv over native cc
background, waits for an authenticated sealed readiness session, runs the
persona probes over native cc, and reaps only the recorded server PID.
"""

from __future__ import annotations

import hashlib
import os
import re
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

_DRIVER_DIR = Path(__file__).resolve().parent
_MINIMEGA_DIR = _DRIVER_DIR.parents[2]
_REPO_ROOT = _DRIVER_DIR.parents[4]
for _path in (str(_REPO_ROOT), str(_MINIMEGA_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

from fixtures.common import api as fixtures  # noqa: E402
from guest import api as guest  # noqa: E402

GuestSession = guest.GuestSession

EXPERIMENT_ID = "perm.pair-share"
EXPECTED_ASSERTION_IDS = ("A1", "A2", "A3")
PAYLOAD = "Confidential_AB_Payload_9481"
PAYLOAD_HEX = PAYLOAD.encode("utf-8").hex()
PAYLOAD_BLAKE3_FALLBACK = "16c4bb5e7d17f339177d06ed6abdcb20451f2d66d213177c85ca81753350d299"
ROLE_ORDER = ("larry", "curly", "moe", "eve")
ASSERTION_ROLES = {
    "A1": ("larry", "curly"),
    "A2": ("moe", "eve"),
    "A3": ("moe", "eve"),
}
ROLE_ASSERTIONS = {
    "larry": ("A1",),
    "curly": ("A1",),
    "moe": ("A2", "A3"),
    "eve": ("A2", "A3"),
}
FOSSIL_LEG_MARKERS = (
    "leg.rc",
    "leg.node-identity",
    "leg.tmp-writable",
    "leg.mesh-network",
    "leg.mesh-identity",
    "leg.domctl",
    "leg.fossilsrv",
    "leg.policy-source",
    "leg.policy-compile",
)
PERSONA_LEG_MARKERS = (
    "leg.rc",
    "leg.node-identity",
    "leg.tmp-writable",
    "leg.mesh-network",
    "leg.mesh-identity",
    "leg.9p-client",
)
POLICY_REL_PATH = "policies/pair_share.nix"
POLICY_GUEST_PATH = f"/tmp/miniccc/files/{POLICY_REL_PATH}"
FOSSIL_ROLE = "fossil"
PAYLOAD_BLAKE3 = PAYLOAD_BLAKE3_FALLBACK
_CHUNK = 64 * 1024
_SERVER_READY_TIMEOUT = 20.0
_SERVER_REAP_TIMEOUT = 10.0


class _DriverSetupError(Exception):
    def __init__(self, code: str, detail: str = ""):
        self.code = code
        self.detail = detail
        super().__init__(f"{code}: {detail}" if detail else code)


@dataclass(frozen=True)
class _EndpointContract:
    endpoint: str
    bind: str
    domain: str
    aname: str
    expected_node_id: str
    expected_peers: tuple[str, ...]
    keyspec: str
    source: str


@dataclass
class _RoleResult:
    role: str
    node: str
    assertions: tuple[str, ...]
    leg_markers: tuple[str, ...]
    markers: dict[str, Any] | None = None
    error_code: str = ""
    error_detail: str = ""


def _safe_detail(text: Any, forbidden: tuple[str, ...] = (PAYLOAD, PAYLOAD_HEX)) -> str:
    value = str(text)
    for secret in forbidden:
        if secret:
            value = value.replace(secret, "<redacted>")
    value = value.replace("\r", " ").replace("\n", " ")
    value = "".join(ch for ch in value if ch == "\t" or ord(ch) >= 0x20)
    return value[:800]


def _is_blocker_detail(detail: str) -> bool:
    text = detail.strip()
    return text.startswith("prerequisite-missing:") or ":prerequisite-missing:" in text


def _failure_status(detail: str) -> str:
    return "blocked" if _is_blocker_detail(detail) else "fail"


def _expected_ids(entry: Any) -> list[str]:
    ids: list[str] = []
    if isinstance(entry, dict):
        assertions = entry.get("assertions", [])
        if isinstance(assertions, list):
            for item in assertions:
                if isinstance(item, dict) and isinstance(item.get("id"), str) and item["id"]:
                    if item["id"] not in ids:
                        ids.append(item["id"])
    return ids or list(EXPECTED_ASSERTION_IDS)


def _workdir(ctx: Any) -> str:
    raw = f"{getattr(ctx, 'attempt_id', 'attempt')}-{getattr(ctx, 'run_id', 'run')}"
    token = re.sub(r"[^A-Za-z0-9._-]", "-", raw).strip("-")[:48] or "attempt"
    return f"/tmp/mm-pair-share-{token}"


def _run_token(ctx: Any) -> str:
    return _workdir(ctx).rsplit("/", 1)[-1]


def _load_fixture_bundle() -> dict[str, Any]:
    summary = fixtures.validate_all()
    personas = fixtures.load_personas()
    groups = fixtures.load_groups()
    certs = fixtures.load_certs()
    image_roles = fixtures.load_image_roles()
    topologies = fixtures.load_topologies()
    fixtures.validate_groups(groups)
    fixtures.validate_personas(personas, groups, certs)
    fixtures.validate_image_roles(image_roles)
    fixtures.validate_topologies(topologies)
    policy_source = fixtures.load_policy_source("pair_share")
    fixtures.validate_policy_source(policy_source, name="pair_share")

    group_entries = groups["groups"]
    pair_ab_raw = str(group_entries["pair_ab"]["mask"])
    pair_ab_int = int(pair_ab_raw, 0)
    pair_lm_raw = str(group_entries["pair_lm"]["mask"])
    pair_lm_int = int(pair_lm_raw, 0)

    role_map = image_roles.get("nodeRoleMap", {})
    fossil_nodes = sorted(
        node for node, role in role_map.items() if role == "minimega-fossil"
    )
    if len(fossil_nodes) != 1:
        raise fixtures.FixtureError(
            "image-roles-invalid",
            f"expected one minimega-fossil node, found {fossil_nodes!r}",
        )
    fossil_node = fossil_nodes[0]

    persona_specs: dict[str, dict[str, Any]] = {}
    persona_entries = personas["personas"]
    for name in ROLE_ORDER:
        persona = persona_entries.get(name)
        if not isinstance(persona, dict):
            raise fixtures.FixtureError("personas-invalid", f"missing persona {name}")
        uid = persona.get("uid")
        node = persona.get("primaryNode")
        if not isinstance(uid, int) or isinstance(uid, bool) or not isinstance(node, str) or not node:
            raise fixtures.FixtureError("personas-invalid", f"invalid uid/node for {name}")
        persona_specs[name] = {
            "uid": uid,
            "node": node,
            "uname": f"native:{uid}",
            "groups_mask": str(persona.get("groupsMask", "")),
            "home": str(persona.get("home", "")),
        }

    domain = str(personas.get("domain", "lab.r9"))
    if not re.fullmatch(r"[A-Za-z0-9._-]+", domain):
        raise fixtures.FixtureError("policy-invalid", f"invalid domain {domain!r}")
    for spec in persona_specs.values():
        if not re.fullmatch(r"[A-Za-z0-9._-]+", spec["node"]):
            raise fixtures.FixtureError("personas-invalid", f"invalid node {spec['node']!r}")

    return {
        "summary": summary,
        "domain": domain,
        "fossil_node": fossil_node,
        "personas": persona_specs,
        "pair_ab_mask": f"0x{pair_ab_int:04x}",
        "pair_ab_raw": pair_ab_raw,
        "pair_lm_mask": f"0x{pair_lm_int:04x}",
        "pair_lm_raw": pair_lm_raw,
        "policy_source": policy_source,
    }


def _required_nodes(entry: Any, bundle: dict[str, Any]) -> tuple[list[str], list[str]]:
    expected = [bundle["fossil_node"]]
    for role in ROLE_ORDER:
        node = bundle["personas"][role]["node"]
        if node not in expected:
            expected.append(node)
    declared: list[str] = []
    if isinstance(entry, dict) and isinstance(entry.get("requiredNodes"), list):
        declared = [n for n in entry["requiredNodes"] if isinstance(n, str) and n]
    return expected, declared


def _plan_node_names(plan: Any) -> list[str]:
    names: list[str] = []
    if isinstance(plan, dict) and isinstance(plan.get("nodes"), list):
        for node in plan["nodes"]:
            if isinstance(node, dict) and isinstance(node.get("name"), str) and node["name"]:
                names.append(node["name"])
    return names


def _split_host_port(value: str, *, what: str) -> tuple[str, int]:
    text = value.strip()
    if not text or any(ch.isspace() or ord(ch) < 0x20 for ch in text):
        raise _DriverSetupError("endpoint-invalid", f"{what}: invalid address")
    if text.startswith("["):
        close = text.find("]")
        if close == -1 or close + 2 > len(text) or text[close + 1] != ":":
            raise _DriverSetupError("endpoint-invalid", f"{what}: invalid bracketed address")
        host = text[1:close]
        port_text = text[close + 2 :]
    else:
        if text.count(":") != 1:
            raise _DriverSetupError("endpoint-invalid", f"{what}: expected host:port")
        host, port_text = text.split(":", 1)
    if not host or not re.fullmatch(r"[A-Za-z0-9._\-]+", host):
        raise _DriverSetupError("endpoint-invalid", f"{what}: invalid host")
    if not port_text.isdigit():
        raise _DriverSetupError("endpoint-invalid", f"{what}: invalid port")
    port = int(port_text)
    if not 1 <= port <= 65535:
        raise _DriverSetupError("endpoint-invalid", f"{what}: port out of range")
    rendered_host = f"[{host}]" if ":" in host else host
    return rendered_host, port


def _normalize_endpoint(value: Any, *, what: str) -> str:
    if not isinstance(value, str):
        raise _DriverSetupError("endpoint-invalid", f"{what}: endpoint must be a string")
    host, port = _split_host_port(value, what=what)
    return f"{host}:{port}"


def _normalize_node_id(value: Any, *, what: str) -> str:
    if not isinstance(value, str):
        raise _DriverSetupError("endpoint-invalid", f"{what}: node id must be a string")
    text = value.strip().lower()
    if not re.fullmatch(r"[0-9a-f]{32}", text):
        raise _DriverSetupError("endpoint-invalid", f"{what}: expected 32 hex digits")
    return text


def _normalize_domain(value: Any, fallback: str) -> str:
    if value is None:
        return fallback
    if not isinstance(value, str) or not re.fullmatch(r"[A-Za-z0-9._-]+", value):
        raise _DriverSetupError("endpoint-invalid", "invalid domain")
    return value


def _normalize_aname(value: Any, fallback: str = "fossil") -> str:
    if value is None:
        return fallback
    if not isinstance(value, str) or not re.fullmatch(r"[A-Za-z0-9._/-]+", value):
        raise _DriverSetupError("endpoint-invalid", "invalid aname")
    return value


def _normalize_keyspec(value: Any) -> str:
    if value is None:
        return ""
    if not isinstance(value, str):
        raise _DriverSetupError("endpoint-invalid", "keyspec must be a string")
    text = value.strip()
    if not text:
        return ""
    if not re.fullmatch(r"[A-Za-z0-9=._:/\[\]-]+(?: [A-Za-z0-9=._:/\[\]-]+)*", text):
        raise _DriverSetupError("endpoint-invalid", "keyspec has unsupported characters")
    return text


def _plan_sections(plan: Any, fossil_node: str) -> list[tuple[str, dict[str, Any]]]:
    sections: list[tuple[str, dict[str, Any]]] = []
    if not isinstance(plan, dict):
        return sections
    for key in ("pairShare", "pair-share", "pair_share", "aead", "fossil"):
        value = plan.get(key)
        if isinstance(value, dict):
            sections.append((f"plan.{key}", value))
    for container in ("endpoints", "services", "fossil"):
        value = plan.get(container)
        if isinstance(value, dict):
            for key in ("fossil", fossil_node, "pairShare", "pair-share"):
                entry = value.get(key)
                if isinstance(entry, dict):
                    sections.append((f"plan.{container}.{key}", entry))
    nodes = plan.get("nodes")
    if isinstance(nodes, list):
        for node in nodes:
            if not isinstance(node, dict) or node.get("name") != fossil_node:
                continue
            for key in ("pairShare", "pair-share", "aead"):
                entry = node.get(key)
                if isinstance(entry, dict):
                    sections.append((f"plan.nodes.{fossil_node}.{key}", entry))
            if any(k in node for k in ("endpoint", "aeadEndpoint", "address", "port", "expectedNodeId")):
                sections.append((f"plan.nodes.{fossil_node}", node))
    if any(
        k in plan
        for k in (
            "pairShareEndpoint",
            "fossilEndpoint",
            "fossilAddress",
            "fossilPort",
            "aeadEndpoint",
            "expectedNodeId",
        )
    ):
        sections.append(("plan", plan))
    return sections


def _endpoint_from_section(section: dict[str, Any], source: str) -> dict[str, Any]:
    out: dict[str, Any] = {}
    endpoint = section.get("endpoint") or section.get("aeadEndpoint") or section.get("fossilEndpoint")
    if endpoint is None:
        address = section.get("address") or section.get("fossilAddress")
        port = section.get("port") if section.get("port") is not None else section.get("fossilPort")
        if address is not None and port is not None:
            endpoint = f"{address}:{port}"
    if endpoint is not None:
        out["endpoint"] = _normalize_endpoint(endpoint, what=f"{source}.endpoint")
    bind = section.get("bind") or section.get("aeadListen") or section.get("listen")
    if bind is not None:
        out["bind"] = _normalize_endpoint(bind, what=f"{source}.bind")
    domain = (
        section.get("domain")
        if section.get("domain") is not None
        else section.get("authDomain", section.get("meshDomain", section.get("fossilDomain")))
    )
    if domain is not None:
        out["domain"] = _normalize_domain(domain, "lab.r9")
    aname = section.get("aname")
    if aname is None:
        aname = section.get("service", section.get("aeadAname", section.get("fossilAname")))
    if aname is not None:
        out["aname"] = _normalize_aname(aname)
    expected = None
    for key in (
        "expectedNodeId",
        "fossilNodeId",
        "serverNodeId",
        "expectedPeerNodeId",
        "expectedPeerNode",
        "expectedNode",
    ):
        if section.get(key) is not None:
            expected = section[key]
            break
    peer_material = section.get("peerMaterial")
    if expected is None and isinstance(peer_material, dict):
        for key in ("expectedNodeId", "fossilNodeId", "serverNodeId", "nodeId"):
            if peer_material.get(key) is not None:
                expected = peer_material[key]
                break
    if expected is not None:
        out["expected_node_id"] = _normalize_node_id(expected, what=f"{source}.expectedNodeId")
    peers: list[str] = []
    for key in (
        "expectedPeers",
        "expectedPeerNodes",
        "allowedPeers",
        "peerNodeIds",
        "peerNodes",
    ):
        value = section.get(key)
        if value is None and isinstance(peer_material, dict):
            value = peer_material.get(key)
        if value is None:
            continue
        if isinstance(value, dict):
            value = list(value.values())
        if isinstance(value, str):
            value = [value]
        if not isinstance(value, list):
            raise _DriverSetupError("endpoint-invalid", f"{source}.{key}: expected a list")
        for index, peer in enumerate(value):
            if isinstance(peer, dict):
                peer = peer.get("nodeId") or peer.get("node")
            peers.append(_normalize_node_id(peer, what=f"{source}.{key}[{index}]"))
    if peers:
        out["expected_peers"] = tuple(dict.fromkeys(peers))
    keyspec = None
    for key in ("keyspec", "clientKeyspec", "peerKeyspec"):
        if section.get(key) is not None:
            keyspec = section[key]
            break
    if keyspec is None and isinstance(peer_material, dict):
        keyspec = peer_material.get("keyspec", peer_material.get("clientKeyspec"))
    if keyspec is not None:
        out["keyspec"] = _normalize_keyspec(keyspec)
    out["source"] = source
    return out


def _endpoint_contract(
    ctx: Any, bundle: dict[str, Any], credential_bundle: Any = None
) -> _EndpointContract:
    plan = getattr(ctx, "plan", None)
    merged: dict[str, Any] = {}
    sources: list[str] = []
    for source, section in _plan_sections(plan, bundle["fossil_node"]):
        parsed = _endpoint_from_section(section, source)
        if parsed:
            sources.append(source)
        for key, value in parsed.items():
            if key == "source":
                continue
            if key in merged and merged[key] != value:
                raise _DriverSetupError(
                    "endpoint-mismatch",
                    f"{key}: plan sections disagree ({source})",
                )
            merged[key] = value
    env_raw = os.environ.get("R9_PAIR_SHARE_9P_ENDPOINT", "").strip()
    if env_raw:
        env_endpoint = _normalize_endpoint(env_raw, what="R9_PAIR_SHARE_9P_ENDPOINT")
        if merged.get("endpoint") and merged["endpoint"] != env_endpoint:
            raise _DriverSetupError(
                "endpoint-mismatch",
                "plan endpoint differs from R9_PAIR_SHARE_9P_ENDPOINT",
            )
        if not merged.get("endpoint"):
            merged["endpoint"] = env_endpoint
            sources.append("env.R9_PAIR_SHARE_9P_ENDPOINT")
    if not merged.get("endpoint"):
        if credential_bundle is not None:
            merged["endpoint"] = "10.120.0.10:564"
            sources.append("credentials.network")
        else:
            raise _DriverSetupError(
                "endpoint-contract-missing",
                "plan must carry pairShare.endpoint (or fossil address/port)",
            )
    host, port = _split_host_port(merged["endpoint"], what="endpoint")
    bind = merged.get("bind") or f"0.0.0.0:{port}"
    _split_host_port(bind, what="bind")
    domain = _normalize_domain(merged.get("domain"), bundle["domain"])
    if domain != bundle["domain"]:
        raise _DriverSetupError(
            "endpoint-mismatch",
            f"plan domain {domain} differs from fixture domain {bundle['domain']}",
        )
    aname = _normalize_aname(merged.get("aname"))
    expected_node = merged.get("expected_node_id")
    live_node_id = None
    if credential_bundle is not None:
        live_node_id = credential_bundle.identity_for_node(
            "pair-share", bundle["fossil_node"]
        ).node_id_hex
    if not expected_node:
        if live_node_id:
            expected_node = live_node_id
            sources.append("credentials.fossil01")
        else:
            raise _DriverSetupError(
                "endpoint-contract-missing",
                "plan must carry pairShare.expectedNodeId for authenticated peer verification",
            )
    elif live_node_id and expected_node != live_node_id:
        raise _DriverSetupError(
            "endpoint-mismatch",
            "plan expectedNodeId differs from generated fossil01 mesh identity",
        )
    peers = tuple(merged.get("expected_peers", ()))
    keyspec = _normalize_keyspec(merged.get("keyspec"))
    return _EndpointContract(
        endpoint=merged["endpoint"],
        bind=bind,
        domain=domain,
        aname=aname,
        expected_node_id=expected_node,
        expected_peers=peers,
        keyspec=keyspec,
        source="+".join(sources) or "plan",
    )


def _seed_fossil_image() -> tuple[bytes, str]:
    manifest = _REPO_ROOT / "tools" / "perm-suites" / "Cargo.toml"
    with tempfile.TemporaryDirectory(prefix="r9-pair-share-seed-") as temp_dir:
        out = Path(temp_dir) / "pair-share.img"
        try:
            proc = subprocess.run(
                [
                    "cargo",
                    "run",
                    "--quiet",
                    "--manifest-path",
                    str(manifest),
                    "--bin",
                    "pair-share-seed",
                    "--",
                    "--out",
                    str(out),
                ],
                cwd=str(_REPO_ROOT),
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=600,
                check=False,
            )
        except (OSError, subprocess.TimeoutExpired) as exc:
            raise _DriverSetupError("fixture-seed-failed", type(exc).__name__) from exc
        if proc.returncode != 0:
            tail = (proc.stderr or proc.stdout or "").strip().splitlines()
            detail = tail[-1] if tail else f"exit={proc.returncode}"
            raise _DriverSetupError("fixture-seed-failed", detail)
        if not out.is_file():
            raise _DriverSetupError("fixture-seed-failed", "seed binary wrote no image")
        data = out.read_bytes()
        if not data.startswith(b"R9VENTI1"):
            raise _DriverSetupError("fixture-seed-failed", "seeded image has no Venti header")
        digest = ""
        for line in proc.stdout.splitlines():
            if line.startswith("payload_blake3="):
                digest = line.split("=", 1)[1].strip().lower()
        if re.fullmatch(r"[0-9a-f]{64}", digest) is None:
            raise _DriverSetupError("fixture-seed-failed", "seed binary printed no payload digest")
        return data, digest


def _prepare_script(*, node: str, domain: str, policy_guest_path: str, workdir: str) -> str:
    return f"""#!/bin/rc
. /tmp/miniccc/files/lib/minimega-guest-api.rc
mm_init {EXPERIMENT_ID}

mmrequire_leg rc /bin/rc

node_ok=0
if(/bin/test -e /dev/sysname){{
    sysname=`{{/bin/cat /dev/sysname}}
    if(~ $sysname {node})
        node_ok=1
}}
if(~ $node_ok 1)
    mmpass leg.node-identity 'node-identity:{node}:role=fossil'
if not
    mmfail leg.node-identity 'node-identity-mismatch:expected={node}'

work={workdir}
tmp_ok=0
if(/bin/mkdir -p $work){{
    if(/bin/echo pair-share-probe > $work/.writecheck){{
        tmp_ok=1
        /bin/rm -f $work/.writecheck
    }}
}}
if(~ $tmp_ok 1)
    mmpass leg.tmp-writable 'tmp-writable:/tmp'
if not
    mmfail leg.tmp-writable 'prerequisite-missing:tmp-writable:/tmp'

net_ok=0
if(/bin/test -e /net/ipifc){{
    if(/bin/test -e /net/ipselftab)
        net_ok=1
}}
if(~ $net_ok 1)
    mmpass leg.mesh-network 'mesh-network-device-present:/net/ipifc:/net/ipselftab'
if not
    mmfail leg.mesh-network 'prerequisite-missing:mesh-network:/net/ipifc'

fact_ok=0
ident_ok=0
if(/bin/test -e /mnt/factotum/ctl){{
    fact_ok=1
    for(line in `{{/bin/cat /mnt/factotum/ctl}}){{
        if(~ $line '*proto=mesh_id*')
            ident_ok=1
    }}
}}
if(~ $ident_ok 1)
    mmpass leg.mesh-identity 'mesh-identity-present:/mnt/factotum/ctl'
if not {{
    if(~ $fact_ok 1)
        mmfail leg.mesh-identity 'prerequisite-missing:mesh-identity-enrollment:/mnt/factotum/ctl'
    if not
        mmfail leg.mesh-identity 'prerequisite-missing:mesh-factotum:/mnt/factotum/ctl'
}}

if(/bin/test -x /bin/domctl)
    mmpass leg.domctl 'domctl-present:/bin/domctl'
if not
    mmfail leg.domctl 'prerequisite-missing:domctl:/bin/domctl'

if(/bin/test -x /bin/fossilsrv)
    mmpass leg.fossilsrv 'fossilsrv-present:/bin/fossilsrv'
if not
    mmfail leg.fossilsrv 'prerequisite-missing:fossilsrv:/bin/fossilsrv'

if(/bin/test -e {policy_guest_path})
    mmpass leg.policy-source 'policy-source-present:{policy_guest_path}'
if not
    mmfail leg.policy-source 'prerequisite-missing:policy-source:{policy_guest_path}'

polstat=fail
polreason='policy-compile-failed:domctl-rbac-compile'
seed=$work/sign.seed
raw=$work/sign-pub.raw
pub=$work/sign.pub
pbin=$work/pair_share.policy
if(! /bin/test -x /bin/domctl)
    polreason='prerequisite-missing:domctl:/bin/domctl'
if not {{
    if(! /bin/test -e {policy_guest_path})
        polreason='prerequisite-missing:policy-source:{policy_guest_path}'
}}
if(/bin/test -x /bin/domctl){{
    if(/bin/test -e {policy_guest_path}){{
        /bin/rm -f $seed $raw $pub $pbin
        gen_ok=0
        if(/bin/domctl gen-node 'out='^$seed > $work/gen-node.log >[2=1])
            gen_ok=1
        if(~ $gen_ok 1){{
            if(/bin/domctl sign-pub 'priv_file='^$seed > $raw >[2=1]){{
                /bin/sed -n 's/^sign=//p' $raw > $pub
            }}
            if(/bin/test -s $pub){{
                if(/bin/domctl rbac compile --dom {domain} --nix {policy_guest_path} --key $seed --out $pbin > $work/compile.log >[2=1]){{
                    if(/bin/test -s $pbin)
                        polstat=ok
                }}
            }}
        }}
        if not
            polreason='policy-keygen-failed:domctl-gen-node-or-sign-pub'
    }}
}}
if(~ $polstat ok)
    mmpass leg.policy-compile 'policy-compiled-signed:domain={domain}:source=pair_share.nix:rbac-key=derived-public'
if not
    mmfail leg.policy-compile $polreason

mmfinish
if(~ $mm_result FAIL)
    exit 1
exit 0
"""


def _cmd_file_rc(name: str, lines: list[str]) -> list[str]:
    rc = [f"cmd=$work/{name}.cmd", f"/bin/echo '{lines[0]}' > $cmd"]
    for line in lines[1:]:
        rc.append(f"/bin/echo '{line}' >> $cmd")
    return rc


def _q(value: str) -> str:
    if "'" in value or "\n" in value or "\r" in value:
        raise _DriverSetupError("endpoint-invalid", "unsafe probe argument")
    return f"'{value}'"


def _p9con_args(contract: _EndpointContract) -> str:
    args = (
        f"-a {_q(contract.endpoint)} -d {_q(contract.domain)} "
        f"-n {_q(contract.aname)} -N {_q(contract.expected_node_id)}"
    )
    if contract.keyspec:
        args += f" -k {_q(contract.keyspec)}"
    return args


def _run_9p_rc(name: str, contract: _EndpointContract) -> list[str]:
    args = _p9con_args(contract)
    return [
        "if(~ $client /bin/auxtools)",
        f"    $client 9pcon {args} -c $work/{name}.cmd > $work/{name}.out >[2=1]",
        "if not",
        f"    $client {args} -c $work/{name}.cmd > $work/{name}.out >[2=1]",
    ]


def _grep_if(path: str, pattern: str, *, present: bool = True) -> str:
    if present:
        return f"if(/bin/grep -s '{pattern}' $work/{path}.out)"
    return f"if(! /bin/grep -s '{pattern}' $work/{path}.out)"


def _require_grep(lines: list[str], var: str, path: str, pattern: str, *, present: bool = True) -> None:
    lines.append(_grep_if(path, pattern, present=not present))
    lines.append(f"    {var}=0")


def _leak_rc(
    paths: list[str],
    *,
    include_metadata: bool = True,
    extra_patterns: tuple[str, ...] = (),
) -> list[str]:
    patterns: tuple[str, ...] = (PAYLOAD, PAYLOAD_HEX, *extra_patterns)
    if include_metadata:
        patterns = patterns + ("walk", "open qid", "stat ", "length ", "read ", "wrote ")
    lines = ["leak=0"]
    for path in paths:
        for pattern in patterns:
            lines.append(_grep_if(path, pattern))
            lines.append("    leak=1")
    return lines


def _real_probe_rc(role: str, uname: str, contract: _EndpointContract, digest: str) -> str:
    payload_len = len(PAYLOAD.encode("utf-8"))
    lines: list[str] = []
    if role == "larry":
        lines += _cmd_file_rc(
            "larry_shared_read",
            [
                "version",
                "attach native:1001",
                "walk usr larry shared_ab spec.txt",
                "open r",
                "readhash 512",
                "stat",
                "clunk",
                "quit",
            ],
        )
        lines += _run_9p_rc("larry_shared_read", contract)
        lines += _cmd_file_rc(
            "larry_private",
            [
                "version",
                "attach native:1001",
                "walk usr larry private notes.txt",
                "open rw",
                f"write 0x{PAYLOAD_HEX}",
                "readhash 512",
                "stat",
                "clunk",
                "quit",
            ],
        )
        lines += _run_9p_rc("larry_private", contract)
        lines += _cmd_file_rc(
            "larry_shared_write",
            [
                "version",
                "attach native:1001",
                "walk usr larry shared_ab spec.txt",
                "open rw",
                f"write 0x{PAYLOAD_HEX}",
                "readhash 512",
                "stat",
                "clunk",
                "quit",
            ],
        )
        lines += _run_9p_rc("larry_shared_write", contract)
        lines += ["ok=1"]
        _require_grep(lines, "ok", "larry_shared_read", "9P2000.aead msize")
        _require_grep(lines, "ok", "larry_shared_read", f"read {payload_len} bytes blake3 {digest}")
        _require_grep(lines, "ok", "larry_shared_read", f"length {payload_len}")
        _require_grep(lines, "ok", "larry_private", f"wrote {payload_len} bytes")
        _require_grep(lines, "ok", "larry_private", f"read {payload_len} bytes blake3 {digest}")
        _require_grep(lines, "ok", "larry_private", f"length {payload_len}")
        _require_grep(lines, "ok", "larry_shared_write", f"wrote {payload_len} bytes")
        _require_grep(lines, "ok", "larry_shared_write", f"read {payload_len} bytes blake3 {digest}")
        _require_grep(lines, "ok", "larry_shared_write", f"length {payload_len}")
        for path in ("larry_shared_read", "larry_private", "larry_shared_write"):
            _require_grep(lines, "ok", path, "error:", present=False)
        lines += _leak_rc(
            ["larry_shared_read", "larry_private", "larry_shared_write"],
            include_metadata=False,
        )
        lines += [
            "if(~ $leak 1)",
            "    mmfail A1 'probe-failed:secret-detected-redacted:persona=larry'",
            "if not {",
            "    if(~ $ok 1)",
            "        mmpass A1 'owner-private-and-shared-rw-digest-verified:paths=private/notes.txt,shared_ab/spec.txt:persona=larry'",
            "    if not",
            "        mmfail A1 'probe-failed:larry-owner-read-write-denied-or-digest-mismatch:persona=larry'",
            "}",
        ]
    elif role == "curly":
        lines += _cmd_file_rc(
            "curly_read",
            [
                "version",
                "attach native:1002",
                "walk usr larry shared_ab spec.txt",
                "open r",
                "readhash 512",
                "stat",
                "clunk",
                "quit",
            ],
        )
        lines += _run_9p_rc("curly_read", contract)
        lines += _cmd_file_rc(
            "curly_write",
            [
                "version",
                "attach native:1002",
                "walk usr larry shared_ab spec.txt",
                "open rw",
                "quit",
            ],
        )
        lines += _run_9p_rc("curly_write", contract)
        lines += [
            "read_ok=1",
            "write_denied=1",
        ]
        _require_grep(lines, "read_ok", "curly_read", "9P2000.aead msize")
        _require_grep(lines, "read_ok", "curly_read", f"read {payload_len} bytes blake3 {digest}")
        _require_grep(lines, "read_ok", "curly_read", f"length {payload_len}")
        _require_grep(lines, "read_ok", "curly_read", "error:", present=False)
        _require_grep(lines, "write_denied", "curly_write", "permission denied")
        _require_grep(lines, "write_denied", "curly_write", "open qid", present=False)
        _require_grep(lines, "write_denied", "curly_write", "wrote ", present=False)
        lines += _leak_rc(["curly_read", "curly_write"], include_metadata=False)
        lines += [
            "if(~ $leak 1)",
            "    mmfail A1 'probe-failed:secret-detected-redacted:persona=curly'",
            "if not {",
            "    if(~ $read_ok 1){",
            "        if(~ $write_denied 1)",
            "            mmpass A1 'pair-read-digest-allowed-write-denied:path=shared_ab/spec.txt:persona=curly'",
            "        if not",
            "            mmfail A1 'probe-failed:curly-pair-write-not-denied:persona=curly'",
            "    }",
            "    if not",
            "        mmfail A1 'probe-failed:curly-pair-read-rejected-or-digest-mismatch:persona=curly'",
            "}",
        ]
    else:
        prefix = role
        lines += _cmd_file_rc(
            f"{prefix}_traverse",
            [
                "version",
                f"attach {uname} usr",
                "walk larry shared_ab",
                "open r",
                "read 512",
                "stat",
                "clunk",
                "quit",
            ],
        )
        lines += _run_9p_rc(f"{prefix}_traverse", contract)
        lines += _cmd_file_rc(
            f"{prefix}_read",
            [
                "version",
                f"attach {uname} usr",
                "walk larry shared_ab spec.txt",
                "open r",
                "readhash 512",
                "stat",
                "clunk",
                "quit",
            ],
        )
        lines += _run_9p_rc(f"{prefix}_read", contract)
        lines += _cmd_file_rc(
            f"{prefix}_claim_1001",
            ["version", "attach native:1001", "quit"],
        )
        lines += _run_9p_rc(f"{prefix}_claim_1001", contract)
        lines += _cmd_file_rc(
            f"{prefix}_claim_1002",
            ["version", "attach native:1002", "quit"],
        )
        lines += _run_9p_rc(f"{prefix}_claim_1002", contract)
        lines += [
            "a2_ok=1",
        ]
        for path in (f"{prefix}_traverse", f"{prefix}_read"):
            _require_grep(lines, "a2_ok", path, "permission denied")
        for path in (f"{prefix}_claim_1001", f"{prefix}_claim_1002"):
            _require_grep(lines, "a2_ok", path, "permission denied")
            _require_grep(lines, "a2_ok", path, "attached fid", present=False)
        lines += _leak_rc(
            [f"{prefix}_traverse", f"{prefix}_read", f"{prefix}_claim_1001", f"{prefix}_claim_1002"],
            extra_patterns=(digest,),
        )
        lines += [
            "if(~ $a2_ok 1)",
            f"    mmpass A2 'pair-ab-traverse-open-read-and-cross-persona-attach-denied:persona={role}'",
            "if not",
            f"    mmfail A2 'probe-failed:outsider-not-denied-eperm-or-cross-persona-attach:persona={role}'",
            "if(~ $a2_ok 1){",
            "    if(~ $leak 0)",
            f"        mmpass A3 'denied-with-zero-unauthorized-metadata-and-secret-absent:persona={role}'",
            "    if not",
            f"        mmfail A3 'probe-failed:unauthorized-metadata-or-secret-leak-redacted:persona={role}'",
            "}",
            "if not",
            f"    mmfail A3 'probe-failed:denial-not-established:persona={role}'",
        ]
    return "\n".join(lines)


def _persona_script(
    *,
    role: str,
    node: str,
    uid: int,
    uname: str,
    pair_ab_mask: str,
    workdir: str,
    contract: _EndpointContract,
    digest: str,
) -> str:
    suffix = f"persona={role}:uid={uid}:pair_ab={pair_ab_mask}"
    blocked_client = (
        f"prerequisite-missing:9p-client:/bin/9pcon:/bin/auxtools:{suffix}"
    )
    role_assertions = ROLE_ASSERTIONS[role]
    client_fail_lines = "\n".join(
        f"    mmfail {aid} '{blocked_client}'" for aid in role_assertions
    )
    probe_rc = _real_probe_rc(role, uname, contract, digest)
    return f"""#!/bin/rc
. /tmp/miniccc/files/lib/minimega-guest-api.rc
mm_init {EXPERIMENT_ID}

mmrequire_leg rc /bin/rc

node_ok=0
if(/bin/test -e /dev/sysname){{
    sysname=`{{/bin/cat /dev/sysname}}
    if(~ $sysname {node})
        node_ok=1
}}
if(~ $node_ok 1)
    mmpass leg.node-identity 'node-identity:{node}:persona={role}'
if not
    mmfail leg.node-identity 'node-identity-mismatch:expected={node}'

work={workdir}
tmp_ok=0
if(/bin/mkdir -p $work){{
    if(/bin/echo pair-share-probe > $work/.writecheck){{
        tmp_ok=1
        /bin/rm -f $work/.writecheck
    }}
}}
if(~ $tmp_ok 1)
    mmpass leg.tmp-writable 'tmp-writable:/tmp'
if not
    mmfail leg.tmp-writable 'prerequisite-missing:tmp-writable:/tmp'

net_ok=0
if(/bin/test -e /net/ipifc){{
    if(/bin/test -e /net/ipselftab)
        net_ok=1
}}
if(~ $net_ok 1)
    mmpass leg.mesh-network 'mesh-network-device-present:/net/ipifc:/net/ipselftab'
if not
    mmfail leg.mesh-network 'prerequisite-missing:mesh-network:/net/ipifc'

fact_ok=0
ident_ok=0
if(/bin/test -e /mnt/factotum/ctl){{
    fact_ok=1
    for(line in `{{/bin/cat /mnt/factotum/ctl}}){{
        if(~ $line '*proto=mesh_id*')
            ident_ok=1
    }}
}}
if(~ $ident_ok 1)
    mmpass leg.mesh-identity 'mesh-identity-present:/mnt/factotum/ctl'
if not {{
    if(~ $fact_ok 1)
        mmfail leg.mesh-identity 'prerequisite-missing:mesh-identity-enrollment:/mnt/factotum/ctl'
    if not
        mmfail leg.mesh-identity 'prerequisite-missing:mesh-factotum:/mnt/factotum/ctl'
}}

client=''
if(/bin/test -x /bin/9pcon)
    client=/bin/9pcon
if(/bin/test -x /bin/auxtools){{
    if(~ $client '')
        client=/bin/auxtools
}}
if(~ $client '')
    mmfail leg.9p-client 'prerequisite-missing:9p-client:/bin/9pcon:/bin/auxtools'
if not
    mmpass leg.9p-client 'required-leg-present:'^$client

if(~ $client ''){{
{client_fail_lines}
}}
if not {{
{probe_rc}
}}

mmfinish
if(~ $mm_result FAIL)
    exit 1
exit 0
"""


def _readiness_script(*, workdir: str, contract: _EndpointContract) -> str:
    args = _p9con_args(contract)
    return f"""#!/bin/rc
client=''
if(/bin/test -x /bin/9pcon)
    client=/bin/9pcon
if(/bin/test -x /bin/auxtools){{
    if(~ $client '')
        client=/bin/auxtools
}}
if(~ $client '') {{
    echo 'error: prerequisite-missing:9p-client:/bin/9pcon:/bin/auxtools'
    exit 1
}}
work={workdir}
if(! /bin/mkdir -p $work) {{
    echo 'error: readiness-workdir'
    exit 1
}}
cmd=$work/ready.cmd
/bin/echo 'version' > $cmd
/bin/echo 'attach native:1001' >> $cmd
/bin/echo 'stat' >> $cmd
/bin/echo 'clunk' >> $cmd
/bin/echo 'quit' >> $cmd
if(~ $client /bin/auxtools)
    $client 9pcon {args} -c $cmd > $work/ready.out >[2=1]
if not
    $client {args} -c $cmd > $work/ready.out >[2=1]
/bin/cat $work/ready.out
"""


def _bound_node(ctx: Any, node: str) -> Any:
    cc = getattr(ctx, "cc", None)
    if cc is None:
        raise _DriverSetupError("cc-unavailable", "ctx.cc is unavailable")
    for_node = getattr(cc, "for_node", None)
    if not callable(for_node):
        raise _DriverSetupError(
            "cc-for-node-unavailable", f"cc lacks a for_node adapter for {node}"
        )
    try:
        bound = for_node(node)
    except Exception as exc:  # noqa: BLE001
        raise _DriverSetupError(
            "cc-for-node-failed", f"{node}: {type(exc).__name__}: {exc}"
        ) from exc
    if bound is None:
        raise _DriverSetupError("cc-for-node-missing", f"for_node({node}) returned None")
    return bound


def _cc_exec(bound: Any, command: str) -> guest.ExecResult:
    try:
        raw = bound.exec(command)
    except Exception as exc:  # noqa: BLE001
        raise _DriverSetupError("exec-failed", f"{type(exc).__name__}: {exc}") from exc
    try:
        return guest.normalize_exec_result(raw)
    except guest.GuestApiError as exc:
        raise _DriverSetupError("exec-failed", exc.message) from exc


def _stage_file(bound: Any, rel_path: str, data: bytes) -> str:
    try:
        staged = bound.stage_file(rel_path, data)
    except Exception as exc:  # noqa: BLE001
        raise _DriverSetupError("stage-failed", f"{rel_path}: {type(exc).__name__}: {exc}") from exc
    if isinstance(staged, str) and staged.startswith("/"):
        return staged
    return f"/tmp/miniccc/files/{rel_path}"


def _process_entries(ctx: Any, node: str) -> list[Any]:
    cc = getattr(ctx, "cc", None)
    lister = getattr(cc, "process_list", None) if cc is not None else None
    if callable(lister):
        try:
            return list(lister(node))
        except Exception as exc:  # noqa: BLE001
            raise _DriverSetupError("process-list-failed", f"{node}: {type(exc).__name__}") from exc
    bound = _bound_node(ctx, node)
    lister = getattr(bound, "process_list", None)
    if callable(lister):
        try:
            return list(lister())
        except Exception as exc:  # noqa: BLE001
            raise _DriverSetupError("process-list-failed", f"{node}: {type(exc).__name__}") from exc
    raise _DriverSetupError("process-list-unavailable", f"{node}")


def _entry_pid(entry: Any) -> int | None:
    value = entry.get("pid") if isinstance(entry, dict) else getattr(entry, "pid", None)
    return value if isinstance(value, int) and not isinstance(value, bool) else None


def _process_alive(ctx: Any, node: str, pid: int) -> bool:
    return any(_entry_pid(entry) == pid for entry in _process_entries(ctx, node))


def _start_background(ctx: Any, node: str, argv: list[str]) -> Any:
    cc = getattr(ctx, "cc", None)
    starter = getattr(cc, "background", None) if cc is not None else None
    if not callable(starter):
        raise _DriverSetupError("cc-background-unavailable", "cc lacks background()")
    try:
        handle = starter(node, argv)
    except Exception as exc:  # noqa: BLE001
        raise _DriverSetupError(
            "server-start-failed", f"{node}: {type(exc).__name__}: {exc}"
        ) from exc
    pid = getattr(handle, "pid", None)
    if not isinstance(pid, int) or isinstance(pid, bool) or pid <= 0:
        raise _DriverSetupError("server-pid-unavailable", f"{node}: background returned no pid")
    return handle


def _kill_recorded_pid(ctx: Any, node: str, pid: int) -> None:
    bound = _bound_node(ctx, node)
    killer = getattr(bound, "kill_pid", None)
    if callable(killer):
        killer(pid)
        return
    cc = getattr(ctx, "cc", None)
    killer = getattr(cc, "kill_pid", None) if cc is not None else None
    if callable(killer):
        killer(node, pid)
        return
    raise _DriverSetupError("cc-kill-pid-unavailable", node)


def _wait_pid_gone(ctx: Any, node: str, pid: int, timeout: float) -> bool:
    deadline = time.monotonic() + max(0.0, timeout)
    while True:
        if not _process_alive(ctx, node, pid):
            return True
        if time.monotonic() >= deadline:
            return False
        time.sleep(0.1)


def _server_argv(
    contract: _EndpointContract,
    image_guest_path: str,
    policy_guest_path: str,
    key_guest_path: str,
) -> list[str]:
    argv = [
        "/bin/fossilsrv",
        "--dev",
        image_guest_path,
        "--aead-listen",
        contract.bind,
        "--domain",
        contract.domain,
        "--aname",
        contract.aname,
        "--rbac",
        policy_guest_path,
        "--rbac-key",
        key_guest_path,
        "--budget",
        "64",
    ]
    for peer in contract.expected_peers:
        argv.extend(["--expected-peer", peer])
    argv.append("--stats")
    return argv


def _execute_node_script(
    ctx: Any,
    *,
    role: str,
    node: str,
    script_rel: str,
    script_source: str,
    leg_markers: tuple[str, ...],
    assertion_ids: tuple[str, ...],
    extra_files: tuple[tuple[str, str], ...] = (),
) -> _RoleResult:
    result = _RoleResult(role, node, assertion_ids, leg_markers)
    try:
        bound = _bound_node(ctx, node)
        session = GuestSession(
            bound,
            node=node,
            experiment_id=EXPERIMENT_ID,
            forbidden_values=[PAYLOAD, PAYLOAD_HEX],
        )
    except guest.GuestApiError as exc:
        result.error_code = exc.code
        result.error_detail = _safe_detail(f"guest-api-error:{exc.code}")
        return result
    except _DriverSetupError as exc:
        result.error_code = exc.code
        result.error_detail = _safe_detail(f"setup-error:{exc.code}")
        return result
    except Exception as exc:  # noqa: BLE001
        result.error_code = "cc-setup-error"
        result.error_detail = _safe_detail(f"setup-error:{type(exc).__name__}")
        return result

    try:
        for rel_path, content in extra_files:
            session.stage_text(rel_path, content)
        run = session.collect_script(
            script_rel,
            script_source=script_source,
            stage_lib=True,
        )
    except guest.GuestApiError as exc:
        result.error_code = exc.code
        if exc.code == guest.ERR_SECRET_LEAKED:
            result.error_detail = "secret-leaked:value-withheld"
        else:
            result.error_detail = _safe_detail(f"guest-api-error:{exc.code}")
        return result
    except Exception as exc:  # noqa: BLE001
        result.error_code = "guest-transport-error"
        result.error_detail = _safe_detail(f"guest-transport-error:{type(exc).__name__}")
        return result

    markers = run.markers.assertion_map()
    if run.markers.passed:
        try:
            bound_assertions = guest.bind_guest_markers(
                run.markers,
                expected_ids=list(leg_markers) + list(assertion_ids),
                allow_unexpected=True,
            )
            guest.validate_result_assertions(bound_assertions)
        except guest.GuestApiError:
            pass
    else:
        try:
            guest.validate_result_assertions(run.markers.to_result_assertions())
        except guest.GuestApiError as exc:
            result.error_code = exc.code
            result.error_detail = _safe_detail(f"guest-api-error:{exc.code}")
            return result
    result.markers = markers
    return result


def _host_leg_name(node: str, marker_id: str) -> str:
    short = marker_id[4:] if marker_id.startswith("leg.") else marker_id
    return f"{node}.{short}"


def _record_early_failure(
    ctx: Any,
    expected_ids: list[str],
    *,
    leg_name: str,
    detail: str,
    leg_status: str = "fail",
) -> None:
    safe = _safe_detail(detail)
    ctx.leg(leg_name, leg_status, safe)
    for aid in expected_ids:
        ctx.assertion(aid, False, safe)
    ctx.limitation(safe)


def _result_ready(result: _RoleResult) -> bool:
    if result.error_code:
        return False
    markers = result.markers or {}
    for marker_id in result.leg_markers:
        marker = markers.get(marker_id)
        if marker is None or marker.status != "pass":
            return False
    return True


def _missing_role_result(bundle: dict[str, Any], role: str, detail: str) -> _RoleResult:
    node = bundle["personas"][role]["node"]
    return _RoleResult(
        role,
        node,
        ROLE_ASSERTIONS[role],
        PERSONA_LEG_MARKERS,
        error_code="not-run",
        error_detail=_safe_detail(detail),
    )


def _run(ctx: Any, expected_ids: list[str]) -> None:
    try:
        bundle = _load_fixture_bundle()
    except fixtures.FixtureError as exc:
        _record_early_failure(
            ctx,
            expected_ids,
            leg_name="fixtures",
            detail=f"fixture-invalid:{exc.code}",
        )
        return
    except Exception as exc:  # noqa: BLE001
        _record_early_failure(
            ctx,
            expected_ids,
            leg_name="fixtures",
            detail=f"fixture-load-error:{type(exc).__name__}",
        )
        return

    ctx.leg(
        "fixtures",
        "pass",
        _safe_detail(
            f"fixture-manifest-verified:domain={bundle['domain']}:"
            f"pair_ab={bundle['pair_ab_mask']}:pair_lm={bundle['pair_lm_mask']}"
        ),
    )

    expected_nodes, declared_nodes = _required_nodes(ctx.entry, bundle)
    if declared_nodes:
        missing_declared = [n for n in expected_nodes if n not in declared_nodes]
        if missing_declared:
            detail = _safe_detail(
                "required-nodes-mismatch:missing=" + ",".join(missing_declared)
            )
            ctx.leg("plan-topology", "fail", detail)
            for aid in expected_ids:
                ctx.assertion(aid, False, detail)
            ctx.limitation(detail)
            return

    plan = getattr(ctx, "plan", None)
    plan_topology = plan.get("topology") if isinstance(plan, dict) else None
    entry_topology = ctx.entry.get("topology") if isinstance(ctx.entry, dict) else None
    for claimed in (plan_topology, entry_topology):
        if isinstance(claimed, str) and claimed and claimed != "mesh-13":
            detail = _safe_detail(
                f"topology-mismatch:expected=mesh-13:actual={claimed}"
            )
            ctx.leg("plan-topology", "fail", detail)
            for aid in expected_ids:
                ctx.assertion(aid, False, detail)
            ctx.limitation(detail)
            return

    plan_nodes = _plan_node_names(plan)
    missing_plan_nodes = [n for n in expected_nodes if n not in plan_nodes]
    if missing_plan_nodes:
        detail = _safe_detail(
            "missing-required-node:" + ",".join(missing_plan_nodes)
        )
        ctx.leg("plan-topology", "fail", detail)
        for aid in expected_ids:
            ctx.assertion(aid, False, detail)
        ctx.limitation(detail)
        return
    ctx.leg(
        "plan-topology",
        "pass",
        _safe_detail(f"topology=mesh-13:nodes={','.join(expected_nodes)}"),
    )

    credential_bundle = None
    try:
        from credentials import api as credential_api

        cc_obj = getattr(ctx, "cc", None)
        if (
            cc_obj is not None
            and hasattr(cc_obj, "venue")
            and hasattr(cc_obj, "files_root")
        ):
            credential_bundle = credential_api.generate_bundle(
                domctl=os.environ.get("R9_DOMCTL")
            )
            for cred_node in expected_nodes:
                feed_text = credential_bundle.feed_for_node("pair-share", cred_node)
                crl_guest = f"/tmp/miniccc/files/credentials/{cred_node}/revoked.roar"
                feed_text += (
                    f"key proto=mesh_crl dom={credential_bundle.domain} path={crl_guest}\n"
                )
                if hasattr(cc_obj, "stage_text"):
                    cc_obj.stage_text(
                        cred_node,
                        credential_bundle.revoked_crl,
                        f"credentials/{cred_node}/revoked.roar",
                        mode=0o644,
                    )
                elif hasattr(cc_obj, "for_node"):
                    bound = cc_obj.for_node(cred_node)
                    bound.stage_file(
                        f"credentials/{cred_node}/revoked.roar",
                        credential_bundle.revoked_crl,
                    )
                credential_api.provision_keys(cc_obj, cred_node, feed_text, timeout=240)
                check = credential_api.run_boot_acceptance(
                    cc_obj,
                    cred_node,
                    "pair-share",
                    timeout=300,
                    forbidden_values=credential_bundle.secret_values(),
                )
                if not check.passed:
                    raise _DriverSetupError(
                        "boot-acceptance",
                        f"{cred_node}: {check.summary}",
                    )
            ctx.leg(
                "credentials",
                "pass",
                _safe_detail(
                    "per-run credentials provisioned and boot acceptance passed on "
                    + ",".join(expected_nodes)
                ),
            )
    except Exception as exc:  # noqa: BLE001
        detail = _safe_detail(
            f"credentials-failed:{type(exc).__name__}:{exc}"
        )
        ctx.leg("credentials", "fail", detail)
        for aid in expected_ids:
            ctx.assertion(aid, False, detail)
        ctx.limitation(detail)
        return

    try:
        contract = _endpoint_contract(ctx, bundle, credential_bundle)
    except _DriverSetupError as exc:
        detail = _safe_detail(f"{exc.code}:{exc.detail}" if exc.detail else exc.code)
        ctx.leg("plan-endpoint", "fail", detail)
        for aid in expected_ids:
            ctx.assertion(aid, False, detail)
        ctx.limitation(detail)
        return
    ctx.leg(
        "plan-endpoint",
        "pass",
        _safe_detail(
            f"endpoint-contract:{contract.source}:endpoint={contract.endpoint}:"
            f"domain={contract.domain}:aname={contract.aname}:"
            f"expected_node={contract.expected_node_id}:"
            f"expected_peers={len(contract.expected_peers)}:bind={contract.bind}"
        ),
    )

    workdir = _workdir(ctx)
    fossil_node = bundle["fossil_node"]
    role_results: dict[str, _RoleResult] = {}

    try:
        image_bytes, payload_digest = _seed_fossil_image()
        image_rel = f"fixture/pair-share-{_run_token(ctx)}.img"
        image_sha = hashlib.sha256(image_bytes).hexdigest()
        fossil_bound = _bound_node(ctx, fossil_node)
        image_guest = _stage_file(fossil_bound, image_rel, image_bytes)
    except _DriverSetupError as exc:
        detail = _safe_detail(f"{exc.code}:{exc.detail}" if exc.detail else exc.code)
        ctx.leg("fixture-image", "fail", detail)
        for aid in expected_ids:
            ctx.assertion(aid, False, detail)
        ctx.limitation(detail)
        return
    ctx.leg(
        "fixture-image",
        "pass",
        _safe_detail(
            f"seeded-fixture:canonical-perm-suites-model:bytes={len(image_bytes)}:"
            f"sha256={image_sha[:16]}:staged={image_guest}:"
            f"paths=private/notes.txt,shared_ab/spec.txt,usr/moe/collab/plan.txt"
        ),
    )

    prepare_source = _prepare_script(
        node=fossil_node,
        domain=contract.domain,
        policy_guest_path=POLICY_GUEST_PATH,
        workdir=workdir,
    )
    role_results[FOSSIL_ROLE] = _execute_node_script(
        ctx,
        role=FOSSIL_ROLE,
        node=fossil_node,
        script_rel="scripts/pair_share_prepare.rc",
        script_source=prepare_source,
        leg_markers=FOSSIL_LEG_MARKERS,
        assertion_ids=(),
        extra_files=((POLICY_REL_PATH, bundle["policy_source"]),),
    )

    server_policy = f"{workdir}/pair_share.policy"
    server_key = f"{workdir}/sign.pub"
    server_pid: int | None = None
    server_node = fossil_node
    server_started = False
    readiness_detail = "not-run"
    reap_detail = "no-server-started"

    if not _result_ready(role_results[FOSSIL_ROLE]):
        prepare_detail = (
            role_results[FOSSIL_ROLE].error_detail
            or "prepare-required-legs-failed"
        )
        ctx.leg("aead-server-start", "fail", _safe_detail(f"not-started:{prepare_detail}"))
        ctx.leg("aead-server-ready", "fail", _safe_detail("not-started:prepare-failed"))
        ctx.leg("aead-server-alive", "fail", _safe_detail("not-started:prepare-failed"))
        for role in ROLE_ORDER:
            role_results[role] = _missing_role_result(
                bundle, role, f"setup-error:server-not-started:{prepare_detail}"
            )
    else:
        argv = _server_argv(contract, image_guest, server_policy, server_key)
        try:
            handle = _start_background(ctx, server_node, argv)
            server_pid = int(handle.pid)
            server_started = True
            command_id = getattr(handle, "command_id", "?")
            ctx.leg(
                "aead-server-start",
                "pass",
                _safe_detail(
                    f"native-cc-background:node={server_node}:pid={server_pid}:"
                    f"command_id={command_id}:argv=/bin/fossilsrv:--aead-listen={contract.bind}:"
                    f"--domain={contract.domain}:--aname={contract.aname}:"
                    f"--rbac={server_policy}:--rbac-key={server_key}:"
                    f"--dev={image_guest}:expected_peers={len(contract.expected_peers)}"
                ),
            )
        except _DriverSetupError as exc:
            detail = _safe_detail(f"{exc.code}:{exc.detail}" if exc.detail else exc.code)
            ctx.leg("aead-server-start", "fail", detail)
            ctx.leg("aead-server-ready", "fail", "not-started:server-start-failed")
            ctx.leg("aead-server-alive", "fail", "not-started:server-start-failed")
            for role in ROLE_ORDER:
                role_results[role] = _missing_role_result(
                    bundle, role, f"setup-error:server-not-started:{detail}"
                )

    try:
        if server_started and server_pid is not None:
            ready_node = bundle["personas"]["larry"]["node"]
            ready = False
            ready_reason = "not-run"
            ready_script = _readiness_script(workdir=workdir, contract=contract)
            try:
                ready_bound = _bound_node(ctx, ready_node)
                ready_path = _stage_file(
                    ready_bound, "scripts/pair_share_ready.rc", ready_script.encode("utf-8")
                )
                deadline = time.monotonic() + _SERVER_READY_TIMEOUT
                attempts = 0
                while time.monotonic() <= deadline:
                    attempts += 1
                    if not _process_alive(ctx, server_node, server_pid):
                        ready_reason = f"server-exited-before-ready:pid={server_pid}"
                        break
                    try:
                        run = _cc_exec(ready_bound, f"/bin/rc {ready_path}")
                    except _DriverSetupError as exc:
                        ready_reason = f"readiness-exec-failed:{exc.code}"
                        break
                    output = run.stdout + "\n" + run.stderr
                    if (
                        run.exit_code == 0
                        and "error:" not in output
                        and "9P2000.aead msize" in output
                        and "attached fid" in output
                        and "stat /" in output
                        and "clunked" in output
                    ):
                        ready = True
                        ready_reason = (
                            f"authenticated-ready:peer=larry@{ready_node}:"
                            f"endpoint={contract.endpoint}:aname={contract.aname}:"
                            f"attempts={attempts}"
                        )
                        break
                    ready_reason = (
                        f"readiness-not-ready:exit={run.exit_code}:"
                        f"output-present={bool(output.strip())}"
                    )
                    if time.monotonic() >= deadline:
                        break
                    time.sleep(0.2)
            except _DriverSetupError as exc:
                ready_reason = f"readiness-setup-failed:{exc.code}"
            if ready:
                ctx.leg("aead-server-ready", "pass", _safe_detail(ready_reason))
                alive = _process_alive(ctx, server_node, server_pid)
                ctx.leg(
                    "aead-server-alive",
                    "pass" if alive else "fail",
                    _safe_detail(
                        f"process-alive:pid={server_pid}" if alive else f"process-exited:pid={server_pid}"
                    ),
                )
                for role in ROLE_ORDER:
                    spec = bundle["personas"][role]
                    node = spec["node"]
                    probe_source = _persona_script(
                        role=role,
                        node=node,
                        uid=spec["uid"],
                        uname=spec["uname"],
                        pair_ab_mask=bundle["pair_ab_mask"],
                        workdir=workdir,
                        contract=contract,
                        digest=payload_digest,
                    )
                    role_results[role] = _execute_node_script(
                        ctx,
                        role=role,
                        node=node,
                        script_rel=f"scripts/pair_share_{role}.rc",
                        script_source=probe_source,
                        leg_markers=PERSONA_LEG_MARKERS,
                        assertion_ids=ROLE_ASSERTIONS[role],
                    )
                alive = _process_alive(ctx, server_node, server_pid)
                ctx.leg(
                    "aead-server-alive",
                    "pass" if alive else "fail",
                    _safe_detail(
                        f"process-alive-after-personas:pid={server_pid}"
                        if alive
                        else f"process-exited-during-personas:pid={server_pid}"
                    ),
                )
            else:
                ctx.leg("aead-server-ready", "fail", _safe_detail(ready_reason))
                ctx.leg("aead-server-alive", "fail", _safe_detail(ready_reason))
                for role in ROLE_ORDER:
                    role_results[role] = _missing_role_result(
                        bundle, role, f"setup-error:server-not-ready:{ready_reason}"
                    )
    finally:
        if server_started and server_pid is not None:
            try:
                _kill_recorded_pid(ctx, server_node, server_pid)
                gone = _wait_pid_gone(
                    ctx, server_node, server_pid, _SERVER_REAP_TIMEOUT
                )
                if gone:
                    reap_detail = f"reaped-recorded-pid:{server_pid}:kill-all-not-used"
                    ctx.leg("aead-server-reap", "pass", _safe_detail(reap_detail))
                else:
                    reap_detail = f"reap-timeout:pid={server_pid}"
                    ctx.leg("aead-server-reap", "fail", _safe_detail(reap_detail))
            except _DriverSetupError as exc:
                reap_detail = f"reap-failed:{exc.code}:{exc.detail}"
                ctx.leg("aead-server-reap", "fail", _safe_detail(reap_detail))
        else:
            ctx.leg("aead-server-reap", "pass", _safe_detail("no-server-started"))

    contributions: dict[str, list[tuple[str, str, str]]] = {}
    blocked_details: list[str] = []
    failed_details: list[str] = []

    for role in (FOSSIL_ROLE, *ROLE_ORDER):
        result = role_results.get(role)
        if result is None:
            result = _missing_role_result(bundle, role, "setup-error:role-not-run")
        if result.error_code:
            for marker_id in result.leg_markers:
                leg_name = _host_leg_name(result.node, marker_id)
                ctx.leg(leg_name, "fail", result.error_detail)
                failed_details.append(result.error_detail)
            for aid in result.assertions:
                contributions.setdefault(aid, []).append(
                    (result.role, "fail", result.error_detail)
                )
            continue

        markers = result.markers or {}
        bad_legs: list[tuple[str, str, str]] = []
        for marker_id in result.leg_markers:
            marker = markers.get(marker_id)
            leg_name = _host_leg_name(result.node, marker_id)
            if marker is None:
                status = "fail"
                detail = _safe_detail(f"missing-guest-leg-evidence:{marker_id}")
            elif marker.status == "pass":
                status = "pass"
                detail = _safe_detail(marker.detail or "pass")
            else:
                detail = _safe_detail(marker.detail or "fail")
                status = _failure_status(detail)
            ctx.leg(leg_name, status, detail)
            if status == "fail":
                failed_details.append(detail)
            elif status == "blocked":
                blocked_details.append(detail)
            if status != "pass":
                bad_legs.append((leg_name, status, detail))

        for aid in result.assertions:
            marker = markers.get(aid)
            if marker is None:
                status = "fail"
                detail = _safe_detail(f"missing-guest-assertion-evidence:{aid}")
            elif marker.status == "pass":
                status = "pass"
                detail = _safe_detail(marker.detail or "pass")
            else:
                detail = _safe_detail(marker.detail or "fail")
                status = _failure_status(detail)
            if status == "pass" and bad_legs:
                worst = "fail" if any(s == "fail" for _, s, _ in bad_legs) else "blocked"
                leg_name, _, _ = bad_legs[0]
                status = worst
                detail = _safe_detail(f"required-leg-not-satisfied:{leg_name}:{detail}")
            contributions.setdefault(aid, []).append((result.role, status, detail))
            if status == "fail":
                failed_details.append(detail)
            elif status == "blocked":
                blocked_details.append(detail)

    for aid in expected_ids:
        if aid not in ASSERTION_ROLES:
            detail = _safe_detail(f"unsupported-assertion-id:{aid}")
            ctx.assertion(aid, False, detail)
            failed_details.append(detail)
            continue
        roles = ASSERTION_ROLES[aid]
        by_role: dict[str, tuple[str, str]] = {}
        for role, status, detail in contributions.get(aid, []):
            if role in roles:
                by_role[role] = (status, detail)
        for role in roles:
            if role not in by_role:
                detail = _safe_detail(f"role-not-run:{role}")
                by_role[role] = ("fail", detail)
                failed_details.append(detail)
        ordered = [(role, by_role[role][0], by_role[role][1]) for role in roles]
        combined = _safe_detail(
            "; ".join(f"{role}={status}:{detail}" for role, status, detail in ordered)
        )
        if any(status == "fail" for _, status, _ in ordered):
            ctx.assertion(aid, False, combined)
        elif any(status == "blocked" for _, status, _ in ordered):
            ctx.blocked(aid, combined)
        else:
            ctx.assertion(aid, True, combined)

    if blocked_details:
        unique_blocked = list(dict.fromkeys(blocked_details))
        reason = _safe_detail("; ".join(unique_blocked)[:600])
        blocker_name = "prerequisite-missing"
        ctx.set_blocker(blocker_name, reason)
        for detail in unique_blocked[:6]:
            ctx.limitation(_safe_detail(detail))
    if failed_details:
        unique_failed = list(dict.fromkeys(failed_details))
        ctx.limitation(_safe_detail("failed evidence: " + "; ".join(unique_failed)[:600]))

    for role in (FOSSIL_ROLE, *ROLE_ORDER):
        result = role_results.get(role) or _missing_role_result(
            bundle, role, "setup-error:role-not-run"
        )
        ctx.log(
            f"perm.pair-share {result.role}@{result.node} "
            f"error={result.error_code or 'none'} markers={len(result.markers or {})}"
        )


def run(ctx: Any) -> None:
    expected_ids = _expected_ids(getattr(ctx, "entry", {}) or {})
    try:
        _run(ctx, expected_ids)
    except Exception as exc:  # noqa: BLE001
        detail = _safe_detail(f"driver-exception:{type(exc).__name__}")
        try:
            ctx.log(f"perm.pair-share driver exception: {detail}")
        except Exception:  # noqa: BLE001
            pass
        reported = {item.id for item in getattr(ctx, "assertions", [])}
        for aid in expected_ids:
            if aid not in reported:
                try:
                    ctx.assertion(aid, False, detail)
                except Exception:  # noqa: BLE001
                    pass
        try:
            ctx.leg("driver", "fail", detail)
        except Exception:  # noqa: BLE001
            pass
        try:
            ctx.limitation(detail)
        except Exception:  # noqa: BLE001
            pass
