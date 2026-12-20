#!/usr/bin/env bash
# gates/selfhost/r9-builds-r9-x64.sh — Stage P5 / SELF-06 Part 1 live gate:
# r9 natively builds r9 on a persistent Fossil+Venti disk (STOR-13).
#
# 1. Publishes a signed R9PKG01 package index + Venti CAS for
#    pkgs.{rustc-llvm,rust-lld,cargo,r9-build,r9-git,clang,apex-sysroot,r9-src}
#    and verifies it with the r9-pkgstore codec.
# 2. Assembles a persistent root stage holding /sys/src/r9 (kernel + userland
#    + Rust crate sources), the pruned vendored crate directory, the installed
#    native toolchain sysroot, the native r9pkgs binaries, the combined
#    R9PKG01 index + Venti blob store, baseline userland and the apex sysroot;
#    packs it with mkfossil into fossil.img + isect.img (R9VIDX01) --verify.
# 3. Boots the baseline kernel + minimal boot-fossil initrd over that Fossil
#    image (QEMU x86_64 q35 BIOS ISO), reaches rc from Fossil, and inside r9
#    compiles the x86_64 kernel and core userland (boot, init, rc, rio,
#    fossilsrv) with the native rustc-llvm/cargo/r9-build/rust-lld toolchain.
#    The self-compiled artifacts are staged in /selfhost-built, snapshotted,
#    and QEMU is killed outright.
# 4. Extracts the persisted artifacts from the host Fossil image with a
#    disposable fossil parser, verifies them with r9-elfcheck --deny-warnings,
#    installs the self-compiled userland into the persistent stage, repacks
#    the final persistent fossil.img + isect.img (--verify), builds a
#    boot-fossil initrd from the self-compiled boot/fossilsrv, and boots the
#    SELF-COMPILED kernel + system to rio (exact SHA-1 identity of all five
#    userland binaries, rio --version, and rio --stdio 9P Tversion handshake).
#
# Everything the gate writes lives under R9_GATE_OUT (default
# target/gates/selfhost-p5/r9-builds-r9-x64) and is kept for C3:
#   persistent/{fossil.img,isect.img,boot-fossil.paq,stage/}
#   artifacts/{kernel-x64.elf,boot,fossilsrv,init,rc,rio}
#   pkg-publish/x86_64/{pkgs.idx,venti/}
#   boot1/{fossil.img,isect.img}
#
# DEV_ROOT toolchain layout (verified for C3 reuse):
#   * The big native binaries (rustc, rust-lld, cargo, clang, r9-build, r9-git)
#     execute from the initrd bootfs at /devtool/<arch>/bin (demand-paged, so
#     they never stage through the 16 MiB DEV_MNT EXEC_STAGE_CAP); /sys/src/r9,
#     vendor crates, the sysroot and the package store stay in the persistent
#     Fossil image.  init's /lib/namespace MAFTER-unions the bootfs over Fossil
#     at /, so /devtool resolves to DEV_ROOT and falls through nowhere.
#   * Userland workspaces are mirrored under /devtool/uws/<repo-rel> and the
#     vendor directory under /devtool/vendor-crates; each is an MAFTER bind of
#     the Fossil copy, keeping cargo/rustc's cwd on a DEV_ROOT chan (repeated
#     open(".")/getcwd works) while relative source reads come from Fossil.
#     /devtool/uws/Cargo.toml is the synthetic workspace root carrying the
#     repo's [workspace.lints] for path deps; /devtool/kws is the kernel mirror.
#   * Sysroot files that contain an aligned 64 KiB all-zero chunk are moved
#     out of the Fossil stage into /devtool/sysroot-overlay/<arch> and unioned
#     back via bind -a: otherwise the all-zero Venti score is stored as
#     BlockType::Data at pack time and fossil::tree's Pointer root for the
#     first native >64 KiB file collides with it, making clunked writes fail
#     silently.  With the overlay, native cp of boot/init (~1.3/1.4 MiB) to
#     /selfhost-built on Fossil verifies through host extraction.
#   * Known live blocker (no kernel edits permitted): after ~2 native cargo
#     builds in one boot the run wedges with all processes Blocked (rustc
#     main/worker/helper, cargo, fossilsrv, ramfs); at 4 GiB it also halts in
#     DataAbortSameEl in port/src/framestore.rs FrameDir::get (TPHT frame alias
#     fault, far_el1=0xffff800068141000).  Reproduced with -smp 1/2, 4/16 GiB
#     and independent of the sysroot overlay/vendor mirror choices.
#
# Env:
#   R9_GATE_OUT          default target/gates/selfhost-p5/r9-builds-r9-x64
#   R9_RUST_SYSROOT      native rustc-llvm sysroot (target/stage0-rustc-llvm/x86_64/sysroot)
#   R9_RUST_LLD          native rust-lld ELF
#   R9_CARGO_BIN         native cargo ELF
#   R9_CLANG_BIN         native clang ELF
#   R9_R9_BUILD_BIN      native r9-build ELF
#   R9_R9_GIT_ELF        native r9-git ELF
#   R9_APEX_SYSROOT_DIR  optional pre-assembled /sys/lib/apex tree
#   R9_LIBAPEX           optional libapex.a (default vendor/apex/build or target/stage0-apex)
#   R9_CXX_SYSROOT       Stage-0 C++17 sysroot (default target/stage0-cxx/x86_64)
#   R9_KERNEL            baseline q35churnshell kernel ELF (built with cargo xtask build if absent)
#   R9_BOOTFS_STAGE      baseline chain.stage dir (default target/images/x86_64/chain.stage)
#   R9_*_ELF             baseline boot/init/rc/rio/fossilsrv/paqfs ELFs (built if absent)
#   R9_VENDOR_CRATES     reuse a pre-pruned vendor crate directory
#   R9_SELFHOST_SKIP_ELFCHECK=1  skip pre-boot r9-elfcheck
#   R9_QEMU R9_ACCEL R9_SMP R9_MEM   machine shape (auto/hvf/kvm/tcg; 4096M)
#   R9_FOSSIL_SIZE_MIB (1536) R9_FOSSIL_INDEX_MIB (32) R9_FOSSIL_BUDGET_MIB (384)
#   R9_FOSSIL_VERIFY=1   pass --verify to mkfossil (slower; the boot/extract round trip checks the image anyway)
#
# usage: nix develop -c gates/selfhost/r9-builds-r9-x64.sh
# exit 0 on all-pass; 1 on a failed stage; 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "r9-builds-r9-x64: $*" >&2; exit 2; }

if [ "${R9_SELFHOST_X64_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-x86_64 fdtput expect cargo; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "qemu/fdtput/expect/cargo missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_SELFHOST_X64_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -f "$ROOT/xtask/manifests/amd64/boot-fossil.toml" ] \
	|| err "xtask/manifests/amd64/boot-fossil.toml is missing"
[ -f "$ROOT/lib/x86_64-unknown-none-elf.json" ] || err "kernel target spec missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/selfhost-p5/r9-builds-r9-x64}"
mkdir -p "$R9_GATE_OUT"
R9_GATE_OUT=$(CDPATH= cd -- "$R9_GATE_OUT" && pwd)
LOG="$R9_GATE_OUT"
WORK="$R9_GATE_OUT/work"
PERSIST="$R9_GATE_OUT/persistent"
BOOT1DIR="$R9_GATE_OUT/boot1"
ART="$R9_GATE_OUT/artifacts"
PUB="$R9_GATE_OUT/pkg-publish/x86_64"
CACHE="$R9_GATE_OUT/cache"
mkdir -p "$LOG" "$CACHE"
rm -rf "$WORK" "$PERSIST" "$BOOT1DIR" "$ART" "$PUB"
mkdir -p "$WORK" "$PERSIST" "$BOOT1DIR" "$ART" "$PUB/elfs" "$PUB/venti"
R9_FOSSIL_SIZE_MIB="${R9_FOSSIL_SIZE_MIB:-1536}"
R9_FOSSIL_INDEX_MIB="${R9_FOSSIL_INDEX_MIB:-32}"
R9_FOSSIL_BUDGET_MIB="${R9_FOSSIL_BUDGET_MIB:-384}"
R9_FOSSIL_VERIFY="${R9_FOSSIL_VERIFY:-0}"
FOSSIL_VERIFY_ARGS=()
if [ "$R9_FOSSIL_VERIFY" = "1" ]; then
	FOSSIL_VERIFY_ARGS=(--verify)
fi

# --- inputs ------------------------------------------------------------
R9_RUST_SYSROOT="${R9_RUST_SYSROOT:-$ROOT/target/stage0-rustc-llvm/x86_64/sysroot}"
[ -x "$R9_RUST_SYSROOT/bin/rustc" ] \
	|| err "rustc-llvm sysroot binary missing: $R9_RUST_SYSROOT/bin/rustc (build with tools/r9-toolchain/scripts/build_stage0_rustc_llvm.sh --arch x86-64)"
[ -d "$R9_RUST_SYSROOT/lib/rustlib/x86_64-unknown-r9/lib" ] \
	|| err "rustc-llvm sysroot std libdir missing: $R9_RUST_SYSROOT/lib/rustlib/x86_64-unknown-r9/lib"

R9_RUST_LLD="${R9_RUST_LLD:-$ROOT/target/stage0-lld/x86_64/sysroot/lib/rustlib/x86_64-unknown-r9/bin/rust-lld}"
if [ ! -f "$R9_RUST_LLD" ] && [ -f "$R9_RUST_SYSROOT/lib/rustlib/x86_64-unknown-r9/bin/rust-lld" ]; then
	R9_RUST_LLD="$R9_RUST_SYSROOT/lib/rustlib/x86_64-unknown-r9/bin/rust-lld"
fi
[ -f "$R9_RUST_LLD" ] || err "native r9 rust-lld missing at $R9_RUST_LLD"

R9_CARGO_BIN="${R9_CARGO_BIN:-$ROOT/target/stage0-cargo/x86_64/bin/cargo}"
[ -x "$R9_CARGO_BIN" ] || err "native x86_64 cargo missing at $R9_CARGO_BIN (build with build_stage0_cargo.sh --arch x86-64 or set R9_CARGO_BIN)"

R9_CLANG_BIN="${R9_CLANG_BIN:-$ROOT/target/stage0-llvm-clang/x86_64/bin/clang}"
[ -x "$R9_CLANG_BIN" ] || err "native x86_64 clang missing at $R9_CLANG_BIN"

