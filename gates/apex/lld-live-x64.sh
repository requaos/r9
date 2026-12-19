#!/usr/bin/env bash
# gates/apex/lld-live-x64.sh — Stage P1 (SELF-02) live native rust-lld gate (x86_64).
#
# Stages the Stage-0 x86_64 rust-lld binary (built by
# tools/r9-toolchain/scripts/build_stage0_lld.sh --arch x86_64), a
# freestanding tiny object and the r9 x86_64 user linker script into a
# disposable chain-image overlay, composes the q35 GRUB ISO with the
# kernel-x64 package, boots it under QEMU, and inside r9:
#   ramfs
#   /amd64/lld-gate/rust-lld -flavor gnu -m elf_x86_64 -static -no-pie \
#       -z 'max-page-size=4096' -z noexecstack \
#       -T /amd64/lld-gate/x86_64-r9-user.ld \
#       -o /tmp/linked1.elf /amd64/lld-gate/tiny.o
#   /tmp/linked1.elf
# then a second link/run to /tmp/linked2.elf, asserting the printed marker
# and clean exit 0 each round.  Before the boot it validates rust-lld with
# r9-elfcheck --deny-warnings.
#
# The q35 live leg needs an x86_64-linux host (grub-mkrescue i386-pc).
# On any other host the ELF check and tiny.o assembly still run, then the
# live leg is skipped with a named GATE-VENUE not-linux line (exit 0); it
# is never reported as a live green.
#
# Everything the gate writes lives under R9_GATE_OUT (default
# target/gates/selfhost-p1/lld-live-x64); the committed chain image and
# xtask/manifests are read-only inputs.
#
# Env:
#   R9_RUST_LLD        native rust-lld ELF (default
#                      target/stage0-lld/x86_64/sysroot/lib/rustlib/
#                      x86_64-unknown-r9/bin/rust-lld)
#   R9_KERNEL_PKG      kernel-x64 package dir (default nix build .#kernel-x64)
#   R9_KERNEL          kernel ELF (default $R9_KERNEL_PKG/kernel-x64.elf)
#   R9_ISO_BUILDER     host r9-iso-builder (default: nix build .#iso-builder)
#   R9_MKPAQFS         host mkpaqfs (default nix build .#r9-mkpaqfs)
#   R9_QEMU            default qemu-system-x86_64
#   R9_ACCEL           auto | kvm | hvf | tcg (default auto)
#   R9_SMP             default 2
#   R9_MEM             default 2048M
#   R9_GATE_OUT        default target/gates/selfhost-p1/lld-live-x64
#   R9_SMOKE_LOG       default $R9_GATE_OUT/lld-live-x64.log
#   R9_LLD_SKIP_ELFCHECK=1
#   R9_LLD_SKIP_IMAGE=1  reuse target/images/x86_64/chain.stage
#
# usage: nix develop -c gates/apex/lld-live-x64.sh
# exit 0 on all-pass (or ELF-only + GATE-VENUE skip off x86_64-linux);
# 1 on a failed stage (named on stderr); 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "lld-live-x64: $*" >&2; exit 2; }

# Re-enter the root devshell when a host tool is missing.  The guard keeps a
# second nix develop from nesting forever.
if [ "${R9_LLD_X64_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-x86_64 expect cargo; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "qemu/expect/cargo missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_LLD_X64_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -f "$ROOT/xtask/manifests/amd64/chain.toml" ] \
	|| err "$ROOT/xtask/manifests/amd64/chain.toml is missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/selfhost-p1/lld-live-x64}"
mkdir -p "$R9_GATE_OUT"

# --- locate and validate the native rust-lld ---------------------------
if [ -z "${R9_RUST_LLD:-}" ]; then
	candidates="
$ROOT/target/stage0-lld/x86_64/sysroot/lib/rustlib/x86_64-unknown-r9/bin/rust-lld
$ROOT/target/stage0-lld/sysroot/lib/rustlib/x86_64-unknown-r9/bin/rust-lld
$ROOT/target/stage0-lld/sysroot/x86_64-unknown-r9/bin/rust-lld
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
	|| err "native rust-lld not found (run build_stage0_lld.sh --arch x86_64 or set R9_RUST_LLD)"

