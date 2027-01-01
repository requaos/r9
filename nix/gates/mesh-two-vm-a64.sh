#!/usr/bin/env bash
# Unprivileged two-guest mesh check on aarch64.
#
# Two QEMU virt guests on slirp (no root, no host bridge): Node A carries
# hostfwd host 19564 -> guest 564; Node B dials 10.0.2.2:19564, mounts
# the exported tree at /mnt and executes /mnt/arm64/bin/rhello.
#
# Env: R9_KERNEL_PKG, R9_QEMU,
#      R9_ACCEL (hvf|tcg), R9_CPU, R9_GATE_OUT.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-two-vm-a64}"
err() { echo "error: $*" >&2; exit 1; }
[ -n "${R9_KERNEL_PKG:-}" ] || err "R9_KERNEL_PKG unset"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT is not an r9 checkout"
R9_ACCEL="${R9_ACCEL:-tcg}"
case "$R9_ACCEL" in
    hvf) R9_CPU="${R9_CPU:-host}" ;;
    tcg) R9_CPU="${R9_CPU:-cortex-a72}" ;;
    *) err "R9_ACCEL=$R9_ACCEL: want hvf|tcg" ;;
esac
R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/3: assembling image bootfs"
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image bootfs ) \
    || err "bootfs image assembly failed"
INITRD="$R9_ROOT/target/images/aarch64/bootfs.paq"
[ -s "$INITRD" ] || err "$INITRD missing/empty"

KERNEL="$R9_KERNEL_PKG/kernel-virt.elf"
[ -f "$KERNEL" ] || KERNEL=$(find "$R9_KERNEL_PKG" -name 'kernel-virt.elf' -type f | head -1)
[ -n "$KERNEL" ] && [ -f "$KERNEL" ] || err "kernel-virt.elf not found"

MESHSETUP_DIR="$R9_ROOT/sys/src/libstd_r9/examples/meshsetup"
( cd "$MESHSETUP_DIR" && cargo build --quiet ) || err "host meshsetup build failed"
MESHSETUP="$MESHSETUP_DIR/target/debug/meshsetup"
[ -x "$MESHSETUP" ] || err "$MESHSETUP missing"
KEYS="$R9_GATE_OUT/keys"
rm -rf "$KEYS"
mkdir -p "$KEYS"
chmod 700 "$KEYS"
(od -An -N 32 -tx1 /dev/urandom | tr -d ' \n'; printf '\n') > "$KEYS/meshsetup.pw"
chmod 600 "$KEYS/meshsetup.pw"
"$MESHSETUP" create --root "$KEYS/mesh" --domain mesh --user glenda --uid 1001 \
    --groups cpu_access,compute,import --address 127.0.0.1 --port 17010 \
    --password-file "$KEYS/meshsetup.pw" --stage-only --no-start-cpusrv \
    > "$KEYS/create.out" || err "meshsetup create failed"
MESH_STATE="$KEYS/mesh/adm/mesh/mesh"
[ -f "$MESH_STATE/state" ] || err "canonical mesh state missing"
R9_DRIVER_FIXTURES="$R9_ROOT/gates/mesh/driver-fixtures.sh"
# shellcheck source=gates/mesh/driver-shell.sh
# shellcheck disable=SC1091
source "$R9_ROOT/gates/mesh/driver-shell.sh"
r9_driver_client b glenda glenda 1001 cpu_access,compute,import || err "meshsetup invite B failed"
"$R9_DRIVER_FIXTURES" stage "$MESH_STATE" - "$KEYS/driver" \
    || err "protected-profile/publication fixture packaging failed"
TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
DOMSTATE_FIXTURE="$TMPD/domstate-fixture"
( cd "$R9_ROOT" && cargo run --quiet --manifest-path sys/src/libstd_r9/examples/domstate/Cargo.toml -- \
    fixture --out "$DOMSTATE_FIXTURE" --loopback ) || err "domstate fixture generate failed"
[ -s "$DOMSTATE_FIXTURE/membership.bin" ] || err "domstate fixture membership missing"
STAGE_SEED="$TMPD/stage-seed"
cp -a "$R9_ROOT/target/images/aarch64/bootfs.stage" "$STAGE_SEED"
chmod -R u+w "$STAGE_SEED"
mkdir -p "$STAGE_SEED/mesh/domstate"
cp -R "$DOMSTATE_FIXTURE/." "$STAGE_SEED/mesh/domstate/"
cat > "$STAGE_SEED/mesh/quota-a.cfg" <<'CFG'
slot=0
incarnation=101
bytes=10000000
ops=1000000
fids=1000
fixture=/mesh/domstate
CFG
for i in 0 1 2; do
    truncate -s 8M "$TMPD/r$i.img" || err "could not create domstate replica $i disk"
done
R9_MESH_DOMSTATE_DISKS="$TMPD/r0.img:$TMPD/r1.img:$TMPD/r2.img"
export R9_MESH_DOMSTATE_DISKS
"$R9_DRIVER_FIXTURES" image "$STAGE_SEED" \
    "$KEYS/driver" "$TMPD/bootfs.paq" || err "fixture image assembly failed"
INITRD="$TMPD/bootfs.paq"

DTB_SRC=$(find "$R9_KERNEL_PKG" -name 'virt-gicv3.dtb' -type f | head -1)
[ -n "$DTB_SRC" ] || err "virt-gicv3.dtb not found"
DTB="$R9_GATE_OUT/virt-patched.dtb"
cp "$DTB_SRC" "$DTB"
chmod u+w "$DTB"
SIZE=$(wc -c < "$INITRD" | tr -d ' ')
START=$((0x48000000)); END=$((START + SIZE))
fdtput -t x "$DTB" /chosen linux,initrd-start \
    "$(printf '0x%x' $((START >> 32)))" "$(printf '0x%x' $((START & 0xffffffff)))"
fdtput -t x "$DTB" /chosen linux,initrd-end \
    "$(printf '0x%x' $((END >> 32)))" "$(printf '0x%x' $((END & 0xffffffff)))"

R9_RUN_TAG="mesh-a64-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
    status=$?
    pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
    rm -rf "$TMPD" "$KEYS"
    exit "$status"
}
trap cleanup EXIT

A_LOG="$R9_GATE_OUT/node-a.log"
B_LOG="$R9_GATE_OUT/node-b.log"
rm -f "$A_LOG" "$B_LOG"

echo "== step 2/3: Node A exporter + Node B mount/exec (slirp, $R9_ACCEL)"
export R9_KERNEL="$KERNEL" R9_DTB="$DTB" R9_INITRD="$INITRD"
export R9_ISO=""
export R9_QEMU R9_MACHINE="virt,gic-version=3" R9_CPU R9_ACCEL
export R9_IPCONFIG="/arm64/bin/hipconfig"
export R9_RAMFS="/arm64/bin/ramfs" R9_FACTOTUM="/arm64/bin/factotum" R9_IMAGE_ARCH=arm64
export R9_BIN="/mnt/arm64/bin/rhello"
export R9_MOUNT="/mnt"
export R9_NIC="virtio-net-pci-non-transitional"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG"

echo "== step 3/3: the two-vm driver"
set +e
expect "$R9_ROOT/gates/mesh/two-vm-virtionet.expect"
RC=$?
set -e
[ "$RC" -eq 0 ] || err "mesh-two-vm-a64 FAILED (captures: $A_LOG $B_LOG)"
echo "== mesh-two-vm-a64 PASS — captures retained at $A_LOG / $B_LOG"
exit 0
