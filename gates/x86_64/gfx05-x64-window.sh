#!/usr/bin/env bash
# gfx05-x64-window.sh <mode: hook|software> <command ...> — run the command
# (the gate's `nix run .#r9-vm -- gates/nix/gfx05-x64.nix ...`) under an
# Xvfb this script owns, on GFX05_XVFB_DISPLAY (default :97), with DISPLAY
# and GFX05_WINDOW_MODE (the tail reads the mode) in its environment.  The
# Xvfb dies on success, failure and signals, and a stale socket file that
# no live server answers is cleared first; a display a live server holds is
# refused, never taken over.
#
# The tail's grabs run inside the gate's expect: Xvfb, xdotool, ImageMagick
# (import) and python3 must be on the caller's PATH — the devshell carries
# Xvfb and xdotool, ImageMagick and python3 are the host's.  After the run,
# every grab beside the captures is converted to a PNG for the record, when
# magick is present.
set -u

usage() {
	echo "usage: gfx05-x64-window.sh <mode: hook|software> <command ...>" >&2
}
[ $# -ge 2 ] || {
	usage
	exit 2
}
mode=$1
shift
case "$mode" in
hook | software) ;;
*)
	usage
	exit 2
	;;
esac
for t in Xvfb xdpyinfo xdotool import python3; do
	if ! command -v "$t" >/dev/null 2>&1; then
		echo "gfx05-x64-window: $t is not on PATH — the gate's grabs need Xvfb, xdotool, ImageMagick and python3" >&2
		exit 2
	fi
done

disp=${GFX05_XVFB_DISPLAY:-:97}
xsock=/tmp/.X11-unix/X${disp#:}
if [ -S "$xsock" ] && ! xdpyinfo -display "$disp" >/dev/null 2>&1; then
	# The socket file outlives its server here; a live server is the only
	# thing that refuses the display.
	rm -f "$xsock"
fi
if [ -S "$xsock" ]; then
	echo "gfx05-x64-window: another X server answers on $disp — set GFX05_XVFB_DISPLAY" >&2
	exit 2
fi
out=${R9_GATE_OUT:-target/gates/gfx05-x64}
mkdir -p "$out"
xlog=$out/xvfb-$$.log

Xvfb "$disp" -screen 0 1920x1200x24 -nolisten tcp > "$xlog" 2>&1 &
xvfb_pid=$!
kill_xvfb() {
	kill "$xvfb_pid" 2>/dev/null
	wait "$xvfb_pid" 2>/dev/null
	rm -f "$xsock"
}
trap kill_xvfb EXIT INT TERM
for _ in $(seq 1 40); do
	[ -S "$xsock" ] && break
	sleep 0.25
done
if [ ! -S "$xsock" ]; then
	echo "gfx05-x64-window: Xvfb gave no socket on $disp (log: $xlog)" >&2
	exit 2
fi

DISPLAY=$disp GFX05_WINDOW_MODE=$mode "$@"
rc=$?

if command -v magick >/dev/null 2>&1; then
	for d in "$out"/*-grabs; do
		[ -d "$d" ] || continue
		for p in "$d"/*.ppm; do
			[ -s "$p" ] || continue
			magick "$p" -resize 960x756 "${p%.ppm}.png" || true
		done
	done
fi
exit $rc
