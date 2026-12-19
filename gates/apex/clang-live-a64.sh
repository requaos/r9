#!/usr/bin/env bash
# gates/apex/clang-live-a64.sh — Stage P3 (SELF-04) live native clang gate.
#
# Stages the native r9 aarch64 clang/clang++ binaries (from
# build_stage0_llvm_clang.sh), the native r9 rust-lld (from
# build_stage0_lld.sh), and the vendor/apex + Stage-0 C++17 sysroot into a
# disposable bootfs overlay.  The native clang binary may exceed r9's
# 16 MiB DEV_MNT eager-exec staging cap, so it is staged in the bootfs
# (DEV_ROOT, demand-paged) rather than /tmp.  Inside r9 (from rc):
#   ramfs -m /tmp
#   /arm64/bin/rc /arm64/clang-gate/run.rc
# where run.rc compiles and links a C11 program with native clang, a C23
# program (-std=c23: <stdbit.h>, <stdckdint.h>, C23 keywords and C23 libc)
# with native clang, and a C++17 STL (std::vector + std::sort) program
# with native clang++, links all three through native rust-lld against
# vendor/apex + libc++/libc++abi/compiler-rt, executes all three, and
# repeats the whole round twice (2x GREEN).
# Before boot it validates clang and rust-lld with r9-elfcheck
# --deny-warnings and records clang's size and PT_LOAD count.
#
# Everything the gate writes lives under R9_GATE_OUT (default
# target/gates/selfhost-p3/clang-live-a64); committed bootfs.stage and
# xtask/manifests are read-only inputs.
#
# Env:
#   R9_CLANG_BIN        native aarch64 clang (default
#                       target/stage0-llvm-clang/aarch64/bin/clang)
#   R9_CLANGXX_BIN      native aarch64 clang++ (default sibling clang++)
#   R9_RUST_LLD         native aarch64 rust-lld (default
#                       target/stage0-lld/aarch64/sysroot/lib/rustlib/
#                       aarch64-unknown-r9/bin/rust-lld)
#   R9_KERNEL_PKG       kernel-virt package dir (default nix build .#kernel-virt)
#   R9_KERNEL           kernel ELF (default $R9_KERNEL_PKG/kernel-virt.elf)
#   R9_DTB_SRC          DTB (default $R9_KERNEL_PKG/aarch64/lib/virt-gicv3.dtb)
#   R9_MKPAQFS          host mkpaqfs (default nix build .#r9-mkpaqfs)
#   R9_QEMU             default qemu-system-aarch64
#   R9_ACCEL            auto | hvf | kvm | tcg (default auto)
#   R9_SMP              default 2
#   R9_MEM              default 2048M
#   R9_GATE_OUT         default target/gates/selfhost-p3/clang-live-a64
#   R9_CLANG_LOG        default $R9_GATE_OUT/clang-live-a64.log
#   R9_JOBS             sysroot/build parallelism (default 4)
#   R9_CLANG_SKIP_APEX=1     reuse vendor/apex/build
#   R9_CLANG_SKIP_SYSROOT=1  reuse target/stage0-cxx/aarch64
#   R9_CLANG_SKIP_ELFCHECK=1
#   R9_CLANG_SKIP_IMAGE=1    reuse target/images/aarch64/bootfs.stage
#
# usage: nix develop -c gates/apex/clang-live-a64.sh
# exit 0 on all-pass; 1 on a failed stage (named on stderr); 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "clang-live-a64: $*" >&2; exit 2; }

if [ "${R9_CLANG_GATE_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-aarch64 fdtput expect cargo; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "qemu/fdtput/expect/cargo missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_CLANG_GATE_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -f "$ROOT/xtask/manifests/arm64/bootfs.toml" ] \
	|| err "$ROOT/xtask/manifests/arm64/bootfs.toml is missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/selfhost-p3/clang-live-a64}"
mkdir -p "$R9_GATE_OUT"

