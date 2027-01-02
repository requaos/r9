#!/usr/bin/env bash
# Live five-guest certified LIVE_SWAP venue on aarch64 (plan 06-25).
#
# Three replica guests with independent durable disks run domstate; a source
# serving node runs production `migd --migrate` over a certified export; a
# destination serving node runs production `migd --serve` and its certified
# export.  Fresh signed fixtures and the local export seed stay in the per-run
# staged image; no secret enters argv, logs or Nix.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/certified-live-swap-a64}"
R9_DRIVER="$R9_ROOT/gates/mig/certified-live-swap.expect"

err() { echo "certified-live-swap-a64: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_DRIVER" ] || err "missing $R9_DRIVER"
[ -n "${R9_KERNEL_PKG:-}" ] || err "R9_KERNEL_PKG unset — run via nix run .#boot-r9-certified-live-swap-a64"
[ -d "$R9_KERNEL_PKG" ] || err "R9_KERNEL_PKG=$R9_KERNEL_PKG is not a directory"
R9_VDE_SWITCH="${R9_VDE_SWITCH:-vde_switch}"
command -v "$R9_VDE_SWITCH" >/dev/null 2>&1 || err "$R9_VDE_SWITCH not in PATH"
command -v expect >/dev/null 2>&1 || err "expect not in PATH — gate venue unavailable"
command -v fdtput >/dev/null 2>&1 || err "fdtput not in PATH — gate venue unavailable"
command -v cargo >/dev/null 2>&1 || err "cargo not in PATH"
R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"
command -v "$R9_QEMU" >/dev/null 2>&1 || err "$R9_QEMU not in PATH"

if [ -z "${R9_ACCEL:-}" ]; then
    if [ "$(uname -s)" = Darwin ]; then R9_ACCEL=hvf; else R9_ACCEL=tcg; fi
fi
case "$R9_ACCEL" in
    hvf|kvm) R9_CPU="${R9_CPU:-host}" ;;
    tcg) R9_CPU="${R9_CPU:-cortex-a72}" ;;
    *) err "R9_ACCEL=$R9_ACCEL: want hvf|tcg" ;;
esac

KERNEL="$R9_KERNEL_PKG/kernel-virt.elf"
[ -f "$KERNEL" ] || KERNEL=$(find "$R9_KERNEL_PKG" -name 'kernel-virt.elf' -type f | head -1)
[ -n "$KERNEL" ] && [ -f "$KERNEL" ] || err "kernel-virt.elf not found under $R9_KERNEL_PKG"
R9_KERNEL="$KERNEL"
DTB_SRC=$(find "$R9_KERNEL_PKG" -name 'virt-gicv3.dtb' -type f | head -1)
[ -n "$DTB_SRC" ] && [ -f "$DTB_SRC" ] || err "virt-gicv3.dtb not found under $R9_KERNEL_PKG"

mkdir -p "$R9_GATE_OUT"
rm -f "$R9_GATE_OUT"/r0.{ready,qemu.pid,log,expect.out} \
      "$R9_GATE_OUT"/r1.{ready,qemu.pid,log,expect.out} \
      "$R9_GATE_OUT"/r2.{ready,qemu.pid,log,expect.out} \
      "$R9_GATE_OUT"/source.{qemu.pid,log,expect.out} \
      "$R9_GATE_OUT"/dest.{qemu.pid,log,expect.out} \
      "$R9_GATE_OUT"/replicas.ready "$R9_GATE_OUT"/source.workload \
      "$R9_GATE_OUT"/source.migrated "$R9_GATE_OUT"/source.done \
      "$R9_GATE_OUT"/dest.ready "$R9_GATE_OUT"/dest.done "$R9_GATE_OUT/vde.log"
WORK=$(mktemp -d "${R9_VDE_TMPDIR:-/tmp}/r9cls.XXXXXX")
R9_RUN_TAG="certified-live-swap-a64-$$-$(date +%s)"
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
             "$R9_GATE_OUT"/r2.qemu.pid "$R9_GATE_OUT"/source.qemu.pid \
             "$R9_GATE_OUT"/dest.qemu.pid; do
        if [ -f "$f" ]; then
            pid=$(tr -d '[:space:]' < "$f" || true)
            [ -n "$pid" ] && kill -KILL "$pid" 2>/dev/null || true
        fi
    done
    if [ -f "$R9_VDE_PID" ]; then kill "$(cat "$R9_VDE_PID")" 2>/dev/null || true; fi
    rm -rf "$WORK"
    exit "$status"
}
trap cleanup EXIT

