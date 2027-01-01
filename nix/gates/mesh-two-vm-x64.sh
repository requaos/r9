#!/usr/bin/env bash
# Unprivileged two-guest mesh check on x86_64.
#
# Two q35 guests on slirp: Node A carries hostfwd host 19564 -> guest 564;
# Node B dials 10.0.2.2:19564, mounts /mnt and executes
# /mnt/amd64/bin/rhello.
#
# Env: R9_KERNEL_X64_PKG, R9_ISO_BUILDER, R9_QEMU, R9_ACCEL (kvm|tcg),
#      R9_CPU, R9_GATE_OUT.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-two-vm-x64}"
err() { echo "error: $*" >&2; exit 1; }
for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER; do
    [ -n "${!v:-}" ] || err "$v unset — run via the flake app"
done
R9_ACCEL="${R9_ACCEL:-tcg}"
case "$R9_ACCEL" in
    kvm) R9_CPU="${R9_CPU:-host}" ;;
    tcg) R9_CPU="${R9_CPU:-qemu64}" ;;
    *) err "R9_ACCEL=$R9_ACCEL: want kvm|tcg" ;;
esac
R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/3: assembling image chain"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain ) \
    || err "chain image assembly failed"
PAQ="$R9_ROOT/target/images/x86_64/chain.paq"
[ -s "$PAQ" ] || err "$PAQ missing/empty"

KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
[ -f "$KERNEL" ] || KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f | head -1)
[ -n "$KERNEL" ] && [ -f "$KERNEL" ] || err "kernel-x64.elf not found"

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
cp -a "$R9_ROOT/target/images/x86_64/chain.stage" "$STAGE_SEED"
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
    "$KEYS/driver" "$TMPD/guest.paq" || err "fixture image assembly failed"
R9_RUN_TAG="mesh-x64-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
    status=$?
    pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
    rm -rf "$TMPD" "$KEYS"
    exit "$status"
}
trap cleanup EXIT

"$R9_ISO_BUILDER" "$KERNEL" "$TMPD" "$TMPD/guest.paq" bootfs.paq || err "iso-builder failed"
ISO="$TMPD/boot.iso"
[ -s "$ISO" ] || err "$ISO missing/empty"

A_LOG="$R9_GATE_OUT/node-a.log"
B_LOG="$R9_GATE_OUT/node-b.log"
rm -f "$A_LOG" "$B_LOG"

echo "== step 2/3: Node A exporter + Node B mount/exec (slirp, $R9_ACCEL)"
export R9_ISO="$ISO" R9_KERNEL="" R9_DTB="" R9_INITRD=""
export R9_QEMU R9_MACHINE="q35" R9_CPU R9_ACCEL
export R9_IPCONFIG="/amd64/bin/hipconfig"
export R9_RAMFS="/amd64/bin/ramfs" R9_FACTOTUM="/amd64/bin/factotum" R9_IMAGE_ARCH=amd64
export R9_BIN="/mnt/amd64/bin/rhello"
export R9_MOUNT="/mnt"
# The kernel drives virtio 1.0 alone and rejects a transitional card at PCI
# discovery (1af4:1000, "transitional, modern-only"): the guest would boot
# with no NIC and hipconfig would die "devether: no ether0".
export R9_NIC="virtio-net-pci-non-transitional"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG"

echo "== step 3/3: the two-vm driver"
set +e
expect "$R9_ROOT/gates/mesh/two-vm-virtionet.expect"
RC=$?
set -e
[ "$RC" -eq 0 ] || err "mesh-two-vm-x64 FAILED (capture: $A_LOG)"
echo "== mesh-two-vm-x64 PASS — capture retained at $A_LOG"
exit 0
