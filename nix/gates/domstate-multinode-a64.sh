#!/usr/bin/env bash
# Plan 06-24 integrated multi-node gate entrypoint (aarch64).
set -euo pipefail
ROOT="${R9_ROOT:-$(git rev-parse --show-toplevel 2>/dev/null || true)}"
if [ -z "$ROOT" ]; then
    ROOT=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
fi
exec python3 "$ROOT/gates/mesh/domstate-multinode.py" --arch aarch64 --live
