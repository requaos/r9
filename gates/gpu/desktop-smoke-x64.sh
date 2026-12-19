#!/usr/bin/env bash
# gates/gpu/desktop-smoke-x64.sh — the q35 desktop kernel's smoke (plan
# 14-02's T5): the host-mode scanout and its resize, the VirtIO keyboard
# and tablet, and the sound card, on one boot of the chain image.
#
# Builds the q35desktop profile (aarch64's config_virtdesktop.toml twin:
# the shell's device set plus gpu and audio), composes the chain image's
# ISO, and boots it with the gl device at a size the host names, the
# keyboard, the tablet and the sound card.  The serial capture must carry:
#
#   1. the PCI walk's lines: the gpu, the keyboard and the tablet found
#   2. the scanout's size: `gpu_res=` from the boot string when it names
#      one, else the host's own mode
#   3. `gpu: boot check PASS` and `audio: boot check PASS`
#   4. the keyboard reaches /dev/cons — a line typed through QEMU's QMP
#      `input-send-event` (never the serial line) runs at rc's prompt and
#      prints its marker
#   5. the tablet reaches /dev/draw/mousex — a reader's records carry the
#      positions injected the same way.  The chain image's namespace has
#      no /dev/draw (the desktop's namespace file is what binds #i there,
#      xtask/fixtures/desktop/namespace), so the gate binds #i after /dev
#      and reads the same file as /dev/mousex.
#   6. the scanout follows the host — under a GTK window on Xvfb a reader
#      of mousex gets a resize record after each time the window is made
#      a different size.  The GTK UI reports a mode as its window's client
#      area in units of its own scale (on the devshell's host, half its
#      window's pixels less the menubar), so a record answers a resize by
#      its size — the window's width over an integral scale, the height
#      less the same menubar — and must be seen before the next resize is
#      made: the device's config holds one pending display event, and a
#      resize the guest has not read is superseded by the next.  Under a
#      GTK window the kernel's first size is whichever it asks for first,
#      the device's nominal mode or the window's own; either is accepted.
#
# Legs:
#   bootargs  the gl device at the host's size, the boot string naming
#             another: the scanout takes the boot string's size
#   host      the same device, no `gpu_res=`: the scanout takes the host's
#   resize    the same boot under a GTK window on Xvfb: the resize records
#   control   the bootargs boot WITHOUT the two input devices: the walk
#             says so, and the same injections print none of the markers
#             — they cannot come from anywhere but the VirtIO devices
#
# The three sizes (the host's, the boot string's and the kernel's 1024x768
# fallback) must differ pairwise, so no leg's line can be another's.
#
# Typing: the client sends each key event as a QMP batch, and a batch is two
# entries in the guest's event queue of 64, which the kernel's tick drains.
# Under TCG the guest falls behind the client's pace (12 ms a batch) and QEMU
# drops the event that finds no buffer — measured 2026-12-19 with QEMU's trace
# event virtio_input_queue_full: 23 drops in 40 lines under TCG at that pace,
# none under KVM even with no pause — so a line can come out short.  The gate
# types a line in pieces with a pause after each, reads the console's echo
# back, and types a line again whose echo is not whole.
#
# Env:
#   R9_ROOT        the checkout (default $PWD)
#   R9_GATE_OUT    captures and ISO staging (default target/gates/gpu/desktop-x64)
#   R9_ACCEL       kvm (default) | tcg — tcg boots as qemu64
#   R9_GPU_DEVICE  virtio-gpu-gl-pci (default: blob+venus+hostmem under
#                  R9_GPU_DISPLAY) | virtio-gpu-pci (the software device,
#                  under -display none)
#   R9_GPU_DISPLAY the gl device's -display (default egl-headless)
#   R9_GPU_HOSTMEM the gl device's hostmem (default 256M)
#   R9_XRES R9_YRES  the device's size — the host's mode (default 1600x900)
#   R9_GPU_RES     the bootargs leg's `gpu_res=` (default 1152x864)
#   R9_SMP         the -smp count (default 2)
#   R9_LEGS        the legs to run (default: bootargs host resize control)
#   R9_XVFB_DISPLAY   the resize leg's X display (default :99)
#   R9_RESIZE_SIZES   the resize leg's two window sizes, WxH (default
#                  1300x950 1600x1000)
#   R9_TYPE_PIECE  characters in a typed piece (default 4)
#   R9_TYPE_PAUSE  milliseconds after a typed piece (default 400)
#   R9_ISO_BUILDER the flake's r9-iso-builder (x86_64-linux only;
#                  default: `nix build .#iso-builder` when on Linux)
#   R9_BOOT_TIMEOUT   seconds a boot may take to reach the prompt (default 180)
#   R9_INPUT_TIMEOUT  seconds an injected line may take to answer (default 30)
#
# runtime inputs: the Rust toolchain (cargo xtask), qemu, python3 (the QMP
# input client) and the core text tools; Xvfb and xdotool for the resize leg.
#
# usage: nix develop --command gates/gpu/desktop-smoke-x64.sh

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/gpu/desktop-x64}"
R9_ACCEL="${R9_ACCEL:-kvm}"
R9_GPU_DEVICE="${R9_GPU_DEVICE:-virtio-gpu-gl-pci}"
R9_GPU_DISPLAY="${R9_GPU_DISPLAY:-egl-headless}"
R9_GPU_HOSTMEM="${R9_GPU_HOSTMEM:-256M}"
R9_XRES="${R9_XRES:-1600}"
R9_YRES="${R9_YRES:-900}"
R9_GPU_RES="${R9_GPU_RES:-1152x864}"
R9_SMP="${R9_SMP:-2}"
R9_LEGS="${R9_LEGS:-bootargs host resize control}"
R9_XVFB_DISPLAY="${R9_XVFB_DISPLAY:-:99}"
R9_RESIZE_SIZES="${R9_RESIZE_SIZES:-1300x950 1600x1000}"
R9_TYPE_PIECE="${R9_TYPE_PIECE:-4}"
R9_TYPE_PAUSE="${R9_TYPE_PAUSE:-400}"
R9_BOOT_TIMEOUT="${R9_BOOT_TIMEOUT:-180}"
R9_INPUT_TIMEOUT="${R9_INPUT_TIMEOUT:-30}"
mkdir -p "$R9_GATE_OUT"

