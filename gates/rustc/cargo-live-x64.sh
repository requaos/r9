#!/usr/bin/env bash
# gates/rustc/cargo-live-x64.sh — Stage P4 (SELF-06 prep) live native
# offline cargo gate, x86_64.
#
# Validates the native r9 x86_64 cargo binary (static ELF64, no libgit2,
# libcurl, openssl or sqlite) with r9-elfcheck --deny-warnings.  On
# x86_64-linux it assembles a disposable q35 chain-image overlay carrying
# the cargo binary, the installed native r9 rustc sysroot (bin/rustc +
# lib/rustlib/x86_64-unknown-r9), native rust-lld and the libstd_r9 user
# linker script.  Inside r9 (from rc) it stages a multi-crate vendored
# workspace (app -> liba -> libb plus a vendored registry crate tiny-ext),
# runs `cargo build --offline` with no network, executes the produced
# static ELF64, and repeats the whole round twice (2x GREEN).
#
# The q35 live leg needs an x86_64-linux host (grub-mkrescue i386-pc).
# On any other host the ELF check still runs, then the live leg is skipped
# with a named GATE-VENUE not-linux line (exit 0); it is never reported as
# a live green.
#
# IG-D06: the cargo binary and the compiled workspace use only libstd_r9 +
# rust-lld + sys/src/libstd_r9/ld/x86_64-r9-user.ld; APEX is never linked
# into any Rust binary.
#
# Everything the gate writes lives under R9_GATE_OUT (default
# target/gates/selfhost-p4/cargo-live-x64); the committed chain image and
# xtask manifests are read-only inputs.
#
# Env:
#   R9_CARGO_BIN      native x86_64 cargo (default
#                     target/stage0-cargo/x86_64/bin/cargo)
#   R9_RUST_SYSROOT   installed r9 rustc-llvm sysroot (default
#                     target/stage0-rustc-llvm/x86_64/sysroot)
#   R9_RUST_LLD       native r9 rust-lld ELF (default
#                     target/stage0-lld/x86_64/sysroot/lib/rustlib/x86_64-unknown-r9/bin/rust-lld)
#   R9_LDSCRIPT       r9 user linker script (default
#                     sys/src/libstd_r9/ld/x86_64-r9-user.ld)
#   R9_KERNEL_PKG     kernel-x64 package dir (default nix build .#kernel-x64)
#   R9_KERNEL         kernel ELF (default $R9_KERNEL_PKG/kernel-x64.elf)
#   R9_ISO_BUILDER    host r9-iso-builder (default: nix build .#iso-builder)
#   R9_MKPAQFS        host mkpaqfs (default nix build .#r9-mkpaqfs)
#   R9_BOOTFS_STAGE   reuse a chain.stage dir instead of assembling one
#   R9_CARGO_REBUILD_IMAGE=1  force cargo xtask image --arch x86-64 --image chain
#   R9_QEMU           default qemu-system-x86_64
#   R9_ACCEL          auto | kvm | hvf | tcg (default auto)
#   R9_SMP            default 2
#   R9_MEM            default 3072M
#   R9_GATE_OUT       default target/gates/selfhost-p4/cargo-live-x64
#   R9_CARGO_LOG      default $R9_GATE_OUT/cargo-live-x64.log
#   R9_CARGO_SKIP_ELFCHECK=1  skip the pre-boot r9-elfcheck
#
# usage: nix develop -c gates/rustc/cargo-live-x64.sh
# exit 0 on all-pass (or ELF-only + GATE-VENUE skip off x86_64-linux);
# 1 on a failed stage; 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "cargo-live-x64: $*" >&2; exit 2; }

if [ "${R9_CARGO_X64_GATE_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-x86_64 expect cargo; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "qemu/expect/cargo missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_CARGO_X64_GATE_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -f "$ROOT/xtask/manifests/amd64/chain.toml" ] \
	|| err "$ROOT/xtask/manifests/amd64/chain.toml is missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/selfhost-p4/cargo-live-x64}"
mkdir -p "$R9_GATE_OUT"

