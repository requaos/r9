#!/usr/bin/env bash
# gates/apex/lld-live-a64.sh — Stage P1 (SELF-02) live native rust-lld gate.
#
# Stages the Stage-0 aarch64 rust-lld binary (built by
# tools/r9-toolchain/scripts/build_stage0_lld.sh), a freestanding tiny
# object and the r9 aarch64 user linker script into a disposable bootfs
# overlay, boots the aarch64 virtshell kernel under QEMU, and inside r9:
#   ramfs -m /tmp
#   cp .../rust-lld .../tiny.o .../aarch64-r9-user.ld /tmp/
#   /tmp/rust-lld -flavor gnu -m aarch64elf -static -no-pie \
#       -z 'max-page-size=4096' -z noexecstack \
#       -T /tmp/aarch64-r9-user.ld -o /tmp/linked.elf /tmp/tiny.o
#   /tmp/linked.elf
# twice consecutively, asserting the printed marker and clean exit 0 each
# round.  Before boot it validates rust-lld with r9-elfcheck
# --deny-warnings.
#
# Everything the gate writes lives under R9_GATE_OUT (default
# target/gates/selfhost-p1/lld-live-a64); the committed bootfs.stage and
# xtask/manifests are read-only inputs.
#
# Env:
#   R9_RUST_LLD        native rust-lld ELF (default
#                      target/stage0-lld/aarch64/sysroot/lib/rustlib/
#                      aarch64-unknown-r9/bin/rust-lld)
#   R9_KERNEL_PKG      kernel-virt package dir (default nix build .#kernel-virt)
#   R9_KERNEL          kernel ELF (default $R9_KERNEL_PKG/kernel-virt.elf)
#   R9_DTB_SRC         DTB (default $R9_KERNEL_PKG/aarch64/lib/virt-gicv3.dtb)
#   R9_MKPAQFS         host mkpaqfs (default nix build .#r9-mkpaqfs)
#   R9_QEMU            default qemu-system-aarch64
#   R9_ACCEL           auto | hvf | kvm | tcg (default auto)
#   R9_SMP             default 2
#   R9_GATE_OUT        default target/gates/selfhost-p1/lld-live-a64
#   R9_SMOKE_LOG       default $R9_GATE_OUT/lld-live-a64.log
#   R9_LLD_SKIP_ELFCHECK=1
#   R9_LLD_SKIP_IMAGE=1  reuse target/images/aarch64/bootfs.stage
#
# usage: nix develop -c gates/apex/lld-live-a64.sh
# exit 0 on all-pass; 1 on a failed stage (named on stderr); 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "lld-live-a64: $*" >&2; exit 2; }

# Re-enter the root devshell when a host tool is missing.  The guard keeps a
# second nix develop from nesting forever.
if [ "${R9_LLD_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-aarch64 fdtput expect cargo; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "qemu/fdtput/expect/cargo missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_LLD_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -f "$ROOT/xtask/manifests/arm64/bootfs.toml" ] \
	|| err "$ROOT/xtask/manifests/arm64/bootfs.toml is missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/selfhost-p1/lld-live-a64}"
mkdir -p "$R9_GATE_OUT"

# --- locate and validate the native rust-lld ---------------------------
if [ -z "${R9_RUST_LLD:-}" ]; then
	candidates="
$ROOT/target/stage0-lld/aarch64/sysroot/lib/rustlib/aarch64-unknown-r9/bin/rust-lld
$ROOT/target/stage0-lld/sysroot/lib/rustlib/aarch64-unknown-r9/bin/rust-lld
$ROOT/target/stage0-lld/sysroot/aarch64-unknown-r9/bin/rust-lld
"
	for candidate in $candidates; do
		if [ -f "$candidate" ]; then
			R9_RUST_LLD="$candidate"
			break
		fi
	done
fi
R9_RUST_LLD="${R9_RUST_LLD:-}"
[ -n "$R9_RUST_LLD" ] && [ -f "$R9_RUST_LLD" ] \
	|| err "native rust-lld not found (run build_stage0_lld.sh --arch aarch64 or set R9_RUST_LLD)"

