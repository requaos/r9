#!/usr/bin/env bash
set -euo pipefail

INSTANCE="${MINIMEGA_LIMA_INSTANCE:-minimega-arm64}"
CPUS="${MINIMEGA_CPUS:-4}"
MEMORY="${MINIMEGA_MEMORY:-8}"
DISK="${MINIMEGA_DISK:-40}"
LIMA_HOME="${LIMA_HOME:-$HOME/.lima}"
MINIMEGA_REF="${MINIMEGA_REF:-3284a63ba8f1486c46a88be06f8abb3fc7d15d53}"
ALPINE_VERSION="${MINIMEGA_ALPINE_VERSION:-3.22.8}"
ALPINE_SHA256="${MINIMEGA_ALPINE_SHA256:-dd3cec79d32a726d40bace8fc97c2d04f58d7da9dd9084e62a817ed6228181b7}"
GO_VERSION="${MINIMEGA_GO_VERSION:-1.24.13}"
GO_SHA256="${MINIMEGA_GO_SHA256:-74d97be1cc3a474129590c67ebf748a96e72d9f3a2b6fef3ed3275de591d49b3}"
RECREATE="${MINIMEGA_RECREATE:-0}"
SKIP_SMOKE="${MINIMEGA_SKIP_SMOKE:-0}"
KEEP_NESTED="${MINIMEGA_KEEP_NESTED:-0}"
export LIMA_HOME

if [[ "${MINIMEGA_VERBOSE:-0}" == "1" ]]; then
  set -x
fi

if [[ "$(uname -s)" != "Darwin" || "$(uname -m)" != "arm64" ]]; then
  echo "error: this bringup requires Apple Silicon macOS (aarch64-darwin)" >&2
  exit 1
fi

macos_major="$(sw_vers -productVersion | cut -d. -f1)"
if (( macos_major < 15 )); then
  echo "error: nested Virtualization.framework requires macOS 15 or newer" >&2
  exit 1
fi

cpu_brand="$(sysctl -n machdep.cpu.brand_string)"
if [[ ! "$cpu_brand" =~ Apple\ M([3-9]|[1-9][0-9]) ]]; then
  echo "error: nested Virtualization.framework requires Apple M3 or newer; found: $cpu_brand" >&2
  exit 1
fi

for cmd in limactl qemu-system-aarch64 curl git jq ssh; do
  command -v "$cmd" >/dev/null || {
    echo "error: required command not found: $cmd" >&2
    exit 1
  }
done

mkdir -p "$LIMA_HOME"

if limactl list --format '{{.Name}}' | grep -Fxq "$INSTANCE"; then
  if [[ "$RECREATE" == "1" ]]; then
    limactl stop "$INSTANCE" || true
    limactl delete "$INSTANCE"
  else
    config="$LIMA_HOME/$INSTANCE/lima.yaml"
    if [[ ! -f "$config" ]] || ! grep -Eq '^nestedVirtualization:[[:space:]]*true[[:space:]]*$' "$config"; then
      cat >&2 <<EOF
error: instance '$INSTANCE' already exists without nestedVirtualization=true.
Choose a new MINIMEGA_LIMA_INSTANCE, or explicitly replace it with:
  MINIMEGA_RECREATE=1 nix run ./tools/minimega-arm64#minimega-arm64
EOF
      exit 1
    fi
  fi
fi

if ! limactl list --format '{{.Name}}' | grep -Fxq "$INSTANCE"; then
  limactl create \
    --name="$INSTANCE" \
    --vm-type=vz \
    --arch=aarch64 \
    --cpus="$CPUS" \
    --memory="$MEMORY" \
    --disk="$DISK" \
    --nested-virt \
    template://ubuntu-24.04
fi

limactl start --timeout=10m "$INSTANCE"

for _ in $(seq 1 90); do
  if limactl shell "$INSTANCE" true >/dev/null 2>&1; then
    break
  fi
  sleep 2
done

limactl shell "$INSTANCE" true >/dev/null
GUEST_HOME="$(limactl shell "$INSTANCE" bash -lc "printf '%s' \"\$HOME\"")"
home="$GUEST_HOME"

limactl shell "$INSTANCE" sudo bash -s -- "$GO_VERSION" "$GO_SHA256" <<'GUEST_ROOT'
set -euo pipefail
go_version="$1"
go_sha256="$2"
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y \
  bash-completion build-essential ca-certificates cpu-checker curl \
  dnsmasq dosfstools file git isc-dhcp-client iproute2 libpcap-dev \
  ntfs-3g openssh-client openvswitch-switch python3-build python3-pip \
  qemu-efi-aarch64 qemu-system-arm qemu-utils
