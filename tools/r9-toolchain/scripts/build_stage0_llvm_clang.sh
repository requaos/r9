#!/bin/sh
# tools/r9-toolchain/scripts/build_stage0_llvm_clang.sh — Stage P3/SELF-04
# native LLVM + clang/clang++ cross-build for r9.
#
# Builds two stages from the pinned rust-lang/llvm-project tree:
#   1. host-matched llvm-tblgen, clang-tblgen and llvm-config under
#      target/stage0-host-llvm/ (from the pinned revision, not the host
#      devshell's newer/older LLVM);
#   2. for aarch64-unknown-r9 or x86_64-unknown-r9: a static native
#      clang/clang++ binary plus the r9 target libLLVM*.a archives,
#      linked against vendor/apex + the Stage-0 C++17 sysroot from
#      build_stage0_cxx.sh.
#
# Configuration matches SELF-04:
#   LLVM_TARGETS_TO_BUILD="AArch64;X86"
#   LLVM_ENABLE_PROJECTS="clang;lld"
#   LLVM_ENABLE_THREADS=OFF LLVM_ENABLE_EH=OFF LLVM_ENABLE_RTTI=OFF
#   zero mmap, zero new syscalls (vendor/apex invariant).
#
# Usage:
#   sh tools/r9-toolchain/scripts/build_stage0_llvm_clang.sh --help
#   sh tools/r9-toolchain/scripts/build_stage0_llvm_clang.sh --dry-run
#   sh tools/r9-toolchain/scripts/build_stage0_llvm_clang.sh --host-tools-only
#   sh tools/r9-toolchain/scripts/build_stage0_llvm_clang.sh --arch aarch64
#   sh tools/r9-toolchain/scripts/build_stage0_llvm_clang.sh --arch x86_64
#
# Environment:
#   R9_LLVM_SRC                    patched llvm-project checkout at
#                                  rust-lang/llvm-project@41256ab... (default
#                                  target/stage0-src/llvm-project)
#   R9_STAGE0_HOST_LLVM_DIR        host tools directory (default
#                                  target/stage0-host-llvm)
#   R9_STAGE0_LLVM_CLANG_OUT_DIR   r9 output prefix (default
#                                  target/stage0-llvm-clang/<arch>)
#   R9_JOBS                        CMake parallel jobs (default 1)
#   R9_REBUILD_HOST_LLVM           force rebuilding host tools (default 0)
#   R9_LLVM_TABLEGEN/R9_CLANG_TABLEGEN/R9_HOST_LLVM_CONFIG
#                                  override individual host tools
#   R9_CXX_INCLUDE/R9_CXX_LIB       C++17 sysroot (default
#                                  target/stage0-cxx/<arch>)
#   R9_REAL_CLANG/R9_REAL_CLANGXX   unwrapped cross clang/clang++ override
#
# Patch queue (apply from the llvm-project checkout root, in order):
#   tools/r9-toolchain/patches/llvm/0001-triple-r9.patch
#   tools/r9-toolchain/patches/llvm/0002-support-r9-no-mmap.patch
# See tools/r9-toolchain/patches/README.md and LLVM-APEX-GAPS.md.

set -eu

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$SELF_DIR/../../.." && pwd)
SELF="$0"

LLVM_REV=41256ab128f2af613b4a16771cda6baa36b55f45
LLVM_URL=https://github.com/rust-lang/llvm-project.git

die() {
	printf 'build_stage0_llvm_clang: %s\n' "$*" >&2
	exit 2
}

note() {
	printf 'build_stage0_llvm_clang: %s\n' "$*"
}

