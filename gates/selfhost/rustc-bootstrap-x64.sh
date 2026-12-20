#!/usr/bin/env bash
# gates/selfhost/rustc-bootstrap-x64.sh — Stage P5 / SELF-06 Part 2:
# true compiler bootstrap on the persistent Fossil r9 image (C2 layout).
#
# Stage-1 is the native r9 rustc (LLVM + cranelift static backends) from
# build_stage0_rustc_llvm.sh.  On the persistent Fossil root used by
# gates/selfhost/r9-builds-r9-x64.sh this gate:
#   1. stages the pinned rust-lang/rust source, its vendored crate closure
#      and the r9 static libLLVM*.a archives + headers on the C2 stage copy;
#   2. boots r9, proves Stage-1 LLVM compiles and runs rhello, compiles a
#      real rustc compiler crate (rustc_graphviz), and builds Stage-2 rustc
#      (cargo workspace compiler/rustc, --features llvm) natively inside r9;
#   3. extracts Stage-2 rustc, runs r9-elfcheck --deny-warnings, verifies
#      both static backends, boots it from DEV_ROOT, runs it to compile
#      rhello and the x86_64 kernel, and compares Stage-1/Stage-2 rhello
#      output hashes.
#
# Practical non-kernel mitigations attempted here (see the live blocker
# notes in the C3 report):
#   * one compiler build per boot, serial cargo (--jobs 1) and -smp 1;
#   * LLVM backend for the bootstrap build (after the SELF-06 kernel
#     shared-segment/promotion/exec fixes), -Zthreads=1,
#     -Zno-parallel-backend, -Ccodegen-units=1, -Cdebuginfo=0 and
#     RUST_MIN_STACK=2097152 to keep rustc thread stacks/allocations small;
#   * cargo -Zhost-config/-Ztarget-applies-to-host so host build scripts get
#     the r9 sysroot and mitigation rustflags;
#   * direct cargo/rustc invocations instead of nested RUSTC_WRAPPER chains
#     where possible (the rlib writer workaround still uses the native cargo
#     R9_CARGO_RUSTC_WRAPPER mode);
#   * slim rust workspace lock closure, pruned vendor tree, manifest
#     normalization and empty vendor .cargo-checksum file lists (avoids r9's
#     1024-slot error-table overflow during Cargo resolution/verification);
#   * a precreate prepass that materializes dummy outputs, dep-info and
#     fingerprint files so fingerprint preparation does not intern a unique
#     path error per rustc unit;
#   * per-crate DEV_ROOT vendor mirror dirs/MAFTER binds (repeated getcwd and
#     relative opens work from package cwd; avoids open-fid walk failures);
#   * host linker rust-lld (ordinary build scripts) versus target r9-link
#     (LLVM entry/alloc/APEX layout for the Stage-2 rustc binary).
# The SELF-06 kernel fixes resolve the shared-segment 2 MiB promotion stale
# mapping, rfork mapping_log overlap, MAX_ATTACHED/exec staging caps and
# wedgedbg false-fire blockers; this gate still fails closed on any kernel
# fault or missing Stage-2 marker and never fakes GREEN.
#
# Everything is written under R9_GATE_OUT (default
# target/gates/selfhost-p5/rustc-bootstrap-x64); the C2 persistent stage,
# boot1 initrd and baseline ELFs are read-only inputs.
#
# Env:
#   R9_GATE_OUT             default target/gates/selfhost-p5/rustc-bootstrap-x64
#   R9_C2_SELFHOST_DIR      default target/gates/selfhost-p5/r9-builds-r9-x64
#   R9_C2_STAGE             default $R9_C2_SELFHOST_DIR/persistent/stage
#   R9_BOOT_INITRD          default $R9_C2_SELFHOST_DIR/boot1/boot-fossil.paq
#   R9_RUST_SYSROOT         native x86_64 rustc-llvm sysroot
#   R9_RUST_LLD             native x86_64 rust-lld
#   R9_CARGO_BIN            native x86_64 cargo
#   R9_R9_BUILD_BIN         native x86_64 r9-build
#   R9_CLANG_BIN            native x86_64 clang
#   R9_CLANGXX_BIN          native x86_64 clang++ (default sibling)
#   R9_STAGE0_TARGET_DIR    pinned P3 artifacts root
#                           (default /Users/neilskinner/code/wt-sh-p3-llvm/target)
#   R9_STAGE0_SRC_CACHE     pinned rust + llvm-project source cache
#   R9_RUST_SRC             pinned rust-lang/rust checkout
#   R9_RUST_VENDOR          optional prebuilt vendor directory for the Cargo.lock
#   R9_FOSSIL_SIZE_MIB      default 12288; R9_FOSSIL_INDEX_MIB default 32; R9_FOSSIL_BUDGET_MIB default 384
#   R9_QEMU R9_ACCEL R9_SMP (default 1) R9_MEM (default 16384M)
#   R9_BOOTSTRAP_TIMEOUT    expect timeout seconds (default 10800)
#
# usage: nix develop -c gates/selfhost/rustc-bootstrap-x64.sh
# exit 0 on all-pass; 1 on a blocked/failed stage; 2 on setup.

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "rustc-bootstrap-x64: $*" >&2; exit 2; }

if [ "${R9_BOOTSTRAP_X64_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-x86_64 fdtput expect cargo python3; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 \
			|| err "qemu/fdtput/expect/cargo/python3 missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_BOOTSTRAP_X64_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/selfhost-p5/rustc-bootstrap-x64}"
mkdir -p "$R9_GATE_OUT"
R9_GATE_OUT=$(CDPATH= cd -- "$R9_GATE_OUT" && pwd)
LOG="$R9_GATE_OUT"
WORK="$R9_GATE_OUT/work"
ART="$R9_GATE_OUT/artifacts"
CACHE="$R9_GATE_OUT/cache"
mkdir -p "$LOG" "$CACHE"
rm -rf "$WORK" "$ART"
mkdir -p "$WORK" "$ART"

R9_RUST_SYSROOT="${R9_RUST_SYSROOT:-$ROOT/target/stage0-rustc-llvm/x86_64/sysroot}"
[ -x "$R9_RUST_SYSROOT/bin/rustc" ] || err "rustc-llvm sysroot binary missing: $R9_RUST_SYSROOT/bin/rustc"
R9_RUST_LLD="${R9_RUST_LLD:-$ROOT/target/stage0-lld/x86_64/sysroot/lib/rustlib/x86_64-unknown-r9/bin/rust-lld}"
if [ ! -f "$R9_RUST_LLD" ] && [ -f "$R9_RUST_SYSROOT/lib/rustlib/x86_64-unknown-r9/bin/rust-lld" ]; then
	R9_RUST_LLD="$R9_RUST_SYSROOT/lib/rustlib/x86_64-unknown-r9/bin/rust-lld"
fi
[ -f "$R9_RUST_LLD" ] || err "native x86_64 rust-lld missing at $R9_RUST_LLD"
R9_CARGO_BIN="${R9_CARGO_BIN:-$ROOT/target/stage0-cargo/x86_64/bin/cargo}"
[ -x "$R9_CARGO_BIN" ] || err "native x86_64 cargo missing at $R9_CARGO_BIN"
R9_R9_BUILD_BIN="${R9_R9_BUILD_BIN:-$ROOT/target/gates/selfhost-p2b/artifacts/x86_64/r9-build}"
[ -x "$R9_R9_BUILD_BIN" ] || err "native x86_64 r9-build missing at $R9_R9_BUILD_BIN"
R9_CLANG_BIN="${R9_CLANG_BIN:-$ROOT/target/stage0-llvm-clang/x86_64/bin/clang}"
if [ ! -x "$R9_CLANG_BIN" ]; then
	R9_CLANG_BIN="/Users/neilskinner/code/wt-sh-p3-llvm/target/stage0-llvm-clang/x86_64/bin/clang"
fi
[ -x "$R9_CLANG_BIN" ] || err "native x86_64 clang missing at $R9_CLANG_BIN"
if [ -z "${R9_CLANGXX_BIN:-}" ]; then
	R9_CLANGXX_BIN="$(dirname "$R9_CLANG_BIN")/clang++"
	if [ ! -x "$R9_CLANGXX_BIN" ]; then
		R9_CLANGXX_BIN="/Users/neilskinner/code/wt-sh-p3-llvm/target/stage0-llvm-clang/x86_64/bin/clang++"
	fi
fi
[ -x "$R9_CLANGXX_BIN" ] || err "native x86_64 clang++ missing at $R9_CLANGXX_BIN"
R9_R9_GIT_ELF="${R9_R9_GIT_ELF:-$ROOT/target/std/x86_64/r9-git.elf}"
[ -s "$R9_R9_GIT_ELF" ] || err "native x86_64 r9-git ELF missing at $R9_R9_GIT_ELF"

R9_ELFCHECK="${R9_ELFCHECK:-$ROOT/tools/r9-toolchain/crates/r9-elfcheck/target/debug/r9-elfcheck}"
if [ ! -x "$R9_ELFCHECK" ]; then
	cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml" \
		>"$LOG/elfcheck-build.log" 2>&1 || err "building r9-elfcheck failed"
