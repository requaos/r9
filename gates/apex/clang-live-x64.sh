#!/usr/bin/env bash
# gates/apex/clang-live-x64.sh — Stage P3 (SELF-04) x86_64 native clang gate.
#
# Validates the native r9 x86_64 clang/clang++ binaries (from
# build_stage0_llvm_clang.sh --arch x86_64) and native rust-lld (from
# build_stage0_lld.sh --arch x86_64) with r9-elfcheck --deny-warnings and
# records their sizes / PT_LOAD counts.  On x86_64-linux it assembles the
# disposable chain-image overlay (native clang/clang++ staged in the
# DEV_ROOT bootfs, rust-lld + vendor/apex + Stage-0 C++17 sysroot), composes
# the q35 GRUB ISO with kernel-x64, boots QEMU, and runs
# /amd64/clang-gate/run.rc twice consecutively (C11 + C23 + C++17 STL
# compile, link through rust-lld, execute, 2x GREEN).
#
# The q35 live leg needs an x86_64-linux host (grub-mkrescue i386-pc).
# On any other host the ELF checks still run, then the live leg is skipped
# with a named GATE-VENUE not-linux line (exit 0); it is never reported as
# a live green.
#
# Everything the gate writes lives under R9_GATE_OUT (default
# target/gates/selfhost-p3/clang-live-x64); the committed chain image and
# xtask/manifests are read-only inputs.
#
# Env:
#   R9_CLANG_BIN        native x86_64 clang (default
#                       target/stage0-llvm-clang/x86_64/bin/clang)
#   R9_CLANGXX_BIN      native x86_64 clang++ (default sibling clang++)
#   R9_RUST_LLD         native x86_64 rust-lld (default
#                       target/stage0-lld/x86_64/sysroot/lib/rustlib/
#                       x86_64-unknown-r9/bin/rust-lld)
#   R9_KERNEL_PKG       kernel-x64 package dir (default nix build .#kernel-x64)
#   R9_KERNEL           kernel ELF (default $R9_KERNEL_PKG/kernel-x64.elf)
#   R9_ISO_BUILDER      host r9-iso-builder (default nix build .#iso-builder)
#   R9_MKPAQFS          host mkpaqfs (default nix build .#r9-mkpaqfs)
#   R9_QEMU             default qemu-system-x86_64
#   R9_ACCEL            auto | kvm | hvf | tcg (default auto)
#   R9_SMP              default 2
#   R9_MEM              default 2048M
#   R9_GATE_OUT         default target/gates/selfhost-p3/clang-live-x64
#   R9_CLANG_LOG        default $R9_GATE_OUT/clang-live-x64.log
#   R9_JOBS             sysroot/build parallelism (default 4)
#   R9_CLANG_SKIP_APEX=1     reuse vendor/apex/build
#   R9_CLANG_SKIP_SYSROOT=1  reuse target/stage0-cxx/x86_64
#   R9_CLANG_SKIP_ELFCHECK=1
#   R9_CLANG_SKIP_IMAGE=1    reuse target/images/x86_64/chain.stage
#
# usage: nix develop -c gates/apex/clang-live-x64.sh
# exit 0 on all-pass (or ELF-only + GATE-VENUE skip off x86_64-linux);
# 1 on a failed stage (named on stderr); 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "clang-live-x64: $*" >&2; exit 2; }

if [ "${R9_CLANG_X64_GATE_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-x86_64 expect cargo; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "qemu/expect/cargo missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_CLANG_X64_GATE_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -f "$ROOT/xtask/manifests/amd64/chain.toml" ] \
	|| err "$ROOT/xtask/manifests/amd64/chain.toml is missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/selfhost-p3/clang-live-x64}"
mkdir -p "$R9_GATE_OUT"

# --- locate the native r9 x86_64 clang/clang++ and rust-lld ------------
if [ -z "${R9_CLANG_BIN:-}" ]; then
	for candidate in \
		"$ROOT/target/stage0-llvm-clang/x86_64/bin/clang" \
		"$ROOT/target/stage0-llvm-clang/x86_64/llvm/bin/clang"; do
		if [ -f "$candidate" ]; then
			R9_CLANG_BIN="$candidate"
			break
		fi
	done
fi
R9_CLANG_BIN="${R9_CLANG_BIN:-}"
[ -n "$R9_CLANG_BIN" ] && [ -f "$R9_CLANG_BIN" ] \
	|| err "native x86_64 clang not found (run build_stage0_llvm_clang.sh --arch x86_64 or set R9_CLANG_BIN)"