echo "== certified-live-swap-a64: root=$R9_ROOT out=$R9_GATE_OUT accel=$R9_ACCEL cpu=$R9_CPU"
echo "== step 1/6: building native domstate + migd + migwork + bootfs image"
for program in domstate migd migwork factotum; do
    ( cd "$R9_ROOT" && cargo xtask std --arch aarch64 --program "$program" ) \
        || err "$program std build failed"
done
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image bootfs ) \
    || err "bootfs image assembly failed"
STAGE_SRC="$R9_ROOT/target/images/aarch64/bootfs.stage"
[ -d "$STAGE_SRC" ] || err "$STAGE_SRC missing after assembly"
STAGE="$WORK/stage"
cp -a "$STAGE_SRC" "$STAGE"
chmod -R u+w "$STAGE"
for program in domstate migd migwork factotum; do
    [ -f "$R9_ROOT/target/std/aarch64/$program.elf" ] \
        || err "missing target/std/aarch64/$program.elf"
    install -m 0755 "$R9_ROOT/target/std/aarch64/$program.elf" "$STAGE/arm64/bin/$program"
done
for program in domstate migd migwork factotum; do
    [ -x "$STAGE/arm64/bin/$program" ] || err "staged /arm64/bin/$program missing"
done

echo "== step 2/6: generating fresh signed domstate fixture and serving-node configs"
FIXTURE="$WORK/domstate-fixture"
( cd "$R9_ROOT" && cargo run --quiet --manifest-path sys/src/libstd_r9/examples/domstate/Cargo.toml -- \
    fixture --out "$FIXTURE" ) || err "fixture generate failed"
[ -s "$FIXTURE/membership.bin" ] || err "fixture membership missing"
[ -s "$FIXTURE/serving0.cred" ] || err "fixture serving0 credential missing"
[ -s "$FIXTURE/serving1.cred" ] || err "fixture serving1 credential missing"
head -c 32 /dev/urandom > "$FIXTURE/export.seed"
chmod 600 "$FIXTURE/export.seed"
mkdir -p "$STAGE/mesh/domstate"
cp -R "$FIXTURE/." "$STAGE/mesh/domstate/"
MESHKEYS="$WORK/mesh-fixture"
mkdir -p "$MESHKEYS"
chmod 700 "$MESHKEYS"
MESHSETUP_DIR="$R9_ROOT/sys/src/libstd_r9/examples/meshsetup"
( cd "$MESHSETUP_DIR" && cargo build --quiet ) || err "meshsetup build failed"
MESHSETUP="$MESHSETUP_DIR/target/debug/meshsetup"
[ -x "$MESHSETUP" ] || err "$MESHSETUP missing"
( od -An -N 32 -tx1 /dev/urandom | tr -d ' \n'; printf '\n' ) > "$MESHKEYS/meshsetup.pw"
chmod 600 "$MESHKEYS/meshsetup.pw"
"$MESHSETUP" create --root "$MESHKEYS/mesh" --domain mesh --user ada --uid 1001 \
    --groups cpu_access,compute,import --address 169.254.9.21 --port 17010 \
    --password-file "$MESHKEYS/meshsetup.pw" --stage-only --no-start-cpusrv \
    > "$MESHKEYS/create.out" || err "meshsetup create failed"
MESH_STATE="$MESHKEYS/mesh/adm/mesh/mesh"
[ -f "$MESH_STATE/state" ] || err "canonical mesh state missing"
R9_DRIVER_FIXTURES="$R9_ROOT/gates/mesh/driver-fixtures.sh"
# shellcheck source=gates/mesh/driver-shell.sh
# shellcheck disable=SC1091
source "$R9_ROOT/gates/mesh/driver-shell.sh"
# shellcheck disable=SC2034
KEYS="$MESHKEYS"
r9_driver_client ada ada ada 1001 cpu_access,compute,import \
    || err "meshsetup invite failed"
"$R9_DRIVER_FIXTURES" stage "$MESH_STATE" - "$MESHKEYS/driver" \
    || err "protected-profile/publication fixture packaging failed"
[ -s "$MESHKEYS/driver/profiles/ada.conf" ] || err "missing ada profile"
[ -s "$MESHKEYS/driver/keys/ada.keyblob" ] || err "missing ada keyblob"
cp -R "$MESHKEYS/driver/." "$STAGE/mesh/"
cat > "$STAGE/mesh/run-workload.rc" <<'RC'
/arm64/bin/migwork compute --ticks 2000 --delay-ms 100 > /dev/null &
echo MIGPID $apid
wait
RC
chmod -R go-rwx "$STAGE/mesh/keys" "$STAGE/mesh/publication" "$STAGE/mesh/meshsetup.pw" 2>/dev/null || true
cat > "$STAGE/mesh/migd-src.cfg" <<'CFG'
fixture=/mesh/domstate
source_slot=0
source_incarnation=101
destination_slot=1
destination_incarnation=202
source_control=127.0.0.1:18041
destination_control=127.0.0.1:18042
handoff_nonce=99
CFG
cp "$STAGE/mesh/migd-src.cfg" "$STAGE/mesh/migd-dst.cfg"
sed 's/^handoff_nonce=.*/handoff_nonce=98/' \
    "$STAGE/mesh/migd-src.cfg" > "$STAGE/mesh/migd-rollback.cfg"