fi
[ -x "$R9_ELFCHECK" ] || err "R9_ELFCHECK=$R9_ELFCHECK is not executable"

echo "== r9-elfcheck --deny-warnings (Stage-1 native x86_64 toolchain)"
"$R9_ELFCHECK" --deny-warnings \
	"$R9_RUST_SYSROOT/bin/rustc" "$R9_RUST_LLD" "$R9_CARGO_BIN" \
	"$R9_R9_BUILD_BIN" "$R9_CLANG_BIN" "$R9_CLANGXX_BIN" "$R9_R9_GIT_ELF" \
	>"$LOG/r9-elfcheck-stage1.log" 2>&1 \
	|| { cat "$LOG/r9-elfcheck-stage1.log" >&2; err "Stage-1 native toolchain ELF check failed"; }
cat "$LOG/r9-elfcheck-stage1.log"

# --- venue: the q35 GRUB-ISO channel is x86_64-linux only --------------
if [ "$(uname -s)" != "Linux" ] || [ "$(uname -m)" != "x86_64" ]; then
	echo "GATE-VENUE not-linux — the q35 channel needs an x86_64-linux host (grub-mkrescue i386-pc); rustc-bootstrap x86_64 ELF check passed, live leg skipped"
	exit 0
fi

R9_C2_DIR="${R9_C2_SELFHOST_DIR:-$ROOT/target/gates/selfhost-p5/r9-builds-r9-x64}"
R9_C2_STAGE="${R9_C2_STAGE:-$R9_C2_DIR/persistent/stage}"
[ -d "$R9_C2_STAGE/sys/src/r9" ] || err "C2 persistent stage missing at $R9_C2_STAGE (run gates/selfhost/r9-builds-r9-x64.sh first or set R9_C2_STAGE)"

R9_STAGE0_TARGET_DIR="${R9_STAGE0_TARGET_DIR:-/Users/neilskinner/code/wt-sh-p3-llvm/target}"
R9_STAGE0_SRC_CACHE="${R9_STAGE0_SRC_CACHE:-$R9_STAGE0_TARGET_DIR/stage0-src}"
R9_RUST_SRC="${R9_RUST_SRC:-$R9_STAGE0_SRC_CACHE/rust}"
[ -f "$R9_RUST_SRC/Cargo.lock" ] || err "pinned rust source missing at $R9_RUST_SRC (set R9_STAGE0_SRC_CACHE or R9_RUST_SRC)"
R9_LLVM_CLANG_OUT="${R9_LLVM_CLANG_OUT:-$R9_STAGE0_TARGET_DIR/stage0-llvm-clang/x86_64}"
[ -f "$R9_LLVM_CLANG_OUT/lib/libLLVMCore.a" ] || err "r9 libLLVM*.a archives missing under $R9_LLVM_CLANG_OUT/lib"
[ -d "$R9_LLVM_CLANG_OUT/llvm/include" ] || err "r9 LLVM generated headers missing at $R9_LLVM_CLANG_OUT/llvm/include"
R9_LLVM_SRC="${R9_LLVM_SRC:-$R9_STAGE0_SRC_CACHE/llvm-project}"
[ -d "$R9_LLVM_SRC/llvm/include/llvm" ] || err "pinned llvm-project source headers missing at $R9_LLVM_SRC/llvm/include"
R9_STAGE0_RUSTC_BIN="${R9_STAGE0_RUSTC_BIN:-$R9_STAGE0_TARGET_DIR/stage0-rustc-llvm/x86_64/bin}"
for f in r9-llvm-entry.o r9-llvm-alloc.o r9-llvm-rustc.ld; do
	[ -f "$R9_STAGE0_RUSTC_BIN/$f" ] || err "stage0 rustc link helper missing: $R9_STAGE0_RUSTC_BIN/$f"
done
R9_RESOURCE_INCLUDE="${R9_RESOURCE_INCLUDE:-$R9_LLVM_CLANG_OUT/llvm/lib/clang/22/include}"
[ -d "$R9_RESOURCE_INCLUDE" ] || err "clang resource include directory missing at $R9_RESOURCE_INCLUDE"

R9_BOOT_ELF="${R9_BOOT_ELF:-$ROOT/target/std/x86_64/boot.elf}"
R9_FOSSILSRV_ELF="${R9_FOSSILSRV_ELF:-$ROOT/target/std/x86_64/fossilsrv.elf}"
R9_PAQFS_ELF="${R9_PAQFS_ELF:-$ROOT/target/std/x86_64/paqfs.elf}"
for f in "$R9_BOOT_ELF" "$R9_FOSSILSRV_ELF" "$R9_PAQFS_ELF"; do
	[ -s "$f" ] || err "baseline ELF missing: $f"
done
R9_MKPAQFS="${R9_MKPAQFS:-$ROOT/tools/r9-mkpaqfs/target/release/r9-mkpaqfs}"
[ -x "$R9_MKPAQFS" ] || err "host r9-mkpaqfs missing at $R9_MKPAQFS"
R9_MKFOSSIL="${R9_MKFOSSIL:-$R9_C2_DIR/tools/mkfossil-fast-target/release/mkfossil}"
if [ ! -x "$R9_MKFOSSIL" ]; then
	R9_MKFOSSIL="$ROOT/target/gates/selfhost-p5/tools/mkfossil-fast-target/release/mkfossil"
fi
[ -x "$R9_MKFOSSIL" ] || err "host mkfossil-fast missing (run gates/selfhost/r9-builds-r9-x64.sh once or set R9_MKFOSSIL)"

# Disposable host extractor (forbids unsafe).
HELPER_DIR="$WORK/r9-bootstrap-extract"
HELPER_TARGET="$WORK/helper-target"
mkdir -p "$HELPER_DIR/src"
cat > "$HELPER_DIR/Cargo.toml" <<EOF
[package]
name = "rustc-bootstrap-extract"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
fossil = { path = "$ROOT/fossil" }
venti = { path = "$ROOT/venti" }
ds = { path = "$ROOT/ds" }
crypto = { path = "$ROOT/crypto" }
r9-rbac = { path = "$ROOT/sys/src/lib/r9-rbac" }
EOF
cp "$SELF_DIR/rustc-bootstrap-extract.rs" "$HELPER_DIR/src/main.rs"
cargo build --manifest-path "$HELPER_DIR/Cargo.toml" --target-dir "$HELPER_TARGET" \
	>"$LOG/helper-build.log" 2>&1 \
	|| { tail -40 "$LOG/helper-build.log" >&2; err "building disposable host extractor failed"; }
HELPER="$HELPER_TARGET/debug/rustc-bootstrap-extract"
[ -x "$HELPER" ] || err "host extractor missing after build"

copy_tree() {
	local src=$1 dst=$2
	mkdir -p "$dst"
	if [ "$(uname -s)" = "Darwin" ]; then
		/bin/cp -cR "$src/." "$dst/"
	else
		cp -a "$src/." "$dst/"
	fi
}

echo "== staging C2 persistent root copy ($R9_C2_STAGE -> $WORK/stage)"
copy_tree "$R9_C2_STAGE" "$WORK/stage"
STAGE="$WORK/stage"
rm -rf "$STAGE/cfg/r9/pkgs-store"
BST="$STAGE/sys/src/r9/rustc-bootstrap"
mkdir -p "$BST/bin" "$BST/llvm" "$BST/rustc_graphviz/src" "$BST/rust" \
	"$BST/rust/.cargo" "$STAGE/rustc-bootstrap-built/bin" \
	"$STAGE/sys/lib/llvm/lib" "$STAGE/sys/lib/llvm/include" \
	"$STAGE/sys/lib/clang-resource/include"

cat > "$BST/rhello.rs" <<'RS'
fn main() {
    println!("r9-rustc-bootstrap-rhello ok");
}
RS
cat > "$BST/snapnote" <<'EOF'
snap rustc-bootstrap
EOF
cp "$R9_RUST_SRC/compiler/rustc_graphviz/Cargo.toml" "$BST/rustc_graphviz/Cargo.toml"
cp "$R9_RUST_SRC/compiler/rustc_graphviz/src/"*.rs "$BST/rustc_graphviz/src/"
printf '\n[workspace]\n' >> "$BST/rustc_graphviz/Cargo.toml"

# Pinned rust source cache (trimmed tests/.git) and vendored crate closure.
RUST_SRC_CACHE="$CACHE/rust-src"
if [ ! -f "$RUST_SRC_CACHE/.complete" ]; then
	echo "== caching trimmed pinned rust source"
	rm -rf "$RUST_SRC_CACHE"
	mkdir -p "$RUST_SRC_CACHE"
	( cd "$R9_RUST_SRC" && tar --exclude='./.git' --exclude='./tests' -cf - . ) \
		| tar -xf - -C "$RUST_SRC_CACHE"
	touch "$RUST_SRC_CACHE/.complete"
fi
echo "== staging pinned rust source (Cargo workspace)"
copy_tree "$RUST_SRC_CACHE" "$BST/rust"

VENDOR_FULL_CACHE="$CACHE/vendor-rust-full"
VENDOR_SLIM_CACHE="$CACHE/vendor-rust-slim"
if [ -n "${R9_RUST_VENDOR:-}" ]; then
	[ -d "$R9_RUST_VENDOR" ] || err "R9_RUST_VENDOR=$R9_RUST_VENDOR is not a directory"
	echo "== staging caller-supplied rust vendor directory"
	copy_tree "$R9_RUST_VENDOR" "$BST/vendor"
