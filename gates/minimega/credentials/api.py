"""Per-run mesh credentials, native-cc factotum provisioning, and boot checks.

The generator invokes the existing host ``domctl`` tool to mint a fresh
``lab.r9`` CA, domain PSK, certified fossil01 node identity, fixture-exact
persona certificates, and dedicated relay A-D identities. Private key lines
are kept in memory or an explicitly requested private directory and are never
emitted in public summaries or evidence. Guest helpers are staged through
native minimega ``cc`` file send and executed by ``/bin/rc``.
"""

from __future__ import annotations

import inspect
import json
import os
import re
import shlex
import shutil
import subprocess
import tempfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Mapping, Sequence

SCHEMA_VERSION = "minimega.credentials.v1"
DOMAIN = "lab.r9"
CA_KID = 1
CA_EPOCH = 1
CERT_FROM_EPOCH = 1
CERT_EXPIRES_EPOCH = 100
FIXTURE_SCHEMA_VERSION = "minimega.fixtures.common.v1"

PERSONA_NAMES = ("larry", "curly", "moe", "bob", "eve")
SPECIAL_IDENTITY_SPECS: dict[str, dict[str, Any]] = {
    "fossil01": {
        "kind": "fossil-node",
        "node": "fossil01",
        "role": "server",
        "serial": 110,
        "uid": 0,
        "groups": 0x0,
        "flags": ("NODE",),
    },
    "relay-a": {
        "kind": "relay-server",
        "node": "cpu01",
        "role": "server",
        "serial": 111,
        "uid": 0,
        "groups": 0x0,
        "flags": ("NODE",),
    },
    "relay-b": {
        "kind": "relay-client",
        "node": "cpu02",
        "role": "client",
        "serial": 112,
        "uid": 0,
        "groups": 0x0,
        "flags": ("NODE",),
    },
    "relay-c": {
        "kind": "relay-client",
        "node": "cpu03",
        "role": "client",
        "serial": 113,
        "uid": 0,
        "groups": 0x0,
        "flags": ("NODE",),
    },
    "relay-d": {
        "kind": "relay-client",
        "node": "cpu04",
        "role": "client",
        "serial": 114,
        "uid": 0,
        "groups": 0x0,
        "flags": ("NODE",),
    },
}

PAIR_SHARE_NODE_IDENTITIES = {
    "fossil01": "fossil01",
    "cpu01": "larry",
    "cpu02": "curly",
    "cpu03": "moe",
    "cpu05": "eve",
}
RELAY_NODE_IDENTITIES = {
    "cpu01": "relay-a",
    "cpu02": "relay-b",
    "cpu03": "relay-c",
    "cpu04": "relay-d",
}
EXPERIMENT_NODE_IDENTITIES = {
    "pair-share": PAIR_SHARE_NODE_IDENTITIES,
    "relay-flood": RELAY_NODE_IDENTITIES,
}
EXPERIMENT_ALIASES = {
    "pair-share": "pair-share",
    "perm.pair-share": "pair-share",
    "relay-flood": "relay-flood",
    "disc.relay-flood": "relay-flood",
}

# Static boot network map from gates/minimega/images/nodes/*.nix.
NODE_NETWORK = {
    "fossil01": {
        "ethers": ("ether0", "ether1"),
        "addresses": {"ether0": (), "ether1": ("10.120.0.10",)},
    },
    "cpu01": {
        "ethers": ("ether0",),
        "addresses": {"ether0": ("10.121.0.1", "10.120.0.11")},
    },
    "cpu02": {
        "ethers": ("ether0", "ether1"),
        "addresses": {
            "ether0": ("10.121.0.2", "10.120.0.12"),
            "ether1": ("10.122.0.2",),
        },
    },
    "cpu03": {
        "ethers": ("ether0", "ether1"),
        "addresses": {
            "ether0": ("10.122.0.3", "10.120.0.13"),
            "ether1": ("10.123.0.3",),
        },
    },
    "cpu04": {
        "ethers": ("ether0",),
        "addresses": {"ether0": ("10.123.0.4",)},
    },
    "cpu05": {
        "ethers": ("ether0",),
        "addresses": {"ether0": ("10.120.0.15",)},
    },
}
# Present NIC count per experiment topology (mesh-13 subset vs relay-4).
EXPERIMENT_NODE_ETHERS = {
    "pair-share": {
        "fossil01": ("ether0", "ether1"),
        "cpu01": ("ether0",),
        "cpu02": ("ether0",),
        "cpu03": ("ether0",),
        "cpu05": ("ether0",),
    },
    "relay-flood": {
        "cpu01": ("ether0",),
        "cpu02": ("ether0", "ether1"),
        "cpu03": ("ether0", "ether1"),
        "cpu04": ("ether0",),
    },
}

