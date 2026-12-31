#!/usr/bin/env bash
# Forced QEMU power-cut durability gate on x86_64 (q35 + virtio-blk).
#
# Boots a disposable ISO with two raw virtio-blk disks: sdF0 is the opt-in
# fstest raw-block probe device and sdF1 is the Fossil-backed mount.  For
# each cache leg (writeback/FLUSH and negotiated write-through) and each cut
# point in gates/storage/durability-powerfail.expect, QEMU is killed with
# SIGKILL at the acknowledged barrier marker (never a clean shutdown), then
# a fresh kernel/process reboots the same image as the independent reader.
#
# This records QEMU/model power-cut evidence, not physical-hardware evidence.
# Missing tools/venue fail explicitly; no host-only pass is substituted.
#
# Env:
#   R9_KERNEL_X64_PKG  kernel-x64 package (flake app exports it)
#   R9_ISO_BUILDER     r9-iso-builder (flake app exports it)
#   R9_GATE_OUT        default <root>/target/gates/durability-powerfail-x64
#   R9_ACCEL           kvm|tcg (no silent downgrade; default kvm)
#   R9_QEMU            default qemu-system-x86_64
#   R9_DURABILITY_DRY_RUN=1  validate the probe CLI/markers and fail before
#                       burning a boot (baseline RED mode)
set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/durability-powerfail-x64}"
R9_DRIVER="$R9_ROOT/gates/storage/durability-powerfail.expect"

err() { echo "error: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_ROOT/xtask/manifests/amd64/chain.toml" ] || err "chain.toml missing"
[ -f "$R9_ROOT/sys/src/libstd_r9/examples/fstest/src/main.rs" ] || err "fstest source missing"
[ -f "$R9_DRIVER" ] || err "R9_DRIVER=$R9_DRIVER missing"

CUTS="before-temp-data-flush after-temp-flush-before-rename after-rename-before-parent-sync after-parent-sync before-intent after-intent-before-effect after-effect-before-reply after-reply-before-response"
LEGS="writeback writethrough"

if [ "${R9_DURABILITY_DRY_RUN:-0}" = "1" ]; then
    command -v expect >/dev/null 2>&1 || err "dry-run: expect not in PATH (gate venue unavailable)"
    grep -q -- "--durability-probe" "$R9_ROOT/sys/src/libstd_r9/examples/fstest/src/main.rs" \
        || err "dry-run: baseline fstest has no --durability-probe CLI; the guest would refuse the probe and the raw-block recovery oracle cannot pass"
    grep -q -- "durability-barrier" "$R9_ROOT/sys/src/libstd_r9/examples/fstest/src/main.rs" \
        || err "dry-run: fstest does not print the durability-barrier markers"
    err "dry-run: fstest probe markers present but live QEMU venue not run in dry-run"
fi

for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER; do
    [ -n "${!v:-}" ] || err "$v unset — run via nix run .#boot-r9-durability-powerfail-x64"
done
[ -d "$R9_KERNEL_X64_PKG" ] || err "R9_KERNEL_X64_PKG=$R9_KERNEL_X64_PKG is not a directory"
[ -x "$R9_ISO_BUILDER" ] || err "R9_ISO_BUILDER=$R9_ISO_BUILDER not executable"
command -v expect >/dev/null 2>&1 || err "expect not in PATH — gate venue unavailable"
command -v cargo >/dev/null 2>&1 || err "cargo not in PATH"

R9_KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
if [ ! -f "$R9_KERNEL" ]; then
    R9_KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-x64.elf not found under $R9_KERNEL_X64_PKG"

R9_ACCEL="${R9_ACCEL:-kvm}"
case "$R9_ACCEL" in
    kvm)
        [ -e /dev/kvm ] || err "/dev/kvm absent and R9_ACCEL=kvm — set R9_ACCEL=tcg explicitly, no silent downgrade"
        R9_CPU="${R9_CPU:-host}"
        ;;
    tcg) R9_CPU="${R9_CPU:-qemu64}" ;;
    *) err "R9_ACCEL=$R9_ACCEL: want kvm|tcg" ;;
