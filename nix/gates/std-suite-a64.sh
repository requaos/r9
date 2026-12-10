#!/usr/bin/env bash
# nix/gates/std-suite-a64.sh — the aarch64 suite gate (plan 09-14,
# STD-01/STD-04/STD-07): the std's own test suite passes on r9 under two
# CPUs, and upstream's own tests of the std come to what is pinned for
# each.
#
# The suite image (xtask/manifests/arm64/suite.toml) is bootfs's entries
# and upstream's own tests of the std under /t; assembling it builds the
# image's rust members (the examples, the std's suite and upstream's
# targets) first (cargo xtask image).  `cargo xtask suite-args --arch
# aarch64` says what the gate runs — /arm64/bin/stdsuite, then each of
# upstream's — with each one's budget, and
# gates/aarch64/std-suite.expect runs each in the guest, its output kept
# in a file and read back between two markers, each within its budget.
# The verdict is `cargo xtask suite-check --arch aarch64`: every binary
# began and ended, rc's `$status` is the pinned one and libtest's counts
# are the pinned ones.
#
# Env contract:
#   R9_HARVEY_DIR_ARM64 REQUIRED — the read-only arm64 tree.
#   R9_ROOT             the r9 checkout root (default $PWD).
#   R9_KERNEL_PKG       REQUIRED — the kernel-virt package store path.
#   R9_MKPAQFS          REQUIRED — the host mkpaqfs.
#   R9_GATE_OUT         output dir (default target/gates/std-suite-a64).
#   R9_SUITE_DRIVER     default $R9_ROOT/gates/aarch64/std-suite.expect.
#   R9_SUITE_LOG        the capture (default $R9_GATE_OUT/std-suite-a64.log).
#   R9_QEMU             default qemu-system-aarch64.
#   R9_ACCEL            auto (default) | hvf | kvm | tcg — auto picks hvf
#                       on darwin-aarch64 when qemu supports it, tcg
#                       otherwise.
#   R9_SMP              the -smp CPU count (default 2).
#   R9_MEM              guest RAM (default 1024M).
#   R9_SUITE_ONLY, R9_SUITE_BUDGET — a probe's, through the app.
#
# usage: nix run .#boot-r9-std-suite-a64   (from the r9 repo root)

set -euo pipefail

HARVEY="${R9_HARVEY_DIR_ARM64:-}"
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/std-suite-a64}"

err() { echo "error: $*" >&2; exit 1; }

