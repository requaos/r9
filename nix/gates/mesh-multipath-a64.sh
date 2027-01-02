#!/usr/bin/env bash
# Certified BulkPage multipath live gate on aarch64 (plan 06-23, DIST-21).
#
# Two QEMU virt guests on the existing L2 venue (`-netdev stream` over a
# Unix socket by default, or an unprivileged `vde_switch`): Node A exports
# the canonical protected-profile fixture, Node B mounts and exercises
# independent BulkPage streams/exec, then the secondary L2 route is removed
# mid-transfer while the application continues and application bytes match.
# This is not the slirp TCP mount/exec gate and makes no multipath claim for
# reliable ordered TCP.
#
# Env: R9_KERNEL_PKG, R9_QEMU, R9_ACCEL (hvf|tcg), R9_CPU,
#      R9_MESH_VENUE (stream|vde), R9_VDE_SWITCH, R9_GATE_OUT.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-multipath-a64}"
R9_MESH_VENUE="${R9_MESH_VENUE:-stream}"
case "$R9_MESH_VENUE" in
    stream|vde) ;;
    *) echo "error: R9_MESH_VENUE=$R9_MESH_VENUE: want stream|vde (slirp TCP is not a multipath venue)" >&2; exit 1 ;;
esac
err() { echo "error: $*" >&2; exit 1; }
[ -n "${R9_KERNEL_PKG:-}" ] || err "R9_KERNEL_PKG unset"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT is not an r9 checkout"
if [ "$R9_MESH_VENUE" = vde ]; then
    R9_VDE_SWITCH="${R9_VDE_SWITCH:-vde_switch}"
    command -v "$R9_VDE_SWITCH" >/dev/null || err "$R9_VDE_SWITCH not in PATH"
    R9_VDE_CTL="${R9_VDE_CTL:-$R9_GATE_OUT/vde.ctl}"
    R9_VDE_PID="$R9_GATE_OUT/vde.pid"
    rm -rf "$R9_VDE_CTL" "$R9_VDE_PID"
else
    R9_MESH_SOCK="${R9_MESH_SOCK:-$R9_GATE_OUT/mesh.sock}"
    rm -f "$R9_MESH_SOCK"
fi
if [ -z "${R9_ACCEL:-}" ]; then
    if [ "$(uname -s)" = Darwin ]; then R9_ACCEL=hvf; else R9_ACCEL=tcg; fi
fi
case "$R9_ACCEL" in
    hvf) R9_CPU="${R9_CPU:-host}" ;;
    tcg) R9_CPU="${R9_CPU:-cortex-a72}" ;;
    *) err "R9_ACCEL=$R9_ACCEL: want hvf|tcg" ;;
esac
R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/4: assembling image bootfs"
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

echo "== step 2/4: generating the canonical mesh domain and protected fixtures"
MESHSETUP_DIR="$R9_ROOT/sys/src/libstd_r9/examples/meshsetup"
( cd "$MESHSETUP_DIR" && cargo build --quiet ) || err "domain — host meshsetup build failed"
MESHSETUP="$MESHSETUP_DIR/target/debug/meshsetup"
[ -x "$MESHSETUP" ] || err "domain — $MESHSETUP missing"
KEYS="$R9_GATE_OUT/keys"
rm -rf "$KEYS"
mkdir -p "$KEYS"
chmod 700 "$KEYS"
(od -An -N 32 -tx1 /dev/urandom | tr -d ' \n'; printf '\n') > "$KEYS/meshsetup.pw"
chmod 600 "$KEYS/meshsetup.pw"
DOM=mesh
"$MESHSETUP" create --root "$KEYS/mesh" --domain "$DOM" --user glenda --uid 1001 \
    --groups cpu_access,compute,import --address 127.0.0.1 --port 17010 \
    --password-file "$KEYS/meshsetup.pw" --stage-only --no-start-cpusrv \
    > "$KEYS/create.out" || err "meshsetup create failed"
MESH_STATE="$KEYS/mesh/adm/mesh/$DOM"
[ -f "$MESH_STATE/state" ] || err "canonical mesh state missing"
ANODE=$(sed -n 's/^server_node=//p' "$MESH_STATE/state")
[ -n "$ANODE" ] || err "meshsetup create output did not parse"
R9_DRIVER_FIXTURES="$R9_ROOT/gates/mesh/driver-fixtures.sh"
# shellcheck source=gates/mesh/driver-shell.sh
# shellcheck disable=SC1091
source "$R9_ROOT/gates/mesh/driver-shell.sh"
r9_driver_client b glenda glenda 1001 cpu_access,compute,import \
    || err "meshsetup invite B failed"
"$R9_DRIVER_FIXTURES" stage "$MESH_STATE" - "$KEYS/driver" \
    || err "protected-profile/publication fixture packaging failed"
TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
DOMSTATE_FIXTURE="$TMPD/domstate-fixture"
( cd "$R9_ROOT" && cargo run --quiet --manifest-path sys/src/libstd_r9/examples/domstate/Cargo.toml -- \
    fixture --out "$DOMSTATE_FIXTURE" --loopback ) || err "domstate fixture generate failed"
