#!/bin/sh
# tools/r9-toolchain/scripts/build_stage0_cargo.sh — Stage P4 native cargo
# cross-build for aarch64-unknown-r9 / x86_64-unknown-r9.
#
# Pure-Rust offline cargo: no libcurl/openssl, no libgit2/gix, no sqlite
# (no C dependencies, no mmap, no new syscalls).  The pinned cargo source
# (rust-lang/cargo@efcd9f58636c1990393d495159045d9c35e43b8f, cargo 0.96.0)
# is staged, patched with patches/cargo/0001-r9-offline-cargo.patch, its
# crates.io dependencies are vendored under target/stage0-cargo/vendor, and
# the r9 dependency patches in patches/cargo/deps/ (url, tar, jobserver) are
# applied to the vendored crates with their .cargo-checksum.json files
# refreshed.
#
# The build uses -Zbuild-std=std,panic_abort over the overlaid libstd_r9
# library sources from the rustc-llvm sysroot (or R9_RUST_SRC), links the
# cargo binary with the libstd_r9 user linker script through rust-lld, and
# installs:
#   target/stage0-cargo/<arch>/bin/cargo
# after validating it with r9-elfcheck --deny-warnings.
#
# IG-D06: the Rust side is linked only by rust-lld with
# sys/src/libstd_r9/ld/<arch>-r9-user.ld; APEX is never linked into cargo.
#
# Usage:
#   sh tools/r9-toolchain/scripts/build_stage0_cargo.sh --help
#   sh tools/r9-toolchain/scripts/build_stage0_cargo.sh --dry-run
#   sh tools/r9-toolchain/scripts/build_stage0_cargo.sh --arch aarch64
#   sh tools/r9-toolchain/scripts/build_stage0_cargo.sh --arch x86_64
#
# Environment:
#   R9_CARGO_SRC                  staged cargo source tree
#                                 (default target/stage0-src/cargo)
#   R9_CARGO_TARBALL              cargo source tarball used when R9_CARGO_SRC
#                                 is absent (default target/stage0-src/cargo.tar.gz)
#   R9_CARGO_VENDOR_DIR           vendored crates.io dependencies
#                                 (default target/stage0-cargo/vendor)
#   R9_STAGE0_CARGO_BUILD_DIR     cargo build directory
#                                 (default target/stage0-cargo-build-<a64|x64>)
#   R9_INSTALL_DIR                install prefix (default target/stage0-cargo/<arch>)
#   R9_RUST_SRC                   rust-lang/rust checkout whose library/ is
#                                 overlaid with libstd_r9 (default
#                                 target/stage0-src/rust)
#   R9_STAGE0_RUSTC_LLVM_DIR      rustc-llvm build root containing
#                                 <arch>/sysroot/lib/rustlib/src/rust/library
#                                 (default target/stage0-rustc-llvm)
#   R9_CARGO_RUST_LIB_SRC         explicit overlaid rust library/ override
#   R9_STAGE0_CARGO               host cargo used for vendoring/building
#                                 (default cargo on PATH)
#   R9_JOBS                       cargo build jobs (default unset = cargo default)
#   R9_CARGO_SKIP_ELFCHECK=1      skip the post-install r9-elfcheck
#
# --dry-run validates local inputs and prints the planned commands without
# writing anything; it succeeds offline even when the cargo/rust sources are
# not staged yet.  A real build exits 2 with a clear message when required
# inputs are missing.

set -eu

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$SELF_DIR/../../.." && pwd)

CARGO_REV=efcd9f58636c1990393d495159045d9c35e43b8f
CARGO_SHORT_REV=efcd9f586
CARGO_COMMIT_DATE=2026-01-23
PATCH_DIR="$ROOT/tools/r9-toolchain/patches/cargo"
PATCH1="$PATCH_DIR/0001-r9-offline-cargo.patch"
DEPS_DIR="$PATCH_DIR/deps"
DEPS_PATCHES="url-r9.patch tar-r9.patch jobserver-r9.patch"

die() {
	printf 'build_stage0_cargo: %s\n' "$*" >&2
	exit 2
}

