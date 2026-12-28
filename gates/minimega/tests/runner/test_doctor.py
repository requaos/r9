#!/usr/bin/env python3
"""Offline host tests for mm-doctor required/optional capability and named failure behavior."""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

TEST_DIR = Path(__file__).resolve().parent
REPO_ROOT = TEST_DIR.parents[3]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))
if str(TEST_DIR) not in sys.path:
    sys.path.insert(0, str(TEST_DIR))

from gates.minimega.runner import doctor  # noqa: E402
from gates.minimega.runner.venue import MINIMEGA_COMMIT, VenueError  # noqa: E402
from _support import FakeDoctorVenue, make_fake_image_repo  # noqa: E402


class DoctorTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="r9-mm-doctor-test-")
        self.base = Path(self.tmp.name)
        self.repo_aarch64 = make_fake_image_repo(self.base, "aarch64")
        self.repo_x86_64 = make_fake_image_repo(self.base, "x86_64")

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def run_with(self, venue, *, arch="aarch64", repo=None, required=None, entries=None, error=None):
        def fake_resolve(resolved_arch, config=None):
            if error is not None:
                raise error
            venue.native_arch = resolved_arch
            return venue

        with mock.patch.object(doctor, "resolve_venue", side_effect=fake_resolve):
            return doctor.run_doctor(
                arch,
                entries=entries,
                required=required,
                repo=repo or (self.repo_aarch64 if arch == "aarch64" else self.repo_x86_64),
            )

    def _baseline_venue(self, arch="aarch64", **kwargs):
        return FakeDoctorVenue(arch, root=self.base, **kwargs)

    def test_baseline_passes_with_optional_capabilities_missing(self) -> None:
        for arch in ("aarch64", "x86_64"):
            with self.subTest(arch=arch):
                venue = self._baseline_venue(arch)
                result = self.run_with(venue, arch=arch)
                self.assertEqual(result["status"], "pass", result)
                self.assertEqual(result["missing"], [])
                self.assertEqual(result["exitCode"], 0)
                self.assertEqual(result["requiredCapabilities"], ["native-minimega", "native-cc", "kvm"])
                optional = [
                    check
                    for check in result["checks"]
                    if check["capability"] not in ("native-minimega", "native-cc", "kvm")
                ]
                self.assertTrue(optional)
                self.assertTrue(all(check["required"] is False for check in optional), optional)
                self.assertTrue(all(check["status"] in ("pass", "missing") for check in result["checks"]))
                self.assertNotIn("skip", {check["status"] for check in result["checks"]})
                text = doctor.format_doctor_text(result)
                self.assertIn("status=pass", text)

    def test_missing_venue_and_architecture_named_failures(self) -> None:
        result = self.run_with(
            self._baseline_venue(),
            error=VenueError("venue_missing", "aarch64-native venue not configured"),
        )
        self.assertEqual(result["status"], "blocked")
        self.assertIn("venue_missing:aarch64-native", result["missing"])
        self.assertNotEqual(doctor.doctor_exit_code(result), 0)
        self.assertIn("venue_missing:aarch64-native", doctor.format_doctor_text(result))

        mismatch = self.run_with(
            self._baseline_venue(),
            error=VenueError("capability_missing:native_arch", "requested aarch64, venue is x86_64"),
        )
        self.assertEqual(mismatch["status"], "blocked")
        self.assertIn("capability_missing:native_arch", mismatch["missing"])

    def test_pinned_minimega_mismatch(self) -> None:
        venue = self._baseline_venue(version="minimega 2.9 other commit")
        result = self.run_with(venue)
        self.assertEqual(result["status"], "blocked")
        self.assertEqual(result["missing"], ["capability_missing:pinned-minimega"])
        pinned = [c for c in result["checks"] if c["capability"] == "native-minimega"]
        self.assertEqual(len(pinned), 1)
        self.assertTrue(pinned[0]["required"])
        self.assertEqual(pinned[0]["status"], "missing")
        self.assertEqual(pinned[0]["name"], "capability_missing:pinned-minimega")

    def test_native_cc_profile_missing(self) -> None:
        empty_repo = self.base / "empty-repo"
        empty_repo.mkdir()
        result = self.run_with(self._baseline_venue(), repo=empty_repo)
        self.assertEqual(result["status"], "blocked")
        self.assertEqual(result["missing"], ["capability_missing:native-cc"])

        # Missing vport in an otherwise populated repository also fails native-cc.
        no_vport = self.base / "no-vport-repo"
        nodes = no_vport / "gates/minimega/images/nodes"
        nodes.mkdir(parents=True)
        (nodes / "cpu01.nix").write_text('{ services.ccAgent.enable = "always"; }\n', encoding="utf-8")
        profile = no_vport / "aarch64/lib/config_virtmm.toml"
        profile.parent.mkdir(parents=True)
        profile.write_text('dev = [ "fossil" ]\n', encoding="utf-8")
        result2 = self.run_with(self._baseline_venue(), repo=no_vport)
        self.assertEqual(result2["status"], "blocked")
        self.assertIn("capability_missing:native-cc", result2["missing"])

    def test_kvm_missing(self) -> None:
        result = self.run_with(self._baseline_venue(kvm=False))
        self.assertEqual(result["status"], "blocked")
        self.assertEqual(result["missing"], ["capability_missing:kvm"])

    def test_venus_required_and_optional(self) -> None:
        optional_missing = self.run_with(self._baseline_venue(venus=False))
        self.assertEqual(optional_missing["status"], "pass")
        self.assertEqual(optional_missing["missing"], [])

        required_missing = self.run_with(self._baseline_venue(venus=False), required=["venus"])
        self.assertEqual(required_missing["status"], "blocked")
        self.assertEqual(required_missing["missing"], ["capability_missing:venus"])
        entry_missing = self.run_with(
            self._baseline_venue(venus=False),
            entries=[{"capabilities": ["native-minimega", "native-cc", "kvm", "venus"]}],
        )
        self.assertEqual(entry_missing["status"], "blocked")
        self.assertIn("capability_missing:venus", entry_missing["missing"])

    def test_nested_r9sl_missing_uses_dev_vm_clone_name(self) -> None:
        result = self.run_with(self._baseline_venue(vm_clone=False), required=["nested-r9sl"])
        self.assertEqual(result["status"], "blocked")
        self.assertEqual(result["missing"], ["capability_missing:/dev/vm/clone"])
        checks = [c for c in result["checks"] if c["capability"] == "nested-r9sl"]
        self.assertEqual(len(checks), 1)
        self.assertEqual(checks[0]["name"], "capability_missing:/dev/vm/clone")
        self.assertTrue(checks[0]["required"])

        present = self.run_with(self._baseline_venue(vm_clone=True), required=["nested-r9sl"])
        self.assertEqual(present["status"], "pass")
        self.assertEqual(present["missing"], [])

    def test_packet_capture_required(self) -> None:
        optional = self.run_with(self._baseline_venue(capture_ok=False))
        self.assertEqual(optional["status"], "pass")
        required = self.run_with(self._baseline_venue(capture_ok=False), required=["packet-capture"])
        self.assertEqual(required["status"], "blocked")
        self.assertEqual(required["missing"], ["capability_missing:packet-capture"])

    def test_fleet_venue_and_inference_venue_required(self) -> None:
        small = self._baseline_venue(cpus=4, mem_gib=8.0)
        baseline = self.run_with(small)
        self.assertEqual(baseline["status"], "pass")
        self.assertEqual(baseline["missing"], [])

        fleet = self.run_with(self._baseline_venue(cpus=4, mem_gib=8.0), required=["fleet-venue"])
        self.assertEqual(fleet["status"], "blocked")
        self.assertEqual(fleet["missing"], ["capability_missing:fleet-venue"])

        inference = self.run_with(self._baseline_venue(cpus=4, mem_gib=8.0), required=["inference-venue"])
        self.assertEqual(inference["status"], "blocked")
        self.assertEqual(inference["missing"], ["capability_missing:inference-venue"])

    def test_display_input_required(self) -> None:
        result = self.run_with(self._baseline_venue(display=False), required=["display-input"])
        self.assertEqual(result["status"], "blocked")
        self.assertEqual(result["missing"], ["capability_missing:display-input"])

    def test_required_capability_present_passes_and_unprobed_is_named(self) -> None:
        venue = self._baseline_venue(
            venus=True,
            vm_clone=True,
            display=True,
            network_fault=True,
            capture_ok=True,
            cpus=32,
            mem_gib=32.0,
        )
        all_optional = [
            "venus",
            "gpu-venue",
            "nested-r9sl",
            "packet-capture",
            "display-input",
            "network-fault",
            "fleet-venue",
            "inference-venue",
        ]
        result = self.run_with(venue, required=all_optional)
        self.assertEqual(result["status"], "pass", result)
        self.assertEqual(result["missing"], [])
        self.assertEqual(result["exitCode"], 0)
        for cap in all_optional:
            self.assertTrue(
                any(c["capability"] == cap and c["status"] == "pass" and c["required"] for c in result["checks"]),
                cap,
            )

        unprobed = self.run_with(self._baseline_venue(), required=["unobtainium"])
        self.assertEqual(unprobed["status"], "blocked")
        self.assertIn("capability_missing:unobtainium", unprobed["missing"])
        synthetic = [c for c in unprobed["checks"] if c["capability"] == "unobtainium"]
        self.assertEqual(len(synthetic), 1)
        self.assertTrue(synthetic[0]["required"])
        self.assertEqual(synthetic[0]["status"], "missing")
        self.assertEqual(synthetic[0]["name"], "capability_missing:unobtainium")

    def test_never_reports_skip_status(self) -> None:
        result = self.run_with(self._baseline_venue(venus=False, vm_clone=False), required=["venus"])
        self.assertEqual(result["status"], "blocked")
        for check in result["checks"]:
            self.assertIn(check["status"], ("pass", "missing"))
            self.assertIsInstance(check["required"], bool)
        self.assertIn(result["status"], ("pass", "blocked"))

    def test_unsupported_arch_fails_closed(self) -> None:
        with self.assertRaises(doctor.SelectionError):
            doctor.run_doctor("riscv64", repo=self.repo_aarch64)


def _iter_tests(suite):
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            yield from _iter_tests(item)
        else:
            yield item


def main() -> int:
    loader = unittest.TestLoader()
    suite = loader.loadTestsFromModule(sys.modules[__name__])
    failed = 0
    count = 0
    for test in _iter_tests(suite):
        count += 1
        result = unittest.TestResult()
        test.run(result)
        name = test.id().split("DoctorTests.", 1)[-1]
        if result.wasSuccessful():
            print(f"PASS: doctor/{name}")
        else:
            failed += 1
            print(f"FAIL: doctor/{name}")
            for _, trace in result.failures + result.errors:
                print(trace)
    if failed:
        print(f"FAIL: {failed} doctor test(s) failed")
        return 1
    print(f"PASS: doctor tests ({count} tests)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
