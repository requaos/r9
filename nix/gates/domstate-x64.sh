#!/usr/bin/env bash
# Live four-VM domstate service/client gate on x86_64 (plan 06-19).
#
# Three replica guests (virtio-blk disk each) and one serving-node client
# guest share a vde_switch L2 segment on q35/KVM (or explicit TCG).  Each
# replica runs the native /amd64/bin/domstate Noise-authenticated service
# over its own durable raw disk.  The client proves quorum writes/reads
# with one replica down, follower redirect/idempotent retry after leader
# change, follower snapshot catch-up, persisted-endpoint discovery outage,
# no-quorum new write refusal with one replica left, detached adoption
# gating, and migration-record retry.
#
# Env: R9_KERNEL_X64_PKG, R9_ISO_BUILDER, R9_QEMU, R9_ACCEL (kvm|tcg),
#      R9_CPU, R9_VDE_SWITCH, R9_GATE_OUT.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/domstate-x64}"
R9_DRIVER="$R9_ROOT/gates/mesh/four-vm-domstate.expect"

err() { echo "domstate-x64: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_DRIVER" ] || err "missing $R9_DRIVER"
for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER; do
    [ -n "${!v:-}" ] || err "$v unset — run via nix run .#boot-r9-domstate-x64"
done
[ -d "$R9_KERNEL_X64_PKG" ] || err "R9_KERNEL_X64_PKG=$R9_KERNEL_X64_PKG is not a directory"
[ -x "$R9_ISO_BUILDER" ] || err "R9_ISO_BUILDER=$R9_ISO_BUILDER not executable"
R9_VDE_SWITCH="${R9_VDE_SWITCH:-vde_switch}"
command -v "$R9_VDE_SWITCH" >/dev/null 2>&1 || err "$R9_VDE_SWITCH not in PATH"
command -v expect >/dev/null 2>&1 || err "expect not in PATH — gate venue unavailable"
command -v cargo >/dev/null 2>&1 || err "cargo not in PATH"
R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"
command -v "$R9_QEMU" >/dev/null 2>&1 || err "$R9_QEMU not in PATH"

R9_ACCEL="${R9_ACCEL:-kvm}"
case "$R9_ACCEL" in
    kvm)
        [ -e /dev/kvm ] || err "/dev/kvm absent and R9_ACCEL=kvm — set R9_ACCEL=tcg explicitly, no silent downgrade"
        R9_CPU="${R9_CPU:-host}"
        ;;
    tcg) R9_CPU="${R9_CPU:-qemu64}" ;;
    *) err "R9_ACCEL=$R9_ACCEL: want kvm|tcg" ;;
esac

KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
[ -f "$KERNEL" ] || KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f | head -1)
[ -n "$KERNEL" ] && [ -f "$KERNEL" ] || err "kernel-x64.elf not found under $R9_KERNEL_X64_PKG"
R9_KERNEL="$KERNEL"

mkdir -p "$R9_GATE_OUT"
rm -f "$R9_GATE_OUT"/r0.{net,ready,kill,start,killed,pid,qemu.pid,log,expect.out} \
      "$R9_GATE_OUT"/r1.{net,ready,kill,start,killed,pid,qemu.pid,log,expect.out} \
      "$R9_GATE_OUT"/r2.{net,ready,kill,start,killed,pid,qemu.pid,log,expect.out} \
      "$R9_GATE_OUT"/client.{pid,qemu.pid,log,expect.out} "$R9_GATE_OUT/launch" "$R9_GATE_OUT/vde.log"
