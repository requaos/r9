"""Host driver for perm.pair-share against native minimega cc."""

from __future__ import annotations

import os
import re
import sys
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


class _DriverSetupError(Exception):
    def __init__(self, code: str, detail: str = ""):
        self.code = code
        self.detail = detail
        super().__init__(f"{code}: {detail}" if detail else code)


@dataclass
class _RoleResult:
    role: str
    node: str
    assertions: tuple[str, ...]
    leg_markers: tuple[str, ...]
    markers: dict[str, Any] | None = None
    error_code: str = ""
    error_detail: str = ""


def _safe_detail(text: Any, forbidden: tuple[str, ...] = (PAYLOAD,)) -> str:
    value = str(text)
    for secret in forbidden:
        if secret:
            value = value.replace(secret, "<redacted>")
    value = value.replace("\r", " ").replace("\n", " ")
    value = "".join(ch for ch in value if ch == "\t" or ord(ch) >= 0x20)
    return value[:800]


def _is_blocker_detail(detail: str) -> bool:
    text = detail.strip()
    return (
        text.startswith("missing-required-leg:")
        or text.startswith("probe-unimplemented:")
        or ":missing-required-leg:" in text
        or ":probe-unimplemented:" in text
    )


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


def _endpoint() -> str:
    raw = os.environ.get("R9_PAIR_SHARE_9P_ENDPOINT", "").strip()
    if not raw or not re.fullmatch(r"[A-Za-z0-9.:_\-!\[\]]+", raw):
        return ""
    return raw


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


def _prepare_script(*, node: str, domain: str, policy_guest_path: str, workdir: str) -> str:
    return f"""#!/bin/rc
. /tmp/miniccc/files/lib/minimega-guest-api.rc
mm_init {EXPERIMENT_ID}

mmrequire_leg rc /bin/rc
mmrequire_leg domctl /bin/domctl
mmrequire_leg fossilsrv /bin/fossilsrv
mmrequire_path policy-source {policy_guest_path}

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
    mmfail leg.tmp-writable 'missing-required-leg:tmp-writable:/tmp'

net_ok=0
if(/bin/test -e /net/ipifc){{
    if(/bin/test -e /net/ipselftab)
        net_ok=1
}}
if(~ $net_ok 1)
    mmpass leg.mesh-network 'mesh-network-device-present:/net/ipifc:/net/ipselftab'
if not
    mmfail leg.mesh-network 'missing-required-leg:mesh-network:/net/ipifc'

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
        mmfail leg.mesh-identity 'missing-required-leg:mesh-identity-enrollment:/mnt/factotum/ctl'
    if not
        mmfail leg.mesh-identity 'missing-required-leg:mesh-factotum:/mnt/factotum/ctl'
}}

polstat=fail
polreason='policy-compile-failed:domctl-rbac-compile'
if(! /bin/test -x /bin/domctl)
    polreason='missing-required-leg:domctl:/bin/domctl'
if not {{
    if(! /bin/test -e {policy_guest_path})
        polreason='missing-required-leg:policy-source:{policy_guest_path}'
}}
if(/bin/test -x /bin/domctl){{
    if(/bin/test -e {policy_guest_path}){{
        key=$work/sign.key
        pbin=$work/pair_share.policy
        gen_ok=0
        if(/bin/domctl gen-node 'out='^$key > $work/gen-node.log >[2=1])
            gen_ok=1
        if(~ $gen_ok 1){{
            if(/bin/domctl rbac compile --dom {domain} --nix {policy_guest_path} --key $key --out $pbin > $work/compile.log >[2=1])
                polstat=ok
            if not
                polreason='policy-compile-failed:domctl-rbac-compile'
        }}
        if not
            polreason='policy-keygen-failed:domctl-gen-node'
    }}
}}
if(~ $polstat ok)
    mmpass leg.policy-compile 'policy-compiled-signed:domain={domain}:source=pair_share.nix'
if not
    mmfail leg.policy-compile $polreason

mmfinish
if(~ $mm_result FAIL)
    exit 1
exit 0
"""


def _cmd_file_rc(name: str, lines: list[str]) -> list[str]:
    rc = [f"cmd=$work/{name}.cmd", f"/bin/echo {lines[0]} > $cmd"]
    for line in lines[1:]:
        rc.append(f"/bin/echo {line} >> $cmd")
    return rc


def _run_9p_rc(name: str) -> list[str]:
    return [
        "if(~ $client /bin/auxtools)",
        f"    $client 9pcon -a $endpoint -c $work/{name}.cmd > $work/{name}.out >[2=1]",
        "if not",
        f"    $client -a $endpoint -c $work/{name}.cmd > $work/{name}.out >[2=1]",
        f"out_{name}=`{{/bin/cat $work/{name}.out}}",
    ]


def _pattern_has_any(var: str, patterns: list[str]) -> list[str]:
    lines: list[str] = []
    for pattern in patterns:
        lines.append(f"if(~ ${var} '{pattern}')")
        lines.append("    leak=1")
    return lines


