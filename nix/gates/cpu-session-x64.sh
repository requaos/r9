#!/usr/bin/env bash
# The x86_64 remote-session gate, mesh-only (2026-12-16): it replaces the
# retired drawterm gate (p9any/p9sk1/rc4 over `cpu -R' on 17010).
#
# Two q35 guests boot the cpu image on a QEMU stream link: A with
# init=/amd64/init -c (cpurc starts factotum and cpusrv on tcp 17010), B as
# a terminal.  The host generates a fresh canonical meshsetup domain; A gets
# the server R9CRED credential, B the first-user client R9CRED credential and
# A's canonical peer credential.  B runs the r9-native
# client (`cpu -h <A> -c <cmd>') and the gate passes when the remote
# command's output comes back and A logs the authenticated identity.
#
# GUARDED: until cpusrv Phases 2-3 land (the session runner and the `cpu -h'
# client), this gate prints `GATE-SKIP' and exits 77.  The guard lifts when
# cpusrv's usage text names `-h <host>'; R9_CPU_SESSION_FORCE=1 runs anyway.
#
# Env: R9_KERNEL_X64_PKG, R9_ISO_BUILDER (required); R9_ACCEL kvm (default)
#      | tcg; R9_CPU; R9_QEMU; R9_CPU_CMD (the client line typed on B);
#      R9_GATE_OUT.
#
# usage: nix run .#boot-r9-cpu-session-x64   (from the r9 repo root)
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/cpu-session-x64}"
TAG=cpu-session-x64

err() { echo "$TAG: FAILED at stage: $*" >&2; echo "error: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "setup — R9_ROOT=$R9_ROOT is not an r9 checkout"
CPUSRV_MAIN="$R9_ROOT/sys/src/libstd_r9/examples/cpusrv/src/main.rs"
if [ "${R9_CPU_SESSION_FORCE:-0}" != 1 ] && ! grep -Eq -- '-h <?host' "$CPUSRV_MAIN"; then
	echo "$TAG: GATE-SKIP — cpusrv has no \`cpu -h <host>' client yet (Phases 2-3); set R9_CPU_SESSION_FORCE=1 to run anyway"
	exit 77
fi
for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER; do
	[ -n "${!v:-}" ] || err "setup — $v unset; run via the flake app (nix run .#boot-r9-cpu-session-x64)"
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
echo "== step 1/4: assembling image cpu"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image cpu ) || err "image — cpu assembly failed"
PAQ="$R9_ROOT/target/images/x86_64/cpu.paq"
[ -s "$PAQ" ] || err "image — $PAQ missing/empty"

echo "== step 2/4: generating the canonical mesh domain (host meshsetup)"
MESHSETUP_DIR="$R9_ROOT/sys/src/libstd_r9/examples/meshsetup"
( cd "$MESHSETUP_DIR" && cargo build --quiet ) || err "domain — host meshsetup build failed"
MESHSETUP="$MESHSETUP_DIR/target/debug/meshsetup"
[ -x "$MESHSETUP" ] || err "domain — $MESHSETUP missing"
KEYS="$R9_GATE_OUT/keys"
rm -rf "$KEYS"
mkdir -p "$KEYS"
chmod 700 "$KEYS"
(od -An -N 32 -tx1 /dev/urandom | tr -d ' \n'; printf '\n') > "$KEYS/meshsetup.pw"
chmod 600 "$KEYS/meshsetup.pw"
# cpurc serves dom=$meshdom, default mesh.
DOM=mesh
"$MESHSETUP" create --root "$KEYS/mesh" --domain "$DOM" --user glenda --uid 1001 \
	--groups cpu_access,compute,import --address 127.0.0.1 --port 17010 \
	--password-file "$KEYS/meshsetup.pw" --stage-only --no-start-cpusrv \
	> "$KEYS/create.out" || err "domain — meshsetup create failed"
MESH_STATE="$KEYS/mesh/adm/mesh/$DOM"
[ -f "$MESH_STATE/state" ] || err "domain — canonical mesh state missing"
CA_PUB=$(tr -d ' \n' < "$MESH_STATE/ca.pub")
MESH_ISSUER=$(sed -n 's/^issuer=//p' "$MESH_STATE/state")
MESH_KID=$(sed -n 's/^kid=//p' "$MESH_STATE/state")
MESH_EPOCH=$(sed -n 's/^epoch=//p' "$MESH_STATE/state")
ANODE=$(sed -n 's/^server_node=//p' "$MESH_STATE/state")
BNODE=$(sed -n 's/^first_node=//p' "$MESH_STATE/state")
[ -n "$CA_PUB" ] && [ -n "$MESH_ISSUER" ] && [ -n "$ANODE" ] && [ -n "$BNODE" ] \
	|| err "domain — meshsetup create output did not parse"
