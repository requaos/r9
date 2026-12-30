#!/usr/bin/env bash
# Two-guest discovery, lifecycle and roaming checks on x86_64.
#
# Two QEMU guests on an L2 `-netdev stream` link: A exports a sealed 9P
# tree through factotum and runs `beacon`; B mounts A through the kernel's
# Noise client and runs `discover`.  The roles are driven by phase files
# under R9_GATE_OUT (the expect processes poll them on the host side).
#
# Env: R9_KERNEL_X64_PKG, R9_ISO_BUILDER,
#      R9_QEMU, R9_ACCEL (kvm|tcg), R9_CPU, R9_GATE_OUT.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-discovery-x64}"
err() { echo "error: $*" >&2; exit 1; }

[ -n "${R9_KERNEL_X64_PKG:-}" ] || err "R9_KERNEL_X64_PKG unset"
[ -n "${R9_ISO_BUILDER:-}" ] || err "R9_ISO_BUILDER unset"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT is not an r9 checkout"

R9_ACCEL="${R9_ACCEL:-tcg}"
case "$R9_ACCEL" in
    kvm) R9_CPU="${R9_CPU:-host}" ;;
    tcg) R9_CPU="${R9_CPU:-qemu64}" ;;
    *) err "R9_ACCEL=$R9_ACCEL: want kvm|tcg" ;;
esac
R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"
if [ "$R9_ACCEL" = tcg ]; then READY_DEFAULT=300; else READY_DEFAULT=60; fi
R9_READY_TIMEOUT="${R9_READY_TIMEOUT:-$READY_DEFAULT}"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/5: assembling image chain and both daemons"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain ) \
    || err "chain image assembly failed"
PAQ="$R9_ROOT/target/images/x86_64/chain.paq"
[ -s "$PAQ" ] || err "$PAQ missing/empty"

KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
[ -f "$KERNEL" ] || KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f | head -1)
[ -n "$KERNEL" ] && [ -f "$KERNEL" ] || err "kernel-x64.elf not found"
TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")

echo "== step 2/5: generating canonical domain fixtures"
# Canonical provisioning artifacts only: canonical CA pin line, canonical
# R9CRL\0\0\0 files, canonical leaf credentials, full-width descriptors and
# golden MeshBeacon frames. A second fixture pass packages matching
# protected profiles, policy, witness receipt, and guest-side CRL update.
KEYS="$R9_GATE_OUT/keys"
rm -rf "$KEYS"
mkdir -p "$KEYS"
"$R9_ROOT/gates/mesh/discovery-fixtures.sh" "$R9_ROOT" "$KEYS" mesh 4 \
    || err "canonical fixture provisioning failed"
CA_LINE=$(tr -d '\n' < "$KEYS/ca.line")
PSK=$(tr -d '\n' < "$KEYS/dom.psk")
ANODE=$(tr -d '\n' < "$KEYS/a.node")
BNODE=$(tr -d '\n' < "$KEYS/b.node")
[ -n "$CA_LINE" ] && [ -n "$PSK" ] && [ -n "$ANODE" ] && [ -n "$BNODE" ] \
    || err "canonical fixture output did not parse"
printf '%s\n' "$ANODE" > "$KEYS/a.node"
printf '%s\n' "$BNODE" > "$KEYS/b.node"
R9_DRIVER_FIXTURES="$R9_ROOT/gates/mesh/driver-fixtures.sh"
"$R9_DRIVER_FIXTURES" stage "$KEYS" - "$KEYS/driver" \
    || err "protected-profile/publication fixture packaging failed"
for role in a b; do
    i=0
    while IFS= read -r line; do
        [ -n "$line" ] || continue
        # Explicit-seed ctl install is server-role; the protected RPC stays client.
        if [ "$role" = b ]; then line=${line/role=client/role=server}; fi
        printf '%s\n' "$line" > "$KEYS/driver/keys/$role.feed.$i"
        i=$((i + 1))
    done < "$KEYS/$role.feed"
done
printf 'key proto=mesh_peer dom=mesh node=%s issuer=%s serial=1 cred=%s\n' \
    "$ANODE" "$(tr -d '\n' < "$KEYS/issuer")" "$(tr -d '\n' < "$KEYS/a.cred.hex")" \
    > "$KEYS/driver/keys/a.peer"
"$R9_DRIVER_FIXTURES" image "$R9_ROOT/target/images/x86_64/chain.stage" \
    "$KEYS/driver" "$TMPD/guest.paq" || err "fixture image assembly failed"
"$R9_ISO_BUILDER" "$KERNEL" "$TMPD" --append=meshscale=10 "$TMPD/guest.paq" bootfs.paq \
    || err "iso-builder failed"
R9_ISO="$TMPD/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty"

