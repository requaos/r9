#!/usr/bin/env python3
"""Host self-test for gates/ornament/ornament_verify.py and the staged classic
desktop.cfg.  Run: python3 -I gates/ornament/selftest.py"""

import os
import struct
import sys
import tempfile
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import ornament_verify as ov  # noqa: E402


def make_png(width, height, pixel_fn):
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        for x in range(width):
            raw.extend(pixel_fn(x, y))

    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(
            ">I", zlib.crc32(kind + body) & 0xFFFFFFFF
        )

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw)))
        + chunk(b"IEND", b"")
    )


def test_images():
    with tempfile.TemporaryDirectory() as tmp:
        ppm = os.path.join(tmp, "a.ppm")
        with open(ppm, "wb") as f:
            f.write(b"P6\n# comment\n2 2\n255\n" + bytes(range(12)))
        w, h, px = ov.read_image(ppm)
        assert (w, h) == (2, 2)
        assert px == bytes(range(12))
        png = os.path.join(tmp, "b.png")
        with open(png, "wb") as f:
            f.write(make_png(3, 2, lambda x, y: (x * 40, y * 80, 7)))
        w, h, px = ov.read_image(png)
        assert (w, h) == (3, 2)
        assert px[:3] == bytes((0, 0, 7))
        assert px[3:6] == bytes((40, 0, 7))
        assert px[-3:] == bytes((80, 80, 7))


def test_diffs():
    w, h = 4, 2
    a = bytes([0, 0, 0] * (w * h))
    b = bytearray(a)
    b[0:3] = b"\x01\x02\x03"  # (0,0)
    b[(1 * w + 2) * 3 : (1 * w + 2) * 3 + 3] = b"\xff\xff\xff"  # (2,1)
    b = bytes(b)
    assert ov.diff_region(a, b, w, h, (0, 0, w, h)) == 2
    assert ov.diff_region(a, b, w, h, (0, 0, 3, 2), excludes=[(0, 0, 1, 1)]) == 1
    assert ov.diff_rects(a, b, w, h, [(0, 0, 1, 1), (2, 1, 3, 2)]) == 2
    assert ov.first_diff(a, b, w, h) == (0, 0, (0, 0, 0), (1, 2, 3))


def test_regions():
    regions = ov.theme_regions(ov.LAYOUT_INITIAL)
    assert set(regions) == {"acme", "stats", "proof", "moss"}
    for label, (includes, excludes) in regions.items():
        assert includes, f"{label}: no include rects"
        assert excludes, f"{label}: no excludes"
        for r in includes:
            x0, y0, x1, y1 = r
            assert 0 <= x0 < x1 <= ov.WIDTH and 0 <= y0 < y1 <= ov.HEIGHT, (label, r)
    # Moss's top band must exclude the three pillar column spans under stats.
    spans = ov.pillar_column_spans(ov.LAYOUT_INITIAL["stats"])
    assert len(spans) == 3, spans
    assert spans[0][0] < 570 < spans[0][1]
    # The stats witness region stops above the moss top fringe, and the
    # proof/acme/moss witness regions do not overlap the other window bodies.
    stats_inc = regions["stats"][0][0]
    assert stats_inc[3] < ov.LAYOUT_INITIAL["moss"][1]
    assert regions["acme"][0][0][2] < ov.LAYOUT_INITIAL["stats"][0]
    assert regions["proof"][0][0][2] < ov.LAYOUT_INITIAL["moss"][0]


def test_parse_log():
    good = "\n".join(
        [
            "noise",
            "ORN-GATE ready mode=enabled cfg=/cfg/r9/generations/gen-0001/svc/desktop.cfg",
            "ORN-GATE config mode=enabled ornaments=true startupWindows=4",
            "ORN-GATE phase before full=" + "0" * 64 + " crc=1234abcd bytes=3145788",
            "ORN-GATE interior before acme rect=52,76,404,268 hash=" + "1" * 64 + " crc=deadbeef",
        ]
    )
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "log")
        with open(path, "w") as f:
            f.write(good + "\n")
        parsed = ov.parse_log(path)
        assert parsed["ready"][0][0] == "enabled"
        assert parsed["config"] == [("enabled", True, 4)]
        assert parsed["phases"]["before"]["bytes"] == 3145788
        assert parsed["interiors"][("before", "acme")]["rect"] == (52, 76, 404, 268)
        bad = os.path.join(tmp, "bad")
        with open(bad, "w") as f:
            f.write("ORN-GATE-FAIL nope\n")
        try:
            ov.parse_log(bad)
        except ov.VerifyError:
            pass
        else:
            raise AssertionError("ORN-GATE-FAIL was not rejected")


