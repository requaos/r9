#!/usr/bin/env bash
# T8.7 root-disk evidence driver (launch base, arm64 2D HVF). Boots the
# desktop through the r9-vm launcher plan of gates/nix/desktop-a64.nix
# (r9Image root.img, qemu.argv and DTB from the plan) with display, keyboard
# and tablet attached, logs in through fbcons, instruments the running disk
# with the evidence fixtures served over HTTP and fetched by the guest's
# nettools hget, and injects input over QMP. It records what it sees and never
# declares a gate pass. Not part of any default gate.
#
# The desktop comes from gates/nix/desktop-a64.nix: gen-0001 is installed by
# the guest bootstrap on the first boot; later boots reuse the persistent
# root image after the previous QEMU is killed outright (SIGKILL). The served
# fixtures are the same evidence/cfgenc configs and r9ev helper as the paqfs
# venue; root-based config files import /cfg/r9/configuration.nix so only the
# desktop payload changes.
#
# Guest commands are typed into rio's startup rc window, focused by a click on
# its strip beside acme's window (the classic plan autolaunches acme, which reads
# its own keyboard); acme's window is screenshotted, never typed into.
#
# Env contract:
#   R9_ROOT_IMAGE          optional r9Image output root.img to boot; unset:
#                          built by the r9-vm plan from gates/nix/desktop-a64.nix.
#                          A fresh copy is made for a fresh boot; default case
#                          reuses the same persistent copy across resolutions
#                          and kills QEMU outright between them.
#   R9_KERNEL_PKG          ignored (the launcher plan names the kernel/initrd).
#   R9_EVIDENCE_KERNEL_PKG / R9_EVIDENCE_INITRD  optional prebuilt store paths
#                          passed as the venue's kernelPackage/initrd overrides.
#   R9_EVIDENCE_IMAGE_SIZE_MIB  root image size for the launcher plan (default
#                          8192; the Contract 6 live-switch generations need it).
#   R9_ROOT                r9 checkout (default $PWD).
#   R9_QEMU                real qemu binary (default qemu-system-aarch64).
#   R9_EVIDENCE_OUT        evidence dir (default target/gates/t8-6/root-evidence/<utc>-<rev>).
#   R9_EVIDENCE_RESOLUTIONS  boots, in order (default "1024x768 1920x1080"); each
#                          runs the full script unless R9_EVIDENCE_FULL_ALL=0.
#   R9_EVIDENCE_CASE       default | acme | samplumb. `acme` (H22) skips the r9-rebuild and rio-side
#                          cases and drives the autolaunched acme instead (draw, typing,
#                          B1/B2, /mnt/acme from an acme-run command, wheel, resize, Exit,
#                          stdio); resolutions default to 1024x768. acme_check_* in meta.txt.
#                          `samplumb` also skips them and checks the plumber from the rc
#                          window (/srv post, $plumbsrv, /mnt/plumb, an edit-port reader,
#                          rules, `Local`) and sam in a new window (draw, B3 menu, typing,
#                          w, plumb -d edit into samterm, q); plumb_check_* and sam_check_*.
#                          `drawstress` (DRAW-SLEEPLOCK-PROPOSAL.md test plan; wants the
#                          boot script's default -smp 4 on HVF) also skips them: two #i
#                          clients loop 256 KiB full-screen `d` writes while a fork job
#                          prints through /bin/echo; drawstress_check_* in meta.txt.
#   R9_EVIDENCE_DRAWSTRESS_SECS  load seconds (default 60); _SLACK seconds past that for
#                          the last writes (default 300); _MIN_RATE forks/s in the load
#                          window (default 2); _MIN_PRINTS fork prints in it (default 10);
#                          _MAX_GAP_MS longest fork gap (default max(1000, longest write / 2)).
#   R9_EVIDENCE_ACME_CELL / R9_EVIDENCE_ACME_BORDER  acme's face cell (default 12x16, the
#                          builtin face) and rio's border (default 4), for click positions.
#   R9_EVIDENCE_DISPLAY    the venue's display (default cocoa,gl=off on Darwin,
#                          gtk elsewhere); `none` is refused.
#   R9_EVIDENCE_QEMU_DISPLAY  optional qemu -display override applied after the
#                          boot script chose the graphical venue (e.g. `none` for
#                          an unattended host; recorded in meta.txt).
#   R9_EVIDENCE_USER / R9_EVIDENCE_PASSPHRASE  fbcons mesh login: the user and
#                          vault passphrase (default glenda/glenda, the image's
#                          test-only vault, xtask/fixtures/desktop/mesh).
#   R9_EVIDENCE_LOGIN_DELAY  seconds from QMP up to typing the login (default 25).
#   R9_EVIDENCE_TIMEOUT    whole-run watchdog seconds per boot (default 1800).
#   R9_EVIDENCE_CMD_TIMEOUT  seconds per guest command (default 90).
#   R9_EVIDENCE_FOLLOW_WAIT  seconds for rio to follow `current` (default 4).
#   R9_EVIDENCE_SERIAL_EOL cr (default) | lf — line end typed after serial commands.
#   R9_EVIDENCE_NO_MOUSEX=1  H21 run without extended input: bootarg r9ev_nomousex=1
#                          makes r9ev provision refuse /dev/draw/mousex before rio
#                          starts; resolutions default to 1024x768; the traces are
#                          also decoded against legacy expectations and compared with
#   R9_EVIDENCE_COMPARE    (default target/gates/desktop-evidence/iter3/1024x768/mouse-traces.txt).
#   R9_EVIDENCE_NO_WHEEL=1   with R9_EVIDENCE_NO_MOUSEX=1 only: bootarg r9ev_nowheel=1 makes
#                          r9ev provision bind wheelstrip's /dev/mouse (8/16 stripped, 9P on a
#                          pipe) over /dev/mouse before rio, the design §7 kernel without wheel
#                          pulses; traces use the no-wheel expectations, wheel_check_* in meta.txt.
#                          Without it, the full run also switches to a wheel.enable=false
#                          generation and back (wheel_check_option_*).
#   R9_CPU_HOST_PORT / R9_R9CPU_HOST_PORT  default 1664 / 17119 (distinct from
#                          the stock venue's 1564 / 17019).
#
# usage: bash nix/gates/desktop-root-evidence.sh   (from the repo root,
#        inside `nix develop` for cargo, qemu, dtc, python3 and nix)

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
GATES="$R9_ROOT/nix/gates"
HELPER="$GATES/desktop-evidence-qmp.py"
REAL_QEMU="${R9_QEMU:-qemu-system-aarch64}"
HOST_DARWIN=0
if [ "$(uname -s)" = Darwin ]; then HOST_DARWIN=1; fi

err() { echo "desktop-root-evidence: error: $*" >&2; exit 1; }
log() { echo "== $*"; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_ROOT/gates/nix/desktop-a64.nix" ] || err "missing $R9_ROOT/gates/nix/desktop-a64.nix"
command -v python3 >/dev/null 2>&1 || err "python3 is required (QMP and serial helper)"
command -v nix >/dev/null 2>&1 || err "nix is required (r9-vm launcher plan)"
command -v fdtput >/dev/null 2>&1 || err "fdtput is required (DTB patch, dtc)"
command -v "$REAL_QEMU" >/dev/null 2>&1 || err "R9_QEMU=$REAL_QEMU: not executable"
REAL_QEMU=$(command -v "$REAL_QEMU")

R9_EVIDENCE_DISPLAY="${R9_EVIDENCE_DISPLAY:-$([ "$HOST_DARWIN" = 1 ] && echo 'cocoa,gl=off' || echo gtk)}"
[ "$R9_EVIDENCE_DISPLAY" != none ] \
	|| err "R9_EVIDENCE_DISPLAY=none selects the headless autologin venue, which is not desktop evidence; use R9_EVIDENCE_QEMU_DISPLAY=none for an unattended host"
RESOLUTIONS="${R9_EVIDENCE_RESOLUTIONS:-1024x768 1920x1080}"
EVIDENCE_CASE="${R9_EVIDENCE_CASE:-default}"
FULL_ALL="${R9_EVIDENCE_FULL_ALL:-1}"
case "$EVIDENCE_CASE" in
	default) ;;
	acme | samplumb | drawstress) RESOLUTIONS="${R9_EVIDENCE_RESOLUTIONS:-1024x768}" ;;
	*) err "R9_EVIDENCE_CASE: want default|acme|samplumb|drawstress" ;;
esac
LOGIN_USER="${R9_EVIDENCE_USER:-glenda}"
LOGIN_PASSPHRASE="${R9_EVIDENCE_PASSPHRASE:-glenda}"
LOGIN_DELAY="${R9_EVIDENCE_LOGIN_DELAY:-25}"
RUN_TIMEOUT="${R9_EVIDENCE_TIMEOUT:-1800}"
CMD_TIMEOUT="${R9_EVIDENCE_CMD_TIMEOUT:-90}"
FOLLOW_WAIT="${R9_EVIDENCE_FOLLOW_WAIT:-4}"
case "${R9_EVIDENCE_SERIAL_EOL:-cr}" in
	cr) EOL=$'\r' ;;
	lf) EOL=$'\n' ;;
	*) err "R9_EVIDENCE_SERIAL_EOL: want cr|lf" ;;
esac
NO_MOUSEX="${R9_EVIDENCE_NO_MOUSEX:-0}"
case "$NO_MOUSEX" in
	0) ;;
	1)
		RESOLUTIONS="${R9_EVIDENCE_RESOLUTIONS:-1024x768}"
		export R9_BOOTARGS="${R9_BOOTARGS:+$R9_BOOTARGS }r9ev_nomousex=1"
		COMPARE="${R9_EVIDENCE_COMPARE:-$R9_ROOT/target/gates/desktop-evidence/iter3/1024x768/mouse-traces.txt}"
		;;
	*) err "R9_EVIDENCE_NO_MOUSEX: want 0|1" ;;
esac
NO_WHEEL="${R9_EVIDENCE_NO_WHEEL:-0}"
case "$NO_WHEEL" in
	0) ;;
	1)
		[ "$NO_MOUSEX" = 1 ] || err "R9_EVIDENCE_NO_WHEEL=1 needs R9_EVIDENCE_NO_MOUSEX=1 (mousex carries the wheel otherwise)"
		export R9_BOOTARGS="${R9_BOOTARGS:+$R9_BOOTARGS }r9ev_nowheel=1"
		;;
	*) err "R9_EVIDENCE_NO_WHEEL: want 0|1" ;;
esac
# r9-rebuild's dev profile keeps debuginfo (37 MB ELF), over paqfs's 4 MiB per-file
# limit; strip it for this image until the crate sets `debug = 0` like rio.
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
export R9_CPU_HOST_PORT="${R9_CPU_HOST_PORT:-1664}"
export R9_R9CPU_HOST_PORT="${R9_R9CPU_HOST_PORT:-17119}"

case "${R9_EVIDENCE_QEMU_DISPLAY:-}" in
	*[!A-Za-z0-9,=._-]*) err "R9_EVIDENCE_QEMU_DISPLAY: unexpected characters" ;;
esac

sha256() {
	if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1
}

REV=$(git -C "$R9_ROOT" rev-parse --short=12 HEAD 2>/dev/null || echo unknown)
DIRTY=$(git -C "$R9_ROOT" status --porcelain 2>/dev/null | grep -q . && echo yes || echo no)
OUT="${R9_EVIDENCE_OUT:-$R9_ROOT/target/gates/t8-6/root-evidence/$(date -u +%Y%m%dT%H%M%SZ)-$REV}"
LOCK="$R9_ROOT/target/gates/t8-6/desktop-root-evidence.lock"

# --- one venue at a time -------------------------------------------------

mkdir -p "$R9_ROOT/target/gates/t8-6" "$OUT"
mkdir "$LOCK" 2>/dev/null \
	|| err "another desktop-root-evidence run holds $LOCK (remove it if that run is gone)"
if command -v pgrep >/dev/null 2>&1 && pgrep -f 'qemu.*/r9root\.' >/dev/null 2>&1; then
	rmdir "$LOCK"
	err "a qemu from a desktop-root-evidence run is already running"
fi

