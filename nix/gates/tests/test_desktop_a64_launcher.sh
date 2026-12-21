#!/usr/bin/env bash
# Pin for the T8.7 launcher venue of gates/nix/desktop-a64.nix: r9-vm --print
# composes the HVF 2D desktop venue, its desktop-a64 tail and the two-boot
# persistent root, without booting.
#
# usage: bash nix/gates/tests/test_desktop_a64_launcher.sh (from the repo root)
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../../.." && pwd)
command -v nix >/dev/null 2>&1 || { echo "pin: nix required" >&2; exit 2; }
command -v python3 >/dev/null 2>&1 || { echo "pin: python3 required" >&2; exit 2; }

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

( cd "$ROOT" && nix run .#r9-vm -- --print --run-dir "$TMP/run" gates/nix/desktop-a64.nix ) \
	>"$TMP/out.log" 2>"$TMP/err.log" || {
	echo "pin: r9-vm --print failed:" >&2
	cat "$TMP/err.log" >&2
	exit 1
}

( cd "$ROOT" && nix run .#boot-r9-desktop -- --print --run-dir "$TMP/alias" ) \
	>"$TMP/alias-out.log" 2>"$TMP/alias-err.log" || {
	echo "pin: boot-r9-desktop --print failed:" >&2
	cat "$TMP/alias-err.log" >&2
	exit 1
}

python3 -I - "$TMP/run" "$TMP/alias" <<'PY'
import json, pathlib, sys
run = pathlib.Path(sys.argv[1])
alias = pathlib.Path(sys.argv[2])
plan = json.loads((run / "plan.json").read_text())
alias_plan = json.loads((alias / "plan.json").read_text())
argv = (run / "qemu.argv").read_text().splitlines()
bootargs = (run / "bootargs").read_text().strip()
def need(cond, what):
    if not cond:
        raise SystemExit(f"pin: FAIL: {what}")
for key in ("series", "passMarker", "archName", "kernelProfile", "machine", "cpu", "gpu", "display", "boots", "persistRoot", "bootString"):
    need(alias_plan[key] == plan[key], f"boot-r9-desktop alias mismatch on {key}: {alias_plan[key]} != {plan[key]}")
need(plan["series"] == "desktop-a64", f"series: {plan['series']}")
need(plan["passMarker"] == "DESKTOP-A64-PASS", f"passMarker: {plan['passMarker']}")
need(plan["driverPath"].endswith("/gates/aarch64/desktop-a64.tail"), f"driver: {plan['driverPath']}")
need(plan["archName"] == "aarch64", f"archName: {plan['archName']}")
need(plan["kernelProfile"] == "virtdesktop", f"kernelProfile: {plan['kernelProfile']}")
need(plan["machine"] == "virt,gic-version=3", f"machine: {plan['machine']}")
need(plan["cpu"] == "host", f"cpu: {plan['cpu']}")
need(plan["gpu"] == "2d", f"gpu: {plan['gpu']}")
need(plan["display"] == "none", f"display: {plan['display']}")
need(plan["boots"] == 2, f"boots: {plan['boots']}")
need(plan["persistRoot"] is True, "persistRoot is not true")
need(plan["image"] is not None and plan["image"]["drv"], "image builder not named")
need("gpu_res=1024x768" in bootargs and "desktop_autologin=1" in bootargs, f"bootargs: {bootargs}")
need(bootargs.startswith("bootargs=fossil!#S/sdF0/data fossilbudget=128 init=/rc/bin/r9-bootstrap -t r9_config=/cfg/r9/configuration.nix"), f"root bootargs: {bootargs}")
def pair(a, b):
    return any(argv[i] == a and argv[i + 1] == b for i in range(len(argv) - 1))
for flag, val in [
    ("-M", "virt,gic-version=3"),
    ("-cpu", "host"),
    ("-smp", "4"),
    ("-m", "1024M"),
    ("-accel", "hvf"),
]:
    need(pair(flag, val), f"qemu {flag} {val}")
need("-nographic" in argv, "qemu display none (-nographic)")
need("-device" in argv and "virtio-gpu-pci,xres=1024,yres=768" in argv, "virtio-gpu-pci 2d 1024x768")
need("virtio-keyboard-pci,disable-legacy=on" in argv, "virtio keyboard")
need("virtio-tablet-pci,disable-legacy=on" in argv, "virtio tablet")
need("virtio-sound-pci,audiodev=snd0,disable-legacy=on" in argv, "virtio sound")
need(any(a.startswith("file=") and a.endswith("/root.img,format=raw,if=none,id=sd0,cache=writeback") for a in argv), "root disk at sd0")
need("virtio-blk-pci-non-transitional,drive=sd0,addr=0x3" in argv, "root disk slot 3")
print("pin: ok: desktop-a64 launcher venue")
PY
echo "pin: desktop-a64 launcher PASS"
