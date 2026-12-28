#!/usr/bin/env bash
# Canonical export/rexec two-guest gate on x86_64 QEMU (q35, stream L2).
# Guest A is the canonical export/rexec server; guest B is the client.
# Fixture inputs are generated fresh into the private run directory and
# staged into a per-run boot image: no secret enters Nix, argv or a log.
#
# Env: R9_KERNEL_X64_PKG, R9_ISO_BUILDER (required; the flake app exports
#      them); R9_ACCEL kvm (default) | tcg; R9_CPU; R9_QEMU; R9_GATE_OUT.
#
# usage: nix run .#boot-r9-canonical-export-rexec-x64   (from r9 repo root)
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/canonical-export-rexec-x64}"
TAG=canonical-export-rexec-x64

err() { echo "$TAG: FAILED at stage: $*" >&2; echo "error: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "setup — R9_ROOT=$R9_ROOT is not an r9 checkout"
for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER; do
    [ -n "${!v:-}" ] || err "setup — $v unset; run via the flake app (nix run .#boot-r9-canonical-export-rexec-x64)"
done

R9_ACCEL="${R9_ACCEL:-kvm}"
case "$R9_ACCEL" in
    kvm)
        [ -e /dev/kvm ] || err "setup — /dev/kvm absent and R9_ACCEL=kvm; set R9_ACCEL=tcg explicitly"
        R9_CPU="${R9_CPU:-host}"
        ;;
    tcg) R9_CPU="${R9_CPU:-qemu64}" ;;
    *) err "setup — R9_ACCEL=$R9_ACCEL: want kvm|tcg" ;;
esac
R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"

KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
[ -f "$KERNEL" ] || KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f 2>/dev/null | head -1 || true)
[ -n "$KERNEL" ] && [ -f "$KERNEL" ] || err "setup — kernel-x64.elf not found under $R9_KERNEL_X64_PKG"

mkdir -p "$R9_GATE_OUT"
echo "== step 1/5: assembling the x86_64 cpu image and coreutils"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image cpu ) || err "image — cpu assembly failed"
PAQ_STAGE="$R9_ROOT/target/images/x86_64/cpu.stage"
[ -d "$PAQ_STAGE" ] || err "image — $PAQ_STAGE missing"
( cd "$R9_ROOT" && cargo xtask std --arch x86-64 --program coreutils ) || err "image — coreutils build failed"
COREUTILS="$R9_ROOT/target/std/x86_64/coreutils.elf"
[ -f "$COREUTILS" ] || err "image — $COREUTILS missing"
( cd "$R9_ROOT" && cargo build --locked --quiet --release --manifest-path tools/r9-mkpaqfs/Cargo.toml ) \
    || err "image — mkpaqfs build failed"
MKPAQFS="$R9_ROOT/tools/r9-mkpaqfs/target/release/r9-mkpaqfs"
[ -x "$MKPAQFS" ] || err "image — $MKPAQFS missing"

echo "== step 2/5: generating fresh canonical fixture material"
KEYS="$R9_GATE_OUT/keys"
rm -rf "$KEYS"
mkdir -p "$KEYS"
chmod 700 "$KEYS"
"$R9_ROOT/gates/mesh/canonical-export-rexec-fixtures.sh" "$R9_ROOT" "$KEYS" canonical.r9 \
    || err "fixture — canonical fixture provisioning failed"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9x64canon-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
    status=$?
    if [ -n "${A_PID:-}" ]; then
        kill "$A_PID" 2>/dev/null || true
    fi
    pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
    rm -rf "$TMPD" "$KEYS"
    exit "$status"
}
trap cleanup EXIT

echo "== step 3/5: staging the per-run guest image"
STAGE="$TMPD/stage"
cp -R "$PAQ_STAGE" "$STAGE"
chmod -R u+w "$STAGE"
mkdir -p "$STAGE/is4" "$STAGE/usr/ada/lib"
cp -R "$KEYS/is4/." "$STAGE/is4/"
cp "$R9_ROOT/gates/mesh/canonical-export-rexec-guest-a.rc" "$STAGE/is4/"
cp "$R9_ROOT/gates/mesh/canonical-export-rexec-guest-b.rc" "$STAGE/is4/"
chmod 755 "$STAGE/is4/canonical-export-rexec-guest-a.rc" \
    "$STAGE/is4/canonical-export-rexec-guest-b.rc"
for alias in cp mv rm mkdir sleep kill chmod touch dd wc grep sed tee cmp; do
    install -m 0755 "$COREUTILS" "$STAGE/amd64/bin/$alias"
done
"$MKPAQFS" -o "$TMPD/guest.paq" "$STAGE" || err "image — guest paq bake failed"
[ -s "$TMPD/guest.paq" ] || err "image — guest.paq missing/empty"
"$R9_ISO_BUILDER" "$KERNEL" "$TMPD" "$TMPD/guest.paq" bootfs.paq || err "image — iso-builder failed"
[ -s "$TMPD/boot.iso" ] || err "image — $TMPD/boot.iso missing/empty"

