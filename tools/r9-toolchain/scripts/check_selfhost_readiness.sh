#!/bin/sh
# tools/r9-toolchain/scripts/check_selfhost_readiness.sh — stage-0
# self-hosting prerequisite check for SELF-01/SELF-02.
#
# Verifies, from the repository root in the root devshell:
#   1. the pinned x86_64-unknown-r9 / aarch64-unknown-r9 target specs are
#      accepted by rustc and keep the r9 cfg/ABI/linker properties;
#   2. rust-lld -flavor gnu links a static ELF64 for both targets, and
#      r9-elfcheck accepts the result (STD-K06);
#   3. a real libstd_r9 crate (rhello) cross-builds for both targets and
#      passes r9-elfcheck;
#   4. Clang/Clang++ + ld.lld + vendor/apex/libapex.a link the C and C++
#      smoke ELFs for both targets, with zero undefined symbols and zero
#      APEX/classic-APE symbol mixing, and libapex.a carries the
#      LLVM/LLD POSIX/C++17 support floor (no mmap);
#   5. the Stage-0 LLVM/rustc patch queue is present and the rust-lld
#      driver dry-runs without an LLVM checkout;
#   6. prints the remaining upstream LLVM/rustc host-triple plumbing that
#      a native rustc/rust-lld still needs (SELF-01, SELF-06).
#
# Everything is written under target/gates/selfhost-readiness/ and the
# existing target/ build trees; no source or manifest is modified.
#
# usage: nix develop -c sh tools/r9-toolchain/scripts/check_selfhost_readiness.sh
# exit 0 when every locally verifiable prerequisite passes.

set -eu

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$SELF_DIR/../../.." && pwd)
OUT="${R9_SELFHOST_OUT:-$ROOT/target/gates/selfhost-readiness}"
mkdir -p "$OUT"
WORK=$(mktemp -d "$OUT/run.XXXXXX")
cleanup() { rm -rf "$WORK"; }
trap cleanup EXIT

pass=0
fail=0
ok() { pass=$((pass + 1)); printf 'ok   %s\n' "$*"; }
no() { fail=$((fail + 1)); printf 'FAIL %s\n' "$*" >&2; }
note() { printf '     %s\n' "$*"; }

[ -f "$ROOT/Cargo.toml" ] || { echo "not an r9 checkout: $ROOT" >&2; exit 2; }
command -v rustc >/dev/null 2>&1 || { echo "rustc not on PATH (enter the root devshell)" >&2; exit 2; }
command -v cargo >/dev/null 2>&1 || { echo "cargo not on PATH (enter the root devshell)" >&2; exit 2; }
command -v nix >/dev/null 2>&1 || { echo "nix not on PATH" >&2; exit 2; }

echo "== rustc $(rustc -vV | sed -n 's/^release: //p') ($(rustc -vV | sed -n 's/^host: //p'))"
SYSROOT=$(rustc --print sysroot)
HOST=$(rustc -vV | sed -n 's/^host: //p')
RUST_LLD="$SYSROOT/lib/rustlib/$HOST/bin/rust-lld"
[ -x "$RUST_LLD" ] || { echo "rust-lld missing at $RUST_LLD" >&2; exit 2; }

# --- 1. target specs ---------------------------------------------------
echo "== target specs"
for arch in x86_64 aarch64; do
	spec="$ROOT/tools/r9-toolchain/specs/$arch-unknown-r9.json"
	if [ ! -f "$spec" ]; then
		no "$arch: target spec missing"
		continue
	fi
	cfg="$WORK/cfg-$arch.txt"
	if rustc --print cfg --target "$spec" >"$cfg" 2>"$WORK/cfg-$arch.err"; then
		good=1
		for want in "target_os=\"r9\"" "target_arch=\"$arch\"" \
			"target_pointer_width=\"64\"" "target_endian=\"little\"" \
			"target_feature=\"crt-static\""; do
			grep -qx "$want" "$cfg" || { good=0; note "$arch: cfg misses $want"; }
		done
		grep -q '"linker": "rust-lld"' "$spec" || { good=0; note "$arch: spec linker is not rust-lld"; }
		grep -q '"linker-flavor": "gnu-lld"' "$spec" || { good=0; note "$arch: spec linker-flavor is not gnu-lld"; }
		grep -q '"relocation-model": "static"' "$spec" || { good=0; note "$arch: spec is not static"; }
		grep -q '"panic-strategy": "abort"' "$spec" || { good=0; note "$arch: spec panic strategy is not abort"; }
		if [ "$good" = "1" ]; then
			ok "$arch-unknown-r9: rustc accepts the spec; r9 cfg + rust-lld/static/abort pinned"
		else
			no "$arch-unknown-r9: target spec property mismatch"
		fi
	else
		no "$arch-unknown-r9: rustc rejected the target spec"
		sed -n '1,5p' "$WORK/cfg-$arch.err" >&2 || true
	fi
