#!/usr/bin/env bash
# gates/gpu/gpu-smoke.sh — the Phase 14 live VirtIO-GPU graphics smoke
# (GFX-01..GFX-04).
#
# Boots the kernel-only GPU profiles with a modern 1af4:1050
# `virtio-gpu-pci` and no host display, then asserts the serial proof:
#
#   1. the PCI walk discovered 1af4:1050 at bus 0
#   2. feature negotiation ran (Venus off on the software device: the
#      three bits 0|3|4 are absent and the 2D scanout path is chosen)
#   3. the controlq came up and the live backend was published
#   4. `#G` attach -> clone -> ctl served GET_DISPLAY_INFO (the ctl line
#      carries `mode 2d display <w>x<h>`)
#   5. `#i` attach -> new -> data draw 64x64 -> `v` flush -> refresh
#   6. the boot check passed with no panic or fault line
#
# aarch64 always runs (the ELF boots with -kernel).  x86_64 needs the
# grub-mkrescue ISO channel, which only an x86_64-linux host builds (the
# repo's X64-05 venue rule); on any other host the q35 leg is skipped
# with a named GATE-VENUE line and the script still gates aarch64.
#
# GFX-05 (Venus capset 4 + a hardware triangle) needs a host whose QEMU
# has virglrenderer and the `virtio-gpu-gl-pci` device model.  Darwin's
# stock qemu has neither (nix/qemu-virgl.nix builds one there); the Linux
# devshell's pkgs.qemu has both (measured 2026-12-18, QEMU 11.1.2).  A GL
# device needs a GL display — "-display none" is refused ("OpenGL is not
# supported by display backend 'none'") — so the GL leg boots under
# R9_GPU_DISPLAY (egl-headless by default) and asks the device for
# blob=true,venus=true,hostmem=R9_GPU_HOSTMEM: the plain virtio-gpu-gl-pci
# offers bits 0 and 4, not RESOURCE_BLOB, and the kernel keeps the 2D
# path.  The script does not fake the leg: with R9_GPU_DEVICE set to the
# gl device the same markers are required plus `venus on`, `mode venus`
# and the kernel's own proofs of the host memory aperture (`devgpu: blob
# map selftest ok`: two blobs mapped through the hostmem BAR, one
# unmapped and mapped again) and of the readback (`devgpu: readback
# selftest ok`: two patterns in one blob, three rectangles of them drawn
# into the 2D scanout and read back).
#
# Env:
#   R9_ROOT      the checkout (default $PWD)
#   R9_GATE_OUT  captures and ISO staging (default target/gates/gpu)
#   R9_ARCHS     "aarch64 x86_64" (default: both)
#   R9_ACCEL     tcg (default) | hvf (aarch64 only) | kvm — the x86_64 leg
#                takes kvm as -cpu host -accel kvm and tcg as qemu64
#   R9_GPU_DEVICE  virtio-gpu-pci (default) | virtio-gpu-gl-pci; a device
#                  string that carries its own properties (a comma) is
#                  passed to QEMU as it is
#   R9_GPU_DISPLAY  the GL leg's -display (default egl-headless)
#   R9_GPU_HOSTMEM  the GL leg's hostmem (default 256M; not added when the
#                  device string carries its own properties)
#   R9_ISO_BUILDER  the flake's r9-iso-builder (x86_64-linux only;
#                   default: `nix build .#iso-builder` when on Linux)
#   R9_GPU_TIMEOUT  seconds a boot may take (default 120)
#
# usage: nix develop --command gates/gpu/gpu-smoke.sh

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/gpu}"
R9_ARCHS="${R9_ARCHS:-aarch64 x86_64}"
R9_ACCEL="${R9_ACCEL:-tcg}"
R9_GPU_DEVICE="${R9_GPU_DEVICE:-virtio-gpu-pci}"
R9_GPU_TIMEOUT="${R9_GPU_TIMEOUT:-120}"
mkdir -p "$R9_GATE_OUT"