echo "== step 3/5: phase and capture files"
A_LOG="$R9_GATE_OUT/node-a.log"
B_LOG="$R9_GATE_OUT/node-b.log"
R9_A_READY="$R9_GATE_OUT/a-ready"
R9_STOP="$R9_GATE_OUT/stop"
R9_PHASE_STOP1="$R9_GATE_OUT/phase-stop1"
R9_PHASE_RESTART1="$R9_GATE_OUT/phase-restart1"
R9_PHASE_STOP2="$R9_GATE_OUT/phase-stop2"
R9_PHASE_RESTART2="$R9_GATE_OUT/phase-restart2"
R9_PHASE_ROAM="$R9_GATE_OUT/phase-roam"
R9_PHASE_MOUNTED="$R9_GATE_OUT/phase-mounted"
R9_PHASE_STOP="$R9_GATE_OUT/phase-stop"
rm -f "$A_LOG" "$B_LOG" "$R9_A_READY" "$R9_STOP" \
    "$R9_PHASE_STOP1" "$R9_PHASE_RESTART1" "$R9_PHASE_STOP2" \
    "$R9_PHASE_RESTART2" "$R9_PHASE_ROAM" "$R9_PHASE_MOUNTED" "$R9_PHASE_STOP"

R9_RUN_TAG="mesh-disc-x64-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
    status=$?
    pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
    rm -rf "$TMPD"
    exit "$status"
}
trap cleanup EXIT

failure_logs() {
    local role
    for role in a b; do
        cat "$R9_GATE_OUT/node-$role.log.stages" 2>/dev/null >&2 || true
        sed -nE '/^[AB]: (ok |TIMEOUT |EOF |panic|unexpected prompt|feed |rawon |rawoff )/p' \
            "$R9_GATE_OUT/node-$role.out" 2>/dev/null >&2 || true
    done
}

R9_MESH_SOCK="$R9_GATE_OUT/mesh.sock"
rm -f "$R9_MESH_SOCK"
echo "== step 4/5: Node A exporter + beacon and Node B mount + discover ($R9_ACCEL)"
export R9_ISO
export R9_QEMU R9_MACHINE="q35" R9_CPU R9_ACCEL
export R9_MESH_VENUE=stream R9_MESH_SOCK
export R9_NIC="virtio-net-pci-non-transitional"
export R9_IPCONFIG="/amd64/bin/hipconfig"
export R9_RAMFS="/amd64/bin/ramfs"
export R9_FACTOTUM="/amd64/bin/factotum"
export R9_A_FEED="$KEYS/a.feed" R9_B_FEED="$KEYS/b.feed"
export R9_A_NODE="$ANODE" R9_B_NODE="$BNODE"
export R9_DISCOVER_PROFILE=mesh R9_MOUNT_PROFILE=mesh R9_EXPORT_PROFILE=mesh R9_IMAGE_ARCH=amd64
export R9_MESH_USER=glenda R9_MESH_UID=2000
export R9_CRL_PATH="/n/dom/mesh/revoked.roar"
export R9_A_IP="169.254.9.1" R9_B_IP="169.254.9.2" R9_ROAM_IP="169.254.9.11"
export R9_A_MAC="52:54:00:09:00:01" R9_B_MAC="52:54:00:09:00:02"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG" R9_A_READY R9_STOP
export R9_PHASE_STOP1 R9_PHASE_RESTART1 R9_PHASE_STOP2 R9_PHASE_RESTART2
export R9_PHASE_ROAM R9_PHASE_MOUNTED R9_PHASE_STOP

R9_ROLE=a expect "$R9_ROOT/gates/mesh/two-vm-discovery.expect" \
    > "$R9_GATE_OUT/node-a.out" 2>&1 &
A_PID=$!
waited=0
while ! grep -q "mesh: announce ok" "$A_LOG" 2>/dev/null; do
    if ! kill -0 "$A_PID" 2>/dev/null; then
        wait "$A_PID" 2>/dev/null || true
        failure_logs
        err "Node A exited before it announced (capture: $A_LOG, driver: $R9_GATE_OUT/node-a.out)"
    fi
    sleep 1
    waited=$((waited + 1))
    [ "$waited" -lt "$R9_READY_TIMEOUT" ] || { failure_logs; err "Node A never announced (capture: $A_LOG)"; }
done
: > "$B_LOG.stages"
R9_ROLE=b expect "$R9_ROOT/gates/mesh/two-vm-discovery.expect" \
    > "$R9_GATE_OUT/node-b.out" 2>&1 || RC_B=$?
RC_B=${RC_B:-0}
touch "$R9_STOP"
wait "$A_PID" || RC_A=$?
RC_A=${RC_A:-0}
if [ "$RC_A" -ne 0 ] || [ "$RC_B" -ne 0 ]; then
    failure_logs
fi
[ "$RC_A" -eq 0 ] || err "mesh-discovery-x64: Node A failed (capture: $A_LOG)"
if [ "$RC_B" -ne 0 ]; then
    err "mesh-discovery-x64: Node B failed (capture: $B_LOG, driver: $R9_GATE_OUT/node-b.out)"
fi
echo "== mesh-discovery-x64 PASS ($R9_ACCEL) — captures: $A_LOG / $B_LOG"
exit 0