done

# --- 2. rust-lld direct static link ------------------------------------
echo "== rust-lld -flavor gnu"
if "$RUST_LLD" -flavor gnu --version >/dev/null 2>&1; then
	ok "rust-lld -flavor gnu is runnable ($("$RUST_LLD" -flavor gnu --version | head -1))"
else
	no "rust-lld -flavor gnu does not run"
fi

cat >"$WORK/tiny-a64.s" <<'EOF'
    .section .text._start,"ax",@progbits
    .globl _start
_start:
    b _start
EOF
cat >"$WORK/tiny-x64.s" <<'EOF'
    .section .text._start,"ax",@progbits
    .globl _start
_start:
    jmp _start
EOF
if nix develop "$ROOT/vendor/apex" -c sh -c \
	'clang --target=aarch64-unknown-none-elf -c "$1" -o "$2" && clang --target=x86_64-unknown-none-elf -c "$3" -o "$4"' sh \
	"$WORK/tiny-a64.s" "$WORK/tiny-a64.o" "$WORK/tiny-x64.s" "$WORK/tiny-x64.o" >/dev/null 2>&1; then
	ok "clang assembles a freestanding aarch64/x86_64 _start object"
else
	no "clang could not assemble the tiny _start objects"
fi

cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml" >/dev/null
ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
[ -x "$ELFCHECK" ] && ok "r9-elfcheck built" || no "r9-elfcheck was not built"

link_tiny() {
	arch=$1
	emu=$2
	obj="$WORK/tiny-$3.o"
	elf="$WORK/tiny-$3.elf"
	ld="$ROOT/sys/src/libstd_r9/ld/$arch-r9-user.ld"
	if "$RUST_LLD" -flavor gnu -m "$emu" -static -no-pie --build-id=none \
		-z max-page-size=4096 -z noexecstack -T "$ld" -o "$elf" "$obj" >/dev/null 2>&1; then
		if "$ELFCHECK" --deny-warnings --quiet "$elf" >/dev/null 2>&1; then
			ok "rust-lld -flavor gnu linked a $arch static ELF64; r9-elfcheck PASS"
		else
			no "rust-lld $arch output failed r9-elfcheck"
		fi
	else
		no "rust-lld -flavor gnu could not link the $arch object"
	fi
}
link_tiny aarch64 aarch64elf a64
link_tiny x86_64 elf_x86_64 x64

# --- 3. libstd_r9 crate ------------------------------------------------
echo "== libstd_r9 cross-build"
if [ "${R9_SELFHOST_SKIP_STD_BUILD:-0}" != "1" ]; then
	( cd "$ROOT" && cargo xtask std --arch x86-64 --program rhello ) >/dev/null
	( cd "$ROOT" && cargo xtask std --arch aarch64 --program rhello ) >/dev/null
fi
for arch in x86_64 aarch64; do
	elf="$ROOT/target/std/$arch/rhello.elf"
	if [ ! -f "$elf" ]; then
		no "rhello.elf missing for $arch"
	elif "$ELFCHECK" --deny-warnings --quiet "$elf" >/dev/null 2>&1; then
		ok "libstd_r9 rhello ($arch) is a static ELF64; r9-elfcheck PASS"
	else
		no "libstd_r9 rhello ($arch) failed r9-elfcheck"
	fi
