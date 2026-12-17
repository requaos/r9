#!/usr/bin/env bash
set -euo pipefail
pkg=${1:?usage: build-r9-aarch64-iso.sh KERNEL_PKG BOOTFS OUTPUT.iso}
bootfs=${2:?missing bootfs.paq}
output=${3:?missing ISO output}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/iso"
cp "$pkg/aarch64/lib/virt-gicv3.dtb" "$work/virt.dtb"
chmod u+w "$work/virt.dtb"
cp "$bootfs" "$work/bootfs.paq"
"$OBJCOPY" -O binary "$pkg/kernel-virt.elf" "$work/kernel.bin"
size=$(wc -c < "$bootfs")
(( size > 0 && size <= 0x8000000 && $(wc -c < "$work/kernel.bin") <= 0x7f80000 ))
fdtput -t x "$work/virt.dtb" /memory@40000000 reg 0 40000000 0 40000000
fdtput -t x "$work/virt.dtb" /chosen linux,initrd-start 0 48000000
fdtput -t x "$work/virt.dtb" /chosen linux,initrd-end 0 "$(printf '%x' "$((0x48000000 + size))")"
cp "$(dirname "$0")/r9-virt-efi.S" "$work/boot.S"
(
    cd "$work"
    NIX_HARDENING_ENABLE='' NIX_CFLAGS_COMPILE='' clang --target=aarch64-windows-msvc -c boot.S -o boot.obj
    "$(dirname "$OBJCOPY")/rust-lld" -flavor link /subsystem:efi_application /entry:entry \
        /nodefaultlib /machine:arm64 /out:BOOTAA64.EFI boot.obj
    sectors=$(( ($(wc -c < BOOTAA64.EFI) / 1048576 + 8) * 2048 ))
    mformat -C -T "$sectors" -i iso/efi.img ::
    mmd -i iso/efi.img ::EFI ::EFI/BOOT
    mcopy -i iso/efi.img BOOTAA64.EFI ::EFI/BOOT/
)
xorriso -as mkisofs -V R9BOOT -e efi.img -no-emul-boot -o "$output" "$work/iso"
