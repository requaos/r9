#!/usr/bin/env bash
# nix/gates/std-r9-a64.sh — the aarch64 std gate (plan 09-14, STD-01,
# STD-04 and STD-07): programs written with ordinary Rust `std` run on
# r9, under two CPUs.
#
# The bootfs image (xtask/manifests/arm64/bootfs.toml) is the arm64
# tree's chain; its r9-built members are the std's examples, built first
# by the assembler (cargo xtask image).  gates/aarch64/std-r9.expect
# boots the composed image at -smp 2, sets the gate's venue (a ramfs on
# /tmp, the loopback medium and its addresses), and runs rhello, the std
# examples, Rust factotum and the raw programs, each its own PASS line.
#
# The std's own suite and upstream's own tests are the other gate's
# (nix/gates/std-suite-a64.sh, boot-r9-std-suite-a64).
#
# Env contract:
#   R9_HARVEY_DIR_ARM64 REQUIRED — the read-only arm64 tree.
#   R9_ROOT             the r9 checkout root (default $PWD).
#   R9_KERNEL_PKG       REQUIRED — the kernel-virt package store path.
#   R9_MKPAQFS          REQUIRED — the host mkpaqfs.
#   R9_GATE_OUT         output dir (default target/gates/std-r9-a64).
#   R9_STD_DRIVER       default $R9_ROOT/gates/aarch64/std-r9.expect.
#   R9_STD_LOG          the capture (default $R9_GATE_OUT/std-r9-a64.log).
#   R9_QEMU             default qemu-system-aarch64.
#   R9_ACCEL            auto (default) | hvf | kvm | tcg.
#   R9_SMP              the -smp CPU count (default 2).
#   R9_MEM              guest RAM (default 1024M).
#
# usage: nix run .#boot-r9-std-a64   (from the r9 repo root)

set -euo pipefail

HARVEY="${R9_HARVEY_DIR_ARM64:-}"
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/std-r9-a64}"

err() { echo "error: $*" >&2; exit 1; }

[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64 unset — run via the flake app (nix run .#boot-r9-std-a64), which exports the read-only arm64 tree"
[ -d "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64=$HARVEY: not a directory (unrealised store path?)"
[ -f "$HARVEY/HARVEY-TREE" ] \
	|| err "$HARVEY does not look like the flake-built Harvey tree (missing HARVEY-TREE)"

[ -f "$R9_ROOT/Cargo.toml" ] \
	|| err "R9_ROOT=$R9_ROOT is not an r9 checkout (missing Cargo.toml)"
[ -f "$R9_ROOT/xtask/manifests/arm64/bootfs.toml" ] \
	|| err "$R9_ROOT/xtask/manifests/arm64/bootfs.toml is missing"
R9_STD_DRIVER="${R9_STD_DRIVER:-$R9_ROOT/gates/aarch64/std-r9.expect}"
[ -f "$R9_STD_DRIVER" ] || err "R9_STD_DRIVER=$R9_STD_DRIVER: the std driver is missing"

[ -n "${R9_KERNEL_PKG:-}" ] || err "R9_KERNEL_PKG unset — run via the flake app (nix run .#boot-r9-std-a64)"
[ -d "$R9_KERNEL_PKG" ] || err "R9_KERNEL_PKG $R9_KERNEL_PKG: not a directory"
[ -n "${R9_MKPAQFS:-}" ] || err "R9_MKPAQFS unset — run via the flake app"
[ -f "$R9_MKPAQFS" ] && [ -x "$R9_MKPAQFS" ] \
	|| err "R9_MKPAQFS $R9_MKPAQFS: not an executable file"

R9_KERNEL="$R9_KERNEL_PKG/kernel-virt.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_PKG" -name 'kernel-virt.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-virt.elf not found under $R9_KERNEL_PKG"

R9_SMP="${R9_SMP:-2}"
R9_MEM="${R9_MEM:-1024M}"
export R9_SMP R9_MEM

R9_ACCEL="${R9_ACCEL:-auto}"
if [ "$R9_ACCEL" = "auto" ]; then
	R9_ACCEL=tcg
	if [ "$(uname -s)" = "Darwin" ] && [ "$(uname -m)" = "arm64" ] \
		&& qemu-system-aarch64 -accel help 2>/dev/null | grep -qx 'hvf'; then
		R9_ACCEL=hvf
	fi
fi
R9_MACHINE="virt,gic-version=3"
R9_DTB_NAME=virt-gicv3.dtb
case "$R9_ACCEL" in
	hvf|kvm) R9_CPU="${R9_CPU:-host}" ;;
	tcg) R9_CPU="${R9_CPU:-cortex-a72}" ;;
	*) err "R9_ACCEL=$R9_ACCEL: want auto|hvf|kvm|tcg" ;;
