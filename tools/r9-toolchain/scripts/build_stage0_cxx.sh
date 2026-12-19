#!/bin/sh
# tools/r9-toolchain/scripts/build_stage0_cxx.sh — Stage-0 r9 C++17 sysroot.
#
# Cross-builds compiler-rt builtins, libc++abi and libc++ for a r9
# freestanding target over vendor/apex, using the pinned upstream tree
# tools/r9-toolchain/patches/README.md names:
#
#   rust-lang/llvm-project@41256ab128f2af613b4a16771cda6baa36b55f45
#
# Installs the C++17 sysroot consumed by build_stage0_lld.sh's
# R9_CXX_INCLUDE / R9_CXX_LIB hooks:
#
#   target/stage0-cxx/<arch>/include/c++/v1/     libc++ + libc++abi headers
#   target/stage0-cxx/<arch>/lib/libc++.a
#   target/stage0-cxx/<arch>/lib/libc++abi.a
#   target/stage0-cxx/<arch>/lib/libclang_rt.builtins.a
#
# The build matches build_stage0_lld.sh's freestanding r9 compiler flags:
# --target=<arch>-unknown-none-elf, -nostdinc/-nostdinc++, vendor/apex C
# headers via -isystem (so libc++'s own headers stay first), exceptions
# and RTTI off in libc++/user code, filesystem off.  Localization and
# random-device are on over APEX's C-locale-only floor so the libc++
# iostream/sstream types LLVM headers require exist.  libc++'s threading
# API is compiled over the single-threaded APEX <__external_threading>
# header (std::mutex/future types exist for LLVM headers, but no thread is
# ever created; APEX adds no pthread_create or syscall).  libc++abi keeps
# compiler RTTI internally because private_typeinfo.cpp implements
# typeinfo/can_catch with dynamic_cast and typeid; no user RTTI is
# required.  No new syscall and no mmap path is added anywhere.
#
# Usage:
#   sh tools/r9-toolchain/scripts/build_stage0_cxx.sh --help
#   sh tools/r9-toolchain/scripts/build_stage0_cxx.sh --dry-run
#   sh tools/r9-toolchain/scripts/build_stage0_cxx.sh --fetch --arch aarch64
#   R9_LLVM_SRC=/path/to/llvm-project \
#     sh tools/r9-toolchain/scripts/build_stage0_cxx.sh --arch x86_64
#
# Environment:
#   R9_LLVM_SRC              llvm-project checkout at the pinned revision
#                            (if unset, the pinned tree is shallow-fetched
#                            into $R9_STAGE0_SRC_CACHE/llvm-project)
#   R9_STAGE0_SRC_CACHE      upstream source cache prefix
#                            (default target/stage0-src)
#   R9_STAGE0_ARCH           aarch64 (default) or x86_64
#   R9_STAGE0_CXX_OUT_DIR    install prefix (default target/stage0-cxx/<arch>)
#   R9_STAGE0_CXX_BUILD_DIR  CMake build dir (default
#                            target/stage0-cxx-build/<arch>)
#   R9_JOBS                  build parallelism (default 1)
#   R9_CXX_REEXEC            internal guard for the devshell re-entry

set -eu

SELF_DIR=$(dirname "$0")
SELF_DIR=$(cd "$SELF_DIR" && pwd)
ROOT=$(cd "$SELF_DIR/../../.." && pwd)
SELF="$0"

LLVM_REV=41256ab128f2af613b4a16771cda6baa36b55f45
LLVM_URL=https://github.com/rust-lang/llvm-project.git

die() {
	printf 'build_stage0_cxx: %s\n' "$*" >&2
	exit 2
}

note() {
	printf 'build_stage0_cxx: %s\n' "$*"
}