err() { echo "error: $*" >&2; exit 1; }
note() { echo "== $*"; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
command -v cargo >/dev/null || err "cargo is not on PATH — run inside nix develop"
command -v qemu-system-x86_64 >/dev/null || err "qemu-system-x86_64 is not on PATH"
command -v python3 >/dev/null || err "python3 is not on PATH — the QMP input client needs it"
QMP_CLIENT="$R9_ROOT/nix/gates/desktop-evidence-qmp.py"
[ -f "$QMP_CLIENT" ] || err "$QMP_CLIENT is missing — the QMP input client is part of this checkout"
if [ "$(uname -s)" != "Linux" ] || [ "$(uname -m)" != "x86_64" ]; then
	err "this gate boots the q35 channel (grub-mkrescue i386-pc): it needs an x86_64-linux host"
fi

# The device QEMU receives and the display it needs: the software device
# boots with no display; the gl device needs a GL one, and offers the
# Venus bits only when asked for them.
GPU_DISPLAY=none
case "$R9_GPU_DEVICE" in
	virtio-gpu-pci) ;;
	virtio-gpu-gl-pci)
		GPU_DISPLAY="$R9_GPU_DISPLAY"
		R9_GPU_DEVICE="virtio-gpu-gl-pci,blob=true,venus=true,hostmem=$R9_GPU_HOSTMEM"
		;;
	*) err "R9_GPU_DEVICE=$R9_GPU_DEVICE: want virtio-gpu-pci|virtio-gpu-gl-pci" ;;
esac
GPU_DEV="$R9_GPU_DEVICE,xres=$R9_XRES,yres=$R9_YRES"

check_size() { # check_size W H WHAT
	case "$1" in ''|*[!0-9]*) err "$3 width '$1': want a number" ;; esac
	case "$2" in ''|*[!0-9]*) err "$3 height '$2': want a number" ;; esac
	[ "$1" -ge 64 ] && [ "$1" -le 3840 ] || err "$3 width $1: want 64..3840"
	[ "$2" -ge 64 ] && [ "$2" -le 2160 ] || err "$3 height $2: want 64..2160"
}
check_size "$R9_XRES" "$R9_YRES" "the host's mode"
case "$R9_GPU_RES" in
	*x*|*X*) ;;
	*) err "R9_GPU_RES='$R9_GPU_RES': want WxH" ;;