def _real_probe_rc(role: str, uname: str) -> str:
    payload_len = len(PAYLOAD.encode("utf-8"))
    payload_hex = PAYLOAD.encode("utf-8").hex()
    payload_pattern = f"*{PAYLOAD}*"
    lines: list[str] = []
    if role == "larry":
        lines += _cmd_file_rc(
            "larry_private",
            [
                "version",
                f"attach {uname}",
                "walk usr",
                "walk larry",
                "walk private",
                "walk owner.txt",
                "open rw",
                f"write 0x{payload_hex}",
                "read 512",
                "stat",
                "clunk",
                "quit",
            ],
        )
        lines += _run_9p_rc("larry_private")
        lines += _cmd_file_rc(
            "larry_shared",
            [
                "version",
                f"attach {uname}",
                "walk usr",
                "walk larry",
                "walk shared_ab",
                "walk spec.txt",
                "open rw",
                f"write 0x{payload_hex}",
                "read 512",
                "stat",
                "clunk",
                "quit",
            ],
        )
        lines += _run_9p_rc("larry_shared")
        lines += [
            "leak=0",
            *_pattern_has_any("out_larry_private", [payload_pattern]),
            *_pattern_has_any("out_larry_shared", [payload_pattern]),
            "priv_ok=0",
            "if(! ~ $out_larry_private '*error:*'){",
            f"    if(~ $out_larry_private '*wrote {payload_len} bytes*'){{",
            f"        if(~ $out_larry_private '*read {payload_len} bytes*')",
            "            priv_ok=1",
            "    }",
            "}",
            "shared_ok=0",
            "if(! ~ $out_larry_shared '*error:*'){",
            f"    if(~ $out_larry_shared '*wrote {payload_len} bytes*'){{",
            f"        if(~ $out_larry_shared '*read {payload_len} bytes*')",
            "            shared_ok=1",
            "    }",
            "}",
            "if(~ $leak 1)",
            "    mmfail A1 'probe-failed:secret-detected-redacted:persona=larry'",
            "if not {",
            "    if(~ $priv_ok 1){",
            "        if(~ $shared_ok 1)",
            "            mmfail A1 'probe-unimplemented:payload-content-compare-unavailable:9pcon-read-count-only:persona=larry'",
            "        if not",
            "            mmfail A1 'probe-failed:larry-shared-rw-rejected:persona=larry'",
            "    }",
            "    if not",
            "        mmfail A1 'probe-failed:larry-owner-private-rw-rejected:persona=larry'",
            "}",
        ]
    elif role == "curly":
        lines += _cmd_file_rc(
            "curly_read",
            [
                "version",
                f"attach {uname}",
                "walk usr",
                "walk larry",
                "walk shared_ab",
                "walk spec.txt",
                "open r",
                "read 512",
                "stat",
                "clunk",
                "quit",
            ],
        )
        lines += _run_9p_rc("curly_read")
        lines += _cmd_file_rc(
            "curly_write",
            [
                "version",
                f"attach {uname}",
                "walk usr",
                "walk larry",
                "walk shared_ab",
                "walk spec.txt",
                "open rw",
                "quit",
            ],
        )
        lines += _run_9p_rc("curly_write")
        lines += [
            "leak=0",
            *_pattern_has_any("out_curly_read", [payload_pattern]),
            *_pattern_has_any("out_curly_write", [payload_pattern]),
            "read_ok=0",
            "if(! ~ $out_curly_read '*error:*'){",
            f"    if(~ $out_curly_read '*read {payload_len} bytes*'){{",
            f"        if(~ $out_curly_read '*length {payload_len}*')",
            "            read_ok=1",
            "    }",
            "}",
            "write_denied=0",
            "if(~ $out_curly_write '*error:*')",
            "    write_denied=1",
            "if(~ $out_curly_write '*open qid*')",
            "    write_denied=0",
            "if(~ $leak 1)",
            "    mmfail A1 'probe-failed:secret-detected-redacted:persona=curly'",
            "if not {",
            "    if(~ $read_ok 1){",
            "        if(~ $write_denied 1)",
            "            mmpass A1 'pair-read-allowed-write-denied:persona=curly'",
            "        if not",
            "            mmfail A1 'probe-failed:curly-pair-write-not-denied:persona=curly'",
            "    }",
            "    if not",
            "        mmfail A1 'probe-failed:curly-pair-read-rejected:persona=curly'",
            "}",
        ]
    else:
        cmd_prefix = role
        lines += _cmd_file_rc(
            f"{cmd_prefix}_traverse",
            [
                "version",
                f"attach {uname}",
                "walk usr larry shared_ab",
                "quit",
            ],
        )
        lines += _run_9p_rc(f"{cmd_prefix}_traverse")
        lines += _cmd_file_rc(
            f"{cmd_prefix}_read",
            [
                "version",
                f"attach {uname}",
                "walk usr larry shared_ab spec.txt",
                "quit",
            ],
        )
        lines += _run_9p_rc(f"{cmd_prefix}_read")
        lines += [
            "a2_ok=0",
            f"if(~ $out_{cmd_prefix}_traverse '*permission denied*'){{",
            f"    if(~ $out_{cmd_prefix}_read '*permission denied*')",
            "        a2_ok=1",
            "}",
            f"if(~ $a2_ok 1)",
            f"    mmpass A2 'pair-ab-traverse-and-read-denied:persona={role}'",
            "if not",
            f"    mmfail A2 'probe-failed:outsider-not-denied-eperm:persona={role}'",
            "leak=0",
            *_pattern_has_any(
                f"out_{cmd_prefix}_traverse",
                [payload_pattern, "*walk*", "*open qid*", "*stat *", "*read *"],
            ),
            *_pattern_has_any(
                f"out_{cmd_prefix}_read",
                [payload_pattern, "*walk*", "*open qid*", "*stat *", "*read *"],
            ),
            f"if(~ $leak 1)",
            f"    mmfail A3 'probe-failed:unauthorized-metadata-or-secret-leak-redacted:persona={role}'",
            "if not",
            f"    mmpass A3 'denied-with-zero-unauthorized-metadata-and-secret-absent:persona={role}'",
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
    endpoint: str,
) -> str:
    suffix = f"persona={role}:uid={uid}:pair_ab={pair_ab_mask}"
    blocked_client = (
        f"probe-unimplemented:missing-required-leg:9p-client:/bin/9pcon:/bin/auxtools:{suffix}"
    )
    blocked_endpoint = (
        f"probe-unimplemented:missing-required-leg:mesh-9p-endpoint:{suffix}"
    )
    role_assertions = ROLE_ASSERTIONS[role]
    client_fail_lines = "\n".join(f"        mmfail {aid} '{blocked_client}'" for aid in role_assertions)
    endpoint_fail_lines = "\n".join(
        f"        mmfail {aid} '{blocked_endpoint}'" for aid in role_assertions
    )
    probe_rc = _real_probe_rc(role, uname)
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
    mmfail leg.tmp-writable 'missing-required-leg:tmp-writable:/tmp'

