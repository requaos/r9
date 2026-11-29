#!/usr/bin/env bash
# nix/gates/large-memory-r9-x64.sh — the x86_64 large-memory gate as an r9
# flake app (SCALE-01; the scale audit's section 5, items 2 and 7).
#
# nix/gates/mem-pressure-r9-x64.sh's pipeline with the guest's RAM set
# high: for each size in R9_MEM_SIZES the composed ISO boots under QEMU
# with `-m <size> -smp 2`, backed by a sparse file (a host's overcommit
# heuristic refuses a 100 GiB anonymous mapping; a sparse file is not, and
# QEMU only backs what the guest writes), and
# gates/x86_64/large-memory.expect proves:
#
#   * the kernel manages the whole machine: `palloc: managed_frames=<N>`
#     is at least nine tenths of the RAM in 4 KiB frames, and the direct
#     map of the RAM above the first gibibyte was built at boot;
#   * one process owns 1 GiB and reads it back intact (awk doubles a
#     string thirty times and compares its halves), through frames above
#     the first gibibyte and above 4 GiB — the kernel prints the first
#     of each it hands out;
#   * the kernel heap's cursor at the load's exit is below three quarters
#     of the arena, and — across the sizes — does not grow with the RAM
#     (R9_HEAP_CURSOR_SPREAD, default 8 MiB): no kernel structure takes
#     its size from the machine out of the fixed heap.
#
# The image is `largemem` (xtask/manifests/amd64/largemem.toml): the
# mem-pressure image plus awk(1).
#
# Sizes: R9_MEM_SIZES defaults to 8G — the size a CI runner can back.  The
# series the scale audit ran is the KVM host's:
#   env R9_MEM_SIZES="8G 32G 100G 128G" nix run .#boot-r9-large-memory-x64
# The x64 smoke and net-smoke drivers take R9_MEM (and R9_MEM_PATH) too,
# so any of them can be run at a chosen memory size.
#
# Env contract:
#   R9_HARVEY_DIR_AMD64 REQUIRED — the read-only amd64 tree (harvey-tree-amd64).
#   R9_ROOT             the r9 checkout root (default $PWD).
#   R9_KERNEL_X64_PKG   REQUIRED — the kernel-x64 package store path.
#   R9_ISO_BUILDER      REQUIRED — r9's iso-builder executable.
#   R9_MKPAQFS          REQUIRED — the host mkpaqfs.
#   R9_GATE_OUT         output dir (default target/gates/large-memory-r9-x64);
#                      the run scratch dir and the captures live under it.
#   R9_LARGEMEM_DRIVER  default $R9_ROOT/gates/x86_64/large-memory.expect.
#   R9_QEMU             default qemu-system-x86_64.
#   R9_ACCEL            kvm (default) | tcg — no silent downgrade.
#   R9_CPU              override the cpu model (default host/kvm, qemu64/tcg).
#   R9_MEM_SIZES        the guest sizes, in order (default "8G"; a number
#                      with K, M, G or T; each at least 6G).
#   R9_HEAP_CURSOR_SPREAD  the most the kernel heap's cursor may differ
#                      between the smallest and the largest size, in bytes
#                      (default 8 MiB).
#   KERNDATE            bake-time timestamp override.
#
# Hygiene: each capture is rm -f'd BEFORE its launch; group-kill on every
# exit path; the EXIT trap sweeps survivors via a bracket-fixed pkill keyed
# on R9_RUN_TAG and removes the sparse backing files.
#
# usage: nix run .#boot-r9-large-memory-x64   (from the r9 repo root)

set -euo pipefail

HARVEY="${R9_HARVEY_DIR_AMD64:-}"
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/large-memory-r9-x64}"

err() { echo "error: $*" >&2; exit 1; }

# --- step 0: the tree, checkout and driver contract --------------------