note() {
	printf 'build_stage0_cargo: %s\n' "$*"
}

usage() {
	cat <<'EOF'
Usage: sh tools/r9-toolchain/scripts/build_stage0_cargo.sh [options]

Cross-build offline-first native cargo for a r9 host triple and install it
under target/stage0-cargo/<arch>/bin/cargo.

Options:
  -h, --help       show this help and exit
  --dry-run        validate local inputs and print the planned commands;
                   no network, no writes, no staged sources required
  --arch <arch>    aarch64 (default) or x86_64

Environment:
  R9_CARGO_SRC                  staged cargo source (default target/stage0-src/cargo)
  R9_CARGO_TARBALL              cargo tarball (default target/stage0-src/cargo.tar.gz)
  R9_CARGO_VENDOR_DIR           vendor dir (default target/stage0-cargo/vendor)
  R9_STAGE0_CARGO_BUILD_DIR     build dir (default target/stage0-cargo-build-{a64,x64})
  R9_INSTALL_DIR                install prefix (default target/stage0-cargo/<arch>)
  R9_RUST_SRC                   rust-lang/rust checkout (default target/stage0-src/rust)
  R9_STAGE0_RUSTC_LLVM_DIR      rustc-llvm build root (default target/stage0-rustc-llvm)
  R9_CARGO_RUST_LIB_SRC         explicit overlaid rust library/ override
  R9_STAGE0_CARGO               host cargo (default cargo on PATH)
  R9_JOBS                       build jobs
  R9_CARGO_SKIP_ELFCHECK=1      skip r9-elfcheck --deny-warnings after install

Patch queues (apply order):
  tools/r9-toolchain/patches/cargo/0001-r9-offline-cargo.patch
  tools/r9-toolchain/patches/cargo/deps/url-r9.patch
  tools/r9-toolchain/patches/cargo/deps/tar-r9.patch
  tools/r9-toolchain/patches/cargo/deps/jobserver-r9.patch

Artifacts:
  target/stage0-cargo/vendor/          vendored crates.io dependencies
  target/stage0-cargo/<arch>/bin/cargo native static ELF64 cargo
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
	ARCH_SHORT=a64
	;;
x86_64)
	TRIPLE=x86_64-unknown-r9
	ARCH_SHORT=x64
	;;
*)
	die "unsupported arch '$ARCH' (want aarch64 or x86_64)"
	;;
esac

SPEC="$ROOT/tools/r9-toolchain/specs/$TRIPLE.json"
LDSCRIPT="$ROOT/sys/src/libstd_r9/ld/$ARCH-r9-user.ld"
CARGO_SRC=${R9_CARGO_SRC:-$ROOT/target/stage0-src/cargo}
CARGO_TARBALL=${R9_CARGO_TARBALL:-$ROOT/target/stage0-src/cargo.tar.gz}
CARGO_ROOT="$ROOT/target/stage0-cargo"
VENDOR_DIR=${R9_CARGO_VENDOR_DIR:-$CARGO_ROOT/vendor}
BUILD_DIR=${R9_STAGE0_CARGO_BUILD_DIR:-$ROOT/target/stage0-cargo-build-$ARCH_SHORT}
INSTALL_DIR=${R9_INSTALL_DIR:-$CARGO_ROOT/$ARCH}
BUILT_CARGO="$BUILD_DIR/$TRIPLE/release/cargo"
INSTALLED_CARGO="$INSTALL_DIR/bin/cargo"
CONFIG_TOML="$CARGO_ROOT/config.toml"
VENDOR_LOG="$CARGO_ROOT/vendor.log"
BUILD_LOG="$CARGO_ROOT/build-$ARCH.log"
ELFCHECK_LOG="$CARGO_ROOT/elfcheck-$ARCH.log"
RUSTC_LLVM_DIR=${R9_STAGE0_RUSTC_LLVM_DIR:-$ROOT/target/stage0-rustc-llvm}
RUST_SRC=${R9_RUST_SRC:-$ROOT/target/stage0-src/rust}

