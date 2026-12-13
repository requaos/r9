#!/usr/bin/env bash
# nix/gates/legacy-9p-x64.sh — the legacy 9P interop gate as an r9 flake
# app (plan 06-07, DIST-07, D-04).
#
# The services image (it boots exportfs on TCP 564 from cpurc) is
# composed into a q35 ISO and launched under gates/x86_64/legacy-9p.expect
# with a slirp hostfwd rule R9_LEGACY_PORT->564 (the host side is not 564:
# a port under 1024 is root's alone — see the rule below).  The driver
# asserts the services sweep, the in-guest TEST_MMU_RFNOLEGACY probe
# (rfork bit 18 live), and a host plan9port `9p` mount of the guest's
# exportfs over the hostfwd rule.
#
# x86_64-linux only (the BIOS ISO machinery is the q35 venue, X64-05);
# the flake app is attribute-gated accordingly.
#
# Env contract (the flake app exports the package paths):
#   R9_KERNEL_X64_PKG  REQUIRED — the kernel-x64 package
#   R9_ISO_BUILDER     REQUIRED — r9's ISO builder
#   R9_MKPAQFS         REQUIRED — the host mkpaqfs
#   R9_HARVEY_DIR_AMD64 REQUIRED — the read-only amd64 tree
#   R9_LEGACY_LOG      default $R9_GATE_OUT/legacy-9p.log
#   R9_LEGACY_DRIVER   default $R9_ROOT/gates/x86_64/legacy-9p.expect
#   R9_LEGACY_PORT     default 29564 — the hostfwd's host port (the guest's is 564)
#   R9_QEMU            default qemu-system-x86_64
#   R9_ACCEL           kvm (default) | tcg — no silent downgrade
#   R9_CPU             override (host under kvm, qemu64 under tcg)
#   PLAN9              plan9port root (the host `9p` client)
#
# usage: nix run .#boot-r9-legacy-9p-x64   (from the r9 repo root)

set -euo pipefail

HARVEY="${R9_HARVEY_DIR_AMD64:-}"
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/legacy-9p-x64}"

err() { echo "error: $*" >&2; exit 1; }

[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64 unset — run via the flake app (nix run .#boot-r9-legacy-9p-x64)"
[ -d "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64=$HARVEY: not a directory"
[ -f "$HARVEY/HARVEY-TREE" ] || err "$HARVEY does not look like the flake-built Harvey tree"
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_ROOT/xtask/manifests/amd64/services.toml" ] || err "the services manifest is missing"

R9_LEGACY_DRIVER="${R9_LEGACY_DRIVER:-$R9_ROOT/gates/x86_64/legacy-9p.expect}"
[ -f "$R9_LEGACY_DRIVER" ] || err "R9_LEGACY_DRIVER=$R9_LEGACY_DRIVER: the driver is missing"

for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER R9_MKPAQFS PLAN9; do
	[ -n "${!v:-}" ] || err "$v unset — run via the flake app, which exports the r9 supply"
done
[ -d "$R9_KERNEL_X64_PKG" ] || err "R9_KERNEL_X64_PKG $R9_KERNEL_X64_PKG: not a directory"
R9_KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-x64.elf not found under $R9_KERNEL_X64_PKG"
[ -f "$R9_ISO_BUILDER" ] && [ -x "$R9_ISO_BUILDER" ] || err "R9_ISO_BUILDER: not executable"
[ -f "$R9_MKPAQFS" ] && [ -x "$R9_MKPAQFS" ] || err "R9_MKPAQFS: not executable"
[ -x "$PLAN9/bin/9p" ] || err "PLAN9=$PLAN9 has no executable bin/9p"

R9_ACCEL="${R9_ACCEL:-kvm}"
case "$R9_ACCEL" in
	kvm)
		[ -e /dev/kvm ] || err "/dev/kvm absent and R9_ACCEL=$R9_ACCEL — set R9_ACCEL=tcg explicitly"
		R9_CPU="${R9_CPU:-host}"
		;;
	tcg) R9_CPU="${R9_CPU:-qemu64}" ;;
	*) err "R9_ACCEL=$R9_ACCEL: want kvm|tcg" ;;
esac
export KERNDATE="${KERNDATE:-$(date +%s)}"

mkdir -p "$R9_GATE_OUT"

echo "== step 1/4: assembling image services"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image services ) \
	|| err "services image assembly failed"
SVC_PAQ="$R9_ROOT/target/images/x86_64/services.paq"
[ -s "$SVC_PAQ" ] || err "$SVC_PAQ missing/empty after assembly"

R9_RUN_TAG="r9x64legacy-$$-$(date +%s)"
export R9_RUN_TAG
TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
# shellcheck disable=SC2329
cleanup() {
	status=$?
	pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
	rm -rf "$TMPD"
	exit "$status"
}
trap cleanup EXIT

echo "== step 2/4: composing the ISO"
"$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD" "$SVC_PAQ" bootfs.paq \
	|| err "iso-builder failed"
R9_ISO="$TMPD/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty after the iso-builder"

R9_LEGACY_LOG="${R9_LEGACY_LOG:-$R9_GATE_OUT/legacy-9p.log}"
R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"
rm -f "$R9_LEGACY_LOG"

# The legacy leg of the D-04 hostfwd pair: host R9_LEGACY_PORT -> guest 564
# (the legacy 9P port), bound on the loopback side alone as the sibling
# gates' pair is (xtask's emitter: tcp:127.0.0.1:17010-:17010); the driver
# dials the same variable.  The host side is NOT 564, the plan's number:
# this host's net.ipv4.ip_unprivileged_port_start is 1024, so a bind of 564
# by the unprivileged user is refused (EACCES) where 1024 binds, and this
# gate's first x86_64 runs (2026-12-12) died at spawn three times in a row
# — "Could not set up host forwarding rule 'tcp::564-:564'".  The NIC is
# the non-transitional card: the kernel is modern-only and rejects
# 1af4:1000 at discovery.
R9_LEGACY_PORT="${R9_LEGACY_PORT:-29564}"
R9_NETDEV_ARGV="-netdev user,id=legacy0,hostfwd=tcp:127.0.0.1:${R9_LEGACY_PORT}-:564 -device virtio-net-pci-non-transitional,netdev=legacy0"
export R9_ISO R9_LEGACY_LOG R9_QEMU R9_MACHINE=q35 R9_CPU R9_ACCEL R9_NETDEV_ARGV R9_LEGACY_PORT
export PLAN9

echo "== step 3/4: the legacy interop gate (exportfs over hostfwd $R9_LEGACY_PORT->564)"
echo "== step 4/4: capture: $R9_LEGACY_LOG"

set +e
expect "$R9_LEGACY_DRIVER"
RC=$?
set -e

if [ "$RC" -ne 0 ]; then
	err "legacy 9P interop gate FAILED (capture: $R9_LEGACY_LOG)"
fi
echo "== legacy 9P interop gate PASS — capture retained at $R9_LEGACY_LOG"
exit 0