done

# --- 4. APEX Clang/Clang++ + ld.lld + libapex.a ------------------------
echo "== APEX C/C++ static links"
if [ "${R9_SELFHOST_SKIP_APEX_BUILD:-0}" != "1" ]; then
	nix develop "$ROOT/vendor/apex" -c make -C "$ROOT/vendor/apex" check >/dev/null
fi
apex_fail=0
for arch in x86_64 aarch64; do
	for kind in c cpp; do
		elf="$ROOT/vendor/apex/build/$arch/apex_${kind}_smoke.elf"
		if [ ! -f "$elf" ]; then
			no "APEX $kind ELF missing for $arch"
			apex_fail=1
		elif ! "$ELFCHECK" --deny-warnings --quiet "$elf" >/dev/null 2>&1; then
			no "APEX $kind ELF ($arch) failed r9-elfcheck"
			apex_fail=1
		fi
	done
done
if [ "$apex_fail" = "0" ]; then
	ok "all four APEX ELFs are static ELF64 and pass r9-elfcheck --deny-warnings"
fi

# Explicit runtime-mixing and symbol-floor check (the checker already
# enforces it; this prints the evidence).
cat >"$WORK/check-symbols.sh" <<'EOF'
set -eu
for elf in "$@"; do
	nm=$(llvm-nm "$elf")
	echo "$nm" | grep -Eq ' (T|t) r9_segattach$' || {
		echo "missing APEX marker r9_segattach: $elf" >&2
		exit 1
	}
	if echo "$nm" | grep -Eq ' (_main|_argc|_argv|_envp|_systrap)$'; then
		echo "classic APE marker present: $elf" >&2
		exit 1
	fi
	echo "$nm" | grep -Eq ' (T|t) strlen$' || {
		echo "missing strlen: $elf" >&2
		exit 1
	}
	echo "$nm" | grep -Eq ' (T|t) memcpy$' || {
		echo "missing memcpy: $elf" >&2
		exit 1
	}
	if llvm-nm -u "$elf" | grep -q .; then
		echo "undefined symbols: $elf" >&2
		exit 1
	fi
done
EOF
if nix develop "$ROOT/vendor/apex" -c sh "$WORK/check-symbols.sh" \
	"$ROOT/vendor/apex/build/aarch64/apex_c_smoke.elf" \
	"$ROOT/vendor/apex/build/aarch64/apex_cpp_smoke.elf" \
	"$ROOT/vendor/apex/build/x86_64/apex_c_smoke.elf" \
	"$ROOT/vendor/apex/build/x86_64/apex_cpp_smoke.elf" >/dev/null 2>&1; then
	ok "APEX markers present, no classic-APE markers, strlen/memcpy defined, zero undefined symbols"
else
	no "APEX symbol-floor or runtime-mixing check failed"
fi

# --- 4b. APEX LLVM/Support POSIX + C++17 floor -------------------------
echo "== APEX LLVM/Support floor"
cat >"$WORK/check-apex-llvm-floor.sh" <<'EOF'
set -eu
required="
clock_gettime clock_getres getpagesize realpath
getrusage getrlimit setrlimit getpwuid_r getpwnam_r strsignal fchown
pthread_mutex_init pthread_mutex_lock pthread_mutex_unlock
pthread_once pthread_key_create pthread_key_delete
pthread_getspecific pthread_setspecific
__read __write __open __close __stat_ap __fstat lseek isatty sysconf getpid
"
floor_fail=0
for lib in "$@"; do
	syms=$(mktemp)
	trap 'rm -f "$syms"' EXIT
	llvm-nm -g --defined-only "$lib" 2>/dev/null |
		awk 'NF >= 2 { print $NF }' | sort -u >"$syms"
	for sym in $required; do
		if ! grep -qx "$sym" "$syms"; then
			echo "missing $sym in $lib" >&2
			floor_fail=1
		fi
	done
	for banned in mmap munmap mprotect; do
		if grep -qx "$banned" "$syms"; then
			echo "unexpected $banned in $lib" >&2
			floor_fail=1
		fi
	done
	rm -f "$syms"
	trap - EXIT
