# Tests for nix/gates/x64-venue-sig.py: python3 -I nix/gates/tests/test_x64_venue_sig.py
import importlib.util
import json
import os
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
FIX = os.path.join(HERE, "x64-venue")
SIG_PATH = os.path.join(os.path.dirname(HERE), "x64-venue-sig.py")
BASELINE = os.path.join(os.path.dirname(HERE), "x64-venue-baseline.json")

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("x64_venue_sig", SIG_PATH)
sig = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sig)

PASS_LINES = {
    "smoke-smp1": "smoke-r9-x64: ALL STAGES PASS — chain leg: ... zero FAIL, zero panic",
    "net-smoke": "smoke-r9-net-x64: ALL STAGES PASS — chain boot, ...",
    "auth": "smoke-r9-auth-x64: ALL STAGES PASS — chain boot, ... zero AUTH-FAIL, the capture redacted",
    "tier1": "tier1-r9-x64: ALL STAGES PASS — boot, the tier sweep ...",
}
PREFIX = {"smoke-smp1": "smoke-r9-x64", "net-smoke": "smoke-r9-net-x64", "auth": "smoke-r9-auth-x64", "tier1": "tier1-r9-x64"}


def pass_log(gate):
    p = PREFIX[gate]
    return [
        f"{p}: stage ok — boot",
        f"{p}: cpu post-pass ok — zero cpurc: FAIL in the capture",
        f"{p}: post-pass ok — zero desktop font-line markers (DESK-02: the desktop is provably absent from boot)",
        PASS_LINES[gate],
    ]


class Signatures(unittest.TestCase):
    def fixture(self, name, gate=None):
        return sig.sig_file(os.path.join(FIX, name), gate)

    def test_rosetta_smoke_wedge(self):
        s = self.fixture("rosetta-base-smoke-smp1.log")
        self.assertEqual(s["gate"], "smoke-smp1")
        self.assertEqual((s["kind"], s["stage"]), ("timeout", "cpu-keyfs-ok"))
        self.assertEqual(s["last_ok"], "cpu-ether-ok")
        self.assertEqual(s["wedged"], ["hmntgen"])

    def test_rosetta_net_dhcp(self):
        s = self.fixture("rosetta-base-net-smoke.log")
        self.assertEqual((s["kind"], s["stage"]), ("explicit-fail", "ipconfig"))
        self.assertEqual(s["markers"], ["netip:ipconfig"])
        self.assertIn("dhcp-recv-timeout", s["causes"])
        self.assertEqual(s["last_ok"], "unbind-eth-prompt")

    def test_rosetta_auth_keysread(self):
        s = self.fixture("rosetta-base-auth.log")
        self.assertEqual((s["kind"], s["stage"]), ("timeout", "keysread"))
        self.assertEqual(s["wedged"], ["hmntgen"])

    def test_rosetta_tier1(self):
        s = self.fixture("rosetta-base-tier1.log")
        self.assertEqual(s["kind"], "post-pass")
        self.assertEqual(s["missing_t1_ok"], ["nm"])
        self.assertEqual(s["markers"], ["t1:fpprobe", "t1:nm"])
        self.assertIn("fpprobe-bad", s["causes"])

    def test_pre_1c0334ce_stash_overflow(self):
        s = self.fixture("rosetta-c94cdd47-smoke-smp1.log")
        self.assertEqual((s["kind"], s["stage"]), ("timeout", "cpu-bootconf"))
        self.assertIn("stash-overflow", s["causes"])

    def test_baseline_matches_fixtures(self):
        with open(BASELINE) as f:
            base = json.load(f)
        entry = next(e for e in base["baselines"] if e["label"] == "9fe5bde4+1c0334ce")
        for gate in sig.GATES:
            s = self.fixture(f"rosetta-base-{gate}.log", gate)
            self.assertEqual(s["key"], entry["gates"][gate]["key"], gate)

    def test_pass_ignores_ok_lines_that_mention_fail(self):
        for gate in sig.GATES:
            s = sig.signature(pass_log(gate), gate)
            self.assertEqual(s["verdict"], "PASS", gate)
            self.assertEqual(s["key"], "PASS")

    def test_midline_stage_marker(self):
        s = sig.signature([
            "ipconfig: bind ether /net/ether0: interface already bound (os error 1)smoke-r9-net-x64: stage ok — dupbind-error",
        ], "net-smoke")
        self.assertEqual(s["last_ok"], "dupbind-error")

    def test_build_failure_and_wrapper_timeout(self):
        s = sig.signature(["error: builder for '/nix/store/x-r9-kernel-x64.drv' failed with exit code 101"], "tier1")
        self.assertEqual(s["kind"], "build")
        s = sig.signature(["tier1-r9-x64: stage ok — boot", "x64-venue-check: wrapper timeout after 7200s"], "tier1")
        self.assertEqual(s["kind"], "wrapper-timeout")

    def test_devmnt_noise_is_not_a_cause(self):
        s = sig.signature(["devmnt: server error: file does not exist", "smoke-r9-auth-x64: TIMEOUT at stage: keysread"], "auth")
        self.assertNotIn("file-does-not-exist", s["causes"])
        s = sig.signature(["auth/keyfs: '/amd64/bin/hkeyfs' file does not exist", "smoke-r9-auth-x64: TIMEOUT at stage: keysread"], "auth")
        self.assertIn("file-does-not-exist", s["causes"])


