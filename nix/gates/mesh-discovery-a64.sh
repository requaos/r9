#!/usr/bin/env bash
# nix/gates/mesh-discovery-a64.sh — the two-guest discovery, lifecycle and
# roaming gate (plan 06-13, DIST-09/10/11) on aarch64.
#
# Two QEMU guests on an L2 `-netdev stream` link: A exports a sealed 9P
# tree through factotum and runs `beacon`; B mounts A through the kernel's
# Noise client and runs `discover`.  The roles are driven by phase files
# under R9_GATE_OUT (the expect processes poll them on the host side).
#
# Env: R9_KERNEL_PKG, R9_HARVEY_DIR_ARM64, R9_MKPAQFS, R9_QEMU,
#      R9_ACCEL (hvf|tcg), R9_CPU, R9_GATE_OUT.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-discovery-a64}"
HARVEY="${R9_HARVEY_DIR_ARM64:-}"
err() { echo "error: $*" >&2; exit 1; }

[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_ARM64 unset — run via the flake app"
[ -f "$HARVEY/HARVEY-TREE" ] || err "$HARVEY is not the flake's arm64 tree"
[ -n "${R9_KERNEL_PKG:-}" ] || err "R9_KERNEL_PKG unset"
[ -n "${R9_MKPAQFS:-}" ] || err "R9_MKPAQFS unset"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT is not an r9 checkout"

R9_ACCEL="${R9_ACCEL:-}"
if [ -z "$R9_ACCEL" ]; then
    if [ "$(uname -s)" = Darwin ]; then R9_ACCEL=hvf; else R9_ACCEL=tcg; fi
fi
case "$R9_ACCEL" in
    hvf) R9_CPU="${R9_CPU:-host}" ;;
    tcg) R9_CPU="${R9_CPU:-cortex-a72}" ;;
    *) err "R9_ACCEL=$R9_ACCEL: want hvf|tcg" ;;
esac
R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/5: assembling image bootfs and both daemons"
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image bootfs ) \
    || err "bootfs image assembly failed"
INITRD="$R9_ROOT/target/images/aarch64/bootfs.paq"
[ -s "$INITRD" ] || err "$INITRD missing/empty"

KERNEL="$R9_KERNEL_PKG/kernel-virt.elf"
[ -f "$KERNEL" ] || KERNEL=$(find "$R9_KERNEL_PKG" -name 'kernel-virt.elf' -type f | head -1)
[ -n "$KERNEL" ] && [ -f "$KERNEL" ] || err "kernel-virt.elf not found"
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

echo "== step 2/5: generating the domain, both nodes and the two feeds"
DOMCTL_DIR="$R9_ROOT/sys/src/libstd_r9/examples/domctl"
[ -f "$DOMCTL_DIR/Cargo.toml" ] || err "domctl example missing"
( cd "$DOMCTL_DIR" && cargo build --quiet ) || err "host domctl build failed"
DOMCTL="$DOMCTL_DIR/target/debug/domctl"
[ -x "$DOMCTL" ] || err "$DOMCTL missing"
KEYS="$R9_GATE_OUT/keys"
rm -rf "$KEYS"
mkdir -p "$KEYS"
"$DOMCTL" init-ca dom=mesh kid=1 epoch=1 out="$KEYS" ca_key="$KEYS/ca.key" > "$KEYS/ca.out"
CA_LINE=$(grep '^key proto=mesh_ca ' "$KEYS/ca.out")
PSK=$(tr -d '\n' < "$KEYS/dom.psk")
AOUT=$("$DOMCTL" gen-node out="$KEYS/a.key")
APUB=$(printf '%s\n' "$AOUT" | sed -n 's/^pub=//p')
ANODE=$(printf '%s\n' "$AOUT" | sed -n 's/^node=//p')
BOUT=$("$DOMCTL" gen-node out="$KEYS/b.key")
BPUB=$(printf '%s\n' "$BOUT" | sed -n 's/^pub=//p')
BNODE=$(printf '%s\n' "$BOUT" | sed -n 's/^node=//p')
[ -n "$APUB" ] && [ -n "$ANODE" ] && [ -n "$BPUB" ] && [ -n "$BNODE" ] || err "gen-node failed"
ASIGN=$("$DOMCTL" sign-pub priv_file="$KEYS/a.key" | sed -n 's/^sign=//p')
BSIGN=$("$DOMCTL" sign-pub priv_file="$KEYS/b.key" | sed -n 's/^sign=//p')
[ -n "$ASIGN" ] && [ -n "$BSIGN" ] || err "sign-pub failed"
A_SERIAL=1
B_SERIAL=2
AID=$("$DOMCTL" issue-cert dom=mesh ca_key="$KEYS/ca.key" kid=1 pub="$APUB" serial="$A_SERIAL" groups=0x4 \
    out_dir="$KEYS/peers" priv_file="$KEYS/a.key" | grep '^key proto=mesh_id ' \
    | sed 's/ role=client / role=server /')
BID=$("$DOMCTL" issue-cert dom=mesh ca_key="$KEYS/ca.key" kid=1 pub="$BPUB" serial="$B_SERIAL" groups=0x4 \
    out_dir="$KEYS/peers" priv_file="$KEYS/b.key" | grep '^key proto=mesh_id ')