if [ "${R9_LLD_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== lld-live-x64: r9-elfcheck --deny-warnings (STD-K06)"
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

# --- build the standalone tiny object -----------------------------------
TINY_S="$R9_GATE_OUT/lld-live-tiny-x86_64.S"
TINY_O="$R9_GATE_OUT/lld-live-tiny-x86_64.o"
cat >"$TINY_S" <<'ASM'
/* Minimal r9 x86_64 user program with no libc/APEX dependency.
 * Writes a marker with PWRITE(1, msg, len, -1) and exits with EXITS("").
 * r9 x86_64 ABI: syscall number in BP, arguments in 8-byte slots at
 * SP+8 upward (SP+0 is the return-address slot), result in AX.
 */
    .section .text._start, "ax", @progbits
    .globl _start
    .type _start, @function
_start:
    andq $-16, %rsp

    subq $40, %rsp
    movq $0, 0(%rsp)
    movq $1, 8(%rsp)
    leaq .Lmsg(%rip), %rax
    movq %rax, 16(%rsp)
    movq $(.Lmsg_end - .Lmsg), 24(%rsp)
    movq $-1, 32(%rsp)
    movq $51, %rbp
    syscall
    addq $40, %rsp

    subq $16, %rsp
    movq $0, 0(%rsp)
    leaq .Lempty(%rip), %rax
    movq %rax, 8(%rsp)
    movq $8, %rbp
    syscall
.Lhang:
    jmp .Lhang
    .size _start, .-_start

    .section .rodata
.Lmsg:
    .ascii "lld-live: hello from native rust-lld\n"
.Lmsg_end:
.Lempty:
    .asciz ""

    .section .note.GNU-stack,"",@progbits
ASM
echo "== lld-live-x64: assembling $TINY_O with clang --target=x86_64-unknown-none-elf"
nix develop "$ROOT/vendor/apex" -c sh -c \
	'clang --target=x86_64-unknown-none-elf -mno-red-zone -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc -c "$1" -o "$2"' \
	sh "$TINY_S" "$TINY_O" >"$R9_GATE_OUT/tiny-build.log" 2>&1 \
	|| { tail -30 "$R9_GATE_OUT/tiny-build.log" >&2; err "assembling tiny.o failed"; }
[ -s "$TINY_O" ] || err "tiny.o was not produced"

# --- venue: the q35 GRUB ISO channel is x86_64-linux only --------------
if [ "$(uname -s)" != "Linux" ] || [ "$(uname -m)" != "x86_64" ]; then
	echo "GATE-VENUE not-linux — the q35 channel needs an x86_64-linux host (grub-mkrescue i386-pc); rust-lld x86_64 ELF check passed, live leg skipped"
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
	*) err "R9_ACCEL=$R9_ACCEL: want auto|hvf|kvm|tcg" ;;
esac
R9_SMP="${R9_SMP:-2}"
R9_MEM="${R9_MEM:-2048M}"

# --- the disposable chain-image overlay -------------------------------
if [ "${R9_LLD_SKIP_IMAGE:-0}" != "1" ]; then
	echo "== lld-live-x64: assembling chain image (cargo xtask image --arch x86-64 --image chain)"
	( cd "$ROOT" && cargo xtask image --arch x86-64 --image chain ) \
		>"$R9_GATE_OUT/xtask-image.log" 2>&1 \
		|| { tail -40 "$R9_GATE_OUT/xtask-image.log" >&2; err "cargo xtask image failed"; }
fi
STAGE="$ROOT/target/images/x86_64/chain.stage"
[ -d "$STAGE" ] || err "$STAGE missing (run cargo xtask image --arch x86-64 --image chain)"
[ -d "$STAGE/amd64/bin" ] || err "$STAGE has no /amd64/bin"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="lld-live-x64-$$-$(date +%s)"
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
mkdir -p "$ROOTFS/amd64/lld-gate"
install -m 0755 "$R9_RUST_LLD" "$ROOTFS/amd64/lld-gate/rust-lld"
install -m 0644 "$TINY_O" "$ROOTFS/amd64/lld-gate/tiny.o"
install -m 0644 "$ROOT/vendor/apex/ld/x86_64-r9-user.ld" \
	"$ROOTFS/amd64/lld-gate/x86_64-r9-user.ld"
"$R9_MKPAQFS" -b 65535 -o "$TMPD/lld-live-bootfs.paq" "$ROOTFS"
BOOTFS="$TMPD/lld-live-bootfs.paq"
[ -s "$BOOTFS" ] || err "mkpaqfs produced an empty image"

mkdir -p "$TMPD/iso"
if ! "$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD/iso" --append="debug=proc" \
	"$BOOTFS" bootfs.paq >"$R9_GATE_OUT/iso-builder.log" 2>&1; then
	tail -40 "$R9_GATE_OUT/iso-builder.log" >&2 || true
	err "r9-iso-builder failed"
fi
R9_ISO="$TMPD/iso/boot.iso"
[ -s "$R9_ISO" ] || err "iso-builder produced an empty $R9_ISO"

R9_SMOKE_LOG="${R9_SMOKE_LOG:-$R9_GATE_OUT/lld-live-x64.log}"
rm -f "$R9_SMOKE_LOG"

