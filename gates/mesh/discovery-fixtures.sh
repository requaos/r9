#!/usr/bin/env bash
# Generate canonical full-width discovery gate fixtures (authority pin, PSK,
# canonical R9CRL\0\0\0 lists, leaf credentials, descriptors and golden
# MeshBeacon frames) with the host fixture provisioner.
#
# usage: gates/mesh/discovery-fixtures.sh <r9-root> <out-dir> [domain] [gids]
set -euo pipefail
R9_ROOT="${1:-${R9_ROOT:-$PWD}}"
OUT="${2:?usage: discovery-fixtures.sh <r9-root> <out-dir> [domain] [gids]}"
DOMAIN="${3:-mesh}"
GIDS="${4:-4}"
exec cargo run --quiet \
    --manifest-path "$R9_ROOT/sys/src/libstd_r9/examples/migctl/Cargo.toml" \
    --example mesh_fixture -- init "$OUT" "$DOMAIN" "$GIDS"
