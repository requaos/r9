#!/bin/sh
# tools/r9-toolchain/scripts/build_stage0_rustc_clif.sh — Stage-0B pure-Rust
# rustc cross-build using rustc_codegen_cranelift (cg_clif) and rust-lld.
#
# The pinned rust-lang/rust@842bd5be253e17831e318fdbd9d01d716557cc75 carries
# rustc_codegen_cranelift in-tree at compiler/rustc_codegen_cranelift, so no
# separate cg_clif checkout is fetched (it is verified below).  rustc itself
# is built with codegen-backends = ["cranelift"] only: no LLVM C++ is built
# or linked into the compiler.
#
# The script:
#   1. stages the rust source tree with stage_rust_src.sh (overlay +
#      0001-host-triples-r9.patch + 0002-pipe-procmacro-r9.patch);
#   2. writes a bootstrap config.toml under the build directory selecting:
#        host = ["<arch>-unknown-r9"], target = ["<arch>-unknown-r9"],
#        codegen-backends = ["cranelift"], target linker = "rust-lld",
#        crt-static = true, and the r9 user linker script;
#   3. builds the stage1 compiler with x.py;
#   4. installs a self-contained sysroot under R9_INSTALL_DIR:
#        bin/rustc, lib/rustlib/<triple>/lib/*.rlib (and rmeta),
#        lib/rustlib/<triple>/<arch>-r9-user.ld, target JSON,
#        lib/rustlib/<triple>/bin/rust-lld, rust-src (library/), and any
#        built codegen-backends/ directory.
#
# Linker script / IG-D06: Rust std binaries use
# sys/src/libstd_r9/ld/<arch>-r9-user.ld (the libstd_r9 user layout).  It is
# NOT vendor/apex/ld/<arch>-r9-user.ld: that script is the APEX C/C++ runtime
# layout.  APEX is never linked into Rust std binaries; rust-lld is the only
# linker for the Rust side.
#
# Usage:
#   sh tools/r9-toolchain/scripts/build_stage0_rustc_clif.sh --help
#   sh tools/r9-toolchain/scripts/build_stage0_rustc_clif.sh --dry-run
#   R9_RUST_SRC=/path/to/rust \
#     sh tools/r9-toolchain/scripts/build_stage0_rustc_clif.sh --arch x86_64
#
# --dry-run validates the local patch queue/spec/linker inputs and prints the
# generated bootstrap.toml and every planned command; it needs no network and
# succeeds even when R9_RUST_SRC is absent.  A real build exits 2 with a clear
# message when required inputs are missing.

set -eu

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$SELF_DIR/../../.." && pwd)

RUST_REV=842bd5be253e17831e318fdbd9d01d716557cc75
PATCH_DIR="$ROOT/tools/r9-toolchain/patches/rustc"
PATCH1="$PATCH_DIR/0001-host-triples-r9.patch"
PATCH2="$PATCH_DIR/0002-pipe-procmacro-r9.patch"
OVERLAY_SRC="$ROOT/sys/src/libstd_r9/overlay/files"

die() {
	printf 'build_stage0_rustc_clif: %s\n' "$*" >&2
	exit 2
}

note() {
	printf 'build_stage0_rustc_clif: %s\n' "$*"
}

