#!/usr/bin/env bash
# Exercise the Rust standard library on x86_64. The image assembler builds guest ELFs
# before staging them. The Expect driver sets up writable storage with ramfs and checks
# the guest programs over serial. Keep the matching host ELF for fault symbolization. The
# separate std-suite gate checks the upstream test pins.
#
# Env contract:
#   R9_ROOT             the r9 checkout root (default $PWD).
#   R9_KERNEL_X64_PKG   REQUIRED — the kernel-x64 package store path.
#   R9_ISO_BUILDER      REQUIRED — r9's iso-builder executable.
#   R9_GATE_OUT         output dir (default target/gates/std-r9-x64).
#   R9_STD_DRIVER       default $R9_ROOT/gates/x86_64/std-r9.expect.
#   R9_QEMU             default qemu-system-x86_64.
#   R9_ACCEL            kvm (default) | tcg — no silent downgrade.
#   R9_CPU              override the cpu model (default host/kvm, qemu64/tcg).
#   R9_MEM              guest RAM (default 1024M).
#   R9_XTASK            the built xtask (default $R9_ROOT/target/debug/xtask) — the symbolize leg
#   R9_STD_ELF          the ELF staged as /bin/elftest (default $R9_ROOT/target/std/x86_64/elftest.elf)
#   R9_STD_IMAGE        amd64 manifest to assemble and boot (default chain).
#
# usage: nix run .#boot-r9-std-x64   (from the r9 repo root)

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/std-r9-x64}"

err() { echo "error: $*" >&2; exit 1; }

# Check the checkout and driver.

[ -f "$R9_ROOT/Cargo.toml" ] \
	|| err "R9_ROOT=$R9_ROOT is not an r9 checkout (missing Cargo.toml) — run the app from the r9 repo root"
[ -f "$R9_ROOT/xtask/manifests/amd64/chain.toml" ] \
	|| err "R9_ROOT/xtask/manifests/amd64/chain.toml is missing — the chain image manifest is part of this checkout"
[ -d "$R9_ROOT/sys/src/libstd_r9/overlay" ] \
	|| err "$R9_ROOT/sys/src/libstd_r9/overlay is missing — the r9 std overlay is part of this checkout"
R9_STD_DRIVER="${R9_STD_DRIVER:-$R9_ROOT/gates/x86_64/std-r9.expect}"
[ -f "$R9_STD_DRIVER" ] || err "R9_STD_DRIVER=$R9_STD_DRIVER: the std driver is missing"

# --- step 0: the kernel-package + builder + assembler contract ---------

for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER; do
	[ -n "${!v:-}" ] \
		|| err "$v unset — run via the flake app (nix run .#boot-r9-std-x64), which exports the r9 supply"
done
[ -d "$R9_KERNEL_X64_PKG" ] || err "R9_KERNEL_X64_PKG $R9_KERNEL_X64_PKG: not a directory (unrealised store path?)"

R9_KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-x64.elf not found under $R9_KERNEL_X64_PKG"

[ -f "$R9_ISO_BUILDER" ] && [ -x "$R9_ISO_BUILDER" ] \
	|| err "R9_ISO_BUILDER $R9_ISO_BUILDER: not an executable file (want <pkg>/bin/r9-iso-builder)"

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

echo "== r9 root:      $R9_ROOT"
echo "== gate output:  $R9_GATE_OUT"
echo "== kernel:       $R9_KERNEL"
echo "== iso-builder:  $R9_ISO_BUILDER"
echo "== shape:        q35 accel=$R9_ACCEL cpu=$R9_CPU mem=$R9_MEM"
echo "== workload:     /bin/rhello — a program with ordinary std — /bin/segtest — a raw program on the segattach family — /bin/segshare — a raw program on the lazily shared segment — /bin/fstest — std::fs over a ramfs on /tmp and the kernel's devices — /bin/thrtest — std::thread and thread-locals — /bin/synctest — std::sync — /bin/timetest — std::time — /bin/proctest — std::process, std::env and pipes — the exit sweep of 2,176 forks — /bin/nettest — std::net over the kernel's conversations — and /bin/alloctest — std::alloc's large buffers over a shared segment — /bin/srvtest — std::os::fd, std::os::r9 and a Rust 9P service mounted by the kernel — /bin/factotum and /bin/factotumtest — Rust factotum over r9 9P, loopback TCP authsrv and #¤/capuse — /bin/semrace — semacquire and semrelease under contention — and /bin/elftest — the image of an ELF64, its loads' bytes and permissions, a fault named through the symbols and the 25 images the kernel does not run (the chain image's r9-built members)"

# --- step 1: the chain image, with its r9-built member ----------------

R9_STD_IMAGE="${R9_STD_IMAGE:-chain}"
mkdir -p "$R9_GATE_OUT"
echo "== step 1/3: assembling image $R9_STD_IMAGE (cargo xtask image --arch x86-64 --image $R9_STD_IMAGE; the assembler builds the rust members first)"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image "$R9_STD_IMAGE" ) \
	|| err "$R9_STD_IMAGE image assembly failed (the engine's diagnostics are above)"
IMAGE_PAQ="$R9_ROOT/target/images/x86_64/$R9_STD_IMAGE.paq"
[ -s "$IMAGE_PAQ" ] || err "$IMAGE_PAQ missing/empty after assembly (the $R9_STD_IMAGE manifest bakes it)"
echo "== image ok: $IMAGE_PAQ"

# The symbolize leg's two inputs: the xtask step 1 just built, and the ELF
# it staged as /bin/elftest (the same bytes, so the same addresses).
R9_XTASK="${R9_XTASK:-$R9_ROOT/target/debug/xtask}"
R9_STD_ELF="${R9_STD_ELF:-$R9_ROOT/target/std/x86_64/elftest.elf}"
[ -x "$R9_XTASK" ] || err "R9_XTASK=$R9_XTASK is not executable (cargo xtask leaves the xtask binary there)"
[ -s "$R9_STD_ELF" ] || err "R9_STD_ELF=$R9_STD_ELF missing/empty after assembly (the chain manifest names it)"

# --- step 2: compose the ISO ---------------------------------------------

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9x64std-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329  # invoked via trap below
cleanup() {
	status=$?
	pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
	rm -rf "$TMPD"
	exit "$status"
}
trap cleanup EXIT

echo "== step 2/3: composing the ISO (r9's iso-builder: kernel + chain.paq as /boot/bootfs.paq)"
# The expect reads `process N exited: "<status>"`, printed only under debug=proc.
"$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD" --append="debug=proc" "$IMAGE_PAQ" bootfs.paq \
	|| err "iso-builder failed (the kernel/builder contract is r9's; R9_KERNEL_X64_PKG/R9_ISO_BUILDER name this run's inputs)"
R9_ISO="$TMPD/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty after the iso-builder"

# --- step 3: the expect-driven leg --------------------------------------

R9_STD_LOG="${R9_STD_LOG:-$R9_GATE_OUT/std-r9-x64.log}"
R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"

rm -f "$R9_STD_LOG"

echo "== step 3/3: the std leg ($R9_STD_DRIVER)"
echo "== capture: $R9_STD_LOG"

export R9_ISO R9_STD_LOG R9_QEMU R9_XTASK R9_STD_ELF
export R9_MACHINE=q35 R9_CPU R9_ACCEL

set +e
expect "$R9_STD_DRIVER"
RC=$?
set -e

if [ "$RC" -ne 0 ]; then
	err "std FAILED (the driver named the stage on stderr; capture: $R9_STD_LOG)"
fi
echo "== std PASS — capture retained at $R9_STD_LOG"
exit 0
