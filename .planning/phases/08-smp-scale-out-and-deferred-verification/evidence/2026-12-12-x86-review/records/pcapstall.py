#!/usr/bin/env python3
"""pcapstall.py — where each connection stood when the wire went idle.

usage: pcapstall.py <pcap> <boundary-seconds> [trace-seconds]

Reads a classic little-endian Ethernet pcap made by the stress gate's
filter-dump.  For every TCP connection (keyed by the guest's port; the
tap gateway 192.168.122.1 is the host): as of the last packet before
<boundary-seconds> — the guest's payload sent, the echo received, what
the guest had acknowledged of the echo, what the host had acknowledged
of the guest's data, and the last eight packets before the boundary
with their flags, lengths and windows.  Then the packets from
<boundary> on for <trace-seconds>.  Numbers only; nothing is started.
"""
import struct
import sys

GW = "192.168.122.1"


def ip4(b):
    return ".".join(str(x) for x in b)


def fl(flags):
    s = ""
    for bit, name in ((0x01, "FIN"), (0x02, "SYN"), (0x04, "RST"), (0x08, "PSH"), (0x10, "ACK")):
        if flags & bit:
            s += name + ","
    return s.rstrip(",") or "-"


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    path = sys.argv[1]
    boundary = float(sys.argv[2])
    trace = float(sys.argv[3]) if len(sys.argv) > 3 else 0.0
    conns = {}
    after = []
    t0 = None
    with open(path, "rb") as f:
        f.read(24)
        while True:
            rh = f.read(16)
            if len(rh) < 16:
                break
            sec, usec, incl, orig = struct.unpack("<IIII", rh)
            data = f.read(incl)
            if len(data) < 34 or struct.unpack(">H", data[12:14])[0] != 0x0800:
                continue
            ip = data[14:]
            if ip[9] != 6:
                continue
            ihl = (ip[0] & 0xF) * 4
            tot = struct.unpack(">H", ip[2:4])[0]
            src = ip4(ip[12:16])
            tcp = ip[ihl:tot]
            sp, dp = struct.unpack(">HH", tcp[:4])
            seq, ack = struct.unpack(">II", tcp[4:12])
            doff = (tcp[12] >> 4) * 4
            flags = tcp[13]
            win = struct.unpack(">H", tcp[14:16])[0]
            plen = len(tcp) - doff
            ts = sec + usec / 1e6
            if t0 is None:
                t0 = ts
            rel = ts - t0
            g = src != GW
            key = sp if g else dp
            c = conns.get(key)
            if c is None:
                c = conns[key] = {"iss": None, "hiss": None, "gseq0": None, "hseq0": None, "g": 0, "h": 0,
                                  "gack": None, "hack": None, "last": None, "win_g": None, "win_h": None,
                                  "g_lastpay": None, "h_lastpay": None,
                                  "ring": [], "syn": None}
            if flags & 0x02:
                if g:
                    c["iss"] = seq
                    if c["syn"] is None:
                        c["syn"] = rel
                else:
                    c["hiss"] = seq
            if rel >= boundary:
                if rel < boundary + trace and (plen or flags & 0x07):
                    after.append((rel, "G>H" if g else "H>G", key, seq, ack, plen, fl(flags), win))
                continue
            line = f"  {rel:9.4f} {'G>H' if g else 'H>G'} seq={seq:<11d} ack={ack:<11d} len={plen:<6d} {fl(flags):<10s} win={win}"
            c["ring"].append(line)
            c["ring"] = c["ring"][-8:]
            c["last"] = rel
            if plen:
                if g:
                    c["gseq0"] = seq if c["gseq0"] is None else c["gseq0"]
                    c["g"] += plen
                    c["win_h"] = win
                    c["g_lastpay"] = rel
                else:
                    c["hseq0"] = seq if c["hseq0"] is None else c["hseq0"]
                    c["h"] += plen
                    c["win_g"] = win
                    c["h_lastpay"] = rel
            if flags & 0x10:
                if g:
                    c["gack"] = ack
                    c["win_g"] = win
                else:
                    c["hack"] = ack
                    c["win_h"] = win
    print(f"as of the last packet before t={boundary:g}s (ISS-relative sequence numbers; +1 skips the SYN)")
    print("port   syn     last     G_sent   H_sent  G_ack_of_H  H_ack_of_G  G_sent-H_acked H_sent-G_acked winG winH  G_lastpay H_lastpay")
    for key in sorted(conns, key=lambda k: conns[k]["syn"] if conns[k]["syn"] is not None else 9e9):
        c = conns[key]
        h_acked = (c["hack"] - c["iss"] - 1) if c.get("hack") is not None and c["iss"] is not None else None
        g_acked = (c["gack"] - c["hiss"] - 1) if c.get("gack") is not None and c["hiss"] is not None else None
        syn = "%.3f" % c["syn"] if c["syn"] is not None else "-"
        last = "%.3f" % c["last"] if c["last"] is not None else "-"
        print(f"{key:<6d} {syn:>6s} {last:>8s} {c['g']:>8d} {c['h']:>8d} {str(g_acked):>10s} {str(h_acked):>10s} "
              f"{str(c['g'] - h_acked if h_acked is not None else None):>14s} {str(c['h'] - g_acked if g_acked is not None else None):>14s} "
              f"{c['win_g']} {c['win_h']}  {('%.3f' % c['g_lastpay']) if c['g_lastpay'] is not None else '-'} {('%.3f' % c['h_lastpay']) if c['h_lastpay'] is not None else '-'}")
        for line in c["ring"]:
            print(line)
    if trace:
        print(f"\npackets with payload or FIN/SYN/RST from t={boundary:g}s for {trace:g}s: {len(after)}")
        for a in after[:80]:
            print("  %9.4f %s port %d seq=%d ack=%d len=%d %s win=%d" % a)


if __name__ == "__main__":
    main()
