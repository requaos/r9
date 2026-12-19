#!/usr/bin/env bash
# gates/rustc/rustc-procmacro-a64.sh — live static proc-macro gate (SELF-01 Stage P2).
#
# Boots the aarch64 virtshell kernel under QEMU with a disposable bootfs
# overlay carrying the installed r9 rustc sysroot (bin/rustc +
# lib/rustlib/aarch64-unknown-r9), the native r9 rust-lld, the libstd_r9 user
# linker script and two Rust sources: a proc-macro crate (derive + attribute
# macro) and a consumer crate.  From rc it runs:
#   /arm64/r9-sysroot/bin/rustc --crate-type proc-macro ... r9pm_demo.rs
#   ls /tmp/pm  (asserts libr9pm_demo.r9pm + libr9pm_demo.rmeta)
#   /arm64/r9-sysroot/bin/rustc --extern r9pm_demo=/tmp/pm/libr9pm_demo.r9pm ...
#   /tmp/consumer
# and asserts the macro expansion output and clean exit-0 wait record.
# IG-D06: the Rust std/proc-macro side is linked only by rust-lld with the
# libstd_r9 user linker script; APEX is never linked into Rust binaries.
#
# Everything the gate writes lives under R9_GATE_OUT (default
# target/gates/selfhost-p2/rustc-procmacro-a64); the committed bootfs stage and
# xtask manifests are read-only inputs.
#
# Env:
#   R9_RUST_SYSROOT   installed r9 rustc sysroot (default
#                     target/stage0-rustc-clif/aarch64/sysroot)
#   R9_PROCMACRO_SKIP_ELFCHECK=1  skip host r9-elfcheck of rustc/.r9pm
#   R9_RUST_LLD       native r9 rust-lld ELF (default
#                     target/stage0-lld/aarch64/sysroot/lib/rustlib/aarch64-unknown-r9/bin/rust-lld)
#   R9_LDSCRIPT       r9 user linker script (default
#                     sys/src/libstd_r9/ld/aarch64-r9-user.ld)
#   R9_KERNEL_PKG     kernel-virt package dir (default: nix build .#kernel-virt)
#   R9_KERNEL         kernel ELF (default $R9_KERNEL_PKG/kernel-virt.elf)
#   R9_DTB_SRC        DTB (default $R9_KERNEL_PKG/aarch64/lib/virt-gicv3.dtb)
#   R9_MKPAQFS        host mkpaqfs (default nix build .#r9-mkpaqfs)
#   R9_BOOTFS_STAGE   reuse a bootfs.stage dir instead of assembling one
#   R9_PROCMACRO_REBUILD_IMAGE=1  force cargo xtask image --arch aarch64 --image bootfs
#   R9_QEMU           default qemu-system-aarch64
#   R9_ACCEL          auto | hvf | kvm | tcg (default auto)
#   R9_SMP            default 2
#   R9_MEM            default 2048M
#   R9_GATE_OUT       default target/gates/selfhost-p2/rustc-procmacro-a64
#   R9_PROCMACRO_LOG  default $R9_GATE_OUT/rustc-procmacro-a64.log
#
# usage: nix develop -c gates/rustc/rustc-procmacro-a64.sh
# exit 0 on all-pass; 1 on a failed stage; 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "rustc-procmacro-a64: $*" >&2; exit 2; }

if [ "${R9_PROCMACRO_GATE_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-aarch64 fdtput expect cargo; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "qemu/fdtput/expect/cargo missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_PROCMACRO_GATE_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -f "$ROOT/xtask/manifests/arm64/bootfs.toml" ] \
	|| err "$ROOT/xtask/manifests/arm64/bootfs.toml is missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/selfhost-p2/rustc-procmacro-a64}"
mkdir -p "$R9_GATE_OUT"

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

ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
if [ "${R9_PROCMACRO_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== procmacro: r9-elfcheck --deny-warnings (rebuilt rustc)"
	cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml" \
		>"$R9_GATE_OUT/elfcheck-build.log" 2>&1 \
		|| err "building r9-elfcheck failed"
	[ -x "$ELFCHECK" ] || err "r9-elfcheck was not built"
	"$ELFCHECK" --deny-warnings "$R9_RUST_SYSROOT/bin/rustc" \
		>"$R9_GATE_OUT/r9-elfcheck-rustc.log" \
		|| { cat "$R9_GATE_OUT/r9-elfcheck-rustc.log" >&2; err "rebuilt rustc failed r9-elfcheck --deny-warnings"; }
	cat "$R9_GATE_OUT/r9-elfcheck-rustc.log"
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
R9_MEM="${R9_MEM:-2048M}"

# --- bootfs stage -----------------------------------------------------
if [ -n "${R9_BOOTFS_STAGE:-}" ]; then
	STAGE=$R9_BOOTFS_STAGE
else
	STAGE="$ROOT/target/images/aarch64/bootfs.stage"
	if [ ! -d "$STAGE" ] || [ "${R9_PROCMACRO_REBUILD_IMAGE:-0}" = "1" ]; then
		echo "== procmacro: assembling bootfs (cargo xtask image --arch aarch64 --image bootfs)"
		( cd "$ROOT" && cargo xtask image --arch aarch64 --image bootfs )
	fi
fi
[ -d "$STAGE" ] || err "$STAGE missing"
[ -d "$STAGE/arm64/bin" ] || err "$STAGE has no /arm64/bin"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="rustc-procmacro-$$-$(date +%s)"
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

# Injected for the guest /tmp venue: native r9 rust-lld, linker script and
# the proc-macro + consumer pair.
mkdir -p "$ROOTFS/arm64/r9"
install -m 0755 "$R9_RUST_LLD" "$ROOTFS/arm64/r9/rust-lld"
install -m 0644 "$R9_LDSCRIPT" "$ROOTFS/arm64/r9/aarch64-r9-user.ld"
cat > "$ROOTFS/arm64/r9/r9pm_demo.rs" <<'EOF'
extern crate proc_macro;

use proc_macro::{TokenStream, TokenTree};

#[proc_macro_derive(R9Demo)]
pub fn derive_r9_demo(input: TokenStream) -> TokenStream {
    let mut after_struct = false;
    let mut name = None;
    for tree in input {
        if let TokenTree::Ident(ident) = tree {
            let text = ident.to_string();
            if after_struct {
                name = Some(text);
                break;
            }
            if text == "struct" {
                after_struct = true;
            }
        }
    }
    let name = name.expect("R9Demo derive needs a struct");
    format!(
        "impl R9Demo for {name} {{ fn r9_demo(&self) -> &'static str {{ \"{name}\" }} }}"
    )
    .parse()
    .expect("R9Demo output parses")
}

#[proc_macro_attribute]
pub fn r9_tag(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let item = item.to_string();
    format!("{item}\nconst R9_TAG: &str = \"tagged\";").parse().expect("r9_tag output parses")
}
EOF
cat > "$ROOTFS/arm64/r9/consumer.rs" <<'EOF'
use r9pm_demo::{r9_tag, R9Demo};

trait R9Demo {
    fn r9_demo(&self) -> &'static str;
}

#[derive(R9Demo)]
struct Demo {
    value: i32,
}

#[r9_tag]
fn tagged() -> &'static str {
    "attr-value"
}