# --- locate the native r9 clang/clang++ and rust-lld -------------------
if [ -z "${R9_CLANG_BIN:-}" ]; then
	for candidate in \
		"$ROOT/target/stage0-llvm-clang/aarch64/bin/clang" \
		"$ROOT/target/stage0-llvm-clang/aarch64/llvm/bin/clang"; do
		if [ -f "$candidate" ]; then
			R9_CLANG_BIN="$candidate"
			break
		fi
	done
fi
R9_CLANG_BIN="${R9_CLANG_BIN:-}"
[ -n "$R9_CLANG_BIN" ] && [ -f "$R9_CLANG_BIN" ] \
	|| err "native aarch64 clang not found (run build_stage0_llvm_clang.sh --arch aarch64 or set R9_CLANG_BIN)"
if [ -z "${R9_CLANGXX_BIN:-}" ]; then
	if [ -x "$(dirname "$R9_CLANG_BIN")/clang++" ]; then
		R9_CLANGXX_BIN="$(dirname "$R9_CLANG_BIN")/clang++"
	fi
fi
R9_CLANGXX_BIN="${R9_CLANGXX_BIN:-}"
[ -n "$R9_CLANGXX_BIN" ] && [ -f "$R9_CLANGXX_BIN" ] \
	|| err "native aarch64 clang++ not found beside $R9_CLANG_BIN (or set R9_CLANGXX_BIN)"

if [ -z "${R9_RUST_LLD:-}" ]; then
	for candidate in \
		"$ROOT/target/stage0-lld/aarch64/sysroot/lib/rustlib/aarch64-unknown-r9/bin/rust-lld" \
		"$ROOT/target/stage0-lld/aarch64/sysroot/aarch64-unknown-r9/bin/rust-lld"; do
		if [ -f "$candidate" ]; then
			R9_RUST_LLD="$candidate"
			break
		fi
	done
fi
R9_RUST_LLD="${R9_RUST_LLD:-}"
[ -n "$R9_RUST_LLD" ] && [ -f "$R9_RUST_LLD" ] \
	|| err "native aarch64 rust-lld not found (run build_stage0_lld.sh --arch aarch64 or set R9_RUST_LLD)"

CLANG_SIZE=$(wc -c < "$R9_CLANG_BIN" | tr -d ' ')
LLD_SIZE=$(wc -c < "$R9_RUST_LLD" | tr -d ' ')
echo "== clang-live: clang    $R9_CLANG_BIN ($CLANG_SIZE bytes)"
echo "== clang-live: clang++  $R9_CLANGXX_BIN"
echo "== clang-live: rust-lld $R9_RUST_LLD ($LLD_SIZE bytes)"
if [ "$CLANG_SIZE" -gt $((16 * 1024 * 1024)) ]; then
	echo "== clang-live: note clang exceeds 16 MiB mounted-exec staging cap; staged on DEV_ROOT bootfs (demand-paged), not /tmp"
fi

