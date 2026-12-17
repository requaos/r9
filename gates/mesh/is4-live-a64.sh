#!/usr/bin/env bash
# Dedicated two-boot IS-4 gate, run in the dev shell. Ordinary images never include is4live.
set -euo pipefail
out=${R9_GATE_OUT:-"$PWD/target/gates/is4-live"}
mkdir -p "$out"
out=$(mktemp -d "$out/run.XXXXXX")
echo "is4: evidence $out"
pkg=${R9_KERNEL_PKG:-$(nix build --no-link --print-out-paths .#kernel-virt)}
export R9_KERNEL="$pkg/kernel-virt.elf"
export R9_QEMU=${R9_QEMU:-qemu-system-aarch64}
export R9_ACCEL=${R9_ACCEL:-tcg}
case "$R9_ACCEL" in
    hvf) export R9_CPU=host ;;
    tcg) export R9_CPU=cortex-a72 ;;
    *) echo 'use R9_ACCEL=hvf or tcg' >&2; exit 1 ;;
esac
if [ -z "${R9_BOOTFS_STAGE:-}" ]; then
    cargo xtask image --arch aarch64 --image bootfs
    R9_BOOTFS_STAGE=target/images/aarch64/bootfs.stage
fi
cargo build --locked --release --manifest-path tools/r9-mkpaqfs/Cargo.toml
cargo xtask std --arch aarch64 --program is4live
cp -R "$R9_BOOTFS_STAGE" "$out/stage"
if [ "${R9_IS4_TCP:-0}" = 1 ]; then
    cargo xtask std --arch aarch64 --program factotum
    cp target/std/aarch64/factotum.elf "$out/stage/arm64/bin/factotum"
    chmod 755 "$out/stage/arm64/bin/factotum"
fi
cp target/std/aarch64/is4live.elf "$out/stage/arm64/bin/is4live"
chmod 755 "$out/stage/arm64/bin/is4live"
cargo run --locked --manifest-path sys/src/libstd_r9/examples/is4live/Cargo.toml -- \
    provision "$out/stage/is4" "$out/cache" "$out/witness"
export R9_INITRD="$out/guest.paq" R9_DTB="$out/guest.dtb"
export R9_RECEIPT="$out/witness/latest.ack"
test -s "$R9_RECEIPT"
test ! -e "$out/stage/is4/new.ack"
tools/r9-mkpaqfs/target/release/r9-mkpaqfs -o "$R9_INITRD" "$out/stage"
cp "$(find "$pkg" -name virt-gicv3.dtb -type f -print -quit)" "$R9_DTB"
chmod u+w "$R9_DTB"
size=$(wc -c < "$R9_INITRD")
fdtput -t x "$R9_DTB" /chosen linux,initrd-start 0 48000000
fdtput -t x "$R9_DTB" /chosen linux,initrd-end 0 "$(printf '%x' "$((0x48000000 + size))")"
fdtput -t s "$R9_DTB" /chosen bootargs debug=proc
for boot in 1 2; do
    R9_BOOT=$boot R9_LOG="$out/boot-$boot.log" expect gates/mesh/is4-live.expect
done
echo "is4: PASS ($R9_ACCEL)"
