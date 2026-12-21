#!/usr/bin/env bash
# scripts/nvme-virt-smoke.sh — dedicated QEMU virt NVMe smoke (Track 4).
#
# Boots the aarch64 virtnvme profile under qemu-system-aarch64 -M virt with
# two NVMe Express controllers (`-device nvme,serial=r9nvme,drive=nvm`):
#   #S/sdF0  a 512 MiB tmpfs-in-OUT_DIR Fossil root image
#   #S/sdF1  a 64 MiB scratch image for ventitest
# and drives the rc prompt through expect:
#   boot 1  checks the ECAM/NVMe bind lines, #S/sdF0 ctl geometry, raw #S
#           reads, ventitest mount (Venti put/get on #S/sdF1) and
#           ventitest names (Fossil filesystem create/write/read/remove), then
#           writes /usr/glenda/nvme-smoke.txt on the Fossil root and kills QEMU;
#   boot 2  re-reads that file from the same NVMe root image — the write
#           survived the hard kill, so #S NVMe reads and writes both landed.
#
# Everything is created under R9_GATE_OUT (never a physical disk).
# Run from a nix devshell: nix develop -c scripts/nvme-virt-smoke.sh
# Optional env: R9_GATE_OUT, R9_KERNEL, R9_INITRD, R9_BOOTFS_STAGE,
# R9_VENTITEST, R9_MKFOSSIL, R9_QEMU, R9_ACCEL, CARGO_TARGET_DIR.

set -euo pipefail

R9_ROOT="${R9_ROOT:-$(cd "$(dirname "$0")/.." && pwd)}"
OUT="${R9_GATE_OUT:-/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/r9-nvme-smoke}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/r9-target-t4}"
ACCEL="${R9_ACCEL:-tcg}"

err() { echo "nvme-virt-smoke: $*" >&2; exit 1; }

for tool in cargo expect fdtput truncate; do
	command -v "$tool" >/dev/null 2>&1 || err "$tool not in PATH — run inside 'nix develop'"
done
if [ -n "${R9_QEMU:-}" ]; then
	QEMU="$R9_QEMU"
else
	QEMU="$(command -v qemu-system-aarch64 || true)"
	[ -n "$QEMU" ] || err "qemu-system-aarch64 not in PATH — run inside 'nix develop'"
fi

mkdir -p "$OUT"

# --- kernel ----------------------------------------------------------------
if [ -n "${R9_KERNEL:-}" ]; then
	KERNEL="$R9_KERNEL"
else
	echo "== building aarch64 virtnvme kernel (CARGO_TARGET_DIR=$CARGO_TARGET_DIR)"
	(cd "$R9_ROOT" && cargo xtask build --arch aarch64 --config virtnvme)
	KERNEL="$CARGO_TARGET_DIR/aarch64-unknown-none-elf/debug/aarch64"
fi
[ -f "$KERNEL" ] || err "kernel ELF missing: $KERNEL"

# --- boot-fossil initrd and bootfs stage -----------------------------------
INITRD="${R9_INITRD:-$R9_ROOT/target/images/aarch64/boot-fossil.paq}"
STAGE_SRC="${R9_BOOTFS_STAGE:-$R9_ROOT/target/images/aarch64/bootfs.stage}"
[ -s "$INITRD" ] || err "missing $INITRD (run: cargo xtask image --arch aarch64 --image boot-fossil)"
[ -d "$STAGE_SRC" ] || err "missing $STAGE_SRC (run: cargo xtask image --arch aarch64 --image bootfs)"

# --- ventitest (Venti/Fossil over #S) built against the existing overlay ---
VENTITEST="${R9_VENTITEST:-$OUT/ventitest-target/aarch64-unknown-r9/debug/ventitest}"
if [ ! -f "$VENTITEST" ]; then
	echo "== building ventitest for aarch64 into $OUT/ventitest-target"
	XTASK_BIN="$CARGO_TARGET_DIR/debug/xtask"
	if [ ! -x "$XTASK_BIN" ]; then
		(cd "$R9_ROOT" && cargo build -p xtask --bin xtask)
	fi
	OVERLAY="$R9_ROOT/target/std-overlay/library"
	[ -d "$OVERLAY" ] || err "missing $OVERLAY (run once: cargo xtask std --arch aarch64 --program rhello)"
	(cd "$R9_ROOT/sys/src/libstd_r9/examples/ventitest" && \
		CARGO_TARGET_DIR="$OUT/ventitest-target" \
		RUSTC_WRAPPER="$XTASK_BIN" \
		R9_XTASK_RUSTC_WRAPPER=1 \
		__CARGO_TESTS_ONLY_SRC_ROOT="$OVERLAY" \
		cargo rustc --manifest-path Cargo.toml \
			-Zbuild-std=std,panic_abort \
			-Zbuild-std-features=compiler-builtins-mem \
			--bin ventitest \
			--target "$R9_ROOT/sys/src/libstd_r9/targets/aarch64-unknown-r9.json" \
			-- -Clink-arg=-T"$R9_ROOT/sys/src/libstd_r9/ld/aarch64-r9-user.ld" \
			-Clink-arg=-zmax-page-size=4096)