esac
R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"
command -v "$R9_QEMU" >/dev/null 2>&1 || err "R9_QEMU=$R9_QEMU not in PATH — gate venue unavailable"
R9_MACHINE="q35"
R9_MEM="${R9_MEM:-1024M}"
export KERNDATE="${KERNDATE:-$(date +%s)}"

mkdir -p "$R9_GATE_OUT"
WORK=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9dur-x64-$$-$(date +%s)"
# shellcheck disable=SC2329
cleanup() {
    status=$?
    pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
    rm -rf "$WORK"
    exit "$status"
}
trap cleanup EXIT

echo "== r9 root:      $R9_ROOT"
echo "== gate output:  $R9_GATE_OUT"
echo "== kernel:       $R9_KERNEL"
echo "== iso-builder:  $R9_ISO_BUILDER"
echo "== shape:        $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU mem=$R9_MEM"
echo "== cuts:         $CUTS"
echo "== legs:         $LEGS"

echo "== step 1/5: assembling chain + staging fossilsrv"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain ) \
    || err "chain image assembly failed"
R9_STAGE_SRC="$R9_ROOT/target/images/x86_64/chain.stage"
[ -d "$R9_STAGE_SRC" ] || err "$R9_STAGE_SRC missing after assembly"
( cd "$R9_ROOT" && cargo xtask std --arch x86-64 --program fossilsrv ) \
    || err "fossilsrv std build failed"
R9_FOSSIL_ELF="$R9_ROOT/target/std/x86_64/fossilsrv.elf"
[ -s "$R9_FOSSIL_ELF" ] || err "$R9_FOSSIL_ELF missing after std build"
STAGE="$WORK/stage"
cp -a "$R9_STAGE_SRC" "$STAGE"
chmod -R u+w "$STAGE"
mkdir -p "$STAGE/amd64/bin"
cp "$R9_FOSSIL_ELF" "$STAGE/amd64/bin/fossilsrv"
chmod 0755 "$STAGE/amd64/bin/fossilsrv"
CARGO_TARGET_DIR="$WORK/mkpaq-target" cargo build --quiet --locked --manifest-path "$R9_ROOT/tools/r9-mkpaqfs/Cargo.toml" \
    || err "r9-mkpaqfs build failed"
MKPAQFS="$WORK/mkpaq-target/debug/r9-mkpaqfs"
[ -x "$MKPAQFS" ] || err "$MKPAQFS missing"
IMAGE_PAQ="$WORK/chain.paq"
"$MKPAQFS" -o "$IMAGE_PAQ" "$STAGE" || err "chain packing failed"
[ -s "$IMAGE_PAQ" ] || err "$IMAGE_PAQ missing/empty"
"$R9_ISO_BUILDER" "$R9_KERNEL" "$WORK" --append="debug=proc" "$IMAGE_PAQ" bootfs.paq \
    || err "iso-builder failed"
R9_ISO="$WORK/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty"

echo "== step 2/5: building host fossilsrv and formatting the base Fossil image"
CARGO_TARGET_DIR="$WORK/host-target" cargo build --quiet --manifest-path "$R9_ROOT/sys/src/libstd_r9/examples/fossilsrv/Cargo.toml" \
    > "$WORK/host-fossilsrv.log" 2>&1 \
    || { tail -40 "$WORK/host-fossilsrv.log" >&2; err "host fossilsrv build failed"; }
