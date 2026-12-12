#!/usr/bin/env bash
# nix/gates/venti-scale-x64.sh — the x86_64 Venti/Fossil scale gate
# (Phase 13, plan 13-09; STOR-09, STOR-11, STOR-12).
#
# Creates a 300 TiB raw sparse image, composes the chain ISO, boots q35
# once with the image at virtio-blk slot 3, drives /bin/ventitest through
# gates/x86_64/venti-scale-r9.expect (mount 64, scale 64, names 64,
# dirs 64), pins the four PASS lines, the 300 TiB device line, the mount
# report's index and presence lines and the exact 1 TiB read-back line,
# kills QEMU, and removes the image on pass.  A failure keeps the image,
# the ISO and the capture under target/gates/venti-scale-x64/.
#
# MANUAL ONLY (the owner's D-35, 2026-12-12): the owner has no hardware
# that backs a 300 TiB image, and CI must stay fast and cheap — no CI job
# runs this gate and not even the 1 TiB read-back runs there.  It remains
# for a capable venue, named by the owner.
#
# The image is created with `truncate -s 300T` (coreutils from the app's
# runtime inputs).  It is NOT shrunk for a filesystem that cannot back it:
# ext4 caps a file at 16 TiB, and STOR-09's 300 TiB store is the point of
# the gate.  On such a filesystem the gate stops here with a named venue
# error; R9_VENTI_IMG can name a pre-made 300 TiB raw image instead.  The
# owner's Mac (APFS) and a 300 TiB-capable Linux filesystem back it.
#
# Timeouts (from 13-08's measured host leg, D-31; the arithmetic is in the
# driver's header): mount 120 s, scale 5,000 s (320.835 s x 10 TCG x 1.5,
# rounded), names 300 s, dirs 600 s (22.469 s x 10 x 1.5, rounded).  The
# full 1 TiB read-back is never weakened; any other read line fails.
#
# Host-side selftest (never set by the app or CI): with
# R9_VENTI_CHECK_CAPTURE=FILE, only the capture's pins run, over FILE.
# It proves the pinning on a fixture without a guest; it is not the live
# leg and is never named as one.
#
# usage: nix run .#boot-r9-venti-scale-x64   (from the r9 repo root)

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/venti-scale-x64}"

err() { echo "error: $*" >&2; exit 1; }

# The capture's pins, shared by the live gate and the host-side selftest.
check_capture() {
	local log=$1
	[ -f "$log" ] || err "capture $log missing"
	if grep -q 'ventitest: FAIL' "$log"; then
		err "$log carries a ventitest: FAIL line"
	fi
	local passes
	passes=$(grep -cE 'ventitest: PASS (mount|scale|names|dirs)' "$log" || true)
	[ "$passes" -eq 4 ] || err "$log has $passes of the four ventitest: PASS lines"
	local leg
	for leg in mount scale names dirs; do
		grep -q "ventitest: PASS $leg" "$log" ||
			err "$log is missing ventitest: PASS $leg"
		grep -qE "ventitest: elapsed $leg [0-9]+" "$log" ||
			err "$log is missing the elapsed $leg line"
	done
	grep -Fq 'ventitest: device #S/sdF0/data: 329853488332800 bytes' "$log" ||
		err "$log does not show the guest's 300 TiB device"
	grep -qE 'ventitest: venti: index [0-9]+: heads [0-9]+ \(' "$log" ||
		err "$log is missing the mount report's venti: index line"
	grep -Fq 'ventitest: gc: presence 2097152 per arena' "$log" ||
		err "$log is missing the mount report's gc: presence line"
	grep -Fq 'ventitest: read 16842768 chunks back (524288 written bytes and 1103807119360 zero bytes compared) ok' "$log" ||
		err "$log does not carry the full 1 TiB read-back (16,842,768 chunks, 524,288 written and 1,103,807,119,360 zero bytes)"
	grep -Fq 'GATE-PASS venti-scale' "$log" ||
		err "$log is missing GATE-PASS venti-scale"
	echo "== capture ok: four legs, the 300 TiB device, the mount report and the full 1 TiB read-back"
}

if [ -n "${R9_VENTI_CHECK_CAPTURE:-}" ]; then
	check_capture "$R9_VENTI_CHECK_CAPTURE"
	echo "GATE-PASS venti-scale (capture check)"
	exit 0
fi

