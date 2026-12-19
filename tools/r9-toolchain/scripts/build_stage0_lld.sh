#!/bin/sh
# tools/r9-toolchain/scripts/build_stage0_lld.sh — Stage-0 rust-lld driver.
#
# Cross-builds LLVM's `lld` (installed as `rust-lld`) for a r9 host triple
# against vendor/apex/libapex.a, using the APEX devshell Clang/ld.lld and
# the pinned upstream patch queue under tools/r9-toolchain/patches/.
#
# The stage-0 contract (STAGE0-SELFHOST.md):
#   * target triple: aarch64-unknown-r9 or x86_64-unknown-r9 (default arch:
#     aarch64; override with --arch or R9_STAGE0_ARCH)
#   * APEX C/C++ runtime: vendor/apex/build/<arch>/libapex.a + ld script
#   * LLVM patch queue: llvm/0001-triple-r9.patch + 0002-support-r9-no-mmap.patch
#   * pinned LLVM: rust-lang/llvm-project 41256ab128f2af613b4a16771cda6baa36b55f45
#     (LLD/LLVM 22.1.0, matching rustc 1.95.0-nightly 2026-01-29)
#
# Usage:
#   sh tools/r9-toolchain/scripts/build_stage0_lld.sh --help
#   sh tools/r9-toolchain/scripts/build_stage0_lld.sh --dry-run
#   R9_LLVM_SRC=/path/to/llvm-project \
#     sh tools/r9-toolchain/scripts/build_stage0_lld.sh
#
# Environment:
#   R9_LLVM_SRC           llvm-project checkout at the pinned revision, with
#                         llvm/ and lld/ (required for a real build; not
#                         required by --dry-run or --help)
#   R9_STAGE0_ARCH        aarch64 (default) or x86_64
#   R9_STAGE0_BUILD_DIR   build dir (default target/stage0-lld/<arch>)
#   R9_INSTALL_DIR        sysroot prefix for
#                         lib/rustlib/<triple>/bin/rust-lld
#                         (default $R9_STAGE0_BUILD_DIR/sysroot)
#   R9_LLVM_TABLEGEN      host llvm-tblgen for the pinned tree (default:
#                         llvm-tblgen from PATH, e.g. the APEX devshell)
#   R9_CXX_INCLUDE        optional r9 C++17 standard headers (libc++ include dir)
#   R9_CXX_LIB            optional r9 C++17 standard library archive (libc++.a)
#                         or its lib directory; sibling libc++abi.a and
#                         libclang_rt.builtins.a are linked with libapex.a in
#                         --start-group
#   R9_JOBS               CMake --parallel value (default 1)
#
# --dry-run validates the repo-local queue/spec/linker inputs and prints every
# command a real build would run; it never needs R9_LLVM_SRC.  A real build
# exits 2 with a clear message when R9_LLVM_SRC is unset.
#
# Everything is written under the build/install directories; no source or
# manifest is modified (apply the patch queue to R9_LLVM_SRC yourself, per
# tools/r9-toolchain/patches/README.md).

set -eu

SELF_DIR=$(dirname "$0")
SELF_DIR=$(cd "$SELF_DIR" && pwd)
ROOT=$(cd "$SELF_DIR/../../.." && pwd)

LLVM_REV=41256ab128f2af613b4a16771cda6baa36b55f45
RUST_REV=842bd5be253e17831e318fdbd9d01d716557cc75

die() {
	printf 'build_stage0_lld: %s\n' "$*" >&2
	exit 2
}

note() {
	printf 'build_stage0_lld: %s\n' "$*"
}

