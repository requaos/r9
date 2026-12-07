#!/usr/bin/env bash
# nix/gates/sd-r9.sh — the aarch64 virtio-blk persistence gate (Phase 13,
# plan 13-01, STOR-14): the x86_64 gate's (nix/gates/sd-r9-x64.sh) shape
# on qemu's virt machine, over the real Harvey aarch64 boot chain.
#
# Boots the virt machine at `-smp 2` TWICE over one pair of 64 MiB disk
# images — the first disk the transitional virtio-blk-pci (1af4:1001),
# the second the modern-only (1af4:1042) — with QEMU killed outright
# after each boot, and drives the boot chain's own rc shell through
# gates/aarch64/sd-r9.expect.  (The r9 std is not built for aarch64
# before plan 09-14, so the guest's legs are Plan 9's own tools — bind,
# ls, cat, echo, dd, md5sum — and the host's model and its byte-for-byte
# comparison are the x86_64 gate's.)  After each boot the driver builds
# its own model of each disk and compares: a write the guest saw complete
# is on the disk, and a boot that writes nothing changes nothing.
#
# The run directory (the two images, their models and the patched dtb) is
# kept when the gate fails and removed when it passes; the two captures
# are in the gate's output directory and stay either way.
#
# Env contract (the flake app nix run .#boot-r9-sd sets it):
#   R9_HARVEY_DIR_ARM64 REQUIRED — the read-only arm64 tree.
#   R9_KERNEL_PKG       REQUIRED — the r9 kernel-virt package (the
#                      virtshell profile: it declares the `sd` device).
#   R9_MKPAQFS          REQUIRED — the host mkpaqfs.
#   R9_GATE_OUT         default <root>/target/gates/sd-r9 — the captures.
#   R9_MEM              default 1024M.
#   R9_SD_REQUIRE       optional — `|`-separated regexps the capture must
#                      match (the driver's own contract).
#   R9_ACCEL            auto (TCG on a non-darwin-arm64 host), kvm, or tcg;
#                      R9_GICV2=1 the v1.0 reference shape (smoke-r9-net.sh).
#
# usage: nix run .#boot-r9-sd   (from the r9 repo root)

set -euo pipefail

HARVEY="${R9_HARVEY_DIR_ARM64:-}"
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/sd-r9}"

err() { echo "error: $*" >&2; exit 1; }

[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64 unset — run via nix run .#boot-r9-sd"
[ -d "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64=$HARVEY: not a directory (unrealised store path?)"
[ -f "$HARVEY/HARVEY-TREE" ] || err "$HARVEY does not look like the flake-built Harvey tree (missing HARVEY-TREE)"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_ROOT/xtask/manifests/arm64/bootfs.toml" ] || err "bootfs.toml missing"

R9_SMOKE_DRIVER="${R9_SMOKE_DRIVER:-$R9_ROOT/gates/aarch64/sd-r9.expect}"
[ -f "$R9_SMOKE_DRIVER" ] || err "R9_SMOKE_DRIVER=$R9_SMOKE_DRIVER missing"

for v in R9_KERNEL_PKG R9_MKPAQFS; do
	[ -n "${!v:-}" ] || err "$v unset — run via nix run .#boot-r9-sd"
done
[ -d "$R9_KERNEL_PKG" ] || err "R9_KERNEL_PKG $R9_KERNEL_PKG: not a directory"
[ -x "$R9_MKPAQFS" ] || err "R9_MKPAQFS $R9_MKPAQFS: not an executable file (want <pkg>/bin/mkpaqfs)"

R9_KERNEL="$R9_KERNEL_PKG/kernel-virt.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_PKG" -name 'kernel-virt.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-virt.elf not found under $R9_KERNEL_PKG"

R9_MEM="${R9_MEM:-1024M}"
R9_SD_REQUIRE="${R9_SD_REQUIRE:-}"
export R9_MEM R9_SD_REQUIRE

# The machine, as smoke-r9-net.sh picks it: gicv3 everywhere; accel
# prefers hvf on darwin-aarch64 and falls back to TCG.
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

echo "== r9 tree:     $HARVEY"
echo "== r9 root:     $R9_ROOT"
echo "== gate output: $R9_GATE_OUT"
echo "== kernel:      $R9_KERNEL"
echo "== dtb:         $R9_DTB_SRC"
echo "== shape:       $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU mem=$R9_MEM smp=2"
echo "== disks:       two of 64 MiB — virtio-blk-pci at slot 3, virtio-blk-pci-non-transitional at slot 4"
echo "== boots:       2 over one pair of images, QEMU killed outright after each"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/4: assembling image bootfs (cargo xtask image --arch aarch64 --image bootfs)"
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image bootfs ) \
	|| err "bootfs image assembly failed (the engine's diagnostics are above; tree: $HARVEY)"
R9_INITRD="$R9_ROOT/target/images/aarch64/bootfs.paq"
[ -s "$R9_INITRD" ] || err "$R9_INITRD missing/empty after assembly (the bootfs manifest bakes it)"
echo "== image ok: $R9_INITRD"

# The run directory stays when the gate fails: the images and their
# models are what a red's cmp is read from (the captures are copied out
# to the gate's output directory, beside them).
TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
# The per-run unique tag — exported so the driver adds it to qemu's argv
# (-name), and this run's survivor sweep (cleanup below) keys on it: never
# a kernel-name class, so a foreign r9 qemu is never killed.
R9_RUN_TAG="r9sd-$$-$(date +%s)"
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

echo "== step 2/4: patching the dtb (the initrd's cells)"
DTB="$TMPD/virt-patched.dtb"
# cp duplicates the store file's READ-ONLY mode — make the copy writable
# or fdtput fails EPERM (smoke-r9-net.sh's note).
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

export R9_KERNEL R9_INITRD R9_DTB="$DTB"
export R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"
export R9_MACHINE R9_CPU R9_ACCEL
export R9_SD_DISK0="$TMPD/disk0.img" R9_SD_DISK1="$TMPD/disk1.img"

for boot in 1 2; do
	if [ "$boot" = 1 ]; then
		echo "== step 3/4: boot 1 — the host's pattern, the writes, the partition verbs ($R9_SMOKE_DRIVER)"
	else
		echo "== step 4/4: boot 2 — the same images, nothing written, everything read back"
	fi
	R9_SMOKE_LOG="$R9_GATE_OUT/sd-r9-boot$boot.log"
	rm -f "$R9_SMOKE_LOG"
	export R9_SMOKE_LOG R9_SD_BOOT=$boot
	echo "== capture: $R9_SMOKE_LOG"

	set +e
	expect "$R9_SMOKE_DRIVER"
	RC=$?
	set -e

	if [ "$RC" -ne 0 ]; then
		err "sd-r9 FAILED at boot $boot (capture: $R9_SMOKE_LOG, run directory: $TMPD)"
	fi
done

echo "== sd-r9 PASS — captures: $R9_GATE_OUT/sd-r9-boot1.log, $R9_GATE_OUT/sd-r9-boot2.log"
exit 0
