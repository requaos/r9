#!/usr/bin/env python3
"""Host helper for nix/gates/desktop-evidence.sh (stdlib only; run with python3 -I).

  qmp.py screendump QMP FILE            PNG screendump (falls back to PPM)
  qmp.py pixel QMP X Y                  `R G B` at one screen pixel
  qmp.py hmp QMP 'info status'          one human-monitor command, output on stdout
  qmp.py quit QMP
  qmp.py input QMP W H STEP...          inject input; STEP is one of
        kd:K ku:K kt:K   key down/up/tap (QEMU qcode, e.g. ctrl alt shift meta_l ret)
        text:S           type S (US layout; `_` is a space, `~n` a newline)
        bd:B bu:B        button down/up (left middle right)
        mv:X,Y           absolute tablet move in guest pixels
        wh:up wh:down    one wheel detent (press + release)
        sl:MS            sleep
        A+B+...          send A, B, ... in one input-send-event (one host instant)
  qmp.py traces QMP W H CX CY OUT.json HX HY  run the §5 trace table around (CX, CY);
                                        the hover trace wheels at (HX, HY)
  qmp.py serial-pump SOCK LOG FIFO      copy serial output to LOG, FIFO bytes to serial
  qmp.py decode-mouse BLOCK TRACES.json OUT [legacy|nowheel]   decode a dumped mousetrace log
                                        per trace (legacy: LEGACY_EXPECT, nowheel: NOWHEEL_EXPECT)
  qmp.py wheel-records BLOCK            records in a dumped mousetrace log carrying 8 or 16
  qmp.py compare-traces BASE RUN OUT    per-trace observations of two decoded runs
  qmp.py diff A.png B.png X0 Y0 X1 Y1   count differing pixels outside one rectangle
  qmp.py diff-in A.png B.png X0 Y0 X1 Y1  count differing pixels inside it
  qmp.py colors A.png X0 Y0 X1 Y1       distinct colours inside a rectangle and the top four
  qmp.py wctl WINS.txt X0 Y0            `X1 Y1` of the `r9ev wins` window whose wctl starts at X0 Y0
  qmp.py drawstress FRAME.txt           load window, forks inside it and their longest gap
  qmp.py selftest -                     check the transcript parsers on fixed inputs
"""

import bisect
import json
import os
import re
import select
import socket
import struct
import sys
import time
import zlib

ABS_MAX = 0x7FFF


class Qmp:
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(30)
        self.sock.connect(path)
        self.file = self.sock.makefile("rwb")
        self._read()
        self.call("qmp_capabilities")

    def _read(self):
        while True:
            line = self.file.readline()
            if not line:
                raise SystemExit("qmp: connection closed")
            msg = json.loads(line)
            if "event" not in msg:
                return msg

    def call(self, command, **arguments):
        payload = {"execute": command}
        if arguments:
            payload["arguments"] = arguments
        self.file.write(json.dumps(payload).encode() + b"\n")
        self.file.flush()
        msg = self._read()
        if "error" in msg:
            raise RuntimeError(f"{command}: {msg['error'].get('desc', msg['error'])}")
        return msg.get("return")


def key_event(qcode, down):
    return {"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": qcode}}}


def btn_event(button, down):
    return {"type": "btn", "data": {"down": down, "button": button}}


def abs_events(x, y, width, height):
    sx = round(x * ABS_MAX / max(width - 1, 1))
    sy = round(y * ABS_MAX / max(height - 1, 1))
    return [{"type": "abs", "data": {"axis": "x", "value": sx}},
            {"type": "abs", "data": {"axis": "y", "value": sy}}]


SHIFTED = dict(zip('~!@#$%^&*()_+{}|:"<>?', "`1234567890-=[]\\;',./"))
PLAIN = {" ": "spc", "\n": "ret", "\t": "tab", "-": "minus", "=": "equal", "[": "bracket_left",
         "]": "bracket_right", "\\": "backslash", ";": "semicolon", "'": "apostrophe",
         "`": "grave_accent", ",": "comma", ".": "dot", "/": "slash"}