esac
RES_W="${R9_GPU_RES%%[xX]*}"
RES_H="${R9_GPU_RES##*[xX]}"
check_size "$RES_W" "$RES_H" "R9_GPU_RES"
HOST_MODE="${R9_XRES}x${R9_YRES}"
for other in "$HOST_MODE" 1024x768; do
	[ "$R9_GPU_RES" != "$other" ] || err "R9_GPU_RES=$R9_GPU_RES must differ from the host's mode and the kernel's 1024x768 fallback"
done
[ "$HOST_MODE" != 1024x768 ] || err "the host's mode $HOST_MODE must differ from the kernel's 1024x768 fallback"
case "$R9_ACCEL" in
	kvm) R9_CPU=host ;;
	tcg) R9_CPU=qemu64 ;;
	*) err "R9_ACCEL=$R9_ACCEL: want kvm|tcg" ;;
esac
case "$R9_TYPE_PIECE" in ''|*[!0-9]*) err "R9_TYPE_PIECE='$R9_TYPE_PIECE': want a number" ;; esac
[ "$R9_TYPE_PIECE" -ge 1 ] && [ "$R9_TYPE_PIECE" -le 8 ] || err "R9_TYPE_PIECE=$R9_TYPE_PIECE: want 1..8 (a piece is two queue entries a character, of 64)"
case "$R9_TYPE_PAUSE" in ''|*[!0-9]*) err "R9_TYPE_PAUSE='$R9_TYPE_PAUSE': want a number" ;; esac

# --- step 1: the kernel and the image -----------------------------------

note "building the q35desktop kernel"
( cd "$R9_ROOT" && cargo xtask build --arch x86-64 --config q35desktop )
KERNEL="$R9_ROOT/target/x86_64-unknown-none-elf/debug/x86_64"
[ -s "$KERNEL" ] || err "kernel missing at $KERNEL"

note "assembling the chain image"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain )
BOOT_PAQ="$R9_ROOT/target/images/x86_64/chain.paq"
[ -s "$BOOT_PAQ" ] || err "$BOOT_PAQ missing/empty after assembly"

builder="${R9_ISO_BUILDER:-}"
if [ -z "$builder" ]; then
	builder=$( cd "$R9_ROOT" && nix build .#iso-builder --no-link --print-out-paths 2>/dev/null | tail -1 )/bin/r9-iso-builder || true
fi
[ -x "$builder" ] || err "R9_ISO_BUILDER is not executable; set it or run on an x86_64-linux host"
case " $R9_LEGS " in
	*" resize "*)
		command -v Xvfb >/dev/null || err "Xvfb is not on PATH — the resize leg needs it"
		command -v xdotool >/dev/null || err "xdotool is not on PATH — the resize leg needs it"
		case "$R9_XVFB_DISPLAY" in
			:[0-9]*) ;;
			*) err "R9_XVFB_DISPLAY='$R9_XVFB_DISPLAY': want :N" ;;
		esac
		set -- $R9_RESIZE_SIZES
		[ "$#" -eq 2 ] || err "R9_RESIZE_SIZES='$R9_RESIZE_SIZES': want two sizes, WxH each"
		check_size "${1%x*}" "${1#*x}" "R9_RESIZE_SIZES"
		check_size "${2%x*}" "${2#*x}" "R9_RESIZE_SIZES"
		[ "${1%x*}" -ne "${2%x*}" ] || err "R9_RESIZE_SIZES='$R9_RESIZE_SIZES': the two widths must differ"
		;;
esac

# --- the legs -------------------------------------------------------------

QEMU_PID=
XVFB_PID=
# shellcheck disable=SC2329  # invoked via trap below
cleanup() {
	if [ -n "$QEMU_PID" ]; then
		kill "$QEMU_PID" 2>/dev/null || true
		wait "$QEMU_PID" 2>/dev/null || true
		QEMU_PID=
	fi
	if [ -n "$XVFB_PID" ]; then
		kill "$XVFB_PID" 2>/dev/null || true
		wait "$XVFB_PID" 2>/dev/null || true
		XVFB_PID=
	fi
}
trap cleanup EXIT

# wait_until SECONDS COMMAND... — true once COMMAND succeeds; false at the
# deadline, or once the guest has gone.
wait_until() {
	local deadline=$((SECONDS + $1))
	shift
	while [ "$SECONDS" -lt "$deadline" ]; do
		if "$@" >/dev/null 2>&1; then return 0; fi
		if [ -n "$QEMU_PID" ] && ! kill -0 "$QEMU_PID" 2>/dev/null; then return 1; fi
		sleep 0.2
	done
	return 1
}

