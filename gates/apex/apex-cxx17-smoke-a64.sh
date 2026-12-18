#!/usr/bin/env bash
# gates/apex/apex-cxx17-smoke-a64.sh — Stage P1 (SELF-02) C++17 STL gate.
#
# Builds the aarch64 and x86_64 C++17 STL smoke
# (vendor/apex/tests/apex_cxx17_smoke.cpp) against the Stage-0 C++17
# sysroot from build_stage0_cxx.sh and vendor/apex/libapex.a, validates
# both static ELF64s with r9-elfcheck --deny-warnings, stages the aarch64
# binary into a disposable bootfs overlay (never a committed manifest),
# and boots the aarch64 virtshell kernel under QEMU.  From rc it runs
# /arm64/bin/apex_cxx17_smoke and asserts the STL pass markers plus a
# clean exit-0 wait record.
#
# Everything the gate writes lives under R9_GATE_OUT (default
# target/gates/selfhost-cxx17-a64); the committed bootfs.stage and
# xtask/manifests are read-only inputs.
#
# Env:
#   R9_KERNEL_PKG        kernel-virt package dir (default: nix build .#kernel-virt)
#   R9_KERNEL            kernel ELF (default: $R9_KERNEL_PKG/kernel-virt.elf)
#   R9_DTB_SRC           DTB (default: $R9_KERNEL_PKG/aarch64/lib/virt-gicv3.dtb)
#   R9_MKPAQFS           host mkpaqfs (default: nix build .#r9-mkpaqfs)
#   R9_QEMU              default qemu-system-aarch64
#   R9_ACCEL             auto | hvf | kvm | tcg (default auto)
#   R9_SMP               default 2
#   R9_GATE_OUT          default target/gates/selfhost-cxx17-a64
#   R9_SMOKE_LOG         default $R9_GATE_OUT/apex-cxx17-smoke-a64.log
#   R9_JOBS              sysroot/build parallelism (default 4)
#   R9_APEX_CXX_SKIP_APEX=1     reuse vendor/apex/build
#   R9_APEX_CXX_SKIP_SYSROOT=1  reuse target/stage0-cxx (skip build_stage0_cxx)
#   R9_APEX_CXX_SKIP_ELFCHECK=1
#   R9_APEX_CXX_SKIP_IMAGE=1    reuse target/images/aarch64/bootfs.stage
#
# usage: nix develop -c gates/apex/apex-cxx17-smoke-a64.sh
# exit 0 on all-pass; 1 on a failed stage (named on stderr); 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "apex-cxx17-smoke-a64: $*" >&2; exit 2; }

# Re-enter the root devshell when a host tool is missing.  The guard keeps a
# second nix develop from nesting forever.
if [ "${R9_APEX_CXX_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-aarch64 fdtput expect cargo; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "qemu/fdtput/expect/cargo missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_APEX_CXX_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -f "$ROOT/xtask/manifests/arm64/bootfs.toml" ] \
	|| err "$ROOT/xtask/manifests/arm64/bootfs.toml is missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/selfhost-cxx17-a64}"
mkdir -p "$R9_GATE_OUT"

# --- APEX runtime + Stage-0 C++17 sysroots -----------------------------
if [ "${R9_APEX_CXX_SKIP_APEX:-0}" != "1" ]; then
	echo "== apex-cxx17: nix develop ./vendor/apex -c make check"
	if ! nix develop "$ROOT/vendor/apex" -c make -C "$ROOT/vendor/apex" check \
		>"$R9_GATE_OUT/apex-make-check.log" 2>&1; then
		tail -40 "$R9_GATE_OUT/apex-make-check.log" >&2 || true
		err "vendor/apex make check failed"
	fi
fi

if [ "${R9_APEX_CXX_SKIP_SYSROOT:-0}" != "1" ]; then
	for arch in aarch64 x86_64; do
		echo "== apex-cxx17: build_stage0_cxx.sh --arch $arch"
		if ! R9_JOBS="${R9_JOBS:-4}" sh "$ROOT/tools/r9-toolchain/scripts/build_stage0_cxx.sh" \
			--arch "$arch" >"$R9_GATE_OUT/sysroot-$arch.log" 2>&1; then
			tail -40 "$R9_GATE_OUT/sysroot-$arch.log" >&2 || true
			err "build_stage0_cxx.sh --arch $arch failed"
		fi
	done
fi

