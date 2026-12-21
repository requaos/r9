#!/usr/bin/env bash
# Compose or smart-flash a Raspberry Pi 4B (BCM2711) SD card image on Linux.
set -euo pipefail

if [[ "$(uname -s)" != "Linux" ]]; then
    echo "error: $(basename "$0") is Linux only; use mk-rpi4-sdcard-darwin.sh on macOS" >&2
    exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib/rpi4-sdcard-common.sh
source "${SCRIPT_DIR}/lib/rpi4-sdcard-common.sh"

parse_common_args "$@"
stage_boot_files

build_boot_fat_linux() {
    local fat_img="$1"
    dd if=/dev/zero of="$fat_img" bs=1M count="$BOOT_MB" status=none
    mkfs.vfat -F 32 -n R9BOOT "$fat_img" >/dev/null
    mcopy -i "$fat_img" "${BOOT_DIR}/"* ::/
}

refuse_root_disk_linux() {
    local target="$1"
    local real_target root_src root_disk
    real_target="$(readlink -f "$target")"
    if [[ ! -b "$real_target" ]]; then
        echo "error: ${target} is not a block device" >&2
        exit 1
    fi
    root_src="$(findmnt -n -o SOURCE / 2>/dev/null || true)"
    if [[ -n "$root_src" ]]; then
        root_disk="/dev/$(lsblk -no PKNAME "$root_src" 2>/dev/null | head -n1)"
        if [[ "$real_target" == "$root_disk" || "$real_target" == "$root_src" ]]; then
            echo "error: refusing to flash host root disk ${real_target}" >&2
            exit 1
        fi
    fi
}

unmount_partitions_linux() {
    local target="$1" part
    while IFS= read -r part; do
        [[ -n "$part" ]] || continue
        sudo umount "$part" 2>/dev/null || true
    done < <(lsblk -ln -o PATH,MOUNTPOINT "$target" | awk '$2 != "" {print $1}')
}

if [[ -n "$FOSSIL_ROOT" ]]; then
    FAT_IMG="${STAGE}/boot.fat"
    echo "==> Building ${BOOT_MB} MiB FAT32 boot partition (Linux)"
    build_boot_fat_linux "$FAT_IMG"
    XTASK_BIN="$(build_xtask_bin)"

    if [[ -n "$FLASH_DEV" ]]; then
        refuse_root_disk_linux "$FLASH_DEV"
        if [[ -z "$DISK_BYTES" ]]; then
            DISK_BYTES="$(sudo blockdev --getsize64 "$FLASH_DEV")"
        fi
        echo "==> Unmounting partitions on ${FLASH_DEV} (${DISK_BYTES} bytes)"
        unmount_partitions_linux "$FLASH_DEV"
        echo "==> Smart-flashing MBR + FAT32 + retargeted Fossil to ${FLASH_DEV}"
        sudo "$XTASK_BIN" flash-fossil \
            --boot-fat "$FAT_IMG" \
            --fossil-root "$FOSSIL_ROOT" \
            --output "$FLASH_DEV" \
            --disk-bytes "$DISK_BYTES"
        sync
        sudo blockdev --rereadpt "$FLASH_DEV" 2>/dev/null || true
        echo "==> Flash complete!"
        echo "    Serial console:  GPIO 14 (TX) / GPIO 15 (RX) / GND @ 115200 8N1"
        exit 0
    fi

    mkdir -p "$(dirname "$OUTPUT")"
    FLASH_ARGS=(
        flash-fossil
        --boot-fat "$FAT_IMG"
        --fossil-root "$FOSSIL_ROOT"
        --output "$OUTPUT"
    )
    if [[ -n "$DISK_BYTES" ]]; then
        FLASH_ARGS+=(--disk-bytes "$DISK_BYTES")
    fi
    "$XTASK_BIN" "${FLASH_ARGS[@]}"
    echo "==> Done: ${OUTPUT}"
    ls -lh "$OUTPUT"
    echo "    Smart-flash full SD card capacity (Linux):"
    if [[ "$RELEASE" -eq 1 ]]; then
        echo "      nix run .#mk-rpi4-sdcard -- --config ${CONFIG} --release --initrd ${INITRD} --fossil-root ${FOSSIL_ROOT} --flash /dev/sdX"
    else
        echo "      nix run .#mk-rpi4-sdcard -- --config ${CONFIG} --initrd ${INITRD} --fossil-root ${FOSSIL_ROOT} --flash /dev/sdX"
    fi
    echo "    Serial console:  GPIO 14 (TX) / GPIO 15 (RX) / GND @ 115200 8N1"
    exit 0
fi

mkdir -p "$(dirname "$OUTPUT")"
rm -f "$OUTPUT"

TOTAL_MB=$((BOOT_MB + DATA_MB + 2))
echo "==> Creating ${TOTAL_MB} MiB MBR/FAT32 image via mtools -> ${OUTPUT}"
FAT_IMG="${STAGE}/boot.fat"
build_boot_fat_linux "$FAT_IMG"

dd if=/dev/zero of="$OUTPUT" bs=1M count="$TOTAL_MB" status=none
BOOT_SECTORS=$((BOOT_MB * 2048))
if [[ "$DATA_MB" -gt 0 ]]; then
    DATA_START=$((2048 + BOOT_SECTORS))
    DATA_SECTORS=$((DATA_MB * 2048))
    printf 'label: dos\n2048,%d,0c,*\n%d,%d,39\n' "$BOOT_SECTORS" "$DATA_START" "$DATA_SECTORS" \
        | sfdisk "$OUTPUT" >/dev/null
else
    printf 'label: dos\n2048,%d,0c,*\n' "$BOOT_SECTORS" | sfdisk "$OUTPUT" >/dev/null
fi
dd if="$FAT_IMG" of="$OUTPUT" bs=512 seek=2048 conv=notrunc status=none

echo "==> Done: ${OUTPUT}"
ls -lh "$OUTPUT"
echo "    Flash on Linux:  sudo dd if=${OUTPUT} of=/dev/sdX bs=4M conv=fsync status=progress"
echo "    Serial console:  GPIO 14 (TX) / GPIO 15 (RX) / GND @ 115200 8N1"