else
	if [ ! -f "$VENDOR_FULL_CACHE/.complete" ]; then
		echo "== building rust vendor cache from host cargo registry"
		rm -rf "$VENDOR_FULL_CACHE"
		mkdir -p "$VENDOR_FULL_CACHE"
		python3 - "$R9_RUST_SRC/Cargo.lock" "$VENDOR_FULL_CACHE" "${CARGO_HOME:-$HOME/.cargo}/registry/src" "$(uname -s)" <<'PY'
import hashlib, json, os, re, shutil, subprocess, sys
lock, out, regroot, uname = sys.argv[1:5]
text = open(lock).read()
regroots = []
if os.path.isdir(regroot):
    for d in sorted(os.listdir(regroot)):
        p = os.path.join(regroot, d)
        if os.path.isdir(p):
            regroots.append(p)
pkgs = []
for block in text.split('[[package]]')[1:]:
    mn = re.search(r'^name = "([^"]+)"', block, re.M)
    mv = re.search(r'^version = "([^"]+)"', block, re.M)
    src = re.search(r'^source = "([^"]+)"', block, re.M)
    ck = re.search(r'^checksum = "([^"]+)"', block, re.M)
    if mn and mv and src and ck:
        pkgs.append((mn.group(1), mv.group(1), ck.group(1)))
for n, v, ck in pkgs:
    dn = f'{n}-{v}'
    dst = os.path.join(out, dn)
    if os.path.isdir(dst):
        continue
    src = None
    for root in regroots:
        cand = os.path.join(root, dn)
        if os.path.isdir(cand):
            src = cand
            break
    if src:
        if uname == 'Darwin':
            subprocess.run(['/bin/cp', '-cR', src, dst], check=True)
        else:
            shutil.copytree(src, dst, symlinks=True)
    else:
        os.makedirs(os.path.join(dst, 'src'), exist_ok=True)
        open(os.path.join(dst, 'src', 'lib.rs'), 'w').write('')
        deps = ''
        if n == 'tikv-jemalloc-sys':
            deps = '''
[features]
override_allocator_on_supported_platforms = []

[build-dependencies]
cc = "=1.2.16"

[target.'cfg(unix)'.dependencies]
libc = "=0.2.177"
'''
        open(os.path.join(dst, 'Cargo.toml'), 'w').write(
            f'[package]\nname = "{n}"\nversion = "{v}"\nedition = "2021"\n\n'
            f'[lib]\npath = "src/lib.rs"\n{deps}')
    ckp = os.path.join(dst, '.cargo-checksum.json')
    if not os.path.exists(ckp):
        files = {}
        for dp, _, fns in os.walk(dst):
            for fn in fns:
                if fn == '.cargo-checksum.json':
                    continue
                p = os.path.join(dp, fn)
                rel = os.path.relpath(p, dst).replace(os.sep, '/')
                files[rel] = hashlib.sha256(open(p, 'rb').read()).hexdigest()
        open(ckp, 'w').write(json.dumps({'files': files, 'package': ck}))
print(f'rust vendor cache: {len(pkgs)} registry crates')
PY
		touch "$VENDOR_FULL_CACHE/.complete"
	fi
	STAGE1_DEPS=$(find "$R9_STAGE0_TARGET_DIR/stage0-rustc-llvm" -maxdepth 6 -type d -name stage1-rustc 2>/dev/null | head -1 || true)
	if [ -n "$STAGE1_DEPS" ] && [ -d "$STAGE1_DEPS" ]; then
		if [ ! -f "$VENDOR_SLIM_CACHE/.complete" ]; then
			echo "== building slim rust vendor cache (real Stage-1 closure + manifest stubs)"
			rm -rf "$VENDOR_SLIM_CACHE"
			mkdir -p "$VENDOR_SLIM_CACHE"
			python3 - "$VENDOR_FULL_CACHE" "$VENDOR_SLIM_CACHE" "$STAGE1_DEPS" "$(uname -s)" <<'PY'
import glob, json, os, re, shutil, subprocess, sys
full, out, deps_root, uname = sys.argv[1:5]
closure = set()
for f in glob.glob(deps_root + '/**/*.d', recursive=True):
    try:
        txt = open(f, errors='ignore').read()
    except OSError:
        continue
    for m in re.findall(r'/registry/src/[^\s:\\]+', txt):
        parts = m.split('/')
        for i, p in enumerate(parts):
            if p.startswith('index.crates.io'):
                if i + 1 < len(parts):
                    closure.add(parts[i + 1])
                break
real = stub = 0
for dn in sorted(os.listdir(full)):
    src = os.path.join(full, dn)
    if not os.path.isdir(src):
        continue
    dst = os.path.join(out, dn)
    if dn in closure:
        if uname == 'Darwin':
            subprocess.run(['/bin/cp', '-cR', src, dst], check=True)
        else:
            shutil.copytree(src, dst, symlinks=True)
        real += 1
    else:
        os.makedirs(os.path.join(dst, 'src'), exist_ok=True)
        ck = json.load(open(os.path.join(src, '.cargo-checksum.json')))
        shutil.copy2(os.path.join(src, 'Cargo.toml'), os.path.join(dst, 'Cargo.toml'))
        open(os.path.join(dst, 'src', 'lib.rs'), 'w').write('')
        open(os.path.join(dst, 'src', 'main.rs'), 'w').write('fn main() {}\n')
        open(os.path.join(dst, 'build.rs'), 'w').write('fn main() {}\n')
        open(os.path.join(dst, '.cargo-checksum.json'), 'w').write(
            json.dumps({'files': {}, 'package': ck.get('package')}))
        stub += 1
print(f'rust slim vendor cache: real={real} stubs={stub}')
PY
			touch "$VENDOR_SLIM_CACHE/.complete"
		fi
		echo "== staging slim rust vendor closure ($VENDOR_SLIM_CACHE)"
		copy_tree "$VENDOR_SLIM_CACHE" "$BST/vendor"
	else
		echo "== staging cached full rust vendor closure ($VENDOR_FULL_CACHE)"
		copy_tree "$VENDOR_FULL_CACHE" "$BST/vendor"
	fi
fi

VENDOR_LIB_CACHE="$CACHE/vendor-lib"
if [ ! -f "$VENDOR_LIB_CACHE/.complete" ]; then
	echo "== caching build-std library vendor crates"
	rm -rf "$VENDOR_LIB_CACHE"
	mkdir -p "$VENDOR_LIB_CACHE"
	python3 - "$R9_RUST_SRC/library/Cargo.lock" "$VENDOR_LIB_CACHE" "${CARGO_HOME:-$HOME/.cargo}/registry/src" "$(uname -s)" <<'PY'
import glob, hashlib, json, os, re, shutil, subprocess, sys
lock, out, regroot, uname = sys.argv[1:5]
regroots = [p for p in sorted(glob.glob(os.path.join(regroot, '*'))) if os.path.isdir(p)]
pkgs = []
for block in open(lock).read().split('[[package]]')[1:]:
    mn = re.search(r'^name = "([^"]+)"', block, re.M)
    mv = re.search(r'^version = "([^"]+)"', block, re.M)
    src = re.search(r'^source = "([^"]+)"', block, re.M)
    ck = re.search(r'^checksum = "([^"]+)"', block, re.M)
    if mn and mv and src and ck:
        pkgs.append((mn.group(1), mv.group(1), ck.group(1)))
for n, v, ck in pkgs:
    dn = f'{n}-{v}'
    dst = os.path.join(out, dn)
    src = None
    for root in regroots:
        cand = os.path.join(root, dn)
        if os.path.isdir(cand):
            src = cand
            break
    if src is None:
        raise SystemExit(f'build-std vendor missing {dn} in host cargo registry')
    if uname == 'Darwin':
        subprocess.run(['/bin/cp', '-cR', src, dst], check=True)
    else:
        shutil.copytree(src, dst, symlinks=True)
    files = {}
    for dp, _, fns in os.walk(dst):
        for fn in fns:
            if fn == '.cargo-checksum.json':
                continue
            p = os.path.join(dp, fn)
            rel = os.path.relpath(p, dst).replace(os.sep, '/')
            files[rel] = hashlib.sha256(open(p, 'rb').read()).hexdigest()
    open(os.path.join(dst, '.cargo-checksum.json'), 'w').write(
        json.dumps({'files': files, 'package': ck}))
print(f'build-std library vendor cache: {len(pkgs)} crates')
PY
	touch "$VENDOR_LIB_CACHE/.complete"
fi
echo "== staging build-std library vendor crates"
python3 - "$VENDOR_LIB_CACHE" "$BST/library-vendor" "$STAGE/sys/src/r9/vendor-crates" "$(uname -s)" <<'PY'
import os, shutil, subprocess, sys, tomllib
cache, out, kernel_vendor, uname = sys.argv[1:5]
have = set()
for d in sorted(os.listdir(kernel_vendor)):
    p = os.path.join(kernel_vendor, d, 'Cargo.toml')
    if not os.path.isfile(p):
        continue
    try:
        pkg = tomllib.loads(open(p).read()).get('package', {})
    except Exception:
        continue
    if pkg.get('name') and pkg.get('version'):
        have.add((pkg['name'], pkg['version']))