fn main() {
    let demo = Demo { value: 7 };
    println!(
        "procmacro-live: {} {} {}",
        demo.r9_demo(),
        tagged(),
        R9_TAG
    );
}
EOF

cat > "$ROOTFS/arm64/r9/pm.rc" <<'EOF'
/arm64/r9-sysroot/bin/rustc --sysroot /arm64/r9-sysroot '--edition=2021' --crate-type proc-macro --crate-name r9pm_demo '--emit=link' -C 'linker=/tmp/rust-lld' -C 'link-arg=-T/tmp/aarch64-r9-user.ld' --out-dir /tmp/pm /tmp/r9pm_demo.rs
EOF
cat > "$ROOTFS/arm64/r9/consumer.rc" <<'EOF'
/arm64/r9-sysroot/bin/rustc --sysroot /arm64/r9-sysroot '--edition=2021' --crate-name consumer '--extern' 'r9pm_demo=/tmp/pm/libr9pm_demo.r9pm' -L 'dependency=/tmp/pm' -C 'linker=/tmp/rust-lld' -C 'link-arg=-T/tmp/aarch64-r9-user.ld' -o /tmp/consumer /tmp/consumer.rs
EOF

# 32 KiB paqfs blocks: rustc (~90 MiB) and the native rust-lld (~74 MiB)
# exceed the 4 MiB per-file cap at the default 4 KiB block size.
"$R9_MKPAQFS" -b 32768 -o "$TMPD/procmacro-bootfs.paq" "$ROOTFS"
R9_INITRD="$TMPD/procmacro-bootfs.paq"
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

R9_PROCMACRO_LOG="${R9_PROCMACRO_LOG:-$R9_GATE_OUT/rustc-procmacro-a64.log}"
rm -f "$R9_PROCMACRO_LOG"

# Raw virtio-blk image the guest writes libr9pm_demo.r9pm into so the host
# can run r9-elfcheck --deny-warnings on the produced server binary.
R9_EXTRACT_DISK="$TMPD/extract.img"
dd if=/dev/zero of="$R9_EXTRACT_DISK" bs=4096 count=2048 2>/dev/null
[ -s "$R9_EXTRACT_DISK" ] || err "could not create extraction disk image"

echo "== procmacro: kernel $R9_KERNEL"
echo "== procmacro: shape  $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU smp=$R9_SMP mem=$R9_MEM"
echo "== procmacro: image  $R9_INITRD ($(wc -c < "$R9_INITRD" | tr -d ' ') bytes)"
echo "== procmacro: sysroot $R9_RUST_SYSROOT"
echo "== procmacro: lld    $R9_RUST_LLD"
echo "== procmacro: serial $R9_PROCMACRO_LOG"

export R9_KERNEL R9_DTB="$DTB" R9_INITRD R9_PROCMACRO_LOG R9_EXTRACT_DISK R9_QEMU
export R9_MACHINE R9_CPU R9_ACCEL R9_SMP R9_MEM R9_RUN_TAG

set +e
expect "$ROOT/gates/rustc/rustc-procmacro-a64.expect"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "live proc-macro gate FAILED (capture: $R9_PROCMACRO_LOG)"
fi

if [ "${R9_PROCMACRO_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== procmacro: r9-elfcheck --deny-warnings (produced libr9pm_demo.r9pm)"
	"$ELFCHECK" --deny-warnings "$R9_EXTRACT_DISK" \
		>"$R9_GATE_OUT/r9-elfcheck-r9pm.log" \
		|| { cat "$R9_GATE_OUT/r9-elfcheck-r9pm.log" >&2; err "produced libr9pm_demo.r9pm failed r9-elfcheck --deny-warnings"; }
	cat "$R9_GATE_OUT/r9-elfcheck-r9pm.log"
fi
echo "== procmacro: PASS — native rustc emitted and loaded libr9pm_demo.r9pm on live r9"
exit 0
