#!/bin/sh
# tools/r9-toolchain/scripts/build_stage0_rustc_llvm.sh — Stage P3/SELF-04
# native rustc cross-build with rustc_codegen_llvm + rustc_codegen_cranelift.
#
# The pinned rust-lang/rust@842bd5be253e17831e318fdbd9d01d716557cc75 is
# staged with stage_rust_src.sh (overlay + patches 0001-0004) and then
# 0005-r9-llvm-static.patch is applied.  rustc links the r9 libLLVM*.a
# archives built by build_stage0_llvm_clang.sh (target/stage0-llvm-clang/
# <arch>/lib) through a host-executable llvm-config wrapper; a custom r9
# link wrapper supplies the APEX + Stage-0 C++17 runtime, an entry that
# runs .init_array before Rust's main, and the R9Alloc.cpp malloc bridge
# (one brk heap for Rust std and LLVM/libc++).
#
# Usage:
#   sh tools/r9-toolchain/scripts/build_stage0_rustc_llvm.sh --help
#   sh tools/r9-toolchain/scripts/build_stage0_rustc_llvm.sh --dry-run
#   R9_RUST_SRC=/path/to/rust \
#     sh tools/r9-toolchain/scripts/build_stage0_rustc_llvm.sh --arch aarch64
#
# Environment:
#   R9_RUST_SRC                    rust-lang/rust checkout at pinned revision
#                                  (default target/stage0-src/rust)
#   R9_STAGE0_RUSTC_BUILD_DIR      build directory
#                                  (default target/stage0-rustc-llvm/<arch>)
#   R9_INSTALL_DIR                 sysroot prefix (default $BUILD_DIR/sysroot)
#   R9_STAGE0_LLVM_CLANG_OUT_DIR   B1 r9 LLVM/clang output dir
#                                  (default target/stage0-llvm-clang/<arch>)
#   R9_LLVM_SRC                    patched llvm-project checkout
#                                  (default target/stage0-src/llvm-project)
#   R9_STAGE0_HOST_LLVM_DIR        host llvm-config/tblgen dir
#                                  (default target/stage0-host-llvm)
#   R9_STAGE0_ARCH                 default arch if --arch is not given
#   R9_JOBS                        bootstrap jobs (default 1)
#   R9_HOST_RUST_LLD               host rust-lld used by bootstrap
#   R9_RUST_LLD                    native r9 rust-lld installed into sysroot
#   R9_STAGE0_RUSTC/R9_STAGE0_CARGO stage0 compiler/driver overrides
#   R9_LLVM_AR/R9_LLVM_RANLIB      target archive tool overrides
#
# IG-D06: the compiler binary links APEX/libc++ because LLVM is C++; user
# Rust programs compiled by it still link only libstd_r9 + rust-lld with
# sys/src/libstd_r9/ld/<arch>-r9-user.ld.

set -eu

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$SELF_DIR/../../.." && pwd)

RUST_REV=842bd5be253e17831e318fdbd9d01d716557cc75
PATCH_DIR="$ROOT/tools/r9-toolchain/patches/rustc"
PATCH1="$PATCH_DIR/0001-host-triples-r9.patch"
PATCH2="$PATCH_DIR/0002-pipe-procmacro-r9.patch"
PATCH3="$PATCH_DIR/0003-static-cranelift-r9.patch"
PATCH4="$PATCH_DIR/0004-r9-std-pal.patch"
PATCH5="$PATCH_DIR/0005-r9-llvm-static.patch"
STAGED_PATCHES="$PATCH1 $PATCH2 $PATCH3 $PATCH4"
PATCHES="$STAGED_PATCHES $PATCH5"
OVERLAY_SRC="$ROOT/sys/src/libstd_r9/overlay/files"

die() {
	printf 'build_stage0_rustc_llvm: %s\n' "$*" >&2
	exit 2
}

note() {
	printf 'build_stage0_rustc_llvm: %s\n' "$*"
}

usage() {
	cat <<'EOF'
Usage: sh tools/r9-toolchain/scripts/build_stage0_rustc_llvm.sh [options]

Cross-build rustc for a r9 host triple with codegen-backends =
["llvm", "cranelift"] linked against the r9 libLLVM*.a archives from
build_stage0_llvm_clang.sh, and install a self-contained sysroot.

Options:
  -h, --help       show this help and exit
  --dry-run        validate local inputs and print the generated bootstrap.toml
                   and planned commands; no network or checkout required
  --arch <arch>    aarch64 (default) or x86_64

Environment:
  R9_RUST_SRC                 rust-lang/rust checkout at rust-lang/rust@842bd5be253e17831e318fdbd9d01d716557cc75
                              (default target/stage0-src/rust)
  R9_STAGE0_ARCH              default arch if --arch is not given
  R9_STAGE0_RUSTC_BUILD_DIR   build directory (default target/stage0-rustc-llvm/<arch>)
  R9_INSTALL_DIR              install prefix (default $R9_STAGE0_RUSTC_BUILD_DIR/sysroot)
  R9_STAGE0_LLVM_CLANG_OUT_DIR B1 r9 LLVM/clang dir (default target/stage0-llvm-clang/<arch>)
  R9_LLVM_SRC                 patched llvm-project (default target/stage0-src/llvm-project)
  R9_STAGE0_HOST_LLVM_DIR     host LLVM tools dir (default target/stage0-host-llvm)
  R9_JOBS                     bootstrap jobs (default 1)
  R9_HOST_RUST_LLD            host rust-lld used by x.py (default stage0 rust-lld)
  R9_RUST_LLD                 native r9 rust-lld installed into the sysroot
  R9_STAGE0_RUSTC             stage0 rustc for bootstrap (default rustc on PATH)
  R9_STAGE0_CARGO             stage0 cargo for bootstrap (default cargo on PATH)
  R9_LLVM_AR/R9_LLVM_RANLIB   target llvm-ar/llvm-ranlib overrides
EOF
}