HARVEY="${R9_HARVEY_DIR_AMD64:-}"
[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64 unset — run via nix run .#boot-r9-venti-scale-x64"
[ -d "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64=$HARVEY: not a directory"
[ -f "$HARVEY/HARVEY-TREE" ] || err "$HARVEY missing HARVEY-TREE"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_ROOT/xtask/manifests/amd64/chain.toml" ] || err "chain.toml missing"

R9_SMOKE_DRIVER="${R9_SMOKE_DRIVER:-$R9_ROOT/gates/x86_64/venti-scale-r9.expect}"
[ -f "$R9_SMOKE_DRIVER" ] || err "R9_SMOKE_DRIVER=$R9_SMOKE_DRIVER missing"

for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER R9_MKPAQFS; do
	[ -n "${!v:-}" ] || err "$v unset — run via nix run .#boot-r9-venti-scale-x64"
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
export R9_MEM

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
echo "== disk:         one 300 TiB raw sparse image, virtio-blk-pci at slot 3"
echo "== legs:         ventitest mount 64 | scale 64 | names 64 | dirs 64, one boot, QEMU killed after"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/4: assembling image chain (builds ventitest)"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain ) ||
	err "chain image assembly failed"
IMAGE_PAQ="$R9_ROOT/target/images/x86_64/chain.paq"
[ -s "$IMAGE_PAQ" ] || err "$IMAGE_PAQ missing/empty"
grep -q 'amd64/bin/ventitest' "$R9_ROOT/target/images/x86_64/chain.members" ||
	err "the chain image does not stage /amd64/bin/ventitest"
grep -q 'lib/THIRD_PARTY_LICENSES.md' "$R9_ROOT/target/images/x86_64/chain.members" ||
	err "the chain image does not stage /lib/THIRD_PARTY_LICENSES.md"
echo "== image ok: $IMAGE_PAQ (ventitest and the licence staged)"

# The run directory stays when the gate fails: the image, the ISO and the
# capture are what a red is read from.
TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9x64venti-$$-$(date +%s)"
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
"$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD" "$IMAGE_PAQ" bootfs.paq ||
	err "iso-builder failed"
R9_ISO="$TMPD/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty"

echo "== step 3/4: the 300 TiB sparse image"
if [ -n "${R9_VENTI_IMG:-}" ]; then
	echo "== using the caller's image: $R9_VENTI_IMG"
else
	R9_VENTI_IMG="$TMPD/venti.img"
	if ! truncate -s 300T "$R9_VENTI_IMG" 2>"$TMPD/truncate.err"; then
		cat "$TMPD/truncate.err" >&2
		err "truncate -s 300T failed — this filesystem cannot back a 300 TiB sparse file (ext4 caps a file at 16 TiB; APFS and a 300 TiB-capable Linux filesystem can).  The gate does not shrink the image: STOR-09's 300 TiB store is not weakened.  Set R9_VENTI_IMG to a pre-made 300 TiB raw image on a filesystem that backs it."
	fi
fi
[ -f "$R9_VENTI_IMG" ] || err "R9_VENTI_IMG=$R9_VENTI_IMG is not a file"
case "$(uname -s)" in
	Darwin) IMG_SIZE=$(/usr/bin/stat -f %z "$R9_VENTI_IMG") ;;
	*) IMG_SIZE=$(stat -c %s "$R9_VENTI_IMG") ;;
esac
[ "$IMG_SIZE" = "329853488332800" ] ||
	err "$R9_VENTI_IMG is $IMG_SIZE bytes; the gate needs exactly 329,853,488,332,800 (300 TiB)"
echo "== image ok: $R9_VENTI_IMG ($IMG_SIZE bytes, sparse)"
export R9_VENTI_IMG

export R9_ISO R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"
export R9_MACHINE=q35 R9_CPU R9_ACCEL
R9_SMOKE_LOG="$R9_GATE_OUT/venti-scale-x64.log"
rm -f "$R9_SMOKE_LOG"
export R9_SMOKE_LOG

echo "== step 4/4: boot — the four legs ($R9_SMOKE_DRIVER)"
echo "== capture: $R9_SMOKE_LOG"
set +e
expect "$R9_SMOKE_DRIVER"
RC=$?
set -e
[ "$RC" -eq 0 ] || err "venti-scale-x64 FAILED (capture: $R9_SMOKE_LOG, run directory: $TMPD)"

check_capture "$R9_SMOKE_LOG"
echo "== venti-scale-x64 PASS — capture: $R9_SMOKE_LOG"
echo "GATE-PASS venti-scale"
exit 0