R9_CARGO_BIN="${R9_CARGO_BIN:-$ROOT/target/stage0-cargo/x86_64/bin/cargo}"
if [ ! -x "$R9_CARGO_BIN" ]; then
	for candidate in \
		"$ROOT/target/stage0-cargo-build-x64/x86_64-unknown-r9/release/cargo" \
		"$ROOT/target/stage0-cargo/x86_64/cargo"; do
		if [ -x "$candidate" ]; then
			R9_CARGO_BIN="$candidate"
			break
		fi
	done
fi
[ -x "$R9_CARGO_BIN" ] \
	|| err "native x86_64 cargo missing at $R9_CARGO_BIN (build with tools/r9-toolchain/scripts/build_stage0_cargo.sh --arch x86_64 or set R9_CARGO_BIN)"

R9_RUST_SYSROOT="${R9_RUST_SYSROOT:-$ROOT/target/stage0-rustc-llvm/x86_64/sysroot}"
[ -x "$R9_RUST_SYSROOT/bin/rustc" ] \
	|| err "rustc-llvm sysroot binary missing: $R9_RUST_SYSROOT/bin/rustc (build with tools/r9-toolchain/scripts/build_stage0_rustc_llvm.sh --arch x86_64)"
[ -d "$R9_RUST_SYSROOT/lib/rustlib/x86_64-unknown-r9/lib" ] \
	|| err "rustc-llvm sysroot std libdir missing: $R9_RUST_SYSROOT/lib/rustlib/x86_64-unknown-r9/lib"

R9_RUST_LLD="${R9_RUST_LLD:-$ROOT/target/stage0-lld/x86_64/sysroot/lib/rustlib/x86_64-unknown-r9/bin/rust-lld}"
if [ ! -f "$R9_RUST_LLD" ] \
	&& [ -f "$R9_RUST_SYSROOT/lib/rustlib/x86_64-unknown-r9/bin/rust-lld" ]; then
	R9_RUST_LLD="$R9_RUST_SYSROOT/lib/rustlib/x86_64-unknown-r9/bin/rust-lld"
fi
[ -f "$R9_RUST_LLD" ] \
	|| err "native r9 rust-lld missing at $R9_RUST_LLD (build with build_stage0_lld.sh --arch x86_64 or set R9_RUST_LLD)"

R9_LDSCRIPT="${R9_LDSCRIPT:-$ROOT/sys/src/libstd_r9/ld/x86_64-r9-user.ld}"
[ -f "$R9_LDSCRIPT" ] || err "missing r9 user linker script: $R9_LDSCRIPT"

CARGO_SIZE=$(wc -c < "$R9_CARGO_BIN" | tr -d ' ')
RUSTC_SIZE=$(wc -c < "$R9_RUST_SYSROOT/bin/rustc" | tr -d ' ')
LLD_SIZE=$(wc -c < "$R9_RUST_LLD" | tr -d ' ')
echo "== cargo-live-x64: cargo    $R9_CARGO_BIN ($CARGO_SIZE bytes)"
echo "== cargo-live-x64: rustc    $R9_RUST_SYSROOT/bin/rustc ($RUSTC_SIZE bytes)"
echo "== cargo-live-x64: rust-lld $R9_RUST_LLD ($LLD_SIZE bytes)"
if [ "$CARGO_SIZE" -gt $((16 * 1024 * 1024)) ] || [ "$RUSTC_SIZE" -gt $((16 * 1024 * 1024)) ]; then
	echo "== cargo-live-x64: note cargo/rustc exceed the 16 MiB mounted-exec staging cap; staged on DEV_ROOT bootfs (demand-paged), not /tmp"
fi