DRY_RUN=0
ARCH=${R9_STAGE0_ARCH:-aarch64}

while [ "$#" -gt 0 ]; do
	case "$1" in
	-h | --help)
		usage
		exit 0
		;;
	--dry-run)
		DRY_RUN=1
		;;
	--arch)
		[ "$#" -ge 2 ] || die "--arch needs a value (aarch64 or x86_64)"
		ARCH=$2
		shift
		;;
	--arch=*)
		ARCH=${1#--arch=}
		;;
	*)
		die "unknown argument: $1 (try --help)"
		;;
	esac
	shift
done

case "$ARCH" in
aarch64)
	TRIPLE=aarch64-unknown-r9
	C_TRIPLE=aarch64-unknown-none-elf
	APEX_ARCH_INCLUDE=arch/aarch64/include
	;;
x86_64)
	TRIPLE=x86_64-unknown-r9
	C_TRIPLE=x86_64-unknown-none-elf
	APEX_ARCH_INCLUDE=amd64/include
	;;
*)
	die "unsupported arch '$ARCH' (want aarch64 or x86_64)"
	;;
esac

SPEC="$ROOT/tools/r9-toolchain/specs/$TRIPLE.json"
LDSCRIPT="$ROOT/sys/src/libstd_r9/ld/$ARCH-r9-user.ld"
RUST_SRC=${R9_RUST_SRC:-$ROOT/target/stage0-src/rust}
BUILD_DIR=${R9_STAGE0_RUSTC_BUILD_DIR:-$ROOT/target/stage0-rustc-llvm/$ARCH}
INSTALL_DIR=${R9_INSTALL_DIR:-$BUILD_DIR/sysroot}
BUILD_OUT="$BUILD_DIR/build"
CONFIG_TOML="$BUILD_DIR/bootstrap.toml"
TARGET_PATH_DIR="$ROOT/tools/r9-toolchain/specs"
JOBS=${R9_JOBS:-1}

LLVM_SRC=${R9_LLVM_SRC:-$ROOT/target/stage0-src/llvm-project}
HOST_LLVM_DIR=${R9_STAGE0_HOST_LLVM_DIR:-$ROOT/target/stage0-host-llvm}
HOST_LLVM_CONFIG="$HOST_LLVM_DIR/bin/llvm-config"
LLVM_CLANG_OUT=${R9_STAGE0_LLVM_CLANG_OUT_DIR:-$ROOT/target/stage0-llvm-clang/$ARCH}
LLVM_CLANG_CC="$LLVM_CLANG_OUT/bin/r9-clang"
LLVM_CLANG_CXX="$LLVM_CLANG_OUT/bin/r9-clang++"
WRAP_CC="$BUILD_DIR/bin/r9-clang"
WRAP_CXX="$BUILD_DIR/bin/r9-clang++"

APEX_DIR="$ROOT/vendor/apex"
APEX_INCLUDE="$APEX_DIR/include"
APEX_ARCH_INCLUDE_DIR="$APEX_DIR/$APEX_ARCH_INCLUDE"
APEX_LIB="$APEX_DIR/build/$ARCH/libapex.a"
APEX_LDSCRIPT="$APEX_DIR/ld/$ARCH-r9-user.ld"
CXX_SYSROOT="$ROOT/target/stage0-cxx/$ARCH"
CXX_INCLUDE="$CXX_SYSROOT/include/c++/v1"
CXX_LIB_DIR="$CXX_SYSROOT/lib"
CXX_LIB="$CXX_LIB_DIR/libc++.a"
CXXABI_LIB="$CXX_LIB_DIR/libc++abi.a"
CXX_BUILTINS_LIB="$CXX_LIB_DIR/libclang_rt.builtins.a"

if [ -n "${R9_RUST_LLD:-}" ]; then
	NATIVE_LLD=$R9_RUST_LLD
else
	NATIVE_LLD="$ROOT/target/stage0-lld/$ARCH/sysroot/lib/rustlib/$TRIPLE/bin/rust-lld"
	if [ ! -f "$NATIVE_LLD" ] && [ -f "$INSTALL_DIR/lib/rustlib/$TRIPLE/bin/rust-lld" ]; then
		NATIVE_LLD="$INSTALL_DIR/lib/rustlib/$TRIPLE/bin/rust-lld"
	fi
fi

resolve_tool() {
	if [ -n "$1" ]; then
		if [ -x "$1" ]; then
			printf '%s\n' "$1"
		else
			command -v "$1" 2>/dev/null || printf '%s\n' "$1"
		fi
	else
		command -v "$2" 2>/dev/null || true
	fi
}

write_script() {
	dest=$1
	mode=$2
	tmp="$dest.tmp.$$"
	cat >"$tmp"
	if [ -f "$dest" ] && cmp -s "$tmp" "$dest"; then
		rm -f "$tmp"
		return 0
	fi
	mv "$tmp" "$dest"
	chmod "$mode" "$dest"
}

check_diff() {
	[ -f "$1" ] || die "missing patch: $1"
	if ! grep -q '^--- ' "$1" || ! grep -q '^+++ ' "$1" || ! grep -q '^@@ ' "$1"; then
		die "not a unified diff: $1"
	fi
}

