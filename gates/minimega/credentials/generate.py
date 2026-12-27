#!/usr/bin/env python3
"""Generate fresh per-run minimega mesh credentials and print redacted JSON.

Private feeds are emitted only when --private-out names a directory outside
target/minimega evidence. The stdout summary never contains private keys or
the domain PSK.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

_HERE = Path(__file__).resolve()
if str(_HERE.parent) not in sys.path:
    sys.path.insert(0, str(_HERE.parent))

from api import CredentialError, generate_bundle  # noqa: E402


def _refuse_evidence_path(raw: str) -> Path:
    path = Path(raw)
    resolved = path.resolve()
    cwd = Path.cwd().resolve()
    try:
        rel = resolved.relative_to(cwd)
    except ValueError:
        rel = None
    if rel is not None and rel.parts[:2] == ("target", "minimega"):
        raise CredentialError("private-out-in-evidence", raw)
    if "evidence" in [part.lower() for part in resolved.parts]:
        raise CredentialError("private-out-in-evidence", raw)
    return path


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--domctl", default=None, help="host domctl binary (default: R9_DOMCTL, repo target, PATH)")
    parser.add_argument("--private-out", default=None, help="optional private directory for feeds/CA/PSK (chmod 0700)")
    parser.add_argument("--allow-build-domctl", action="store_true", help="build host domctl with cargo if missing")
    parser.add_argument("--domain", default="lab.r9")
    args = parser.parse_args(argv)
    try:
        bundle = generate_bundle(
            domctl=args.domctl,
            allow_build_domctl=args.allow_build_domctl,
            domain=args.domain,
        )
        if args.private_out:
            target = _refuse_evidence_path(args.private_out)
            bundle.write_private_bundle(target)
        print(json.dumps(bundle.public_summary(), indent=2, sort_keys=True))
    except CredentialError as exc:
        print(f"generate: {exc}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
