#!/usr/bin/env bash
# nix/gates/mesh-two-vm-vmnet-a64.sh — the certified two-guest mesh gate
# on the owner's socket_vmnet bridge (DIST-15 Part B, plan 06-08).
#
# Both guests ride the host's vmnet bridge with distinct MACs and
# link-local addresses; the path carries real Ethernet frames, not slirp.
# Node A exports through factotum's proto=noise_ik RPC, Node B mounts the
# sealed tree and executes the remote ELF64.
#
# Requires a running socket_vmnet daemon (the owner starts it) and macOS.
#
# Env: R9_KERNEL_PKG, R9_HARVEY_DIR_ARM64, R9_MKPAQFS, R9_QEMU,
#      R9_ACCEL (hvf|tcg), R9_CPU, R9_SOCKET_VMNET_CLIENT,
#      R9_SOCKET_VMNET, R9_GATE_OUT.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-two-vm-vmnet-a64}"
HARVEY="${R9_HARVEY_DIR_ARM64:-}"
err() { echo "error: $*" >&2; exit 1; }
[ "$(uname -s)" = Darwin ] || err "the vmnet venue is macOS-only"
[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64 unset — run via the flake app"
[ -f "$HARVEY/HARVEY-TREE" ] || err "$HARVEY is not the flake's arm64 tree"
[ -n "${R9_KERNEL_PKG:-}" ] || err "R9_KERNEL_PKG unset"
[ -n "${R9_MKPAQFS:-}" ] || err "R9_MKPAQFS unset"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT is not an r9 checkout"

R9_SOCKET_VMNET="${R9_SOCKET_VMNET:-/var/run/socket_vmnet}"
R9_SOCKET_VMNET_CLIENT="${R9_SOCKET_VMNET_CLIENT:-socket_vmnet_client}"
[ -S "$R9_SOCKET_VMNET" ] || err "no socket_vmnet daemon at $R9_SOCKET_VMNET — start it (sudo brew services start socket_vmnet, or the bridged-en0 launchd job)"
command -v "$R9_SOCKET_VMNET_CLIENT" >/dev/null || err "$R9_SOCKET_VMNET_CLIENT not in PATH"
R9_ACCEL="${R9_ACCEL:-hvf}"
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
AID=$("$DOMCTL" issue-cert dom=mesh ca_key="$KEYS/ca.key" kid=1 pub="$APUB" serial=1 \
    out_dir="$KEYS/peers" priv_file="$KEYS/a.key" | grep '^key proto=mesh_id ' \
    | sed 's/ role=client / role=server /')
BID=$("$DOMCTL" issue-cert dom=mesh ca_key="$KEYS/ca.key" kid=1 pub="$BPUB" serial=2 \
    out_dir="$KEYS/peers" priv_file="$KEYS/b.key" | grep '^key proto=mesh_id ')
[ -n "$AID" ] && [ -n "$BID" ] || err "issue-cert failed"
{
    echo "$CA_LINE"
    echo "$AID"
    echo "key proto=mesh_peer dom=mesh !psk=$PSK"
} > "$KEYS/a.feed"
{
    echo "$CA_LINE"
    echo "$BID"
    echo "key proto=mesh_peer dom=mesh node=$ANODE rs=$APUB !psk=$PSK"
} > "$KEYS/b.feed"
printf 'node=%s\n' "$ANODE" > "$KEYS/a.node"

R9_RUN_TAG="mesh-vmnet-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
    status=$?
    pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
    exit "$status"
}
trap cleanup EXIT

A_LOG="$R9_GATE_OUT/node-a.log"
B_LOG="$R9_GATE_OUT/node-b.log"
rm -f "$A_LOG" "$B_LOG"

echo "== step 3/4: Node A Noise exporter + Node B mount/exec (vmnet bridge, $R9_ACCEL)"
export R9_KERNEL="$KERNEL" R9_DTB="$DTB" R9_INITRD="$INITRD"
export R9_QEMU R9_MACHINE="virt,gic-version=3" R9_CPU R9_ACCEL
export R9_NIC="virtio-net-pci-non-transitional"
export R9_IPCONFIG="/arm64/bin/hipconfig"
export R9_RAMFS="/arm64/bin/ramfs"
export R9_FACTOTUM="/arm64/bin/factotum"
export R9_BIN="/mnt/arm64/bin/rhello"
export R9_MOUNT="/mnt"
export R9_SOCKET_VMNET_CLIENT R9_SOCKET_VMNET
export R9_A_FEED="$KEYS/a.feed" R9_B_FEED="$KEYS/b.feed" R9_A_NODE="$ANODE"
export R9_A_IP="169.254.9.1" R9_B_IP="169.254.9.2"
export R9_A_MAC="52:54:00:09:00:01" R9_B_MAC="52:54:00:09:00:02"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG"

echo "== step 4/4: the two-vm vmnet driver"
set +e
expect "$R9_ROOT/gates/mesh/two-vm-vmnet.expect"
RC=$?
set -e
[ "$RC" -eq 0 ] || err "mesh-two-vm-vmnet-a64 FAILED (captures: $A_LOG $B_LOG)"
echo "== mesh-two-vm-vmnet-a64 PASS — captures retained at $A_LOG / $B_LOG"
exit 0