usage() {
	cat <<'EOF'
Usage: sh tools/r9-toolchain/scripts/build_stage0_llvm_clang.sh [options]

Cross-build LLVM + clang/clang++ for a r9 host triple against
vendor/apex and the Stage-0 C++17 sysroot, and build host-matched
llvm-tblgen/clang-tblgen/llvm-config.

Options:
  -h, --help        show this help and exit
  --dry-run         validate local inputs and print planned commands
  --arch <arch>     aarch64 (default) or x86_64
  --host-tools      (re)build host llvm-tblgen/clang-tblgen/llvm-config
  --host-tools-only build host tools and exit

Environment:
  R9_LLVM_SRC                  patched llvm-project at pinned revision
                               (default target/stage0-src/llvm-project)
  R9_STAGE0_HOST_LLVM_DIR      host tools dir (default target/stage0-host-llvm)
  R9_STAGE0_LLVM_CLANG_OUT_DIR output prefix (default
                               target/stage0-llvm-clang/<arch>)
  R9_JOBS                      CMake parallel jobs (default 1)
  R9_REBUILD_HOST_LLVM         rebuild host tools even if present
  R9_CXX_INCLUDE/R9_CXX_LIB    C++17 sysroot include archive overrides
  R9_REAL_CLANG/R9_REAL_CLANGXX unwrapped cross compiler overrides

Artifacts:
  target/stage0-host-llvm/bin/{llvm-tblgen,clang-tblgen,llvm-config}
  target/stage0-llvm-clang/<arch>/bin/clang
  target/stage0-llvm-clang/<arch>/bin/clang++
  target/stage0-llvm-clang/<arch>/bin/llvm-config
  target/stage0-llvm-clang/<arch>/lib/libLLVM*.a
EOF
}

DRY_RUN=0
ARCH=${R9_STAGE0_ARCH:-aarch64}
BUILD_HOST=0
HOST_ONLY=0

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
	--host-tools)
		BUILD_HOST=1
		;;
	--host-tools-only)
		BUILD_HOST=1
		HOST_ONLY=1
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
	CMAKE_PROCESSOR=aarch64
	ARCH_CFLAGS=
	;;
x86_64)
	TRIPLE=x86_64-unknown-r9
	C_TRIPLE=x86_64-unknown-none-elf
	APEX_ARCH_INCLUDE=amd64/include
	CMAKE_PROCESSOR=x86_64
	ARCH_CFLAGS=-mno-red-zone
	;;
*)
	die "unsupported arch '$ARCH' (want aarch64 or x86_64)"
	;;
esac

APEX_DIR="$ROOT/vendor/apex"
APEX_INCLUDE="$APEX_DIR/include"
APEX_ARCH_INCLUDE_DIR="$APEX_DIR/$APEX_ARCH_INCLUDE"
APEX_LIB="$APEX_DIR/build/$ARCH/libapex.a"
APEX_LDSCRIPT="$APEX_DIR/ld/$ARCH-r9-user.ld"
APEX_CRT_OBJ="$APEX_DIR/build/$ARCH/obj/runtime/crt0_$ARCH.o"
PATCH_DIR="$ROOT/tools/r9-toolchain/patches"
LLVM_PATCH1="$PATCH_DIR/llvm/0001-triple-r9.patch"
LLVM_PATCH2="$PATCH_DIR/llvm/0002-support-r9-no-mmap.patch"
SRC_CACHE=${R9_STAGE0_SRC_CACHE:-$ROOT/target/stage0-src}
LLVM_SRC=${R9_LLVM_SRC:-$SRC_CACHE/llvm-project}
HOST_DIR=${R9_STAGE0_HOST_LLVM_DIR:-$ROOT/target/stage0-host-llvm}
HOST_BIN="$HOST_DIR/bin"
HOST_BUILD="$HOST_DIR/build"
OUT_DIR=${R9_STAGE0_LLVM_CLANG_OUT_DIR:-$ROOT/target/stage0-llvm-clang/$ARCH}
CMAKE_BUILD="$OUT_DIR/llvm"
CXX_INCLUDE=${R9_CXX_INCLUDE:-$ROOT/target/stage0-cxx/$ARCH/include/c++/v1}
CXX_LIB=${R9_CXX_LIB:-$ROOT/target/stage0-cxx/$ARCH/lib/libc++.a}
CXX_LIB_DIR=$(dirname "$CXX_LIB")
CXXABI_LIB="$CXX_LIB_DIR/libc++abi.a"
CXX_BUILTINS_LIB="$CXX_LIB_DIR/libclang_rt.builtins.a"
JOBS=${R9_JOBS:-1}

check_file() {
	[ -f "$1" ] || die "missing required file: $1"
}

check_diff() {
	check_file "$1"
	if ! grep -q '^--- ' "$1" || ! grep -q '^+++ ' "$1" || ! grep -q '^@@ ' "$1"; then
		die "not a unified diff: $1"
	fi
}

