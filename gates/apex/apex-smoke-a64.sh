#!/usr/bin/env bash
# gates/apex/apex-smoke-a64.sh — Phase 15's live APEX gate (SELF-03/SELF-04).
#
# Builds the static ELF64 C, C++ and C23 smoke programs with Clang + ld.lld
# against vendor/apex/libapex.a, validates them with r9-elfcheck (STD-K06),
# stages them into a disposable bootfs .paq overlay (never a committed
# manifest), and boots the aarch64 virtshell kernel under QEMU.  From rc it
# runs /arm64/bin/apex_c_smoke, /arm64/bin/apex_cpp_smoke and
# /arm64/bin/apex_c23_smoke and asserts their pass markers plus a clean
# exit-0 wait record.
#
# Everything the gate writes lives under R9_GATE_OUT (default
# target/gates/apex-smoke-a64); the committed bootfs.stage and
# xtask/manifests are read-only inputs.
#
# Env:
#   R9_KERNEL_PKG   kernel-virt package dir (default: nix build .#kernel-virt)
#   R9_KERNEL       kernel ELF (default: $R9_KERNEL_PKG/kernel-virt.elf)
#   R9_DTB_SRC      DTB (default: $R9_KERNEL_PKG/aarch64/lib/virt-gicv3.dtb)
#   R9_MKPAQFS      host mkpaqfs (default: nix build .#r9-mkpaqfs)
#   R9_QEMU         default qemu-system-aarch64
#   R9_ACCEL        auto | hvf | kvm | tcg (default auto)
#   R9_SMP          default 2
#   R9_GATE_OUT     default target/gates/apex-smoke-a64
#   R9_SMOKE_LOG    default $R9_GATE_OUT/apex-smoke-a64.log
#   R9_APEX_SKIP_BUILD=1   reuse vendor/apex/build (default: rebuild)
#   R9_APEX_SKIP_IMAGE=1   reuse target/images/aarch64/bootfs.stage
#   R9_APEX_SKIP_ELFCHECK=1
#
# usage: nix develop -c gates/apex/apex-smoke-a64.sh
# exit 0 on all-pass; 1 on a failed stage (named on stderr); 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "apex-smoke-a64: $*" >&2; exit 2; }

# Re-enter the root devshell when a host tool is missing.  The guard keeps a
# second nix develop from nesting forever.
if [ "${R9_APEX_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-aarch64 fdtput expect cargo; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "qemu/fdtput/expect/cargo missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_APEX_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -f "$ROOT/xtask/manifests/arm64/bootfs.toml" ] \
	|| err "$ROOT/xtask/manifests/arm64/bootfs.toml is missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/apex-smoke-a64}"
mkdir -p "$R9_GATE_OUT"

# --- the kernel, DTB and mkpaqfs --------------------------------------
if [ -z "${R9_KERNEL_PKG:-}" ]; then
	R9_KERNEL_PKG=$(nix build --no-link --print-out-paths "$ROOT#kernel-virt") \
		|| err "nix build .#kernel-virt failed"
fi
if [ -z "${R9_KERNEL:-}" ]; then
	R9_KERNEL="$R9_KERNEL_PKG/kernel-virt.elf"
	if [ ! -f "$R9_KERNEL" ]; then
		R9_KERNEL=$(find "$R9_KERNEL_PKG" -name 'kernel-virt.elf' -type f 2>/dev/null | head -1 || true)
	fi
fi
[ -n "${R9_KERNEL:-}" ] && [ -f "$R9_KERNEL" ] || err "kernel-virt.elf not found"

if [ -z "${R9_DTB_SRC:-}" ]; then
	R9_DTB_SRC="$R9_KERNEL_PKG/aarch64/lib/virt-gicv3.dtb"
	if [ ! -f "$R9_DTB_SRC" ]; then
		R9_DTB_SRC=$(find "$R9_KERNEL_PKG" -name 'virt-gicv3.dtb' -type f 2>/dev/null | head -1 || true)
	fi
fi
[ -n "${R9_DTB_SRC:-}" ] && [ -f "$R9_DTB_SRC" ] || err "virt-gicv3.dtb not found"

if [ -z "${R9_MKPAQFS:-}" ]; then
	R9_MKPAQFS=$(nix build --no-link --print-out-paths "$ROOT#r9-mkpaqfs")/bin/mkpaqfs \
		|| err "nix build .#r9-mkpaqfs failed"
fi
[ -x "$R9_MKPAQFS" ] || err "R9_MKPAQFS=$R9_MKPAQFS is not executable"

# --- machine shape ----------------------------------------------------
R9_ACCEL="${R9_ACCEL:-auto}"
if [ "$R9_ACCEL" = "auto" ]; then
	R9_ACCEL=tcg
	if [ "$(uname -s)" = "Darwin" ] && [ "$(uname -m)" = "arm64" ] \
		&& qemu-system-aarch64 -accel help 2>/dev/null | grep -qx 'hvf'; then
		R9_ACCEL=hvf
	fi