shutil.rmtree(out, ignore_errors=True)
os.makedirs(out)
copied = skipped = 0
for name in sorted(os.listdir(cache)):
    src = os.path.join(cache, name)
    if not os.path.isdir(src):
        continue
    try:
        pkg = tomllib.loads(open(os.path.join(src, 'Cargo.toml')).read()).get('package', {})
    except Exception:
        continue
    key = (pkg.get('name'), pkg.get('version'))
    if key in have:
        skipped += 1
        continue
    dst = os.path.join(out, name)
    if uname == 'Darwin':
        subprocess.run(['/bin/cp', '-cR', src, dst], check=True)
    else:
        shutil.copytree(src, dst, symlinks=True)
    copied += 1
print(f'build-std library vendor staged: copied={copied} skipped={skipped}')
PY
printf '\nbind -a /sys/src/r9/rustc-bootstrap/library-vendor /devtool/vendor-crates\n' >> "$STAGE/lib/namespace"

echo "== building slim rust workspace Cargo.lock (host cargo, offline)"
SLIM_HOST_HOME="$WORK/host-cargo-home"
mkdir -p "$SLIM_HOST_HOME"
cat > "$SLIM_HOST_HOME/config.toml" <<EOF
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "$BST/vendor"
EOF
cat > "$BST/rust/Cargo.toml" <<'SLIM'
[workspace]
resolver = "2"
members = ["compiler/rustc"]
exclude = [
  "compiler/rustc_codegen_cranelift",
  "compiler/rustc_codegen_gcc",
  "src/bootstrap",
  "target-stage0-vendor",
  "tests/rustdoc-gui",
  "obj",
]

[patch.crates-io]
target-lexicon = { path = "target-stage0-vendor/target-lexicon" }
SLIM
( cd "$WORK" && CARGO_HOME="$SLIM_HOST_HOME" CARGO_NET_OFFLINE=true \
	cargo metadata --offline --format-version 1 \
	--manifest-path "$BST/rust/Cargo.toml" > "$LOG/slim-lock.log" 2>&1 ) \
	|| { tail -40 "$LOG/slim-lock.log" >&2; err "host cargo metadata failed for slim rust workspace"; }
python3 - "$BST/vendor" "$BST/rust/Cargo.lock" <<'PRUNEVENDOR'
import os, re, shutil, sys
vendor, lock = sys.argv[1], sys.argv[2]
need = set()
for block in open(lock).read().split('[[package]]')[1:]:
    mn = re.search(r'^name = "([^"]+)"', block, re.M)
    mv = re.search(r'^version = "([^"]+)"', block, re.M)
    ms = re.search(r'^source = "([^"]+)"', block, re.M)
    if mn and mv and ms:
        need.add(f'{mn.group(1)}-{mv.group(1)}')
kept = removed = 0
present = set()
for d in sorted(os.listdir(vendor)):
    p = os.path.join(vendor, d)
    if not os.path.isdir(p):
        continue
    if d in need:
        kept += 1
        present.add(d)
    else:
        shutil.rmtree(p)
        removed += 1
missing = sorted(need - present)
if missing:
    raise SystemExit(f'vendor missing lock crates: {missing[:10]}')
print(f'rust vendor pruned to lock closure: kept={kept} removed={removed}')
PRUNEVENDOR
python3 "$SELF_DIR/rustc-bootstrap-prepare.py" patch "$BST/vendor" "$BST/rust"

python3 - "$BST/vendor" "$BST/vendor-chunks" "$STAGE/lib/namespace" <<'CHUNKPY'
import os, sys
src, out, ns = sys.argv[1:4]
crates = sorted(d for d in os.listdir(src) if os.path.isdir(os.path.join(src, d)))
chunks = []
cur = []
est = 0
for d in crates:
    e = 61 + len(d)
    if cur and est + e > 7000:
        chunks.append(cur)
        cur = []
        est = 0
    cur.append(d)
    est += e
if cur:
    chunks.append(cur)
os.makedirs(out, exist_ok=True)
lines = []
for i in range(len(chunks)):
    lines.append(f'bind -a /devtool/vendor-rust-mirror/{i} /devtool/vendor-rust\n')
for i, chunk in enumerate(chunks):
    cdir = os.path.join(out, str(i))
    os.makedirs(cdir, exist_ok=True)
    for d in chunk:
        os.rename(os.path.join(src, d), os.path.join(cdir, d))
        lines.append(f'bind -a /sys/src/r9/rustc-bootstrap/vendor-chunks/{i}/{d} /devtool/vendor-rust/{d}\n')
with open(ns, 'a') as h:
    h.write('# rust vendor per-crate DEV_ROOT mirrors (each listing member < 8 KiB)\n')
    h.write(''.join(lines))
print(f'rust vendor chunks: {len(chunks)} dirs for {len(crates)} crates')
CHUNKPY
rm -rf "$BST/vendor"
python3 - "$BST" <<'CRATEMAP'
import os, sys, tomllib
bst = sys.argv[1]
lines = set()
def add_manifest(p):
    try:
        data = tomllib.loads(open(p).read())
    except Exception:
        return
    pkg = data.get('package')
    if not pkg:
        return
    pn = pkg['name']
    dd = os.path.dirname(p)
    lib = data.get('lib') or {}
    if lib or os.path.exists(os.path.join(dd, 'src', 'lib.rs')):
        lname = (lib.get('name') if isinstance(lib, dict) else None) or pn.replace('-', '_')
        lines.add(f"{lname.replace('-', '_')}\t{pn}\t{lname}\tlib")
    bins = data.get('bin') or []
    if bins or os.path.exists(os.path.join(dd, 'src', 'main.rs')):
        if isinstance(bins, list) and bins:
            for b in bins:
                if isinstance(b, dict) and b.get('name'):
                    bn = b['name']
                    lines.add(f"{bn.replace('-', '_')}\t{pn}\t{bn}\tbin")
        else:
            bn = pn
            lines.add(f"{bn.replace('-', '_')}\t{pn}\t{bn}\tbin")
base = os.path.join(bst, 'vendor-chunks')
for ch in sorted(os.listdir(base)):
    cd = os.path.join(base, ch)
    if not os.path.isdir(cd):
        continue
    for d in sorted(os.listdir(cd)):
        p = os.path.join(cd, d, 'Cargo.toml')
        if os.path.isfile(p):
            add_manifest(p)
for sub in ('compiler', 'target-stage0-vendor'):
    base = os.path.join(bst, 'rust', sub)
    if not os.path.isdir(base):
        continue
    for d in sorted(os.listdir(base)):
        p = os.path.join(base, d, 'Cargo.toml')
        if os.path.isfile(p):
            add_manifest(p)
open(os.path.join(bst, 'crate-pkg.map'), 'w').write('\n'.join(sorted(lines)) + '\n')
print(f'crate-pkg.map entries={len(lines)}')
CRATEMAP
cp "$SELF_DIR/rustc-bootstrap-precreate.rs" "$BST/precreate.rs"
cp "$SELF_DIR/rustc-bootstrap-ar.rs" "$BST/ar.rs"
cp "$SELF_DIR/rustc-bootstrap-link.rs" "$BST/link.rs"
cp "$SELF_DIR/rustc-bootstrap-cargo-run.rs" "$BST/cargo-run.rs"
LLVM_WRAPPER_A=$(find "$R9_STAGE0_TARGET_DIR/stage0-rustc-llvm" -path '*/stage1-rustc/x86_64-unknown-r9/release/build/rustc_llvm-*/out/libllvm-wrapper.a' -print -quit 2>/dev/null || true)
[ -f "$LLVM_WRAPPER_A" ] || err "Stage-1 llvm-wrapper archive missing under $R9_STAGE0_TARGET_DIR/stage0-rustc-llvm (needed for Stage-2 rustc_llvm)"
cp "$LLVM_WRAPPER_A" "$BST/bin/libllvm-wrapper.a"
chmod 0644 "$BST/bin/libllvm-wrapper.a"

echo "== staging libLLVM*.a, LLVM headers and clang resource headers"
copy_tree "$R9_LLVM_CLANG_OUT/lib" "$STAGE/sys/lib/llvm/lib"
copy_tree "$R9_LLVM_CLANG_OUT/llvm/include" "$STAGE/sys/lib/llvm/include"
for sub in llvm llvm-c; do
	if [ -d "$R9_LLVM_SRC/llvm/include/$sub" ]; then
		copy_tree "$R9_LLVM_SRC/llvm/include/$sub" "$STAGE/sys/lib/llvm/include/$sub"
	fi
done
if [ -f "$R9_LLVM_SRC/llvm/include/module.modulemap" ]; then
	cp "$R9_LLVM_SRC/llvm/include/module.modulemap" "$STAGE/sys/lib/llvm/include/module.modulemap"