if [ -z "${R9_CLANGXX_BIN:-}" ]; then
	if [ -x "$(dirname "$R9_CLANG_BIN")/clang++" ]; then
		R9_CLANGXX_BIN="$(dirname "$R9_CLANG_BIN")/clang++"
	fi
fi
R9_CLANGXX_BIN="${R9_CLANGXX_BIN:-}"
[ -n "$R9_CLANGXX_BIN" ] && [ -f "$R9_CLANGXX_BIN" ] \
	|| err "native x86_64 clang++ not found beside $R9_CLANG_BIN (or set R9_CLANGXX_BIN)"

if [ -z "${R9_RUST_LLD:-}" ]; then
	for candidate in \
		"$ROOT/target/stage0-lld/x86_64/sysroot/lib/rustlib/x86_64-unknown-r9/bin/rust-lld" \
		"$ROOT/target/stage0-lld/x86_64/sysroot/x86_64-unknown-r9/bin/rust-lld"; do
		if [ -f "$candidate" ]; then
			R9_RUST_LLD="$candidate"
			break
		fi
	done
fi
R9_RUST_LLD="${R9_RUST_LLD:-}"
[ -n "$R9_RUST_LLD" ] && [ -f "$R9_RUST_LLD" ] \
	|| err "native x86_64 rust-lld not found (run build_stage0_lld.sh --arch x86_64 or set R9_RUST_LLD)"

CLANG_SIZE=$(wc -c < "$R9_CLANG_BIN" | tr -d ' ')
LLD_SIZE=$(wc -c < "$R9_RUST_LLD" | tr -d ' ')
echo "== clang-live-x64: clang    $R9_CLANG_BIN ($CLANG_SIZE bytes)"
echo "== clang-live-x64: clang++  $R9_CLANGXX_BIN"
echo "== clang-live-x64: rust-lld $R9_RUST_LLD ($LLD_SIZE bytes)"
if [ "$CLANG_SIZE" -gt $((16 * 1024 * 1024)) ]; then
	echo "== clang-live-x64: note clang exceeds 16 MiB mounted-exec staging cap; staged on DEV_ROOT bootfs (demand-paged), not /tmp"
fi

