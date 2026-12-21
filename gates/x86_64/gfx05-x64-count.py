#!/usr/bin/env python3
"""gfx05-x64-count.py PPM [FRAME_X FRAME_Y] — the gfx05-x64 gate's pixel reader.

Reads a grab of the GTK window after gfx05 presented the frame in the rio
window, and refuses a grab that does not hold the triangle's pixels at the
window's place: the frame's clear-colour rectangle (square, at a
half-integer scale of the frame's 128 side), its corner clear, its centre
the triangle's, the pixels just outside it the window's and not the frame's
or the triangle's, and the triangle's width along the frame's centre row.

With FRAME_X FRAME_Y (the scanout coordinates of gfx05's `the frame at
X,Y` line, the window's top-left plus its (16, 48) inset), the reader also
requires the clear-colour rectangle to be at that place: the grab's scanout
origin is the top-left of the GTK window's content under its 48-px menubar
at the host's scale 2, so the frame's top-left in the grab is (X*s, 48+Y*s).
A copy at the scanout's corner (the hook's readback laying its rows into the
2D scanout when the destination image is not the scanout) fails the place.

The grab is ImageMagick's PPM (a `#` comment in its header; 8- or 16-bit
samples, a 16-bit one's value in its LOW byte).  The window shows the
scanout scaled (GTK's own scale); everything here is found by colour, so
the scale need not be known in advance.
"""
import sys

MENUBAR = 48                     # the GTK window's menubar, at the host's scale 2

CLEAR = (0x00, 0x00, 0x40)       # the frame's clear colour, as R, G, B
CENTRE = (0x75, 0x79, 0x7F)      # the triangle's centre pixel
TRIANGLE = ((0x75, 0x79, 0x7F), (0x74, 0x7A, 0x7F), (0x75, 0x79, 0x75), (0x74, 0x7A, 0x7E))
# Along the frame's centre row the triangle spans pixels 38..90.
SPAN = (38, 90)
SIDE = 128                       # the frame's side, gfx05's default
FRAME_AT = (16, 48)              # the frame's place in the rio window


def read_ppm(path):
    data = open(path, "rb").read()
    if data[:2] != b"P6":
        raise SystemExit(f"GRAB-FAIL: not a P6 PPM: {data[:2]!r}")
    pos, fields = 2, []
    while len(fields) < 3:
        while data[pos:pos + 1].isspace():
            pos += 1
        if data[pos:pos + 1] == b"#":
            pos = data.index(b"\n", pos) + 1
            continue
        end = pos
        while not data[end:end + 1].isspace():
            end += 1
        fields.append(int(data[pos:end]))
        pos = end
    pos += 1  # the one whitespace before the raster
    width, height, maxval = fields
    depth = 2 if maxval > 255 else 1
    raster = data[pos:pos + width * height * 3 * depth]
    if len(raster) != width * height * 3 * depth:
        raise SystemExit(f"GRAB-FAIL: short raster: {len(raster)} of {width * height * 3 * depth}")
    if depth == 2:
        raster = raster[1::2]
    return width, height, raster


def pixel(raster, width, x, y):
    at = (y * width + x) * 3
    return raster[at], raster[at + 1], raster[at + 2]


def near(a, b, tolerance):
    return all(abs(p - q) <= tolerance for p, q in zip(a, b))


