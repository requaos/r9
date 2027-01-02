#!/usr/bin/env bash
# gates/mig/mig-two-vm-a64.sh — the Tier-1 live two-VM `#P/cc` gate.
#
# Builds the aarch64 `virtshell` kernel with the `#P/cc` device cfg, the
# six guest programs, a disposable bootfs `.paq` overlay, and boots Node A
# (169.254.9.1) and Node B (169.254.9.2) over an unprivileged QEMU
# `-netdev stream` L2 link.  `mig_orchestrator.py` drives both guests over
# their own `#P/cc` UNIX sockets.
#
# Env:
#   R9_ROOT            the checkout (default: two levels above this file)
#   R9_GATE_OUT        captures (default target/gates/mig-two-vm-a64)
#   R9_ACCEL           auto | hvf | tcg (default auto)
#   R9_CPU             override the profile CPU
#   R9_MIG_VENUE       stream (default) | vde
#   R9_KERNEL          reuse a prebuilt kernel ELF
#   R9_DTB_SRC         DTB (default aarch64/lib/virt-gicv3.dtb)
#   R9_MKPAQFS         host mkpaqfs
#   R9_OBJCOPY         host llvm-objcopy
#   R9_MIG_TIMEOUT     orchestrator budget in seconds (default 600)
#   R9_MIG_SKIP_BUILD=1    reuse the guest ELFs and kernel
#   R9_MIG_SKIP_IMAGE=1    reuse target/images/aarch64/bootfs.stage
#
# usage: nix develop -c gates/mig/mig-two-vm-a64.sh

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "mig-two-vm-a64: $*" >&2; exit 2; }

if [ "${R9_MIG_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-aarch64 fdtput cargo python3; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 || err "qemu/fdtput/cargo/python3/mkpaqfs missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_MIG_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -d "$ROOT/sys/src/libstd_r9/examples/r9-cc" ] || err "r9-cc example missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/mig-two-vm-a64}"
mkdir -p "$R9_GATE_OUT"

# `cargo xtask std` resolves each standalone example workspace and may
# rewrite its committed Cargo.lock; keep the input tree byte-identical.
LOCK_BACKUP="$R9_GATE_OUT/.locks-$$"
rm -rf "$LOCK_BACKUP"
mkdir -p "$LOCK_BACKUP"
while IFS= read -r -d '' lock; do
	mkdir -p "$LOCK_BACKUP/$(dirname "$lock")"
	cp -p "$ROOT/$lock" "$LOCK_BACKUP/$lock"
done < <( cd "$ROOT" && find sys/src/libstd_r9/examples -name Cargo.lock -print0 )
restore_locks() {
	while IFS= read -r -d '' lock; do
		if [ -f "$LOCK_BACKUP/$lock" ]; then
			cp -p "$LOCK_BACKUP/$lock" "$ROOT/$lock"
		else
			rm -f "$ROOT/$lock"
		fi
	done < <( cd "$ROOT" && find sys/src/libstd_r9/examples -name Cargo.lock -print0 )
	rm -rf "$LOCK_BACKUP"
}

R9_RUN_TAG="mig-two-vm-$$-$(date +%s)"
cleanup() {
	status=$?
	restore_locks
	pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
	exit "$status"
}
trap cleanup EXIT

R9_ACCEL="${R9_ACCEL:-auto}"
if [ "$R9_ACCEL" = "auto" ]; then
	R9_ACCEL=tcg
	if [ "$(uname -s)" = "Darwin" ] && [ "$(uname -m)" = "arm64" ] \
		&& qemu-system-aarch64 -accel help 2>/dev/null | grep -qx 'hvf'; then
		R9_ACCEL=hvf
	fi
fi
case "$R9_ACCEL" in
	hvf|kvm) R9_CPU="${R9_CPU:-host}" ;;
	tcg) R9_CPU="${R9_CPU:-cortex-a72}" ;;
	*) err "R9_ACCEL=$R9_ACCEL: want auto|hvf|tcg|kvm" ;;
esac

R9_MIG_VENUE="${R9_MIG_VENUE:-stream}"
case "$R9_MIG_VENUE" in
	stream|vde) ;;
	*) err "R9_MIG_VENUE=$R9_MIG_VENUE: want stream|vde" ;;
esac

R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"
if [ -z "${R9_MKPAQFS:-}" ]; then
	built="$ROOT/tools/r9-mkpaqfs/target/release/r9-mkpaqfs"
	if [ -x "$built" ]; then
		R9_MKPAQFS="$built"
	elif command -v nix >/dev/null 2>&1; then
		R9_MKPAQFS=$(nix build --no-link --print-out-paths "$ROOT#r9-mkpaqfs" 2>/dev/null)/bin/mkpaqfs || true
	fi
	if [ -z "${R9_MKPAQFS:-}" ] || [ ! -x "$R9_MKPAQFS" ]; then
		cargo build --release --manifest-path "$ROOT/tools/r9-mkpaqfs/Cargo.toml" >/dev/null
		R9_MKPAQFS="$built"
	fi
fi
[ -n "$R9_MKPAQFS" ] && [ -x "$R9_MKPAQFS" ] || err "R9_MKPAQFS is not executable (run inside nix develop)"
R9_DTB_SRC="${R9_DTB_SRC:-$ROOT/aarch64/lib/virt-gicv3.dtb}"
[ -f "$R9_DTB_SRC" ] || err "DTB $R9_DTB_SRC missing"

