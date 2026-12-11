#!/usr/bin/env bash
# nix/gates/mesh-two-vm-l2-a64.sh — the certified two-guest mesh gate
# over a real layer-2 link (DIST-15 Part B, plan 06-08).
#
# Venues:
#   R9_MESH_VENUE=vmnet   socket_vmnet_client on the owner's bridge
#   R9_MESH_VENUE=stream  QEMU -netdev stream over a Unix socket (CI,
#                         no daemon, no root, no host bridge)
#
# Both guests use distinct MACs and link-local addresses; the path
# carries real Ethernet frames, not slirp.  Node A exports through
# factotum's proto=noise_ik RPC, Node B mounts the sealed tree and
# executes the remote ELF64.
#
# Env: R9_KERNEL_PKG, R9_HARVEY_DIR_ARM64, R9_MKPAQFS, R9_QEMU,
#      R9_MESH_VENUE, R9_ACCEL (hvf|tcg), R9_CPU,
#      R9_SOCKET_VMNET_CLIENT, R9_SOCKET_VMNET (vmnet),
#      R9_MESH_SOCK (stream), R9_GATE_OUT.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_MESH_VENUE="${R9_MESH_VENUE:-stream}"
R9_MESH_EXPECT="${R9_MESH_EXPECT:-mounted}"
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
    *) echo "error: R9_MESH_VENUE=$R9_MESH_VENUE: want vmnet|stream" >&2; exit 1 ;;
esac
HARVEY="${R9_HARVEY_DIR_ARM64:-}"
err() { echo "error: $*" >&2; exit 1; }
[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64 unset — run via the flake app"
[ -f "$HARVEY/HARVEY-TREE" ] || err "$HARVEY is not the flake's arm64 tree"
[ -n "${R9_KERNEL_PKG:-}" ] || err "R9_KERNEL_PKG unset"
[ -n "${R9_MKPAQFS:-}" ] || err "R9_MKPAQFS unset"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT is not an r9 checkout"

if [ "$R9_MESH_VENUE" = vmnet ]; then
    [ "$(uname -s)" = Darwin ] || err "the vmnet venue is macOS-only"
    R9_SOCKET_VMNET="${R9_SOCKET_VMNET:-/var/run/socket_vmnet}"
    R9_SOCKET_VMNET_CLIENT="${R9_SOCKET_VMNET_CLIENT:-socket_vmnet_client}"
    [ -S "$R9_SOCKET_VMNET" ] || err "no socket_vmnet daemon at $R9_SOCKET_VMNET — start it (sudo brew services start socket_vmnet, or the bridged-en0 launchd job)"
    command -v "$R9_SOCKET_VMNET_CLIENT" >/dev/null || err "$R9_SOCKET_VMNET_CLIENT not in PATH"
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

echo "== step 2/4: generating the mesh domain and both feeds"
DOMCTL_DIR="$R9_ROOT/sys/src/libstd_r9/examples/domctl"
[ -f "$DOMCTL_DIR/Cargo.toml" ] || err "domctl example missing"
( cd "$DOMCTL_DIR" && cargo build --quiet ) || err "host domctl build failed"
DOMCTL="$DOMCTL_DIR/target/debug/domctl"
[ -x "$DOMCTL" ] || err "$DOMCTL missing"
KEYS="$R9_GATE_OUT/keys"
rm -rf "$KEYS"
mkdir -p "$KEYS"
"$DOMCTL" init-ca dom=mesh kid=1 epoch=1 out="$KEYS" ca_key="$KEYS/ca.key" > "$KEYS/ca.out"
CA_LINE=$(grep '^key proto=mesh_ca ' "$KEYS/ca.out")
PSK=$(tr -d '\n' < "$KEYS/dom.psk")
AOUT=$("$DOMCTL" gen-node out="$KEYS/a.key")
APUB=$(printf '%s\n' "$AOUT" | sed -n 's/^pub=//p')
ANODE=$(printf '%s\n' "$AOUT" | sed -n 's/^node=//p')
BOUT=$("$DOMCTL" gen-node out="$KEYS/b.key")
BPUB=$(printf '%s\n' "$BOUT" | sed -n 's/^pub=//p')
BNODE=$(printf '%s\n' "$BOUT" | sed -n 's/^node=//p')
[ -n "$APUB" ] && [ -n "$ANODE" ] && [ -n "$BPUB" ] && [ -n "$BNODE" ] || err "gen-node failed"
A_SERIAL=1
B_SERIAL=2
AID=$("$DOMCTL" issue-cert dom=mesh ca_key="$KEYS/ca.key" kid=1 pub="$APUB" serial="$A_SERIAL" \
    out_dir="$KEYS/peers" priv_file="$KEYS/a.key" | grep '^key proto=mesh_id ' \
    | sed 's/ role=client / role=server /')
BID=$("$DOMCTL" issue-cert dom=mesh ca_key="$KEYS/ca.key" kid=1 pub="$BPUB" serial="$B_SERIAL" \
    out_dir="$KEYS/peers" priv_file="$KEYS/b.key" | grep '^key proto=mesh_id ')
[ -n "$AID" ] && [ -n "$BID" ] || err "issue-cert failed"
{
    echo "$CA_LINE"
    echo "$AID"
    echo "key proto=mesh_peer dom=mesh !psk=$PSK"
    if [ "${R9_MESH_REVOKE_B:-0}" = 1 ]; then
        echo "key proto=mesh_crl dom=mesh serials=$B_SERIAL floor=0"
    fi
} > "$KEYS/a.feed"
{
    echo "$CA_LINE"
    echo "$BID"
    echo "key proto=mesh_peer dom=mesh node=$ANODE rs=$APUB !psk=$PSK"
} > "$KEYS/b.feed"
printf 'node=%s\n' "$ANODE" > "$KEYS/a.node"

R9_RUN_TAG="mesh-${R9_MESH_VENUE}-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
    status=$?
    if [ -n "${A_PID:-}" ]; then
        kill "$A_PID" 2>/dev/null || true
    fi
    pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
    if [ "$R9_MESH_VENUE" = stream ]; then
        rm -f "$R9_MESH_SOCK"
    fi
    exit "$status"
}
trap cleanup EXIT