err() { echo "error: $*" >&2; exit 1; }
note() { echo "== $*"; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
command -v cargo >/dev/null || err "cargo is not on PATH — run inside nix develop"
command -v qemu-system-aarch64 >/dev/null || err "qemu-system-aarch64 is not on PATH"

case "$R9_GPU_DEVICE" in
    virtio-gpu-pci) VENUS=off ;;
    virtio-gpu-gl-pci) VENUS=on ;;
    virtio-gpu-gl-pci,*) VENUS=on ;;
    *) err "R9_GPU_DEVICE=$R9_GPU_DEVICE: want virtio-gpu-pci|virtio-gpu-gl-pci" ;;
esac
R9_GPU_DISPLAY="${R9_GPU_DISPLAY:-egl-headless}"
R9_GPU_HOSTMEM="${R9_GPU_HOSTMEM:-256M}"

# The device QEMU receives and the display it needs.  The software device
# boots with no display; the GL device needs a GL one, and offers the
# Venus bits only when asked for them.
GPU_DEV="$R9_GPU_DEVICE"
GPU_DISPLAY=none
if [ "$VENUS" = on ]; then
    GPU_DISPLAY="$R9_GPU_DISPLAY"
    case "$R9_GPU_DEVICE" in
        *,*) ;;
        *) GPU_DEV="$R9_GPU_DEVICE,blob=true,venus=true,hostmem=$R9_GPU_HOSTMEM" ;;
    esac
fi

# Every marker the serial capture must carry, in any order except the
# discovery/bind/boot-check sequence itself (asserted below in order).
check_capture() {
    local log="$1" arch="$2"
    [ -s "$log" ] || { echo "--- capture $log is empty"; return 1; }
    local want
    for want in \
        "pci: virtio-gpu 1af4:1050 at" \
        "virtio-gpu: 1af4:1050 features offered" \
        "virtio-gpu: controlq 0 of" \
        "virtio-gpu: 2D scanout " \
        "virtio-gpu: live backend published" \
        "devgpu: #G clone ctx" \
        "mode ${VENUS_OR_2D}" \
        "display " \
        "devdraw: #i client" \
        "draw 64x64 flush ok" \
        "gpu: boot check PASS"
    do
        grep -qF -- "$want" "$log" || { echo "missing marker [$want] in $log"; return 1; }
    done
    # The Venus leg's aperture proof (plan 14-02, T4): a host-mappable
    # blob was mapped through the hostmem BAR with RESOURCE_MAP_BLOB,
    # written and read, unmapped with its range reading clear, and mapped
    # again with its bytes intact.  A FAIL or a skipped line is not it.
    # ... and the readback's (plan 14-02, T3): two patterns in one blob,
    # three rectangles of them drawn into the 2D scanout and read back
    # from its backing.
    if [ "$VENUS_OR_2D" = venus ]; then
        for want in "devgpu: blob map selftest ok" "devgpu: readback selftest ok"; do
            grep -qF -- "$want" "$log" || { echo "missing marker [$want] in $log"; return 1; }
        done
        grep -n "devgpu: blob map selftest\|devgpu: readback selftest" "$log" | head -4
    fi
    if grep -Eiq "panic|unhandled interrupt|kernel fault|device fault" "$log"; then
        grep -Ein "panic|unhandled interrupt|kernel fault|device fault" "$log" | head -5
        return 1
    fi
    # The discovery must precede the bind, and the bind the check.
    local pci bind check
    pci=$(grep -n "pci: virtio-gpu 1af4:1050 at" "$log" | head -1 | cut -d: -f1)
    bind=$(grep -n "virtio-gpu: live backend published" "$log" | head -1 | cut -d: -f1)
    check=$(grep -n "gpu: boot check PASS" "$log" | head -1 | cut -d: -f1)
    [ "$pci" -lt "$bind" ] && [ "$bind" -lt "$check" ] \
        || { echo "marker order wrong in $log (pci=$pci bind=$bind check=$check)"; return 1; }
    echo "PASS: $arch graphics smoke ($log)"
}

