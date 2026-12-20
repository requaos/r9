#!/usr/bin/env bash
# Boot the arm64 desktop image with the release GPU/audio kernel. Patch a copy of the
# GICv3 DTB with the initrd bounds, resolution and login options. Graphical runs attach
# the keyboard and tablet; headless runs keep the serial console on stdio.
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
#   R9_DISPLAY     the -display value (default cocoa,gl=off on Darwin, none
#                  elsewhere; R9_DISPLAY=none is the headless venue).
#   R9_GPU_DEVICE  the -device value (default 2D virtio-gpu-pci; GL/Venus
#                  devices remain available by explicit override).
#   R9_AUDIODEV    the -audiodev backend (default coreaudio on Darwin, none
#                  on any other host or when R9_DISPLAY=none).
#   R9_CPU_HOST_PORT   host loopback port forwarded to the guest cpusrv
#                  :17010, the cpu port (default 1564, user-mode NAT only).
#   R9_R9CPU_HOST_PORT host loopback port forwarded to the guest r9cpu
#                  :17019 (default 17019, user-mode NAT only).
#   R9_VMNET       =1 selects socket_vmnet instead of user/slirp.  QEMU is
#                  launched through socket_vmnet_client with fd 3 as the
#                  NIC socket (R9_VMNET_SOCKET, default /var/run/socket_vmnet;
#                  /var/run/socket_vmnet_host selects the host-mode daemon).
#   R9_SOCKET_VMNET_CLIENT  the wrapper binary (default socket_vmnet_client).
#   R9_BOOTARGS    optional boot string written to /chosen/bootargs.
#   R9_RESOLUTION  initial WxH (default 1024x768; R9_GPU_XRES/R9_GPU_YRES
#                  override its components).  CLI: --resolution WxH,
#                  --xres W, --yres H.  Forwarded to QEMU and gpu_res=.
#   R9_SERIAL_STDIO=1 keeps -serial mon:stdio for an interactive GUI run.
#   R9_DESKTOP_IMAGE  image manifest name (default desktop, or boot-fossil
#                  when R9_DISK is set; the opt-in nix/gates/desktop-evidence.sh
#                  selects desktop-evidence).
#   R9_DISK        T8.6 bridge (removed at T8.7): attach this Fossil root
#                  image as virtio-blk at PCI slot 3 (#S/sdF0/data), the same
#                  shape as nix/gates/r9pkgs-switch-r9.sh.  Used as given: the
#                  caller copies a fresh image for a fresh boot and reuses the
#                  same file across a hard reboot.  With R9_BOOTARGS unset it
#                  selects the launch base's Fossil root boot string.
#
# Connect recipe — guest serial console first, then the macOS host:
#
#   guest (user-mode NAT: slirp's fixed 10.0.2.x shape):
#     bind -a '#l' /net; bind -a '#I' /net
#     ipconfig ether /net/ether0 add 10.0.2.15 255.255.255.0 10.0.2.2
#     factotum -s factotum -m /mnt
#     /bin/cpusrv serve 'addr=0.0.0.0:17010' 'dom=r9' 'factotum_rpc=/mnt/factotum/rpc'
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
#     r9term-desktop -h 192.168.105.x -p 17010 ...   # shared daemon
#     r9term-desktop -h 192.168.106.x -p 17010 ...   # host daemon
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
# T8.6 bridge (removed at T8.7): the root disk's three-file initrd is the
# default when a disk is attached; an unset R9_DISK keeps the paqfs default.
if [ -z "${R9_DESKTOP_IMAGE:-}" ]; then
	if [ -n "${R9_DISK:-}" ]; then
		R9_DESKTOP_IMAGE=boot-fossil
	else
		R9_DESKTOP_IMAGE=desktop
	fi
fi
R9_ROOT_BOOTARGS='bootargs=fossil!#S/sdF0/data fossilbudget=128 init=/rc/bin/r9-bootstrap -t r9_config=/cfg/r9/configuration.nix'

err() { echo "error: $*" >&2; exit 1; }

HOST_DARWIN=0
if [ "$(uname -s)" = "Darwin" ]; then HOST_DARWIN=1; fi

R9_DISPLAY="${R9_DISPLAY:-$([ "$HOST_DARWIN" = 1 ] && echo 'cocoa,gl=off' || echo none)}"
if [ -z "${R9_GPU_DEVICE:-}" ]; then
	# The native desktop is a 2D scanout client.  GL/Venus remains an
	# explicit override, not the default release path.
	R9_GPU_DEVICE=virtio-gpu-pci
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