usage() {
	cat <<'EOF'
Usage: sh tools/r9-toolchain/scripts/build_stage0_cxx.sh [options]

Cross-build the r9 C++17 sysroot (compiler-rt builtins, libc++abi,
libc++) over vendor/apex from pinned rust-lang/llvm-project.

Options:
  -h, --help       show this help and exit
  --dry-run        validate local inputs and print the planned commands;
                   does not fetch, need R9_LLVM_SRC, or run a build
  --fetch          shallow-fetch the pinned llvm-project tree into
                   $R9_STAGE0_SRC_CACHE/llvm-project and use it
  --arch <arch>    aarch64 (default) or x86_64

Environment:
  R9_LLVM_SRC              llvm-project checkout at
                           rust-lang/llvm-project@41256ab128f2af613b4a16771cda6baa36b55f45
                           (unset: shallow-fetch the pin into the cache)
  R9_STAGE0_SRC_CACHE      upstream cache prefix (default target/stage0-src)
  R9_STAGE0_ARCH           default arch if --arch is not given
  R9_STAGE0_CXX_OUT_DIR    install prefix (default target/stage0-cxx/<arch>)
  R9_STAGE0_CXX_BUILD_DIR  CMake build dir (default
                           target/stage0-cxx-build/<arch>)
  R9_JOBS                  CMake parallel jobs (default 1)

Installed artifacts (default):
  target/stage0-cxx/<arch>/include/c++/v1/
  target/stage0-cxx/<arch>/lib/libc++.a
  target/stage0-cxx/<arch>/lib/libc++abi.a
  target/stage0-cxx/<arch>/lib/libclang_rt.builtins.a

Hooks consumed by build_stage0_lld.sh:
  R9_CXX_INCLUDE=target/stage0-cxx/<arch>/include/c++/v1
  R9_CXX_LIB=target/stage0-cxx/<arch>/lib/libc++.a
EOF
}

DRY_RUN=0
FETCH=0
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
	--fetch)
		FETCH=1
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
	C_TRIPLE=aarch64-unknown-none-elf
	APEX_ARCH_INCLUDE=arch/aarch64/include
	CMAKE_PROCESSOR=aarch64
	ARCH_CFLAGS=
	;;
x86_64)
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
SRC_CACHE=${R9_STAGE0_SRC_CACHE:-$ROOT/target/stage0-src}
DEFAULT_LLVM_SRC="$SRC_CACHE/llvm-project"
BUILD_DIR=${R9_STAGE0_CXX_BUILD_DIR:-$ROOT/target/stage0-cxx-build/$ARCH}
OUT_DIR=${R9_STAGE0_CXX_OUT_DIR:-$ROOT/target/stage0-cxx/$ARCH}
JOBS=${R9_JOBS:-1}

if [ "$FETCH" = "1" ] || [ -z "${R9_LLVM_SRC:-}" ]; then
	LLVM_SRC="$DEFAULT_LLVM_SRC"
else
	LLVM_SRC="$R9_LLVM_SRC"
fi

check_file() {
	[ -f "$1" ] || die "missing required file: $1"
}

check_file "$ROOT/Cargo.toml"
check_file "$APEX_DIR/Makefile"
check_file "$APEX_DIR/include/stdlib.h"
check_file "$APEX_DIR/include/new"
check_file "$APEX_DIR/runtime/apex_r9_posix.c"
[ -d "$APEX_ARCH_INCLUDE_DIR" ] || die "missing APEX arch headers: $APEX_ARCH_INCLUDE_DIR"

CMAKE_BUILD="$BUILD_DIR/cmake"
WRAP_CC="$BUILD_DIR/bin/r9-cxx-cc"
WRAP_CXX="$BUILD_DIR/bin/r9-cxx-c++"
WRAP_AS="$BUILD_DIR/bin/r9-cxx-as"
TOOLCHAIN_FILE="$BUILD_DIR/r9-cxx-toolchain.cmake"
GEN=Unix\ Makefiles