def char_keys(ch):
    if ch.isascii() and ch.isalpha():
        return (["shift"] if ch.isupper() else []) + [ch.lower()]
    if ch.isdigit():
        return [ch]
    if ch in PLAIN:
        return [PLAIN[ch]]
    if ch in SHIFTED:
        base = SHIFTED[ch]
        return ["shift", base if base.isdigit() else PLAIN[base]]
    raise SystemExit(f"qmp: cannot type {ch!r}")


def tap_events(keys):
    return [[key_event(k, True) for k in keys], [key_event(k, False) for k in reversed(keys)]]


def step_events(step, width, height):
    """One STEP token -> a list of event batches (each batch is one input-send-event)."""
    kind, _, arg = step.partition(":")
    if kind == "kd":
        return [[key_event(arg, True)]]
    if kind == "ku":
        return [[key_event(arg, False)]]
    if kind == "kt":
        return tap_events([arg])
    if kind == "text":
        text = arg.replace("~n", "\n").replace("_", " ")
        return [batch for ch in text for batch in tap_events(char_keys(ch))]
    if kind == "bd":
        return [[btn_event(arg, True)]]
    if kind == "bu":
        return [[btn_event(arg, False)]]
    if kind == "mv":
        x, y = (int(v) for v in arg.split(","))
        return [abs_events(x, y, width, height)]
    if kind == "wh":
        wheel = {"up": "wheel-up", "down": "wheel-down"}[arg]
        return [[btn_event(wheel, True)], [btn_event(wheel, False)]]
    raise SystemExit(f"qmp: bad step {step!r}")


QMP_SCALE = float(os.environ.get("R9_EVIDENCE_QMP_SCALE", "1"))
TRACE_SCALE = float(os.environ.get("R9_EVIDENCE_TRACE_SCALE", "1"))


def run_steps(qmp, width, height, steps, scale=None):
    if scale is None:
        scale = QMP_SCALE
    for step in steps:
        if step.startswith("sl:"):
            time.sleep(int(step[3:]) / 1000 * scale)
            continue
        if "+" in step and not step.startswith("text:"):
            batch = [e for part in step.split("+") for b in step_events(part, width, height) for e in b]
            qmp.call("input-send-event", events=batch)
            continue
        for batch in step_events(step, width, height):
            qmp.call("input-send-event", events=batch)
            time.sleep(0.012 * scale)


# Design §5 traces under the staged example bindings (ctrl+right=button2, alt+left=button3,
# shift+right=cut, meta+left=paste, left+right=middle, ctrl+alt+middle=button1; invert=true).
# `expect` is the logical mask transition sequence; it is a reference, not a verdict.
TRACES = [
    ("ctrl-right-ctrlup-move", "kd:ctrl bd:right sl:60 ku:ctrl sl:60 MOVE bu:right", "2,0", "2,2(move),0"),
    ("ctrl-right-rightup-first", "kd:ctrl bd:right sl:60 bu:right ku:ctrl", "2,0", "2,0"),
    ("right-then-ctrl", "bd:right sl:120 kd:ctrl sl:60 bu:right ku:ctrl", "4,0", "right then Ctrl stays B3"),
    ("left-right-quick", "bd:left+bd:right sl:80 bu:right bu:left", "2,0", "quick left+right"),
    ("right-left-quick", "bd:right+bd:left sl:80 bu:left bu:right", "2,0", "quick right+left"),
    ("left-delayed-right", "bd:left sl:200 bd:right sl:80 bu:right sl:60 bu:left", "1,5,1,0", "delayed left then right"),
    ("shift-right-cut", "kd:shift bd:right sl:80 bu:right ku:shift", "1,3,1,0", "cut"),
    ("meta-left-paste", "kd:meta_l bd:left sl:80 bu:left ku:meta_l", "1,5,1,0", "paste"),
    ("left-held-ctrl-right", "bd:left sl:150 kd:ctrl bd:right sl:80 bu:right ku:ctrl sl:60 bu:left", "1,3,1,0",
     "left held then Ctrl+right"),
    ("alt-left-b3", "kd:alt bd:left sl:80 bu:left ku:alt", "4,0", "alt+left=button3"),
    ("ctrl-alt-middle-b1", "kd:ctrl kd:alt bd:middle sl:80 bu:middle ku:alt ku:ctrl", "1,0", "ctrl+alt+middle=button1"),
    ("physical-middle", "bd:middle sl:80 bu:middle", "2,0", "hardware middle"),
    ("wheel-up", "wh:up", "16,0", "one detent, invert=true"),
    ("wheel-down", "wh:down", "8,0", "one detent, invert=true"),
    ("wheel-left-held", "bd:left sl:80 wh:up sl:60 bu:left", "1,17,1,0", "wheel while B1 held, invert=true"),
    ("hover-unfocused-wheel", "HOVER sl:150 wh:up sl:150 wh:down sl:150 BACK", "16,0,8,0",
     "pointer over the unfocused shell; followsPointer=false keeps the wheel on the focused reader"),
]