fi
R9_MACHINE="virt,gic-version=3"
case "$R9_ACCEL" in
	hvf|kvm) R9_CPU=host ;;
	tcg) R9_CPU=cortex-a72 ;;
	*) err "R9_ACCEL=$R9_ACCEL: want auto|hvf|kvm|tcg" ;;
esac
R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"
R9_SMP="${R9_SMP:-2}"

# --- build + validate the APEX ELFs -----------------------------------
if [ "${R9_APEX_SKIP_BUILD:-0}" != "1" ]; then
	echo "== apex: nix develop ./vendor/apex -c make check"
	nix develop "$ROOT/vendor/apex" -c make -C "$ROOT/vendor/apex" check
fi
A64_C="$ROOT/vendor/apex/build/aarch64/apex_c_smoke.elf"
A64_CPP="$ROOT/vendor/apex/build/aarch64/apex_cpp_smoke.elf"
A64_C23="$ROOT/vendor/apex/build/aarch64/apex_c23_smoke.elf"
X64_C="$ROOT/vendor/apex/build/x86_64/apex_c_smoke.elf"
X64_CPP="$ROOT/vendor/apex/build/x86_64/apex_cpp_smoke.elf"
X64_C23="$ROOT/vendor/apex/build/x86_64/apex_c23_smoke.elf"
for elf in "$A64_C" "$A64_CPP" "$A64_C23" "$X64_C" "$X64_CPP" "$X64_C23"; do
	[ -f "$elf" ] || err "missing $elf (build vendor/apex first)"
done

if [ "${R9_APEX_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== apex: r9-elfcheck (STD-K06)"
	cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml"
	ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
	[ -x "$ELFCHECK" ] || err "r9-elfcheck was not built"
	"$ELFCHECK" --deny-warnings "$A64_C" "$A64_CPP" "$A64_C23" "$X64_C" "$X64_CPP" "$X64_C23"
fi

# --- the disposable bootfs overlay ------------------------------------
if [ "${R9_APEX_SKIP_IMAGE:-0}" != "1" ]; then
	echo "== apex: assembling bootfs (cargo xtask image --arch aarch64 --image bootfs)"
	( cd "$ROOT" && cargo xtask image --arch aarch64 --image bootfs )
fi
STAGE="$ROOT/target/images/aarch64/bootfs.stage"
[ -d "$STAGE" ] || err "$STAGE missing (run cargo xtask image --arch aarch64 --image bootfs)"
[ -d "$STAGE/arm64/bin" ] || err "$STAGE has no /arm64/bin"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="apex-smoke-$$-$(date +%s)"
cleanup() {
	status=$?
	pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
	rm -rf "$TMPD"
	exit "$status"
}
trap cleanup EXIT

ROOTFS="$TMPD/root"
mkdir -p "$ROOTFS"
cp -a "$STAGE/." "$ROOTFS/"
install -m 0755 "$A64_C" "$ROOTFS/arm64/bin/apex_c_smoke"
install -m 0755 "$A64_CPP" "$ROOTFS/arm64/bin/apex_cpp_smoke"
install -m 0755 "$A64_C23" "$ROOTFS/arm64/bin/apex_c23_smoke"
"$R9_MKPAQFS" -o "$TMPD/apex-bootfs.paq" "$ROOTFS"
R9_INITRD="$TMPD/apex-bootfs.paq"
[ -s "$R9_INITRD" ] || err "mkpaqfs produced an empty image"

DTB="$TMPD/virt-patched.dtb"
cp "$R9_DTB_SRC" "$DTB"
chmod u+w "$DTB"
SIZE=$(wc -c < "$R9_INITRD" | tr -d ' ')
START=$((0x48000000))
END=$((START + SIZE))
HI=$(printf '0x%x' $((START >> 32)))
LO=$(printf '0x%x' $((START & 0xffffffff)))
fdtput -t x "$DTB" /chosen linux,initrd-start "$HI" "$LO"
HI=$(printf '0x%x' $((END >> 32)))
LO=$(printf '0x%x' $((END & 0xffffffff)))
fdtput -t x "$DTB" /chosen linux,initrd-end "$HI" "$LO"
# The expect reads `process N exited: "<status>"`, printed only under debug=proc.
fdtput -t s "$DTB" /chosen bootargs "debug=proc"

R9_SMOKE_LOG="${R9_SMOKE_LOG:-$R9_GATE_OUT/apex-smoke-a64.log}"
rm -f "$R9_SMOKE_LOG"

echo "== apex: kernel $R9_KERNEL"
echo "== apex: shape  $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU smp=$R9_SMP"
echo "== apex: image  $R9_INITRD ($(wc -c < "$R9_INITRD" | tr -d ' ') bytes)"
echo "== apex: serial $R9_SMOKE_LOG"

export R9_KERNEL R9_DTB="$DTB" R9_INITRD R9_SMOKE_LOG R9_QEMU
export R9_MACHINE R9_CPU R9_ACCEL R9_SMP R9_RUN_TAG

set +e
expect "$ROOT/gates/apex/apex-smoke-a64.expect"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "live APEX gate FAILED (capture: $R9_SMOKE_LOG)"
fi
echo "== apex: PASS — all static ELF64 smoke programs ran and exited 0 on live r9"
exit 0