if [ "${R9_MIG_SKIP_BUILD:-0}" != "1" ]; then
	echo "== mig: building the six aarch64 guest programs"
	for program in r9-cc migd migctl r9-rebuild rhello migwork; do
		( cd "$ROOT" && cargo xtask std --arch aarch64 --program "$program" )
	done
else
	echo "== mig: reusing the guest programs"
fi
for program in r9-cc migd migctl r9-rebuild rhello migwork; do
	[ -f "$ROOT/target/std/aarch64/$program.elf" ] \
		|| err "missing $ROOT/target/std/aarch64/$program.elf"
done

if [ "${R9_MIG_SKIP_IMAGE:-0}" != "1" ]; then
	echo "== mig: assembling the bootfs image"
	( cd "$ROOT" && cargo xtask image --arch aarch64 --image bootfs )
fi
STAGE="$ROOT/target/images/aarch64/bootfs.stage"
[ -d "$STAGE/arm64/bin" ] || err "$STAGE missing (run cargo xtask image --arch aarch64 --image bootfs)"

if [ -z "${R9_KERNEL:-}" ]; then
	if [ "${R9_MIG_SKIP_BUILD:-0}" != "1" ]; then
		echo "== mig: building virtshell + dev_vport"
		( cd "$ROOT" && RUSTC_WRAPPER="$SELF_DIR/dev-vport-rustc.sh" \
			cargo xtask build --arch aarch64 --config virtshell )
	fi
	R9_KERNEL="$ROOT/target/aarch64-unknown-none-elf/debug/aarch64"
fi
[ -f "$R9_KERNEL" ] || err "kernel ELF $R9_KERNEL missing"

OBJCOPY="${R9_OBJCOPY:-}"
if [ -z "$OBJCOPY" ]; then
	if command -v llvm-objcopy >/dev/null 2>&1; then
		OBJCOPY=llvm-objcopy
	else
		OBJCOPY=objcopy
	fi
fi
command -v "$OBJCOPY" >/dev/null 2>&1 || err "objcopy is not on PATH"
"$OBJCOPY" --version 2>&1 | grep -q 'llvm-objcopy\|GNU objcopy' \
	|| err "$OBJCOPY is not an ELF objcopy (run inside nix develop)"

RUN_DIR="$R9_GATE_OUT/run-$R9_RUN_TAG"
rm -rf "$RUN_DIR"
mkdir -p "$RUN_DIR"
ROOTFS="$RUN_DIR/root"
mkdir -p "$ROOTFS"
cp -a "$STAGE/." "$ROOTFS/"
mkdir -p "$ROOTFS/net.alt"
for program in r9-cc migd migctl r9-rebuild rhello migwork; do
	install -m 0755 "$ROOT/target/std/aarch64/$program.elf" "$ROOTFS/arm64/bin/$program"
done
"$OBJCOPY" --strip-debug "$ROOTFS/arm64/bin/r9-rebuild"

cat >> "$ROOTFS/rc/bin/cpurc" <<'RC'

# mig gate: writable tmp, the L2 network namespace, and #P/cc
/arm64/bin/ramfs -m /tmp
/arm64/bin/bind -a '#l' /net
/arm64/bin/bind -a '#I' /net
/arm64/bin/bind -a '#l' /net.alt
/arm64/bin/bind -a '#I' /net.alt
/arm64/bin/mkdir -p /tmp/virtio-ports
/arm64/bin/bind '#P' /tmp/virtio-ports
/bin/r9-cc --port /tmp/virtio-ports/cc &
RC

INITRD="$RUN_DIR/mig-bootfs.paq"
"$R9_MKPAQFS" -b 65535 -o "$INITRD" "$ROOTFS"
[ -s "$INITRD" ] || err "mkpaqfs produced an empty image"
rm -rf "$ROOTFS"

DTB="$RUN_DIR/virt-patched.dtb"
cp "$R9_DTB_SRC" "$DTB"
chmod u+w "$DTB"
SIZE=$(wc -c < "$INITRD" | tr -d ' ')
START=$((0x48000000))
END=$((START + SIZE))
fdtput -t x "$DTB" /chosen linux,initrd-start \
	"$(printf '0x%x' $((START >> 32)))" "$(printf '0x%x' $((START & 0xffffffff)))"
fdtput -t x "$DTB" /chosen linux,initrd-end \
	"$(printf '0x%x' $((END >> 32)))" "$(printf '0x%x' $((END & 0xffffffff)))"

echo "== mig: kernel $R9_KERNEL"
echo "== mig: shape  virt,gic-version=3 accel=$R9_ACCEL cpu=$R9_CPU smp=2 venue=$R9_MIG_VENUE"
echo "== mig: image  $INITRD ($(wc -c < "$INITRD" | tr -d ' ') bytes)"
echo "== mig: logs   $RUN_DIR"

python3 "$SELF_DIR/mig_orchestrator.py" \
	--arch aarch64 \
	--qemu "$R9_QEMU" \
	--kernel "$R9_KERNEL" \
	--initrd "$INITRD" \
	--dtb "$DTB" \
	--work-dir "$RUN_DIR" \
	--venue "$R9_MIG_VENUE" \
	--accel "$R9_ACCEL" \
	--cpu "$R9_CPU" \
	--machine "virt,gic-version=3" \
	--run-tag "$R9_RUN_TAG" \
	--timeout "${R9_MIG_TIMEOUT:-600}"

echo "== mig: MIG-TWO-VM PASS (venue=$R9_MIG_VENUE accel=$R9_ACCEL) — logs retained at $RUN_DIR"
