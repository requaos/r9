#!/usr/bin/env bash
# Compose a bootable Orange Pi 5 Pro (RK3588S) eMMC boot/recovery image (.img).
#
# Boot chain targeted by this script:
#   BootROM -> 128 GB eMMC: idbloader.img (SPL + TF-A BL31) @ sector 64,
#             u-boot.itb @ sector 16384 -> U-Boot/EDK2 distro boot ->
#             1 TB NVMe primary r9 (Image + bootfs.paq + DTB) with the
#             eMMC FAT32 boot partition as the recovery fallback.
#
# The eMMC image reserves 16 MiB for the Rockchip loader area, then creates
# an MBR FAT32 R9BOOT partition holding the flat r9 kernel, optional initrd,
# optional DTB, extlinux.conf and uEnv.txt.  Pass --firmware-dir with
# idbloader.img + u-boot.itb to embed the bootloader at the RK3588 offsets;
# without it the script still emits the FAT recovery/kernel image and warns.
#
# Works on Linux (sfdisk/mkfs.vfat/mtools) or macOS (hdiutil/diskutil/dd).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CONFIG="orangepi5pro"
KERNEL_BIN=""
RELEASE=0
INITRD=""
DTB=""
FIRMWARE_DIR=""
CMDLINE=""
OUTPUT="${REPO_ROOT}/target/r9-opi5pro-emmc.img"
BOOT_MB=128
DATA_MB=0
LOADER_MB=16

usage() {
    cat <<EOF
Usage: $(basename "$0") [options]

Options:
  --config <name>         xtask aarch64 config (default: orangepi5pro;
                          use orangepi5proshell with --initrd)
  --release               Build release profile (--release)
  --kernel <path>         Use a prebuilt flat kernel binary instead of cargo xtask dist
  --initrd <path>         Bundle bootfs.paq as the eMMC recovery initrd
  --dtb <path>            Stage rk3588s-orangepi-5-pro.dtb in the boot partition
  --firmware-dir <dir>    Directory with idbloader.img and u-boot.itb
  --cmdline <text>        Extra kernel bootargs appended to the serial console args
  --boot-mb <N>           FAT32 R9BOOT partition size in MiB (default: 128)
  --data-mb <N>           Optional raw Partition 2 size in MiB (default: 0)
  --output <path>         Output .img path (default: target/r9-opi5pro-emmc.img)
  -h, --help              Show this help

Normal use: Flash to the 128 GB eMMC module (bootloader + recovery); install
the primary r9 kernel/bootfs on the 1 TB NVMe (e.g. the same FAT/extlinux
payload) so U-Boot loads r9 from NVMe and falls back to this eMMC image.
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --config) CONFIG="$2"; shift 2 ;;
        --release) RELEASE=1; shift ;;
        --kernel) KERNEL_BIN="$2"; shift 2 ;;
        --initrd) INITRD="$2"; shift 2 ;;
        --dtb) DTB="$2"; shift 2 ;;
        --firmware-dir) FIRMWARE_DIR="$2"; shift 2 ;;
        --cmdline) CMDLINE="$2"; shift 2 ;;
        --boot-mb) BOOT_MB="$2"; shift 2 ;;
        --data-mb) DATA_MB="$2"; shift 2 ;;
        --output) OUTPUT="$2"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
    esac
done

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/r9-opi5pro-stage.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT
BOOT_DIR="${STAGE}/boot"
mkdir -p "${BOOT_DIR}/extlinux"

# 1. Build or locate the flat kernel binary (aarch64-qemu).
if [[ -z "$KERNEL_BIN" ]]; then
    PROFILE_DIR="debug"
    XTASK_FLAGS=(dist --arch aarch64 --config "$CONFIG")
    if [[ "$RELEASE" -eq 1 ]]; then
        PROFILE_DIR="release"
        XTASK_FLAGS+=(--release)
    fi
    echo "==> Building aarch64 kernel (${XTASK_FLAGS[*]})"
    if command -v cargo >/dev/null 2>&1; then
        (cd "$REPO_ROOT" && cargo xtask "${XTASK_FLAGS[@]}")
    else
        (cd "$REPO_ROOT" && nix develop -c cargo xtask "${XTASK_FLAGS[@]}")
    fi
    KERNEL_BIN="${REPO_ROOT}/target/aarch64-unknown-none-elf/${PROFILE_DIR}/aarch64-qemu"
fi

if [[ -z "$KERNEL_BIN" || ! -f "$KERNEL_BIN" ]]; then
    echo "error: could not locate flat kernel binary aarch64-qemu (pass --kernel <path>)" >&2
    exit 1
fi
cp "$KERNEL_BIN" "${BOOT_DIR}/Image"