for patch in $PATCHES; do
	check_diff "$patch"
done
[ -f "$SPEC" ] || die "missing target spec: $SPEC"
[ -f "$LDSCRIPT" ] || die "missing r9 user linker script: $LDSCRIPT"
[ -d "$OVERLAY_SRC/std" ] || die "missing std overlay directory: $OVERLAY_SRC/std"

STAGE0_RUSTC=$(resolve_tool "${R9_STAGE0_RUSTC:-}" rustc)
STAGE0_CARGO=$(resolve_tool "${R9_STAGE0_CARGO:-}" cargo)
[ -n "$STAGE0_RUSTC" ] || STAGE0_RUSTC=rustc
[ -n "$STAGE0_CARGO" ] || STAGE0_CARGO=cargo

HOST_LLD=${R9_HOST_RUST_LLD:-}
if [ -z "$HOST_LLD" ] && command -v "$STAGE0_RUSTC" >/dev/null 2>&1; then
	stage0_sysroot=$("$STAGE0_RUSTC" --print sysroot 2>/dev/null || true)
	stage0_host=$("$STAGE0_RUSTC" -vV 2>/dev/null | sed -n 's/^host: //p')
	if [ -n "$stage0_sysroot" ] && [ -n "$stage0_host" ]; then
		cand="$stage0_sysroot/lib/rustlib/$stage0_host/bin/rust-lld"
		if [ -x "$cand" ]; then
			HOST_LLD=$cand
		fi
	fi
fi
if [ -z "$HOST_LLD" ]; then
	cand=$(command -v rust-lld 2>/dev/null || true)
	if [ -n "$cand" ] && [ -x "$cand" ]; then
		HOST_LLD=$cand
	fi
fi
[ -n "$HOST_LLD" ] || HOST_LLD=rust-lld

HOST_LLD_WRAPPER="$BUILD_DIR/bin/rust-lld"
STAGE0_RUSTC_WRAPPER="$BUILD_DIR/bin/stage0-rustc"
LLVM_CONFIG_WRAPPER="$BUILD_DIR/bin/llvm-config"
RUSTC_LDSCRIPT="$BUILD_DIR/bin/r9-llvm-rustc.ld"
ENTRY_SRC="$BUILD_DIR/bin/r9-llvm-entry.S"
ENTRY_OBJ="$BUILD_DIR/bin/r9-llvm-entry.o"
ALLOC_OBJ="$BUILD_DIR/bin/r9-llvm-alloc.o"

LLVM_CONFIG_CXXFLAGS="-I$LLVM_CLANG_OUT/llvm/include -I$LLVM_SRC/llvm/include -std=c++17 -D__STDC_CONSTANT_MACROS -D__STDC_FORMAT_MACROS -D__STDC_LIMIT_MACROS -fno-exceptions -fno-rtti"

config_toml() {
	cat <<EOF
# Generated by tools/r9-toolchain/scripts/build_stage0_rustc_llvm.sh
# (arch=$ARCH, host=target=$TRIPLE, codegen backends=llvm+cranelift).
[build]
host = ["$TRIPLE"]
target = ["$TRIPLE"]
build-dir = "$BUILD_OUT"
jobs = $JOBS
rustc = "$STAGE0_RUSTC_WRAPPER"
cargo = "$STAGE0_CARGO"
submodules = false
docs = false
extended = false
optimized-compiler-builtins = false

[llvm]
download-ci-llvm = false
ninja = false

[rust]
channel = "nightly"
# Host build-machine crates (build scripts/std for the build triple) need no
# LLVM; the r9 host target below enables both backends.
codegen-backends = ["cranelift"]
# The r9 sysroot carries rust-lld; no host LLVM tool set is built/installed.
llvm-tools = false
rpath = false
std-features = ["compiler-builtins-mem"]

[target.$TRIPLE]
linker = "$HOST_LLD_WRAPPER"
crt-static = true
codegen-backends = ["llvm", "cranelift"]
cc = "$WRAP_CC"
cxx = "$WRAP_CXX"
llvm-config = "$LLVM_CONFIG_WRAPPER"
llvm-has-rust-patches = true
EOF
	if [ -n "${AR_TOOL:-}" ]; then
		printf 'ar = "%s"\n' "$AR_TOOL"
	fi
	if [ -n "${RANLIB_TOOL:-}" ]; then
		printf 'ranlib = "%s"\n' "$RANLIB_TOOL"
	fi
}

