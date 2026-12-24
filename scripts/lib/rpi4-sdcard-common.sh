# Shared staging logic for Raspberry Pi 4B SD card builders (macOS & Linux).
# Sourced by mk-rpi4-sdcard-darwin.sh and mk-rpi4-sdcard-linux.sh.

resolve_repo_root() {
    if [[ -n "${R9_ROOT:-}" ]]; then
        printf '%s\n' "$R9_ROOT"
        return 0
    fi
    if command -v git >/dev/null 2>&1; then
        local top
        if top="$(git rev-parse --show-toplevel 2>/dev/null)" && [[ -f "${top}/Cargo.toml" ]]; then
            printf '%s\n' "$top"
            return 0
        fi
    fi
    local script_dir
    script_dir="$(cd "$(dirname "${BASH_SOURCE[1]}")/.." && pwd)"
    printf '%s\n' "$script_dir"
}

REPO_ROOT="$(resolve_repo_root)"
CONFIG="raspi4b"
KERNEL_BIN=""
RELEASE=0
INITRD=""
FOSSIL_ROOT=""
DISK_BYTES=""
FLASH_DEV=""
FIRMWARE_DIR=""
WIFI_FIRMWARE_DIR=""
FETCH_FIRMWARE=0
DRY_RUN=0
OUTPUT="${REPO_ROOT}/target/r9-rpi4.img"
BOOT_MB=128
DATA_MB=0
CMDLINE=""
INSTALLER_MODE=""

usage() {
    cat <<EOF
Usage: $(basename "$0") [options]

Options:
  --config <name>         xtask aarch64 config (default: raspi4b; use raspi4bshell with --initrd)
  --release               Build release profile (--release)
  --kernel <path>         Use a prebuilt flat kernel binary instead of running cargo xtask build
  --initrd <path>         Bundle bootfs.paq and add 'initramfs bootfs.paq followkernel' to config.txt
  --fossil-root <path>    Bundle a Venti/Fossil root.img as Partition 2 (retargeted via xtask flash-fossil)
  --installer <full|tiny|none>
                          Build and bundle the gen-0000 Factory installer
                          root.img (full offline or tiny network-only) via
                          nix build .#rpi4b-installer-<mode>
  --disk-bytes <N>        Target total disk size in bytes for Partition 2 retargeting (default: compact or auto-detected)
  --flash <device>        Smart-flash directly to raw disk (macOS: /dev/diskN; Linux: /dev/sdX or /dev/mmcblkN)
  --firmware-dir <dir>    Directory containing start4.elf and fixup4.dat (and optional bcm2711-rpi-4-b.dtb)
  --wifi-firmware-dir <dir>
                          Directory with BCM43455 Wi-Fi blobs (brcmfmac43455-sdio.bin, .txt, .clm_blob)
  --fetch-firmware        Download start4.elf, fixup4.dat, bcm2711-rpi-4-b.dtb and Wi-Fi blobs from raspberrypi/firmware
  --cmdline <text>        Write cmdline.txt (passed by VideoCore as /chosen/bootargs)
  --boot-mb <N>           FAT32 boot partition size in MiB (default: 128)
  --data-mb <N>           Optional raw Partition 2 size in MiB when not using --fossil-root (default: 0)
  --dry-run               Stage and validate the boot partition only; do not build the .img
  --output <path>         Output .img path (default: target/r9-rpi4.img)
  -h, --help              Show this help
EOF
}

parse_common_args() {
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --config) CONFIG="$2"; shift 2 ;;
            --release) RELEASE=1; shift ;;
            --kernel) KERNEL_BIN="$2"; shift 2 ;;
            --initrd) INITRD="$2"; shift 2 ;;
            --fossil-root) FOSSIL_ROOT="$2"; shift 2 ;;
            --installer) INSTALLER_MODE="$2"; shift 2 ;;
            --disk-bytes) DISK_BYTES="$2"; shift 2 ;;
            --flash) FLASH_DEV="$2"; shift 2 ;;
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
}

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

build_xtask_bin() {
    if command -v cargo >/dev/null 2>&1; then
        (cd "$REPO_ROOT" && cargo build -p xtask --bin xtask >/dev/null)
    else
        (cd "$REPO_ROOT" && nix develop -c cargo build -p xtask --bin xtask >/dev/null)
    fi
    printf '%s/debug/xtask\n' "${CARGO_TARGET_DIR:-${REPO_ROOT}/target}"
}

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