net_ok=0
if(/bin/test -e /net/ipifc){{
    if(/bin/test -e /net/ipselftab)
        net_ok=1
}}
if(~ $net_ok 1)
    mmpass leg.mesh-network 'mesh-network-device-present:/net/ipifc:/net/ipselftab'
if not
    mmfail leg.mesh-network 'missing-required-leg:mesh-network:/net/ipifc'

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
        mmfail leg.mesh-identity 'missing-required-leg:mesh-identity-enrollment:/mnt/factotum/ctl'
    if not
        mmfail leg.mesh-identity 'missing-required-leg:mesh-factotum:/mnt/factotum/ctl'
}}

client=''
if(/bin/test -x /bin/9pcon)
    client=/bin/9pcon
if(/bin/test -x /bin/auxtools){{
    if(~ $client '')
        client=/bin/auxtools
}}
if(~ $client '')
    mmfail leg.9p-client 'missing-required-leg:9p-client:/bin/9pcon:/bin/auxtools'
if not
    mmpass leg.9p-client 'required-leg-present:'^$client

endpoint='{endpoint}'
if(~ $client ''){{
{client_fail_lines}
}}
if not {{
    if(~ $endpoint ''){{
{endpoint_fail_lines}
    }}
    if not {{
{probe_rc}
    }}
}}

mmfinish
if(~ $mm_result FAIL)
    exit 1
exit 0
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
            forbidden_values=[PAYLOAD],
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
) -> None:
    safe = _safe_detail(detail)
    ctx.leg(leg_name, "fail", safe)
    for aid in expected_ids:
        ctx.assertion(aid, False, safe)
    ctx.limitation(safe)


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

    workdir = _workdir(ctx)
    endpoint = _endpoint()

    role_results: dict[str, _RoleResult] = {}
    fossil_node = bundle["fossil_node"]
    prepare_source = _prepare_script(
        node=fossil_node,
        domain=bundle["domain"],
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
            endpoint=endpoint,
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

    contributions: dict[str, list[tuple[str, str, str]]] = {}
    blocked_details: list[str] = []
    failed_details: list[str] = []

    for role in (FOSSIL_ROLE, *ROLE_ORDER):
        result = role_results[role]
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
        if any("missing-required-leg" in item for item in unique_blocked):
            blocker_name = "missing-required-leg"
        elif any("probe-unimplemented" in item for item in unique_blocked):
            blocker_name = "probe-unimplemented"
        else:
            blocker_name = "assertion-blocked"
        ctx.set_blocker(blocker_name, reason)
        for detail in unique_blocked[:6]:
            ctx.limitation(_safe_detail(detail))
        if not endpoint:
            ctx.limitation(
                "mesh 9P endpoint is not provisioned by the node images; "
                "R9_PAIR_SHARE_9P_ENDPOINT is unset"
            )
    if failed_details:
        unique_failed = list(dict.fromkeys(failed_details))
        ctx.limitation(_safe_detail("failed evidence: " + "; ".join(unique_failed)[:600]))

    for role in (FOSSIL_ROLE, *ROLE_ORDER):
        result = role_results[role]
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
