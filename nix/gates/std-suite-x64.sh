#!/usr/bin/env bash
# nix/gates/std-suite-x64.sh — the suite gate (plan 09-13, STD-07): the
# std's test suite passes on r9 under two CPUs, and upstream's own tests
# of the std come to what is pinned for each.
#
# The suite image (xtask/manifests/amd64/suite.toml) is the chain's
# entries and upstream's own tests of the std under /t; assembling it
# builds the chain's rust members and upstream's targets first (cargo
# xtask image: build-std over the overlay for both).  `cargo xtask
# suite-args` says what the gate runs — /amd64/bin/stdsuite, the std's
# own suite, then each of upstream's — with each one's budget, and
# gates/x86_64/std-suite.expect runs each in the guest, its output kept
# in a file and read back between two markers, each within its budget (the
# plan's: at least eight times its time under TCG on two E-cores alone,
# never under 600 s); a budget spent says how many processes exited
# meanwhile — many, a slow runner's day; none, a hang.
#
# The verdict is the capture's, read by `cargo xtask suite-check`: every
# binary began and ended, rc's `$status` is the pinned one and libtest's
# counts are the pinned ones — a test that went missing, or one that began
# to fail, is the gate's red.  The pins live in xtask::std_upstream.
#
# The leg asks the host for a boot and nothing more.  CI runs it under
# explicit TCG: the whole image is eight minutes on two E-cores alone, and
# fifty-eight beside a busy loop — where its first two binaries take twice
# the floor: a day that is red by name, at its first budget.
#
# Env contract:
#   R9_HARVEY_DIR_AMD64 REQUIRED — the read-only amd64 tree (harvey-tree-amd64).
#   R9_ROOT             the r9 checkout root (default $PWD).
#   R9_KERNEL_X64_PKG   REQUIRED — the kernel-x64 package store path.
#   R9_ISO_BUILDER      REQUIRED — r9's iso-builder executable.
#   R9_MKPAQFS          REQUIRED — the host mkpaqfs.
#   R9_GATE_OUT         output dir (default target/gates/std-suite-x64).
#   R9_SUITE_DRIVER     default $R9_ROOT/gates/x86_64/std-suite.expect.
#   R9_SUITE_LOG        the capture (default $R9_GATE_OUT/std-suite-x64.log).
#   R9_QEMU             default qemu-system-x86_64.
#   R9_ACCEL            kvm (default) | tcg — no silent downgrade.
#   R9_CPU              override the cpu model (default host/kvm, qemu64/tcg).
#   R9_MEM              guest RAM (default 1024M).
#   R9_SUITE_ONLY, R9_SUITE_BUDGET (every binary's budget),
#                       R9_SUITE_PROGRESS — a probe's, through the app (the
#                       driver's header says what each does).
#
# usage: nix run .#boot-r9-std-suite-x64   (from the r9 repo root)

set -euo pipefail

HARVEY="${R9_HARVEY_DIR_AMD64:-}"
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/std-suite-x64}"

err() { echo "error: $*" >&2; exit 1; }

# --- step 0: the tree, checkout and driver contract --------------------