check_file "$ROOT/Cargo.toml"
check_file "$APEX_DIR/Makefile"
check_file "$APEX_LDSCRIPT"
check_diff "$LLVM_PATCH1"
check_diff "$LLVM_PATCH2"
[ -d "$CXX_INCLUDE" ] || die "missing C++17 sysroot include dir: $CXX_INCLUDE (run build_stage0_cxx.sh --arch $ARCH)"
check_file "$CXX_LIB"
check_file "$CXXABI_LIB"
check_file "$CXX_BUILTINS_LIB"

if [ "$DRY_RUN" = "1" ]; then
	note "dry-run: arch=$ARCH triple=$TRIPLE (C target=$C_TRIPLE)"
	note "dry-run: pinned LLVM $LLVM_REV"
	if [ -d "$LLVM_SRC" ]; then
		note "dry-run: LLVM source $LLVM_SRC"
	else
		note "dry-run: LLVM source absent: $LLVM_SRC (a real build needs the patched checkout)"
	fi
	printf '  + build host tools in %s (llvm-tblgen clang-tblgen llvm-config)\n' "$HOST_DIR"
	printf '  + verify patch queue: %s %s\n' "$LLVM_PATCH1" "$LLVM_PATCH2"
	printf '  + build APEX %s if %s is absent\n' "$ARCH" "$APEX_LIB"
	printf '  + write r9 wrappers and toolchain under %s\n' "$OUT_DIR"
	printf '  + cmake -S %s/llvm -B %s -DLLVM_TARGETS_TO_BUILD="AArch64;X86" -DLLVM_ENABLE_PROJECTS="clang;lld" ...\n' \
		"$LLVM_SRC" "$CMAKE_BUILD"
	printf '  + cmake --build %s --target clang llvm-config --parallel %s\n' "$CMAKE_BUILD" "$JOBS"
	printf '  + install %s/bin/{clang,clang++} and lib/libLLVM*.a under %s\n' "$OUT_DIR" "$OUT_DIR"
	exit 0
fi

