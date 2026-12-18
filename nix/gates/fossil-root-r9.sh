#!/usr/bin/env bash
# Live two-boot arm64 Fossil root gate (STOR-13).
#
# Boots the minimal boot-fossil initrd with a Fossil image on modern
# virtio-blk (#S/sdF0/data) TWICE, killing QEMU outright between boots,
# and drives gates/aarch64/fossil-root-r9.expect.  The initrd holds only
# boot/fossilsrv/paqfs, so reaching rc proves /arm64/init and /bin/rc came
# from Fossil; boot 2 reads back the file written and snapshotted in boot 1.
#
# The run directory (images, models and patched dtb) is kept when the gate
# fails and removed when it passes; the two captures stay in the gate's
# output directory either way.
#
# Env contract:
#   R9_KERNEL_PKG       kernel-virt package (default: nix build .#kernel-virt).
#   R9_GATE_OUT         default <root>/target/gates/fossil-root-r9.
#   R9_MEM              default 1024M.
#   R9_ACCEL            auto (hvf on darwin-arm64, else tcg), kvm, or tcg.
#   R9_GICV2=1          the v1.0 reference shape.
#   R9_FOSSIL_DISK_INDEX  default 1: attach an R9VIDX01 index at #S/sdF1/data.
#   R9_FOSSIL_INDEX_MIB   default 8: size of the isect.img index device.
#   R9_FOSSIL_BUDGET_MIB  default 36: #e/fossilbudget in dual-disk mode.
#
# usage: nix develop -c nix/gates/fossil-root-r9.sh   (from the r9 repo root)

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/fossil-root-r9}"

err() { echo "error: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_ROOT/xtask/manifests/arm64/bootfs.toml" ] || err "bootfs.toml missing"
[ -f "$R9_ROOT/xtask/manifests/arm64/boot-fossil.toml" ] || err "boot-fossil.toml missing"

R9_SMOKE_DRIVER="${R9_SMOKE_DRIVER:-$R9_ROOT/gates/aarch64/fossil-root-r9.expect}"
[ -f "$R9_SMOKE_DRIVER" ] || err "R9_SMOKE_DRIVER=$R9_SMOKE_DRIVER missing"

if [ -z "${R9_KERNEL_PKG:-}" ]; then
	command -v nix >/dev/null 2>&1 \
		|| err "R9_KERNEL_PKG unset and nix unavailable — run via nix develop or nix run .#boot-r9-fossil-root"
	echo "== resolving R9_KERNEL_PKG (nix build .#kernel-virt)"
	R9_KERNEL_PKG=$( cd "$R9_ROOT" && nix build --no-link --print-out-paths .#kernel-virt ) \
		|| err "nix build .#kernel-virt failed"
fi
[ -d "$R9_KERNEL_PKG" ] || err "R9_KERNEL_PKG $R9_KERNEL_PKG: not a directory"

R9_KERNEL="$R9_KERNEL_PKG/kernel-virt.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_PKG" -name 'kernel-virt.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-virt.elf not found under $R9_KERNEL_PKG"

R9_MEM="${R9_MEM:-1024M}"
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

if [ "${R9_GICV2:-0}" = "1" ]; then
	R9_ACCEL=tcg
	R9_MACHINE="virt,gic-version=2"
	R9_CPU=cortex-a72
	R9_DTB_NAME=virt-gicv2.dtb
else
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
fi
if [ "$R9_ACCEL" = "kvm" ]; then
	[ -e /dev/kvm ] || err "/dev/kvm absent and R9_ACCEL=kvm — set R9_ACCEL=tcg explicitly"
fi

R9_DTB_SRC="$R9_KERNEL_PKG/aarch64/lib/$R9_DTB_NAME"
if [ ! -f "$R9_DTB_SRC" ]; then
	R9_DTB_SRC=$(find "$R9_KERNEL_PKG" -name "$R9_DTB_NAME" -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_DTB_SRC" ] && [ -f "$R9_DTB_SRC" ] || err "$R9_DTB_NAME not found under $R9_KERNEL_PKG"

echo "== r9 root:     $R9_ROOT"
echo "== gate output: $R9_GATE_OUT"
echo "== kernel:      $R9_KERNEL"
echo "== dtb:         $R9_DTB_SRC"
echo "== shape:       $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU mem=$R9_MEM smp=2"
if [ "$R9_FOSSIL_DISK_INDEX" = "1" ]; then
	echo "== disks:       128 MiB Fossil image at slot 3 (#S/sdF0/data) + ${R9_FOSSIL_INDEX_MIB} MiB R9VIDX01 index at slot 4 (#S/sdF1/data) — budget ${R9_FOSSIL_BUDGET_MIB} MiB"
else
	echo "== disks:       one 128 MiB Fossil image — virtio-blk-pci-non-transitional at slot 3 (#S/sdF0/data)"
fi
echo "== initrd:      boot-fossil.paq (boot, fossilsrv, paqfs only)"
echo "== boots:       2 over one Fossil image, QEMU killed outright after each"

mkdir -p "$R9_GATE_OUT"

echo "== step 1/6: assembling bootfs and boot-fossil images (cargo xtask image)"
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image bootfs ) \
	|| err "bootfs image assembly failed (the engine's diagnostics are above)"
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image boot-fossil ) \
	|| err "boot-fossil image assembly failed (the engine's diagnostics are above)"
