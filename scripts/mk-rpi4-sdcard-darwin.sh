#!/usr/bin/env bash
# Compose or smart-flash a Raspberry Pi 4B (BCM2711) SD card image on macOS (Darwin).
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "error: $(basename "$0") is macOS (Darwin) only; use mk-rpi4-sdcard-linux.sh on Linux" >&2
    exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib/rpi4-sdcard-common.sh
source "${SCRIPT_DIR}/lib/rpi4-sdcard-common.sh"

parse_common_args "$@"
stage_boot_files

build_boot_fat_darwin() {
    local fat_img="$1"
    dd if=/dev/zero of="$fat_img" bs=1M count="$BOOT_MB" status=none
    local dev mount_pt
    mount_pt="${STAGE}/mnt"
    mkdir -p "$mount_pt"
    dev="$(hdiutil attach -imagekey diskimage-class=CRawDiskImage -nomount "$fat_img" | awk 'NR==1 {print $1}')"
    cleanup_fat() {
        hdiutil detach "$dev" -force >/dev/null 2>&1 || true
        rm -rf "$STAGE"
    }
    trap cleanup_fat EXIT
    if [[ ! "$dev" =~ ^/dev/disk[0-9]+$ ]] \
        || ! diskutil info "$dev" | awk '$1 == "Virtual:" {print $2}' | grep -qx Yes; then
        echo "error: refusing to mount non-virtual device ${dev:-<none>}" >&2
        exit 1
    fi
    newfs_msdos -F 32 -v R9BOOT "$dev" >/dev/null
    diskutil mount -mountPoint "$mount_pt" "$dev" >/dev/null
    cp -R "${BOOT_DIR}/"* "$mount_pt/"
    sync
    diskutil unmount "$mount_pt" >/dev/null 2>&1 \
        || diskutil unmount force "$mount_pt" >/dev/null 2>&1 \
        || true
    hdiutil detach "$dev" >/dev/null 2>&1 || hdiutil detach "$dev" -force >/dev/null
    trap 'rm -rf "$STAGE"' EXIT
}

if [[ -n "$FOSSIL_ROOT" ]]; then
    FAT_IMG="${STAGE}/boot.fat"
    echo "==> Building ${BOOT_MB} MiB FAT32 boot partition (Darwin)"
    build_boot_fat_darwin "$FAT_IMG"
    XTASK_BIN="$(build_xtask_bin)"

    if [[ -n "$FLASH_DEV" ]]; then
        if [[ "$FLASH_DEV" == "/dev/disk0" || "$FLASH_DEV" == "/dev/rdisk0" ]]; then
            echo "error: refusing to flash primary system disk ${FLASH_DEV}" >&2
            exit 1
        fi
        DISK_NODE="${FLASH_DEV/\/dev\/rdisk/\/dev\/disk}"
        RAW_NODE="${DISK_NODE/\/dev\/disk/\/dev\/rdisk}"
        if [[ -z "$DISK_BYTES" ]]; then
            DISK_BYTES="$(diskutil info -plist "$DISK_NODE" | plutil -extract TotalSize raw -)"
        fi
        echo "==> Unmounting ${DISK_NODE} (${DISK_BYTES} bytes)"
        diskutil unmountDisk "$DISK_NODE"
        echo "==> Smart-flashing MBR + FAT32 + retargeted Fossil to ${RAW_NODE}"
        sudo "$XTASK_BIN" flash-fossil \
            --boot-fat "$FAT_IMG" \
            --fossil-root "$FOSSIL_ROOT" \
            --output "$RAW_NODE" \
            --disk-bytes "$DISK_BYTES"
        diskutil eject "$DISK_NODE" >/dev/null 2>&1 || true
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
    echo "    Smart-flash full SD card capacity (macOS):"
    if [[ "$RELEASE" -eq 1 ]]; then
        echo "      nix run .#mk-rpi4-sdcard -- --config ${CONFIG} --release --initrd ${INITRD} --fossil-root ${FOSSIL_ROOT} --flash /dev/diskN"
    else
        echo "      nix run .#mk-rpi4-sdcard -- --config ${CONFIG} --initrd ${INITRD} --fossil-root ${FOSSIL_ROOT} --flash /dev/diskN"
    fi
    echo "    Serial console:  GPIO 14 (TX) / GPIO 15 (RX) / GND @ 115200 8N1"
    exit 0
fi

mkdir -p "$(dirname "$OUTPUT")"
rm -f "$OUTPUT"

TOTAL_MB=$((BOOT_MB + DATA_MB + 2))
echo "==> Creating ${TOTAL_MB} MiB MBR/FAT32 image via hdiutil -> ${OUTPUT}"
dd if=/dev/zero of="$OUTPUT" bs=1M count="$TOTAL_MB" status=none
DEV="$(hdiutil attach -imagekey diskimage-class=CRawDiskImage -nomount "$OUTPUT" | awk 'NR==1 {print $1}')"
cleanup_dev() {
    hdiutil detach "$DEV" -force >/dev/null 2>&1 || true
    rm -rf "$STAGE"
}
trap cleanup_dev EXIT
if [[ ! "$DEV" =~ ^/dev/disk[0-9]+$ ]] \
    || ! diskutil info "$DEV" | awk '$1 == "Virtual:" {print $2}' | grep -qx Yes; then
    echo "error: refusing to partition non-virtual device ${DEV:-<none>}" >&2
    exit 1
fi

if [[ "$DATA_MB" -gt 0 ]]; then
    diskutil partitionDisk "$DEV" MBR FAT32 R9BOOT "${BOOT_MB}M" FreeSpace R9DATA R >/dev/null
else
    diskutil partitionDisk "$DEV" MBR FAT32 R9BOOT R >/dev/null
fi
diskutil unmount "${DEV}s1" >/dev/null 2>&1 || true
MOUNT_PT="${STAGE}/mnt"
mkdir -p "$MOUNT_PT"
diskutil mount -mountPoint "$MOUNT_PT" "${DEV}s1" >/dev/null
cp -R "${BOOT_DIR}/"* "$MOUNT_PT/"
sync
diskutil unmount "$MOUNT_PT" >/dev/null 2>&1 \
    || diskutil unmount force "$MOUNT_PT" >/dev/null 2>&1 \
    || true
hdiutil detach "$DEV" >/dev/null 2>&1 || hdiutil detach "$DEV" -force >/dev/null
trap 'rm -rf "$STAGE"' EXIT

echo "==> Done: ${OUTPUT}"
ls -lh "$OUTPUT"
echo "    Flash on macOS:  diskutil unmountDisk /dev/diskN && sudo dd if=${OUTPUT} of=/dev/rdiskN bs=4m status=progress"
echo "    Serial console:  GPIO 14 (TX) / GPIO 15 (RX) / GND @ 115200 8N1"
