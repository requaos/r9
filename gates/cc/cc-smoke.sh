#!/usr/bin/env bash
# gates/cc/cc-smoke.sh — the Phase M.1 live VirtIO-Console `#P/cc` gate.
#
# Boots the kernel-only `virtcc` profile with a modern 1af4:1043
# `virtio-serial-pci,disable-legacy=on` whose one `virtserialport` is
# named `org.sandia.minimega.cc` and attached to a host UNIX socket, then
# asserts:
#
#   1. the PCI walk discovered 1af4:1043 and the multiport feature was
#      negotiated,
#   2. the console bound, published `#P` and announced /dev/virtio-ports/cc
#      (port 1, the `org.sandia.minimega.cc` alias),
#   3. two host NDJSON pings written to the socket came back as guest
#      replies carrying `PONG <arch>` and the request line's token,
#   4. `cc: boot check PASS` appears after the discovery/bind lines, with
#      no panic, unhandled interrupt or fault in the serial capture.
#
# The aarch64 leg always runs (the ELF boots with -kernel).  The x86_64 leg
# needs the grub-mkrescue ISO channel, which only an x86_64-linux host
# builds (the repo's X64-05 venue rule); elsewhere it is skipped with a
# named GATE-VENUE line and the aarch64 leg is the local evidence.
#
# The final regression (skippable with R9_CC_SKIP_SMOKE=1) runs
# `nix run .#boot-r9-smoke` — a boot with NO virtio-serial device present —
# and requires it to stay green.
#
# Env:
#   R9_ROOT          the checkout (default $PWD)
#   R9_GATE_OUT      captures (default target/gates/cc)
#   R9_ARCHS         "aarch64" (default) or "aarch64 x86_64"
#   R9_ACCEL         tcg (default) | hvf (aarch64 only) | kvm
#   R9_CC_TIMEOUT    seconds a boot/socket exchange may take (default 120)
#   R9_CC_SKIP_SMOKE 1 skips the no-device boot-r9-smoke regression
#
# usage: nix develop --command gates/cc/cc-smoke.sh

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/cc}"
R9_ARCHS="${R9_ARCHS:-aarch64}"
R9_ACCEL="${R9_ACCEL:-tcg}"
R9_CC_TIMEOUT="${R9_CC_TIMEOUT:-120}"
R9_CC_TOKEN="${R9_CC_TOKEN:-cc-payload-42}"
mkdir -p "$R9_GATE_OUT"