fi
copy_tree "$R9_RESOURCE_INCLUDE" "$STAGE/sys/lib/clang-resource/include"
cp "$R9_STAGE0_RUSTC_BIN/r9-llvm-entry.o" "$BST/bin/r9-llvm-entry.o"
cp "$R9_STAGE0_RUSTC_BIN/r9-llvm-alloc.o" "$BST/bin/r9-llvm-alloc.o"
cp "$R9_STAGE0_RUSTC_BIN/r9-llvm-rustc.ld" "$BST/bin/r9-llvm-rustc.ld"

# Host llvm-config answers for the r9 static archive set (used by rustc_llvm build.rs).
LLVM_COMPONENTS=$("$R9_STAGE0_RUSTC_BIN/llvm-config" --components 2>/dev/null || true)
LLVM_LIBS=$("$R9_STAGE0_RUSTC_BIN/llvm-config" --link-static --libs \
	ipo bitreader bitwriter linker asmparser lto coverage instrumentation x86_64 x86 2>/dev/null || true)
[ -n "$LLVM_COMPONENTS" ] || err "host llvm-config failed to report LLVM components"
[ -n "$LLVM_LIBS" ] || err "host llvm-config failed to report r9 static LLVM libraries"
printf '%s\n' "$LLVM_COMPONENTS" > "$BST/llvm/components.txt"
printf '%s\n' "$LLVM_LIBS" > "$BST/llvm/libs.txt"

cat > "$BST/bin/llvm-config" <<'RC'
#!/bin/rc
if(~ $1 --components) { /amd64/bin/cat /sys/src/r9/rustc-bootstrap/llvm/components.txt; exit 0 }
if(~ $1 --cxxflags) {
	echo '-I/sys/lib/llvm/include -std=c++17 -D__STDC_CONSTANT_MACROS -D__STDC_FORMAT_MACROS -D__STDC_LIMIT_MACROS -fno-exceptions -fno-rtti'
	exit 0
}
if(~ $1 --libdir) { echo /sys/lib/llvm/lib; exit 0 }
if(~ $1 --includedir) { echo /sys/lib/llvm/include; exit 0 }
if(~ $1 --host-target) { echo x86_64-unknown-r9; exit 0 }
if(~ $1 --link-static) {
	if(~ $2 --libs) { /amd64/bin/cat /sys/src/r9/rustc-bootstrap/llvm/libs.txt; exit 0 }
	if(~ $2 --system-libs) { exit 0 }
	if(~ $2 --ldflags) { echo '-L/sys/lib/llvm/lib'; exit 0 }
}
if(~ $1 --link-shared) { exit 1 }
exit 1
RC

cat > "$BST/bin/r9-clang" <<'RC'
#!/bin/rc
if(~ $1 --version) { /devtool/amd64/bin/clang $*; exit }
if(~ $1 -dumpmachine) { /devtool/amd64/bin/clang $*; exit }
if(~ $1 -print-resource-dir) { echo /sys/lib/clang-resource; exit 0 }
/devtool/amd64/bin/clang '--target=x86_64-unknown-none-elf' -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE '-DPATH_MAX=4096' '-D__r9__=1' -isystem /sys/lib/apex/include -isystem /sys/lib/apex/arch/amd64/include -isystem /sys/lib/clang-resource/include $*
RC

cat > "$BST/bin/r9-clang++" <<'RC'
#!/bin/rc
if(~ $1 --version) { /devtool/amd64/bin/clang++ $*; exit }
if(~ $1 -dumpmachine) { /devtool/amd64/bin/clang++ $*; exit }
if(~ $1 -print-resource-dir) { echo /sys/lib/clang-resource; exit 0 }
/devtool/amd64/bin/clang++ '--target=x86_64-unknown-none-elf' '-std=gnu++17' -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables -fno-exceptions -fno-rtti -fno-threadsafe-statics -nostdinc -nostdinc++ -D_WCHAR_T -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION -D_REENTRANT_SOURCE '-DPATH_MAX=4096' '-D__r9__=1' -I/sys/lib/apex/include/c++/v1 -isystem /sys/lib/apex/include -isystem /sys/lib/apex/arch/amd64/include -isystem /sys/lib/clang-resource/include $*
RC

cat > "$BST/bin/r9-link" <<'RC'
#!/bin/rc
if(~ $1 --version) { /devtool/amd64/bin/rust-lld $*; exit }
if(~ $1 -v) { /devtool/amd64/bin/rust-lld $*; exit }
if(~ $1 --help) { /devtool/amd64/bin/rust-lld $*; exit }
/tmp/r9-bootstrap-link /devtool/amd64/bin/rust-lld $* /sys/src/r9/rustc-bootstrap/bin/r9-llvm-entry.o /sys/src/r9/rustc-bootstrap/bin/r9-llvm-alloc.o -T/sys/src/r9/rustc-bootstrap/bin/r9-llvm-rustc.ld '-z' 'max-page-size=4096' '-z' 'noexecstack' '--build-id=none' --gc-sections --start-group /sys/lib/apex/lib/libapex.a /sys/lib/apex/lib/libc++.a /sys/lib/apex/lib/libc++abi.a /sys/lib/apex/lib/libclang_rt.builtins.a --end-group
RC
cat > "$BST/bin/r9-host-link" <<'RC'
#!/bin/rc
/tmp/r9-bootstrap-link /devtool/amd64/bin/rust-lld $*
RC
chmod 0755 "$BST/bin/llvm-config" "$BST/bin/r9-clang" "$BST/bin/r9-clang++" "$BST/bin/r9-link" "$BST/bin/r9-host-link"

cat > "$BST/cargo-config.toml" <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "/devtool/vendor-rust"

[build]
rustc = "/devtool/amd64/bin/rustc"
target = "x86_64-unknown-r9"
target-dir = "/tmp/rustc-bootstrap-target"
rustflags = [
  "--sysroot", "/amd64/r9-sysroot",
  "-C", "link-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld",
  "-C", "link-arg=-zmax-page-size=4096",
  "-C", "link-arg=-znoexecstack",
  "-C", "codegen-units=1",
  "-C", "debuginfo=0",
  "-Z", "codegen-backend=llvm",
  "-Z", "threads=1",
  "-Z", "no-parallel-backend",
]

[host.x86_64-unknown-r9]
linker = "/sys/src/r9/rustc-bootstrap/bin/r9-host-link"
rustflags = [
  "--sysroot", "/amd64/r9-sysroot",
  "-C", "link-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld",
  "-C", "link-arg=-zmax-page-size=4096",
  "-C", "link-arg=-znoexecstack",
  "-C", "codegen-units=1",
  "-C", "debuginfo=0",
  "-Z", "codegen-backend=llvm",
  "-Z", "threads=1",
  "-Z", "no-parallel-backend",
]

[target.x86_64-unknown-r9]
linker = "/sys/src/r9/rustc-bootstrap/bin/r9-link"
rustflags = [
  "--sysroot", "/amd64/r9-sysroot",
  "-C", "link-arg=-zmax-page-size=4096",
  "-C", "link-arg=-znoexecstack",
  "-C", "codegen-units=1",
  "-C", "debuginfo=0",
  "-Z", "codegen-backend=llvm",
  "-Z", "threads=1",
  "-Z", "no-parallel-backend",
]
EOF
cat > "$BST/rustc_graphviz/Cargo.lock" <<'LOCK'
# This file is automatically @generated by Cargo.
# It is not intended for manual editing.
version = 4

[[package]]
name = "rustc_graphviz"
version = "0.0.0"
LOCK
printf '\n# rustc bootstrap DEV_ROOT mirrors (leaf unions)\nbind -a /sys/src/r9/rustc-bootstrap/rust /devtool/uws/rustc-bootstrap/rust\nbind -a /sys/src/r9/rustc-bootstrap/rustc_graphviz /devtool/uws/rustc-bootstrap/rustc_graphviz\n' >> "$STAGE/lib/namespace"

