#!/usr/bin/env bash
# gates/apex/apex-cxx17-smoke-x64.sh — Stage P1 (SELF-02) x86_64 C++17 STL gate.
#
# Builds the x86_64 C++17 STL smoke
# (vendor/apex/tests/apex_cxx17_smoke.cpp) against the Stage-0 C++17
# sysroot from build_stage0_cxx.sh --arch x86_64 and vendor/apex/libapex.a,
# validates the static ELF64 with r9-elfcheck --deny-warnings, stages the
# binary into a disposable chain-image overlay (never a committed manifest),
# composes the q35 GRUB ISO with the kernel-x64 package, and boots it under
# QEMU.  From rc it runs /amd64/bin/apex_cxx17_smoke and asserts the STL
# pass markers plus a clean exit-0 wait record.
#
# The q35 live leg needs an x86_64-linux host (grub-mkrescue i386-pc).
# On any other host the ELF build and r9-elfcheck still run, then the live
# leg is skipped with a named GATE-VENUE not-linux line (exit 0); it is
# never reported as a live green.
#
# Everything the gate writes lives under R9_GATE_OUT (default
# target/gates/selfhost-cxx17-x64); the committed chain image and
# xtask/manifests are read-only inputs.
#
# Env:
#   R9_KERNEL_PKG        kernel-x64 package dir (default: nix build .#kernel-x64)
#   R9_KERNEL            kernel ELF (default: $R9_KERNEL_PKG/kernel-x64.elf)
#   R9_ISO_BUILDER       host r9-iso-builder (default: nix build .#iso-builder)
#   R9_MKPAQFS           host mkpaqfs (default: nix build .#r9-mkpaqfs)
#   R9_QEMU              default qemu-system-x86_64
#   R9_ACCEL             auto | kvm | hvf | tcg (default auto)
#   R9_SMP               default 2
#   R9_MEM               default 1024M
#   R9_GATE_OUT          default target/gates/selfhost-cxx17-x64
#   R9_SMOKE_LOG         default $R9_GATE_OUT/apex-cxx17-smoke-x64.log
#   R9_JOBS              sysroot/build parallelism (default 4)
#   R9_APEX_CXX_SKIP_APEX=1     reuse vendor/apex/build
#   R9_APEX_CXX_SKIP_SYSROOT=1  reuse target/stage0-cxx/x86_64 (skip build_stage0_cxx)
#   R9_APEX_CXX_SKIP_ELFCHECK=1
#   R9_APEX_CXX_SKIP_IMAGE=1    reuse target/images/x86_64/chain.stage
#
# usage: nix develop -c gates/apex/apex-cxx17-smoke-x64.sh
# exit 0 on all-pass (or ELF-only + GATE-VENUE skip off x86_64-linux);
# 1 on a failed stage (named on stderr); 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "apex-cxx17-smoke-x64: $*" >&2; exit 2; }

# Re-enter the root devshell when a host tool is missing.  The guard keeps a
# second nix develop from nesting forever.
if [ "${R9_APEX_CXX_X64_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-x86_64 expect cargo; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "qemu/expect/cargo missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_APEX_CXX_X64_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -f "$ROOT/xtask/manifests/amd64/chain.toml" ] \
	|| err "$ROOT/xtask/manifests/amd64/chain.toml is missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/selfhost-cxx17-x64}"
mkdir -p "$R9_GATE_OUT"

# --- APEX runtime + Stage-0 C++17 sysroot (x86_64) ----------------------
if [ "${R9_APEX_CXX_SKIP_APEX:-0}" != "1" ]; then
	echo "== apex-cxx17-x64: nix develop ./vendor/apex -c make check"
	if ! nix develop "$ROOT/vendor/apex" -c make -C "$ROOT/vendor/apex" check \
		>"$R9_GATE_OUT/apex-make-check.log" 2>&1; then
		tail -40 "$R9_GATE_OUT/apex-make-check.log" >&2 || true
		err "vendor/apex make check failed"
	fi
fi

if [ "${R9_APEX_CXX_SKIP_SYSROOT:-0}" != "1" ]; then
	echo "== apex-cxx17-x64: build_stage0_cxx.sh --arch x86_64"
	if ! R9_JOBS="${R9_JOBS:-4}" sh "$ROOT/tools/r9-toolchain/scripts/build_stage0_cxx.sh" \
		--arch x86_64 >"$R9_GATE_OUT/sysroot-x86_64.log" 2>&1; then
		tail -40 "$R9_GATE_OUT/sysroot-x86_64.log" >&2 || true
		err "build_stage0_cxx.sh --arch x86_64 failed"
	fi
fi

sysroot="$ROOT/target/stage0-cxx/x86_64"
for f in include/c++/v1/vector lib/libc++.a lib/libc++abi.a \
	lib/libclang_rt.builtins.a; do
	[ -e "$sysroot/$f" ] || err "missing $sysroot/$f (run build_stage0_cxx.sh --arch x86_64)"
done
for f in libapex.a obj/runtime/crt0_x86_64.o; do
	[ -e "$ROOT/vendor/apex/build/x86_64/$f" ] \
		|| err "missing vendor/apex/build/x86_64/$f (build vendor/apex first)"