if [ "${R9_CLANG_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== clang-live-x64: r9-elfcheck --deny-warnings (STD-K06)"
	cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml" \
		>"$R9_GATE_OUT/elfcheck-build.log" 2>&1 \
		|| err "building r9-elfcheck failed"
	ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
	[ -x "$ELFCHECK" ] || err "r9-elfcheck was not built"
	"$ELFCHECK" --deny-warnings "$R9_CLANG_BIN" "$R9_CLANGXX_BIN" "$R9_RUST_LLD" \
		>"$R9_GATE_OUT/r9-elfcheck.log" \
		|| { cat "$R9_GATE_OUT/r9-elfcheck.log" >&2; err "native clang/rust-lld failed r9-elfcheck --deny-warnings"; }
	cat "$R9_GATE_OUT/r9-elfcheck.log"
fi

# --- venue: the q35 GRUB ISO channel is x86_64-linux only --------------
if [ "$(uname -s)" != "Linux" ] || [ "$(uname -m)" != "x86_64" ]; then
	echo "GATE-VENUE not-linux — the q35 channel needs an x86_64-linux host (grub-mkrescue i386-pc); clang x86_64 ELF check passed, live leg skipped"
	exit 0
fi

# --- APEX runtime + Stage-0 C++17 sysroot (x86_64) ---------------------
if [ "${R9_CLANG_SKIP_APEX:-0}" != "1" ]; then
	echo "== clang-live-x64: nix develop ./vendor/apex -c make check"
	if ! nix develop "$ROOT/vendor/apex" -c make -C "$ROOT/vendor/apex" check \
		>"$R9_GATE_OUT/apex-make-check.log" 2>&1; then
		tail -40 "$R9_GATE_OUT/apex-make-check.log" >&2 || true
		err "vendor/apex make check failed"
	fi
fi
if [ "${R9_CLANG_SKIP_SYSROOT:-0}" != "1" ]; then
	echo "== clang-live-x64: build_stage0_cxx.sh --arch x86_64"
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

RESOURCE_VER=
RESOURCE_SRC=
for d in "$ROOT/target/stage0-llvm-clang/x86_64/llvm/lib/clang"/*/include; do
	if [ -d "$d" ]; then
		RESOURCE_SRC=$d
		RESOURCE_VER=$(basename "$(dirname "$d")")
		break
	fi
done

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
R9_MEM="${R9_MEM:-2048M}"

# --- disposable chain-image overlay -----------------------------------
if [ "${R9_CLANG_SKIP_IMAGE:-0}" != "1" ]; then
	echo "== clang-live-x64: assembling chain image (cargo xtask image --arch x86-64 --image chain)"
	( cd "$ROOT" && cargo xtask image --arch x86-64 --image chain ) \
		>"$R9_GATE_OUT/xtask-image.log" 2>&1 \
		|| { tail -40 "$R9_GATE_OUT/xtask-image.log" >&2; err "cargo xtask image failed"; }
fi
STAGE="$ROOT/target/images/x86_64/chain.stage"
[ -d "$STAGE" ] || err "$STAGE missing (run cargo xtask image --arch x86-64 --image chain)"
[ -d "$STAGE/amd64/bin" ] || err "$STAGE has no /amd64/bin"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="clang-live-x64-$$-$(date +%s)"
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
GATE="$ROOTFS/amd64/clang-gate"
mkdir -p "$GATE/bin" "$GATE/src" "$GATE/apex/arch-include" \
	"$GATE/apex/cxx/include/c++/v1" "$GATE/apex/cxx/lib"
install -m 0755 "$R9_CLANG_BIN" "$GATE/bin/clang"
install -m 0755 "$R9_CLANGXX_BIN" "$GATE/bin/clang++"
install -m 0755 "$R9_RUST_LLD" "$GATE/bin/ld.lld"
if [ -n "$RESOURCE_SRC" ]; then
	mkdir -p "$GATE/lib/clang/$RESOURCE_VER"
	cp -a "$RESOURCE_SRC" "$GATE/lib/clang/$RESOURCE_VER/include"
fi
cp -a "$ROOT/vendor/apex/include/." "$GATE/apex/include/"
cp -a "$ROOT/vendor/apex/amd64/include/." "$GATE/apex/arch-include/"
install -m 0644 "$ROOT/vendor/apex/ld/x86_64-r9-user.ld" "$GATE/apex/ldscript"
install -m 0644 "$ROOT/vendor/apex/build/x86_64/obj/runtime/crt0_x86_64.o" "$GATE/apex/crt0.o"
install -m 0644 "$ROOT/vendor/apex/build/x86_64/libapex.a" "$GATE/apex/libapex.a"
cp -a "$sysroot/include/c++/v1/." "$GATE/apex/cxx/include/c++/v1/"
for lib in libc++.a libc++abi.a libclang_rt.builtins.a; do
	install -m 0644 "$sysroot/lib/$lib" "$GATE/apex/cxx/lib/$lib"
done

cat >"$GATE/src/c11_smoke.c" <<'C11'
#include <stdio.h>

int main(int argc, char **argv) {
    (void)argv;
    int v[5] = {5, 1, 4, 2, 3};
    for (int i = 0; i < 5; i++)
        for (int j = i + 1; j < 5; j++)
            if (v[j] < v[i]) {
                int t = v[i];
                v[i] = v[j];
                v[j] = t;
            }
    if (v[0] != 1 || v[1] != 2 || v[2] != 3 || v[3] != 4 || v[4] != 5)
        return 2;
    printf("clang-live-c11: PASS sorted=%d,%d,%d,%d,%d argc=%d\n",
           v[0], v[1], v[2], v[3], v[4], argc);
    return 0;
}
C11

cat >"$GATE/src/cxx17_smoke.cpp" <<'CXX17'
#include <algorithm>
#include <cstdio>
#include <vector>

extern "C" int main() {
    std::vector<int> v;
    v.push_back(5);
    v.push_back(1);
    v.push_back(4);
    v.push_back(2);
    v.push_back(3);
    std::sort(v.begin(), v.end());
    if (v.size() != 5 || v[0] != 1 || v[1] != 2 || v[2] != 3 ||
        v[3] != 4 || v[4] != 5)
        return 2;
    std::printf("clang-live-cxx17: PASS sorted=%d,%d,%d,%d,%d size=%zu\n",
                v[0], v[1], v[2], v[3], v[4], v.size());
    return 0;
}
CXX17

cat >"$GATE/src/c23_smoke.c" <<'C23'
#include <limits.h>
#include <stdbit.h>
#include <stdckdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

#if !defined(__STDC_VERSION__) || __STDC_VERSION__ < 202311L
#error "clang-live C23 smoke requires -std=c23"
#endif

static_assert(__STDC_VERSION_STDBIT_H__ == 202311L);
static_assert(__STDC_ENDIAN_NATIVE__ == __STDC_ENDIAN_LITTLE__);

int main(void) {
    constexpr int base = 42;
    typeof(base) answer = 7;
    nullptr_t np = nullptr;
    bool ok = true;
    int r = 0;
    int ov = 0;
    unsigned int uov = 0;
    long long lr = 0;
    long long lov = 0;
    char buf[8] = {};
    unsigned char secret[4] = {1, 2, 3, 4};

    if (!ok || answer != 7 || np != nullptr)
        return 2;
    if (ckd_add(&r, 20, 22) || r != 42)
        return 3;
    if (!ckd_add(&ov, INT_MAX, 1))
        return 4;
    if (!ckd_sub(&uov, 0u, 1u))
        return 5;
    if (ckd_mul(&lr, 1000000LL, 1000000LL) || lr != 1000000000000LL)
        return 6;
    if (!ckd_mul(&lov, LLONG_MAX, 2LL))
        return 7;
    if (stdc_leading_zeros(1u) != 31u ||
        stdc_trailing_zeros(8u) != 3u ||
        stdc_count_ones(0xf0f0u) != 8u ||
        stdc_bit_ceil(17u) != 32u ||
        !stdc_has_single_bit(16u) ||
        stdc_bit_width(0x8000u) != 16u ||
        stdc_leading_zeros_ull(0) != 64u)
        return 8;
    if (memccpy(buf, "abc", 'b', 3) != buf + 2)
        return 9;
    if (memset_explicit(secret, 0, sizeof secret) != secret ||
        secret[0] != 0 || secret[3] != 0)
        return 10;
    printf("clang-live-c23: PASS ckd=%d,%lld bits=%u,%u,%u mem=%s\n",
           r, lr, stdc_leading_zeros(1u), stdc_trailing_zeros(8u),
           stdc_count_ones(0xf0f0u), buf);
    return 0;
}
C23

cat >"$GATE/run.rc" <<'RC'
/amd64/bin/rm -f /tmp/c11_smoke /tmp/c11_smoke.o /tmp/cxx17_smoke /tmp/cxx17_smoke.o /tmp/c23_smoke /tmp/c23_smoke.o
/amd64/clang-gate/bin/clang --version
if (! ~ $status '') {
  echo clang-live: FAIL clang-version $status
  exit 1
}
echo clang-live: version ok

/amd64/clang-gate/bin/clang '--target=x86_64-unknown-none-elf' '-std=c11' -O2 -mno-red-zone -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE '-DPATH_MAX=4096' -isystem /amd64/clang-gate/apex/include -isystem /amd64/clang-gate/apex/arch-include -c /amd64/clang-gate/src/c11_smoke.c -o /tmp/c11_smoke.o
if (! ~ $status '') {
  echo clang-live: FAIL c11-compile $status
  exit 1
}
echo clang-live: c11 compiled

/amd64/clang-gate/bin/ld.lld -m elf_x86_64 -static -no-pie '--build-id=none' -z 'max-page-size=4096' -z noexecstack -T /amd64/clang-gate/apex/ldscript -o /tmp/c11_smoke /amd64/clang-gate/apex/crt0.o /tmp/c11_smoke.o --start-group /amd64/clang-gate/apex/libapex.a --end-group
if (! ~ $status '') {
  echo clang-live: FAIL c11-link $status
  exit 1
}
echo clang-live: c11 linked

/tmp/c11_smoke
if (! ~ $status '') {
  echo clang-live: FAIL c11-run $status
  exit 1
}
echo clang-live: c11 exit ok

/amd64/clang-gate/bin/clang++ '--target=x86_64-unknown-none-elf' '-std=gnu++17' -O2 -mno-red-zone -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc -fno-exceptions -fno-rtti -fno-threadsafe-statics -nostdinc++ -D_WCHAR_T -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE '-DPATH_MAX=4096' -I/amd64/clang-gate/apex/cxx/include/c++/v1 -isystem /amd64/clang-gate/apex/include -isystem /amd64/clang-gate/apex/arch-include -c /amd64/clang-gate/src/cxx17_smoke.cpp -o /tmp/cxx17_smoke.o
if (! ~ $status '') {
  echo clang-live: FAIL cxx17-compile $status
  exit 1
}
echo clang-live: cxx17 compiled

/amd64/clang-gate/bin/ld.lld -m elf_x86_64 -static -no-pie '--build-id=none' -z 'max-page-size=4096' -z noexecstack -T /amd64/clang-gate/apex/ldscript -o /tmp/cxx17_smoke /amd64/clang-gate/apex/crt0.o /tmp/cxx17_smoke.o --start-group /amd64/clang-gate/apex/libapex.a /amd64/clang-gate/apex/cxx/lib/libc++.a /amd64/clang-gate/apex/cxx/lib/libc++abi.a /amd64/clang-gate/apex/cxx/lib/libclang_rt.builtins.a --end-group
if (! ~ $status '') {
  echo clang-live: FAIL cxx17-link $status
  exit 1
}
echo clang-live: cxx17 linked

/tmp/cxx17_smoke
if (! ~ $status '') {
  echo clang-live: FAIL cxx17-run $status
  exit 1
}
echo clang-live: cxx17 exit ok
/amd64/clang-gate/bin/clang '--target=x86_64-unknown-none-elf' '-std=c23' -O2 -mno-red-zone -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE '-DPATH_MAX=4096' -isystem /amd64/clang-gate/apex/include -isystem /amd64/clang-gate/apex/arch-include -c /amd64/clang-gate/src/c23_smoke.c -o /tmp/c23_smoke.o
if (! ~ $status '') {
  echo clang-live: FAIL c23-compile $status
  exit 1
}
echo clang-live: c23 compiled

/amd64/clang-gate/bin/ld.lld -m elf_x86_64 -static -no-pie '--build-id=none' -z 'max-page-size=4096' -z noexecstack -T /amd64/clang-gate/apex/ldscript -o /tmp/c23_smoke /amd64/clang-gate/apex/crt0.o /tmp/c23_smoke.o --start-group /amd64/clang-gate/apex/libapex.a --end-group
if (! ~ $status '') {
  echo clang-live: FAIL c23-link $status
  exit 1
}
echo clang-live: c23 linked

/tmp/c23_smoke
if (! ~ $status '') {
  echo clang-live: FAIL c23-run $status
  exit 1
}
echo clang-live: c23 exit ok
echo clang-live: round done
RC

"$R9_MKPAQFS" -b 65535 -o "$TMPD/clang-live-bootfs.paq" "$ROOTFS"
BOOTFS="$TMPD/clang-live-bootfs.paq"
[ -s "$BOOTFS" ] || err "mkpaqfs produced an empty image"

mkdir -p "$TMPD/iso"
if ! "$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD/iso" --append="debug=proc" \
	"$BOOTFS" bootfs.paq >"$R9_GATE_OUT/iso-builder.log" 2>&1; then
	tail -40 "$R9_GATE_OUT/iso-builder.log" >&2 || true
	err "r9-iso-builder failed"
fi
R9_ISO="$TMPD/iso/boot.iso"
[ -s "$R9_ISO" ] || err "iso-builder produced an empty $R9_ISO"

R9_SMOKE_LOG="${R9_CLANG_LOG:-$R9_GATE_OUT/clang-live-x64.log}"
rm -f "$R9_SMOKE_LOG"

echo "== clang-live-x64: kernel $R9_KERNEL"
echo "== clang-live-x64: shape  $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU smp=$R9_SMP mem=$R9_MEM"
echo "== clang-live-x64: image  $R9_ISO ($(wc -c < "$R9_ISO" | tr -d ' ') bytes)"
echo "== clang-live-x64: serial $R9_SMOKE_LOG"

export R9_ISO R9_SMOKE_LOG R9_QEMU
export R9_MACHINE R9_CPU R9_ACCEL R9_SMP R9_MEM R9_RUN_TAG

set +e
expect "$ROOT/gates/apex/clang-live-x64.expect"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "live native clang/clang++ gate FAILED (capture: $R9_SMOKE_LOG)"
fi
echo "== clang-live-x64: PASS — native clang/clang++ + rust-lld compiled and ran C11 + C++17 STL + C23 twice inside live r9"
exit 0