fi
[ -x "$VENTITEST" ] || err "ventitest ELF missing: $VENTITEST"

# --- mkfossil host tool ----------------------------------------------------
MKFOSSIL="${R9_MKFOSSIL:-$CARGO_TARGET_DIR/debug/mkfossil}"
if [ ! -x "$MKFOSSIL" ]; then
	echo "== building host mkfossil"
	(cd "$R9_ROOT" && cargo build --manifest-path tools/mkfossil/Cargo.toml)
fi
[ -x "$MKFOSSIL" ] || err "mkfossil missing: $MKFOSSIL"

# --- work dir, root image, scratch disk, patched DTB -----------------------
RUN="$(mktemp -d "$OUT/run.XXXXXX")"
ROOT_IMG="$RUN/root.img"
SCRATCH_IMG="$RUN/scratch.img"
DTB="$RUN/virt-patched.dtb"
LOG1="$OUT/nvme-boot1.log"
LOG2="$OUT/nvme-boot2.log"
TAG="t4nvme-$$-$(date +%s)"
DRIVER="$RUN/driver.expect"

cleanup() {
	pkill -f "[q]emu-system-aarch64.*$TAG" 2>/dev/null || true
}
trap cleanup EXIT

STAGE="$RUN/stage"
cp -R "$STAGE_SRC" "$STAGE"
cp "$VENTITEST" "$STAGE/arm64/bin/ventitest"
chmod 0755 "$STAGE/arm64/bin/ventitest"
echo "== packing 512 MiB Fossil root image at $ROOT_IMG"
"$MKFOSSIL" --from "$STAGE" --out "$ROOT_IMG" --size-mib 512 --budget-mib 128 --verify
rm -rf "$STAGE"
truncate -s 64M "$SCRATCH_IMG"

cp "$R9_ROOT/aarch64/lib/virt-gicv2.dtb" "$DTB"
chmod u+w "$DTB"
INITRD_SIZE=$(wc -c < "$INITRD" | tr -d ' ')
INITRD_START=$((0x48000000))
INITRD_END=$((INITRD_START + INITRD_SIZE))
fdtput -t x "$DTB" /chosen linux,initrd-start 0x0 "$(printf '0x%x' "$INITRD_START")"
fdtput -t x "$DTB" /chosen linux,initrd-end 0x0 "$(printf '0x%x' "$INITRD_END")"
fdtput -t s "$DTB" /chosen bootargs 'bootargs=fossil!#S/sdF0/data fossilbudget=128'

echo "== writing expect driver $DRIVER"
cat > "$DRIVER" <<'EXPECT'
#!/usr/bin/expect -f
set timeout 300
lassign $argv qemu accel kernel dtb initrd root scratch log boot tag

set fatal {KERNEL PANIC|panicked at|DOUBLE FAULT|GENERAL PROTECTION|user fault|sync exception from EL1|Unhandled interrupt|unhandled IRQ|ventitest: FAIL}

proc cleanup {} {
	if {[catch {set pid [exp_pid]}] == 0} {
		catch { exec kill -KILL -- -$pid 2>/dev/null }
		catch { exec kill -KILL $pid 2>/dev/null }
	}
	catch { wait }
}
proc fail {why} {
	puts stderr "nvme-virt-smoke: FAIL: $why"
	cleanup
	exit 1
}
proc wait_prompt {name} {
	expect {
		-re {\r*\n% } { puts stderr "nvme-virt-smoke: stage ok — $name" }
		-re $::fatal { fail "$name crash/error before prompt" }
		eof { fail "$name qemu exited early" }
		timeout { fail "$name timed out waiting for rc prompt" }
	}
}
proc send_cmd {line} {
	foreach ch [split $line ""] {
		send -- $ch
		after 5
	}
	send -- "\r"
}
proc expect_pat {name pat} {
	expect {
		-re $pat { puts stderr "nvme-virt-smoke: stage ok — $name" }
		-re $::fatal { fail "$name crash/error" }
		eof { fail "$name qemu exited early" }
		timeout { fail "$name timed out waiting for $pat" }
	}
}

