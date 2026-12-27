#!/usr/bin/env python3
"""Host pin for r9-vm.sh domain feed generation (synthetic domctl/nix)."""

from __future__ import annotations

import hashlib
import json
import os
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
R9_VM = REPO_ROOT / "nix/launch/r9-vm.sh"
DOMAIN = "lab.r9"

FAKE_DOMCTL = r'''#!/usr/bin/env python3
import hashlib
import sys
from pathlib import Path


def args_map(args):
    out = {}
    for arg in args:
        if "=" in arg:
            key, value = arg.split("=", 1)
            out[key] = value
    return out


sub = sys.argv[1]
m = args_map(sys.argv[2:])
if sub == "init-ca":
    out = Path(m["out"])
    out.mkdir(parents=True, exist_ok=True)
    (out / "dom.psk").write_text(hashlib.sha256(b"psk").hexdigest() + "\n")
    pub = hashlib.sha256(b"ca-pub").hexdigest()
    print(f"key proto=mesh_ca dom={m['dom']} kid={m.get('kid', '1')} epoch={m.get('epoch', '1')} pub={pub}")
elif sub == "gen-node":
    out = Path(m["out"])
    name = out.stem
    out.write_text(hashlib.sha256(("seed:" + name).encode()).hexdigest() + "\n")
    pub = hashlib.sha256(("pub:" + name).encode()).hexdigest()[:64]
    node = hashlib.sha256(("node:" + name).encode()).hexdigest()[:32]
    print(f"pub={pub}")
    print(f"node={node}")
elif sub == "sign-pub":
    name = Path(m["priv_file"]).stem
    print("sign=" + hashlib.sha256(("sign:" + name).encode()).hexdigest()[:64])
elif sub == "issue-cert":
    seed = Path(m["priv_file"]).read_text().strip()
    serial = int(m["serial"])
    cert = bytearray(152)
    cert[0] = 1
    cert[90:94] = serial.to_bytes(4, "little")
    cert_hex = cert.hex()
    out_dir = Path(m.get("out_dir", "."))
    out_dir.mkdir(parents=True, exist_ok=True)
    print(f"cert={cert_hex}")
    print(f"key proto=mesh_id dom={m['dom']} role=client !priv={seed} cert={cert_hex}")
else:
    print(f"fake domctl: unexpected {sub}", file=sys.stderr)
    sys.exit(1)
'''

FAKE_NIX = '''#!/usr/bin/env bash
if [ "$1" = "eval" ]; then
	cat "$FAKE_PLAN_JSON"
	exit 0
fi
echo "fake nix: unexpected $*" >&2
exit 1
'''

FAKE_EXPECT = '''#!/usr/bin/env bash
exit 0
'''

FAKE_BUILDER = '''#!/usr/bin/env bash
set -e
out="$2"
mkdir -p "$out"
printf iso > "$out/boot.iso"
'''


def write_exec(path: Path, text: str) -> None:
    path.write_text(text)
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def node_plan(node: str, builder: Path, gate: Path) -> dict:
    return {
        "captureName": f"node-{node}.log",
        "background": False,
        "parallelGroup": None,
        "readyFile": None,
        "readyGrep": None,
        "readyTimeout": 10,
        "plan": {
            "argv": ["/bin/true"],
            "require": [],
            "artifact": {
                "kind": "iso",
                "builder": str(builder),
                "kernel": "/dev/null",
                "initrd": "/dev/null",
                "efi": False,
                "append": "",
            },
            "rootMethod": "paqfs",
            "captureName": f"node-{node}.log",
            "nodeEnv": {},
            "disks": [],
            "rootCopy": str(gate / f"{node}.img"),
            "background": False,
        },
    }


