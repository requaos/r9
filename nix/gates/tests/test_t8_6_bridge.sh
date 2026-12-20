#!/usr/bin/env bash
# Pin for the T8.6 bridge added to nix/gates/boot-r9-desktop.sh (removed at
# T8.7): R9_DISK attaches the root image at PCI slot 3 and supplies the launch
# base's Fossil boot string; the paqfs path is unchanged when R9_DISK is unset.
#
# Runs boot-r9-desktop.sh against fake cargo/fdtput/QEMU so the QEMU argv, the
# /chosen/bootargs value and the image name can be checked without a boot.
#
# usage: bash nix/gates/tests/test_t8_6_bridge.sh
#        BOOT_SCRIPT=/path/to/boot-r9-desktop.sh bash nix/gates/tests/test_t8_6_bridge.sh

set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../../.." && pwd)
BOOT_SCRIPT="${BOOT_SCRIPT:-$ROOT/nix/gates/boot-r9-desktop.sh}"
[ -f "$BOOT_SCRIPT" ] || { echo "pin: missing $BOOT_SCRIPT" >&2; exit 2; }
command -v python3 >/dev/null 2>&1 || { echo "pin: python3 required" >&2; exit 2; }

TMP=$(mktemp -d "$(cd "$(dirname "$0")" && pwd)/pin-t8-6.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

fail() { echo "pin: FAIL: $*" >&2; exit 1; }
pass() { echo "pin: ok: $*"; }

# --- fake checkout, kernel package and tools ------------------------------
REPO="$TMP/repo"
mkdir -p "$REPO/xtask/manifests/arm64"
: >"$REPO/Cargo.toml"
for image in desktop boot-fossil desktop-evidence; do
	: >"$REPO/xtask/manifests/arm64/$image.toml"
done

KPKG="$TMP/kpkg"
mkdir -p "$KPKG/aarch64/lib"
: >"$KPKG/kernel-virt.elf"
: >"$KPKG/aarch64/lib/virt-gicv3.dtb"

BIN="$TMP/bin"
mkdir -p "$BIN"

cat >"$BIN/cargo" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
[ "${1:-}" = xtask ] && [ "${2:-}" = image ] || exit 0
image=
while [ "$#" -gt 0 ]; do
	case "$1" in
		--image) image=$2; shift 2 ;;
		*) shift ;;
	esac
done
[ -n "$image" ] || exit 1
printf '%s\n' "$image" >>"$IMAGE_LOG"
mkdir -p "$R9_ROOT/target/images/aarch64"
printf 'paqfs-image-%s\n' "$image" >"$R9_ROOT/target/images/aarch64/$image.paq"
EOF

cat >"$BIN/fdtput" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
python3 - "$@" >>"$FDT_LOG" <<'PY'
import json, sys
print(json.dumps(sys.argv[1:]))
PY
EOF

cat >"$BIN/qemu-capture" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
python3 - "$@" >"$QEMU_ARGV_LOG" <<'PY'
import json, sys
print(json.dumps(sys.argv[1:]))
PY
EOF

chmod +x "$BIN/cargo" "$BIN/fdtput" "$BIN/qemu-capture"

# --- one boot --------------------------------------------------------------
run_boot() {
	local name=$1 disk=${2:-} image=${3:-} bootargs=${4:-} resolution=${5:-1024x768}
	local out="$TMP/out-$name"
	rm -rf "$out"
	mkdir -p "$out"
	export IMAGE_LOG="$out/image.log" FDT_LOG="$out/fdt.log" QEMU_ARGV_LOG="$out/argv.json"
	: >"$IMAGE_LOG"
	: >"$FDT_LOG"
	rm -f "$QEMU_ARGV_LOG"
	local envs=(
		"PATH=$BIN:$PATH"
		"R9_ROOT=$REPO"
		"R9_GATE_OUT=$out/gate"
		"R9_QEMU=$BIN/qemu-capture"
		"R9_KERNEL_PKG=$KPKG"
		"R9_ACCEL=tcg"
		"R9_DISPLAY=none"
		"R9_RESOLUTION=$resolution"
	)
	[ -z "$disk" ] || envs+=("R9_DISK=$disk")
	if [ -n "$image" ]; then envs+=("R9_DESKTOP_IMAGE=$image"); fi
	if [ -n "$bootargs" ]; then envs+=("R9_BOOTARGS=$bootargs"); fi
	unset R9_DISK R9_BOOTARGS R9_DESKTOP_IMAGE R9_GPU_DEVICE R9_RESOLUTION
	set +e
	env "${envs[@]}" bash "$BOOT_SCRIPT" >"$out/script.log" 2>&1 </dev/null
	local rc=$?
	set -e
	RC=$rc
	OUT_DIR=$out
}

