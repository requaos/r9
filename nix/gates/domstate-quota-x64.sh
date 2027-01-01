#!/usr/bin/env bash
# Live six-guest two-serving-node quota gate on x86_64 (plan 06-20).
#
# Three replica guests (virtio-blk disk each) run the domstate service; two
# serving-node guests run the quotanode agent (shared port transport/runtime)
# and one witness guest drives aggregate BPS/IOPS/FID ceilings, one lease per
# owner/node, FID headroom/open count, outage spend/exhaustion/expiry,
# quorum renewal, anonymous children, heavy congestion and stale-checkpoint
# crash liability over a vde L2 segment on q35/KVM (or explicit TCG).
#
# Env: R9_KERNEL_X64_PKG, R9_ISO_BUILDER, R9_QEMU, R9_ACCEL (kvm|tcg),
#      R9_CPU, R9_VDE_SWITCH, R9_GATE_OUT (keep short and unique for vde).
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/domstate-quota-x64}"
R9_DRIVER="$R9_ROOT/gates/mesh/domstate-quota.expect"

err() { echo "domstate-quota-x64: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_DRIVER" ] || err "missing $R9_DRIVER"
for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER; do
    [ -n "${!v:-}" ] || err "$v unset — run via nix run .#boot-r9-domstate-quota-x64"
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
if [ $(( ${#R9_GATE_OUT} + 20 )) -gt 80 ]; then
    err "R9_GATE_OUT too long for vde socket path; use a short unique path (e.g. R9_GATE_OUT=/tmp/q64r1)"
fi

KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
[ -f "$KERNEL" ] || KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f | head -1)
[ -n "$KERNEL" ] && [ -f "$KERNEL" ] || err "kernel-x64.elf not found under $R9_KERNEL_X64_PKG"
R9_KERNEL="$KERNEL"

mkdir -p "$R9_GATE_OUT"
rm -f "$R9_GATE_OUT"/r0.{net,ready,kill,start,killed,qemu.pid,log,expect.out} \
      "$R9_GATE_OUT"/r1.{net,ready,kill,start,killed,qemu.pid,log,expect.out} \
      "$R9_GATE_OUT"/r2.{net,ready,kill,start,killed,qemu.pid,log,expect.out} \
      "$R9_GATE_OUT"/a.{net,ready,qemu.pid,log,expect.out} \
      "$R9_GATE_OUT"/b.{net,ready,qemu.pid,log,expect.out} \
      "$R9_GATE_OUT"/witness.{qemu.pid,log,expect.out} \
      "$R9_GATE_OUT/launch" "$R9_GATE_OUT/vde.log"
WORK=$(mktemp -d "${R9_VDE_TMPDIR:-/tmp}/r9-dsq.XXXXXX")
R9_RUN_TAG="domstate-quota-x64-$$-$(date +%s)"
R9_VDE_CTL="$WORK/vde.ctl"
R9_VDE_PID="$WORK/vde.pid"
EXPECT_PIDS=()
SERVE_PIDS=()
# shellcheck disable=SC2329
cleanup() {
    status=$?
    for pid in "${EXPECT_PIDS[@]:-}"; do
        [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
    done
    for f in "$R9_GATE_OUT"/r0.qemu.pid "$R9_GATE_OUT"/r1.qemu.pid \
             "$R9_GATE_OUT"/r2.qemu.pid "$R9_GATE_OUT"/a.qemu.pid \
             "$R9_GATE_OUT"/b.qemu.pid "$R9_GATE_OUT"/witness.qemu.pid; do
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

echo "== domstate-quota-x64: root=$R9_ROOT out=$R9_GATE_OUT accel=$R9_ACCEL cpu=$R9_CPU"
echo "== step 1/7: building native domstate + quotanode + chain image"
( cd "$R9_ROOT" && cargo xtask std --arch x86-64 --program domstate ) \
    || err "domstate std build failed"
( cd "$R9_ROOT" && cargo xtask std --arch x86-64 --program quotanode ) \
    || err "quotanode std build failed"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain ) \
    || err "chain image assembly failed"
STAGE_SRC="$R9_ROOT/target/images/x86_64/chain.stage"
[ -d "$STAGE_SRC" ] || err "$STAGE_SRC missing after assembly"
STAGE="$WORK/stage"
cp -a "$STAGE_SRC" "$STAGE"
chmod -R u+w "$STAGE"
[ -x "$STAGE/amd64/bin/domstate" ] || err "staged /amd64/bin/domstate missing"
[ -x "$STAGE/amd64/bin/quotanode" ] || err "staged /amd64/bin/quotanode missing"
# The driver clears /tmp/domstate-stop with `rm` between replica restarts; the
# chain image ships no rm (the cpu manifest does), so stage the coreutils
# multicall alias into this guest copy.
[ -f "$R9_ROOT/target/std/x86_64/coreutils.elf" ] \
    || err "target/std/x86_64/coreutils.elf missing after chain assembly"
install -m 0755 "$R9_ROOT/target/std/x86_64/coreutils.elf" "$STAGE/amd64/bin/rm"

echo "== step 2/7: generating signed fixture, limits and serving-node configs"
FIXTURE="$WORK/domstate-fixture"
( cd "$R9_ROOT" && cargo run --quiet --manifest-path sys/src/libstd_r9/examples/domstate/Cargo.toml -- \
    fixture --out "$FIXTURE" ) || err "fixture generate failed"
[ -s "$FIXTURE/membership.bin" ] || err "fixture membership missing"
[ -s "$FIXTURE/serving0.cred" ] || err "fixture serving0 credential missing"
[ -s "$FIXTURE/serving1.cred" ] || err "fixture serving1 credential missing"
cat > "$FIXTURE/limits.txt" <<'EOF'
bytes=12000
ops=1200
fids=12
EOF
mkdir -p "$STAGE/mesh/domstate"
cp -R "$FIXTURE/." "$STAGE/mesh/domstate/"
cat > "$STAGE/mesh/quota-a.cfg" <<'EOF'
slot=0
incarnation=101
bytes=6000
ops=600
fids=6
fixture=/mesh/domstate
checkpoint=#S/sdF0/data
owner=1:0:1001
EOF
cat > "$STAGE/mesh/quota-b.cfg" <<'EOF'
slot=1
incarnation=202
bytes=6000
ops=600
fids=6
fixture=/mesh/domstate
checkpoint=#S/sdF0/data
owner=1:0:1001
EOF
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

echo "== step 3/7: preparing replica disks"
for i in 0 1 2; do
    truncate -s 8M "$WORK/r$i.img" || err "could not create replica $i disk"
done
for label in a b; do
    truncate -s 1M "$WORK/$label.img" || err "could not create serving $label disk"
done

echo "== step 4/7: starting vde_switch"
"$R9_VDE_SWITCH" -d -s "$R9_VDE_CTL" -p "$R9_VDE_PID" > "$R9_GATE_OUT/vde.log" 2>&1 \
    || err "vde_switch failed"
waited=0
while [ ! -S "$R9_VDE_CTL/ctl" ]; do
    sleep 1
    waited=$((waited + 1))
    [ "$waited" -lt 30 ] || err "vde_switch control socket never appeared"
done

export R9_QEMU R9_ISO R9_VDE_CTL R9_GATE_OUT R9_RUN_TAG
export R9_MACHINE="q35" R9_CPU R9_ACCEL R9_QUOTA_RUN_TAG="$R9_RUN_TAG"
export R9_ARCH=x64 R9_BIN_DIR=/amd64/bin R9_RAMFS=/amd64/bin/ramfs
export R9_IPCONFIG=/amd64/bin/hipconfig R9_DOMSTATE=/amd64/bin/domstate
export R9_QUOTANODE=/amd64/bin/quotanode
export R9_KERNEL="" R9_DTB="" R9_INITRD=""
export R9_SERVE_A_ADDR="169.254.9.21:18020" R9_SERVE_B_ADDR="169.254.9.22:18020"

start_replica() {
    local node="$1"
    local mac
    case "$node" in
        0) mac="52:54:00:09:00:11" ;;
        1) mac="52:54:00:09:00:12" ;;
        *) mac="52:54:00:09:00:13" ;;
    esac
    env R9_QUOTA_ROLE=replica \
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

start_serving() {
    local label="$1" ip="$2" mac="$3"
    env R9_QUOTA_ROLE=serving R9_SERVING_LABEL="$label" \
        R9_IP="$ip" R9_MAC="$mac" R9_SERVING_CONFIG="/mesh/quota-$label.cfg" \
        R9_SERVING_DISK="$WORK/$label.img" \
        R9_SERVING_LOG="$R9_GATE_OUT/$label.log" \
        R9_NET_FILE="$R9_GATE_OUT/$label.net" \
        R9_READY_FILE="$R9_GATE_OUT/$label.ready" \
        R9_QEMU_PID_FILE="$R9_GATE_OUT/$label.qemu.pid" \
        expect "$R9_DRIVER" > "$R9_GATE_OUT/$label.expect.out" 2>&1 &
    EXPECT_PIDS+=("$!")
    SERVE_PIDS+=("$!")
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

echo "== step 5/7: booting three replicas + two serving nodes + witness ($R9_ACCEL)"
start_replica 0
start_replica 1
start_replica 2
start_serving a "169.254.9.21" "52:54:00:09:00:25"
start_serving b "169.254.9.22" "52:54:00:09:00:26"
for f in r0 r1 r2 a b; do
    wait_file "$R9_GATE_OUT/$f.net" 300 "$f network"
done
touch "$R9_GATE_OUT/launch"
for f in r0 r1 r2 a b; do
    wait_file "$R9_GATE_OUT/$f.ready" 300 "$f service"
done

echo "== step 6/7: running witness scenario"
set +e
env R9_QUOTA_ROLE=witness \
    R9_IP="169.254.9.30" R9_MAC="52:54:00:09:00:30" \
    R9_WITNESS_LOG="$R9_GATE_OUT/witness.log" \
    R9_QEMU_PID_FILE="$R9_GATE_OUT/witness.qemu.pid" \
    expect "$R9_DRIVER" > "$R9_GATE_OUT/witness.expect.out" 2>&1
WITNESS_RC=$?
set -e
if [ "$WITNESS_RC" -ne 0 ]; then
    tail -80 "$R9_GATE_OUT/witness.expect.out" >&2 || true
    tail -120 "$R9_GATE_OUT/witness.log" >&2 || true
    err "witness live scenario failed (rc=$WITNESS_RC)"
fi

for pid in "${SERVE_PIDS[@]:-}"; do
    [ -n "$pid" ] || continue
    set +e
    wait "$pid"
    rc=$?
    set -e
    if [ "$rc" -ne 0 ]; then
        err "serving driver pid $pid failed (rc=$rc)"
    fi
done

for marker in \
    "quota-witness: preflight-pass " \
    "quota-witness: aggregate-ceiling ok" \
    "quota-witness: fid-headroom ok" \
    "quota-witness: outage-local-spend ok" \
    "quota-witness: outage-expiry-and-control ok" \
    "quota-witness: quorum-renewal-recovery ok" \
    "quota-witness: anon-children-rebind-exhaust ok" \
    "quota-witness: congestion-defer-refuse-control ok wait_ns=" \
    "quota-witness: stale-checkpoint-liability ok " \
    "quota-witness: shutdown-requested ok" \
    "quota-witness: PASS"; do
    grep -qF "$marker" "$R9_GATE_OUT/witness.log" \
        || err "witness log lacks marker: $marker"
done
for label in a b; do
    grep -q "quota-node: serving node=" "$R9_GATE_OUT/$label.log" \
        || err "serving node $label log lacks serving marker"
    grep -q "quota-runtime: acquire " "$R9_GATE_OUT/$label.log" \
        || err "serving node $label log lacks acquire lifecycle marker"
    grep -q "quota-runtime: renew " "$R9_GATE_OUT/$label.log" \
        || err "serving node $label log lacks renew lifecycle marker"
    grep -q "quota-runtime: checkpoint " "$R9_GATE_OUT/$label.log" \
        || err "serving node $label log lacks checkpoint lifecycle marker"
    grep -q "quota-runtime: return .*ok=true" "$R9_GATE_OUT/$label.log" \
        || err "serving node $label log lacks clean return marker"
done
if grep -Eq "panicked at|KERNEL PANIC|quotanode: ERROR|quota-node: ERROR|domstate-live: ERROR" \
    "$R9_GATE_OUT"/r0.log "$R9_GATE_OUT"/r1.log "$R9_GATE_OUT"/r2.log \
    "$R9_GATE_OUT"/a.log "$R9_GATE_OUT"/b.log "$R9_GATE_OUT"/witness.log; then
    err "panic or service error marker found in guest logs"
fi

echo "== step 7/7: verified"
echo "== domstate-quota-x64 PASS ($R9_ACCEL) — captures retained at $R9_GATE_OUT"
exit 0