has() { grep -a -q -E -- "$1" "$2"; } # has REGEX LOG
# Both counters answer 0 without failing: under pipefail a grep that finds
# nothing would otherwise take an assignment down with it.
occurrences() { { grep -a -o -E -- "$1" "$2" || true; } | wc -l; } # occurrences REGEX LOG
at_prompt() { [ "$(tail -c 2 "$1" | tr -d '\r\n')" = "% " ]; }
kbd_line_ran() { [ "$(occurrences KBD-T5-OK "$1")" -ge 2 ]; } # its echo, then its output
# The resize records a reader printed, from the typed reader's line on.
resize_records() { { sed -n '/dd -bs 54/,$p' "$1" | grep -a -o -E "r +[0-9]+ +[0-9]+ +0 +[0-9]+" || true; }; }
resize_sizes() { resize_records "$1" | awk '{print $2, $3}'; } # LOG
# The first record after SKIP others that answers for a window of WxH, printing
# `w h scale menubar`; nothing and 1 when there is none yet.  The GTK UI
# reports a mode as its window's client area in units of its own scale: the
# width over an integral scale, the height less the menubar's.  The first
# resize learns the two (SCALE 0); a later one must repeat them.  So a record
# is a resize's by its size — the window's opening leaves a record too, and it
# cannot stand in for a resize of another width.
resize_fit() { # resize_fit LOG W H SCALE MENUBAR SKIP
	local w h s m d
	while read -r w h; do
		[ "$w" -gt 0 ] && [ "$h" -gt 0 ] || continue
		s=$(( ($2 + w / 2) / w ))
		[ "$s" -ge 1 ] || continue
		d=$(( $2 - s * w ))
		[ "${d#-}" -le 1 ] || continue
		m=$(( $3 - s * h ))
		if [ "$4" -eq 0 ]; then
			[ "$m" -ge 0 ] && [ "$m" -lt $(( $3 / 2 )) ] || continue
		else
			d=$(( m - $5 ))
			[ "$s" -eq "$4" ] && [ "${d#-}" -le 1 ] || continue
		fi
		echo "$w $h $s $m"
		return 0
	done < <(resize_sizes "$1" | tail -n +"$(( $6 + 1 ))")
	return 1
}
window_size() { xdotool getwindowgeometry --shell "$1" | awk -F= '$1 == "WIDTH" { w = $2 } $1 == "HEIGHT" { h = $2 } END { print w + 0, h + 0 }'; } # WINDOW
both_moves() { has "m +100 +100 +0 +[0-9]+" "$1" && has "m +600 +400 +0 +[0-9]+" "$1"; } # LOG
# The scanout's size the tablet's pixels are scaled to (inject's).
SCREEN_W=0
SCREEN_H=0
inject() { # inject SOCK STEPS... — through QMP, never the serial line
	local sock="$1"
	shift
	python3 -I "$QMP_CLIENT" input "$sock" "$SCREEN_W" "$SCREEN_H" "$@"
}

