#!/usr/bin/env bash
# gates/audio/audio-smoke-a64.sh — the VirtIO-Sound + #V live smoke.
#
# Boots the kernel-only `virtaudio` profile (dev = ["audio", "vm"]) with a
# modern 1af4:1059 `virtio-sound-pci` on qemu's `-audiodev none` backend
# and asserts the serial proof:
#
#   1. the PCI walk discovered 1af4:1059 at bus 0,
#   2. the sound device negotiated VERSION_1 and published `#A`,
#   3. the bind configured PCM stream 0 (SET_PARAMS, PREPARE, START);
#      a `PCM stream not configured` line fails the gate on its own,
#   4. `#A/audiostat` served the 64-byte "R9AUSTAT" record,
#   5. the hypervisor probe ran and `#V/clone` allocated a VM,
#   6. both boot checks passed with no panic or fault line.
#
# aarch64 always runs (the ELF boots with -kernel).  x86_64 needs the
# grub-mkrescue ISO channel, which only an x86_64-linux host builds; on
# any other host the q35 leg is skipped with a named GATE-VENUE line.
#
# Env:
#   R9_ROOT          the checkout (default $PWD)
#   R9_GATE_OUT      captures (default target/gates/audio)
#   R9_ARCHS         "aarch64" (default) or "aarch64 x86_64"
#   R9_ACCEL         tcg (default) | hvf (aarch64 only) | kvm
#   R9_AUDIO_TIMEOUT seconds a boot may take (default 120)
#   R9_AUDIO_CHECK   judge this existing capture only (no build, no boot)
#
# usage: nix develop --command gates/audio/audio-smoke-a64.sh

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/audio}"
R9_ARCHS="${R9_ARCHS:-aarch64}"
R9_ACCEL="${R9_ACCEL:-tcg}"
R9_AUDIO_TIMEOUT="${R9_AUDIO_TIMEOUT:-120}"
mkdir -p "$R9_GATE_OUT"

err() { echo "error: $*" >&2; exit 1; }
note() { echo "== $*"; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
command -v cargo >/dev/null || err "cargo is not on PATH — run inside nix develop"

check_capture() {
    local log="$1" arch="$2"
    [ -s "$log" ] || { echo "--- capture $log is empty"; return 1; }
    # audio: boot check PASS only reads audiostat, so a dead stream needs its own refusal.
    if grep -qF "virtio-sound: PCM stream not configured" "$log"; then
        echo "AUDIO-SMOKE-FAIL: $(grep -m1 -F "virtio-sound: PCM stream not configured" "$log" | tr -d '\r')"
        return 1
    fi
    local want
    for want in \
        "pci: virtio-sound 1af4:1059 at" \
        "virtio-sound: 1af4:1059 features offered" \
        "virtio-sound: PCM stream 0 configured" \
        "virtio-sound: live backend published (#A)" \
        "devaudio: #A/audiostat \"R9AUSTAT\" 64 bytes ok" \
        "audio: boot check PASS" \
        "vm: hypervisor probe" \
        "devvm: #V clone vm" \
        "vm: boot check PASS"
    do
        grep -qF -- "$want" "$log" || { echo "missing marker [$want] in $log"; return 1; }
    done
    if grep -Eiq "panic|unhandled interrupt|kernel fault|device fault" "$log"; then
        grep -Ein "panic|unhandled interrupt|kernel fault|device fault" "$log" | head -5
        return 1
    fi
    echo "PASS: $arch VirtIO-Sound #A + #V clone smoke ($log)"
}

run_aarch64() {
    note "aarch64: building virtaudio"
    ( cd "$R9_ROOT" && cargo xtask build --arch aarch64 --config virtaudio )
    local kernel="$R9_ROOT/target/aarch64-unknown-none-elf/debug/aarch64"
    [ -f "$kernel" ] || err "aarch64 kernel missing at $kernel"
    local machine="virt,gic-version=2" cpu="cortex-a72" dtb="$R9_ROOT/aarch64/lib/virt-gicv2.dtb"
    if [ "$R9_ACCEL" = "hvf" ]; then
        machine="virt,gic-version=3"; cpu="host"
        dtb="$R9_ROOT/aarch64/lib/virt-gicv3.dtb"
    fi
    local log="$R9_GATE_OUT/audio-aarch64.log"
    rm -f "$log"
    note "aarch64: qemu $machine accel=$R9_ACCEL virtio-sound-pci (audiodev none)"
    timeout "$R9_AUDIO_TIMEOUT" qemu-system-aarch64 \
        -M "$machine" -cpu "$cpu" -smp 2 -m 1024M \
        -accel "$R9_ACCEL" -kernel "$kernel" -dtb "$dtb" \
        -display none -monitor none -no-reboot \
        -audiodev none,id=snd0 \
        -device virtio-sound-pci,audiodev=snd0,disable-legacy=on \
        -serial "file:$log" || true
    check_capture "$log" aarch64
}

run_x86_64() {
    if [ "$(uname -s)" != "Linux" ] || [ "$(uname -m)" != "x86_64" ]; then
        echo "GATE-VENUE: x86_64 leg skipped — the q35 channel needs an x86_64-linux host (grub-mkrescue i386-pc); the aarch64 leg is the local evidence"
        return 0
    fi
    note "x86_64: building q35audio"
    ( cd "$R9_ROOT" && cargo xtask build --arch x86-64 --config q35audio )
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
    local log="$R9_GATE_OUT/audio-x86_64.log"
    rm -f "$log"
    note "x86_64: qemu q35 accel=tcg virtio-sound-pci (audiodev none)"
    timeout "$R9_AUDIO_TIMEOUT" qemu-system-x86_64 \
        -M q35 -cpu qemu64 -smp 2 -m 1024M -accel tcg \
        -display none -monitor none -no-reboot \
        -audiodev none,id=snd0 \
        -device virtio-sound-pci,audiodev=snd0,disable-legacy=on \
        -serial "file:$log" -cdrom "$iso_dir/boot.iso" || true
    check_capture "$log" x86_64
}

if [ -n "${R9_AUDIO_CHECK:-}" ]; then
    check_capture "$R9_AUDIO_CHECK" capture
    exit 0
fi

for arch in $R9_ARCHS; do
    case "$arch" in
        aarch64) run_aarch64 ;;
        x86_64|q35) run_x86_64 ;;
        *) err "unknown arch $arch (want aarch64|x86_64)" ;;
    esac
done
note "all requested VirtIO-Sound smoke legs passed"