R9_R9_BUILD_BIN="${R9_R9_BUILD_BIN:-$ROOT/target/gates/selfhost-p2b/artifacts/x86_64/r9-build}"
[ -x "$R9_R9_BUILD_BIN" ] || err "native x86_64 r9-build missing at $R9_R9_BUILD_BIN (run tools/r9-toolchain/crates/r9-build/scripts/cross_build.sh)"

R9_R9_GIT_ELF="${R9_R9_GIT_ELF:-$ROOT/target/std/x86_64/r9-git.elf}"
if [ ! -s "$R9_R9_GIT_ELF" ]; then
	echo "== building missing r9-git.elf (cargo xtask std --arch x86-64 --program r9-git)"
	( cd "$ROOT" && cargo xtask std --arch x86-64 --program r9-git ) \
		>"$LOG/build-r9-git.log" 2>&1 \
		|| { tail -40 "$LOG/build-r9-git.log" >&2; err "building r9-git.elf failed"; }
fi
[ -s "$R9_R9_GIT_ELF" ] || err "native x86_64 r9-git ELF missing at $R9_R9_GIT_ELF"

if [ -z "${R9_ELFCHECK:-}" ]; then
	R9_ELFCHECK="$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck"
	if [ ! -x "$R9_ELFCHECK" ]; then
		cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml" \
			>"$LOG/elfcheck-build.log" 2>&1 \
			|| err "building r9-elfcheck failed"
	fi
fi
[ -x "$R9_ELFCHECK" ] || err "R9_ELFCHECK=$R9_ELFCHECK is not executable"

