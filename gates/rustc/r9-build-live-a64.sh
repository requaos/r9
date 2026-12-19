#!/usr/bin/env bash
# gates/rustc/r9-build-live-a64.sh — live native r9-build gate (SELF-01 Stage P2).
#
# Boots the aarch64 virtshell kernel under QEMU with a disposable bootfs
# overlay carrying the installed r9 rustc sysroot (bin/rustc +
# lib/rustlib/aarch64-unknown-r9), the native r9 rust-lld, the libstd_r9 user
# linker script, the cross-built native r9-build driver and a staged
# multi-crate workspace: a feature-gated library crate, a proc-macro crate
# (both a --crate-type proc-macro metadata invocation and a static ELF64
# server binary invoked with --cfg r9_procmacro_srv), and a binary crate.
# From rc it runs:
#   /tmp/r9-build --manifest-path .../Cargo.toml --package app --features extras \
#       --target aarch64-unknown-r9 --sysroot /arm64/r9-sysroot \
#       --rustc /arm64/r9-sysroot/bin/rustc --linker /tmp/rust-lld \
#       --link-script /tmp/aarch64-r9-user.ld --out-dir /tmp/r9build-out --verbose
#   /tmp/r9build-out/dev/app
# and asserts the output and clean exit-0 wait record.  IG-D06: the Rust
# std/proc-macro side is linked only by rust-lld with the libstd_r9 user
# linker script; APEX is never linked into Rust binaries.
#
# Everything the gate writes lives under R9_GATE_OUT (default
# target/gates/selfhost-p2/r9-build-live-a64); the committed bootfs stage and
# xtask manifests are read-only inputs.
#
# Env:
#   R9_R9BUILD_ELF    native r9-build ELF (default
#                     target/gates/selfhost-p2b/artifacts/aarch64/r9-build)
#   R9_RUST_SYSROOT   installed r9 rustc sysroot (default
#                     target/stage0-rustc-clif/aarch64/sysroot)
#   R9_RUST_LLD       native r9 rust-lld ELF (default
#                     target/stage0-lld/aarch64/sysroot/lib/rustlib/aarch64-unknown-r9/bin/rust-lld)
#   R9_LDSCRIPT       r9 user linker script (default
#                     sys/src/libstd_r9/ld/aarch64-r9-user.ld)
#   R9_KERNEL_PKG     kernel-virt package dir (default nix build .#kernel-virt)
#   R9_KERNEL         kernel ELF (default $R9_KERNEL_PKG/kernel-virt.elf)
#   R9_DTB_SRC        DTB (default $R9_KERNEL_PKG/aarch64/lib/virt-gicv3.dtb)
#   R9_MKPAQFS        host mkpaqfs (default nix build .#r9-mkpaqfs)
#   R9_BOOTFS_STAGE   reuse a bootfs.stage dir instead of assembling one
#   R9_R9BUILD_REBUILD_IMAGE=1  force cargo xtask image --arch aarch64 --image bootfs
#   R9_QEMU           default qemu-system-aarch64
#   R9_ACCEL          auto | hvf | kvm | tcg (default auto)
#   R9_SMP            default 2
#   R9_MEM            default 2048M
#   R9_GATE_OUT       default target/gates/selfhost-p2/r9-build-live-a64
#   R9_R9BUILD_LOG    default $R9_GATE_OUT/r9-build-live-a64.log
#
# usage: nix develop -c gates/rustc/r9-build-live-a64.sh
# exit 0 on all-pass; 1 on a failed stage; 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "r9-build-live-a64: $*" >&2; exit 2; }

if [ "${R9_R9BUILD_GATE_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-aarch64 fdtput expect cargo; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "qemu/fdtput/expect/cargo missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_R9BUILD_GATE_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -f "$ROOT/xtask/manifests/arm64/bootfs.toml" ] \
	|| err "$ROOT/xtask/manifests/arm64/bootfs.toml is missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/selfhost-p2/r9-build-live-a64}"
