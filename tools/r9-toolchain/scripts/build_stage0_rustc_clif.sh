#!/bin/sh
# tools/r9-toolchain/scripts/build_stage0_rustc_clif.sh — Stage-0B pure-Rust
# rustc cross-build using rustc_codegen_cranelift (cg_clif) and rust-lld.
#
# The pinned rust-lang/rust@842bd5be253e17831e318fdbd9d01d716557cc75 carries
# rustc_codegen_cranelift in-tree at compiler/rustc_codegen_cranelift, so no
# separate cg_clif checkout is fetched (it is verified below).  rustc itself
# is built with codegen-backends = ["cranelift"] only: no LLVM C++ is built
# or linked into the compiler.  On r9 (no dlopen) patch 0003 links
# rustc_codegen_cranelift statically into rustc_interface and bootstrap skips
# the separate host codegen-backend dylib step.
#
# The script:
#   1. stages the rust source tree with stage_rust_src.sh (overlay +
#      0001-host-triples-r9, 0002-pipe-procmacro-r9, 0003-static-cranelift-r9,
#      0004-r9-std-pal);
#   2. writes a bootstrap config.toml under the build directory selecting:
#        host = ["<arch>-unknown-r9"], target = ["<arch>-unknown-r9"],
#        codegen-backends = ["cranelift"], target linker = host rust-lld
#        wrapper, crt-static = true, rpath = false,
#        std-features = ["compiler-builtins-mem"];
#   3. builds the stage1 compiler with x.py through a host-executable
#      rust-lld wrapper that adds the r9 user linker script only to link
#      invocations, a host rust-las wrapper that assembles cg_clif's
#      global_asm/naked_asm output with r9-clang, and exports
#      RUST_TARGET_PATH so the unpatched stage0 compiler can resolve the r9
#      target JSON;
#   4. installs a self-contained sysroot under R9_INSTALL_DIR:
#        bin/rustc, lib/rustlib/<triple>/lib/*.rlib (and rmeta),
#        lib/rustlib/<triple>/<arch>-r9-user.ld, target JSON, rust-src
#        (library/), and the native r9 rust-lld if R9_RUST_LLD/Stage-0 LLD is
#        present.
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
PATCH3="$PATCH_DIR/0003-static-cranelift-r9.patch"
PATCH4="$PATCH_DIR/0004-r9-std-pal.patch"
PATCHES="$PATCH1 $PATCH2 $PATCH3 $PATCH4"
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
(codegen-backends = ["cranelift"], no LLVM) and rust-lld, and install a
self-contained sysroot with the libstd_r9 user linker script.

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
  R9_HOST_RUST_LLD            HOST-executable rust-lld used by x.py to cross
                              link r9 ELFs (default: rust-lld from the stage0
                              rustc sysroot)
  R9_RUST_LLD                 native r9 rust-lld installed into the sysroot
                              (default target/stage0-lld/<arch>/sysroot/.../rust-lld;
                              optional for the host build, required on r9)
  R9_STAGE0_RUSTC             stage0 rustc for bootstrap (default rustc on PATH)
  R9_STAGE0_CARGO             stage0 cargo for bootstrap (default cargo on PATH)
  R9_RUST_CC                  optional target.<triple>.cc override
  R9_RUST_CXX                 optional target.<triple>.cxx override

Prerequisites:
  * stage_rust_src.sh applies the r9 rustc patches and std overlay
    (this script invokes it for a real build);
  * host rust-lld (devshell rust-lld 22.1.0 is sufficient for the host
    cross-build; Stage-0 native rust-lld from build_stage0_lld.sh is installed
    into the sysroot when present);
  * stage0 rustc/cargo/python3 on PATH, or set R9_STAGE0_RUSTC/R9_STAGE0_CARGO.

