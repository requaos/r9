#!/usr/bin/env python3
"""pcapread.py — read the stress gate's netstress.pcap without tools.

usage: pcapread.py <pcap> [bucket-seconds]

Per TCP connection (keyed by the guest's port, the guest being the side
that is not the tap gateway 192.168.122.1): first and last packet, the
payload carried each way, retransmitted bytes from the guest, what the
guest acknowledged of the echo, FIN/RST in each direction, zero-window
advertisements, and the last payload packet each way.  Then the wire's
payload per bucket of time, each way.  Numbers only: this reads a
capture the gate already made and starts nothing.
"""
import struct
import sys

GW = "192.168.122.1"


def ip4(b):
    return ".".join(str(x) for x in b)


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    path = sys.argv[1]
    bucket = float(sys.argv[2]) if len(sys.argv) > 2 else 10.0
    conns = {}
    flows = {}
    t0 = None
    n = 0
    bad = 0
    kinds = {}
    with open(path, "rb") as f:
        gh = f.read(24)
        magic = struct.unpack("<I", gh[:4])[0]
        if magic != 0xA1B2C3D4:
            sys.exit(f"not a little-endian classic pcap: magic {magic:#x}")
        link = struct.unpack("<I", gh[20:24])[0]
        print(f"link type {link}")
        while True:
            rh = f.read(16)
            if len(rh) < 16:
                break
            sec, usec, incl, orig = struct.unpack("<IIII", rh)
            data = f.read(incl)
            if len(data) < incl:
                bad += 1
                break
            n += 1
            ts = sec + usec / 1e6
            if t0 is None:
                t0 = ts
            rel = ts - t0
            if link != 1 or len(data) < 14:
                kinds["other"] = kinds.get("other", 0) + 1
                continue
            et = struct.unpack(">H", data[12:14])[0]
            kinds[et] = kinds.get(et, 0) + 1
            if et == 0x0800:
                ip = data[14:]
                ihl = (ip[0] & 0xF) * 4
                proto = ip[9]
                if proto != 6:
                    kinds["ip-proto-%d" % proto] = kinds.get("ip-proto-%d" % proto, 0) + 1
                    continue
                tot = struct.unpack(">H", ip[2:4])[0]
                src, dst = ip4(ip[12:16]), ip4(ip[16:20])
                tcp = ip[ihl:tot] if tot else ip[ihl:]
                sp, dp = struct.unpack(">HH", tcp[:4])
                seq = struct.unpack(">I", tcp[4:8])[0]
                ack = struct.unpack(">I", tcp[8:12])[0]
                doff = (tcp[12] >> 4) * 4
                flags = tcp[13]
                win = struct.unpack(">H", tcp[14:16])[0]
                payload = len(tcp) - doff
                guest_side = src != GW
                key = sp if guest_side else dp
                c = conns.get(key)
                if c is None:
                    c = conns[key] = {
                        "first": rel, "last": rel, "g_bytes": 0, "h_bytes": 0,
                        "g_maxseq": None, "g_retrans": 0, "g_pkts": 0, "h_pkts": 0,
                        "g_fin": None, "h_fin": None, "g_rst": None, "h_rst": None,
                        "g_win0": 0, "h_win0": 0, "g_lastdata": None, "h_lastdata": None,
                        "ack_max": None, "g_seq_min": None, "syn": None,
                    }
                c["last"] = rel
                if flags & 0x02 and not flags & 0x10:
                    if c["syn"] is None:
                        c["syn"] = rel
                if guest_side:
                    c["g_pkts"] += 1
                    if payload:
                        if c["g_maxseq"] is None:
                            c["g_maxseq"] = seq + payload
                            c["g_seq_min"] = seq
                        elif seq + payload > c["g_maxseq"]:
                            if seq < c["g_maxseq"]:
                                c["g_retrans"] += c["g_maxseq"] - seq
                            c["g_maxseq"] = seq + payload
                        else:
                            c["g_retrans"] += payload
                        c["g_bytes"] += payload
                        c["g_lastdata"] = rel
                    if flags & 0x01 and c["g_fin"] is None:
                        c["g_fin"] = rel
                    if flags & 0x04 and c["g_rst"] is None:
                        c["g_rst"] = rel
                    if win == 0:
                        c["g_win0"] += 1
                    if c["ack_max"] is None or ack > c["ack_max"]:
                        c["ack_max"] = ack
                else:
                    c["h_pkts"] += 1
                    if payload:
                        c["h_bytes"] += payload
                        c["h_lastdata"] = rel
                    if flags & 0x01 and c["h_fin"] is None:
                        c["h_fin"] = rel
                    if flags & 0x04 and c["h_rst"] is None:
                        c["h_rst"] = rel
                    if win == 0:
                        c["h_win0"] += 1
                if payload:
                    b = int(rel // bucket)
                    fl = flows.setdefault(b, [0, 0])
                    if guest_side:
                        fl[0] += payload
                    else:
                        fl[1] += payload
    print(f"records {n} (truncated {bad}); first packet t=0; last record at t={max(c['last'] for c in conns.values()):.3f}s" if conns else "no tcp")
    print("ether/other types:", dict(sorted(kinds.items(), key=lambda kv: str(kv[0]))))
    print("port  syn     lastpkt g_bytes    h_bytes   g_lastpayload h_lastpayload g_retr ack_of_echo(gave) g_fin  h_fin  g_rst h_rst gwin0 hwin0 gpkts hpkts")

    def f(x, w=8, p=2):
        return ("%*.*f" % (w, p, x)) if x is not None else "-".rjust(w)

    for key in sorted(conns, key=lambda k: conns[k]["first"]):
        c = conns[key]
        acked = (c["ack_max"] - 1) if c["ack_max"] is not None else None
        print(f"{key:<5d} {f(c['syn'],7,3)} {f(c['last'],8,3)} {c['g_bytes']:>8d} {c['h_bytes']:>9d} "
              f"{f(c['g_lastdata'],13,3)} {f(c['h_lastdata'],13,3)} {c['g_retrans']:>6d} {acked if acked is not None else '-':>15} "
              f"{f(c['g_fin'],6,2)} {f(c['h_fin'],6,2)} {f(c['g_rst'],5,2)} {f(c['h_rst'],5,2)} "
              f"{c['g_win0']:>5d} {c['h_win0']:>5d} {c['g_pkts']:>5d} {c['h_pkts']:>5d}")
    print(f"\npayload bytes per {bucket:g}s bucket (t = bucket start): guest->host, host->guest")
    if flows:
        for b in range(max(flows) + 1):
            g, h = flows.get(b, (0, 0))
            print(f"{b*bucket:7.0f}  {g:>10d}  {h:>10d}")


if __name__ == "__main__":
    main()