SOCKDIR=$(mktemp -d /tmp/r9root.XXXXXX)
BOOT_PID=
PUMP_PID=
WATCH_PID=
HTTP_PID=
SERVEDIR=
HTTP_PORT=
# shellcheck disable=SC2329  # invoked via trap
cleanup() {
	if command -v stop_boot >/dev/null 2>&1; then stop_boot || true; fi
	if [ -n "$HTTP_PID" ]; then kill "$HTTP_PID" 2>/dev/null || true; fi
	rm -rf "$SOCKDIR"
	rmdir "$LOCK" 2>/dev/null || true
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# --- the launcher plan, its image and the generated fixtures -------------

plan_overrides=(--set "venue.imageSizeMiB=${R9_EVIDENCE_IMAGE_SIZE_MIB:-8192}")
if [ -n "${R9_EVIDENCE_KERNEL_PKG:-}" ]; then
	plan_overrides+=(--set "venue.kernelPackage=$R9_EVIDENCE_KERNEL_PKG")
fi
if [ -n "${R9_EVIDENCE_INITRD:-}" ]; then
	plan_overrides+=(--set "venue.initrd=$R9_EVIDENCE_INITRD")
fi

r9_vm_print() {
	local dir=$1
	shift
	mkdir -p "$dir"
	(
		cd "$R9_ROOT" &&
			env -u R9_GPU_DEVICE -u R9_GPU_DISPLAY -u R9_XRES -u R9_YRES \
				-u R9_SMP -u R9_MEM -u R9_CPU -u R9_QEMU_ARGV -u R9_UEFI \
				-u R9_ISO_APPEND -u R9_REQUIRE \
				R9_ACCEL="${R9_EVIDENCE_ACCEL:-hvf}" \
				nix run .#r9-vm -- --print --run-dir "$dir" \
					${plan_overrides[@]+"${plan_overrides[@]}"} "$@" \
					gates/nix/desktop-a64.nix
	)
}

plan_field() {
	python3 -I - "$1" "$2" <<'PY'
import json, sys
value = json.load(open(sys.argv[1]))
for key in sys.argv[2].split("."):
    value = value[int(key)] if isinstance(value, list) else value[key]
print(value)
PY
}

LAUNCHER_BASE="$OUT/launcher-base"
log "composing launcher plan (r9-vm --print gates/nix/desktop-a64.nix)"
if ! r9_vm_print "$LAUNCHER_BASE" >"$OUT/launcher-base.log" 2>&1; then
	cat "$OUT/launcher-base.log" >&2 || true
	err "launcher plan failed (see $OUT/launcher-base.log)"
fi
[ -f "$LAUNCHER_BASE/plan.json" ] || err "launcher plan wrote no plan.json"

build_refs=()
while IFS= read -r name; do
	[ -z "$name" ] || build_refs+=(".#$name")
done < <(python3 -I - "$LAUNCHER_BASE/plan.json" <<'PY'
import json, sys
for name in json.load(open(sys.argv[1]))["build"]:
    print(name)
PY
)
if [ "${#build_refs[@]}" -gt 0 ]; then
	log "building the plan's supply: ${build_refs[*]}"
	built_supply=$(cd "$R9_ROOT" && nix build --no-link --print-out-paths "${build_refs[@]}") \
		|| err "the plan's supply did not build: ${build_refs[*]}"
	expected_supply=$(python3 -I - "$LAUNCHER_BASE/plan.json" <<'PY'
import json, sys
print("\n".join(json.load(open(sys.argv[1]))["buildPaths"]))
PY
)
	if [ "$(printf '%s\n' "$built_supply" | sort)" != "$(printf '%s\n' "$expected_supply" | sort)" ]; then
		err "the supply built is not the plan's (tree moved under the run?)"
	fi
fi

if [ -n "${R9_ROOT_IMAGE:-}" ]; then
	[ -f "$R9_ROOT_IMAGE" ] || err "R9_ROOT_IMAGE=$R9_ROOT_IMAGE: not a regular file"
else
	image_drv=$(plan_field "$LAUNCHER_BASE/plan.json" image.drv)
	image_out=$(plan_field "$LAUNCHER_BASE/plan.json" image.out)
	log "building the r9Image root disk ($image_drv)"
	built_image=$(cd "$R9_ROOT" && nix build --no-link --print-out-paths "${image_drv}^out") \
		|| err "the plan's root image did not build: $image_drv"
	[ "$built_image" = "$image_out" ] \
		|| err "the root image built is not the plan's (tree moved under the run?)"
	R9_ROOT_IMAGE="$image_out/root.img"
fi
[ -f "$R9_ROOT_IMAGE" ] || err "root image $R9_ROOT_IMAGE: not a regular file"
export R9_ROOT_IMAGE
log "root image: $R9_ROOT_IMAGE ($(wc -c <"$R9_ROOT_IMAGE" | tr -d ' ') bytes)"

CFGENC="$R9_ROOT/xtask/fixtures/desktop/evidence/cfgenc/Cargo.toml"
cargo run -q --manifest-path "$CFGENC" -- --check \
	|| err "evidence desktop.cfg cases are stale; run cargo run --manifest-path $CFGENC and commit"
LABEL="rio-side case, pointer written by rc"

# --- root-disk evidence fixtures, served over HTTP to the guest's webfs ---

if [ ! -s "$R9_ROOT/target/std/aarch64/mousetrace.elf" ]; then
	log "building mousetrace for aarch64"
	( cd "$R9_ROOT" && cargo xtask std --arch aarch64 --program mousetrace ) \
		|| err "mousetrace build failed"
fi

HTTP_PORT=$(python3 -I - <<'PY'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
)
SERVEDIR="$OUT/served"
mkdir -p "$SERVEDIR/config" "$SERVEDIR/cfg" "$SERVEDIR/font"

python3 -I - "$R9_ROOT" "$SERVEDIR" "$HTTP_PORT" <<'PY'
import pathlib, sys
root = pathlib.Path(sys.argv[1])
served = pathlib.Path(sys.argv[2])
port = sys.argv[3]
ev = root / "xtask/fixtures/desktop/evidence"

src = (ev / "r9ev").read_text()
src = src.replace("\nlib=/lib/r9ev\n", "\nlib=/tmp/r9ev/lib\n")
old_point = "fn ev_point {\n\techo $1 >$cfg/current\n"
new_point = "fn ev_point {\n\tcu rm -f $cfg/current\n\techo $1 >$cfg/current\n"
assert src.count(old_point) == 1, "r9ev ev_point pattern"
src = src.replace(old_point, new_point)
old_stage = "\t\tcu mkdir -p $cfg/generations/$2/svc\n\t\tcat $lib/cfg/$1.cfg >$cfg/generations/$2/svc/desktop.cfg\n"
new_stage = "\t\tcu mkdir -p $cfg/generations/$2/svc\n\t\tcu rm -f $cfg/generations/$2/svc/desktop.cfg\n\t\tcat $lib/cfg/$1.cfg >$cfg/generations/$2/svc/desktop.cfg\n"
assert src.count(old_stage) == 1, "r9ev ev_stage pattern"
src = src.replace(old_stage, new_stage)
old_asset = "\tcu mkdir -p $cfg/assets\n\tcat /lib/wall/test-shore.png >$cfg/assets/late-wall.png\n"
new_asset = "\tcu mkdir -p $cfg/assets\n\tcu rm -f $cfg/assets/late-wall.png\n\tcat /lib/wallpaper/test-shore.png >$cfg/assets/late-wall.png\n"
assert src.count(old_asset) == 1, "r9ev ev_putasset pattern"
src = src.replace(old_asset, new_asset)
extra = '''
# T8.6/T8.7 root-disk checks: program names, D-29 source trees and generation
# binds, hostowner, and the §7 gap-2 writes as met on the launch-base root.
fn ev_rootinfo {
	echo '--- hostowner'
	cat '#c/hostowner'
	echo '--- user'
	echo $user
	echo '--- init'
	ls -l /arm64/init
	echo '--- bin'
	ls /bin
	echo '--- bin_aux'
	ls /bin/aux
	echo '--- bin_ip'
	ls /bin/ip
	echo '--- font'
	ls /lib/font
	echo '--- font_bit'
	ls /lib/font/bit
	echo '--- font_ttf'
	ls /lib/font/ttf
	echo '--- wallpaper'
	ls /lib/wallpaper
	echo '--- boot'
	ls /boot
	echo '--- generations'
	ls /cfg/r9/generations
	echo '--- current'
	cat /cfg/r9/current
	cur=`{cat /cfg/r9/current}
	echo '--- gen_font'
	ls /cfg/r9/generations/$cur/lib/font
	echo '--- gen_font_bit'
	ls /cfg/r9/generations/$cur/lib/font/bit
	echo '--- gen_font_ttf'
	ls /cfg/r9/generations/$cur/lib/font/ttf
	echo '--- gen_wallpaper'
	ls /cfg/r9/generations/$cur/lib/wallpaper
	echo '--- namespace_extra'
	cat /cfg/r9/generations/$cur/svc/namespace.extra
}

fn ev_gap2 {
	f=/cfg/r9/gap2-probe
	cu rm -f $f
	echo one >$f
	echo 'gap2_create_status='$status 'content='^`{cat $f}
	rc -c 'echo two >/cfg/r9/gap2-probe' >/tmp/gap2-overwrite.log >[2=1]
	echo 'gap2_overwrite_status='$status 'content='^`{cat $f}
	cat /tmp/gap2-overwrite.log
	echo '--- env_ls'
	ls -l /env
	echo '--- net_ls'
	ls -l /net
	echo '--- ns'
	cu ns
	echo '--- env_read'
	for(v in init cputype objtype service){
		if(cu test -s /env/$v){
			echo 'env_'$v'='^`{cat /env/$v}
		}
	}
	# The bootstrap rc ran before init's newns: its variables are files in
	# the root disk's own /env, hidden by newns's bind of #e over /env.
	# Unmount /env to read the root directory, then restore the #e bind.
	echo '--- root_env_ls'
	rc -c 'coreutils unmount /env' >/tmp/gap2-unmount.log >[2=1]
	echo 'env_unmount_status='$status
	cat /tmp/gap2-unmount.log
	ls -l /env
	echo '--- root_env_read'
	for(v in init config bin path home){
		if(cu test -s /env/$v){
			echo 'root_env_file='$v
			cu xd -c /env/$v
		}
	}
	/bin/bind -c '#e' /env
	echo 'env_rebind_status='$status
	echo '--- root_net_ls'
	if(cu test -d /net){
		echo 'net_dir=present'
	}
	echo '--- net_read'
	if(cu test -d /net){
		echo 'net_dir=present'
	}
	echo '--- gap2_end'
}

fn ev_dropfb {
	for(g in $*){
		cu rm -rf /cfg/r9/generations/$g
		echo 'dropped='$g 'status='$status
	}
}

fn ev_gap2rm {
	f=/cfg/r9/gap2-block
	cu rm -f $f
	echo 'gap2rm='$status
}

fn ev_gap2write {
	f=/cfg/r9/gap2-block
	echo hello >$f
	echo 'gap2write_status='$status 'content='^`{cat $f}
	ls -l $f
}
'''
marker = "\nif(~ $#* 0 1){\n"
assert src.count(marker) == 1, "r9ev dispatch marker"
src = src.replace(marker, extra + marker)
old_list = "provision probe ps gens stage point putasset useconfig rebuild mvcheck offset cat reader dumpreader snarf clock nomousex nowheel wins acmeexec acmestdio plumbinfo plumbrules plumbedit plumblocal samprep samfile samplumb samplumbed samkill drawstress"
assert src.count(old_list) == 1, "r9ev command whitelist"
src = src.replace(old_list, old_list + " rootinfo gap2 gap2rm gap2write dropfb")
old_mouse = "\tmousetrace /dev/mouse >$ev/mouse.trace >[2]$ev/mouse.err\n"
new_mouse = "\t/tmp/r9ev/bin/mousetrace /dev/mouse >$ev/mouse.trace >[2]$ev/mouse.err\n"
assert src.count(old_mouse) == 1, "r9ev mousetrace pattern"
src = src.replace(old_mouse, new_mouse)
(served / "r9ev").write_text(src)
(served / "r9evacme").write_text((ev / "r9evacme").read_text())
for name in ("r9test.font", "r9test.0020"):
    (served / "font" / name).write_bytes((ev / "font" / name).read_bytes())
for name in ("corrupt.cfg", "missing-wall.cfg", "plan9font.cfg", "missing-font.cfg"):
    text = (ev / "cfg" / name).read_bytes()
    text = text.replace(b"/lib/wall/test-check.tga", b"/lib/wallpaper/test-check.tga")
    text = text.replace(b"/lib/font/r9test/r9test.font", b"/tmp/r9ev/lib/font/r9test.font")
    text = text.replace(b"/lib/font/r9test/missing.font", b"/tmp/r9ev/lib/font/missing.font")
    (served / "cfg" / name).write_bytes(text)

base = "{ config, lib, pkgs, ... }:\n{\n  imports = [ /cfg/r9/configuration.nix ];\n"
example_body = '''  services.desktop = {
    background = { image = "/lib/wallpaper/test-shore.png"; fit = "fill"; color = "#18252D"; };
    theme = {
      preset = "dark";
      borderWidth = 3;
      colors = { focusBorder = "#65D9BF"; cursor = "#FFCA68"; windowBgUnfocused = "#232830F0"; };
    };
    effects = {
      dropShadow = { enable = true; offsetX = -3; offsetY = 6; radius = 10; spread = 1;
                     color = "#051020CC"; opacity = 40; };
      windowOpacity = { focused = 100; unfocused = 85; };
    };
    shell.font = { source = "builtin"; family = "mono"; scale = 2; lineSpacing = 3; padding = 8; };
    input = {
      mouse.bindings = [ "ctrl+right=button2" "alt+left=button3" "shift+right=cut"
                         "meta+left=paste" "left+right=middle" "ctrl+alt+middle=button1" ];
      scroll = { linesPerStep = 5; invert = true; followsPointer = false; };
    };
  };
'''
apply_body = (example_body
    .replace('borderWidth = 3;', 'borderWidth = 6;')
    .replace('focusBorder = "#65D9BF";', 'focusBorder = "#FF6A3D";'))
(served / "config" / "example.nix").write_text(base + example_body + "}\n")
(served / "config" / "example-apply.nix").write_text(base + apply_body + "}\n")
(served / "config" / "nowheel.nix").write_text(
    base + "  services.desktop.input.scroll.wheel.enable = false;\n}\n")
(served / "config" / "plan9font.nix").write_text(base + '''  services.desktop = {
    background = { image = "/lib/wallpaper/test-check.tga"; fit = "tile"; color = "#334455"; };
    theme.preset = "light";
    shell.font = { source = "plan9"; family = "mono"; path = "/tmp/r9ev/lib/font/r9test.font"; size = 18; antialias = true; };
  };
}
''')

files = [
    ("r9ev", "/tmp/r9ev/bin/r9ev", "0755"),
    ("r9evacme", "/tmp/r9ev/bin/r9evacme", "0755"),
    ("r9ev-mousetrace", "/tmp/r9ev/bin/mousetrace", "0755"),
    ("config/example.nix", "/tmp/r9ev/lib/config/example.nix", "0644"),
    ("config/example-apply.nix", "/tmp/r9ev/lib/config/example-apply.nix", "0644"),
    ("config/nowheel.nix", "/tmp/r9ev/lib/config/nowheel.nix", "0644"),
    ("config/plan9font.nix", "/tmp/r9ev/lib/config/plan9font.nix", "0644"),
    ("cfg/corrupt.cfg", "/tmp/r9ev/lib/cfg/corrupt.cfg", "0644"),
    ("cfg/missing-wall.cfg", "/tmp/r9ev/lib/cfg/missing-wall.cfg", "0644"),
    ("cfg/plan9font.cfg", "/tmp/r9ev/lib/cfg/plan9font.cfg", "0644"),
    ("cfg/missing-font.cfg", "/tmp/r9ev/lib/cfg/missing-font.cfg", "0644"),
    ("font/r9test.font", "/tmp/r9ev/lib/font/r9test.font", "0644"),
    ("font/r9test.0020", "/tmp/r9ev/lib/font/r9test.0020", "0644"),
]
boot = """#!/bin/rc
fn cu { coreutils $* }
cu mkdir -p /tmp/r9ev/bin /tmp/r9ev/lib/config /tmp/r9ev/lib/cfg /tmp/r9ev/lib/font
fn fetch {
\tcu rm -f $2
\tif(! nettools hget -o $2 http://10.0.2.2:%s/$1)
\t\techo ROOTEV-FETCH-FAIL $1 >'#c/cons'
}
""" % port
for served_name, guest_path, _ in files:
    boot += "\tfetch %s %s\n" % (served_name, guest_path)
boot += """\tcu chmod 755 /tmp/r9ev/bin/r9ev /tmp/r9ev/bin/r9evacme /tmp/r9ev/bin/mousetrace
ho=`{cat '#c/hostowner'}
echo 'ROOTEV-HOSTOWNER='$ho >'#c/cons'
echo 'ROOTEV-USER='$user >'#c/cons'
echo ROOTEV-BOOT-DONE >'#c/cons'
"""
(served / "bootstrap.sh").write_text(boot)
PY
cp "$R9_ROOT/target/std/aarch64/mousetrace.elf" "$SERVEDIR/r9ev-mousetrace"
chmod 0755 "$SERVEDIR" "$SERVEDIR/config" "$SERVEDIR/cfg" "$SERVEDIR/font"
find "$SERVEDIR" -type f -exec chmod 0644 {} +

python3 -m http.server "$HTTP_PORT" --bind 127.0.0.1 --directory "$SERVEDIR" \
	>"$OUT/http.log" 2>&1 &
HTTP_PID=$!
python3 -I - "$HTTP_PORT" <<'PY' || err "HTTP fixture server did not start on port $HTTP_PORT"
import socket, sys, time
port = int(sys.argv[1])
for _ in range(50):
    try:
        s = socket.create_connection(("127.0.0.1", port), timeout=0.2)
        s.close()
        sys.exit(0)
    except OSError:
        time.sleep(0.1)
sys.exit(1)
PY
log "fixture HTTP server: 127.0.0.1:$HTTP_PORT (guest sees 10.0.2.2:$HTTP_PORT), served $SERVEDIR"

# --- per-boot plumbing ---------------------------------------------------

# The boot script gets this wrapper as R9_QEMU: it swaps the serial backend for a
# socket the helper pumps, adds the QMP socket, and applies the display override.
write_wrapper() {
	local wrapper=$1 serial=$2 qmp=$3 argv_log=$4 plan_argv=$5
	local display=
	if [ -n "${R9_EVIDENCE_QEMU_DISPLAY:-}" ]; then display=$R9_EVIDENCE_QEMU_DISPLAY; fi
	python3 -I - "$wrapper" "$REAL_QEMU" "$serial" "$qmp" "$display" "$argv_log" "$plan_argv" <<'PY'
import pathlib, shlex, sys
wrapper, real, serial, qmp, display, argv_log, plan_argv = sys.argv[1:]
raw = pathlib.Path(plan_argv).read_text().splitlines()
if not raw:
    raise SystemExit("write_wrapper: empty qemu.argv")
args = [real]
i = 1
seen_display = False
while i < len(raw):
    arg = raw[i]
    if arg in ("-display", "-serial", "-qmp"):
        if i + 1 >= len(raw):
            raise SystemExit(f"write_wrapper: {arg} without a value")
        val = raw[i + 1]
        i += 2
        if arg == "-display":
            seen_display = True
            args += ["-display", display or val]
        elif arg == "-qmp":
            args += ["-qmp", f"unix:{qmp},server=on,wait=off"]
        else:
            args += ["-chardev", f"socket,id=r9evser,path={serial},server=on,wait=off",
                     "-serial", "chardev:r9evser"]
        continue
    args.append(arg)
    i += 1
if display and not seen_display:
    args += ["-display", display]
quoted = " ".join(shlex.quote(a) for a in args)
script = "#!/usr/bin/env bash\nset -euo pipefail\n"
script += f"printf '%q ' {quoted} > {shlex.quote(argv_log)}\n"
script += "echo\n"
script += f"exec {quoted}\n"
pathlib.Path(wrapper).write_text(script)
PY
	chmod +x "$wrapper"
}

wait_for_socket() {
	local path=$1 limit=$2 waited=0
	while [ ! -S "$path" ]; do
		kill -0 "$BOOT_PID" 2>/dev/null || return 1
		[ "$waited" -lt "$((limit * 10))" ] || return 1
		sleep 0.1
		waited=$((waited + 1))
	done
}

qmp() { python3 -I "$HELPER" "$1" "$QMP" "${@:2}"; }

stop_boot() {
	if [ -n "$BOOT_PID" ] && kill -0 "$BOOT_PID" 2>/dev/null; then
		# T8.6: hard reboot — kill QEMU outright, never QMP quit.
		local child
		for child in $(pgrep -P "$BOOT_PID" 2>/dev/null || true); do
			kill -KILL "$child" 2>/dev/null || true
		done
		kill -KILL "$BOOT_PID" 2>/dev/null || true
		wait "$BOOT_PID" 2>/dev/null || true
		sleep 0.3
		# Sweep any qemu grandchild still carrying this boot's socket path.
		pkill -KILL -f "qemu.*$SOCKDIR/serial-" 2>/dev/null || true
	fi
	if [ -n "$WATCH_PID" ]; then
		pkill -P "$WATCH_PID" 2>/dev/null || true
		kill "$WATCH_PID" 2>/dev/null || true
	fi
	if [ -n "$PUMP_PID" ]; then kill "$PUMP_PID" 2>/dev/null || true; fi
	BOOT_PID=''
	PUMP_PID=''
	WATCH_PID=''
}

# --- guest interaction ---------------------------------------------------

SEQ=0
BOOT_INDEX=0
meta() { printf '%s=%s\n' "$1" "$2" >>"$RUN/meta.txt"; }
meta_get() { sed -n "s/^$1=//p" "$RUN/meta.txt" | tail -1; }

send_line() {
	kill -0 "$PUMP_PID" 2>/dev/null || { echo "serial pump gone; not sent: $1" >>"$RUN/commands.txt"; return 1; }
	# Ctrl-E then Ctrl-U empties rio's input line first (a paste may have left text).
	printf '\005\025%s%s' "$1" "$EOL" >"$FIFO"
}

wait_serial() {
	local pattern=$1 limit=$2 waited=0
	while ! grep -a -q -- "$pattern" "$SERIAL_LOG" 2>/dev/null; do
		kill -0 "$BOOT_PID" 2>/dev/null || return 1
		[ "$waited" -lt "$((limit * 2))" ] || return 1
		sleep 0.5
		waited=$((waited + 1))
	done
}

# Wait for the activation verdict, stopping early on the README §2 failures
# (a FAIL line, a panic/fault, or a 9P server error).  Returns 2 on a failure
# marker, 1 on QEMU exit/timeout.
wait_ready_or_fail() {
	local pattern=$1 limit=$2 waited=0 clean
	while :; do
		clean=$(tr -d '\r' <"$SERIAL_LOG" 2>/dev/null || true)
		if echo "$clean" | grep -q -- "$pattern"; then return 0; fi
		if echo "$clean" | grep -Eq 'r9-system: FAIL|KERNEL PANIC|panicked at|DOUBLE FAULT|GENERAL PROTECTION|user fault|sync exception from EL1|Unhandled interrupt|unhandled IRQ|devmnt: server error'; then
			return 2
		fi
		kill -0 "$BOOT_PID" 2>/dev/null || return 1
		[ "$waited" -lt "$((limit * 2))" ] || return 1
		sleep 0.5
		waited=$((waited + 1))
	done
}

# Differing pixels inside (x0,y0)-(x1,y1) between two shots.
region_same_in() {
	local a b
	a=$(shot_file "$1")
	b=$(shot_file "$2")
	[ -n "$a" ] && [ -n "$b" ] || { echo missing; return; }
	python3 -I "$HELPER" diff-in "$a" "$b" "$3" "$4" "$5" "$6" 2>/dev/null || echo error
}

# Extract one framed guest reply into guest/<tag>-<cmd>.txt; echo its status.
extract() {
	local tag=$1 file=$2
	tr -d '\r' <"$SERIAL_LOG" | awk -v t="$tag" '
		$1 == "R9EV-BEGIN" && $2 == t { on = 1 }
		on { print }
		$1 == "R9EV-END" && $2 == t { exit }' >"$file"
	sed -n "s/^R9EV-END $tag status=//p" "$file" | tail -1
}

# ev <cmd> [args]: type `/tmp/r9ev/bin/r9ev <tag> <cmd> args` into the focused window (the shell).
ev() {
	SEQ=$((SEQ + 1))
	local tag
	tag=$(printf 'e%03d' "$SEQ")
	local file="$RUN/guest/$tag-$1.txt"
	send_line "/tmp/r9ev/bin/r9ev $tag $*" || true
	if ! wait_serial "R9EV-BEGIN $tag " 20; then
		echo "$tag $* status=NO-BEGIN-RETRIED" >>"$RUN/commands.txt"
		SEQ=$((SEQ + 1))
		tag=$(printf 'e%03d' "$SEQ")
		file="$RUN/guest/$tag-$1.txt"
		send_line "/tmp/r9ev/bin/r9ev $tag $*" || true
	fi
	if ! wait_serial "R9EV-END $tag " "$CMD_TIMEOUT"; then
		extract "$tag" "$file" >/dev/null
		echo "$tag $* status=TIMEOUT" >>"$RUN/commands.txt"
		LAST_STATUS=TIMEOUT
		LAST_FILE=$file
		return 0
	fi
	LAST_STATUS=$(extract "$tag" "$file")
	LAST_FILE=$file
	echo "$tag $* status=$LAST_STATUS" >>"$RUN/commands.txt"
}

# Start a command that never ends (the mouse reader): wait only for its BEGIN frame.
ev_bg() {
	SEQ=$((SEQ + 1))
	local tag
	tag=$(printf 'e%03d' "$SEQ")
	send_line "/tmp/r9ev/bin/r9ev $tag $*" || true
	if wait_serial "R9EV-BEGIN $tag " "$CMD_TIMEOUT"; then
		echo "$tag $* status=started" >>"$RUN/commands.txt"
	else
		echo "$tag $* status=NOT-STARTED" >>"$RUN/commands.txt"
	fi
}

STATE=other
probe_state() { STATE=$(qmp login-state 2>/dev/null || echo other); }

wait_state() {
	local want=$1 limit=$2 waited=0
	while :; do
		kill -0 "$BOOT_PID" 2>/dev/null || return 1
		probe_state
		[ "$STATE" = "$want" ] && return 0
		[ "$waited" -lt "$limit" ] || return 1
		sleep 1
		waited=$((waited + 1))
	done
}

wait_state_change() {
	local from=$1 limit=$2 waited=0
	while :; do
		kill -0 "$BOOT_PID" 2>/dev/null || return 1
		probe_state
		[ "$STATE" != "$from" ] && [ "$STATE" != fbcons ] && return 0
		[ "$waited" -lt "$limit" ] || return 1
		sleep 1
		waited=$((waited + 1))
	done
}

SHOTS=0
shot() {
	SHOTS=$((SHOTS + 1))
	local name
	name=$(printf '%02d-%s' "$SHOTS" "$1")
	local file="$RUN/shots/$name.png"
	if qmp screendump "$file" >/dev/null 2>"$RUN/shots/$name.err"; then
		rm -f "$RUN/shots/$name.err"
		[ -f "$file" ] || file="$file.ppm"
		echo "$name $(sha256 "$file")" >>"$RUN/shots.txt"
	else
		echo "$name FAILED" >>"$RUN/shots.txt"
	fi
}

shot_hash() { awk -v n="$1" '$1 ~ "^[0-9]+-" n "$" { h = $2 } END { print h }' "$RUN/shots.txt"; }

input() { qmp input "$XRES" "$YRES" "$@"; }

# rb <args>: the real guest r9-rebuild (r9ev rebuild); rb_out is its result lines.
rb() { ev rebuild "$@"; }
rb_out() {
	grep -a -E '^(OK |Staged |Installed |Rolled back |APPLIED |STATUS |desktop: |r9-rebuild|current=)' "$LAST_FILE" \
		| tr '\n' ';' | sed 's/;$//'
}
rb_gen() { sed -n 's/^OK gen=\(gen-[0-9]*\).*/\1/p' "$LAST_FILE" | head -1; }
rb_current() { sed -n 's/^current=//p' "$LAST_FILE" | tail -1; }

# activate <gen>: r9-rebuild rollback --to <gen>; rc writes `current` only if that fails.
activate() {
	rb rollback --to "$1"
	if [ "$LAST_STATUS" = ok ]; then
		meta "activate_$1" "r9-rebuild: $(rb_out)"
	else
		meta "activate_$1" "r9-rebuild failed ($(rb_out)); rc pointer fallback"
		ev point "$1"
	fi
}

# rio and rc PIDs from a framed `ps` reply.
pids_of() {
	awk -F'[ =]+' '$1 == "self" { self = $2 } $NF ~ /^(rio|rc)$/ && $2 != self { print $NF, $2 }' "$1" | sort
}

# Every process but this r9ev and the ps it ran, as `name pid`.
procs_of() {
	awk -F'[ =]+' '$1 == "self" { self = $2 } NF >= 7 && $2 ~ /^[0-9]+$/ && $2 != self && $NF != "coreutils" { print $NF, $2 }' "$1" | sort
}

record_pids() {
	ev ps
	cp "$LAST_FILE" "$RUN/pids-$1.ps"
	pids_of "$LAST_FILE" >"$RUN/pids-$1.txt"
	procs_of "$LAST_FILE" >"$RUN/procs-$1.txt"
}

# Processes that appeared (+) or went (-) between two record_pids points.
procs_delta() {
	local d
	d=$(comm -3 "$RUN/procs-$1.txt" "$RUN/procs-$2.txt" | sed 's/^\t/+/; s/^\([^+]\)/-\1/' | tr '\n' ' ')
	echo "${d:-none}"
}

compare_pids() {
	if [ -s "$RUN/pids-$1.txt" ] && cmp -s "$RUN/pids-$1.txt" "$RUN/pids-$2.txt"; then
		meta "pids_${1}_vs_${2}" same
	else
		meta "pids_${1}_vs_${2}" "differs-or-missing"
	fi
}

# rio's desktop menu opens at its press point: New, Resize, Move, Delete, Hide,
# Reload, 22 px rows below a 2 px inset. (20,40) is desktop at both resolutions.
MENU_X=20
MENU_Y=40
menu_pick() {
	local row=$1
	input "mv:$MENU_X,$MENU_Y" sl:150 bd:right sl:250 "mv:$((MENU_X + 20)),$((MENU_Y + 2 + row * 22 + 11))" \
		sl:200 bu:right sl:300
}

# New, then a B3 sweep from (x0,y0) to (x1,y1); the new window is focused.
new_window() {
	menu_pick 0
	input "mv:$1,$2" sl:150 bd:right sl:150 "mv:$3,$4" sl:150 bu:right sl:1500
}

# One desktop pixel away from windows, as `R G B`, recorded beside a shot.
px_meta() { meta "px_$1" "$(qmp pixel "$2" "$3" 2>/dev/null || echo unknown)"; }

# stage <case> <gen> then point <gen>, wait for rio's 1 s poll, shoot.
switch_to() {
	local case=$1 gen=$2
	ev stage "$case" "$gen"
	meta "stage_${case}" "$LAST_STATUS $gen ($LABEL)"
	ev point "$gen"
	meta "point_${case}" "$LAST_STATUS"
	sleep "$FOLLOW_WAIT"
	shot "$3"
	px_meta "$3" 8 $((YRES - 8))
}

same_pixels() { [ "$(shot_hash "$1")" = "$(shot_hash "$2")" ] && echo identical || echo differ; }

# Differing pixels between two shots outside the shell's text interior (its
# transcript grows with every typed command); borders, desktop and the other
# windows are compared. 0 = identical outside that rectangle.
shot_file() { ls "$RUN/shots/"[0-9][0-9]-"$1".png 2>/dev/null | tail -1; }
region_diff() {
	local a b
	a=$(shot_file "$1")
	b=$(shot_file "$2")
	[ -n "$a" ] && [ -n "$b" ] || { echo missing; return; }
	python3 -I "$HELPER" diff "$a" "$b" $((SX0 + 5)) $((SY0 + 5)) $((SX1 - 5)) $((SY1 - 5)) 2>/dev/null || echo error
}

# --- one boot -------------------------------------------------------------

next_block() {
	python3 -I - "$1" <<'PY'
import struct, sys
with open(sys.argv[1], "rb") as f:
    header = f.read(128)
print(struct.unpack_from("<Q", header, 88)[0])
PY
}

boot() {
	local res=$1 full=$2
	XRES=${res%%x*}
	YRES=${res##*x}
	RUN="$OUT/$res"
	SHOTS=0
	mkdir -p "$RUN/guest" "$RUN/shots"
	: >"$RUN/meta.txt"
	: >"$RUN/commands.txt"
	SERIAL_SOCK="$SOCKDIR/serial-$res.sock"
	FIFO="$SOCKDIR/serial-$res.in"
	SERIAL_LOG="$RUN/serial.log"
	: >"$SERIAL_LOG"
	rm -f "$FIFO"
	mkfifo "$FIFO"
	local launcher_dir="$RUN/launcher"
	mkdir -p "$launcher_dir"
	QMP="$SOCKDIR/qmp-$res.sock"

	BOOT_INDEX=$((BOOT_INDEX + 1))
	if [ "$EVIDENCE_CASE" = default ]; then
		if [ -z "${PERSIST_DISK:-}" ]; then
			PERSIST_DISK="$OUT/root.img"
			cp "$R9_ROOT_IMAGE" "$PERSIST_DISK"
			chmod u+w "$PERSIST_DISK"
			DISK_FRESH=1
		else
			DISK_FRESH=0
		fi
		DISK_IMG="$PERSIST_DISK"
	else
		DISK_IMG="$RUN/root.img"
		cp "$R9_ROOT_IMAGE" "$DISK_IMG"
		chmod u+w "$DISK_IMG"
		DISK_FRESH=1
	fi
	FB_BASE=$((1000 + BOOT_INDEX * 10))

	meta revision "$REV"
	meta dirty "$DIRTY"
	meta branch "$(git -C "$R9_ROOT" rev-parse --abbrev-ref HEAD 2>/dev/null || echo unknown)"
	meta arch aarch64
	meta image "r9Image desktop-a64 (imageBootstrap=true)"
	meta desktop_configuration gates/nix/desktop-a64.nix
	meta root_image "$R9_ROOT_IMAGE"
	meta root_image_sha256 "$(sha256 "$R9_ROOT_IMAGE")"
	meta disk "$DISK_IMG"
	meta disk_fresh "$DISK_FRESH"
	meta boot_index "$BOOT_INDEX"
	meta hard_reboot "$([ "$DISK_FRESH" = 1 ] && echo no || echo yes)"
	meta resolution "$res"
	meta display "$R9_EVIDENCE_DISPLAY"
	meta qemu_display_override "${R9_EVIDENCE_QEMU_DISPLAY:-(not set)}"
	meta input_devices "virtio-keyboard-pci virtio-tablet-pci"
	meta login "fbcons user=$LOGIN_USER"
	meta qemu "$("$REAL_QEMU" --version | head -1)"

	local extra_params_json
	extra_params_json=$(python3 -I - "$XRES" "$YRES" "${R9_BOOTARGS:-}" <<'PY'
import json, sys
xres, yres, raw = sys.argv[1], sys.argv[2], sys.argv[3] if len(sys.argv) > 3 else ""
params = [f"gpu_res={xres}x{yres}", "desktop_autologin=0"]
for tok in raw.split():
    if tok.startswith("gpu_res=") or tok.startswith("desktop_autologin="):
        continue
    if "=" not in tok or tok.startswith("="):
        raise SystemExit(f"bootarg {tok!r} has no key=value form")
    params.append(tok)
print(json.dumps(params))
PY
) || err "invalid R9_BOOTARGS extra kernel parameters"

	log "boot $res: composing launcher plan (r9-vm --print gates/nix/desktop-a64.nix)"
	if ! r9_vm_print "$launcher_dir" \
		--set "venue.display=$R9_EVIDENCE_DISPLAY" \
		--set "venue.gpuXres=$XRES" \
		--set "venue.gpuYres=$YRES" \
		--set "venue.kernelParams=$extra_params_json" \
		>"$RUN/launcher-plan.log" 2>&1; then
		cat "$RUN/launcher-plan.log" >&2 || true
		meta outcome "launcher-plan-failed (see launcher-plan.log)"
		return 1
	fi
	local argv_file="$launcher_dir/qemu.argv"
	local bootargs_file="$launcher_dir/bootargs"
	local kernel initrd dtb_src
	kernel=$(plan_field "$launcher_dir/plan.json" artifact.kernel)
	initrd=$(plan_field "$launcher_dir/plan.json" artifact.initrd)
	dtb_src=$(plan_field "$launcher_dir/plan.json" artifact.dtbSource)
	[ -f "$kernel" ] || err "plan kernel $kernel: not a file"
	[ -f "$initrd" ] || err "plan initrd $initrd: not a file"
	[ -f "$dtb_src" ] || err "plan DTB $dtb_src: not a file"

	local dtb="$launcher_dir/virt-patched.dtb"
	cp "$dtb_src" "$dtb"
	chmod u+w "$dtb"
	local size start end hi lo
	size=$(wc -c <"$initrd" | tr -d ' ')
	start=$((0x48000000))
	end=$((start + size))
	hi=$(printf '0x%x' $((start >> 32)))
	lo=$(printf '0x%x' $((start & 0xffffffff)))
	fdtput -t x "$dtb" /chosen linux,initrd-start "$hi" "$lo" \
		|| err "fdtput linux,initrd-start failed"
	hi=$(printf '0x%x' $((end >> 32)))
	lo=$(printf '0x%x' $((end & 0xffffffff)))
	fdtput -t x "$dtb" /chosen linux,initrd-end "$hi" "$lo" \
		|| err "fdtput linux,initrd-end failed"
	fdtput -t s "$dtb" /chosen bootargs "$(cat "$bootargs_file")" \
		|| err "fdtput bootargs failed"

	local abs_disk
	abs_disk=$(cd "$(dirname "$DISK_IMG")" && pwd)/$(basename "$DISK_IMG")
	ln -sfn "$abs_disk" "$launcher_dir/root.img"

	local wrapper="$SOCKDIR/qemu-$res"
	write_wrapper "$wrapper" "$SERIAL_SOCK" "$QMP" "$RUN/qemu-argv.txt" "$argv_file"

	local shape_line
	shape_line=$(python3 -I - "$argv_file" <<'PY'
import sys
argv = open(sys.argv[1]).read().splitlines()
def val(flag):
    return argv[argv.index(flag) + 1] if flag in argv else "?"
print(f"{val('-M')} accel={val('-accel')} cpu={val('-cpu')} smp={val('-smp')} mem={val('-m')}")
PY
)
	meta launcher_plan "$launcher_dir/plan.json"
	meta bootargs "$(cat "$bootargs_file")"
	meta kernel_path "$kernel"
	meta initrd "$initrd"
	meta initrd_sha256 "$(sha256 "$initrd")"
	meta qemu_shape "$shape_line"
	meta cargo_profile_dev_debug "$CARGO_PROFILE_DEV_DEBUG"
	meta started_utc "$(date -u +%Y-%m-%dT%H:%M:%SZ)"

	log "boot $res: launching launcher venue (fresh=$DISK_FRESH, log $RUN/boot.log)"
	: >"$RUN/boot.log"
	printf '== launcher plan: %s\n== shape: %s\n' "$launcher_dir/plan.json" "$shape_line" >"$RUN/boot.log"
	# Connect the serial pump before QEMU can emit its first kernel lines.
	python3 -I "$HELPER" serial-pump "$SERIAL_SOCK" "$SERIAL_LOG" "$FIFO" &
	PUMP_PID=$!
	"$wrapper" >>"$RUN/boot.log" 2>&1 </dev/null &
	BOOT_PID=$!
	(
		sleep "$RUN_TIMEOUT"
		echo "watchdog: $RUN_TIMEOUT s elapsed" >>"$RUN/boot.log"
		pkill -TERM -P "$BOOT_PID" 2>/dev/null
		kill -TERM "$BOOT_PID" 2>/dev/null
	) &
	WATCH_PID=$!

	if ! wait_for_socket "$QMP" "$RUN_TIMEOUT"; then
		meta outcome "qemu-never-started (see boot.log)"
		stop_boot
		return 1
	fi
	# qemu-argv.txt is what the wrapper ran.
	meta qemu_display_effective "$(grep -o -- '-display [^ ]*' "$RUN/qemu-argv.txt" | head -1 | cut -d' ' -f2)"
	meta serial_effective "$(grep -o -- '-serial [^ ]*' "$RUN/qemu-argv.txt" | head -1 | cut -d' ' -f2)"

	log "boot $res: waiting for r9-system: ready gen-0001"
	READY_RC=0
	wait_ready_or_fail 'r9-system: ready gen-0001' "${R9_ROOT_EVIDENCE_READY_WAIT:-600}" || READY_RC=$?
	if [ "$READY_RC" != 0 ]; then
		shot no-ready-screen
		meta outcome "r9-system-ready-not-observed(rc=$READY_RC) (see serial.log)"
		meta ready_failure_line "$(tr -d '\r' <"$SERIAL_LOG" | grep -E 'r9-system: FAIL|generation I/O|devmnt: server error|KERNEL PANIC|panicked at' | tail -1)"
		stop_boot
		return 1
	fi
	local serial_clean="$RUN/serial-ready.txt"
	tr -d '\r' <"$SERIAL_LOG" >"$serial_clean"
	local gpu_ok audio_ok kbd_ok tablet_ok scanout_ok fatal installs
	gpu_ok=$(grep -c '^gpu: boot check PASS$' "$serial_clean" || true)
	audio_ok=$(grep -c '^audio: boot check PASS$' "$serial_clean" || true)
	kbd_ok=$(grep -c '^virtio-input: keyboard ' "$serial_clean" || true)
	tablet_ok=$(grep -c '^virtio-input: tablet ' "$serial_clean" || true)
	scanout_ok=$(grep -c "^virtio-gpu: 2D scanout ${XRES}x${YRES} bound" "$serial_clean" || true)
	fatal=$(grep -cE 'KERNEL PANIC|panicked at|DOUBLE FAULT|GENERAL PROTECTION|user fault|sync exception from EL1|Unhandled interrupt|unhandled IRQ|devmnt: server error' "$serial_clean" || true)
	installs=$(grep -c '^Installed gen-0001 ' "$serial_clean" || true)
	meta serial_ready "gen-0001"
	meta panics_faults_lines "$fatal"
	meta install_gen0001_lines "$installs"
	meta output_gen0001_lines "$(grep -c '^Installed gen-0001 ' "$serial_clean" || true)"
	if [ "$gpu_ok" -ge 1 ] && [ "$audio_ok" -ge 1 ] && [ "$kbd_ok" -ge 1 ] \
		&& [ "$tablet_ok" -ge 1 ] && [ "$scanout_ok" -ge 1 ] && [ "$fatal" = 0 ]; then
		meta E_BOOT_1 "PASS: gpu=$gpu_ok audio=$audio_ok keyboard=$kbd_ok tablet=$tablet_ok scanout=${XRES}x${YRES}=$scanout_ok fatal=$fatal"
	else
		meta E_BOOT_1 "FAIL: gpu=$gpu_ok audio=$audio_ok keyboard=$kbd_ok tablet=$tablet_ok scanout=${XRES}x${YRES}=$scanout_ok fatal=$fatal"
	fi
	if [ "$DISK_FRESH" = 1 ]; then
		if [ "$installs" -ge 1 ]; then
			meta E_BOOT_2_fresh "PASS: ready gen-0001 after bootstrap Installed gen-0001 lines=$installs"
		else
			meta E_BOOT_2_fresh "FAIL: ready gen-0001 but no Installed gen-0001 line"
		fi
	else
		if [ "$installs" = 0 ]; then
			meta E_BOOT_2_hard_reboot "PASS: prior QEMU SIGKILL; ready gen-0001 with no Installed gen-0001 line"
		else
			meta E_BOOT_2_hard_reboot "FAIL: hard reboot re-installed gen-0001 (lines=$installs)"
		fi
	fi

	log "boot $res: waiting for the fbcons login screen"
	if ! wait_state user "$((LOGIN_DELAY + 360))"; then
		shot no-login-screen
		meta outcome "fbcons-user-prompt-not-observed(last=$STATE)"
		stop_boot
		return 1
	fi
	sleep 1
	shot login-prompt
	# Type each field only while fbcons shows its prompt; once the screen leaves
	# fbcons nothing more is typed, so nothing can land in the rc window.
	local typed=0
	while :; do
		case "$STATE" in
			user) input "text:$LOGIN_USER~n" sl:300 ;;
			passphrase) input "text:$LOGIN_PASSPHRASE~n" sl:300 ;;
			other) break ;;
		esac
		typed=$((typed + 1))
		if [ "$typed" -gt 6 ]; then
			shot login-stuck
			meta outcome "login-not-accepted(state=$STATE)"
			stop_boot
			return 1
		fi
		# After the passphrase factotum runs Argon2id on the vault (slow
		# under TCG); fbcons shows no prompt until it answers.
		if [ "$STATE" = passphrase ]; then
			wait_state_change "$STATE" 180 || true
		else
			wait_state_change "$STATE" 20 || true
		fi
	done
	meta login_fields_typed "$typed"
	local waited=0 rio_pixel=unknown
	while [ "$waited" -lt 90 ]; do
		kill -0 "$BOOT_PID" 2>/dev/null || break
		rio_pixel=$(qmp pixel 8 $((YRES - 8)) 2>/dev/null || echo unknown)
		[ "$rio_pixel" = "119 119 119" ] && break
		sleep 1
		waited=$((waited + 1))
	done
	meta rio_ready_pixel "$rio_pixel (waited ${waited}s; 119 119 119 is the classic desktop background)"
	sleep 3
	# The classic plan autolaunches acme in a second window (default_new_rect,
	# count 1) that takes focus: (64,64)+(3/5 W, 3/5 H). rio's startup rc window
	# (initial_window_rect: 2/3 W x 3/5 H at a quarter margin) lies behind it with
	# a strip visible to acme's right; one click there focuses and raises it.
	AX0=64
	AY0=64
	AX1=$((AX0 + XRES * 3 / 5))
	AY1=$((AY0 + YRES * 3 / 5))
	local iw=$((XRES * 2 / 3)) ih=$((YRES * 3 / 5))
	SX0=$(((XRES - iw) / 4))
	SY0=$(((YRES - ih) / 4))
	SX1=$((SX0 + iw))
	SY1=$((SY0 + ih))
	meta acme_window "$AX0 $AY0 $AX1 $AY1 (autolaunch acme; screenshotted, never typed into)"
	meta shell_window "$SX0 $SY0 $SX1 $SY1 (rio startup rc, focused by click)"
	shot acme-autolaunch
	input "mv:$(((AX1 + SX1) / 2)),$(((SY0 + SY1) / 2))" sl:100 bd:left sl:80 bu:left sl:800

	log "boot $res: installing evidence fixtures over HTTP via nettools hget from 10.0.2.2:$HTTP_PORT"
	# webfs HTTP fetch sets a read timeout that r9 std refuses unconditionally
	# (set_read_timeout returns Unsupported), so use the guest's nettools hget.
	send_line "nettools hget -o /tmp/r9ev-boot.sh http://10.0.2.2:$HTTP_PORT/bootstrap.sh && . /tmp/r9ev-boot.sh" || true
	if ! wait_serial 'ROOTEV-BOOT-DONE' 180; then
		shot provision-missing
		meta outcome "fixture-bootstrap-not-observed (see serial.log)"
		stop_boot
		return 1
	fi
	local hostowner
	hostowner=$(tr -d '\r' <"$SERIAL_LOG" | sed -n 's/^ROOTEV-HOSTOWNER=//p' | tail -1)
	meta hostowner "$hostowner"
	meta rootev_hostowner "$hostowner"
	sleep 1
	shot classic
	px_meta classic 8 $((YRES - 8))
	meta generation_source "launch-base root disk: guest bootstrap install gen-0001; r9-rebuild (rio-side fallback cases: $LABEL)"

	send_line "/tmp/r9ev/bin/r9ev boot provision" || true
	if ! wait_serial 'R9EV-END boot ' 120; then
		shot provision-missing
		meta outcome "root-provision-frame-not-observed (see serial.log)"
		stop_boot
		return 1
	fi
	extract boot "$RUN/guest/boot-provision.txt" >/dev/null
	LAST_STATUS=$(sed -n 's/^R9EV-END boot status=//p' "$RUN/guest/boot-provision.txt")
	meta provision_status "$LAST_STATUS"
	echo "boot provision status=$LAST_STATUS" >>"$RUN/commands.txt"

	ev probe
	cp "$LAST_FILE" "$RUN/probe.txt"
	meta extended_input "$(sed -n 's/^extended_input=\([a-z]*\).*/\1/p' "$LAST_FILE" | head -1)"
	meta named_damage "$(grep '^damage=' "$LAST_FILE" | tr '\n' ' ')"
	meta gpu_device "$(grep -q 'gpu_device=unlistable' "$LAST_FILE" && echo 'unlistable(ls #G refused)' || echo listed-see-probe.txt)"
	meta provision "$(grep -a -E '^(current=|/cfg/r9/generations/|Installed |r9-rebuild)' "$RUN/guest/boot-provision.txt" | tr '\n' ';')"
	local ext named
	ext=$(sed -n 's/^extended_input=\([a-z]*\).*/\1/p' "$LAST_FILE" | head -1)
	named=$(grep -c '^damage=present ' "$LAST_FILE" || true)
	if [ "$ext" = present ] && [ "$named" -ge 1 ]; then
		meta E_RES_1 "PASS: ${XRES}x${YRES} extended_input=present named_damage=$named"
	else
		meta E_RES_1 "FAIL: ${XRES}x${YRES} extended_input=${ext:-missing} named_damage=$named"
	fi
	ev rootinfo
	cp "$LAST_FILE" "$RUN/rootinfo.txt"
	local closure_json
	closure_json=$(cd "$R9_ROOT" && nix eval --json --offline --impure --expr '
let
  lock = builtins.fromJSON (builtins.readFile ./gates/nixcfg/flake.lock);
  rev = lock.nodes.nixpkgs.locked.rev;
  nixpkgs = builtins.getFlake "github:NixOS/nixpkgs/${rev}";
  fleetLib = import ./nix/lib/eval-r9-fleet.nix { inherit (nixpkgs) lib; };
  r9pkgs = import ./nix/pkgs/r9pkgs.nix;
  node = fleetLib.evalR9Node { module = ./gates/nix/desktop-a64-node.nix; arch = "aarch64"; };
  pkgs = node.spec.environment.systemPackages;
  bins = nixpkgs.lib.unique (builtins.concatMap (p: (r9pkgs.catalog.${p}).bins or []) pkgs);
  crates = nixpkgs.lib.unique (builtins.filter (c: c != null) (map (p: (r9pkgs.catalog.${p}).binary_crate or null) pkgs));
in { inherit bins crates; }')
	if python3 -I - "$closure_json" "$RUN/rootinfo.txt" >>"$RUN/meta.txt" <<'PY'
import json, sys
closure = json.loads(sys.argv[1])
text = open(sys.argv[2]).read().replace("\r", "")
sections = {}
current = None
for line in text.splitlines():
    if line.startswith("--- "):
        current = line[4:].strip()
        sections.setdefault(current, [])
        continue
    if line.startswith("R9EV-") or line.startswith("r9ev:") or line.startswith("boot provision"):
        continue
    if current is not None:
        sections[current].append(line)
progs = closure.get("bins", [])
crates = sorted(closure.get("crates", []))
def names(section):
    return {line.strip().rstrip("/").rsplit("/", 1)[-1]
            for line in sections.get(section, []) if line.strip()}
bin_names = names("bin")
bin_aux = names("bin_aux")
bin_ip = names("bin_ip")
init_lines = sections.get("init", [])
init_ok = any("/arm64/init" in line and "does not exist" not in line for line in init_lines)
missing = []
for raw in progs:
    path = raw.replace("/<objtype>", "/arm64")
    if path.startswith("/bin/"):
        path = "/arm64" + path
    if path == "/arm64/init":
        ok = init_ok
    elif path.startswith("/arm64/bin/aux/"):
        ok = path.rsplit("/", 1)[1] in bin_aux
    elif path.startswith("/arm64/bin/ip/"):
        ok = path.rsplit("/", 1)[1] in bin_ip
    else:
        ok = path.rsplit("/", 1)[1] in bin_names
    if not ok:
        missing.append(path)
if progs and not missing:
    print(f"E_PROGS_1=PASS: catalog={len(progs)} crates={len(crates)} all_present={len(progs)}/{len(progs)} bin_names={len(bin_names)} init={init_ok}")
else:
    print(f"E_PROGS_1=FAIL: catalog={len(progs)} crates={len(crates)} present={len(progs)-len(missing)}/{len(progs)} missing={' '.join(missing)}")
print(f"E_PROGS_1_crates={len(crates)}: {' '.join(crates)}")
font = names("font")
font_bit = names("font_bit")
font_ttf = names("font_ttf")
wall = names("wallpaper")
gen_font = names("gen_font")
gen_font_bit = names("gen_font_bit")
gen_font_ttf = names("gen_font_ttf")
gen_wall = names("gen_wallpaper")
namespace_extra = [line.strip() for line in sections.get("namespace_extra", []) if line.strip()]
current_lines = [line.strip() for line in sections.get("current", []) if line.strip()]
gen = current_lines[-1].split()[-1] if current_lines else ""
wall_need = {"test-shore.png", "test-alpha.png", "test-check.tga"}
ttf_need = {"tiny-primary.ttf", "tiny-fallback.ttf"}
lib_ok = ("bit" in font and len(font_bit) > 0
          and ttf_need <= font_ttf and wall_need <= wall)
gen_ok = (gen == "gen-0001" and "bit" in gen_font and "ttf" in gen_font
          and len(gen_font_bit) > 0 and ttf_need <= gen_font_ttf
          and wall_need <= gen_wall)
want_binds = [
    f"bind /cfg/r9/generations/{gen}/lib/font /lib/font",
    f"bind /cfg/r9/generations/{gen}/lib/wallpaper /lib/wallpaper",
]
ns_ok = all(line in namespace_extra for line in want_binds)
d29_ok = lib_ok and gen_ok and ns_ok
print(f"D29_SOURCE_TREES={'PASS' if d29_ok else 'FAIL'}: "
      f"/lib/font={sorted(font)} /lib/font/bit={len(font_bit)} "
      f"/lib/font/ttf={sorted(font_ttf)} /lib/wallpaper={sorted(wall)} "
      f"lib_ok={lib_ok} gen_ok={gen_ok} namespace_ok={ns_ok}")
print(f"D29_GENERATION_TREES={'PASS' if gen_ok else 'FAIL'}: "
      f"current={gen} gen_lib_font={sorted(gen_font)} "
      f"gen_font_bit={len(gen_font_bit)} gen_font_ttf={sorted(gen_font_ttf)} "
      f"gen_wallpaper={sorted(gen_wall)}")
print(f"D29_NAMESPACE_EXTRA={'PASS' if ns_ok else 'FAIL'}: " + " | ".join(namespace_extra))
print("rootinfo_boot=" + " ".join(sections.get("boot", [])))
print("rootinfo_current=" + " ".join(sections.get("current", [])))
print("rootinfo_generations=" + " ".join(sections.get("generations", [])))
PY
	then
		:
	else
		meta E_PROGS_1 "FAIL: rootinfo parse failed (see rootinfo.txt)"
		meta D29_SOURCE_TREES "FAIL: rootinfo parse failed"
		meta D29_GENERATION_TREES "FAIL: rootinfo parse failed"
		meta D29_NAMESPACE_EXTRA "FAIL: rootinfo parse failed"
	fi
	# §7 gap-2 writes as met on the root disk (recorded, never fixed here).
	ev gap2
	cp "$LAST_FILE" "$RUN/gap2.txt"
	python3 -I - "$RUN/gap2.txt" "$RUN/meta.txt" <<'PY'
import sys
text = open(sys.argv[1]).read().replace("\r", "")
fields = {}
sections = {}
current = None
for line in text.splitlines():
    if line.startswith("--- "):
        current = line[4:].strip()
        sections.setdefault(current, [])
        continue
    if current:
        sections[current].append(line)
    if "=" in line and not line.startswith("R9EV"):
        key, value = line.split("=", 1)
        if key.startswith("gap2_"):
            fields[key] = value
with open(sys.argv[2], "a") as out:
    out.write(f"gap2_create_status={fields.get('gap2_create_status', 'missing')}\n")
    out.write(f"gap2_overwrite_status={fields.get('gap2_overwrite_status', 'missing')}\n")
    out.write("gap2_env_ls=" + " ".join(sections.get("env_ls", [])) + "\n")
    out.write("gap2_net_ls=" + " ".join(sections.get("net_ls", [])) + "\n")
    out.write("gap2_env_values=" + " ".join(sections.get("env_read", [])) + "\n")
    out.write("gap2_root_env_ls=" + " ".join(sections.get("root_env_ls", [])) + "\n")
    out.write("gap2_root_env_values=" + " ".join(sections.get("root_env_read", [])) + "\n")
    out.write("gap2_root_net_ls=" + " ".join(sections.get("root_net_ls", [])) + "\n")
    out.write("gap2_net_values=" + " ".join(sections.get("net_read", [])) + "\n")
PY
	meta gap2_snapshot "see gap2.txt and meta gap2_* lines"
	ev gap2rm
	local nb_before nb_after
	nb_before=$(next_block "$DISK_IMG" 2>/dev/null || echo unknown)
	ev gap2write
	nb_after=$(next_block "$DISK_IMG" 2>/dev/null || echo unknown)
	meta gap2_blocks_before "$nb_before"
	meta gap2_blocks_after "$nb_after"
	if [ "$nb_before" != unknown ] && [ "$nb_after" != unknown ]; then
		meta gap2_small_write_blocks "$((nb_after - nb_before))"
	fi
	ev mvcheck
	cp "$LAST_FILE" "$RUN/mvcheck.txt"
	meta mvcheck "$(tr -d '\r' <"$LAST_FILE" | grep -a -E '^(mv_|c=|b=|/cfg/r9/mvcheck/)' | tr '\n' ';')"
	ev offset
	cp "$LAST_FILE" "$RUN/offset.txt"
	meta offset_cat "$(tr -d '\r' <"$LAST_FILE" | awk '/^--- cat/ { on = 1; next } /^--- end/ { on = 0 } on && !/^(fault|devmnt|exec|process)[: ]/ { print }' | tr '\n' ' ')"
	record_pids before
	local rio_pids
	rio_pids=$(awk '$1 == "rio" { n++ } END { print n+0 }' "$RUN/pids-before.txt")
	meta rio_pids_before "$rio_pids"
	if [ "$typed" = 2 ] && [ "$hostowner" = glenda ] && [ "$rio_pids" -ge 1 ]; then
		meta E_LOGIN_1 "PASS: login-prompt fbcons user=$LOGIN_USER fields_typed=$typed hostowner=$hostowner rio_pids=$rio_pids"
	else
		meta E_LOGIN_1 "FAIL: login-prompt fbcons fields_typed=$typed hostowner=${hostowner:-missing} rio_pids=$rio_pids"
	fi
	if [ "$EVIDENCE_CASE" = acme ]; then acme_case; return; fi
	if [ "$EVIDENCE_CASE" = samplumb ]; then samplumb_case; return; fi
	if [ "$EVIDENCE_CASE" = drawstress ]; then drawstress_case; return; fi

	# build: a new generation is staged; current and pixels stay.
	rb build --config /tmp/r9ev/lib/config/example.nix --arch aarch64
	cp "$LAST_FILE" "$RUN/rebuild-build.txt"
	meta rebuild_build "$LAST_STATUS: $(rb_out)"
	meta current_after_build "$(rb_current)"
	sleep "$FOLLOW_WAIT"
	shot built-not-current
	meta built_vs_classic_pixels_differing_outside_shell_text "$(region_diff classic built-not-current)"
	record_pids after-build
	compare_pids before after-build

	# switch: current moves; the logged-in rio follows with the same PIDs.
	rb switch --config /tmp/r9ev/lib/config/example.nix --arch aarch64
	cp "$LAST_FILE" "$RUN/rebuild-switch.txt"
	meta rebuild_switch "$LAST_STATUS: $(rb_out)"
	EXAMPLE_GEN=$(rb_gen)
	meta current_after_switch "$(rb_current)"
	sleep "$FOLLOW_WAIT"
	shot example
	px_meta example 8 $((YRES - 8))
	meta switch_vs_classic_pixels_differing_outside_shell_text "$(region_diff classic example)"
	record_pids after-switch
	compare_pids before after-switch

	# switch --apply on a desktop-payload-only change: rio is never stopped or
	# spawned and no other unit restarts.
	rb switch --apply --config /tmp/r9ev/lib/config/example-apply.nix --arch aarch64
	cp "$LAST_FILE" "$RUN/rebuild-switch-apply.txt"
	meta rebuild_switch_apply "$LAST_STATUS: $(rb_out)"
	meta current_after_apply "$(rb_current)"
	sleep "$FOLLOW_WAIT"
	shot example-apply
	meta apply_vs_example_pixels_differing_outside_shell_text "$(region_diff example example-apply)"
	record_pids after-apply
	compare_pids before after-apply
	meta processes_delta_switch_to_apply "$(procs_delta after-switch after-apply)"

	# rollback: back to the installed classic generation.
	rb rollback --to gen-0001
	cp "$LAST_FILE" "$RUN/rebuild-rollback.txt"
	meta rebuild_rollback "$LAST_STATUS: $(rb_out)"
	meta current_after_rollback "$(rb_current)"
	sleep "$FOLLOW_WAIT"
	shot rollback-classic
	meta rollback_vs_classic_pixels_differing_outside_shell_text "$(region_diff classic rollback-classic)"
	record_pids after-rollback
	compare_pids before after-rollback
	rb generations
	cp "$LAST_FILE" "$RUN/rebuild-generations.txt"
	emit_live_rules

	if [ "$full" = 1 ]; then
		if [ "$NO_WHEEL" = 0 ]; then wheel_option_step; fi
		activate "${EXAMPLE_GEN:-gen-0003}"
		sleep "$FOLLOW_WAIT"
		full_script
		if [ "$NO_MOUSEX" = 1 ]; then nomousex_record; fi

		record_pids before-final-rollback
		activate gen-0001
		sleep "$FOLLOW_WAIT"
		shot final-rollback-classic
		px_meta final-rollback-classic 8 $((YRES - 8))
		record_pids after-final-rollback
		compare_pids before-final-rollback after-final-rollback
		ev dropfb "gen-$((FB_BASE + 1))" "gen-$((FB_BASE + 2))" "gen-$((FB_BASE + 3))" "gen-$((FB_BASE + 4))"
		cp "$LAST_FILE" "$RUN/fallback-generations-dropped.txt"
	fi
	ev gens
	local retried
	retried=$(grep -c 'NO-BEGIN-RETRIED' "$RUN/commands.txt" || true)
	meta commands_needing_retype "$retried of $SEQ"

	# acme last: raise it by its uncovered left strip and compare its window with
	# the first shot; nothing was typed after this point.
	input "mv:$((AX0 + 8)),$(((AY0 + AY1) / 2))" sl:100 bd:left sl:80 bu:left sl:1500
	shot acme-final
	meta acme_final_vs_autolaunch_pixels_differing_inside_acme "$(region_same_in acme-autolaunch acme-final $((AX0 + 6)) $((AY0 + 6)) $((AX1 - 6)) $((AY1 - 6)))"

	meta finished_utc "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
	local timeouts
	timeouts=$(grep -c 'status=\(TIMEOUT\|NOT-STARTED\)' "$RUN/commands.txt" || true)
	log "boot $res: shutting down"
	stop_boot
	if [ "$timeouts" -gt 0 ]; then
		meta outcome "incomplete($timeouts guest commands timed out; see commands.txt)"
		return 1
	fi
	meta outcome recorded
}

