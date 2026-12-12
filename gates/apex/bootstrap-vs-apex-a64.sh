#!/usr/bin/env bash
# gates/apex/bootstrap-vs-apex-a64.sh — Phase 15's live SELF-05 gate.
#
# Proves on live r9 aarch64 that the carried Harvey bootstrap compilers
# (7c/7a/7l) still build and run a native Plan 9 C program beside
# vendor/apex/'s Clang + ld.lld static ELF64 C/C++ binaries, with zero
# APEX/classic-APE runtime mixing.
#
# The gate stages a disposable bootfs overlay: the carried 7c/7a/7l,
# /arm64/include, /arm64/lib/libc.a, the pinned Harvey /sys/include, a
# writable /n/tmp, /tmp/p9hello.c and /tmp/p9tiny.s, and the two APEX
# ELFs.  It boots the aarch64 virtshell kernel under QEMU, runs
#   ramfs -m /n/tmp
#   7c /tmp/p9hello.c && 7a /tmp/p9tiny.s && 7l -o p9hello p9hello.7 p9tiny.7 && ./p9hello
#   /arm64/bin/apex_c_smoke
#   /arm64/bin/apex_cpp_smoke
# and asserts all three pass markers and clean exit-0 wait records.
# Before boot it runs r9-elfcheck --deny-warnings over the four APEX
# ELFs and rejects any APEX/APE RUNTIME-MIX finding.
#
# Everything the gate writes lives under R9_GATE_OUT (default
# target/gates/bootstrap-vs-apex-a64); the committed bootfs.stage and
# xtask/manifests are read-only inputs.
#
# Env:
#   R9_HARVEY_DIR_ARM64  required; the flake-built arm64 Harvey tree
#   R9_HARVEY_SRC        optional; pinned Harvey source (for /sys/include)
#   R9_KERNEL_PKG        kernel-virt package dir (default: nix build .#kernel-virt)
#   R9_KERNEL            kernel ELF (default: $R9_KERNEL_PKG/kernel-virt.elf)
#   R9_DTB_SRC           DTB (default: $R9_KERNEL_PKG/aarch64/lib/virt-gicv3.dtb)
#   R9_MKPAQFS           host mkpaqfs (default: nix build .#harvey-mkpaqfs)
#   R9_QEMU              default qemu-system-aarch64
#   R9_ACCEL             auto | hvf | kvm | tcg (default auto)
#   R9_SMP               default 2
#   R9_GATE_OUT          default target/gates/bootstrap-vs-apex-a64
#   R9_SMOKE_LOG         default $R9_GATE_OUT/bootstrap-vs-apex-a64.log
#   R9_BOOTSTRAP_SKIP_BUILD=1     reuse vendor/apex/build
#   R9_BOOTSTRAP_SKIP_IMAGE=1     reuse target/images/aarch64/bootfs.stage
#   R9_BOOTSTRAP_SKIP_ELFCHECK=1
#
# usage: nix develop -c gates/apex/bootstrap-vs-apex-a64.sh
# exit 0 on all-pass; 1 on a failed stage (named on stderr); 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "bootstrap-vs-apex-a64: $*" >&2; exit 2; }

# Re-enter the root devshell when a host tool is missing, or when the
# flake-built Harvey tree is not in the environment.  The guard keeps a
# second nix develop from nesting forever.
if [ "${R9_BOOTSTRAP_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-aarch64 fdtput expect cargo python3 nm; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ] || [ -z "${R9_HARVEY_DIR_ARM64:-}" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "host tools or R9_HARVEY_DIR_ARM64 missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_BOOTSTRAP_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -f "$ROOT/xtask/manifests/arm64/bootfs.toml" ] \
	|| err "$ROOT/xtask/manifests/arm64/bootfs.toml is missing"