check_diff() {
	[ -f "$1" ] || die "missing patch: $1"
	if ! grep -q '^--- ' "$1" || ! grep -q '^+++ ' "$1" || ! grep -q '^@@ ' "$1"; then
		die "not a unified diff: $1"
	fi
}

git_apply_in() {
	apply_dir=$1
	shift
	(
		cd "$apply_dir"
		GIT_CEILING_DIRECTORIES=$(dirname "$apply_dir") git apply "$@"
	)
}

git_patch_state() {
	state_dir=$1
	state_patch=$2
	if git_apply_in "$state_dir" --reverse --check -p1 "$state_patch" >/dev/null 2>&1; then
		printf 'applied\n'
	elif git_apply_in "$state_dir" --check -p1 "$state_patch" >/dev/null 2>&1; then
		printf 'pending\n'
	else
		printf 'conflict\n'
	fi
}

[ -f "$SPEC" ] || die "missing target spec: $SPEC"
[ -f "$LDSCRIPT" ] || die "missing r9 user linker script: $LDSCRIPT"
check_diff "$PATCH1"
for patch in $DEPS_PATCHES; do
	check_diff "$DEPS_DIR/$patch"
done

resolve_stage0_cargo() {
	if [ -n "${R9_STAGE0_CARGO:-}" ]; then
		if [ -x "$R9_STAGE0_CARGO" ]; then
			printf '%s\n' "$R9_STAGE0_CARGO"
		else
			command -v "$R9_STAGE0_CARGO" 2>/dev/null || printf '%s\n' "$R9_STAGE0_CARGO"
		fi
	else
		command -v cargo 2>/dev/null || true
	fi
}

resolve_rust_lib_src() {
	if [ -n "${R9_CARGO_RUST_LIB_SRC:-}" ]; then
		printf '%s\n' "$R9_CARGO_RUST_LIB_SRC"
		return 0
	fi
	if [ -d "$RUST_SRC/library/std" ]; then
		printf '%s\n' "$RUST_SRC/library"
		return 0
	fi
	for candidate in \
		"$RUSTC_LLVM_DIR/$ARCH/sysroot/lib/rustlib/src/rust/library" \
		"$RUSTC_LLVM_DIR/sysroot/lib/rustlib/src/rust/library"; do
		if [ -d "$candidate/std" ]; then
			printf '%s\n' "$candidate"
			return 0
		fi
	done
	return 1
}

RUST_LIB_SRC=$(resolve_rust_lib_src || true)

if [ "$DRY_RUN" = "1" ]; then
	if [ -f "$CARGO_SRC/Cargo.toml" ]; then
		note "dry-run: cargo source $CARGO_SRC present"
		case "$(git_patch_state "$CARGO_SRC" "$PATCH1")" in
		applied) note "dry-run: $(basename "$PATCH1")=applied" ;;
		pending) note "dry-run: $(basename "$PATCH1")=pending" ;;
		*) note "dry-run: warning: $CARGO_SRC does not match the pinned cargo source" ;;
		esac
	else
		note "dry-run: cargo source $CARGO_SRC absent; would stage from $CARGO_TARBALL (or fetch rust-lang/cargo@$CARGO_REV)"
	fi
	if [ -n "$RUST_LIB_SRC" ] && [ -d "$RUST_LIB_SRC/std" ]; then
		note "dry-run: overlaid rust library $RUST_LIB_SRC present"
	else
		note "dry-run: overlaid rust library absent; set R9_CARGO_RUST_LIB_SRC, R9_RUST_SRC or R9_STAGE0_RUSTC_LLVM_DIR"
	fi
	echo "+ stage cargo source $CARGO_SRC (from $CARGO_TARBALL if absent)"
	echo "+ apply patch $PATCH1"
	echo "+ ${R9_STAGE0_CARGO:-cargo} vendor --locked --versioned-dirs $VENDOR_DIR"