# H21 references for rio reading legacy /dev/mouse (no modifiers): modifier-triggered
# bindings are ignored, so only left+right=middle and identity apply; key events make no
# record. Wheel rows assume this kernel's legacy wheel pulses (a pre-B1 kernel sent none).
# Mirrored by rio tests/pointer.rs legacy_source_runs_the_evidence_traces_without_modifiers.
LEGACY_EXPECT = {
    "ctrl-right-ctrlup-move": "4,0",
    "ctrl-right-rightup-first": "4,0",
    "right-then-ctrl": "4,0",
    "left-right-quick": "2,0",
    "right-left-quick": "2,0",
    "left-delayed-right": "1,5,1,0",
    "shift-right-cut": "4,0",
    "meta-left-paste": "1,0",
    "left-held-ctrl-right": "1,5,1,0",
    "alt-left-b3": "1,0",
    "ctrl-alt-middle-b1": "2,0",
    "physical-middle": "2,0",
    "wheel-up": "16,0",
    "wheel-down": "8,0",
    "wheel-left-held": "1,17,1,0",
    "hover-unfocused-wheel": "16,0,8,0",
}


def strip_wheel(expect):
    """A legacy expectation as a source without wheel pulses delivers it: 8/16 cleared,
    repeats merged and leading zeros dropped, as decode_mouse reduces a trace."""
    masks = []
    for mask in expect.split(","):
        mask = str(int(mask) & ~24)
        if not masks or masks[-1] != mask:
            masks.append(mask)
    while masks and masks[0] == "0":
        masks.pop(0)
    return ",".join(masks) or "(none)"


# H21 no-wheel case (R9_EVIDENCE_NO_WHEEL=1, wheelstrip over /dev/mouse). Mirrored by rio
# tests/pointer.rs stripped_legacy_stream_and_wheel_off_both_run_the_nowheel_traces.
NOWHEEL_EXPECT = {name: strip_wheel(expect) for name, expect in LEGACY_EXPECT.items()}


def run_traces(qmp, width, height, cx, cy, out, hover):
    table = []
    names = {"MOVE": f"mv:{cx + 12},{cy + 9}", "HOVER": f"mv:{hover[0]},{hover[1]}", "BACK": f"mv:{cx},{cy}"}
    for index, (name, steps, expect, note) in enumerate(TRACES):
        marker = (cx - 60 + index * 3, cy - 40)
        run_steps(qmp, width, height, [f"mv:{marker[0]},{marker[1]}", "sl:150", f"mv:{cx},{cy}", "sl:150"],
                  TRACE_SCALE)
        expanded = [names.get(s, s) for s in steps.split()]
        run_steps(qmp, width, height, expanded, TRACE_SCALE)
        time.sleep(0.4 * TRACE_SCALE)
        table.append({"name": name, "marker": marker, "steps": steps, "expect": expect, "note": note})
    run_steps(qmp, width, height, [f"mv:{cx - 60 + len(TRACES) * 3},{cy - 40}", "sl:150"], TRACE_SCALE)
    with open(out, "w") as handle:
        json.dump(table, handle, indent=1)


