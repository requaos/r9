# read8c.py — the second held-guest read (2026-12-12, the -smp 8 stress
# wedge): every process's role and user frame, the run queues' entries, the
# per-CPU Mach.  Raw table read by DWARF offsets (a Vec is cap, ptr, len).
# OUT/TAG as in read8.py.
import gdb
import os

OUT = os.environ.get("OUT", "/tmp/read8c.out")
TAG = os.environ.get("TAG", "")
SLOTS = 2048
fh = open(OUT + TAG, "w")
inf = gdb.selected_inferior()


def say(s=""):
    fh.write(s + "\n")
    fh.flush()


def rd(a, n):
    try:
        return bytes(inf.read_memory(a, n))
    except Exception:  # noqa
        return None


def word(a):
    b = rd(a, 8)
    return int.from_bytes(b, "little") if b else 0


def u(b):
    return int.from_bytes(b, "little")


STATES = {0: "Ready", 1: "Running", 2: "Blocked", 3: "Moribund"}
pt = gdb.lookup_type("x86_64::proc::Proc")
ut = gdb.lookup_type("x86_64::dat::Ureg")
poff = {f.name: f.bitpos // 8 for f in pt.fields()}
uoff = {f.name: f.bitpos // 8 for f in ut.fields()}
table = gdb.parse_and_eval("x86_64::proc::PROC_TABLE")
procs_v = table["data"]["value"]["procs"]
base = int(procs_v.address)
stride = int(procs_v.type.target().sizeof)
raw = rd(base, stride * SLOTS)
say("== processes (table at %#x, stride %d, read %s bytes)" % (base, stride, len(raw) if raw else "FAILED"))
slots = {}
for i in range(SLOTS):
    o = i * stride
    if u(raw[o + poff["pid"]:o + poff["pid"] + 8]) == 0:
        continue
    slots[i] = o


def vec(o, f):
    cap = u(raw[o + poff[f]:o + poff[f] + 8])
    ptr = u(raw[o + poff[f] + 8:o + poff[f] + 16])
    ln = u(raw[o + poff[f] + 16:o + poff[f] + 24])
    if ptr == 0 or ln == 0 or ln > 4096:
        return b""
    b = rd(ptr, ln)
    return b if b else b""


rows = []
for i, o in slots.items():
    pid = u(raw[o + poff["pid"]:o + poff["pid"] + 8])
    state = STATES.get(raw[o + poff["state"]], "?")
    frame = u(raw[o + poff["frame"]:o + poff["frame"] + 8])
    upc = usp = ucs = 0
    if frame > 0x1000:
        fr = rd(frame, ut.sizeof)
        if fr:
            upc = u(fr[uoff["pc"]:uoff["pc"] + 8])
            usp = u(fr[uoff["sp"]:uoff["sp"] + 8])
            ucs = u(fr[uoff["cs"]:uoff["cs"] + 8])
    ktop = u(raw[o + poff["kstack_top"]:o + poff["kstack_top"] + 8])
    ksp = u(raw[o + poff["context"] + 8:o + poff["context"] + 16])
    wr_p = u(raw[o + poff["wait_records"]:o + poff["wait_records"] + 8])
    wr_l = u(raw[o + poff["wait_records"] + 16:o + poff["wait_records"] + 24])
    rows.append((pid, i, state, raw[o + poff["is_kproc"]], raw[o + poff["blocked_in_kernel"]],
                 raw[o + poff["on_cpu"]], raw[o + poff["wake_pending"]], raw[o + poff["frozen"]],
                 raw[o + poff["cons_waiting"]], u(raw[o + poff["pml4_pa"]:o + poff["pml4_pa"] + 8]),
                 ktop, ksp, frame, upc, usp, ucs, wr_l,
                 u(raw[o + poff["sleep_until"]:o + poff["sleep_until"] + 8]),
                 u(raw[o + poff["pri"]:o + poff["pri"] + 4]),
                 vec(o, "name"), vec(o, "argv"), raw[o + poff["text_source"]]))
rows.sort()
say("pid  slot state     kproc blk oncpu wakep frz conswait pml4        kstack_top        saved_sp          frame            user pc        user sp        cs   waitrec sleep_until pri name argv")
for (pid, i, state, k, bk, oc, wp, fz, cw, pml4, ktop, ksp, frame, upc, usp, ucs, wrl, su, pri, nm, av, ts) in rows:
    say("%-4d %-4d %-9s %d     %d   %d     %d    %d   %d       %#-11x %#-17x %#-17x %#-16x %#-14x %#-14x %#-4x %d      %-11d %d   %r %r" % (
        pid, i, state, k, bk, oc, wp, fz, cw, pml4, ktop, ksp, frame, upc, usp, ucs, wrl, su, pri,
        nm.decode("utf8", "replace"), av.decode("utf8", "replace")[:50]))

say("")
say("== run queues")
try:
    rq = gdb.parse_and_eval("x86_64::proc::RUN_QUEUES")
    qa = rq["queues"]
    esz = int(qa.type.target().sizeof)
    qaddr = int(qa.address)
    say("  idle_mask = %#x" % int(rq["idle_mask"]["v"]["value"]))
    for c in range(8):
        a = qaddr + c * esz
        r = rd(a, esz)
        w = [u(r[k:k + 8]) for k in range(0, len(r) - 7, 8)]
        cap, ptr, head, ln = w[6], w[7], w[8], w[9]
        ent = []
        if ptr and ln:
            for k in range(min(ln, 16)):
                idx = (head + k) % cap if cap else 0
                ent.append(word(ptr + 8 * idx))
        say("  q%d cap=%d head=%d len=%d entries(front first)=%s queued=%d owner_cpu=%d rank=%d" % (
            c, cap, head, ln, ent, w[10], (w[5] & 0xffffffff), (w[5] >> 32)))
except Exception as e:  # noqa
    say("  (run queues: %s)" % str(e)[:300])

say("")
say("== per-CPU Mach")
try:
    vas = gdb.parse_and_eval("x86_64::smp::AP_MACH_VAS")
    mt = gdb.lookup_type("x86_64::dat::Mach")
    moff = {f.name: f.bitpos // 8 for f in mt.fields()}
    for c in range(16):
        try:
            va = int(vas[c]["v"]["value"])
        except Exception:  # noqa
            va = 0
        if not va:
            continue
        r = rd(va, 131200)
        cur = u(r[moff["current_proc"]:moff["current_proc"] + 8])
        pid = 0
        for i, o in slots.items():
            if base + o == cur:
                pid = u(raw[o + poff["pid"]:o + poff["pid"] + 8])
        say("  cpu %d mach=%#x online=%d current_proc=%#x (pid %d) cur_frame=%#x cur_kstack=%#x sched_from=%d ticks=%d syscalls=%d" % (
            c, va, r[moff["online"]], cur, pid,
            u(r[moff["cur_frame"]:moff["cur_frame"] + 8]), u(r[moff["cur_kstack"]:moff["cur_kstack"] + 8]),
            u(r[moff["sched_from"]:moff["sched_from"] + 8]),
            u(r[moff["ticks"]:moff["ticks"] + 8]), u(r[moff["syscalls"]:moff["syscalls"] + 8])))
except Exception as e:  # noqa
    say("  (machs: %s)" % str(e)[:300])

fh.close()
print(open(OUT + TAG).read(), end="")
