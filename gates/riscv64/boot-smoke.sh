#!/usr/bin/env bash
# riscv64 QEMU virt boot smoke (RV-02).
#
# Builds `riscv64/lib/config_virt.toml`, boots it under OpenSBI on QEMU
# virt, and requires:
#
#   r9 from the Internet
#   riscv64: SMP self-check: tp=ok online=ok irq=ok wake=ok rank=ok ticks=ok tlb=ok ipi=ok
#   riscv64: SMP self-check ok hart=0 cpu=0 online=1
#   riscv64: rfork self-check ok supported=0xc3c7f nolegacy=0x40000 stack=0x80000
#   riscv64: boot smoke complete
#
# and a zero QEMU exit — the kernel powers off through SBI SRST, so the
# script neither hangs on a parked hart nor accepts a timeout as a pass.
#
# Env:
#   R9_CONFIG        config name (default virt)
#   R9_QEMU          qemu-system-riscv64 (default from PATH)
#   R9_KERNEL        kernel ELF (default target/riscv64-unknown-none-elf/debug/riscv64)
#   R9_GATE_OUT      output directory (default target/gates/riscv64)
#   R9_BOOT_TIMEOUT  seconds before the watchdog kills QEMU (default 60)
#
# Usage: nix develop --command gates/riscv64/boot-smoke.sh

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CONFIG="${R9_CONFIG:-virt}"
QEMU="${R9_QEMU:-qemu-system-riscv64}"
KERNEL="${R9_KERNEL:-$ROOT/target/riscv64-unknown-none-elf/debug/riscv64}"
OUT="${R9_GATE_OUT:-$ROOT/target/gates/riscv64}"
BOOT_TIMEOUT="${R9_BOOT_TIMEOUT:-60}"
LOG="$OUT/boot-smoke.log"

mkdir -p "$OUT"
rm -f "$LOG"

fail() {
    echo "boot-smoke: FAIL: $1" >&2
    echo "boot-smoke: serial log: $LOG" >&2
    exit 1
}

(cd "$ROOT" && cargo xtask build --arch riscv64 --config "$CONFIG")
[ -f "$KERNEL" ] || fail "kernel $KERNEL missing after the build"

"$QEMU" -machine virt -bios default -nographic -serial mon:stdio \
    -kernel "$KERNEL" </dev/null >"$LOG" 2>&1 &
qpid=$!

# Portable watchdog: no dependency on GNU timeout.
(
    sleep "$BOOT_TIMEOUT"
    if kill -0 "$qpid" 2>/dev/null; then
        echo "boot-smoke: timeout after ${BOOT_TIMEOUT}s; killing qemu $qpid" >&2
        kill -KILL "$qpid" 2>/dev/null || true
    fi
) &
wpid=$!

rc=0
wait "$qpid" || rc=$?
kill "$wpid" 2>/dev/null || true
wait "$wpid" 2>/dev/null || true

[ "$rc" -eq 0 ] || fail "qemu exited $rc (want 0 from the kernel's SBI SRST shutdown)"

for marker in \
    "r9 from the Internet" \
    "riscv64: SMP self-check: tp=ok online=ok irq=ok wake=ok rank=ok ticks=ok tlb=ok ipi=ok" \
    "riscv64: SMP self-check ok hart=0 cpu=0 online=1" \
    "riscv64: rfork self-check ok supported=0xc3c7f nolegacy=0x40000 stack=0x80000" \
    "riscv64: boot smoke complete"; do
    grep -Fq "$marker" "$LOG" || fail "missing marker: $marker"
done
if grep -Fq "FAILED" "$LOG"; then
    fail "a self-check reported FAILED"
fi

echo "riscv64 boot smoke: PASS (config=$CONFIG, qemu rc=0)"
grep -E "^(r9 from the Internet|riscv64: )" "$LOG"
