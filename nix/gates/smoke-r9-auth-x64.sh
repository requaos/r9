#!/usr/bin/env bash
# The x86_64 identity gate, mesh-only (owner decision 2026-12-16): the
# domain authority is canonical meshsetup/R9CRED identities and R9CRL\0\0\0,
# and factotum's proto=noise_ik serves 9P2000.aead.  The Harvey p9sk1 sweep this app ran
# (keyfs, authsrv, cs authdom, auth/debug, speaksfor, secuser and the
# secstore round trip) is retired; see
# .planning/desktop-milestone/GATE-RESCOPE-MESH-ONLY.md.
# Venues, R9_ACCEL per venue, cleanup and known failures: docs/r9-x64-gate-venues.md
#
# Two q35 guests boot the chain ISO on a QEMU stream link (no root, no
# daemon).  The host generates a fresh canonical domain with meshsetup:
# authority pin, canonical `R9CRED\0\0` credentials and `R9CRL\0\0\0`.
# Node A loads its server credential into factotum and exports through `#m';
# node B loads its client credential (factotum verifies chain/CRL on install),
# mounts A through the sealed noise_ik channel and executes A's rhello.
# R9_MESH_EXPECT=refused needs a canonical revoked R9CRL (dependency).
# The drivers are the a64 certified-mesh halves, gates/mesh/two-vm-l2-*.
#
# Env: R9_KERNEL_X64_PKG, R9_ISO_BUILDER (required, the flake app exports
#      them); R9_ACCEL kvm (default) | tcg; R9_CPU; R9_QEMU;
#      R9_MESH_EXPECT mounted (default) | refused; R9_GATE_OUT.
#
# usage: nix run .#boot-r9-auth-x64   (from the r9 repo root)
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/smoke-r9-auth-x64}"
R9_MESH_EXPECT="${R9_MESH_EXPECT:-mounted}"
TAG=smoke-r9-auth-x64

err() { echo "$TAG: FAILED at stage: $*" >&2; echo "error: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "setup — R9_ROOT=$R9_ROOT is not an r9 checkout"
for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER; do
	[ -n "${!v:-}" ] || err "setup — $v unset; run via the flake app (nix run .#boot-r9-auth-x64)"
done
case "$R9_MESH_EXPECT" in
	mounted|refused) ;;
	*) err "setup — R9_MESH_EXPECT=$R9_MESH_EXPECT: want mounted|refused" ;;
esac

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
echo "== step 1/4: assembling image chain"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain ) || err "image — chain assembly failed"
PAQ="$R9_ROOT/target/images/x86_64/chain.paq"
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
DOM=mesh
if [ "$R9_MESH_EXPECT" = refused ]; then
	err "domain — canonical revocation fixture unavailable: meshsetup does not sign a revoked R9CRL; supply a canonical revocation fixture generator (WP6 dependency)"