if [ "$DRY_RUN" = "1" ]; then
	note "dry-run: host=target=$TRIPLE (arch=$ARCH)"
	note "dry-run: pinned rustc $RUST_REV; codegen-backends=[\"llvm\", \"cranelift\"]"
	note "dry-run: LLVM/clang artifacts dir $LLVM_CLANG_OUT"
	note "dry-run: LLVM source $LLVM_SRC"
	note "dry-run: linker script $LDSCRIPT (libstd_r9 user layout for user programs; rustc host links APEX+C++ with $RUSTC_LDSCRIPT)"
	if [ -d "$RUST_SRC" ]; then
		note "dry-run: R9_RUST_SRC=$RUST_SRC present"
		if [ -f "$RUST_SRC/compiler/rustc_codegen_cranelift/Cargo.toml" ]; then
			note "dry-run: in-tree cg_clif present"
		else
			note "dry-run: warning: compiler/rustc_codegen_cranelift/Cargo.toml missing at $RUST_SRC"
		fi
	else
		note "dry-run: R9_RUST_SRC=$RUST_SRC is absent; a real build needs a shallow checkout at $RUST_REV"
	fi
	if [ -x "$LLVM_CLANG_CC" ] && [ -x "$LLVM_CLANG_CXX" ]; then
		note "dry-run: B1 r9 clang wrappers present under $LLVM_CLANG_OUT/bin"
	else
		note "dry-run: B1 r9 clang wrappers absent under $LLVM_CLANG_OUT/bin (run build_stage0_llvm_clang.sh --arch $ARCH)"
	fi
	if [ -f "$LLVM_CLANG_OUT/lib/libLLVMAArch64CodeGen.a" ] || [ -f "$LLVM_CLANG_OUT/lib/libLLVMX86CodeGen.a" ]; then
		note "dry-run: r9 libLLVM*.a archives present under $LLVM_CLANG_OUT/lib"
	else
		note "dry-run: r9 libLLVM*.a archives absent under $LLVM_CLANG_OUT/lib"
	fi
	[ -x "$HOST_LLVM_CONFIG" ] && note "dry-run: host llvm-config present: $HOST_LLVM_CONFIG" || note "dry-run: warning: host llvm-config absent: $HOST_LLVM_CONFIG"
	if [ -f "$NATIVE_LLD" ]; then
		note "dry-run: native r9 rust-lld present: $NATIVE_LLD"
	else
		note "dry-run: native r9 rust-lld absent: $NATIVE_LLD (sysroot install skips it until build_stage0_lld.sh --arch $ARCH lands)"
	fi
	for patch in $PATCHES; do
		printf '  + patch %s\n' "$patch"
	done
	printf '  + R9_RUST_SRC=%s sh %s/stage_rust_src.sh\n' "$RUST_SRC" "$SELF_DIR"
	printf '  + apply %s after the std overlay (compiler/rustc_llvm R9Alloc + link flags)\n' "$PATCH5"
	printf '  + write %s (host llvm-config shim for the r9 libLLVM*.a archives)\n' "$LLVM_CONFIG_WRAPPER"
	printf '  + write %s (execs %s, adds APEX/libc++/r9-llvm-entry.o/r9-llvm-alloc.o + %s)\n' "$HOST_LLD_WRAPPER" "$HOST_LLD" "$RUSTC_LDSCRIPT"
	printf '  + write %s (execs %s and adds -Zunstable-options for the r9 target JSON)\n' "$STAGE0_RUSTC_WRAPPER" "$STAGE0_RUSTC"
	printf '  + write %s/bin/rust-las (host assembler wrapper for the build-host cg_clif std build)\n' "$BUILD_DIR"
	printf '  + write %s (2-arch r9 Rust entry running .init_array before main)\n' "$ENTRY_SRC"
	printf '  + compile %s -> %s, %s/compiler/rustc_llvm/llvm-wrapper/R9Alloc.cpp -> %s\n' "$ENTRY_SRC" "$ENTRY_OBJ" "$RUST_SRC" "$ALLOC_OBJ"
	printf '  + write %s:\n' "$CONFIG_TOML"
	config_toml | sed 's/^/      /'
	printf '  + RUST_BOOTSTRAP_CONFIG=%s RUST_TARGET_PATH=%s PATH=%s/bin:$PATH python3 %s/x.py build --stage 1 --host %s --target %s compiler library/std\n' \
		"$CONFIG_TOML" "$TARGET_PATH_DIR" "$BUILD_DIR" "$RUST_SRC" "$TRIPLE" "$TRIPLE"
	printf '  + install %s/bin/rustc -> %s/bin/rustc\n' "$BUILD_OUT/$TRIPLE/stage1" "$INSTALL_DIR"
	printf '  + validate %s/bin/rustc with r9-elfcheck --deny-warnings and verify llvm+cranelift backend symbols\n' "$INSTALL_DIR"
	exit 0
fi

[ -d "$RUST_SRC" ] || die "R9_RUST_SRC=$RUST_SRC is not a directory; fetch rust-lang/rust@$RUST_REV there (or run with --dry-run)"
[ -f "$RUST_SRC/x.py" ] || die "$RUST_SRC/x.py is missing (need a full rust-lang/rust checkout)"
[ -f "$RUST_SRC/compiler/rustc_codegen_cranelift/Cargo.toml" ] ||
	die "$RUST_SRC/compiler/rustc_codegen_cranelift/Cargo.toml is missing; pinned rust-lang/rust@$RUST_REV carries cg_clif in-tree"
[ -f "$LLVM_SRC/llvm/lib/TargetParser/Triple.cpp" ] || die "missing patched LLVM source: $LLVM_SRC/llvm/lib/TargetParser/Triple.cpp"
[ -x "$LLVM_CLANG_CC" ] && [ -x "$LLVM_CLANG_CXX" ] ||
	die "B1 r9 clang wrappers missing under $LLVM_CLANG_OUT/bin (run build_stage0_llvm_clang.sh --arch $ARCH)"
RESOURCE_INCLUDE=$("$LLVM_CLANG_CC" -print-resource-dir 2>/dev/null || true)/include
[ -d "$RESOURCE_INCLUDE" ] || die "missing clang resource include directory: $RESOURCE_INCLUDE"
[ -x "$HOST_LLVM_CONFIG" ] || die "missing host llvm-config: $HOST_LLVM_CONFIG"
check_file() { [ -f "$1" ] || die "missing required file: $1"; }
check_file "$APEX_LIB"
check_file "$APEX_LDSCRIPT"
check_file "$CXX_LIB"
check_file "$CXXABI_LIB"
check_file "$CXX_BUILTINS_LIB"
[ -d "$CXX_INCLUDE" ] || die "missing C++17 sysroot include dir: $CXX_INCLUDE"
[ -x "$HOST_LLD" ] ||
	die "host rust-lld missing or not executable at $HOST_LLD; set R9_HOST_RUST_LLD to a host rust-lld (e.g. from the root devshell)"