WORK=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="domstate-x64-$$-$(date +%s)"
R9_VDE_CTL="$WORK/vde.ctl"
R9_VDE_PID="$WORK/vde.pid"
EXPECT_PIDS=()
# shellcheck disable=SC2329
cleanup() {
    status=$?
    for pid in "${EXPECT_PIDS[@]:-}"; do
        [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
    done
    for f in "$R9_GATE_OUT"/r0.qemu.pid "$R9_GATE_OUT"/r1.qemu.pid \
             "$R9_GATE_OUT"/r2.qemu.pid "$R9_GATE_OUT"/client.qemu.pid; do
        if [ -f "$f" ]; then
            pid=$(tr -d '[:space:]' < "$f" || true)
            [ -n "$pid" ] && kill -KILL "$pid" 2>/dev/null || true
        fi
    done
    if [ -f "$R9_VDE_PID" ]; then
        kill "$(cat "$R9_VDE_PID")" 2>/dev/null || true
    fi
    rm -rf "$WORK"
    exit "$status"
}
trap cleanup EXIT

echo "== domstate-x64: root=$R9_ROOT out=$R9_GATE_OUT accel=$R9_ACCEL cpu=$R9_CPU"
echo "== step 1/6: building native domstate + chain image"
( cd "$R9_ROOT" && cargo xtask std --arch x86-64 --program domstate ) \
    || err "domstate std build failed"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain ) \
    || err "chain image assembly failed"
STAGE_SRC="$R9_ROOT/target/images/x86_64/chain.stage"
[ -d "$STAGE_SRC" ] || err "$STAGE_SRC missing after assembly"
STAGE="$WORK/stage"
cp -a "$STAGE_SRC" "$STAGE"
chmod -R u+w "$STAGE"
[ -x "$STAGE/amd64/bin/domstate" ] || err "staged /amd64/bin/domstate missing"
# The driver clears /tmp/domstate-stop with `rm` between replica restarts; the
# chain image ships no rm (the cpu manifest does), so stage the coreutils
# multicall alias into this guest copy.
[ -f "$R9_ROOT/target/std/x86_64/coreutils.elf" ] \
    || err "target/std/x86_64/coreutils.elf missing after chain assembly"
install -m 0755 "$R9_ROOT/target/std/x86_64/coreutils.elf" "$STAGE/amd64/bin/rm"

echo "== step 2/6: generating the signed three-member fixture"
FIXTURE="$WORK/domstate-fixture"
( cd "$R9_ROOT" && cargo run --quiet --manifest-path sys/src/libstd_r9/examples/domstate/Cargo.toml -- \
    fixture --out "$FIXTURE" ) || err "fixture generate failed"
[ -s "$FIXTURE/membership.bin" ] || err "fixture membership missing"
mkdir -p "$STAGE/mesh/domstate"
cp -R "$FIXTURE/." "$STAGE/mesh/domstate/"
cargo build --quiet --locked --release --manifest-path "$R9_ROOT/tools/r9-mkpaqfs/Cargo.toml" \
    || err "r9-mkpaqfs build failed"
MKPAQFS="$R9_ROOT/tools/r9-mkpaqfs/target/release/r9-mkpaqfs"
[ -x "$MKPAQFS" ] || err "$MKPAQFS missing"
IMAGE_PAQ="$WORK/chain.paq"
"$MKPAQFS" -o "$IMAGE_PAQ" "$STAGE" || err "chain packing failed"
[ -s "$IMAGE_PAQ" ] || err "$IMAGE_PAQ missing/empty"
export KERNDATE="${KERNDATE:-$(date +%s)}"
"$R9_ISO_BUILDER" "$KERNEL" "$WORK" --append="debug=proc" "$IMAGE_PAQ" bootfs.paq \
    || err "iso-builder failed"
R9_ISO="$WORK/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty"

echo "== step 3/6: preparing replica disks"
for i in 0 1 2; do
    truncate -s 8M "$WORK/r$i.img" || err "could not create replica $i disk"
done

echo "== step 4/6: starting vde_switch"
"$R9_VDE_SWITCH" -d -s "$R9_VDE_CTL" -p "$R9_VDE_PID" > "$R9_GATE_OUT/vde.log" 2>&1 \
    || err "vde_switch failed"
waited=0
while [ ! -S "$R9_VDE_CTL/ctl" ]; do
    sleep 1
    waited=$((waited + 1))
    [ "$waited" -lt 30 ] || err "vde_switch control socket never appeared"