# Re-enter the root devshell (which provides a libc++-capable host clang)
# with nixpkgs cmake+ninja when the current environment lacks build tools.
if [ "${R9_LLVM_CLANG_REEXEC:-0}" != "1" ]; then
	need_reexec=0
	for tool in cmake ninja; do
		command -v "$tool" >/dev/null 2>&1 || need_reexec=1
	done
	if ! printf '#include <vector>\nint main(){return 0;}\n' |
		clang++ -x c++ -fsyntax-only - >/dev/null 2>&1; then
		need_reexec=1
	fi
	if [ "$need_reexec" = "1" ]; then
		command -v nix >/dev/null 2>&1 ||
			die "cmake/ninja or a C++-stdlib-capable host clang++ is missing and nix is not on PATH"
		extra=$(nix build --no-link --print-out-paths nixpkgs#cmake nixpkgs#ninja 2>/dev/null) ||
			die "nix build nixpkgs#cmake nixpkgs#ninja failed"
		extra_path=
		for p in $extra; do
			extra_path="$extra_path$p/bin:"
		done
		set -- --arch "$ARCH"
		if [ "$HOST_ONLY" = "1" ]; then
			set -- --arch "$ARCH" --host-tools-only
		elif [ "$BUILD_HOST" = "1" ]; then
			set -- --arch "$ARCH" --host-tools
		fi
		exec env PATH="$extra_path$PATH" R9_LLVM_CLANG_REEXEC=1 "$SELF" "$@"
	fi
fi

CMAKE=$(command -v cmake) || die "cmake not found on PATH"
NINJA=$(command -v ninja 2>/dev/null || true)
if [ -n "$NINJA" ]; then
	GEN=Ninja
else
	GEN="Unix Makefiles"
fi

# Resolve the unwrapped Clang/LLVM tools from the APEX devshell (the host
# clang wrapper injects host sysroot flags that must not reach r9 code).
TOOL_PROBE='for t in clang clang++ llvm-ar llvm-ranlib llvm-nm llvm-readelf ld.lld; do p=$(command -v "$t" 2>/dev/null || true); [ -n "$p" ] || p=-; printf "%s\n" "$p"; done'
probe_out=
if [ -n "${R9_REAL_CLANG:-}" ] && [ -n "${R9_REAL_CLANGXX:-}" ]; then
	REAL_CC=$R9_REAL_CLANG
	REAL_CXX=$R9_REAL_CLANGXX
	AR_TOOL=${R9_LLVM_AR:-$(command -v llvm-ar 2>/dev/null || true)}
	RANLIB_TOOL=${R9_LLVM_RANLIB:-$(command -v llvm-ranlib 2>/dev/null || true)}
	NM_TOOL=${R9_LLVM_NM:-$(command -v llvm-nm 2>/dev/null || true)}
	READELF_TOOL=${R9_LLVM_READELF:-$(command -v llvm-readelf 2>/dev/null || true)}
	HOST_LLD=${R9_HOST_LLD:-$(command -v ld.lld 2>/dev/null || true)}
else
	if command -v nix >/dev/null 2>&1; then
		probe_out=$(nix develop "$APEX_DIR" -c sh -c "$TOOL_PROBE" 2>/dev/null || true)
	fi
	if [ -n "$probe_out" ]; then
		old_ifs=$IFS
		IFS='
'
		# shellcheck disable=SC2086
		set -- $probe_out
		IFS=$old_ifs
		REAL_CC=${1:--}
		REAL_CXX=${2:--}
		AR_TOOL=${3:--}
		RANLIB_TOOL=${4:--}
		NM_TOOL=${5:--}
		READELF_TOOL=${6:--}
		HOST_LLD=${7:--}
	else
		REAL_CC=$(command -v clang 2>/dev/null || printf -- -)
		REAL_CXX=$(command -v clang++ 2>/dev/null || printf -- -)
		AR_TOOL=$(command -v llvm-ar 2>/dev/null || printf -- -)
		RANLIB_TOOL=$(command -v llvm-ranlib 2>/dev/null || printf -- -)
		NM_TOOL=$(command -v llvm-nm 2>/dev/null || printf -- -)
		READELF_TOOL=$(command -v llvm-readelf 2>/dev/null || printf -- -)
		HOST_LLD=$(command -v ld.lld 2>/dev/null || printf -- -)
	fi
	[ "$REAL_CC" != "-" ] || die "unwrapped clang not found"
	[ "$REAL_CXX" != "-" ] || die "unwrapped clang++ not found"
	[ "$AR_TOOL" != "-" ] || AR_TOOL=
	[ "$RANLIB_TOOL" != "-" ] || RANLIB_TOOL=
	[ "$NM_TOOL" != "-" ] || NM_TOOL=
	[ "$READELF_TOOL" != "-" ] || READELF_TOOL=
	[ "$HOST_LLD" != "-" ] || HOST_LLD=
fi

grep -q 'case R9:' "$LLVM_SRC/llvm/lib/TargetParser/Triple.cpp" 2>/dev/null ||
	die "LLVM source missing or patch 0001 not applied: $LLVM_SRC (apply $LLVM_PATCH1)"
grep -q '__r9__' "$LLVM_SRC/llvm/lib/Support/MemoryBuffer.cpp" 2>/dev/null ||
	die "patch 0002 not applied to $LLVM_SRC (apply $LLVM_PATCH2 after 0001)"

TABLEGEN=${R9_LLVM_TABLEGEN:-$HOST_BIN/llvm-tblgen}
CLANG_TABLEGEN=${R9_CLANG_TABLEGEN:-$HOST_BIN/clang-tblgen}
HOST_CONFIG=${R9_HOST_LLVM_CONFIG:-$HOST_BIN/llvm-config}

if [ "$BUILD_HOST" = "1" ] || [ "${R9_REBUILD_HOST_LLVM:-0}" = "1" ] ||
	[ ! -x "$TABLEGEN" ] || [ ! -x "$CLANG_TABLEGEN" ] || [ ! -x "$HOST_CONFIG" ]; then
	HOST_CC=$(command -v clang) || die "host clang not found"
	HOST_CXX=$(command -v clang++) || die "host clang++ not found"
	note "configuring host LLVM tools in $HOST_BUILD"
	"$CMAKE" -S "$LLVM_SRC/llvm" -B "$HOST_BUILD" -G "$GEN" \
		-DCMAKE_BUILD_TYPE=Release \
		-DCMAKE_C_COMPILER="$HOST_CC" \
		-DCMAKE_CXX_COMPILER="$HOST_CXX" \
		-DLLVM_TARGETS_TO_BUILD="AArch64;X86" \
		-DLLVM_ENABLE_PROJECTS="clang;lld" \
		-DLLVM_INCLUDE_TESTS=OFF \
		-DLLVM_INCLUDE_EXAMPLES=OFF \
		-DLLVM_INCLUDE_BENCHMARKS=OFF \
		-DLLVM_INCLUDE_DOCS=OFF \
		-DLLVM_ENABLE_TERMINFO=OFF \
		-DLLVM_ENABLE_ZLIB=OFF \
		-DLLVM_ENABLE_ZSTD=OFF \
		-DLLVM_ENABLE_LIBXML2=OFF \
		-DLLVM_ENABLE_LIBEDIT=OFF \
		-DCLANG_INCLUDE_TESTS=OFF \
		-DCLANG_INCLUDE_DOCS=OFF
	note "building host llvm-tblgen, clang-tblgen, llvm-config with $JOBS job(s)"
	"$CMAKE" --build "$HOST_BUILD" --target llvm-tblgen clang-tblgen llvm-config --parallel "$JOBS"
	mkdir -p "$HOST_BIN"
	for tool in llvm-tblgen clang-tblgen llvm-config; do
		[ -x "$HOST_BUILD/bin/$tool" ] || die "host tool not built: $HOST_BUILD/bin/$tool"
		install -m 0755 "$HOST_BUILD/bin/$tool" "$HOST_BIN/$tool"
	done
	TABLEGEN="$HOST_BIN/llvm-tblgen"
	CLANG_TABLEGEN="$HOST_BIN/clang-tblgen"
	HOST_CONFIG="$HOST_BIN/llvm-config"
fi

[ -x "$TABLEGEN" ] || die "missing host llvm-tblgen: $TABLEGEN"
[ -x "$CLANG_TABLEGEN" ] || die "missing host clang-tblgen: $CLANG_TABLEGEN"
[ -x "$HOST_CONFIG" ] || die "missing host llvm-config: $HOST_CONFIG"
if [ "$HOST_ONLY" = "1" ]; then
	note "host tools ready: $HOST_BIN/{llvm-tblgen,clang-tblgen,llvm-config}"
	exit 0
fi

if [ ! -f "$APEX_LIB" ] || [ ! -f "$APEX_CRT_OBJ" ]; then
	note "building APEX $ARCH runtime"
	if command -v nix >/dev/null 2>&1; then
		nix develop "$APEX_DIR" -c make -C "$APEX_DIR" "ARCH=$ARCH" build-one
	else
		make -C "$APEX_DIR" "ARCH=$ARCH" build-one
	fi
fi
[ -f "$APEX_LIB" ] || die "APEX build did not produce $APEX_LIB"
[ -f "$APEX_CRT_OBJ" ] || die "APEX build did not produce $APEX_CRT_OBJ"

RESOURCE_INCLUDE_FLAG=
CMAKE_ARCH_FLAGS=
LINK_TRIPLE=$C_TRIPLE
LINK_EXTRA_FLAGS=
if [ "$ARCH" = "x86_64" ]; then
	CLANG_RESOURCE_INCLUDE="$("$REAL_CC" -print-resource-dir)/include"
	[ -d "$CLANG_RESOURCE_INCLUDE" ] ||
		die "missing clang resource include directory: $CLANG_RESOURCE_INCLUDE"
	RESOURCE_INCLUDE_FLAG="-isystem $CLANG_RESOURCE_INCLUDE"
	CMAKE_ARCH_FLAGS="-DLLVM_DISABLE_ASSEMBLY_FILES=ON"
	LINK_TRIPLE=x86_64-unknown-linux-gnu
	LINK_EXTRA_FLAGS="-no-pie"
fi

mkdir -p "$OUT_DIR/bin" "$OUT_DIR/lib"
WRAP_CC="$OUT_DIR/bin/r9-clang"
WRAP_CXX="$OUT_DIR/bin/r9-clang++"
TOOLCHAIN_FILE="$OUT_DIR/r9-toolchain.cmake"

cat >"$WRAP_CC" <<EOF
#!/bin/sh
set -eu
compile_only=0
for arg in "\$@"; do
	case "\$arg" in
	-c | -S | -E | -fsyntax-only | -M | -MM | -M* | -print-* | --version | -v | -dumpversion | -dumpmachine)
		compile_only=1
		;;
	esac