usage() {
	cat <<'EOF'
Usage: sh tools/r9-toolchain/scripts/build_stage0_rustc_clif.sh [options]

Cross-build rustc for a r9 host triple with rustc_codegen_cranelift
(codegen-backends = ["cranelift"], no LLVM) and install a self-contained
sysroot with rust-lld and the libstd_r9 user linker script.

Options:
  -h, --help       show this help and exit
  --dry-run        validate local inputs and print the generated bootstrap.toml
                   and planned commands; no network or checkout required
  --arch <arch>    aarch64 (default) or x86_64

Environment:
  R9_RUST_SRC                 rust-lang/rust checkout at
                              rust-lang/rust@842bd5be253e17831e318fdbd9d01d716557cc75
                              (default target/stage0-src/rust); the pinned tree
                              has rustc_codegen_cranelift in-tree
  R9_STAGE0_ARCH              default arch if --arch is not given
  R9_STAGE0_RUSTC_BUILD_DIR   build directory
                              (default target/stage0-rustc-clif/<arch>)
  R9_INSTALL_DIR              install prefix for the self-contained sysroot
                              (default $R9_STAGE0_RUSTC_BUILD_DIR/sysroot)
  R9_JOBS                     bootstrap jobs (default 1)
  R9_RUST_LLD                 rust-lld binary for the r9 host
                              (default target/stage0-lld/<arch>/sysroot/lib/rustlib/<triple>/bin/rust-lld)
  R9_STAGE0_RUSTC             stage0 rustc for bootstrap (default rustc on PATH)
  R9_STAGE0_CARGO             stage0 cargo for bootstrap (default cargo on PATH)
  R9_RUST_CC                  optional target.<triple>.cc override
  R9_RUST_CXX                 optional target.<triple>.cxx override

Prerequisites:
  * stage_rust_src.sh applies the r9 rustc patches and std overlay
    (this script invokes it for a real build);
  * Stage-0 rust-lld from build_stage0_lld.sh --arch <arch>;
  * stage0 rustc/cargo/python3 on PATH, or set R9_STAGE0_RUSTC/R9_STAGE0_CARGO.

Note (IG-D06): the Rust std side is linked only by rust-lld with
sys/src/libstd_r9/ld/<arch>-r9-user.ld; vendor/apex is never linked into Rust
std binaries.  A host rustc statically links rustc_codegen_cranelift; the
current rustc pin still hot-plugs codegen backends from
codegen-backends/librustc_codegen_cranelift*.so, which r9 (no dlopen) cannot
load until the static-backend wiring lands (the installed sysroot preserves
any built codegen-backends/ directory).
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
	LLVM_TRIPLE=aarch64-unknown-none
	;;
x86_64)
	TRIPLE=x86_64-unknown-r9
	LLVM_TRIPLE=x86_64-unknown-none-elf
	;;
*)
	die "unsupported arch '$ARCH' (want aarch64 or x86_64)"
	;;
esac

SPEC="$ROOT/tools/r9-toolchain/specs/$TRIPLE.json"
LDSCRIPT="$ROOT/sys/src/libstd_r9/ld/$ARCH-r9-user.ld"
RUST_SRC=${R9_RUST_SRC:-$ROOT/target/stage0-src/rust}
BUILD_DIR=${R9_STAGE0_RUSTC_BUILD_DIR:-$ROOT/target/stage0-rustc-clif/$ARCH}
INSTALL_DIR=${R9_INSTALL_DIR:-$BUILD_DIR/sysroot}
BUILD_OUT="$BUILD_DIR/build"
CONFIG_TOML="$BUILD_DIR/bootstrap.toml"
STAGE_SYSROOT="$BUILD_OUT/$TRIPLE/stage1"
JOBS=${R9_JOBS:-1}

if [ -n "${R9_RUST_LLD:-}" ]; then
	RUST_LLD=$R9_RUST_LLD
else
	RUST_LLD="$ROOT/target/stage0-lld/$ARCH/sysroot/lib/rustlib/$TRIPLE/bin/rust-lld"
	if [ ! -f "$RUST_LLD" ] && [ -f "$INSTALL_DIR/lib/rustlib/$TRIPLE/bin/rust-lld" ]; then
		RUST_LLD="$INSTALL_DIR/lib/rustlib/$TRIPLE/bin/rust-lld"
	fi
fi

