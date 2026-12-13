#!/usr/bin/env bash
# queue-control.sh — start the CONTROL leg (the same -smp 8 shape at the old
# tip b812b5a3, before 76606453) once the diagnostic leg has ended.  No stub,
# no hold (series-smp8pin/go already exists, so the driver never holds).
set -u
X=/home/req/code/r9/target/ap-debug/review-1212/x
until [ -e "$X/series-smp8h/verdict.txt" ]; do sleep 10; done
sleep 20
printf '%s\tcontrol leg launched: series-diag.sh wt-smp10 smp8pin 8 8 (b812b5a3, budget 120 s, no stub, no hold)\n' "$(date +%H:%M:%S)" >> "$X/progress.txt"
R9_STUB=0 exec bash "$X/series-diag.sh" /home/req/code/r9/target/ap-debug/wt-smp10 smp8pin 8 8