def test_classic_cfg():
    root = os.path.dirname(os.path.dirname(HERE))
    path = os.path.join(root, "gates", "nix", "ornament-classic.cfg")
    text = open(path).read()
    assert text.endswith("\n") and "\r" not in text
    lines = text[:-1].split("\n")
    keys = {}
    windows = []
    for line in lines:
        key, value = line.split("=", 1)
        if key == "startupWindow":
            windows.append(value)
        else:
            assert key not in keys, f"duplicate key {key}"
            keys[key] = value
    assert not any(k.startswith("ornaments.") for k in keys)
    assert keys["version"] == "1"
    assert keys["vdbar"] == "true" and keys["workspaces"] == "4"
    assert keys["shell.font.source"] == "ttf"
    assert keys["shell.font.path"] == "/lib/font/ttf/HackNerdFontMono-Regular.ttf"
    assert keys["shell.font.fallbackPaths"] == "/lib/font/ttf/DejaVuSansMNerdFontMono-Regular.ttf"
    assert keys["theme.preset"] == "plan9-classic"
    required = {
        "background.fit",
        "effects.dropShadow.color",
        "effects.dropShadow.enable",
        "effects.dropShadow.offsetX",
        "effects.dropShadow.offsetY",
        "effects.dropShadow.opacity",
        "effects.dropShadow.radius",
        "effects.dropShadow.spread",
        "effects.windowOpacity.focused",
        "effects.windowOpacity.unfocused",
        "input.mouse.chordSlopPx",
        "input.mouse.chordWindowMs",
        "input.scroll.followsPointer",
        "input.scroll.invert",
        "input.scroll.linesPerStep",
        "shell.font.antialias",
        "shell.font.family",
        "shell.font.lineSpacing",
        "shell.font.padding",
        "shell.font.scale",
        "shell.font.size",
        "shell.font.source",
        "shell.font.weight",
        "theme.borderWidth",
        "theme.preset",
    }
    assert required <= set(keys), sorted(required - set(keys))
    allowed = required | {
        "version",
        "vdbar",
        "workspaces",
        "shell.font.path",
        "shell.font.fallbackPaths",
        "shell.trueColor",
        "input.scroll.wheel.enable",
    }
    assert set(keys) <= allowed, sorted(set(keys) - allowed)
    assert len(windows) == 4
    parsed = []
    for entry in windows:
        fields = entry.split(" ")
        assert len(fields) == 7, fields
        kv = {}
        for field in fields:
            k, v = field.split("=", 1)
            kv[k] = v
        parsed.append(kv)
    expected = [
        ("rc", "560", "470", "360", "220", "moss"),
        ("rc", "48", "470", "360", "220", "proof"),
        ("rc", "48", "72", "360", "200", "acme"),
        ("/cfg/r9/ornament-gate.rc%20>'#c/cons'%20>[2=1]", "560", "72", "360", "180", "stats"),
    ]
    for got, want in zip(parsed, expected):
        assert (
            got["command"],
            got["x"],
            got["y"],
            got["width"],
            got["height"],
            got["label"],
        ) == want, (got, want)
        assert got["workspace"] == "0"
    # The encoded command unescapes to the exact startup command string.
    command = parsed[3]["command"].replace("%20", " ")
    assert command == "/cfg/r9/ornament-gate.rc >'#c/cons' >[2=1]"


def main():
    test_images()
    test_diffs()
    test_regions()
    test_parse_log()
    test_classic_cfg()
    print("ornament selftest PASS")


if __name__ == "__main__":
    main()
