#!/usr/bin/env bash
# gates/rustc/rustc-llvm-live-a64.sh — Stage P3 (SELF-04) live native
# rustc (LLVM backend) gate.
#
# Boots the aarch64 virtshell kernel under QEMU with a disposable bootfs
# overlay carrying the installed native r9 rustc-llvm sysroot (bin/rustc +
# lib/rustlib/aarch64-unknown-r9), native rust-lld, the libstd_r9 user
# linker script and hello.rs.  Before boot it validates rustc and rust-lld
# with r9-elfcheck --deny-warnings.  From rc it runs two consecutive rounds:
#   /arm64/r9-sysroot/bin/rustc --version --verbose
#       -> asserts host aarch64-unknown-r9 + LLVM version 22.1.0
#   rustc -Z codegen-backend=cranelift --version --verbose
#       -> asserts Cranelift version: ... (both backends present)
#   rustc --emit=llvm-ir -C opt-level=3 -Z codegen-backend=llvm ...
#   rustc -C opt-level=3 -Z codegen-backend=llvm -C linker=/tmp/rust-lld ...
#   /tmp/hello
# and scans the whole serial capture for the opt-3 LLVM hello marker twice.
# IG-D06: the compiled hello binary uses only libstd_r9 + rust-lld + the
# sys/src/libstd_r9/ld/aarch64-r9-user.ld layout; APEX is never linked into
# Rust user binaries (the compiler binary itself links APEX/libc++ for LLVM).
#
# Everything the gate writes lives under R9_GATE_OUT (default
# target/gates/selfhost-p3/rustc-llvm-live-a64); committed bootfs.stage
# and xtask manifests are read-only inputs.
#
# Env:
#   R9_RUST_SYSROOT   installed r9 rustc-llvm sysroot (default
#                     target/stage0-rustc-llvm/aarch64/sysroot)
#   R9_RUST_LLD       native r9 rust-lld ELF (default
#                     target/stage0-lld/aarch64/sysroot/lib/rustlib/aarch64-unknown-r9/bin/rust-lld)
#   R9_LDSCRIPT       r9 user linker script (default
#                     sys/src/libstd_r9/ld/aarch64-r9-user.ld)
#   R9_KERNEL_PKG     kernel-virt package dir (default: nix build .#kernel-virt)
#   R9_KERNEL         kernel ELF (default $R9_KERNEL_PKG/kernel-virt.elf)
#   R9_DTB_SRC        DTB (default $R9_KERNEL_PKG/aarch64/lib/virt-gicv3.dtb)
#   R9_MKPAQFS        host mkpaqfs (default nix build .#r9-mkpaqfs)
#   R9_BOOTFS_STAGE   reuse a bootfs.stage dir instead of assembling one
#   R9_RUSTC_LLVM_REBUILD_IMAGE=1  force cargo xtask image --arch aarch64 --image bootfs
#   R9_QEMU           default qemu-system-aarch64
#   R9_ACCEL          auto | hvf | kvm | tcg (default auto)
#   R9_SMP            default 2
#   R9_MEM            default 3072M
#   R9_GATE_OUT       default target/gates/selfhost-p3/rustc-llvm-live-a64
#   R9_RUSTC_LLVM_LOG default $R9_GATE_OUT/rustc-llvm-live-a64.log
#   R9_RUSTC_LLVM_SKIP_ELFCHECK=1  skip the pre-boot r9-elfcheck
#
# usage: nix develop -c gates/rustc/rustc-llvm-live-a64.sh
# exit 0 on all-pass; 1 on a failed stage; 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "rustc-llvm-live-a64: $*" >&2; exit 2; }

if [ "${R9_RUSTC_LLVM_GATE_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-aarch64 fdtput expect cargo; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "qemu/fdtput/expect/cargo missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_RUSTC_LLVM_GATE_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -f "$ROOT/xtask/manifests/arm64/bootfs.toml" ] \
	|| err "$ROOT/xtask/manifests/arm64/bootfs.toml is missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/selfhost-p3/rustc-llvm-live-a64}"
