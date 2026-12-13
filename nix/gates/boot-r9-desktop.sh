#!/usr/bin/env bash
# nix/gates/boot-r9-desktop.sh — the interactive aarch64 GPU/audio desktop
# boot (release kernel + the Harvey-free arm64 desktop image).
#
#   1. the image — `cargo xtask image --arch aarch64 --image desktop` bakes
#      target/images/aarch64/desktop.paq from the pure-Rust manifest: the
#      boot chain, the shell/net/factotum tools, rio/acme/guitools and the
#      18-game suite.  No Harvey tree is read.
#   2. DTB patch — a throwaway copy of the package's virt-gicv3.dtb gets
#      /chosen linux,initrd-start/-end as two 32-bit BE cells, high word
#      first (mirrors r9's xtask/src/config.rs prepare_initrd_dtb).
#   3. launch — the release kernel under HVF (TCG fallback) with a real
#      virtio-gpu-gl-pci (Venus/blob enabled) on the Cocoa GLES display and
#      a VirtIO-Sound card on CoreAudio.  The serial console rides stdio, so
#      the interactive `% ` prompt and the Cocoa GPU window coexist.
#
# Env contract:
#   R9_KERNEL_PKG  REQUIRED — the r9 kernel-virt-desktop-release store path
#                  (the flake app exports it); the kernel and DTBs arrive
#                  only via that read-only path.
#   R9_ROOT        the r9 checkout root (default $PWD).
#   R9_GATE_OUT    output dir (default target/gates/boot-r9-desktop).
#   R9_QEMU        qemu binary (default qemu-system-aarch64; the Darwin app
#                  exports qemu-virgl's).
#   R9_ACCEL       auto (default) | hvf | kvm | tcg — auto picks hvf on
#                  darwin-aarch64 when the binary supports it.
#   R9_SMP         the -smp count (default 4).
#   R9_MEMORY      the -m size (default 1024M).
#   R9_DISPLAY     the -display value (default cocoa,gl=es on Darwin, none
#                  elsewhere; R9_DISPLAY=none is the headless venue).
#   R9_GPU_DEVICE  the -device value (default virtio-gpu-gl-pci with Venus
#                  on a GL display; the 2D virtio-gpu-pci when the display
#                  is none, since a GL device has no context there).
#   R9_AUDIODEV    the -audiodev backend (default coreaudio on Darwin, none
#                  on any other host or when R9_DISPLAY=none).
#   R9_CPU_HOST_PORT   host loopback port forwarded to the guest cpusrv
#                  :564 (default 1564, user-mode NAT only).
#   R9_R9CPU_HOST_PORT host loopback port forwarded to the guest r9cpu
#                  :17019 (default 17019, user-mode NAT only).
#   R9_VMNET       =1 selects socket_vmnet instead of user/slirp.  QEMU is
#                  launched through socket_vmnet_client with fd 3 as the
#                  NIC socket (R9_VMNET_SOCKET, default /var/run/socket_vmnet;
#                  /var/run/socket_vmnet_host selects the host-mode daemon).
#   R9_SOCKET_VMNET_CLIENT  the wrapper binary (default socket_vmnet_client).
#   R9_BOOTARGS    optional boot string written to /chosen/bootargs.
#
# Connect recipe — guest serial console first, then the macOS host:
#
#   guest (user-mode NAT: slirp's fixed 10.0.2.x shape):
#     bind -a '#l' /net; bind -a '#I' /net
#     ipconfig ether /net/ether0 add 10.0.2.15 255.255.255.0 10.0.2.2
#     factotum -s factotum -m /mnt
#     /bin/cpusrv serve 'addr=0.0.0.0:564' 'dom=r9' 'factotum_rpc=/mnt/factotum/rpc'
#
#   Under R9_VMNET=1 substitute the vmnet lease for the static line, e.g.
#     ipconfig ether /net/ether0 add 192.168.105.2 255.255.255.0 192.168.105.1
#   (192.168.106.x with gateway .1 for the host-mode daemon).
#
#   host (user-mode NAT):
#     r9term-desktop -h 127.0.0.1 -p 1564 -u glenda -d r9 \
#       --psk <64-hex> --server-pub <64-hex>
#
#   Under R9_VMNET=1 use the guest's vmnet lease instead of the forward:
#     r9term-desktop -h 192.168.105.x -p 564 ...   # shared daemon
#     r9term-desktop -h 192.168.106.x -p 564 ...   # host daemon
#
#   The --psk and --server-pub pins must match the guest factotum ring:
#   `mesh_peer !psk=<psk>` and the `mesh_id role=server !priv=<seed>` public
#   half.  `domctl init-ca` / `gen-node` / `issue-cert` produce the lines and
#   `cat <feed> > /mnt/factotum/ctl` loads them.
#
# runtime inputs: the Rust toolchain (cargo xtask image), qemu, dtc
# (fdtput), git and the core text tools; socket_vmnet_client on Darwin.
#
# usage: nix run .#boot-r9-desktop   (from the r9 repo root)

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/boot-r9-desktop}"
R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"

