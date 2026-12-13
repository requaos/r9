#!/usr/bin/env bash
# series-diag.sh — the DIAGNOSTIC leg of the -smp 8 stress series (2026-12-12
# review).  The same gate app, image, kernel and shape as series.sh; what
# differs is all on the host's side and is written into venue.txt:
#   - the driver is the HOLD copy of the smp copy (stress-r9-smp-hold.expect):
#     the burst budget comes from R9_BURST_BUDGET (default 120 s here — the
#     first wedge sat 2698 s, so a two-minute budget sees the same stall), and
#     the first stage timeout HOLDS the guest (kept running, its serial kept
#     drained) until $S/go exists, having written $S/go.held;
#   - QEMU is given a gdb stub on a unix socket (R9_QEMU_APPEND), unconnected
#     until the hold is read;
#   - the leg goes on to its last run after a failure (the frequency is the
#     point); only the first failure holds, since go then exists.
#
# usage: series-diag.sh <pin tree> <label> <smp: 1|2|4|8> <runs>
#   R9_BURST_BUDGET  seconds (default 120); R9_STUB=0 leaves the stub out
# The host must be this leg's alone (it refuses while any QEMU runs).
set -u
X=/home/req/code/r9/target/ap-debug/review-1212/x
R=${1:?pin tree} label=${2:?label} smp=${3:?smp} n=${4:?runs}
case "$smp" in 1|2|4|8) ;; *) echo "usage: series-diag.sh <pin tree> <label> <1|2|4|8> <runs>" >&2; exit 2 ;; esac
case "$n" in ''|*[!0-9]*) echo "usage: series-diag.sh <pin tree> <label> <1|2|4|8> <runs>" >&2; exit 2 ;; esac
S=$X/series-$label
mkdir -p "$S"
if [ -s "$S/table.txt" ]; then
	echo "series $label already has a table — refusing to mix runs" >&2
	exit 2
fi
cd "$R" || exit 2
LOCK=sys/src/libstd_r9/examples/ventitest/Cargo.lock
if git status --porcelain --untracked-files=no | grep -v -F "$LOCK" | grep -q .; then
	echo "tracked files other than $LOCK are dirty in $R — refuse:" >&2
	git status --porcelain --untracked-files=no >&2
	exit 2
fi
if pgrep -a '[q]emu-system' > "$S/other-guests.txt"; then
	echo "guests are running — this leg needs the host alone:" >&2
	cat "$S/other-guests.txt" >&2
	exit 3
fi
DRV=$X/stress-r9-smp-hold.expect
[ -f "$DRV" ] || { echo "missing $DRV" >&2; exit 2; }
BUDGET=${R9_BURST_BUDGET:-120}
SOCK=/tmp/ss-gdb-$label.sock
STUB=${R9_STUB:-1}

APPBIN=$("$X/app.sh" "$R" boot-r9-stress-x64 2> "$S/build.err") || {
	echo "BUILD-FAIL — see build.err" > "$S/verdict.txt"
	echo "the gate app did not build:" >&2
	tail -5 "$S/build.err" >&2
	exit 1
}
KPKG=$(grep -a -o 'R9_KERNEL_X64_PKG="[^"]*"' "$APPBIN" | head -1 | cut -d'"' -f2)
if [ "$STUB" = 1 ]; then
	STUBLINE="R9_QEMU_APPEND=-chardev socket,id=gdb0,path=$SOCK,server=on,wait=off -gdb chardev:gdb0 (unconnected until the hold is read)"
else
	STUBLINE=none
fi

{
	echo "date:       $(date -Is)"
	echo "tree:       $R"
	echo "commit:     $(git rev-parse HEAD) ($(git log -1 --format=%s | cut -c1-70))"
	echo "kernel:     $KPKG"
	echo "kernel sha: $(sha256sum "$KPKG/kernel-x64.elf" | cut -d' ' -f1)"
	echo "app:        $APPBIN"
	echo "host:       $(uname -sr) qemu $(qemu-system-x86_64 --version | head -1 | awk '{print $4}') nproc $(nproc)"
	echo "load:       $(uptime | sed 's/.*load average://')"
	echo "shape:      -smp $smp, rounds=1 burstn=8 burstrounds=512, KVM, tap, unpinned; runs=$n, the leg does not stop at a failure"
	echo "driver:     $DRV sha256=$(sha256sum "$DRV" | cut -d' ' -f1)"
	echo "            (the HOLD copy of stress-r9-smp.expect: the count from R9_SMP; burst budget R9_BURST_BUDGET=$BUDGET s; the first stage timeout holds the guest until $S/go exists)"
	echo "stub:       $STUBLINE"
} > "$S/venue.txt"
echo "start:      $(date -Is)" >> "$S/venue.txt"
echo "run	rc	secs	verdict	note" > "$S/table.txt"