mkdir -p "$R9_GATE_OUT"

R9_R9BUILD_ELF="${R9_R9BUILD_ELF:-$ROOT/target/gates/selfhost-p2b/artifacts/aarch64/r9-build}"
[ -f "$R9_R9BUILD_ELF" ] \
	|| err "r9-build ELF missing: $R9_R9BUILD_ELF (build with tools/r9-toolchain/crates/r9-build/scripts/cross_build.sh)"

R9_RUST_SYSROOT="${R9_RUST_SYSROOT:-$ROOT/target/stage0-rustc-clif/aarch64/sysroot}"
[ -x "$R9_RUST_SYSROOT/bin/rustc" ] \
	|| err "rustc sysroot binary missing: $R9_RUST_SYSROOT/bin/rustc (build with build_stage0_rustc_clif.sh)"
[ -d "$R9_RUST_SYSROOT/lib/rustlib/aarch64-unknown-r9/lib" ] \
	|| err "rustc sysroot std libdir missing: $R9_RUST_SYSROOT/lib/rustlib/aarch64-unknown-r9/lib"

R9_RUST_LLD="${R9_RUST_LLD:-$ROOT/target/stage0-lld/aarch64/sysroot/lib/rustlib/aarch64-unknown-r9/bin/rust-lld}"
if [ ! -f "$R9_RUST_LLD" ] \
	&& [ -f "$R9_RUST_SYSROOT/lib/rustlib/aarch64-unknown-r9/bin/rust-lld" ]; then
	R9_RUST_LLD="$R9_RUST_SYSROOT/lib/rustlib/aarch64-unknown-r9/bin/rust-lld"
fi
[ -f "$R9_RUST_LLD" ] \
	|| err "native r9 rust-lld missing at $R9_RUST_LLD (build with build_stage0_lld.sh --arch aarch64 or set R9_RUST_LLD)"

R9_LDSCRIPT="${R9_LDSCRIPT:-$ROOT/sys/src/libstd_r9/ld/aarch64-r9-user.ld}"
[ -f "$R9_LDSCRIPT" ] || err "missing r9 user linker script: $R9_LDSCRIPT"

# Validate the native r9-build ELF with r9-elfcheck --deny-warnings.
ELFCHECK="${R9_ELFCHECK:-$ROOT/target/gates/selfhost-p2b/elfcheck-target/debug/r9-elfcheck}"
if [ ! -x "$ELFCHECK" ]; then
	CARGO_TARGET_DIR="$ROOT/target/gates/selfhost-p2b/elfcheck-target" \
		cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml" \
		--quiet >"$R9_GATE_OUT/elfcheck-build.log" 2>&1 \
		|| err "building r9-elfcheck failed"
	ELFCHECK="$ROOT/target/gates/selfhost-p2b/elfcheck-target/debug/r9-elfcheck"
fi
[ -x "$ELFCHECK" ] || err "r9-elfcheck missing at $ELFCHECK"
"$ELFCHECK" --deny-warnings "$R9_R9BUILD_ELF" >"$R9_GATE_OUT/r9-elfcheck.log" \
	|| { cat "$R9_GATE_OUT/r9-elfcheck.log" >&2; err "r9-build failed r9-elfcheck --deny-warnings"; }
cat "$R9_GATE_OUT/r9-elfcheck.log"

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
R9_MEM="${R9_MEM:-2048M}"

# --- bootfs stage -----------------------------------------------------
if [ -n "${R9_BOOTFS_STAGE:-}" ]; then
	STAGE=$R9_BOOTFS_STAGE
else
	STAGE="$ROOT/target/images/aarch64/bootfs.stage"
	if [ ! -d "$STAGE" ] || [ "${R9_R9BUILD_REBUILD_IMAGE:-0}" = "1" ]; then
		echo "== r9-build: assembling bootfs (cargo xtask image --arch aarch64 --image bootfs)"
		( cd "$ROOT" && cargo xtask image --arch aarch64 --image bootfs )
	fi