echo "+ ${R9_STAGE0_CARGO:-cargo} vendor --locked --versioned-dirs <std-vendor> (from ${RUST_LIB_SRC:-<overlaid-rust-library>}/Cargo.toml); merge into $VENDOR_DIR"
	for patch in $DEPS_PATCHES; do
		case "$patch" in
		url-r9.patch) crate=url-2.5.7 ;;
		tar-r9.patch) crate=tar-0.4.44 ;;
		jobserver-r9.patch) crate=jobserver-0.1.34 ;;
		esac
		echo "+ apply patch $DEPS_DIR/$patch to $VENDOR_DIR/$crate and refresh .cargo-checksum.json"
	done
	printf '+ env RUSTFLAGS="-Zunstable-options -Clink-arg=-T%s -Clink-arg=-zmax-page-size=4096 -Clink-arg=-znoexecstack" __CARGO_TESTS_ONLY_SRC_ROOT=%s CARGO_TARGET_DIR=%s %s build -p cargo --release --no-default-features --offline --locked --config %s -Zbuild-std=std,panic_abort -Zbuild-std-features=compiler-builtins-mem --target %s\n' \
		"$LDSCRIPT" "${RUST_LIB_SRC:-<overlaid-rust-library>}" "$BUILD_DIR" "${R9_STAGE0_CARGO:-cargo}" "$CONFIG_TOML" "$SPEC"
	echo "+ install -m 0755 $BUILT_CARGO $INSTALLED_CARGO"
	if [ "${R9_CARGO_SKIP_ELFCHECK:-0}" != "1" ]; then
		echo "+ r9-elfcheck --deny-warnings $INSTALLED_CARGO"
	fi
	exit 0
fi

STAGE0_CARGO=$(resolve_stage0_cargo)
[ -n "$STAGE0_CARGO" ] || die "host cargo not found on PATH; set R9_STAGE0_CARGO"
if [ -f "$STAGE0_CARGO" ]; then
	[ -x "$STAGE0_CARGO" ] || die "R9_STAGE0_CARGO=$STAGE0_CARGO is not executable"
else
	command -v "$STAGE0_CARGO" >/dev/null 2>&1 ||
		die "host cargo '$STAGE0_CARGO' is not executable; set R9_STAGE0_CARGO"
fi

[ -n "$RUST_LIB_SRC" ] ||
	die "overlaid rust library not found; set R9_CARGO_RUST_LIB_SRC, R9_RUST_SRC or R9_STAGE0_RUSTC_LLVM_DIR (looked under $RUSTC_LLVM_DIR/$ARCH/sysroot)"
[ -d "$RUST_LIB_SRC/std" ] ||
	die "RUST_LIB_SRC=$RUST_LIB_SRC lacks std/ (need overlaid rust-src library/)"
if [ ! -f "$RUST_LIB_SRC/std/src/sys/fs/r9.rs" ] && [ ! -d "$RUST_LIB_SRC/std/src/sys/pal/r9" ]; then
	die "RUST_LIB_SRC=$RUST_LIB_SRC is not overlaid with libstd_r9 (run stage_rust_src.sh)"
fi

# --- 1. stage the pinned cargo source ---------------------------------
if [ ! -f "$CARGO_SRC/Cargo.toml" ]; then
	if [ -d "$CARGO_SRC" ] && [ -n "$(ls -A "$CARGO_SRC" 2>/dev/null)" ]; then
		die "R9_CARGO_SRC=$CARGO_SRC exists but is not a cargo source tree"
	fi
	[ -f "$CARGO_TARBALL" ] ||
		die "R9_CARGO_SRC=$CARGO_SRC absent and R9_CARGO_TARBALL=$CARGO_TARBALL missing; fetch rust-lang/cargo@$CARGO_REV into $CARGO_TARBALL"
	note "staging cargo source from $CARGO_TARBALL -> $CARGO_SRC"
	mkdir -p "$(dirname "$CARGO_SRC")" "$CARGO_ROOT"
	WORK=$(mktemp -d "$(dirname "$CARGO_SRC")/.stage-cargo.XXXXXX")
	trap 'rm -rf "$WORK"' EXIT INT TERM
	tar xzf "$CARGO_TARBALL" -C "$WORK" || die "failed to extract $CARGO_TARBALL"
	TOP=$(find "$WORK" -mindepth 1 -maxdepth 1 -type d | head -1 || true)
	[ -n "$TOP" ] || die "$CARGO_TARBALL did not contain a cargo source directory"
	mkdir -p "$(dirname "$CARGO_SRC")"
	rm -rf "$CARGO_SRC"
	mv "$TOP" "$CARGO_SRC"
	rm -rf "$WORK"
	trap - EXIT INT TERM
