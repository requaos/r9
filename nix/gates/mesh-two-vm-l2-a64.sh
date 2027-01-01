#!/usr/bin/env bash
# Exercise the arm64 mesh over a layer-2 link.
#
# Venues:
#   R9_MESH_VENUE=vmnet   socket_vmnet_client on the owner's bridge
#   R9_MESH_VENUE=stream  QEMU -netdev stream over a Unix socket (CI,
#                         no daemon, no root, no host bridge)
#   R9_MESH_VENUE=vde     QEMU -netdev vde on an unprivileged vde_switch;
#                         R9_MESH_GUESTS=3 gives A + B + C (the 3-host
#                         switch check), 2 gives A + B.
#
# Every guest uses a distinct MAC and link-local address; the path
# carries real Ethernet frames, not slirp.  Node A exports through
# factotum's proto=noise_ik RPC; each client mounts the sealed tree and
# executes the remote ELF64.
#
# Env: R9_KERNEL_PKG, R9_QEMU,
#      R9_MESH_VENUE, R9_ACCEL (hvf|tcg), R9_CPU,
#      R9_SOCKET_VMNET_CLIENT, R9_SOCKET_VMNET (vmnet),
#      R9_MESH_SOCK (stream), R9_VDE_SWITCH, R9_VDE_CTL (vde),
#      R9_MESH_GUESTS (2|3), R9_GATE_OUT.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_MESH_VENUE="${R9_MESH_VENUE:-stream}"
R9_MESH_EXPECT="${R9_MESH_EXPECT:-mounted}"
R9_MESH_GUESTS="${R9_MESH_GUESTS:-2}"
R9_MESH_STAR="${R9_MESH_STAR:-0}"
case "$R9_MESH_VENUE" in
    vmnet)
        if [ "$R9_MESH_EXPECT" = refused ]; then
            R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-two-vm-vmnet-crl-a64}"
        elif [ -n "${R9_MESH_REKEY_AFTER:-}" ]; then
            R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-two-vm-vmnet-rekey-a64}"
        else
            R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-two-vm-vmnet-a64}"
        fi
        ;;
    stream)
        if [ "$R9_MESH_EXPECT" = refused ]; then
            R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-two-vm-stream-crl-a64}"
        elif [ -n "${R9_MESH_REKEY_AFTER:-}" ]; then
            R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-two-vm-stream-rekey-a64}"
        else
            R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-two-vm-stream-a64}"
        fi
        ;;
    vde)
        if [ "$R9_MESH_GUESTS" = 3 ] && [ "$R9_MESH_STAR" = 1 ]; then
            R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-three-vm-vde-star-a64}"
        elif [ "$R9_MESH_GUESTS" = 3 ]; then
            R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-three-vm-vde-a64}"
        else
            R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-two-vm-vde-a64}"
        fi
        ;;
    *) echo "error: R9_MESH_VENUE=$R9_MESH_VENUE: want vmnet|stream|vde" >&2; exit 1 ;;
esac
case "$R9_MESH_GUESTS" in
    2) ;;
    3) [ "$R9_MESH_VENUE" = vde ] || { echo "error: R9_MESH_GUESTS=3 needs R9_MESH_VENUE=vde" >&2; exit 1; } ;;
    *) echo "error: R9_MESH_GUESTS=$R9_MESH_GUESTS: want 2|3" >&2; exit 1 ;;
esac
if [ "$R9_MESH_GUESTS" = 3 ] && { [ "$R9_MESH_EXPECT" = refused ] || [ -n "${R9_MESH_REKEY_AFTER:-}" ]; }; then
    echo "error: the 3-host vde check is the positive leg only" >&2
    exit 1
fi
if [ "$R9_MESH_STAR" = 1 ] && { [ "$R9_MESH_GUESTS" != 3 ] || [ "$R9_MESH_VENUE" != vde ]; }; then
    echo "error: the star check is the 3-guest vde shape" >&2
    exit 1
fi
err() { echo "error: $*" >&2; exit 1; }
[ -n "${R9_KERNEL_PKG:-}" ] || err "R9_KERNEL_PKG unset"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT is not an r9 checkout"

