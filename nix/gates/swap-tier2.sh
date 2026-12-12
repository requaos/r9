#!/usr/bin/env bash
# nix/gates/swap-tier2.sh — the aarch64 authenticated Tier-2 swap gate
# (Phase 17, MEM-21/MEM-25).
#
# Boots virt at `-smp 2` with `palloc_max_frames=4096 zram=8M`, attaches a
# 128 MiB raw virtio-blk disk, and drives `/bin/swapstress tier2` through
# gates/aarch64/swap-tier2.expect.
# Last, after every swap reading, the driver runs plan 09-18's leg
# (STD-K06): /bin/elftest states the ELF64 image the kernel made of it, a
# fault's pc is named through the symbols with the built xtask, and 25
# patched copies of its own file are each refused by the kernel's words.
#
# usage: nix run .#boot-r9-swap-tier2   (from the r9 repo root)

set -euo pipefail

HARVEY="${R9_HARVEY_DIR_ARM64:-}"
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/swap-tier2}"

err() { echo "error: $*" >&2; exit 1; }

[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64 unset — run via nix run .#boot-r9-swap"
[ -d "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64=$HARVEY: not a directory"
[ -f "$HARVEY/HARVEY-TREE" ] || err "$HARVEY missing HARVEY-TREE"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_ROOT/xtask/manifests/arm64/swap.toml" ] || err "xtask/manifests/arm64/swap.toml missing"

R9_SMOKE_DRIVER="${R9_SMOKE_DRIVER:-$R9_ROOT/gates/aarch64/swap-tier2.expect}"
[ -f "$R9_SMOKE_DRIVER" ] || err "R9_SMOKE_DRIVER=$R9_SMOKE_DRIVER missing"

[ -n "${R9_KERNEL_PKG:-}" ] || err "R9_KERNEL_PKG unset"
[ -d "$R9_KERNEL_PKG" ] || err "R9_KERNEL_PKG not a directory"
[ -n "${R9_MKPAQFS:-}" ] && [ -x "$R9_MKPAQFS" ] || err "R9_MKPAQFS missing/not executable"

R9_KERNEL="$R9_KERNEL_PKG/kernel-virt.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_PKG" -name 'kernel-virt.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-virt.elf not found"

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
	hvf|kvm) R9_CPU=host ;;
	tcg) R9_CPU=cortex-a72 ;;
	*) err "R9_ACCEL=$R9_ACCEL: want auto|hvf|kvm|tcg" ;;
esac

R9_DTB_SRC="$R9_KERNEL_PKG/aarch64/lib/$R9_DTB_NAME"
if [ ! -f "$R9_DTB_SRC" ]; then
	R9_DTB_SRC=$(find "$R9_KERNEL_PKG" -name "$R9_DTB_NAME" -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_DTB_SRC" ] && [ -f "$R9_DTB_SRC" ] || err "$R9_DTB_NAME not found"

R9_MEM="${R9_MEM:-256M}"
R9_PALLOC_MAX_FRAMES="${R9_PALLOC_MAX_FRAMES:-4096}"
R9_ZRAM="${R9_ZRAM:-8M}"
export R9_MEM R9_PALLOC_MAX_FRAMES R9_ZRAM

echo "== r9 tree:     $HARVEY"
echo "== r9 root:     $R9_ROOT"
echo "== gate output: $R9_GATE_OUT"
echo "== kernel:      $R9_KERNEL"
echo "== shape:       $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU mem=$R9_MEM smp=2"
echo "== bootargs:    palloc_max_frames=$R9_PALLOC_MAX_FRAMES zram=$R9_ZRAM"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/3: assembling image swap (builds swapstress.elf for aarch64)"
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image swap ) \
	|| err "swap image assembly failed"
R9_INITRD="$R9_ROOT/target/images/aarch64/swap.paq"
[ -s "$R9_INITRD" ] || err "$R9_INITRD missing/empty"
echo "== image ok: $R9_INITRD"

# The symbolize leg's two inputs: the xtask step 1 just built, and the ELF
# it staged as /bin/elftest (the same bytes, so the same addresses).
R9_XTASK="${R9_XTASK:-$R9_ROOT/target/debug/xtask}"
R9_STD_ELF="${R9_STD_ELF:-$R9_ROOT/target/std/aarch64/elftest.elf}"
[ -x "$R9_XTASK" ] || err "R9_XTASK=$R9_XTASK is not executable (cargo xtask leaves the xtask binary there)"
[ -s "$R9_STD_ELF" ] || err "R9_STD_ELF=$R9_STD_ELF missing/empty after assembly (the swap manifest names it)"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9a64swap-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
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
fdtput -t x "$DTB" /chosen linux,initrd-start "$(printf '0x%x' $((START >> 32)))" "$(printf '0x%x' $((START & 0xffffffff)))"
fdtput -t x "$DTB" /chosen linux,initrd-end "$(printf '0x%x' $((END >> 32)))" "$(printf '0x%x' $((END & 0xffffffff)))"
fdtput -t x "$DTB" /memory@40000000 reg 0x0 0x40000000 0x0 0x10000000

R9_BOOTARGS="${R9_BOOTARGS:-palloc_max_frames=${R9_PALLOC_MAX_FRAMES} zram=${R9_ZRAM}}"
echo "   bootargs: /chosen/bootargs = '$R9_BOOTARGS'"
fdtput -t s "$DTB" /chosen bootargs "$R9_BOOTARGS"

R9_SWAP_DISK="$TMPD/swap-tier2.img"
truncate -s 128M "$R9_SWAP_DISK" || err "could not create $R9_SWAP_DISK"
export R9_SWAP_DISK
R9_SMOKE_LOG="${R9_SMOKE_LOG:-$R9_GATE_OUT/swap-tier2.log}"
R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"
rm -f "$R9_SMOKE_LOG"

echo "== step 2/3: DTB patched at $DTB"
echo "== step 3/3: swapstress tier2 ($R9_SMOKE_DRIVER)"
echo "== swap disk:   $R9_SWAP_DISK (128 MiB raw)"
echo "== capture: $R9_SMOKE_LOG"

R9_DTB="$DTB"
export R9_KERNEL R9_INITRD R9_DTB R9_SMOKE_LOG R9_QEMU
export R9_MACHINE R9_CPU R9_ACCEL R9_XTASK R9_STD_ELF

set +e
expect "$R9_SMOKE_DRIVER"
RC=$?
set -e

if [ "$RC" -ne 0 ]; then
	err "swap-tier2 FAILED (capture: $R9_SMOKE_LOG)"
fi
echo "== swap-tier2 PASS — capture retained at $R9_SMOKE_LOG"
exit 0