# One mousetrace line per record: `m|r x y buttons msec [mods seq]`; `!`/`#` lines are its notes.
RECORD = re.compile(rb"^([mr]) (-?\d+) (-?\d+) (-?\d+) (-?\d+)\b", re.M)
NOTE = re.compile(rb"^([!#] .*?)\r?$", re.M)


def mouse_block(block_path):
    """(records, notes, found) of a dumped `r9ev dumpreader` block."""
    data = open(block_path, "rb").read()
    match = re.search(rb"R9EV-MOUSE-BEGIN(.*?)R9EV-MOUSE-END", data, re.S)
    body = match.group(1).replace(b"\r", b"") if match else b""
    records = [(k.decode(), int(x), int(y), int(b), int(t)) for k, x, y, b, t in RECORD.findall(body)]
    notes = [n.decode(errors="replace") for n in NOTE.findall(body)]
    return records, notes, match is not None


def wheel_records(block_path):
    records, _, found = mouse_block(block_path)
    if not found:
        raise SystemExit("qmp: no R9EV-MOUSE block")
    return sum(1 for r in records if r[0] == "m" and r[3] & 24)


def decode_mouse(block_path, traces_path, out_path, legacy=None):
    records, notes, found = mouse_block(block_path)
    anomalies = sum(1 for n in notes if n.startswith("!"))
    traces = json.load(open(traces_path))
    table = {"legacy": LEGACY_EXPECT, "nowheel": NOWHEEL_EXPECT}.get(legacy)
    if table is not None:
        for trace in traces:
            trace["expect"] = table.get(trace["name"], "?")
    lines = [f"records={len(records)} anomalies={anomalies} source={'present' if found else 'missing'}"]
    if table is not None:
        final = next((r[3] for r in reversed(records) if r[0] == "m"), None)
        lines.append(f"expectations={legacy} final_buttons={final} (0 = no stuck buttons)")
    lines += notes
    starts = []
    for trace in traces:
        mx, my = trace["marker"]
        at = next((i for i, r in enumerate(records)
                   if r[0] == "m" and abs(r[1] - mx) <= 1 and abs(r[2] - my) <= 1 and r[3] == 0
                   and all(i > s for s in starts)), None)
        starts.append(at if at is not None else -1)
    for index, trace in enumerate(traces):
        begin = starts[index]
        if begin < 0:
            lines.append(f"{trace['name']}: expect={trace['expect']} observed=MARKER-NOT-FOUND")
            continue
        end = next((s for s in starts[index + 1:] if s > begin), len(records))
        masks, moved = [], False
        for kind, x, y, buttons, _ in records[begin + 1:end]:
            if kind != "m":
                masks.append("r")
                continue
            if abs(x - trace["marker"][0]) <= 1 and abs(y - trace["marker"][1]) <= 1:
                continue
            if masks and masks[-1] == str(buttons):
                moved = moved or buttons != 0
                continue
            masks.append(str(buttons))
        while masks and masks[0] == "0":
            masks.pop(0)
        observed = ",".join(masks) or "(none)"
        same = "same" if observed == trace["expect"] else "differs"
        lines.append(f"{trace['name']}: expect={trace['expect']} observed={observed} "
                     f"held_motion={'yes' if moved else 'no'} ({same}; reference only)")
    with open(out_path, "w") as handle:
        handle.write("\n".join(lines) + "\n")
        for record in records:
            handle.write("%s %d %d %d %d\n" % record)


TRACE_LINE = re.compile(r"^([a-z0-9-]+): expect=(\S+) observed=(\S+)")


