#!/usr/bin/env bash
set -euo pipefail
cargo build --locked --manifest-path tools/r9term/Cargo.toml -p r9term-desktop --example is4-peer
export R9_IS4_PEER="${CARGO_TARGET_DIR:-$PWD/tools/r9term/target}/debug/examples/is4-peer"
cargo test --locked --manifest-path sys/src/libstd_r9/examples/cpusrv/Cargo.toml --lib \
    desktop_and_android_profiles_close_on_witnessed_revocation -- --ignored --nocapture