# --- validate cargo/rustc/rust-lld with r9-elfcheck --------------------
if [ "${R9_CARGO_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== cargo-live-x64: r9-elfcheck --deny-warnings (STD-K06)"
	cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml" \
		>"$R9_GATE_OUT/elfcheck-build.log" 2>&1 \
		|| err "building r9-elfcheck failed"
	ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
	[ -x "$ELFCHECK" ] || err "r9-elfcheck was not built"
	"$ELFCHECK" --deny-warnings "$R9_CARGO_BIN" "$R9_RUST_SYSROOT/bin/rustc" "$R9_RUST_LLD" \
		>"$R9_GATE_OUT/r9-elfcheck.log" \
		|| { cat "$R9_GATE_OUT/r9-elfcheck.log" >&2; err "native cargo/rustc/rust-lld failed r9-elfcheck --deny-warnings"; }
	cat "$R9_GATE_OUT/r9-elfcheck.log"
fi

# --- venue: the q35 GRUB ISO channel is x86_64-linux only --------------
if [ "$(uname -s)" != "Linux" ] || [ "$(uname -m)" != "x86_64" ]; then
	echo "GATE-VENUE not-linux — the q35 channel needs an x86_64-linux host (grub-mkrescue i386-pc); cargo x86_64 ELF check passed, live leg skipped"
	exit 0
fi

# --- the kernel, iso-builder and mkpaqfs ------------------------------
if [ -z "${R9_KERNEL_PKG:-}" ]; then
	R9_KERNEL_PKG=$(nix build --no-link --print-out-paths "$ROOT#kernel-x64") \
		|| err "nix build .#kernel-x64 failed"
fi
if [ -z "${R9_KERNEL:-}" ]; then
	R9_KERNEL="$R9_KERNEL_PKG/kernel-x64.elf"
	if [ ! -f "$R9_KERNEL" ]; then
		R9_KERNEL=$(find "$R9_KERNEL_PKG" -name 'kernel-x64.elf' -type f 2>/dev/null | head -1 || true)
	fi
fi
[ -n "${R9_KERNEL:-}" ] && [ -f "$R9_KERNEL" ] || err "kernel-x64.elf not found"

if [ -z "${R9_ISO_BUILDER:-}" ]; then
	R9_ISO_BUILDER=$(nix build --no-link --print-out-paths "$ROOT#iso-builder")/bin/r9-iso-builder \
		|| err "nix build .#iso-builder failed"
fi
[ -x "$R9_ISO_BUILDER" ] || err "R9_ISO_BUILDER=$R9_ISO_BUILDER is not executable"

if [ -z "${R9_MKPAQFS:-}" ]; then
	R9_MKPAQFS=$(nix build --no-link --print-out-paths "$ROOT#r9-mkpaqfs")/bin/mkpaqfs \
		|| err "nix build .#r9-mkpaqfs failed"
fi
[ -x "$R9_MKPAQFS" ] || err "R9_MKPAQFS=$R9_MKPAQFS is not executable"

# --- machine shape ----------------------------------------------------
R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"
R9_ACCEL="${R9_ACCEL:-auto}"
if [ "$R9_ACCEL" = "auto" ]; then
	R9_ACCEL=tcg
	if [ "$(uname -s)" = "Linux" ] && [ "$(uname -m)" = "x86_64" ] \
		&& [ -r /dev/kvm ] \
		&& "$R9_QEMU" -accel help 2>/dev/null | grep -qx 'kvm'; then
		R9_ACCEL=kvm
	elif [ "$(uname -s)" = "Darwin" ] && [ "$(uname -m)" = "x86_64" ] \
		&& "$R9_QEMU" -accel help 2>/dev/null | grep -qx 'hvf'; then
		R9_ACCEL=hvf
	fi
fi
R9_MACHINE="q35"
case "$R9_ACCEL" in
	hvf|kvm) R9_CPU=host ;;
	tcg) R9_CPU=qemu64 ;;
	*) err "R9_ACCEL=$R9_ACCEL: want auto|kvm|hvf|tcg" ;;
esac
R9_SMP="${R9_SMP:-2}"
R9_MEM="${R9_MEM:-3072M}"

# --- chain image stage ------------------------------------------------
if [ -n "${R9_BOOTFS_STAGE:-}" ]; then
	STAGE=$R9_BOOTFS_STAGE
