#!/usr/bin/env bash
# Two-guest discovery, lifecycle and roaming checks on aarch64.
#
# Two QEMU guests on an L2 `-netdev stream` link: A exports a sealed 9P
# tree through factotum and runs `beacon`; B mounts A through the kernel's
# Noise client and runs `discover`.  The roles are driven by phase files
# under R9_GATE_OUT (the expect processes poll them on the host side).
#
# Env: R9_KERNEL_PKG, R9_QEMU,
#      R9_ACCEL (hvf|tcg), R9_CPU, R9_GATE_OUT.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-discovery-a64}"
err() { echo "error: $*" >&2; exit 1; }

[ -n "${R9_KERNEL_PKG:-}" ] || err "R9_KERNEL_PKG unset"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT is not an r9 checkout"

R9_ACCEL="${R9_ACCEL:-}"
if [ -z "$R9_ACCEL" ]; then
    if [ "$(uname -s)" = Darwin ]; then R9_ACCEL=hvf; else R9_ACCEL=tcg; fi
fi
case "$R9_ACCEL" in
    hvf) R9_CPU="${R9_CPU:-host}" ;;
    tcg) R9_CPU="${R9_CPU:-cortex-a72}" ;;
    *) err "R9_ACCEL=$R9_ACCEL: want hvf|tcg" ;;
esac
R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"
if [ "$R9_ACCEL" = tcg ]; then READY_DEFAULT=300; else READY_DEFAULT=60; fi
R9_READY_TIMEOUT="${R9_READY_TIMEOUT:-$READY_DEFAULT}"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/5: assembling image bootfs and both daemons"
if [ -n "${R9_INITRD:-}" ]; then
    err "custom R9_INITRD is unsupported: this gate rebuilds bootfs with protected fixtures"
fi
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image bootfs ) \
    || err "bootfs image assembly failed"
INITRD="$R9_ROOT/target/images/aarch64/bootfs.paq"
[ -s "$INITRD" ] || err "$INITRD missing/empty"

KERNEL="$R9_KERNEL_PKG/kernel-virt.elf"
[ -f "$KERNEL" ] || KERNEL=$(find "$R9_KERNEL_PKG" -name 'kernel-virt.elf' -type f | head -1)
[ -n "$KERNEL" ] && [ -f "$KERNEL" ] || err "kernel-virt.elf not found"
DTB_SRC=$(find "$R9_KERNEL_PKG" -name 'virt-gicv3.dtb' -type f | head -1)
[ -n "$DTB_SRC" ] || err "virt-gicv3.dtb not found"
DTB="$R9_GATE_OUT/virt-patched.dtb"
cp "$DTB_SRC" "$DTB"
chmod u+w "$DTB"
SIZE=$(wc -c < "$INITRD" | tr -d ' ')
START=$((0x48000000)); END=$((START + SIZE))
fdtput -t x "$DTB" /chosen linux,initrd-start \
    "$(printf '0x%x' $((START >> 32)))" "$(printf '0x%x' $((START & 0xffffffff)))"
fdtput -t x "$DTB" /chosen linux,initrd-end \
    "$(printf '0x%x' $((END >> 32)))" "$(printf '0x%x' $((END & 0xffffffff)))"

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
TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
"$R9_DRIVER_FIXTURES" image "$R9_ROOT/target/images/aarch64/bootfs.stage" \
    "$KEYS/driver" "$TMPD/bootfs.paq" || err "fixture image assembly failed"
INITRD="$TMPD/bootfs.paq"
SIZE=$(wc -c < "$INITRD" | tr -d ' ')
END=$((START + SIZE))
fdtput -t x "$DTB" /chosen linux,initrd-end \
    "$(printf '0x%x' $((END >> 32)))" "$(printf '0x%x' $((END & 0xffffffff)))"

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

R9_RUN_TAG="mesh-disc-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
    status=$?
    pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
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
export R9_KERNEL="$KERNEL" R9_DTB="$DTB" R9_INITRD="$INITRD"
export R9_QEMU R9_MACHINE="virt,gic-version=3" R9_CPU R9_ACCEL
export R9_MESH_VENUE=stream R9_MESH_SOCK
export R9_NIC="virtio-net-pci-non-transitional"
export R9_IPCONFIG="/arm64/bin/hipconfig"
export R9_RAMFS="/arm64/bin/ramfs"
export R9_FACTOTUM="/arm64/bin/factotum"
export R9_A_FEED="$KEYS/a.feed" R9_B_FEED="$KEYS/b.feed"
export R9_A_NODE="$ANODE" R9_B_NODE="$BNODE"
export R9_DISCOVER_PROFILE=mesh R9_MOUNT_PROFILE=mesh R9_EXPORT_PROFILE=mesh R9_IMAGE_ARCH=arm64
export R9_MESH_USER=glenda R9_MESH_UID=2000
export R9_CRL_PATH="/n/dom/mesh/revoked.roar"
export R9_A_IP="169.254.9.1" R9_B_IP="169.254.9.2" R9_ROAM_IP="169.254.9.11"
export R9_A_MAC="52:54:00:09:00:01" R9_B_MAC="52:54:00:09:00:02"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG" R9_A_READY R9_STOP
export R9_PHASE_STOP1 R9_PHASE_RESTART1 R9_PHASE_STOP2 R9_PHASE_RESTART2
export R9_PHASE_ROAM R9_PHASE_MOUNTED R9_PHASE_STOP
export R9_APPEND="meshscale=10"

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
[ "$RC_A" -eq 0 ] || err "mesh-discovery-a64: Node A failed (capture: $A_LOG)"
if [ "$RC_B" -ne 0 ]; then
    err "mesh-discovery-a64: Node B failed (capture: $B_LOG, driver: $R9_GATE_OUT/node-b.out)"
fi
echo "== mesh-discovery-a64 PASS ($R9_ACCEL) — captures: $A_LOG / $B_LOG"
exit 0
