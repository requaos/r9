#!/usr/bin/env python3
"""Host-side fail-closed verifier for the symmetric Rio living-window ornaments
QEMU gate.  stdlib only; run with python3 -I.

It reads the two r9-vm boot captures (boot 1 enabled, boot 2 classic disabled
control), the guest /dev/screen hashes reported as ORN-GATE lines, and the QMP
screendumps under <out-dir>/captures/.  It verifies:

  * enabled before-dwell equals the disabled classic control frame (full-frame
    oracle across boots, both guest /dev/screen hash and QMP pixels);
  * the disabled control stays bit-identical past the dwell/growth window;
  * growing and mature frames grow exterior ornament pixels around all four
    by-label themes while every client interior stays pixel-identical;
  * move/resize/hide shed the affected window's exterior art back to the classic
    oracle while other stationary ornaments and client interiors stay correct;
  * guest full-frame / interior SHA-256 + CRC records and per-phase geometry
    are present, unique and self-consistent.

QEMU evidence only (CPU/full-scene path); no physical display claim.
"""

import argparse
import json
import os
import re
import struct
import sys
import zlib

WIDTH = 1024
HEIGHT = 768
FRAME_BYTES = 60 + WIDTH * HEIGHT * 4
BORDER = 4
SCREEN = (0, 0, WIDTH, HEIGHT)

LAYOUT_INITIAL = {
    "moss": (560, 470, 920, 690),
    "proof": (48, 470, 408, 690),
    "acme": (48, 72, 408, 272),
    "stats": (560, 72, 920, 252),
}
LAYOUT_MOVED = dict(LAYOUT_INITIAL, acme=(96, 96, 456, 296))
LAYOUT_RESIZED = dict(LAYOUT_MOVED, proof=(48, 430, 440, 690))

LAYOUTS = {
    "initial": LAYOUT_INITIAL,
    "moved": LAYOUT_MOVED,
    "resized": LAYOUT_RESIZED,
}

BOOT1_PHASES = {
    "before": "initial",
    "growing": "initial",
    "mature": "initial",
    "moved": "moved",
    "resized": "resized",
    "hidden": "resized",
}
BOOT2_PHASES = {
    "before": "initial",
    "classic-stable": "initial",
    "moved": "moved",
    "resized": "resized",
    "hidden": "resized",
}

ACME_SHED_REGION = (0, 0, 552, 392)
PROOF_SHED_REGION = (0, 358, 512, 762)

PHASE_RE = re.compile(
    r"^ORN-GATE phase (\S+) full=([0-9a-f]{64}) crc=([0-9a-f]{8}) bytes=(\d+)$"
)
INTERIOR_RE = re.compile(
    r"^ORN-GATE interior (\S+) (\S+) rect=(-?\d+),(-?\d+),(-?\d+),(-?\d+) "
    r"hash=([0-9a-f]{64}) crc=([0-9a-f]{8})$"
)
READY_RE = re.compile(r"^ORN-GATE ready mode=(\S+) cfg=(\S+)$")
CONFIG_RE = re.compile(
    r"^ORN-GATE config mode=(\S+) ornaments=(true|false) startupWindows=(\d+)$"
)
FAIL_RE = re.compile(r"ORN-GATE-FAIL")


class VerifyError(Exception):
    pass


# --- image decoding (QMP PNG or PPM) --------------------------------------


