#!/usr/bin/env bash
# Opt-in live desktop evidence venue (design §7 "live script"). Boots the
# desktop-evidence image through boot-r9-desktop.sh with display, keyboard and
# tablet attached, logs in through fbcons, then drives the guest r9ev helper
# over the serial console and injects input over QMP. It records what it sees
# and never declares a gate pass. Not part of any default gate.
#
# Env contract (everything boot-r9-desktop.sh accepts still applies):
#   R9_KERNEL_PKG          kernel-virt-desktop-release store path (default:
#                          resolved with `nix build` when unset).
#   R9_ROOT                r9 checkout (default $PWD).
#   R9_QEMU                real qemu binary (default qemu-system-aarch64).
#   R9_EVIDENCE_OUT        evidence dir (default target/gates/desktop-evidence/<utc>-<rev>).
#   R9_EVIDENCE_RESOLUTIONS  boots, in order (default "1024x768 1920x1080"); the
#                          first runs the full script, later ones the switch subset.
#   R9_EVIDENCE_DISPLAY    the boot script's R9_DISPLAY (default cocoa,gl=off on
#                          Darwin, gtk elsewhere); `none` is refused.
#   R9_EVIDENCE_QEMU_DISPLAY  optional qemu -display override applied after the
#                          boot script chose the graphical venue (e.g. `none` for
#                          an unattended host; recorded in meta.txt).
#   R9_EVIDENCE_USER / R9_EVIDENCE_PASSWORD  fbcons login (default glenda/glenda).
#   R9_EVIDENCE_LOGIN_DELAY  seconds from QMP up to typing the login (default 25).
#   R9_EVIDENCE_TIMEOUT    whole-run watchdog seconds per boot (default 1800).
#   R9_EVIDENCE_CMD_TIMEOUT  seconds per guest command (default 90).
#   R9_EVIDENCE_FOLLOW_WAIT  seconds for rio to follow `current` (default 4).
#   R9_EVIDENCE_RAW_FALLBACK=1  if switching to the example fails or yields the
#                          classic digest, hand-stage the contract fixture as gen-9000
#                          (labelled raw-staged in meta.txt, never rebuild evidence).
#   R9_EVIDENCE_SERIAL_EOL cr (default) | lf — line end typed after serial commands.
#   R9_CPU_HOST_PORT / R9_R9CPU_HOST_PORT  default 1664 / 17119 (distinct from
#                          the stock venue's 1564 / 17019).
#
# usage: R9_KERNEL_PKG=... bash nix/gates/desktop-evidence.sh   (from the repo root,
#        inside `nix develop` for cargo, qemu, dtc and python3)

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
GATES="$R9_ROOT/nix/gates"
HELPER="$GATES/desktop-evidence-qmp.py"
REAL_QEMU="${R9_QEMU:-qemu-system-aarch64}"
HOST_DARWIN=0
if [ "$(uname -s)" = Darwin ]; then HOST_DARWIN=1; fi

err() { echo "desktop-evidence: error: $*" >&2; exit 1; }
log() { echo "== $*"; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$GATES/boot-r9-desktop.sh" ] || err "missing $GATES/boot-r9-desktop.sh"
command -v python3 >/dev/null 2>&1 || err "python3 is required (QMP and serial helper)"
command -v "$REAL_QEMU" >/dev/null 2>&1 || err "R9_QEMU=$REAL_QEMU: not executable"
REAL_QEMU=$(command -v "$REAL_QEMU")

R9_EVIDENCE_DISPLAY="${R9_EVIDENCE_DISPLAY:-$([ "$HOST_DARWIN" = 1 ] && echo 'cocoa,gl=off' || echo gtk)}"
[ "$R9_EVIDENCE_DISPLAY" != none ] \
	|| err "R9_EVIDENCE_DISPLAY=none selects the headless autologin venue, which is not desktop evidence; use R9_EVIDENCE_QEMU_DISPLAY=none for an unattended host"
RESOLUTIONS="${R9_EVIDENCE_RESOLUTIONS:-1024x768 1920x1080}"
LOGIN_USER="${R9_EVIDENCE_USER:-glenda}"
LOGIN_PASSWORD="${R9_EVIDENCE_PASSWORD:-glenda}"
LOGIN_DELAY="${R9_EVIDENCE_LOGIN_DELAY:-25}"
RUN_TIMEOUT="${R9_EVIDENCE_TIMEOUT:-1800}"
CMD_TIMEOUT="${R9_EVIDENCE_CMD_TIMEOUT:-90}"
FOLLOW_WAIT="${R9_EVIDENCE_FOLLOW_WAIT:-4}"
case "${R9_EVIDENCE_SERIAL_EOL:-cr}" in
	cr) EOL=$'\r' ;;
	lf) EOL=$'\n' ;;
	*) err "R9_EVIDENCE_SERIAL_EOL: want cr|lf" ;;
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
OUT="${R9_EVIDENCE_OUT:-$R9_ROOT/target/gates/desktop-evidence/$(date -u +%Y%m%dT%H%M%SZ)-$REV}"
LOCK="$R9_ROOT/target/gates/desktop-evidence.lock"

