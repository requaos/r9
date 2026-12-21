#!/usr/bin/env python3
"""Generate the desktop evidence venue's derived test assets; `--check` verifies them.

Outputs (all original, produced here from code; no third-party images or fonts):
  wall/test-shore.png, wall/test-alpha.png, wall/test-check.tga  test wallpapers
  font/r9test.font, font/r9test.0020                             fixed-pitch k1 Plan 9 face

Run from anywhere: python3 -I xtask/fixtures/desktop/evidence/gen.py [--check]
"""

import struct
import sys
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]


def zlib_stored(data):
    """Deterministic zlib stream of stored deflate blocks (no compressor-version drift)."""
    out = bytearray(b"\x78\x01")
    chunks = [data[i:i + 65535] for i in range(0, len(data), 65535)] or [b""]
    for index, chunk in enumerate(chunks):
        out.append(1 if index == len(chunks) - 1 else 0)
        out += struct.pack("<HH", len(chunk), len(chunk) ^ 0xFFFF)
        out += chunk
    out += struct.pack(">I", zlib.adler32(data) & 0xFFFFFFFF)
    return bytes(out)


def png(width, height, channels, pixel):
    color_type = {3: 2, 4: 6}[channels]
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        for x in range(width):
            raw += bytes(pixel(x, y))

    def chunk(kind, body):
        return (struct.pack(">I", len(body)) + kind + body
                + struct.pack(">I", zlib.crc32(kind + body) & 0xFFFFFFFF))

    ihdr = struct.pack(">IIBBBBB", width, height, 8, color_type, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr)
            + chunk(b"IDAT", zlib_stored(bytes(raw))) + chunk(b"IEND", b""))


def shore(x, y):
    # An asymmetric marker (top-left red square) makes crop, fit and flips visible.
    if x < 6 and y < 6:
        return (220, 40, 40)
    if y < 28:
        return (120 + y * 3, 170 + y * 2, 230)
    if y < 44:
        wave = 18 if (x + 3 * y) % 16 < 3 else 0
        return (20 + wave, 110 + wave, 130 + wave)
    return (214 - (y - 44), 190 - (y - 44), 140)


def alpha_disc(x, y):
    dx, dy = x - 15.5, y - 11.5
    d2 = dx * dx + dy * dy
    a = 0 if d2 > 121 else (255 if d2 < 49 else int(255 * (121 - d2) / 72))
    return (240, 150, 40, a)


def tga_check():
    width, height = 48, 32
    header = struct.pack("<BBBHHBHHHHBB", 0, 0, 2, 0, 0, 0, 0, 0, width, height, 24, 0x20)
    body = bytearray()
    for y in range(height):
        for x in range(width):
            if x < 8 and y < 8:
                rgb = (250, 210, 30)
            elif (x // 8 + y // 8) % 2:
                rgb = (60, 90, 120)
            else:
                rgb = (200, 210, 220)
            body += bytes((rgb[2], rgb[1], rgb[0]))
    return header + bytes(body)


CELL_W, CELL_H, ASCENT = 8, 12, 10
FIRST, LAST = 0x20, 0x7E


def glyph_bits(rune):
    """An 8x12 cell: an outlined box whose 2x2 interior blocks encode the rune."""
    bits = [[0] * CELL_W for _ in range(CELL_H)]
    if rune == 0x20:
        return bits
    for x in range(1, 7):
        bits[1][x] = bits[10][x] = 1
    for y in range(1, 11):
        bits[y][1] = bits[y][6] = 1
    value = (rune - FIRST) | 0x80
    for block in range(8):
        if value >> block & 1:
            bx, by = 2 + (block % 2) * 2, 2 + (block // 2) * 2
            for y in range(by, by + 2):
                for x in range(bx, bx + 2):
                    bits[y][x] = 1
    return bits


def subfont():
    count = LAST - FIRST + 1
    width = count * CELL_W
    stride = (width + 7) // 8
    rows = [bytearray(stride) for _ in range(CELL_H)]
    for index in range(count):
        for y, row in enumerate(glyph_bits(FIRST + index)):
            for x, bit in enumerate(row):
                if bit:
                    px = index * CELL_W + x
                    rows[y][px // 8] |= 0x80 >> (px % 8)
    image = "".join(f"{field:>11} " for field in ("k1", 0, 0, width, CELL_H)).encode()
    image += b"".join(bytes(row) for row in rows)
    info = "".join(f"{field:>11} " for field in (count, CELL_H, ASCENT)).encode()
    table = b"".join(struct.pack("<HBBbB", i * CELL_W, 0, CELL_H, 0, CELL_W) for i in range(count))
    table += struct.pack("<HBBbB", width, 0, 0, 0, 0)
    return image + info + table


def font_file():
    return f"{CELL_H} {ASCENT}\n0x{FIRST:04X} 0x{LAST:04X} r9test.{FIRST:04X}\n".encode()


def outputs():
    return {
        HERE / "wall/test-shore.png": png(96, 64, 3, shore),
        HERE / "wall/test-alpha.png": png(32, 24, 4, alpha_disc),
        HERE / "wall/test-check.tga": tga_check(),
        HERE / "font/r9test.font": font_file(),
        HERE / f"font/r9test.{FIRST:04X}": subfont(),
    }


def main(argv):
    check = argv[1:] == ["--check"]
    if argv[1:] and not check:
        sys.exit("usage: gen.py [--check]")
    stale = []
    for path, data in outputs().items():
        current = path.read_bytes() if path.exists() else None
        if current == data:
            continue
        if check:
            stale.append(str(path.relative_to(ROOT)))
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
            print(f"wrote {path.relative_to(ROOT)} ({len(data)} bytes)")
    if stale:
        sys.exit("gen.py --check: stale (rerun gen.py): " + ", ".join(stale))


if __name__ == "__main__":
    main(sys.argv)