usage() {
	cat <<'EOF'
Usage: sh tools/r9-toolchain/scripts/build_stage0_lld.sh [options]

Cross-build LLVM's lld for a r9 host triple (installed as rust-lld)
against vendor/apex/libapex.a.

Options:
  -h, --help       show this help and exit
  --dry-run        validate local inputs and print the planned commands;
                   does not require R9_LLVM_SRC or an LLVM checkout
  --arch <arch>    aarch64 (default) or x86_64

Environment:
  R9_LLVM_SRC         llvm-project checkout at
                      rust-lang/llvm-project@41256ab128f2af613b4a16771cda6baa36b55f45
                      with llvm/ and lld/ (required for a real build)
  R9_STAGE0_ARCH      default arch if --arch is not given
  R9_STAGE0_BUILD_DIR build directory (default target/stage0-lld/<arch>)
  R9_INSTALL_DIR      sysroot prefix for lib/rustlib/<triple>/bin/rust-lld
  R9_LLVM_TABLEGEN    host llvm-tblgen matching the pinned LLVM tree
  R9_CXX_INCLUDE      optional r9 C++17 standard library include directory
  R9_CXX_LIB          optional r9 C++17 standard library archive (libc++.a) or
                      directory containing libc++.a, libc++abi.a and
                      libclang_rt.builtins.a
  R9_JOBS             CMake parallel jobs (default 1)

Patch queue (apply from the llvm-project checkout root, in order):
  tools/r9-toolchain/patches/llvm/0001-triple-r9.patch
  tools/r9-toolchain/patches/llvm/0002-support-r9-no-mmap.patch
See tools/r9-toolchain/patches/README.md and LLVM-APEX-GAPS.md.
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
SPEC="$ROOT/tools/r9-toolchain/specs/$TRIPLE.json"
PATCH_DIR="$ROOT/tools/r9-toolchain/patches"
LLVM_PATCH1="$PATCH_DIR/llvm/0001-triple-r9.patch"
LLVM_PATCH2="$PATCH_DIR/llvm/0002-support-r9-no-mmap.patch"
RUST_PATCH="$PATCH_DIR/rustc/0001-host-triples-r9.patch"
BUILD_DIR=${R9_STAGE0_BUILD_DIR:-$ROOT/target/stage0-lld/$ARCH}
INSTALL_DIR=${R9_INSTALL_DIR:-$BUILD_DIR/sysroot}
CXX_INCLUDE=${R9_CXX_INCLUDE:-}
CXX_LIB=${R9_CXX_LIB:-}
CXXABI_LIB=
CXX_BUILTINS_LIB=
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
check_file "$SPEC"
check_file "$APEX_DIR/Makefile"
check_file "$APEX_LDSCRIPT"
check_file "$PATCH_DIR/README.md"
check_file "$PATCH_DIR/LLVM-APEX-GAPS.md"
check_diff "$LLVM_PATCH1"
check_diff "$LLVM_PATCH2"
check_diff "$RUST_PATCH"

TOOLCHAIN_FILE="$BUILD_DIR/r9-toolchain.cmake"
WRAP_CC="$BUILD_DIR/bin/r9-clang"
WRAP_CXX="$BUILD_DIR/bin/r9-clang++"
LLVM_BUILD="$BUILD_DIR/llvm"
LLD_BIN="$LLVM_BUILD/bin/lld"
INSTALL_LLD="$INSTALL_DIR/lib/rustlib/$TRIPLE/bin/rust-lld"

if [ -n "$CXX_INCLUDE" ] && [ ! -d "$CXX_INCLUDE" ]; then
	die "R9_CXX_INCLUDE=$CXX_INCLUDE is not a directory"
fi
if [ -n "$CXX_LIB" ]; then
	if [ -d "$CXX_LIB" ]; then
		CXX_LIB="$CXX_LIB/libc++.a"
	fi
	[ -f "$CXX_LIB" ] || die "R9_CXX_LIB=$CXX_LIB is not a file (want libc++.a or its lib dir)"
	CXX_LIB_DIR=$(dirname "$CXX_LIB")
	CXXABI_LIB="$CXX_LIB_DIR/libc++abi.a"
	CXX_BUILTINS_LIB="$CXX_LIB_DIR/libclang_rt.builtins.a"
	[ -f "$CXXABI_LIB" ] || die "missing sibling archive: $CXXABI_LIB"
	[ -f "$CXX_BUILTINS_LIB" ] || die "missing sibling archive: $CXX_BUILTINS_LIB"
fi

if [ "$DRY_RUN" = "1" ]; then
	note "dry-run: triple=$TRIPLE (arch=$ARCH, C target=$C_TRIPLE)"
	note "dry-run: pinned LLVM $LLVM_REV; rustc $RUST_REV"
	if [ -n "${R9_LLVM_SRC:-}" ]; then
		note "dry-run: R9_LLVM_SRC=$R9_LLVM_SRC (not checked in dry-run)"
	else
		note "dry-run: R9_LLVM_SRC is unset; a real build needs an llvm-project checkout at $LLVM_REV"
	fi
	if [ -f "$APEX_LIB" ]; then
		note "dry-run: APEX archive present: $APEX_LIB"
	else
		note "dry-run: APEX archive absent: $APEX_LIB"
		printf '  + nix develop %s -c make -C %s ARCH=%s build-one\n' \
			"$APEX_DIR" "$APEX_DIR" "$ARCH"
	fi
	printf '  + verify patch queue:\n'
	printf '      %s\n' "$LLVM_PATCH1" "$LLVM_PATCH2" "$RUST_PATCH"
	printf '  + write %s and %s\n' "$WRAP_CC" "$WRAP_CXX"
	printf '  + write %s\n' "$TOOLCHAIN_FILE"
	printf '  + cmake -S %s/llvm -B %s -G <Ninja|Unix Makefiles> -DCMAKE_TOOLCHAIN_FILE=%s ...\n' \
		"${R9_LLVM_SRC:-<R9_LLVM_SRC>}" "$LLVM_BUILD" "$TOOLCHAIN_FILE"
	printf '  + cmake --build %s --target lld --parallel %s\n' "$LLVM_BUILD" "$JOBS"
	printf '  + install %s -> %s\n' "$LLD_BIN" "$INSTALL_LLD"
	printf '  + r9-elfcheck --deny-warnings %s (if built)\n' "$INSTALL_LLD"
	exit 0
fi

[ -n "${R9_LLVM_SRC:-}" ] || die "R9_LLVM_SRC is not set; export R9_LLVM_SRC=/path/to/llvm-project at $LLVM_REV (or run with --dry-run)"
[ -d "$R9_LLVM_SRC" ] || die "R9_LLVM_SRC=$R9_LLVM_SRC is not a directory"
[ -f "$R9_LLVM_SRC/llvm/CMakeLists.txt" ] || die "$R9_LLVM_SRC/llvm/CMakeLists.txt is missing"
[ -f "$R9_LLVM_SRC/lld/CMakeLists.txt" ] || die "$R9_LLVM_SRC/lld/CMakeLists.txt is missing (need the llvm-project monorepo with lld/)"

grep -q 'case R9:' "$R9_LLVM_SRC/llvm/lib/TargetParser/Triple.cpp" ||
	die "LLVM patch 0001 not applied to R9_LLVM_SRC; apply $LLVM_PATCH1 first (see patches/README.md)"
grep -q '__r9__' "$R9_LLVM_SRC/llvm/lib/Support/MemoryBuffer.cpp" ||
	die "LLVM patch 0002 not applied to R9_LLVM_SRC; apply $LLVM_PATCH2 after 0001 (see patches/README.md)"

for tool in clang clang++ ld.lld cmake; do
	command -v "$tool" >/dev/null 2>&1 || die "missing tool '$tool' on PATH (enter the APEX or root devshell)"
done

if [ -n "${R9_LLVM_TABLEGEN:-}" ]; then
	TABLEGEN=$R9_LLVM_TABLEGEN
	[ -x "$TABLEGEN" ] || die "R9_LLVM_TABLEGEN=$TABLEGEN is not executable"
elif command -v llvm-tblgen >/dev/null 2>&1; then
	TABLEGEN=$(command -v llvm-tblgen)
else
	die "llvm-tblgen not found; set R9_LLVM_TABLEGEN to a host llvm-tblgen from $LLVM_REV"
fi

RESOURCE_INCLUDE_FLAG=
CMAKE_ARCH_FLAGS=
LINK_TRIPLE=$C_TRIPLE
LINK_EXTRA_FLAGS=
if [ "$ARCH" = "x86_64" ]; then
	# BLAKE3 needs clang's immintrin.h; disable its x86 SIMD for r9 (no AVX state).
	CLANG_RESOURCE_INCLUDE="$(clang -print-resource-dir)/include"
	[ -d "$CLANG_RESOURCE_INCLUDE" ] ||
		die "missing clang resource include directory: $CLANG_RESOURCE_INCLUDE"
	RESOURCE_INCLUDE_FLAG="-isystem $CLANG_RESOURCE_INCLUDE"
	CMAKE_ARCH_FLAGS="-DLLVM_DISABLE_ASSEMBLY_FILES=ON"
	# clang 21 links x86_64 bare-metal through gcc; link as Linux so ld.lld is used.
	LINK_TRIPLE=x86_64-unknown-linux-gnu
	LINK_EXTRA_FLAGS="-no-pie"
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

mkdir -p "$BUILD_DIR/bin" "$INSTALL_DIR/lib/rustlib/$TRIPLE/bin"

if command -v ninja >/dev/null 2>&1; then
	GENERATOR=Ninja
else
	GENERATOR="Unix Makefiles"
fi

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
	exec clang --target=$C_TRIPLE -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc $ARCH_CFLAGS -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE -DPATH_MAX=4096 -D__r9__=1 -isystem "$APEX_INCLUDE" -isystem "$APEX_ARCH_INCLUDE_DIR" $RESOURCE_INCLUDE_FLAG "\$@"
fi
exec clang --target=$LINK_TRIPLE -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc $ARCH_CFLAGS -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE -DPATH_MAX=4096 -D__r9__=1 -isystem "$APEX_INCLUDE" -isystem "$APEX_ARCH_INCLUDE_DIR" $RESOURCE_INCLUDE_FLAG $LINK_EXTRA_FLAGS -nostdlib -fuse-ld=lld -Wl,--gc-sections -Wl,-T,"$APEX_LDSCRIPT" -Wl,-z,max-page-size=4096,-z,noexecstack,--build-id=none "\$@" "$APEX_CRT_OBJ" "$APEX_LIB"
EOF
chmod 0755 "$WRAP_CC"

if [ -n "$CXX_INCLUDE" ]; then
	CXX_INCLUDE_FLAG="-I$CXX_INCLUDE"
else
	CXX_INCLUDE_FLAG=
fi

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
	exec clang++ --target=$C_TRIPLE -std=gnu++17 -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -fno-exceptions -fno-rtti -fno-threadsafe-statics -nostdinc -nostdinc++ -D_WCHAR_T $ARCH_CFLAGS -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE -DPATH_MAX=4096 -D__r9__=1 $CXX_INCLUDE_FLAG -isystem "$APEX_INCLUDE" -isystem "$APEX_ARCH_INCLUDE_DIR" $RESOURCE_INCLUDE_FLAG "\$@"
fi
EOF
if [ -n "$CXX_LIB" ]; then
	cat >>"$WRAP_CXX" <<EOF
exec clang++ --target=$LINK_TRIPLE -std=gnu++17 -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -fno-exceptions -fno-rtti -fno-threadsafe-statics -nostdinc -nostdinc++ -D_WCHAR_T $ARCH_CFLAGS -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE -DPATH_MAX=4096 -D__r9__=1 $CXX_INCLUDE_FLAG -isystem "$APEX_INCLUDE" -isystem "$APEX_ARCH_INCLUDE_DIR" $RESOURCE_INCLUDE_FLAG $LINK_EXTRA_FLAGS -nostdlib -fuse-ld=lld -Wl,--gc-sections -Wl,-T,"$APEX_LDSCRIPT" -Wl,-z,max-page-size=4096,-z,noexecstack,--build-id=none "\$@" "$APEX_CRT_OBJ" -Wl,--start-group "$APEX_LIB" "$CXX_LIB" "$CXXABI_LIB" "$CXX_BUILTINS_LIB" -Wl,--end-group
EOF
else
	cat >>"$WRAP_CXX" <<EOF
exec clang++ --target=$LINK_TRIPLE -std=gnu++17 -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -fno-exceptions -fno-rtti -fno-threadsafe-statics -nostdinc -nostdinc++ -D_WCHAR_T $ARCH_CFLAGS -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE -DPATH_MAX=4096 -D__r9__=1 $CXX_INCLUDE_FLAG -isystem "$APEX_INCLUDE" -isystem "$APEX_ARCH_INCLUDE_DIR" $RESOURCE_INCLUDE_FLAG $LINK_EXTRA_FLAGS -nostdlib -fuse-ld=lld -Wl,--gc-sections -Wl,-T,"$APEX_LDSCRIPT" -Wl,-z,max-page-size=4096,-z,noexecstack,--build-id=none "\$@" "$APEX_CRT_OBJ" "$APEX_LIB"
EOF
fi
chmod 0755 "$WRAP_CXX"

AR_TOOL=
RANLIB_TOOL=
if command -v llvm-ar >/dev/null 2>&1; then
	AR_TOOL=$(command -v llvm-ar)
fi
if command -v llvm-ranlib >/dev/null 2>&1; then
	RANLIB_TOOL=$(command -v llvm-ranlib)
fi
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

note "configuring LLVM+LLD for $TRIPLE (tablegen $TABLEGEN)"
cmake -S "$R9_LLVM_SRC/llvm" -B "$LLVM_BUILD" -G "$GENERATOR" \
	-DCMAKE_TOOLCHAIN_FILE="$TOOLCHAIN_FILE" \
	-DCMAKE_BUILD_TYPE=Release \
	-DR9_STAGE0=ON \
	-DLLVM_ENABLE_PIC=OFF \
	-DLLVM_DEFAULT_TARGET_TRIPLE="$TRIPLE" \
	-DLLVM_ENABLE_PROJECTS=lld \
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
	-DLLVM_ENABLE_CURSES=OFF \
	-DLLVM_INCLUDE_TESTS=OFF \
	-DLLVM_INCLUDE_EXAMPLES=OFF \
	-DLLVM_INCLUDE_BENCHMARKS=OFF \
	-DLLVM_TABLEGEN="$TABLEGEN" \
	-DLLD_BUILD_TOOLS=ON \
	-DLLD_INCLUDE_TESTS=OFF \
	$CMAKE_ARCH_FLAGS

if [ "$ARCH" = "x86_64" ]; then
	# lld's Driver.cpp pulls CodeGenTypes' GenVT.inc without a stage-0 CodeGen dep edge.
	note "building generated headers (vt_gen)"
	cmake --build "$LLVM_BUILD" --target vt_gen --parallel "$JOBS"
fi

note "building lld (target) with $JOBS job(s)"
cmake --build "$LLVM_BUILD" --target lld --parallel "$JOBS"

[ -x "$LLD_BIN" ] || die "LLD build did not produce $LLD_BIN"
install -m 0755 "$LLD_BIN" "$INSTALL_LLD"
note "installed $INSTALL_LLD ($(wc -c < "$INSTALL_LLD" | tr -d ' ') bytes)"

ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
if [ -x "$ELFCHECK" ]; then
	"$ELFCHECK" --deny-warnings "$INSTALL_LLD"
	note "r9-elfcheck --deny-warnings PASS"
else
	note "r9-elfcheck not built; validate later with r9-elfcheck --deny-warnings $INSTALL_LLD"
fi

note "done: $INSTALL_LLD (cannot run on the host; it is a $TRIPLE ELF64)"