[ -x "$STAGE0_RUSTC" ] || die "stage0 rustc '$STAGE0_RUSTC' is not executable; set R9_STAGE0_RUSTC or enter the root devshell"
[ -x "$STAGE0_CARGO" ] || die "stage0 cargo '$STAGE0_CARGO' is not executable; set R9_STAGE0_CARGO or enter the root devshell"
command -v python3 >/dev/null 2>&1 || die "python3 is required to run x.py"

AR_TOOL=${R9_LLVM_AR:-$(command -v llvm-ar 2>/dev/null || true)}
RANLIB_TOOL=${R9_LLVM_RANLIB:-$(command -v llvm-ranlib 2>/dev/null || true)}
if { [ -z "$AR_TOOL" ] || [ -z "$RANLIB_TOOL" ]; } && command -v nix >/dev/null 2>&1; then
	apex_tools=$(nix develop "$APEX_DIR" -c sh -c 'command -v llvm-ar; command -v llvm-ranlib' 2>/dev/null || true)
	old_ifs=$IFS
	IFS='
'
	for line in $apex_tools; do
		case "$line" in
		*/llvm-ar) [ -n "$AR_TOOL" ] || AR_TOOL=$line ;;
		*/llvm-ranlib) [ -n "$RANLIB_TOOL" ] || RANLIB_TOOL=$line ;;
		esac
	done
	IFS=$old_ifs
fi
[ -n "$AR_TOOL" ] || AR_TOOL=ar
[ -n "$RANLIB_TOOL" ] || RANLIB_TOOL=ranlib

# Build the two LLVM libs clang did not pull in (MCA/X86TargetMCA) if absent.
missing_llvm_libs=
for lib in LLVMMCA LLVMX86TargetMCA; do
	if [ ! -f "$LLVM_CLANG_OUT/lib/lib$lib.a" ]; then
		missing_llvm_libs="$missing_llvm_libs lib/lib$lib.a"
	fi