if [ "$DRY_RUN" = "1" ]; then
	note "dry-run: arch=$ARCH target=$C_TRIPLE; pinned LLVM $LLVM_REV"
	if [ "$FETCH" = "1" ]; then
		note "dry-run: would shallow-fetch $LLVM_URL @ $LLVM_REV into $DEFAULT_LLVM_SRC"
	elif [ -n "${R9_LLVM_SRC:-}" ]; then
		note "dry-run: R9_LLVM_SRC=$R9_LLVM_SRC (not checked in dry-run)"
	else
		note "dry-run: R9_LLVM_SRC is unset; a real build would shallow-fetch $LLVM_REV into $DEFAULT_LLVM_SRC"
	fi
	printf '  + verify pinned source has libcxx/ libcxxabi/ compiler-rt/ runtimes/\n'
	printf '  + write %s, %s, %s, %s\n' "$WRAP_CC" "$WRAP_CXX" "$WRAP_AS" "$TOOLCHAIN_FILE"
	printf '  + cmake -S %s/runtimes -B %s -G <Ninja|Unix Makefiles> --toolchain %s \\\n' \
		"$LLVM_SRC" "$CMAKE_BUILD" "$TOOLCHAIN_FILE"
	printf '      -DLLVM_ENABLE_RUNTIMES="compiler-rt;libcxxabi;libcxx" \\\n'
	printf '      -DCOMPILER_RT_BAREMETAL_BUILD=ON -DCOMPILER_RT_DEFAULT_TARGET_ONLY=ON \\\n'
	printf '      -DLIBCXXABI_ENABLE_THREADS=OFF -DLIBCXXABI_ENABLE_EXCEPTIONS=OFF \\\n'
	printf '      -DLIBCXXABI_ENABLE_SHARED=OFF -DLIBCXXABI_ENABLE_STATIC=ON \\\n'
	printf '      -DLIBCXX_ENABLE_THREADS=ON -DLIBCXX_HAS_EXTERNAL_THREAD_API=ON \\\n'
	printf '      -DLIBCXX_ENABLE_EXCEPTIONS=OFF -DLIBCXX_ENABLE_RTTI=OFF \\\n'
	printf '      -DLIBCXX_ENABLE_SHARED=OFF -DLIBCXX_ENABLE_STATIC=ON \\\n'
	printf '      -DLIBCXX_ENABLE_FILESYSTEM=OFF \\\n'
	printf '      -DLIBCXX_ENABLE_LOCALIZATION=ON -DLIBCXX_ENABLE_RANDOM_DEVICE=ON \\\n'
	printf '      -DLIBCXX_HAS_TERMINAL_AVAILABLE=OFF -DLIBCXX_ENABLE_NEW_DELETE_DEFINITIONS=OFF \\\n'
	printf '      -DLIBCXX_EXTRA_SITE_DEFINES=_LIBCPP_PROVIDES_DEFAULT_RUNE_TABLE \\\n'
	printf '      -DLIBCXXABI_ENABLE_NEW_DELETE_DEFINITIONS=OFF -DLIBCXXABI_USE_LLVM_UNWINDER=OFF\n'
	printf '  + cmake --build %s --parallel %s\n' "$CMAKE_BUILD" "$JOBS"
	printf '  + install headers -> %s/include/c++/v1\n' "$OUT_DIR"
	printf '  + install libc++.a, libc++abi.a, libclang_rt.builtins.a -> %s/lib\n' "$OUT_DIR"
	printf '  + verify archives and required C++17 headers\n'
	exit 0
fi

# The root and vendor/apex devshells provide clang/llvm-ar/llvm-ranlib/
# llvm-nm but not cmake/ninja.  Re-enter the pinned APEX devshell (for the
# unwrapped Clang) with nixpkgs cmake+ninja prepended when anything is
# missing; plain invocations then work from either devshell.
need_tools=0
for tool in clang clang++ llvm-ar llvm-ranlib llvm-nm cmake ninja; do
	command -v "$tool" >/dev/null 2>&1 || need_tools=1