[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64 unset — run via the flake app (nix run .#boot-r9-std-suite-a64), which exports the read-only arm64 tree"
[ -d "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64=$HARVEY: not a directory (unrealised store path?)"
[ -f "$HARVEY/HARVEY-TREE" ] \
	|| err "$HARVEY does not look like the flake-built Harvey tree (missing HARVEY-TREE) — R9_HARVEY_DIR_ARM64 must name harvey-tree-arm64"

[ -f "$R9_ROOT/Cargo.toml" ] \
	|| err "R9_ROOT=$R9_ROOT is not an r9 checkout (missing Cargo.toml) — run the app from the r9 repo root"
[ -f "$R9_ROOT/xtask/manifests/arm64/suite.toml" ] \
	|| err "$R9_ROOT/xtask/manifests/arm64/suite.toml is missing — the suite image manifest is part of this checkout"
R9_SUITE_DRIVER="${R9_SUITE_DRIVER:-$R9_ROOT/gates/aarch64/std-suite.expect}"
[ -f "$R9_SUITE_DRIVER" ] || err "R9_SUITE_DRIVER=$R9_SUITE_DRIVER: the suite driver is missing"

[ -n "${R9_KERNEL_PKG:-}" ] || err "R9_KERNEL_PKG unset — run via the flake app (nix run .#boot-r9-std-suite-a64), which exports the r9 kernel-virt store path"
[ -d "$R9_KERNEL_PKG" ] || err "R9_KERNEL_PKG $R9_KERNEL_PKG: not a directory (unrealised store path?)"
[ -n "${R9_MKPAQFS:-}" ] || err "R9_MKPAQFS unset — run via the flake app (nix run .#boot-r9-std-suite-a64), which exports the host mkpaqfs"
[ -f "$R9_MKPAQFS" ] && [ -x "$R9_MKPAQFS" ] \
	|| err "R9_MKPAQFS $R9_MKPAQFS: not an executable file (want <pkg>/bin/mkpaqfs)"

R9_KERNEL="$R9_KERNEL_PKG/kernel-virt.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_PKG" -name 'kernel-virt.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-virt.elf not found under $R9_KERNEL_PKG"

R9_SMP="${R9_SMP:-2}"
R9_MEM="${R9_MEM:-1024M}"
export R9_SMP R9_MEM

# --- accel/machine selection (the smoke gate's shape) -------------------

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

# --- step 1: the suite image, its rust members built first -------------

mkdir -p "$R9_GATE_OUT"
echo "== step 1/4: assembling image suite (cargo xtask image --arch aarch64 --image suite)"
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image suite ) \
	|| err "suite image assembly failed (the engine's diagnostics are above; tree: $HARVEY)"
R9_INITRD="$R9_ROOT/target/images/aarch64/suite.paq"
[ -s "$R9_INITRD" ] || err "$R9_INITRD missing/empty after assembly (the suite manifest bakes it)"
echo "== image ok: $R9_INITRD"

# --- step 2: what the gate runs ----------------------------------------

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9a64suite-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329  # invoked by the EXIT trap
cleanup() {
	status=$?
	pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
	rm -rf "$TMPD"
	exit "$status"
}
trap cleanup EXIT

R9_SUITE_PROGRAMS="$TMPD/suite-programs.tsv"
echo "== step 2/4: what the gate runs (cargo xtask suite-args --arch aarch64)"
( cd "$R9_ROOT" && cargo xtask suite-args --arch aarch64 ) > "$R9_SUITE_PROGRAMS" \
	|| err "cargo xtask suite-args --arch aarch64 failed — the gate's program table is xtask::std_upstream's"
[ -s "$R9_SUITE_PROGRAMS" ] || err "$R9_SUITE_PROGRAMS is empty — cargo xtask suite-args printed nothing"
echo "== programs:     $(grep -c . "$R9_SUITE_PROGRAMS") binaries; the first $(head -1 "$R9_SUITE_PROGRAMS" | cut -f2)"

# --- step 3: the DTB (the initrd at 0x48000000) ------------------------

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
export R9_KERNEL R9_DTB R9_INITRD R9_SUITE_DTB

# --- step 4: the expect-driven leg, then the pins ----------------------

R9_SUITE_LOG="${R9_SUITE_LOG:-$R9_GATE_OUT/std-suite-a64.log}"
R9_SUITE_RESULTS="${R9_SUITE_RESULTS:-$R9_GATE_OUT/std-suite-a64.results}"
R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"

rm -f "$R9_SUITE_LOG" "$R9_SUITE_RESULTS"

echo "== step 3/4: DTB patched at $DTB"
echo "== step 4/4: the suite leg ($R9_SUITE_DRIVER), then its pins (cargo xtask suite-check --arch aarch64)"
echo "== capture: $R9_SUITE_LOG"

export R9_SUITE_LOG R9_SUITE_RESULTS R9_SUITE_PROGRAMS R9_QEMU

set +e
expect "$R9_SUITE_DRIVER"
RC=$?
set -e

if [ "$RC" -ne 0 ]; then
	err "suite FAILED (the driver named the stage on stderr; capture: $R9_SUITE_LOG)"
fi

set +e
( cd "$R9_ROOT" && cargo xtask suite-check --arch aarch64 "$R9_SUITE_LOG" )
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "suite FAILED — a binary is not at its pin (the checker named each above; capture: $R9_SUITE_LOG)"
fi
echo "== suite PASS — capture retained at $R9_SUITE_LOG"
exit 0