esac
export R9_ACCEL R9_CPU R9_MACHINE

R9_DTB_SRC="$R9_KERNEL_PKG/aarch64/lib/$R9_DTB_NAME"
if [ ! -f "$R9_DTB_SRC" ]; then
	R9_DTB_SRC=$(find "$R9_KERNEL_PKG" -name "$R9_DTB_NAME" -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_DTB_SRC" ] && [ -f "$R9_DTB_SRC" ] || err "$R9_DTB_NAME not found under $R9_KERNEL_PKG"

echo "== r9 tree:     $HARVEY"
echo "== r9 root:     $R9_ROOT"
echo "== gate output: $R9_GATE_OUT"
echo "== kernel:      $R9_KERNEL"
echo "== shape:       $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU mem=$R9_MEM"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/3: assembling image bootfs (cargo xtask image --arch aarch64 --image bootfs)"
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image bootfs ) \
	|| err "bootfs image assembly failed (the engine's diagnostics are above; tree: $HARVEY)"
R9_INITRD="$R9_ROOT/target/images/aarch64/bootfs.paq"
[ -s "$R9_INITRD" ] || err "$R9_INITRD missing/empty after assembly"
echo "== image ok: $R9_INITRD"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9a64std-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329  # invoked by the EXIT trap
cleanup() {
	status=$?
	pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
	rm -rf "$TMPD"
	exit "$status"
}
trap cleanup EXIT

DTB="$TMPD/virt-patched.dtb"
cp "$R9_DTB_SRC" "$DTB"
chmod u+w "$DTB"
SIZE=$(wc -c < "$R9_INITRD" | tr -d ' ')
START=$((0x48000000))
END=$((START + SIZE))
HI=$(printf '0x%x' $((START >> 32)))
LO=$(printf '0x%x' $((START & 0xffffffff)))
fdtput -t x "$DTB" /chosen linux,initrd-start "$HI" "$LO" \
	|| err "fdtput linux,initrd-start patch failed"
HI=$(printf '0x%x' $((END >> 32)))
LO=$(printf '0x%x' $((END & 0xffffffff)))
fdtput -t x "$DTB" /chosen linux,initrd-end "$HI" "$LO" \
	|| err "fdtput linux,initrd-end patch failed"
R9_DTB="$DTB"

R9_STD_LOG="${R9_STD_LOG:-$R9_GATE_OUT/std-r9-a64.log}"
R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"
rm -f "$R9_STD_LOG"

echo "== step 2/3: DTB patched at $DTB"
echo "== step 3/3: the std leg ($R9_STD_DRIVER)"
echo "== capture: $R9_STD_LOG"

export R9_KERNEL R9_DTB R9_INITRD R9_STD_LOG R9_QEMU

set +e
expect "$R9_STD_DRIVER"
RC=$?
set -e

if [ "$RC" -ne 0 ]; then
	err "std FAILED (the driver named the stage on stderr; capture: $R9_STD_LOG)"
fi
echo "== std PASS — capture retained at $R9_STD_LOG"
exit 0
