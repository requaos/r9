#!/usr/bin/env bash
# Named host gate for the mesh telemetry, RBAC, probe, route-scoring, scoped
# inference, packaging, and native-build legs. Every command names its suite;
# empty/missing test targets fail through xtask's own guards or cargo.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-telemetry-host}"
err() { echo "error: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT is not an r9 checkout"
mkdir -p "$R9_GATE_OUT"
cd "$R9_ROOT"

step() {
    echo "== mesh-telemetry-host: $*"
    "$@"
}

step cargo xtask test-9p
step cargo xtask test-user
step cargo test --manifest-path sys/src/libstd_r9/examples/discover/Cargo.toml
step cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml
step cargo test --manifest-path sys/src/libstd_r9/examples/r9-infer/Cargo.toml
step cargo test --manifest-path sys/src/libstd_r9/examples/meshviz/Cargo.toml
step cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
step cargo test --manifest-path tools/nixcfg-parity/Cargo.toml

step cargo xtask std --arch x86-64 --program meshviz
step cargo xtask std --arch aarch64 --program meshviz
step cargo xtask std --arch x86-64 --program discover
step cargo xtask std --arch aarch64 --program discover
step cargo xtask std --arch x86-64 --program r9-infer
step cargo xtask std --arch aarch64 --program r9-infer

echo "mesh-telemetry-host: PASS"
