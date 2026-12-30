#!/usr/bin/env bash
# Package matching protected profiles and witnessed export publications for
# the QEMU mesh drivers. Secrets stay in the caller's private gate directory.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
FIXTURE_MANIFEST="$R9_ROOT/gates/mesh/canonical-export-rexec-fixtures/Cargo.toml"

usage() {
    echo "usage: driver-fixtures.sh key OUT | stage INPUT POLICY|- OUT | successor INPUT POLICY OUT | image BASE_STAGE FIXTURE OUT_PAQ" >&2
    exit 2
}

[ "$#" -ge 1 ] || usage
case "$1" in
    key)
        [ "$#" -eq 2 ] || usage
        CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$R9_ROOT/target/canonical-export-rexec-fixtures}" \
            cargo run --quiet --locked --manifest-path "$FIXTURE_MANIFEST" -- driver-key "$2"
        ;;
    stage)
        [ "$#" -eq 4 ] || usage
        CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$R9_ROOT/target/canonical-export-rexec-fixtures}" \
            cargo run --quiet --locked --manifest-path "$FIXTURE_MANIFEST" -- driver "$2" "$3" "$4"
        ;;
    successor)
        [ "$#" -eq 4 ] || usage
        CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$R9_ROOT/target/canonical-export-rexec-fixtures}" \
            cargo run --quiet --locked --manifest-path "$FIXTURE_MANIFEST" -- successor "$2" "$3" "$4"
        ;;
    image)
        [ "$#" -eq 4 ] || usage
        BASE_STAGE="$2"
        FIXTURE="$3"
        OUT="$4"
        [ -d "$BASE_STAGE" ] || { echo "driver-fixtures: missing $BASE_STAGE" >&2; exit 1; }
        [ -f "$FIXTURE/receipt" ] || { echo "driver-fixtures: incomplete $FIXTURE" >&2; exit 1; }
        WORK=$(mktemp -d "${TMPDIR:-/tmp}/r9-driver-image.XXXXXX")
        trap 'rm -rf "$WORK"' EXIT
        cp -R "$BASE_STAGE" "$WORK/stage"
        chmod -R u+w "$WORK/stage"
        mkdir -p "$WORK/stage/mesh"
        cp -R "$FIXTURE/." "$WORK/stage/mesh/"
        cargo build --quiet --locked --release --manifest-path "$R9_ROOT/tools/r9-mkpaqfs/Cargo.toml"
        "$R9_ROOT/tools/r9-mkpaqfs/target/release/r9-mkpaqfs" -o "$OUT" "$WORK/stage"
        ;;
    *) usage ;;
esac