# Contract 6 E-LIVE-1/2/3 from the recorded live switch observations.
emit_live_rules() {
	local bstat bcur bdiff bpids sstat scur sdiff spids astat acur apids adelta rstat rcur rdiff rpids
	bstat=$(meta_get rebuild_build)
	bcur=$(meta_get current_after_build)
	bdiff=$(meta_get built_vs_classic_pixels_differing_outside_shell_text)
	bpids=$(meta_get pids_before_vs_after-build)
	if echo "$bstat" | grep -q 'ok: Staged gen-' && [ "$bcur" = gen-0001 ] \
		&& [ "$bdiff" = 0 ] && [ "$bpids" = same ]; then
		meta E_LIVE_1 "PASS: $bstat current=$bcur px_diff=$bdiff pids=$bpids"
	else
		meta E_LIVE_1 "FAIL: $bstat current=$bcur px_diff=$bdiff pids=$bpids"
	fi
	sstat=$(meta_get rebuild_switch)
	scur=$(meta_get current_after_switch)
	sdiff=$(meta_get switch_vs_classic_pixels_differing_outside_shell_text)
	spids=$(meta_get pids_before_vs_after-switch)
	astat=$(meta_get rebuild_switch_apply)
	acur=$(meta_get current_after_apply)
	apids=$(meta_get pids_before_vs_after-apply)
	adelta=$(meta_get processes_delta_switch_to_apply)
	if echo "$sstat" | grep -q 'session reload pending' && [ "$scur" != gen-0001 ] \
		&& [ -n "$scur" ] && [ "${sdiff:-0}" -gt 0 ] 2>/dev/null && [ "$spids" = same ] \
		&& echo "$astat" | grep -q 'APPLIED .*session_pending=1' \
		&& [ -n "$acur" ] && [ "$acur" != gen-0001 ] && [ "$apids" = same ] \
		&& [ "$adelta" = none ]; then
		meta E_LIVE_2 "PASS: switch=$scur px_diff=$sdiff pids=$spids session_pending=1 apply=$acur apply_pids=$apids delta=$adelta"
	else
		meta E_LIVE_2 "FAIL: switch=$scur px_diff=${sdiff:-missing} pids=$spids apply=$acur apply_pids=$apids delta=${adelta:-missing} switch_apply=$astat"
	fi
	rstat=$(meta_get rebuild_rollback)
	rcur=$(meta_get current_after_rollback)
	rdiff=$(meta_get rollback_vs_classic_pixels_differing_outside_shell_text)
	rpids=$(meta_get pids_before_vs_after-rollback)
	if echo "$rstat" | grep -q 'Rolled back to gen-0001' && [ "$rcur" = gen-0001 ] \
		&& [ "$rdiff" = 0 ] && [ "$rpids" = same ]; then
		meta E_LIVE_3 "PASS: $rstat current=$rcur px_diff=$rdiff pids=$rpids"
	else
		meta E_LIVE_3 "FAIL: $rstat current=$rcur px_diff=$rdiff pids=$rpids"
	fi
}