fi
"$MESHSETUP" create --root "$KEYS/mesh" --domain "$DOM" --user glenda --uid 1001 \
	--groups 0 --address 127.0.0.1 --port 17010 \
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
{
	echo "$CA_LINE"
	echo "$CRL_LINE"
	echo "$AID"
} > "$KEYS/a.feed"
{
	echo "$CA_LINE"
	echo "$CRL_LINE"
	echo "$BID"
	echo "key proto=mesh_peer dom=$DOM node=$ANODE issuer=$MESH_ISSUER serial=$A_SERIAL cred=$A_CRED_HEX"
} > "$KEYS/b.feed"
chmod 600 "$KEYS"/*.feed
echo "$TAG: stage ok — domain (CA kid=$MESH_KID, A serial=$A_SERIAL, B serial=$B_SERIAL, mode $R9_MESH_EXPECT)"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9x64auth-$$-$(date +%s)"
export R9_RUN_TAG
R9_MESH_SOCK="$TMPD/mesh.sock"
# shellcheck disable=SC2329  # invoked via trap below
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

"$R9_ISO_BUILDER" "$KERNEL" "$TMPD" "$PAQ" bootfs.paq || err "iso — iso-builder failed"
R9_ISO="$TMPD/boot.iso"
[ -s "$R9_ISO" ] || err "iso — $R9_ISO missing/empty"

A_LOG="$R9_GATE_OUT/node-a.log"
B_LOG="$R9_GATE_OUT/node-b.log"
R9_READY="$R9_GATE_OUT/ready"
R9_STOP="$R9_GATE_OUT/stop"
rm -f "$A_LOG" "$B_LOG" "$R9_READY" "$R9_STOP" "$R9_GATE_OUT"/node-?.out

export R9_ISO R9_QEMU R9_MACHINE=q35 R9_CPU R9_ACCEL
export R9_MESH_VENUE=stream R9_MESH_EXPECT R9_MESH_SOCK R9_READY R9_STOP
export R9_NIC="virtio-net-pci-non-transitional"
export R9_IPCONFIG="/amd64/bin/hipconfig"
export R9_RAMFS="/amd64/bin/ramfs"
export R9_FACTOTUM="/amd64/bin/factotum"
export R9_BIN="/mnt/amd64/bin/rhello"
export R9_RINGTEST=""
export R9_MOUNT="/mnt"
export R9_A_FEED="$KEYS/a.feed" R9_B_FEED="$KEYS/b.feed" R9_A_NODE="$ANODE"
export R9_A_IP="169.254.9.1" R9_B_IP="169.254.9.2"
export R9_A_MAC="52:54:00:09:00:01" R9_B_MAC="52:54:00:09:00:02"
export R9_A_LOG="$A_LOG" R9_B_LOG="$B_LOG"
export R9_CA_PUB="$CA_PUB" R9_CERT_SERIAL=$B_SERIAL

# Relay the drivers' stage lines in the shared smoke vocabulary
# (`<tag>: stage ok — …') so the H16 comparator reads this gate's logs.
relay() {
	sed -nE \
		-e "s/^([ABC]): ok (.*)\$/$TAG: stage ok — \\1-\\2/p" \
		-e "s/^([ABC]): TIMEOUT (.*)\$/$TAG: TIMEOUT at stage: \\1-\\2/p" \
		-e "s/^([ABC]): EOF (.*)\$/$TAG: qemu exited (EOF) at stage: \\1-\\2/p" \
		-e "s/^([ABC]): panic or UART RX loss\$/$TAG: kernel panic marker on the wire (\\1)/p" \
		"$1" 2>/dev/null || true
}

echo "== step 3/4: Node A exporter (stream, $R9_ACCEL)"
expect "$R9_ROOT/gates/mesh/two-vm-l2-a.expect" > "$R9_GATE_OUT/node-a.out" 2>&1 &
A_PID=$!
waited=0
while [ ! -f "$R9_READY" ]; do
	if ! kill -0 "$A_PID" 2>/dev/null; then
		wait "$A_PID" 2>/dev/null || true
		relay "$R9_GATE_OUT/node-a.out"
		err "node-a — exited before it announced (capture: $A_LOG)"
	fi
	sleep 1
	waited=$((waited + 1))
	[ "$waited" -lt 600 ] || { relay "$R9_GATE_OUT/node-a.out"; err "node-a — never announced (capture: $A_LOG)"; }
done

echo "== step 4/4: Node B client ($R9_MESH_EXPECT)"
set +e
R9_CLIENT_ID=B R9_CLIENT_IP="$R9_B_IP" R9_CLIENT_MAC="$R9_B_MAC" \
	R9_CLIENT_FEED="$R9_B_FEED" R9_CLIENT_LOG="$B_LOG" R9_CLIENT_PORT=564 \
	expect "$R9_ROOT/gates/mesh/two-vm-l2-b.expect" > "$R9_GATE_OUT/node-b.out" 2>&1
RC_B=$?
touch "$R9_STOP"
wait "$A_PID"
RC_A=$?
set -e
relay "$R9_GATE_OUT/node-a.out"
relay "$R9_GATE_OUT/node-b.out"
[ "$RC_A" -eq 0 ] || err "node-a — driver failed (capture: $A_LOG, driver: $R9_GATE_OUT/node-a.out)"
[ "$RC_B" -eq 0 ] || err "node-b — driver failed (capture: $B_LOG, driver: $R9_GATE_OUT/node-b.out)"
if [ "$R9_MESH_EXPECT" = refused ]; then
	echo "$TAG: ALL STAGES PASS — canonical meshsetup R9CRED credential, factotum keyring readback, B's credential verified in-guest, B revoked by A's R9CRL and refused before the mount"
else
	echo "$TAG: ALL STAGES PASS — canonical meshsetup R9CRED credential, factotum keyring readback, B's credential verified in-guest, sealed 9P2000.aead mount of A and remote ELF64 exec"
fi
exit 0