Note (IG-D06): the Rust std side is linked only by rust-lld with
sys/src/libstd_r9/ld/<arch>-r9-user.ld; vendor/apex is never linked into Rust
std binaries.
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
	C_TRIPLE=aarch64-unknown-none-elf
	APEX_ARCH_INCLUDE=arch/aarch64/include
	ARCH_CFLAGS=
	;;
x86_64)
	TRIPLE=x86_64-unknown-r9
	LLVM_TRIPLE=x86_64-unknown-none-elf
	C_TRIPLE=x86_64-unknown-none-elf
	APEX_ARCH_INCLUDE=amd64/include
	ARCH_CFLAGS=-mno-red-zone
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
TARGET_PATH_DIR="$ROOT/tools/r9-toolchain/specs"
STAGE_SYSROOT="$BUILD_OUT/$TRIPLE/stage1"
JOBS=${R9_JOBS:-1}

if [ -n "${R9_RUST_LLD:-}" ]; then
	NATIVE_LLD=$R9_RUST_LLD
else
	NATIVE_LLD="$ROOT/target/stage0-lld/$ARCH/sysroot/lib/rustlib/$TRIPLE/bin/rust-lld"
	if [ ! -f "$NATIVE_LLD" ] && [ -f "$INSTALL_DIR/lib/rustlib/$TRIPLE/bin/rust-lld" ]; then
		NATIVE_LLD="$INSTALL_DIR/lib/rustlib/$TRIPLE/bin/rust-lld"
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

STAGE0_RUSTC=$(resolve_tool "${R9_STAGE0_RUSTC:-}" rustc)
STAGE0_CARGO=$(resolve_tool "${R9_STAGE0_CARGO:-}" cargo)
[ -n "$STAGE0_RUSTC" ] || STAGE0_RUSTC=rustc
[ -n "$STAGE0_CARGO" ] || STAGE0_CARGO=cargo
CC_BIN=${R9_RUST_CC:-}
CXX_BIN=${R9_RUST_CXX:-}
APEX_INCLUDE="$ROOT/vendor/apex/include"
APEX_ARCH_INCLUDE_DIR="$ROOT/vendor/apex/$APEX_ARCH_INCLUDE"
CC_WRAPPER="$BUILD_DIR/bin/r9-clang"
CXX_WRAPPER="$BUILD_DIR/bin/r9-clang++"
if [ -z "$CC_BIN" ]; then
	REAL_CLANG=$(command -v clang 2>/dev/null || printf 'clang')
	CC_BIN=$CC_WRAPPER
fi
if [ -z "$CXX_BIN" ]; then
	REAL_CLANGXX=$(command -v clang++ 2>/dev/null || printf 'clang++')
	CXX_BIN=$CXX_WRAPPER
fi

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
RUST_AS_WRAPPER="$BUILD_DIR/bin/rust-las"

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