HARVEY="${R9_HARVEY_DIR_ARM64:-}"
[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64 unset — run via the flake devshell"
[ -d "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64=$HARVEY is not a directory"
[ -f "$HARVEY/HARVEY-TREE" ] \
	|| err "$HARVEY does not look like the flake-built Harvey tree (missing HARVEY-TREE)"
for f in arm64/bin/7c arm64/bin/7a arm64/bin/7l arm64/include/u.h arm64/lib/libc.a; do
	[ -f "$HARVEY/$f" ] || err "$HARVEY/$f is missing (the carried bootstrap toolchain)"
done

# /sys/include is not staged in harvey-tree-arm64 (its install list carries
# only /arm64/include); the pinned Harvey source supplies it.  Prefer an
# explicit R9_HARVEY_SRC, then the flake input's realised store path.
if [ -n "${R9_HARVEY_SRC:-}" ]; then
	HARVEY_SRC="$R9_HARVEY_SRC"
else
	command -v nix >/dev/null 2>&1 \
		|| err "R9_HARVEY_SRC unset and nix is not on PATH to resolve the Harvey source"
	HARVEY_SRC=$(nix flake archive --json "$ROOT" 2>/dev/null \
		| python3 -c 'import json,sys; print(json.load(sys.stdin)["inputs"]["harvey"]["path"])') \
		|| err "cannot resolve the pinned Harvey source via nix flake archive"
fi
[ -f "$HARVEY_SRC/sys/include/libc.h" ] \
	|| err "R9_HARVEY_SRC=$HARVEY_SRC has no sys/include/libc.h"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/bootstrap-vs-apex-a64}"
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
	R9_MKPAQFS=$(nix build --no-link --print-out-paths "$ROOT#harvey-mkpaqfs")/bin/mkpaqfs \
		|| err "nix build .#harvey-mkpaqfs failed"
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
if [ "${R9_BOOTSTRAP_SKIP_BUILD:-0}" != "1" ]; then
	echo "== bootstrap: nix develop ./vendor/apex -c make check"
	nix develop "$ROOT/vendor/apex" -c make -C "$ROOT/vendor/apex" check
fi
A64_C="$ROOT/vendor/apex/build/aarch64/apex_c_smoke.elf"
A64_CPP="$ROOT/vendor/apex/build/aarch64/apex_cpp_smoke.elf"
X64_C="$ROOT/vendor/apex/build/x86_64/apex_c_smoke.elf"
X64_CPP="$ROOT/vendor/apex/build/x86_64/apex_cpp_smoke.elf"
for elf in "$A64_C" "$A64_CPP" "$X64_C" "$X64_CPP"; do
	[ -f "$elf" ] || err "missing $elf (build vendor/apex first)"
done

if [ "${R9_BOOTSTRAP_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== bootstrap: r9-elfcheck (STD-K06 + RUNTIME-MIX)"
	cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml"
	ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
	[ -x "$ELFCHECK" ] || err "r9-elfcheck was not built"
	ELFCHECK_LOG="$R9_GATE_OUT/r9-elfcheck.log"
	"$ELFCHECK" --deny-warnings "$A64_C" "$A64_CPP" "$X64_C" "$X64_CPP" \
		| tee "$ELFCHECK_LOG"
	if grep -q 'RUNTIME-MIX' "$ELFCHECK_LOG"; then
		err "r9-elfcheck found APEX/classic-APE runtime mixing"
	fi
	command -v nm >/dev/null 2>&1 || err "nm is missing; cannot prove APEX marker presence"
	for elf in "$A64_C" "$A64_CPP" "$X64_C" "$X64_CPP"; do
		names="$R9_GATE_OUT/$(basename "$elf").nm"
		nm "$elf" > "$names" 2>/dev/null || err "nm cannot read $elf"
		grep -qE '[[:space:]]r9_(bind|seek|segattach)$' "$names" \
			|| err "$elf carries no APEX marker"
		if grep -qE '[[:space:]](_main|_argc|_argv|_envp|_systrap)$' "$names"; then
			err "$elf carries a classic-APE marker beside the APEX runtime"
		fi
	done
	echo "== bootstrap: r9-elfcheck PASS — APEX-only markers, no RUNTIME-MIX"
fi

# --- the disposable bootfs overlay ------------------------------------
if [ "${R9_BOOTSTRAP_SKIP_IMAGE:-0}" != "1" ]; then
	echo "== bootstrap: assembling bootfs (cargo xtask image --arch aarch64 --image bootfs)"
	( cd "$ROOT" && cargo xtask image --arch aarch64 --image bootfs )
fi
STAGE="$ROOT/target/images/aarch64/bootfs.stage"
[ -d "$STAGE" ] || err "$STAGE missing (run cargo xtask image --arch aarch64 --image bootfs)"
[ -d "$STAGE/arm64/bin" ] || err "$STAGE has no /arm64/bin"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="bootstrap-apex-$$-$(date +%s)"
cleanup() {
	status=$?
	pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
	chmod -R u+w "$TMPD" 2>/dev/null || true
	rm -rf "$TMPD" 2>/dev/null || true
	exit "$status"
}
trap cleanup EXIT

ROOTFS="$TMPD/root"
mkdir -p "$ROOTFS"
cp -a "$STAGE/." "$ROOTFS/"

# The carried bootstrap compilers and their runtime.
install -m 0755 "$HARVEY/arm64/bin/7c" "$ROOTFS/arm64/bin/7c"
install -m 0755 "$HARVEY/arm64/bin/7a" "$ROOTFS/arm64/bin/7a"
install -m 0755 "$HARVEY/arm64/bin/7l" "$ROOTFS/arm64/bin/7l"
mkdir -p "$ROOTFS/arm64/include" "$ROOTFS/arm64/lib" "$ROOTFS/sys"
cp -a "$HARVEY/arm64/include/." "$ROOTFS/arm64/include/"
install -m 0644 "$HARVEY/arm64/lib/libc.a" "$ROOTFS/arm64/lib/libc.a"
cp -a "$HARVEY_SRC/sys/include/." "$ROOTFS/sys/include/"
chmod -R u+w "$ROOTFS/arm64/include" "$ROOTFS/sys/include"

# The writable scratch and the two source fixtures.  /tmp stays the
# read-only paqfs path the fixture is staged at; ramfs mounts /n/tmp.
mkdir -p "$ROOTFS/n/tmp"
install -m 0644 "$ROOT/gates/apex/p9hello.c" "$ROOTFS/tmp/p9hello.c"
install -m 0644 "$ROOT/gates/apex/p9tiny.s" "$ROOTFS/tmp/p9tiny.s"

install -m 0755 "$A64_C" "$ROOTFS/arm64/bin/apex_c_smoke"
install -m 0755 "$A64_CPP" "$ROOTFS/arm64/bin/apex_cpp_smoke"

"$R9_MKPAQFS" -o "$TMPD/bootstrap-apex-bootfs.paq" "$ROOTFS"
R9_INITRD="$TMPD/bootstrap-apex-bootfs.paq"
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

R9_SMOKE_LOG="${R9_SMOKE_LOG:-$R9_GATE_OUT/bootstrap-vs-apex-a64.log}"
rm -f "$R9_SMOKE_LOG"

echo "== bootstrap: kernel $R9_KERNEL"
echo "== bootstrap: shape  $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU smp=$R9_SMP"
echo "== bootstrap: image  $R9_INITRD ($(wc -c < "$R9_INITRD" | tr -d ' ') bytes)"
echo "== bootstrap: serial $R9_SMOKE_LOG"

export R9_KERNEL R9_DTB="$DTB" R9_INITRD R9_SMOKE_LOG R9_QEMU
export R9_MACHINE R9_CPU R9_ACCEL R9_SMP R9_RUN_TAG

set +e
expect "$ROOT/gates/apex/bootstrap-vs-apex-a64.expect"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "live SELF-05 gate FAILED (capture: $R9_SMOKE_LOG)"
fi
echo "== bootstrap: PASS — carried 7c/7a/7l and both APEX ELF64 smokes ran on live r9"
exit 0
