#!/usr/bin/env bash
# Canonical export/rexec two-guest gate on Fossil roots (x86_64 QEMU, q35,
# stream L2), through the launch base: guest A is the canonical export/rexec
# server, guest B the client, each the cpu manifest's tree on its own Fossil
# root (gates/nix/canonical-export-rexec-x64.nix).  The ISO form of this gate
# staged that tree as a boot module; at 234 MB it overran the kernel's 64 MiB
# module stash (x86_64/src/l.S MODSTASHMAX) and panicked at boot on every
# venue.
#
# Fixture inputs are generated fresh per run and staged into the guests' root
# image through the venue's extraFiles, with the two guest rc scripts (the
# programs they type are the cpu tree's own).  That copies them into the Nix
# store for the image build — the per-run private keyblobs included, as the
# aarch64 Fossil-export gate's do (nix/gates/mesh-fossil-export-a64.sh); the
# ISO form kept them in a boot image instead.  No secret enters argv or a log.
#
# Env: R9_VM (the flake app exports it), R9_ACCEL kvm (default) | tcg,
#      R9_GATE_OUT.
#
# usage: nix run .#boot-r9-canonical-export-rexec-x64   (from the r9 repo root)
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/canonical-export-rexec-x64}"
R9_VM="${R9_VM:-r9-vm}"
TAG=canonical-export-rexec-x64

err() { echo "$TAG: FAILED at stage: $*" >&2; echo "error: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "setup — R9_ROOT=$R9_ROOT is not an r9 checkout"

if [ -z "${R9_ACCEL:-}" ]; then
    if [ -e /dev/kvm ]; then R9_ACCEL=kvm; else R9_ACCEL=tcg; fi
fi
case "$R9_ACCEL" in
    kvm) [ -e /dev/kvm ] || err "setup — /dev/kvm absent and R9_ACCEL=kvm; set R9_ACCEL=tcg explicitly" ;;
    tcg) ;;
    *) err "setup — R9_ACCEL=$R9_ACCEL: want kvm|tcg" ;;
esac
export R9_ACCEL

mkdir -p "$R9_GATE_OUT"

echo "== step 1/2: generating the guest's additions (fixture material, rc scripts)"
KEYS="$R9_GATE_OUT/keys"
rm -rf "$KEYS"
mkdir -p "$KEYS"
chmod 700 "$KEYS"
"$R9_ROOT/gates/mesh/canonical-export-rexec-fixtures.sh" "$R9_ROOT" "$KEYS" canonical.r9 \
    || err "fixture — canonical fixture provisioning failed"

STAGE="$KEYS/stage"
mkdir -p "$STAGE/is4"
cp -R "$KEYS/is4/." "$STAGE/is4/"
cp "$R9_ROOT/gates/mesh/canonical-export-rexec-guest-a.rc" \
    "$R9_ROOT/gates/mesh/canonical-export-rexec-guest-b.rc" "$STAGE/is4/"

# The venue's extraFiles: a Nix attribute set of guest path = host file.
nix_str() {
    local s=$1
    case "$s" in
        *'$'*|*$'\n'*) err "additions — a path files.nix cannot quote: $s" ;;
    esac
    s=${s//\\/\\\\}
    s=${s//\"/\\\"}
    printf '"%s"' "$s"
}
FILES="$R9_GATE_OUT/files.nix"
{
    echo "{"
    (cd "$STAGE" && find . -type f | LC_ALL=C sort) | while IFS= read -r rel; do
        printf '  %s = %s;\n' "$(nix_str "${rel#./}")" "$(nix_str "$STAGE/${rel#./}")"
    done
    echo "}"
} > "$FILES"

echo "== step 2/2: booting the exporter and the importing guest from Fossil roots ($R9_ACCEL)"
export R9_GATE_OUT R9_CANONICAL_FILES="$FILES"
exec "$R9_VM" "$R9_ROOT/gates/nix/canonical-export-rexec-x64.nix" "$@"
