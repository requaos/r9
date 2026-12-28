import importlib.util
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "tools" / "check-docs-terminology.py"
SPEC = importlib.util.spec_from_file_location("check_docs_terminology", SCRIPT)
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class TerminologyCheckerTests(unittest.TestCase):
    def test_clean_algorithm_and_plan9_names(self):
        for line in (
            "Plan 9 remains the naming context.",
            "The Noise pattern is Noise_IKpsk2.",
            "Mermaid stateDiagram-v2 is not a profile version.",
            "Argon2 V0x13 is an algorithm identifier.",
            "<!-- terminology-allow: historical record --> old R9QR1",
        ):
            self.assertEqual(MODULE.check_text("sample.md", line), [])

    def test_retired_identifiers_and_planning_shorthand(self):
        cases = {
            "The old MeshBeaconV1 frame": "MeshBeaconV1",
            "R9RBAC02 was incompatible": "R9RBAC02",
            "Use profile-v2": "profile-v2",
            "See r9enroll://v2/": "r9enroll://v2/",
            "Completed in Phase 12": "phase label",
            "[Plan 04-01](index.md)": "link label",
            "Status: IS-4": "requirement label",
        }
        for line, fragment in cases.items():
            found = MODULE.check_text("sample.md", line)
            self.assertTrue(found, line)
            self.assertTrue(any(fragment in msg for _, msg in found), (line, found))


if __name__ == "__main__":
    unittest.main()