# The 1024x768 run (example active): reader traces, rc gestures, named-client
# overlap, last-good and asset/font fallbacks, menu Reload.
full_script() {
	local w=$XRES h=$YRES
	local sw=$((SX1 - SX0))
	local rx0=$((w * 70 / 100)) ry0=$((h * 55 / 100)) rx1=$((w - 20)) ry1=$((h - 20))
	local cx=$(((rx0 + rx1) / 2)) cy=$(((ry0 + ry1) / 2))
	meta reader_window "$rx0 $ry0 $rx1 $ry1"

	# Child /dev/mouse reader in its own (third) window (r9ev reader runs mousetrace).
	meta reader "mousetrace chunks=1,7,48,49,50,97,13"
	new_window "$rx0" "$ry0" "$rx1" "$ry1"
	ev_bg reader
	sleep 2
	shot reader-window
	# The last trace wheels over the unfocused shell window (hover vs focus).
	qmp traces "$w" "$h" "$cx" "$cy" "$RUN/traces.json" "$((SX0 + 60))" "$((SY0 + 60))"
	shot after-traces

	# Focus the shell, then rc selection, snarf, paste and menus.
	input "mv:$((SX0 + 100)),$((SY0 + 100))" sl:100 bd:left sl:80 bu:left sl:500
	ev snarf
	cp "$LAST_FILE" "$RUN/rc-snarf-before.txt"
	local ty=$((SY0 + 17))
	input "mv:$((SX0 + 24)),$ty" sl:100 bd:left sl:100 "mv:$((SX0 + 190)),$ty" sl:200
	shot rc-b1-select
	input bd:middle sl:100 bu:middle sl:100 bu:left sl:400
	shot rc-b1b2-snarf
	ev snarf
	cp "$LAST_FILE" "$RUN/rc-snarf-after-cut.txt"
	input "mv:$((SX0 + 200)),$((SY0 + 150))" sl:100 bd:left sl:100 bd:right sl:100 bu:right sl:100 bu:left sl:400
	shot rc-b1b3-paste
	input "mv:$((SX0 + 140)),$((SY0 + 120))" sl:100 bd:middle sl:400
	shot rc-b2-menu
	input "mv:$((SX1 + 30)),$((SY0 + 20))" sl:100 bu:middle sl:400
	input "mv:$((SX0 + 140)),$((SY0 + 120))" sl:100 bd:right sl:400
	shot rc-b3-menu
	input "mv:$((SX1 + 30)),$((SY0 + 20))" sl:100 bu:right sl:400
	input "mv:$((SX0 + 100)),$((SY0 + 100))" sl:100 bd:left sl:80 bu:left sl:500

	ev dumpreader
	cp "$LAST_FILE" "$RUN/mouse-reader.txt"
	python3 -I "$HELPER" decode-mouse "$RUN/mouse-reader.txt" "$RUN/traces.json" "$RUN/mouse-traces.txt" \
		|| echo "decode failed" >"$RUN/mouse-traces.txt"
	local mhead mrecords manomalies msame
	mhead=$(head -1 "$RUN/mouse-traces.txt" 2>/dev/null || echo missing)
	mrecords=$(echo "$mhead" | sed -n 's/.*records=\([0-9]*\).*/\1/p')
	manomalies=$(echo "$mhead" | sed -n 's/.*anomalies=\([0-9]*\).*/\1/p')
	msame=$(grep -c ' (same;' "$RUN/mouse-traces.txt" || true)
	if [ "$manomalies" = 0 ] && [ "$mrecords" = 79 ] && [ "$msame" = 16 ]; then
		meta E_INPUT_1 "PASS: $mhead traces_same=$msame/16"
	else
		meta E_INPUT_1 "FAIL: $mhead traces_same=${msame}/16"
	fi

	# acme is the named GUI client beneath the shell: move and resize the shell
	# across its window (a fourth window for a clock hits the known fd-pair limit).
	shot named-client
	local old_rect="$SX0 $SY0 $SX1 $SY1"
	local mx=$((SX0 + sw / 2)) step
	input "mv:$mx,$((SY0 + 1))" sl:100 bd:left sl:150
	for step in 1 2 3; do
		input "mv:$((mx + step * 60)),$((SY0 + 1 + step * 10))" sl:400
		shot "move-step-$step"
	done
	input bu:left sl:600
	shot moved-over-named
	local bx=$((SX1 + 180)) by=$((SY1 + 30))
	[ "$bx" -lt "$w" ] || bx=$((w - 1))
	[ "$by" -lt "$h" ] || by=$((h - 1))
	input "mv:$((bx - 1)),$((by - 1))" sl:100 bd:left sl:150 "mv:$((bx - 120)),$((by - 90))" sl:400 bu:left sl:600
	shot resized-over-named
	sleep 2
	shot named-client-later
	local named_later
	named_later=$(same_pixels resized-over-named named-client-later)
	meta named_client_2s_later "$named_later (acme is idle: identical expected)"
	# The expected rect from the pre-move geometry.
	local o_x0=${old_rect%% *} tmp=${old_rect#* }
	local o_y0=${tmp%% *}
	local want_rect="$((o_x0 + 180)) $((o_y0 + 30)) $((bx - 120)) $((by - 90))"
	SX0=$((SX0 + 180)); SY0=$((SY0 + 30)); SX1=$((bx - 120)); SY1=$((by - 90))
	meta shell_window_after_move_resize "$SX0 $SY0 $SX1 $SY1"
	if [ "$SX0 $SY0 $SX1 $SY1" = "$want_rect" ] && [ "$named_later" = identical ]; then
		meta E_INPUT_3 "PASS: shell rect $old_rect -> $SX0 $SY0 $SX1 $SY1; named_client_2s_later=$named_later"
	else
		meta E_INPUT_3 "FAIL: shell rect $old_rect -> $SX0 $SY0 $SX1 $SY1 want $want_rect; named_client_2s_later=$named_later"
	fi
	input "mv:$((SX0 + 60)),$((SY0 + 60))" sl:100 bd:left sl:80 bu:left sl:500

	# A corrupt pointed generation: rio keeps the example and reports once.
	local before
	before=$(grep -a -c 'keeping last good' "$SERIAL_LOG" || true)
	switch_to corrupt "gen-$((FB_BASE + 1))" corrupt-current
	meta corrupt_diagnostics "$(( $(grep -a -c 'keeping last good' "$SERIAL_LOG" || true) - before ))"
	grep -a 'keeping last good' "$SERIAL_LOG" | tr -d '\r' >"$RUN/corrupt-diagnostics.txt" || true
	record_pids after-corrupt

	# Missing wallpaper: solid #553344 fallback; then the asset appears and menu Reload retries it.
	switch_to missing-wall "gen-$((FB_BASE + 2))" missing-wallpaper-solid
	ev putasset
	meta putasset "$LAST_STATUS"
	sleep "$FOLLOW_WAIT"
	shot asset-present-before-reload
	menu_pick 5
	sleep "$FOLLOW_WAIT"
	shot after-menu-reload
	px_meta after-menu-reload 8 $((YRES - 8))
	meta reload_pixels_vs_before "$(same_pixels asset-present-before-reload after-menu-reload)"

	switch_to plan9font "gen-$((FB_BASE + 3))" plan9-font-tga-tile
	switch_to missing-font "gen-$((FB_BASE + 4))" missing-font-builtin
	ev probe
	cp "$LAST_FILE" "$RUN/probe-late.txt"
	local px_corrupt px_wall px_p9 px_font diag reload
	px_corrupt=$(meta_get px_corrupt-current)
	px_wall=$(meta_get px_missing-wallpaper-solid)
	px_p9=$(meta_get px_plan9-font-tga-tile)
	px_font=$(meta_get px_missing-font-builtin)
	diag=$(meta_get corrupt_diagnostics)
	reload=$(meta_get reload_pixels_vs_before)
	if [ "${diag:-0}" -ge 1 ] 2>/dev/null \
		&& [ "$px_wall" = "85 51 68" ] && [ "$reload" = differ ] \
		&& [ -n "$px_p9" ] && [ "$px_p9" != "$px_corrupt" ] \
		&& [ -n "$px_font" ] && [ "$px_font" != "$px_p9" ]; then
		meta E_FALLBACK_1 "PASS: corrupt_diag=$diag corrupt_px=$px_corrupt missing_wall_px=$px_wall reload=$reload plan9_px=$px_p9 missing_font_px=$px_font"
	else
		meta E_FALLBACK_1 "FAIL: corrupt_diag=${diag:-missing} corrupt_px=$px_corrupt missing_wall_px=$px_wall reload=$reload plan9_px=$px_p9 missing_font_px=$px_font"
	fi
}

# H21 (R9_EVIDENCE_NO_MOUSEX=1): rio's mousex open was refused before it started,
# so full_script's traces and rc chords ran on legacy /dev/mouse without modifiers.
nomousex_record() {
	meta extended_input_mode "refused (bootarg r9ev_nomousex=1: mode-000 file bound over /dev/draw/mousex before rio)"
	meta nomousex_bind "$(grep -a '^nomousex=' "$RUN/guest/boot-provision.txt" | tr '\n' ';')"
	ev nomousex
	cp "$LAST_FILE" "$RUN/nomousex.txt"
	meta mousex_open_from_desktop "$(grep -a -E '^(mousex_open=|.*mousex.*(denied|in use))' "$LAST_FILE" | tr '\n' ';')"
	grep -a 'modifier mouse bindings ignored' "$SERIAL_LOG" | tr -d '\r' >"$RUN/modifier-warnings.txt" || true
	meta modifier_warnings_after_traces "$(wc -l <"$RUN/modifier-warnings.txt" | tr -d ' ') (exactly 1 expected)"
	local expect=legacy
	if [ "$NO_WHEEL" = 1 ]; then expect=nowheel; fi
	python3 -I "$HELPER" decode-mouse "$RUN/mouse-reader.txt" "$RUN/traces.json" "$RUN/mouse-traces-legacy.txt" "$expect" \
		|| echo "decode failed" >"$RUN/mouse-traces-legacy.txt"
	meta legacy_traces_same "$(grep -c '(same;' "$RUN/mouse-traces-legacy.txt" || true) of $(grep -c ': expect=' "$RUN/mouse-traces-legacy.txt" || true)"
	meta legacy_final_buttons "$(sed -n 's/.*final_buttons=\([^ ]*\).*/\1/p' "$RUN/mouse-traces-legacy.txt")"
	python3 -I "$HELPER" compare-traces "$COMPARE" "$RUN/mouse-traces-legacy.txt" "$RUN/traces-vs-extended.txt" \
		|| echo "compare failed" >"$RUN/traces-vs-extended.txt"
	meta traces_vs_extended "$(grep -c ' changed$' "$RUN/traces-vs-extended.txt" || true) changed vs $COMPARE"
	if [ "$NO_WHEEL" = 1 ]; then
		nowheel_record
	else
		meta wheel_source "legacy /dev/mouse 8/16 pulses from this kernel (a pre-B1 kernel sent none)"
	fi
}

# --- wheel input: the no-wheel source (H21) and input.scroll.wheel.enable -----

wheel_check() { meta "wheel_check_$1" "$([ "$2" = 1 ] && echo PASS || echo FAIL): $3"; }
gt0() { [ "${1:-0}" -gt 0 ] 2>/dev/null; }
is0() { [ "${1:-x}" = 0 ]; }

# Sixty lines of output in the focused shell, so it has history to scroll back into.
fill_shell() {
	send_line "coreutils seq 1 60" || true
	sleep 3
}

# Three detents up then three down over the shell; sets WHEEL_UP_PX (pixels changed
# inside its text by the ups) and WHEEL_BACK_PX (after the downs, against before).
wheel_scroll() {
	local name=$1 x=$(((SX0 + SX1) / 2)) y=$(((SY0 + SY1) / 2))
	local x0=$((SX0 + 5)) y0=$((SY0 + 5)) x1=$((SX1 - 5)) y1=$((SY1 - 5))
	input "mv:$x,$y" sl:400
	shot "$name-wheel-before"
	input wh:up sl:150 wh:up sl:150 wh:up sl:800
	shot "$name-wheel-up"
	input wh:down sl:150 wh:down sl:150 wh:down sl:800
	shot "$name-wheel-down"
	WHEEL_UP_PX=$(region_same_in "$name-wheel-before" "$name-wheel-up" "$x0" "$y0" "$x1" "$y1")
	WHEEL_BACK_PX=$(region_same_in "$name-wheel-before" "$name-wheel-down" "$x0" "$y0" "$x1" "$y1")
	meta "wheel_${name}_shell_px_changed_up" "$WHEEL_UP_PX"
	meta "wheel_${name}_shell_px_changed_back" "$WHEEL_BACK_PX"
}

# Default run: classic (wheel on), a switch to config/nowheel.nix (wheel off, applied
# live by rio's activation), then rollback to classic. The shell must scroll, then not, then again.
wheel_option_step() {
	fill_shell
	wheel_scroll option-on
	wheel_check option_on_scrolls "$(gt0 "$WHEEL_UP_PX" && echo 1)" \
		"wheel on: 3 detents up changed $WHEEL_UP_PX shell px (needs history; fill_shell typed 60 lines)"
	rb switch --config /tmp/r9ev/lib/config/nowheel.nix --arch aarch64
	cp "$LAST_FILE" "$RUN/rebuild-switch-nowheel.txt"
	meta rebuild_switch_nowheel "$LAST_STATUS: $(rb_out)"
	local gen
	gen=$(rb_gen)
	meta current_after_switch_nowheel "$(rb_current)"
	ev cat "${gen:-missing}"
	cp "$LAST_FILE" "$RUN/nowheel-desktop.cfg.txt"
	meta nowheel_desktop_cfg_key "$(grep -a '^input\.scroll\.wheel\.' "$LAST_FILE" | tr '\n' ';')"
	sleep "$FOLLOW_WAIT"
	fill_shell
	wheel_scroll option-off
	wheel_check option_off_no_scroll "$(is0 "$WHEEL_UP_PX" && is0 "$WHEEL_BACK_PX" && echo 1)" \
		"wheel.enable=false (${gen:-gen?}): 3 detents up changed $WHEEL_UP_PX shell px, back $WHEEL_BACK_PX (0 expected)"
	record_pids after-nowheel
	compare_pids before after-nowheel
	activate gen-0001
	sleep "$FOLLOW_WAIT"
	fill_shell
	wheel_scroll option-rollback
	wheel_check option_rollback_scrolls "$(gt0 "$WHEEL_UP_PX" && echo 1)" \
		"rolled back to gen-0001: 3 detents up changed $WHEEL_UP_PX shell px"
	local w_on w_off w_back
	w_on=$(meta_get wheel_check_option_on_scrolls)
	w_off=$(meta_get wheel_check_option_off_no_scroll)
	w_back=$(meta_get wheel_check_option_rollback_scrolls)
	if echo "$w_on" | grep -q '^PASS:' && echo "$w_off" | grep -q '^PASS:' \
		&& echo "$w_back" | grep -q '^PASS:'; then
		meta E_INPUT_2 "PASS: on=$(meta_get wheel_option-on_shell_px_changed_up)px off=$(meta_get wheel_option-off_shell_px_changed_up)px rollback=$(meta_get wheel_option-rollback_shell_px_changed_up)px"
	else
		meta E_INPUT_2 "FAIL: on=$w_on off=$w_off rollback=$w_back"
	fi
}

# R9_EVIDENCE_NO_WHEEL=1: rio read wheelstrip's /dev/mouse; no detent may reach a reader or the shell.
nowheel_record() {
	local bound n same
	bound=$(grep -a '^nowheel=' "$RUN/guest/boot-provision.txt" | tr '\n' ';')
	meta wheel_source "none: wheelstrip serves /dev/mouse with 8/16 stripped (bootarg r9ev_nowheel=1, bound before rio)"
	meta nowheel_bind "$bound"
	ev nowheel
	cp "$LAST_FILE" "$RUN/nowheel.txt"
	meta nowheel_ns "$(grep -a -E '^(r9ev_nowheel=|ns_|.*(wheelstrip|nowheel|/dev/mouse))' "$LAST_FILE" | grep -v '^R9EV' | tr '\n' ';')"
	wheel_check nowheel_bound "$(case "$bound" in nowheel=bound*) echo 1 ;; esac)" "provision: $bound"
	n=$(python3 -I "$HELPER" wheel-records "$RUN/mouse-reader.txt" 2>/dev/null || echo error)
	wheel_check nowheel_reader_no_pulse "$(is0 "$n" && echo 1)" \
		"$n records the child reader got carry 8 or 16 (0 expected)"
	same=$(grep -E '^(wheel-|hover-)' "$RUN/mouse-traces-legacy.txt" | grep -c '(same;' || true)
	wheel_check nowheel_traces "$([ "$same" = 4 ] && echo 1)" \
		"$same of 4 wheel traces match the no-wheel expectation (no pulse; held masks unchanged)"
	fill_shell
	wheel_scroll nowheel
	wheel_check nowheel_shell_no_scroll "$(is0 "$WHEEL_UP_PX" && is0 "$WHEEL_BACK_PX" && echo 1)" \
		"3 detents up over the focused shell changed $WHEEL_UP_PX px, back $WHEEL_BACK_PX (0 expected; with the wheel on the same check scrolls: wheel_check_option_on_scrolls)"
}

# --- the acme case (R9_EVIDENCE_CASE=acme, tracker H22) -------------------
#
# Positions are acme's own layout (layout.rs) over its rio content rectangle:
# row tag at y 0, column tag at lh+2, first window's tag at 2lh+4 and body at
# 3lh+5; every text starts 16 px in (Scrollwid 12 + Scrollgap 4). The shell is
# focused before every r9ev command, since serial input goes to the focused window.

acme_check() { meta "acme_check_$1" "$([ "$2" = 1 ] && echo PASS || echo FAIL): $3"; }
acme_raise() { input "mv:$AC_RAISE_X,$AC_ROW_Y" sl:100 bd:left sl:80 bu:left sl:800; }
acme_shell() { input "mv:$AC_SHELL_X,$(((SY0 + SY1) / 2))" sl:100 bd:left sl:80 bu:left sl:800; }
acme_line_y() { echo $((AC_BODY_Y + ($1 - 1) * AC_LH + AC_LH / 2)); }
acme_count() { awk '$1 == "acme"' "$1" 2>/dev/null | wc -l | tr -d ' '; }
acme_wctl() { python3 -I "$HELPER" wctl "$1" "$AX0" "$AY0" 2>/dev/null; }
acme_colors() { python3 -I "$HELPER" colors "$(shot_file "$1")" "$AC_X0" "$AC_Y0" "$2" "$3" 2>/dev/null || echo error; }
acme_click() { input "mv:$2,$3" sl:150 "bd:$1" sl:80 "bu:$1" sl:"${4:-2500}"; }
acme_dclick() { input "mv:$1,$2" sl:150 bd:left sl:40 bu:left sl:60 bd:left sl:40 bu:left sl:500; }

acme_case() {
	local cell=${R9_EVIDENCE_ACME_CELL:-12x16} b=${R9_EVIDENCE_ACME_BORDER:-4}
	local cw=${cell%%x*} f n v
	AC_LH=${cell##*x}
	AC_X0=$((AX0 + b))
	AC_Y0=$((AY0 + b))
	local x1=$((AX1 - b)) y1=$((AY1 - b))
	local tx=$((AC_X0 + 16)) w=$((AX1 - AX0 - 2 * b))
	AC_ROW_Y=$((AC_Y0 + AC_LH / 2))
	AC_BODY_Y=$((AC_Y0 + 3 * AC_LH + 5))
	AC_RAISE_X=$((AC_X0 + 4))
	AC_SHELL_X=$(((AX1 + SX1) / 2))
	meta evidence_case "acme (H22; r9-rebuild and rio-side cases skipped)"
	meta acme_content "$AC_X0 $AC_Y0 $x1 $y1 cell=$cell border=$b"

	# Attach: acme runs in its own rio window at the computed rectangle.
	ev wins
	cp "$LAST_FILE" "$RUN/acme-wins-start.txt"
	v=$(acme_wctl "$LAST_FILE")
	acme_check window_rect "$([ "$v" = "$AX1 $AY1" ] && echo 1)" "wctl max=${v:-none} want $AX1 $AY1"
	n=$(acme_count "$RUN/procs-before.txt")
	acme_check running "$([ "$n" -ge 1 ] && echo 1)" "$n acme process(es) at start"
	local blank tagpx bodypx
	blank=$(qmp pixel $((SX1 - 20)) $((SY1 - 20)) 2>/dev/null || echo unknown)

	# Draw: raised, acme's window holds tag and body colours, unlike a blank rc window.
	acme_raise
	shot acme-raised
	tagpx=$(qmp pixel $((AC_X0 + w * 3 / 4)) $((AC_Y0 + 2)) 2>/dev/null || echo unknown)
	bodypx=$(qmp pixel $((AC_X0 + w * 3 / 4)) $((y1 - 10)) 2>/dev/null || echo unknown)
	v=$(acme_colors acme-raised "$x1" "$y1")
	meta acme_colors_raised "$v"
	n=$(echo "$v" | sed -n 's/^distinct=\([0-9]*\).*/\1/p')
	acme_check draws "$([ "${n:-0}" -ge 3 ] && [ "$tagpx" != unknown ] && [ "$tagpx" != "$bodypx" ] && [ "$tagpx" != "$blank" ] && [ "$bodypx" != "$blank" ] && echo 1)" \
		"distinct=${n:-?} tag=($tagpx) body=($bodypx) blank-rc=($blank)"

	# Keyboard: B1 in the first window's body, then three command lines.
	acme_click left $((tx + 200)) "$(acme_line_y 1)" 600
	shot acme-before-typing
	input "text:/tmp/r9ev/bin/r9evacme~n/tmp/r9ev/bin/r9evacme_sel_b1;~n/tmp/r9ev/bin/r9evacme_long~n" sl:800
	shot acme-typed
	v=$(region_same_in acme-before-typing acme-typed "$tx" "$AC_BODY_Y" "$x1" $((AC_BODY_Y + 3 * AC_LH)))
	acme_check keyboard "$([ "${v:-0}" -gt 0 ] 2>/dev/null && echo 1)" "$v px changed on body lines 1-3"

	# B2 on a word: direct exec of /bin/r9evacme.
	acme_click middle $((tx + 3 * cw + cw / 2)) "$(acme_line_y 1)"
	shot acme-b2-word
	# B1 double-click selects line 2; B2 inside the selection runs it through rc -c.
	input "mv:$((tx + 1)),$(acme_line_y 2)" sl:400
	shot acme-before-select
	acme_dclick $((tx + 1)) "$(acme_line_y 2)"
	shot acme-b1-select
	v=$(region_same_in acme-before-select acme-b1-select "$tx" $((AC_BODY_Y + AC_LH)) "$x1" $((AC_BODY_Y + 2 * AC_LH)))
	acme_check b1_select "$([ "${v:-0}" -gt 0 ] 2>/dev/null && echo 1)" "$v px changed on body line 2"
	acme_click middle $((tx + 4 * cw + cw / 2)) "$(acme_line_y 2)"
	shot acme-b2-sel
	acme_dclick $((tx + 1)) "$(acme_line_y 3)"
	acme_click middle $((tx + 4 * cw + cw / 2)) "$(acme_line_y 3)" 3000
	shot acme-long
	sleep "${R9_EVIDENCE_ACME_LONG_WAIT:-3}"

	# /mnt/acme as the commands saw it, read back from the startup rc window.
	acme_shell
	ev acmeexec
	cp "$LAST_FILE" "$RUN/acme-exec.txt"
	shot shell-acmeexec
	f="$RUN/acme-exec.txt"
	acme_check exec_word "$(grep -q '^mode=word' "$f" && echo 1)" "acme-word.txt $(grep -q '^mode=word' "$f" && echo present || echo missing)"
	acme_check exec_sel "$(grep -q '^mode=sel args=sel b1' "$f" && echo 1)" "$(grep '^mode=sel' "$f" || echo 'acme-sel.txt missing')"
	n=$(grep -c '^mnt_acme=served' "$f" || true)
	acme_check mnt_acme_served "$([ "$n" -ge 1 ] && ! grep -q '^mnt_acme=absent' "$f" && echo 1)" "$n command(s) saw /mnt/acme/index"
	n=$(grep -c '^mnt_wsys_is_acme=yes' "$f" || true)
	acme_check bound_over_wsys "$([ "$n" -ge 1 ] && ! grep -q '^mnt_wsys_is_acme=no' "$f" && echo 1)" "$n command(s) saw acme at /mnt/wsys"
	n=$(grep -c '^dev_cons=acme-before-dev' "$f" || true)
	acme_check bound_before_dev "$([ "$n" -ge 1 ] && grep -q '^dev_union_has_acme=yes' "$f" && ! grep -q '^dev_cons=not-acme' "$f" && echo 1)" \
		"$n command(s) wrote /dev/cons into +Errors"
	v=$(sed -n 's/^long_window=//p' "$f" | head -1)
	acme_check long_window "$(echo "$v" | grep -q '^[0-9][0-9]*$' && echo 1)" "window ${v:-none} filled over /mnt/acme"
	meta acme_exec_winname "$(grep '^winname=' "$f" | sort -u | tr '\n' ' ')"

	# Wheel over the last window (300 lines): the view moves, and back.
	acme_raise
	local wx=$((AC_X0 + w / 2)) wy=$((y1 - 3 * AC_LH))
	input "mv:$wx,$wy" sl:400
	shot acme-wheel-before
	input wh:down sl:150 wh:down sl:150 wh:down sl:150 wh:down sl:150 wh:down sl:800
	shot acme-wheel-down
	input wh:up sl:150 wh:up sl:150 wh:up sl:150 wh:up sl:150 wh:up sl:800
	shot acme-wheel-up
	local pane_y=$((y1 - (y1 - AC_Y0) / 3)) down up back
	down=$(region_same_in acme-wheel-before acme-wheel-down "$AC_X0" "$pane_y" "$x1" "$y1")
	up=$(region_same_in acme-wheel-down acme-wheel-up "$AC_X0" "$pane_y" "$x1" "$y1")
	back=$(region_same_in acme-wheel-before acme-wheel-up "$AC_X0" "$pane_y" "$x1" "$y1")
	acme_check wheel "$({ [ "${down:-0}" -gt 0 ] || [ "${up:-0}" -gt 0 ]; } 2>/dev/null && echo 1)" \
		"down changed $down px, up changed $up px, up-vs-before $back px (0 = back where it was)"

	# Resize by the bottom-right corner, leaving a strip of the shell to click.
	local dx=$(((SX1 - AX1) * 2 / 3)) dy=$((4 * AC_LH))
	local nx1=$((AX1 + dx)) ny1=$((AY1 + dy))
	shot acme-before-resize
	input "mv:$((AX1 - 1)),$((AY1 - 1))" sl:150 bd:left sl:150 "mv:$((nx1 - 1)),$((ny1 - 1))" sl:400 bu:left sl:2000
	shot acme-resized
	local ntag nbody
	ntag=$(qmp pixel $((nx1 - b - 10)) $((AC_Y0 + 2)) 2>/dev/null || echo unknown)
	nbody=$(qmp pixel $((nx1 - b - 10)) $((ny1 - b - 10)) 2>/dev/null || echo unknown)
	acme_check resize_relayout "$([ "$ntag" = "$tagpx" ] && [ "$nbody" = "$bodypx" ] && echo 1)" \
		"tag colour at new right edge ($ntag) want ($tagpx); body at new bottom-right ($nbody) want ($bodypx)"
	meta acme_colors_resized "$(acme_colors acme-resized $((nx1 - b)) $((ny1 - b)))"
	AC_SHELL_X=$(((nx1 + SX1) / 2))
	acme_shell
	ev wins
	cp "$LAST_FILE" "$RUN/acme-wins-resized.txt"
	v=$(acme_wctl "$LAST_FILE")
	acme_check resize_rect "$([ "$v" = "$nx1 $ny1" ] && echo 1)" "wctl max=${v:-none} want $nx1 $ny1"

	# Exit (row tag): acme ends; its window keeps the rc that autolaunch typed `acme` into.
	acme_raise
	acme_click middle $((tx + 25 * cw + cw / 2)) "$AC_ROW_Y" 3000
	shot acme-exited
	v=$(qmp pixel $((AC_X0 + w * 3 / 4)) $((AC_Y0 + 2)) 2>/dev/null || echo unknown)
	acme_check exit_undrawn "$([ "$v" != "$tagpx" ] && echo 1)" "tag position now ($v), acme tag was ($tagpx)"
	acme_shell
	record_pids after-acme-exit
	n=$(acme_count "$RUN/procs-after-acme-exit.txt")
	acme_check exit_process "$([ "$n" = 0 ] && echo 1)" "$n acme process(es) after Exit; delta $(procs_delta before after-acme-exit)"
	ev wins
	cp "$LAST_FILE" "$RUN/acme-wins-exited.txt"
	local kept
	kept=$([ -n "$(acme_wctl "$LAST_FILE")" ] && echo kept || echo closed)
	meta acme_exit_window "$kept (rio autolaunch runs acme inside an rc window, so kept is expected)"

	# stdio: relaunch acme in that rc with stdout/stderr in files, Exit it, read them.
	if [ "$kept" = kept ]; then
		acme_raise
		send_line "acme >/tmp/r9ev/acme-stdio.out >[2]/tmp/r9ev/acme-stdio.err" || true
		sleep 8
		shot acme-relaunched
		v=$(qmp pixel $((AC_X0 + w * 3 / 4)) $((AC_Y0 + 2)) 2>/dev/null || echo unknown)
		meta acme_relaunch_tag_pixel "($v) acme tag ($tagpx)"
		acme_click middle $((tx + 25 * cw + cw / 2)) "$AC_ROW_Y" 3000
		shot acme-relaunch-exited
		acme_shell
		ev acmestdio
		cp "$LAST_FILE" "$RUN/acme-stdio.txt"
		f="$RUN/acme-stdio.txt"
		acme_check stdio_out_empty "$(grep -q 'acme-stdio.out=empty' "$f" && echo 1)" "$(grep -o 'acme-stdio.out=[a-z]*' "$f" || echo unreadable)"
		awk '/^R9EV-STDIO-ERR-BEGIN/ { on = 1; next } /^R9EV-STDIO-ERR-END/ { on = 0 } on' "$f" >"$RUN/acme-stdio-err.txt"
		n=$(LC_ALL=C tr -d '\n\t\r -~' <"$RUN/acme-stdio-err.txt" | wc -c | tr -d ' ')
		acme_check stdio_err_text "$([ "$n" = 0 ] && grep -q 'acme-stdio.err=\(empty\|nonempty\)' "$f" && echo 1)" "$n non-text byte(s) on stderr"
		record_pids after-relaunch-exit
		n=$(acme_count "$RUN/procs-after-relaunch-exit.txt")
		acme_check relaunch_exit_process "$([ "$n" = 0 ] && echo 1)" "$n acme process(es) after the second Exit"
	else
		acme_check stdio_out_empty 0 "not run: acme's window closed on Exit"
	fi
	n=$(tr -d '\r' <"$SERIAL_LOG" | grep -a -c '9P2000' || true)
	acme_check serial_no_9p "$([ "$n" = 0 ] && echo 1)" "$n line(s) with 9P2000 in serial.log"
	meta acme_checks "$(grep -a -c '^acme_check_.*=PASS' "$RUN/meta.txt") PASS, $(grep -a -c '^acme_check_.*=FAIL' "$RUN/meta.txt") FAIL"
	local acme_pass acme_fail
	acme_pass=$(grep -a -c '^acme_check_.*=PASS' "$RUN/meta.txt" || true)
	acme_fail=$(grep -a -c '^acme_check_.*=FAIL' "$RUN/meta.txt" || true)
	if [ "$acme_fail" = 0 ] && [ "$acme_pass" -ge 19 ]; then
		meta E_ACME_1 "PASS: acme_checks=$acme_pass PASS, $acme_fail FAIL"
	else
		meta E_ACME_1 "FAIL: acme_checks=$acme_pass PASS, $acme_fail FAIL"
	fi

	meta commands_needing_retype "$(grep -c 'NO-BEGIN-RETRIED' "$RUN/commands.txt" || true) of $SEQ"
	meta finished_utc "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
	n=$(grep -c 'status=\(TIMEOUT\|NOT-STARTED\)' "$RUN/commands.txt" || true)
	log "boot ${XRES}x$YRES: acme case done; shutting down"
	stop_boot
	if [ "$n" -gt 0 ]; then
		meta outcome "incomplete($n guest commands timed out; see commands.txt)"
		return 1
	fi
	meta outcome recorded
}

# --- the sam and plumber case (R9_EVIDENCE_CASE=samplumb) -----------------
#
# Plumber checks are r9ev commands in rio's startup rc window. sam runs in a new
# rio window swept at the lower right; samterm's command layer is the top fifth of
# it and a B3 click below that layer gives a file the rest. The shell is focused
# by a click on its strip right of acme and above sam, sam by its command layer's
# exposed right end.

sp_check() { meta "$1_check_$2" "$([ "$3" = 1 ] && echo PASS || echo FAIL): $4"; }
sp_count() { awk -v n="$2" '$1 == n' "$1" 2>/dev/null | wc -l | tr -d ' '; }
sp_shell() { input "mv:$SP_SHELL_X,$SP_SHELL_Y" sl:100 bd:left sl:80 bu:left sl:800; }
sp_click() { input "mv:$2,$3" sl:150 "bd:$1" sl:80 "bu:$1" sl:"${4:-1500}"; }
sp_val() { sed -n "s/^$1=//p" "$2" | head -1; }
sp_gt0() { [ "${1:-0}" -gt 0 ] 2>/dev/null; }

samplumb_case() {
	local b=${R9_EVIDENCE_ACME_BORDER:-4} f v p n d1 d2
	local samfile=/tmp/r9ev/sam.txt plumbfile=/usr/glenda/lib/profile
	meta evidence_case "samplumb (sam/samterm and plumber; r9-rebuild and rio-side cases skipped)"

	# Plumber: the /srv post, $plumbsrv, and /mnt/plumb with rules, send and the ports.
	ev plumbinfo
	f="$RUN/plumb-info.txt"
	cp "$LAST_FILE" "$f"
	v=$(sp_val srv_post "$f")
	p=$(sp_val plumbsrv "$f")
	sp_check plumb srv "$(case "$v" in /srv/plumb.*) grep -q -F -x "srv_post=$p" "$f" && echo 1 ;; esac)" \
		"post=${v:-none} \$plumbsrv=${p:-unset} /env/plumbsrv=$(sp_val env_plumbsrv "$f")"
	n=$(sp_val mnt_plumb_entries "$f")
	sp_check plumb mnt "$(grep -q '^mnt_plumb_rules=present' "$f" && grep -q '^mnt_plumb_send=present' "$f" \
		&& grep -q '^mnt_plumb_edit=present' "$f" && [ "${n:-0}" -ge 3 ] 2>/dev/null && echo 1)" \
		"${n:-0} entries: $(sp_val mnt_plumb_ls "$f")"

	ev plumbrules
	f="$RUN/plumb-rules-read.txt"
	cp "$LAST_FILE" "$f"
	awk '/^R9EV-RULES-BEGIN/ { on = 1; next } /^R9EV-RULES-END/ { on = 0 } on' "$f" >"$RUN/plumb-rules.txt"
	sp_check plumb rules "$(grep -q '^rules_nonempty=yes' "$f" && grep -q '^rules_edit_port=yes' "$f" && echo 1)" \
		"$(wc -l <"$RUN/plumb-rules.txt" | tr -d ' ') line(s) read back; edit port $(sp_val rules_edit_port "$f"), Local rule $(sp_val rules_local "$f")"

	# A blocked `cat /mnt/plumb/edit` in the background gets `plumb -d edit <file>`.
	ev plumbedit "$plumbfile"
	f="$RUN/plumb-edit.txt"
	cp "$LAST_FILE" "$f"
	sp_check plumb edit_reader "$(grep -q '^edit_dst=yes' "$f" && grep -q '^edit_data=yes' "$f" && echo 1)" \
		"plumb status='$(sp_val plumb_status "$f")' src=$(sp_val edit_src "$f") dst=$(sp_val edit_dst "$f") data=$(sp_val edit_data "$f")$(grep -q '^reader_kill=failed' "$f" && echo ' (reader not killed)')"

	ev plumblocal
	f="$RUN/plumb-local.txt"
	cp "$LAST_FILE" "$f"
	v=$(sp_val local_out "$f")
	sp_check plumb local "$([ "$v" = r9ev-plumb-local ] && echo 1)" \
		"plumb status='$(sp_val plumb_status "$f")'; rc -c wrote '${v}'"
	meta plumb_checks "$(grep -a -c '^plumb_check_.*=PASS' "$RUN/meta.txt") PASS, $(grep -a -c '^plumb_check_.*=FAIL' "$RUN/meta.txt") FAIL"

	# sam: a new window over the lower right, leaving the shell's strip uncovered.
	ev samprep
	local qx0=$((XRES * 40 / 100)) qy0=$((YRES * 35 / 100)) qx1=$((XRES - 14)) qy1=$((YRES - 18))
	local cx0=$((qx0 + b)) cy0=$((qy0 + b)) cx1=$((qx1 - b)) cy1=$((qy1 - b))
	local cmdy1=$((cy0 + (cy1 - cy0) / 5))
	local sweepx=$(((cx0 + cx1) / 2)) sweepy=$((cmdy1 + 40))
	local wx=$((cx1 - 30)) wy=$((cmdy1 - 6)) ex=$((cx1 - 30)) ey=$((cy1 - 10))
	SP_SHELL_X=$(((AX1 + SX1) / 2))
	SP_SHELL_Y=$(((SY0 + qy0) / 2))
	meta sam_window "$qx0 $qy0 $qx1 $qy1 content=$cx0 $cy0 $cx1 $cy1 cmd_layer_bottom=$cmdy1 border=$b"
	meta sam_shell_click "$SP_SHELL_X $SP_SHELL_Y"
	new_window "$qx0" "$qy0" "$qx1" "$qy1"
	shot sam-blank-window
	send_line "sam $samfile" || true
	sleep 8
	shot sam-started
	meta sam_cmd_layer_colors "$(python3 -I "$HELPER" colors "$(shot_file sam-started)" "$cx0" "$cy0" "$cx1" "$cmdy1" 2>/dev/null || echo error)"
	meta sam_started_vs_blank_cmd_layer "$(region_same_in sam-blank-window sam-started "$cx0" "$cy0" "$cx1" "$cmdy1") px"

	# samterm sweeps the file's layer: a B3 click below the command layer.
	sp_click right "$sweepx" "$sweepy" 3000
	shot sam-file-layer
	d1=$(region_same_in sam-blank-window sam-file-layer $((cx0 + 20)) $((cmdy1 + 4)) "$cx1" "$cy1")
	v=$(python3 -I "$HELPER" colors "$(shot_file sam-file-layer)" "$cx0" "$cy0" "$cx1" "$cy1" 2>/dev/null || echo error)
	meta sam_colors_file_layer "$v"
	n=$(echo "$v" | sed -n 's/^distinct=\([0-9]*\).*/\1/p')
	sp_check sam draws "$(sp_gt0 "$d1" && [ "${n:-0}" -ge 2 ] && echo 1)" \
		"$d1 px of the file layer differ from the blank rc window; distinct=${n:-?}"

	# B3 held in the file layer shows the file menu; released far from it, nothing is chosen.
	local mx=$((cx0 + (cx1 - cx0) / 3)) my=$((cmdy1 + (cy1 - cmdy1) / 2))
	input "mv:$mx,$my" sl:150 bd:left sl:80 bu:left sl:400
	shot sam-before-menu
	input bd:right sl:"${R9_EVIDENCE_B3_HOLD:-800}"
	local tries=0 dmenu=0
	while [ "$tries" -lt "${R9_EVIDENCE_MENU_WAIT:-60}" ]; do
		shot sam-b3-menu
		dmenu=$(region_same_in sam-before-menu sam-b3-menu $((mx - 150)) $((my - 120)) $((mx + 150)) $((my + 120)))
		case "$dmenu" in ''|*[!0-9]*) dmenu=0 ;; esac
		[ "$dmenu" -gt 0 ] && break
		sleep 1
		tries=$((tries + 1))
	done
	input "mv:$((cx1 - 12)),$((cy1 - 8))" sl:300 bu:right sl:800
	shot sam-b3-released
	d1=$(region_same_in sam-before-menu sam-b3-menu $((mx - 150)) $((my - 120)) $((mx + 150)) $((my + 120)))
	d2=$(region_same_in sam-before-menu sam-b3-released $((mx - 150)) $((my - 120)) $((mx + 150)) $((my + 120)))
	sp_check sam b3_menu "$(sp_gt0 "$d1" && echo 1)" "$d1 px changed around ($mx,$my) while B3 held; $d2 px after release (0 = menu gone)"

	# Typing: B1 makes the file layer current, a second B1 below its text puts dot at the end.
	sp_click left "$ex" "$ey" 1500
	sp_click left "$ex" "$ey" 1500
	shot sam-before-typing
	input "text:r9evsamtyped~n" sl:1500
	shot sam-typed
	d1=$(region_same_in sam-before-typing sam-typed $((cx0 + 20)) "$cmdy1" "$cx1" "$cy1")
	sp_check sam typing "$(sp_gt0 "$d1" && echo 1)" "$d1 px changed in the file layer"

	# `w` typed at the end of the command layer.
	sp_click left "$wx" "$wy" 1500
	shot sam-before-w
	input "text:w~n" sl:2500
	shot sam-written
	meta sam_cmd_layer_after_w "$(region_same_in sam-before-w sam-written $((cx0 + 20)) "$cy0" "$cx1" "$cmdy1") px changed"

	sp_shell
	record_pids sam-running
	n=$(sp_count "$RUN/procs-sam-running.txt" sam)
	v=$(sp_count "$RUN/procs-sam-running.txt" samterm)
	sp_check sam running "$([ "$n" -ge 1 ] && [ "$v" -ge 1 ] && echo 1)" "$n sam and $v samterm process(es)"
	ev wins
	cp "$LAST_FILE" "$RUN/sam-wins.txt"
	meta sam_window_wctl_max "$(python3 -I "$HELPER" wctl "$RUN/sam-wins.txt" "$qx0" "$qy0" 2>/dev/null)"
	ev samfile
	f="$RUN/sam-file.txt"
	cp "$LAST_FILE" "$f"
	awk '/^R9EV-SAM-BEGIN/ { on = 1; next } /^R9EV-SAM-END/ { on = 0 } on' "$f" >"$RUN/sam-written.txt"
	sp_check sam write "$(grep -q '^sam_written=yes' "$f" && echo 1)" \
		"typed text $(grep -q '^sam_written=yes' "$f" && echo in || echo 'not in') $samfile; original lines $(sp_val sam_original "$f")"

	# Plumb into samterm: a delayed `plumb -d edit`, so it lands while sam has the
	# focus; samterm types `B <file>` into the command layer and wants a sweep.
	ev samplumb "${R9_EVIDENCE_SAM_PLUMB_DELAY:-6}" "$plumbfile"
	sp_click left "$wx" "$wy" 800
	shot sam-before-plumb
	sleep "${R9_EVIDENCE_SAM_PLUMB_WAIT:-9}"
	shot sam-plumbed
	d1=$(region_same_in sam-before-plumb sam-plumbed $((cx0 + 20)) "$cy0" "$cx1" "$cmdy1")
	sp_click right "$sweepx" "$sweepy" 3000
	shot sam-plumb-layer
	d2=$(region_same_in sam-plumbed sam-plumb-layer $((cx0 + 20)) $((cmdy1 + 4)) "$cx1" "$cy1")
	sp_shell
	ev samplumbed
	f="$RUN/sam-plumb.txt"
	cp "$LAST_FILE" "$f"
	sp_check sam plumb "$(sp_gt0 "$d1" && sp_gt0 "$d2" && grep -q '^plumb_status=$' "$f" && echo 1)" \
		"command layer changed $d1 px on the plumb; the swept layer changed $d2 px; plumb status='$(sp_val plumb_status "$f")'"

	# q at the end of the command layer (twice, as sam refuses the first q over changed files).
	sp_click left "$wx" "$wy" 1500
	sp_click left "$wx" "$wy" 1500
	input "text:q~n" sl:2000 "text:q~n" sl:3000
	shot sam-quit
	sp_shell
	record_pids after-sam-exit
	n=$(sp_count "$RUN/procs-after-sam-exit.txt" sam)
	v=$(sp_count "$RUN/procs-after-sam-exit.txt" samterm)
	sp_check sam exit_process "$([ "$n" = 0 ] && [ "$v" = 0 ] && echo 1)" \
		"$n sam and $v samterm process(es) after q; delta $(procs_delta sam-running after-sam-exit)"
	if [ "$n" != 0 ] || [ "$v" != 0 ]; then
		ev samkill
		cp "$LAST_FILE" "$RUN/sam-kill.txt"
	fi
	meta sam_checks "$(grep -a -c '^sam_check_.*=PASS' "$RUN/meta.txt") PASS, $(grep -a -c '^sam_check_.*=FAIL' "$RUN/meta.txt") FAIL"
	meta samplumb_checks "$(grep -a -c '^\(sam\|plumb\)_check_.*=PASS' "$RUN/meta.txt") PASS, $(grep -a -c '^\(sam\|plumb\)_check_.*=FAIL' "$RUN/meta.txt") FAIL"
	local plumb_core plumb_fail plumb_note sam_core sam_fail sam_note
	plumb_core=$(grep -a -cE '^plumb_check_(srv|mnt|local)=PASS' "$RUN/meta.txt" || true)
	plumb_fail=$(grep -a -cE '^plumb_check_(srv|mnt|local)=FAIL' "$RUN/meta.txt" || true)
	plumb_note=$(grep -a -E '^plumb_check_(rules|edit_reader)=' "$RUN/meta.txt" | tr '\n' ';')
	if [ "$plumb_core" = 3 ] && [ "$plumb_fail" = 0 ]; then
		meta E_PLUMB_1 "PASS: core=3/3 baseline_note=${plumb_note:-none}"
	else
		meta E_PLUMB_1 "FAIL: core=$plumb_core/3 baseline_note=${plumb_note:-none}"
	fi
	sam_core=$(grep -a -cE '^sam_check_(draws|b3_menu|typing|running|plumb)=PASS' "$RUN/meta.txt" || true)
	sam_fail=$(grep -a -cE '^sam_check_(draws|b3_menu|typing|running|plumb)=FAIL' "$RUN/meta.txt" || true)
	sam_note=$(grep -a -E '^sam_check_(write|exit_process)=' "$RUN/meta.txt" | tr '\n' ';')
	if [ "$sam_core" = 5 ] && [ "$sam_fail" = 0 ]; then
		meta E_SAM_1 "PASS: core=5/5 baseline_note=${sam_note:-none}"
	else
		meta E_SAM_1 "FAIL: core=$sam_core/5 baseline_note=${sam_note:-none}"
	fi

	meta commands_needing_retype "$(grep -c 'NO-BEGIN-RETRIED' "$RUN/commands.txt" || true) of $SEQ"
	meta finished_utc "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
	n=$(grep -c 'status=\(TIMEOUT\|NOT-STARTED\)' "$RUN/commands.txt" || true)
	log "boot ${XRES}x$YRES: samplumb case done; shutting down"
	stop_boot
	if [ "$n" -gt 0 ]; then
		meta outcome "incomplete($n guest commands timed out; see commands.txt)"
		return 1
	fi
	meta outcome recorded
}

# --- the DRAW sleeping-lock stress (R9_EVIDENCE_CASE=drawstress) ----------
#
# `r9ev drawstress` runs in rio's startup rc window: client `off` draws on a
# screen-sized off-screen image, client `win` on that window (with a `v` per
# write), and `drawstress fork` runs /bin/echo until the time is up. Every line
# carries guest epoch ms; the load window is the first write's start to the last
# one's end. Before the QLock, a write froze the other CPUs for its whole hold.

ds_check() { meta "drawstress_check_$1" "$([ "$2" = 1 ] && echo PASS || echo FAIL): $3"; }
ds_val() { sed -n "s/^$1=//p" "$RUN/drawstress-stats.txt" | head -1; }

drawstress_case() {
	local secs=${R9_EVIDENCE_DRAWSTRESS_SECS:-60} slack=${R9_EVIDENCE_DRAWSTRESS_SLACK:-300}
	local rate=${R9_EVIDENCE_DRAWSTRESS_MIN_RATE:-2} prints=${R9_EVIDENCE_DRAWSTRESS_MIN_PRINTS:-10}
	local tag f s v n w lim shape cap=$((secs + slack - 60))
	[ "$cap" -ge "$secs" ] || cap=$secs
	meta evidence_case "drawstress (DRAW sleeping-lock stress; r9-rebuild and rio-side cases skipped)"
	shape=$(sed -n 's/^== shape: *//p' "$RUN/boot.log" | head -1)
	ds_check smp4_hvf "$(echo "$shape" | grep -q 'accel=hvf' && echo "$shape" | grep -q 'smp=4$' && echo 1)" "shape: ${shape:-unknown}"
	shot drawstress-before

	# ev, with a shot mid-load and a timeout past the clients' last writes.
	SEQ=$((SEQ + 1))
	tag=$(printf 'e%03d' "$SEQ")
	send_line "/tmp/r9ev/bin/r9ev $tag drawstress $secs $cap" || true
	if ! wait_serial "R9EV-BEGIN $tag " 20; then
		echo "$tag drawstress $secs status=NO-BEGIN-RETRIED" >>"$RUN/commands.txt"
		SEQ=$((SEQ + 1))
		tag=$(printf 'e%03d' "$SEQ")
		send_line "/tmp/r9ev/bin/r9ev $tag drawstress $secs $cap" || true
	fi
	f="$RUN/guest/$tag-drawstress.txt"
	meta drawstress_started_utc "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
	sleep $((secs / 2))
	shot drawstress-mid
	if wait_serial "R9EV-END $tag " $((secs + slack)); then
		s=$(extract "$tag" "$f")
	else
		extract "$tag" "$f" >/dev/null
		s=TIMEOUT
	fi
	echo "$tag drawstress $secs status=$s" >>"$RUN/commands.txt"
	meta drawstress_finished_utc "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
	shot drawstress-after
	cp "$f" "$RUN/drawstress.txt"
	python3 -I "$HELPER" drawstress "$f" >"$RUN/drawstress-stats.txt" 2>/dev/null || echo 'parse=error' >>"$RUN/drawstress-stats.txt"
	while IFS= read -r v; do meta "drawstress_${v%%=*}" "${v#*=}"; done <"$RUN/drawstress-stats.txt"
	grep -a '^drawstress: ' "$f" >"$RUN/drawstress-summary.txt" || true
	meta drawstress_summary "$(tr '\n' ';' <"$RUN/drawstress-summary.txt")"

	ds_check frame "$([ "$s" = ok ] && grep -q '^drawstress=finished' "$f" && echo 1)" "r9ev drawstress status=$s"
	n=$(grep -a -c 'R9DS-DRAW off ' "$f" || true)
	w=$(grep -a -c 'R9DS-DRAW win ' "$f" || true)
	v=$(ds_val max_write_ms)
	ds_check draw_load "$([ "$n" -ge 1 ] && [ "$w" -ge 1 ] && [ "${v:-0}" -ge 250 ] 2>/dev/null && echo 1)" \
		"off $n and win $w 256 KiB write(s); longest ${v:-?} ms; load window $(ds_val load_ms) ms"
	v=$(ds_val first_overlap_ms)
	n=$(ds_val max_peer_completions)
	ds_check competing_writes "$([ "${v:-0}" -gt 0 ] && [ "${n:-2}" -le 1 ] && echo 1)" \
		"first writes overlap ${v:-?} ms; at most ${n:-?} peer completions during one write (want <= 1)"
	ds_check clients_exit "$(grep -q '^drawstress-exit off status=$' "$f" && grep -q '^drawstress-exit win status=$' "$f" \
		&& grep -q '^drawstress: draw off done' "$f" && grep -q '^drawstress: draw win done' "$f" && echo 1)" \
		"$(grep -a '^drawstress-exit \(off\|win\)' "$f" | tr '\n' ' ')"
	ds_check fork_exit "$(grep -q '^drawstress-exit fork status=$' "$f" && grep -q '^drawstress: fork done .* failed=0 ' "$f" && echo 1)" \
		"$(grep -a '^drawstress: fork done' "$f" || echo 'no fork summary')"
	# The fork job runs until both clients are done, so the load window has no unwatched tail.
	ds_check fork_covers_load "$(grep -q '^drawstress: fork done .* until=met' "$f" && echo 1)" \
		"fork job $(sed -n 's/^drawstress: fork done .* until=\([a-z-]*\).*/\1/p' "$f" | head -1) (cap $cap s); clients' first writes at $(ds_val draw_first_ms) ms into the load"
	n=$(ds_val forks_in_load)
	ds_check prints_during_load "$([ "${n:-0}" -ge "$prints" ] 2>/dev/null && echo 1)" \
		"${n:-0} R9DS-FORK line(s) in serial.log inside the load window (want >= $prints)"
	v=$(ds_val per_sec_in_load)
	ds_check fork_rate "$(awk -v r="${v:-0}" -v m="$rate" 'BEGIN { exit !(r >= m) }' && echo 1)" \
		"${v:-0} forks/s in the load window (want >= $rate); $(ds_val forks_total) in all"
	v=$(ds_val max_write_ms)
	lim=${R9_EVIDENCE_DRAWSTRESS_MAX_GAP_MS:-$((${v:-0} / 2))}
	v=$(ds_val max_gap_ms)
	[ "${lim:-0}" -ge 1000 ] 2>/dev/null || lim=1000
	ds_check fork_gap "$([ "${v:-999999}" -le "$lim" ] 2>/dev/null && echo 1)" \
		"longest fork gap ${v:-?} ms in the load window (want <= $lim; a frozen CPU set shows about one write)"
	n=$(tr -d '\r' <"$f" | grep -a -c -E 'WATCHDOG|wedgedbg|panicked at|stuck for|deadlock' || true)
	v=$(tr -d '\r' <"$SERIAL_LOG" | grep -a -c -E 'WATCHDOG|wedgedbg|panicked at|stuck for|deadlock' || true)
	ds_check no_wedge "$([ "$n" = 0 ] && echo 1)" "$n watchdog/wedge/panic line(s) during the stress; $v in the whole serial.log"
	meta drawstress_screen_before_vs_mid "$(region_same_in drawstress-before drawstress-mid 0 0 "$XRES" "$YRES") px"
	meta drawstress_shell_before_vs_after "$(region_same_in drawstress-before drawstress-after "$SX0" "$SY0" "$SX1" "$SY1") px (win client painted it)"

	# Afterwards rio still takes the typed command and rc still answers it.
	record_pids after-drawstress
	shot drawstress-rc-answered
	v=$(region_same_in drawstress-after drawstress-rc-answered "$SX0" "$SY0" "$SX1" "$SY1")
	ds_check desktop_responsive "$([ "$LAST_STATUS" = ok ] && [ "${v:-0}" -gt 0 ] 2>/dev/null && echo 1)" \
		"r9ev ps status=$LAST_STATUS; $v px of the shell window changed"
	n=$(awk '$1 == "drawstress"' "$RUN/procs-after-drawstress.txt" 2>/dev/null | wc -l | tr -d ' ')
	ds_check no_leftover "$([ "$n" = 0 ] && echo 1)" "$n drawstress process(es) after; delta $(procs_delta before after-drawstress)"
	meta drawstress_checks "$(grep -a -c '^drawstress_check_.*=PASS' "$RUN/meta.txt") PASS, $(grep -a -c '^drawstress_check_.*=FAIL' "$RUN/meta.txt") FAIL"

	meta commands_needing_retype "$(grep -c 'NO-BEGIN-RETRIED' "$RUN/commands.txt" || true) of $SEQ"
	meta finished_utc "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
	n=$(grep -c 'status=\(TIMEOUT\|NOT-STARTED\)' "$RUN/commands.txt" || true)
	log "boot ${XRES}x$YRES: drawstress case done; shutting down"
	stop_boot
	if [ "$n" -gt 0 ]; then
		meta outcome "incomplete($n guest commands timed out; see commands.txt)"
		return 1
	fi
	meta outcome recorded
}

log "evidence: $OUT"
first=1
failed=0
for res in $RESOLUTIONS; do
	case "$res" in *x*) ;; *) err "resolution '$res': want WxH" ;; esac
	full=$first
	if [ "$FULL_ALL" = 1 ]; then full=1; fi
	if ! boot "$res" "$full"; then
		log "boot $res did not complete; see $OUT/$res/meta.txt"
		failed=$((failed + 1))
	fi
	first=0
