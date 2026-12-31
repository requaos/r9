#!/usr/bin/env bash
# Certified BulkPage multipath live gate on x86_64 (plan 06-23, DIST-21).
#
# Two q35 QEMU guests on the existing L2 `-netdev stream` venue (no slirp
# hostfwd/TCP): Node A exports the canonical protected-profile fixture, Node
# B mounts and exercises independent BulkPage streams/exec, then the
# secondary L2 route is removed mid-transfer while the application continues
# and application bytes match.  This is not the slirp TCP mount/exec gate.
#
# Env: R9_KERNEL_X64_PKG, R9_ISO_BUILDER, R9_QEMU,
#      R9_ACCEL (kvm|tcg), R9_CPU, R9_GATE_OUT.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-multipath-x64}"
err() { echo "error: $*" >&2; exit 1; }
for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER; do
    [ -n "${!v:-}" ] || err "$v unset — run via the flake app"
done
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT is not an r9 checkout"
R9_ACCEL="${R9_ACCEL:-tcg}"
case "$R9_ACCEL" in
    kvm) R9_CPU="${R9_CPU:-host}" ;;
    tcg) R9_CPU="${R9_CPU:-qemu64}" ;;
    *) err "R9_ACCEL=$R9_ACCEL: want kvm|tcg" ;;
esac
R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/5: assembling image chain"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain ) \
    || err "chain image assembly failed"
PAQ="$R9_ROOT/target/images/x86_64/chain.paq"
[ -s "$PAQ" ] || err "$PAQ missing/empty"
KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
[ -f "$KERNEL" ] || KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f | head -1)
[ -n "$KERNEL" ] && [ -f "$KERNEL" ] || err "kernel-x64.elf not found"

echo "== step 2/5: generating canonical mesh domain and protected fixtures"
MESHSETUP_DIR="$R9_ROOT/sys/src/libstd_r9/examples/meshsetup"
( cd "$MESHSETUP_DIR" && cargo build --quiet ) || err "host meshsetup build failed"
MESHSETUP="$MESHSETUP_DIR/target/debug/meshsetup"
[ -x "$MESHSETUP" ] || err "$MESHSETUP missing"
KEYS="$R9_GATE_OUT/keys"
rm -rf "$KEYS"
mkdir -p "$KEYS"
chmod 700 "$KEYS"
(od -An -N 32 -tx1 /dev/urandom | tr -d ' \n'; printf '\n') > "$KEYS/meshsetup.pw"
chmod 600 "$KEYS/meshsetup.pw"
"$MESHSETUP" create --root "$KEYS/mesh" --domain mesh --user glenda --uid 1001 \
    --groups cpu_access,compute,import --address 127.0.0.1 --port 17010 \
    --password-file "$KEYS/meshsetup.pw" --stage-only --no-start-cpusrv \
    > "$KEYS/create.out" || err "meshsetup create failed"
MESH_STATE="$KEYS/mesh/adm/mesh/mesh"
[ -f "$MESH_STATE/state" ] || err "canonical mesh state missing"
R9_DRIVER_FIXTURES="$R9_ROOT/gates/mesh/driver-fixtures.sh"
# shellcheck source=gates/mesh/driver-shell.sh
# shellcheck disable=SC1091
source "$R9_ROOT/gates/mesh/driver-shell.sh"
r9_driver_client b glenda glenda 1001 cpu_access,compute,import || err "meshsetup invite B failed"
"$R9_DRIVER_FIXTURES" stage "$MESH_STATE" - "$KEYS/driver" \
    || err "protected-profile/publication fixture packaging failed"
TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
# The driver types `cp` and `hcmp`; the chain image ships neither alias (the
# cpu manifest does), so stage both into this guest's copy of the stage.
STAGE="$TMPD/stage"
cp -a "$R9_ROOT/target/images/x86_64/chain.stage" "$STAGE"
chmod -R u+w "$STAGE"
[ -f "$R9_ROOT/target/std/x86_64/coreutils.elf" ] \
    || err "target/std/x86_64/coreutils.elf missing after chain assembly"
for alias in cp hcmp; do
    install -m 0755 "$R9_ROOT/target/std/x86_64/coreutils.elf" "$STAGE/amd64/bin/$alias"
done
"$R9_DRIVER_FIXTURES" image "$STAGE" \
    "$KEYS/driver" "$TMPD/guest.paq" || err "fixture image assembly failed"