_HEX32_RE = re.compile(r"^[0-9a-f]{64}$")
_HEX16_RE = re.compile(r"^[0-9a-f]{32}$")
_CERT_HEX_RE = re.compile(r"^[0-9a-f]{304}$")
_REDACT_RE = re.compile(r"(!(?:priv|sign|psk))=[^\s]+")


class CredentialError(RuntimeError):
    """Named fail-closed credential/provisioning error."""

    def __init__(self, code: str, detail: str = ""):
        self.code = code
        self.detail = detail
        super().__init__(f"{code}: {detail}" if detail else code)


def _fixtures_data_dir() -> Path:
    return Path(__file__).resolve().parents[1] / "fixtures" / "common" / "data"


def _guest_dir() -> Path:
    return Path(__file__).resolve().parent / "guest"


def fixture_persona_specs() -> dict[str, dict[str, Any]]:
    """Exact fixture personas (lab.r9) used for generated credentials."""
    root = _fixtures_data_dir()
    try:
        personas = json.loads((root / "personas.json").read_text(encoding="utf-8"))
        certs = json.loads((root / "certs.json").read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise CredentialError("fixture-unavailable", str(exc)) from exc
    if personas.get("schemaVersion") != FIXTURE_SCHEMA_VERSION:
        raise CredentialError("fixture-invalid", "personas.json schemaVersion mismatch")
    entries = personas.get("personas", {})
    cert_entries = {
        entry.get("name"): entry
        for entry in certs.get("certificates", [])
        if isinstance(entry, dict)
    }
    specs: dict[str, dict[str, Any]] = {}
    for name in PERSONA_NAMES:
        entry = entries.get(name)
        cert = cert_entries.get(name)
        if not isinstance(entry, dict) or not isinstance(cert, dict):
            raise CredentialError("fixture-invalid", f"missing persona {name}")
        if entry.get("domain") != DOMAIN:
            raise CredentialError("fixture-invalid", f"persona {name} domain is not {DOMAIN}")
        serial = entry.get("certSerial")
        uid = entry.get("uid")
        flags = entry.get("flags")
        mask = str(entry.get("groupsMask", ""))
        if (
            not isinstance(serial, int)
            or isinstance(serial, bool)
            or not isinstance(uid, int)
            or isinstance(uid, bool)
            or not isinstance(flags, list)
            or not flags
        ):
            raise CredentialError("fixture-invalid", f"persona {name} metadata malformed")
        if (
            cert.get("uid") != uid
            or cert.get("domain") != entry.get("domain")
            or cert.get("serial") != serial
            or cert.get("flags") != flags
            or cert.get("groupsMask") != mask
            or cert.get("node") != entry.get("primaryNode")
        ):
            raise CredentialError("fixture-invalid", f"persona {name} cert/persona mismatch")
        try:
            groups = int(mask, 0)
        except ValueError as exc:
            raise CredentialError("fixture-invalid", f"persona {name} groupsMask") from exc
        specs[name] = {
            "kind": "persona",
            "node": str(entry.get("primaryNode", "")),
            "role": "client",
            "serial": serial,
            "uid": uid,
            "groups": groups,
            "flags": tuple(str(flag) for flag in flags),
        }
    return specs


def _identity_specs() -> dict[str, dict[str, Any]]:
    specs = dict(SPECIAL_IDENTITY_SPECS)
    specs.update(fixture_persona_specs())
    return specs


def _repo_root() -> Path:
    return Path(__file__).resolve().parents[3]


def resolve_domctl(path: str | os.PathLike[str] | None = None, *, allow_build: bool = False) -> Path:
    """Locate the host domctl binary (explicit, env, repo target, or PATH)."""
    if path is not None:
        candidate = Path(path)
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return candidate
        raise CredentialError("domctl-missing", str(candidate))
    env = os.environ.get("R9_DOMCTL")
    candidates: list[Path] = []
    if env:
        candidates.append(Path(env))
    repo = _repo_root()
    candidates.extend(
        [
            repo / "sys/src/libstd_r9/examples/domctl/target/debug/domctl",
            repo / "sys/src/libstd_r9/examples/domctl/target/release/domctl",
        ]
    )
    which = shutil.which("domctl")
    if which:
        candidates.append(Path(which))
    for candidate in candidates:
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return candidate
    if allow_build and shutil.which("cargo"):
        manifest = repo / "sys/src/libstd_r9/examples/domctl/Cargo.toml"
        proc = subprocess.run(
            ["cargo", "build", "--manifest-path", str(manifest), "--bin", "domctl"],
            cwd=str(repo),
            capture_output=True,
            text=True,
            check=False,
        )
        built = repo / "sys/src/libstd_r9/examples/domctl/target/debug/domctl"
        if proc.returncode == 0 and built.is_file():
            return built
    raise CredentialError(
        "domctl-missing",
        "set R9_DOMCTL or build sys/src/libstd_r9/examples/domctl (cargo build --bin domctl)",
    )


def _hex_field(text: str, name: str, *, length: int | None = None) -> str:
    pattern = re.compile(rf"(?:^|\s){re.escape(name)}=([0-9a-f]+)(?:\s|$)", re.MULTILINE)
    match = pattern.search(text)
    if not match:
        raise CredentialError("domctl-output", f"missing {name}=")
    value = match.group(1)
    if length is not None and len(value) != length:
        raise CredentialError("domctl-output", f"bad {name}= length")
    return value


def _run_domctl(domctl: Path, args: Sequence[str], *, what: str) -> str:
    try:
        proc = subprocess.run(
            [str(domctl), *args],
            capture_output=True,
            text=True,
            check=False,
        )
    except OSError as exc:
        raise CredentialError("domctl-exec", f"{what}: {type(exc).__name__}") from exc
    if proc.returncode != 0:
        detail = (proc.stderr or "").strip().replace("\n", " ")[:240]
        raise CredentialError("domctl-failed", f"{what}: rc={proc.returncode}: {detail}")
    return proc.stdout


class Identity:
    """One mesh identity. Private seed is never shown in repr or public JSON."""

    def __init__(
        self,
        *,
        name: str,
        kind: str,
        node: str,
        role: str,
        domain: str,
        serial: int,
        uid: int,
        groups: int,
        flags: tuple[str, ...],
        seed_hex: str,
        static_pub_hex: str,
        node_id_hex: str,
        sign_pub_hex: str,
        cert_hex: str,
    ) -> None:
        self.name = name
        self.kind = kind
        self.node = node
        self.role = role
        self.domain = domain
        self.serial = serial
        self.uid = uid
        self.groups = groups
        self.flags = flags
        self._seed_hex = seed_hex
        self.static_pub_hex = static_pub_hex
        self.node_id_hex = node_id_hex
        self.sign_pub_hex = sign_pub_hex
        self.cert_hex = cert_hex

    def __repr__(self) -> str:
        return (
            f"Identity(name={self.name!r}, kind={self.kind!r}, serial={self.serial}, "
            f"uid={self.uid}, node={self.node!r}, role={self.role!r})"
        )

    @property
    def flags_mask(self) -> int:
        bits = {"NODE": 0x01, "USER": 0x02, "AUTHORITY": 0x04}
        mask = 0
        for flag in self.flags:
            if flag not in bits:
                raise CredentialError("identity-flags", f"{self.name}: unknown flag {flag}")
            mask |= bits[flag]
        return mask

    @property
    def role_flags(self) -> str:
        return ",".join(flag.lower() for flag in self.flags)

    @property
    def seed_hex(self) -> str:
        return self._seed_hex

    def public_dict(self) -> dict[str, Any]:
        return {
            "name": self.name,
            "kind": self.kind,
            "node": self.node,
            "role": self.role,
            "domain": self.domain,
            "serial": self.serial,
            "uid": self.uid,
            "groupsMask": f"0x{self.groups:016x}",
            "flags": list(self.flags),
            "flagsMask": f"0x{self.flags_mask:02x}",
            "staticPub": self.static_pub_hex,
            "nodeId": self.node_id_hex,
            "signPub": self.sign_pub_hex,
            "cert": self.cert_hex,
        }


class CredentialBundle:
    """One run's fresh lab.r9 CA, PSK, identities, and private ctl feeds."""

    def __init__(
        self,
        *,
        domain: str,
        kid: int,
        epoch: int,
        ca_line: str,
        ca_pub_hex: str,
        ca_seed_hex: str,
        psk_hex: str,
        revoked_crl: bytes,
        identities: Mapping[str, Identity],
        feeds: Mapping[str, tuple[str, ...]],
    ) -> None:
        self.domain = domain
        self.kid = kid
        self.epoch = epoch
        self.ca_line = ca_line
        self.ca_pub_hex = ca_pub_hex
        self._ca_seed_hex = ca_seed_hex
        self._psk_hex = psk_hex
        self.revoked_crl = revoked_crl
        self.identities: dict[str, Identity] = dict(identities)
        self.feeds: dict[str, tuple[str, ...]] = {k: tuple(v) for k, v in feeds.items()}

    def __repr__(self) -> str:
        return (
            f"CredentialBundle(domain={self.domain!r}, identities={len(self.identities)}, "
            f"feeds={len(self.feeds)})"
        )

    @property
    def ca_seed_hex(self) -> str:
        return self._ca_seed_hex

    @property
    def psk_hex(self) -> str:
        return self._psk_hex

    def secret_values(self) -> tuple[str, ...]:
        values = [self._ca_seed_hex, self._psk_hex]
        values.extend(identity.seed_hex for identity in self.identities.values())
        return tuple(values)

    def identity(self, name: str) -> Identity:
        try:
            return self.identities[name]
        except KeyError as exc:
            raise CredentialError("identity-unknown", name) from exc

    def feed_lines(self, name: str) -> tuple[str, ...]:
        try:
            return self.feeds[name]
        except KeyError as exc:
            raise CredentialError("feed-unknown", name) from exc

    def feed_text(self, name: str) -> str:
        return "\n".join(self.feed_lines(name)) + "\n"

    def identity_for_node(self, experiment: str, node: str) -> Identity:
        exp = _normalize_experiment(experiment)
        mapping = EXPERIMENT_NODE_IDENTITIES[exp]
        if node not in mapping:
            raise CredentialError("node-not-in-experiment", f"{exp}:{node}")
        return self.identity(mapping[node])

    def feed_for_node(self, experiment: str, node: str) -> str:
        return self.feed_text(self.identity_for_node(experiment, node).name)

    def redacted_feed(self, name: str) -> list[str]:
        return [_REDACT_RE.sub(r"\1?", line) for line in self.feed_lines(name)]

    def public_summary(self) -> dict[str, Any]:
        feeds = {}
        for name, lines in self.feeds.items():
            counts: dict[str, int] = {}
            for line in lines:
                match = re.search(r"\bproto=([A-Za-z0-9_]+)", line)
                if match:
                    counts[match.group(1)] = counts.get(match.group(1), 0) + 1
            feeds[name] = {
                "keyCount": len(lines),
                "keyCounts": counts,
                "redactedLines": self.redacted_feed(name),
            }
        identities = {name: ident.public_dict() for name, ident in self.identities.items()}
        return {
            "schemaVersion": SCHEMA_VERSION,
            "domain": self.domain,
            "authorities": {
                self.domain: {
                    "kid": self.kid,
                    "epoch": self.epoch,
                    "pub": self.ca_pub_hex,
                    "ctlLine": self.ca_line,
                }
            },
            "identities": identities,
            "serials": {name: ident.serial for name, ident in self.identities.items()},
            "nodeIdentities": {
                exp: dict(mapping) for exp, mapping in EXPERIMENT_NODE_IDENTITIES.items()
            },
            "feeds": feeds,
            "revokedCrlBytes": len(self.revoked_crl),
        }

    def write_private_bundle(self, directory: str | os.PathLike[str]) -> Path:
        target = Path(directory)
        if target.exists():
            raise CredentialError("private-dir-exists", str(target))
        target.mkdir(parents=True, mode=0o700)
        os.chmod(target, 0o700)
        try:
            self._write_file(target / "summary.json", json.dumps(self.public_summary(), indent=2, sort_keys=True) + "\n")
            self._write_file(target / "ca.key", self._ca_seed_hex + "\n")
            self._write_file(target / "dom.psk", self._psk_hex + "\n")
            self._write_file(target / "ca.pub", self.ca_pub_hex + "\n")
            self._write_file(target / "ca.ctl", self.ca_line + "\n")
            (target / "revoked.roar").write_bytes(self.revoked_crl)
            for name, lines in self.feeds.items():
                self._write_file(target / f"{name}.feed", "\n".join(lines) + "\n")
            certs = target / "certs"
            certs.mkdir(mode=0o755)
            for name, ident in self.identities.items():
                self._write_file(certs / f"{name}.cert", ident.cert_hex + "\n")
                self._write_file(certs / f"{name}.pub", ident.static_pub_hex + "\n")
        except OSError as exc:
            raise CredentialError("private-write-failed", type(exc).__name__) from exc
        return target

    @staticmethod
    def _write_file(path: Path, text: str) -> None:
        path.write_text(text, encoding="utf-8")
        os.chmod(path, 0o600)


def _normalize_experiment(experiment: str) -> str:
    normalized = EXPERIMENT_ALIASES.get(str(experiment or "").strip())
    if normalized is None:
        raise CredentialError("experiment-unknown", str(experiment))
    return normalized


def generate_bundle(
    *,
    domctl: str | os.PathLike[str] | None = None,
    allow_build_domctl: bool = False,
    domain: str = DOMAIN,
    kid: int = CA_KID,
    epoch: int = CA_EPOCH,
) -> CredentialBundle:
    """Generate one fresh per-run credential bundle via domctl."""
    tool = resolve_domctl(domctl, allow_build=allow_build_domctl)
    specs = _identity_specs()
    serials = [spec["serial"] for spec in specs.values()]
    if len(set(serials)) != len(serials):
        raise CredentialError("serial-collision", "identity serials must be unique")
    with tempfile.TemporaryDirectory(prefix="r9-mesh-cred-") as raw_dir:
        temp = Path(raw_dir)
        os.chmod(temp, 0o700)
        ca_key = temp / "ca.key"
        init_out = _run_domctl(
            tool,
            [
                "init-ca",
                f"dom={domain}",
                f"kid={kid}",
                f"epoch={epoch}",
                f"out={temp}",
                f"ca_key={ca_key}",
            ],
            what="init-ca",
        )
        ca_lines = [line for line in init_out.splitlines() if line.startswith("key proto=mesh_ca ")]
        if len(ca_lines) != 1:
            raise CredentialError("domctl-output", "init-ca emitted no mesh_ca line")
        ca_line = ca_lines[0]
        ca_pub = _hex_field(ca_line, "pub", length=64)
        try:
            psk = (temp / "dom.psk").read_text(encoding="utf-8").strip()
            ca_seed = ca_key.read_text(encoding="utf-8").strip()
            crl = (temp / "revoked.roar").read_bytes()
        except OSError as exc:
            raise CredentialError("domctl-output", f"missing generated CA material: {type(exc).__name__}") from exc
        if not _HEX32_RE.fullmatch(psk):
            raise CredentialError("domctl-output", "dom.psk is not 64 hex")
        if not _HEX32_RE.fullmatch(ca_seed):
            raise CredentialError("domctl-output", "ca.key is not 64 hex")

        identities: dict[str, Identity] = {}
        seeds: set[str] = set()
        for name, spec in specs.items():
            keyfile = temp / f"{name}.key"
            gen_out = _run_domctl(tool, ["gen-node", f"out={keyfile}"], what=f"gen-node:{name}")
            static_pub = _hex_field(gen_out, "pub", length=64)
            node_id = _hex_field(gen_out, "node", length=32)
            sign_out = _run_domctl(tool, ["sign-pub", f"priv_file={keyfile}"], what=f"sign-pub:{name}")
            sign_pub = _hex_field(sign_out, "sign", length=64)
            try:
                seed = keyfile.read_text(encoding="utf-8").strip()
            except OSError as exc:
                raise CredentialError("domctl-output", f"{name}.key unreadable") from exc
            if not _HEX32_RE.fullmatch(seed):
                raise CredentialError("domctl-output", f"{name}.key is not 64 hex")
            if seed in seeds:
                raise CredentialError("shared-private-key", name)
            seeds.add(seed)
            flags = ",".join(str(flag).lower() for flag in spec["flags"])
            issue_out = _run_domctl(
                tool,
                [
                    "issue-cert",
                    f"dom={domain}",
                    f"ca_key={ca_key}",
                    f"kid={kid}",
                    f"pub={static_pub}",
                    f"serial={spec['serial']}",
                    f"uid={spec['uid']}",
                    f"groups=0x{spec['groups']:x}",
                    f"from={CERT_FROM_EPOCH}",
                    f"expires={CERT_EXPIRES_EPOCH}",
                    f"role={flags}",
                    f"out_dir={temp / 'peers'}",
                ],
                what=f"issue-cert:{name}",
            )
            cert_matches = re.findall(r"^cert=([0-9a-f]+)$", issue_out, re.MULTILINE)
            if len(cert_matches) != 1 or not _CERT_HEX_RE.fullmatch(cert_matches[0]):
                raise CredentialError("domctl-output", f"issue-cert:{name} emitted no cert")
            cert_hex = cert_matches[0]
            identities[name] = Identity(
                name=name,
                kind=str(spec["kind"]),
                node=str(spec["node"]),
                role=str(spec["role"]),
                domain=domain,
                serial=int(spec["serial"]),
                uid=int(spec["uid"]),
                groups=int(spec["groups"]),
                flags=tuple(str(flag) for flag in spec["flags"]),
                seed_hex=seed,
                static_pub_hex=static_pub,
                node_id_hex=node_id,
                sign_pub_hex=sign_pub,
                cert_hex=cert_hex,
            )

        def mesh_id_line(ident: Identity, role: str) -> str:
            return (
                f"key proto=mesh_id dom={domain} role={role} "
                f"!priv={ident.seed_hex} cert={ident.cert_hex}"
            )

        def domain_psk_line() -> str:
            return f"key proto=mesh_peer dom={domain} !psk={psk}"

        def peer_line(ident: Identity) -> str:
            return (
                f"key proto=mesh_peer dom={domain} node={ident.node_id_hex} "
                f"rs={ident.static_pub_hex} sign={ident.sign_pub_hex} "
                f"cert={ident.cert_hex} !psk={psk}"
            )

        fossil = identities["fossil01"]
        relay_a = identities["relay-a"]
        feeds: dict[str, tuple[str, ...]] = {}
        feeds["fossil01"] = (ca_line, domain_psk_line(), mesh_id_line(fossil, "server"))
        for persona in PERSONA_NAMES:
            feeds[persona] = (
                ca_line,
                domain_psk_line(),
                peer_line(fossil),
                mesh_id_line(identities[persona], "client"),
            )
        feeds["relay-a"] = (ca_line, domain_psk_line(), mesh_id_line(relay_a, "server"))
        for relay in ("relay-b", "relay-c", "relay-d"):
            feeds[relay] = (
                ca_line,
                peer_line(relay_a),
                mesh_id_line(identities[relay], "client"),
            )
        return CredentialBundle(
            domain=domain,
            kid=kid,
            epoch=epoch,
            ca_line=ca_line,
            ca_pub_hex=ca_pub,
            ca_seed_hex=ca_seed,
            psk_hex=psk,
            revoked_crl=crl,
            identities=identities,
            feeds=feeds,
        )


@dataclass
class ProvisionResult:
    node: str
    key_count: int
    exit_code: int | None
    stdout: str
    stderr: str
    guest_feed_path: str


@dataclass
class BootCheck:
    status: str
    name: str
    detail: str


@dataclass
class BootCheckResult:
    node: str
    experiment: str
    identity: str
    exit_code: int | None
    checks: list[BootCheck] = field(default_factory=list)
    summary: str = ""
    passed: bool = False


def _normalize_feed(feed: str | Sequence[str]) -> list[str]:
    if isinstance(feed, str):
        lines = feed.splitlines()
    else:
        lines = []
        for item in feed:
            if not isinstance(item, str) or "\n" in item or "\r" in item:
                raise CredentialError("feed-invalid", "feed entries must be single-line strings")
            lines.append(item)
    lines = [line.strip() for line in lines if line.strip()]
    if not lines:
        raise CredentialError("feed-invalid", "empty credential feed")
    for index, line in enumerate(lines, start=1):
        if not line.startswith("key ") or any(ord(ch) < 0x20 or ord(ch) == 0x7F for ch in line):
            raise CredentialError("feed-invalid", f"line {index} is not a safe factotum key line")
    return lines


def _unwrap_cc(cc: Any) -> Any:
    if hasattr(cc, "stage_text") or hasattr(cc, "stage_file"):
        return cc
    inner = getattr(cc, "cc", None)
    if inner is not None:
        return inner
    raise CredentialError("cc-invalid", "expected a native-cc client")


def _exec_takes_node(fn: Any) -> bool:
    try:
        params = list(inspect.signature(fn).parameters.values())
    except (TypeError, ValueError):
        return False
    if not params:
        return False
    return params[0].name == "node" or len(params) >= 2


def _cleanup_host_staging(cc: Any, node: str) -> None:
    venue = getattr(cc, "venue", None)
    namespace = getattr(cc, "namespace", None)
    files_root = getattr(cc, "files_root", None)
    if not venue or not namespace or not files_root:
        return
    shell = getattr(venue, "shell", None)
    if not callable(shell):
        return
    path = f"{str(files_root).rstrip('/')}/{namespace}/credentials/{node}"
    try:
        shell(f"sudo rm -rf {shlex.quote(path)}", timeout=30, check=False)
    except Exception:  # noqa: BLE001 - best effort secret staging cleanup
        pass


def _provision_via_client(
    cc: Any,
    node: str,
    lines: list[str],
    script_text: str,
    *,
    timeout: float,
) -> ProvisionResult:
    script_rel = "credentials/provision-keys.rc"
    feed_rel = f"credentials/{node}/feed"
    try:
        cc.stage_text(node, script_text, script_rel, mode=0o755)
        cc.stage_text(node, "\n".join(lines) + "\n", feed_rel, mode=0o600)
        result = cc.exec(
            node,
            [
                "/bin/rc",
                "/tmp/miniccc/files/credentials/provision-keys.rc",
                f"/tmp/miniccc/files/{feed_rel}",
                str(len(lines)),
            ],
            timeout=timeout,
        )
    finally:
        _cleanup_host_staging(cc, node)
    exit_code = getattr(result, "exit_code", None)
    stdout = getattr(result, "stdout_text", None)
    if stdout is None:
        raw = getattr(result, "stdout", b"")
        stdout = raw.decode("utf-8", "replace") if isinstance(raw, (bytes, bytearray)) else str(raw)
    stderr = getattr(result, "stderr_text", None)
    if stderr is None:
        raw = getattr(result, "stderr", b"")
        stderr = raw.decode("utf-8", "replace") if isinstance(raw, (bytes, bytearray)) else str(raw)
    return ProvisionResult(
        node=node,
        key_count=len(lines),
        exit_code=exit_code,
        stdout=stdout,
        stderr=stderr,
        guest_feed_path=f"/tmp/miniccc/files/{feed_rel}",
    )


def _provision_via_bound(
    bound: Any,
    node: str,
    lines: list[str],
    script_text: str,
    *,
    timeout: float,
) -> ProvisionResult:
    stage = getattr(bound, "stage_file", None)
    if not callable(stage):
        stage = getattr(bound, "stage_bytes", None)
    if not callable(stage):
        raise CredentialError("cc-invalid", "bound executor has no stage_file")
    script_path = stage("credentials/provision-keys.rc", script_text.encode("utf-8"))
    feed_path = stage(f"credentials/{node}/feed", ("\n".join(lines) + "\n").encode("utf-8"))
    result = bound.exec(
        f"/bin/rc {script_path} {feed_path} {len(lines)}",
        timeout=timeout,
    )
    exit_code = getattr(result, "exit_code", None)
    stdout = getattr(result, "stdout_text", None)
    if stdout is None:
        raw = getattr(result, "stdout", b"")
        stdout = raw.decode("utf-8", "replace") if isinstance(raw, (bytes, bytearray)) else str(raw)
    stderr = getattr(result, "stderr_text", None)
    if stderr is None:
        raw = getattr(result, "stderr", b"")
        stderr = raw.decode("utf-8", "replace") if isinstance(raw, (bytes, bytearray)) else str(raw)
    return ProvisionResult(
        node=node,
        key_count=len(lines),
        exit_code=exit_code,
        stdout=stdout,
        stderr=stderr,
        guest_feed_path=str(feed_path),
    )


def provision_keys(
    cc: Any,
    node: str,
    feed: str | Sequence[str],
    *,
    timeout: float = 120.0,
) -> ProvisionResult:
    """Stage and install one node's factotum feed through native cc."""
    if not isinstance(node, str) or not re.fullmatch(r"[a-z0-9][a-z0-9-]*", node):
        raise CredentialError("node-invalid", str(node))
    lines = _normalize_feed(feed)
    script_text = (_guest_dir() / "provision-keys.rc").read_text(encoding="utf-8")
    obj = _unwrap_cc(cc)
    exec_fn = getattr(obj, "exec", None)
    if not callable(exec_fn):
        raise CredentialError("cc-invalid", "cc executor has no exec")
    if hasattr(obj, "stage_text") and _exec_takes_node(exec_fn):
        result = _provision_via_client(obj, node, lines, script_text, timeout=timeout)
    elif hasattr(obj, "stage_file") or hasattr(obj, "stage_bytes"):
        result = _provision_via_bound(obj, node, lines, script_text, timeout=timeout)
    else:
        raise CredentialError("cc-invalid", "unsupported native-cc shape")
    if result.exit_code != 0:
        detail = (result.stdout or result.stderr or "").strip().replace("\n", " ")[:240]
        raise CredentialError(
            "provision-failed",
            f"{node}: exit={result.exit_code}: {detail}",
        )
    return result


def provision_bundle_node(
    cc: Any,
    bundle: CredentialBundle,
    experiment: str,
    node: str,
    *,
    timeout: float = 120.0,
) -> ProvisionResult:
    """Select the experiment/node identity from a bundle and provision it."""
    return provision_keys(cc, node, bundle.feed_for_node(experiment, node), timeout=timeout)


def expected_boot_profile(node: str, experiment: str) -> dict[str, Any]:
    exp = _normalize_experiment(experiment)
    mapping = EXPERIMENT_NODE_IDENTITIES[exp]
    if node not in mapping:
        raise CredentialError("node-not-in-experiment", f"{exp}:{node}")
    if node not in NODE_NETWORK or node not in EXPERIMENT_NODE_ETHERS[exp]:
        raise CredentialError("node-network-unknown", f"{exp}:{node}")
    identity_name = mapping[node]
    if identity_name == "fossil01" or identity_name == "relay-a":
        role, peer_mode, peer_count = "server", "domain-psk", 1
    elif identity_name.startswith("relay-"):
        role, peer_mode, peer_count = "client", "relay-a-peer", 1
    else:
        role, peer_mode, peer_count = "client", "fossil-peer", 2
    ethers = EXPERIMENT_NODE_ETHERS[exp][node]
    address_specs: list[str] = []
    for iface in ethers:
        for addr in NODE_NETWORK[node]["addresses"].get(iface, ()):
            address_specs.append(f"{iface}={addr}")
    return {
        "node": node,
        "experiment": exp,
        "identity": identity_name,
        "nics": len(ethers),
        "mesh_id_role": role,
        "peer_mode": peer_mode,
        "peer_count": peer_count,
        "ethers": list(ethers),
        "address_specs": address_specs,
    }


def _parse_boot_output(stdout: str, stderr: str) -> tuple[list[BootCheck], str]:
    checks: list[BootCheck] = []
    summary = ""
    for line in stdout.splitlines():
        parts = line.strip().split(None, 3)
        if len(parts) < 3 or parts[0] != "BOOTCHECK1":
            continue
        if parts[1] == "SUMMARY":
            rest = f"{parts[2]} {parts[3] if len(parts) == 4 else ''}".strip()
            summary = rest
            continue
        detail = parts[3] if len(parts) == 4 else ""
        checks.append(BootCheck(status=parts[1], name=parts[2], detail=detail))
    return checks, summary


def run_boot_acceptance(
    cc: Any,
    node: str,
    experiment: str,
    *,
    timeout: float = 120.0,
    forbidden_values: Sequence[str] = (),
) -> BootCheckResult:
    """Run the guest boot acceptance oracle on one node after provisioning."""
    profile = expected_boot_profile(node, experiment)
    script_text = (_guest_dir() / "accept-boot.rc").read_text(encoding="utf-8")
    args = [
        "/bin/rc",
        "/tmp/miniccc/files/credentials/accept-boot.rc",
        profile["node"],
        profile["experiment"],
        str(profile["nics"]),
        profile["mesh_id_role"],
        profile["peer_mode"],
        str(profile["peer_count"]),
        *profile["address_specs"],
    ]
    obj = _unwrap_cc(cc)
    exec_fn = getattr(obj, "exec", None)
    if not callable(exec_fn):
        raise CredentialError("cc-invalid", "cc executor has no exec")
    if hasattr(obj, "stage_text") and _exec_takes_node(exec_fn):
        try:
            obj.stage_text(node, script_text, "credentials/accept-boot.rc", mode=0o755)
            result = obj.exec(node, args, timeout=timeout)
        finally:
            _cleanup_host_staging(obj, node)
    elif hasattr(obj, "stage_file") or hasattr(obj, "stage_bytes"):
        stage = getattr(obj, "stage_file", None)
        if not callable(stage):
            stage = getattr(obj, "stage_bytes", None)
        script_path = stage("credentials/accept-boot.rc", script_text.encode("utf-8"))
        cmd = " ".join(shlex.quote(part) for part in [args[0], str(script_path), *args[2:]])
        result = obj.exec(cmd, timeout=timeout)
    else:
        raise CredentialError("cc-invalid", "unsupported native-cc shape")
    exit_code = getattr(result, "exit_code", None)
    stdout = getattr(result, "stdout_text", None)
    if stdout is None:
        raw = getattr(result, "stdout", b"")
        stdout = raw.decode("utf-8", "replace") if isinstance(raw, (bytes, bytearray)) else str(raw)
    stderr = getattr(result, "stderr_text", None)
    if stderr is None:
        raw = getattr(result, "stderr", b"")
        stderr = raw.decode("utf-8", "replace") if isinstance(raw, (bytes, bytearray)) else str(raw)
    leaks = [value for value in forbidden_values if value and (value in stdout or value in stderr)]
    checks, summary = _parse_boot_output(stdout, stderr)
    passed = exit_code == 0 and bool(checks) and summary.startswith("PASS ") and not leaks
    if leaks:
        checks.append(BootCheck(status="FAIL", name="secret", detail="secret-detected-redacted"))
        summary = f"FAIL node={node}:secret-detected-redacted"
    return BootCheckResult(
        node=node,
        experiment=profile["experiment"],
        identity=profile["identity"],
        exit_code=exit_code,
        checks=checks,
        summary=summary,
        passed=passed,
    )