def make_plan(work: Path, *, a_sign_pub: bool, b_peer_sign: bool) -> dict:
    builder = work / "fake-bin" / "fake-builder"
    domctl = work / "fake-bin" / "fake-domctl"
    gate = work / "gate"
    gate.mkdir(parents=True, exist_ok=True)
    return {
        "multi": True,
        "series": "domain-feed-pin",
        "gateOut": str(gate),
        "passMarker": "DOMAIN-FEED-PIN PASS",
        "passMarkerRefused": None,
        "link": "stream",
        "accel": "tcg",
        "domctl": str(domctl),
        "relayTag": None,
        "postChecks": [],
        "build": [],
        "buildPaths": [],
        "images": [],
        "domain": {
            "enable": True,
            "dom": DOMAIN,
            "kid": 1,
            "epoch": 1,
            "nodes": [
                {"name": "a", "serial": 1, "role": "server", "groups": "0x4", "signPub": a_sign_pub},
                {"name": "b", "serial": 2, "role": "client", "groups": "0x4", "signPub": True, "emitCertHex": True},
            ],
            "feeds": {
                "a": {"ca": True, "id": "a", "psk": True},
                "b": {"ca": True, "id": "b", "peers": ["a"], "peerSign": b_peer_sign, "psk": True},
            },
        },
        "nodes": [
            {"name": "a", **node_plan("a", builder, gate)},
            {"name": "b", **node_plan("b", builder, gate)},
        ],
    }


def run_launcher(work: Path, plan: dict) -> tuple[int, str, str, Path]:
    plan_path = work / "plan.json"
    plan_path.write_text(json.dumps(plan))
    (work / "flake.nix").write_text("{}\n")
    config = work / "config.nix"
    config.write_text("{}\n")
    bin_dir = work / "fake-bin"
    env = os.environ.copy()
    env.update(
        {
            "PATH": f"{bin_dir}:{env['PATH']}",
            "FAKE_PLAN_JSON": str(plan_path),
            "R9_LAUNCH_PLAN": "/dev/null",
            "R9_LAUNCH_LIB": "/dev/null",
            "R9_LAUNCH_PRELUDE": "/dev/null",
            "R9_LAUNCH_FLAKE": str(work),
            "R9_GATE_OUT": str(work / "gate"),
        }
    )
    run_dir = work / "run"
    proc = subprocess.run(
        ["bash", str(R9_VM), "--run-dir", str(run_dir), str(config)],
        cwd=str(work),
        env=env,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=120,
        check=False,
    )
    return proc.returncode, proc.stdout, proc.stderr, run_dir


def feed_lines(path: Path) -> list[str]:
    return [line for line in path.read_text().splitlines() if line.strip()]


def field(line: str, name: str) -> str | None:
    prefix = name + "="
    for token in line.split():
        if token.startswith(prefix):
            return token[len(prefix) :]
    return None