done
if [ "$need_tools" = "1" ]; then
	[ "${R9_CXX_REEXEC:-0}" != "1" ] ||
		die "missing cross-build tool on PATH (need clang/clang++/llvm-ar/llvm-ranlib/llvm-nm/cmake/ninja)"
	command -v nix >/dev/null 2>&1 ||
		die "missing cross-build tool and nix is not on PATH (enter the APEX devshell with cmake/ninja available)"
	extra=$(nix build --no-link --print-out-paths nixpkgs#cmake nixpkgs#ninja 2>/dev/null) ||
		die "nix build nixpkgs#cmake nixpkgs#ninja failed"
	extra_path=$(printf '%s\n' "$extra" | while IFS= read -r p; do
		[ -n "$p" ] && printf '%s/bin:' "$p"
	done)
	exec nix develop "$APEX_DIR" -c sh -c '
		extra=$1; arch=$2; fetch=$3; script=$4
		PATH="$extra$PATH"; export PATH
		if [ "$fetch" = "1" ]; then
			exec env R9_CXX_REEXEC=1 "$script" --arch "$arch" --fetch
		fi
		exec env R9_CXX_REEXEC=1 "$script" --arch "$arch"
	' sh "$extra_path" "$ARCH" "$FETCH" "$SELF"
fi

REAL_CC=$(command -v clang)
REAL_CXX=$(command -v clang++)
AR_TOOL=$(command -v llvm-ar)
RANLIB_TOOL=$(command -v llvm-ranlib)
NM_TOOL=$(command -v llvm-nm)
CMAKE=$(command -v cmake)
NINJA=$(command -v ninja)

fetch_llvm() {
	dir=$1
	head=
	if [ -d "$dir/.git" ]; then
		head=$(git -C "$dir" rev-parse HEAD 2>/dev/null || true)
	fi
	if [ "$FETCH" != "1" ] && [ "$head" = "$LLVM_REV" ]; then
		note "using cached pinned LLVM source: $dir"
		return
	fi
	note "fetching $LLVM_URL @ $LLVM_REV into $dir"
	if [ ! -d "$dir/.git" ]; then
		rm -rf "$dir"
		mkdir -p "$dir"
		git init -q "$dir"
		git -C "$dir" remote add origin "$LLVM_URL"
	else
		git -C "$dir" remote set-url origin "$LLVM_URL"
	fi
	git -C "$dir" fetch --depth 1 origin "$LLVM_REV"
	git -C "$dir" checkout -q --detach FETCH_HEAD
	head=$(git -C "$dir" rev-parse HEAD)
	[ "$head" = "$LLVM_REV" ] ||
		die "fetched $head, wanted $LLVM_REV"
}

if [ "$FETCH" = "1" ] || [ -z "${R9_LLVM_SRC:-}" ]; then
	fetch_llvm "$LLVM_SRC"
else
	[ -d "$LLVM_SRC" ] || die "R9_LLVM_SRC=$LLVM_SRC is not a directory"
	if [ -d "$LLVM_SRC/.git" ]; then
		head=$(git -C "$LLVM_SRC" rev-parse HEAD 2>/dev/null || true)
		[ "$head" = "$LLVM_REV" ] ||
			die "R9_LLVM_SRC HEAD is $head, want pinned $LLVM_REV"
	fi
fi
[ -d "$LLVM_SRC" ] || die "LLVM source directory missing: $LLVM_SRC"
for f in libcxx/CMakeLists.txt libcxxabi/CMakeLists.txt \
	compiler-rt/lib/builtins/CMakeLists.txt runtimes/CMakeLists.txt; do
	check_file "$LLVM_SRC/$f"
done

mkdir -p "$BUILD_DIR/bin" "$BUILD_DIR"

cat >"$WRAP_CC" <<EOF
#!/bin/sh
exec "$REAL_CC" --target=$C_TRIPLE -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc $ARCH_CFLAGS -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE -DPATH_MAX=4096 -isystem "$APEX_INCLUDE" -isystem "$APEX_ARCH_INCLUDE_DIR" -Wno-unused-command-line-argument "\$@"
EOF
cat >"$WRAP_CXX" <<EOF
#!/bin/sh
exec "$REAL_CXX" --target=$C_TRIPLE -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -fno-exceptions -fno-threadsafe-statics -nostdinc -nostdinc++ -D_WCHAR_T $ARCH_CFLAGS -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE -DPATH_MAX=4096 -isystem "$APEX_INCLUDE" -isystem "$APEX_ARCH_INCLUDE_DIR" -Wno-unused-command-line-argument "\$@"
EOF
cat >"$WRAP_AS" <<EOF
#!/bin/sh
exec "$REAL_CC" --target=$C_TRIPLE -nostdinc $ARCH_CFLAGS "\$@"
EOF
chmod 0755 "$WRAP_CC" "$WRAP_CXX" "$WRAP_AS"

cat >"$TOOLCHAIN_FILE" <<EOF
set(CMAKE_SYSTEM_NAME Generic)
set(CMAKE_SYSTEM_PROCESSOR $CMAKE_PROCESSOR)
set(CMAKE_C_COMPILER "$WRAP_CC")
set(CMAKE_CXX_COMPILER "$WRAP_CXX")
set(CMAKE_ASM_COMPILER "$WRAP_AS")
set(CMAKE_AR "$AR_TOOL" CACHE FILEPATH "" FORCE)
set(CMAKE_RANLIB "$RANLIB_TOOL" CACHE FILEPATH "" FORCE)
set(CMAKE_NM "$NM_TOOL" CACHE FILEPATH "" FORCE)
set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)
set(CMAKE_C_COMPILER_WORKS TRUE)
set(CMAKE_CXX_COMPILER_WORKS TRUE)
set(CMAKE_ASM_COMPILER_WORKS TRUE)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
EOF

