# sample8.py — one fast sample of a held r9 guest's vCPUs through the gdb stub
# (2026-12-12): per vCPU cs/pc/sp/cr3 and the nearest kernel frames.  OUT/TAG
# as in read8.py.  Meant to be run several times, a second apart.
import gdb
import os

TEXT_LO = 0xffffffff80000000
TEXT_HI = 0xffffffff90000000
OUT = os.environ.get("OUT", "/tmp/sample8.out")
TAG = os.environ.get("TAG", "")
fh = open(OUT + TAG, "w")
inf = gdb.selected_inferior()


def sym(a):
    try:
        return gdb.execute("info symbol 0x%x" % a, to_string=True).strip().replace(" in section .text", "")
    except Exception:  # noqa
        return "?"


def rd(a, n):
    try:
        return bytes(inf.read_memory(a, n))
    except Exception:  # noqa
        return None


rows = []
for t in inf.threads():
    t.switch()
    cs = int(gdb.parse_and_eval("$cs")) & 3
    pc = int(gdb.parse_and_eval("$pc"))
    sp = int(gdb.parse_and_eval("$sp"))
    try:
        cr3 = int(gdb.parse_and_eval("$cr3"))
    except Exception:  # noqa
        cr3 = 0
    raw = rd(sp, 1024)
    frames = []
    if raw:
        for i in range(0, len(raw) - 7, 8):
            v = int.from_bytes(raw[i:i + 8], "little")
            if TEXT_LO <= v < TEXT_HI:
                frames.append(sym(v))
                if len(frames) >= 4:
                    break
    rows.append((t.ptid[1] if len(t.ptid) > 1 else 0, cs, pc, sp, cr3, frames))
rows.sort()
for ptid, cs, pc, sp, cr3, frames in rows:
    fh.write("ptid %d ring %d cr3 %#x pc %#x %s sp %#x | %s\n" % (ptid, cs, cr3, pc, sym(pc), sp, " <- ".join(frames)))
fh.close()
print(open(OUT + TAG).read(), end="")