echo "== step 4/5: launching guest A (server) and guest B (client) over the stream link ($R9_ACCEL)"
PHASE_DIR="$TMPD/phase"
mkdir -p "$PHASE_DIR"
A_LOG="$R9_GATE_OUT/node-a.log"
B_LOG="$R9_GATE_OUT/node-b.log"
R9_A_READY="$TMPD/ready"
R9_STOP="$TMPD/stop"
rm -f "$A_LOG" "$B_LOG" "$R9_A_READY" "$R9_STOP" "$R9_GATE_OUT"/node-?.out

export R9_ISO="$TMPD/boot.iso" R9_QEMU R9_MACHINE=q35 R9_CPU R9_ACCEL
export R9_MESH_SOCK="$TMPD/mesh.sock"
export R9_A_MAC="52:54:00:09:00:01" R9_B_MAC="52:54:00:09:00:02"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG"
export R9_A_READY R9_STOP R9_PHASE_DIR="$PHASE_DIR"

expect "$R9_ROOT/gates/mesh/canonical-export-rexec-a.expect" > "$R9_GATE_OUT/node-a.out" 2>&1 &
A_PID=$!
waited=0
while [ ! -f "$R9_A_READY" ]; do
    if ! kill -0 "$A_PID" 2>/dev/null; then
        wait "$A_PID" 2>/dev/null || true
        tail -n 40 "$R9_GATE_OUT/node-a.out" >&2 || true
        err "node-a — exited before setup (capture: $A_LOG)"
    fi
    sleep 1
    waited=$((waited + 1))
    [ "$waited" -lt 1200 ] || err "node-a — setup timeout (capture: $A_LOG)"
done

set +e
expect "$R9_ROOT/gates/mesh/canonical-export-rexec-b.expect" > "$R9_GATE_OUT/node-b.out" 2>&1
RC_B=$?
touch "$R9_STOP"
wait "$A_PID"
RC_A=$?
set -e
[ "$RC_A" -eq 0 ] || {
    tail -n 60 "$R9_GATE_OUT/node-a.out" >&2 || true
    err "node-a — driver failed (capture: $A_LOG, driver: $R9_GATE_OUT/node-a.out)"
}
[ "$RC_B" -eq 0 ] || {
    tail -n 60 "$R9_GATE_OUT/node-b.out" >&2 || true
    err "node-b — driver failed (capture: $B_LOG, driver: $R9_GATE_OUT/node-b.out)"
}
grep -q "ce-a: SETUP-OK" "$A_LOG" || err "node-a — server setup marker missing"
grep -q "ce-b: NEGATIVE-OK" "$B_LOG" || err "node-b — negative marker missing"

echo "== step 5/5: evidence checks"
grep -q "ce-b: EXPORT-OK" "$B_LOG" || err "node-b — writable export marker missing"
grep -q "ce-b: ISOLATION-OK" "$B_LOG" || err "node-b — live namespace isolation marker missing"
grep -q "ce-b: CLIENTS-REBIND-OK" "$B_LOG" || err "node-b — multi-client/rebind marker missing"
grep -q "ce-b: DEMOTE-OK" "$B_LOG" || err "node-b — successor demotion marker missing"
grep -q "ce-b: QUOTA-OK" "$B_LOG" || err "node-b — quota marker missing"
grep -q "ce-b: REXEC-IO-OK" "$B_LOG" || err "node-b — rexec stdio/exit marker missing"
grep -q "ce-b: REXEC-CONCURRENT-OK" "$B_LOG" || err "node-b — concurrent rexec marker missing"
grep -q "ce-b: UNAUTH-OK" "$B_LOG" || err "node-b — unauthorized no-spawn marker missing"
grep -q "ce-b: REV-LEAF-OK" "$B_LOG" || err "node-b — leaf revocation marker missing"
grep -q "ce-b: REV-PARENT-OK" "$B_LOG" || err "node-b — parent revocation marker missing"
grep -q "ce-b: REV-UID-OK" "$B_LOG" || err "node-b — uid revocation marker missing"
if grep -Eq 'capuse|factotum_rpc=|required_groups=' "$A_LOG" "$B_LOG"; then
    err "capture — legacy field or capuse observed in guest output"
fi

echo "$TAG: ALL STAGES PASS — fresh canonical protected profiles and witnessed publication timeline, writable arbitrary-root export through #m/ctl mount with nested mount/union isolation, two clients/rebind, successor demotion and quota, leaf/parent/UID revocation, rx/rexec stdio/exit, concurrency, unauthorized no-spawn and legacy rejection"
exit 0