for arch in aarch64 x86_64; do
	sysroot="$ROOT/target/stage0-cxx/$arch"
	for f in include/c++/v1/vector lib/libc++.a lib/libc++abi.a \
		lib/libclang_rt.builtins.a; do
		[ -e "$sysroot/$f" ] || err "missing $sysroot/$f (run build_stage0_cxx.sh --arch $arch)"
	done
	for f in libapex.a obj/runtime/crt0_$arch.o; do
		[ -e "$ROOT/vendor/apex/build/$arch/$f" ] || err "missing vendor/apex/build/$arch/$f (build vendor/apex first)"
	done
done

# --- build both smoke ELFs statically over APEX + libc++ ---------------
echo "== apex-cxx17: build apex_cxx17_smoke ({aarch64,x86_64})"
cat >"$R9_GATE_OUT/build-smoke.sh" <<'SH'
set -eu
ROOT=$1
OUT=$2
for arch in aarch64 x86_64; do
	case "$arch" in
	aarch64) triple=aarch64-unknown-none-elf; emu=aarch64elf; ainc=arch/aarch64/include; aflags= ;;
	x86_64) triple=x86_64-unknown-none-elf; emu=elf_x86_64; ainc=amd64/include; aflags=-mno-red-zone ;;
	esac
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
done
SH
if ! nix develop "$ROOT/vendor/apex" -c sh "$R9_GATE_OUT/build-smoke.sh" "$ROOT" "$R9_GATE_OUT" \
	>"$R9_GATE_OUT/build-smoke.log" 2>&1; then
	tail -50 "$R9_GATE_OUT/build-smoke.log" >&2 || true
	err "building apex_cxx17_smoke ELFs failed"
fi
A64_ELF="$R9_GATE_OUT/apex_cxx17_smoke_aarch64.elf"
X64_ELF="$R9_GATE_OUT/apex_cxx17_smoke_x86_64.elf"
[ -f "$A64_ELF" ] || err "missing $A64_ELF"
[ -f "$X64_ELF" ] || err "missing $X64_ELF"