[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64 unset — run via the flake app (nix run .#boot-r9-std-suite-x64), which exports the read-only amd64 tree"
[ -d "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64=$HARVEY: not a directory (unrealised store path?)"
[ -f "$HARVEY/HARVEY-TREE" ] \
	|| err "$HARVEY does not look like the flake-built Harvey tree (missing HARVEY-TREE) — R9_HARVEY_DIR_AMD64 must name harvey-tree-amd64"

[ -f "$R9_ROOT/Cargo.toml" ] \
	|| err "R9_ROOT=$R9_ROOT is not an r9 checkout (missing Cargo.toml) — run the app from the r9 repo root"
[ -f "$R9_ROOT/xtask/manifests/amd64/suite.toml" ] \
	|| err "R9_ROOT/xtask/manifests/amd64/suite.toml is missing — the suite image manifest is part of this checkout"
[ -f "$R9_ROOT/sys/src/libstd_r9/upstream/RESULTS.md" ] \
	|| err "R9_ROOT/sys/src/libstd_r9/upstream/RESULTS.md is missing — what the gate's run came to is part of this checkout"
R9_SUITE_DRIVER="${R9_SUITE_DRIVER:-$R9_ROOT/gates/x86_64/std-suite.expect}"
[ -f "$R9_SUITE_DRIVER" ] || err "R9_SUITE_DRIVER=$R9_SUITE_DRIVER: the suite driver is missing"

# --- step 0: the kernel-package + builder contract ---------------------

for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER R9_MKPAQFS; do
	[ -n "${!v:-}" ] \
		|| err "$v unset — run via the flake app (nix run .#boot-r9-std-suite-x64), which exports the r9 supply"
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

R9_MEM="${R9_MEM:-1024M}"
export R9_MEM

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
echo "== shape:        q35 accel=$R9_ACCEL cpu=$R9_CPU mem=$R9_MEM"
echo "== workload:     /amd64/bin/stdsuite — the std's own suite — and upstream's own tests of the std under /t, each to its pin"

# --- step 1: the suite image, its rust members built first -------------

mkdir -p "$R9_GATE_OUT"
echo "== step 1/4: assembling image suite (cargo xtask image --arch x86-64 --image suite; the assembler builds the rust members first)"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image suite ) \
	|| err "suite image assembly failed (the engine's diagnostics are above; tree: $HARVEY)"
IMAGE_PAQ="$R9_ROOT/target/images/x86_64/suite.paq"
[ -s "$IMAGE_PAQ" ] || err "$IMAGE_PAQ missing/empty after assembly (the suite manifest bakes it)"
echo "== image ok: $IMAGE_PAQ"

# --- step 2: what the gate runs ----------------------------------------

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9x64suite-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329  # invoked via trap below
cleanup() {
	status=$?
	pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
	rm -rf "$TMPD"
	exit "$status"
}
trap cleanup EXIT

R9_SUITE_PROGRAMS="$TMPD/suite-programs.tsv"
echo "== step 2/4: what the gate runs (cargo xtask suite-args)"
( cd "$R9_ROOT" && cargo xtask suite-args ) > "$R9_SUITE_PROGRAMS" \
	|| err "cargo xtask suite-args failed — the gate's program table is xtask::std_upstream's"
[ -s "$R9_SUITE_PROGRAMS" ] || err "$R9_SUITE_PROGRAMS is empty — cargo xtask suite-args printed nothing"
echo "== programs:     $(grep -c . "$R9_SUITE_PROGRAMS") binaries; the first $(head -1 "$R9_SUITE_PROGRAMS" | cut -f2)"

# --- step 3: compose the ISO --------------------------------------------

echo "== step 3/4: composing the ISO (r9's iso-builder: kernel + suite.paq as /boot/bootfs.paq)"
"$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD" "$IMAGE_PAQ" bootfs.paq \
	|| err "iso-builder failed (the kernel/builder contract is r9's; R9_KERNEL_X64_PKG/R9_ISO_BUILDER name this run's inputs)"
R9_ISO="$TMPD/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty after the iso-builder"

# --- step 4: the expect-driven leg, then the pins ----------------------

R9_SUITE_LOG="${R9_SUITE_LOG:-$R9_GATE_OUT/std-suite-x64.log}"
R9_SUITE_RESULTS="${R9_SUITE_RESULTS:-$R9_GATE_OUT/std-suite-x64.results}"
R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"

rm -f "$R9_SUITE_LOG" "$R9_SUITE_RESULTS"

echo "== step 4/4: the suite leg ($R9_SUITE_DRIVER), then its pins (cargo xtask suite-check)"
echo "== capture: $R9_SUITE_LOG"

export R9_ISO R9_SUITE_LOG R9_SUITE_RESULTS R9_SUITE_PROGRAMS R9_QEMU
export R9_MACHINE=q35 R9_CPU R9_ACCEL

set +e
expect "$R9_SUITE_DRIVER"
RC=$?
set -e

if [ "$RC" -ne 0 ]; then
	err "suite FAILED (the driver named the stage on stderr; capture: $R9_SUITE_LOG)"
fi

set +e
( cd "$R9_ROOT" && cargo xtask suite-check "$R9_SUITE_LOG" )
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "suite FAILED — a binary is not at its pin (the checker named each above; capture: $R9_SUITE_LOG)"
fi
echo "== suite PASS — capture retained at $R9_SUITE_LOG"
exit 0