[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64 unset — run via the flake app (nix run .#boot-r9-large-memory-x64), which exports the read-only amd64 tree"
[ -d "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64=$HARVEY: not a directory (unrealised store path?)"
[ -f "$HARVEY/HARVEY-TREE" ] \
	|| err "$HARVEY does not look like the flake-built Harvey tree (missing HARVEY-TREE) — R9_HARVEY_DIR_AMD64 must name harvey-tree-amd64"

[ -f "$R9_ROOT/Cargo.toml" ] \
	|| err "R9_ROOT=$R9_ROOT is not an r9 checkout (missing Cargo.toml) — run the app from the r9 repo root"
[ -f "$R9_ROOT/xtask/manifests/amd64/largemem.toml" ] \
	|| err "$R9_ROOT/xtask/manifests/amd64/largemem.toml is missing — the large-memory image manifest is part of this checkout"
R9_LARGEMEM_DRIVER="${R9_LARGEMEM_DRIVER:-$R9_ROOT/gates/x86_64/large-memory.expect}"
[ -f "$R9_LARGEMEM_DRIVER" ] || err "R9_LARGEMEM_DRIVER=$R9_LARGEMEM_DRIVER: the large-memory driver is missing"

# --- step 0: the kernel-package + builder + assembler contract ---------

for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER R9_MKPAQFS; do
	[ -n "${!v:-}" ] \
		|| err "$v unset — run via the flake app (nix run .#boot-r9-large-memory-x64), which exports the r9 supply"
done
[ -d "$R9_KERNEL_X64_PKG" ] || err "R9_KERNEL_X64_PKG $R9_KERNEL_X64_PKG: not a directory (unrealised store path?)"

R9_KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-x64.elf not found under $R9_KERNEL_X64_PKG"

[ -f "$R9_ISO_BUILDER" ] && [ -x "$R9_ISO_BUILDER" ] \
	|| err "R9_ISO_BUILDER $R9_ISO_BUILDER: not an executable file (want <pkg>/bin/r9-iso-builder)"
[ -f "$R9_MKPAQFS" ] && [ -x "$R9_MKPAQFS" ] \
	|| err "R9_MKPAQFS $R9_MKPAQFS: not an executable file (want <pkg>/bin/mkpaqfs)"

R9_MEM_SIZES="${R9_MEM_SIZES:-8G}"
R9_HEAP_CURSOR_SPREAD="${R9_HEAP_CURSOR_SPREAD:-$((8 * 1024 * 1024))}"
export R9_MEM_SIZES R9_HEAP_CURSOR_SPREAD

# --- step 0b: accel selection (no silent downgrade) --------------------

R9_ACCEL="${R9_ACCEL:-kvm}"
case "$R9_ACCEL" in
	kvm)
		[ -e /dev/kvm ] || err "/dev/kvm absent and R9_ACCEL=$R9_ACCEL — no silent downgrade: set R9_ACCEL=tcg explicitly for the TCG fallback"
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
echo "== shape:        q35 accel=$R9_ACCEL cpu=$R9_CPU -smp 2"
echo "== sizes:        $R9_MEM_SIZES"

# --- step 1: the large-memory image --------------------------------------

mkdir -p "$R9_GATE_OUT"
echo "== step 1/3: assembling image largemem (cargo xtask image --arch x86-64 --image largemem)"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image largemem ) \
	|| err "largemem image assembly failed (the engine's diagnostics are above; tree: $HARVEY)"
IMAGE_PAQ="$R9_ROOT/target/images/x86_64/largemem.paq"
[ -s "$IMAGE_PAQ" ] || err "$IMAGE_PAQ missing/empty after assembly (the largemem manifest bakes it)"
echo "== image ok: $IMAGE_PAQ"

# --- step 2: compose the ISO ---------------------------------------------

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9x64largemem-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329  # invoked via trap below
cleanup() {
	status=$?
	pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
	rm -rf "$TMPD"
	exit "$status"
}
trap cleanup EXIT

echo "== step 2/3: composing the ISO (r9's iso-builder: kernel + largemem.paq as /boot/bootfs.paq)"
"$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD" "$IMAGE_PAQ" bootfs.paq \
	|| err "iso-builder failed (the kernel/builder contract is r9's; R9_KERNEL_X64_PKG/R9_ISO_BUILDER name this run's inputs)"
R9_ISO="$TMPD/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty after the iso-builder"

# --- step 3: the legs, one per size --------------------------------------

R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"
export R9_ISO R9_QEMU
export R9_MACHINE=q35 R9_CPU R9_ACCEL

cursor_min=""
cursor_max=""
for size in $R9_MEM_SIZES; do
	log="$R9_GATE_OUT/large-memory-r9-x64-$size.log"
	result="$TMPD/result-$size"
	backing="$TMPD/guest-$size.img"
	# The sparse file backing the guest's RAM: QEMU writes only what the
	# guest writes, and the EXIT trap removes it.
	truncate -s "$size" "$backing"
	rm -f "$log" "$result"
	echo "== step 3/3: $size guest ($R9_LARGEMEM_DRIVER)"
	echo "== capture: $log"
	set +e
	env R9_MEM="$size" R9_MEM_PATH="$backing" R9_LARGEMEM_LOG="$log" R9_LARGEMEM_RESULT="$result" \
		expect "$R9_LARGEMEM_DRIVER"
	RC=$?
	set -e
	if [ "$RC" -ne 0 ] || [ ! -s "$result" ]; then
		err "large-memory FAILED at $size (the driver named the stage on stderr; capture: $log)"
	fi
	# The driver's summary: mem=… frames=… low_water=… heap_cursor=… heap_total=…,
	# one a line.
	mem=""; frames=""; low_water=""; heap_cursor=""; heap_total=""
	while read -r kv; do
		case "$kv" in
			mem=*) mem="${kv#mem=}" ;;
			frames=*) frames="${kv#frames=}" ;;
			low_water=*) low_water="${kv#low_water=}" ;;
			heap_cursor=*) heap_cursor="${kv#heap_cursor=}" ;;
			heap_total=*) heap_total="${kv#heap_total=}" ;;
		esac
	done < "$result"
	if [ -z "$frames" ] || [ -z "$heap_cursor" ]; then
		err "large-memory FAILED at $size — the driver's result file is incomplete (capture: $log)"
	fi
	echo "== $size: mem=$mem frames=$frames low_water=$low_water heap_cursor=$heap_cursor heap_total=$heap_total"
	if [ -z "$cursor_min" ] || [ "$heap_cursor" -lt "$cursor_min" ]; then cursor_min=$heap_cursor; fi
	if [ -z "$cursor_max" ] || [ "$heap_cursor" -gt "$cursor_max" ]; then cursor_max=$heap_cursor; fi
	rm -f "$backing"
done

# --- step 4: across the sizes, the kernel heap does not follow the RAM --

if [ $((cursor_max - cursor_min)) -gt "$R9_HEAP_CURSOR_SPREAD" ]; then
	err "large-memory FAILED — the kernel heap's cursor follows the machine's RAM: $cursor_min bytes at the smallest size, $cursor_max at the largest (R9_HEAP_CURSOR_SPREAD=$R9_HEAP_CURSOR_SPREAD)"
fi
echo "== kernel heap cursor: $cursor_min..$cursor_max bytes across $R9_MEM_SIZES (spread at most $R9_HEAP_CURSOR_SPREAD)"
echo "== large-memory PASS — $R9_MEM_SIZES: captures retained under $R9_GATE_OUT"
exit 0