config_toml() {
	cat <<EOF
# Generated by tools/r9-toolchain/scripts/build_stage0_rustc_clif.sh
# (arch=$ARCH, host=target=$TRIPLE, codegen backend=cranelift).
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
# No in-tree LLVM/compiler-rt checkout: build compiler-builtins from Rust only.
optimized-compiler-builtins = false

[llvm]
download-ci-llvm = false

[rust]
# Match the pinned stage0 rustc version string: 1.95.0-nightly (842bd5be2 2026-01-29).
channel = "nightly"
# rustc_codegen_cranelift is in-tree at compiler/rustc_codegen_cranelift in
# rust-lang/rust@$RUST_REV and statically linked on r9 (patch 0003).
codegen-backends = ["cranelift"]
# r9 binaries are static ET_EXEC with no dynamic loader; do not pass
# -Wl,-z,origin / -Wl,-rpath to rust-lld.
rpath = false
# compiler-builtins supplies memcpy/memmove/memcmp/memset/strlen for the
# freestanding libstd_r9 (no libc); enable its mem feature for std builds.
std-features = ["compiler-builtins-mem"]

[target.$TRIPLE]
linker = "$HOST_LLD_WRAPPER"
crt-static = true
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
	note "dry-run: pinned rustc $RUST_REV; rustc_codegen_cranelift in-tree -> static backend on r9 (0003)"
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
	if [ -x "$HOST_LLD" ]; then
		note "dry-run: host rust-lld present: $HOST_LLD"
	else
		note "dry-run: host rust-lld absent: $HOST_LLD (set R9_HOST_RUST_LLD to a host-executable rust-lld)"
	fi
	if [ -f "$NATIVE_LLD" ]; then
		note "dry-run: native r9 rust-lld present: $NATIVE_LLD"
	else
		note "dry-run: native r9 rust-lld absent: $NATIVE_LLD (sysroot install skips it until build_stage0_lld.sh --arch $ARCH lands)"
	fi
	for patch in $PATCHES; do
		printf '  + patch %s\n' "$patch"
	done
	printf '  + R9_RUST_SRC=%s sh %s/stage_rust_src.sh\n' "$RUST_SRC" "$SELF_DIR"
	printf '  + write %s (execs %s and appends -T%s to link invocations)\n' "$HOST_LLD_WRAPPER" "$HOST_LLD" "$LDSCRIPT"
	printf '  + write %s (execs %s and adds -Zunstable-options for the r9 custom target JSON)\n' "$STAGE0_RUSTC_WRAPPER" "$STAGE0_RUSTC"
	printf '  + write %s (execs %s -c -x assembler - for cg_clif global_asm/naked_asm codegen)\n' "$RUST_AS_WRAPPER" "$CC_BIN"
	printf '  + stage target-lexicon 0.13.6 with "r9" OS support into %s/target-stage0-vendor/target-lexicon\n' "$RUST_SRC"
	if [ "$CC_BIN" = "$CC_WRAPPER" ]; then
		printf '  + write %s (freestanding clang --target=%s with APEX headers only; no APEX linkage)\n' "$CC_WRAPPER" "$C_TRIPLE"
	fi
	if [ "$CXX_BIN" = "$CXX_WRAPPER" ]; then
		printf '  + write %s (freestanding clang++ --target=%s with APEX headers only; no APEX linkage)\n' "$CXX_WRAPPER" "$C_TRIPLE"
	fi
	printf '  + write %s:\n' "$CONFIG_TOML"
	config_toml | sed 's/^/      /'
	printf '  + CG_CLIF_FORCE_GNU_AS=1 RUST_BOOTSTRAP_CONFIG=%s RUST_TARGET_PATH=%s PATH=%s/bin:$PATH python3 %s/x.py build --stage 1 --host %s --target %s compiler library/std\n' \
		"$CONFIG_TOML" "$TARGET_PATH_DIR" "$BUILD_DIR" "$RUST_SRC" "$TRIPLE" "$TRIPLE"
	printf '  + install %s/bin/rustc -> %s/bin/rustc\n' "$STAGE_SYSROOT" "$INSTALL_DIR"
	printf '  + copy %s/lib/rustlib/%s/lib/*.rlib -> %s/lib/rustlib/%s/lib/\n' \
		"$STAGE_SYSROOT" "$TRIPLE" "$INSTALL_DIR" "$TRIPLE"
	printf '  + install %s -> %s/lib/rustlib/%s/%s-r9-user.ld\n' \
		"$LDSCRIPT" "$INSTALL_DIR" "$TRIPLE" "$ARCH"
	printf '  + copy %s/library -> %s/lib/rustlib/src/rust/library\n' "$RUST_SRC" "$INSTALL_DIR"
	printf '  + validate %s/bin/rustc with r9-elfcheck --deny-warnings (if built)\n' "$INSTALL_DIR"
	exit 0
fi

[ -d "$RUST_SRC" ] || die "R9_RUST_SRC=$RUST_SRC is not a directory; fetch rust-lang/rust@$RUST_REV there (or run with --dry-run)"
[ -f "$RUST_SRC/x.py" ] || die "$RUST_SRC/x.py is missing (need a full rust-lang/rust checkout)"
[ -f "$RUST_SRC/compiler/rustc_codegen_cranelift/Cargo.toml" ] ||
	die "$RUST_SRC/compiler/rustc_codegen_cranelift/Cargo.toml is missing; pinned rust-lang/rust@$RUST_REV carries cg_clif in-tree"
[ -d "$RUST_SRC/library/std" ] || die "$RUST_SRC/library/std is missing"
[ -x "$HOST_LLD" ] ||
	die "host rust-lld missing or not executable at $HOST_LLD; set R9_HOST_RUST_LLD to a host rust-lld (e.g. from the root devshell)"
[ -x "$STAGE0_RUSTC" ] || die "stage0 rustc '$STAGE0_RUSTC' is not executable; set R9_STAGE0_RUSTC or enter the root devshell"
[ -x "$STAGE0_CARGO" ] || die "stage0 cargo '$STAGE0_CARGO' is not executable; set R9_STAGE0_CARGO or enter the root devshell"
command -v python3 >/dev/null 2>&1 || die "python3 is required to run x.py"
if [ -n "${R9_RUST_CC:-}" ] && ! command -v "$CC_BIN" >/dev/null 2>&1 && [ ! -x "$CC_BIN" ]; then
	die "R9_RUST_CC=$CC_BIN is not executable"
fi
if [ -n "${R9_RUST_CXX:-}" ] && ! command -v "$CXX_BIN" >/dev/null 2>&1 && [ ! -x "$CXX_BIN" ]; then
	die "R9_RUST_CXX=$CXX_BIN is not executable"
fi
if [ "$CC_BIN" = "$CC_WRAPPER" ]; then
	command -v "$REAL_CLANG" >/dev/null 2>&1 || [ -x "$REAL_CLANG" ] ||
		die "clang not found on PATH; set R9_RUST_CC to a r9 freestanding C compiler wrapper"
	[ -d "$APEX_INCLUDE" ] || die "missing APEX include directory: $APEX_INCLUDE"
	[ -d "$APEX_ARCH_INCLUDE_DIR" ] || die "missing APEX arch include directory: $APEX_ARCH_INCLUDE_DIR"
fi
if [ "$CXX_BIN" = "$CXX_WRAPPER" ]; then
	command -v "$REAL_CLANGXX" >/dev/null 2>&1 || [ -x "$REAL_CLANGXX" ] ||
		die "clang++ not found on PATH; set R9_RUST_CXX to a r9 freestanding C++ compiler wrapper"
fi

if [ ! -f "$RUST_SRC/library/backtrace/Cargo.toml" ]; then
	backtrace_rev=28ec93b503bf0410745bc3d571bf3dc1caac3019
	note "fetching required library/backtrace submodule at $backtrace_rev"
	mkdir -p "$RUST_SRC/library/backtrace"
	if [ ! -d "$RUST_SRC/library/backtrace/.git" ]; then
		git -C "$RUST_SRC/library/backtrace" init -q
	fi
	if ! git -C "$RUST_SRC/library/backtrace" remote get-url origin >/dev/null 2>&1; then
		git -C "$RUST_SRC/library/backtrace" remote add origin https://github.com/rust-lang/backtrace-rs.git
	fi
	git -C "$RUST_SRC/library/backtrace" fetch --depth 1 origin "$backtrace_rev"
	git -C "$RUST_SRC/library/backtrace" checkout --detach FETCH_HEAD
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

note "staging rust source $RUST_SRC (overlay + rustc patch queue)"
R9_RUST_SRC="$RUST_SRC" sh "$SELF_DIR/stage_rust_src.sh"

mkdir -p "$BUILD_DIR/bin"
write_script "$HOST_LLD_WRAPPER" 0755 <<EOF
#!/bin/sh
set -eu
has_t=0
for arg in "\$@"; do
	case "\$arg" in
	--version | -v | -V | -print-* | -###) exec "$HOST_LLD" "\$@" ;;
	-T*) has_t=1 ;;
	esac
