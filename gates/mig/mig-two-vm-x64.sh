#!/usr/bin/env bash
# gates/mig/mig-two-vm-x64.sh — the Tier-1 live two-VM `#P/cc` gate (q35).
#
# Builds the x86_64 `q35shell` kernel with the `#P/cc` device cfg, the
# six guest programs, a disposable chain `.paq` overlay, a GRUB ISO, and
# boots Node A (169.254.9.1) and Node B (169.254.9.2) over an unprivileged
# QEMU `-netdev stream` L2 link.  `mig_orchestrator.py` drives both guests
# over their own `#P/cc` UNIX sockets.
#
# Env:
#   R9_ROOT            the checkout (default: two levels above this file)
#   R9_GATE_OUT        captures (default target/gates/mig-two-vm-x64)
#   R9_ACCEL           auto | kvm | hvf | tcg (default auto)
#   R9_CPU             override the profile CPU
#   R9_MIG_VENUE       stream (default) | vde
#   R9_KERNEL          reuse a prebuilt kernel ELF
#   R9_ISO_BUILDER     r9-iso-builder (x86_64-linux host)
#   R9_MKPAQFS         host mkpaqfs
#   R9_OBJCOPY         host llvm-objcopy
#   R9_MIG_TIMEOUT     orchestrator budget in seconds (default 600)
#   R9_MIG_SKIP_BUILD=1    reuse the guest ELFs and kernel
#   R9_MIG_SKIP_IMAGE=1    reuse target/images/x86_64/chain.stage
#
# usage: nix develop -c gates/mig/mig-two-vm-x64.sh

set -euo pipefail

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SELF="$SELF_DIR/$(basename "$0")"
ROOT=$(CDPATH= cd -- "$SELF_DIR/../.." && pwd)

err() { echo "mig-two-vm-x64: $*" >&2; exit 2; }

if [ "${R9_MIG_IN_DEVSHELL:-0}" != "1" ]; then
	missing=0
	for tool in qemu-system-x86_64 cargo python3; do
		command -v "$tool" >/dev/null 2>&1 || missing=1
	done
	if [ "$missing" = "1" ]; then
		command -v nix >/dev/null 2>&1 || err "qemu/cargo/python3/mkpaqfs missing and nix is not on PATH"
		exec nix develop "$ROOT" -c env R9_MIG_IN_DEVSHELL=1 "$SELF" "$@"
	fi
fi

[ -f "$ROOT/Cargo.toml" ] || err "$ROOT is not an r9 checkout"
[ -d "$ROOT/sys/src/libstd_r9/examples/r9-cc" ] || err "r9-cc example missing"

R9_GATE_OUT="${R9_GATE_OUT:-$ROOT/target/gates/mig-two-vm-x64}"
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

R9_RUN_TAG="mig-two-vm-x64-$$-$(date +%s)"
cleanup() {
	status=$?
	restore_locks
	pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
	exit "$status"
}
trap cleanup EXIT

R9_ACCEL="${R9_ACCEL:-auto}"
if [ "$R9_ACCEL" = "auto" ]; then
	R9_ACCEL=tcg
	if [ "$(uname -s)" = "Darwin" ] && [ "$(uname -m)" = "x86_64" ] \
		&& qemu-system-x86_64 -accel help 2>/dev/null | grep -qx 'hvf'; then
		R9_ACCEL=hvf
	elif [ "$(uname -s)" = "Linux" ] && [ "$(uname -m)" = "x86_64" ] \
		&& [ -r /dev/kvm ] \
		&& qemu-system-x86_64 -accel help 2>/dev/null | grep -qx 'kvm'; then
		R9_ACCEL=kvm
	fi
fi
case "$R9_ACCEL" in
	kvm|hvf) R9_CPU="${R9_CPU:-host}" ;;
	tcg) R9_CPU="${R9_CPU:-qemu64}" ;;
	*) err "R9_ACCEL=$R9_ACCEL: want auto|kvm|hvf|tcg" ;;
esac

R9_MIG_VENUE="${R9_MIG_VENUE:-stream}"
case "$R9_MIG_VENUE" in
	stream|vde) ;;
	*) err "R9_MIG_VENUE=$R9_MIG_VENUE: want stream|vde" ;;
esac