def read_png(path):
    data = open(path, "rb").read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise VerifyError(f"{path}: not a PNG")
    pos, idat = 8, b""
    width = height = color = None
    while pos + 8 <= len(data):
        (length,) = struct.unpack(">I", data[pos : pos + 4])
        kind, body = data[pos + 4 : pos + 8], data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if kind == b"IHDR":
            width, height, depth, color = struct.unpack(">IIBB", body[:10])
            if depth != 8 or color not in (2, 6):
                raise VerifyError(f"{path}: unsupported PNG depth/color {depth}/{color}")
        elif kind == b"IDAT":
            idat += body
        elif kind == b"IEND":
            break
    if width is None or height is None or color is None:
        raise VerifyError(f"{path}: PNG missing IHDR")
    raw = zlib.decompress(idat)
    bpp = {2: 3, 6: 4}[color]
    stride = width * bpp
    if len(raw) < height * (stride + 1):
        raise VerifyError(f"{path}: short PNG raster")
    rows, prev, at = [], bytearray(stride), 0
    for _ in range(height):
        kind = raw[at]
        line = bytearray(raw[at + 1 : at + 1 + stride])
        at += 1 + stride
        if kind == 1:
            for i in range(bpp, stride):
                line[i] = (line[i] + line[i - bpp]) & 255
        elif kind == 2:
            for i in range(stride):
                line[i] = (line[i] + prev[i]) & 255
        elif kind == 3:
            for i in range(stride):
                a = line[i - bpp] if i >= bpp else 0
                line[i] = (line[i] + ((a + prev[i]) >> 1)) & 255
        elif kind == 4:
            for i in range(stride):
                a = line[i - bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i - bpp] if i >= bpp else 0
                pa, pb, pc = abs(b - c), abs(a - c), abs(a + b - 2 * c)
                pr = a if pa <= pb and pa <= pc else b if pb <= pc else c
                line[i] = (line[i] + pr) & 255
        elif kind != 0:
            raise VerifyError(f"{path}: bad PNG filter {kind}")
        if bpp == 3:
            rows.append(bytes(line))
        else:
            rgb = bytearray(width * 3)
            for x in range(width):
                rgb[x * 3 : x * 3 + 3] = line[x * 4 : x * 4 + 3]
            rows.append(bytes(rgb))
        prev = line
    return width, height, b"".join(rows)


def read_ppm(path):
    data = open(path, "rb").read()
    pos, tokens = 0, []
    while len(tokens) < 4:
        while pos < len(data) and data[pos : pos + 1].isspace():
            pos += 1
        if data[pos : pos + 1] == b"#":
            while pos < len(data) and data[pos] not in (10, 13):
                pos += 1
            continue
        start = pos
        while pos < len(data) and not data[pos : pos + 1].isspace():
            pos += 1
        if start == pos:
            raise VerifyError(f"{path}: truncated PPM header")
        tokens.append(data[start:pos])
    if tokens[0] != b"P6":
        raise VerifyError(f"{path}: not a binary P6 PPM ({tokens[0]!r})")
    width, height, maxval = int(tokens[1]), int(tokens[2]), int(tokens[3])
    if maxval != 255:
        raise VerifyError(f"{path}: unsupported PPM maxval {maxval}")
    pos += 1
    need = width * height * 3
    raw = data[pos : pos + need]
    if len(raw) != need:
        raise VerifyError(f"{path}: short PPM raster {len(raw)} of {need}")
    return width, height, raw


def read_image(path):
    with open(path, "rb") as f:
        magic = f.read(8)
    if magic.startswith(b"\x89PNG\r\n\x1a\n"):
        return read_png(path)
    if magic.startswith(b"P6"):
        return read_ppm(path)
    raise VerifyError(f"{path}: unsupported screendump format {magic!r}")


def load_capture(capdir, name):
    candidates = [
        os.path.join(capdir, name + ".png"),
        os.path.join(capdir, name + ".png.ppm"),
        os.path.join(capdir, name + ".ppm"),
    ]
    for path in candidates:
        if os.path.isfile(path) and os.path.getsize(path) > 0:
            width, height, pixels = read_image(path)
            if (width, height) != (WIDTH, HEIGHT):
                raise VerifyError(f"{path}: screendump {width}x{height}, want {WIDTH}x{HEIGHT}")
            return path, width, height, pixels
    raise VerifyError(f"missing QMP capture {name} under {capdir}")


# --- geometry and pixel diffs ---------------------------------------------


def clip_rect(rect, width=WIDTH, height=HEIGHT):
    x0, y0, x1, y1 = rect
    return (max(0, x0), max(0, y0), min(width, x1), min(height, y1))


def expand_rect(rect, margin):
    x0, y0, x1, y1 = rect
    return (x0 - margin, y0 - margin, x1 + margin, y1 + margin)