done
if [ "\$has_t" = 1 ]; then
	exec "$HOST_LLD" "\$@"
fi
exec "$HOST_LLD" "\$@" -T"$LDSCRIPT"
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
if [ "$CC_BIN" = "$CC_WRAPPER" ]; then
	clang_resource_include=$("$REAL_CLANG" -print-resource-dir 2>/dev/null || true)/include
	write_script "$CC_WRAPPER" 0755 <<EOF
#!/bin/sh
set -eu
for arg in "\$@"; do
	case "\$arg" in
	--version | -v | -V | -dumpversion | -dumpmachine | -dumpfullversion | -print-*)
		exec "$REAL_CLANG" "\$@"
		;;
	esac
done
exec "$REAL_CLANG" --target=$C_TRIPLE -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc -DNDEBUG $ARCH_CFLAGS -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE -DPATH_MAX=4096 -I"$APEX_INCLUDE" -I"$APEX_ARCH_INCLUDE_DIR" -isystem "$clang_resource_include" "\$@"
EOF
fi
if [ "$CXX_BIN" = "$CXX_WRAPPER" ]; then
	clangxx_resource_include=$("$REAL_CLANGXX" -print-resource-dir 2>/dev/null || true)/include
	write_script "$CXX_WRAPPER" 0755 <<EOF
