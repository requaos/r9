#!/usr/bin/env bash
# gates/cc/cc-smoke-a64.sh — the aarch64 leg of the Phase M.1 #P/cc gate.
# (`cc-smoke.sh` documents the assertions; this wrapper pins the arch.)
set -euo pipefail
R9_ARCHS="${R9_ARCHS:-aarch64}"
export R9_ARCHS
exec "$(dirname "$0")/cc-smoke.sh" "$@"
