#!/usr/bin/env bash
# Build (and optionally flash) a bootable Orange Pi RV2 microSD image.
#
# The image layout, firmware files and board DTB come from the pinned inputs:
#   - nix/hardware/boards/orangepi-rv2-extents.manifest
#   - nix/firmware/orangepi-rv2.nix (FSBL/OpenSBI/U-Boot + patched RV2 DTB)
#   - r9 riscv64 kernel flat image + xtask riscv64 install.paq
#
# Flashing is never implicit: --flash requires --confirm-device naming the
# exact same device and is intended only for a sacrificial microSD after the
# owner's explicit approval for that device/test.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${OUT:-$ROOT/target/images/riscv64/rv2-installer.img}"
REPORT="${REPORT:-${OUT%.img}.json}"
DISK_MIB="${DISK_MIB:-512}"
FIRMWARE_DIR="${FIRMWARE_DIR:-}"
KERNEL_FLAT="${KERNEL_FLAT:-}"
INITRD="${INITRD:-}"
FLASH_DEV=""
CONFIRM_DEVICE=""
REPORT_EXPLICIT=0

usage() {
    cat <<'EOF'
Usage: mk-rv2-sdcard.sh [options]

  --firmware-dir DIR     directory containing the pinned firmware outputs
                         (default: nix build .#orangepi-rv2-firmware)
  --kernel-flat FILE     objcopy -O binary riscv64 kernel
                         (default: cargo xtask build/dist riscv64 orangepi_rv2)
  --initrd FILE          r9 paqfs installer initrd (default: xtask install image)
  --out FILE             output SD image path
  --report FILE          JSON verification report path
  --disk-mib N           image size in MiB (default 512, must leave room for GPT)

  --flash DEVICE         write the completed image to DEVICE (requires
                         --confirm-device DEVICE; e.g. /dev/diskN or /dev/sdX)
  --confirm-device DEV   exact device passed to --flash; mismatches are refused
EOF
}

die() { echo "mk-rv2-sdcard: $*" >&2; exit 1; }

while [[ "$#" -gt 0 ]]; do
    case "$1" in
        --firmware-dir) [[ $# -ge 2 ]] || die "--firmware-dir needs a value"; FIRMWARE_DIR="$2"; shift 2 ;;
        --kernel-flat) [[ $# -ge 2 ]] || die "--kernel-flat needs a value"; KERNEL_FLAT="$2"; shift 2 ;;
        --initrd) [[ $# -ge 2 ]] || die "$1 needs a value"; INITRD="$2"; shift 2 ;;
        --out) [[ $# -ge 2 ]] || die "--out needs a value"; OUT="$2"; [[ "$REPORT_EXPLICIT" -eq 1 ]] || REPORT="${OUT%.img}.json"; shift 2 ;;
        --report) [[ $# -ge 2 ]] || die "--report needs a value"; REPORT="$2"; REPORT_EXPLICIT=1; shift 2 ;;
        --disk-mib) [[ $# -ge 2 ]] || die "--disk-mib needs a value"; DISK_MIB="$2"; shift 2 ;;
        --flash) [[ $# -ge 2 ]] || die "--flash needs a value"; FLASH_DEV="$2"; shift 2 ;;
        --confirm-device) [[ $# -ge 2 ]] || die "--confirm-device needs a value"; CONFIRM_DEVICE="$2"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown argument: $1 (try --help)" ;;
    esac
done

if [[ -z "$FIRMWARE_DIR" ]]; then
    command -v nix >/dev/null 2>&1 || die "nix is required to build the RV2 firmware (or pass --firmware-dir)"
    FIRMWARE_DIR="$(cd "$ROOT" && nix build --no-link --print-out-paths .#orangepi-rv2-firmware)/firmware"
fi
[[ -d "$FIRMWARE_DIR" ]] || die "firmware directory not found: $FIRMWARE_DIR"

if [[ -z "$KERNEL_FLAT" ]]; then
    command -v cargo >/dev/null 2>&1 || die "cargo is required to build the RV2 kernel (or pass --kernel-flat)"
    (cd "$ROOT" && cargo xtask build --arch riscv64 --config orangepi_rv2)
    (cd "$ROOT" && cargo xtask dist --arch riscv64 --config orangepi_rv2)
    KERNEL_FLAT="$ROOT/target/riscv64-unknown-none-elf/debug/riscv64-qemu"
fi
[[ -s "$KERNEL_FLAT" ]] || die "kernel flat image not found: $KERNEL_FLAT"

if [[ -z "$INITRD" ]]; then
    command -v cargo >/dev/null 2>&1 || die "cargo is required to build the installer initrd (or pass --initrd)"
    (cd "$ROOT" && cargo xtask image --arch riscv64 --image install)
    INITRD="$ROOT/target/images/riscv64/install.paq"
fi
[[ -s "$INITRD" ]] || die "installer initrd not found: $INITRD"

mkdir -p "$(dirname "$OUT")" "$(dirname "$REPORT")"
python3 "$ROOT/scripts/rv2_sd_image.py" \
    --manifest "$ROOT/nix/hardware/boards/orangepi-rv2-extents.manifest" \
    --firmware-dir "$FIRMWARE_DIR" \
    --kernel-flat "$KERNEL_FLAT" \
    --initrd "$INITRD" \
    --out "$OUT" \
    --report "$REPORT" \
    --disk-mib "$DISK_MIB"

if [[ -n "$FLASH_DEV" ]]; then
    [[ -n "$CONFIRM_DEVICE" ]] || die "--flash requires --confirm-device $FLASH_DEV"
    [[ "$FLASH_DEV" == "$CONFIRM_DEVICE" ]] || die "--confirm-device '$CONFIRM_DEVICE' does not exactly match --flash '$FLASH_DEV'"
    case "$FLASH_DEV" in
        /dev/disk0|/dev/rdisk0) die "refusing to flash primary system disk $FLASH_DEV" ;;
    esac
    os="$(uname -s)"
    if [[ "$os" == "Darwin" ]]; then
        disk="${FLASH_DEV/\/dev\/rdisk/\/dev\/disk}"
        [[ "$disk" =~ ^/dev/disk[0-9]+$ ]] || die "refusing unexpected Darwin device: $FLASH_DEV"
        diskutil info "$disk" >/dev/null 2>&1 || die "unknown Darwin device: $disk"
        diskutil unmountDisk "$disk" >/dev/null
        raw="${disk/\/dev\/disk/\/dev\/rdisk}"
        dd if="$OUT" of="$raw" bs=4m
        diskutil eject "$disk" >/dev/null 2>&1 || true
    else
        [[ -b "$FLASH_DEV" ]] || die "target is not a block device: $FLASH_DEV"
        if command -v lsblk >/dev/null 2>&1; then
            root_src="$(findmnt -n -o SOURCE / 2>/dev/null || true)"
            root_disk="$(lsblk -no PKNAME "$root_src" 2>/dev/null | head -n1 || true)"
            [[ "$FLASH_DEV" != "/dev/$root_disk" && "$FLASH_DEV" != "$root_src" ]] \
                || die "refusing to flash host root media $FLASH_DEV"
        fi
        dd if="$OUT" of="$FLASH_DEV" bs=4M conv=fsync status=progress
    fi
    echo "mk-rv2-sdcard: flashed $OUT to $FLASH_DEV"
fi

echo "mk-rv2-sdcard: image=$OUT report=$REPORT"