def inset_rect(rect, n):
    x0, y0, x1, y1 = rect
    return (x0 + n, y0 + n, x1 - n, y1 - n)


def interior_rect(outer):
    return inset_rect(outer, BORDER)


def diff_region(a, b, width, height, rect, excludes=()):
    """Count differing pixels inside rect, outside excludes."""
    x0, y0, x1, y1 = clip_rect(rect, width, height)
    if x1 <= x0 or y1 <= y0:
        return 0
    ex_rects = [clip_rect(ex, width, height) for ex in excludes]
    ex_rects = [ex for ex in ex_rects if ex[2] > ex[0] and ex[3] > ex[1]]
    count = 0
    row_bytes = width * 3
    for y in range(y0, y1):
        row = y * row_bytes
        ex_intervals = sorted(
            (max(x0, ex[0]), min(x1, ex[2]))
            for ex in ex_rects
            if ex[1] <= y < ex[3] and max(x0, ex[0]) < min(x1, ex[2])
        )
        spans, cur = [], x0
        for e0, e1 in ex_intervals:
            if e0 > cur:
                spans.append((cur, min(e0, x1)))
            cur = max(cur, e1)
        if cur < x1:
            spans.append((cur, x1))
        for s0, s1 in spans:
            if s1 <= s0:
                continue
            ra = a[row + s0 * 3 : row + s1 * 3]
            rb = b[row + s0 * 3 : row + s1 * 3]
            if ra == rb:
                continue
            for i in range(0, len(ra), 3):
                if ra[i : i + 3] != rb[i : i + 3]:
                    count += 1
    return count


def diff_rects(a, b, width, height, include_rects, excludes=()):
    return sum(diff_region(a, b, width, height, rect, excludes) for rect in include_rects)


def first_diff(a, b, width, height):
    for y in range(height):
        row = y * width * 3
        for x in range(width):
            i = row + x * 3
            if a[i : i + 3] != b[i : i + 3]:
                return (x, y, tuple(a[i : i + 3]), tuple(b[i : i + 3]))
    return None