bootargs_value() {
	python3 - "$OUT_DIR/fdt.log" <<'PY'
import json, sys
for line in open(sys.argv[1]):
    args = json.loads(line)
    if len(args) >= 6 and args[3] == "/chosen" and args[4] == "bootargs":
        print(args[5])
        break
PY
}

argv_has() {
	python3 - "$OUT_DIR/argv.json" "$@" <<'PY'
import json, sys
argv = json.loads(open(sys.argv[1]).read())
for item in sys.argv[2:]:
    if item not in argv:
        sys.exit(1)
PY
}

argv_index() {
	python3 - "$OUT_DIR/argv.json" "$1" <<'PY'
import json, sys
argv = json.loads(open(sys.argv[1]).read())
needle = sys.argv[2]
for i, item in enumerate(argv):
    if item == needle:
        print(i)
        break
else:
    sys.exit(1)
PY
}

check_bootargs_caps() {
	python3 - "$1" <<'PY'
import sys
s = sys.argv[1]
assert len(s.encode()) <= 256, f"{len(s)} bytes > 256"
pairs = 0
for token in s.split():
    if "=" not in token:
        assert pairs > 0, f"leading continuation {token!r}"
        continue
    assert not token.startswith("="), f"empty key {token!r}"
    pairs += 1
assert pairs <= 32, f"{pairs} pairs > 32"
PY
}

# 1. Paqfs path, R9_DISK unset: unchanged image, no disk, no root boot string.
run_boot paqfs
[ "$RC" = 0 ] || fail "paqfs run failed: $(cat "$OUT_DIR/script.log")"
[ "$(cat "$OUT_DIR/image.log")" = desktop ] || fail "paqfs default image: $(cat "$OUT_DIR/image.log")"
pa=$(bootargs_value)
[ "$pa" = 'gpu_res=1024x768 desktop_autologin=1' ] || fail "paqfs bootargs: '$pa'"
if argv_has -drive; then fail "paqfs argv has -drive"; fi
if argv_has virtio-blk-pci-non-transitional,drive=sd0,addr=0x3; then
	fail "paqfs argv has the root disk"
fi
pass "R9_DISK unset: desktop image, no disk, bootargs unchanged"

# 1b. Paqfs R9_BOOTARGS filtering is preserved.
run_boot paqfs-filter '' '' 'custom=1 gpu_res=640x480 desktop_autologin=0 keep=2'
[ "$RC" = 0 ] || fail "paqfs filter run failed: $(cat "$OUT_DIR/script.log")"
pa=$(bootargs_value)
[ "$pa" = 'custom=1 keep=2 gpu_res=1024x768 desktop_autologin=1' ] \
	|| fail "paqfs filtered bootargs: '$pa'"
pass "paqfs R9_BOOTARGS filtering unchanged"

# 2. R9_DISK set, defaults: boot-fossil initrd, disk at slot 3, root boot string.
DISK="$TMP/root.img"
printf 'fossil-image' >"$DISK"
run_boot disk-default "$DISK"
[ "$RC" = 0 ] || fail "disk-default run failed: $(cat "$OUT_DIR/script.log")"
[ "$(cat "$OUT_DIR/image.log")" = boot-fossil ] \
	|| fail "R9_DISK default image: $(cat "$OUT_DIR/image.log")"