if [ "$R9_MESH_VENUE" = vmnet ]; then
    [ "$(uname -s)" = Darwin ] || err "the vmnet venue is macOS-only"
    R9_SOCKET_VMNET="${R9_SOCKET_VMNET:-/var/run/socket_vmnet}"
    R9_SOCKET_VMNET_CLIENT="${R9_SOCKET_VMNET_CLIENT:-socket_vmnet_client}"
    [ -S "$R9_SOCKET_VMNET" ] || err "no socket_vmnet daemon at $R9_SOCKET_VMNET — start it (sudo brew services start socket_vmnet, or the bridged-en0 launchd job)"
    command -v "$R9_SOCKET_VMNET_CLIENT" >/dev/null || err "$R9_SOCKET_VMNET_CLIENT not in PATH"
elif [ "$R9_MESH_VENUE" = vde ]; then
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
    if [ "$(uname -s)" = Darwin ]; then
        R9_ACCEL=hvf
    else
        R9_ACCEL=tcg
    fi
fi
case "$R9_ACCEL" in
    hvf) R9_CPU="${R9_CPU:-host}" ;;
    tcg) R9_CPU="${R9_CPU:-cortex-a72}" ;;
    *) err "R9_ACCEL=$R9_ACCEL: want hvf|tcg" ;;
esac
R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"
R9_APPEND_A="${R9_APPEND_A:-}"
R9_APPEND_B="${R9_APPEND_B:-}"
if [ -n "${R9_MESH_REKEY_AFTER:-}" ]; then
    R9_APPEND_B="mesh_rekey_after=$R9_MESH_REKEY_AFTER"
fi
# The expect reads `process N exited: "<status>"`, printed only under debug=proc.
R9_APPEND_B="${R9_APPEND_B:+$R9_APPEND_B }debug=proc"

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

echo "== step 2/4: generating the canonical mesh domain and feeds"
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
r9_driver_client b glenda glenda 1001 cpu_access,compute,import || err "meshsetup invite B failed"
BNODE=$R9_DRIVER_CLIENT_NODE
if [ "$R9_MESH_EXPECT" = refused ] || [ "${R9_MESH_REVOKE_B:-0}" = 1 ]; then
    printf 'b\n' > "$MESH_STATE/driver-revoke"
fi
if [ "$R9_MESH_GUESTS" = 3 ]; then
    r9_driver_client c carol glenda 1001 cpu_access,compute,import || err "meshsetup invite C failed"
    if [ "$R9_MESH_STAR" != 1 ]; then
        printf 'b\n' > "$MESH_STATE/driver-clients/c/gateway"
    fi
fi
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

R9_RUN_TAG="mesh-${R9_MESH_VENUE}-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
    status=$?
    if [ -n "${A_PID:-}" ]; then
        kill "$A_PID" 2>/dev/null || true
    fi
    pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
    rm -rf "$TMPD"
    if [ "$R9_MESH_VENUE" = stream ]; then
        rm -f "$R9_MESH_SOCK"
    elif [ "$R9_MESH_VENUE" = vde ]; then
        if [ -f "$R9_VDE_PID" ]; then
            kill "$(cat "$R9_VDE_PID")" 2>/dev/null || true
        fi
        rm -rf "$R9_VDE_CTL" "$R9_VDE_PID"
    fi
    exit "$status"
}
trap cleanup EXIT

A_LOG="$R9_GATE_OUT/node-a.log"
B_LOG="$R9_GATE_OUT/node-b.log"
C_LOG="$R9_GATE_OUT/node-c.log"
R9_READY="$R9_GATE_OUT/ready"
R9_B_READY="$R9_GATE_OUT/b-ready"
R9_STOP="$R9_GATE_OUT/stop"
rm -f "$A_LOG" "$B_LOG" "$C_LOG" "$R9_READY" "$R9_B_READY" "$R9_STOP"

echo "== step 3/4: Node A exporter + $R9_MESH_GUESTS-guest mount/exec ($R9_MESH_VENUE, $R9_ACCEL)"
export R9_KERNEL="$KERNEL" R9_DTB="$DTB" R9_INITRD="$INITRD"
export R9_QEMU R9_MACHINE="virt,gic-version=3" R9_CPU R9_ACCEL
export R9_MESH_VENUE R9_MESH_EXPECT R9_APPEND_A R9_APPEND_B
export R9_READY R9_B_READY R9_STOP
export R9_NIC="virtio-net-pci-non-transitional"
export R9_IPCONFIG="/arm64/bin/hipconfig"
export R9_RAMFS="/arm64/bin/ramfs"
export R9_FACTOTUM="/arm64/bin/factotum"
export R9_BIN="/mnt/arm64/bin/rhello"
export R9_RINGTEST="${R9_RINGTEST:-/arm64/bin/ringtest}"
export R9_MOUNT="/mnt"
if [ "$R9_MESH_VENUE" = vmnet ]; then
    export R9_SOCKET_VMNET_CLIENT R9_SOCKET_VMNET
