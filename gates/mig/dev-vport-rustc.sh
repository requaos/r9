#!/usr/bin/env bash
# gates/mig/dev-vport-rustc.sh — add the `#P/cc` device cfg to the
# landed `virtshell` profile without editing `aarch64/lib/`.
#
# Cargo calls a RUSTC_WRAPPER as `<wrapper> <rustc> <rustc args...>`.
set -euo pipefail
rustc="$1"
shift
exec "$rustc" --cfg dev_vport "$@"