done
if [ -n "$missing_llvm_libs" ]; then
	[ -f "$LLVM_CLANG_OUT/llvm/build.ninja" ] ||
		die "missing $LLVM_CLANG_OUT/lib/libLLVMMCA.a or libLLVMX86TargetMCA.a; rerun build_stage0_llvm_clang.sh --arch $ARCH"
	NINJA=$(command -v ninja 2>/dev/null || true)
	if [ -z "$NINJA" ] && command -v nix >/dev/null 2>&1; then
		NINJA=$(nix build --no-link --print-out-paths nixpkgs#ninja 2>/dev/null || true)/bin/ninja
	fi
	[ -x "$NINJA" ] || die "ninja required to build missing LLVM MCA archives"
	note "building missing LLVM MCA archives in $LLVM_CLANG_OUT/llvm"
	# shellcheck disable=SC2086
	"$NINJA" -C "$LLVM_CLANG_OUT/llvm" -j "$JOBS" $missing_llvm_libs
	for lib in LLVMMCA LLVMX86TargetMCA; do
		if [ ! -f "$LLVM_CLANG_OUT/lib/lib$lib.a" ]; then
			cp "$LLVM_CLANG_OUT/llvm/lib/lib$lib.a" "$LLVM_CLANG_OUT/lib/lib$lib.a"
		fi
	done
fi

# Host llvm-config computes its prefix from its own path; copy it beside a
# per-arch symlink farm so --libs resolves the r9 archives without touching
# the shared host tools directory (concurrent aarch64/x86_64 builds).
mkdir -p "$BUILD_DIR/bin" "$BUILD_DIR/lib"
HOST_LLVM_CONFIG_LOCAL="$BUILD_DIR/bin/llvm-config-host"
if [ ! -x "$HOST_LLVM_CONFIG_LOCAL" ] || ! cmp -s "$HOST_LLVM_CONFIG" "$HOST_LLVM_CONFIG_LOCAL"; then
	cp -f "$HOST_LLVM_CONFIG" "$HOST_LLVM_CONFIG_LOCAL"
	chmod 0755 "$HOST_LLVM_CONFIG_LOCAL"
fi
llvm_archive_count=0
for archive in "$LLVM_CLANG_OUT"/lib/libLLVM*.a; do
	[ -f "$archive" ] || continue
	base=$(basename "$archive")
	link="$BUILD_DIR/lib/$base"
	if [ ! -e "$link" ] || [ "$(readlink "$link" 2>/dev/null || true)" != "$archive" ]; then
		rm -f "$link"
		ln -s "$archive" "$link" 2>/dev/null || cp "$archive" "$link"
	fi
	llvm_archive_count=$((llvm_archive_count + 1))
done
[ "$llvm_archive_count" -gt 0 ] || die "no r9 libLLVM*.a archives under $LLVM_CLANG_OUT/lib"
if ! "$HOST_LLVM_CONFIG_LOCAL" --link-static --libs ipo bitreader bitwriter linker asmparser lto coverage instrumentation aarch64 x86 >/dev/null 2>&1; then
	"$HOST_LLVM_CONFIG_LOCAL" --link-static --libs ipo bitreader bitwriter linker asmparser lto coverage instrumentation aarch64 x86 >&2 || true
	die "host llvm-config cannot resolve the r9 libLLVM archive set (missing libraries?)"
fi

TARGET_LEXICON_VENDOR="$RUST_SRC/target-stage0-vendor/target-lexicon"
if [ ! -f "$TARGET_LEXICON_VENDOR/Cargo.toml" ] ||
	! grep -q '"r9" => Unknown,' "$TARGET_LEXICON_VENDOR/src/targets.rs" 2>/dev/null; then
	lexicon_version=0.13.6
	note "staging target-lexicon $lexicon_version with r9 OS support into $TARGET_LEXICON_VENDOR"
	lexicon_src=
	for cand in "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/target-lexicon-$lexicon_version; do
		if [ -d "$cand" ]; then
			lexicon_src=$cand
			break
		fi
	done
	if [ -z "$lexicon_src" ]; then
		mkdir -p "$BUILD_DIR/vendor-src"
		archive="$BUILD_DIR/vendor-src/target-lexicon-$lexicon_version.crate"
		if [ ! -f "$archive" ]; then
			command -v curl >/dev/null 2>&1 ||
				die "target-lexicon $lexicon_version is not in the cargo registry and curl is unavailable"
			curl -fsSL "https://crates.io/api/v1/crates/target-lexicon/$lexicon_version/download" -o "$archive"
		fi
		rm -rf "$BUILD_DIR/vendor-src/target-lexicon-$lexicon_version"
		tar -xzf "$archive" -C "$BUILD_DIR/vendor-src"
		lexicon_src="$BUILD_DIR/vendor-src/target-lexicon-$lexicon_version"
	fi
	[ -d "$lexicon_src" ] || die "target-lexicon $lexicon_version source not staged"
	rm -rf "$TARGET_LEXICON_VENDOR"
	mkdir -p "$(dirname "$TARGET_LEXICON_VENDOR")"
	cp -R "$lexicon_src" "$TARGET_LEXICON_VENDOR"
	python3 - "$TARGET_LEXICON_VENDOR/src/targets.rs" <<'PY'
import sys
path = sys.argv[1]
text = open(path).read()
anchor = '            "none" => None_,\n'
if text.count(anchor) != 1:
    raise SystemExit("target-lexicon targets.rs: unexpected anchor count")
if '"r9" => Unknown,\n' not in text:
    text = text.replace(anchor, anchor + '            "r9" => Unknown,\n', 1)
    open(path, "w").write(text)
PY
	python3 - "$TARGET_LEXICON_VENDOR/src/lib.rs" "$TARGET_LEXICON_VENDOR/build.rs" <<'PY'
import sys
allow = '#![allow(elided_lifetimes_in_paths, unreachable_pub)]\n'
for path in sys.argv[1:]:
    text = open(path).read()
    if allow not in text:
        lines = text.splitlines(keepends=True)
        idx = 0
        while idx < len(lines) and (lines[idx].startswith('//!') or lines[idx].startswith('//')):
            idx += 1
        lines.insert(idx, allow)
        open(path, 'w').write(''.join(lines))
PY
fi

# Stage rust source: patches 0001-0004 + overlay, then 0005.
note "staging rust source $RUST_SRC (overlay + rustc patch queue + 0005)"
R9_RUST_SRC="$RUST_SRC" sh "$SELF_DIR/stage_rust_src.sh"
if git -C "$RUST_SRC" apply --reverse --check -p1 "$PATCH5" >/dev/null 2>&1; then
	note "already applied $(basename "$PATCH5")"
else
	git -C "$RUST_SRC" apply --check -p1 "$PATCH5" ||
		die "$(basename "$PATCH5") does not apply cleanly (tree drifted or partially patched)"
	git -C "$RUST_SRC" apply -p1 "$PATCH5"
	note "applied $(basename "$PATCH5")"
fi

mkdir -p "$BUILD_DIR/bin"

write_script "$WRAP_CC" 0755 <<EOF
#!/bin/sh
set -eu
compile_only=0
for arg in "\$@"; do
	case "\$arg" in
	--version | -v | -V | -dumpversion | -dumpmachine | -dumpfullversion | -print-*)
		exec "$LLVM_CLANG_CC" "\$@" ;;
	-c | -S | -E | -fsyntax-only | -M | -MM | -M*)
		compile_only=1 ;;
	esac
done
if [ "\$compile_only" = 1 ]; then
	exec "$LLVM_CLANG_CC" "\$@" --target="$C_TRIPLE" -isystem "$RESOURCE_INCLUDE" -fno-pic -fno-pie
fi
exec "$LLVM_CLANG_CC" "\$@"
EOF

write_script "$WRAP_CXX" 0755 <<EOF
#!/bin/sh
set -eu
compile_only=0
for arg in "\$@"; do
	case "\$arg" in
	--version | -v | -V | -dumpversion | -dumpmachine | -dumpfullversion | -print-*)
		exec "$LLVM_CLANG_CXX" "\$@" ;;
	-c | -S | -E | -fsyntax-only | -M | -MM | -M*)
		compile_only=1 ;;
	esac
done
if [ "\$compile_only" = 1 ]; then
	exec "$LLVM_CLANG_CXX" "\$@" --target="$C_TRIPLE" -isystem "$RESOURCE_INCLUDE" -fno-pic -fno-pie
fi
exec "$LLVM_CLANG_CXX" "\$@"
EOF

write_script "$BUILD_DIR/bin/rust-las" 0755 <<EOF
#!/bin/sh
set -eu
err="\${TMPDIR:-/tmp}/rust-las.\$\$.err"
if "$WRAP_CC" -c -x assembler - "\$@" 2>"\$err"; then
	rm -f "\$err"
	exit 0
