#!/usr/bin/env bash
# nix/gates/swap-tier2-x64.sh — the x86_64 authenticated Tier-2 swap gate
# (Phase 17, MEM-21/MEM-25).
#
# Boots q35 at `-smp 2` with `palloc_max_frames=4096 zram=8M`, attaches a
# 128 MiB raw virtio-blk disk, and drives `/bin/swapstress tier2` through
# gates/x86_64/swap-tier2.expect.
#
# usage: nix run .#boot-r9-swap-tier2-x64   (from the r9 repo root)

set -euo pipefail

HARVEY="${R9_HARVEY_DIR_AMD64:-}"
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/swap-tier2-x64}"

err() { echo "error: $*" >&2; exit 1; }

[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64 unset — run via nix run .#boot-r9-swap-x64"
[ -d "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64=$HARVEY: not a directory"
[ -f "$HARVEY/HARVEY-TREE" ] || err "$HARVEY missing HARVEY-TREE"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_ROOT/xtask/manifests/amd64/chain.toml" ] || err "chain.toml missing"

R9_SMOKE_DRIVER="${R9_SMOKE_DRIVER:-$R9_ROOT/gates/x86_64/swap-tier2.expect}"
[ -f "$R9_SMOKE_DRIVER" ] || err "R9_SMOKE_DRIVER=$R9_SMOKE_DRIVER missing"

for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER R9_MKPAQFS; do
	[ -n "${!v:-}" ] || err "$v unset — run via nix run .#boot-r9-swap-x64"
done
[ -d "$R9_KERNEL_X64_PKG" ] || err "R9_KERNEL_X64_PKG not a directory"

R9_KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-x64.elf not found under $R9_KERNEL_X64_PKG"
[ -x "$R9_ISO_BUILDER" ] || err "R9_ISO_BUILDER not executable"
[ -x "$R9_MKPAQFS" ] || err "R9_MKPAQFS not executable"

R9_MEM="${R9_MEM:-256M}"
R9_PALLOC_MAX_FRAMES="${R9_PALLOC_MAX_FRAMES:-4096}"
R9_ZRAM="${R9_ZRAM:-8M}"
export R9_MEM R9_PALLOC_MAX_FRAMES R9_ZRAM

R9_ACCEL="${R9_ACCEL:-kvm}"
case "$R9_ACCEL" in
	kvm)
		[ -e /dev/kvm ] || err "/dev/kvm absent and R9_ACCEL=kvm — set R9_ACCEL=tcg explicitly"
		R9_CPU="${R9_CPU:-host}"
		;;
	tcg)
		R9_CPU="${R9_CPU:-qemu64}"
		;;
	*) err "R9_ACCEL=$R9_ACCEL: want kvm|tcg" ;;
esac

export KERNDATE="${KERNDATE:-$(date +%s)}"

echo "== r9 tree:      $HARVEY"
echo "== r9 root:      $R9_ROOT"
echo "== gate output:  $R9_GATE_OUT"
echo "== kernel:       $R9_KERNEL"
echo "== iso-builder:  $R9_ISO_BUILDER"
echo "== shape:        q35 accel=$R9_ACCEL cpu=$R9_CPU mem=$R9_MEM smp=2"
echo "== bootargs:     palloc_max_frames=$R9_PALLOC_MAX_FRAMES zram=$R9_ZRAM"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/3: assembling image chain (builds swapstress.elf)"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain ) \
	|| err "chain image assembly failed"
IMAGE_PAQ="$R9_ROOT/target/images/x86_64/chain.paq"
[ -s "$IMAGE_PAQ" ] || err "$IMAGE_PAQ missing/empty"
echo "== image ok: $IMAGE_PAQ"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9x64swap-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
	status=$?
	pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
	rm -rf "$TMPD"
	exit "$status"
}
trap cleanup EXIT

echo "== step 2/3: composing ISO (--append=\"palloc_max_frames=${R9_PALLOC_MAX_FRAMES} zram=${R9_ZRAM}\")"
"$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD" --append="palloc_max_frames=${R9_PALLOC_MAX_FRAMES} zram=${R9_ZRAM}" "$IMAGE_PAQ" bootfs.paq \
	|| err "iso-builder failed"
R9_ISO="$TMPD/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty"

R9_SWAP_DISK="$TMPD/swap-tier2.img"
truncate -s 128M "$R9_SWAP_DISK" || err "could not create $R9_SWAP_DISK"
export R9_SWAP_DISK
R9_SMOKE_LOG="${R9_SMOKE_LOG:-$R9_GATE_OUT/swap-tier2-x64.log}"
R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"
rm -f "$R9_SMOKE_LOG"

echo "== step 3/3: swapstress tier2 ($R9_SMOKE_DRIVER)"
echo "== swap disk:   $R9_SWAP_DISK (128 MiB raw)"
echo "== capture: $R9_SMOKE_LOG"

export R9_ISO R9_SMOKE_LOG R9_QEMU
export R9_MACHINE=q35 R9_CPU R9_ACCEL

set +e
expect "$R9_SMOKE_DRIVER"
RC=$?
set -e

if [ "$RC" -ne 0 ]; then
	err "swap-tier2-x64 FAILED (capture: $R9_SMOKE_LOG)"
fi
echo "== swap-tier2-x64 PASS — capture retained at $R9_SMOKE_LOG"
exit 0