# --- typing a line, whole ---------------------------------------------------
# The steps that type TEXT (no newline; `_` is a space) in pieces of
# R9_TYPE_PIECE characters with a pause after every piece but the last.
type_steps() { # type_steps TEXT
	local text="$1" out=() at=0
	while [ "$at" -lt "${#text}" ]; do
		out+=("text:${text:at:R9_TYPE_PIECE}")
		at=$((at + R9_TYPE_PIECE))
		[ "$at" -ge "${#text}" ] || out+=("sl:$R9_TYPE_PAUSE")
	done
	printf '%s\n' "${out[@]}"
}
# The console has echoed TEXT whole at least N times.  The kernel's
# `sched: switch` marker lines are lifted out of the capture first — both as
# they stand between two lines and as they would cut one echo in two — so
# the count is the larger of the two readings.
echo_whole() { # echo_whole LOG TEXT N
	local want="% ${2//_/ }" between inside
	between=$(sed -z 's/sched: switch [0-9]*->[0-9]*\r\n//g' "$1" | tr -d '\r' \
		| { grep -a -c -x -F -- "$want" || true; })
	inside=$(sed -z 's/\r\nsched: switch [0-9]*->[0-9]*\r\n//g' "$1" | tr -d '\r' \
		| { grep -a -c -x -F -- "$want" || true; })
	[ "$between" -ge "$3" ] || [ "$inside" -ge "$3" ]
}
# Type one command line whole and give it its newline; returns 1 when five
# attempts did not.  The prompt is waited for first: the console echoes a
# character as it arrives, so a line typed while rc is still busy would have
# that command's output in the middle of its echo.  A line is typed without
# its newline and only a whole echo gets one (the event queue is empty by
# then, so the Return cannot be the event a full queue drops); a short echo
# is submitted as it is — its command fails — and the line is typed again.
# With CHECK (a command run as `CHECK LOG`) a line whose effect is not on the
# wire after its newline gets the newline once more before it is typed again.
type_line() { # type_line SOCK LOG TEXT [CHECK...]
	local sock="$1" log="$2" text="$3" try whole=0
	shift 3
	for try in 1 2 3 4 5; do
		if ! wait_until "$R9_INPUT_TIMEOUT" at_prompt "$log"; then
			note "no prompt within ${R9_INPUT_TIMEOUT}s before the line was typed"
			return 1
		fi
		inject "$sock" $(type_steps "$text")
		if wait_until "$R9_INPUT_TIMEOUT" echo_whole "$log" "$text" "$((whole + 1))"; then
			whole=$((whole + 1))
			inject "$sock" "kt:ret"
			if [ "$#" -eq 0 ]; then return 0; fi
			wait_until "$R9_INPUT_TIMEOUT" "$@" "$log" && return 0
			note "the typed line's effect is not on the wire after its newline: the newline once more"
			inject "$sock" "kt:ret"
			wait_until "$R9_INPUT_TIMEOUT" "$@" "$log" && return 0
			note "still not: the line is typed again"
		else
			note "the typed line's echo is not whole (attempt $try): it is submitted as it is and typed again"
			inject "$sock" "kt:ret"
			wait_until 10 at_prompt "$log" || note "no prompt 10 s after the newline"
		fi
	done
	return 1
}