done

export R9_QEMU R9_ISO R9_VDE_CTL R9_GATE_OUT R9_RUN_TAG
export R9_MACHINE="q35" R9_CPU R9_ACCEL R9_DOMSTATE_RUN_TAG="$R9_RUN_TAG"
export R9_ARCH=x64 R9_BIN_DIR=/amd64/bin R9_RAMFS=/amd64/bin/ramfs
export R9_IPCONFIG=/amd64/bin/hipconfig R9_DOMSTATE=/amd64/bin/domstate
export R9_KERNEL="" R9_DTB="" R9_INITRD=""

start_replica() {
    local node="$1"
    local mac
    case "$node" in
        0) mac="52:54:00:09:00:21" ;;
        1) mac="52:54:00:09:00:22" ;;
        *) mac="52:54:00:09:00:23" ;;
    esac
    env R9_DOMSTATE_ROLE=replica \
        R9_NODE="$node" R9_IP="169.254.9.$((11 + node))" R9_MAC="$mac" \
        R9_DISK="$WORK/r$node.img" R9_INIT=1 \
        R9_REPLICA_LOG="$R9_GATE_OUT/r$node.log" \
        R9_NET_FILE="$R9_GATE_OUT/r$node.net" \
        R9_READY_FILE="$R9_GATE_OUT/r$node.ready" \
        R9_LAUNCH_FILE="$R9_GATE_OUT/launch" \
        R9_KILL_FILE="$R9_GATE_OUT/r$node.kill" \
        R9_START_FILE="$R9_GATE_OUT/r$node.start" \
        R9_KILLED_FILE="$R9_GATE_OUT/r$node.killed" \
        R9_QEMU_PID_FILE="$R9_GATE_OUT/r$node.qemu.pid" \
        expect "$R9_DRIVER" > "$R9_GATE_OUT/r$node.expect.out" 2>&1 &
    EXPECT_PIDS+=("$!")
}

wait_file() {
    local path="$1" secs="$2" label="$3"
    local waited=0
    while [ ! -e "$path" ]; do
        sleep 1
        waited=$((waited + 1))
        [ "$waited" -lt "$secs" ] || err "timed out waiting for $label ($path)"
    done
}

echo "== step 5/6: booting three replicas + client ($R9_ACCEL)"
start_replica 0
start_replica 1
start_replica 2
wait_file "$R9_GATE_OUT/r0.net" 300 "replica 0 network"
wait_file "$R9_GATE_OUT/r1.net" 300 "replica 1 network"
wait_file "$R9_GATE_OUT/r2.net" 300 "replica 2 network"
touch "$R9_GATE_OUT/launch"
wait_file "$R9_GATE_OUT/r0.ready" 300 "replica 0 service"
wait_file "$R9_GATE_OUT/r1.ready" 300 "replica 1 service"
wait_file "$R9_GATE_OUT/r2.ready" 300 "replica 2 service"

set +e
env R9_DOMSTATE_ROLE=client \
    R9_IP="169.254.9.14" R9_MAC="52:54:00:09:00:24" \
    R9_CLIENT_LOG="$R9_GATE_OUT/client.log" \
    R9_QEMU_PID_FILE="$R9_GATE_OUT/client.qemu.pid" \
    expect "$R9_DRIVER" > "$R9_GATE_OUT/client.expect.out" 2>&1
RC=$?
set -e
if [ "$RC" -ne 0 ]; then
    tail -60 "$R9_GATE_OUT/client.expect.out" >&2 || true
    tail -80 "$R9_GATE_OUT/client.log" >&2 || true
    err "client live scenario failed (rc=$RC)"
fi
grep -q "domstate-live: PASS" "$R9_GATE_OUT/client.log" \
    || err "client live log lacks PASS marker"

echo "== step 6/6: verified"
echo "== domstate-x64 PASS ($R9_ACCEL) — captures retained at $R9_GATE_OUT"
exit 0
