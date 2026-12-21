#!/usr/bin/env bash
# Compose a bootable Raspberry Pi 4B (BCM2711) SD card image (.img) for r9.
# Works on macOS (hdiutil) and Linux (mtools/mkfs.fat) without sudo.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CONFIG="raspi4b"
KERNEL_BIN=""
RELEASE=0
INITRD=""
FIRMWARE_DIR=""
WIFI_FIRMWARE_DIR=""
FETCH_FIRMWARE=0
DRY_RUN=0
OUTPUT="${REPO_ROOT}/target/r9-rpi4.img"
BOOT_MB=128
DATA_MB=0
CMDLINE=""

usage() {
    cat <<EOF
Usage: $(basename "$0") [options]

Options:
  --config <name>         xtask aarch64 config (default: raspi4b; use raspi4bshell with --initrd)
  --release               Build release profile (--release)
  --kernel <path>         Use a prebuilt flat kernel binary instead of running cargo xtask dist
  --initrd <path>         Bundle bootfs.paq and add 'initramfs bootfs.paq followkernel' to config.txt
  --firmware-dir <dir>    Directory containing start4.elf and fixup4.dat (and optional bcm2711-rpi-4-b.dtb)
  --wifi-firmware-dir <dir>
                          Directory with BCM43455 Wi-Fi blobs (brcmfmac43455-sdio.bin, .txt, .clm_blob)
  --fetch-firmware        Download start4.elf, fixup4.dat, bcm2711-rpi-4-b.dtb and Wi-Fi blobs from raspberrypi/firmware
  --cmdline <text>        Write cmdline.txt (passed by VideoCore as /chosen/bootargs)
  --boot-mb <N>           FAT32 boot partition size in MiB (default: 128)
  --data-mb <N>           Optional raw Partition 2 size in MiB for Venti/Fossil (default: 0)
  --dry-run               Stage and validate the boot partition only; do not build the .img
  --output <path>         Output .img path (default: target/r9-rpi4.img)
  -h, --help              Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --config) CONFIG="$2"; shift 2 ;;
        --release) RELEASE=1; shift ;;
        --kernel) KERNEL_BIN="$2"; shift 2 ;;
        --initrd) INITRD="$2"; shift 2 ;;
        --firmware-dir) FIRMWARE_DIR="$2"; shift 2 ;;
        --wifi-firmware-dir) WIFI_FIRMWARE_DIR="$2"; shift 2 ;;
        --fetch-firmware) FETCH_FIRMWARE=1; shift ;;
        --cmdline) CMDLINE="$2"; shift 2 ;;
        --boot-mb) BOOT_MB="$2"; shift 2 ;;
        --data-mb) DATA_MB="$2"; shift 2 ;;
        --dry-run) DRY_RUN=1; shift ;;
        --output) OUTPUT="$2"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
    esac
done

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/r9-rpi4-stage.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT
BOOT_DIR="${STAGE}/boot"
mkdir -p "$BOOT_DIR"

