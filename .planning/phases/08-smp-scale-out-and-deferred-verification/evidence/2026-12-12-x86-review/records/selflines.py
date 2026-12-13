#!/usr/bin/env python3
"""selflines.py — `sched: switch` lines in every run's serial capture, by shape.

usage: selflines.py <x dir>

<x dir> holds the series' legs, each `series-<leg>/` with its own `table.txt`
(columns run, rc, secs, verdict, note) and a capture per run at
`run-NNN/gate/stress-r9.log`.  For the legs named in LEGS this prints one row:
the runs, how many are PASS by the leg's own table, and the least and the most
`sched: switch` lines in a PASS run and in a run that is not PASS — and of
those the same-pid ones (a preemption that gave the pid straight back), with
the `tcpblast` lines of a PASS run, the burst's own measure of work.
A stalled run's capture is large (238 MB at the committed budget); it is read
whole, so this takes about a minute.  Numbers only: it reads files the gates
wrote.
"""
import os
import sys

LEGS = ["smp1", "smp2", "smp4", "smp8", "smp8h", "smp8pin"]


def count(path):
    n = sched = same = tcp = 0
    with open(path, "rb") as f:
        for raw in f:
            n += 1
            if raw.startswith(b"sched: switch "):
                sched += 1
                a, _, b = raw[len(b"sched: switch "):].rstrip(b"\r\n").partition(b"->")
                if a == b:
                    same += 1
            elif raw.startswith(b"tcpblast:"):
                tcp += 1
    return n, sched, same, tcp


def rng(vals):
    if not vals:
        return "-"
    lo, hi = min(vals), max(vals)
    return "%d" % lo if lo == hi else "%d..%d" % (lo, hi)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    x = sys.argv[1]
    print("`sched: switch` lines in every run's serial capture, by shape (records/selflines.py)")
    print("A clean run is a PASS row of the leg's own table.txt; its capture is run-NNN/gate/stress-r9.log.  "
          "`same-pid` is a preemption that gave the pid straight back.")
    print("\t".join(["leg", "smp", "runs", "pass", "not-pass", "sched-in-pass", "same-in-pass",
                     "sched-in-not-pass", "same-in-not-pass", "tcpblast-in-pass"]))
    for leg in LEGS:
        d = os.path.join(x, "series-" + leg)
        if not os.path.exists(os.path.join(d, "table.txt")):
            continue
        rows = [ln.split("\t") for ln in open(os.path.join(d, "table.txt")).read().split("\n")[1:] if ln.strip()]
        ok, bad, detail = [], [], []
        for r in rows:
            p = os.path.join(d, "run-" + r[0], "gate", "stress-r9.log")
            if not os.path.exists(p):
                sys.exit("no capture for %s run %s" % (leg, r[0]))
            c = count(p)
            if r[3] == "PASS":
                ok.append(c)
            else:
                bad.append(c)
                detail.append("  %s run-%s not-pass: sched %d same %d tcpblast %d" % (leg, r[0], c[1], c[2], c[3]))
        print("\t".join([leg, leg[3:].rstrip("hpin") or "8", str(len(rows)), str(len(ok)), str(len(bad)),
                         rng([c[1] for c in ok]), rng([c[2] for c in ok]),
                         rng([c[1] for c in bad]), rng([c[2] for c in bad]), rng([c[3] for c in ok])]))
        for ln in detail:
            print(ln)


if __name__ == "__main__":
    main()