done
exit "$floor_fail"
EOF
if nix develop "$ROOT/vendor/apex" -c sh "$WORK/check-apex-llvm-floor.sh" \
	"$ROOT/vendor/apex/build/x86_64/libapex.a" \
	"$ROOT/vendor/apex/build/aarch64/libapex.a" >/dev/null 2>&1; then
	ok "libapex.a provides the LLVM/Support POSIX/C++17 floor and defines no mmap"
else
	no "libapex.a is missing LLVM/Support floor symbols or defines mmap"
fi

# --- 4c. Stage-0 patch queue + rust-lld driver --------------------------
echo "== Stage-0 patch queue"
stage0_ok=1
for patch in \
	"$ROOT/tools/r9-toolchain/patches/llvm/0001-triple-r9.patch" \
	"$ROOT/tools/r9-toolchain/patches/llvm/0002-support-r9-no-mmap.patch" \
	"$ROOT/tools/r9-toolchain/patches/rustc/0001-host-triples-r9.patch"; do
	if [ ! -s "$patch" ]; then
		note "missing patch template: $patch"
		stage0_ok=0
	fi
done
for doc in \
	"$ROOT/tools/r9-toolchain/patches/README.md" \
	"$ROOT/tools/r9-toolchain/patches/LLVM-APEX-GAPS.md"; do
	if [ ! -s "$doc" ]; then
		note "missing patch doc: $doc"
		stage0_ok=0
	fi
done
if [ "$stage0_ok" = "1" ] && sh "$ROOT/tools/r9-toolchain/scripts/build_stage0_lld.sh" --dry-run \
	>"$WORK/stage0-dry-run.log" 2>&1; then
	ok "Stage-0 LLVM/rustc patch queue present; build_stage0_lld.sh --dry-run passes without R9_LLVM_SRC"
else
	no "Stage-0 patch queue missing or build_stage0_lld.sh --dry-run failed"
	sed -n '1,20p' "$WORK/stage0-dry-run.log" >&2 2>/dev/null || true
fi

# --- 5. remaining upstream plumbing ------------------------------------
echo "== remaining upstream plumbing (SELF-01 / SELF-06)"
r9_host_triples=$(rustc --print target-list | grep -c -- '-unknown-r9$' || true)
if [ "$r9_host_triples" = "0" ]; then
	note "rustc has no *-unknown-r9 target entry: a native rustc host triple is not upstream yet"
else
	note "rustc already lists $r9_host_triples *-unknown-r9 target(s)"
fi
note "still required before a native rustc/rust-lld can be built and run on r9:"
cat <<'EOF'
     [ ] register aarch64-unknown-r9 / x86_64-unknown-r9 as rustc HOST targets
         (compiler/rustc_target/src/spec, bootstrap host/target tables, stage0
         host detection, and the compiler's own build scripts)
     [ ] teach LLVM's Triple about the r9 OS (map to *-unknown-none ELF,
         keep AArch64/X86 codegen and the 4 KiB page/link defaults)
     [ ] build compiler/rustc_codegen_llvm + rustc_llvm against r9's freestanding
         C/C++ ABI (Clang + libapex.a), including compiler-rt and libunwind-off
     [ ] build cargo and the rustc driver for the r9 host (no host libc; the
         process/std PAL is libstd_r9, not APEX)
     [ ] install rust-src + the r9 std overlay into the native sysroot, and
         carry the user linker scripts beside the target specs
     [ ] prove a native rustc can compile and link a libstd_r9 rhello on r9
         (SELF-01), then a native rust-lld can link it (SELF-02)
     [ ] the final SELF-06 gate: r9 compiles its own kernel/userland on r9
EOF

echo
if [ "$fail" -eq 0 ]; then
	echo "selfhost-readiness: PASS ($pass checks); stage-0 host plumbing remains as listed above"
	exit 0
fi
echo "selfhost-readiness: FAIL ($fail failed, $pass passed)" >&2
exit 1