fi

grep -q '^version = "0.96.0"' "$CARGO_SRC/Cargo.toml" ||
	die "unexpected cargo source version in $CARGO_SRC (want 0.96.0 / $CARGO_REV)"
if [ ! -e "$CARGO_SRC/.git" ] && [ ! -f "$CARGO_SRC/git-commit-info" ]; then
	printf '%s\n%s\n%s\n' "$CARGO_REV" "$CARGO_SHORT_REV" "$CARGO_COMMIT_DATE" \
		>"$CARGO_SRC/git-commit-info"
fi

# --- 2. apply the r9 cargo patch queue --------------------------------
case "$(git_patch_state "$CARGO_SRC" "$PATCH1")" in
applied)
	note "$(basename "$PATCH1") already applied"
	;;
pending)
	note "applying $(basename "$PATCH1")"
	git_apply_in "$CARGO_SRC" -p1 "$PATCH1" ||
		die "failed to apply $PATCH1"
	;;
*)
	note "patch state conflict for $(basename "$PATCH1"):"
	git_apply_in "$CARGO_SRC" --check -p1 "$PATCH1" >&2 || true
	die "cargo source tree drifted or is partially patched"
	;;
esac

# --- 3. vendor crates.io dependencies ---------------------------------
mkdir -p "$CARGO_ROOT"
note "vendoring dependencies into $VENDOR_DIR"
rm -rf "$VENDOR_DIR"
STD_VENDOR="$CARGO_ROOT/vendor-std.tmp"
rm -rf "$STD_VENDOR"
if ! (cd "$CARGO_SRC" && "$STAGE0_CARGO" vendor --locked --versioned-dirs "$VENDOR_DIR") \
	>"$VENDOR_LOG" 2>&1; then
	tail -60 "$VENDOR_LOG" >&2 || true
	die "cargo vendor failed (log: $VENDOR_LOG)"
fi
[ -f "$RUST_LIB_SRC/Cargo.lock" ] ||
	die "overlaid rust library lacks Cargo.lock: $RUST_LIB_SRC/Cargo.lock"
if ! (cd "$RUST_LIB_SRC" && "$STAGE0_CARGO" vendor --locked --versioned-dirs "$STD_VENDOR") \
	>>"$VENDOR_LOG" 2>&1; then
	tail -60 "$VENDOR_LOG" >&2 || true
	rm -rf "$STD_VENDOR"
	die "std cargo vendor failed (log: $VENDOR_LOG)"