else
	STAGE="$ROOT/target/images/x86_64/chain.stage"
	if [ ! -d "$STAGE" ] || [ "${R9_CARGO_REBUILD_IMAGE:-0}" = "1" ]; then
		echo "== cargo-live-x64: assembling chain image (cargo xtask image --arch x86-64 --image chain)"
		( cd "$ROOT" && cargo xtask image --arch x86-64 --image chain ) \
			>"$R9_GATE_OUT/xtask-image.log" 2>&1 \
			|| { tail -40 "$R9_GATE_OUT/xtask-image.log" >&2; err "cargo xtask image failed"; }
	fi
fi
[ -d "$STAGE" ] || err "$STAGE missing"
[ -d "$STAGE/amd64/bin" ] || err "$STAGE has no /amd64/bin"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="cargo-live-x64-$$-$(date +%s)"
cleanup() {
	status=$?
	pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
	rm -rf "$TMPD"
	exit "$status"
}
trap cleanup EXIT

ROOTFS="$TMPD/root"
mkdir -p "$ROOTFS"
cp -a "$STAGE/." "$ROOTFS/"

# Native r9 cargo + rustc sysroot + rust-lld + user linker script.
mkdir -p "$ROOTFS/amd64/r9-sysroot/bin" \
	"$ROOTFS/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9"
install -m 0755 "$R9_RUST_SYSROOT/bin/rustc" "$ROOTFS/amd64/r9-sysroot/bin/rustc"
cp -a "$R9_RUST_SYSROOT/lib/rustlib/x86_64-unknown-r9/." \
	"$ROOTFS/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/"
mkdir -p "$ROOTFS/amd64/r9"
install -m 0755 "$R9_CARGO_BIN" "$ROOTFS/amd64/r9/cargo"
install -m 0755 "$R9_RUST_LLD" "$ROOTFS/amd64/r9/rust-lld"
install -m 0644 "$R9_LDSCRIPT" "$ROOTFS/amd64/r9/x86_64-r9-user.ld"

# --- multi-crate vendored offline workspace ---------------------------
GATE="$ROOTFS/amd64/cargo-gate"
WS="$GATE/ws"
mkdir -p "$WS/.cargo" "$WS/app/src" "$WS/liba/src" "$WS/libb/src" \
	"$WS/vendor/tiny-ext/src"

cat > "$WS/Cargo.toml" <<'TOML'
[workspace]
members = ["app", "liba", "libb"]
resolver = "2"

[profile.dev]
incremental = false
debug = 0
TOML

cat > "$WS/Cargo.lock" <<'LOCK'
# This file is automatically @generated by Cargo.
# It is not intended for manual editing.
version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = [
 "liba",
 "tiny-ext",
]

[[package]]
name = "liba"
version = "0.1.0"
dependencies = [
 "libb",
 "tiny-ext",
]

[[package]]
name = "libb"
version = "0.1.0"

[[package]]
name = "tiny-ext"
version = "0.1.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
LOCK

cat > "$WS/.cargo/config.toml" <<'CONFIG'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "/amd64/cargo-gate/ws/vendor"

[build]
rustc = "/amd64/r9-sysroot/bin/rustc"
target = "x86_64-unknown-r9"
target-dir = "/tmp/cargo-target"

[target.x86_64-unknown-r9]
linker = "/tmp/rust-lld"
rustflags = [
  "--sysroot", "/amd64/r9-sysroot",
  "-C", "link-arg=-T/tmp/x86_64-r9-user.ld",
  "-C", "link-arg=-zmax-page-size=4096",
  "-C", "link-arg=-znoexecstack",
]
CONFIG

cat > "$WS/app/Cargo.toml" <<'TOML'
[package]
name = "app"
version = "0.1.0"
edition = "2021"

[dependencies]
liba = { path = "../liba" }
tiny-ext = "0.1.0"
TOML
cat > "$WS/app/src/main.rs" <<'RS'
fn main() {
    println!("cargo-live: offline total={}", liba::total());
}
RS

cat > "$WS/liba/Cargo.toml" <<'TOML'
[package]
name = "liba"
version = "0.1.0"
edition = "2021"

[dependencies]
libb = { path = "../libb" }
tiny-ext = "0.1.0"
TOML
cat > "$WS/liba/src/lib.rs" <<'RS'
pub fn total() -> u32 {
    libb::base() + tiny_ext::delta() + 1
}
RS