else
	rc=\$?
fi
cat "\$err" >&2
rm -f "\$err"
exit "\$rc"
EOF

write_script "$LLVM_CONFIG_WRAPPER" 0755 <<EOF
#!/bin/sh
set -eu
LLVM_CONFIG_CXXFLAGS='$LLVM_CONFIG_CXXFLAGS'
for arg in "\$@"; do
	case "\$arg" in
	--cxxflags) printf '%s\n' "\$LLVM_CONFIG_CXXFLAGS"; exit 0 ;;
	--ldflags) printf '%s\n' "-L$LLVM_CLANG_OUT/lib"; exit 0 ;;
	--libdir) printf '%s\n' "$LLVM_CLANG_OUT/lib"; exit 0 ;;
	--includedir) printf '%s\n' "$LLVM_SRC/llvm/include"; exit 0 ;;
	--host-target) printf '%s\n' "$TRIPLE"; exit 0 ;;
	esac
done
exec "$HOST_LLVM_CONFIG_LOCAL" "\$@"
EOF

write_script "$STAGE0_RUSTC_WRAPPER" 0755 <<EOF
#!/bin/sh
set -eu
has_r9=0
for arg in "\$@"; do
	case "\$arg" in
	*-unknown-r9*) has_r9=1 ;;
	esac
done
if [ "\$has_r9" = 1 ]; then
	exec "$STAGE0_RUSTC" -Zunstable-options "\$@"
fi
exec "$STAGE0_RUSTC" "\$@"
EOF

python3 - "$APEX_LDSCRIPT" "$RUSTC_LDSCRIPT" <<'PY'
import sys
src, dst = sys.argv[1], sys.argv[2]
text = open(src).read()
if "ENTRY(_start)" not in text or "KEEP(*(.text._start))" not in text:
    raise SystemExit("build_stage0_rustc_llvm: unexpected APEX linker script layout")
text = text.replace("ENTRY(_start)", "ENTRY(r9_llvm_start)", 1)
text = text.replace("KEEP(*(.text._start))", "KEEP(*(.text.r9_llvm_start))", 1)
if "*(.comment)" not in text:
    raise SystemExit("build_stage0_rustc_llvm: unexpected APEX linker script: no .comment")
text = text.replace("*(.comment)", "*(.comment)\n        *(.text._start)", 1)
open(dst, "w").write(text)
PY

if [ "$ARCH" = "aarch64" ]; then
	write_script "$ENTRY_SRC" 0644 <<'ASM'
    .section .text.r9_llvm_start, "ax", %progbits
    .globl r9_llvm_start
    .type r9_llvm_start, %function
r9_llvm_start:
    ldr x19, [sp]
    add x20, sp, #8
    add x21, x20, x19, lsl #3
    mov x29, #0
    mov x30, #0
    mov x10, #-16
    mov x9, sp
    and x9, x9, x10
    mov sp, x9
    ldr x9, =environ
    str x21, [x9]
    ldr x22, =__init_array_start
    ldr x23, =__init_array_end
1:
    cmp x22, x23
    b.hs 2f
    ldr x24, [x22], #8
    cbz x24, 1b
    blr x24
    b 1b
2:
    mov x0, x19
    mov x1, x20
    mov x2, x21
    bl main
    bl exit
    brk #0
    .size r9_llvm_start, .-r9_llvm_start

    .section .note.GNU-stack,"",%progbits
ASM
else
	write_script "$ENTRY_SRC" 0644 <<'ASM'
    .section .text.r9_llvm_start, "ax", @progbits
    .globl r9_llvm_start
    .type r9_llvm_start, @function
r9_llvm_start:
    xorq %rbp, %rbp
    movq (%rsp), %rbx
    leaq 8(%rsp), %r12
    leaq 8(%rsp,%rbx,8), %r13
    andq $-16, %rsp
    leaq environ(%rip), %rax
    movq %r13, (%rax)
    leaq __init_array_start(%rip), %r14
    leaq __init_array_end(%rip), %r15
1:
    cmpq %r15, %r14
    jae 2f
    movq (%r14), %rdx
    addq $8, %r14
    testq %rdx, %rdx
    jz 1b
    call *%rdx
    jmp 1b
2:
    movq %rbx, %rdi
    movq %r12, %rsi
    movq %r13, %rdx
    call main
    movl %eax, %edi
    call exit
    ud2
    .size r9_llvm_start, .-r9_llvm_start

    .section .note.GNU-stack,"",@progbits
ASM
fi
"$WRAP_CC" -c "$ENTRY_SRC" -o "$ENTRY_OBJ"
"$WRAP_CXX" -c -O2 "$RUST_SRC/compiler/rustc_llvm/llvm-wrapper/R9Alloc.cpp" -o "$ALLOC_OBJ"

write_script "$HOST_LLD_WRAPPER" 0755 <<EOF
#!/bin/sh
set -eu
for arg in "\$@"; do
	case "\$arg" in
	--version | -v | -V | -print-* | -###) exec "$HOST_LLD" "\$@" ;;
	esac
done
exec "$HOST_LLD" "\$@" "$ENTRY_OBJ" "$ALLOC_OBJ" -T"$RUSTC_LDSCRIPT" -z max-page-size=4096 -z noexecstack --build-id=none --gc-sections --start-group "$APEX_LIB" "$CXX_LIB" "$CXXABI_LIB" "$CXX_BUILTINS_LIB" --end-group
EOF

config_toml | write_script "$CONFIG_TOML" 0644
note "wrote $CONFIG_TOML, LLVM config shim $LLVM_CONFIG_WRAPPER and r9 link wrapper $HOST_LLD_WRAPPER"