fi
for dir in "$STD_VENDOR"/*; do
	[ -d "$dir" ] || continue
	name=$(basename "$dir")
	if [ ! -e "$VENDOR_DIR/$name" ]; then
		cp -a "$dir" "$VENDOR_DIR/$name"
	fi
done
rm -rf "$STD_VENDOR"
for crate in url-2.5.7 tar-0.4.44 jobserver-0.1.34 rustc-demangle-0.1.27; do
	[ -d "$VENDOR_DIR/$crate" ] || die "vendored crate missing: $VENDOR_DIR/$crate"
done

# --- 4. patch the vendored r9 dependencies and refresh checksums -------
update_crate_checksum() {
	crate_dir=$1
	python3 - "$crate_dir" <<'PY'
import hashlib
import json
import os
import sys

crate_dir = sys.argv[1]
checksum_path = os.path.join(crate_dir, ".cargo-checksum.json")
with open(checksum_path, "r", encoding="utf-8") as fh:
    data = json.load(fh)
files = {}
for root, dirs, names in os.walk(crate_dir):
    dirs.sort()
    names.sort()
    for name in names:
        full = os.path.join(root, name)
        rel = os.path.relpath(full, crate_dir).replace(os.sep, "/")
        if rel == ".cargo-checksum.json":
            continue
        with open(full, "rb") as fh:
            files[rel] = hashlib.sha256(fh.read()).hexdigest()
data["files"] = files
with open(checksum_path, "w", encoding="utf-8") as fh:
    json.dump(data, fh, sort_keys=True, separators=(",", ":"))
PY
}

apply_dep_patch() {
	crate_dir=$1
	patch=$2
	case "$(git_patch_state "$crate_dir" "$patch")" in
	applied)
		note "$(basename "$patch") already applied to $(basename "$crate_dir")"
		;;
	pending)
		note "applying $(basename "$patch") to $(basename "$crate_dir")"
		git_apply_in "$crate_dir" -p1 "$patch" ||
			die "failed to apply $patch to $crate_dir"
		;;
	*)
		die "$(basename "$patch") does not apply cleanly to $crate_dir"
		;;
	esac
	update_crate_checksum "$crate_dir"
}

apply_dep_patch "$VENDOR_DIR/url-2.5.7" "$DEPS_DIR/url-r9.patch"
apply_dep_patch "$VENDOR_DIR/tar-0.4.44" "$DEPS_DIR/tar-r9.patch"
apply_dep_patch "$VENDOR_DIR/jobserver-0.1.34" "$DEPS_DIR/jobserver-r9.patch"

# --- 5. offline build config and cargo build --------------------------
cat >"$CONFIG_TOML" <<EOF
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "$VENDOR_DIR"

[net]
offline = true
EOF

RUSTFLAGS_VALUE="-Zunstable-options -Clink-arg=-T$LDSCRIPT -Clink-arg=-zmax-page-size=4096 -Clink-arg=-znoexecstack"
note "building cargo for $TRIPLE (log: $BUILD_LOG)"
JOBS_ARG=
if [ -n "${R9_JOBS:-}" ]; then
	JOBS_ARG="-j${R9_JOBS}"
fi
# shellcheck disable=SC2086
if ! (cd "$CARGO_SRC" && env \
	RUSTFLAGS="$RUSTFLAGS_VALUE" \
	__CARGO_TESTS_ONLY_SRC_ROOT="$RUST_LIB_SRC" \
	CARGO_TARGET_DIR="$BUILD_DIR" \
	"$STAGE0_CARGO" build -p cargo --release --no-default-features --offline --locked \
		--config "$CONFIG_TOML" $JOBS_ARG \
		-Zbuild-std=std,panic_abort -Zbuild-std-features=compiler-builtins-mem \
		--target "$SPEC") >"$BUILD_LOG" 2>&1; then
	tail -80 "$BUILD_LOG" >&2 || true
	die "cargo build failed (log: $BUILD_LOG)"
fi
[ -f "$BUILT_CARGO" ] || die "build succeeded but $BUILT_CARGO is missing"

# --- 6. install and validate ------------------------------------------
mkdir -p "$INSTALL_DIR/bin"
install -m 0755 "$BUILT_CARGO" "$INSTALLED_CARGO"
note "installed $INSTALLED_CARGO"

if [ "${R9_CARGO_SKIP_ELFCHECK:-0}" != "1" ]; then
	ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
	if [ ! -x "$ELFCHECK" ]; then
		note "building r9-elfcheck"
		if ! "$STAGE0_CARGO" build \
			--manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml" \
			>"$ELFCHECK_LOG" 2>&1; then
			tail -60 "$ELFCHECK_LOG" >&2 || true
			die "building r9-elfcheck failed (log: $ELFCHECK_LOG)"
		fi
	fi
	[ -x "$ELFCHECK" ] || die "r9-elfcheck missing at $ELFCHECK"
	"$ELFCHECK" --deny-warnings "$INSTALLED_CARGO" >"$ELFCHECK_LOG" \
		|| { cat "$ELFCHECK_LOG" >&2; die "$INSTALLED_CARGO failed r9-elfcheck --deny-warnings"; }
	cat "$ELFCHECK_LOG"
fi

note "PASS — $INSTALLED_CARGO built for $TRIPLE"