"$R9_ISO_BUILDER" "$KERNEL" "$TMPD" --append=meshscale=10 "$TMPD/guest.paq" bootfs.paq \
    || err "iso-builder failed"
R9_ISO="$TMPD/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty"

A_LOG="$R9_GATE_OUT/node-a.log"
B_LOG="$R9_GATE_OUT/node-b.log"
R9_A_READY="$R9_GATE_OUT/a-ready"
R9_STOP="$R9_GATE_OUT/stop"
R9_PHASE_DROP="$R9_GATE_OUT/phase-drop"
R9_PHASE_DROPPED="$R9_GATE_OUT/phase-dropped"
R9_MESH_SOCK="$R9_GATE_OUT/mesh.sock"
rm -f "$A_LOG" "$B_LOG" "$R9_A_READY" "$R9_STOP" "$R9_PHASE_DROP" "$R9_PHASE_DROPPED" "$R9_MESH_SOCK"

R9_RUN_TAG="mesh-mp-x64-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
    status=$?
    if [ -n "${A_PID:-}" ]; then kill "$A_PID" 2>/dev/null || true; fi
    pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
    rm -rf "$TMPD" "$R9_MESH_SOCK"
    exit "$status"
}
trap cleanup EXIT

failure_logs() {
    cat "$R9_GATE_OUT/node-a.out" 2>/dev/null >&2 || true
    cat "$R9_GATE_OUT/node-b.out" 2>/dev/null >&2 || true
}

echo "== step 3/5: Node A exporter + Node B multipath mount/exec (stream, $R9_ACCEL)"
export R9_ISO R9_KERNEL="" R9_DTB="" R9_INITRD=""
export R9_QEMU R9_MACHINE="q35" R9_CPU R9_ACCEL
export R9_MESH_VENUE=stream R9_MESH_SOCK R9_RUN_TAG
export R9_NIC="virtio-net-pci-non-transitional"
export R9_IPCONFIG="/amd64/bin/hipconfig"
export R9_RAMFS="/amd64/bin/ramfs"
export R9_FACTOTUM="/amd64/bin/factotum"
export R9_BIN="/mnt/amd64/bin/rhello"
export R9_MOUNT="/mnt"
export R9_IMAGE_ARCH=amd64 R9_MESH_USER=glenda
export R9_A_IP="169.254.9.1" R9_B_IP="169.254.9.2"
export R9_A_IP2="169.254.9.11" R9_B_IP2="169.254.9.12"
export R9_A_MAC="52:54:00:09:00:01" R9_B_MAC="52:54:00:09:00:02"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG"
export R9_A_READY R9_STOP R9_PHASE_DROP R9_PHASE_DROPPED
export R9_STOP

echo "== step 4/5: launching the L2 multipath driver"
R9_ROLE=a expect "$R9_ROOT/gates/mesh/two-vm-multipath.expect" \
    > "$R9_GATE_OUT/node-a.out" 2>&1 &
A_PID=$!
waited=0
while [ ! -f "$R9_A_READY" ]; do
    if ! kill -0 "$A_PID" 2>/dev/null; then
        wait "$A_PID" 2>/dev/null || true
        failure_logs
        err "Node A exited before it announced (capture: $A_LOG)"
    fi
    if [ "$waited" -ge 300 ]; then
        failure_logs
        err "Node A startup exceeded 300s (capture: $A_LOG)"
    fi
    sleep 1
    waited=$((waited + 1))
done
RC_B=0
R9_ROLE=b expect "$R9_ROOT/gates/mesh/two-vm-multipath.expect" \
    > "$R9_GATE_OUT/node-b.out" 2>&1 || RC_B=$?
touch "$R9_STOP"
wait "$A_PID" || RC_A=$?
RC_A=${RC_A:-0}
if [ "$RC_A" -ne 0 ] || [ "$RC_B" -ne 0 ]; then
    failure_logs
fi
[ "$RC_A" -eq 0 ] || err "mesh-multipath-x64: Node A failed (capture: $A_LOG)"
[ "$RC_B" -eq 0 ] || err "mesh-multipath-x64: Node B failed (capture: $B_LOG, driver: $R9_GATE_OUT/node-b.out)"
echo "== step 5/5: verified"
echo "== mesh-multipath-x64 PASS (stream, $R9_ACCEL) — captures retained at $A_LOG / $B_LOG"
exit 0