fi
[ -d "$STAGE" ] || err "$STAGE missing"
[ -d "$STAGE/arm64/bin" ] || err "$STAGE has no /arm64/bin"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9-build-live-$$-$(date +%s)"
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

# The installed rustc sysroot: bin/rustc + std rlibs + target JSON/ld script.
mkdir -p "$ROOTFS/arm64/r9-sysroot/bin" \
	"$ROOTFS/arm64/r9-sysroot/lib/rustlib/aarch64-unknown-r9"
install -m 0755 "$R9_RUST_SYSROOT/bin/rustc" "$ROOTFS/arm64/r9-sysroot/bin/rustc"
cp -a "$R9_RUST_SYSROOT/lib/rustlib/aarch64-unknown-r9/." \
	"$ROOTFS/arm64/r9-sysroot/lib/rustlib/aarch64-unknown-r9/"

# Injected for the guest /tmp or /arm64 venue.
mkdir -p "$ROOTFS/arm64/r9"
install -m 0755 "$R9_R9BUILD_ELF" "$ROOTFS/arm64/r9/r9-build"
install -m 0755 "$R9_RUST_LLD" "$ROOTFS/arm64/r9/rust-lld"
install -m 0644 "$R9_LDSCRIPT" "$ROOTFS/arm64/r9/aarch64-r9-user.ld"

# Staged multi-crate workspace: feature-gated library, static proc-macro
# crate (metadata + pipe server) and binary crate using both.
#
# Known toolchain prerequisite for the proc-macro stage: the built-in
# aarch64-unknown-r9 target currently leaves dynamic_linking=false (so rustc
# drops `--crate-type proc-macro`) and the Stage-0B sysroot does not install
# a libproc_macro crate.  This gate refuses to fake a pass while those are
# missing; it stops with rustc's diagnostic at the proc-macro metadata step.
WS="$ROOTFS/arm64/r9/r9build-ws"
mkdir -p "$WS/base-lib/src" "$WS/r9mac/src" "$WS/app/src"
cat > "$WS/Cargo.toml" <<'EOF'
[workspace]
resolver = "2"
members = ["base-lib", "r9mac", "app"]
default-members = ["app"]

[profile.dev]
panic = "abort"
opt-level = 1
debug = 0
strip = "none"
EOF
cat > "$WS/base-lib/Cargo.toml" <<'EOF'
[package]
name = "base-lib"
version = "0.1.0"
edition = "2024"

[features]
extra = []
EOF
cat > "$WS/base-lib/src/lib.rs" <<'EOF'
pub fn banner() -> &'static str {
    if cfg!(feature = "extra") { "lib-extra" } else { "lib-base" }
}
EOF
cat > "$WS/r9mac/Cargo.toml" <<'EOF'
[package]
name = "r9mac"
version = "0.1.0"
edition = "2021"

[lib]
proc-macro = true
EOF
cat > "$WS/r9mac/src/lib.rs" <<'EOF'
#[cfg(not(r9_procmacro_srv))]
extern crate proc_macro;

#[cfg(not(r9_procmacro_srv))]
#[proc_macro]
pub fn answer(_input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    proc_macro::TokenStream::new()
}