R9_STAGE="$R9_ROOT/target/images/aarch64/bootfs.stage"
[ -d "$R9_STAGE" ] || err "$R9_STAGE missing after assembly"
R9_INITRD="$R9_ROOT/target/images/aarch64/boot-fossil.paq"
[ -s "$R9_INITRD" ] || err "$R9_INITRD missing/empty after assembly"
echo "== stage ok: $R9_STAGE"
echo "== initrd ok: $R9_INITRD"

echo "== step 2/6: building tools/mkfossil"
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
R9_RUN_TAG="r9fossil-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
	status=$?
	pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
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
	echo "== step 3/6: packing bootfs.stage into 128 MiB fossil.img + ${R9_FOSSIL_INDEX_MIB} MiB isect.img with --verify"
	"$MKFOSSIL" --from "$R9_STAGE" --out "$R9_FOSSIL_IMG" --size-mib 128 \
		--index-out "$R9_FOSSIL_INDEX_IMG" --index-mib "$R9_FOSSIL_INDEX_MIB" --verify \
		|| err "mkfossil pack/verify failed"
	[ -s "$R9_FOSSIL_IMG" ] || err "$R9_FOSSIL_IMG missing/empty"
	[ -s "$R9_FOSSIL_INDEX_IMG" ] || err "$R9_FOSSIL_INDEX_IMG missing/empty"
	[ "$(head -c 8 "$R9_FOSSIL_INDEX_IMG")" = "R9VIDX01" ] \
		|| err "$R9_FOSSIL_INDEX_IMG does not start with R9VIDX01"
else
	echo "== step 3/6: packing bootfs.stage into 128 MiB fossil.img with --verify"
	"$MKFOSSIL" --from "$R9_STAGE" --out "$R9_FOSSIL_IMG" --size-mib 128 --verify \
		|| err "mkfossil pack/verify failed"
	[ -s "$R9_FOSSIL_IMG" ] || err "$R9_FOSSIL_IMG missing/empty"
fi

echo "== step 4/6: patching the dtb (initrd cells and bootargs)"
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
# boot(8) selects Fossil from #e/bootargs and derives /arm64/init -t.
# Do NOT pass init=/boot/boot: boot(8) already starts from the initrd's
# /boot/boot, and #e/init=/boot/boot would re-exec it from the mounted
# Fossil root forever.
echo "   bootargs: /chosen/bootargs = '$R9_FOSSIL_BOOTARGS'"
fdtput -t s "$DTB" /chosen bootargs "$R9_FOSSIL_BOOTARGS" \
	|| err "fdtput bootargs patch failed"

export R9_KERNEL R9_INITRD R9_DTB="$DTB"
export R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"
export R9_MACHINE R9_CPU R9_ACCEL
export R9_FOSSIL_DISK="$R9_FOSSIL_IMG"
export R9_FOSSIL_DISK_INDEX R9_FOSSIL_INDEX_DISK="$R9_FOSSIL_INDEX_IMG"

for boot in 1 2; do
	if [ "$boot" = 1 ]; then
		echo "== step 5/6: boot 1 — write + snapshot + hard kill ($R9_SMOKE_DRIVER)"
	else
		echo "== step 6/6: boot 2 — close the same Fossil image, verify persistence + second write"
	fi
	R9_SMOKE_LOG="$R9_GATE_OUT/fossil-root-r9-boot$boot.log"
	rm -f "$R9_SMOKE_LOG"
	export R9_SMOKE_LOG R9_FOSSIL_BOOT=$boot
	echo "== capture: $R9_SMOKE_LOG"

	set +e
	expect "$R9_SMOKE_DRIVER"
	RC=$?
	set -e

	if [ "$RC" -ne 0 ]; then
		err "fossil-root-r9 FAILED at boot $boot (capture: $R9_SMOKE_LOG, run directory: $TMPD)"
	fi
done

echo "== fossil-root-r9 PASS — captures: $R9_GATE_OUT/fossil-root-r9-boot1.log, $R9_GATE_OUT/fossil-root-r9-boot2.log"
echo "FOSSIL-ROOT-PASS"
exit 0
