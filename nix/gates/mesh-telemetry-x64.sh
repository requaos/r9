#!/usr/bin/env bash
# Symmetric x86_64 two-guest mesh telemetry gate (M6.1).
#
# Two q35 guests on a QEMU stream link: A loads a signed R9RBAC01 policy
# through #m/ctl and exports the sealed root; B runs the production meshviz
# live probe factory and asserts one authorized R9MS row over the real wire.
#
# Env: R9_KERNEL_X64_PKG, R9_ISO_BUILDER, R9_QEMU, R9_ACCEL, R9_CPU,
#      R9_GATE_OUT.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-telemetry-x64}"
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
echo "== step 1/4: assembling image chain (including meshviz)"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain ) \
    || err "chain image assembly failed"
PAQ="$R9_ROOT/target/images/x86_64/chain.paq"
[ -s "$PAQ" ] || err "$PAQ missing/empty"
KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
[ -f "$KERNEL" ] || KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f | head -1)
[ -n "$KERNEL" ] && [ -f "$KERNEL" ] || err "kernel-x64.elf not found"
TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
"$R9_ISO_BUILDER" "$KERNEL" "$TMPD" --append=meshscale=10 "$PAQ" bootfs.paq \
    || err "iso-builder failed"
ISO="$TMPD/boot.iso"
[ -s "$ISO" ] || err "$ISO missing/empty"

echo "== step 2/4: generating mesh domain, feeds, and signed RBAC policy"
DOMCTL_DIR="$R9_ROOT/sys/src/libstd_r9/examples/domctl"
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
C2OUT=$("$DOMCTL" gen-node out="$KEYS/c2.key")
C2PUB=$(printf '%s\n' "$C2OUT" | sed -n 's/^pub=//p')
C3OUT=$("$DOMCTL" gen-node out="$KEYS/c3.key")
C3PUB=$(printf '%s\n' "$C3OUT" | sed -n 's/^pub=//p')
[ -n "$APUB" ] && [ -n "$ANODE" ] && [ -n "$BPUB" ] && [ -n "$BNODE" ] || err "gen-node failed"
[ -n "$C2PUB" ] && [ -n "$C3PUB" ] || err "gen-node failed"
ASIGN=$("$DOMCTL" sign-pub priv_file="$KEYS/a.key" | sed -n 's/^sign=//p')
BSIGN=$("$DOMCTL" sign-pub priv_file="$KEYS/b.key" | sed -n 's/^sign=//p')
[ -n "$ASIGN" ] && [ -n "$BSIGN" ] || err "sign-pub failed"
AID=$("$DOMCTL" issue-cert dom=mesh ca_key="$KEYS/ca.key" kid=1 pub="$APUB" serial=1 uid=1001 groups=0x4 \
    out_dir="$KEYS/peers" priv_file="$KEYS/a.key" | grep '^key proto=mesh_id ' \
    | sed 's/ role=client / role=server /')
B1ID=$("$DOMCTL" issue-cert dom=mesh ca_key="$KEYS/ca.key" kid=1 pub="$BPUB" serial=2 uid=1001 groups=0x4 \
    out_dir="$KEYS/peers" priv_file="$KEYS/b.key" | grep '^key proto=mesh_id ')
B2ID=$("$DOMCTL" issue-cert dom=mesh ca_key="$KEYS/ca.key" kid=1 pub="$C2PUB" serial=3 uid=1002 groups=0x4 \
    out_dir="$KEYS/peers" priv_file="$KEYS/c2.key" | grep '^key proto=mesh_id ')
B3ID=$("$DOMCTL" issue-cert dom=mesh ca_key="$KEYS/ca.key" kid=1 pub="$C3PUB" serial=4 uid=1003 groups=0x4 \
    out_dir="$KEYS/peers" priv_file="$KEYS/c3.key" | grep '^key proto=mesh_id ')
[ -n "$AID" ] && [ -n "$B1ID" ] && [ -n "$B2ID" ] && [ -n "$B3ID" ] || err "issue-cert failed"
printf '%s' "$B1ID" > "$KEYS/b1.id"
printf '%s' "$B2ID" > "$KEYS/b2.id"
printf '%s' "$B3ID" > "$KEYS/b3.id"
{
    echo "$CA_LINE"
    echo "$AID"
    echo "key proto=mesh_peer dom=mesh !psk=$PSK"
} > "$KEYS/a.feed"
{
    echo "$CA_LINE"
    echo "$B1ID"
    echo "key proto=mesh_peer dom=mesh node=$ANODE rs=$APUB sign=$ASIGN !psk=$PSK"
    echo "key proto=mesh_peer dom=mesh !psk=$PSK"
} > "$KEYS/b.feed"
printf '%s\n' 4242424242424242424242424242424242424242424242424242424242424242 > "$KEYS/rbac.key"
"$DOMCTL" rbac compile --dom mesh --nix "$R9_ROOT/gates/mesh/rbac-telemetry.nix" \
    --out "$KEYS/rbac.policy" --key "$KEYS/rbac.key" --kid 1 --epoch 1 >/dev/null \
    || err "rbac policy compile failed"