stage_boot_files() {
    STAGE="$(mktemp -d "${TMPDIR:-/tmp}/r9-rpi4-stage.XXXXXX")"
    trap 'rm -rf "$STAGE"' EXIT
    BOOT_DIR="${STAGE}/boot"
    mkdir -p "$BOOT_DIR"

    # 1. Build or locate the flat kernel8.img binary.
    if [[ -z "$KERNEL_BIN" ]]; then
        local profile_dir="debug"
        local xtask_flags=(build --arch aarch64 --config "$CONFIG")
        if [[ "$RELEASE" -eq 1 ]]; then
            profile_dir="release"
            xtask_flags+=(--release)
        fi
        echo "==> Building aarch64 kernel (${xtask_flags[*]})"
        if command -v cargo >/dev/null 2>&1; then
            (cd "$REPO_ROOT" && cargo xtask "${xtask_flags[@]}")
        else
            (cd "$REPO_ROOT" && nix develop -c cargo xtask "${xtask_flags[@]}")
        fi
        local target_dir="${CARGO_TARGET_DIR:-${REPO_ROOT}/target}"
        local kernel_elf="${target_dir}/aarch64-unknown-none-elf/${profile_dir}/aarch64"
        if [[ ! -f "$kernel_elf" ]]; then
            echo "error: built kernel ELF not found: ${kernel_elf}" >&2
            exit 1
        fi
        local objcopy_bin
        objcopy_bin="$(find_objcopy)" || {
            echo "error: llvm-objcopy not found (set OBJCOPY or use nix develop)" >&2
            exit 1
        }
        KERNEL_BIN="${STAGE}/kernel8.flat"
        "$objcopy_bin" -O binary "$kernel_elf" "$KERNEL_BIN"
    fi

    if [[ -z "$KERNEL_BIN" || ! -f "$KERNEL_BIN" ]]; then
        echo "error: could not locate flat kernel binary (pass --kernel <path>)" >&2
        exit 1
    fi
    cp "$KERNEL_BIN" "${BOOT_DIR}/kernel8.img"

    # 2. Obtain Raspberry Pi 4B VideoCore firmware (start4.elf + fixup4.dat) and DTB.
    local fw_cache="${REPO_ROOT}/target/rpi4-firmware"
    local wifi_blobs=(brcmfmac43455-sdio.bin brcmfmac43455-sdio.txt brcmfmac43455-sdio.clm_blob)
    WIFI_BLOB_ALT_NVRAM="brcmfmac43455-sdio.raspberrypi,4-model-b.txt"

    if [[ "$FETCH_FIRMWARE" -eq 1 ]]; then
        mkdir -p "$fw_cache"
        local base_url="https://raw.githubusercontent.com/raspberrypi/firmware/master/boot"
        local wifi_base_url="https://raw.githubusercontent.com/RPi-Distro/firmware-nonfree/master/brcm"
        local f
        for f in start4.elf fixup4.dat bcm2711-rpi-4-b.dtb; do
            if [[ ! -f "${fw_cache}/${f}" ]]; then
                echo "==> Downloading ${f}"
                curl -fsSL -o "${fw_cache}/${f}" "${base_url}/${f}"
            fi
        done
        for f in "${wifi_blobs[@]}"; do
            if [[ ! -f "${fw_cache}/${f}" ]]; then
                echo "==> Downloading ${f}"
                if ! curl -fsSL -o "${fw_cache}/${f}" "${wifi_base_url}/${f}"; then
                    rm -f "${fw_cache}/${f}"
                    echo "warning: ${f} unavailable; the image will boot Ethernet-only" >&2
                fi
            fi
        done
        FIRMWARE_DIR="$fw_cache"
    fi

    if [[ -z "$FIRMWARE_DIR" ]]; then
        if [[ -f "${fw_cache}/start4.elf" && -f "${fw_cache}/fixup4.dat" ]]; then
            FIRMWARE_DIR="$fw_cache"
        else
            echo "error: Pi 4B VideoCore firmware (start4.elf, fixup4.dat) required." >&2
            echo "       Pass --fetch-firmware or --firmware-dir <dir>." >&2
            exit 1
        fi
    fi

    local f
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

    # 2b. Optional BCM43455 SDIO Wi-Fi firmware/NVRAM/CLM blobs.
    local wifi_source=""
    if [[ -n "$WIFI_FIRMWARE_DIR" ]]; then
        wifi_source="$(find_wifi_source "$WIFI_FIRMWARE_DIR")" || {
            echo "error: missing BCM43455 Wi-Fi blobs under ${WIFI_FIRMWARE_DIR} (or ${WIFI_FIRMWARE_DIR}/brcm)" >&2
            echo "       need brcmfmac43455-sdio.bin, .clm_blob, and .txt or ${WIFI_BLOB_ALT_NVRAM}" >&2
            exit 1
        }
    elif wifi_source="$(find_wifi_source "$FIRMWARE_DIR")"; then
        :
    else
        wifi_source=""
    fi
    if [[ -n "$wifi_source" ]]; then
        cp "${wifi_source}/brcmfmac43455-sdio.bin" "${BOOT_DIR}/brcmfmac43455-sdio.bin"
        cp "${wifi_source}/brcmfmac43455-sdio.clm_blob" "${BOOT_DIR}/brcmfmac43455-sdio.clm_blob"
        if [[ -f "${wifi_source}/brcmfmac43455-sdio.txt" ]]; then
            cp "${wifi_source}/brcmfmac43455-sdio.txt" "${BOOT_DIR}/brcmfmac43455-sdio.txt"
        else
            cp "${wifi_source}/${WIFI_BLOB_ALT_NVRAM}" "${BOOT_DIR}/brcmfmac43455-sdio.txt"
        fi
        echo "==> BCM43455 Wi-Fi firmware staged (${wifi_source})"
    else
        echo "==> BCM43455 Wi-Fi firmware not staged — raspi4b will boot Ethernet-only"
    fi

    # 3. Optional initrd (bootfs.paq) + config.txt / cmdline.txt.
    local initramfs_line=""
    if [[ -n "$INITRD" ]]; then
        if [[ ! -f "$INITRD" ]]; then
            echo "error: initrd not found: ${INITRD}" >&2
            exit 1
        fi
        cp "$INITRD" "${BOOT_DIR}/bootfs.paq"
        initramfs_line="initramfs bootfs.paq followkernel"
    fi

    cat > "${BOOT_DIR}/config.txt" <<EOF
arm_64bit=1
enable_uart=1
uart_2ndstage=1
enable_gic=1
# The legacy firmware framebuffer is sized from config.txt on the boot
# partition, not by the kernel's mailbox request alone.  Pin both HDMI
# ports to 1080p60 and the framebuffer to 1920x1080; ignore EDID because
# some monitors/KVMs do not expose it.
hdmi_group=1
hdmi_mode=16
hdmi_ignore_edid=0xa5000080
hdmi_group:1=1
hdmi_mode:1=16
hdmi_ignore_edid:1=0xa5000080
disable_overscan=1
framebuffer_width=1920
framebuffer_height=1080
framebuffer_depth=32
framebuffer_ignore_alpha=1
max_framebuffer_width=1920
max_framebuffer_height=2160
gpu_mem=128
disable_splash=1
kernel=kernel8.img
kernel_address=0x80000
${initramfs_line}
EOF

    if [[ -n "$INSTALLER_MODE" ]]; then
        case "$INSTALLER_MODE" in
            full|tiny) ;;
            none) INSTALLER_MODE="" ;;
            *) echo "error: --installer must be full, tiny or none" >&2; exit 2 ;;
        esac
    fi
    if [[ -n "$INSTALLER_MODE" ]]; then
        if [[ -n "$FOSSIL_ROOT" ]]; then
            echo "error: --installer and --fossil-root are mutually exclusive" >&2
            exit 2
        fi
        command -v nix >/dev/null 2>&1 || { echo "error: --installer needs nix" >&2; exit 1; }
        echo "==> Building gen-0000 installer root image (${INSTALLER_MODE})"
        INSTALLER_OUT="$(cd "$REPO_ROOT" && nix build --no-link --print-out-paths ".#rpi4b-installer-${INSTALLER_MODE}")" \
            || { echo "error: nix build .#rpi4b-installer-${INSTALLER_MODE} failed" >&2; exit 1; }
        FOSSIL_ROOT="${INSTALLER_OUT}/root.img"
    fi

    if [[ -n "$FOSSIL_ROOT" && ! -f "$FOSSIL_ROOT" ]]; then
        echo "error: fossil root image not found: ${FOSSIL_ROOT}" >&2
        exit 1
    fi

    if [[ -z "$CMDLINE" && -n "$FOSSIL_ROOT" ]]; then
        CMDLINE="bootargs=fossil!#S/sdF0/fossil fossilbudget=256 init=/rc/bin/r9-bootstrap -t r9_config=/cfg/r9/configuration.nix"
    fi

    if [[ -n "$CMDLINE" ]]; then
        printf '%s\n' "$CMDLINE" > "${BOOT_DIR}/cmdline.txt"
    fi

    if [[ "$DRY_RUN" -eq 1 ]]; then
        echo "==> Dry run: staged boot files for ${CONFIG} (no disk image written)"
        for f in "${BOOT_DIR}"/*; do
            [[ -f "$f" ]] || continue
            printf '    %-48s %s bytes\n' "$(basename "$f")" "$(wc -c < "$f" | tr -d ' ')"
        done
        if [[ -n "$FOSSIL_ROOT" ]]; then
            printf '    %-48s %s bytes (Partition 2 Fossil)\n' "$(basename "$FOSSIL_ROOT")" "$(wc -c < "$FOSSIL_ROOT" | tr -d ' ')"
        fi
        exit 0
    fi
}