def compare_traces(base_path, run_path, out_path):
    """Per trace: the base run's observation (iter3, extended input) beside this run's."""
    def table(path):
        try:
            text = open(path).read()
        except OSError:
            return None
        return {m.group(1): m.group(3) for m in map(TRACE_LINE.match, text.splitlines()) if m}
    base, run = table(base_path), table(run_path)
    lines = [f"base={base_path} ({'missing' if base is None else 'read'})", f"run={run_path}"]
    for name, _, _, _ in TRACES:
        b = (base or {}).get(name, "-")
        r = (run or {}).get(name, "-")
        lines.append(f"{name}: extended={b} legacy={r} legacy_expect={LEGACY_EXPECT[name]} "
                     f"{'unchanged' if b == r else 'changed'}")
    with open(out_path, "w") as handle:
        handle.write("\n".join(lines) + "\n")


def png_rows(path):
    """(width, height, rows of RGB bytes) of a screendump PNG (8-bit RGB/RGBA)."""
    data = open(path, "rb").read()
    pos, idat = 8, b""
    while pos < len(data):
        (length,) = struct.unpack(">I", data[pos:pos + 4])
        kind, body = data[pos + 4:pos + 8], data[pos + 8:pos + 8 + length]
        pos += 12 + length
        if kind == b"IHDR":
            width, height, depth, color = struct.unpack(">IIBB", body[:10])
            if depth != 8 or color not in (2, 6):
                raise SystemExit(f"qmp: {path}: unsupported PNG depth/color {depth}/{color}")
        elif kind == b"IDAT":
            idat += body
    raw, bpp = zlib.decompress(idat), {2: 3, 6: 4}[color]
    stride, rows, prev, at = width * bpp, [], bytearray(width * bpp), 0
    for _ in range(height):
        kind, line = raw[at], bytearray(raw[at + 1:at + 1 + stride])
        at += 1 + stride
        for i in range(stride):
            a = line[i - bpp] if i >= bpp else 0
            b = prev[i]
            c = prev[i - bpp] if i >= bpp else 0
            if kind == 1:
                line[i] = (line[i] + a) & 255
            elif kind == 2:
                line[i] = (line[i] + b) & 255
            elif kind == 3:
                line[i] = (line[i] + (a + b) // 2) & 255
            elif kind == 4:
                pa, pb, pc = abs(b - c), abs(a - c), abs(a + b - 2 * c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        rows.append(bytes(line[j] for j in range(stride) if bpp == 3 or j % 4 != 3))
        prev = line
    return width, height, rows


def png_diff(a_path, b_path, rect, inside=False):
    """Pixels that differ between two screendumps outside (or only inside) rect."""
    wa, ha, ra = png_rows(a_path)
    wb, hb, rb = png_rows(b_path)
    if (wa, ha) != (wb, hb):
        return f"size-differs {wa}x{ha} {wb}x{hb}"
    x0, y0, x1, y1 = rect
    count = 0
    for y in range(ha):
        for x in range(wa):
            if (x0 <= x < x1 and y0 <= y < y1) != inside:
                continue
            if ra[y][x * 3:x * 3 + 3] != rb[y][x * 3:x * 3 + 3]:
                count += 1
    return f"{count}"


def png_colors(path, rect):
    """`distinct=N top=RRGGBB:count,...` inside rect: a blank window is one colour."""
    width, height, rows = png_rows(path)
    x0, y0, x1, y1 = rect
    counts = {}
    for y in range(max(y0, 0), min(y1, height)):
        for x in range(max(x0, 0), min(x1, width)):
            pixel = rows[y][x * 3:x * 3 + 3]
            counts[pixel] = counts.get(pixel, 0) + 1
    top = sorted(counts.items(), key=lambda item: -item[1])[:4]
    return f"distinct={len(counts)} top=" + ",".join(f"{p.hex()}:{n}" for p, n in top)


# Harvey's wctl read: `minx miny maxx maxy current|notcurrent visible|hidden`, %11d-padded;
# rio's --stdio wsys still writes `r minx miny maxx maxy`.
WCTL_RE = re.compile(r"\bwctl=\s*(?:r\s+)?(-?\d+)\s+(-?\d+)\s+(-?\d+)\s+(-?\d+)")


def wctl_max(text, x0, y0):
    """`X1 Y1` of the first `wctl=` rectangle starting at (x0, y0), else ''."""
    for line in text.splitlines():
        m = WCTL_RE.search(line)
        if m and (int(m[1]), int(m[2])) == (x0, y0):
            return f"{m[3]} {m[4]}"
    return ""


DS_DRAW_RE = re.compile(r"R9DS-DRAW (\S+) write=(\d+) start=(\d+) end=(\d+)")
DS_FORK_RE = re.compile(r"R9DS-FORK n=(\d+) t=(\d+)")


def drawstress_stats(text):
    """key=value lines from a drawstress frame: the load window (first `d` write's
    start to the last one's end), each client's first write into it, the forks printed
    inside it, their longest gap and where in the window that gap starts."""
    writes = {}
    first = {}
    first_end = {}
    ends = {"off": [], "win": []}
    longest = 0
    spans = []
    for m in DS_DRAW_RE.finditer(text):
        writes[m[1]] = writes.get(m[1], 0) + 1
        start, end = int(m[3]), int(m[4])
        first[m[1]] = min(first.get(m[1], start), start)
        if m[1] in ends:
            ends[m[1]].append(end)
            if m[2] == "1":
                first_end[m[1]] = end
        spans.append((start, end, m[1]))
        longest = max(longest, end - start)
    forks = sorted({int(m[1]): int(m[2]) for m in DS_FORK_RE.finditer(text)}.values())
    out = {"draw_writes": " ".join(f"{k}:{v}" for k, v in sorted(writes.items())) or "none",
           "max_write_ms": longest, "forks_total": len(forks)}
    if not spans:
        out.update(draw_first_ms="none", load_ms=0, forks_in_load=0, per_sec_in_load="0.0",
                   max_gap_ms=0, max_gap_at_ms=0)
        return out
    w0, w1 = min(s for s, _, _ in spans), max(e for _, e, _ in spans)
    overlap = min(first_end.values()) - max(first.values()) if len(first_end) == 2 else 0
    for times in ends.values():
        times.sort()
    # Equal millisecond stamps don't establish ordering.
    passes = 0
    for start, end, name in spans:
        peer = ends["win" if name == "off" else "off"]
        passes = max(passes, bisect.bisect_left(peer, end) - bisect.bisect_right(peer, start))
    out.update(first_overlap_ms=max(0, overlap), max_peer_completions=passes)
    inside = [t for t in forks if w0 <= t <= w1]
    marks = [w0] + inside + [w1]
    load = max(w1 - w0, 1)
    gap, at = max((b - a, a - w0) for a, b in zip(marks, marks[1:]))
    out.update(draw_first_ms=" ".join(f"{k}:{v - w0}" for k, v in sorted(first.items())),
               load_ms=w1 - w0, forks_in_load=len(inside),
               per_sec_in_load=f"{len(inside) * 1000 / load:.1f}", max_gap_ms=gap, max_gap_at_ms=at)
    return out


def selftest():
    frame = ("R9EV-BEGIN e009 drawstress 60\n"
             "R9DS-FORK n=1 t=1000\n"
             "R9DS-DRAW off write=1 start=1000 end=5000 ms=4000\n"
             "R9DS-FORK n=2 t=1500\nR9DS-FORK n=3 t=2000\n"
             "cpu1: some kernel R9DS-FORK n=4 t=4200 print\n"
             "R9DS-DRAW win write=1 start=5000 end=9000 ms=4000\n"
             "R9DS-FORK n=4 t=4200\nR9DS-FORK n=5 t=9500\n")
    got = drawstress_stats(frame)
    want = {"draw_writes": "off:1 win:1", "max_write_ms": 4000, "forks_total": 5,
            "draw_first_ms": "off:0 win:4000", "load_ms": 8000, "forks_in_load": 4,
            "per_sec_in_load": "0.5", "max_gap_ms": 4800, "max_gap_at_ms": 3200,
            "first_overlap_ms": 0, "max_peer_completions": 0}
    if got != want:
        raise SystemExit(f"selftest: drawstress_stats = {got!r}, want {want!r}")
    if drawstress_stats("nothing\n")["draw_writes"] != "none":
        raise SystemExit("selftest: drawstress_stats on an empty frame")
    overlap = frame.replace("start=5000", "start=1010")
    fair = drawstress_stats(overlap)
    if fair["first_overlap_ms"] != 3990 or fair["max_peer_completions"] != 1:
        raise SystemExit("selftest: overlapping draw writes")
    starved = drawstress_stats(overlap + "R9DS-DRAW off write=2 start=5001 end=8999\n")
    if starved["max_peer_completions"] != 2:
        raise SystemExit("selftest: repeated DRAW overtaking")
    harvey = ("process 9 exited: \"\"\n"
              "win=/mnt/wsys/wsys/1 label=rc wctl=85 77 767 537 current visible\n"
              "win=/mnt/wsys/wsys/2 label=acme wctl=64 64 678 524 notcurrent visible\n")
    padded = "win=/mnt/wsys/wsys/2 label=acme wctl=         64          64         678         524  notcurrent     visible\n"
    # iter6-acme e005: no /mnt/wsys, so the glob stayed literal and cat failed.
    missing = ("win=/mnt/wsys/wsys/* label=process 137 exited: \"\"\n"
               " wctl=process 139 exited: \"\"\n"
               "cat: can't open /mnt/wsys/wsys/*/wctl: '/mnt/wsys' devroot: name not found\n")
    cases = [
        (harvey, 64, 64, "678 524"),
        (harvey, 85, 77, "767 537"),
        (padded, 64, 64, "678 524"),
        ("win=x label=y wctl=r 64 64 678 524\n", 64, 64, "678 524"),
        (harvey, 60, 60, ""),
        (missing, 64, 64, ""),
    ]
    for text, x0, y0, want in cases:
        got = wctl_max(text, x0, y0)
        if got != want:
            raise SystemExit(f"selftest: wctl_max({x0},{y0}) = {got!r}, want {want!r} in {text!r}")
    nowheel = {"wheel-up": "(none)", "wheel-down": "(none)", "wheel-left-held": "1,0",
               "hover-unfocused-wheel": "(none)"}
    for name, legacy in LEGACY_EXPECT.items():
        want = nowheel.get(name, legacy)
        if NOWHEEL_EXPECT[name] != want:
            raise SystemExit(f"selftest: NOWHEEL_EXPECT[{name}] = {NOWHEEL_EXPECT[name]!r}, want {want!r}")
    if set(NOWHEEL_EXPECT) != {t[0] for t in TRACES}:
        raise SystemExit("selftest: NOWHEEL_EXPECT does not name every trace")
    import tempfile
    block = (b"R9EV-MOUSE-BEGIN\r\n# header\nm 1 2 0 5\nm 1 2 8 6\nm 1 2 0 7\nr 0 0 0 8\n"
             b"m 3 4 17 9 0 12\nm 3 4 1 10\nR9EV-MOUSE-END\n")
    with tempfile.NamedTemporaryFile(suffix=".txt") as handle:
        handle.write(block)
        handle.flush()
        if wheel_records(handle.name) != 2:
            raise SystemExit(f"selftest: wheel_records = {wheel_records(handle.name)}, want 2")
    print(f"selftest ok: {len(cases)} wctl cases, 4 drawstress cases, {len(NOWHEEL_EXPECT)} no-wheel traces, wheel-records")


def serial_pump(sock_path, log_path, fifo_path):
    deadline = time.time() + 600
    while True:
        try:
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            sock.connect(sock_path)
            break
        except OSError:
            sock.close()
            if time.time() > deadline:
                raise SystemExit("serial-pump: serial socket never appeared")
            time.sleep(0.2)
    fifo = os.open(fifo_path, os.O_RDWR | os.O_NONBLOCK)
    with open(log_path, "ab", buffering=0) as log:
        while True:
            ready, _, _ = select.select([sock, fifo], [], [], 1.0)
            if sock in ready:
                data = sock.recv(65536)
                if not data:
                    return
                log.write(data)
            if fifo in ready:
                data = os.read(fifo, 65536)
                for byte in data:
                    sock.sendall(bytes([byte]))
                    time.sleep(0.004)


def screen_dump(qmp):
    """(width, pixels) of a fresh 8-bit P6 screendump."""
    path = f"/tmp/r9ev-pixel-{os.getpid()}.ppm"
    try:
        qmp.call("screendump", filename=path)
        data = open(path, "rb").read()
    finally:
        if os.path.exists(path):
            os.unlink(path)
    fields = data.split(maxsplit=4)
    if fields[0] != b"P6" or int(fields[3]) != 255:
        raise SystemExit("qmp: screendump is not an 8-bit P6 PPM")
    return int(fields[1]), fields[4]


def screen_pixel(qmp, width, pixels, x, y):
    offset = (y * width + x) * 3
    return tuple(pixels[offset:offset + 3])


# fbcons paints a (30,48,68) title bar and a (90,220,180) cursor at y=165..166 just
# after its 12px-per-char prompt ("user: " ends at x=90, "passphrase: " at x=162).
# The screendump shows fbcons with red and blue swapped, so accept either order.
def login_state(qmp):
    dump = screen_dump(qmp)
    if screen_pixel(qmp, *dump, 5, 5) not in ((30, 48, 68), (68, 48, 30)):
        return "other"
    for name, x in (("user", 90), ("passphrase", 162)):
        if screen_pixel(qmp, *dump, x + 5, 165) in ((90, 220, 180), (180, 220, 90)):
            return name
    return "fbcons"


def main(argv):
    if len(argv) < 3:
        raise SystemExit(__doc__)
    command, target = argv[1], argv[2]
    if command == "serial-pump":
        serial_pump(target, argv[3], argv[4])
        return
    if command in ("diff", "diff-in"):
        print(png_diff(target, argv[3], tuple(int(v) for v in argv[4:8]), command == "diff-in"))
        return
    if command == "wctl":
        with open(target, errors="replace") as handle:
            print(wctl_max(handle.read(), int(argv[3]), int(argv[4])))
        return
    if command == "selftest":
        selftest()
        return
    if command == "drawstress":
        with open(target, errors="replace") as handle:
            for key, value in drawstress_stats(handle.read()).items():
                print(f"{key}={value}")
        return
    if command == "colors":
        print(png_colors(target, tuple(int(v) for v in argv[3:7])))
        return
    if command == "decode-mouse":
        mode = argv[5] if len(argv) > 5 else None
        if mode not in (None, "legacy", "nowheel"):
            raise SystemExit(f"qmp: decode-mouse: unknown expectations {mode!r}")
        decode_mouse(target, argv[3], argv[4], mode)
        return
    if command == "wheel-records":
        print(wheel_records(target))
        return
    if command == "compare-traces":
        compare_traces(target, argv[3], argv[4])
        return
    qmp = Qmp(target)
    if command == "screendump":
        try:
            qmp.call("screendump", filename=argv[3], format="png")
        except RuntimeError:
            qmp.call("screendump", filename=argv[3] + ".ppm")
            print("ppm")
    elif command == "pixel":
        print(" ".join(str(v) for v in screen_pixel(qmp, *screen_dump(qmp), int(argv[3]), int(argv[4]))))
    elif command == "login-state":
        print(login_state(qmp))
    elif command == "hmp":
        print(qmp.call("human-monitor-command", **{"command-line": argv[3]}), end="")
    elif command == "quit":
        qmp.call("quit")
    elif command == "input":
        run_steps(qmp, int(argv[3]), int(argv[4]), argv[5:])
    elif command == "traces":
        run_traces(qmp, int(argv[3]), int(argv[4]), int(argv[5]), int(argv[6]), argv[7],
                   (int(argv[8]), int(argv[9])))
    else:
        raise SystemExit(f"qmp: unknown command {command!r}")


if __name__ == "__main__":
    main(sys.argv)