done
if [ "\$compile_only" = 1 ]; then
	exec "$REAL_CC" --target=$C_TRIPLE -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc $ARCH_CFLAGS -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE -DPATH_MAX=4096 -D__r9__=1 -isystem "$APEX_INCLUDE" -isystem "$APEX_ARCH_INCLUDE_DIR" $RESOURCE_INCLUDE_FLAG "\$@"
fi
exec "$REAL_CC" --target=$LINK_TRIPLE -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc $ARCH_CFLAGS -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE -DPATH_MAX=4096 -D__r9__=1 -isystem "$APEX_INCLUDE" -isystem "$APEX_ARCH_INCLUDE_DIR" $RESOURCE_INCLUDE_FLAG $LINK_EXTRA_FLAGS -nostdlib -fuse-ld=lld -Wl,--gc-sections -Wl,-T,"$APEX_LDSCRIPT" -Wl,-z,max-page-size=4096,-z,noexecstack,--build-id=none "\$@" "$APEX_CRT_OBJ" "$APEX_LIB"
EOF
chmod 0755 "$WRAP_CC"

cat >"$WRAP_CXX" <<EOF
#!/bin/sh
set -eu
compile_only=0
for arg in "\$@"; do
	case "\$arg" in
	-c | -S | -E | -fsyntax-only | -M | -MM | -M* | -print-* | --version | -v | -dumpversion | -dumpmachine)
		compile_only=1
		;;
	esac