curl -fsSL "https://go.dev/dl/go${go_version}.linux-arm64.tar.gz" -o "/tmp/go${go_version}.linux-arm64.tar.gz"
printf '%s  %s\n' "$go_sha256" "/tmp/go${go_version}.linux-arm64.tar.gz" | sha256sum -c -
rm -rf /usr/local/go
tar -C /usr/local -xzf "/tmp/go${go_version}.linux-arm64.tar.gz"
ln -sf /usr/local/go/bin/go /usr/local/bin/go
ln -sf /usr/local/go/bin/gofmt /usr/local/bin/gofmt
go version
systemctl enable --now openvswitch-switch
test -c /dev/kvm
kvm-ok
qemu-system-aarch64 --version
ovs-vsctl show
GUEST_ROOT

limactl shell "$INSTANCE" bash -s -- "$GUEST_HOME" "$MINIMEGA_REF" "$ALPINE_VERSION" "$ALPINE_SHA256" <<'GUEST_BUILD'
set -euo pipefail
umask 022
home="$1"
ref="$2"
version="$3"
expected="$4"

mkdir -p "${home}"/minimega "${home}"/images
if [[ ! -d "${home}"/minimega/.git ]]; then
  git -C "${home}"/minimega init
  git -C "${home}"/minimega remote add origin https://github.com/sandia-minimega/minimega.git
fi
git -C "${home}"/minimega fetch --depth 1 origin "$ref"
git -C "${home}"/minimega checkout --detach FETCH_HEAD
if [[ ! -x "${home}"/minimega/bin/minimega ]]; then
  cd "${home}"/minimega
  ./scripts/all.bash
fi

iso="alpine-virt-${version}-aarch64.iso"
curl -fsSL "https://dl-cdn.alpinelinux.org/alpine/v3.22/releases/aarch64/${iso}" \
  -o "${home}"/images/${iso}
printf '%s  %s\n' "$expected" "${home}"/images/${iso} | sha256sum -c -
test -x "${home}/minimega/bin/minimega"
GUEST_BUILD

if [[ "$SKIP_SMOKE" == "1" ]]; then
  cat <<EOF
minimega is built and Open vSwitch is running in '$INSTANCE'.
Enter the VM with:
  limactl shell $INSTANCE
Run minimega with:
  sudo "${home}"/minimega/bin/minimega -e vm info
EOF
  exit 0
fi

limactl shell "$INSTANCE" sudo bash -s -- "$GUEST_HOME" "$ALPINE_VERSION" <<'GUEST_SMOKE'
set -euo pipefail
home="$1"
version="$2"
iso="alpine-virt-${version}-aarch64.iso"
MM="${home}"/minimega/bin/minimega
if ! pgrep -f ""${home}"/minimega/bin/minimega -nostdin" >/dev/null; then
  "$MM" -nostdin >/var/log/minimega.log 2>&1 &
fi
for _ in $(seq 1 60); do
  if "$MM" -e vm info >/dev/null 2>&1; then
    break
  fi
  sleep 1
done

"$MM" -e vm config qemu /usr/bin/qemu-system-aarch64
"$MM" -e vm config machine virt
"$MM" -e vm config cpu host
"$MM" -e vm config memory 512
"$MM" -e vm config vcpus 1
"$MM" -e vm config cdrom "${home}"/images/${iso}
"$MM" -e vm config backchannel false
"$MM" -e vm config usb-use-xhci true
"$MM" -e vm config qemu-override 'bus=usb-bus.0' 'bus=xhci.0'
"$MM" -e vm config qemu-override '-boot once=d' '-boot d'
"$MM" -e vm config qemu-override 'media=cdrom' 'media=cdrom,if=none'
"$MM" -e vm config qemu-append -enable-kvm -device virtio-gpu-pci -device usb-kbd,bus=xhci.0
"$MM" -e vm launch kvm nested-smoke
"$MM" -e vm start nested-smoke
sleep 8
"$MM" -e vm info | grep -F nested-smoke
"$MM" -e vm screenshot nested-smoke file "${home}/nested-smoke.png" 100
test -s "${home}"/nested-smoke.png
file "${home}"/nested-smoke.png
GUEST_SMOKE

if [[ "$KEEP_NESTED" == "0" ]]; then
  limactl shell "$INSTANCE" sudo "${home}"/minimega/bin/minimega -e vm kill nested-smoke
fi

cat <<EOF
SUCCESS: nested KVM and a minimega guest launch passed in '$INSTANCE'.

Enter the Linux VM:
  limactl shell $INSTANCE

Run minimega:
  sudo "${home}"/minimega/bin/minimega -e vm info

The smoke guest was $( [[ "$KEEP_NESTED" == "0" ]] && echo "stopped" || echo "left running" ).
The outer Ubuntu VM and Open vSwitch remain running.
EOF