done

# --- build the x86_64 smoke ELF statically over APEX + libc++ -----------
echo "== apex-cxx17-x64: build apex_cxx17_smoke (x86_64)"
cat >"$R9_GATE_OUT/build-smoke.sh" <<'SH'
set -eu
ROOT=$1
OUT=$2
arch=x86_64
triple=x86_64-unknown-none-elf
emu=elf_x86_64
ainc=amd64/include
aflags=-mno-red-zone
cxxinc="$ROOT/target/stage0-cxx/$arch/include/c++/v1"
libs="$ROOT/target/stage0-cxx/$arch/lib"
apex="$ROOT/vendor/apex"
clang++ --target="$triple" -std=gnu++17 -O2 -ffreestanding -fno-builtin \
	-fno-stack-protector -fno-pic -fno-pie -fno-ident \
	-fno-asynchronous-unwind-tables -fno-unwind-tables \
	-fno-exceptions -fno-rtti -fno-threadsafe-statics \
	-nostdinc -nostdinc++ -D_WCHAR_T $aflags \
	-D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION \
	-D_REENTRANT_SOURCE -DPATH_MAX=4096 \
	-I"$cxxinc" -isystem "$apex/include" -isystem "$apex/$ainc" \
	-c "$apex/tests/apex_cxx17_smoke.cpp" -o "$OUT/smoke-$arch.o"
ld.lld -m "$emu" -static -no-pie --build-id=none \
	-z max-page-size=4096 -z noexecstack -T "$apex/ld/$arch-r9-user.ld" \
	-o "$OUT/apex_cxx17_smoke_$arch.elf" \
	"$apex/build/$arch/obj/runtime/crt0_$arch.o" "$OUT/smoke-$arch.o" \
	--start-group "$apex/build/$arch/libapex.a" \
	"$libs/libc++.a" "$libs/libc++abi.a" "$libs/libclang_rt.builtins.a" \
	--end-group
SH
if ! nix develop "$ROOT/vendor/apex" -c sh "$R9_GATE_OUT/build-smoke.sh" "$ROOT" "$R9_GATE_OUT" \
	>"$R9_GATE_OUT/build-smoke.log" 2>&1; then
	tail -50 "$R9_GATE_OUT/build-smoke.log" >&2 || true
	err "building apex_cxx17_smoke x86_64 ELF failed"
fi
X64_ELF="$R9_GATE_OUT/apex_cxx17_smoke_x86_64.elf"
[ -f "$X64_ELF" ] || err "missing $X64_ELF"

