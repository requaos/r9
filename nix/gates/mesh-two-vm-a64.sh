#!/usr/bin/env bash
# nix/gates/mesh-two-vm-a64.sh — the unprivileged two-guest mesh gate on
# aarch64 (DIST-15 Part B, plan 06-08).
#
# Two QEMU virt guests on slirp (no root, no host bridge): Node A carries
# hostfwd host 19564 -> guest 564; Node B dials 10.0.2.2:19564, mounts
# the exported tree at /mnt and executes /mnt/arm64/bin/rhello.
#
# Env: R9_KERNEL_PKG, R9_HARVEY_DIR_ARM64, R9_MKPAQFS, R9_QEMU,
#      R9_ACCEL (hvf|tcg), R9_CPU, R9_GATE_OUT.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-two-vm-a64}"
HARVEY="${R9_HARVEY_DIR_ARM64:-}"
err() { echo "error: $*" >&2; exit 1; }
[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64 unset — run via the flake app"
[ -f "$HARVEY/HARVEY-TREE" ] || err "$HARVEY is not the flake's amd64 tree"
[ -n "${R9_KERNEL_PKG:-}" ] || err "R9_KERNEL_PKG unset"
[ -n "${R9_MKPAQFS:-}" ] || err "R9_MKPAQFS unset"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT is not an r9 checkout"
R9_ACCEL="${R9_ACCEL:-tcg}"
case "$R9_ACCEL" in
    hvf) R9_CPU="${R9_CPU:-host}" ;;
    tcg) R9_CPU="${R9_CPU:-cortex-a72}" ;;
    *) err "R9_ACCEL=$R9_ACCEL: want hvf|tcg" ;;
esac
R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/3: assembling image bootfs"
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

R9_RUN_TAG="mesh-a64-$$-$(date +%s)"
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

echo "== step 2/3: Node A exporter + Node B mount/exec (slirp, $R9_ACCEL)"
export R9_KERNEL="$KERNEL" R9_DTB="$DTB" R9_INITRD="$INITRD"
export R9_ISO=""
export R9_QEMU R9_MACHINE="virt,gic-version=3" R9_CPU R9_ACCEL
export R9_IPCONFIG="/arm64/bin/hipconfig"
export R9_BIN="/mnt/arm64/bin/rhello"
export R9_MOUNT="/mnt"
export R9_NIC="virtio-net-pci-non-transitional"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG"

echo "== step 3/3: the two-vm driver"
set +e
expect "$R9_ROOT/gates/mesh/two-vm-virtionet.expect"
RC=$?
set -e
[ "$RC" -eq 0 ] || err "mesh-two-vm-a64 FAILED (captures: $A_LOG $B_LOG)"
echo "== mesh-two-vm-a64 PASS — captures retained at $A_LOG / $B_LOG"
exit 0
