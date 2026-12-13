#!/usr/bin/env bash
# interleave.sh — the -smp 8 stress gate at the two tips, ALTERNATELY, on an
# otherwise idle host (2026-12-12 review, the eight-CPU wedge).
#
# The diagnostic leg (b300bc56) stalled in 19 of 25 runs and its control
# (b812b5a3) in 2 of 8: the wedge is at both tips, but not at one rate.  The
# two legs ran one after the other, so the tip is not the only thing that
# differs between them (the hour, what else the host was doing, the gdb stub
# the diagnostic leg's guests were given).  This runs the same gate alternately
# at the two tips, K runs a tip: each run is its own one-run leg of
# series-diag.sh (the same driver, budget 120 s, no stub on either side, no
# hold), odd pairs running the new tip first and even pairs the old, so
# neither tip always follows a build.  Labels: series-x8i<k> (b300bc56) and
# series-p8i<k> (b812b5a3), k = 1..K.
#
# usage: interleave.sh <pairs>
set -u
X=/home/req/code/r9/target/ap-debug/review-1212/x
K=${1:?pairs}
case "$K" in ''|*[!0-9]*) echo "usage: interleave.sh <pairs>" >&2; exit 2 ;; esac
NEW=/home/req/code/r9/target/ap-debug/wt-stress
OLD=/home/req/code/r9/target/ap-debug/wt-smp10
printf '%s\tinterleave: %d pairs, x8i<k> at %s, p8i<k> at %s; no stub, no hold\n' \
	"$(date +%H:%M:%S)" "$K" "$NEW" "$OLD" >> "$X/progress.txt"

one() { # <pin tree> <label>: one run, as its own leg
	local S=$X/series-$2 w=0
	mkdir -p "$S"
	: > "$S/go" # exists before the first run, so the driver never holds
	R9_STUB=0 bash "$X/series-diag.sh" "$1" "$2" 8 1
	# let the last guest go before the next leg looks for one
	while pgrep -f '[q]emu-system' > /dev/null && [ "$w" -lt 120 ]; do sleep 2; w=$((w + 2)); done
}

k=1
while [ "$k" -le "$K" ]; do
	if [ $((k % 2)) = 1 ]; then
		one "$NEW" "x8i$k"
		one "$OLD" "p8i$k"
	else
		one "$OLD" "p8i$k"
		one "$NEW" "x8i$k"
	fi
	k=$((k + 1))
done
printf '%s\tinterleave: END %d pairs\n' "$(date +%H:%M:%S)" "$K" >> "$X/progress.txt"