elif [ "$R9_MESH_VENUE" = vde ]; then
    export R9_VDE_CTL
else
    export R9_MESH_SOCK
fi
export R9_A_NODE="$ANODE" R9_IMAGE_ARCH=arm64 R9_MESH_USER=glenda
export R9_MESH_PORT_B="${R9_MESH_PORT_B:-564}"
export R9_MESH_PORT_C="${R9_MESH_PORT_C:-564}"
export R9_MESH_CHAIN_PORT="${R9_MESH_CHAIN_PORT:-565}"
if [ "$R9_MESH_GUESTS" = 3 ]; then
    export R9_MESH_PORT_B=564 R9_MESH_PORT_C=565
fi
export R9_A_IP="169.254.9.1" R9_B_IP="169.254.9.2"
export R9_A_MAC="52:54:00:09:00:01" R9_B_MAC="52:54:00:09:00:02"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG"

if [ "$R9_MESH_VENUE" = vde ]; then
    echo "== starting vde_switch at $R9_VDE_CTL"
    "$R9_VDE_SWITCH" -d -s "$R9_VDE_CTL" -p "$R9_VDE_PID"         > "$R9_GATE_OUT/vde.log" 2>&1 || err "vde_switch failed"
    waited=0
    while [ ! -S "$R9_VDE_CTL/ctl" ]; do
        sleep 1
        waited=$((waited + 1))
        [ "$waited" -lt 30 ] || err "vde_switch control socket never appeared"
    done
fi

echo "== step 4/4: the $R9_MESH_GUESTS-guest L2 driver"
A_PROGRESS="$R9_GATE_OUT/node-a.stages"
: > "$A_PROGRESS"
failure_logs() {
    local role
    cat "$A_PROGRESS" >&2
    for role in a b c; do
        sed -nE '/^[ABC]: (ok |TIMEOUT |EOF |panic|unexpected prompt|feed |rawon |rawoff )/p' \
            "$R9_GATE_OUT/node-$role.out" 2>/dev/null >&2 || true
    done
}
R9_A_PROGRESS="$A_PROGRESS" expect "$R9_ROOT/gates/mesh/two-vm-l2-a.expect" > "$R9_GATE_OUT/node-a.out" 2>&1 &
A_PID=$!
waited=0
while [ ! -f "$R9_READY" ]; do
    if ! kill -0 "$A_PID" 2>/dev/null; then
        wait "$A_PID" 2>/dev/null || true
        failure_logs
        err "Node A exited before it announced (capture: $A_LOG, driver: $R9_GATE_OUT/node-a.out)"
    fi
    if [ "$waited" -ge 300 ]; then
        failure_logs
        err "Node A startup exceeded 300s (capture: $A_LOG, driver: $R9_GATE_OUT/node-a.out)"
    fi
    sleep 1
    waited=$((waited + 1))
done
tail -n 1 "$A_PROGRESS"
set +e
RC_B=0
RC_C=0
B_PID=""
if [ "$R9_MESH_GUESTS" = 3 ] && [ "$R9_MESH_STAR" = 1 ]; then
    # Two clients mount A at the same time: the announcer stays open and
    # each accepted connection goes to its own worker.
    R9_CLIENT_ID=B R9_CLIENT_IP="169.254.9.2" R9_CLIENT_MAC="52:54:00:09:00:02" \
        R9_CLIENT_LOG="$B_LOG" R9_CLIENT_PORT="$R9_MESH_PORT_B" \
        R9_A_IP="$R9_A_IP" R9_A_NODE="$ANODE" \
        expect "$R9_ROOT/gates/mesh/two-vm-l2-b.expect" > "$R9_GATE_OUT/node-b.out" 2>&1 &
    B_PID=$!
    R9_CLIENT_ID=C R9_CLIENT_IP="169.254.9.3" R9_CLIENT_MAC="52:54:00:09:00:03" \
        R9_CLIENT_PROFILE=c R9_CLIENT_USER=glenda R9_CLIENT_LOG="$C_LOG" R9_CLIENT_PORT="$R9_MESH_PORT_B" \
        R9_A_IP="$R9_A_IP" R9_A_NODE="$ANODE" \
        expect "$R9_ROOT/gates/mesh/two-vm-l2-b.expect" > "$R9_GATE_OUT/node-c.out" 2>&1
    RC_C=$?
    wait "$B_PID"
    RC_B=$?