cat > "$BST/bootstrap.rc" <<'RC'
#!/bin/rc
/amd64/bin/ramfs -m /tmp
CARGO_HOME=/tmp/cargo-home
CARGO_NET_OFFLINE=true
RUSTC_BOOTSTRAP=1
CARGO_INCREMENTAL=0
RUST_MIN_STACK=2097152
RUSTC_WRAPPER=/devtool/amd64/bin/cargo
R9_CARGO_RUSTC_WRAPPER=1
AR=/tmp/r9-bootstrap-ar
AR_x86_64_unknown_r9=/tmp/r9-bootstrap-ar
PATH=/devtool/amd64/bin:/amd64/bin:/amd64/r9-sysroot/bin:/sys/src/r9/rustc-bootstrap/bin:/bin
CC=/sys/src/r9/rustc-bootstrap/bin/r9-clang
CXX=/sys/src/r9/rustc-bootstrap/bin/r9-clang++
CC_x86_64_unknown_r9=$CC
CXX_x86_64_unknown_r9=$CXX
LLVM_CONFIG=/sys/src/r9/rustc-bootstrap/bin/llvm-config
LLVM_RUSTLLVM=1
REAL_LIBRARY_PATH_VAR=LD_LIBRARY_PATH
CFG_RELEASE=1.95.0-nightly
CFG_RELEASE_CHANNEL=nightly
CFG_VERSION='1.95.0-nightly (842bd5be2 2026-01-29)'
CFG_COMPILER_HOST_TRIPLE=x86_64-unknown-r9
CFG_COMPILER_BUILD_TRIPLE=x86_64-unknown-r9
CFG_DEFAULT_CODEGEN_BACKEND=llvm
RUSTC_INSTALL_BINDIR=bin
CFG_LIBDIR_RELATIVE=lib
CFG_VER_DATE=2026-01-29
CFG_VER_HASH=842bd5be2
mkdir -p /tmp/cargo-home /rustc-bootstrap-built/bin
/devtool/amd64/bin/rustc --version --verbose
echo R9-BOOTSTRAP-STAGE1-LLVM-START
/devtool/amd64/bin/rustc --target x86_64-unknown-r9 --sysroot /amd64/r9-sysroot '-Zcodegen-backend=llvm' '-Copt-level=0' '-Cdebuginfo=0' '-Clinker=/devtool/amd64/bin/rust-lld' '-Clink-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld' '-Clink-arg=-zmax-page-size=4096' '-Clink-arg=-znoexecstack' -o /tmp/rhello-s1 /sys/src/r9/rustc-bootstrap/rhello.rs
ST=$status
echo R9-BOOTSTRAP-HELLO-BUILD $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL hello-build $ST; exit 1 }
/tmp/rhello-s1
ST=$status
echo R9-BOOTSTRAP-HELLO-RUN $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL hello-run $ST; exit 1 }
echo R9-BOOTSTRAP-HELLO-OK
echo R9-BOOTSTRAP-GRAPHVIZ-START
cd /devtool/uws/rustc-bootstrap/rustc_graphviz
/devtool/amd64/bin/cargo -Zhost-config -Ztarget-applies-to-host build --offline --locked --jobs 1 --target-dir /tmp/rustc-bootstrap-leaf-target
ST=$status
echo R9-BOOTSTRAP-GRAPHVIZ $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL graphviz $ST; exit 1 }
if(! test -f /tmp/rustc-bootstrap-leaf-target/x86_64-unknown-r9/debug/librustc_graphviz.rlib) { echo R9-BOOTSTRAP-FAIL graphviz-rlib; exit 1 }
/amd64/bin/hsha1sum /tmp/rustc-bootstrap-leaf-target/x86_64-unknown-r9/debug/librustc_graphviz.rlib
echo R9-BOOTSTRAP-GRAPHVIZ-OK
echo R9-BOOTSTRAP-STAGE2-START
cd /devtool/uws/rustc-bootstrap/rust
/devtool/amd64/bin/rustc '--edition=2021' --target x86_64-unknown-r9 --sysroot /amd64/r9-sysroot '-Zcodegen-backend=llvm' '-Copt-level=0' '-Cdebuginfo=0' '-Clinker=/devtool/amd64/bin/rust-lld' '-Clink-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld' '-Clink-arg=-zmax-page-size=4096' '-Clink-arg=-znoexecstack' -o /tmp/r9-bootstrap-ar /sys/src/r9/rustc-bootstrap/ar.rs
ST=$status
echo R9-BOOTSTRAP-AR-BUILD $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL ar-build $ST; exit 1 }
/devtool/amd64/bin/rustc '--edition=2021' --target x86_64-unknown-r9 --sysroot /amd64/r9-sysroot '-Zcodegen-backend=llvm' '-Copt-level=0' '-Cdebuginfo=0' '-Clinker=/devtool/amd64/bin/rust-lld' '-Clink-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld' '-Clink-arg=-zmax-page-size=4096' '-Clink-arg=-znoexecstack' -o /tmp/r9-bootstrap-link /sys/src/r9/rustc-bootstrap/link.rs
ST=$status
echo R9-BOOTSTRAP-LINK-BUILD $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL link-build $ST; exit 1 }
/devtool/amd64/bin/rustc '--edition=2021' --target x86_64-unknown-r9 --sysroot /amd64/r9-sysroot '-Zcodegen-backend=llvm' '-Copt-level=0' '-Cdebuginfo=0' '-Clinker=/devtool/amd64/bin/rust-lld' '-Clink-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld' '-Clink-arg=-zmax-page-size=4096' '-Clink-arg=-znoexecstack' -o /tmp/r9-bootstrap-precreate /sys/src/r9/rustc-bootstrap/precreate.rs
ST=$status
echo R9-BOOTSTRAP-PRECREATE-BUILD $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL precreate-build $ST; exit 1 }
/tmp/r9-bootstrap-precreate /sys/src/r9/rustc-bootstrap/crate-pkg.map /devtool/amd64/bin/cargo
ST=$status
echo R9-BOOTSTRAP-PRECREATE-RUN $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL precreate-run $ST; exit 1 }
/devtool/amd64/bin/rustc '--edition=2021' --target x86_64-unknown-r9 --sysroot /amd64/r9-sysroot '-Zcodegen-backend=llvm' '-Copt-level=0' '-Cdebuginfo=0' '-Clinker=/devtool/amd64/bin/rust-lld' '-Clink-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld' '-Clink-arg=-zmax-page-size=4096' '-Clink-arg=-znoexecstack' -o /tmp/r9-bootstrap-cargo-run /sys/src/r9/rustc-bootstrap/cargo-run.rs
ST=$status
echo R9-BOOTSTRAP-CARGO-RUN-BUILD $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL cargo-run-build $ST; exit 1 }
/tmp/r9-bootstrap-cargo-run /tmp/r9-bootstrap-cargo.log /devtool/amd64/bin/cargo -Zhost-config -Ztarget-applies-to-host build --offline --locked --jobs 1 --manifest-path compiler/rustc/Cargo.toml --features llvm
ST=$status
echo R9-BOOTSTRAP-STAGE2-RC $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL stage2-build $ST; exit 1 }
if(test -f /tmp/rustc-bootstrap-target/x86_64-unknown-r9/debug/rustc-main) {
	cp /tmp/rustc-bootstrap-target/x86_64-unknown-r9/debug/rustc-main /rustc-bootstrap-built/bin/rustc
}
if not {
	if(test -f /tmp/rustc-bootstrap-target/x86_64-unknown-r9/debug/rustc) {
		cp /tmp/rustc-bootstrap-target/x86_64-unknown-r9/debug/rustc /rustc-bootstrap-built/bin/rustc
	}
}
if(! test -f /rustc-bootstrap-built/bin/rustc) { echo R9-BOOTSTRAP-FAIL no-stage2-binary; exit 1 }
/amd64/bin/dd -if /sys/src/r9/rustc-bootstrap/snapnote -of /adm/ctl -trunc 0 -quiet 1
echo R9-BOOTSTRAP-STAGE2-OK
echo R9-BOOTSTRAP-DONE
RC
chmod 0755 "$BST/bootstrap.rc"

