#!/bin/sh
# Host-side installer checks: fixture contracts, xtask list, installer tests,
# and non-destructive r9-rebuild CLI tests. Does not claim guest/hardware pass.
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$root"

usage() {
    cat <<'EOF'
Usage: gates/installer/host-checks.sh [-h|--help]

Runs deterministic host checks from the repository root:
  gates/installer/validate-fixtures.sh
  cargo check --manifest-path xtask/Cargo.toml
  cargo test -p xtask testuser::tests
  cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml
  cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml --test cli

Environment:
  CARGO=/path/to/cargo   Cargo program to use (default: cargo)
  R9_SKIP_R9_REBUILD=1   Skip the r9-rebuild CLI regression leg

Host-only: composed guest checks and bare-metal acceptance remain pending.
EOF
}

case "${1:-}" in
    "") ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
esac
if [ "$#" -gt 1 ]; then
    usage >&2
    exit 2
fi

CARGO=${CARGO:-cargo}
command -v "$CARGO" >/dev/null 2>&1 || {
    echo "host-checks: cargo not found: $CARGO" >&2
    exit 1
}

# Existing inst CLI tests put a fake r9-rebuild path in temp_dir(); the safe
# 96-byte argv ceiling needs a short temp path on macOS.
case "$(uname -s)" in
    Darwin)
        if [ -d /tmp ] && [ -w /tmp ]; then
            export TMPDIR=/tmp
        fi
        ;;
esac

echo "==> validate installer docs and fixtures"
sh gates/installer/validate-fixtures.sh

echo "==> cargo check xtask"
"$CARGO" check --manifest-path xtask/Cargo.toml

echo "==> xtask testuser unit tests"
"$CARGO" test -p xtask testuser::tests

echo "==> inst host tests"
"$CARGO" test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml

if [ "${R9_SKIP_R9_REBUILD:-0}" != "1" ]; then
    echo "==> r9-rebuild non-destructive CLI tests"
    "$CARGO" test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml --test cli
fi

echo "host-checks: PASS (host-only; composed guest and bare-metal acceptance remain pending)"
