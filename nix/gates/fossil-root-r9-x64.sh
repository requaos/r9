#!/usr/bin/env bash
# Live two-boot x86_64 Fossil root gate (STOR-13), BIOS and OVMF UEFI.
#
# Boots q35 TWICE over one ISO built from the minimal boot-fossil initrd
# and one 128 MiB Fossil image packed (--verify) from chain.stage, with
# QEMU killed outright after each boot, driving
# gates/x86_64/fossil-root-r9.expect.  R9_UEFI=1 adds the ISO's EFI boot
# entry; R9_QEMU_ARGV="-bios ${OVMF.fd}" runs the same gate under OVMF
# UEFI.  R9_MEM=8G runs the high-frames shape.  R9_FOSSIL_DISK_INDEX=1
# (the default) also attaches the R9VIDX01 index at #S/sdF1/data and boots
# with fossil!#S/sdF0/data!#S/sdF1/data and a tight fossilbudget.
#
# The run directory (image, patched ISO, capture at the end) is kept when
# the gate fails and removed when it passes; the two captures stay in the
# gate's output directory either way.
#
# usage: nix/gates/fossil-root-r9-x64.sh   (from the r9 repo root)

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/fossil-root-r9-x64}"

err() { echo "error: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_ROOT/xtask/manifests/amd64/chain.toml" ] || err "chain.toml missing"
[ -f "$R9_ROOT/xtask/manifests/amd64/boot-fossil.toml" ] || err "boot-fossil.toml missing"

R9_SMOKE_DRIVER="${R9_SMOKE_DRIVER:-$R9_ROOT/gates/x86_64/fossil-root-r9.expect}"
[ -f "$R9_SMOKE_DRIVER" ] || err "R9_SMOKE_DRIVER=$R9_SMOKE_DRIVER missing"

if [ -z "${R9_KERNEL_X64_PKG:-}" ]; then
	command -v nix >/dev/null 2>&1 \
		|| err "R9_KERNEL_X64_PKG unset and nix unavailable — run via nix run .#boot-r9-fossil-root-x64"
	echo "== resolving R9_KERNEL_X64_PKG (nix build .#kernel-x64)"
	R9_KERNEL_X64_PKG=$( cd "$R9_ROOT" && nix build --no-link --print-out-paths .#kernel-x64 ) \
		|| err "nix build .#kernel-x64 failed"
fi
[ -d "$R9_KERNEL_X64_PKG" ] || err "R9_KERNEL_X64_PKG not a directory"

R9_KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-x64.elf not found under $R9_KERNEL_X64_PKG"

if [ -z "${R9_ISO_BUILDER:-}" ]; then
	command -v nix >/dev/null 2>&1 \
		|| err "R9_ISO_BUILDER unset and nix unavailable — run via nix run .#boot-r9-fossil-root-x64"
	echo "== resolving R9_ISO_BUILDER (nix build .#iso-builder)"
	_iso_pkg=$( cd "$R9_ROOT" && nix build --no-link --print-out-paths .#iso-builder ) \
		|| err "nix build .#iso-builder failed"
	R9_ISO_BUILDER="$_iso_pkg/bin/r9-iso-builder"
fi
[ -x "$R9_ISO_BUILDER" ] || err "R9_ISO_BUILDER not executable"

R9_MEM="${R9_MEM:-512M}"
export R9_MEM

R9_FOSSIL_DISK_INDEX="${R9_FOSSIL_DISK_INDEX:-1}"
case "$R9_FOSSIL_DISK_INDEX" in
	0|1) ;;
	*) err "R9_FOSSIL_DISK_INDEX=$R9_FOSSIL_DISK_INDEX: want 0|1" ;;
esac
R9_FOSSIL_INDEX_MIB="${R9_FOSSIL_INDEX_MIB:-8}"
R9_FOSSIL_BUDGET_MIB="${R9_FOSSIL_BUDGET_MIB:-36}"
if [ "$R9_FOSSIL_DISK_INDEX" = "1" ]; then
	R9_FOSSIL_BOOTARGS="${R9_FOSSIL_BOOTARGS:-bootargs=fossil!#S/sdF0/data!#S/sdF1/data fossilbudget=${R9_FOSSIL_BUDGET_MIB} debug=proc}"
else
	R9_FOSSIL_BOOTARGS="${R9_FOSSIL_BOOTARGS:-bootargs=fossil!#S/sdF0/data debug=proc}"
fi
R9_ISO_APPEND="${R9_FOSSIL_BOOTARGS}${R9_ISO_APPEND:+ $R9_ISO_APPEND}"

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

echo "== r9 root:      $R9_ROOT"
echo "== gate output:  $R9_GATE_OUT"
echo "== kernel:       $R9_KERNEL"
echo "== iso-builder:  $R9_ISO_BUILDER"
echo "== shape:        q35 accel=$R9_ACCEL cpu=$R9_CPU mem=$R9_MEM smp=2"
if [ "$R9_FOSSIL_DISK_INDEX" = "1" ]; then
	echo "== disks:        128 MiB Fossil image at slot 3 (#S/sdF0/data) + ${R9_FOSSIL_INDEX_MIB} MiB R9VIDX01 index at slot 4 (#S/sdF1/data) — budget ${R9_FOSSIL_BUDGET_MIB} MiB"
else
	echo "== disks:        one 128 MiB Fossil image — virtio-blk-pci-non-transitional at slot 3 (#S/sdF0/data)"
