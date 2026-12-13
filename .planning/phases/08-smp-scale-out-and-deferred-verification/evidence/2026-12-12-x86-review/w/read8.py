# read8.py — read a HELD r9 guest through QEMU's gdb stub (2026-12-12, the
# -smp 8 stress wedge).  Writes OUT (env) and prints.  Each section stands
# alone: one failing leaves the rest.
#   gdb -batch -q -nx <kernel-x64.elf> -ex 'set language rust' \
#       -ex 'set max-value-size unlimited' -ex 'set print max-depth 2' \
#       -ex 'target remote <sock>' -x read8.py -ex detach
import gdb
import os

TEXT_LO = 0xffffffff80000000
TEXT_HI = 0xffffffff90000000
OUT = os.environ.get("OUT", "/tmp/read8.out")
TAG = os.environ.get("TAG", "")
SLOTS = int(os.environ.get("SLOTS", "2048"))
LINES = int(os.environ.get("LINES", "14"))  # info line calls per stack

fh = open(OUT + TAG, "w")


def say(s=""):
    fh.write(s + "\n")
    fh.flush()


def sym(addr):
    try:
        return gdb.execute("info symbol 0x%x" % addr, to_string=True).strip()
    except Exception:  # noqa
        return ""


def line_of(addr):
    try:
        return gdb.execute("info line *0x%x" % addr, to_string=True).strip()
    except Exception:  # noqa
        return ""


inf = gdb.selected_inferior()


def rd(addr, n):
    try:
        return bytes(inf.read_memory(addr, n))
    except Exception:  # noqa
        return None


def word(addr):
    b = rd(addr, 8)
    return int.from_bytes(b, "little") if b else 0


def scan(sp, top, limit=8192):
    """kernel-text words from sp upward, symbolized, in order."""
    a = sp & ~7
    end = min(top, sp + limit) if top and top > sp else sp + limit
    raw = rd(a, max(0, end - a))
    if raw is None:
        say("    (unreadable at %#x)" % a)
        return []
    found = []
    for i in range(0, len(raw) - 7, 8):
        v = int.from_bytes(raw[i:i + 8], "little")
        if TEXT_LO <= v < TEXT_HI:
            s = sym(v)
            if " in section .text" in s:
                found.append((a + i - sp, v, s))
    return found


def addr_of(v):
    return int(v.address)


def vec_ptr(v):
    return word(addr_of(v)), int(v["len"])


def vec_bytes(v, cap=4096):
    p, ln = vec_ptr(v)
    return rd(p, ln) if p and 0 < ln < cap else (b"" if ln == 0 else None)


# ------------------------------------------------------------ 0. the vCPUs
say("== the vCPUs (stopped by the stub at the read)")
cpus = []
try:
    for t in inf.threads():
        t.switch()
        cs = int(gdb.parse_and_eval("$cs")) & 0xFFF
        pc = int(gdb.parse_and_eval("$pc"))
        sp = int(gdb.parse_and_eval("$sp"))
        ss = int(gdb.parse_and_eval("$ss")) & 0xFFF
        try:
            cr3 = int(gdb.parse_and_eval("$cr3"))
        except Exception:  # noqa
            cr3 = -1
        cpus.append((t, cs, ss, pc, sp, cr3))
    cpus.sort(key=lambda c: c[1] and c[4])  # stable; real order fixed below by Mach
except Exception as e:  # noqa
    say("  (threads: %s)" % str(e)[:200])

for n, (t, cs, ss, pc, sp, cr3) in enumerate(cpus):
    ring = cs & 3
    say("  vcpu %d ptid=%s cs=%#x ss=%#x cr3=%#x pc=%#x (%s) sp=%#x" % (
        n, t.ptid[1] if len(t.ptid) > 1 else t.ptid, cs, ss, cr3, pc, (sym(pc) or "?")[:90], sp))
    if ring == 0 and TEXT_LO <= pc < TEXT_HI:
        for k, (off, v, s) in enumerate(scan(sp, 0, 4096)):
            say("      %+6d %s" % (off, s[:100]))
            if k >= LINES:
                break
        say("      line of pc: %s" % line_of(pc)[:160])