CLI_RESOLUTION=
CLI_XRES=
CLI_YRES=
while [ "$#" -gt 0 ]; do
	case "$1" in
		--resolution)
			[ "$#" -ge 2 ] || err "--resolution needs WxH"
			CLI_RESOLUTION=$2
			shift 2
			;;
		--xres)
			[ "$#" -ge 2 ] || err "--xres needs a width"
			CLI_XRES=$2
			shift 2
			;;
		--yres)
			[ "$#" -ge 2 ] || err "--yres needs a height"
			CLI_YRES=$2
			shift 2
			;;
		*) err "unknown argument '$1' (want --resolution WxH or --xres W --yres H)" ;;
	esac
done

R9_RESOLUTION="${CLI_RESOLUTION:-${R9_RESOLUTION:-${R9_DEFAULT_RESOLUTION:-1024x768}}}"
case "$R9_RESOLUTION" in
	*x*|*X*) ;;
	*) err "resolution '$R9_RESOLUTION': want WxH" ;;
esac
R9_XRES="${R9_RESOLUTION%%[xX]*}"
R9_YRES="${R9_RESOLUTION##*[xX]}"
if [ -n "$CLI_RESOLUTION" ]; then
	R9_XRES="${CLI_XRES:-$R9_XRES}"
	R9_YRES="${CLI_YRES:-$R9_YRES}"
else
	R9_XRES="${CLI_XRES:-${R9_GPU_XRES:-$R9_XRES}}"
	R9_YRES="${CLI_YRES:-${R9_GPU_YRES:-$R9_YRES}}"
fi
for dimension in "$R9_XRES" "$R9_YRES"; do
	case "$dimension" in
		''|*[!0-9]*) err "resolution '$R9_XRES x $R9_YRES': dimensions must be numbers" ;;
	esac
done
[ "$R9_XRES" -ge 64 ] && [ "$R9_XRES" -le 3840 ] \
	|| err "width $R9_XRES: want 64..3840"
[ "$R9_YRES" -ge 64 ] && [ "$R9_YRES" -le 2160 ] \
	|| err "height $R9_YRES: want 64..2160"
R9_GPU_DEVICE="${R9_GPU_DEVICE},xres=${R9_XRES},yres=${R9_YRES}"
# T8.6 bridge (removed at T8.7): the launch base's boot string unless the
# caller named one.
if [ -n "${R9_DISK:-}" ] && [ -z "${R9_BOOTARGS:-}" ]; then
	R9_BOOTARGS="$R9_ROOT_BOOTARGS"
fi
R9_BOOTARGS_FILTERED=
# shellcheck disable=SC2086  # bootargs is intentionally whitespace-tokenized
for token in ${R9_BOOTARGS:-}; do
	case "$token" in
		gpu_res=*|desktop_autologin=*) ;;
		*) R9_BOOTARGS_FILTERED="${R9_BOOTARGS_FILTERED:+$R9_BOOTARGS_FILTERED }$token" ;;
	esac
done
R9_DESKTOP_AUTOLOGIN=0
if [ "$R9_DISPLAY" = "none" ]; then R9_DESKTOP_AUTOLOGIN=1; fi
R9_BOOTARGS="${R9_BOOTARGS_FILTERED:+$R9_BOOTARGS_FILTERED }gpu_res=${R9_XRES}x${R9_YRES} desktop_autologin=${R9_DESKTOP_AUTOLOGIN}"

# T8.6 bridge (removed at T8.7): the root boot string is capped at 256 bytes
# and 32 pairs on r9 (aarch64/src/platform/virt/bootconf.rs).  Refuse an
# oversized one at launch rather than letting the kernel panic on it.
if [ -n "${R9_DISK:-}" ]; then
	[ "${#R9_BOOTARGS}" -le 256 ] \
		|| err "root boot string is ${#R9_BOOTARGS} bytes; r9 caps it at 256: '$R9_BOOTARGS'"
	R9_BOOTARGS_PAIRS=0
	set -f
	# shellcheck disable=SC2086  # bootargs is intentionally whitespace-tokenized
	for boot_token in $R9_BOOTARGS; do
		case "$boot_token" in
			=*) err "root boot string has an empty key: '$boot_token'" ;;
			*=*) R9_BOOTARGS_PAIRS=$((R9_BOOTARGS_PAIRS + 1)) ;;
			*)
				[ "$R9_BOOTARGS_PAIRS" -gt 0 ] \
					|| err "root boot string starts with a continuation token: '$boot_token'"
				;;
		esac
	done
	set +f
	[ "$R9_BOOTARGS_PAIRS" -le 32 ] \
		|| err "root boot string has $R9_BOOTARGS_PAIRS pairs; r9 caps it at 32"
	[ -f "$R9_DISK" ] || err "R9_DISK=$R9_DISK: not a regular file"
	[ -r "$R9_DISK" ] || err "R9_DISK=$R9_DISK: not readable"