# 2. Optional initrd and DTB.
INITRD_LINE=""
if [[ -n "$INITRD" ]]; then
    if [[ ! -f "$INITRD" ]]; then
        echo "error: initrd not found: ${INITRD}" >&2
        exit 1
    fi
    cp "$INITRD" "${BOOT_DIR}/bootfs.paq"
    INITRD_LINE="    initrd /bootfs.paq"
fi

FDT_LINE=""
if [[ -n "$DTB" ]]; then
    if [[ ! -f "$DTB" ]]; then
        echo "error: dtb not found: ${DTB}" >&2
        exit 1
    fi
    cp "$DTB" "${BOOT_DIR}/rk3588s-orangepi-5-pro.dtb"
    FDT_LINE="    fdt /rk3588s-orangepi-5-pro.dtb"
elif [[ -n "$FIRMWARE_DIR" && -f "${FIRMWARE_DIR}/rk3588s-orangepi-5-pro.dtb" ]]; then
    cp "${FIRMWARE_DIR}/rk3588s-orangepi-5-pro.dtb" "${BOOT_DIR}/rk3588s-orangepi-5-pro.dtb"
    FDT_LINE="    fdt /rk3588s-orangepi-5-pro.dtb"
elif [[ -f "${REPO_ROOT}/aarch64/lib/rk3588s-orangepi-5-pro.dtb" ]]; then
    cp "${REPO_ROOT}/aarch64/lib/rk3588s-orangepi-5-pro.dtb" "${BOOT_DIR}/rk3588s-orangepi-5-pro.dtb"
    FDT_LINE="    fdt /rk3588s-orangepi-5-pro.dtb"
fi

# 3. Rockchip loader blobs (optional): idbloader.img @ sector 64,
#    u-boot.itb @ sector 16384.
IDBLOADER=""
UBOOT_ITB=""
if [[ -n "$FIRMWARE_DIR" ]]; then
    for cand in "${FIRMWARE_DIR}/idbloader.img" "${FIRMWARE_DIR}/idbloader.bin"; do
        if [[ -f "$cand" ]]; then IDBLOADER="$cand"; break; fi
    done
    for cand in "${FIRMWARE_DIR}/u-boot.itb" "${FIRMWARE_DIR}/u-boot-rockchip.bin"; do
        if [[ -f "$cand" ]]; then UBOOT_ITB="$cand"; break; fi
    done
fi
if [[ -z "$IDBLOADER" || -z "$UBOOT_ITB" ]]; then
    echo "==> Rockchip loader blobs not staged — image is a FAT recovery/kernel image only"
    echo "    (pass --firmware-dir with idbloader.img and u-boot.itb for a bootloader image)"
else
    echo "==> Embedding loaders: $(basename "$IDBLOADER") @ sector 64, $(basename "$UBOOT_ITB") @ sector 16384"
fi

# 4. extlinux.conf / uEnv.txt / recovery notes.
KERNEL_ARGS="console=ttyS2,1500000n8 earlycon=uart8250,mmio32,0xfeb50000"
if [[ -n "$CMDLINE" ]]; then
    KERNEL_ARGS="${KERNEL_ARGS} ${CMDLINE}"
fi

cat > "${BOOT_DIR}/extlinux/extlinux.conf" <<EOF
default r9
timeout 10
menu title r9 Orange Pi 5 Pro

label r9
    menu label r9 (NVMe primary / eMMC recovery)
    kernel /Image
${INITRD_LINE}
${FDT_LINE}
    append ${KERNEL_ARGS}
EOF

cat > "${BOOT_DIR}/uEnv.txt" <<EOF
# U-Boot distro-boot defaults for RK3588S Orange Pi 5 Pro (16 GB LPDDR5).
kernel_addr_r=0x02080000
fdt_addr_r=0x08300000
ramdisk_addr_r=0x0a200000
fdtfile=rk3588s-orangepi-5-pro.dtb
bootargs=${KERNEL_ARGS}
EOF

cat > "${BOOT_DIR}/README.txt" <<EOF
r9 Orange Pi 5 Pro eMMC boot/recovery payload
==============================================
Boot chain:
  BootROM -> eMMC idbloader.img (SPL + TF-A BL31, sector 64)
          -> eMMC u-boot.itb (sector 16384)
          -> U-Boot/EDK2 distro boot (extlinux.conf)
          -> 1 TB NVMe primary r9 Image/bootfs.paq/FDT
          -> eMMC R9BOOT partition fallback.

Install the same Image/bootfs.paq/extlinux.conf tree on the NVMe FAT/extlinux
partition for the primary boot path; keep this eMMC image as recovery.
Serial console: uart2 header, 1,500,000 8N1 (3.3V TTL).
EOF