err() { echo "error: $*" >&2; exit 1; }

HOST_DARWIN=0
if [ "$(uname -s)" = "Darwin" ]; then HOST_DARWIN=1; fi

R9_DISPLAY="${R9_DISPLAY:-$([ "$HOST_DARWIN" = 1 ] && echo 'cocoa,gl=es' || echo none)}"
if [ -z "${R9_GPU_DEVICE:-}" ]; then
	if [ "$R9_DISPLAY" = "none" ]; then
		# A virtio-gpu-gl device needs the display's GL context; the
		# headless venue gets the software 2D device instead.
		R9_GPU_DEVICE=virtio-gpu-pci
	else
		R9_GPU_DEVICE=virtio-gpu-gl-pci,venus=on,blob=on,hostmem=256M
	fi
fi
if [ -z "${R9_AUDIODEV:-}" ]; then
	if [ "$R9_DISPLAY" = "none" ] || [ "$HOST_DARWIN" != 1 ]; then
		R9_AUDIODEV=none
	else
		R9_AUDIODEV=coreaudio
	fi
fi
R9_SMP="${R9_SMP:-4}"
R9_MEMORY="${R9_MEMORY:-1024M}"

R9_CPU_HOST_PORT="${R9_CPU_HOST_PORT:-1564}"
R9_R9CPU_HOST_PORT="${R9_R9CPU_HOST_PORT:-17019}"
for port in "$R9_CPU_HOST_PORT" "$R9_R9CPU_HOST_PORT"; do
	case "$port" in
		''|*[!0-9]*) err "host port '$port': want a number in 1025..65535" ;;
	esac
	[ "$port" -gt 1024 ] && [ "$port" -lt 65536 ] \
		|| err "host port $port: want an unprivileged port in 1025..65535"
done
[ "$R9_CPU_HOST_PORT" != "$R9_R9CPU_HOST_PORT" ] \
	|| err "R9_CPU_HOST_PORT and R9_R9CPU_HOST_PORT must differ"

# --- step 0: the checkout and kernel package contract ------------------

[ -f "$R9_ROOT/Cargo.toml" ] \
	|| err "R9_ROOT=$R9_ROOT is not an r9 checkout (missing Cargo.toml) — run the app from the r9 repo root"
[ -f "$R9_ROOT/xtask/manifests/arm64/desktop.toml" ] \
	|| err "$R9_ROOT/xtask/manifests/arm64/desktop.toml is missing — the desktop image manifest is part of this checkout"

[ -n "${R9_KERNEL_PKG:-}" ] || err "R9_KERNEL_PKG unset — run via the flake app (nix run .#boot-r9-desktop), which exports the desktop kernel store path"
[ -d "$R9_KERNEL_PKG" ] || err "R9_KERNEL_PKG $R9_KERNEL_PKG: not a directory (unrealised store path?)"

R9_KERNEL="$R9_KERNEL_PKG/kernel-virt.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_PKG" -name 'kernel-virt.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-virt.elf not found under $R9_KERNEL_PKG"

