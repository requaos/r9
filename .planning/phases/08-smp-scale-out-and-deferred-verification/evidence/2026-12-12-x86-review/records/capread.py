#!/usr/bin/env python3
"""capread.py — reduce a stress gate's serial capture to the numbers the record quotes.

usage: capread.py <capture> [--self 2>/dev/null | a file of the spinning pids, one a line]

Prints: the capture's line count; the `sched: switch` lines by kind (a
preemption that re-picked the same pid — `N->N` — against every other);
each self pair with its count; the tcpblast lines (count, and the number
of the last); and, counting from the line after the last tcpblast line,
how many lines are not a self switch (the wedge's whole tail should be
self switches alone).  Numbers only: it reads a file the gate wrote.
"""
import sys


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    path = sys.argv[1]
    selfs = {}
    first_self = {}
    other = 0
    n = 0
    tcp = 0
    tcp_last = 0
    tcp_done = 0
    last = ""
    maxround = -1
    after = 0
    after_nonself = 0
    with open(path, "rb") as f:
        for raw in f:
            n += 1
            line = raw.rstrip(b"\r\n")
            if line.startswith(b"sched: switch "):
                pair = line[len(b"sched: switch "):].decode("ascii", "replace")
                a, _, b = pair.partition("->")
                if a and a == b:
                    selfs[pair] = selfs.get(pair, 0) + 1
                    first_self.setdefault(pair, n)
                else:
                    other += 1
                if tcp:
                    after += 1
                    if a != b:
                        after_nonself += 1
                continue
            if tcp:
                after += 1
                after_nonself += 1
            if line.startswith(b"tcpblast:"):
                tcp += 1
                tcp_last = n
                last = line.decode("ascii", "replace")
                if last.startswith("tcpblast: round "):
                    try:
                        maxround = max(maxround, int(last[len("tcpblast: round "):].split()[0]))
                    except (ValueError, IndexError):
                        pass
                else:
                    tcp_done += 1
    total_self = sum(selfs.values())
    print("capture: %s" % path)
    print("lines: %d" % n)
    print("sched: switch lines: %d — a preemption that re-picked the same pid: %d; every other: %d" % (
        total_self + other, total_self, other))
    for pair, c in sorted(selfs.items(), key=lambda kv: -kv[1]):
        print("  %8d  %s" % (c, pair))
    big = sorted(((c, p) for p, c in selfs.items() if c >= 1000000), key=lambda x: -x[0])
    if big:
        print("the first same-pid switch of the pids that each recur a million times: line %d (%s); the last tcpblast line is line %d, so it comes %s it" % (
            min(first_self[p] for _, p in big), "+".join(sorted(p.split("->")[0] for _, p in big)), tcp_last,
            "before" if min(first_self[p] for _, p in big) < tcp_last else "after"))
    print("tcpblast lines: %d (round lines %d, the largest round number %d; done lines %d); the last is line %d: %s" % (
        tcp, tcp - tcp_done, maxround, tcp_done, tcp_last, last))
    print("lines after the last tcpblast line: %d; of those not a same-pid switch: %d" % (after, after_nonself))


if __name__ == "__main__":
    main()