argv_has -drive "file=$DISK,format=raw,if=none,id=sd0,cache=writeback" \
	|| fail "disk argv missing the if=none drive"
argv_has -device virtio-blk-pci-non-transitional,drive=sd0,addr=0x3 \
	|| fail "disk argv missing virtio-blk at slot 3"
gpu_idx=$(python3 - "$OUT_DIR/argv.json" <<'PY'
import json, sys
argv = json.loads(open(sys.argv[1]).read())
for i, item in enumerate(argv):
    if item == "-device" and i + 1 < len(argv) and argv[i+1].startswith("virtio-gpu-pci"):
        print(i); break
else: sys.exit(1)
PY
)
# The disk -device must precede the first auto-addressed -device (GPU) so QEMU
# reserves slot 3 instead of handing it to an auto device.
disk_dev_idx=$(python3 - "$OUT_DIR/argv.json" <<'PY'
import json, sys
argv = json.loads(open(sys.argv[1]).read())
for i, item in enumerate(argv):
    if item == "-device" and i + 1 < len(argv) and argv[i+1].startswith("virtio-blk-pci-non-transitional,drive=sd0,addr=0x3"):
        print(i); break
else: sys.exit(1)
PY
)
[ "$disk_dev_idx" -lt "$gpu_idx" ] || fail "disk device ($disk_dev_idx) must precede GPU ($gpu_idx)"
root_prefix='bootargs=fossil!#S/sdF0/data fossilbudget=128 init=/rc/bin/r9-bootstrap -t r9_config=/cfg/r9/configuration.nix'
pa=$(bootargs_value)
case "$pa" in
	"$root_prefix gpu_res=1024x768 desktop_autologin=1") ;;
	*) fail "root bootargs: '$pa'" ;;
esac
check_bootargs_caps "$pa" || fail "root bootargs exceed r9 caps: '$pa'"
pass "R9_DISK defaults: boot-fossil initrd, disk at slot 3 before auto devices, root boot string valid"

# 3. R9_DISK with an explicit image and boot string: filtering still applies.
run_boot disk-explicit "$DISK" desktop-evidence "$root_prefix custom=1 gpu_res=640x480 desktop_autologin=0" 1920x1080
[ "$RC" = 0 ] || fail "disk-explicit run failed: $(cat "$OUT_DIR/script.log")"
[ "$(cat "$OUT_DIR/image.log")" = desktop-evidence ] \
	|| fail "explicit image not kept: $(cat "$OUT_DIR/image.log")"
pa=$(bootargs_value)
case "$pa" in
	"$root_prefix custom=1 gpu_res=1920x1080 desktop_autologin=1") ;;
	*) fail "explicit root bootargs: '$pa'" ;;
esac
check_bootargs_caps "$pa" || fail "explicit root bootargs exceed caps: '$pa'"
pass "R9_DISK with explicit image/bootargs keeps the tokens and filters gpu_res/autologin"

# 4. Oversized root boot string is refused before QEMU starts.
long="$root_prefix extra=$(python3 -c 'print("z"*180)')"
run_boot disk-oversize "$DISK" boot-fossil "$long"
[ "$RC" != 0 ] || fail "oversized root boot string was accepted"
grep -q 'caps it at 256' "$OUT_DIR/script.log" || fail "oversize error not named: $(cat "$OUT_DIR/script.log")"
[ ! -e "$OUT_DIR/argv.json" ] || fail "QEMU ran with an oversized boot string"
pass "oversized root boot string refused"

# 5. Missing R9_DISK is refused.
run_boot disk-missing "$TMP/does-not-exist.img"
[ "$RC" != 0 ] || fail "missing R9_DISK was accepted"
grep -q 'R9_DISK=.*not a regular file' "$OUT_DIR/script.log" || fail "missing-disk error not named"
pass "missing R9_DISK refused"

# 6. Syntax.
bash -n "$BOOT_SCRIPT" || fail "bash -n failed"
pass "bash -n"

echo "pin: T8.6 bridge PASS"