cargo build --quiet --locked --release --manifest-path "$R9_ROOT/tools/r9-mkpaqfs/Cargo.toml" \
    || err "r9-mkpaqfs build failed"
MKPAQFS="$R9_ROOT/tools/r9-mkpaqfs/target/release/r9-mkpaqfs"
[ -x "$MKPAQFS" ] || err "$MKPAQFS missing"
R9_INITRD="$WORK/bootfs.paq"
"$MKPAQFS" -o "$R9_INITRD" "$STAGE" || err "bootfs packing failed"
[ -s "$R9_INITRD" ] || err "$R9_INITRD missing/empty"

echo "== step 3/6: preparing DTB and replica disks"
R9_DTB="$WORK/virt-gicv3.dtb"
cp "$DTB_SRC" "$R9_DTB"
chmod u+w "$R9_DTB"
fdtput -t s "$R9_DTB" /chosen bootargs "debug=proc" || err "fdtput bootargs failed"
SIZE=$(wc -c < "$R9_INITRD" | tr -d ' ')
START=$((0x48000000)); END=$((START + SIZE))
fdtput -t x "$R9_DTB" /chosen linux,initrd-start \
    "$(printf '0x%x' $((START >> 32)))" "$(printf '0x%x' $((START & 0xffffffff)))" \
    || err "fdtput initrd-start failed"
fdtput -t x "$R9_DTB" /chosen linux,initrd-end \
    "$(printf '0x%x' $((END >> 32)))" "$(printf '0x%x' $((END & 0xffffffff)))" \
    || err "fdtput initrd-end failed"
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

export R9_QEMU R9_KERNEL R9_DTB R9_INITRD R9_VDE_CTL R9_GATE_OUT R9_RUN_TAG
export R9_MACHINE="virt,gic-version=3" R9_CPU R9_ACCEL R9_CLS_RUN_TAG="$R9_RUN_TAG"
export R9_BIN_DIR=/arm64/bin R9_RAMFS=/arm64/bin/ramfs R9_IPCONFIG=/arm64/bin/hipconfig

start_replica() {
    local node="$1" mac
    case "$node" in
        0) mac="52:54:00:09:00:11" ;;
        1) mac="52:54:00:09:00:12" ;;
        *) mac="52:54:00:09:00:13" ;;
    esac
    env R9_CLS_ROLE=replica R9_NODE="$node" \
        R9_IP="169.254.9.$((11 + node))" R9_MAC="$mac" \
        R9_DISK="$WORK/r$node.img" \
        R9_CLS_LOG="$R9_GATE_OUT/r$node.log" \
        R9_READY_FILE="$R9_GATE_OUT/r$node.ready" \
        R9_QEMU_PID_FILE="$R9_GATE_OUT/r$node.qemu.pid" \
        expect "$R9_DRIVER" > "$R9_GATE_OUT/r$node.expect.out" 2>&1 &
    EXPECT_PIDS+=("$!")
}

wait_file() {
    local path="$1" secs="$2" label="$3" waited=0
    while [ ! -e "$path" ]; do
        sleep 1
        waited=$((waited + 1))
        [ "$waited" -lt "$secs" ] || { tail -40 "$R9_GATE_OUT/$label.log" >&2 || true; err "timed out waiting for $label ($path)"; }
    done
}

echo "== step 5/6: booting three replicas + source + destination ($R9_ACCEL)"
start_replica 0
start_replica 1
start_replica 2
env R9_CLS_ROLE=dest R9_IP="169.254.9.22" R9_MAC="52:54:00:09:00:22" \
    R9_CLS_LOG="$R9_GATE_OUT/dest.log" \
    R9_QEMU_PID_FILE="$R9_GATE_OUT/dest.qemu.pid" \
    expect "$R9_DRIVER" > "$R9_GATE_OUT/dest.expect.out" 2>&1 &
DEST_PID=$!
EXPECT_PIDS+=("$DEST_PID")
env R9_CLS_ROLE=source R9_IP="169.254.9.21" R9_MAC="52:54:00:09:00:21" \
    R9_CLS_LOG="$R9_GATE_OUT/source.log" \
    R9_QEMU_PID_FILE="$R9_GATE_OUT/source.qemu.pid" \
    expect "$R9_DRIVER" > "$R9_GATE_OUT/source.expect.out" 2>&1 &