A_LOG="$R9_GATE_OUT/node-a.log"
B_LOG="$R9_GATE_OUT/node-b.log"
R9_READY="$R9_GATE_OUT/ready"
R9_STOP="$R9_GATE_OUT/stop"
rm -f "$A_LOG" "$B_LOG" "$R9_READY" "$R9_STOP"

echo "== step 3/4: Node A Noise exporter + Node B mount/exec ($R9_MESH_VENUE, $R9_ACCEL)"
export R9_KERNEL="$KERNEL" R9_DTB="$DTB" R9_INITRD="$INITRD"
export R9_QEMU R9_MACHINE="virt,gic-version=3" R9_CPU R9_ACCEL
export R9_MESH_VENUE R9_MESH_EXPECT R9_APPEND_A R9_APPEND_B
export R9_READY R9_STOP
export R9_NIC="virtio-net-pci-non-transitional"
export R9_IPCONFIG="/arm64/bin/hipconfig"
export R9_RAMFS="/arm64/bin/ramfs"
export R9_FACTOTUM="/arm64/bin/factotum"
export R9_BIN="/mnt/arm64/bin/rhello"
export R9_MOUNT="/mnt"
if [ "$R9_MESH_VENUE" = vmnet ]; then
    export R9_SOCKET_VMNET_CLIENT R9_SOCKET_VMNET
else
    export R9_MESH_SOCK
fi
export R9_A_FEED="$KEYS/a.feed" R9_B_FEED="$KEYS/b.feed" R9_A_NODE="$ANODE"
export R9_A_IP="169.254.9.1" R9_B_IP="169.254.9.2"
export R9_A_MAC="52:54:00:09:00:01" R9_B_MAC="52:54:00:09:00:02"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG"

echo "== step 4/4: the two-vm L2 driver"
expect "$R9_ROOT/gates/mesh/two-vm-l2-a.expect" > "$R9_GATE_OUT/node-a.out" 2>&1 &
A_PID=$!
waited=0
while [ ! -f "$R9_READY" ]; do
    if ! kill -0 "$A_PID" 2>/dev/null; then
        wait "$A_PID" 2>/dev/null || true
        err "Node A exited before it announced (capture: $A_LOG, driver: $R9_GATE_OUT/node-a.out)"
    fi
    sleep 1
    waited=$((waited + 1))
    [ "$waited" -lt 300 ] || err "Node A never announced (capture: $A_LOG)"
done
set +e
expect "$R9_ROOT/gates/mesh/two-vm-l2-b.expect" > "$R9_GATE_OUT/node-b.out" 2>&1
RC_B=$?
touch "$R9_STOP"
wait "$A_PID"
RC_A=$?
set -e
if [ "$R9_MESH_EXPECT" = refused ]; then
    LABEL="mesh-two-vm-$R9_MESH_VENUE-crl-a64"
elif [ -n "${R9_MESH_REKEY_AFTER:-}" ]; then
    LABEL="mesh-two-vm-$R9_MESH_VENUE-rekey-a64"
else
    LABEL="mesh-two-vm-$R9_MESH_VENUE-a64"
fi
[ "$RC_A" -eq 0 ] || err "$LABEL: Node A failed (capture: $A_LOG, driver: $R9_GATE_OUT/node-a.out)"
[ "$RC_B" -eq 0 ] || err "$LABEL: Node B failed (capture: $B_LOG, driver: $R9_GATE_OUT/node-b.out)"
if [ -n "${R9_MESH_REKEY_AFTER:-}" ]; then
    grep -q "mesh: rekey server generation=" "$A_LOG" \
        || err "$LABEL: Node A never reported the server re-key generation"
fi
echo "== $LABEL PASS ($R9_MESH_VENUE) — captures retained at $A_LOG / $B_LOG"
exit 0