note "building stage1 rustc for $TRIPLE with llvm+cranelift ($JOBS job(s))"
PATH="$BUILD_DIR/bin:$PATH" \
	RUST_BOOTSTRAP_CONFIG="$CONFIG_TOML" \
	RUST_TARGET_PATH="$TARGET_PATH_DIR" \
	CG_CLIF_FORCE_GNU_AS=1 \
	python3 "$RUST_SRC/x.py" build \
	--stage 1 --host "$TRIPLE" --target "$TRIPLE" compiler library/std

STAGE_SYSROOT="$BUILD_OUT/$TRIPLE/stage1"
if [ ! -x "$STAGE_SYSROOT/bin/rustc" ]; then
	for cand in "$BUILD_OUT"/*/stage1/bin/rustc; do
		if [ -x "$cand" ]; then
			STAGE_SYSROOT=$(dirname "$(dirname "$cand")")
			break
		fi
	done
fi
[ -x "$STAGE_SYSROOT/bin/rustc" ] ||
	die "stage1 rustc not found under $BUILD_OUT (expected $STAGE_SYSROOT/bin/rustc)"

note "installing self-contained sysroot into $INSTALL_DIR"
mkdir -p "$INSTALL_DIR/bin" "$INSTALL_DIR/lib/rustlib/$TRIPLE/lib" \
	"$INSTALL_DIR/lib/rustlib/$TRIPLE/bin" "$INSTALL_DIR/lib/rustlib/src/rust"

install -m 0755 "$STAGE_SYSROOT/bin/rustc" "$INSTALL_DIR/bin/rustc"

STAGE_LIBDIR="$STAGE_SYSROOT/lib/rustlib/$TRIPLE/lib"
found_stage_libdir=0
for cand in "$STAGE_LIBDIR" "$BUILD_OUT"/*/stage1/lib/rustlib/"$TRIPLE"/lib; do
	for f in "$cand"/libstd-*.rlib; do
		if [ -f "$f" ]; then
			STAGE_LIBDIR=$cand
			found_stage_libdir=1
			break
		fi
	done
	[ "$found_stage_libdir" = "1" ] && break
done
[ "$found_stage_libdir" = "1" ] ||
	die "stage1 std libdir missing (no libstd-*.rlib under $STAGE_SYSROOT or $BUILD_OUT/*/stage1)"
cp -R "$STAGE_LIBDIR/." "$INSTALL_DIR/lib/rustlib/$TRIPLE/lib/"
note "installed rustc + rustlib/$TRIPLE/lib rlibs/rmeta (std from $STAGE_LIBDIR)"

install -m 0644 "$LDSCRIPT" "$INSTALL_DIR/lib/rustlib/$TRIPLE/$ARCH-r9-user.ld"
install -m 0644 "$SPEC" "$INSTALL_DIR/lib/rustlib/$TRIPLE/$TRIPLE.json"

if [ -d "$STAGE_SYSROOT/lib/rustlib/$TRIPLE/codegen-backends" ]; then
	mkdir -p "$INSTALL_DIR/lib/rustlib/$TRIPLE/codegen-backends"
	cp -R "$STAGE_SYSROOT/lib/rustlib/$TRIPLE/codegen-backends/." \
		"$INSTALL_DIR/lib/rustlib/$TRIPLE/codegen-backends/"
fi

if [ -f "$NATIVE_LLD" ]; then
	if [ "$NATIVE_LLD" != "$INSTALL_DIR/lib/rustlib/$TRIPLE/bin/rust-lld" ]; then
		install -m 0755 "$NATIVE_LLD" "$INSTALL_DIR/lib/rustlib/$TRIPLE/bin/rust-lld"
	fi
	if [ "$NATIVE_LLD" != "$INSTALL_DIR/bin/rust-lld" ]; then
		install -m 0755 "$NATIVE_LLD" "$INSTALL_DIR/bin/rust-lld"
	fi
	note "installed native r9 rust-lld from $NATIVE_LLD"
else
	note "native r9 rust-lld absent at $NATIVE_LLD; sysroot installed without rust-lld (set R9_RUST_LLD once build_stage0_lld.sh lands)"
fi

rm -rf "$INSTALL_DIR/lib/rustlib/src/rust/library"
mkdir -p "$INSTALL_DIR/lib/rustlib/src/rust/library"
cp -R "$RUST_SRC/library/." "$INSTALL_DIR/lib/rustlib/src/rust/library/"
note "installed rust-src (staged library/) and linker script $ARCH-r9-user.ld"

if ! grep -aq 'rustc_codegen_llvm' "$INSTALL_DIR/bin/rustc"; then
	die "built rustc lacks rustc_codegen_llvm backend symbols"
fi
if ! grep -aq 'rustc_codegen_cranelift' "$INSTALL_DIR/bin/rustc"; then
	die "built rustc lacks rustc_codegen_cranelift backend symbols"
fi
note "backend symbols verified: llvm + cranelift statically linked"

ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
if [ -x "$ELFCHECK" ]; then
	"$ELFCHECK" --deny-warnings "$INSTALL_DIR/bin/rustc"
	note "r9-elfcheck --deny-warnings PASS"
else
	note "r9-elfcheck not built; validate later with r9-elfcheck --deny-warnings $INSTALL_DIR/bin/rustc"
fi

note "done: self-contained sysroot at $INSTALL_DIR ($INSTALL_DIR/bin/rustc is a $TRIPLE static ELF64 with llvm+cranelift)"