CA_LINE="key proto=mesh_ca dom=$DOM issuer=$MESH_ISSUER kid=$MESH_KID epoch=$MESH_EPOCH pub=$CA_PUB"
CRL_LINE="key proto=mesh_crl dom=$DOM path=/n/dom/$DOM/revoked.roar"
cred_hex() { od -An -v -tx1 "$1" | tr -d ' \n'; }
cred_serial() { od -An -v -tu8 -j 64 -N 8 "$1" | tr -d ' \n'; }
A_CRED="$MESH_STATE/peers/$ANODE.cred"
B_CRED="$MESH_STATE/peers/$BNODE.cred"
[ -s "$A_CRED" ] && [ -s "$B_CRED" ] || err "domain — canonical credentials missing"
A_SERIAL=$(cred_serial "$A_CRED")
B_SERIAL=$(cred_serial "$B_CRED")
A_CRED_HEX=$(cred_hex "$A_CRED")
B_CRED_HEX=$(cred_hex "$B_CRED")
AID="key proto=mesh_id role=server dom=$DOM issuer=$MESH_ISSUER serial=$A_SERIAL cred=$A_CRED_HEX !priv=$(tr -d ' \n' < "$MESH_STATE/server.x25519") !sign=$(tr -d ' \n' < "$MESH_STATE/server.ed25519")"
BID="key proto=mesh_id role=client dom=$DOM issuer=$MESH_ISSUER serial=$B_SERIAL cred=$B_CRED_HEX"
printf '%s\n' "$CA_LINE" "$CRL_LINE" "$AID" > "$KEYS/a.feed"
printf '%s\n' "$CA_LINE" "$CRL_LINE" "$BID" \
	"key proto=mesh_peer dom=$DOM node=$ANODE issuer=$MESH_ISSUER serial=$A_SERIAL cred=$A_CRED_HEX" \
	> "$KEYS/b.feed"
chmod 600 "$KEYS"/*.feed

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
TMPD2=$(mktemp -d "$R9_GATE_OUT/run-term.XXXXXX")
R9_RUN_TAG="r9x64cpusess-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329  # invoked via trap below
cleanup() {
	status=$?
	if [ -n "${A_PID:-}" ]; then
		kill "$A_PID" 2>/dev/null || true
	fi
	pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
	rm -rf "$TMPD" "$TMPD2" "$KEYS"
	exit "$status"
}
trap cleanup EXIT

echo "== step 3/4: composing the server ISO (init -c) and the terminal ISO"
"$R9_ISO_BUILDER" "$KERNEL" "$TMPD" --append="init=/amd64/init -c" "$PAQ" bootfs.paq || err "iso — server iso-builder failed"
"$R9_ISO_BUILDER" "$KERNEL" "$TMPD2" "$PAQ" bootfs.paq || err "iso — terminal iso-builder failed"
[ -s "$TMPD/boot.iso" ] && [ -s "$TMPD2/boot.iso" ] || err "iso — an ISO is missing/empty"

A_LOG="$R9_GATE_OUT/node-a.log"
B_LOG="$R9_GATE_OUT/node-b.log"
R9_READY="$R9_GATE_OUT/ready"
R9_STOP="$R9_GATE_OUT/stop"
rm -f "$A_LOG" "$B_LOG" "$R9_READY" "$R9_STOP" "$R9_GATE_OUT"/node-?.out

# A's address comes from cpurc's netaddr seam (the slirp guest address).
A_IP=10.0.2.15
export R9_QEMU R9_MACHINE=q35 R9_CPU R9_ACCEL
export R9_MESH_VENUE=stream R9_MESH_SOCK="$TMPD/mesh.sock" R9_READY R9_STOP
export R9_NIC="virtio-net-pci-non-transitional"
export R9_IPCONFIG="/amd64/bin/ip/ipconfig" R9_RAMFS="/amd64/bin/ramfs"
export R9_FACTOTUM="/amd64/bin/hfactotum"
export R9_A_FEED="$KEYS/a.feed" R9_B_FEED="$KEYS/b.feed"
export R9_A_MAC="52:54:00:09:00:01" R9_B_MAC="52:54:00:09:00:02" R9_B_IP=10.0.2.16
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG"
export R9_CPU_CMD="${R9_CPU_CMD:-/amd64/bin/cpu -h $A_IP -c 'echo CPU-SESSION-'^ok}"

echo "== step 4/4: A (cpusrv) and B (client) over the stream link ($R9_ACCEL)"
R9_ISO="$TMPD/boot.iso" expect "$R9_ROOT/gates/mesh/cpu-session-a.expect" > "$R9_GATE_OUT/node-a.out" 2>&1 &
A_PID=$!
waited=0
while [ ! -f "$R9_READY" ]; do
	if ! kill -0 "$A_PID" 2>/dev/null; then
		wait "$A_PID" 2>/dev/null || true
		err "node-a — exited before cpusrv was keyed (capture: $A_LOG, driver: $R9_GATE_OUT/node-a.out)"
	fi
	sleep 1
	waited=$((waited + 1))
	[ "$waited" -lt 900 ] || err "node-a — cpusrv never keyed (capture: $A_LOG)"
done
set +e
R9_ISO="$TMPD2/boot.iso" expect "$R9_ROOT/gates/mesh/cpu-session-b.expect" > "$R9_GATE_OUT/node-b.out" 2>&1
RC_B=$?
touch "$R9_STOP"
wait "$A_PID"
RC_A=$?
set -e
[ "$RC_A" -eq 0 ] || err "node-a — driver failed (capture: $A_LOG, driver: $R9_GATE_OUT/node-a.out)"
[ "$RC_B" -eq 0 ] || err "node-b — driver failed (capture: $B_LOG, driver: $R9_GATE_OUT/node-b.out)"
grep -q "cpusrv: authenticated uid=1001 serial=2 " "$A_LOG" \
	|| err "node-a — cpusrv never logged B's authenticated identity (uid=1001 serial=2)"
echo "$TAG: ALL STAGES PASS — cpurc's cpusrv on 17010, mesh identities via factotum, B's cpu -h session authenticated (uid=1001 serial=2) and the remote command's output returned"
exit 0