def main() -> int:
    failures: list[str] = []
    with tempfile.TemporaryDirectory(prefix="r9-domain-feed-pin-") as tmp:
        base = Path(tmp)
        bin_dir = base / "fake-bin"
        bin_dir.mkdir()
        write_exec(bin_dir / "fake-domctl", FAKE_DOMCTL)
        write_exec(bin_dir / "fake-nix", FAKE_NIX)
        write_exec(bin_dir / "fake-expect", FAKE_EXPECT)
        write_exec(bin_dir / "fake-builder", FAKE_BUILDER)
        write_exec(bin_dir / "expect", FAKE_EXPECT)
        write_exec(bin_dir / "nix", FAKE_NIX)

        # Recompute the plan with the fake binaries in the case workdir.
        plan = make_plan(base, a_sign_pub=True, b_peer_sign=True)
        code, out, err, run_dir = run_launcher(base, plan)
        if code != 0:
            failures.append(f"valid feed plan failed rc={code}: {err[-1200:]}")
        else:
            keys = run_dir / "keys"
            b_feed = keys / "b.feed"
            a_feed = keys / "a.feed"
            if not b_feed.is_file() or not a_feed.is_file():
                failures.append("valid feed run emitted no a.feed/b.feed")
            else:
                b_lines = feed_lines(b_feed)
                a_lines = feed_lines(a_feed)
                a_pub = hashlib.sha256(b"pub:a").hexdigest()[:64]
                a_node = hashlib.sha256(b"node:a").hexdigest()[:32]
                a_sign = hashlib.sha256(b"sign:a").hexdigest()[:64]
                psk = hashlib.sha256(b"psk").hexdigest()
                peer = next((l for l in b_lines if l.startswith("key proto=mesh_peer dom=") and field(l, "node") == a_node), None)
                if peer is None:
                    failures.append(f"b.feed missing specific peer line for node {a_node}: {b_lines}")
                else:
                    for name, wanted in (
                        ("rs", a_pub),
                        ("sign", a_sign),
                        ("!psk", psk),
                    ):
                        if field(peer, name) != wanted:
                            failures.append(f"b.feed peer {name}={field(peer, name)!r}, want {wanted!r}")
                    pcert = field(peer, "cert")
                    if not pcert or len(pcert) != 304:
                        failures.append(f"b.feed peer cert is not 304 hex bytes: {pcert!r}")
                    else:
                        serial = int.from_bytes(bytes.fromhex(pcert)[90:94], "little")
                        if serial != 1:
                            failures.append(f"b.feed peer cert serial {serial}, want 1")
                if not any(
                    l.startswith("key proto=mesh_peer dom=")
                    and field(l, "node") is None
                    and field(l, "!psk") == psk
                    for l in b_lines
                ):
                    failures.append("b.feed missing domain !psk line")
                if not any(l.startswith("key proto=mesh_ca dom=") for l in b_lines):
                    failures.append("b.feed missing mesh_ca line")
                if not any(l.startswith("key proto=mesh_id dom=") and field(l, "cert") for l in b_lines):
                    failures.append("b.feed missing certified mesh_id line")
                a_id = next((l for l in a_lines if l.startswith("key proto=mesh_id dom=")), None)
                if a_id is None or not field(a_id, "cert") or "role=server" not in a_id:
                    failures.append(f"a.feed missing certified server mesh_id: {a_lines}")
                else:
                    cert = bytes.fromhex(field(a_id, "cert") or "")
                    if len(cert) != 152 or int.from_bytes(cert[90:94], "little") != 1:
                        failures.append("a.feed mesh_id cert serial is not 1")
                if not (keys / "b.cert.hex").is_file():
                    failures.append("emitCertHex=true did not write b.cert.hex")
                elif (keys / "b.cert.hex").read_text() != (keys / "b.cert").read_text():
                    failures.append("b.cert.hex differs from b.cert")

        bad_base = base / "bad"
        bad_bin = bad_base / "fake-bin"
        bad_bin.mkdir(parents=True)
        write_exec(bad_bin / "fake-domctl", FAKE_DOMCTL)
        write_exec(bad_bin / "fake-nix", FAKE_NIX)
        write_exec(bad_bin / "fake-expect", FAKE_EXPECT)
        write_exec(bad_bin / "fake-builder", FAKE_BUILDER)
        write_exec(bad_bin / "expect", FAKE_EXPECT)
        write_exec(bad_bin / "nix", FAKE_NIX)
        bad_plan = make_plan(bad_base, a_sign_pub=False, b_peer_sign=True)
        code, out, err, run_dir = run_launcher(bad_base, bad_plan)
        if code == 0:
            failures.append("peerSign=true without signPub=true succeeded; expected a named refusal")
        elif "peerSign=true in feed b requires signPub=true for peer a" not in err:
            failures.append(f"missing named peerSign refusal in stderr: {err[-800:]}")

    if failures:
        for failure in failures:
            print(f"FAIL: domain-feed pin: {failure}", file=sys.stderr)
        return 1
    print("PASS: r9-vm domain feed contract (cert=, rs/sign/specific-peer !psk, peerSign refusal)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