# 1. Build or locate the flat kernel8.img binary.
find_objcopy() {
    if [[ -n "${OBJCOPY:-}" && -x "${OBJCOPY}" ]]; then
        printf '%s\n' "$OBJCOPY"
        return 0
    fi
    if command -v llvm-objcopy >/dev/null 2>&1; then
        command -v llvm-objcopy
        return 0
    fi
    if command -v rustc >/dev/null 2>&1; then
        local sysroot candidate
        sysroot="$(rustc --print sysroot)"
        for candidate in "${sysroot}"/lib/rustlib/*/bin/llvm-objcopy; do
            if [[ -x "$candidate" ]]; then
                printf '%s\n' "$candidate"
                return 0
            fi
        done
    fi
    return 1
}

if [[ -z "$KERNEL_BIN" ]]; then
    PROFILE_DIR="debug"
    XTASK_FLAGS=(build --arch aarch64 --config "$CONFIG")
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
    TARGET_DIR="${CARGO_TARGET_DIR:-${REPO_ROOT}/target}"
    KERNEL_ELF="${TARGET_DIR}/aarch64-unknown-none-elf/${PROFILE_DIR}/aarch64"
    if [[ ! -f "$KERNEL_ELF" ]]; then
        echo "error: built kernel ELF not found: ${KERNEL_ELF}" >&2
        exit 1
    fi
    OBJCOPY_BIN="$(find_objcopy)" || {
        echo "error: llvm-objcopy not found (set OBJCOPY or use nix develop)" >&2
        exit 1
    }
    KERNEL_BIN="${STAGE}/kernel8.flat"
    "$OBJCOPY_BIN" -O binary "$KERNEL_ELF" "$KERNEL_BIN"
fi

if [[ -z "$KERNEL_BIN" || ! -f "$KERNEL_BIN" ]]; then
    echo "error: could not locate flat kernel binary (pass --kernel <path>)" >&2
    exit 1
fi
cp "$KERNEL_BIN" "${BOOT_DIR}/kernel8.img"

# 2. Obtain Raspberry Pi 4B VideoCore firmware (start4.elf + fixup4.dat) and DTB.
FW_CACHE="${REPO_ROOT}/target/rpi4-firmware"
WIFI_BLOBS=(brcmfmac43455-sdio.bin brcmfmac43455-sdio.txt brcmfmac43455-sdio.clm_blob)
WIFI_BLOB_ALT_NVRAM="brcmfmac43455-sdio.raspberrypi,4-model-b.txt"

wifi_has_blobs() {
    local dir="$1"
    [[ -f "${dir}/brcmfmac43455-sdio.bin" && -f "${dir}/brcmfmac43455-sdio.clm_blob" ]] || return 1
    [[ -f "${dir}/brcmfmac43455-sdio.txt" || -f "${dir}/${WIFI_BLOB_ALT_NVRAM}" ]]
}

find_wifi_source() {
    local base="$1" dir
    for dir in "$base" "${base}/brcm"; do
        if wifi_has_blobs "$dir"; then
            printf '%s\n' "$dir"
            return 0
        fi
    done
    return 1
}

if [[ "$FETCH_FIRMWARE" -eq 1 ]]; then
    mkdir -p "$FW_CACHE"
    BASE_URL="https://raw.githubusercontent.com/raspberrypi/firmware/master/boot"
    WIFI_BASE_URL="https://raw.githubusercontent.com/RPi-Distro/firmware-nonfree/master/brcm"
    for f in start4.elf fixup4.dat bcm2711-rpi-4-b.dtb; do
        if [[ ! -f "${FW_CACHE}/${f}" ]]; then
            echo "==> Downloading ${f}"
            curl -fsSL -o "${FW_CACHE}/${f}" "${BASE_URL}/${f}"
        fi
    done
    for f in "${WIFI_BLOBS[@]}"; do
        if [[ ! -f "${FW_CACHE}/${f}" ]]; then
            echo "==> Downloading ${f}"
            if ! curl -fsSL -o "${FW_CACHE}/${f}" "${WIFI_BASE_URL}/${f}"; then
                rm -f "${FW_CACHE}/${f}"
                echo "warning: ${f} unavailable; the image will boot Ethernet-only" >&2
            fi
        fi
    done
    FIRMWARE_DIR="$FW_CACHE"
fi

if [[ -z "$FIRMWARE_DIR" ]]; then
    if [[ -f "${FW_CACHE}/start4.elf" && -f "${FW_CACHE}/fixup4.dat" ]]; then
        FIRMWARE_DIR="$FW_CACHE"
    else
        echo "error: Pi 4B VideoCore firmware (start4.elf, fixup4.dat) required." >&2
        echo "       Pass --fetch-firmware or --firmware-dir <dir>." >&2
        exit 1
    fi
fi

for f in start4.elf fixup4.dat; do
    if [[ ! -f "${FIRMWARE_DIR}/${f}" ]]; then
        echo "error: missing ${FIRMWARE_DIR}/${f}" >&2
        exit 1
    fi
    cp "${FIRMWARE_DIR}/${f}" "${BOOT_DIR}/${f}"
done

if [[ -f "${FIRMWARE_DIR}/bcm2711-rpi-4-b.dtb" ]]; then
    cp "${FIRMWARE_DIR}/bcm2711-rpi-4-b.dtb" "${BOOT_DIR}/bcm2711-rpi-4-b.dtb"
else
    cp "${REPO_ROOT}/aarch64/lib/bcm2711-rpi-4-b.dtb" "${BOOT_DIR}/bcm2711-rpi-4-b.dtb"
fi

# 2b. Optional BCM43455 SDIO Wi-Fi firmware/NVRAM/CLM blobs. The kernel
# reads them from the FAT32 boot root; when absent it degrades to Ethernet.
WIFI_SOURCE=""
if [[ -n "$WIFI_FIRMWARE_DIR" ]]; then
    WIFI_SOURCE="$(find_wifi_source "$WIFI_FIRMWARE_DIR")" || {
        echo "error: missing BCM43455 Wi-Fi blobs under ${WIFI_FIRMWARE_DIR} (or ${WIFI_FIRMWARE_DIR}/brcm)" >&2
        echo "       need brcmfmac43455-sdio.bin, .clm_blob, and .txt or ${WIFI_BLOB_ALT_NVRAM}" >&2
        exit 1
    }
elif WIFI_SOURCE="$(find_wifi_source "$FIRMWARE_DIR")"; then
    :
else
    WIFI_SOURCE=""
fi
if [[ -n "$WIFI_SOURCE" ]]; then
    cp "${WIFI_SOURCE}/brcmfmac43455-sdio.bin" "${BOOT_DIR}/brcmfmac43455-sdio.bin"
    cp "${WIFI_SOURCE}/brcmfmac43455-sdio.clm_blob" "${BOOT_DIR}/brcmfmac43455-sdio.clm_blob"
    if [[ -f "${WIFI_SOURCE}/brcmfmac43455-sdio.txt" ]]; then
        cp "${WIFI_SOURCE}/brcmfmac43455-sdio.txt" "${BOOT_DIR}/brcmfmac43455-sdio.txt"
    else
        cp "${WIFI_SOURCE}/${WIFI_BLOB_ALT_NVRAM}" "${BOOT_DIR}/brcmfmac43455-sdio.txt"
    fi
    echo "==> BCM43455 Wi-Fi firmware staged (${WIFI_SOURCE})"
else
    echo "==> BCM43455 Wi-Fi firmware not staged — raspi4b will boot Ethernet-only"
fi

# 3. Optional initrd (bootfs.paq) + config.txt / cmdline.txt.
INITRAMFS_LINE=""
if [[ -n "$INITRD" ]]; then
    if [[ ! -f "$INITRD" ]]; then
        echo "error: initrd not found: ${INITRD}" >&2
        exit 1
    fi
    cp "$INITRD" "${BOOT_DIR}/bootfs.paq"
    INITRAMFS_LINE="initramfs bootfs.paq followkernel"
fi

cat > "${BOOT_DIR}/config.txt" <<EOF
arm_64bit=1
enable_uart=1
uart_2ndstage=1
enable_gic=1
kernel=kernel8.img
kernel_address=0x80000
${INITRAMFS_LINE}
EOF

if [[ -n "$CMDLINE" ]]; then
    printf '%s\n' "$CMDLINE" > "${BOOT_DIR}/cmdline.txt"
fi

if [[ "$DRY_RUN" -eq 1 ]]; then
    echo "==> Dry run: staged boot files for ${CONFIG} (no disk image written)"
    for f in "${BOOT_DIR}"/*; do
        [[ -f "$f" ]] || continue
        printf '    %-48s %s bytes\n' "$(basename "$f")" "$(wc -c < "$f" | tr -d ' ')"
    done
    exit 0
fi

# 4. Assemble raw MBR + FAT32 disk image without sudo.
mkdir -p "$(dirname "$OUTPUT")"
rm -f "$OUTPUT"

TOTAL_MB=$((BOOT_MB + DATA_MB + 2))
if [[ "$(uname -s)" == "Darwin" ]]; then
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
else
    echo "==> Creating ${TOTAL_MB} MiB MBR/FAT32 image via mtools -> ${OUTPUT}"
    FAT_IMG="${STAGE}/boot.fat"
    dd if=/dev/zero of="$FAT_IMG" bs=1M count="$BOOT_MB" status=none
    mkfs.vfat -F 32 -n R9BOOT "$FAT_IMG" >/dev/null
    mcopy -i "$FAT_IMG" "${BOOT_DIR}/"* ::/

    dd if=/dev/zero of="$OUTPUT" bs=1M count="$TOTAL_MB" status=none
    BOOT_SECTORS=$((BOOT_MB * 2048))
    if [[ "$DATA_MB" -gt 0 ]]; then
        DATA_START=$((2048 + BOOT_SECTORS))
        DATA_SECTORS=$((DATA_MB * 2048))
        printf 'label: dos\n2048,%d,0c,*\n%d,%d,83\n' "$BOOT_SECTORS" "$DATA_START" "$DATA_SECTORS" \
            | sfdisk "$OUTPUT" >/dev/null
    else
        printf 'label: dos\n2048,%d,0c,*\n' "$BOOT_SECTORS" | sfdisk "$OUTPUT" >/dev/null
    fi
    dd if="$FAT_IMG" of="$OUTPUT" bs=512 seek=2048 conv=notrunc status=none
fi

echo "==> Done: ${OUTPUT}"
ls -lh "$OUTPUT"
echo "    Flash on macOS:  diskutil unmountDisk /dev/diskN && sudo dd if=${OUTPUT} of=/dev/rdiskN bs=4m status=progress"
echo "    Serial console:  GPIO 14 (TX) / GPIO 15 (RX) / GND @ 115200 8N1"