#!/bin/sh
set -eu
for arg in "\$@"; do
	case "\$arg" in
	--version | -v | -V | -dumpversion | -dumpmachine | -dumpfullversion | -print-*)
		exec "$REAL_CLANGXX" "\$@"
		;;
	esac
done
exec "$REAL_CLANGXX" --target=$C_TRIPLE -std=gnu++17 -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -fno-exceptions -fno-rtti -fno-threadsafe-statics -nostdinc -nostdinc++ -DNDEBUG $ARCH_CFLAGS -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE -DPATH_MAX=4096 -I"$APEX_INCLUDE" -I"$APEX_ARCH_INCLUDE_DIR" -isystem "$clangxx_resource_include" "\$@"
EOF
fi
write_script "$RUST_AS_WRAPPER" 0755 <<EOF
#!/bin/sh
set -eu
err="\${TMPDIR:-/tmp}/rust-las.\$\$.err"
if "$CC_BIN" -c -x assembler - "\$@" 2>"\$err"; then
	rm -f "\$err"
	exit 0
else
	rc=\$?
fi
cat "\$err" >&2
rm -f "\$err"
exit "\$rc"
EOF
config_toml | write_script "$CONFIG_TOML" 0644
note "wrote $CONFIG_TOML, host linker wrapper $HOST_LLD_WRAPPER and stage0 rustc wrapper $STAGE0_RUSTC_WRAPPER"

note "building stage1 rustc for $TRIPLE with cranelift ($JOBS job(s))"
PATH="$BUILD_DIR/bin:$PATH" \
	RUST_BOOTSTRAP_CONFIG="$CONFIG_TOML" \
	RUST_TARGET_PATH="$TARGET_PATH_DIR" \
	CG_CLIF_FORCE_GNU_AS=1 \
	python3 "$RUST_SRC/x.py" build \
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

# r9-elfcheck validates the built rustc (cannot run on the host).
ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
if [ -x "$ELFCHECK" ]; then
	"$ELFCHECK" --deny-warnings "$INSTALL_DIR/bin/rustc"
	note "r9-elfcheck --deny-warnings PASS"
else
	note "r9-elfcheck not built; validate later with r9-elfcheck --deny-warnings $INSTALL_DIR/bin/rustc"
fi

note "done: self-contained sysroot at $INSTALL_DIR ($INSTALL_DIR/bin/rustc is a $TRIPLE static ELF64)"