cat > "$BST/bootstrap2.rc" <<'RC'
#!/bin/rc
/amd64/bin/ramfs -m /tmp
CARGO_HOME=/tmp/cargo-home
CARGO_NET_OFFLINE=true
RUSTC_BOOTSTRAP=1
CARGO_INCREMENTAL=0
RUST_MIN_STACK=16777216
AR=/tmp/r9-bootstrap-ar
AR_x86_64_unknown_r9=/tmp/r9-bootstrap-ar
PATH=/devtool/amd64/bin:/amd64/bin:/amd64/r9-sysroot/bin:/sys/src/r9/rustc-bootstrap/bin:/bin
__CARGO_TESTS_ONLY_SRC_ROOT=/devtool/uws/rustc-bootstrap/rust/library
mkdir -p /tmp/cargo-home /tmp/kernel-target /rustc-bootstrap-built/bin
/devtool/amd64/bin/rustc '--edition=2021' --target x86_64-unknown-r9 --sysroot /amd64/r9-sysroot '-Zcodegen-backend=llvm' '-Copt-level=0' '-Cdebuginfo=0' '-Clinker=/devtool/amd64/bin/rust-lld' '-Clink-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld' '-Clink-arg=-zmax-page-size=4096' '-Clink-arg=-znoexecstack' -o /tmp/r9-bootstrap-ar /sys/src/r9/rustc-bootstrap/ar.rs
ST=$status
echo R9-BOOTSTRAP-BOOT2-AR-BUILD $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL boot2-ar-build $ST; exit 1 }
/devtool/amd64/bin/rustc '--edition=2021' --target x86_64-unknown-r9 --sysroot /amd64/r9-sysroot '-Zcodegen-backend=llvm' '-Copt-level=0' '-Cdebuginfo=0' '-Clinker=/devtool/amd64/bin/rust-lld' '-Clink-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld' '-Clink-arg=-zmax-page-size=4096' '-Clink-arg=-znoexecstack' -o /tmp/r9-bootstrap-link /sys/src/r9/rustc-bootstrap/link.rs
ST=$status
echo R9-BOOTSTRAP-BOOT2-LINK-BUILD $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL boot2-link-build $ST; exit 1 }
/devtool/amd64/bin/rustc '--edition=2021' --target x86_64-unknown-r9 --sysroot /amd64/r9-sysroot '-Zcodegen-backend=llvm' '-Copt-level=0' '-Cdebuginfo=0' '-Clinker=/devtool/amd64/bin/rust-lld' '-Clink-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld' '-Clink-arg=-zmax-page-size=4096' '-Clink-arg=-znoexecstack' -o /tmp/r9-bootstrap-cargo-run /sys/src/r9/rustc-bootstrap/cargo-run.rs
ST=$status
echo R9-BOOTSTRAP-BOOT2-CARGO-RUN-BUILD $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL boot2-cargo-run-build $ST; exit 1 }
echo R9-BOOTSTRAP-STAGE2-VERIFY-START
/devtool/amd64/bin/rustc --target x86_64-unknown-r9 --sysroot /amd64/r9-sysroot '-Zcodegen-backend=llvm' '-Copt-level=0' '-Cdebuginfo=0' '-Clinker=/devtool/amd64/bin/rust-lld' '-Clink-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld' '-Clink-arg=-zmax-page-size=4096' '-Clink-arg=-znoexecstack' -o /tmp/rhello-s1 /sys/src/r9/rustc-bootstrap/rhello.rs
ST=$status
echo R9-BOOTSTRAP-S1-HELLO-BUILD $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL s1-hello-build $ST; exit 1 }
/devtool/amd64/bin/rustc-stage2 --version --verbose
echo R9-BOOTSTRAP-STAGE2-VERSION $status
/devtool/amd64/bin/rustc-stage2 --target x86_64-unknown-r9 --sysroot /amd64/r9-sysroot '-Zcodegen-backend=llvm' '-Copt-level=0' '-Cdebuginfo=0' '-Clinker=/devtool/amd64/bin/rust-lld' '-Clink-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld' '-Clink-arg=-zmax-page-size=4096' '-Clink-arg=-znoexecstack' -o /tmp/rhello-s2 /sys/src/r9/rustc-bootstrap/rhello.rs
ST=$status
echo R9-BOOTSTRAP-STAGE2-HELLO-BUILD $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL stage2-hello-build $ST; exit 1 }
/tmp/rhello-s2
ST=$status
echo R9-BOOTSTRAP-STAGE2-HELLO-RUN $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL stage2-hello-run $ST; exit 1 }
echo R9-BOOTSTRAP-STAGE2-HELLO-OK
H1=`{/amd64/bin/cat /tmp/rhello-s1 | /amd64/bin/hsha1sum}
H2=`{/amd64/bin/cat /tmp/rhello-s2 | /amd64/bin/hsha1sum}
echo R9-BOOTSTRAP-SHA1-S1 $H1
echo R9-BOOTSTRAP-SHA1-S2 $H2
if(~ $H1 $H2) { echo R9-BOOTSTRAP-HELLO-REPRO-OK }
if not { echo R9-BOOTSTRAP-HELLO-REPRO-DIFF }
cd /devtool/kws
/tmp/r9-bootstrap-cargo-run /tmp/r9-bootstrap-cargo2.log /devtool/amd64/bin/cargo -Zhost-config -Ztarget-applies-to-host --config 'target-applies-to-host=false' --config 'build.rustc="/devtool/amd64/bin/rustc-stage2-host"' build --offline --locked --jobs 1 --workspace --exclude xtask --exclude x86_64 --exclude riscv64 '-Zbuild-std=core,alloc'
ST=$status
echo R9-BOOTSTRAP-STAGE2-KERNEL $ST
if(! ~ $ST '') { echo R9-BOOTSTRAP-FAIL stage2-kernel $ST; exit 1 }
cp /tmp/kernel-target/x86_64-unknown-none-elf/debug/x86_64 /rustc-bootstrap-built/x86_64-kernel-s2.elf
/amd64/bin/dd -if /sys/src/r9/rustc-bootstrap/snapnote -of /adm/ctl -trunc 0 -quiet 1
echo R9-BOOTSTRAP-STAGE2-KERNEL-OK
echo R9-BOOTSTRAP-BOOT2-DONE
RC
chmod 0755 "$BST/bootstrap2.rc"

# devtool sysroot overlay payload (the two aligned-64KiB-zero files).
OVL="$WORK/sysroot-overlay/amd64"
mkdir -p "$OVL/lib/rustlib/x86_64-unknown-r9/lib" \
	"$OVL/lib/rustlib/x86_64-unknown-none-elf/lib"
python3 - "$R9_RUST_SYSROOT" "$OVL" <<'PY'
import os, shutil, sys
root, overlay = sys.argv[1:3]
BLOCK = 65536
zero = b'\0' * BLOCK
for dirpath, _dirnames, filenames in os.walk(root):
    for name in filenames:
        p = os.path.join(dirpath, name)
        try:
            if os.path.getsize(p) < BLOCK:
                continue
            poisoned = False
            with open(p, 'rb') as h:
                while True:
                    chunk = h.read(BLOCK)
                    if len(chunk) < BLOCK:
                        break
                    if chunk == zero:
                        poisoned = True
                        break
        except OSError:
            continue
        if not poisoned:
            continue
        rel = os.path.relpath(p, root)
        dst = os.path.join(overlay, rel)
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        shutil.copy2(p, dst)
PY

strip_symlinks() {
	python3 - "$1" <<'SYMPY'
import os, shutil, sys
root = sys.argv[1]
if not os.path.isdir(root):
    raise SystemExit(0)
for dp, dns, fns in os.walk(root):
    for name in list(dns) + list(fns):
        p = os.path.join(dp, name)
        if not os.path.islink(p):
            continue
        target = os.path.realpath(p)
        os.unlink(p)
        if os.path.isdir(target):
            shutil.copytree(target, p, symlinks=False)
        else:
            shutil.copy2(target, p)
SYMPY
}
strip_symlinks "$STAGE/sys/src/r9/rustc-bootstrap"
strip_symlinks "$STAGE/sys/lib/llvm"
strip_symlinks "$STAGE/sys/lib/clang-resource"

# Pack the persistent bootstrap image.
R9_FOSSIL_SIZE_MIB="${R9_FOSSIL_SIZE_MIB:-12288}"
R9_FOSSIL_INDEX_MIB="${R9_FOSSIL_INDEX_MIB:-32}"
R9_FOSSIL_BUDGET_MIB="${R9_FOSSIL_BUDGET_MIB:-384}"
echo "== packing persistent Fossil image ($R9_FOSSIL_SIZE_MIB MiB)"
"$R9_MKFOSSIL" --from "$STAGE" --out "$WORK/fossil.img" \
	--size-mib "$R9_FOSSIL_SIZE_MIB" --index-out "$WORK/isect.img" \
	--index-mib "$R9_FOSSIL_INDEX_MIB" --budget-mib "$R9_FOSSIL_BUDGET_MIB" \
	>"$LOG/boot1-mkfossil.log" 2>&1 \
	|| { tail -40 "$LOG/boot1-mkfossil.log" >&2; err "mkfossil packing failed"; }
cat "$LOG/boot1-mkfossil.log"

# Machine shape: serial single-vCPU by default (mitigation experiment).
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
R9_SMP="${R9_SMP:-1}"
R9_MEM="${R9_MEM:-16384M}"
R9_BOOTSTRAP_TIMEOUT="${R9_BOOTSTRAP_TIMEOUT:-10800}"
R9_KERNEL="${R9_KERNEL:-$ROOT/target/x86_64-unknown-none-elf/debug/x86_64}"
[ -f "$R9_KERNEL" ] || err "baseline x86_64 kernel ELF missing at $R9_KERNEL"

