#!/usr/bin/env python3
"""Host tests for per-run credentials, native-cc provisioning, and boot checks."""

from __future__ import annotations

import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

TESTS_DIR = Path(__file__).resolve().parent
CRED_DIR = TESTS_DIR.parent
MINIMEGA_DIR = CRED_DIR.parent
REPO_ROOT = MINIMEGA_DIR.parents[1]
if str(CRED_DIR) not in sys.path:
    sys.path.insert(0, str(CRED_DIR))

import api  # noqa: E402


class FakeResult:
    def __init__(self, exit_code: int = 0, stdout: str = "", stderr: str = ""):
        self.exit_code = exit_code
        self.stdout = stdout.encode()
        self.stderr = stderr.encode()
        self.stdout_text = stdout
        self.stderr_text = stderr


class FakeVenue:
    def __init__(self):
        self.calls: list[tuple[str, float | None, bool]] = []

    def shell(self, script: str, *, timeout: float | None = 300, check: bool = True):
        self.calls.append((script, timeout, check))
        return FakeResult()


class FakeCcClient:
    def __init__(self, result: FakeResult | None = None):
        self.result = result or FakeResult(0, "provision-keys: ok lines=4\n")
        self.staged: list[tuple[str, str, str, int | None]] = []
        self.execs: list[tuple[str, list[str], float | None]] = []
        self.venue = FakeVenue()
        self.namespace = "mm-test"
        self.files_root = "/tmp/minimega/files"

    def stage_text(self, node: str, content: str | bytes, guest_rel: str, *, mode: int = 0o644) -> str:
        data = content.decode() if isinstance(content, (bytes, bytearray)) else content
        self.staged.append((node, guest_rel, data, mode))
        return f"/tmp/miniccc/files/{guest_rel}"

    def exec(self, node: str, argv: list[str], *, timeout: float | None = None):
        self.execs.append((node, list(argv), timeout))
        return self.result


class FakeBoundCc:
    def __init__(self, result: FakeResult | None = None):
        self.result = result or FakeResult(0, "provision-keys: ok lines=4\n")
        self.staged: list[tuple[str, str]] = []
        self.execs: list[tuple[str, float | None]] = []

    def stage_file(self, rel_path: str, data: bytes | str) -> str:
        text = data.decode() if isinstance(data, (bytes, bytearray)) else data
        self.staged.append((rel_path, text))
        return f"/tmp/miniccc/files/{rel_path}"

    def exec(self, command: str, *, timeout: float | None = None):
        self.execs.append((command, timeout))
        return self.result


def _tokens(line: str) -> dict[str, str]:
    out: dict[str, str] = {}
    for token in line.split()[1:]:
        if "=" in token:
            key, value = token.split("=", 1)
            out[key] = value
    return out