# --- one venue at a time -------------------------------------------------

mkdir -p "$R9_ROOT/target/gates" "$OUT"
mkdir "$LOCK" 2>/dev/null \
	|| err "another desktop-evidence run holds $LOCK (remove it if that run is gone)"
if command -v pgrep >/dev/null 2>&1 && pgrep -f 'desktop-evidence\.paq' >/dev/null 2>&1; then
	rmdir "$LOCK"
	err "a qemu with desktop-evidence.paq is already running"
fi

SOCKDIR=$(mktemp -d /tmp/r9ev.XXXXXX)
BOOT_PID=
PUMP_PID=
WATCH_PID=
# shellcheck disable=SC2329  # invoked via trap
cleanup() {
	stop_boot || true
	rm -rf "$SOCKDIR"
	rmdir "$LOCK" 2>/dev/null || true
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# --- the kernel package and the generated fixtures -----------------------

if [ -z "${R9_KERNEL_PKG:-}" ]; then
	command -v nix >/dev/null 2>&1 || err "R9_KERNEL_PKG unset and nix unavailable"
	log "resolving R9_KERNEL_PKG (nix build .#kernel-virt-desktop-release)"
	R9_KERNEL_PKG=$(cd "$R9_ROOT" && nix build --no-link --print-out-paths .#kernel-virt-desktop-release)
fi
export R9_KERNEL_PKG

python3 -I "$R9_ROOT/xtask/fixtures/desktop/evidence/gen.py" --check \
	|| err "evidence fixtures are stale; run python3 -I xtask/fixtures/desktop/evidence/gen.py and commit"

# --- per-boot plumbing ---------------------------------------------------

# The boot script gets this wrapper as R9_QEMU: it swaps the serial backend for a
# socket the helper pumps, adds the QMP socket, and applies the display override.
write_wrapper() {
	# shellcheck disable=SC2016  # the literal $1 is expanded by the generated wrapper
	local wrapper=$1 serial=$2 qmp=$3 argv_log=$4 display='$1'
	if [ -n "${R9_EVIDENCE_QEMU_DISPLAY:-}" ]; then display=$R9_EVIDENCE_QEMU_DISPLAY; fi
	cat >"$wrapper" <<EOF
#!/usr/bin/env bash
set -euo pipefail
for arg in "\$@"; do
	case "\$arg" in help|-version|--version|-help) exec "$REAL_QEMU" "\$@" ;; esac
done
args=()
while [ "\$#" -gt 0 ]; do
	case "\$1" in
		-serial) shift; args+=(-chardev "socket,id=r9evser,path=$serial,server=on,wait=off" -serial chardev:r9evser) ;;
		-display) shift; args+=(-display "$display") ;;
		*) args+=("\$1") ;;
	esac
	shift
done
args+=(-qmp "unix:$qmp,server=on,wait=off")
printf '%q ' "$REAL_QEMU" "\${args[@]}" >"$argv_log"
echo >>"$argv_log"
exec "$REAL_QEMU" "\${args[@]}"
EOF
	chmod +x "$wrapper"
}