# ------------------------------------------------------------- 1. the Machs
say("")
say("== per-CPU Mach (x86_64::smp::AP_MACH_VAS)")
machs = {}
try:
    vas = gdb.parse_and_eval("x86_64::smp::AP_MACH_VAS")
    mt = gdb.lookup_type("x86_64::dat::Mach")
    moff = {f.name: f.bitpos // 8 for f in mt.fields()}
    for c in range(64):
        va = int(vas[c])
        if not va:
            continue
        machs[c] = va
        cur = word(va + moff["current_proc"])
        say("  cpu %d mach=%#x online=%d started=%d current_proc=%#x cur_frame=%#x cur_kstack=%#x sched_from=%d sched_seeded=%d ticks=%d syscalls=%d" % (
            c, va, rd(va + moff["online"], 1)[0], rd(va + moff["started"], 1)[0], cur,
            word(va + moff["cur_frame"]), word(va + moff["cur_kstack"]),
            word(va + moff["sched_from"]), rd(va + moff["sched_seeded"], 1)[0],
            word(va + moff["ticks"]), word(va + moff["syscalls"])))
except Exception as e:  # noqa
    say("  (machs: %s)" % str(e)[:200])

# ---------------------------------------------------------- 2. the processes
say("")
say("== processes")
pt = gdb.lookup_type("x86_64::proc::Proc")
poff = {f.name: f.bitpos // 8 for f in pt.fields()}
ut = gdb.lookup_type("x86_64::dat::Ureg")
uoff = {f.name: f.bitpos // 8 for f in ut.fields()}
st = gdb.lookup_type("x86_64::proc::ProcState")
say("  sizeof Proc=%d state size=%d at +%d; Ureg pc+%d sp+%d cs+%d" % (
    pt.sizeof, st.sizeof, poff["state"], uoff["pc"], uoff["sp"], uoff["cs"]))
STATE_NAMES = {}
for nm in ("Ready", "Running", "Blocked", "Moribund"):
    try:
        STATE_NAMES[int(gdb.parse_and_eval("x86_64::proc::ProcState::" + nm))] = nm
    except Exception:  # noqa
        pass
say("  state discriminants: %s" % STATE_NAMES)
procs_by_addr = {}
try:
    table = gdb.parse_and_eval("x86_64::proc::PROC_TABLE")
    base = addr_of(table["data"]["value"]["procs"])
    stride = int(table["data"]["value"]["procs"].type.target().sizeof)
    say("  procs at %#x, slot stride %d" % (base, stride))
    raw = rd(base, stride * SLOTS)
    say("  table read: %s bytes" % (len(raw) if raw else "FAILED"))
    if raw:
        for i in range(SLOTS):
            o = i * stride
            pid = int.from_bytes(raw[o + poff["pid"]:o + poff["pid"] + 8], "little")
            if pid == 0:
                continue
            g = lambda f, n=1: raw[o + poff[f]:o + poff[f] + n]  # noqa: E731
            state = STATE_NAMES.get(g("state")[0], "?%d" % g("state")[0])
            slot = int.from_bytes(g("table_slot", 2), "little")
            name_p = int.from_bytes(g("name"), "little")
            name_l = int.from_bytes(g("name", 16)[8:16], "little")
            nm = rd(name_p, name_l) if name_p and 0 < name_l < 256 else b""
            argv_p = int.from_bytes(g("argv"), "little")
            argv_l = int.from_bytes(g("argv", 16)[8:16], "little")
            av = rd(argv_p, argv_l) if argv_p and 0 < argv_l < 512 else b""
            ctx = o + poff["context"]
            ksp = int.from_bytes(raw[ctx + 8:ctx + 16], "little")  # Label.sp is its second word
            ktop = int.from_bytes(g("kstack_top"), "little")
            frame = int.from_bytes(g("frame"), "little")
            upc = usw = ucs = 0
            if frame:
                fr = rd(frame, ut.sizeof)
                if fr:
                    upc = int.from_bytes(fr[uoff["pc"]:uoff["pc"] + 8], "little")
                    usw = int.from_bytes(fr[uoff["sp"]:uoff["sp"] + 8], "little")
                    ucs = int.from_bytes(fr[uoff["cs"]:uoff["cs"] + 8], "little")
            wr_p = int.from_bytes(g("wait_records"), "little")
            wr_l = int.from_bytes(g("wait_records", 32)[16:24], "little")
            procs_by_addr[base + o] = pid
            say("pid %-3d slot %-4d %-9s kproc=%d blk_kern=%d on_cpu=%d wake_pend=%d frozen=%d slot_ok=%s name=%r argv=%r" % (
                pid, slot, state, g("is_kproc")[0], g("blocked_in_kernel")[0], g("on_cpu")[0],
                g("wake_pending")[0], g("frozen")[0], slot == i, nm.decode("utf8", "replace"), av.decode("utf8", "replace")[:60]))
            say("      kstack %#x..%#x saved_sp=%#x frame=%#x user pc=%#x sp=%#x cs=%#x pml4=%#x wait_records=%d sleep_until=%d" % (
                ktop - 32768 if ktop else 0, ktop, ksp, frame, upc, usw, ucs,
                int.from_bytes(g("pml4_pa"), "little"), wr_l, int.from_bytes(g("sleep_until"), "little")))
except Exception as e:  # noqa
    say("  (processes: %s)" % str(e)[:300])

# ----------------------------------------------- 3. the stacks: running first
say("")
say("== kernel stacks (Running procs: from their CPU's live sp; Blocked: from the saved sp)")
try:
    for n, (t, cs, ss, pc, sp, cr3) in enumerate(cpus):
        t.switch()
    # which proc a CPU runs: the kstack whose 32 KiB span holds its sp
    table = gdb.parse_and_eval("x86_64::proc::PROC_TABLE")
    base = addr_of(table["data"]["value"]["procs"])
    stride = int(table["data"]["value"]["procs"].type.target().sizeof)
    raw = rd(base, stride * SLOTS)
    tops = {}
    for i in range(SLOTS):
        o = i * stride
        pid = int.from_bytes(raw[o + poff["pid"]:o + poff["pid"] + 8], "little")
        if pid:
            tops[pid] = int.from_bytes(raw[o + poff["kstack_top"]:o + poff["kstack_top"] + 8], "little")
    for n, (t, cs, ss, pc, sp, cr3) in enumerate(cpus):
        t.switch()
        owner = None
        for pid, ktop in tops.items():
            if ktop - 0x8000 <= sp < ktop:
                owner = (pid, ktop)
                break
        say("  vcpu %d: %s" % (n, ("runs pid %d (kstack top %#x)" % owner) if owner else "no proc kstack names this sp"))
    for i in range(SLOTS):
        o = i * stride
        pid = int.from_bytes(raw[o + poff["pid"]:o + poff["pid"] + 8], "little")
        if not pid:
            continue
        state = STATE_NAMES.get(raw[o + poff["state"]], "?")
        ctx = o + poff["context"]
        ksp = int.from_bytes(raw[ctx + 8:ctx + 16], "little")
        ktop = tops[pid]
        live = None
        for n, (t, cs, ss, pc, sp, cr3) in enumerate(cpus):
            if ktop - 0x8000 <= sp < ktop:
                live = (n, sp)
        say("  pid %d %s%s:" % (pid, state, (" (live on vcpu %d)" % live[0]) if live else ""))
        start = live[1] if live else ksp
        if state == "Moribund":
            continue
        for k, (off, v, s) in enumerate(scan(start, ktop, 6144)):
            say("      %+6d %s" % (off, s[:110]))
            if k >= 10:
                break
except Exception as e:  # noqa
    say("  (stacks: %s)" % str(e)[:300])

# ---------------------------------------------------------- 4. the run queues
say("")
say("== run queues (x86_64::proc::RUN_QUEUES)")
try:
    rq = gdb.parse_and_eval("x86_64::proc::RUN_QUEUES")
    rt = rq.type.target() if rq.type.code == gdb.TYPE_CODE_PTR else rq.type
    rq = rq.dereference() if rq.type.code == gdb.TYPE_CODE_PTR else rq
    say("  type %s size %d" % (str(rt), rt.sizeof))
    for f in rt.fields():
        say("  field %-12s at +%d %s" % (f.name, f.bitpos // 8, str(f.type)[:60]))
    qa = rq["queues"]
    esz = int(qa.type.target().sizeof)
    qaddr = addr_of(qa)
    say("  queue stride %d; queues[0] at %#x" % (esz, qaddr))
    idle = int(rq["idle_mask"]["v"]["value"]) if "idle_mask" in [f.name for f in rt.fields()] else -1
    say("  idle_mask = %#x" % idle)
    # each CpuQueue: IrqSpinLock<VecDeque<u64>> then a queued counter; read raw words
    for c in range(16):
        a = qaddr + c * esz
        raw = rd(a, esz)
        if raw is None:
            break
        w = [int.from_bytes(raw[k:k + 8], "little") for k in range(0, len(raw) - 7, 8)]
        say("  q%-2d %s" % (c, " ".join("%x" % x for x in w[:10])))
        try:
            q = qa[c]["q"]
            say("      locked=%s len=%s data=%s" % (
                str(q["data"]["locked"])[:40] if "locked" in [f.name for f in q["data"].type.fields()] else "?",
                q["data"]["value"]["len"],
                [int(q["data"]["value"]["buf"]["inner"]["__0"][k]) for k in range(min(8, int(q["data"]["value"]["len"]))) ] if int(q["data"]["value"]["len"]) else []))
        except Exception as e:  # noqa
            say("      (typed read: %s)" % str(e)[:140])
except Exception as e:  # noqa
    say("  (run queues: %s)" % str(e)[:300])

# ------------------------------------------------------------- 5. devip state
say("")
say("== devip waiter sets, deadline, the tick")
try:
    for name in ("NET_WAITERS", "PENDING_WAKES"):
        ws = gdb.parse_and_eval("port::devip::stack::%s" % name)["data"]["value"]
        pids = []
        arr = ws["pids"]
        for i in range(64):
            try:
                v = int(arr[i]["pid"]["v"]["value"]) if "pid" in [f.name for f in arr[i].type.fields()] else int(arr[i])
            except Exception:  # noqa
                v = 0
            if v:
                pids.append(v)
        say("  %-13s pids=%s dropped=%s" % (name, pids, ws.get("dropped") if hasattr(ws, "get") else ws["dropped"]))
except Exception as e:  # noqa
    say("  (waiter sets: %s)" % str(e)[:300])
try:
    say("  NET_DEADLINE=%#x TICKS=%d" % (
        int(gdb.parse_and_eval("port::devip::stack::NET_DEADLINE")["v"]["value"]),
        int(gdb.parse_and_eval("x86_64::platform::q35::timer::TICKS")["v"]["value"])))
except Exception as e:  # noqa
    say("  (clock: %s)" % str(e)[:200])

fh.close()
try:
    print(open(OUT + TAG).read())
except Exception:  # noqa
    pass