R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"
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
if [ -z "${R9_ISO_BUILDER:-}" ]; then
	R9_ISO_BUILDER=$( cd "$ROOT" && nix build .#iso-builder --no-link --print-out-paths 2>/dev/null | tail -1 )/bin/r9-iso-builder || true
fi
[ -n "${R9_ISO_BUILDER:-}" ] && [ -x "$R9_ISO_BUILDER" ] \
	|| err "R9_ISO_BUILDER is not executable: the q35 ISO channel needs an x86_64-linux host (grub-mkrescue) — set R9_ISO_BUILDER or run there"

if [ "${R9_MIG_SKIP_BUILD:-0}" != "1" ]; then
	echo "== mig: building the six x86_64 guest programs"
	for program in r9-cc migd migctl r9-rebuild rhello migwork; do
		( cd "$ROOT" && cargo xtask std --arch x86-64 --program "$program" )
	done
else
	echo "== mig: reusing the guest programs"
fi
for program in r9-cc migd migctl r9-rebuild rhello migwork; do
	[ -f "$ROOT/target/std/x86_64/$program.elf" ] \
		|| err "missing $ROOT/target/std/x86_64/$program.elf"
done

if [ "${R9_MIG_SKIP_IMAGE:-0}" != "1" ]; then
	echo "== mig: assembling the chain image"
	( cd "$ROOT" && cargo xtask image --arch x86-64 --image chain )
fi
STAGE="$ROOT/target/images/x86_64/chain.stage"
[ -d "$STAGE/amd64/bin" ] || err "$STAGE missing (run cargo xtask image --arch x86-64 --image chain)"

if [ -z "${R9_KERNEL:-}" ]; then
	if [ "${R9_MIG_SKIP_BUILD:-0}" != "1" ]; then
		echo "== mig: building q35shell + dev_vport"
		( cd "$ROOT" && RUSTC_WRAPPER="$SELF_DIR/dev-vport-rustc.sh" \
			cargo xtask build --arch x86-64 --config q35shell )
	fi
	R9_KERNEL="$ROOT/target/x86_64-unknown-none-elf/debug/x86_64"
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
mkdir -p "$ROOTFS/net.alt" "$ROOTFS/amd64/bin/ip"
for program in r9-cc migd migctl r9-rebuild rhello migwork; do
	install -m 0755 "$ROOT/target/std/x86_64/$program.elf" "$ROOTFS/amd64/bin/$program"
done
STD="$ROOT/target/std/x86_64"
install -m 0755 "$STD/coreutils.elf" "$ROOTFS/amd64/bin/dd"
install -m 0755 "$STD/coreutils.elf" "$ROOTFS/amd64/bin/hsleep"
install -m 0755 "$STD/nettools.elf" "$ROOTFS/amd64/bin/ip/ping"
"$OBJCOPY" --strip-debug "$ROOTFS/amd64/bin/r9-rebuild"

cat > "$ROOTFS/rc/bin/cpurc" <<'RC'
#!/amd64/bin/rc

# mig gate: writable tmp, the L2 network namespace, and #P/cc
/amd64/bin/ramfs -m /tmp
/amd64/bin/bind -a '#l0' /net
/amd64/bin/bind -a '#I' /net
/amd64/bin/bind -a '#l0' /net.alt
/amd64/bin/bind -a '#I' /net.alt
/amd64/bin/mkdir -p /tmp/virtio-ports
/amd64/bin/bind '#P' /tmp/virtio-ports
/bin/r9-cc --port /tmp/virtio-ports/cc &
/amd64/bin/echo cpurc: DONE
RC
chmod 0755 "$ROOTFS/rc/bin/cpurc"

INITRD="$RUN_DIR/mig-bootfs.paq"
"$R9_MKPAQFS" -b 65535 -o "$INITRD" "$ROOTFS"
[ -s "$INITRD" ] || err "mkpaqfs produced an empty image"
rm -rf "$ROOTFS"

ISO_DIR="$RUN_DIR/iso"
rm -rf "$ISO_DIR"
mkdir -p "$ISO_DIR"
"$R9_ISO_BUILDER" "$R9_KERNEL" "$ISO_DIR" --append="init=/amd64/init -c" \
	"$INITRD" bootfs.paq
ISO="$ISO_DIR/boot.iso"
[ -s "$ISO" ] || err "iso-builder produced no $ISO"

echo "== mig: kernel $R9_KERNEL"
echo "== mig: shape  q35 accel=$R9_ACCEL cpu=$R9_CPU smp=2 venue=$R9_MIG_VENUE"
echo "== mig: image  $INITRD ($(wc -c < "$INITRD" | tr -d ' ') bytes)"
echo "== mig: iso    $ISO"
echo "== mig: logs   $RUN_DIR"

python3 "$SELF_DIR/mig_orchestrator.py" \
	--arch x86_64 \
	--qemu "$R9_QEMU" \
	--kernel "$R9_KERNEL" \
	--iso "$ISO" \
	--work-dir "$RUN_DIR" \
	--venue "$R9_MIG_VENUE" \
	--accel "$R9_ACCEL" \
	--cpu "$R9_CPU" \
	--machine "q35" \
	--run-tag "$R9_RUN_TAG" \
	--timeout "${R9_MIG_TIMEOUT:-600}"

echo "== mig: MIG-TWO-VM PASS (arch=x86_64 venue=$R9_MIG_VENUE accel=$R9_ACCEL) — logs retained at $RUN_DIR"