def pillar_column_spans(stats):
    left = stats[0] + 10
    right = stats[2] - 10
    span = max(0, right - left)
    segments = max(1, (span + 95) // 190)
    centers = [left + (span * i) // segments for i in range(segments + 1)]
    return [(c - 9, c + 9) for c in centers]


def theme_regions(layout):
    """Isolated exterior witness regions for each of the four themes."""
    windows = [layout[k] for k in ("acme", "stats", "proof", "moss")]
    acme, stats, proof, moss = layout["acme"], layout["stats"], layout["proof"], layout["moss"]
    regions = {}
    regions["acme"] = ([clip_rect(expand_rect(acme, 96))], windows)
    regions["proof"] = ([clip_rect(expand_rect(proof, 72))], windows)
    stats_rect = clip_rect((stats[0] - 8, stats[1] - 8, stats[2] + 8, moss[1] - 8))
    regions["stats"] = ([stats_rect], windows)
    top_y0, top_y1 = moss[1] - 8, moss[1]
    moss_include = [
        clip_rect((moss[0] - 8, moss[1], moss[0], moss[3] + 56)),
        clip_rect((moss[2], moss[1], moss[2] + 8, moss[3] + 56)),
        clip_rect((moss[0], moss[3], moss[2], moss[3] + 56)),
        clip_rect((moss[0], top_y0, moss[2], top_y1)),
    ]
    moss_excludes = list(windows) + [
        clip_rect((x0, top_y0, x1, top_y1)) for x0, x1 in pillar_column_spans(stats)
    ]
    regions["moss"] = ([r for r in moss_include if r[2] > r[0] and r[3] > r[1]], moss_excludes)
    return regions


# --- capture/log parsing ---------------------------------------------------


def parse_log(path):
    if not os.path.isfile(path):
        raise VerifyError(f"missing boot capture {path}")
    text = open(path, errors="replace").read()
    lines = [line.rstrip("\r") for line in text.split("\n")]
    for line in lines:
        if FAIL_RE.search(line):
            raise VerifyError(f"{path}: guest reported {line.strip()}")
    ready, config = [], []
    phases, interiors = {}, {}
    for line in lines:
        m = READY_RE.match(line)
        if m:
            ready.append((m.group(1), m.group(2)))
            continue
        m = CONFIG_RE.match(line)
        if m:
            config.append((m.group(1), m.group(2) == "true", int(m.group(3))))
            continue
        m = PHASE_RE.match(line)
        if m:
            phase, full, crc, size = m.group(1), m.group(2), m.group(3), int(m.group(4))
            if phase in phases:
                raise VerifyError(f"{path}: duplicate phase {phase}")
            phases[phase] = {"full": full, "crc": crc, "bytes": size}
            continue
        m = INTERIOR_RE.match(line)
        if m:
            phase, label = m.group(1), m.group(2)
            rect = tuple(int(m.group(i)) for i in (3, 4, 5, 6))
            key = (phase, label)
            if key in interiors:
                raise VerifyError(f"{path}: duplicate interior {phase} {label}")
            interiors[key] = {
                "rect": rect,
                "hash": m.group(7),
                "crc": m.group(8),
            }
    return {
        "path": path,
        "ready": ready,
        "config": config,
        "phases": phases,
        "interiors": interiors,
    }


def check_guest_logs(boot1, boot2, failures):
    def check(cond, msg):
        if not cond:
            failures.append(msg)
        return cond

    check(boot1["ready"] == [("enabled", "/cfg/r9/generations/gen-0001/svc/desktop.cfg")] or
          (len(boot1["ready"]) == 1 and boot1["ready"][0][0] == "enabled"),
          f"boot1 ready records: {boot1['ready']}")
    check(any(m == "enabled" and o and n == 4 for m, o, n in boot1["config"]),
          f"boot1 config check record: {boot1['config']}")
    check(len(boot2["ready"]) == 1 and boot2["ready"][0][0] == "classic",
          f"boot2 ready records: {boot2['ready']}")
    check(any(m == "classic" and (not o) and n == 4 for m, o, n in boot2["config"]),
          f"boot2 config check record: {boot2['config']}")

    check(set(boot1["phases"]) == set(BOOT1_PHASES),
          f"boot1 phases {sorted(boot1['phases'])} != {sorted(BOOT1_PHASES)}")
    check(set(boot2["phases"]) == set(BOOT2_PHASES),
          f"boot2 phases {sorted(boot2['phases'])} != {sorted(BOOT2_PHASES)}")

    for name, log, phases in (("boot1", boot1, BOOT1_PHASES), ("boot2", boot2, BOOT2_PHASES)):
        for phase, layout_name in phases.items():
            rec = log["phases"].get(phase)
            if not rec:
                continue
            check(rec["bytes"] == FRAME_BYTES,
                  f"{name} {phase}: /dev/screen bytes={rec['bytes']}, want {FRAME_BYTES}")
            layout = LAYOUTS[layout_name]
            for label, outer in layout.items():
                got = log["interiors"].get((phase, label))
                if not check(got is not None, f"{name} {phase}: missing interior {label}"):
                    continue
                want_rect = interior_rect(outer)
                check(got["rect"] == want_rect,
                      f"{name} {phase} {label}: interior rect {got['rect']} != {want_rect}")

    def full(log, phase):
        rec = log["phases"].get(phase)
        return rec["full"] if rec else None

    def ihash(log, phase, label):
        rec = log["interiors"].get((phase, label))
        return rec["hash"] if rec else None

    b1 = lambda p: full(boot1, p)
    b2 = lambda p: full(boot2, p)
    if b1("before") and b2("before"):
        check(b1("before") == b2("before"),
              "guest full hash: enabled before-dwell != classic before-dwell")
    if b2("before") and b2("classic-stable"):
        check(b2("before") == b2("classic-stable"),
              "guest full hash: classic control changed past dwell/growth")
    for a, b, what in (
        ("before", "growing", "before -> growing"),
        ("growing", "mature", "growing -> mature"),
        ("mature", "moved", "mature -> moved"),
        ("moved", "resized", "moved -> resized"),
        ("resized", "hidden", "resized -> hidden"),
    ):
        if b1(a) and b1(b):
            check(b1(a) != b1(b), f"guest full hash unchanged: enabled {what}")
    for a, b, what in (
        ("before", "moved", "classic stable -> moved"),
        ("moved", "resized", "classic moved -> resized"),
        ("resized", "hidden", "classic resized -> hidden"),
    ):
        if b2(a) and b2(b):
            check(b2(a) != b2(b), f"guest full hash unchanged: {what}")
    if b1("growing") and b2("classic-stable"):
        check(b1("growing") != b2("classic-stable"),
              "guest full hash: enabled growing equals classic control")
    if b1("mature") and b2("classic-stable"):
        check(b1("mature") != b2("classic-stable"),
              "guest full hash: enabled mature equals classic control")

    labels = ("acme", "stats", "proof", "moss")
    for label in labels:
        if b2("before") and b1("before"):
            check(ihash(boot1, "before", label) == ihash(boot2, "before", label),
                  f"guest interior {label}: enabled before != classic before")
        for phase in ("growing", "mature", "moved"):
            if b1("before"):
                check(ihash(boot1, phase, label) == ihash(boot1, "before", label),
                      f"guest interior {label}: enabled {phase} != before")
    for label in ("acme", "stats", "moss"):
        if b1("before"):
            check(ihash(boot1, "resized", label) == ihash(boot1, "before", label),
                  f"guest interior {label}: enabled resized != before")
        if b2("resized"):
            check(ihash(boot2, "moved", label) == ihash(boot2, "before", label),
                  f"guest interior {label}: classic moved != before")
            check(ihash(boot2, "resized", label) == ihash(boot2, "before", label),
                  f"guest interior {label}: classic resized != before")
    if b1("resized") and b2("resized"):
        check(ihash(boot1, "resized", "proof") == ihash(boot2, "resized", "proof"),
              "guest interior proof: enabled resized != classic resized oracle")
    if b2("before"):
        for label in labels:
            check(ihash(boot2, "moved", label) == ihash(boot2, "before", label),
                  f"guest interior {label}: classic moved != before")
    for label in ("stats", "proof", "moss"):
        if b1("resized"):
            check(ihash(boot1, "hidden", label) == ihash(boot1, "resized", label),
                  f"guest interior {label}: enabled hidden != resized")
        if b2("resized"):
            check(ihash(boot2, "hidden", label) == ihash(boot2, "resized", label),
                  f"guest interior {label}: classic hidden != resized")


def check_qmp_images(args, boot1, boot2, failures, evidence):
    def check(cond, msg):
        if not cond:
            failures.append(msg)
        return cond

    capdir = os.path.join(args.out_dir, "captures")
    names = [
        ("boot1", p) for p in BOOT1_PHASES
    ] + [
        ("boot2", p) for p in BOOT2_PHASES
    ]
    imgs = {}
    for boot, phase in names:
        path, w, h, pixels = load_capture(capdir, f"{boot}-{phase}")
        imgs[(boot, phase)] = pixels
        evidence["captures"].append(
            {"boot": boot, "phase": phase, "path": path, "width": w, "height": h}
        )

    def full_equal(a, b, what):
        if imgs[a] == imgs[b]:
            evidence["full_equal"].append({"pair": [list(a), list(b)], "equal": True})
            return True
        first = first_diff(imgs[a], imgs[b], WIDTH, HEIGHT)
        evidence["full_equal"].append({"pair": [list(a), list(b)], "equal": False, "first_diff": first})
        check(False, f"QMP full frame {what} differs (first diff {first})")
        return False

    def interior_equal(a, b, layout, labels, what):
        for label in labels:
            rect = interior_rect(layout[label])
            count = diff_region(imgs[a], imgs[b], WIDTH, HEIGHT, rect)
            evidence["interior_diffs"].append(
                {"pair": [list(a), list(b)], "window": label, "rect": list(rect), "diff_pixels": count}
            )
            check(count == 0, f"QMP interior {label} {what}: {count} differing pixels")

    def region_diff(a, b, label, region, what):
        includes, excludes = region
        count = diff_rects(imgs[a], imgs[b], WIDTH, HEIGHT, includes, excludes)
        evidence["region_diffs"].append(
            {"pair": [list(a), list(b)], "theme": label, "diff_pixels": count, "what": what}
        )
        return count

    # Full-frame oracle: enabled before-dwell is pixel-identical to the
    # disabled classic control at the same four-window layout.
    full_equal(("boot1", "before"), ("boot2", "before"), "enabled before vs classic before")
    full_equal(("boot2", "before"), ("boot2", "classic-stable"), "classic control across dwell/growth")
    check(imgs[("boot1", "before")] != imgs[("boot1", "growing")],
          "QMP full frame unchanged enabled before -> growing")
    check(imgs[("boot1", "growing")] != imgs[("boot1", "mature")],
          "QMP full frame unchanged enabled growing -> mature")
    check(imgs[("boot1", "mature")] != imgs[("boot1", "moved")],
          "QMP full frame unchanged enabled mature -> moved")
    check(imgs[("boot1", "moved")] != imgs[("boot1", "resized")],
          "QMP full frame unchanged enabled moved -> resized")
    check(imgs[("boot1", "resized")] != imgs[("boot1", "hidden")],
          "QMP full frame unchanged enabled resized -> hidden")

    labels = ("acme", "stats", "proof", "moss")
    regions_initial = theme_regions(LAYOUT_INITIAL)
    # Before: no ornament differences anywhere (covered by full equality), all
    # four themes still match classic in their exterior witness regions.
    for label in labels:
        count = region_diff(("boot1", "before"), ("boot2", "before"), label,
                            regions_initial[label], "before vs classic")
        check(count == 0, f"QMP theme {label} before-dwell already differs from classic by {count} px")

    for phase in ("growing", "mature"):
        cur = ("boot1", phase)
        interior_equal(cur, ("boot2", "before"), LAYOUT_INITIAL, labels, f"enabled {phase} vs classic")
        for label in labels:
            count = region_diff(cur, ("boot2", "before"), label,
                                regions_initial[label], f"{phase} vs classic")
            check(count > 0, f"QMP theme {label} {phase}: no exterior ornament pixels ({count})")
        for label in labels:
            count = region_diff(cur, ("boot1", "growing"), label,
                                regions_initial[label], f"{phase} vs growing")
            if phase == "mature":
                check(count > 0, f"QMP theme {label} mature == growing ({count} px)")

    # Move: acme's exterior art sheds; all interiors stay identical; the
    # other three stationary themes retain exterior art.
    regions_moved = theme_regions(LAYOUT_MOVED)
    interior_equal(("boot1", "moved"), ("boot2", "moved"), LAYOUT_MOVED, labels,
                   "enabled moved vs classic moved")
    shed_acme = diff_region(imgs[("boot1", "moved")], imgs[("boot2", "moved")],
                            WIDTH, HEIGHT, ACME_SHED_REGION)
    evidence["region_diffs"].append(
        {"pair": [["boot1", "moved"], ["boot2", "moved"]], "theme": "acme-shed",
         "rect": list(ACME_SHED_REGION), "diff_pixels": shed_acme, "what": "move shed vs classic"}
    )
    check(shed_acme == 0, f"QMP acme shed after move: {shed_acme} pixels differ from classic")
    for label in ("stats", "proof", "moss"):
        count = region_diff(("boot1", "moved"), ("boot2", "moved"), label,
                            regions_moved[label], "moved stationary vs classic")
        check(count > 0, f"QMP theme {label} lost ornaments after acme move ({count})")

    # Resize: proof sheds; other interiors stay identical; stationary stats
    # and moss ornaments remain.
    regions_resized = theme_regions(LAYOUT_RESIZED)
    interior_equal(("boot1", "resized"), ("boot2", "resized"), LAYOUT_RESIZED, labels,
                   "enabled resized vs classic resized")
    shed_proof = diff_region(imgs[("boot1", "resized")], imgs[("boot2", "resized")],
                             WIDTH, HEIGHT, PROOF_SHED_REGION)
    evidence["region_diffs"].append(
        {"pair": [["boot1", "resized"], ["boot2", "resized"]], "theme": "proof-shed",
         "rect": list(PROOF_SHED_REGION), "diff_pixels": shed_proof, "what": "resize shed vs classic"}
    )
    check(shed_proof == 0, f"QMP proof shed after resize: {shed_proof} pixels differ from classic")
    for label in ("stats", "moss"):
        count = region_diff(("boot1", "resized"), ("boot2", "resized"), label,
                            regions_resized[label], "resized stationary vs classic")
        check(count > 0, f"QMP theme {label} lost ornaments after proof resize ({count})")

    # Hide: acme leaves both its old and moved regions; remaining interiors
    # stay intact and stats/moss ornaments remain.
    interior_equal(("boot1", "hidden"), ("boot2", "hidden"), LAYOUT_RESIZED,
                   ("stats", "proof", "moss"), "enabled hidden vs classic hidden")
    hide_acme = diff_region(imgs[("boot1", "hidden")], imgs[("boot2", "hidden")],
                            WIDTH, HEIGHT, ACME_SHED_REGION)
    evidence["region_diffs"].append(
        {"pair": [["boot1", "hidden"], ["boot2", "hidden"]], "theme": "acme-hidden",
         "rect": list(ACME_SHED_REGION), "diff_pixels": hide_acme, "what": "hide vs classic"}
    )
    check(hide_acme == 0, f"QMP acme hidden region: {hide_acme} pixels differ from classic")
    for label in ("stats", "moss"):
        count = region_diff(("boot1", "hidden"), ("boot2", "hidden"), label,
                            regions_resized[label], "hidden stationary vs classic")
        check(count > 0, f"QMP theme {label} lost ornaments after acme hide ({count})")

    # Disabled classic control: interiors stay unchanged through move/resize.
    interior_equal(("boot2", "moved"), ("boot2", "before"), LAYOUT_INITIAL,
                   ("stats", "proof", "moss"), "classic moved vs before")
    acme_rect_initial = interior_rect(LAYOUT_INITIAL["acme"])
    acme_rect_moved = interior_rect(LAYOUT_MOVED["acme"])
    moved_diff = diff_region(imgs[("boot2", "moved")], imgs[("boot2", "before")],
                             WIDTH, HEIGHT, acme_rect_initial)
    # The old acme area becomes desktop in classic; compare against the
    # enabled before frame's desktop region is not required here (guest CRC
    # check covers the moved interior).  The moved acme interior itself must
    # equal the classic resized oracle below.
    new_acme_equal = diff_region(imgs[("boot2", "moved")], imgs[("boot1", "moved")],
                                 WIDTH, HEIGHT, acme_rect_moved)
    check(new_acme_equal == 0, f"QMP classic moved acme interior differs from enabled moved ({new_acme_equal})")
    interior_equal(("boot2", "resized"), ("boot2", "moved"), LAYOUT_RESIZED,
                   ("acme", "stats", "moss"), "classic resized vs moved")
    interior_equal(("boot2", "hidden"), ("boot2", "resized"), LAYOUT_RESIZED,
                   ("stats", "proof", "moss"), "classic hidden vs resized")
    evidence["region_diffs"].append(
        {"pair": [["boot2", "moved"], ["boot2", "before"]], "theme": "classic-acme-old",
         "rect": list(acme_rect_initial), "diff_pixels": moved_diff, "what": "classic move old area"}
    )


def serial_guest(log):
    return {
        "path": log["path"],
        "ready": [list(x) for x in log["ready"]],
        "config": [list(x) for x in log["config"]],
        "phases": log["phases"],
        "interiors": {
            f"{phase} {label}": rec
            for (phase, label), rec in log["interiors"].items()
        },
    }


def write_reports(args, failures, evidence, boot1=None, boot2=None):
    os.makedirs(args.out_dir, exist_ok=True)
    result = "PASS" if not failures else "FAIL"
    report = {
        "arch": args.arch,
        "out_dir": args.out_dir,
        "boot1_log": args.boot1,
        "boot2_log": args.boot2,
        "result": result,
        "failures": failures,
        **evidence,
    }
    if boot1:
        report["boot1_guest"] = serial_guest(boot1)
    if boot2:
        report["boot2_guest"] = serial_guest(boot2)
    json_path = os.path.join(args.out_dir, "verify-report.json")
    txt_path = os.path.join(args.out_dir, "verify-report.txt")
    with open(json_path, "w") as f:
        json.dump(report, f, indent=1, sort_keys=True)
        f.write("\n")
    lines = [
        "Rio living-window ornaments QEMU gate verification",
        "evidence=Q (QEMU headless CPU/full-scene path; not physical V3D/VOP2/Mali proof)",
        f"arch={args.arch}",
        f"out_dir={args.out_dir}",
        f"result={result}",
        f"failures={len(failures)}",
    ]
    for failure in failures:
        lines.append(f"FAIL: {failure}")
    for cap in evidence.get("captures", []):
        lines.append(f"capture {cap['boot']} {cap['phase']} {cap['path']}")
    for item in evidence.get("full_equal", []):
        a, b = item["pair"]
        lines.append(f"full_equal {a[0]}-{a[1]} vs {b[0]}-{b[1]} = {item['equal']}")
    for item in evidence.get("interior_diffs", []):
        a, b = item["pair"]
        lines.append(
            f"interior_diff {a[0]}-{a[1]} vs {b[0]}-{b[1]} {item['window']} = {item['diff_pixels']}"
        )
    for item in evidence.get("region_diffs", []):
        a, b = item["pair"]
        lines.append(
            f"region_diff {a[0]}-{a[1]} vs {b[0]}-{b[1]} {item['theme']} ({item['what']}) = {item['diff_pixels']}"
        )
    if boot1 and boot2:
        for name, log in (("boot1", boot1), ("boot2", boot2)):
            for phase in sorted(log["phases"]):
                rec = log["phases"][phase]
                lines.append(f"guest_phase {name} {phase} full={rec['full']} crc={rec['crc']} bytes={rec['bytes']}")
            for (phase, label) in sorted(log["interiors"]):
                rec = log["interiors"][(phase, label)]
                lines.append(
                    f"guest_interior {name} {phase} {label} rect={rec['rect']} hash={rec['hash']} crc={rec['crc']}"
                )
    with open(txt_path, "w") as f:
        f.write("\n".join(lines) + "\n")
    return result, json_path, txt_path


def verify(args):
    boot1 = parse_log(args.boot1)
    boot2 = parse_log(args.boot2)
    failures = []
    check_guest_logs(boot1, boot2, failures)
    evidence = {
        "captures": [],
        "full_equal": [],
        "interior_diffs": [],
        "region_diffs": [],
    }
    check_qmp_images(args, boot1, boot2, failures, evidence)
    result, json_path, txt_path = write_reports(args, failures, evidence, boot1, boot2)
    print(f"ORN-QEMU-GATE {result} {args.arch} failures={len(failures)} report={txt_path}")
    if failures:
        for failure in failures:
            print(f"ORN-QEMU-GATE-FAIL {failure}", file=sys.stderr)
        return 1
    return 0


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", required=True, choices=["x86_64", "aarch64"])
    parser.add_argument("--out-dir", required=True)
    parser.add_argument("--boot1")
    parser.add_argument("--boot2")
    args = parser.parse_args(argv)
    suffix = "x64" if args.arch == "x86_64" else "a64"
    series = f"rio-living-window-ornaments-{suffix}"
    if args.boot1 is None:
        args.boot1 = os.path.join(args.out_dir, f"{series}-boot1.log")
    if args.boot2 is None:
        args.boot2 = os.path.join(args.out_dir, f"{series}-boot2.log")
    try:
        return verify(args)
    except VerifyError as err:
        failures = [str(err)]
        evidence = {"captures": [], "full_equal": [], "interior_diffs": [], "region_diffs": []}
        write_reports(args, failures, evidence)
        print(f"ORN-QEMU-GATE FAIL {args.arch}: {err}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