if command -v ninja >/dev/null 2>&1; then
	GEN=Ninja
else
	GEN="Unix Makefiles"
fi

note "configuring compiler-rt builtins + libc++abi + libc++ for $C_TRIPLE"
AR="$AR_TOOL" RANLIB="$RANLIB_TOOL" NM="$NM_TOOL" \
"$CMAKE" -S "$LLVM_SRC/runtimes" -B "$CMAKE_BUILD" -G "$GEN" \
	-DCMAKE_TOOLCHAIN_FILE="$TOOLCHAIN_FILE" \
	-DCMAKE_BUILD_TYPE=Release \
	-DCMAKE_C_COMPILER_TARGET="$C_TRIPLE" \
	-DCMAKE_CXX_COMPILER_TARGET="$C_TRIPLE" \
	-DCMAKE_CXX_SCAN_FOR_MODULES=OFF \
	-DLLVM_ENABLE_RUNTIMES="compiler-rt;libcxxabi;libcxx" \
	-DLLVM_DEFAULT_TARGET_TRIPLE="$C_TRIPLE" \
	-DCOMPILER_RT_DEFAULT_TARGET_ONLY=ON \
	-DCOMPILER_RT_BAREMETAL_BUILD=ON \
	-DCOMPILER_RT_BUILD_BUILTINS=ON \
	-DCOMPILER_RT_BUILD_SANITIZERS=OFF \
	-DCOMPILER_RT_BUILD_XRAY=OFF \
	-DCOMPILER_RT_BUILD_LIBFUZZER=OFF \
	-DCOMPILER_RT_BUILD_PROFILE=OFF \
	-DCOMPILER_RT_BUILD_CTX_PROFILE=OFF \
	-DCOMPILER_RT_BUILD_MEMPROF=OFF \
	-DCOMPILER_RT_BUILD_ORC=OFF \
	-DCOMPILER_RT_BUILD_CRT=OFF \
	-DLIBCXXABI_USE_LLVM_UNWINDER=OFF \
	-DLIBCXXABI_ENABLE_THREADS=OFF \
	-DLIBCXXABI_ENABLE_EXCEPTIONS=OFF \
	-DLIBCXXABI_ENABLE_SHARED=OFF \
	-DLIBCXXABI_ENABLE_STATIC=ON \
	-DLIBCXXABI_ENABLE_NEW_DELETE_DEFINITIONS=OFF \
	-DLIBCXXABI_INCLUDE_TESTS=OFF \
	-DLIBCXXABI_ENABLE_WERROR=OFF \
	-DLIBCXXABI_SHARED_OUTPUT_NAME=c++abi_shared_unused \
	-DLIBCXXABI_HAS_C_LIB=NO \
	-DLIBCXXABI_HAS_GCC_LIB=NO \
	-DLIBCXXABI_HAS_GCC_S_LIB=NO \
	-DLIBCXXABI_HAS_DL_LIB=NO \
	-DLIBCXXABI_HAS_PTHREAD_LIB=NO \
	-DLIBCXXABI_HAS_CXA_THREAD_ATEXIT_IMPL=NO \
	-DLIBCXX_ENABLE_THREADS=ON \
	-DLIBCXX_HAS_EXTERNAL_THREAD_API=ON \
	-DLIBCXX_ENABLE_EXCEPTIONS=OFF \
	-DLIBCXX_ENABLE_RTTI=OFF \
	-DLIBCXX_ENABLE_SHARED=OFF \
	-DLIBCXX_ENABLE_STATIC=ON \
	-DLIBCXX_ENABLE_FILESYSTEM=OFF \
	-DLIBCXX_ENABLE_MONOTONIC_CLOCK=ON \
	-DLIBCXX_ENABLE_LOCALIZATION=ON \
	-DLIBCXX_ENABLE_RANDOM_DEVICE=ON \
	-DLIBCXX_HAS_TERMINAL_AVAILABLE=OFF \
	-DLIBCXX_ENABLE_NEW_DELETE_DEFINITIONS=OFF \
	-DLIBCXX_EXTRA_SITE_DEFINES=_LIBCPP_PROVIDES_DEFAULT_RUNE_TABLE \
	-DLIBCXX_INCLUDE_TESTS=OFF \
	-DLIBCXX_ENABLE_WERROR=OFF \
	-DLIBCXX_SHARED_OUTPUT_NAME=c++_shared_unused \
	-DLIBCXX_HAS_PTHREAD_LIB=NO \
	-DLIBCXX_HAS_RT_LIB=NO \
	-DLIBCXX_HAS_ATOMIC_LIB=NO