file delete -force $log
log_file -noappend $log
spawn $qemu -M virt,gic-version=2 -cpu cortex-a72 -smp 2 -m 1024M -accel $accel \
	-kernel $kernel -dtb $dtb \
	-device loader,file=$initrd,addr=0x48000000 \
	-netdev user,id=n0 -device virtio-net-pci-non-transitional,netdev=n0 \
	-drive file=$root,format=raw,if=none,id=nvm0,cache=writeback \
	-device nvme,serial=r9nvme,drive=nvm0,addr=0x3 \
	-drive file=$scratch,format=raw,if=none,id=nvm1,cache=writeback \
	-device nvme,serial=r9nvme1,drive=nvm1,addr=0x4 \
	-nographic -name $tag-$boot
match_max 262144

if {$boot == 1} {
	wait_prompt boot1-prompt
	send_cmd "ls '#S'"
	expect_pat ls-sdF0 {sdF0}
	expect_pat ls-sdF1 {sdF1}
	wait_prompt ls
	send_cmd "cat '#S/sdF0/ctl'"
	expect_pat ctl-inquiry {inquiry virtio-blk}
	expect_pat ctl-geometry {geometry 1048576 512}
	expect_pat ctl-part {part data 0 1048576}
	wait_prompt ctl
	send_cmd "VENTITEST_DEVICE='#S/sdF1/data'"
	wait_prompt env
	send_cmd "/bin/ventitest mount 64"
	expect_pat venti-mount {ventitest: PASS mount}
	wait_prompt venti
	send_cmd "/bin/ventitest names 64"
	expect_pat fossil-names {ventitest: PASS names}
	wait_prompt fossil
	send_cmd "echo nvme-persist-ok > /usr/glenda/nvme-smoke.txt"
	wait_prompt root-write
	send_cmd "cat /usr/glenda/nvme-smoke.txt"
	expect_pat root-read {nvme-persist-ok}
	wait_prompt root-read-prompt
} else {
	wait_prompt boot2-prompt
	send_cmd "cat /usr/glenda/nvme-smoke.txt"
	expect_pat boot2-persist {nvme-persist-ok}
	wait_prompt boot2-persist-prompt
}
puts stderr "nvme-virt-smoke: expect stages PASS — boot $boot"
cleanup
exit 0
EXPECT
chmod +x "$DRIVER"

echo "== boot 1/2 (capture $LOG1)"
expect "$DRIVER" "$QEMU" "$ACCEL" "$KERNEL" "$DTB" "$INITRD" "$ROOT_IMG" "$SCRATCH_IMG" "$LOG1" 1 "$TAG" \
	|| err "boot 1 failed (capture $LOG1)"
echo "== boot 2/2 (capture $LOG2)"
expect "$DRIVER" "$QEMU" "$ACCEL" "$KERNEL" "$DTB" "$INITRD" "$ROOT_IMG" "$SCRATCH_IMG" "$LOG2" 2 "$TAG" \
	|| err "boot 2 failed (capture $LOG2)"

# --- capture assertions -----------------------------------------------------
need() {
	file="$1"; text="$2"
	grep -Fq "$text" "$file" || err "missing in $(basename "$file"): $text"
}
need "$LOG1" "pci: nvme 1b36:0010 at 00:03.0 class 01:08:02 rev 02"
need "$LOG1" "pci: nvme 1b36:0010 at 00:04.0 class 01:08:02 rev 02"
need "$LOG1" "pci: nvme bar0 pa 0x8000800000 size 0x4000 readback 0x8000800000 (64-bit)"
need "$LOG1" "pci: nvme bar0 pa 0x8000840000 size 0x4000 readback 0x8000840000 (64-bit)"
need "$LOG1" "#S/sdF0: nvme: 1048576 sectors (512 MiB), a flush after every write"
need "$LOG1" "#S/sdF1: nvme: 131072 sectors (64 MiB), a flush after every write"
need "$LOG1" "nvme: 2 disks bound"
need "$LOG1" "nvme: sdF0: interrupt intid 38 wired from interrupt-map (polled)"
need "$LOG1" "nvme: sdF1: interrupt intid 35 wired from interrupt-map (polled)"
need "$LOG1" "ventitest: PASS mount"
need "$LOG1" "ventitest: PASS names"
need "$LOG2" "nvme-persist-ok"

echo "== nvme-virt-smoke PASS — captures: $LOG1 $LOG2"
echo "NVME-VIRT-SMOKE-PASS"