if [ "${R9_LLD_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== lld-live: r9-elfcheck --deny-warnings (STD-K06)"
	cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml" \
		>"$R9_GATE_OUT/elfcheck-build.log" 2>&1 \
		|| err "building r9-elfcheck failed"
	ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
	[ -x "$ELFCHECK" ] || err "r9-elfcheck was not built"
	"$ELFCHECK" --deny-warnings "$R9_RUST_LLD" \
		>"$R9_GATE_OUT/r9-elfcheck.log" \
		|| { cat "$R9_GATE_OUT/r9-elfcheck.log" >&2; err "rust-lld failed r9-elfcheck --deny-warnings"; }
	cat "$R9_GATE_OUT/r9-elfcheck.log"
fi

# --- build the standalone tiny object and stage files -------------------
TINY_S="$R9_GATE_OUT/lld-live-tiny.S"
TINY_O="$R9_GATE_OUT/lld-live-tiny.o"
cat >"$TINY_S" <<'ASM'
/* Minimal r9 aarch64 user program with no libc/APEX dependency.
 * Writes a marker with PWRITE(1, msg, len, -1) and exits with EXITS("").
 */
    .text
    .globl _start
    .type _start, %function
_start:
    mov x10, #-16
    mov x9, sp
    and x9, x9, x10
    mov sp, x9

    sub sp, sp, #48
    mov x9, #1
    str x9, [sp, #8]
    adr x9, .Lmsg
    str x9, [sp, #16]
    mov x9, #.Lmsg_end - .Lmsg
    str x9, [sp, #24]
    mov x9, #-1
    str x9, [sp, #32]
    mov x0, #51
    svc #0
    add sp, sp, #48

    sub sp, sp, #16
    adr x9, .Lempty
    str x9, [sp, #8]
    mov x0, #8
    svc #0
.Lhang:
    b .Lhang
    .size _start, .-_start

    .section .rodata
.Lmsg:
    .ascii "lld-live: hello from native rust-lld\n"
.Lmsg_end:
.Lempty:
    .asciz ""

    .section .note.GNU-stack,"",@progbits
ASM
echo "== lld-live: assembling $TINY_O with clang --target=aarch64-unknown-none-elf"
nix develop "$ROOT/vendor/apex" -c sh -c \
	'clang --target=aarch64-unknown-none-elf -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc -c "$1" -o "$2"' \
	sh "$TINY_S" "$TINY_O" >"$R9_GATE_OUT/tiny-build.log" 2>&1 \
	|| { tail -30 "$R9_GATE_OUT/tiny-build.log" >&2; err "assembling tiny.o failed"; }
[ -s "$TINY_O" ] || err "tiny.o was not produced"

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

# --- the disposable bootfs overlay ------------------------------------
if [ "${R9_LLD_SKIP_IMAGE:-0}" != "1" ]; then
	echo "== lld-live: assembling bootfs (cargo xtask image --arch aarch64 --image bootfs)"
	( cd "$ROOT" && cargo xtask image --arch aarch64 --image bootfs ) \
		>"$R9_GATE_OUT/xtask-image.log" 2>&1 \
		|| { tail -40 "$R9_GATE_OUT/xtask-image.log" >&2; err "cargo xtask image failed"; }
fi
STAGE="$ROOT/target/images/aarch64/bootfs.stage"
[ -d "$STAGE" ] || err "$STAGE missing (run cargo xtask image --arch aarch64 --image bootfs)"
[ -d "$STAGE/arm64/bin" ] || err "$STAGE has no /arm64/bin"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="lld-live-$$-$(date +%s)"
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
mkdir -p "$ROOTFS/arm64/lld-gate"
install -m 0755 "$R9_RUST_LLD" "$ROOTFS/arm64/lld-gate/rust-lld"
install -m 0644 "$TINY_O" "$ROOTFS/arm64/lld-gate/tiny.o"
install -m 0644 "$ROOT/vendor/apex/ld/aarch64-r9-user.ld" \
	"$ROOTFS/arm64/lld-gate/aarch64-r9-user.ld"
"$R9_MKPAQFS" -b 65535 -o "$TMPD/lld-live-bootfs.paq" "$ROOTFS"
R9_INITRD="$TMPD/lld-live-bootfs.paq"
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

R9_SMOKE_LOG="${R9_SMOKE_LOG:-$R9_GATE_OUT/lld-live-a64.log}"
rm -f "$R9_SMOKE_LOG"

DRIVER="$TMPD/driver.expect"
cat >"$DRIVER" <<'EXPECT'
#!/usr/bin/expect -f
set timeout 600
match_max -d 65536
foreach v {R9_KERNEL R9_DTB R9_INITRD R9_SMOKE_LOG} {
    if {![info exists env($v)]} { puts stderr "lld-live-a64: \$$v unset"; exit 2 }
}
set QEMU [expr {[info exists env(R9_QEMU)] ? $env(R9_QEMU) : "qemu-system-aarch64"}]
set MACHINE [expr {[info exists env(R9_MACHINE)] ? $env(R9_MACHINE) : "virt,gic-version=3"}]
set CPU [expr {[info exists env(R9_CPU)] ? $env(R9_CPU) : "cortex-a72"}]
set ACCEL [expr {[info exists env(R9_ACCEL)] ? $env(R9_ACCEL) : "tcg"}]
set SMP [expr {[info exists env(R9_SMP)] ? $env(R9_SMP) : "2"}]
set TAG [expr {[info exists env(R9_RUN_TAG)] ? $env(R9_RUN_TAG) : "lld-live-[pid]-[clock seconds]"}]
exec rm -f $env(R9_SMOKE_LOG)
spawn $QEMU -M $MACHINE -cpu $CPU -smp $SMP -m 2048M -accel $ACCEL \
    -kernel $env(R9_KERNEL) -dtb $env(R9_DTB) \
    -device loader,file=$env(R9_INITRD),addr=0x48000000 \
    -nographic -name $TAG
set spawn_pid [exp_pid]
match_max 262144
log_file $env(R9_SMOKE_LOG)
proc cleanup {} {
    global spawn_pid
    catch { exec kill -KILL -- -$spawn_pid 2>/dev/null }
    catch { exec kill -KILL $spawn_pid 2>/dev/null }
}
proc stage {name re} {
    expect {
        -re $re { puts stderr "lld-live-a64: stage ok — $name" }
        timeout { puts stderr "lld-live-a64: TIMEOUT at stage: $name"; cleanup; exit 1 }
        eof { puts stderr "lld-live-a64: qemu exited (EOF) at stage: $name"; cleanup; exit 1 }
    }
}
expect_before {
    -re {user fault[^\r\n]*[\r\n]} {
        puts stderr "lld-live-a64: FAIL — [string trim $expect_out(0,string)]"
        cleanup
        exit 1
    }
    -re {panicked at|KERNEL PANIC|DOUBLE FAULT|GENERAL PROTECTION|sync exception from EL1|exited: "fault"|exited: "abort"|bad fd|bad user buffer} {
        puts stderr "lld-live-a64: FAIL — kernel fault/panic marker on the wire"
        cleanup
        exit 1
    }
}
stage banner {r9 from the Internet}
stage paqfs {paqfs\.\.\.}
stage prompt {% }
send "/arm64/bin/ramfs -m /tmp\r"
stage ramfs-mount {% }
send "/arm64/bin/cp /arm64/lld-gate/rust-lld /arm64/lld-gate/tiny.o /arm64/lld-gate/aarch64-r9-user.ld /tmp/\r"
stage stage-files {% }
send "/tmp/rust-lld -flavor gnu -m aarch64elf -static -no-pie -z 'max-page-size=4096' -z noexecstack -T /tmp/aarch64-r9-user.ld -o /tmp/linked.elf /tmp/tiny.o\r"
stage link1 {% }
send "/tmp/linked.elf\r"
stage run1 {lld-live: hello from native rust-lld}
stage exit1 {process [0-9]+ exited: ""}
stage prompt1 {% }
send "/arm64/bin/rm /tmp/linked.elf\r"
stage rm1 {% }
send "/tmp/rust-lld -flavor gnu -m aarch64elf -static -no-pie -z 'max-page-size=4096' -z noexecstack -T /tmp/aarch64-r9-user.ld -o /tmp/linked.elf /tmp/tiny.o\r"
stage link2 {% }
send "/tmp/linked.elf\r"
stage run2 {lld-live: hello from native rust-lld}
stage exit2 {process [0-9]+ exited: ""}
stage prompt2 {% }
log_file
set fh [open $env(R9_SMOKE_LOG) r]
set whole [read $fh]
close $fh
if {[regexp -all {lld-live: hello from native rust-lld} $whole] < 2} {
    puts stderr "lld-live-a64: FAIL — expected marker not seen twice"
    cleanup
    exit 1
}
foreach bad {"user fault" "panicked at" "KERNEL PANIC" "DOUBLE FAULT" "GENERAL PROTECTION" \
             "sync exception from EL1" {exited: "fault"} {exited: "abort"} "bad fd" \
             "bad user buffer" "lld-live-a64: FAIL"} {
    if {[string match "*$bad*" $whole]} {
        puts stderr "lld-live-a64: FAIL — whole-capture scan found '$bad'"
        cleanup
        exit 1
    }
}
puts stderr "lld-live-a64: ALL STAGES PASS — native rust-lld linked and ran tiny.o twice inside live r9"
cleanup
exit 0
EXPECT
chmod 0755 "$DRIVER"

echo "== lld-live: rust-lld $R9_RUST_LLD ($(wc -c < "$R9_RUST_LLD" | tr -d ' ') bytes)"
echo "== lld-live: kernel   $R9_KERNEL"
echo "== lld-live: shape    $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU smp=$R9_SMP"
echo "== lld-live: image    $R9_INITRD ($(wc -c < "$R9_INITRD" | tr -d ' ') bytes)"
echo "== lld-live: serial   $R9_SMOKE_LOG"

export R9_KERNEL R9_DTB="$DTB" R9_INITRD R9_SMOKE_LOG R9_QEMU
export R9_MACHINE R9_CPU R9_ACCEL R9_SMP R9_RUN_TAG

set +e
expect "$DRIVER"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "live native rust-lld gate FAILED (capture: $R9_SMOKE_LOG)"
fi
echo "== lld-live: PASS — native rust-lld linked and ran tiny.o twice inside live r9"
exit 0