cat > "$WS/libb/Cargo.toml" <<'TOML'
[package]
name = "libb"
version = "0.1.0"
edition = "2021"
TOML
cat > "$WS/libb/src/lib.rs" <<'RS'
pub fn base() -> u32 {
    20
}
RS

cat > "$WS/vendor/tiny-ext/Cargo.toml" <<'TOML'
[package]
name = "tiny-ext"
version = "0.1.0"
edition = "2021"
TOML
cat > "$WS/vendor/tiny-ext/src/lib.rs" <<'RS'
pub fn delta() -> u32 {
    21
}
RS
cat > "$WS/vendor/tiny-ext/.cargo-checksum.json" <<'JSON'
{"files":{},"package":null}
JSON

cat > "$GATE/run.rc" <<'RC'
CARGO_HOME=/tmp/cargo-home
RUSTC_WRAPPER=/amd64/r9/cargo
R9_CARGO_RUSTC_WRAPPER=1
rm -rf /tmp/cargo-target /tmp/cargo-home
mkdir -p /tmp/cargo-home
cp /amd64/r9/rust-lld /tmp/rust-lld
cp /amd64/r9/x86_64-r9-user.ld /tmp/x86_64-r9-user.ld

/amd64/r9/cargo --version
if (! ~ $status '') {
  echo cargo-live: FAIL version $status
  exit 1
}
echo cargo-live: version ok

cd /amd64/cargo-gate/ws
if (! ~ $status '') {
  echo cargo-live: FAIL cd $status
  exit 1
}
/amd64/r9/cargo build --offline
if (! ~ $status '') {
  echo cargo-live: FAIL build $status
  exit 1
}
echo cargo-live: build ok

/tmp/cargo-target/x86_64-unknown-r9/debug/app
if (! ~ $status '') {
  echo cargo-live: FAIL run $status
  exit 1
}
echo cargo-live: run ok
echo cargo-live: round done
RC

# 64 KiB paqfs blocks keep the cargo/rustc binaries and std rlibs within
# the per-file cap.
"$R9_MKPAQFS" -b 65535 -o "$TMPD/cargo-live-bootfs.paq" "$ROOTFS"
BOOTFS="$TMPD/cargo-live-bootfs.paq"
[ -s "$BOOTFS" ] || err "mkpaqfs produced an empty image"

mkdir -p "$TMPD/iso"
if ! "$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD/iso" --append="debug=proc" \
	"$BOOTFS" bootfs.paq >"$R9_GATE_OUT/iso-builder.log" 2>&1; then
	tail -40 "$R9_GATE_OUT/iso-builder.log" >&2 || true
	err "r9-iso-builder failed"
fi
R9_ISO="$TMPD/iso/boot.iso"
[ -s "$R9_ISO" ] || err "iso-builder produced an empty $R9_ISO"

R9_CARGO_LOG="${R9_CARGO_LOG:-$R9_GATE_OUT/cargo-live-x64.log}"
rm -f "$R9_CARGO_LOG"

echo "== cargo-live-x64: kernel $R9_KERNEL"
echo "== cargo-live-x64: shape  $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU smp=$R9_SMP mem=$R9_MEM"
echo "== cargo-live-x64: image  $R9_ISO ($(wc -c < "$R9_ISO" | tr -d ' ') bytes)"
echo "== cargo-live-x64: cargo  $R9_CARGO_BIN"
echo "== cargo-live-x64: sysroot $R9_RUST_SYSROOT"
echo "== cargo-live-x64: lld    $R9_RUST_LLD"
echo "== cargo-live-x64: serial $R9_CARGO_LOG"

export R9_KERNEL R9_ISO R9_CARGO_LOG R9_QEMU
export R9_MACHINE R9_CPU R9_ACCEL R9_SMP R9_MEM R9_RUN_TAG

set +e
expect "$ROOT/gates/rustc/cargo-live-x64.expect"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "live cargo x86_64 gate FAILED (capture: $R9_CARGO_LOG)"
fi
echo "== cargo-live-x64: PASS — native cargo built and ran a vendored multi-crate workspace offline twice on live r9"
exit 0