def main():
    path = sys.argv[1]
    expect_frame = None
    if len(sys.argv) >= 4:
        expect_frame = (int(sys.argv[2]), int(sys.argv[3]))
    width, height, px = read_ppm(path)
    print(f"GRAB: {path}: {width}x{height}")
    clear = tri = 0
    xs, ys = [], []
    for y in range(height):
        for x in range(width):
            p = pixel(px, width, x, y)
            if p == CLEAR:
                clear += 1
                xs.append(x)
                ys.append(y)
            elif p in TRIANGLE:
                tri += 1
    print(f"GRAB: clear-colour pixels {clear}, triangle-colour pixels {tri}")
    if not xs:
        print("GRAB-FAIL: no pixel of the frame's clear colour in the grab "
              "(the window does not show the scanout's frame)")
        return 1
    x0, x1, y0, y1 = min(xs), max(xs), min(ys), max(ys)
    w, h = x1 - x0 + 1, y1 - y0 + 1
    scale = w / SIDE
    print(f"GRAB: the clear-colour rectangle is at ({x0}, {y0}), {w}x{h}: "
          f"scale {scale:.3f}; {SIDE}x{SIDE}")
    nonclear = 0
    for y in range(y0, y1 + 1):
        for x in range(x0, x1 + 1):
            if pixel(px, width, x, y) != CLEAR:
                nonclear += 1
    print(f"GRAB: non-clear pixels inside the frame {nonclear}")
    ok = True
    if abs(w - h) > 2 or abs(scale - round(scale * 2) / 2) > 0.06:
        print("GRAB-FAIL: the rectangle is not square at a half-integer scale")
        ok = False
    s = round(scale * 2) / 2
    if expect_frame is not None:
        fx, fy = expect_frame
        ex, ey = fx * s, MENUBAR + fy * s
        print(f"GRAB: the window's frame place: scanout ({fx}, {fy}) -> grab "
              f"({ex:.1f}, {ey:.1f}); found ({x0}, {y0})")
        if abs(x0 - ex) > 3 or abs(y0 - ey) > 3:
            print(f"GRAB-FAIL: the frame is not at the window's place: the clear rectangle is "
                  f"at grab ({x0}, {y0}), expected ({ex:.1f}, {ey:.1f}) for scanout ({fx}, {fy})")
            ok = False
    corner = pixel(px, width, x0 + int(s), y0 + int(s))
    middle = pixel(px, width, x0 + int(64 * s), y0 + int(64 * s))
    outside = pixel(px, width, max(x0 - int(2 * s), 0), max(y0 - int(2 * s), 0))
    print(f"GRAB: the corner pixel is {corner[0]:02x} {corner[1]:02x} {corner[2]:02x} "
          f"(R G B; the clear colour 00 00 40)")
    print(f"GRAB: the centre pixel is {middle[0]:02x} {middle[1]:02x} {middle[2]:02x} "
          f"(R G B; the readback's 75 79 7f)")
    print(f"GRAB: a pixel just outside, at the top left, is "
          f"{outside[0]:02x} {outside[1]:02x} {outside[2]:02x} (R G B)")
    row = y0 + int(64 * s)
    run = [x for x in range(x0, x1 + 1) if pixel(px, width, x, row) != CLEAR]
    if not run:
        print("GRAB-FAIL: the centre row is the clear colour alone — no triangle")
        return 1
    left, right = min(run), max(run)
    got = (left - x0) / s, (right + 1 - x0) / s
    print(f"GRAB: along the centre row the triangle spans frame pixels "
          f"{got[0]:.1f}..{got[1]:.1f} (the readback's {SPAN[0]}..{SPAN[1]})")
    if not near(corner, CLEAR, 4):
        print("GRAB-FAIL: the corner is not the clear colour"); ok = False
    if not near(middle, CENTRE, 10):
        print("GRAB-FAIL: the centre is not the triangle's"); ok = False
    if outside == CLEAR or near(outside, CENTRE, 10):
        print("GRAB-FAIL: the pixel outside the rectangle is the rectangle's colour")
        ok = False
    if abs(got[0] - SPAN[0]) > 3 or abs(got[1] - SPAN[1]) > 3:
        print("GRAB-FAIL: the triangle's width along the centre row is not the frame's")
        ok = False
    if ok:
        print(f"GRAB-OK: the triangle's pixels are at the window's place "
              f"(the frame at ({x0}, {y0}), scale {s:g})")
        return 0
    return 1


if __name__ == "__main__":
    sys.exit(main())
