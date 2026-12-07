#!/usr/bin/env bash
# nix/gates/sd-r9-x64.sh — the x86_64 virtio-blk persistence gate (Phase
# 13, plan 13-01, STOR-14).
#
# Boots q35 at `-smp 2` TWICE over one ISO and one pair of 64 MiB disk
# images — the first disk the transitional virtio-blk-pci (1af4:1001),
# the second the modern-only (1af4:1042) — with QEMU killed outright
# after each boot, and drives /bin/sdtest through
# gates/x86_64/sd-r9.expect.  The driver writes the host's pattern into
# the first disk before boot 1, and after each boot builds its own model
# of each disk and compares byte for byte: a write the guest saw complete
# is on the disk, and a boot that writes nothing changes nothing.
#
# The run directory (the two images, their models and both captures) is
# kept when the gate fails and removed when it passes.
#
# usage: nix run .#boot-r9-sd-x64   (from the r9 repo root)

set -euo pipefail

HARVEY="${R9_HARVEY_DIR_AMD64:-}"
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/sd-r9-x64}"

err() { echo "error: $*" >&2; exit 1; }

[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64 unset — run via nix run .#boot-r9-sd-x64"
[ -d "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64=$HARVEY: not a directory"
[ -f "$HARVEY/HARVEY-TREE" ] || err "$HARVEY missing HARVEY-TREE"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_ROOT/xtask/manifests/amd64/chain.toml" ] || err "chain.toml missing"

R9_SMOKE_DRIVER="${R9_SMOKE_DRIVER:-$R9_ROOT/gates/x86_64/sd-r9.expect}"
[ -f "$R9_SMOKE_DRIVER" ] || err "R9_SMOKE_DRIVER=$R9_SMOKE_DRIVER missing"

for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER R9_MKPAQFS; do
	[ -n "${!v:-}" ] || err "$v unset — run via nix run .#boot-r9-sd-x64"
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
R9_ISO_APPEND="${R9_ISO_APPEND:-}"
R9_SD_REQUIRE="${R9_SD_REQUIRE:-}"
export R9_MEM R9_SD_REQUIRE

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
echo "== disks:        two of 64 MiB — virtio-blk-pci at slot 3, virtio-blk-pci-non-transitional at slot 4"
echo "== boots:        2 over one pair of images, QEMU killed outright after each"
if [ -n "$R9_ISO_APPEND" ]; then
	echo "== bootargs:     $R9_ISO_APPEND"
fi

mkdir -p "$R9_GATE_OUT"
echo "== step 1/4: assembling image chain (builds sdtest)"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain ) \
	|| err "chain image assembly failed"
IMAGE_PAQ="$R9_ROOT/target/images/x86_64/chain.paq"
[ -s "$IMAGE_PAQ" ] || err "$IMAGE_PAQ missing/empty"
echo "== image ok: $IMAGE_PAQ"

# The run directory stays when the gate fails: the images, their models
# and both captures are what a red is read from.
TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9x64sd-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
	status=$?
	pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
	if [ "$status" -eq 0 ]; then
		rm -rf "$TMPD"
	else
		echo "== run directory kept: $TMPD" >&2
	fi
	exit "$status"
}
trap cleanup EXIT

echo "== step 2/4: composing ISO"
append_arg=()
if [ -n "$R9_ISO_APPEND" ]; then
	append_arg=(--append="$R9_ISO_APPEND")
fi
"$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD" "${append_arg[@]}" "$IMAGE_PAQ" bootfs.paq \
	|| err "iso-builder failed"
R9_ISO="$TMPD/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty"

export R9_ISO R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"
export R9_MACHINE=q35 R9_CPU R9_ACCEL
export R9_SD_DISK0="$TMPD/disk0.img" R9_SD_DISK1="$TMPD/disk1.img"

for boot in 1 2; do
	if [ "$boot" = 1 ]; then
		echo "== step 3/4: boot 1 — the host's pattern, the writes, the partition verbs ($R9_SMOKE_DRIVER)"
	else
		echo "== step 4/4: boot 2 — the same images, nothing written, everything read back"
	fi
	R9_SMOKE_LOG="$R9_GATE_OUT/sd-r9-x64-boot$boot.log"
	rm -f "$R9_SMOKE_LOG"
	export R9_SMOKE_LOG R9_SD_BOOT=$boot
	echo "== capture: $R9_SMOKE_LOG"

	set +e
	expect "$R9_SMOKE_DRIVER"
	RC=$?
	set -e

	if [ "$RC" -ne 0 ]; then
		err "sd-r9-x64 FAILED at boot $boot (capture: $R9_SMOKE_LOG, run directory: $TMPD)"
	fi
done

echo "== sd-r9-x64 PASS — captures: $R9_GATE_OUT/sd-r9-x64-boot1.log, $R9_GATE_OUT/sd-r9-x64-boot2.log"
exit 0