mkdir -p "$R9_GATE_OUT"

R9_RUST_SYSROOT="${R9_RUST_SYSROOT:-$ROOT/target/stage0-rustc-llvm/aarch64/sysroot}"
[ -x "$R9_RUST_SYSROOT/bin/rustc" ] \
	|| err "rustc-llvm sysroot binary missing: $R9_RUST_SYSROOT/bin/rustc (build with tools/r9-toolchain/scripts/build_stage0_rustc_llvm.sh --arch aarch64)"
[ -d "$R9_RUST_SYSROOT/lib/rustlib/aarch64-unknown-r9/lib" ] \
	|| err "rustc-llvm sysroot std libdir missing: $R9_RUST_SYSROOT/lib/rustlib/aarch64-unknown-r9/lib"

R9_RUST_LLD="${R9_RUST_LLD:-$ROOT/target/stage0-lld/aarch64/sysroot/lib/rustlib/aarch64-unknown-r9/bin/rust-lld}"
if [ ! -f "$R9_RUST_LLD" ] \
	&& [ -f "$R9_RUST_SYSROOT/lib/rustlib/aarch64-unknown-r9/bin/rust-lld" ]; then
	R9_RUST_LLD="$R9_RUST_SYSROOT/lib/rustlib/aarch64-unknown-r9/bin/rust-lld"
fi
[ -f "$R9_RUST_LLD" ] \
	|| err "native r9 rust-lld missing at $R9_RUST_LLD (build with build_stage0_lld.sh --arch aarch64 or set R9_RUST_LLD)"

R9_LDSCRIPT="${R9_LDSCRIPT:-$ROOT/sys/src/libstd_r9/ld/aarch64-r9-user.ld}"
[ -f "$R9_LDSCRIPT" ] || err "missing r9 user linker script: $R9_LDSCRIPT"

RUSTC_SIZE=$(wc -c < "$R9_RUST_SYSROOT/bin/rustc" | tr -d ' ')
LLD_SIZE=$(wc -c < "$R9_RUST_LLD" | tr -d ' ')
echo "== rustc-llvm-live-a64: rustc    $R9_RUST_SYSROOT/bin/rustc ($RUSTC_SIZE bytes)"
echo "== rustc-llvm-live-a64: rust-lld $R9_RUST_LLD ($LLD_SIZE bytes)"
if [ "$RUSTC_SIZE" -gt $((16 * 1024 * 1024)) ]; then
	echo "== rustc-llvm-live-a64: note rustc exceeds the 16 MiB mounted-exec staging cap; staged on DEV_ROOT bootfs (demand-paged), not /tmp"
fi