if [ "${R9_CLANG_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== clang-live: r9-elfcheck --deny-warnings (STD-K06)"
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

# --- APEX runtime + Stage-0 C++17 sysroot ------------------------------
if [ "${R9_CLANG_SKIP_APEX:-0}" != "1" ]; then
	echo "== clang-live: nix develop ./vendor/apex -c make check"
	if ! nix develop "$ROOT/vendor/apex" -c make -C "$ROOT/vendor/apex" check \
		>"$R9_GATE_OUT/apex-make-check.log" 2>&1; then
		tail -40 "$R9_GATE_OUT/apex-make-check.log" >&2 || true
		err "vendor/apex make check failed"
	fi
fi
if [ "${R9_CLANG_SKIP_SYSROOT:-0}" != "1" ]; then
	echo "== clang-live: build_stage0_cxx.sh --arch aarch64"
	if ! R9_JOBS="${R9_JOBS:-4}" sh "$ROOT/tools/r9-toolchain/scripts/build_stage0_cxx.sh" \
		--arch aarch64 >"$R9_GATE_OUT/sysroot-aarch64.log" 2>&1; then
		tail -40 "$R9_GATE_OUT/sysroot-aarch64.log" >&2 || true
		err "build_stage0_cxx.sh --arch aarch64 failed"
	fi
fi

sysroot="$ROOT/target/stage0-cxx/aarch64"
for f in include/c++/v1/vector lib/libc++.a lib/libc++abi.a \
	lib/libclang_rt.builtins.a; do
	[ -e "$sysroot/$f" ] || err "missing $sysroot/$f (run build_stage0_cxx.sh --arch aarch64)"
done
for f in libapex.a obj/runtime/crt0_aarch64.o; do
	[ -e "$ROOT/vendor/apex/build/aarch64/$f" ] \
		|| err "missing vendor/apex/build/aarch64/$f (build vendor/apex first)"
done

# Locate the clang resource headers generated by the pinned r9 build.
RESOURCE_VER=
RESOURCE_SRC=
for d in "$ROOT/target/stage0-llvm-clang/aarch64/llvm/lib/clang"/*/include; do
	if [ -d "$d" ]; then
		RESOURCE_SRC=$d
		RESOURCE_VER=$(basename "$(dirname "$d")")
		break
	fi
done

# --- kernel, DTB and mkpaqfs -------------------------------------------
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

# --- machine shape -----------------------------------------------------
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

# --- disposable bootfs overlay -----------------------------------------
if [ "${R9_CLANG_SKIP_IMAGE:-0}" != "1" ]; then
	echo "== clang-live: assembling bootfs (cargo xtask image --arch aarch64 --image bootfs)"
	( cd "$ROOT" && cargo xtask image --arch aarch64 --image bootfs ) \
		>"$R9_GATE_OUT/xtask-image.log" 2>&1 \
		|| { tail -40 "$R9_GATE_OUT/xtask-image.log" >&2; err "cargo xtask image failed"; }
fi
STAGE="$ROOT/target/images/aarch64/bootfs.stage"
[ -d "$STAGE" ] || err "$STAGE missing (run cargo xtask image --arch aarch64 --image bootfs)"
[ -d "$STAGE/arm64/bin" ] || err "$STAGE has no /arm64/bin"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="clang-live-a64-$$-$(date +%s)"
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
GATE="$ROOTFS/arm64/clang-gate"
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
cp -a "$ROOT/vendor/apex/arch/aarch64/include/." "$GATE/apex/arch-include/"
install -m 0644 "$ROOT/vendor/apex/ld/aarch64-r9-user.ld" "$GATE/apex/ldscript"
install -m 0644 "$ROOT/vendor/apex/build/aarch64/obj/runtime/crt0_aarch64.o" "$GATE/apex/crt0.o"
install -m 0644 "$ROOT/vendor/apex/build/aarch64/libapex.a" "$GATE/apex/libapex.a"
cp -a "$sysroot/include/c++/v1/." "$GATE/apex/cxx/include/c++/v1/"
for lib in libc++.a libc++abi.a libclang_rt.builtins.a; do
	install -m 0644 "$sysroot/lib/$lib" "$GATE/apex/cxx/lib/$lib"
done

cat >"$GATE/src/c11_smoke.c" <<'C11'
#include <stdio.h>
#include <string.h>

static int cmp_int(const void *a, const void *b) {
    return *(const int *)a - *(const int *)b;
}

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
/arm64/bin/rm -f /tmp/c11_smoke /tmp/c11_smoke.o /tmp/cxx17_smoke /tmp/cxx17_smoke.o /tmp/c23_smoke /tmp/c23_smoke.o
/arm64/clang-gate/bin/clang --version
if (! ~ $status '') {
  echo clang-live: FAIL clang-version $status
  exit 1
}
echo clang-live: version ok

/arm64/clang-gate/bin/clang '--target=aarch64-unknown-none-elf' '-std=c11' -O2 -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE '-DPATH_MAX=4096' -isystem /arm64/clang-gate/apex/include -isystem /arm64/clang-gate/apex/arch-include -c /arm64/clang-gate/src/c11_smoke.c -o /tmp/c11_smoke.o
if (! ~ $status '') {
  echo clang-live: FAIL c11-compile $status
  exit 1
}
echo clang-live: c11 compiled

/arm64/clang-gate/bin/ld.lld -m aarch64elf -static -no-pie '--build-id=none' -z 'max-page-size=4096' -z noexecstack -T /arm64/clang-gate/apex/ldscript -o /tmp/c11_smoke /arm64/clang-gate/apex/crt0.o /tmp/c11_smoke.o --start-group /arm64/clang-gate/apex/libapex.a --end-group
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

/arm64/clang-gate/bin/clang++ '--target=aarch64-unknown-none-elf' '-std=gnu++17' -O2 -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc -fno-exceptions -fno-rtti -fno-threadsafe-statics -nostdinc++ -D_WCHAR_T -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE '-DPATH_MAX=4096' -I/arm64/clang-gate/apex/cxx/include/c++/v1 -isystem /arm64/clang-gate/apex/include -isystem /arm64/clang-gate/apex/arch-include -c /arm64/clang-gate/src/cxx17_smoke.cpp -o /tmp/cxx17_smoke.o
if (! ~ $status '') {
  echo clang-live: FAIL cxx17-compile $status
  exit 1
}
echo clang-live: cxx17 compiled

/arm64/clang-gate/bin/ld.lld -m aarch64elf -static -no-pie '--build-id=none' -z 'max-page-size=4096' -z noexecstack -T /arm64/clang-gate/apex/ldscript -o /tmp/cxx17_smoke /arm64/clang-gate/apex/crt0.o /tmp/cxx17_smoke.o --start-group /arm64/clang-gate/apex/libapex.a /arm64/clang-gate/apex/cxx/lib/libc++.a /arm64/clang-gate/apex/cxx/lib/libc++abi.a /arm64/clang-gate/apex/cxx/lib/libclang_rt.builtins.a --end-group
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
/arm64/clang-gate/bin/clang '--target=aarch64-unknown-none-elf' '-std=c23' -O2 -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE '-DPATH_MAX=4096' -isystem /arm64/clang-gate/apex/include -isystem /arm64/clang-gate/apex/arch-include -c /arm64/clang-gate/src/c23_smoke.c -o /tmp/c23_smoke.o
if (! ~ $status '') {
  echo clang-live: FAIL c23-compile $status
  exit 1
}
echo clang-live: c23 compiled

/arm64/clang-gate/bin/ld.lld -m aarch64elf -static -no-pie '--build-id=none' -z 'max-page-size=4096' -z noexecstack -T /arm64/clang-gate/apex/ldscript -o /tmp/c23_smoke /arm64/clang-gate/apex/crt0.o /tmp/c23_smoke.o --start-group /arm64/clang-gate/apex/libapex.a --end-group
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
R9_INITRD="$TMPD/clang-live-bootfs.paq"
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

R9_SMOKE_LOG="${R9_CLANG_LOG:-$R9_GATE_OUT/clang-live-a64.log}"
rm -f "$R9_SMOKE_LOG"

echo "== clang-live: kernel $R9_KERNEL"
echo "== clang-live: shape  $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU smp=$R9_SMP mem=$R9_MEM"
echo "== clang-live: image  $R9_INITRD ($(wc -c < "$R9_INITRD" | tr -d ' ') bytes)"
echo "== clang-live: serial $R9_SMOKE_LOG"

export R9_KERNEL R9_DTB="$DTB" R9_INITRD R9_SMOKE_LOG R9_QEMU
export R9_MACHINE R9_CPU R9_ACCEL R9_SMP R9_MEM R9_RUN_TAG

set +e
expect "$ROOT/gates/apex/clang-live-a64.expect"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	err "live native clang/clang++ gate FAILED (capture: $R9_SMOKE_LOG)"
fi
echo "== clang-live: PASS — native clang/clang++ + rust-lld compiled and ran C11 + C++17 STL + C23 twice inside live r9"
exit 0