# --- validate with r9-elfcheck -----------------------------------------
if [ "${R9_APEX_CXX_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== apex-cxx17-x64: r9-elfcheck --deny-warnings (STD-K06)"
	cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml" \
		>"$R9_GATE_OUT/elfcheck-build.log" 2>&1 \
		|| err "building r9-elfcheck failed"
	ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
	[ -x "$ELFCHECK" ] || err "r9-elfcheck was not built"
	"$ELFCHECK" --deny-warnings "$X64_ELF" \
		>"$R9_GATE_OUT/r9-elfcheck.log" \
		|| { cat "$R9_GATE_OUT/r9-elfcheck.log" >&2; err "r9-elfcheck --deny-warnings failed"; }
	cat "$R9_GATE_OUT/r9-elfcheck.log"
fi

# --- venue: the q35 GRUB ISO channel is x86_64-linux only --------------
if [ "$(uname -s)" != "Linux" ] || [ "$(uname -m)" != "x86_64" ]; then
	echo "GATE-VENUE not-linux — the q35 channel needs an x86_64-linux host (grub-mkrescue i386-pc); apex_cxx17_smoke x86_64 ELF check passed, live leg skipped"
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
R9_MEM="${R9_MEM:-1024M}"

# --- the disposable chain-image overlay -------------------------------
if [ "${R9_APEX_CXX_SKIP_IMAGE:-0}" != "1" ]; then
	echo "== apex-cxx17-x64: assembling chain image (cargo xtask image --arch x86-64 --image chain)"
	( cd "$ROOT" && cargo xtask image --arch x86-64 --image chain ) \
		>"$R9_GATE_OUT/xtask-image.log" 2>&1 \
		|| { tail -40 "$R9_GATE_OUT/xtask-image.log" >&2; err "cargo xtask image failed"; }
fi
STAGE="$ROOT/target/images/x86_64/chain.stage"
[ -d "$STAGE" ] || err "$STAGE missing (run cargo xtask image --arch x86-64 --image chain)"
[ -d "$STAGE/amd64/bin" ] || err "$STAGE has no /amd64/bin"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="selfhost-cxx17-x64-$$-$(date +%s)"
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
install -m 0755 "$X64_ELF" "$ROOTFS/amd64/bin/apex_cxx17_smoke"
"$R9_MKPAQFS" -o "$TMPD/apex-cxx17-bootfs.paq" "$ROOTFS"
BOOTFS="$TMPD/apex-cxx17-bootfs.paq"
[ -s "$BOOTFS" ] || err "mkpaqfs produced an empty image"

mkdir -p "$TMPD/iso"
if ! "$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD/iso" --append="debug=proc" \
	"$BOOTFS" bootfs.paq >"$R9_GATE_OUT/iso-builder.log" 2>&1; then
	tail -40 "$R9_GATE_OUT/iso-builder.log" >&2 || true
	err "r9-iso-builder failed"
fi
R9_ISO="$TMPD/iso/boot.iso"
[ -s "$R9_ISO" ] || err "iso-builder produced an empty $R9_ISO"

R9_SMOKE_LOG="${R9_SMOKE_LOG:-$R9_GATE_OUT/apex-cxx17-smoke-x64.log}"
rm -f "$R9_SMOKE_LOG"

DRIVER="$TMPD/driver.expect"
cat >"$DRIVER" <<'EXPECT'
#!/usr/bin/env expect -f
set timeout 600
match_max -d 65536
foreach v {R9_ISO R9_SMOKE_LOG} {
    if {![info exists env($v)]} { puts stderr "apex-cxx17-smoke-x64: \$$v unset"; exit 2 }
}
set QEMU [expr {[info exists env(R9_QEMU)] ? $env(R9_QEMU) : "qemu-system-x86_64"}]
set MACHINE [expr {[info exists env(R9_MACHINE)] ? $env(R9_MACHINE) : "q35"}]
set CPU [expr {[info exists env(R9_CPU)] ? $env(R9_CPU) : "qemu64"}]
set ACCEL [expr {[info exists env(R9_ACCEL)] ? $env(R9_ACCEL) : "tcg"}]
set SMP [expr {[info exists env(R9_SMP)] ? $env(R9_SMP) : "2"}]
set MEM [expr {[info exists env(R9_MEM)] ? $env(R9_MEM) : "1024M"}]
set TAG [expr {[info exists env(R9_RUN_TAG)] ? $env(R9_RUN_TAG) : "cxx17-x64-[pid]-[clock seconds]"}]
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
        -re $re { puts stderr "apex-cxx17-smoke-x64: stage ok — $name" }
        timeout { puts stderr "apex-cxx17-smoke-x64: TIMEOUT at stage: $name"; cleanup; exit 1 }
        eof { puts stderr "apex-cxx17-smoke-x64: qemu exited (EOF) at stage: $name"; cleanup; exit 1 }
    }
}
expect_before {
    -re {WATCHDOG:|user fault|panicked at|KERNEL PANIC|DOUBLE FAULT|GENERAL PROTECTION|unresolvable fault|exited: "fault"|exited: "abort"|bad fd|bad user buffer} {
        puts stderr "apex-cxx17-smoke-x64: FAIL — kernel fault/panic marker on the wire"
        cleanup
        exit 1
    }
}
stage banner {r9 from the Internet}
stage paqfs {paqfs\.\.\.}
stage prompt {% }
send "/amd64/bin/apex_cxx17_smoke\r"
stage vector {apex-cxx17: vector ok}
stage string {apex-cxx17: string ok}
stage unordered_map {apex-cxx17: unordered_map ok}
stage sort {apex-cxx17: sort ok}
stage unique_ptr {apex-cxx17: unique_ptr ok}
stage posix_memalign {apex-cxx17: posix_memalign ok}
stage summary {apex cxx17 smoke: argc=1 argv0=/amd64/bin/apex_cxx17_smoke failures=0}
stage exit {process [0-9]+ exited: ""}
stage post-prompt {% }
log_file
set fh [open $env(R9_SMOKE_LOG) r]
set whole [read $fh]
close $fh
foreach bad {"WATCHDOG:" "user fault" "panicked at" "KERNEL PANIC" "DOUBLE FAULT" "GENERAL PROTECTION" \
             "unresolvable fault" {exited: "fault"} {exited: "abort"} "bad fd" \
             "bad user buffer" "FAIL tests/apex_"} {
    if {[string match "*$bad*" $whole]} {
        puts stderr "apex-cxx17-smoke-x64: FAIL — whole-capture scan found '$bad'"
        cleanup
        exit 1
    }
}
puts stderr "apex-cxx17-smoke-x64: ALL STAGES PASS — C++17 STL static ELF64 ran on live r9 and exited 0"
cleanup
exit 0
EXPECT
chmod 0755 "$DRIVER"

echo "== apex-cxx17-x64: kernel $R9_KERNEL"
echo "== apex-cxx17-x64: shape  $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU smp=$R9_SMP mem=$R9_MEM"
echo "== apex-cxx17-x64: image  $R9_ISO ($(wc -c < "$R9_ISO" | tr -d ' ') bytes)"
echo "== apex-cxx17-x64: serial $R9_SMOKE_LOG"

export R9_ISO R9_SMOKE_LOG R9_QEMU
export R9_MACHINE R9_CPU R9_ACCEL R9_SMP R9_MEM R9_RUN_TAG

set +e
expect "$DRIVER"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "live C++17 STL gate FAILED (capture: $R9_SMOKE_LOG)"
fi
echo "== apex-cxx17-x64: PASS — C++17 STL static ELF64 ran and exited 0 on live r9 (x86_64 elfcheck green)"
exit 0