class CredentialTests(unittest.TestCase):
    maxDiff = None
    bundle: api.CredentialBundle
    domctl: Path

    @classmethod
    def setUpClass(cls):
        cls.domctl = api.resolve_domctl(allow_build=True)
        cls.bundle = api.generate_bundle(domctl=cls.domctl)

    def test_persona_metadata_and_domctl_inspect_match_fixture(self):
        personas = json.loads(
            (MINIMEGA_DIR / "fixtures/common/data/personas.json").read_text(encoding="utf-8")
        )["personas"]
        certs = json.loads(
            (MINIMEGA_DIR / "fixtures/common/data/certs.json").read_text(encoding="utf-8")
        )["certificates"]
        cert_by_name = {entry["name"]: entry for entry in certs}
        for name in ("larry", "curly", "moe", "bob", "eve"):
            fixture = personas[name]
            cert_fixture = cert_by_name[name]
            ident = self.bundle.identity(name)
            self.assertEqual(ident.domain, "lab.r9")
            self.assertEqual(ident.uid, fixture["uid"])
            self.assertEqual(ident.serial, fixture["certSerial"])
            self.assertEqual(ident.groups, int(fixture["groupsMask"], 0))
            self.assertEqual(list(ident.flags), fixture["flags"])
            self.assertEqual(ident.node, fixture["primaryNode"])
            self.assertEqual(ident.role, "client")
            expected_mask = (
                (0x01 if "NODE" in cert_fixture["flags"] else 0)
                | (0x02 if "USER" in cert_fixture["flags"] else 0)
                | (0x04 if "AUTHORITY" in cert_fixture["flags"] else 0)
            )
            self.assertEqual(ident.flags_mask, expected_mask)
        for name in ("fossil01", "relay-a", "relay-b", "relay-c", "relay-d"):
            ident = self.bundle.identity(name)
            self.assertEqual(ident.uid, 0)
            self.assertEqual(ident.groups, 0)
            self.assertEqual(list(ident.flags), ["NODE"])
            self.assertEqual(ident.flags_mask, 0x01)
        relay_serials = [self.bundle.identity(f"relay-{x}").serial for x in "abcd"]
        self.assertEqual(len(set(relay_serials)), 4)
        all_serials = [ident.serial for ident in self.bundle.identities.values()]
        self.assertEqual(len(all_serials), len(set(all_serials)))
        self.assertEqual(len(set(self.bundle.secret_values())), len(self.bundle.identities) + 2)

        with tempfile.TemporaryDirectory(prefix="r9-cert-check-") as temp:
            for ident in self.bundle.identities.values():
                path = Path(temp) / f"{ident.name}.hex"
                path.write_text(ident.cert_hex + "\n", encoding="utf-8")
                proc = subprocess.run(
                    [
                        str(self.domctl),
                        "inspect",
                        f"file={path}",
                        "dom=lab.r9",
                        f"ca_pub={self.bundle.ca_pub_hex}",
                    ],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(proc.returncode, 0, proc.stderr.strip())
                line = proc.stdout.strip()
                fields = dict(re.findall(r"(\w+)=([^\s]+)", line))
                self.assertEqual(int(fields["serial"]), ident.serial)
                self.assertEqual(int(fields["uid"]), ident.uid)
                self.assertEqual(int(fields["groups"], 16), ident.groups)
                self.assertEqual(int(fields["flags"], 16), ident.flags_mask)
                self.assertEqual(fields["node"], ident.node_id_hex)
                self.assertEqual(fields["x25519"], ident.static_pub_hex)

    def test_feeds_match_contract_and_do_not_share_private_keys(self):
        b = self.bundle
        psk = b.psk_hex
        fossil = b.identity("fossil01")
        relay_a = b.identity("relay-a")

        def assert_ca(line: str):
            self.assertEqual(line, b.ca_line)
            self.assertEqual(_tokens(line).get("proto"), "mesh_ca")

        def mesh_id(line: str, ident: api.Identity, role: str):
            attrs = _tokens(line)
            priv = attrs.get("!priv")
            self.assertIsNotNone(priv)
            self.assertEqual(attrs.get("proto"), "mesh_id")
            self.assertEqual(attrs.get("dom"), "lab.r9")
            self.assertEqual(attrs.get("role"), role)
            self.assertEqual(attrs.get("cert"), ident.cert_hex)
            self.assertEqual(priv, ident.seed_hex)

        def domain_psk(line: str):
            attrs = _tokens(line)
            self.assertEqual(attrs.get("proto"), "mesh_peer")
            self.assertEqual(attrs.get("dom"), "lab.r9")
            self.assertNotIn("node", attrs)
            self.assertEqual(attrs.get("!psk"), psk)

        def peer_for_fossil(line: str, persona_seed: str):
            attrs = _tokens(line)
            self.assertEqual(attrs.get("proto"), "mesh_peer")
            self.assertEqual(attrs.get("dom"), "lab.r9")
            self.assertEqual(attrs.get("node"), fossil.node_id_hex)
            self.assertEqual(attrs.get("rs"), fossil.static_pub_hex)
            self.assertEqual(attrs.get("sign"), fossil.sign_pub_hex)
            self.assertEqual(attrs.get("cert"), fossil.cert_hex)
            self.assertEqual(attrs.get("!psk"), psk)
            self.assertNotIn(persona_seed, line)

        fossil_lines = b.feed_lines("fossil01")
        self.assertEqual(len(fossil_lines), 3)
        assert_ca(fossil_lines[0])
        domain_psk(fossil_lines[1])
        mesh_id(fossil_lines[2], fossil, "server")

        for persona in api.PERSONA_NAMES:
            lines = b.feed_lines(persona)
            self.assertEqual(len(lines), 4)
            assert_ca(lines[0])
            domain_psk(lines[1])
            peer_for_fossil(lines[2], b.identity(persona).seed_hex)
            mesh_id(lines[3], b.identity(persona), "client")
            self.assertNotIn(fossil.seed_hex, "\n".join(lines))
        persona_seeds = [b.identity(p).seed_hex for p in api.PERSONA_NAMES]
        self.assertEqual(len(persona_seeds), len(set(persona_seeds)))
        self.assertNotIn(fossil.seed_hex, persona_seeds)
        self.assertNotIn(relay_a.seed_hex, persona_seeds)

        relay_a_lines = b.feed_lines("relay-a")
        self.assertEqual(len(relay_a_lines), 3)
        assert_ca(relay_a_lines[0])
        domain_psk(relay_a_lines[1])
        mesh_id(relay_a_lines[2], relay_a, "server")
        self.assertEqual(_tokens(relay_a_lines[2]).get("role"), "server")

        for relay in ("relay-b", "relay-c", "relay-d"):
            lines = b.feed_lines(relay)
            self.assertEqual(len(lines), 3)
            assert_ca(lines[0])
            attrs = _tokens(lines[1])
            self.assertEqual(attrs.get("proto"), "mesh_peer")
            self.assertEqual(attrs.get("node"), relay_a.node_id_hex)
            self.assertEqual(attrs.get("rs"), relay_a.static_pub_hex)
            self.assertEqual(attrs.get("sign"), relay_a.sign_pub_hex)
            self.assertEqual(attrs.get("cert"), relay_a.cert_hex)
            self.assertEqual(attrs.get("!psk"), psk)
            self.assertNotIn(relay_a.seed_hex, lines[1])
            mesh_id(lines[2], b.identity(relay), "client")
            self.assertNotIn(relay_a.seed_hex, lines[2])

        # The relay A beacon serial is its issued certificate serial.
        self.assertEqual(b.identity("relay-a").serial, 111)
        self.assertEqual(b.identity_for_node("relay-flood", "cpu01").name, "relay-a")
        self.assertEqual(b.identity_for_node("pair-share", "cpu01").name, "larry")

    def test_fresh_per_run_material_and_redaction(self):
        second = api.generate_bundle(domctl=self.domctl)
        self.assertNotEqual(self.bundle.ca_pub_hex, second.ca_pub_hex)
        self.assertNotEqual(self.bundle.psk_hex, second.psk_hex)
        self.assertNotEqual(self.bundle.ca_seed_hex, second.ca_seed_hex)
        for name in self.bundle.identities:
            self.assertNotEqual(self.bundle.identity(name).seed_hex, second.identity(name).seed_hex)
            self.assertNotEqual(self.bundle.identity(name).cert_hex, second.identity(name).cert_hex)

        secrets = self.bundle.secret_values()
        summary = json.dumps(self.bundle.public_summary())
        for secret in secrets:
            self.assertNotIn(secret, summary)
        for name in self.bundle.feeds:
            for line in self.bundle.redacted_feed(name):
                self.assertNotIn("!priv=", line)
                self.assertNotIn("!psk=", line)
                self.assertNotIn("!sign=", line)
                for secret in secrets:
                    self.assertNotIn(secret, line)
        self.assertNotIn("!priv=", repr(self.bundle))
        self.assertNotIn(self.bundle.psk_hex, repr(self.bundle))
        self.assertNotIn(self.bundle.identity("larry").seed_hex, repr(self.bundle.identity("larry")))

        proc = subprocess.run(
            [sys.executable, str(CRED_DIR / "generate.py"), "--domctl", str(self.domctl)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr.strip())
        cli_summary = json.loads(proc.stdout)
        self.assertEqual(cli_summary["schemaVersion"], api.SCHEMA_VERSION)
        for secret in secrets:
            self.assertNotIn(secret, proc.stdout)
        with tempfile.TemporaryDirectory(prefix="r9-priv-") as temp:
            target = Path(temp) / "private"
            bundle = api.CredentialBundle(
                domain=self.bundle.domain,
                kid=self.bundle.kid,
                epoch=self.bundle.epoch,
                ca_line=self.bundle.ca_line,
                ca_pub_hex=self.bundle.ca_pub_hex,
                ca_seed_hex=self.bundle.ca_seed_hex,
                psk_hex=self.bundle.psk_hex,
                revoked_crl=self.bundle.revoked_crl,
                identities=self.bundle.identities,
                feeds=self.bundle.feeds,
            )
            bundle.write_private_bundle(target)
            self.assertEqual(stat.S_IMODE(target.stat().st_mode), 0o700)
            self.assertEqual(stat.S_IMODE((target / "larry.feed").stat().st_mode), 0o600)
            self.assertEqual(stat.S_IMODE((target / "dom.psk").stat().st_mode), 0o600)
            self.assertTrue((target / "summary.json").is_file())
        # Refuse evidence destinations for private output.
        proc_refuse = subprocess.run(
            [
                sys.executable,
                str(CRED_DIR / "generate.py"),
                "--domctl",
                str(self.domctl),
                "--private-out",
                "target/minimega/private-should-not-exist",
            ],
            cwd=str(REPO_ROOT),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc_refuse.returncode, 2)
        self.assertFalse((REPO_ROOT / "target/minimega/private-should-not-exist").exists())

    def test_native_cc_provision_stages_feed_and_cleans_up(self):
        feed = self.bundle.feed_text("larry")
        cc = FakeCcClient(FakeResult(0, "provision-keys: ok lines=4\n"))
        result = api.provision_keys(cc, "cpu01", feed)
        self.assertEqual(result.exit_code, 0)
        self.assertEqual(result.key_count, 4)
        self.assertEqual(len(cc.staged), 2)
        self.assertEqual(cc.staged[0][1], "credentials/provision-keys.rc")
        self.assertEqual(cc.staged[0][3], 0o755)
        self.assertEqual(cc.staged[1][1], "credentials/cpu01/feed")
        self.assertEqual(cc.staged[1][2], feed)
        self.assertEqual(cc.staged[1][3], 0o600)
        node, argv, _ = cc.execs[0]
        self.assertEqual(node, "cpu01")
        self.assertEqual(
            argv,
            [
                "/bin/rc",
                "/tmp/miniccc/files/credentials/provision-keys.rc",
                "/tmp/miniccc/files/credentials/cpu01/feed",
                "4",
            ],
        )
        self.assertTrue(any("credentials/cpu01" in script for script, _, _ in cc.venue.calls))
        self.assertTrue(any(secret in feed for secret in self.bundle.secret_values()))

        failed = FakeCcClient(FakeResult(1, "provision-keys: failed\n"))
        with self.assertRaises(api.CredentialError) as ctx:
            api.provision_keys(failed, "cpu01", feed)
        self.assertEqual(ctx.exception.code, "provision-failed")

        bound = FakeBoundCc(FakeResult(0, "provision-keys: ok lines=4\n"))
        bound_result = api.provision_keys(bound, "cpu01", feed)
        self.assertEqual(bound_result.exit_code, 0)
        self.assertEqual(bound.staged[0][0], "credentials/provision-keys.rc")
        self.assertEqual(bound.staged[1][0], "credentials/cpu01/feed")
        self.assertIn("/tmp/miniccc/files/credentials/provision-keys.rc", bound.execs[0][0])
        self.assertIn(" 4", bound.execs[0][0])

        with self.assertRaises(api.CredentialError):
            api.provision_keys(cc, "cpu01", ["not a key line"])

    def test_boot_profiles_and_guest_script_parse(self):
        pair = api.expected_boot_profile("fossil01", "pair-share")
        self.assertEqual(pair["nics"], 2)
        self.assertEqual(pair["mesh_id_role"], "server")
        self.assertEqual(pair["peer_mode"], "domain-psk")
        self.assertEqual(pair["address_specs"], ["ether1=10.120.0.10"])

        pair_cpu02 = api.expected_boot_profile("cpu02", "perm.pair-share")
        self.assertEqual(pair_cpu02["nics"], 1)
        self.assertEqual(pair_cpu02["peer_mode"], "fossil-peer")
        self.assertEqual(pair_cpu02["peer_count"], 2)
        self.assertEqual(
            pair_cpu02["address_specs"],
            ["ether0=10.121.0.2", "ether0=10.120.0.12"],
        )

        relay_cpu02 = api.expected_boot_profile("cpu02", "relay-flood")
        self.assertEqual(relay_cpu02["nics"], 2)
        self.assertEqual(relay_cpu02["mesh_id_role"], "client")
        self.assertEqual(relay_cpu02["peer_mode"], "relay-a-peer")
        self.assertEqual(
            relay_cpu02["address_specs"],
            ["ether0=10.121.0.2", "ether0=10.120.0.12", "ether1=10.122.0.2"],
        )
        relay_a = api.expected_boot_profile("cpu01", "disc.relay-flood")
        self.assertEqual(relay_a["mesh_id_role"], "server")
        self.assertEqual(relay_a["peer_mode"], "domain-psk")
        self.assertEqual(relay_a["address_specs"], ["ether0=10.121.0.1", "ether0=10.120.0.11"])

        stdout = "\n".join(
            [
                "BOOTCHECK1 PASS sysname fossil01",
                "BOOTCHECK1 PASS device /net/ipifc",
                "BOOTCHECK1 PASS mesh-id attrs dom=lab.r9:role=server:cert=present:priv=masked",
                "BOOTCHECK1 SUMMARY PASS node=fossil01:profile=pair-share",
            ]
        ) + "\n"
        cc = FakeCcClient(FakeResult(0, stdout))
        result = api.run_boot_acceptance(cc, "fossil01", "pair-share")
        self.assertTrue(result.passed)
        self.assertEqual(result.summary, "PASS node=fossil01:profile=pair-share")
        self.assertEqual([c.name for c in result.checks], ["sysname", "device", "mesh-id"])
        self.assertEqual(cc.staged[0][1], "credentials/accept-boot.rc")
        _, argv, _ = cc.execs[0]
        self.assertEqual(argv[2], "fossil01")
        self.assertEqual(argv[3], "pair-share")
        self.assertEqual(argv[4], "2")
        self.assertEqual(argv[5], "server")
        self.assertEqual(argv[6], "domain-psk")
        self.assertEqual(argv[7], "1")
        self.assertEqual(argv[8:], ["ether1=10.120.0.10"])

        leak_stdout = stdout.replace(
            "role=server", "role=server secret=" + self.bundle.psk_hex
        )
        leak_cc = FakeCcClient(FakeResult(0, leak_stdout))
        leak_result = api.run_boot_acceptance(
            leak_cc,
            "fossil01",
            "pair-share",
            forbidden_values=[self.bundle.psk_hex],
        )
        self.assertFalse(leak_result.passed)
        self.assertEqual(leak_result.summary, "FAIL node=fossil01:secret-detected-redacted")
        self.assertNotIn(self.bundle.psk_hex, leak_result.summary)
        self.assertTrue(any(c.name == "secret" for c in leak_result.checks))

    def test_guest_scripts_cover_boot_and_provisioning_contracts(self):
        provision = (CRED_DIR / "guest/provision-keys.rc").read_text(encoding="utf-8")
        for needle in [
            "/mnt/factotum/ctl",
            "rm -f $feed",
            "!priv=",
            "!psk=",
            "!sign=",
            "provision-keys: ok lines=",
        ]:
            self.assertIn(needle, provision)
        accept = (CRED_DIR / "guest/accept-boot.rc").read_text(encoding="utf-8")
        for needle in [
            "/dev/sysname",
            "/net/ipifc",
            "/net/ipifc/clone",
            "/net/ipselftab",
            "/net/udp/clone",
            "/net/ether1",
            "proto=mesh_id",
            "proto=mesh_peer",
            "!priv=",
            "!psk=",
            "relay-a-peer",
            "relay-listeners-egress",
            "device ",
            "BOOTCHECK1 SUMMARY",
        ]:
            self.assertIn(needle, accept)


if __name__ == "__main__":
    unittest.main()
