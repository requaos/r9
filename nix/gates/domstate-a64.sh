#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
echo "domstate-a64: live four-VM gate blocked: daemon transport/provisioning fixture not wired in plan 06-19 host stop" >&2
exit 2