err() { echo "error: $*" >&2; exit 1; }
note() { echo "== $*"; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
command -v cargo >/dev/null || err "cargo is not on PATH — run inside nix develop"
command -v qemu-system-aarch64 >/dev/null || err "qemu-system-aarch64 is not on PATH"
command -v python3 >/dev/null || err "python3 is not on PATH"

check_capture() {
    local log="$1" arch="$2" port="$3"
    [ -s "$log" ] || { echo "--- capture $log is empty"; return 1; }
    local want
    for want in \
        "pci: virtio-console 1af4:1043 at" \
        "virtio-console: 1af4:1043 features offered" \
        "multiport on" \
        "virtio-console: live backend published (#P," \
        "virtio-port: #P/cc up (port ${port})" \
        "cc: ping id=1" \
        "cc: ping id=2" \
        "cc: boot check PASS"
    do
        grep -qF -- "$want" "$log" || { echo "missing marker [$want] in $log"; return 1; }
    done
    if grep -Eiq "panic|unhandled interrupt|kernel fault|device fault" "$log"; then
        grep -Ein "panic|unhandled interrupt|kernel fault|device fault" "$log" | head -5
        return 1
    fi
    local pci bind up pass
    pci=$(grep -n "pci: virtio-console 1af4:1043 at" "$log" | head -1 | cut -d: -f1)
    bind=$(grep -n "virtio-console: live backend published" "$log" | head -1 | cut -d: -f1)
    up=$(grep -n "virtio-port: #P/cc up" "$log" | head -1 | cut -d: -f1)
    pass=$(grep -n "cc: boot check PASS" "$log" | head -1 | cut -d: -f1)
    [ "$pci" -lt "$bind" ] && [ "$bind" -lt "$up" ] && [ "$up" -lt "$pass" ] \
        || { echo "marker order wrong in $log (pci=$pci bind=$bind up=$up pass=$pass)"; return 1; }
    echo "PASS: $arch VirtIO-console #P/cc smoke ($log)"
}

wait_for_path() {
    local path="$1" timeout="$2" waited=0
    while [ ! -e "$path" ]; do
        waited=$((waited + 1))
        [ "$waited" -gt "$timeout" ] && return 1
        sleep 0.05
    done
    return 0
}

wait_for_marker() {
    local log="$1" marker="$2" timeout="$3" waited=0
    while ! grep -qF -- "$marker" "$log" 2>/dev/null; do
        waited=$((waited + 1))
        [ "$waited" -gt "$timeout" ] && return 1
        sleep 0.1
    done
    return 0
}

run_aarch64() {
    local tag="$1"
    note "aarch64: building virtcc"
    ( cd "$R9_ROOT" && cargo xtask build --arch aarch64 --config virtcc )
    local kernel="$R9_ROOT/target/aarch64-unknown-none-elf/debug/aarch64"
    [ -f "$kernel" ] || err "aarch64 kernel missing at $kernel"
    local machine="virt,gic-version=2" cpu="cortex-a72" dtb="$R9_ROOT/aarch64/lib/virt-gicv2.dtb"
    if [ "$R9_ACCEL" = "hvf" ]; then
        machine="virt,gic-version=3"; cpu="host"
        dtb="$R9_ROOT/aarch64/lib/virt-gicv3.dtb"
    fi
    local sock="$R9_GATE_OUT/cc-${tag}.sock" log="$R9_GATE_OUT/cc-${tag}.log"
    rm -f "$sock" "$log"
    note "aarch64: qemu $machine accel=$R9_ACCEL virtio-serial-pci"
    qemu-system-aarch64 \
        -M "$machine" -cpu "$cpu" -smp 2 -m 1024M \
        -accel "$R9_ACCEL" -kernel "$kernel" -dtb "$dtb" \
        -display none \
        -device virtio-serial-pci,disable-legacy=on \
        -chardev "socket,id=cc0,path=$sock,server=on,wait=off" \
        -device "virtserialport,chardev=cc0,name=org.sandia.minimega.cc" \
        -serial "file:$log" -monitor none -no-reboot &
    local qpid=$!
    # Always reap the VM, including on a failed assertion below.
    trap 'kill "$qpid" 2>/dev/null || true' RETURN
    wait_for_path "$sock" 400 || { kill "$qpid" 2>/dev/null || true; err "chardev socket $sock never appeared"; }
    timeout "$R9_CC_TIMEOUT" python3 "$R9_ROOT/gates/cc/cc-socket.py" \
        --socket "$sock" --arch aarch64 --token "$R9_CC_TOKEN" --timeout 90 \
        || { kill "$qpid" 2>/dev/null || true; err "host/guest NDJSON exchange failed (log $log)"; }
    wait_for_marker "$log" "cc: boot check PASS" 300 \
        || echo "note: the boot-check marker was not seen within 30s"
    kill "$qpid" 2>/dev/null || true
    wait "$qpid" 2>/dev/null || true
    trap - RETURN
    check_capture "$log" aarch64 1
}

run_x86_64() {
    local tag="$1"
    if [ "$(uname -s)" != "Linux" ] || [ "$(uname -m)" != "x86_64" ]; then
        echo "GATE-VENUE: x86_64 leg skipped — the q35 channel needs an x86_64-linux host (grub-mkrescue i386-pc); the aarch64 leg is the local evidence"
        return 0
    fi
    note "x86_64: building q35cc"
    ( cd "$R9_ROOT" && cargo xtask build --arch x86-64 --config q35cc )
    local kernel="$R9_ROOT/target/x86_64-unknown-none-elf/debug/x86_64"
    [ -f "$kernel" ] || err "x86_64 kernel missing at $kernel"
    local builder="${R9_ISO_BUILDER:-}"
    if [ -z "$builder" ]; then
        builder=$( cd "$R9_ROOT" && nix build .#iso-builder --no-link --print-out-paths 2>/dev/null | tail -1 )/bin/r9-iso-builder || true
    fi
    [ -x "$builder" ] || err "R9_ISO_BUILDER is not executable (x86_64-linux only); set it or run on that venue"
    local iso_dir="$R9_GATE_OUT/iso-x64"
    rm -rf "$iso_dir"; mkdir -p "$iso_dir"
    "$builder" "$kernel" "$iso_dir"
    [ -s "$iso_dir/boot.iso" ] || err "iso-builder produced no $iso_dir/boot.iso"
    local sock="$R9_GATE_OUT/cc-${tag}.sock" log="$R9_GATE_OUT/cc-${tag}.log"
    rm -f "$sock" "$log"
    note "x86_64: qemu q35 accel=tcg virtio-serial-pci"
    qemu-system-x86_64 \
        -M q35 -cpu qemu64 -smp 2 -m 1024M -accel tcg \
        -display none \
        -device virtio-serial-pci,disable-legacy=on \
        -chardev "socket,id=cc0,path=$sock,server=on,wait=off" \
        -device "virtserialport,chardev=cc0,name=org.sandia.minimega.cc" \
        -serial "file:$log" -monitor none -no-reboot \
        -cdrom "$iso_dir/boot.iso" &
    local qpid=$!
    trap 'kill "$qpid" 2>/dev/null || true' RETURN
    wait_for_path "$sock" 400 || { kill "$qpid" 2>/dev/null || true; err "chardev socket $sock never appeared"; }
    timeout "$R9_CC_TIMEOUT" python3 "$R9_ROOT/gates/cc/cc-socket.py" \
        --socket "$sock" --arch x86_64 --token "$R9_CC_TOKEN" --timeout 90 \
        || { kill "$qpid" 2>/dev/null || true; err "host/guest NDJSON exchange failed (log $log)"; }
    wait_for_marker "$log" "cc: boot check PASS" 300 \
        || echo "note: the boot-check marker was not seen within 30s"
    kill "$qpid" 2>/dev/null || true
    wait "$qpid" 2>/dev/null || true
    trap - RETURN
    check_capture "$log" x86_64 1
}

note "Phase M.1 #P/cc live gate (archs: $R9_ARCHS, accel: $R9_ACCEL) — run 1"
round=1
for arch in $R9_ARCHS; do
    case "$arch" in
        aarch64) run_aarch64 "a64-r${round}" ;;
        x86_64|q35) run_x86_64 "x64-r${round}" ;;
        *) err "unknown arch $arch (want aarch64|x86_64)" ;;
    esac
done

if [ "${R9_CC_SKIP_SMOKE:-0}" != "1" ]; then
    note "regression: nix run .#boot-r9-smoke with no virtio-serial device"
    smoke_log="$R9_GATE_OUT/boot-r9-smoke.log"
    if ( cd "$R9_ROOT" && timeout 1800 nix run .#boot-r9-smoke ) >"$smoke_log" 2>&1; then
        if grep -Eq "kernel panic|PANIC|unhandled interrupt|kernel fault|device fault" "$smoke_log"; then
            grep -En "kernel panic|PANIC|unhandled interrupt|kernel fault|device fault" "$smoke_log" | head -5
            err "boot-r9-smoke carries a fault line"
        fi
        grep -qF -- "smoke-r9: ALL STAGES PASS" "$smoke_log" \
            || err "boot-r9-smoke did not report ALL STAGES PASS"
        echo "PASS: boot-r9-smoke stays green with no virtio-serial device ($smoke_log)"
    else
        tail -40 "$smoke_log"
        err "nix run .#boot-r9-smoke failed"
    fi
fi

note "all requested Phase M.1 console smoke legs passed"