fi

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
[ -f "$R9_ROOT/xtask/manifests/arm64/$R9_DESKTOP_IMAGE.toml" ] \
	|| err "$R9_ROOT/xtask/manifests/arm64/$R9_DESKTOP_IMAGE.toml is missing — the desktop image manifest is part of this checkout"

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
echo "== resolution:  ${R9_XRES}x${R9_YRES}"
echo "== audio:       -audiodev $R9_AUDIODEV,id=snd0 -device virtio-sound-pci"
if [ -n "${R9_DISK:-}" ]; then
	echo "== disk (T8.6 bridge): $R9_DISK — virtio-blk-pci-non-transitional at slot 3 (#S/sdF0/data)"
	echo "== root bootargs: '${R9_BOOTARGS}' (${#R9_BOOTARGS} bytes, $R9_BOOTARGS_PAIRS pairs)"
fi

# --- step 1: the desktop image ----------------------------------------

mkdir -p "$R9_GATE_OUT"
echo "== step 1/3: assembling image $R9_DESKTOP_IMAGE (cargo xtask image --arch aarch64 --image $R9_DESKTOP_IMAGE)"
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image "$R9_DESKTOP_IMAGE" ) \
	|| err "$R9_DESKTOP_IMAGE image assembly failed (the engine's diagnostics are above)"
R9_INITRD="$R9_ROOT/target/images/aarch64/$R9_DESKTOP_IMAGE.paq"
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
	echo "== connect:     r9term-desktop -h <guest 192.168.105.x|192.168.106.x> -p 17010 ..."
else
	# Strictly loopback: nothing on the LAN reaches the guest CPU service.
	# shellcheck disable=SC2054  # the commas are qemu's key=value syntax
	NET=( -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:${R9_CPU_HOST_PORT}-:17010,hostfwd=tcp:127.0.0.1:${R9_R9CPU_HOST_PORT}-:17019" \
		-device virtio-net-pci-non-transitional,netdev=n0 )
	echo "== net:         user (slirp) hostfwd tcp:127.0.0.1:$R9_CPU_HOST_PORT -> guest :17010 (cpusrv)"
	echo "==               hostfwd tcp:127.0.0.1:$R9_R9CPU_HOST_PORT -> guest :17019 (r9cpu)"
	echo "== connect:     r9term-desktop -h 127.0.0.1 -p $R9_CPU_HOST_PORT ..."
fi

INPUT=()
SERIAL=( -serial mon:stdio )
if [ "$R9_DISPLAY" != "none" ]; then
	# shellcheck disable=SC2054  # the commas are qemu's key=value syntax
	INPUT=( -device virtio-keyboard-pci,disable-legacy=on \
		-device virtio-tablet-pci,disable-legacy=on )
	if [ "${R9_SERIAL_STDIO:-0}" != "1" ]; then
		SERIAL=( -serial vc )
	fi
fi

DISK=()
if [ -n "${R9_DISK:-}" ]; then
	# T8.6 bridge (removed at T8.7): the root disk at PCI slot 3, the same
	# attachment shape as nix/gates/r9pkgs-switch-r9.sh (#S/sdF0/data).
	# It is placed before the auto-addressed devices so QEMU reserves slot 3
	# instead of assigning a GPU/input/NIC slot there first.
	DISK=( -drive "file=$R9_DISK,format=raw,if=none,id=sd0,cache=writeback" \
		-device virtio-blk-pci-non-transitional,drive=sd0,addr=0x3 )
fi

set -- "$R9_QEMU" \
	-M "$R9_MACHINE" -cpu "$R9_CPU" -smp "$R9_SMP" -m "$R9_MEMORY" -accel "$R9_ACCEL" \
	-kernel "$R9_KERNEL" \
	-dtb "$DTB" \
	-device "loader,file=$R9_INITRD,addr=0x48000000" \
	${DISK[@]+"${DISK[@]}"} \
	-display "$R9_DISPLAY" \
	-device "$R9_GPU_DEVICE" \
	-audiodev "$R9_AUDIODEV,id=snd0" \
	-device "virtio-sound-pci,audiodev=snd0,disable-legacy=on" \
	${INPUT[@]+"${INPUT[@]}"} \
	"${NET[@]}" \
	"${SERIAL[@]}"

echo "== step 2/3: DTB patched at $DTB"
echo "== step 3/3: launching qemu — serial ${SERIAL[*]} (ctrl-a x to quit on stdio)"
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