note "building runtimes with $JOBS job(s)"
"$CMAKE" --build "$CMAKE_BUILD" --parallel "$JOBS"

LIBCXX_A="$CMAKE_BUILD/lib/libc++.a"
LIBCXXABI_A="$CMAKE_BUILD/lib/libc++abi.a"
BUILTINS_A=
for candidate in "$CMAKE_BUILD"/compiler-rt/lib/generic/libclang_rt.builtins*.a; do
	if [ -f "$candidate" ]; then
		BUILTINS_A=$candidate
		break
	fi
done
check_file "$LIBCXX_A"
check_file "$LIBCXXABI_A"
[ -n "$BUILTINS_A" ] || die "compiler-rt builtins archive not found under $CMAKE_BUILD/compiler-rt/lib"
[ -d "$CMAKE_BUILD/include/c++/v1" ] ||
	die "generated libc++ header directory missing: $CMAKE_BUILD/include/c++/v1"

mkdir -p "$OUT_DIR/lib"
rm -rf "$OUT_DIR/include/c++/v1"
mkdir -p "$OUT_DIR/include/c++/v1"
cp -R "$CMAKE_BUILD/include/c++/v1/." "$OUT_DIR/include/c++/v1/"
cp "$LIBCXX_A" "$OUT_DIR/lib/libc++.a"
cp "$LIBCXXABI_A" "$OUT_DIR/lib/libc++abi.a"
cp "$BUILTINS_A" "$OUT_DIR/lib/libclang_rt.builtins.a"

for header in vector string unordered_map algorithm memory new stdlib.h; do
	[ -f "$OUT_DIR/include/c++/v1/$header" ] ||
		die "installed header missing: $OUT_DIR/include/c++/v1/$header"
done
[ -f "$OUT_DIR/include/c++/v1/__config_site" ] ||
	die "installed __config_site missing"
for lib in libc++.a libc++abi.a libclang_rt.builtins.a; do
	[ -s "$OUT_DIR/lib/$lib" ] || die "installed archive missing: $OUT_DIR/lib/$lib"
	"$NM_TOOL" -g --defined-only "$OUT_DIR/lib/$lib" >/dev/null 2>&1 ||
		die "installed archive is unreadable: $OUT_DIR/lib/$lib"
done
"$NM_TOOL" -g --defined-only "$OUT_DIR/lib/libc++.a" | grep -q '_ZNSt3__1' ||
	die "libc++.a misses libc++ std symbols"
"$NM_TOOL" -g --defined-only "$OUT_DIR/lib/libc++abi.a" | grep -q '__cxa_demangle' ||
	die "libc++abi.a misses __cxa_demangle"
"$NM_TOOL" -g --defined-only "$OUT_DIR/lib/libc++abi.a" | grep -q '_ZTISt9type_info' ||
	die "libc++abi.a misses _ZTISt9type_info"
"$NM_TOOL" -g --defined-only "$OUT_DIR/lib/libclang_rt.builtins.a" | grep -q '__udivti3' ||
	die "libclang_rt.builtins.a misses __udivti3"

note "installed C++17 sysroot: $OUT_DIR"
note "  include: $OUT_DIR/include/c++/v1"
note "  libs:    $OUT_DIR/lib/{libc++.a,libc++abi.a,libclang_rt.builtins.a}"
note "hooks: R9_CXX_INCLUDE=$OUT_DIR/include/c++/v1 R9_CXX_LIB=$OUT_DIR/lib/libc++.a"