wait_for_socket() {
	local path=$1 limit=$2 waited=0
	while [ ! -S "$path" ]; do
		kill -0 "$BOOT_PID" 2>/dev/null || return 1
		[ "$waited" -lt "$limit" ] || return 1
		sleep 1
		waited=$((waited + 1))
	done
}

qmp() { python3 -I "$HELPER" "$1" "$QMP" "${@:2}"; }

stop_boot() {
	if [ -n "$BOOT_PID" ] && kill -0 "$BOOT_PID" 2>/dev/null; then
		[ -S "${QMP:-}" ] && qmp quit >/dev/null 2>&1 || true
		local waited=0
		while kill -0 "$BOOT_PID" 2>/dev/null && [ "$waited" -lt 20 ]; do
			sleep 1
			waited=$((waited + 1))
		done
		if kill -0 "$BOOT_PID" 2>/dev/null; then
			pkill -TERM -P "$BOOT_PID" 2>/dev/null || true
			kill -TERM "$BOOT_PID" 2>/dev/null || true
		fi
		wait "$BOOT_PID" 2>/dev/null || true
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
meta() { printf '%s=%s\n' "$1" "$2" >>"$RUN/meta.txt"; }

send_line() {
	kill -0 "$PUMP_PID" 2>/dev/null || { echo "serial pump gone; not sent: $1" >>"$RUN/commands.txt"; return 1; }
	printf '%s%s' "$1" "$EOL" >"$FIFO"
}

wait_serial() {
	local pattern=$1 limit=$2 waited=0
	while ! tr -d '\r' <"$SERIAL_LOG" 2>/dev/null | grep -q -- "$pattern"; do
		kill -0 "$BOOT_PID" 2>/dev/null || return 1
		[ "$waited" -lt "$((limit * 2))" ] || return 1
		sleep 0.5
		waited=$((waited + 1))
	done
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

# ev <cmd> [args]: type `r9ev <tag> <cmd> args` into the focused window.
ev() {
	SEQ=$((SEQ + 1))
	local tag
	tag=$(printf 'e%03d' "$SEQ")
	local file="$RUN/guest/$tag-$1.txt"
	send_line "r9ev $tag $*" || true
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

# Start a command that never ends (reader, clock): wait only for its BEGIN frame.
ev_bg() {
	SEQ=$((SEQ + 1))
	local tag
	tag=$(printf 'e%03d' "$SEQ")
	send_line "r9ev $tag $*" || true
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

# rio and rc PIDs from a framed `ps` reply.
pids_of() {
	awk -F'[ =]+' '$1 == "self" { self = $2 } $NF ~ /^(rio|rc)$/ && $2 != self { print $NF, $2 }' "$1" | sort
}

record_pids() {
	ev ps
	cp "$LAST_FILE" "$RUN/pids-$1.ps"
	pids_of "$LAST_FILE" >"$RUN/pids-$1.txt"
}

compare_pids() {
	if [ -s "$RUN/pids-$1.txt" ] && cmp -s "$RUN/pids-$1.txt" "$RUN/pids-$2.txt"; then
		meta "pids_${1}_vs_${2}" same
	else
		meta "pids_${1}_vs_${2}" "differs-or-missing"
	fi
}

# rio's menu (New) then a B3 sweep from (x0,y0) to (x1,y1); the new window is focused.
new_window() {
	local px=20 py=$((YRES - 20)) mh=$((5 * 22 + 4))
	local my=$((py > YRES - mh ? YRES - mh : py))
	input "mv:$px,$py" sl:150 bd:right sl:250 "mv:$((px + 10)),$((my + 8))" sl:200 bu:right sl:300 \
		"mv:$1,$2" sl:150 bd:right sl:150 "mv:$3,$4" sl:150 bu:right sl:1500
}

# --- one boot -------------------------------------------------------------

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
	QMP="$SOCKDIR/qmp-$res.sock"
	FIFO="$SOCKDIR/serial-$res.in"
	SERIAL_LOG="$RUN/serial.log"
	: >"$SERIAL_LOG"
	rm -f "$FIFO"
	mkfifo "$FIFO"
	local wrapper="$SOCKDIR/qemu-$res"
	write_wrapper "$wrapper" "$SERIAL_SOCK" "$QMP" "$RUN/qemu-argv.txt"

	meta revision "$REV"
	meta dirty "$DIRTY"
	meta branch "$(git -C "$R9_ROOT" rev-parse --abbrev-ref HEAD 2>/dev/null || echo unknown)"
	meta arch aarch64
	meta image desktop-evidence
	meta resolution "$res"
	meta display "$R9_EVIDENCE_DISPLAY"
	meta qemu_display_override "${R9_EVIDENCE_QEMU_DISPLAY:-(not set)}"
	meta input_devices "virtio-keyboard-pci virtio-tablet-pci"
	meta login "fbcons user=$LOGIN_USER"
	meta kernel_pkg "$R9_KERNEL_PKG"
	meta qemu "$("$REAL_QEMU" --version | head -1)"
	meta started_utc "$(date -u +%Y-%m-%dT%H:%M:%SZ)"

	log "boot $res: building and launching (log $RUN/boot.log)"
	R9_QEMU="$wrapper" R9_DESKTOP_IMAGE=desktop-evidence R9_DISPLAY="$R9_EVIDENCE_DISPLAY" \
		R9_RESOLUTION="$res" R9_GATE_OUT="$RUN/boot" R9_SERIAL_STDIO=0 \
		bash "$GATES/boot-r9-desktop.sh" >"$RUN/boot.log" 2>&1 </dev/null &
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
	python3 -I "$HELPER" serial-pump "$SERIAL_SOCK" "$SERIAL_LOG" "$FIFO" &
	PUMP_PID=$!
	local image="$R9_ROOT/target/images/aarch64/desktop-evidence.paq"
	if [ -f "$image" ]; then meta image_sha256 "$(sha256 "$image")"; fi
	meta cargo_profile_dev_debug "$CARGO_PROFILE_DEV_DEBUG"
	meta qemu_shape "$(sed -n 's/^== shape: *//p' "$RUN/boot.log" | head -1)"
	# boot.log echoes the boot script's argv; qemu-argv.txt is what the wrapper ran.
	meta qemu_display_effective "$(grep -o -- '-display [^ ]*' "$RUN/qemu-argv.txt" | head -1 | cut -d' ' -f2)"
	meta serial_effective "$(grep -o -- '-serial [^ ]*' "$RUN/qemu-argv.txt" | head -1 | cut -d' ' -f2)"

	log "boot $res: waiting for the fbcons login screen"
	if ! wait_state user "$((LOGIN_DELAY + 120))"; then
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
			password) input "text:$LOGIN_PASSWORD~n" sl:300 ;;
			other) break ;;
		esac
		typed=$((typed + 1))
		if [ "$typed" -gt 6 ]; then
			shot login-stuck
			meta outcome "login-not-accepted(state=$STATE)"
			stop_boot
			return 1
		fi
		wait_state_change "$STATE" 20 || true
	done
	meta login_fields_typed "$typed"
	if ! wait_serial 'R9EV-END boot ' 120; then
		shot provision-missing
		meta outcome "desktop-up-but-provision-frame-not-observed (see serial.log)"
		stop_boot
		return 1
	fi
	extract boot "$RUN/guest/boot-provision.txt" >/dev/null
	meta provision_status "$(sed -n 's/^R9EV-END boot status=//p' "$RUN/guest/boot-provision.txt")"
	sleep 6
	shot classic

	ev probe
	meta extended_input "$(sed -n 's/^extended_input=\([a-z]*\).*/\1/p' "$LAST_FILE" | head -1)"
	meta named_damage "$(sed -n 's/^damage=\([a-z]*\).*/\1/p' "$LAST_FILE" | head -1)"
	meta gpu_device "$(grep -q '^gpu_device=absent' "$LAST_FILE" && echo absent || echo listed-see-guest-probe)"
	record_pids before

	ev build example
	meta build_example "$LAST_STATUS"
	local classic_digest example_digest digest_note=differs
	classic_digest=$(sed -n 's/^Installed gen-[0-9]* .*digest=\([0-9a-f]*\).*/\1/p' "$RUN/guest/boot-provision.txt" | head -1)
	example_digest=$(sed -n 's/^Staged gen-[0-9]* digest=\([0-9a-f]*\).*/\1/p' "$LAST_FILE" | head -1)
	if [ -z "$example_digest" ] || [ -z "$classic_digest" ]; then
		digest_note=unknown
	elif [ "$example_digest" = "$classic_digest" ]; then
		digest_note="same(evaluator-dropped-example-options)"
	fi
	meta example_digest_vs_classic "$digest_note"
	sleep "$FOLLOW_WAIT"
	shot after-build
	meta build_pixels_vs_classic "$([ "$(shot_hash classic)" = "$(shot_hash after-build)" ] && echo identical || echo differ)"
	record_pids after-build

	local staged=rebuild
	ev switch example
	meta switch_example "$LAST_STATUS"
	if [ "${R9_EVIDENCE_RAW_FALLBACK:-0}" = 1 ] \
		&& { [ "$LAST_STATUS" != ok ] || [ "$digest_note" != differs ]; }; then
		ev stageraw
		staged="raw-staged(switch=$LAST_STATUS digest=$digest_note)"
	fi
	meta example_generation_source "$staged"
	sleep "$FOLLOW_WAIT"
	shot example
	meta switch_pixels_vs_classic "$([ "$(shot_hash classic)" = "$(shot_hash example)" ] && echo identical || echo differ)"
	record_pids after-switch
	compare_pids before after-switch

	if [ "$full" = 1 ]; then
		full_script
	fi

	record_pids before-rollback
	ev rollback gen-0001
	meta rollback_classic "$LAST_STATUS"
	sleep "$FOLLOW_WAIT"
	shot rollback-classic
	meta rollback_pixels_vs_classic "$([ "$(shot_hash classic)" = "$(shot_hash rollback-classic)" ] && echo identical || echo differ)"
	record_pids after-rollback
	compare_pids before-rollback after-rollback
	ev gens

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

# The 1024x768 run: reader traces, rc gestures, named-client overlap, fallbacks.
full_script() {
	local w=$XRES h=$YRES
	local iw=$((w * 2 / 3)) ih=$((h * 3 / 5))
	local ix=$(((w - iw) / 4)) iy=$(((h - ih) / 4))
	[ "$ix" -ge 24 ] || ix=24
	[ "$iy" -ge 24 ] || iy=24
	local rx0=$((w * 70 / 100)) ry0=$((h * 55 / 100)) rx1=$((w - 20)) ry1=$((h - 20))
	local cx=$(((rx0 + rx1) / 2)) cy=$(((ry0 + ry1) / 2))
	meta initial_window "$ix $iy $((ix + iw)) $((iy + ih))"
	meta reader_window "$rx0 $ry0 $rx1 $ry1"

	# Child /dev/mouse reader in its own window (r9ev reader runs mousetrace).
	meta reader "mousetrace chunks=1,7,48,49,50,97,13"
	new_window "$rx0" "$ry0" "$rx1" "$ry1"
	ev_bg reader
	sleep 2
	shot reader-window
	qmp traces "$w" "$h" "$cx" "$cy" "$RUN/traces.json"
	# Hover/focus: wheel over the unfocused shell window while the reader is focused.
	input "mv:$((ix + 60)),$((iy + 60))" sl:200 wh:up sl:200 wh:down sl:300
	shot wheel-over-unfocused

	# Focus the shell window, then rc selection, snarf, paste and menus.
	input "mv:$((ix + 40)),$((iy + 40))" sl:100 bd:left sl:80 bu:left sl:500
	ev snarf
	local ty=$((iy + 14))
	input "mv:$((ix + 14)),$ty" sl:100 bd:left sl:100 "mv:$((ix + 180)),$ty" sl:200
	shot rc-b1-select
	input bd:middle sl:100 bu:middle sl:100 bu:left sl:400
	shot rc-b1b2-snarf
	ev snarf
	cp "$LAST_FILE" "$RUN/rc-snarf-after-cut.txt"
	input "mv:$((ix + 200)),$((iy + ih - 40))" sl:100 bd:left sl:100 bd:right sl:100 bu:right sl:100 bu:left sl:400
	shot rc-b1b3-paste
	input "mv:$((ix + 120)),$((iy + 120))" sl:100 bd:middle sl:400
	shot rc-b2-menu
	input "mv:$((ix + iw + 30)),$((iy + 20))" sl:100 bu:middle sl:400
	input "mv:$((ix + 120)),$((iy + 120))" sl:100 bd:right sl:400
	shot rc-b3-menu
	input "mv:$((ix + iw + 30)),$((iy + 20))" sl:100 bu:right sl:400
	input "mv:$((ix + 40)),$((iy + 40))" sl:100 bd:left sl:80 bu:left sl:500

	ev dumpreader
	cp "$LAST_FILE" "$RUN/mouse-reader.txt"
	python3 -I "$HELPER" decode-mouse "$RUN/mouse-reader.txt" "$RUN/traces.json" "$RUN/mouse-traces.txt" \
		|| echo "decode failed" >"$RUN/mouse-traces.txt"

	# A continuously updating named client, then move and resize the shell across it.
	local kx0=$((w * 72 / 100)) ky0=30 kx1=$((w - 20)) ky1=$((h * 45 / 100))
	new_window "$kx0" "$ky0" "$kx1" "$ky1"
	ev_bg clock
	sleep 3
	shot named-client
	local mx=$((ix + iw / 2)) step
	input "mv:$mx,$((iy + 2))" sl:100 bd:left sl:150
	for step in 1 2 3; do
		input "mv:$((mx + step * 60)),$((iy + 2 + step * 10))" sl:400
		shot "move-step-$step"
	done
	input bu:left sl:600
	shot moved-over-named
	local bx=$((ix + 180 + iw)) by=$((iy + 30 + ih))
	[ "$bx" -lt "$w" ] || bx=$((w - 3))
	[ "$by" -lt "$h" ] || by=$((h - 3))
	input "mv:$((bx - 2)),$((by - 2))" sl:100 bd:left sl:150 "mv:$((bx - 120)),$((by - 90))" sl:400 bu:left sl:600
	shot resized-over-named
	sleep 2
	shot named-client-later
	input "mv:$((ix + 300)),$((iy + 60))" sl:100 bd:left sl:80 bu:left sl:500

	# Last-good on a corrupt staged config, then asset fallbacks, then the file face.
	ev corrupt
	meta corrupt_staged "$LAST_STATUS"
	sleep "$FOLLOW_WAIT"
	shot corrupt-current
	record_pids after-corrupt
	ev rmasset
	ev switch volatile
	meta switch_volatile_missing_assets "$LAST_STATUS"
	sleep "$FOLLOW_WAIT"
	shot missing-assets-fallback
	ev switch plan9font
	meta switch_plan9font "$LAST_STATUS"
	sleep "$FOLLOW_WAIT"
	shot plan9-font-tga-tile
	ev probe
	cp "$LAST_FILE" "$RUN/probe-late.txt"
}

log "evidence: $OUT"
first=1
failed=0
for res in $RESOLUTIONS; do
	case "$res" in *x*) ;; *) err "resolution '$res': want WxH" ;; esac
	if ! boot "$res" "$first"; then
		log "boot $res did not complete; see $OUT/$res/meta.txt"
		failed=$((failed + 1))
	fi
	first=0
done
{
	echo "revision=$REV dirty=$DIRTY"
	echo "Nothing here is a gate verdict: owners review shots/, mouse-traces.txt, pids-*.txt and meta.txt."
	echo "extended_input (B1 /dev/draw/mousex) and named_damage (B2 #i/<id>/damage) are recorded as observed."
} >"$OUT/README.txt"
log "evidence written to $OUT"
if [ "$failed" -gt 0 ]; then
	echo "desktop-evidence: $failed boot(s) did not complete the live script" >&2
	exit 1
fi