[ -n "$AID" ] && [ -n "$BID" ] || err "issue-cert failed"
{
    echo "$CA_LINE"
    echo "$AID"
    echo "key proto=mesh_peer dom=mesh !psk=$PSK"
} > "$KEYS/a.feed"
{
    echo "$CA_LINE"
    echo "$BID"
    echo "key proto=mesh_peer dom=mesh node=$ANODE rs=$APUB sign=$ASIGN !psk=$PSK"
    echo "key proto=mesh_peer dom=mesh !psk=$PSK"
} > "$KEYS/b.feed"
printf '%s\n' "$ANODE" > "$KEYS/a.node"
printf '%s\n' "$BNODE" > "$KEYS/b.node"

echo "== step 3/5: phase and capture files"
A_LOG="$R9_GATE_OUT/node-a.log"
B_LOG="$R9_GATE_OUT/node-b.log"
R9_A_READY="$R9_GATE_OUT/a-ready"
R9_STOP="$R9_GATE_OUT/stop"
R9_PHASE_STOP1="$R9_GATE_OUT/phase-stop1"
R9_PHASE_RESTART1="$R9_GATE_OUT/phase-restart1"
R9_PHASE_STOP2="$R9_GATE_OUT/phase-stop2"
R9_PHASE_RESTART2="$R9_GATE_OUT/phase-restart2"
R9_PHASE_ROAM="$R9_GATE_OUT/phase-roam"
R9_PHASE_MOUNTED="$R9_GATE_OUT/phase-mounted"
R9_PHASE_STOP="$R9_GATE_OUT/phase-stop"
rm -f "$A_LOG" "$B_LOG" "$R9_A_READY" "$R9_STOP" \
    "$R9_PHASE_STOP1" "$R9_PHASE_RESTART1" "$R9_PHASE_STOP2" \
    "$R9_PHASE_RESTART2" "$R9_PHASE_ROAM" "$R9_PHASE_MOUNTED" "$R9_PHASE_STOP"

R9_RUN_TAG="mesh-disc-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
    status=$?
    pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
    exit "$status"
}
trap cleanup EXIT

R9_MESH_SOCK="$R9_GATE_OUT/mesh.sock"
rm -f "$R9_MESH_SOCK"
echo "== step 4/5: Node A exporter + beacon and Node B mount + discover ($R9_ACCEL)"
export R9_KERNEL="$KERNEL" R9_DTB="$DTB" R9_INITRD="$INITRD"
export R9_QEMU R9_MACHINE="virt,gic-version=3" R9_CPU R9_ACCEL
export R9_MESH_VENUE=stream R9_MESH_SOCK
export R9_NIC="virtio-net-pci-non-transitional"
export R9_IPCONFIG="/arm64/bin/hipconfig"
export R9_RAMFS="/arm64/bin/ramfs"
export R9_HSLEEP="/arm64/bin/hsleep"
export R9_FACTOTUM="/arm64/bin/factotum"
export R9_A_FEED="$KEYS/a.feed" R9_B_FEED="$KEYS/b.feed"
export R9_A_NODE="$ANODE" R9_B_NODE="$BNODE"
export R9_A_IP="169.254.9.1" R9_B_IP="169.254.9.2" R9_ROAM_IP="169.254.9.11"
export R9_A_MAC="52:54:00:09:00:01" R9_B_MAC="52:54:00:09:00:02"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG" R9_A_READY R9_STOP
export R9_PHASE_STOP1 R9_PHASE_RESTART1 R9_PHASE_STOP2 R9_PHASE_RESTART2
export R9_PHASE_ROAM R9_PHASE_MOUNTED R9_PHASE_STOP
export R9_APPEND="meshscale=10"

R9_ROLE=a expect "$R9_ROOT/gates/mesh/two-vm-discovery.expect" \
    > "$R9_GATE_OUT/node-a.out" 2>&1 &
A_PID=$!
waited=0
while ! grep -q "mesh: announce ok" "$A_LOG" 2>/dev/null; do
    if ! kill -0 "$A_PID" 2>/dev/null; then
        wait "$A_PID" 2>/dev/null || true
        err "Node A exited before it announced (capture: $A_LOG, driver: $R9_GATE_OUT/node-a.out)"
    fi
    sleep 1
    waited=$((waited + 1))
    [ "$waited" -lt 600 ] || err "Node A never announced (capture: $A_LOG)"
done
R9_ROLE=b expect "$R9_ROOT/gates/mesh/two-vm-discovery.expect" \
    > "$R9_GATE_OUT/node-b.out" 2>&1 || RC_B=$?
RC_B=${RC_B:-0}
touch "$R9_STOP"
wait "$A_PID" || RC_A=$?
RC_A=${RC_A:-0}
[ "$RC_A" -eq 0 ] || err "mesh-discovery-a64: Node A failed (capture: $A_LOG)"
[ "$RC_B" -eq 0 ] || err "mesh-discovery-a64: Node B failed (capture: $B_LOG, driver: $R9_GATE_OUT/node-b.out)"
echo "== mesh-discovery-a64 PASS ($R9_ACCEL) — captures: $A_LOG / $B_LOG"
exit 0