done
if [ "\$compile_only" = 1 ]; then
	exec "$REAL_CXX" --target=$C_TRIPLE -std=gnu++17 -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -fno-exceptions -fno-rtti -fno-threadsafe-statics -nostdinc -nostdinc++ -D_WCHAR_T $ARCH_CFLAGS -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE -DPATH_MAX=4096 -D__r9__=1 -I"$CXX_INCLUDE" -isystem "$APEX_INCLUDE" -isystem "$APEX_ARCH_INCLUDE_DIR" $RESOURCE_INCLUDE_FLAG "\$@"
fi
exec "$REAL_CXX" --target=$LINK_TRIPLE -std=gnu++17 -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -fno-exceptions -fno-rtti -fno-threadsafe-statics -nostdinc -nostdinc++ -D_WCHAR_T $ARCH_CFLAGS -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE -DPATH_MAX=4096 -D__r9__=1 -I"$CXX_INCLUDE" -isystem "$APEX_INCLUDE" -isystem "$APEX_ARCH_INCLUDE_DIR" $RESOURCE_INCLUDE_FLAG $LINK_EXTRA_FLAGS -nostdlib -fuse-ld=lld -Wl,--gc-sections -Wl,-T,"$APEX_LDSCRIPT" -Wl,-z,max-page-size=4096,-z,noexecstack,--build-id=none "\$@" "$APEX_CRT_OBJ" -Wl,--start-group "$APEX_LIB" "$CXX_LIB" "$CXXABI_LIB" "$CXX_BUILTINS_LIB" -Wl,--end-group
EOF
chmod 0755 "$WRAP_CXX"

cat >"$TOOLCHAIN_FILE" <<EOF
set(CMAKE_SYSTEM_NAME Generic)
set(CMAKE_SYSTEM_PROCESSOR $CMAKE_PROCESSOR)
set(CMAKE_C_COMPILER "$WRAP_CC")
set(CMAKE_CXX_COMPILER "$WRAP_CXX")
set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)
set(CMAKE_C_COMPILER_WORKS TRUE)
set(CMAKE_CXX_COMPILER_WORKS TRUE)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
EOF
if [ -n "$AR_TOOL" ]; then
	printf 'set(CMAKE_AR "%s" CACHE FILEPATH "" FORCE)\n' "$AR_TOOL" >>"$TOOLCHAIN_FILE"
fi
if [ -n "$RANLIB_TOOL" ]; then
	printf 'set(CMAKE_RANLIB "%s" CACHE FILEPATH "" FORCE)\n' "$RANLIB_TOOL" >>"$TOOLCHAIN_FILE"
fi
if [ -n "$NM_TOOL" ]; then
	printf 'set(CMAKE_NM "%s" CACHE FILEPATH "" FORCE)\n' "$NM_TOOL" >>"$TOOLCHAIN_FILE"
fi

LINK_PATH=$PATH
if [ -n "$HOST_LLD" ]; then
	LINK_PATH="$(dirname "$HOST_LLD"):$PATH"
fi