if [ "${R9_RUSTC_LLVM_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== rustc-llvm-live-a64: r9-elfcheck --deny-warnings (STD-K06)"
	cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml" \
		>"$R9_GATE_OUT/elfcheck-build.log" 2>&1 \
		|| err "building r9-elfcheck failed"
	ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
	[ -x "$ELFCHECK" ] || err "r9-elfcheck was not built"
	"$ELFCHECK" --deny-warnings "$R9_RUST_SYSROOT/bin/rustc" "$R9_RUST_LLD" \
		>"$R9_GATE_OUT/r9-elfcheck.log" \
		|| { cat "$R9_GATE_OUT/r9-elfcheck.log" >&2; err "native rustc-llvm/rust-lld failed r9-elfcheck --deny-warnings"; }
	cat "$R9_GATE_OUT/r9-elfcheck.log"
fi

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
R9_MEM="${R9_MEM:-3072M}"

# --- bootfs stage -----------------------------------------------------
if [ -n "${R9_BOOTFS_STAGE:-}" ]; then
	STAGE=$R9_BOOTFS_STAGE
else
	STAGE="$ROOT/target/images/aarch64/bootfs.stage"
	if [ ! -d "$STAGE" ] || [ "${R9_RUSTC_LLVM_REBUILD_IMAGE:-0}" = "1" ]; then
		echo "== rustc-llvm-live-a64: assembling bootfs (cargo xtask image --arch aarch64 --image bootfs)"
		( cd "$ROOT" && cargo xtask image --arch aarch64 --image bootfs ) \
			>"$R9_GATE_OUT/xtask-image.log" 2>&1 \
			|| { tail -40 "$R9_GATE_OUT/xtask-image.log" >&2; err "cargo xtask image failed"; }
	fi
fi
[ -d "$STAGE" ] || err "$STAGE missing"
[ -d "$STAGE/arm64/bin" ] || err "$STAGE has no /arm64/bin"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="rustc-llvm-live-a64-$$-$(date +%s)"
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

# The installed rustc-llvm sysroot: bin/rustc + std rlibs + target JSON/ld script.
mkdir -p "$ROOTFS/arm64/r9-sysroot/bin" \
	"$ROOTFS/arm64/r9-sysroot/lib/rustlib/aarch64-unknown-r9"
install -m 0755 "$R9_RUST_SYSROOT/bin/rustc" "$ROOTFS/arm64/r9-sysroot/bin/rustc"
cp -a "$R9_RUST_SYSROOT/lib/rustlib/aarch64-unknown-r9/." \
	"$ROOTFS/arm64/r9-sysroot/lib/rustlib/aarch64-unknown-r9/"

# Injected for the guest /tmp venue: native r9 rust-lld, linker script, hello.rs.
mkdir -p "$ROOTFS/arm64/r9"
install -m 0755 "$R9_RUST_LLD" "$ROOTFS/arm64/r9/rust-lld"
install -m 0644 "$R9_LDSCRIPT" "$ROOTFS/arm64/r9/aarch64-r9-user.ld"
cat > "$ROOTFS/arm64/r9/hello.rs" <<'EOF'
fn main() {
    let value: i32 = (1..=6).map(|x| x * x).sum();
    println!("rustc-llvm-live: opt3 hello on r9 ({})", value);
}
EOF

"$R9_MKPAQFS" -b 65535 -o "$TMPD/rustc-llvm-bootfs.paq" "$ROOTFS"
R9_INITRD="$TMPD/rustc-llvm-bootfs.paq"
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
fdtput -t s "$DTB" /chosen bootargs "debug=proc"

R9_RUSTC_LLVM_LOG="${R9_RUSTC_LLVM_LOG:-$R9_GATE_OUT/rustc-llvm-live-a64.log}"
rm -f "$R9_RUSTC_LLVM_LOG"

echo "== rustc-llvm-live-a64: kernel $R9_KERNEL"
echo "== rustc-llvm-live-a64: shape  $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU smp=$R9_SMP mem=$R9_MEM"
echo "== rustc-llvm-live-a64: image  $R9_INITRD ($(wc -c < "$R9_INITRD" | tr -d ' ') bytes)"
echo "== rustc-llvm-live-a64: sysroot $R9_RUST_SYSROOT"
echo "== rustc-llvm-live-a64: lld    $R9_RUST_LLD"
echo "== rustc-llvm-live-a64: serial $R9_RUSTC_LLVM_LOG"

export R9_KERNEL R9_DTB="$DTB" R9_INITRD R9_RUSTC_LLVM_LOG R9_QEMU
export R9_MACHINE R9_CPU R9_ACCEL R9_SMP R9_MEM R9_RUN_TAG

set +e
expect "$ROOT/gates/rustc/rustc-llvm-live-a64.expect"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "live rustc-llvm gate FAILED (capture: $R9_RUSTC_LLVM_LOG)"
fi
echo "== rustc-llvm-live-a64: PASS — native rustc (LLVM backend, -O3) compiled, linked and ran hello.rs twice on live r9"
exit 0