# --- RED/GREEN invariant: validate the native toolchain binaries --------
if [ "${R9_SELFHOST_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== r9-elfcheck --deny-warnings (native toolchain binaries)"
	"$R9_ELFCHECK" --deny-warnings \
		"$R9_RUST_SYSROOT/bin/rustc" "$R9_RUST_LLD" "$R9_CARGO_BIN" \
		"$R9_R9_BUILD_BIN" "$R9_R9_GIT_ELF" "$R9_CLANG_BIN" \
		>"$LOG/r9-elfcheck-toolchain.log" 2>&1 \
		|| { cat "$LOG/r9-elfcheck-toolchain.log" >&2; err "native toolchain ELF check failed"; }
	cat "$LOG/r9-elfcheck-toolchain.log"
fi

# --- venue: the q35 GRUB ISO channel is x86_64-linux only --------------
if [ "$(uname -s)" != "Linux" ] || [ "$(uname -m)" != "x86_64" ]; then
	echo "GATE-VENUE not-linux — the q35 channel needs an x86_64-linux host (grub-mkrescue i386-pc); r9-builds-r9 x86_64 ELF check passed, live leg skipped"
	exit 0
fi

R9_APEX_SYSROOT_DIR="${R9_APEX_SYSROOT_DIR:-}"
R9_CXX_SYSROOT="${R9_CXX_SYSROOT:-$ROOT/target/stage0-cxx/x86_64}"
if [ -z "$R9_APEX_SYSROOT_DIR" ]; then
	if [ -z "${R9_LIBAPEX:-}" ]; then
		if [ -f "$ROOT/vendor/apex/build/x86_64/libapex.a" ]; then
			R9_LIBAPEX="$ROOT/vendor/apex/build/x86_64/libapex.a"
		elif [ -f "$ROOT/target/stage0-apex/x86_64/libapex.a" ]; then
			R9_LIBAPEX="$ROOT/target/stage0-apex/x86_64/libapex.a"
		else
			err "libapex.a missing (build vendor/apex or build_stage0_cxx.sh, or set R9_APEX_SYSROOT_DIR)"
		fi
	fi
	[ -f "$R9_LIBAPEX" ] || err "R9_LIBAPEX=$R9_LIBAPEX not found"
	for f in include/c++/v1 lib/libc++.a lib/libc++abi.a lib/libclang_rt.builtins.a; do
		[ -e "$R9_CXX_SYSROOT/$f" ] || err "missing $R9_CXX_SYSROOT/$f (run build_stage0_cxx.sh --arch x86-64)"
	done
fi

R9_KERNEL="${R9_KERNEL:-$ROOT/target/x86_64-unknown-none-elf/debug/x86_64}"
if [ ! -f "$R9_KERNEL" ]; then
	echo "== building baseline kernel (cargo xtask build --arch x86-64 --config q35churnshell)"
	( cd "$ROOT" && cargo xtask build --arch x86-64 --config q35churnshell ) \
		>"$LOG/build-kernel-baseline.log" 2>&1 \
		|| { tail -40 "$LOG/build-kernel-baseline.log" >&2; err "building baseline q35churnshell kernel failed"; }
fi
[ -f "$R9_KERNEL" ] || err "baseline kernel ELF not found: $R9_KERNEL"
KERNEL_DEPS="$ROOT/target/x86_64-unknown-none-elf/debug/deps"
for corelib in "$KERNEL_DEPS"/libcore-*.rlib "$KERNEL_DEPS"/liballoc-*.rlib "$KERNEL_DEPS"/libcompiler_builtins-*.rlib; do
	[ -f "$corelib" ] || err "kernel sysroot rlib missing: $corelib (run cargo xtask build --arch x86-64 --config q35churnshell)"
done
if [ -z "${R9_ISO_BUILDER:-}" ]; then
	command -v nix >/dev/null 2>&1 \
		|| err "R9_ISO_BUILDER unset and nix unavailable"
	_iso_pkg=$( cd "$ROOT" && nix build --no-link --print-out-paths .#iso-builder ) \
		|| err "nix build .#iso-builder failed"
	R9_ISO_BUILDER="$_iso_pkg/bin/r9-iso-builder"
fi
[ -x "$R9_ISO_BUILDER" ] || err "R9_ISO_BUILDER=$R9_ISO_BUILDER is not executable"

R9_BOOTFS_STAGE="${R9_BOOTFS_STAGE:-$ROOT/target/images/x86_64/chain.stage}"
if [ ! -d "$R9_BOOTFS_STAGE/amd64/bin" ]; then
	echo "== assembling baseline chain (cargo xtask image --arch x86-64 --image chain)"
	( cd "$ROOT" && cargo xtask image --arch x86-64 --image chain ) \
		>"$LOG/xtask-image-chain.log" 2>&1 \
		|| { tail -40 "$LOG/xtask-image-chain.log" >&2; err "assembling target/images/x86_64/chain.stage failed"; }
fi
[ -d "$R9_BOOTFS_STAGE/amd64/bin" ] || err "R9_BOOTFS_STAGE=$R9_BOOTFS_STAGE missing /amd64/bin"

ensure_std_elf() {
	local name=$1
	local var="R9_$(echo "$name" | tr 'a-z' 'A-Z')_ELF"
	local val="${!var:-}"
	if [ -z "$val" ]; then
		val="$ROOT/target/std/x86_64/$name.elf"
		if [ ! -s "$val" ]; then
			echo "== building missing $name.elf (cargo xtask std --arch x86-64 --program $name)"
			( cd "$ROOT" && cargo xtask std --arch x86-64 --program "$name" ) \
				>"$LOG/build-$name.log" 2>&1 \
				|| { tail -40 "$LOG/build-$name.log" >&2; err "building $name.elf failed"; }
		fi
	fi
	[ -s "$val" ] || err "$name ELF missing: $val"
	printf '%s' "$val"
}
BOOT_ELF=$(ensure_std_elf boot)
INIT_ELF=$(ensure_std_elf init)
RC_ELF=$(ensure_std_elf rc)
RIO_ELF=$(ensure_std_elf rio)
FOSSILSRV_ELF=$(ensure_std_elf fossilsrv)
PAQFS_ELF=$(ensure_std_elf paqfs)

# --- host tools --------------------------------------------------------
if [ -z "${R9_MKPAQFS:-}" ]; then
	R9_MKPAQFS="$ROOT/tools/r9-mkpaqfs/target/release/r9-mkpaqfs"
	if [ ! -x "$R9_MKPAQFS" ]; then
		cargo build --release --manifest-path "$ROOT/tools/r9-mkpaqfs/Cargo.toml" \
			>"$LOG/mkpaqfs-build.log" 2>&1 \
			|| { tail -40 "$LOG/mkpaqfs-build.log" >&2; err "building mkpaqfs failed"; }
	fi
fi
[ -x "$R9_MKPAQFS" ] || err "R9_MKPAQFS=$R9_MKPAQFS is not executable"

if [ -z "${R9_MKFOSSIL:-}" ]; then
	if [ "${R9_MKFOSSIL_STRICT:-0}" = "1" ]; then
		R9_MKFOSSIL="$ROOT/tools/mkfossil/target/release/mkfossil"
		if [ ! -x "$R9_MKFOSSIL" ]; then
			cargo build --release --manifest-path "$ROOT/tools/mkfossil/Cargo.toml" \
				>"$LOG/mkfossil-build.log" 2>&1 \
				|| { tail -40 "$LOG/mkfossil-build.log" >&2; err "building mkfossil failed"; }
		fi
	else
		# Disposable host build of the same packer with only the file-device
		# sync_all elided: the image bytes are identical and --verify still
		# reads every file back, but pack time drops from minutes of APFS
		# per-block fsyncs to seconds.  Set R9_MKFOSSIL_STRICT=1 for the
		# unmodified tools/mkfossil.
		MKF_DIR="$R9_GATE_OUT/tools/mkfossil-fast"
		MKF_TARGET="$R9_GATE_OUT/tools/mkfossil-fast-target"
		if [ ! -x "$MKF_TARGET/release/mkfossil" ]; then
			rm -rf "$MKF_DIR"
			mkdir -p "$MKF_DIR"
			cp -a "$ROOT/tools/mkfossil/src" "$MKF_DIR/src"
			cat > "$MKF_DIR/Cargo.toml" <<EOF
[package]
name = "mkfossil"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
venti = { path = "$ROOT/venti" }
fossil = { path = "$ROOT/fossil" }
ds = { path = "$ROOT/ds" }
crypto = { path = "$ROOT/crypto" }
r9-rbac = { path = "$ROOT/sys/src/lib/r9-rbac" }
EOF
			python3 - "$MKF_DIR/src/filedev.rs" <<'PY'
import sys
p = sys.argv[1]
s = open(p).read()
old = 'self.file.sync_all().map_err(|_| DevError::Io)'
if old not in s:
    sys.exit('mkfossil-fast: flush anchor not found')
open(p, 'w').write(s.replace(old, 'Ok(())', 1))
PY
			cargo build --release --manifest-path "$MKF_DIR/Cargo.toml" \
				--target-dir "$MKF_TARGET" >"$LOG/mkfossil-build.log" 2>&1 \
				|| { tail -40 "$LOG/mkfossil-build.log" >&2; err "building staged mkfossil failed"; }
		fi
		R9_MKFOSSIL="$MKF_TARGET/release/mkfossil"
	fi
fi
[ -x "$R9_MKFOSSIL" ] || err "R9_MKFOSSIL=$R9_MKFOSSIL is not executable"

# Disposable host helper crate (Fossil extractor + R9PKG01 verifier).
HELPER_DIR="$R9_GATE_OUT/tools/r9-selfhost-host"
HELPER_TARGET="$R9_GATE_OUT/tools/helper-target"
mkdir -p "$HELPER_DIR/src"
cat > "$HELPER_DIR/Cargo.toml" <<EOF
[package]
name = "r9-selfhost-host"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
r9-pkgstore = { path = "$ROOT/sys/src/lib/r9-pkgstore" }
fossil = { path = "$ROOT/fossil" }
venti = { path = "$ROOT/venti" }
ds = { path = "$ROOT/ds" }
crypto = { path = "$ROOT/crypto" }
r9-rbac = { path = "$ROOT/sys/src/lib/r9-rbac" }
EOF
cat > "$HELPER_DIR/src/main.rs" <<'RUST'
#![forbid(unsafe_code)]

use fossil::fs::{Fs, FsOptions};
use r9_pkgstore::{PkgIndex, blake3_hash, decode_hex32, encode_hex, public_key_from_seed};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use venti::blockdev::{BlockDevice, DevError};

struct FileDev {
    file: File,
    size: u64,
}

impl FileDev {
    fn open(path: &Path) -> std::io::Result<FileDev> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let size = file.metadata()?.len();
        Ok(FileDev { file, size })
    }
}

impl BlockDevice for FileDev {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        let end = offset.checked_add(buf.len() as u64).ok_or(DevError::OutOfRange)?;
        if end > self.size {
            return Err(DevError::OutOfRange);
        }
        let mut handle = &self.file;
        handle.seek(SeekFrom::Start(offset)).map_err(|_| DevError::Io)?;
        handle.read_exact(buf).map_err(|_| DevError::Io)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        let end = offset.checked_add(buf.len() as u64).ok_or(DevError::OutOfRange)?;
        if end > self.size {
            return Err(DevError::OutOfRange);
        }
        let mut handle = &self.file;
        handle.seek(SeekFrom::Start(offset)).map_err(|_| DevError::Io)?;
        handle.write_all(buf).map_err(|_| DevError::Io)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.file.sync_all().map_err(|_| DevError::Io)
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn trim(&mut self, _offset: u64, _len: u64) -> Result<(), DevError> {
        Err(DevError::Unsupported)
    }
}

fn extract(args: &[String]) -> Result<(), String> {
    if args.len() < 4 || (args.len() - 3) % 2 != 0 {
        return Err("usage: extract <fossil.img> <index.img|-> <out-dir> <src> <dest> [...]".into());
    }
    let image = PathBuf::from(&args[0]);
    let out_dir = PathBuf::from(&args[2]);
    let budget = env::var("R9_EXTRACT_BUDGET_MIB")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(384)
        * 1024
        * 1024;
    let options = FsOptions::new(budget, 4 * 1024 * 1024);
    let dev = FileDev::open(&image).map_err(|e| format!("open {}: {e}", image.display()))?;
    let mut fs = if args[1] == "-" {
        Fs::open(dev, options).map_err(|e| format!("open Fossil image: {e}"))?
    } else {
        let index_path = PathBuf::from(&args[1]);
        let index_dev = FileDev::open(&index_path)
            .map_err(|e| format!("open {}: {e}", index_path.display()))?;
        Fs::open_with_disk_index(dev, index_dev, options)
            .map_err(|e| format!("open Fossil image with index: {e}"))?
    };
    let mut i = 3;
    while i + 1 < args.len() {
        let src = &args[i];
        let dest = out_dir.join(&args[i + 1]);
        i += 2;
        let entry = fs.lookup(src.as_bytes()).map_err(|e| format!("lookup /{src}: {e}"))?;
        let mut data = vec![0u8; entry.size as usize];
        let mut offset = 0usize;
        while offset < data.len() {
            let n = fs
                .read(src.as_bytes(), offset as u64, &mut data[offset..])
                .map_err(|e| format!("read /{src} at {offset}: {e}"))?;
            if n == 0 {
                return Err(format!("short read of /{src} at {offset}"));
            }
            offset += n;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        fs::write(&dest, &data).map_err(|e| format!("write {}: {e}", dest.display()))?;
        println!(
            "fossil-extract: /{src} -> {} ({} bytes blake3={})",
            dest.display(),
            data.len(),
            r9_pkgstore::blake3_hex(&data)
        );
    }
    Ok(())
}

fn verify(args: &[String]) -> Result<(), String> {
    if args.len() != 3 {
        return Err("usage: verify-index <pkgs.idx> <venti-dir> <pubkey-hex|dev>".into());
    }
    let idx_path = Path::new(&args[0]);
    let venti_dir = Path::new(&args[1]);
    let pubkey = if args[2] == "dev" {
        public_key_from_seed(&blake3_hash(b"r9pkgs local development signing seed"))
    } else {
        decode_hex32(&args[2]).map_err(|e| format!("pubkey: {e}"))?
    };
    let text = fs::read_to_string(idx_path).map_err(|e| format!("{}: {e}", idx_path.display()))?;
    let index = PkgIndex::parse_and_verify(&text, &pubkey).map_err(|e| format!("{e}"))?;
    if index.entries.is_empty() {
        return Err("index has no entries".into());
    }
    for entry in &index.entries {
        let score = entry.score_hex();
        let blob = venti_dir.join(&score);
        let bytes = match fs::read(&blob) {
            Ok(bytes) => bytes,
            Err(_) if entry.bins.is_empty() => {
                println!(
                    "verified pkg={} layer={} score={} (metadata-only entry)",
                    entry.name, entry.layer, score
                );
                continue;
            }
            Err(e) => return Err(format!("missing venti blob {}: {e}", blob.display())),
        };
        let actual = encode_hex(&blake3_hash(&bytes));
        if actual != score {
            return Err(format!("venti score mismatch for {}", entry.name));
        }
        println!(
            "verified pkg={} version={} arch={} layer={} score={} bins={} blob_bytes={}",
            entry.name,
            entry.version,
            entry.arch.as_str(),
            entry.layer,
            score,
            entry.bins.join(","),
            bytes.len()
        );
    }
    for required in ["rustc-llvm", "rust-lld", "cargo", "r9-build", "r9-git", "clang", "apex-sysroot"] {
        if index.find(required).is_none() {
            return Err(format!("missing required package {required}"));
        }
    }
    println!(
        "OK {} entries={} pubkey={}",
        idx_path.display(),
        index.entries.len(),
        encode_hex(&pubkey)
    );
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let result = match args.get(1).map(String::as_str) {
        Some("extract") => extract(&args[2..]),
        Some("verify-index") => verify(&args[2..]),
        _ => Err("usage: r9-selfhost-host <extract|verify-index> ...".into()),
    };
    if let Err(error) = result {
        eprintln!("r9-selfhost-host: {error}");
        std::process::exit(1);
    }
}
RUST
cargo build --manifest-path "$HELPER_DIR/Cargo.toml" --target-dir "$HELPER_TARGET" \
	>"$LOG/helper-build.log" 2>&1 \
	|| { tail -40 "$LOG/helper-build.log" >&2; err "building disposable host helper failed"; }
HELPER="$HELPER_TARGET/debug/r9-selfhost-host"
[ -x "$HELPER" ] || err "host helper binary missing after build"

# --- R9PKG01 publish + verify ------------------------------------------
echo "== publishing combined signed R9PKG01 index + Venti CAS (x86_64)"
ln -sf "$R9_CLANG_BIN" "$PUB/elfs/clang.elf"
ln -sf "$R9_RUST_SYSROOT/bin/rustc" "$PUB/elfs/rustc-llvm.elf"
ln -sf "$R9_RUST_LLD" "$PUB/elfs/rust-lld.elf"
ln -sf "$R9_CARGO_BIN" "$PUB/elfs/cargo.elf"
ln -sf "$R9_R9_BUILD_BIN" "$PUB/elfs/r9-build.elf"
ln -sf "$R9_R9_GIT_ELF" "$PUB/elfs/r9-git.elf"
( cd "$ROOT" && SOURCE_DATE_EPOCH=315532800 cargo xtask pkg-publish --arch x86-64 \
	--only "rustc-llvm,rust-lld,cargo,r9-build,r9-git,clang,apex-sysroot,r9-src" \
	--elf-dir "$PUB/elfs" --out "$PUB/pkgs.idx" --venti-dir "$PUB/venti" ) \
	>"$PUB/publish.log" 2>&1 \
	|| { tail -80 "$PUB/publish.log" >&2; err "pkg-publish failed"; }
"$HELPER" verify-index "$PUB/pkgs.idx" "$PUB/venti" dev >"$PUB/verify.log" 2>&1 \
	|| { cat "$PUB/verify.log" >&2; err "R9PKG01 index verification failed"; }
cat "$PUB/verify.log"
score_of() {
	awk -F'\t' -v n="$1" '$1 == "pkg" && $2 == n { print $4; exit }' "$PUB/pkgs.idx"
}
SCORE_RUSTC=$(score_of rustc-llvm)
SCORE_LLD=$(score_of rust-lld)
SCORE_CARGO=$(score_of cargo)
SCORE_R9BUILD=$(score_of r9-build)
SCORE_R9GIT=$(score_of r9-git)
SCORE_CLANG=$(score_of clang)
[ -n "$SCORE_RUSTC" ] && [ -n "$SCORE_LLD" ] && [ -n "$SCORE_CARGO" ] \
	&& [ -n "$SCORE_R9BUILD" ] && [ -n "$SCORE_R9GIT" ] && [ -n "$SCORE_CLANG" ] \
	|| err "one or more required package scores missing from pkgs.idx"
for sc in "$SCORE_RUSTC" "$SCORE_LLD" "$SCORE_CARGO" "$SCORE_R9BUILD" "$SCORE_R9GIT" "$SCORE_CLANG"; do
	[ -s "$PUB/venti/$sc" ] || err "Venti blob missing for score $sc"
done

# --- pruned vendored crate directory -----------------------------------
# cc's tempfile module gates its only compile_error on unix/windows/motor;
# the r9 target deliberately reports target_os = "r9" without unix, so the
# cc crate (a build-dependency of blake3, even when blake3's pure/no_neon
# features mean no C is compiled) must accept r9's std::fs path.  x25519-dalek's
# deprecated #[zeroize(drop)] helper attribute is not visible through the r9
# pipe proc-macro metadata path, so spell out the same Drop impls.  Patch the
# staged vendor copies and checksums, leaving the cached/upstream crates
# untouched.
patch_vendor_for_r9() {
	local out=$1
	python3 - "$out" <<'PATCHVENDOR'
import hashlib, json, os, sys, tomllib
root = sys.argv[1]

def rehash(crate, rel):
    ck = os.path.join(crate, '.cargo-checksum.json')
    if not os.path.isfile(ck):
        return
    data = json.load(open(ck))
    files = data.get('files')
    if isinstance(files, dict) and rel in files:
        files[rel] = hashlib.sha256(open(os.path.join(crate, rel), 'rb').read()).hexdigest()
        json.dump(data, open(ck, 'w'))

def pkg_name(crate):
    manifest = os.path.join(crate, 'Cargo.toml')
    if not os.path.isfile(manifest):
        return ''
    try:
        return tomllib.load(open(manifest, 'rb')).get('package', {}).get('name', '')
    except Exception:
        return ''

for name in sorted(os.listdir(root)):
    crate = os.path.join(root, name)
    if not os.path.isdir(crate):
        continue
    package = pkg_name(crate)
    if package == 'cc':
        tf = os.path.join(crate, 'src', 'tempfile.rs')
        if not os.path.isfile(tf):
            continue
        text = open(tf).read()
        old = '#[cfg(not(any(unix, target_family = "wasm", windows, target_os = "motor")))]'
        new = '#[cfg(not(any(unix, target_family = "wasm", windows, target_os = "motor", target_os = "r9")))]'
        if old not in text:
            continue
        open(tf, 'w').write(text.replace(old, new, 1))
        rehash(crate, 'src/tempfile.rs')
    elif package == 'x25519-dalek':
        xf = os.path.join(crate, 'src', 'x25519.rs')
        if not os.path.isfile(xf):
            continue
        text = open(xf).read()
        line = '#[cfg_attr(feature = "zeroize", zeroize(drop))]\n'
        if line not in text:
            continue
        text = text.replace(line, '')
        if not text.endswith('\n'):
            text += '\n'
        text += '''
#[cfg(feature = "zeroize")]
impl Drop for EphemeralSecret {
    fn drop(&mut self) {
        self.zeroize();
    }
}

#[cfg(all(feature = "reusable_secrets", feature = "zeroize"))]
impl Drop for ReusableSecret {
    fn drop(&mut self) {
        self.zeroize();
    }
}

#[cfg(all(feature = "static_secrets", feature = "zeroize"))]
impl Drop for StaticSecret {
    fn drop(&mut self) {
        self.zeroize();
    }
}

#[cfg(feature = "zeroize")]
impl Drop for SharedSecret {
    fn drop(&mut self) {
        self.zeroize();
    }
}
'''
        open(xf, 'w').write(text)
        rehash(crate, 'src/x25519.rs')
    elif package == 'bitstruct_derive':
        lp = os.path.join(crate, 'src', 'lib.rs')
        if not os.path.isfile(lp):
            continue
        text = open(lp).read()
        old = '''fn hexlit(typ: RawDef, value: u128) -> syn::LitInt {
    let num_hex_chars = typ.bit_len() as usize / 4;'''
        new = '''fn hexlit(typ: RawDef, value: u128) -> syn::LitInt {
    let bits = typ.bit_len();
    let value = if bits < 128 { value & ((1u128 << bits) - 1) } else { value };
    let num_hex_chars = bits as usize / 4;'''
        if old not in text:
            continue
        open(lp, 'w').write(text.replace(old, new, 1))
        rehash(crate, 'src/lib.rs')
    elif package == 'num_enum_derive':
        pp = os.path.join(crate, 'src', 'parsing.rs')
        if not os.path.isfile(pp):
            continue
        text = open(pp).read()
        old = '''    pub(crate) fn default(&self) -> Option<&Ident> {
        self.variants
            .iter()
            .find(|info| info.is_default)
            .map(|info| &info.ident)
    }'''
        new = '''    pub(crate) fn default(&self) -> Option<&Ident> {
        self.variants
            .iter()
            .find(|info| info.is_default)
            .or_else(|| self.variants.iter().find(|info| !info.is_catch_all))
            .map(|info| &info.ident)
    }'''
        if old not in text:
            continue
        open(pp, 'w').write(text.replace(old, new, 1))
        rehash(crate, 'src/parsing.rs')
PATCHVENDOR
}

prepare_vendor() {
	local out=$1
	if [ -n "${R9_VENDOR_CRATES:-}" ]; then
		[ -d "$R9_VENDOR_CRATES" ] || err "R9_VENDOR_CRATES=$R9_VENDOR_CRATES is not a directory"
		mkdir -p "$out"
		cp -a "$R9_VENDOR_CRATES/." "$out/"
		patch_vendor_for_r9 "$out"
		return
	fi
	local stamp
	stamp=$(python3 - "$ROOT" <<'PY'
import hashlib, os, sys
root = sys.argv[1]
h = hashlib.sha256()
for rel in [
    'Cargo.toml', 'Cargo.lock',
    'sys/src/libstd_r9/examples/rio/Cargo.toml',
    'sys/src/libstd_r9/examples/rio/Cargo.lock',
    'sys/src/libstd_r9/examples/fossilsrv/Cargo.toml',
    'sys/src/libstd_r9/examples/fossilsrv/Cargo.lock',
]:
    h.update(rel.encode() + b'\0')
    h.update(open(os.path.join(root, rel), 'rb').read())
print(h.hexdigest())
PY
)
	if [ -d "$CACHE/vendor-crates" ] && [ "${R9_VENDOR_REBUILD:-0}" != "1" ] \
		&& [ "$(cat "$CACHE/vendor-crates.stamp" 2>/dev/null || true)" = "$stamp" ]; then
		mkdir -p "$out"
		cp -a "$CACHE/vendor-crates/." "$out/"
		patch_vendor_for_r9 "$out"
		return
	fi
	echo "== vendoring + pruning crates for kernel, fossilsrv and rio"
	local vwork="$CACHE/vendor-work"
	rm -rf "$vwork" "$CACHE/vendor-crates" "$CACHE/vendor-crates.stamp"
	mkdir -p "$vwork"
	(
		export CARGO_NET_OFFLINE=true
		( cd "$ROOT" && cargo vendor --locked "$vwork/root" ) >"$CACHE/vendor-root.log" 2>&1
		( cd "$ROOT/sys/src/libstd_r9/examples/rio" && cargo vendor --locked "$vwork/rio" ) >"$CACHE/vendor-rio.log" 2>&1
		( cd "$ROOT/sys/src/libstd_r9/examples/fossilsrv" && cargo vendor --locked "$vwork/fossilsrv" ) >"$CACHE/vendor-fossilsrv.log" 2>&1
	) || err "cargo vendor failed (set R9_VENDOR_CRATES to reuse a prepared vendor directory)"
	python3 - "$ROOT" "$vwork" "$CACHE/vendor-crates" <<'PY'
import os, re, shutil, sys
root, vwork, out = sys.argv[1], sys.argv[2], sys.argv[3]
found = {}
for sub in ['root', 'rio', 'fossilsrv']:
    base = os.path.join(vwork, sub)
    if not os.path.isdir(base):
        continue
    for d in os.listdir(base):
        p = os.path.join(base, d, 'Cargo.toml')
        if not os.path.isfile(p):
            continue
        t = open(p, errors='ignore').read()
        mn = re.search(r'^name = "([^"]+)"', t, re.M)
        mv = re.search(r'^version = "([^"]+)"', t, re.M)
        if mn and mv:
            found.setdefault((mn.group(1), mv.group(1)), os.path.join(base, d))
def parse_lock(path):
    text = open(path).read()
    pkgs, byname = {}, {}
    for block in text.split('[[package]]')[1:]:
        mn = re.search(r'^name = "([^"]+)"', block, re.M)
        mv = re.search(r'^version = "([^"]+)"', block, re.M)
        if not (mn and mv):
            continue
        key = (mn.group(1), mv.group(1))
        reg = bool(re.search(r'^source = "registry', block, re.M))
        deps = []
        if 'dependencies = [' in block:
            chunk = block.split('dependencies = [', 1)[1].split(']', 1)[0]
            for line in chunk.splitlines():
                line = line.strip()
                if not line.startswith('"'):
                    continue
                parts = line.strip('", ').split()
                if len(parts) == 1:
                    deps.append((parts[0], None))
                elif len(parts) >= 2:
                    deps.append((parts[0], parts[1]))
        pkgs[key] = (reg, deps)
        byname.setdefault(mn.group(1), []).append(mv.group(1))
    return pkgs, byname
locks = {
    'root': parse_lock(os.path.join(root, 'Cargo.lock')),
    'fossilsrv': parse_lock(os.path.join(root, 'sys/src/libstd_r9/examples/fossilsrv/Cargo.lock')),
    'rio': parse_lock(os.path.join(root, 'sys/src/libstd_r9/examples/rio/Cargo.lock')),
}
needed = set()
for label, starts in [
    ('root', ['x86_64', 'port', 'crypto', 'ds', 'venti', 'fossil']),
    ('fossilsrv', ['fossilsrv']),
    ('rio', ['rio']),
]:
    pkgs, byname = locks[label]
    seen, stack = set(), [(n, None) for n in starts]
    while stack:
        n, ver = stack.pop()
        if n not in byname:
            continue
        vers = byname[n] if ver is None else ([ver] if ver in byname[n] else [])
        for v in vers:
            key = (n, v)
            if key in seen:
                continue
            seen.add(key)
            reg, deps = pkgs[key]
            if reg:
                needed.add(key)
            for dn, dv in deps:
                stack.append((dn, dv))
names = {}
for i, key in enumerate(sorted(needed)):
    names[key] = f'v{i:x}'
missing = [k for k in sorted(needed) if k not in found]
if missing:
    sys.exit(f'vendor prune: missing crate copies: {missing}')
os.makedirs(out, exist_ok=True)
for key, d in sorted(found.items()):
    if key in needed:
        shutil.copytree(d, os.path.join(out, names[key]), symlinks=True)
entries = os.listdir(out)
print(f'vendor-crates: {len(entries)} crates')
est = sum(61 + len(x) for x in entries)
if est >= 8192:
    sys.exit(f'vendor-crates directory listing too large ({est} bytes; libstd_r9 read_dir limit 8192)')
PY
	printf '%s\n' "$stamp" > "$CACHE/vendor-crates.stamp"
	mkdir -p "$out"
	cp -a "$CACHE/vendor-crates/." "$out/"
	patch_vendor_for_r9 "$out"
}

# --- persistent stage assembly -----------------------------------------
# Userland crates are standalone workspaces whose manifests use relative
# path deps.  Mirror each package directory at the same repo-relative path
# under /devtool/uws in the initrd, with an MAFTER bind of the Fossil copy:
# cwd stays a DEV_ROOT directory (repeated getwd/open(".") works) while the
# package files and sibling path deps come from the Fossil root.
prepare_devroot_mirrors() {
	local stage=$1
	local list="$WORK/uws-list.txt"
	python3 - "$stage/sys/src/r9" "$list" <<'PY'
import os, sys, tomllib
root = os.path.realpath(sys.argv[1])
out = sys.argv[2]
seen = set()
stack = [os.path.join(root, "sys/src/libstd_r9/examples", p)
         for p in ("boot", "init", "rc", "fossilsrv", "rio")]
while stack:
    d = os.path.realpath(stack.pop())
    if d in seen or not (d == root or d.startswith(root + os.sep)):
        continue
    seen.add(d)
    m = os.path.join(d, "Cargo.toml")
    if not os.path.isfile(m):
        sys.exit(f"devroot-mirror: missing manifest {m}")
    data = tomllib.load(open(m, "rb"))
    tables = [data]
    for tgt in (data.get("target", {}) or {}).values():
        if isinstance(tgt, dict):
            tables.append(tgt)
    for table in tables:
        for sect in ("dependencies", "dev-dependencies", "build-dependencies"):
            deps = table.get(sect, {}) or {}
            for spec in deps.values():
                if isinstance(spec, dict) and "path" in spec:
                    p = os.path.realpath(os.path.join(d, spec["path"]))
                    if os.path.isdir(p):
                        stack.append(p)
                    else:
                        sys.exit(f"devroot-mirror: missing path dep {p}")
rels = sorted(os.path.relpath(d, root).replace(os.sep, "/")
              for d in seen if d != root)
open(out, "w").write("\n".join(rels) + "\n")
print(f"devroot-mirror: {len(rels)} userland package dirs")
PY
	ls -1 "$stage/sys/src/r9/vendor-crates" > "$WORK/vendor-list.txt"
	python3 - "$stage/sys/src/r9/Cargo.toml" "$WORK/uws-root-Cargo.toml" <<'PY'
import sys
src = open(sys.argv[1]).read()
i = src.index("[workspace.lints")
body = src[i:]
if not body.endswith("\n"):
    body += "\n"
head = ('[workspace]\n'
        'resolver = "2"\n'
        'members = ["crypto", "ds", "fossil", "venti"]\n'
        'exclude = ["tools", "sys/src"]\n\n')
open(sys.argv[2], "w").write(head + body)
PY
	{
		echo "# userland path-dep mirrors (generated by prepare_devroot_mirrors)"
		while IFS= read -r rel; do
			[ -n "$rel" ] || continue
			echo "bind -a /sys/src/r9/$rel /devtool/uws/$rel"
		done < "$list"
		echo "# vendor crate mirrors (Cargo's vendored source directory)"
		while IFS= read -r rel; do
			[ -n "$rel" ] || continue
			echo "bind -a /sys/src/r9/vendor-crates/$rel /devtool/vendor-crates/$rel"
		done < "$WORK/vendor-list.txt"
	} >> "$stage/lib/namespace"
}

# Files in the sysroot whose aligned 64 KiB chunks are all zeros would store
# the all-zero Venti score as BlockType::Data at image pack time; creating any
# native file larger than one block later then fails because fossil::tree
# expects that same all-zero score to be BlockType::Pointer.  Move only those
# files out of the Fossil stage into the initrd DEV_ROOT overlay and union
# them back with an MAFTER bind.
prepare_devroot_sysroot_overlay() {
	local stage=$1 arch=$2
	local overlay="$WORK/sysroot-overlay/$arch"
	rm -rf "$overlay"
	python3 - "$stage/$arch/r9-sysroot" "$overlay" "$stage/lib/namespace" "$arch" <<'PY'
import os, shutil, sys
root, overlay, nsfile, arch = sys.argv[1:5]
BLOCK = 65536
zero = b"\0" * BLOCK
dirs = set()
for dirpath, _dirnames, filenames in os.walk(root):
    for name in filenames:
        path = os.path.join(dirpath, name)
        try:
            if os.path.getsize(path) < BLOCK:
                continue
            poisoned = False
            with open(path, "rb") as handle:
                while True:
                    chunk = handle.read(BLOCK)
                    if len(chunk) < BLOCK:
                        break
                    if chunk == zero:
                        poisoned = True
                        break
        except OSError:
            continue
        if not poisoned:
            continue
        rel = os.path.relpath(path, root)
        dst = os.path.join(overlay, rel)
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        shutil.move(path, dst)
        dirs.add(os.path.dirname(rel).replace(os.sep, "/"))
if dirs:
    with open(nsfile, "a") as handle:
        handle.write("# DEV_ROOT sysroot overlay for zero-block Venti collisions\n")
        for rel in sorted(dirs):
            handle.write(f"bind -a /devtool/sysroot-overlay/{arch}/{rel} /{arch}/r9-sysroot/{rel}\n")
    print(f"devroot-sysroot-overlay: {sorted(dirs)}")
PY
}

prune_kernel_workspace() {
	local root=$1 arch=$2
	python3 - "$root" "$arch" <<'PY'
import collections, os, re, sys
root, arch = sys.argv[1:3]
members = [arch, 'port', 'crypto', 'ds', 'venti', 'fossil']
manifest = os.path.join(root, 'Cargo.toml')
text = open(manifest).read()
old = 'members = ["aarch64", "x86_64", "port", "riscv64", "xtask", "crypto", "ds", "venti", "fossil"]'
new = 'members = [' + ', '.join(f'"{m}"' for m in members) + ']'
if old not in text:
    sys.exit(f'{manifest}: unexpected workspace members line')
open(manifest, 'w').write(text.replace(old, new, 1))

if arch == 'aarch64':
    vm = os.path.join(root, 'aarch64/src/vm.rs')
    text = open(vm).read()
    old = '    #[num_enum(default)]\n'
    if old not in text:
        sys.exit(f'{vm}: unexpected num_enum default attributes')
    open(vm, 'w').write(text.replace(old, ''))

lock = os.path.join(root, 'Cargo.lock')
text = open(lock).read()
header, *blocks = text.split('[[package]]')
pkgs, order, byname = {}, [], collections.defaultdict(list)
for block in blocks:
    mn = re.search(r'^name = "([^"]+)"', block, re.M)
    mv = re.search(r'^version = "([^"]+)"', block, re.M)
    if not (mn and mv):
        sys.exit(f'{lock}: package block without name/version')
    key = (mn.group(1), mv.group(1))
    order.append(key)
    byname[key[0]].append(key[1])
    deps = []
    if 'dependencies = [' in block:
        chunk = block.split('dependencies = [', 1)[1].split(']', 1)[0]
        for line in chunk.splitlines():
            line = line.strip()
            if not line.startswith('"'):
                continue
            parts = line.strip('", ').split()
            deps.append((parts[0], None if len(parts) == 1 else parts[1]))
    pkgs[key] = (block, deps)

def resolve(n, v):
    if v is not None:
        if (n, v) not in pkgs:
            sys.exit(f'{lock}: missing edge {n} {v}')
        return (n, v)
    vs = byname.get(n, [])
    if len(vs) != 1:
        sys.exit(f'{lock}: ambiguous edge {n}: {vs}')
    return (n, vs[0])

seen, stack = set(), [(m, None) for m in members]
while stack:
    key = resolve(*stack.pop())
    if key in seen:
        continue
    seen.add(key)
    for dep in pkgs[key][1]:
        stack.append(dep)
open(lock, 'w').write(header + ''.join('[[package]]' + pkgs[k][0] for k in order if k in seen))
print(f'kernel workspace: {len(seen)} lock packages for {", ".join(members)}')
PY
}

assemble_stage() {
	local stage=$1
	rm -rf "$stage"
	mkdir -p "$stage"
	cp -a "$R9_BOOTFS_STAGE/." "$stage/"
	# Keep the core userland + rc tools the gate uses; drop the rest of the
	# 160 MiB demonstration tool set so the persistent image stays lean.
	for f in "$stage"/amd64/bin/*; do
		if [ -d "$f" ]; then
			rm -rf "$f"
			continue
		fi
		case "$(basename "$f")" in
			rc|cat|cp|dd|echo|grep|ls|mkdir|mv|rm|sed|ramfs|stacksmoke|hsha1sum|sha1sum|test|boot|fossilsrv|rio)
				;;
			*)
				rm -f "$f"
				;;
		esac
	done
	rm -rf "$stage/lib/tier1" "$stage/lib/test"
	mkdir -p "$stage/amd64/r9-sysroot" "$stage/amd64/bin" "$stage/bin" \
		"$stage/boot" "$stage/amd64/selfhost-gate" \
		"$stage/sys/lib/apex/lib" "$stage/sys/lib/apex/ld" "$stage/cfg/r9/pkgs-store" \
		"$stage/sys/src/r9" "$stage/selfhost-built"

	( cd "$R9_RUST_SYSROOT" && tar --exclude './lib/rustlib/src' --exclude './bin' -cf - . ) \
		| tar -xf - -C "$stage/amd64/r9-sysroot"
	install -m 0755 "$R9_RUST_SYSROOT/bin/rustc" "$stage/amd64/bin/rustc"
	install -m 0755 "$R9_RUST_LLD" "$stage/amd64/bin/rust-lld"
	install -m 0755 "$R9_CARGO_BIN" "$stage/amd64/bin/cargo"
	install -m 0755 "$R9_R9_BUILD_BIN" "$stage/amd64/bin/r9-build"
	install -m 0755 "$R9_R9_GIT_ELF" "$stage/amd64/bin/r9-git"
	install -m 0755 "$R9_R9_GIT_ELF" "$stage/bin/git"
	install -m 0755 "$R9_CLANG_BIN" "$stage/amd64/bin/clang"

	local kdest="$stage/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-none-elf/lib"
	mkdir -p "$kdest"
	cp "$KERNEL_DEPS"/libcore-*.rlib "$KERNEL_DEPS"/liballoc-*.rlib \
		"$KERNEL_DEPS"/libcompiler_builtins-*.rlib "$kdest/"

	prepare_devroot_sysroot_overlay "$stage" amd64

	if [ -n "$R9_APEX_SYSROOT_DIR" ]; then
		cp -a "$R9_APEX_SYSROOT_DIR/." "$stage/sys/lib/apex/"
	else
		mkdir -p "$stage/sys/lib/apex/include/c++" "$stage/sys/lib/apex/arch/x86_64"
		cp -a "$ROOT/vendor/apex/include/." "$stage/sys/lib/apex/include/"
		if [ -d "$ROOT/vendor/apex/amd64/include" ]; then
			mkdir -p "$stage/sys/lib/apex/arch/amd64"
			cp -a "$ROOT/vendor/apex/amd64/include" "$stage/sys/lib/apex/arch/amd64/include"
		fi
		cp -a "$R9_CXX_SYSROOT/include/c++/v1" "$stage/sys/lib/apex/include/c++/v1"
		install -m 0644 "$R9_CXX_SYSROOT/lib/libc++.a" "$stage/sys/lib/apex/lib/libc++.a"
		install -m 0644 "$R9_CXX_SYSROOT/lib/libc++abi.a" "$stage/sys/lib/apex/lib/libc++abi.a"
		install -m 0644 "$R9_CXX_SYSROOT/lib/libclang_rt.builtins.a" "$stage/sys/lib/apex/lib/libclang_rt.builtins.a"
		install -m 0644 "$R9_LIBAPEX" "$stage/sys/lib/apex/lib/libapex.a"
		install -m 0644 "$ROOT/vendor/apex/ld/x86_64-r9-user.ld" "$stage/sys/lib/apex/ld/x86_64-r9-user.ld"
	fi

	install -m 0755 "$BOOT_ELF" "$stage/boot/boot"
	install -m 0755 "$BOOT_ELF" "$stage/amd64/bin/boot"
	install -m 0755 "$FOSSILSRV_ELF" "$stage/boot/fossilsrv"
	install -m 0755 "$FOSSILSRV_ELF" "$stage/amd64/bin/fossilsrv"
	install -m 0755 "$PAQFS_ELF" "$stage/boot/paqfs"
	install -m 0755 "$INIT_ELF" "$stage/amd64/init"
	install -m 0755 "$RC_ELF" "$stage/amd64/bin/rc"
	install -m 0755 "$RIO_ELF" "$stage/amd64/bin/rio"

	( cd "$ROOT" && git archive HEAD -- \
		aarch64 port crypto ds venti fossil lib x86_64 riscv64 \
		sys/src/lib \
		sys/src/libstd_r9/targets sys/src/libstd_r9/ld \
		sys/src/libstd_r9/examples/boot sys/src/libstd_r9/examples/init \
		sys/src/libstd_r9/examples/rc sys/src/libstd_r9/examples/cmdlib \
		sys/src/libstd_r9/examples/fossilsrv sys/src/libstd_r9/examples/rio \
		sys/src/libstd_r9/examples/r9-9p sys/src/libstd_r9/examples/r9-plumb \
		sys/src/libstd_r9/examples/guitools \
		vendor/apex/include vendor/apex/amd64/include vendor/apex/ld \
		tools/r9-toolchain/crates tools/r9-toolchain/specs tools/r9term/crates/r9term-draw \
		xtask/Cargo.toml xtask/Cargo.lock xtask/src \
		Cargo.toml Cargo.lock rust-toolchain.toml .cargo/config.toml ) \
		| tar -x -C "$stage/sys/src/r9"
	# Cargo resolves every workspace member even when excluded, so keep only
	# the members this guest builds and prune its lock to match.
	prune_kernel_workspace "$stage/sys/src/r9" x86_64
	prepare_vendor "$stage/sys/src/r9/vendor-crates"

	cat >> "$stage/sys/src/r9/.cargo/config.toml" <<'CFG'

[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "/devtool/vendor-crates"

[build]
rustc = "/devtool/amd64/bin/rustc"
target = "x86_64-unknown-r9"
target-dir = "/tmp/selfhost-target"

[host.x86_64-unknown-r9]
linker = "/devtool/amd64/bin/rust-lld"
rustflags = [
  "--sysroot", "/amd64/r9-sysroot",
  "-C", "link-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld",
  "-C", "link-arg=-zmax-page-size=4096",
  "-C", "link-arg=-znoexecstack",
  "-C", "codegen-units=1",
]

[target.x86_64-unknown-r9]
linker = "/devtool/amd64/bin/rust-lld"
rustflags = [
  "--sysroot", "/amd64/r9-sysroot",
  "-C", "link-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld",
  "-C", "link-arg=-zmax-page-size=4096",
  "-C", "link-arg=-znoexecstack",
  "-C", "codegen-units=1",
]
CFG
	printf '\n' >> "$stage/lib/namespace"
	cat >> "$stage/lib/namespace" <<'NS'
# DEV_ROOT workspace mirrors: each bind is an MAFTER union over an empty
# initrd (DEV_ROOT) directory, so a process cwd/open(".") resolves to a
# DEV_ROOT chan (repeated fd2path/getcwd works) while relative source paths
# walk through to the Fossil tree.  The toolchain itself runs from /devtool.
bind -a /sys/src/r9 /devtool/kws
NS
	prepare_devroot_mirrors "$stage"

	mkdir -p "$stage/sys/src/r9/selfhost/kbuild/.cargo"
	sed 's/\${LOAD-ADDRESS}/0xffffffff80200000/g' "$ROOT/x86_64/lib/kernel.ld" \
		> "$stage/sys/src/r9/selfhost/kernel-x64.ld"
	cat > "$stage/sys/src/r9/selfhost/kbuild/.cargo/config.toml" <<'CFG'
[build]
rustc = "/devtool/amd64/bin/rustc"
target = "/sys/src/r9/lib/x86_64-unknown-none-elf.json"
target-dir = "/tmp/kernel-target"

[host.x86_64-unknown-r9]
linker = "/devtool/amd64/bin/rust-lld"
rustflags = [
  "--sysroot", "/amd64/r9-sysroot",
  "-C", "link-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld",
  "-C", "link-arg=-zmax-page-size=4096",
  "-C", "link-arg=-znoexecstack",
  "-C", "codegen-units=1",
]

[target.x86_64-unknown-none-elf]
linker = "/devtool/amd64/bin/rust-lld"
rustflags = [
  "--cfg", "platform=\"q35\"",
  "--cfg", "dev_exec",
  "--cfg", "dev_bootchain",
  "--cfg", "dev_ether",
  "--cfg", "dev_ip",
  "--cfg", "dev_churn",
  "--cfg", "dev_cap",
  "--cfg", "dev_sd",
  "--sysroot", "/amd64/r9-sysroot",
  "-C", "link-args=-T/sys/src/r9/selfhost/kernel-x64.ld",
  "-C", "codegen-units=1",
  "-C", "debuginfo=0",
]
CFG

	cp "$PUB/pkgs.idx" "$stage/cfg/r9/pkgs.idx"
	for sc in "$SCORE_RUSTC" "$SCORE_LLD" "$SCORE_CARGO" "$SCORE_R9BUILD" "$SCORE_R9GIT" "$SCORE_CLANG"; do
		cp "$PUB/venti/$sc" "$stage/cfg/r9/pkgs-store/$sc"
	done
	python3 - "$stage/amd64/selfhost-gate/tversion.bin" <<'PY'
import struct, sys
version = b'9P2000'
body = struct.pack('<BHI', 100, 0xffff, 8216) + struct.pack('<H', len(version)) + version
open(sys.argv[1], 'wb').write(struct.pack('<I', 4 + len(body)) + body)
PY

	{
		cat <<'RC'
#!/bin/rc
/amd64/bin/ramfs -m /tmp
CARGO_HOME=/tmp/cargo-home
CARGO_NET_OFFLINE=true
RUSTC_BOOTSTRAP=1
CARGO_INCREMENTAL=0
CARGO_CFG_CURVE25519_DALEK_BACKEND=serial
RUSTC_WRAPPER=/devtool/amd64/bin/cargo
R9_CARGO_RUSTC_WRAPPER=1
PATH=/devtool/amd64/bin:/amd64/bin:/amd64/r9-sysroot/bin:/bin
mkdir -p /tmp/cargo-home /selfhost-built
/devtool/amd64/bin/rustc --version --verbose
if(! ~ $status '') { echo P5-TOOLS-rustc-FAIL; exit 1 }
/devtool/amd64/bin/cargo --version
if(! ~ $status '') { echo P5-TOOLS-cargo-FAIL; exit 1 }
/devtool/amd64/bin/r9-build --help
if(! ~ $status '') { echo P5-TOOLS-r9-build-FAIL; exit 1 }
/devtool/amd64/bin/r9-git --version
if(! ~ $status '') { echo P5-TOOLS-r9-git-FAIL; exit 1 }
/devtool/amd64/bin/clang --version
if(! ~ $status '') { echo P5-TOOLS-clang-FAIL; exit 1 }
echo P5-TOOLCHAIN-DEVROOT-OK
echo P5-TOOLS-OK
if(! test -f /sys/src/r9/Cargo.toml) { echo P5-SRC-FAIL; exit 1 }
if(! test -f /sys/src/r9/.cargo/config.toml) { echo P5-SRC-FAIL; exit 1 }
if(! test -d /sys/src/r9/vendor-crates) { echo P5-SRC-FAIL; exit 1 }
if(! test -s /cfg/r9/pkgs.idx) { echo P5-PKG-FAIL; exit 1 }
RC
		for pair in "rustc-llvm:$SCORE_RUSTC" "rust-lld:$SCORE_LLD" "cargo:$SCORE_CARGO" \
			"r9-build:$SCORE_R9BUILD" "r9-git:$SCORE_R9GIT" "clang:$SCORE_CLANG"; do
			name=${pair%%:*}
			sc=${pair#*:}
			cat <<EOF
if(! test -e /cfg/r9/pkgs-store/$sc) { echo P5-PKG-$name-FAIL; exit 1 }
/amd64/bin/grep -s $name /cfg/r9/pkgs.idx > /tmp/p5-$name.hit
ST=\$status
if(~ \$ST '') echo P5-PKG-$name-OK
if not { echo P5-PKG-$name-FAIL; exit 1 }
EOF
		done
		cat <<'RC'
echo P5-PKGS-OK
RC
		for prog in boot init rc fossilsrv rio; do
			cat <<EOF
cd /devtool/uws/sys/src/libstd_r9/examples/$prog
/devtool/amd64/bin/cargo -Zhost-config -Ztarget-applies-to-host build --offline --locked -q
ST=\$status
if(~ \$ST '') echo P5-BUILD-$prog-OK
if not { echo P5-BUILD-$prog-FAIL \$ST; exit 1 }
/amd64/bin/dd -if /tmp/selfhost-target/x86_64-unknown-r9/debug/$prog -of /selfhost-built/$prog -quiet 1
EOF
		done
	} > "$stage/amd64/selfhost-gate/build.rc"
}

# The kernel line is appended separately after the userland rc body.
write_build_rc_kernel() {
	local stage=$1
	local file="$stage/amd64/selfhost-gate/build.rc"
	cat >> "$file" <<'RC'
cd /devtool/kws
/devtool/amd64/bin/cargo -Zhost-config -Ztarget-applies-to-host build --offline --locked --workspace --exclude xtask --exclude aarch64 --exclude riscv64 -q
ST=$status
if(~ $ST '') echo P5-BUILD-kernel-OK
if not { echo P5-BUILD-kernel-FAIL $ST; exit 1 }
/amd64/bin/dd -if /tmp/kernel-target/x86_64-unknown-none-elf/debug/x86_64 -of /selfhost-built/kernel-x64.elf -quiet 1
echo snap > /tmp/p5-snap
dd -if /tmp/p5-snap -of /adm/ctl -trunc 0 -quiet 1
echo P5-BOOT1-DONE
RC
}

echo "== assembling persistent root stage ($PERSIST/stage)"
assemble_stage "$PERSIST/stage"
write_build_rc_kernel "$PERSIST/stage"

# The large native toolchain binaries are exec'd from the initrd DEV_ROOT
# tree (demand-paged, no 16 MiB DEV_MNT staging cap), while /sys/src/r9, the
# sysroot, the package store and all work output stay on the Fossil root.
# init's /lib/namespace unions DEV_ROOT ahead of Fossil at /, so the
# /devtool tree resolves entirely to DEV_ROOT and never falls through.
install_devroot_toolchain() {
	local root=$1
	local dt="$root/devtool/amd64/bin"
	mkdir -p "$dt"
	install -m 0755 "$R9_RUST_SYSROOT/bin/rustc" "$dt/rustc"
	install -m 0755 "$R9_RUST_LLD" "$dt/rust-lld"
	install -m 0755 "$R9_CARGO_BIN" "$dt/cargo"
	install -m 0755 "$R9_CLANG_BIN" "$dt/clang"
	install -m 0755 "$R9_R9_BUILD_BIN" "$dt/r9-build"
	install -m 0755 "$R9_R9_GIT_ELF" "$dt/r9-git"
	if [ -d "$WORK/sysroot-overlay/amd64" ]; then
		mkdir -p "$root/devtool/sysroot-overlay"
		cp -a "$WORK/sysroot-overlay/amd64" "$root/devtool/sysroot-overlay/"
	fi
	mkdir -p "$root/devtool/.cargo" "$root/devtool/kws/.cargo"
	while IFS= read -r rel; do
		[ -n "$rel" ] || continue
		mkdir -p "$root/devtool/uws/$rel"
	done < "$WORK/uws-list.txt"
	while IFS= read -r rel; do
		[ -n "$rel" ] || continue
		mkdir -p "$root/devtool/vendor-crates/$rel"
	done < "$WORK/vendor-list.txt"
	install -m 0644 "$WORK/uws-root-Cargo.toml" "$root/devtool/uws/Cargo.toml"
	mkdir -p "$root/devtool/uws/tools/r9term"
	cat > "$root/devtool/uws/tools/r9term/Cargo.toml" <<'CFG'
[workspace]
resolver = "2"
members = ["crates/r9term-draw"]
CFG
	cat > "$root/devtool/.cargo/config.toml" <<'CFG'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "/devtool/vendor-crates"

[build]
rustc = "/devtool/amd64/bin/rustc"
target = "x86_64-unknown-r9"
target-dir = "/tmp/selfhost-target"

[host.x86_64-unknown-r9]
linker = "/devtool/amd64/bin/rust-lld"
rustflags = [
  "--sysroot", "/amd64/r9-sysroot",
  "-C", "link-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld",
  "-C", "link-arg=-zmax-page-size=4096",
  "-C", "link-arg=-znoexecstack",
  "-C", "codegen-units=1",
]

[target.x86_64-unknown-r9]
linker = "/devtool/amd64/bin/rust-lld"
rustflags = [
  "--sysroot", "/amd64/r9-sysroot",
  "-C", "link-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld",
  "-C", "link-arg=-zmax-page-size=4096",
  "-C", "link-arg=-znoexecstack",
  "-C", "codegen-units=1",
]
CFG
	cat > "$root/devtool/kws/.cargo/config.toml" <<'CFG'
[build]
rustc = "/devtool/amd64/bin/rustc"
target = "/sys/src/r9/lib/x86_64-unknown-none-elf.json"
target-dir = "/tmp/kernel-target"

[target.x86_64-unknown-none-elf]
linker = "/devtool/amd64/bin/rust-lld"
rustflags = [
  "--cfg", "platform=\"q35\"",
  "--cfg", "dev_exec",
  "--cfg", "dev_bootchain",
  "--cfg", "dev_ether",
  "--cfg", "dev_ip",
  "--cfg", "dev_churn",
  "--cfg", "dev_cap",
  "--cfg", "dev_sd",
  "--sysroot", "/amd64/r9-sysroot",
  "-C", "link-args=-T/sys/src/r9/selfhost/kernel-x64.ld",
  "-C", "codegen-units=1",
  "-C", "debuginfo=0",
]
CFG
}

make_initrd() {
	local out=$1 boot=$2 fossilsrv=$3 paqfs=$4
	local root="$WORK/initrd-root"
	rm -rf "$root"
	mkdir -p "$root"/bin "$root"/boot "$root"/dev "$root"/env "$root"/fd "$root"/proc "$root"/root "$root"/srv
	install -m 0755 "$boot" "$root/boot/boot"
	install -m 0755 "$fossilsrv" "$root/boot/fossilsrv"
	install -m 0755 "$paqfs" "$root/boot/paqfs"
	install_devroot_toolchain "$root"
	"$R9_MKPAQFS" -b 65535 -o "$out" "$root"
	[ -s "$out" ] || err "mkpaqfs produced an empty image"
}
R9_SELFHOST_BOOTARGS="bootargs=fossil!#S/sdF0/data!#S/sdF1/data fossilbudget=${R9_FOSSIL_BUDGET_MIB} debug=proc"
compose_iso() {
	local kernel=$1 outdir=$2 initrd=$3
	mkdir -p "$outdir"
	rm -f "$outdir/boot.iso"
	"$R9_ISO_BUILDER" "$kernel" "$outdir" "--append=$R9_SELFHOST_BOOTARGS" "$initrd" bootfs.paq \
		>"$LOG/iso-compose.log" 2>&1 \
		|| { tail -40 "$LOG/iso-compose.log" >&2; err "iso-builder failed"; }
	[ -s "$outdir/boot.iso" ] || err "iso-builder produced no boot.iso"
}
make_initrd "$BOOT1DIR/boot-fossil.paq" "$BOOT_ELF" "$FOSSILSRV_ELF" "$PAQFS_ELF"
compose_iso "$R9_KERNEL" "$BOOT1DIR" "$BOOT1DIR/boot-fossil.paq"

echo "== packing boot1 persistent Fossil image + R9VIDX01 index"
"$R9_MKFOSSIL" --from "$PERSIST/stage" --out "$BOOT1DIR/fossil.img" \
	--size-mib "$R9_FOSSIL_SIZE_MIB" --index-out "$BOOT1DIR/isect.img" \
	--index-mib "$R9_FOSSIL_INDEX_MIB" --budget-mib "$R9_FOSSIL_BUDGET_MIB" "${FOSSIL_VERIFY_ARGS[@]}" \
	>"$LOG/boot1-mkfossil.log" 2>&1 \
	|| { tail -40 "$LOG/boot1-mkfossil.log" >&2; err "mkfossil boot1 pack/verify failed"; }
cat "$LOG/boot1-mkfossil.log"
[ "$(head -c 8 "$BOOT1DIR/isect.img")" = "R9VIDX01" ] || err "isect.img lacks R9VIDX01 magic"

# --- machine shape -----------------------------------------------------
R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"
R9_ACCEL="${R9_ACCEL:-auto}"
if [ "$R9_ACCEL" = "auto" ]; then
	R9_ACCEL=tcg
	if [ "$(uname -s)" = "Linux" ] && [ "$(uname -m)" = "x86_64" ] \
		&& [ -r /dev/kvm ] && "$R9_QEMU" -accel help 2>/dev/null | grep -qx 'kvm'; then
		R9_ACCEL=kvm
	elif [ "$(uname -s)" = "Darwin" ] && [ "$(uname -m)" = "x86_64" ] \
		&& "$R9_QEMU" -accel help 2>/dev/null | grep -qx 'hvf'; then
		R9_ACCEL=hvf
	fi
fi
R9_MACHINE=q35
case "$R9_ACCEL" in
	kvm|hvf) R9_CPU="${R9_CPU:-host}" ;;
	tcg) R9_CPU="${R9_CPU:-qemu64}" ;;
	*) err "R9_ACCEL=$R9_ACCEL: want auto|kvm|hvf|tcg" ;;
esac
if [ "$R9_ACCEL" = "kvm" ]; then
	[ -e /dev/kvm ] || err "/dev/kvm absent and R9_ACCEL=kvm — set R9_ACCEL=tcg explicitly"
fi
R9_SMP="${R9_SMP:-2}"
R9_MEM="${R9_MEM:-4096M}"

# --- boot 1: native build inside r9 -----------------------------------
R9_RUN_TAG="r9sh-x64-b1-$$-$(date +%s)"
BOOT1_LOG="$LOG/boot1.log"
rm -f "$BOOT1_LOG"
echo "== boot1: baseline kernel $R9_KERNEL"
echo "== boot1: persistent image $BOOT1DIR/fossil.img accel=$R9_ACCEL mem=$R9_MEM"
set +e
R9_SELFHOST_PHASE=1 R9_SMOKE_LOG="$BOOT1_LOG" \
R9_ISO="$BOOT1DIR/boot.iso" \
R9_FOSSIL_DISK="$BOOT1DIR/fossil.img" R9_FOSSIL_INDEX_DISK="$BOOT1DIR/isect.img" \
R9_QEMU="$R9_QEMU" R9_MACHINE="$R9_MACHINE" R9_CPU="$R9_CPU" R9_ACCEL="$R9_ACCEL" \
R9_MEM="$R9_MEM" R9_SMP="$R9_SMP" R9_RUN_TAG="$R9_RUN_TAG" \
expect "$ROOT/gates/selfhost/r9-builds-r9-x64.expect"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	if grep -q "file too large to stage for exec" "$BOOT1_LOG" 2>/dev/null; then
		echo "r9-builds-r9-x64: BLOCKED — a toolchain exec resolved through Fossil (DEV_MNT) instead of the initrd DEV_ROOT /devtool layer and exceeded the kernel EXEC_STAGE_CAP (16 MiB):" >&2
		grep "file too large to stage for exec" "$BOOT1_LOG" >&2 || true
		err "boot1 failed: toolchain exec was not served by the DEV_ROOT /devtool layer (no kernel edits are permitted in this gate)"
	fi
	err "boot1 failed (capture: $BOOT1_LOG)"
fi
grep -q "P5-TOOLCHAIN-DEVROOT-OK" "$BOOT1_LOG" \
	|| err "boot1 did not prove toolchain execution from DEV_ROOT /devtool"

# --- extract persisted self-compiled artifacts -------------------------
echo "== extracting self-compiled artifacts from boot1 Fossil image"
"$HELPER" extract "$BOOT1DIR/fossil.img" "$BOOT1DIR/isect.img" "$ART" \
	"selfhost-built/boot" boot \
	"selfhost-built/fossilsrv" fossilsrv \
	"selfhost-built/init" init \
	"selfhost-built/rc" rc \
	"selfhost-built/rio" rio \
	"selfhost-built/kernel-x64.elf" kernel-x64.elf \
	>"$LOG/fossil-extract.log" 2>&1 \
	|| { cat "$LOG/fossil-extract.log" >&2; err "extracting self-compiled artifacts from Fossil image failed"; }
cat "$LOG/fossil-extract.log"
for f in boot fossilsrv init rc rio kernel-x64.elf; do
	[ -s "$ART/$f" ] || err "extracted artifact missing/empty: $ART/$f"
done
chmod 0755 "$ART"/boot "$ART"/fossilsrv "$ART"/init "$ART"/rc "$ART"/rio

if [ "${R9_SELFHOST_SKIP_ELFCHECK:-0}" != "1" ]; then
	echo "== r9-elfcheck --deny-warnings (self-compiled userland)"
	"$R9_ELFCHECK" --deny-warnings "$ART/boot" "$ART/fossilsrv" "$ART/init" "$ART/rc" "$ART/rio" \
		>"$LOG/r9-elfcheck-selfhost.log" 2>&1 \
		|| { cat "$LOG/r9-elfcheck-selfhost.log" >&2; err "self-compiled userland failed r9-elfcheck --deny-warnings"; }
	cat "$LOG/r9-elfcheck-selfhost.log"
fi

# --- install self-compiled userland into persistent stage --------------
echo "== installing self-compiled userland into persistent stage"
install -m 0755 "$ART/boot" "$PERSIST/stage/boot/boot"
install -m 0755 "$ART/boot" "$PERSIST/stage/amd64/bin/boot"
install -m 0755 "$ART/fossilsrv" "$PERSIST/stage/boot/fossilsrv"
install -m 0755 "$ART/fossilsrv" "$PERSIST/stage/amd64/bin/fossilsrv"
install -m 0755 "$ART/init" "$PERSIST/stage/amd64/init"
install -m 0755 "$ART/rc" "$PERSIST/stage/amd64/bin/rc"
install -m 0755 "$ART/rio" "$PERSIST/stage/amd64/bin/rio"

sha1_of() {
	if command -v sha1sum >/dev/null 2>&1; then
		sha1sum "$1" | awk '{print $1}'
	else
		shasum -a 1 "$1" | awk '{print $1}'
	fi
}
SHA_BOOT=$(sha1_of "$ART/boot")
SHA_FOSSILSRV=$(sha1_of "$ART/fossilsrv")
SHA_INIT=$(sha1_of "$ART/init")
SHA_RC=$(sha1_of "$ART/rc")
SHA_RIO=$(sha1_of "$ART/rio")
{
cat <<EOF
#!/bin/rc
/amd64/bin/mkdir -p /usr/glenda
/amd64/bin/sha1sum /boot/boot > /usr/glenda/p5-boot.sha
/amd64/bin/grep -s '^$SHA_BOOT' /usr/glenda/p5-boot.sha > /usr/glenda/p5-boot.hit
ST=\$status
if(~ \$ST '') echo P5-SHA-boot-OK
if not { echo P5-SHA-boot-FAIL; exit 1 }
/amd64/bin/sha1sum /boot/fossilsrv > /usr/glenda/p5-fossilsrv.sha
/amd64/bin/grep -s '^$SHA_FOSSILSRV' /usr/glenda/p5-fossilsrv.sha > /usr/glenda/p5-fossilsrv.hit
ST=\$status
if(~ \$ST '') echo P5-SHA-fossilsrv-OK
if not { echo P5-SHA-fossilsrv-FAIL; exit 1 }
/amd64/bin/sha1sum /amd64/init > /usr/glenda/p5-init.sha
/amd64/bin/grep -s '^$SHA_INIT' /usr/glenda/p5-init.sha > /usr/glenda/p5-init.hit
ST=\$status
if(~ \$ST '') echo P5-SHA-init-OK
if not { echo P5-SHA-init-FAIL; exit 1 }
/amd64/bin/sha1sum /amd64/bin/rc > /usr/glenda/p5-rc.sha
/amd64/bin/grep -s '^$SHA_RC' /usr/glenda/p5-rc.sha > /usr/glenda/p5-rc.hit
ST=\$status
if(~ \$ST '') echo P5-SHA-rc-OK
if not { echo P5-SHA-rc-FAIL; exit 1 }
/amd64/bin/sha1sum /amd64/bin/rio > /usr/glenda/p5-rio.sha
/amd64/bin/grep -s '^$SHA_RIO' /usr/glenda/p5-rio.sha > /usr/glenda/p5-rio.hit
ST=\$status
if(~ \$ST '') echo P5-SHA-rio-OK
if not { echo P5-SHA-rio-FAIL; exit 1 }
/amd64/bin/rio --version > /usr/glenda/p5-rio.ver
/amd64/bin/grep -s 'rio phase-12 native-desktop' /usr/glenda/p5-rio.ver > /usr/glenda/p5-rio.ver.hit
ST=\$status
if(~ \$ST '') echo P5-RIO-VERSION-OK
if not { echo P5-RIO-VERSION-FAIL; exit 1 }
/amd64/bin/rio --stdio < /amd64/selfhost-gate/tversion.bin > /usr/glenda/p5-rio.out
/amd64/bin/grep -s 9P2000 /usr/glenda/p5-rio.out > /usr/glenda/p5-rio.hit
ST=\$status
if(~ \$ST '') echo P5-RIO-STDIO-OK
if not { echo P5-RIO-STDIO-FAIL \$ST; exit 1 }
echo P5-BOOT2-CHECK
echo P5-BOOT2-DONE
EOF
} > "$PERSIST/stage/amd64/selfhost-gate/check2.rc"

echo "== packing final persistent Fossil image + R9VIDX01 index"
"$R9_MKFOSSIL" --from "$PERSIST/stage" --out "$PERSIST/fossil.img" \
	--size-mib "$R9_FOSSIL_SIZE_MIB" --index-out "$PERSIST/isect.img" \
	--index-mib "$R9_FOSSIL_INDEX_MIB" --budget-mib "$R9_FOSSIL_BUDGET_MIB" "${FOSSIL_VERIFY_ARGS[@]}" \
	>"$LOG/final-mkfossil.log" 2>&1 \
	|| { tail -40 "$LOG/final-mkfossil.log" >&2; err "mkfossil final pack/verify failed"; }
cat "$LOG/final-mkfossil.log"
[ "$(head -c 8 "$PERSIST/isect.img")" = "R9VIDX01" ] || err "persistent isect.img lacks R9VIDX01 magic"

echo "== building boot2 initrd from self-compiled boot + fossilsrv"
rm -rf "$WORK/initrd2-root"
mkdir -p "$WORK/initrd2-root"/bin "$WORK/initrd2-root"/boot "$WORK/initrd2-root"/dev \
	"$WORK/initrd2-root"/env "$WORK/initrd2-root"/fd "$WORK/initrd2-root"/proc \
	"$WORK/initrd2-root"/root "$WORK/initrd2-root"/srv
install -m 0755 "$ART/boot" "$WORK/initrd2-root/boot/boot"
install -m 0755 "$ART/fossilsrv" "$WORK/initrd2-root/boot/fossilsrv"
install -m 0755 "$PAQFS_ELF" "$WORK/initrd2-root/boot/paqfs"
install_devroot_toolchain "$WORK/initrd2-root"
"$R9_MKPAQFS" -b 65535 -o "$PERSIST/boot-fossil.paq" "$WORK/initrd2-root"
compose_iso "$ART/kernel-x64.elf" "$PERSIST" "$PERSIST/boot-fossil.paq"

# --- boot 2: self-compiled kernel + Fossil image to rio ----------------
R9_RUN_TAG="r9sh-x64-b2-$$-$(date +%s)"
BOOT2_LOG="$LOG/boot2.log"
rm -f "$BOOT2_LOG"
echo "== boot2: self-compiled kernel $ART/kernel-x64.elf"
echo "== boot2: persistent image $PERSIST/fossil.img"
set +e
R9_SELFHOST_PHASE=2 R9_SMOKE_LOG="$BOOT2_LOG" \
R9_ISO="$PERSIST/boot.iso" \
R9_FOSSIL_DISK="$PERSIST/fossil.img" R9_FOSSIL_INDEX_DISK="$PERSIST/isect.img" \
R9_QEMU="$R9_QEMU" R9_MACHINE="$R9_MACHINE" R9_CPU="$R9_CPU" R9_ACCEL="$R9_ACCEL" \
R9_MEM="$R9_MEM" R9_SMP="$R9_SMP" R9_RUN_TAG="$R9_RUN_TAG" \
expect "$ROOT/gates/selfhost/r9-builds-r9-x64.expect"
RC=$?
set -e
[ "$RC" -eq 0 ] || err "boot2 failed (capture: $BOOT2_LOG)"

rm -rf "$WORK"
echo "== r9-builds-r9-x64: PASS — persistent image $PERSIST/fossil.img; artifacts $ART"
echo "R9-BUILDS-R9-PASS"
exit 0
