#!/usr/bin/env python3
"""Reject retired mesh/RBAC identifiers and planning shorthand in canonical docs.

The checker is intentionally narrow: it matches explicit retired wire/API names and
high-confidence planning labels, while allowing legitimate references such as
Plan 9, Noise_IKpsk2, algorithm phases, Mermaid stateDiagram-v2 and Argon2 V0x13.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs"
CANONICAL_DIRS = {
    "architecture", "configuration", "development", "desktop", "experiments",
    "history", "mesh", "protocols", "reference", "storage", "userland",
}
GENERATED_PAGES = {DOCS / "r9-nix-options-reference.md"}
EXTRA_FILES = [DOCS / "README.md", ROOT / "HowItWorks.md", ROOT / "ds" / "IDSET64.md"]

# Explicit retired identifiers. Do not add broad patterns such as v1/v2 here.
RETIRED_IDENTIFIERS = [
    "MeshBeaconV1", "MeshBeaconV2", "DiscoveryBeaconV2",
    "R9MSH1", "R9MSH2", "R9CRED02", "R9CRL002", "R9IDSET1", "R9GRANT2",
    "R9LOGIN3", "R9ENROL2", "R9QR1", "R9QR2", "R9POP002", "R9POP01",
    "R9RBAC01", "R9RBAC02", "R9QE0001", "R9GROUP1", "R9EB1", "R9PP",
    "MeshCert", "SignedCrlHeader", "RoaringCrl", "CapGrant",
    "r9mesh1", "r9mesh2", "r9mesh3", "r9enrol2",
    "r9enroll://v1/", "r9enroll://v2/",
    "profile-v2", "serve-v2", "session-v2", "mount-v2", "export-v2",
    "invite-v2", "issue-v2", "stage-v2", "start2", "noise_ik/v2",
    "noise_ik_v2", "enrollment_v2", "decode_and_verify_v2", "DecodedPolicyV2",
    "encode_signed_policy_v2", "allowed_groups64_ceiling",
    "allowedGroups64Ceiling", "LegacyGroups64", "mesh_id_v2", "vaultVersion",
    "noiseIkV2", "offlineV2", "allowV3Principal",
]

RETIRED_PATTERNS = [
    ("retired R9VAULT without NUL", re.compile(r"R9VAULT(?!\\0)")),
    ("retired R9CR identifier", re.compile(r"\bR9CR\b")),
    ("retired MeshBeaconV1 name", re.compile(r"\bMeshBeaconV1\b")),
]

PLANNING_PATTERNS = [
    ("planning phase label", re.compile(r"\bPhase\s+[0-9]+\b")),
    ("planning track label", re.compile(r"\bTrack\s+[A-Z0-9]+\b")),
    ("planning plan label", re.compile(r"\bPlan\s+[0-9]+-[0-9]+\b")),
    ("planning requirement label", re.compile(r"\b(?:IS|WC)-[0-9]+\b")),
    ("planning milestone label", re.compile(r"\bGPUI\.[0-9]+\b")),
    ("planning owner label", re.compile(r"\bOwner Stop\b")),
    ("planning decision label", re.compile(r"\bD-29\b")),
    ("planning meshviz label", re.compile(r"\bA2-MESHVIZ\b")),
]

PLANNING_LINK_LABEL = re.compile(
    r"\[(Phase|Track|Plan|M[0-9]|P[0-9]|G[0-9]+|IS-|WC-|[0-9]{2}-)[^\]]*\]\("
)

# Lines that legitimately contain tokens resembling the restricted forms.
ALLOWED_LINE_CONTEXTS = [
    re.compile(r"\bPlan\s*9\b"),
    re.compile(r"Noise_IKpsk2|\bpsk2\b"),
    re.compile(r"stateDiagram-v2"),
    re.compile(r"V0x13"),
    re.compile(r"^\s*(?:%%|click\s|\[[^\]]+\]:)"),
]

ALLOW_MARKER = re.compile(r"<!--\s*terminology-allow(?::|\s)[^>]*-->")


def canonical_files() -> list[Path]:
    files = {path for path in EXTRA_FILES if path.exists()}
    for name in CANONICAL_DIRS:
        directory = DOCS / name
        if directory.exists():
            files.update(directory.rglob("*.md"))
    return sorted(path for path in files if path not in GENERATED_PAGES)


def line_allowed(line: str) -> bool:
    if ALLOW_MARKER.search(line):
        return True
    return any(pattern.search(line) for pattern in ALLOWED_LINE_CONTEXTS)


def check_text(path: str, text: str) -> list[tuple[int, str]]:
    findings: list[tuple[int, str]] = []
    for number, line in enumerate(text.splitlines(), 1):
        if line_allowed(line):
            continue
        for token in RETIRED_IDENTIFIERS:
            if token in line:
                findings.append((number, f"retired identifier {token!r}"))
        for label, pattern in RETIRED_PATTERNS:
            if pattern.search(line):
                findings.append((number, label))
        for label, pattern in PLANNING_PATTERNS:
            if pattern.search(line):
                findings.append((number, label))
        if PLANNING_LINK_LABEL.search(line):
            findings.append((number, "planning shorthand in link label"))
    return findings


def scan(paths: list[Path], root: Path = ROOT) -> list[str]:
    errors: list[str] = []
    for path in paths:
        if not path.exists() or path in GENERATED_PAGES:
            continue
        text = path.read_text(encoding="utf-8")
        try:
            shown = str(path.relative_to(root))
        except ValueError:
            shown = str(path)
        for number, message in check_text(shown, text):
            errors.append(f"{shown}:{number}: {message}")
    return errors


def self_test() -> None:
    clean = [
        "Plan 9 and Noise_IKpsk2 are unrelated names.",
        "Mermaid stateDiagram-v2 and Argon2 V0x13 are algorithm names.",
        "<!-- terminology-allow: historical quotation --> R9QR1",
    ]
    for line in clean:
        assert not check_text("sample.md", line), line
    dirty = {
        "MeshBeaconV1 is retired": "MeshBeaconV1",
        "R9RBAC02 is retired": "R9RBAC02",
        "r9enroll://v1/ links are retired": "r9enroll://v1/",
        "Phase 12 completed this": "phase label",
        "[Plan 04-01](x.md)": "link label",
        "profile-v2 is retired": "profile-v2",
    }
    for line, expected in dirty.items():
        findings = check_text("sample.md", line)
        assert findings, line
        assert any(expected in message for _, message in findings), (line, findings)


def main() -> int:
    parser = argparse.ArgumentParser(description="Check canonical docs for retired terminology")
    parser.add_argument("paths", nargs="*", type=Path, help="files to check (default: canonical docs)")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        print("terminology checker self-test: ok")
        return 0
    paths = args.paths or canonical_files()
    errors = scan(paths)
    if errors:
        for error in errors:
            print(error, file=sys.stderr)
        return 1
    print(f"terminology check: {len(paths)} files clean")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
