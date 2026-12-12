#!/bin/sh
# Run the APEX Phase 15 verification suite.  Rust steps need r9's root
# devshell (cargo); the C cross-build needs vendor/apex's devshell.
set -eu

root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$root"

if command -v cargo >/dev/null 2>&1; then
	cargo test --manifest-path tools/gen_syscalls/Cargo.toml
	cargo run --manifest-path tools/gen_syscalls/Cargo.toml -- --check
else
	echo "verify: cargo not on PATH; skipping gen_syscalls tests/check" >&2
fi

if command -v ld.lld >/dev/null 2>&1; then
	make check
else
	echo "verify: ld.lld not on PATH; skipping the C cross-build" >&2
fi