DRIVER="$TMPD/driver.expect"
cat >"$DRIVER" <<'EXPECT'
#!/usr/bin/env expect -f
set timeout 600
match_max -d 65536
foreach v {R9_ISO R9_SMOKE_LOG} {
    if {![info exists env($v)]} { puts stderr "lld-live-x64: \$$v unset"; exit 2 }
}
set QEMU [expr {[info exists env(R9_QEMU)] ? $env(R9_QEMU) : "qemu-system-x86_64"}]
set MACHINE [expr {[info exists env(R9_MACHINE)] ? $env(R9_MACHINE) : "q35"}]
set CPU [expr {[info exists env(R9_CPU)] ? $env(R9_CPU) : "qemu64"}]
set ACCEL [expr {[info exists env(R9_ACCEL)] ? $env(R9_ACCEL) : "tcg"}]
set SMP [expr {[info exists env(R9_SMP)] ? $env(R9_SMP) : "2"}]
set MEM [expr {[info exists env(R9_MEM)] ? $env(R9_MEM) : "2048M"}]
set TAG [expr {[info exists env(R9_RUN_TAG)] ? $env(R9_RUN_TAG) : "lld-live-x64-[pid]-[clock seconds]"}]
exec rm -f $env(R9_SMOKE_LOG)
spawn $QEMU -M $MACHINE -cpu $CPU -smp $SMP -m $MEM -accel $ACCEL \
    -cdrom $env(R9_ISO) \
    -netdev user,id=n0 -device virtio-net-pci-non-transitional,netdev=n0 \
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
        -re $re { puts stderr "lld-live-x64: stage ok — $name" }
        timeout { puts stderr "lld-live-x64: TIMEOUT at stage: $name"; cleanup; exit 1 }
        eof { puts stderr "lld-live-x64: qemu exited (EOF) at stage: $name"; cleanup; exit 1 }
    }
}
expect_before {
    -re {WATCHDOG:|user fault[^\r\n]*[\r\n]} {
        puts stderr "lld-live-x64: FAIL — [string trim $expect_out(0,string)]"
        cleanup
        exit 1
    }
    -re {panicked at|KERNEL PANIC|DOUBLE FAULT|GENERAL PROTECTION|unresolvable fault|exited: "fault"|exited: "abort"|bad fd|bad user buffer} {
        puts stderr "lld-live-x64: FAIL — kernel fault/panic marker on the wire"
        cleanup
        exit 1
    }
}
stage banner {r9 from the Internet}
stage paqfs {paqfs\.\.\.}
stage prompt {% }
send "ramfs\r"
stage ramfs-mount {% }
send "/amd64/lld-gate/rust-lld -flavor gnu -m elf_x86_64 -static -no-pie -z 'max-page-size=4096' -z noexecstack -T /amd64/lld-gate/x86_64-r9-user.ld -o /tmp/linked1.elf /amd64/lld-gate/tiny.o\r"
stage link1 {% }
send "/tmp/linked1.elf\r"
stage run1 {lld-live: hello from native rust-lld}
stage exit1 {process [0-9]+ exited: ""}
stage prompt1 {% }
send "/amd64/lld-gate/rust-lld -flavor gnu -m elf_x86_64 -static -no-pie -z 'max-page-size=4096' -z noexecstack -T /amd64/lld-gate/x86_64-r9-user.ld -o /tmp/linked2.elf /amd64/lld-gate/tiny.o\r"
stage link2 {% }
send "/tmp/linked2.elf\r"
stage run2 {lld-live: hello from native rust-lld}
stage exit2 {process [0-9]+ exited: ""}
stage prompt2 {% }
log_file
set fh [open $env(R9_SMOKE_LOG) r]
set whole [read $fh]
close $fh
if {[regexp -all {lld-live: hello from native rust-lld} $whole] < 2} {
    puts stderr "lld-live-x64: FAIL — expected marker not seen twice"
    cleanup
    exit 1
}
foreach bad {"WATCHDOG:" "user fault" "panicked at" "KERNEL PANIC" "DOUBLE FAULT" "GENERAL PROTECTION" \
             "unresolvable fault" {exited: "fault"} {exited: "abort"} "bad fd" \
             "bad user buffer" "lld-live-x64: FAIL"} {
    if {[string match "*$bad*" $whole]} {
        puts stderr "lld-live-x64: FAIL — whole-capture scan found '$bad'"
        cleanup
        exit 1
    }
}
puts stderr "lld-live-x64: ALL STAGES PASS — native rust-lld linked and ran tiny.o twice inside live r9"
cleanup
exit 0
EXPECT
chmod 0755 "$DRIVER"

echo "== lld-live-x64: rust-lld $R9_RUST_LLD ($(wc -c < "$R9_RUST_LLD" | tr -d ' ') bytes)"
echo "== lld-live-x64: kernel   $R9_KERNEL"
echo "== lld-live-x64: shape    $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU smp=$R9_SMP mem=$R9_MEM"
echo "== lld-live-x64: image    $R9_ISO ($(wc -c < "$R9_ISO" | tr -d ' ') bytes)"
echo "== lld-live-x64: serial   $R9_SMOKE_LOG"

export R9_ISO R9_SMOKE_LOG R9_QEMU
export R9_MACHINE R9_CPU R9_ACCEL R9_SMP R9_MEM R9_RUN_TAG

set +e
expect "$DRIVER"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "live native rust-lld gate FAILED (capture: $R9_SMOKE_LOG)"
fi
echo "== lld-live-x64: PASS — native rust-lld linked and ran tiny.o twice inside live r9"
exit 0