command -v "$R9_QEMU" >/dev/null 2>&1 || err "R9_QEMU=$R9_QEMU: not executable"

# --- step 0b: machine/accel selection ---------------------------------
# gicv3 everywhere: hvf rejects gicv2 on qemu 11.1.2, and the kernel
# dispatches its GIC driver on the DTB's compatible string.

R9_ACCEL="${R9_ACCEL:-auto}"
if [ "$R9_ACCEL" = "auto" ]; then
	R9_ACCEL=tcg
	if [ "$HOST_DARWIN" = 1 ] && [ "$(uname -m)" = "arm64" ] \
		&& "$R9_QEMU" -accel help 2>/dev/null | grep -qx 'hvf'; then
		R9_ACCEL=hvf
	fi
fi
R9_MACHINE="virt,gic-version=3"
R9_DTB_NAME=virt-gicv3.dtb
case "$R9_ACCEL" in
	hvf|kvm) R9_CPU=host ;;
	tcg) R9_CPU=cortex-a72 ;;
	*) err "R9_ACCEL=$R9_ACCEL: want auto|hvf|kvm|tcg" ;;
esac

R9_DTB_SRC="$R9_KERNEL_PKG/aarch64/lib/$R9_DTB_NAME"
if [ ! -f "$R9_DTB_SRC" ]; then
	R9_DTB_SRC=$(find "$R9_KERNEL_PKG" -name "$R9_DTB_NAME" -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_DTB_SRC" ] && [ -f "$R9_DTB_SRC" ] || err "$R9_DTB_NAME not found under $R9_KERNEL_PKG"

echo "== r9 root:     $R9_ROOT"
echo "== gate output: $R9_GATE_OUT"
echo "== qemu:        $R9_QEMU"
echo "== kernel:      $R9_KERNEL"
echo "== dtb:         $R9_DTB_SRC"
echo "== shape:       $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU smp=$R9_SMP"
echo "== display:     $R9_DISPLAY"
echo "== gpu:         $R9_GPU_DEVICE"
echo "== audio:       -audiodev $R9_AUDIODEV,id=snd0 -device virtio-sound-pci"

# --- step 1: the desktop image ----------------------------------------

mkdir -p "$R9_GATE_OUT"
echo "== step 1/3: assembling image desktop (cargo xtask image --arch aarch64 --image desktop)"
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image desktop ) \
	|| err "desktop image assembly failed (the engine's diagnostics are above)"
R9_INITRD="$R9_ROOT/target/images/aarch64/desktop.paq"
[ -s "$R9_INITRD" ] || err "$R9_INITRD missing/empty after assembly (the desktop manifest bakes it)"
echo "== image ok: $R9_INITRD"

# --- step 2: DTB patch + qemu launch ----------------------------------

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
# shellcheck disable=SC2329  # invoked via trap below
cleanup() {
	rm -rf "$TMPD"
}
trap cleanup EXIT

DTB="$TMPD/virt-patched.dtb"
# cp duplicates the store file's READ-ONLY mode — make the copy writable
# or fdtput fails EPERM.
cp "$R9_DTB_SRC" "$DTB"
chmod u+w "$DTB"
SIZE=$(wc -c < "$R9_INITRD" | tr -d ' ')
START=$((0x48000000))
END=$((START + SIZE))
HI=$(printf '0x%x' $((START >> 32)))
LO=$(printf '0x%x' $((START & 0xffffffff)))
fdtput -t x "$DTB" /chosen linux,initrd-start "$HI" "$LO" \
	|| err "fdtput linux,initrd-start patch failed"
HI=$(printf '0x%x' $((END >> 32)))
LO=$(printf '0x%x' $((END & 0xffffffff)))
fdtput -t x "$DTB" /chosen linux,initrd-end "$HI" "$LO" \
	|| err "fdtput linux,initrd-end patch failed"