HOST_FOSSILSRV="$WORK/host-target/debug/fossilsrv"
[ -x "$HOST_FOSSILSRV" ] || err "$HOST_FOSSILSRV missing"
BASE_RAW="$WORK/base-raw.img"
BASE_FOSSIL="$WORK/base-fossil.img"
truncate -s 64M "$BASE_RAW" || err "could not create raw probe base image"
truncate -s 64M "$BASE_FOSSIL" || err "could not create Fossil base image"
"$HOST_FOSSILSRV" --dev "$BASE_FOSSIL" --format --stdio </dev/null \
    > "$R9_GATE_OUT/format-fossil.log" 2>&1 \
    || { tail -20 "$R9_GATE_OUT/format-fossil.log" >&2; err "base Fossil image format failed"; }

clone_image() {
    src="$1"; dst="$2"; rm -f "$dst"
    if command -v cp >/dev/null 2>&1; then
        cp --reflink=auto "$src" "$dst" 2>/dev/null && return 0
        cp -c "$src" "$dst" 2>/dev/null && return 0
    fi
    cp "$src" "$dst"
}

hash_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

export R9_ISO R9_QEMU R9_MACHINE R9_CPU R9_ACCEL R9_MEM R9_RUN_TAG
export R9_FSTEST="/amd64/bin/fstest"
export R9_DURABILITY_RAW_PATH="#S/sdF0/data"
export R9_DURABILITY_FOSSIL_PATH="#S/sdF1/data"
export R9_DURABILITY_MOUNT_PATH="/mnt"

MATRIX="$R9_GATE_OUT/matrix.tsv"
printf 'arch\tleg\tcut\tcache_mode\traw_sha_before\traw_sha_after\n' > "$MATRIX"
echo "== step 3/5: running the cut matrix ($LEGS x $CUTS)"
for leg in $LEGS; do
    for cut in $CUTS; do
        case_dir="$WORK/${leg}-${cut}"
        mkdir -p "$case_dir"
        raw="$case_dir/raw.img"
        fossil="$case_dir/fossil.img"
        clone_image "$BASE_RAW" "$raw"
        clone_image "$BASE_FOSSIL" "$fossil"
        before=$(hash_file "$raw")
        cut_log="$R9_GATE_OUT/${leg}-${cut}-cut.log"
        verify_log="$R9_GATE_OUT/${leg}-${cut}-verify.log"
        export R9_DURABILITY_RAW_IMAGE="$raw" R9_DURABILITY_FOSSIL_IMAGE="$fossil"
        export R9_DURABILITY_LEG="$leg" R9_DURABILITY_CUT="$cut"
        export R9_DURABILITY_PHASE=cut R9_DURABILITY_LOG="$cut_log"
        echo "-- cut $leg/$cut"
        expect "$R9_DRIVER" > "$R9_GATE_OUT/${leg}-${cut}-cut.out" 2>&1 \
            || { tail -40 "$R9_GATE_OUT/${leg}-${cut}-cut.out" >&2; err "cut boot FAILED for $leg/$cut (capture: $cut_log)"; }
        after=$(hash_file "$raw")
        mode=$(grep -o '#S/sdF0: virtio-blk: [^\r]*' "$cut_log" | head -1 | tr -d '\r' | sed 's/[[:space:]]*$//' || true)
        [ -n "$mode" ] || mode="unknown"
        export R9_DURABILITY_PHASE=verify R9_DURABILITY_LOG="$verify_log"
        echo "-- verify $leg/$cut"
        expect "$R9_DRIVER" > "$R9_GATE_OUT/${leg}-${cut}-verify.out" 2>&1 \
            || { tail -40 "$R9_GATE_OUT/${leg}-${cut}-verify.out" >&2; err "verify boot FAILED for $leg/$cut (capture: $verify_log)"; }
        printf 'x64\t%s\t%s\t%s\t%s\t%s\n' "$leg" "$cut" "$mode" "$before" "$after" >> "$MATRIX"
    done
done

echo "== step 4/5: summary"
cat "$MATRIX"
echo "== step 5/5: durability-powerfail-x64 PASS — forced QEMU kills only (not physical hardware), captures retained at $R9_GATE_OUT"
exit 0