# --- validate with r9-elfcheck -----------------------------------------
if [ "${R9_APEX_CXX_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== apex-cxx17: r9-elfcheck --deny-warnings (STD-K06)"
	cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml" \
		>"$R9_GATE_OUT/elfcheck-build.log" 2>&1 \
		|| err "building r9-elfcheck failed"
	ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
	[ -x "$ELFCHECK" ] || err "r9-elfcheck was not built"
	"$ELFCHECK" --deny-warnings "$A64_ELF" "$X64_ELF" \
		>"$R9_GATE_OUT/r9-elfcheck.log" \
		|| { cat "$R9_GATE_OUT/r9-elfcheck.log" >&2; err "r9-elfcheck --deny-warnings failed"; }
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

# --- the disposable bootfs overlay ------------------------------------
if [ "${R9_APEX_CXX_SKIP_IMAGE:-0}" != "1" ]; then
	echo "== apex-cxx17: assembling bootfs (cargo xtask image --arch aarch64 --image bootfs)"
	( cd "$ROOT" && cargo xtask image --arch aarch64 --image bootfs ) \
		>"$R9_GATE_OUT/xtask-image.log" 2>&1 \
		|| { tail -40 "$R9_GATE_OUT/xtask-image.log" >&2; err "cargo xtask image failed"; }
fi
STAGE="$ROOT/target/images/aarch64/bootfs.stage"
[ -d "$STAGE" ] || err "$STAGE missing (run cargo xtask image --arch aarch64 --image bootfs)"
[ -d "$STAGE/arm64/bin" ] || err "$STAGE has no /arm64/bin"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="selfhost-cxx17-$$-$(date +%s)"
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
install -m 0755 "$A64_ELF" "$ROOTFS/arm64/bin/apex_cxx17_smoke"
"$R9_MKPAQFS" -o "$TMPD/apex-cxx17-bootfs.paq" "$ROOTFS"
R9_INITRD="$TMPD/apex-cxx17-bootfs.paq"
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

R9_SMOKE_LOG="${R9_SMOKE_LOG:-$R9_GATE_OUT/apex-cxx17-smoke-a64.log}"
rm -f "$R9_SMOKE_LOG"

DRIVER="$TMPD/driver.expect"
cat >"$DRIVER" <<'EXPECT'
#!/usr/bin/expect -f
set timeout 600
match_max -d 65536
foreach v {R9_KERNEL R9_DTB R9_INITRD R9_SMOKE_LOG} {
    if {![info exists env($v)]} { puts stderr "apex-cxx17-smoke-a64: \$$v unset"; exit 2 }
}
set QEMU [expr {[info exists env(R9_QEMU)] ? $env(R9_QEMU) : "qemu-system-aarch64"}]
set MACHINE [expr {[info exists env(R9_MACHINE)] ? $env(R9_MACHINE) : "virt,gic-version=3"}]
set CPU [expr {[info exists env(R9_CPU)] ? $env(R9_CPU) : "cortex-a72"}]
set ACCEL [expr {[info exists env(R9_ACCEL)] ? $env(R9_ACCEL) : "tcg"}]
set SMP [expr {[info exists env(R9_SMP)] ? $env(R9_SMP) : "2"}]
set TAG [expr {[info exists env(R9_RUN_TAG)] ? $env(R9_RUN_TAG) : "cxx17-[pid]-[clock seconds]"}]
exec rm -f $env(R9_SMOKE_LOG)
spawn $QEMU -M $MACHINE -cpu $CPU -smp $SMP -m 1024M -accel $ACCEL \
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
        -re $re { puts stderr "apex-cxx17-smoke-a64: stage ok — $name" }
        timeout { puts stderr "apex-cxx17-smoke-a64: TIMEOUT at stage: $name"; cleanup; exit 1 }
        eof { puts stderr "apex-cxx17-smoke-a64: qemu exited (EOF) at stage: $name"; cleanup; exit 1 }
    }
}
expect_before {
    -re {user fault|panicked at|KERNEL PANIC|DOUBLE FAULT|GENERAL PROTECTION|sync exception from EL1|exited: "fault"|exited: "abort"|bad fd|bad user buffer} {
        puts stderr "apex-cxx17-smoke-a64: FAIL — kernel fault/panic marker on the wire"
        cleanup
        exit 1
    }
}
stage banner {r9 from the Internet}
stage paqfs {paqfs\.\.\.}
stage prompt {% }
send "/arm64/bin/apex_cxx17_smoke\r"
stage vector {apex-cxx17: vector ok}
stage string {apex-cxx17: string ok}
stage unordered_map {apex-cxx17: unordered_map ok}
stage sort {apex-cxx17: sort ok}
stage unique_ptr {apex-cxx17: unique_ptr ok}
stage posix_memalign {apex-cxx17: posix_memalign ok}
stage summary {apex cxx17 smoke: argc=1 argv0=/arm64/bin/apex_cxx17_smoke failures=0}
stage exit {process [0-9]+ exited: ""}
stage post-prompt {% }
log_file
set fh [open $env(R9_SMOKE_LOG) r]
set whole [read $fh]
close $fh
foreach bad {"user fault" "panicked at" "KERNEL PANIC" "DOUBLE FAULT" "GENERAL PROTECTION" \
             "sync exception from EL1" {exited: "fault"} {exited: "abort"} "bad fd" \
             "bad user buffer" "FAIL tests/apex_"} {
    if {[string match "*$bad*" $whole]} {
        puts stderr "apex-cxx17-smoke-a64: FAIL — whole-capture scan found '$bad'"
        cleanup
        exit 1
    }
}
puts stderr "apex-cxx17-smoke-a64: ALL STAGES PASS — C++17 STL static ELF64 ran on live r9 and exited 0"
cleanup
exit 0
EXPECT
chmod 0755 "$DRIVER"

echo "== apex-cxx17: kernel $R9_KERNEL"
echo "== apex-cxx17: shape  $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU smp=$R9_SMP"
echo "== apex-cxx17: image  $R9_INITRD ($(wc -c < "$R9_INITRD" | tr -d ' ') bytes)"
echo "== apex-cxx17: serial $R9_SMOKE_LOG"

export R9_KERNEL R9_DTB="$DTB" R9_INITRD R9_SMOKE_LOG R9_QEMU
export R9_MACHINE R9_CPU R9_ACCEL R9_SMP R9_RUN_TAG

set +e
expect "$DRIVER"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "live C++17 STL gate FAILED (capture: $R9_SMOKE_LOG)"
fi
echo "== apex-cxx17: PASS — C++17 STL static ELF64 ran and exited 0 on live r9 (aarch64+x86_64 elfcheck green)"
exit 0