#[cfg(r9_procmacro_srv)]
fn main() {
    use std::io::{Read, Write};

    const MAX_FRAME: usize = 1 << 20;

    fn read_u32(buf: &[u8], pos: &mut usize) -> Option<u32> {
        let end = pos.checked_add(4)?;
        let bytes = buf.get(*pos..end)?;
        *pos = end;
        Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read_str(buf: &[u8], pos: &mut usize) -> Option<String> {
        let len = read_u32(buf, pos)? as usize;
        let end = pos.checked_add(len)?;
        let bytes = buf.get(*pos..end)?;
        *pos = end;
        String::from_utf8(bytes.to_vec()).ok()
    }

    fn push_str(out: &mut Vec<u8>, value: &str) {
        out.extend_from_slice(&(value.len() as u32).to_be_bytes());
        out.extend_from_slice(value.as_bytes());
    }

    fn write_frame(stdout: &mut std::io::Stdout, payload: &[u8]) {
        stdout.write_all(&(payload.len() as u32).to_be_bytes()).unwrap();
        stdout.write_all(payload).unwrap();
        stdout.flush().unwrap();
    }

    let mut stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    loop {
        let mut header = [0u8; 4];
        if stdin.read_exact(&mut header).is_err() {
            return;
        }
        let len = u32::from_be_bytes(header) as usize;
        if len > MAX_FRAME {
            std::process::exit(2);
        }
        let mut payload = vec![0u8; len];
        if stdin.read_exact(&mut payload).is_err() {
            std::process::exit(2);
        }
        let mut out = Vec::new();
        match payload.first().copied() {
            Some(1) => {
                out.push(1);
                out.extend_from_slice(&1u16.to_be_bytes());
                push_str(&mut out, "r9-build-live/r9mac");
            }
            Some(2) => {
                out.push(2);
                out.extend_from_slice(&1u32.to_be_bytes());
                push_str(&mut out, "answer");
                out.push(3);
            }
            Some(5) => {
                let mut pos = 1;
                let name = read_str(&payload, &mut pos).unwrap_or_default();
                let _input = read_str(&payload, &mut pos).unwrap_or_default();
                if name == "answer" {
                    out.push(3);
                    push_str(&mut out, "40 + 2");
                } else {
                    out.push(4);
                    out.push(1);
                    push_str(&mut out, "unknown macro");
                }
            }
            Some(6) => {
                out.push(5);
                write_frame(&mut stdout, &out);
                return;
            }
            _ => {
                out.push(4);
                out.push(2);
                push_str(&mut out, "unsupported request");
            }
        }
        write_frame(&mut stdout, &out);
    }
}
EOF
cat > "$WS/app/Cargo.toml" <<'EOF'
[package]
name = "app"
version = "0.1.0"
edition = "2024"

[features]
default = []
extras = ["base-lib/extra"]

[dependencies]
base-lib = { path = "../base-lib" }
r9mac = { path = "../r9mac" }
EOF
cat > "$WS/app/src/main.rs" <<'EOF'
fn main() {
    println!("r9-build-live: {} {}", base_lib::banner(), r9mac::answer!());
}
EOF

# 32 KiB+ paqfs blocks keep the 90 MiB rustc and std rlibs under the
# per-file cap at the default 4 KiB block size.
"$R9_MKPAQFS" -b 65535 -o "$TMPD/r9-build-bootfs.paq" "$ROOTFS"
R9_INITRD="$TMPD/r9-build-bootfs.paq"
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

R9_R9BUILD_LOG="${R9_R9BUILD_LOG:-$R9_GATE_OUT/r9-build-live-a64.log}"
rm -f "$R9_R9BUILD_LOG"

echo "== r9-build: kernel  $R9_KERNEL"
echo "== r9-build: shape   $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU smp=$R9_SMP mem=$R9_MEM"
echo "== r9-build: image   $R9_INITRD ($(wc -c < "$R9_INITRD" | tr -d ' ') bytes)"
echo "== r9-build: driver  $R9_R9BUILD_ELF"
echo "== r9-build: sysroot $R9_RUST_SYSROOT"
echo "== r9-build: lld     $R9_RUST_LLD"
echo "== r9-build: serial  $R9_R9BUILD_LOG"

export R9_KERNEL R9_DTB="$DTB" R9_INITRD R9_R9BUILD_LOG R9_QEMU
export R9_MACHINE R9_CPU R9_ACCEL R9_SMP R9_MEM R9_RUN_TAG

set +e
expect "$ROOT/gates/rustc/r9-build-live-a64.expect"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "live r9-build gate FAILED (capture: $R9_R9BUILD_LOG)"
fi
echo "== r9-build: PASS — native r9-build compiled and ran the staged workspace on live r9"
exit 0