run_aarch64() {
    note "aarch64: building virtgpu"
    ( cd "$R9_ROOT" && cargo xtask build --arch aarch64 --config virtgpu )
    local kernel="$R9_ROOT/target/aarch64-unknown-none-elf/debug/aarch64"
    [ -f "$kernel" ] || err "aarch64 kernel missing at $kernel"
    local machine="virt,gic-version=2" cpu="cortex-a72" dtb="$R9_ROOT/aarch64/lib/virt-gicv2.dtb"
    if [ "$R9_ACCEL" = "hvf" ]; then
        machine="virt,gic-version=3"; cpu="host"
        dtb="$R9_ROOT/aarch64/lib/virt-gicv3.dtb"
    fi
    local log="$R9_GATE_OUT/gpu-aarch64.log"
    rm -f "$log"
    note "aarch64: qemu $machine accel=$R9_ACCEL device=$GPU_DEV display=$GPU_DISPLAY"
    timeout "$R9_GPU_TIMEOUT" qemu-system-aarch64 \
        -M "$machine" -cpu "$cpu" -smp 2 -m 1024M \
        -accel "$R9_ACCEL" -kernel "$kernel" -dtb "$dtb" \
        -display "$GPU_DISPLAY" -device "$GPU_DEV" \
        -serial "file:$log" -monitor none -no-reboot || true
    VENUS_OR_2D="${VENUS_2D:-2d}"
    check_capture "$log" aarch64
}

run_x86_64() {
    if [ "$(uname -s)" != "Linux" ] || [ "$(uname -m)" != "x86_64" ]; then
        echo "GATE-VENUE: x86_64 leg skipped — the q35 channel needs an x86_64-linux host (grub-mkrescue i386-pc); aarch64 leg is the local evidence"
        return 0
    fi
    note "x86_64: building q35gpu"
    ( cd "$R9_ROOT" && cargo xtask build --arch x86-64 --config q35gpu )
    local kernel="$R9_ROOT/target/x86_64-unknown-none-elf/debug/x86_64"
    [ -f "$kernel" ] || err "x86_64 kernel missing at $kernel"
    local builder="${R9_ISO_BUILDER:-}"
    if [ -z "$builder" ]; then
        builder=$( cd "$R9_ROOT" && nix build .#iso-builder --no-link --print-out-paths 2>/dev/null | tail -1 )/bin/r9-iso-builder || true
    fi
    [ -x "$builder" ] || err "R9_ISO_BUILDER is not executable (x86_64-linux only); set it or run on that venue"
    local iso_dir="$R9_GATE_OUT/iso-x64"
    rm -rf "$iso_dir"; mkdir -p "$iso_dir"
    "$builder" "$kernel" "$iso_dir"
    [ -s "$iso_dir/boot.iso" ] || err "iso-builder produced no $iso_dir/boot.iso"
    local log="$R9_GATE_OUT/gpu-x86_64.log"
    rm -f "$log"
    local cpu=qemu64 accel=tcg
    case "$R9_ACCEL" in
        kvm) cpu=host; accel=kvm ;;
        tcg) ;;
        *) err "R9_ACCEL=$R9_ACCEL: the x86_64 leg takes tcg|kvm" ;;
    esac
    note "x86_64: qemu q35 accel=$accel device=$GPU_DEV display=$GPU_DISPLAY"
    timeout "$R9_GPU_TIMEOUT" qemu-system-x86_64 \
        -M q35 -cpu "$cpu" -smp 2 -m 1024M -accel "$accel" \
        -display "$GPU_DISPLAY" -device "$GPU_DEV" \
        -serial "file:$log" -monitor none -no-reboot \
        -cdrom "$iso_dir/boot.iso" || true
    VENUS_OR_2D="${VENUS_2D:-2d}"
    check_capture "$log" x86_64
}

VENUS_2D="$([ "$VENUS" = on ] && echo venus || echo 2d)"
for arch in $R9_ARCHS; do
    case "$arch" in
        aarch64) run_aarch64 ;;
        x86_64|q35) run_x86_64 ;;
        *) err "unknown arch $arch (want aarch64|x86_64)" ;;
    esac
done
note "all requested graphics smoke legs passed"