elif [ "$R9_MESH_GUESTS" = 3 ]; then
    R9_CLIENT_ID=B R9_CLIENT_IP="169.254.9.2" R9_CLIENT_MAC="52:54:00:09:00:02" \
        R9_CLIENT_LOG="$B_LOG" R9_CLIENT_PORT="$R9_MESH_PORT_B" \
        R9_CHAIN_EXPORT=1 R9_CHAIN_PORT="$R9_MESH_CHAIN_PORT" \
        expect "$R9_ROOT/gates/mesh/two-vm-l2-b.expect" > "$R9_GATE_OUT/node-b.out" 2>&1 &
    B_PID=$!
    waited=0
    while [ ! -f "$R9_B_READY" ]; do
        if ! kill -0 "$B_PID" 2>/dev/null; then
            wait "$B_PID" 2>/dev/null || true
            failure_logs
            err "Node B exited before its chain export (capture: $B_LOG)"
        fi
        sleep 1
        waited=$((waited + 1))
        [ "$waited" -lt 300 ] || { failure_logs; err "Node B never announced its chain export"; }
    done
    R9_CLIENT_ID=C R9_CLIENT_IP="169.254.9.3" R9_CLIENT_MAC="52:54:00:09:00:03" \
        R9_CLIENT_PROFILE=c R9_CLIENT_USER=glenda R9_CLIENT_LOG="$C_LOG" R9_CLIENT_PORT="$R9_MESH_PORT_C" \
        R9_READY="$R9_B_READY" R9_A_IP="169.254.9.2" R9_A_NODE="$BNODE" \
        expect "$R9_ROOT/gates/mesh/two-vm-l2-b.expect" > "$R9_GATE_OUT/node-c.out" 2>&1
    RC_C=$?
else
    R9_CLIENT_ID=B R9_CLIENT_IP="169.254.9.2" R9_CLIENT_MAC="52:54:00:09:00:02" \
        R9_CLIENT_LOG="$B_LOG" R9_CLIENT_PORT="$R9_MESH_PORT_B" \
        expect "$R9_ROOT/gates/mesh/two-vm-l2-b.expect" > "$R9_GATE_OUT/node-b.out" 2>&1
    RC_B=$?
fi
touch "$R9_STOP"
wait "$A_PID"
RC_A=$?
if [ -n "$B_PID" ] && [ "$R9_MESH_STAR" != 1 ]; then
    wait "$B_PID"
    RC_B=$?
fi
set -e
if [ "$RC_A" -ne 0 ] || [ "$RC_B" -ne 0 ] || [ "$RC_C" -ne 0 ]; then
    failure_logs
fi
if [ "$R9_MESH_GUESTS" = 3 ] && [ "$R9_MESH_STAR" = 1 ]; then
    LABEL="mesh-three-vm-$R9_MESH_VENUE-star-a64"
elif [ "$R9_MESH_GUESTS" = 3 ]; then
    LABEL="mesh-three-vm-$R9_MESH_VENUE-a64"
elif [ "$R9_MESH_EXPECT" = refused ]; then
    LABEL="mesh-two-vm-$R9_MESH_VENUE-crl-a64"
elif [ -n "${R9_MESH_REKEY_AFTER:-}" ]; then
    LABEL="mesh-two-vm-$R9_MESH_VENUE-rekey-a64"
else
    LABEL="mesh-two-vm-$R9_MESH_VENUE-a64"
fi
[ "$RC_A" -eq 0 ] || err "$LABEL: Node A failed (capture: $A_LOG, driver: $R9_GATE_OUT/node-a.out)"
[ "$RC_B" -eq 0 ] || err "$LABEL: Node B failed (capture: $B_LOG, driver: $R9_GATE_OUT/node-b.out)"
[ "$RC_C" -eq 0 ] || err "$LABEL: Node C failed (capture: $C_LOG, driver: $R9_GATE_OUT/node-c.out)"
if [ -n "${R9_MESH_REKEY_AFTER:-}" ]; then
    grep -q "mesh: rekey server generation=" "$A_LOG" \
        || err "$LABEL: Node A never reported the server re-key generation"
fi
if [ "$R9_MESH_GUESTS" = 3 ]; then
    echo "== $LABEL PASS ($R9_MESH_VENUE) — captures retained at $A_LOG / $B_LOG / $C_LOG"
else
    echo "== $LABEL PASS ($R9_MESH_VENUE) — captures retained at $A_LOG / $B_LOG"
fi
exit 0