resolve_tool() {
	# $1 = explicit override (possibly empty), $2 = default command name.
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

STAGE0_RUSTC=$(resolve_tool "${R9_STAGE0_RUSTC:-}" rustc)
STAGE0_CARGO=$(resolve_tool "${R9_STAGE0_CARGO:-}" cargo)
[ -n "$STAGE0_RUSTC" ] || STAGE0_RUSTC=rustc
[ -n "$STAGE0_CARGO" ] || STAGE0_CARGO=cargo
CC_BIN=${R9_RUST_CC:-}
CXX_BIN=${R9_RUST_CXX:-}

check_diff() {
	[ -f "$1" ] || die "missing patch: $1"
	if ! grep -q '^--- ' "$1" || ! grep -q '^+++ ' "$1" || ! grep -q '^@@ ' "$1"; then
		die "not a unified diff: $1"
	fi
}

check_diff "$PATCH1"
check_diff "$PATCH2"
[ -f "$SPEC" ] || die "missing target spec: $SPEC"
[ -f "$LDSCRIPT" ] || die "missing r9 user linker script: $LDSCRIPT"
[ -d "$OVERLAY_SRC/std" ] || die "missing std overlay directory: $OVERLAY_SRC/std"

config_toml() {
	cat <<EOF
# Generated by tools/r9-toolchain/scripts/build_stage0_rustc_clif.sh
# (arch=$ARCH, host=target=$TRIPLE, codegen backend=cranelift).
[build]
host = ["$TRIPLE"]
target = ["$TRIPLE"]
build-dir = "$BUILD_OUT"
jobs = $JOBS
rustc = "$STAGE0_RUSTC"
cargo = "$STAGE0_CARGO"
submodules = false
docs = false
extended = false

[llvm]
download-ci-llvm = false

[rust]
# rustc_codegen_cranelift is in-tree at compiler/rustc_codegen_cranelift in
# rust-lang/rust@$RUST_REV: pure Rust, no LLVM C++.
codegen-backends = ["cranelift"]

[target.$TRIPLE]
linker = "rust-lld"
crt-static = true
rustflags = ["-Clink-arg=-T$LDSCRIPT"]
EOF
	if [ -n "$CC_BIN" ]; then
		printf 'cc = "%s"\n' "$CC_BIN"
	fi
	if [ -n "$CXX_BIN" ]; then
		printf 'cxx = "%s"\n' "$CXX_BIN"
	fi
}

if [ "$DRY_RUN" = "1" ]; then
	note "dry-run: host=target=$TRIPLE (arch=$ARCH, llvm-target=$LLVM_TRIPLE)"
	note "dry-run: pinned rustc $RUST_REV; rustc_codegen_cranelift is in-tree (compiler/rustc_codegen_cranelift)"
	note "dry-run: linker script $LDSCRIPT (libstd_r9 user layout, no APEX; IG-D06)"
	if [ -d "$RUST_SRC" ]; then
		note "dry-run: R9_RUST_SRC=$RUST_SRC present"
		if [ -f "$RUST_SRC/compiler/rustc_codegen_cranelift/Cargo.toml" ]; then
			note "dry-run: in-tree cg_clif present: $RUST_SRC/compiler/rustc_codegen_cranelift/Cargo.toml"
		else
			note "dry-run: warning: compiler/rustc_codegen_cranelift/Cargo.toml missing at $RUST_SRC (pinned $RUST_REV has it in-tree)"
		fi
	else
		note "dry-run: R9_RUST_SRC=$RUST_SRC is absent; a real build needs a shallow checkout at $RUST_REV"
		printf '  + git init %s && git -C %s remote add origin https://github.com/rust-lang/rust.git\n' "$RUST_SRC" "$RUST_SRC"
		printf '  + git -C %s fetch --depth 1 origin %s && git -C %s checkout --detach FETCH_HEAD\n' "$RUST_SRC" "$RUST_REV" "$RUST_SRC"
	fi
	if [ -f "$RUST_LLD" ]; then
		note "dry-run: rust-lld present: $RUST_LLD"
	else
		note "dry-run: rust-lld absent: $RUST_LLD"
		printf '  + sh %s/build_stage0_lld.sh --arch %s\n' "$SELF_DIR" "$ARCH"
	fi
	printf '  + R9_RUST_SRC=%s sh %s/stage_rust_src.sh\n' "$RUST_SRC" "$SELF_DIR"
	printf '  + write %s:\n' "$CONFIG_TOML"
	config_toml | sed 's/^/      /'
	printf '  + RUST_BOOTSTRAP_CONFIG=%s python3 %s/x.py build --stage 1 --host %s --target %s compiler library/std\n' \
		"$CONFIG_TOML" "$RUST_SRC" "$TRIPLE" "$TRIPLE"
	printf '  + install %s/bin/rustc -> %s/bin/rustc\n' "$STAGE_SYSROOT" "$INSTALL_DIR"
	printf '  + copy %s/lib/rustlib/%s/lib/*.rlib -> %s/lib/rustlib/%s/lib/\n' \
		"$STAGE_SYSROOT" "$TRIPLE" "$INSTALL_DIR" "$TRIPLE"
	printf '  + install %s -> %s/lib/rustlib/%s/%s-r9-user.ld\n' \
		"$LDSCRIPT" "$INSTALL_DIR" "$TRIPLE" "$ARCH"
	printf '  + install %s -> %s/lib/rustlib/%s/bin/rust-lld\n' \
		"$RUST_LLD" "$INSTALL_DIR" "$TRIPLE"
	printf '  + copy %s/library -> %s/lib/rustlib/src/rust/library\n' "$RUST_SRC" "$INSTALL_DIR"
	printf '  + validate %s/bin/rustc with r9-elfcheck --deny-warnings (if built)\n' "$INSTALL_DIR"
	exit 0
fi

[ -d "$RUST_SRC" ] || die "R9_RUST_SRC=$RUST_SRC is not a directory; fetch rust-lang/rust@$RUST_REV there (or run with --dry-run)"
[ -f "$RUST_SRC/x.py" ] || die "$RUST_SRC/x.py is missing (need a full rust-lang/rust checkout)"
[ -f "$RUST_SRC/compiler/rustc_codegen_cranelift/Cargo.toml" ] ||
	die "$RUST_SRC/compiler/rustc_codegen_cranelift/Cargo.toml is missing; pinned rust-lang/rust@$RUST_REV carries cg_clif in-tree"
[ -d "$RUST_SRC/library/std" ] || die "$RUST_SRC/library/std is missing"
[ -f "$RUST_LLD" ] ||
	die "rust-lld missing at $RUST_LLD; build it with sh $SELF_DIR/build_stage0_lld.sh --arch $ARCH or set R9_RUST_LLD"
[ -x "$STAGE0_RUSTC" ] || die "stage0 rustc '$STAGE0_RUSTC' is not executable; set R9_STAGE0_RUSTC or enter the root devshell"
[ -x "$STAGE0_CARGO" ] || die "stage0 cargo '$STAGE0_CARGO' is not executable; set R9_STAGE0_CARGO or enter the root devshell"
command -v python3 >/dev/null 2>&1 || die "python3 is required to run x.py"
if [ -n "$CC_BIN" ] && ! command -v "$CC_BIN" >/dev/null 2>&1 && [ ! -x "$CC_BIN" ]; then
	die "R9_RUST_CC=$CC_BIN is not executable"
fi
if [ -n "$CXX_BIN" ] && ! command -v "$CXX_BIN" >/dev/null 2>&1 && [ ! -x "$CXX_BIN" ]; then
	die "R9_RUST_CXX=$CXX_BIN is not executable"
fi

note "staging rust source $RUST_SRC (overlay + rustc patch queue)"
R9_RUST_SRC="$RUST_SRC" sh "$SELF_DIR/stage_rust_src.sh"

mkdir -p "$BUILD_DIR"
config_toml >"$CONFIG_TOML"
note "wrote $CONFIG_TOML"

note "building stage1 rustc for $TRIPLE with cranelift ($JOBS job(s))"
RUST_BOOTSTRAP_CONFIG="$CONFIG_TOML" python3 "$RUST_SRC/x.py" build \
	--stage 1 --host "$TRIPLE" --target "$TRIPLE" compiler library/std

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
[ -d "$STAGE_LIBDIR" ] || die "stage1 std libdir missing: $STAGE_LIBDIR"
cp -R "$STAGE_LIBDIR/." "$INSTALL_DIR/lib/rustlib/$TRIPLE/lib/"
note "installed rustc + rustlib/$TRIPLE/lib rlibs/rmeta"

install -m 0644 "$LDSCRIPT" "$INSTALL_DIR/lib/rustlib/$TRIPLE/$ARCH-r9-user.ld"
install -m 0644 "$SPEC" "$INSTALL_DIR/lib/rustlib/$TRIPLE/$TRIPLE.json"

if [ -d "$STAGE_SYSROOT/lib/rustlib/$TRIPLE/codegen-backends" ]; then
	mkdir -p "$INSTALL_DIR/lib/rustlib/$TRIPLE/codegen-backends"
	cp -R "$STAGE_SYSROOT/lib/rustlib/$TRIPLE/codegen-backends/." \
		"$INSTALL_DIR/lib/rustlib/$TRIPLE/codegen-backends/"
fi

if [ "$RUST_LLD" != "$INSTALL_DIR/lib/rustlib/$TRIPLE/bin/rust-lld" ]; then
	install -m 0755 "$RUST_LLD" "$INSTALL_DIR/lib/rustlib/$TRIPLE/bin/rust-lld"
fi
if [ "$RUST_LLD" != "$INSTALL_DIR/bin/rust-lld" ]; then
	install -m 0755 "$RUST_LLD" "$INSTALL_DIR/bin/rust-lld"
fi

rm -rf "$INSTALL_DIR/lib/rustlib/src/rust/library"
mkdir -p "$INSTALL_DIR/lib/rustlib/src/rust/library"
cp -R "$RUST_SRC/library/." "$INSTALL_DIR/lib/rustlib/src/rust/library/"
note "installed rust-src (staged library/) and linker script $ARCH-r9-user.ld"

ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
if [ -x "$ELFCHECK" ]; then
	"$ELFCHECK" --deny-warnings "$INSTALL_DIR/bin/rustc"
	note "r9-elfcheck --deny-warnings PASS"
else
	note "r9-elfcheck not built; validate later with r9-elfcheck --deny-warnings $INSTALL_DIR/bin/rustc"
fi

note "done: self-contained sysroot at $INSTALL_DIR ($INSTALL_DIR/bin/rustc is a $TRIPLE static ELF64)"