fi
echo "== initrd:       boot-fossil.paq (boot, fossilsrv, paqfs only)"
echo "== boots:        2 over one Fossil image, QEMU killed outright after each"
echo "== bootargs:     $R9_ISO_APPEND"
if [ "${R9_UEFI:-0}" != "0" ]; then
	echo "== uefi:         ISO carries the EFI boot entry"
fi
if [ -n "${R9_QEMU_ARGV:-}" ]; then
	echo "== qemu argv:    $R9_QEMU_ARGV"
fi

mkdir -p "$R9_GATE_OUT"

echo "== step 1/7: assembling chain and boot-fossil images (cargo xtask image)"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain ) \
	|| err "chain image assembly failed"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image boot-fossil ) \
	|| err "boot-fossil image assembly failed"
R9_STAGE="$R9_ROOT/target/images/x86_64/chain.stage"
[ -d "$R9_STAGE" ] || err "$R9_STAGE missing after assembly"
R9_INITRD="$R9_ROOT/target/images/x86_64/boot-fossil.paq"
[ -s "$R9_INITRD" ] || err "$R9_INITRD missing/empty after assembly"
echo "== stage ok: $R9_STAGE"
echo "== initrd ok: $R9_INITRD"

echo "== step 2/7: building tools/mkfossil"
( cd "$R9_ROOT" && cargo build --manifest-path tools/mkfossil/Cargo.toml ) \
	|| err "mkfossil build failed"
if [ -n "${CARGO_TARGET_DIR:-}" ]; then
	MKFOSSIL="$CARGO_TARGET_DIR/debug/mkfossil"
else
	MKFOSSIL="$R9_ROOT/tools/mkfossil/target/debug/mkfossil"
fi
[ -x "$MKFOSSIL" ] || err "mkfossil not found at $MKFOSSIL"
echo "== mkfossil: $MKFOSSIL"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9x64fossil-$$-$(date +%s)"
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

R9_FOSSIL_IMG="$TMPD/fossil.img"
R9_FOSSIL_INDEX_IMG="$TMPD/isect.img"
if [ "$R9_FOSSIL_DISK_INDEX" = "1" ]; then
	echo "== step 3/7: packing chain.stage into 128 MiB fossil.img + ${R9_FOSSIL_INDEX_MIB} MiB isect.img with --verify"
	"$MKFOSSIL" --from "$R9_STAGE" --out "$R9_FOSSIL_IMG" --size-mib 128 \
		--index-out "$R9_FOSSIL_INDEX_IMG" --index-mib "$R9_FOSSIL_INDEX_MIB" --verify \
		|| err "mkfossil pack/verify failed"
	[ -s "$R9_FOSSIL_IMG" ] || err "$R9_FOSSIL_IMG missing/empty"
	[ -s "$R9_FOSSIL_INDEX_IMG" ] || err "$R9_FOSSIL_INDEX_IMG missing/empty"
	[ "$(head -c 8 "$R9_FOSSIL_INDEX_IMG")" = "R9VIDX01" ] \
		|| err "$R9_FOSSIL_INDEX_IMG does not start with R9VIDX01"
else
	echo "== step 3/7: packing chain.stage into 128 MiB fossil.img with --verify"
	"$MKFOSSIL" --from "$R9_STAGE" --out "$R9_FOSSIL_IMG" --size-mib 128 --verify \
		|| err "mkfossil pack/verify failed"
	[ -s "$R9_FOSSIL_IMG" ] || err "$R9_FOSSIL_IMG missing/empty"
fi

echo "== step 4/7: composing ISO from boot-fossil.paq"
append_arg=(--append="$R9_ISO_APPEND")
if [ "${R9_UEFI:-0}" != "0" ]; then
	append_arg+=(--efi)
fi
"$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD" "${append_arg[@]}" "$R9_INITRD" bootfs.paq \
	|| err "iso-builder failed"
R9_ISO="$TMPD/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty"

export R9_ISO R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"
export R9_MACHINE=q35 R9_CPU R9_ACCEL
export R9_FOSSIL_DISK="$R9_FOSSIL_IMG"
export R9_FOSSIL_DISK_INDEX R9_FOSSIL_INDEX_DISK="$R9_FOSSIL_INDEX_IMG"
if [ -n "${R9_QEMU_ARGV:-}" ]; then
	export R9_QEMU_ARGV
fi

for boot in 1 2; do
	if [ "$boot" = 1 ]; then
		echo "== step 5/7: boot 1 — write + snapshot + hard kill ($R9_SMOKE_DRIVER)"
	else
		echo "== step 6/7: boot 2 — close the same Fossil image, verify persistence + second write"
	fi
	R9_SMOKE_LOG="$R9_GATE_OUT/fossil-root-r9-x64-boot$boot.log"
	rm -f "$R9_SMOKE_LOG"
	export R9_SMOKE_LOG R9_FOSSIL_BOOT=$boot
	echo "== capture: $R9_SMOKE_LOG"

	set +e
	expect "$R9_SMOKE_DRIVER"
	RC=$?
	set -e

	if [ "$RC" -ne 0 ]; then
		err "fossil-root-r9-x64 FAILED at boot $boot (capture: $R9_SMOKE_LOG, run directory: $TMPD)"
	fi
done

echo "== fossil-root-r9-x64 PASS — captures: $R9_GATE_OUT/fossil-root-r9-x64-boot1.log, $R9_GATE_OUT/fossil-root-r9-x64-boot2.log"
echo "FOSSIL-ROOT-PASS"
exit 0
