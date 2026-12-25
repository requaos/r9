# Orange Pi 5 Pro (RK3588S) microSD installer image builder and guarded flasher.
#
# Wraps scripts/mk-opi5pro-image.sh with:
#   - the Nix-built orangepi5proshell kernel ELF flattened via llvm-objcopy
#   - the Nix-built aarch64 install.paq installer initrd
#   - RV2-style guarded flashing (--flash requires a matching --confirm-device
#     and refuses the host root media / primary macOS disk)
#
# The RK3588 loader blobs and board DTB are not pinned in the tree, so
# --firmware-dir is required: it must hold idbloader.img (or idbloader.bin),
# u-boot.itb (or u-boot-rockchip.bin), and rk3588s-orangepi-5-pro.dtb unless
# --dtb names the DTB separately.
{ pkgs, lib, toolchain, scriptsDir, kernelElf, installPaq }:

let
  isLinux = pkgs.stdenv.hostPlatform.isLinux;
  bundle = pkgs.runCommand "mk-opi5pro-sdcard-script" { } ''
    mkdir -p $out
    cp ${scriptsDir}/mk-opi5pro-image.sh $out/mk-opi5pro-image.sh
    chmod +x $out/mk-opi5pro-image.sh
  '';
in
pkgs.writeShellApplication {
  name = "mk-opi5pro-sdcard";
  runtimeInputs = [
    pkgs.bash
    pkgs.coreutils
    pkgs.gawk
    pkgs.git
    pkgs.gnugrep
    pkgs.gnused
    pkgs.python3
    toolchain
  ] ++ lib.optionals isLinux [
    pkgs.dosfstools
    pkgs.mtools
    pkgs.util-linux
  ];
  text = ''
    set -euo pipefail

    SCRIPT="${bundle}/mk-opi5pro-image.sh"
    KERNEL_ELF="${kernelElf}"
    INSTALL_PAQ="${installPaq}"

    die() { echo "mk-opi5pro-sdcard: $*" >&2; exit 1; }

    usage() {
      cat <<'EOF'
Usage: mk-opi5pro-sdcard [options]

Build a bootable Orange Pi 5 Pro microSD installer image and optionally write
it to a card.  The r9 kernel and installer initrd are supplied by Nix; the
Rockchip loader blobs and board DTB must come from --firmware-dir.

  --firmware-dir DIR     REQUIRED: directory with idbloader.img (or
                         idbloader.bin), u-boot.itb (or u-boot-rockchip.bin),
                         and rk3588s-orangepi-5-pro.dtb
  --dtb FILE             board DTB (default: rk3588s-orangepi-5-pro.dtb in
                         --firmware-dir)
  --output FILE          output image
                         (default: <repo>/target/r9-opi5pro-installer-sd.img)
  --cmdline TEXT         extra kernel bootargs
  --boot-mb N            FAT32 R9BOOT partition size in MiB (default 128)
  --data-mb N            optional raw second partition size in MiB (default 0)
  --uboot-sector N       sector for u-boot.itb (default: the uboot-sector file
                         in --firmware-dir, else 16384; vendor RK3588 loader
                         images use 1024)

  --flash DEVICE         write the completed image to DEVICE (requires
                         --confirm-device DEVICE; e.g. /dev/sdX or /dev/diskN)
  --confirm-device DEV   exact device passed to --flash; mismatches are refused
  -h, --help             show this help

The remaining mk-opi5pro-image.sh options (--config, --kernel, --initrd,
--release) are accepted and override the Nix-supplied defaults.
EOF
    }

    FLASH_DEV=""
    CONFIRM_DEVICE=""
    FIRMWARE_DIR="''${R9_OPI5PRO_FIRMWARE_DIR:-}"
    DTB=""
    OUT=""
    UBOOT_SECTOR=""
    PARTITION_TABLE=""
    passthrough=()

    while [[ $# -gt 0 ]]; do
      case "$1" in
        --flash)
          [[ $# -ge 2 ]] || die "--flash needs a value"
          FLASH_DEV="$2"; shift 2 ;;
        --confirm-device)
          [[ $# -ge 2 ]] || die "--confirm-device needs a value"
          CONFIRM_DEVICE="$2"; shift 2 ;;
        --firmware-dir)
          [[ $# -ge 2 ]] || die "--firmware-dir needs a value"
          FIRMWARE_DIR="$2"; passthrough+=("$1" "$2"); shift 2 ;;
        --dtb)
          [[ $# -ge 2 ]] || die "--dtb needs a value"
          DTB="$2"; passthrough+=("$1" "$2"); shift 2 ;;
        --output)
          [[ $# -ge 2 ]] || die "--output needs a value"
          OUT="$2"; shift 2 ;;
        --uboot-sector)
          [[ $# -ge 2 ]] || die "--uboot-sector needs a value"
          UBOOT_SECTOR="$2"; shift 2 ;;
        --partition-table)
          [[ $# -ge 2 ]] || die "--partition-table needs a value"
          PARTITION_TABLE="$2"; passthrough+=("$1" "$2"); shift 2 ;;
        -h|--help)
          usage; exit 0 ;;
        *)
          passthrough+=("$1"); shift ;;
      esac
    done

    if [[ -z "''${R9_ROOT:-}" ]]; then
      if repo="$(git rev-parse --show-toplevel 2>/dev/null)" && [[ -f "$repo/Cargo.toml" ]]; then
        R9_ROOT="$repo"
      else
        R9_ROOT="$PWD"
      fi
      export R9_ROOT
    fi

    [[ -n "$FIRMWARE_DIR" ]] || die "--firmware-dir is required (idbloader.img, u-boot.itb, rk3588s-orangepi-5-pro.dtb)"
    [[ -d "$FIRMWARE_DIR" ]] || die "firmware directory not found: $FIRMWARE_DIR"

    idbloader=""
    for cand in "$FIRMWARE_DIR/idbloader.img" "$FIRMWARE_DIR/idbloader.bin"; do
      if [[ -f "$cand" ]]; then idbloader="$cand"; break; fi
    done
    [[ -n "$idbloader" ]] || die "no idbloader.img/idbloader.bin in $FIRMWARE_DIR"

    uboot=""
    for cand in "$FIRMWARE_DIR/u-boot.itb" "$FIRMWARE_DIR/u-boot-rockchip.bin"; do
      if [[ -f "$cand" ]]; then uboot="$cand"; break; fi
    done
    [[ -n "$uboot" ]] || die "no u-boot.itb/u-boot-rockchip.bin in $FIRMWARE_DIR"

    if [[ -n "$DTB" ]]; then
      [[ -f "$DTB" ]] || die "dtb not found: $DTB"
    elif [[ -f "$FIRMWARE_DIR/rk3588s-orangepi-5-pro.dtb" ]]; then
      DTB="$FIRMWARE_DIR/rk3588s-orangepi-5-pro.dtb"
    else
      die "no rk3588s-orangepi-5-pro.dtb in $FIRMWARE_DIR (pass --dtb FILE)"
    fi

    OBJCOPY_BIN=""
    for cand in ${toolchain}/lib/rustlib/*/bin/llvm-objcopy; do
      if [[ -x "$cand" ]]; then OBJCOPY_BIN="$cand"; break; fi
    done
    [[ -n "$OBJCOPY_BIN" ]] || die "llvm-objcopy not found in the pinned toolchain"
    [[ -f "$KERNEL_ELF" ]] || die "Nix kernel ELF missing: $KERNEL_ELF"
    [[ -f "$INSTALL_PAQ" ]] || die "Nix installer initrd missing: $INSTALL_PAQ"

    if [[ -z "$OUT" ]]; then
      OUT="$R9_ROOT/target/r9-opi5pro-installer-sd.img"
    fi
    mkdir -p "$(dirname "$OUT")"

    tmp="$(mktemp -d "''${TMPDIR:-/tmp}/r9-opi5pro-sdcard.XXXXXX")"
    trap 'rm -rf "$tmp"' EXIT
    flat="$tmp/Image"
    "$OBJCOPY_BIN" -O binary "$KERNEL_ELF" "$flat"

    if [[ -z "$UBOOT_SECTOR" && -f "$FIRMWARE_DIR/uboot-sector" ]]; then
      UBOOT_SECTOR="$(head -n1 "$FIRMWARE_DIR/uboot-sector" | tr -d '[:space:]')"
    fi
    if [[ -z "$PARTITION_TABLE" && -f "$FIRMWARE_DIR/partition-table" ]]; then
      PARTITION_TABLE="$(head -n1 "$FIRMWARE_DIR/partition-table" | tr -d '[:space:]')"
      if [[ -n "$PARTITION_TABLE" ]]; then
        passthrough+=(--partition-table "$PARTITION_TABLE")
      fi
    fi
    extra=()
    if [[ -n "$UBOOT_SECTOR" ]]; then
      extra+=(--uboot-sector "$UBOOT_SECTOR")
    fi

    "$SCRIPT" \
      --config orangepi5proshell \
      --kernel "$flat" \
      --initrd "$INSTALL_PAQ" \
      --output "$OUT" \
      "''${extra[@]}" \
      "''${passthrough[@]}"

    if [[ -n "$FLASH_DEV" ]]; then
      [[ -n "$CONFIRM_DEVICE" ]] || die "--flash requires --confirm-device $FLASH_DEV"
      [[ "$FLASH_DEV" == "$CONFIRM_DEVICE" ]] || die "--confirm-device '$CONFIRM_DEVICE' does not exactly match --flash '$FLASH_DEV'"
      case "$FLASH_DEV" in
        /dev/disk0|/dev/rdisk0) die "refusing to flash primary system disk $FLASH_DEV" ;;
      esac
      os="$(uname -s)"
      if [[ "$os" == "Darwin" ]]; then
        disk="''${FLASH_DEV/\/dev\/rdisk/\/dev\/disk}"
        [[ "$disk" =~ ^/dev/disk[0-9]+$ ]] || die "refusing unexpected Darwin device: $FLASH_DEV"
        diskutil info "$disk" >/dev/null 2>&1 || die "unknown Darwin device: $disk"
        diskutil unmountDisk "$disk" >/dev/null
        raw="''${disk/\/dev\/disk/\/dev\/rdisk}"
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
      echo "mk-opi5pro-sdcard: flashed $OUT to $FLASH_DEV"
    fi

    echo "mk-opi5pro-sdcard: image=$OUT"
  '';
}
