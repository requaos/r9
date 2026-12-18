#!/usr/bin/env bash
# Disposable IS-4 guest gate. Ordinary images never include is4live.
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
if [ "${R9_IS4_TCP:-0}" = 1 ] || [ "${R9_IS4_DEPLOY:-0}" = 1 ]; then
    cargo xtask std --arch aarch64 --program factotum
    cp target/std/aarch64/factotum.elf "$out/stage/arm64/bin/factotum"
    chmod 755 "$out/stage/arm64/bin/factotum"
fi
if [ "${R9_IS4_DEPLOY:-0}" = 1 ]; then
    install -m 755 target/std/aarch64/factotum.elf "$out/stage/arm64/bin/session"
    for program in cpusrv exportfs; do
        cargo xtask std --arch aarch64 --program "$program"
        install -m 755 "target/std/aarch64/$program.elf" "$out/stage/arm64/bin/$program"
    done
    install -m 755 target/std/aarch64/cpusrv.elf "$out/stage/arm64/bin/cpu"
    mkdir -p "$out/stage/usr/ada" "$out/stage/mnt/term"
    echo is4-export > "$out/stage/usr/ada/probe"
    chmod u+w "$out/stage/lib/namespace"
    echo 'mount #s/is4-state /tmp' >> "$out/stage/lib/namespace"
    if [ "${R9_IS5_MIGRATE:-0}" = 1 ]; then
        for program in migsum migd; do
            cargo xtask std --arch aarch64 --program "$program"
            install -m 755 "target/std/aarch64/$program.elf" "$out/stage/arm64/bin/$program"
        done
        echo 'bind -a #I0 /net' >> "$out/stage/lib/namespace"
    fi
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
boots=(1 2)
if [ "${R9_IS4_DEPLOY:-0}" = 1 ]; then boots+=(3 4); fi
if [ "${R9_IS4_NATIVE:-0}" = 1 ]; then
    [ "${R9_IS4_DEPLOY:-0}" = 1 ] || { echo 'native requires R9_IS4_DEPLOY=1' >&2; exit 1; }
    boots+=(5)
fi
if [ "${R9_IS5_SESSIONS:-0}" = 1 ]; then
    [ "${R9_IS4_DEPLOY:-0}" = 1 ] || { echo 'sessions require R9_IS4_DEPLOY=1' >&2; exit 1; }
    boots+=(6)
fi
for boot in "${boots[@]}"; do
    R9_BOOT=$boot R9_LOG="$out/boot-$boot.log" expect gates/mesh/is4-live.expect
done
if [ "${R9_IS5_MIGRATE:-0}" = 1 ]; then
    [ "${R9_IS4_DEPLOY:-0}" = 1 ] || { echo 'migration requires R9_IS4_DEPLOY=1' >&2; exit 1; }
    for stop in logout admin; do
        R9_MOVE_STOP=$stop R9_LOG="$out/migration-$stop.log" R9_MESH_SOCK="$out/$stop.sock" \
            expect gates/mesh/is5-migrate.expect
    done
fi
if [ "${R9_IS5_VIEW:-0}" = 1 ]; then
    [ "${R9_IS4_DEPLOY:-0}" = 1 ] || { echo 'view requires R9_IS4_DEPLOY=1' >&2; exit 1; }
    view_pkg=${R9_VIEW_PKG:-$(nix build --no-link --print-out-paths .#kernel-virt-desktop-release)}
    cargo xtask std --arch aarch64 --program rio
    install -m 755 target/std/aarch64/rio.elf "$out/stage/arm64/bin/rio"
    mkdir -p "$out/stage/dev/draw" "$out/stage/mnt/wsys"
    touch "$out/stage/dev/mouse"
    sed 's/^bind #c \/dev$/bind -a #c \/dev/' "$out/stage/lib/namespace" > "$out/namespace"
    echo 'bind #i /dev/draw' >> "$out/namespace"
    echo 'bind #i/mouse /dev/mouse' >> "$out/namespace"
    cp "$out/namespace" "$out/stage/lib/namespace"
    export R9_INITRD="$out/view.paq"
    tools/r9-mkpaqfs/target/release/r9-mkpaqfs -o "$R9_INITRD" "$out/stage"
    cp "$R9_DTB" "$out/view.dtb"
    export R9_DTB="$out/view.dtb"
    size=$(wc -c < "$R9_INITRD")
    fdtput -t x "$R9_DTB" /chosen linux,initrd-end 0 "$(printf '%x' "$((0x48000000 + size))")"
    R9_LOG="$out/view.log" R9_KERNEL="$view_pkg/kernel-virt.elf" expect gates/mesh/is5-view.expect
fi
echo "is4: PASS ($R9_ACCEL)"