[ -s "$DOMSTATE_FIXTURE/membership.bin" ] || err "domstate fixture membership missing"
STAGE_SEED="$TMPD/stage-seed"
cp -a "$R9_ROOT/target/images/aarch64/bootfs.stage" "$STAGE_SEED"
chmod -R u+w "$STAGE_SEED"
mkdir -p "$STAGE_SEED/mesh/domstate"
cp -R "$DOMSTATE_FIXTURE/." "$STAGE_SEED/mesh/domstate/"
cat > "$STAGE_SEED/mesh/quota-a.cfg" <<'CFG'
slot=0
incarnation=101
bytes=10000000
ops=1000000
fids=1000
fixture=/mesh/domstate
CFG
for i in 0 1 2; do
    truncate -s 8M "$TMPD/r$i.img" || err "could not create domstate replica $i disk"
done
R9_MESH_DOMSTATE_DISKS="$TMPD/r0.img:$TMPD/r1.img:$TMPD/r2.img"
export R9_MESH_DOMSTATE_DISKS
"$R9_DRIVER_FIXTURES" image "$STAGE_SEED" \
    "$KEYS/driver" "$TMPD/bootfs.paq" || err "fixture image assembly failed"
INITRD="$TMPD/bootfs.paq"
SIZE=$(wc -c < "$INITRD" | tr -d ' ')
END=$((START + SIZE))
fdtput -t x "$DTB" /chosen linux,initrd-end \
    "$(printf '0x%x' $((END >> 32)))" "$(printf '0x%x' $((END & 0xffffffff)))"

R9_RUN_TAG="mesh-mp-a64-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
    status=$?
    if [ -n "${A_PID:-}" ]; then kill "$A_PID" 2>/dev/null || true; fi
    pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
    rm -rf "$TMPD"
    if [ "$R9_MESH_VENUE" = stream ]; then
        rm -f "$R9_MESH_SOCK"
    elif [ "$R9_MESH_VENUE" = vde ]; then
        if [ -f "$R9_VDE_PID" ]; then kill "$(cat "$R9_VDE_PID")" 2>/dev/null || true; fi
        rm -rf "$R9_VDE_CTL" "$R9_VDE_PID"
    fi
    exit "$status"
}
trap cleanup EXIT

A_LOG="$R9_GATE_OUT/node-a.log"
B_LOG="$R9_GATE_OUT/node-b.log"
R9_A_READY="$R9_GATE_OUT/a-ready"
R9_STOP="$R9_GATE_OUT/stop"
R9_PHASE_DROP="$R9_GATE_OUT/phase-drop"
R9_PHASE_DROPPED="$R9_GATE_OUT/phase-dropped"
rm -f "$A_LOG" "$B_LOG" "$R9_A_READY" "$R9_STOP" "$R9_PHASE_DROP" "$R9_PHASE_DROPPED"

if [ "$R9_MESH_VENUE" = vde ]; then
    echo "== starting vde_switch at $R9_VDE_CTL"
    "$R9_VDE_SWITCH" -d -s "$R9_VDE_CTL" -p "$R9_VDE_PID" \
        > "$R9_GATE_OUT/vde.log" 2>&1 || err "vde_switch failed"
    waited=0
    while [ ! -S "$R9_VDE_CTL/ctl" ]; do
        sleep 1
        waited=$((waited + 1))
        [ "$waited" -lt 30 ] || err "vde_switch control socket never appeared"
    done
fi

echo "== step 3/4: launching the L2 multipath driver ($R9_MESH_VENUE, $R9_ACCEL)"
export R9_KERNEL="$KERNEL" R9_DTB="$DTB" R9_INITRD="$INITRD"
export R9_QEMU R9_MACHINE="virt,gic-version=3" R9_CPU R9_ACCEL
export R9_MESH_VENUE R9_RUN_TAG
if [ "$R9_MESH_VENUE" = vde ]; then
    export R9_VDE_CTL
else
    export R9_MESH_SOCK
fi
export R9_NIC="virtio-net-pci-non-transitional"
export R9_IPCONFIG="/arm64/bin/hipconfig"
export R9_RAMFS="/arm64/bin/ramfs"
export R9_FACTOTUM="/arm64/bin/factotum"
export R9_BIN="/mnt/arm64/bin/rhello"
export R9_MOUNT="/mnt"
export R9_IMAGE_ARCH=arm64 R9_MESH_USER=glenda R9_A_NODE="$ANODE"
export R9_A_IP="169.254.9.1" R9_B_IP="169.254.9.2"
export R9_A_IP2="169.254.9.11" R9_B_IP2="169.254.9.12"
export R9_A_MAC="52:54:00:09:00:01" R9_B_MAC="52:54:00:09:00:02"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG"
export R9_A_READY R9_STOP R9_PHASE_DROP R9_PHASE_DROPPED

failure_logs() {
    cat "$R9_GATE_OUT/node-a.out" 2>/dev/null >&2 || true
    cat "$R9_GATE_OUT/node-b.out" 2>/dev/null >&2 || true
}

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
[ "$RC_A" -eq 0 ] || err "mesh-multipath-a64: Node A failed (capture: $A_LOG)"
[ "$RC_B" -eq 0 ] || err "mesh-multipath-a64: Node B failed (capture: $B_LOG, driver: $R9_GATE_OUT/node-b.out)"
echo "== step 4/4: verified"
echo "== mesh-multipath-a64 PASS ($R9_MESH_VENUE, $R9_ACCEL) — captures retained at $A_LOG / $B_LOG"
exit 0