note "configuring LLVM+clang for $TRIPLE (tablegen $TABLEGEN)"
PATH="$LINK_PATH" "$CMAKE" -S "$LLVM_SRC/llvm" -B "$CMAKE_BUILD" -G "$GEN" \
	-DCMAKE_TOOLCHAIN_FILE="$TOOLCHAIN_FILE" \
	-DCMAKE_BUILD_TYPE=Release \
	-DLLVM_ENABLE_PIC=OFF \
	-DLLVM_DEFAULT_TARGET_TRIPLE="$TRIPLE" \
	-DLLVM_ENABLE_PROJECTS="clang;lld" \
	-DLLVM_TARGETS_TO_BUILD="AArch64;X86" \
	-DLLVM_ENABLE_THREADS=OFF \
	-DHAVE_LIBPTHREAD=0 \
	-DHAVE_LIBDL=0 \
	-DHAVE_LIBRT=0 \
	-DLLVM_ENABLE_RTTI=OFF \
	-DLLVM_ENABLE_EH=OFF \
	-DLLVM_ENABLE_TERMINFO=OFF \
	-DLLVM_ENABLE_ZLIB=OFF \
	-DLLVM_ENABLE_ZSTD=OFF \
	-DLLVM_ENABLE_LIBXML2=OFF \
	-DLLVM_ENABLE_LIBEDIT=OFF \
	-DLLVM_INCLUDE_TESTS=OFF \
	-DLLVM_INCLUDE_EXAMPLES=OFF \
	-DLLVM_INCLUDE_BENCHMARKS=OFF \
	-DLLVM_TABLEGEN="$TABLEGEN" \
	-DCLANG_TABLEGEN="$CLANG_TABLEGEN" \
	-DCLANG_INCLUDE_TESTS=OFF \
	-DCLANG_INCLUDE_DOCS=OFF \
	$CMAKE_ARCH_FLAGS

note "building clang (target) with $JOBS job(s)"
PATH="$LINK_PATH" "$CMAKE" --build "$CMAKE_BUILD" --target clang --parallel "$JOBS"

note "building llvm-config (target)"
if ! PATH="$LINK_PATH" "$CMAKE" --build "$CMAKE_BUILD" --target llvm-config --parallel "$JOBS"; then
	note "llvm-config target unavailable; skipping r9 llvm-config install"
fi

[ -x "$CMAKE_BUILD/bin/clang" ] || die "clang build did not produce $CMAKE_BUILD/bin/clang"
install -m 0755 "$CMAKE_BUILD/bin/clang" "$OUT_DIR/bin/clang"
cp -f "$OUT_DIR/bin/clang" "$OUT_DIR/bin/clang++"
chmod 0755 "$OUT_DIR/bin/clang++"
if [ -x "$CMAKE_BUILD/bin/llvm-config" ]; then
	install -m 0755 "$CMAKE_BUILD/bin/llvm-config" "$OUT_DIR/bin/llvm-config"
fi

ARCHIVE_COUNT=0
for archive in "$CMAKE_BUILD"/lib/libLLVM*.a; do
	[ -f "$archive" ] || continue
	base=$(basename "$archive")
	rm -f "$OUT_DIR/lib/$base"
	if ! ln "$archive" "$OUT_DIR/lib/$base" 2>/dev/null; then
		cp "$archive" "$OUT_DIR/lib/$base"
	fi
	ARCHIVE_COUNT=$((ARCHIVE_COUNT + 1))
done
[ "$ARCHIVE_COUNT" -gt 0 ] || die "no libLLVM*.a archives produced under $CMAKE_BUILD/lib"

CLANG_SIZE=$(wc -c < "$OUT_DIR/bin/clang" | tr -d ' ')
note "installed $OUT_DIR/bin/clang ($CLANG_SIZE bytes)"
note "installed $ARCHIVE_COUNT libLLVM*.a archives under $OUT_DIR/lib"

ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
if [ -x "$ELFCHECK" ]; then
	"$ELFCHECK" --deny-warnings "$OUT_DIR/bin/clang"
	note "r9-elfcheck --deny-warnings PASS"
else
	note "r9-elfcheck not built; validate later with r9-elfcheck --deny-warnings $OUT_DIR/bin/clang"
fi

note "done: $OUT_DIR (r9 $TRIPLE native clang/clang++ + libLLVM archives)"