# 5. Assemble the MBR disk image: 16 MiB loader gap, FAT32 R9BOOT, optional data.
mkdir -p "$(dirname "$OUTPUT")"
rm -f "$OUTPUT"
TOTAL_MB=$((LOADER_MB + BOOT_MB + DATA_MB + 2))
LOADER_SECTORS=$((LOADER_MB * 2048))
BOOT_SECTORS=$((BOOT_MB * 2048))

if [[ "$(uname -s)" == "Darwin" ]]; then
    echo "==> Creating ${TOTAL_MB} MiB MBR image via hdiutil -> ${OUTPUT}"
    dd if=/dev/zero of="$OUTPUT" bs=1m count="$TOTAL_MB" status=none
    DEV="$(hdiutil attach -imagekey diskimage-class=CRawDiskImage -nomount "$OUTPUT" | awk 'NR==1 {print $1}')"
    cleanup_dev() {
        hdiutil detach "$DEV" -force >/dev/null 2>&1 || true
        rm -rf "$STAGE"
    }
    trap cleanup_dev EXIT
    # A 15 MiB leading partition leaves the first 16 MiB clear for the
    # Rockchip loaders (idbloader @ 32 KiB, u-boot.itb @ 8 MiB).
    if [[ "$DATA_MB" -gt 0 ]]; then
        diskutil partitionDisk "$DEV" MBR MS-DOS R9LOAD 15M MS-DOS R9BOOT "${BOOT_MB}M" FreeSpace R9DATA R >/dev/null
    else
        diskutil partitionDisk "$DEV" MBR MS-DOS R9LOAD 15M MS-DOS R9BOOT "${BOOT_MB}M" FreeSpace >/dev/null
    fi
    MOUNT_PT="${STAGE}/mnt"
    mkdir -p "$MOUNT_PT"
    # R9BOOT is partition 2 behind the loader placeholder.
    mount -t msdos "${DEV}s2" "$MOUNT_PT"
    cp -R "${BOOT_DIR}/"* "$MOUNT_PT/"
    sync
    umount "$MOUNT_PT"
    hdiutil detach "$DEV" >/dev/null
    trap 'rm -rf "$STAGE"' EXIT
else
    echo "==> Creating ${TOTAL_MB} MiB MBR/FAT32 image via mtools -> ${OUTPUT}"
    FAT_IMG="${STAGE}/boot.fat"
    dd if=/dev/zero of="$FAT_IMG" bs=1M count="$BOOT_MB" status=none
    if command -v mkfs.vfat >/dev/null 2>&1; then
        mkfs.vfat -F 32 -n R9BOOT "$FAT_IMG" >/dev/null
    else
        mkfs.fat -F 32 -n R9BOOT "$FAT_IMG" >/dev/null
    fi
    mcopy -i "$FAT_IMG" "${BOOT_DIR}/"* ::/

    dd if=/dev/zero of="$OUTPUT" bs=1M count="$TOTAL_MB" status=none
    if [[ "$DATA_MB" -gt 0 ]]; then
        DATA_START=$((LOADER_SECTORS + BOOT_SECTORS))
        DATA_SECTORS=$((DATA_MB * 2048))
        printf 'label: dos\n%d,%d,0c,*\n%d,%d,83\n' \
            "$LOADER_SECTORS" "$BOOT_SECTORS" "$DATA_START" "$DATA_SECTORS" \
            | sfdisk "$OUTPUT" >/dev/null
    else
        printf 'label: dos\n%d,%d,0c,*\n' "$LOADER_SECTORS" "$BOOT_SECTORS" \
            | sfdisk "$OUTPUT" >/dev/null
    fi
    dd if="$FAT_IMG" of="$OUTPUT" bs=512 seek="$LOADER_SECTORS" conv=notrunc status=none
fi

# 6. Raw RK3588 loader writes inside the reserved 16 MiB gap.
if [[ -n "$IDBLOADER" ]]; then
    dd if="$IDBLOADER" of="$OUTPUT" bs=512 seek=64 conv=notrunc status=none
fi
if [[ -n "$UBOOT_ITB" ]]; then
    dd if="$UBOOT_ITB" of="$OUTPUT" bs=512 seek=16384 conv=notrunc status=none
fi

echo "==> Done: ${OUTPUT}"
ls -lh "$OUTPUT"
echo "    Flash eMMC:      sudo dd if=${OUTPUT} of=/dev/rdiskN bs=4m status=progress"
echo "    Serial console:  uart2 header (3.3V TTL) @ 1,500,000 8N1"
echo "    Primary boot:    install Image + bootfs.paq + extlinux.conf on the 1 TB NVMe"
echo "                     boot partition; the eMMC R9BOOT partition is the recovery fallback"