if [ -n "${R9_BOOTARGS:-}" ]; then
	R9_BOOTARGS_PROP="${R9_BOOTARGS_PROP:-bootargs}"
	echo "   bootargs: /chosen/$R9_BOOTARGS_PROP = '$R9_BOOTARGS'"
	fdtput -t s "$DTB" /chosen "$R9_BOOTARGS_PROP" "$R9_BOOTARGS" \
		|| err "fdtput /chosen $R9_BOOTARGS_PROP patch failed"
fi

R9_NET_VENUE=user
if [ "${R9_VMNET:-0}" = "1" ]; then
	R9_NET_VENUE=vmnet
	R9_VMNET_SOCKET="${R9_VMNET_SOCKET:-/var/run/socket_vmnet}"
	R9_SOCKET_VMNET_CLIENT="${R9_SOCKET_VMNET_CLIENT:-socket_vmnet_client}"
	[ -S "$R9_VMNET_SOCKET" ] \
		|| err "no socket_vmnet daemon at $R9_VMNET_SOCKET — start it, or set R9_VMNET_SOCKET (e.g. /var/run/socket_vmnet_host)"
	command -v "$R9_SOCKET_VMNET_CLIENT" >/dev/null 2>&1 \
		|| err "R9_SOCKET_VMNET_CLIENT=$R9_SOCKET_VMNET_CLIENT: not executable"
	# socket_vmnet_client connects the daemon and passes the tap as fd 3.
	# shellcheck disable=SC2054  # the commas are qemu's key=value syntax
	NET=( -netdev socket,id=n0,fd=3 \
		-device virtio-net-pci-non-transitional,netdev=n0 )
	echo "== net:         socket_vmnet $R9_VMNET_SOCKET via $R9_SOCKET_VMNET_CLIENT"
	echo "== connect:     r9term-desktop -h <guest 192.168.105.x|192.168.106.x> -p 564 ..."
else
	# Strictly loopback: nothing on the LAN reaches the guest CPU service.
	# shellcheck disable=SC2054  # the commas are qemu's key=value syntax
	NET=( -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:${R9_CPU_HOST_PORT}-:564,hostfwd=tcp:127.0.0.1:${R9_R9CPU_HOST_PORT}-:17019" \
		-device virtio-net-pci-non-transitional,netdev=n0 )
	echo "== net:         user (slirp) hostfwd tcp:127.0.0.1:$R9_CPU_HOST_PORT -> guest :564 (cpusrv)"
	echo "==               hostfwd tcp:127.0.0.1:$R9_R9CPU_HOST_PORT -> guest :17019 (r9cpu)"
	echo "== connect:     r9term-desktop -h 127.0.0.1 -p $R9_CPU_HOST_PORT ..."
fi

set -- "$R9_QEMU" \
	-M "$R9_MACHINE" -cpu "$R9_CPU" -smp "$R9_SMP" -m "$R9_MEMORY" -accel "$R9_ACCEL" \
	-kernel "$R9_KERNEL" \
	-dtb "$DTB" \
	-device "loader,file=$R9_INITRD,addr=0x48000000" \
	-display "$R9_DISPLAY" \
	-device "$R9_GPU_DEVICE" \
	-audiodev "$R9_AUDIODEV,id=snd0" \
	-device "virtio-sound-pci,audiodev=snd0,disable-legacy=on" \
	"${NET[@]}" \
	-serial mon:stdio

echo "== step 2/3: DTB patched at $DTB"
echo "== step 3/3: launching qemu — interactive on stdio (ctrl-a x to quit)"
echo "== qemu argv: $*"

if [ "$R9_NET_VENUE" = vmnet ]; then
	# Close inherited fds before the wrapper execs qemu, or an unrelated
	# fd 3 would be handed to qemu instead of socket_vmnet_client's tap.
	# shellcheck disable=SC2016  # the fd loop runs in the child sh
	set -- /bin/sh -c \
		'for fd in $(seq 3 255); do eval "exec $fd>&-" 2>/dev/null; done; exec "$@"' -- \
		"$R9_SOCKET_VMNET_CLIENT" "$R9_VMNET_SOCKET" "$@"
fi

set +e
"$@"
RC=$?
set -e
exit "$RC"