def F(kind="timeout", stage="x", markers=(), causes=()):
    s = {"gate": "g", "verdict": "FAIL", "kind": kind, "stage": stage, "last_ok": None, "markers": list(markers),
         "missing_t1_ok": [], "causes": list(causes), "wedged": [], "detail": None}
    s["key"] = sig.sig_key(s)
    return s


P = {"gate": "g", "verdict": "PASS", "kind": None, "stage": None, "last_ok": None, "markers": [], "missing_t1_ok": [],
     "causes": [], "wedged": [], "detail": None, "key": "PASS"}


class Classify(unittest.TestCase):
    def c(self, results, base=None, same=True):
        return sig.classify(results, base, same)[0]

    def test_rules(self):
        a, b = F(stage="a"), F(stage="b")
        self.assertEqual(self.c({"kvm": P, "tcg": P}, a), "VENUE (Rosetta/Docker)")
        self.assertEqual(self.c({"kvm": P, "tcg": P}, a, same=False), "PASS (fixed since baseline?)")
        self.assertEqual(self.c({"kvm": P, "tcg": a}), "TCG-ONLY (venue or qemu64 path)")
        self.assertEqual(self.c({"kvm": P, "kvm-qemu64": P, "tcg": a}), "VENUE (TCG)")
        self.assertEqual(self.c({"kvm": P, "kvm-qemu64": a, "tcg": a}), "CODE (qemu64 CPU path)")
        self.assertEqual(self.c({"kvm": a, "tcg": a}), "CODE")
        self.assertEqual(self.c({"kvm": a, "tcg": b}), "CODE (venue-dependent signature)")
        self.assertEqual(self.c({"kvm": a, "tcg": P}), "CODE (KVM-only)")
        self.assertEqual(self.c({"tcg": a}, a), "NOT ROSETTA (TCG or code)")
        self.assertEqual(self.c({"tcg": b}, a), "NOT ROSETTA (TCG or code; signature moved)")
        self.assertEqual(self.c({"kvm": P}, a), "VENUE (Rosetta and/or TCG)")
        self.assertEqual(self.c({"kvm": F(kind="build")}, a), "INCONCLUSIVE")

    def test_expected_shifts(self):
        base = F(stage="ipconfig", markers=["netip:ipconfig"], causes=["dhcp-recv-timeout"])
        hits = sig.expected_shift("net-smoke", {"H13": True}, {}, base, P)
        self.assertEqual([(h["id"], ok) for h, ok in hits], [("H13", True)])
        hits = sig.expected_shift("net-smoke", {"H13": True}, {}, base, base)
        self.assertEqual([(h["id"], ok) for h, ok in hits], [("H13", False)])
        self.assertEqual(sig.expected_shift("net-smoke", {}, {}, base, P), [])
        wedge = F(stage="cpu-keyfs-ok", causes=["wedge"])
        keyfs = F(kind="explicit-fail", stage="keyfs", markers=["cpurc:KEYFS"], causes=["unknown-tool"])
        hits = sig.expected_shift("smoke-smp1", {"H12": True}, {}, wedge, keyfs)
        self.assertEqual([(h["id"], ok) for h, ok in hits], [("H12-smoke", True)])
        hits = sig.expected_shift("smoke-smp1", {"H12": True}, {}, wedge, F(stage="cpu-keyfs-ok"))
        self.assertEqual([(h["id"], ok) for h, ok in hits], [("H12-smoke", False)])
        fdne = F(kind="explicit-fail", stage="keysread", causes=["file-does-not-exist"])
        hits = sig.expected_shift("auth", {"H12": True, "H20.4": True}, {}, wedge, fdne)
        self.assertEqual([(h["id"], ok) for h, ok in hits], [("H12-auth", True), ("H20.4-auth", True)])


def put(path, text):
    with open(path, "w") as f:
        f.write(text)


class Report(unittest.TestCase):
    def test_report_end_to_end(self):
        with tempfile.TemporaryDirectory() as d:
            ref = os.path.join(d, "9fe5bde4+1c0334ce")
            for accel in ("kvm", "tcg"):
                os.makedirs(os.path.join(ref, accel))
            put(os.path.join(ref, "meta.json"), json.dumps({"label": "9fe5bde4+1c0334ce", "sha": "x",
                "tree": "e1950e5f89dd1b999be386c7c86b56e7f815324f", "fixes": {}}))
            with open(os.path.join(FIX, "rosetta-base-net-smoke.log")) as f:
                net = f.read()
            for accel in ("kvm", "tcg"):
                put(os.path.join(ref, accel, "net-smoke.log"), net)
                put(os.path.join(ref, accel, "tier1.log"), "\n".join(pass_log("tier1")))
            text, rows = sig.report(d, BASELINE, os.path.join(d, "s.json"))
            by = {r["gate"]: r for r in rows}
            self.assertEqual(by["net-smoke"]["class"], "CODE")
            self.assertTrue(by["net-smoke"]["baseline_same_ref"])
            self.assertIn("same as Rosetta", by["net-smoke"]["vs_baseline"])
            self.assertEqual(by["tier1"]["class"], "VENUE (Rosetta/Docker)")
            self.assertIn("| 9fe5bde4+1c0334ce | net-smoke |", text)


if __name__ == "__main__":
    unittest.main()