if [ -z "${R9_ISO_BUILDER:-}" ]; then
	command -v nix >/dev/null 2>&1 || err "R9_ISO_BUILDER unset and nix unavailable"
	_iso_pkg=$( cd "$ROOT" && nix build --no-link --print-out-paths .#iso-builder ) \
		|| err "nix build .#iso-builder failed"
	R9_ISO_BUILDER="$_iso_pkg/bin/r9-iso-builder"
fi
[ -x "$R9_ISO_BUILDER" ] || err "R9_ISO_BUILDER=$R9_ISO_BUILDER is not executable"

make_initrd() {
	local out=$1 rustc_bin=$2 stage2_bin=$3
	local root="$WORK/initrd-root"
	rm -rf "$root"
	mkdir -p "$root"/bin "$root"/boot "$root"/dev "$root"/env "$root"/fd "$root"/proc "$root"/root "$root"/srv \
		"$root/devtool/amd64/bin" "$root/devtool/.cargo" "$root/devtool/kws/.cargo" "$root/devtool/sysroot-overlay" \
		"$root/devtool/uws/rustc-bootstrap/rust" "$root/devtool/uws/rustc-bootstrap/rustc_graphviz" "$root/devtool/vendor-rust"
	install -m 0755 "$R9_BOOT_ELF" "$root/boot/boot"
	install -m 0755 "$R9_FOSSILSRV_ELF" "$root/boot/fossilsrv"
	install -m 0755 "$R9_PAQFS_ELF" "$root/boot/paqfs"
	install -m 0755 "$rustc_bin" "$root/devtool/amd64/bin/rustc"
	if [ -n "$stage2_bin" ]; then
		install -m 0755 "$stage2_bin" "$root/devtool/amd64/bin/rustc-stage2"
		cat > "$root/devtool/amd64/bin/rustc-stage2-host" <<'RC'
#!/bin/rc
for(i in $*) {
	if(~ $i '--target') { exec /devtool/amd64/bin/rustc-stage2 $* }
}
exec /devtool/amd64/bin/rustc-stage2 '--sysroot' '/amd64/r9-sysroot' '-C' 'link-arg=-T/amd64/r9-sysroot/lib/rustlib/x86_64-unknown-r9/x86_64-r9-user.ld' '-C' 'link-arg=-zmax-page-size=4096' '-C' 'link-arg=-znoexecstack' '-C' 'codegen-units=1' '-C' 'debuginfo=0' '-Z' 'codegen-backend=llvm' $*
RC
		chmod 0755 "$root/devtool/amd64/bin/rustc-stage2-host"
	fi
	install -m 0755 "$R9_RUST_LLD" "$root/devtool/amd64/bin/rust-lld"
	install -m 0755 "$R9_CARGO_BIN" "$root/devtool/amd64/bin/cargo"
	install -m 0755 "$R9_CLANG_BIN" "$root/devtool/amd64/bin/clang"
	install -m 0755 "$R9_CLANGXX_BIN" "$root/devtool/amd64/bin/clang++"
	install -m 0755 "$R9_R9_BUILD_BIN" "$root/devtool/amd64/bin/r9-build"
	install -m 0755 "$R9_R9_GIT_ELF" "$root/devtool/amd64/bin/r9-git"
	copy_tree "$WORK/sysroot-overlay/amd64" "$root/devtool/sysroot-overlay/amd64"
	python3 - "$STAGE/lib/namespace" "$root" "$STAGE/amd64/r9-sysroot" "$R9_RUST_SYSROOT" <<'PY'
import os, re, shutil, sys
ns, root2, stage_sysroot, full_sysroot = sys.argv[1:5]
os.makedirs(os.path.join(root2, 'devtool', '.cargo'), exist_ok=True)
os.makedirs(os.path.join(root2, 'devtool', 'kws'), exist_ok=True)
for line in open(ns, errors='ignore'):
    m = re.match(r'bind(?: -a)? /sys/src/r9/(\S+) /devtool/(\S+)', line)
    if m:
        target = m.group(2)
        if target == 'vendor-rust' or target.startswith('vendor-rust/'):
            continue
        os.makedirs(os.path.join(root2, 'devtool', target), exist_ok=True)
for base in ('lib/rustlib/x86_64-unknown-r9', 'lib/rustlib/x86_64-unknown-none-elf'):
    full = os.path.join(full_sysroot, base)
    st = os.path.join(stage_sysroot, base)
    if not os.path.isdir(full):
        continue
    for dp, _dn, fns in os.walk(full):
        for fn in fns:
            p = os.path.join(dp, fn)
            rel = os.path.relpath(p, full)
            if not os.path.exists(os.path.join(st, rel)):
                dst = os.path.join(root2, 'devtool', 'sysroot-overlay', 'amd64', base, rel)
                os.makedirs(os.path.dirname(dst), exist_ok=True)
                shutil.copy2(p, dst)
PY
	python3 - "$BST/vendor-chunks" "$root/devtool/vendor-rust-mirror" <<'PYM'
import os, sys
chunks, out = sys.argv[1:3]
for ch in sorted(os.listdir(chunks)):
    cd = os.path.join(chunks, ch)
    if not os.path.isdir(cd):
        continue
    for d in sorted(os.listdir(cd)):
        if os.path.isdir(os.path.join(cd, d)):
            os.makedirs(os.path.join(out, ch, d), exist_ok=True)
PYM
	cp "$BST/cargo-config.toml" "$root/devtool/.cargo/config.toml"
	cat > "$root/devtool/kws/.cargo/config.toml" <<'CFG'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "/devtool/vendor-crates"

[build]
rustc = "/devtool/amd64/bin/rustc"
target = "/sys/src/r9/lib/x86_64-unknown-none-elf.json"
target-dir = "/tmp/kernel-target"

[host.x86_64-unknown-r9]
linker = "/sys/src/r9/rustc-bootstrap/bin/r9-host-link"

[target.x86_64-unknown-r9]
linker = "/sys/src/r9/rustc-bootstrap/bin/r9-host-link"

[target.x86_64-unknown-none-elf]
linker = "/sys/src/r9/rustc-bootstrap/bin/r9-host-link"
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
  "-C", "codegen-units=2",
  "-C", "debuginfo=0",
  "-Z", "codegen-backend=llvm",
]
CFG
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
make_initrd "$WORK/boot1-initrd.paq" "$R9_RUST_SYSROOT/bin/rustc" ""
compose_iso "$R9_KERNEL" "$WORK/boot1-iso" "$WORK/boot1-initrd.paq"

echo "== boot1: Stage-1 rustc builds Stage-2 rustc inside r9"
BOOT1_LOG="$LOG/boot1.log"
rm -f "$BOOT1_LOG"
set +e
R9_BOOTSTRAP_PHASE=1 R9_SMOKE_LOG="$BOOT1_LOG" \
R9_ISO="$WORK/boot1-iso/boot.iso" \
R9_FOSSIL_DISK="$WORK/fossil.img" R9_FOSSIL_INDEX_DISK="$WORK/isect.img" \
R9_QEMU="$R9_QEMU" R9_MACHINE="$R9_MACHINE" R9_CPU="$R9_CPU" R9_ACCEL="$R9_ACCEL" \
R9_MEM="$R9_MEM" R9_SMP="$R9_SMP" R9_RUN_TAG="rustc-bootstrap-x64-b1-$$" \
R9_BOOTSTRAP_TIMEOUT="$R9_BOOTSTRAP_TIMEOUT" \
expect "$SELF_DIR/rustc-bootstrap-x64.expect"
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
	{
		echo "rustc-bootstrap-x64: BLOCKED — Stage-2 rustc was not produced natively on r9"
		grep -aE "R9-BOOTSTRAP-(HELLO|GRAPHVIZ|STAGE2|FAIL|DONE)|error:vm|EntryIsNotTable|child shared map failed|failed to spawn work thread|panicked at|kernel halted|DataAbortSameEl|Unhandled interrupt" "$BOOT1_LOG" 2>/dev/null | tail -40 || true
	} >&2
	exit 1
fi

echo "== extracting Stage-2 rustc from boot1 Fossil image"
"$HELPER" extract "$WORK/fossil.img" "$WORK/isect.img" "$ART" \
	"rustc-bootstrap-built/bin/rustc" rustc-stage2 \
	>"$LOG/fossil-extract.log" 2>&1 \
	|| { cat "$LOG/fossil-extract.log" >&2; err "extracting Stage-2 rustc from Fossil image failed"; }
cat "$LOG/fossil-extract.log"
[ -s "$ART/rustc-stage2" ] || err "extracted Stage-2 rustc missing/empty"
chmod 0755 "$ART/rustc-stage2"
echo "== r9-elfcheck --deny-warnings (Stage-2 rustc)"
"$R9_ELFCHECK" --deny-warnings "$ART/rustc-stage2" \
	>"$LOG/r9-elfcheck-stage2.log" 2>&1 \
	|| { cat "$LOG/r9-elfcheck-stage2.log" >&2; err "Stage-2 rustc failed r9-elfcheck --deny-warnings"; }
cat "$LOG/r9-elfcheck-stage2.log"
grep -aq 'rustc_codegen_llvm' "$ART/rustc-stage2" || err "Stage-2 rustc lacks rustc_codegen_llvm symbols"
grep -aq 'rustc_codegen_cranelift' "$ART/rustc-stage2" || err "Stage-2 rustc lacks rustc_codegen_cranelift symbols"

# Build boot2 ISO with Stage-2 rustc at DEV_ROOT.
echo "== building boot2 initrd/ISO with Stage-2 rustc at DEV_ROOT"
make_initrd "$WORK/boot2-initrd.paq" "$R9_RUST_SYSROOT/bin/rustc" "$ART/rustc-stage2"
compose_iso "$R9_KERNEL" "$WORK/boot2-iso" "$WORK/boot2-initrd.paq"

echo "== boot2: Stage-2 rustc compiles rhello + kernel natively inside r9"
BOOT2_LOG="$LOG/boot2.log"
rm -f "$BOOT2_LOG"
set +e
R9_BOOTSTRAP_PHASE=2 R9_SMOKE_LOG="$BOOT2_LOG" \
R9_ISO="$WORK/boot2-iso/boot.iso" \
R9_FOSSIL_DISK="$WORK/fossil.img" R9_FOSSIL_INDEX_DISK="$WORK/isect.img" \
R9_QEMU="$R9_QEMU" R9_MACHINE="$R9_MACHINE" R9_CPU="$R9_CPU" R9_ACCEL="$R9_ACCEL" \
R9_MEM="$R9_MEM" R9_SMP="$R9_SMP" R9_RUN_TAG="rustc-bootstrap-x64-b2-$$" \
R9_BOOTSTRAP_TIMEOUT="$R9_BOOTSTRAP_TIMEOUT" \
expect "$SELF_DIR/rustc-bootstrap-x64.expect"
RC=$?
set -e
[ "$RC" -eq 0 ] || err "boot2 Stage-2 verification failed (capture: $BOOT2_LOG)"
echo "== rustc-bootstrap-x64: PASS — Stage-2 rustc built by Stage-1 on r9; hello/kernel/repro verified"
echo "R9-RUSTC-BOOTSTRAP-PASS"
exit 0