RBAC_KEY=$("$DOMCTL" sign-pub priv_file="$KEYS/rbac.key" | sed -n 's/^sign=//p')
[ -n "$RBAC_KEY" ] || err "rbac trust key missing"
od -An -v -tx1 "$KEYS/rbac.policy" | tr -d ' \n' > "$KEYS/rbac1.hex"
"$DOMCTL" rbac compile --dom mesh --nix "$R9_ROOT/gates/mesh/rbac-telemetry-v2.nix" \
    --out "$KEYS/rbac.policy" --key "$KEYS/rbac.key" --kid 1 --epoch 1 >/dev/null \
    || err "rbac v2 policy compile failed"
od -An -v -tx1 "$KEYS/rbac.policy" | tr -d ' \n' > "$KEYS/rbac2.hex"
[ -s "$KEYS/rbac1.hex" ] && [ -s "$KEYS/rbac2.hex" ] || err "rbac policy hex missing"

A_LOG="$R9_GATE_OUT/node-a.log"
B_LOG="$R9_GATE_OUT/node-b.log"
R9_A_READY="$R9_GATE_OUT/a-ready"
R9_STOP="$R9_GATE_OUT/stop"
rm -f "$A_LOG" "$B_LOG" "$R9_A_READY" "$R9_STOP"

R9_RUN_TAG="mesh-tel-x64-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
    status=$?
    pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
    rm -rf "$TMPD"
    exit "$status"
}
trap cleanup EXIT

echo "== step 3/4: A policy+exporter and B meshviz live probe ($R9_ACCEL)"
export R9_ISO R9_KERNEL="" R9_DTB="" R9_INITRD=""
export R9_QEMU R9_MACHINE="q35" R9_CPU R9_ACCEL
export R9_NIC="virtio-net-pci-non-transitional"
export R9_IPCONFIG="/amd64/bin/hipconfig"
export R9_RAMFS="/amd64/bin/ramfs"
export R9_FACTOTUM="/amd64/bin/factotum"
export R9_MESH_VENUE=stream R9_MESH_SOCK="$R9_GATE_OUT/mesh.sock"
rm -f "$R9_MESH_SOCK"
export R9_A_FEED="$KEYS/a.feed" R9_B_FEED="$KEYS/b.feed"
export R9_A_NODE="$ANODE" R9_B_NODE="$BNODE"
export R9_A_IP="169.254.9.1" R9_B_IP="169.254.9.2"
export R9_A_MAC="52:54:00:09:10:01" R9_B_MAC="52:54:00:09:10:02"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG" R9_A_READY R9_STOP
export R9_A_POLICY_HEX="$KEYS/rbac1.hex" R9_A_POLICY2_HEX="$KEYS/rbac2.hex"
export R9_A_POLICY_KEY="$RBAC_KEY"
export R9_B1_ID="$KEYS/b1.id" R9_B2_ID="$KEYS/b2.id" R9_B3_ID="$KEYS/b3.id"
export R9_B_FIRST="$R9_GATE_OUT/b-first" R9_A_REQUOTED="$R9_GATE_OUT/a-requoted"
rm -f "$R9_B_FIRST" "$R9_A_REQUOTED"
export R9_APPEND="meshscale=10"

R9_ROLE=a expect "$R9_ROOT/gates/mesh/two-vm-telemetry.expect" \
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
R9_ROLE=b expect "$R9_ROOT/gates/mesh/two-vm-telemetry.expect" \
    > "$R9_GATE_OUT/node-b.out" 2>&1 || RC_B=$?
RC_B=${RC_B:-0}
touch "$R9_STOP"
wait "$A_PID" || RC_A=$?
RC_A=${RC_A:-0}
if [ "$RC_A" -ne 0 ] || [ "$RC_B" -ne 0 ]; then
    cat "$A_LOG.stages" "$B_LOG.stages" 2>/dev/null >&2 || true
fi
[ "$RC_A" -eq 0 ] || err "mesh-telemetry-x64: Node A failed (capture: $A_LOG)"
[ "$RC_B" -eq 0 ] || err "mesh-telemetry-x64: Node B failed (capture: $B_LOG, driver: $R9_GATE_OUT/node-b.out)"
echo "== step 4/4: verified"
echo "== mesh-telemetry-x64 PASS ($R9_ACCEL) — captures: $A_LOG / $B_LOG"
exit 0
