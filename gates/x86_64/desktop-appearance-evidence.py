#!/usr/bin/env python3
"""Pixel probes for the rio appearance live gate (stdlib only, python3 -I).

  pixel-hex GRAB XOFF YOFF SCALE GX GY
      the `#RRGGBB` at guest pixel (GX, GY) in a grab calibrated to the
      scanout's (XOFF, YOFF, SCALE).
  diff-outside GRAB_A GRAB_B XOFF YOFF SCALE GX0 GY0 GX1 GY1
      differing pixels outside the guest rectangle [GX0,GX1)x[GY0,GY1).
  has-color GRAB XOFF YOFF SCALE GX0 GY0 GX1 GY1 HEX [TOL]
      count of grab pixels in the guest rectangle within TOL per channel.
"""
import sys


def fail(msg):
    raise SystemExit(f"appearance-evidence: {msg}")


def read_ppm(path):
    data = open(path, "rb").read()
    pos = 0
    tokens = []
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
            fail(f"{path}: PPM header ended early")
        tokens.append(data[start:pos])
    if tokens[0] != b"P6":
        fail(f"{path}: not a binary P6 PPM")
    w, h, maxv = int(tokens[1]), int(tokens[2]), int(tokens[3])
    pos += 1
    raw = data[pos:]
    if maxv > 255:
        raw = raw[1::2]
    need = w * h * 3
    if len(raw) < need:
        fail(f"{path}: {len(raw)} sample bytes, want {need}")
    return w, h, raw[:need]


def pixel_hex(path, xoff, yoff, scale, gx, gy):
    w, h, px = read_ppm(path)
    x = xoff + gx * scale + scale // 2
    y = yoff + gy * scale + scale // 2
    if x < 0 or y < 0 or x >= w or y >= h:
        fail(f"{path}: guest ({gx},{gy}) is outside the grab ({w}x{h})")
    i = (y * w + x) * 3
    print("#%02X%02X%02X" % (px[i], px[i + 1], px[i + 2]))


def diff_outside(a, b, xoff, yoff, scale, gx0, gy0, gx1, gy1):
    wa, ha, pa = read_ppm(a)
    wb, hb, pb = read_ppm(b)
    if (wa, ha) != (wb, hb):
        fail(f"grabs differ in size: {wa}x{ha} vs {wb}x{hb}")
    rx0 = xoff + gx0 * scale
    ry0 = yoff + gy0 * scale
    rx1 = xoff + gx1 * scale
    ry1 = yoff + gy1 * scale
    n = 0
    for y in range(ha):
        base = y * wa * 3
        inside_y = ry0 <= y < ry1
        for x in range(wa):
            if inside_y and rx0 <= x < rx1:
                continue
            i = base + x * 3
            if pa[i : i + 3] != pb[i : i + 3]:
                n += 1
    print(n)


def has_color(path, xoff, yoff, scale, gx0, gy0, gx1, gy1, hexcolor, tol):
    w, h, px = read_ppm(path)
    hx = hexcolor.lstrip("#")
    if len(hx) != 6:
        fail(f"bad colour {hexcolor!r}")
    tr, tg, tb = int(hx[0:2], 16), int(hx[2:4], 16), int(hx[4:6], 16)
    rx0 = max(0, xoff + gx0 * scale)
    ry0 = max(0, yoff + gy0 * scale)
    rx1 = min(w, xoff + gx1 * scale)
    ry1 = min(h, yoff + gy1 * scale)
    n = 0
    for y in range(ry0, ry1):
        base = y * w * 3
        for x in range(rx0, rx1):
            i = base + x * 3
            if (
                abs(px[i] - tr) <= tol
                and abs(px[i + 1] - tg) <= tol
                and abs(px[i + 2] - tb) <= tol
            ):
                n += 1
    print(n)


def main(argv):
    if len(argv) < 2:
        fail("usage: pixel-hex GRAB XOFF YOFF SCALE GX GY | diff-outside A B XOFF YOFF SCALE GX0 GY0 GX1 GY1 | has-color GRAB XOFF YOFF SCALE GX0 GY0 GX1 GY1 HEX [TOL]")
    cmd = argv[1]
    if cmd == "pixel-hex":
        pixel_hex(argv[2], *map(int, argv[3:8]))
    elif cmd == "diff-outside":
        diff_outside(argv[2], argv[3], *map(int, argv[4:11]))
    elif cmd == "has-color":
        tol = int(argv[11]) if len(argv) > 11 else 2
        has_color(argv[2], *map(int, argv[3:10]), argv[10], tol)
    else:
        fail(f"unknown command {cmd}")


if __name__ == "__main__":
    main(sys.argv)