SRC_PID=$!
EXPECT_PIDS+=("$SRC_PID")
wait_file "$R9_GATE_OUT/r0.ready" 300 "r0"
wait_file "$R9_GATE_OUT/r1.ready" 300 "r1"
wait_file "$R9_GATE_OUT/r2.ready" 300 "r2"
touch "$R9_GATE_OUT/replicas.ready"
set +e
wait "$SRC_PID"
SRC_RC=$?
wait "$DEST_PID"
DEST_RC=$?
set -e
if [ "$SRC_RC" -ne 0 ] || [ "$DEST_RC" -ne 0 ]; then
    echo "--- source expect out ---" >&2; tail -80 "$R9_GATE_OUT/source.expect.out" >&2 || true
    echo "--- source log ---" >&2; tail -100 "$R9_GATE_OUT/source.log" >&2 || true
    echo "--- dest expect out ---" >&2; tail -80 "$R9_GATE_OUT/dest.expect.out" >&2 || true
    echo "--- dest log ---" >&2; tail -100 "$R9_GATE_OUT/dest.log" >&2 || true
    err "live certified migration failed (source rc=$SRC_RC dest rc=$DEST_RC)"
fi
grep -qE "certified-workload: pre rw_fid=[0-9]+ ro_fid=[0-9]+ rw_mode=2 rw_binary=1 rw_offset=4128 stream=7 stream_committed=4128 leases=2 lease_gens=2:11,3:11 used_fids=3 quota_bytes=4160 quota_ops=11 replay_hwm=6 session_version=1 unrelated_revokes=0" "$R9_GATE_OUT/source.log" || err "source log lacks exact pre workload state marker"
grep -qF "domstate-live: migration-retry ok" "$R9_GATE_OUT/source.log" || err "source log lacks domstate retry marker"
grep -qF "migd: target: ROLLBACK-INJECTED" "$R9_GATE_OUT/source.log" || err "source log lacks rollback-injected marker"
grep -qF "THAWED-OK" "$R9_GATE_OUT/source.log" || err "source log lacks thawed source marker"
for case in wrong-node wrong-incarnation wrong-principal wrong-export wrong-session wrong-version wrong-fingerprint wrong-high-water wrong-state-digest wrong-resource-vector expired already-terminal malformed zero-effects; do
    grep -qF "certified-fault: refusal $case ok" "$R9_GATE_OUT/source.log" || err "source log lacks refusal $case marker"
done
for case in stored-reply conflict no-version-advance refused; do
    case "$case" in
        stored-reply) pat="certified-fault: retry-batch stored-reply ok" ;;
        conflict) pat="certified-fault: retry-batch conflict ok" ;;
        no-version-advance) pat="certified-fault: retry-commit no-version-advance ok" ;;
        refused) pat="certified-fault: abort-after-commit refused ok" ;;
    esac
    grep -qF "$pat" "$R9_GATE_OUT/source.log" || err "source log lacks retry marker $case"
done
grep -qF "retry-check ok" "$R9_GATE_OUT/source.log" || err "source log lacks retry-check ok"
grep -qF "MIGRATED-CERTIFIED " "$R9_GATE_OUT/source.log" || err "source log lacks certified migration marker"
grep -qF "source_reaped=true" "$R9_GATE_OUT/source.log" || err "source log lacks source_reaped=true"
grep -qF "certified-workload: old-source-refused ok" "$R9_GATE_OUT/source.log" || err "source log lacks old-source refusal marker"
grep -qE "certified-workload: post rw_fid=[0-9]+ ro_fid=[0-9]+ content_ok=true ro_ok=true write_ok=true stream_ok=true leases=2 lease_gens=2:11,3:11 used_fids=3 quota_bytes=[0-9]+ quota_ops=[0-9]+ replay_hwm=[0-9]+ migrated_quota_bytes=4160 migrated_quota_ops=11 migrated_replay_hwm=6 session_version=2 unrelated_revokes=0" "$R9_GATE_OUT/dest.log" || err "dest log lacks continuity/state markers"
for f in r0 r1 r2 source dest; do
    if grep -Eq "panicked at|KERNEL PANIC|DOUBLE FAULT|GENERAL PROTECTION|domstate-live: ERROR|migd: certified export: .*(error|refused|failed)" "$R9_GATE_OUT/$f.log"; then
        err "panic or service error marker in $f.log"
    fi
done

echo "== step 6/6: verified"
echo "== certified-live-swap-a64 PASS ($R9_ACCEL) — captures retained at $R9_GATE_OUT"
exit 0