run_leg() { # run_leg LEG WITH-INPUT(yes|no) APPEND
	local leg="$1" with_input="$2" append="$3"
	local dir="$R9_GATE_OUT/$leg"
	rm -rf "$dir"
	mkdir -p "$dir"
	local log="$dir/serial.log" sock="$dir/qmp.sock"
	local append_args=()
	[ -z "$append" ] || append_args=( "--append=$append" )
	"$builder" "$KERNEL" "$dir" ${append_args[@]+"${append_args[@]}"} "$BOOT_PAQ" bootfs.paq >"$dir/iso.log" 2>&1 \
		|| { cat "$dir/iso.log"; err "$leg: the iso-builder failed"; }
	[ -s "$dir/boot.iso" ] || err "$leg: no boot.iso"
	local input=()
	if [ "$with_input" = yes ]; then
		input=( -device virtio-keyboard-pci,disable-legacy=on -device virtio-tablet-pci,disable-legacy=on )
	fi
	# The resize leg needs a window the host can resize: GTK on its own X
	# server (with gl for the gl device).
	local display="$GPU_DISPLAY" xsock="/tmp/.X11-unix/X${R9_XVFB_DISPLAY#:}"
	if [ "$leg" = resize ]; then
		case "$R9_GPU_DEVICE" in
			virtio-gpu-gl-pci,*) display="gtk,gl=on" ;;
			*) display=gtk ;;
		esac
		[ -S "$xsock" ] && err "the resize leg: $xsock exists — another X server is on $R9_XVFB_DISPLAY (set R9_XVFB_DISPLAY)"
		Xvfb "$R9_XVFB_DISPLAY" -screen 0 1920x1200x24 -nolisten tcp >"$dir/xvfb.log" 2>&1 &
		XVFB_PID=$!
		for _ in $(seq 1 40); do
			[ -S "$xsock" ] && break
			sleep 0.25
		done
		[ -S "$xsock" ] || { cat "$dir/xvfb.log" >&2; err "$leg: Xvfb gave no socket on $R9_XVFB_DISPLAY"; }
		export DISPLAY="$R9_XVFB_DISPLAY"
	fi
	note "$leg: qemu q35 accel=$R9_ACCEL device=$GPU_DEV display=$display input=$with_input boot string '${append:-none}'"
	qemu-system-x86_64 -M q35 -cpu "$R9_CPU" -smp "$R9_SMP" -m 1024M -accel "$R9_ACCEL" \
		-name "r9-desktop-smoke-$leg" \
		-cdrom "$dir/boot.iso" \
		-netdev user,id=n0 -device virtio-net-pci-non-transitional,netdev=n0 \
		-display "$display" -device "$GPU_DEV" \
		${input[@]+"${input[@]}"} \
		-audiodev none,id=snd0 -device virtio-sound-pci,audiodev=snd0,disable-legacy=on \
		-serial "file:$log" -monitor none -qmp "unix:$sock,server=on,wait=off" -no-reboot \
		>"$dir/qemu.out" 2>&1 &
	QEMU_PID=$!
	if ! wait_until "$R9_BOOT_TIMEOUT" at_prompt "$log"; then
		cat "$dir/qemu.out" >&2
		err "$leg: no rc prompt within ${R9_BOOT_TIMEOUT}s (capture: $log)"
	fi
	note "$leg: prompt reached"

	# 1-3: the walk, the scanout's size and the boot checks.
	local want scanout
	case "$leg" in
		bootargs | control)
			scanout="$R9_GPU_RES \\(bootargs\\)"
			SCREEN_W=$RES_W
			SCREEN_H=$RES_H
			;;
	host)
		scanout="$HOST_MODE \\(host/default\\)"
		SCREEN_W=$R9_XRES
		SCREEN_H=$R9_YRES
		;;
	resize)
		# Under a GTK window the first size is whichever the kernel asks for
		# first: the device's nominal mode, or the window's own once GTK has
		# reported it.  Either is the host's; the resizes are what the leg pins.
		scanout="[0-9]+x[0-9]+ \\(host/default\\)"
		SCREEN_W=$R9_XRES
		SCREEN_H=$R9_YRES
		;;
		*) err "unknown leg $leg" ;;
	esac
	for want in \
		"pci: virtio-gpu 1af4:1050 at" \
		"virtio-gpu: initial scanout $scanout" \
		"virtio-gpu: 2D scanout ${scanout%% *} bound" \
		"virtio-gpu: live backend published" \
		"gpu: boot check PASS" \
		"audio: boot check PASS"
	do
		has "$want" "$log" || err "$leg: missing marker [$want] ($log)"
	done
	if [ "$with_input" = yes ]; then
		for want in "virtio-input: keyboard \\(Keyboard\\) 1af4:1052" "virtio-input: tablet \\(Pointer\\) 1af4:1052"; do
			has "$want" "$log" || err "$leg: missing marker [$want] ($log)"
		done
	else
		has "pci: no virtio-input device found" "$log" \
			|| err "$leg: the control's walk did not say no input device ($log)"
	fi

	# 4: the keyboard, through QMP.  The typed line echoes on the wire,
	# then its output: two occurrences.
	if [ "$with_input" = yes ]; then
		type_line "$sock" "$log" "echo_KBD-T5-OK" kbd_line_ran \
			|| err "$leg: the keyboard's line could not be typed whole and run (KBD-T5-OK seen $(occurrences KBD-T5-OK "$log") times) ($log)"
	else
		# The control: the same line, and the proof's whole window before it
		# says nothing came.
		inject "$sock" "text:echo_KBD-T5-OK~n"
		sleep "$R9_INPUT_TIMEOUT"
		[ "$(occurrences KBD-T5-OK "$log")" -eq 0 ] \
			|| err "$leg: the control printed KBD-T5-OK without a keyboard device ($log)"
	fi

	# 5: the tablet, through QMP — a reader of mousex takes the records of
	# the moves that follow it.
	if [ "$with_input" = yes ]; then
		type_line "$sock" "$log" "bind_-a_'#i'_/dev" \
			|| err "$leg: the bind line could not be typed whole ($log)"
	else
		inject "$sock" "text:bind_-a_'#i'_/dev~n" "sl:500"
	fi
	if [ "$leg" = resize ]; then
		# 6: the resize — the window's size changes while the reader waits.
		local win size w h fit scale=0 menubar=0 seen=0 w0 h0
		win=$(xdotool search --onlyvisible --name "r9-desktop-smoke-$leg" | head -1 || true)
		[ -n "$win" ] || err "$leg: no QEMU window on $DISPLAY"
		read -r w0 h0 < <(window_size "$win")
		read -r first _ <<<"$R9_RESIZE_SIZES"
		[ "${first%x*}" -ne "$w0" ] \
			|| err "$leg: the first resize's width is the window's opening width ($w0): its record could not be told from the opening's (set R9_RESIZE_SIZES)"
		type_line "$sock" "$log" "dd_-bs_54_-count_8_-quiet_1_-if_/dev/mousex" \
			|| err "$leg: the reader's line could not be typed whole ($log)"
		note "$leg: the window opened at ${w0}x${h0}"
		for size in $R9_RESIZE_SIZES; do
			w=${size%x*}
			h=${size#*x}
			xdotool windowsize "$win" "$w" "$h"
			sleep 0.5
			read -r w h < <(window_size "$win")
			# The device's config holds ONE pending display event: a resize the
			# guest has not read yet is superseded by the next.  So each resize
			# is answered before the next is made — by a record after the last
			# answer, of the size the GTK UI reports for this window.
			wait_until "$R9_INPUT_TIMEOUT" resize_fit "$log" "$w" "$h" "$scale" "$menubar" "$seen" \
				|| err "$leg: no resize record answered for the window at ${w}x${h} (records: $(resize_sizes "$log" | tr '\n' ';')) ($log)"
			fit=$(resize_fit "$log" "$w" "$h" "$scale" "$menubar" "$seen")
			read -r rw rh scale menubar <<<"$fit"
			seen=$(resize_sizes "$log" | wc -l)
			note "$leg: window ${w}x${h} -> r $rw $rh (scale $scale, menubar $menubar px)"
		done
	elif [ "$with_input" = yes ]; then
		# devdraw keeps mousex's records only while the file is open, and
		# under a slow guest (TCG) the moves can reach the tablet before
		# the typed reader has it open — so the four moves are repeated,
		# a round a second, until both of the first two are on the wire.
		local round
		type_line "$sock" "$log" "dd_-bs_54_-count_5_-quiet_1_-if_/dev/mousex" \
			|| err "$leg: the reader's line could not be typed whole ($log)"
		for round in 1 2 3 4 5 6 7 8 9 10; do
			sleep 1
			inject "$sock" "mv:100,100" "sl:300" "mv:600,400" "sl:300" "mv:300,700" "sl:300" "mv:900,200"
			if wait_until 5 both_moves "$log"; then break; fi
		done
		for want in "m +100 +100 +0 +[0-9]+" "m +600 +400 +0 +[0-9]+"; do
			has "$want" "$log" || err "$leg: no mousex record [$want] after $round rounds of moves ($log)"
		done
	else
		# The control: the same two lines and the same four moves.  With no
		# tablet QEMU has no handler for an absolute move and refuses it by
		# name; the control requires that refusal, waits the proof's whole
		# window, and finds none of the records.
		local refusal
		refusal=$(inject "$sock" "text:dd_-bs_54_-count_5_-quiet_1_-if_/dev/mousex~n" "sl:1000" \
			"mv:100,100" "sl:300" "mv:600,400" "sl:300" "mv:300,700" "sl:300" "mv:900,200" 2>&1) || true
		grep -q -F "Input handler not found for event type abs" <<<"$refusal" \
			|| err "$leg: QEMU did not refuse the tablet's move as a boot with no tablet must ($refusal)"
		sleep "$R9_INPUT_TIMEOUT"
		for want in "m +100 +100 +0 +[0-9]+" "m +600 +400 +0 +[0-9]+"; do
			if has "$want" "$log"; then
				err "$leg: the control printed a mousex record [$want] without a tablet device ($log)"
			fi
		done
	fi

	if grep -Eiq "panic|unhandled interrupt|kernel fault|device fault" "$log"; then
		grep -Ein "panic|unhandled interrupt|kernel fault|device fault" "$log" | head -5 >&2
		err "$leg: a fault line on the wire ($log)"
	fi
	cleanup
	note "$leg: the markers on the wire:"
	# (the control's wire holds none of them: grep's "no match" is not a fault)
	grep -a -o -E "KBD-T5-OK|[mr] +[0-9]+ +[0-9]+ +[0-9]+ +[0-9]+" "$log" | cat -v | head -12 || true
	echo "PASS: $leg ($log)"
}

for leg in $R9_LEGS; do
	case "$leg" in
		bootargs) run_leg bootargs yes "gpu_res=$R9_GPU_RES" ;;
		host) run_leg host yes "" ;;
		resize) run_leg resize yes "" ;;
		control) run_leg control no "gpu_res=$R9_GPU_RES" ;;
		*) err "unknown leg '$leg' (want bootargs|host|resize|control)" ;;
	esac
done
note "all requested desktop smoke legs passed"