done
{
	echo "revision=$REV dirty=$DIRTY"
	echo "Nothing here is a gate verdict: owners review shots/, mouse-traces.txt, pids-*.txt and meta.txt."
	echo "extended_input (B1 /dev/draw/mousex) and named_damage (B2 #i/<id>/damage) are recorded as observed."
	[ "$EVIDENCE_CASE" != default ] || [ "$NO_WHEEL" = 1 ] || echo "wheel.enable option: wheel_check_option_* lines in the first resolution's meta.txt."
	[ "$EVIDENCE_CASE" != acme ] || echo "case=acme (H22): acme_check_* lines in <res>/meta.txt; guest records in acme-*.txt."
	[ "$EVIDENCE_CASE" != samplumb ] || echo "case=samplumb: plumb_check_* and sam_check_* lines in <res>/meta.txt; guest records in plumb-*.txt and sam-*.txt."
	[ "$EVIDENCE_CASE" != drawstress ] || echo "case=drawstress: drawstress_check_* lines in <res>/meta.txt; the guest frame in drawstress.txt, its numbers in drawstress-stats.txt."
} >"$OUT/README.txt"
if [ "$NO_MOUSEX" = 1 ]; then
	echo "H21 no-extended-input run: see mouse-traces-legacy.txt, traces-vs-extended.txt, nomousex.txt, modifier-warnings.txt." >>"$OUT/README.txt"
	[ "$NO_WHEEL" != 1 ] || echo "H21 no-wheel run (wheelstrip over /dev/mouse): wheel_check_* in <res>/meta.txt, nowheel.txt." >>"$OUT/README.txt"
	for log_file in "$OUT"/*/serial.log; do
		[ -f "$log_file" ] || continue
		printf 'modifier_warnings_whole_boot=%s (exactly 1 expected)\n' \
			"$(grep -a -c 'modifier mouse bindings ignored' "$log_file" || true)" >>"$(dirname "$log_file")/meta.txt"
	done
fi
log "evidence written to $OUT"
if [ "$failed" -gt 0 ]; then
	echo "desktop-evidence: $failed boot(s) did not complete the live script" >&2
	exit 1
fi