classify() { # -> "VERDICT<TAB>note" — the driver's own verdict line is the note
	local out=$1 note
	if grep -a -q 'stress-r9-x64: ALL STAGES PASS' "$out"; then
		printf 'PASS\t%s' "$(grep -a -o 'counted [0-9]* tcpblast: done' "$out" | tail -1)"
	elif grep -a -q 'GUEST RESET mid-run' "$out"; then
		printf 'FIRE\t%s' "$(grep -a 'GUEST RESET mid-run' "$out" | head -1 | cut -c1-110)"
	else
		# the driver's own lines only (a bare "failed" or "cannot" anywhere in the
		# boot text — SeaBIOS's "Boot failed", the doctor's WARN — is not a verdict),
		# and the driver's line may be glued to the capture tail's last partial line
		note=$(grep -a -m1 -E 'stress-r9-x64: (TIMEOUT at stage: [a-z-]+|OVERALL budget|qemu exited|COUNT FAILED|kernel panic marker|the fixture printed netstress: FAIL)|^(panic at|kernel panic|netstress: FAIL)' "$out" | sed 's/.*stress-r9-x64: //; s/ (per-stage.*//; s/ — .*//' | cut -c1-110)
		[ -n "$note" ] || note=$(grep -a -m1 -E 'error: stress gate|BUILD-FAIL' "$out" | cut -c1-110)
		printf 'OTHER\t%s' "${note:-no verdict line found}"
	fi
}

i=1
held=0
while [ "$i" -le "$n" ]; do
	run=$(printf '%s/run-%03d' "$S" "$i")
	mkdir -p "$run"
	if [ "${R9_ALLOW_GUESTS:-0}" != 1 ]; then
		w=0
		while pgrep -f '[q]emu-system' > /dev/null && [ "$w" -lt 900 ]; do
			[ "$w" -eq 0 ] && printf '%s\t%s\t-smp %s\trun %03d: a guest is running beside this leg — waiting\n' "$(date +%H:%M:%S)" "$label" "$smp" "$i" >> "$X/progress.txt"
			sleep 30
			w=$((w + 30))
		done
	fi
	rm -f "$SOCK"
	envv=(R9_SMP="$smp" R9_GATE_OUT="$run/gate" R9_STRESS_DRIVER="$DRV" R9_BURST_BUDGET="$BUDGET" R9_HOLD_FILE="$S/go")
	[ "$STUB" = 1 ] && envv+=(R9_QEMU_APPEND="-chardev socket,id=gdb0,path=$SOCK,server=on,wait=off -gdb chardev:gdb0")
	t0=$(date +%s)
	env "${envv[@]}" timeout 7200 "$APPBIN" > "$run/run.out" 2>&1 &
	# once the hold is reached, say so in the progress log (the reader watches go.held)
	app=$!
	( while kill -0 "$app" 2>/dev/null; do
		if [ -e "$S/go.held" ] && [ "$held" = 0 ]; then
			printf '%s\t%s\t-smp %s\trun %03d: HELD — the guest is kept until %s exists\n' "$(date +%H:%M:%S)" "$label" "$smp" "$i" "$S/go" >> "$X/progress.txt"
			# a held guest is never left held for good: forty minutes at most
			h=0
			while [ ! -e "$S/go" ] && [ "$h" -lt 2400 ] && kill -0 "$app" 2>/dev/null; do
				sleep 5
				h=$((h + 5))
			done
			if [ ! -e "$S/go" ]; then
				touch "$S/go"
				printf '%s\t%s\t-smp %s\trun %03d: the hold was released by its forty-minute guard\n' "$(date +%H:%M:%S)" "$label" "$smp" "$i" >> "$X/progress.txt"
			fi
			exit 0
		fi
		sleep 2
	  done ) &
	wait "$app"
	rc=$?
	secs=$(( $(date +%s) - t0 ))
	[ -e "$S/go.held" ] && held=1
	IFS=$'\t' read -r verdict note < <(classify "$run/run.out")
	printf '%03d\t%s\t%s\t%s\t%s\n' "$i" "$rc" "$secs" "$verdict" "$note" >> "$S/table.txt"
	printf '%s\t%s\t-smp %s\trun %03d/%03d\trc=%s\t%ss\t%s\t%s\n' "$(date +%H:%M:%S)" "$label" "$smp" "$i" "$n" "$rc" "$secs" "$verdict" "$note" >> "$X/progress.txt"
	git checkout -q -- "$LOCK" 2>/dev/null
	i=$((i + 1))
done

echo "end:        $(date -Is)" >> "$S/venue.txt"
pass=$(awk -F'\t' 'NR>1 && $4=="PASS"' "$S/table.txt" | wc -l)
echo "END $n runs (-smp $smp): $pass PASS, $((n - pass)) not PASS — the table names each" > "$S/verdict.txt"
exit 0
