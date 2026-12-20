#!/usr/bin/env python3
"""Host evidence helper for gates/x86_64/desktop-x64.tail (stdlib only;
run with python3 -I).

The desktop's pixels exist only as a grab of QEMU's GTK GL window under
Xvfb (a GL device answers no screendump), and this venue's input is
injected by the repository's own QMP client
(nix/gates/desktop-evidence-qmp.py) — this helper owns the display, the
window and the pixel reading.

  evidence.py ensure-display PIDFILE LOG OWNERFILE
                                            start (or adopt) Xvfb on :96 and
                                            hold its lifetime to the owner
                                            process named in OWNERFILE; prints
                                            `started` or `reuse`
  evidence.py stop-display PIDFILE          kill only the Xvfb we started,
                                            unlink a stale socket
  evidence.py window TAG                    the visible QEMU window whose
                                            name holds TAG (its id)
  evidence.py grab WIN OUT                  ImageMagick import -window
  evidence.py login-state GRAB              fbcons screen state: user|pass|
                                            busy|desktop|other
  evidence.py grey-fraction GRAB            fraction of rio-grey pixels
  evidence.py calibrate GRAB GW GH          scanout origin and scale from
                                            rio-grey, the scanout shown
                                            whole: `xoff yoff scale`
  evidence.py seat-point GRAB GW GH         a guest point inside the shell
                                            window's visible part (beside
                                            the autolaunched acme):
                                            `x y run`
  evidence.py grey-bbox GRAB               the rio ground's extent in the
                                            grab: `x0 y0 x1 y1`
  evidence.py diff A B                      differing pixels, whole grab
  evidence.py diff-outside A B GW GH X0 Y0 X1 Y1
                                            differing pixels outside the
                                            guest-pixel rectangle
  evidence.py selftest                      check the parsers on fixed inputs

The fbcons screen it classifies (sys/src/libstd_r9/examples/fbcons/src/
main.rs, paint): a (30,48,68) title bar on guest rows 0..41, prompts on
row 150, a (90,220,180) 12x2 cursor on rows 165..166 at guest x =
18 + len(prompt)*12 + len(input)*12 — `user: ` puts the empty-field
cursor at 90, `passphrase: ` (no echo) keeps it at 162 — on a
(14,20,30) ground.  rio's desktop ground is (119,119,119).
"""

import os
import signal
import socket
import subprocess
import sys
import tempfile
import time

XDISPLAY = 96
# 3840x2400 leaves no room to grow the scale-2 window of a 1920x1080
# scanout (3840x2212 at once); both sizes resize with room to spare here.
XVFB_GEOMETRY = "5120x3200x24"
TITLE = (30, 48, 68)
CURSOR = (90, 220, 180)
GREY = (119, 119, 119)
GROUND = (14, 20, 30)
TITLE_ROWS = 42
CURSOR_Y = 165


def fail(msg):
    raise SystemExit(f"evidence: {msg}")


def which(name):
    path = None
    for base in os.environ.get("PATH", "").split(os.pathsep):
        candidate = os.path.join(base, name)
        if os.path.isfile(candidate) and os.access(candidate, os.X_OK):
            path = candidate
            break
    if path is None:
        fail(f"{name} is not on PATH — the helper runs where the caller's PATH has it")
    return path


# --- the PPM ---------------------------------------------------------------

def read_ppm(path):
    """(w, h, low-byte RGB samples) of an 8- or 16-bit binary P6 PPM.

    ImageMagick's header may carry `#` comment lines (measured): parse
    tokens, never split on newlines.  A 16-bit sample's value is its LOW
    byte for grabs of an 8-bit source (px[1::2], px[0::2] == px[1::2]).
    """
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
    pos += 1  # the single whitespace byte after maxval
    raw = data[pos:]
    if maxv > 255:
        raw = raw[1::2]
    need = w * h * 3
    if len(raw) < need:
        fail(f"{path}: {len(raw)} sample bytes, want {need}")
    return w, h, raw[:need]


def count_colour(px, colour):
    """Pixels exactly equal to colour (tolerance handled by padding)."""
    pat = bytes(colour)
    n = 0
    i = px.find(pat)
    while i >= 0:
        n += 1
        i = px.find(pat, i + 3)
    return n


def near(px, at, colour, tol=2):
    return (
        abs(px[at] - colour[0]) <= tol
        and abs(px[at + 1] - colour[1]) <= tol
        and abs(px[at + 2] - colour[2]) <= tol
    )


def title_band(w, h, px):
    """(ytop, thickness, xoff) of the fbcons title bar, or None.

    A band row is one where most pixels are the title colour; the bar is
    TITLE_ROWS guest rows tall, so the band's thickness is the scale.
    """
    best = None
    run_start = None
    for y in range(h):
        row = px[y * w * 3 : (y + 1) * w * 3]
        first = row.find(bytes(TITLE))
        if first < 0:
            if run_start is not None and best is None:
                best = (run_start, y - run_start)
            run_start = None
            continue
        # count on this row
        n = 0
        i = first
        while i >= 0:
            n += 1
            i = row.find(bytes(TITLE), i + 3)
        if n * 2 >= w:
            if run_start is None:
                run_start = y
        else:
            if run_start is not None and best is None:
                best = (run_start, y - run_start)
            run_start = None
    if run_start is not None and best is None:
        best = (run_start, h - run_start)
    if best is None or best[1] < TITLE_ROWS // 2:
        return None
    ytop, thick = best
    xoff = w * h  # min x over band rows
    for y in range(ytop, ytop + thick):
        row = px[y * w * 3 : (y + 1) * w * 3]
        i = row.find(bytes(TITLE))
        if i >= 0:
            xoff = min(xoff, (i // 3))
    if xoff == w * h:
        return None
    return ytop, thick, xoff


def cursor_guest_x(w, h, px, band):
    """Guest-pixel x of the leftmost cursor pixel, or None."""
    if band is None:
        return None
    _ytop, _thick, xoff = band
    scale = max(1, round((band[1]) / TITLE_ROWS))
    pat = bytes(CURSOR)
    minx = None
    i = px.find(pat)
    while i >= 0:
        x = (i // 3) % w
        if minx is None or x < minx:
            minx = x
        i = px.find(pat, i + 3)
    if minx is None:
        return None
    return (minx - xoff) / scale


def grey_fraction(w, h, px):
    return count_colour(px, GREY) / float(w * h)


def grey_bbox(w, h, px):
    minx, miny, maxx, maxy = None, None, None, None
    pat = bytes(GREY)
    i = px.find(pat)
    while i >= 0:
        p = i // 3
        x, y = p % w, p // w
        if minx is None or x < minx:
            minx = x
        if maxx is None or x > maxx:
            maxx = x
        if miny is None or y < miny:
            miny = y
        if maxy is None or y > maxy:
            maxy = y
        i = px.find(pat, i + 3)
    if minx is None:
        fail("no rio-grey pixels — calibrate needs the rio desktop")
    return minx, miny, maxx, maxy


def classify(w, h, px):
    # rio's desktop first: its ground grey dominates the screen, and a
    # classic window border could false-match the fbcons title colour.
    if grey_fraction(w, h, px) > 0.15:
        return "desktop"
    band = title_band(w, h, px)
    if band is None:
        return "other"
    gx = cursor_guest_x(w, h, px, band)
    if gx is None:
        return "busy"
    if gx <= 125:
        return "user"
    if gx <= 250:
        return "pass"
    return "unknown"


# --- the whole-grab pixel diff ---------------------------------------------

def count_diff(pa, pb, w, h, outside=None):
    """Differing pixels; outside=(x0,y0,x1,y1) in grab pixels skips them."""
    n = 0
    step = w * 3 * 256  # 256 rows a chunk
    y = 0
    for at in range(0, min(len(pa), len(pb)), step):
        ca = pa[at : at + step]
        cb = pb[at : at + step]
        rows = len(ca) // (w * 3)
        if ca == cb:
            if outside is not None:
                y0, yy1 = outside[1], outside[3]
                if y >= yy1 or y + rows <= y0:
                    y += rows
                    continue
            else:
                n += 0  # equal chunk, nothing differs
                y += rows
                continue
        row_len = w * 3
        for r in range(rows):
            ra = ca[r * row_len : (r + 1) * row_len]
            rb = cb[r * row_len : (r + 1) * row_len]
            ry = y + r
            if outside is not None and outside[1] <= ry < outside[3]:
                # boundary rows: per-pixel outside the rect
                x0, _, x1, _ = outside[0], outside[1], outside[2], outside[3]
                for x in range(w):
                    if x0 <= x < x1:
                        continue
                    at3 = x * 3
                    if ra[at3 : at3 + 3] != rb[at3 : at3 + 3]:
                        n += 1
            elif ra != rb:
                for x in range(w):
                    at3 = x * 3
                    if ra[at3 : at3 + 3] != rb[at3 : at3 + 3]:
                        n += 1
        y += rows
    return n


# --- the display ------------------------------------------------------------

def x_socket():
    return f"/tmp/.X11-unix/X{XDISPLAY}"


def server_alive():
    s = socket.socket(socket.AF_UNIX)
    try:
        s.settimeout(2)
        s.connect(x_socket())
        return True
    except OSError:
        return False
    finally:
        s.close()


def display_serves():
    """True once the server answers a real X handshake AND its GLX
    extension is registered.  The socket appears before Xvfb finishes
    starting, and even a core-X handshake (xdpyinfo's exit status) can
    precede the GLX module: QEMU's gtk_egl_init needs GLX on X11, and
    when it cannot initialize it leaves display_opengl unset, which QEMU
    then reports as the misleading `OpenGL is not supported by display
    backend 'gtk'`."""
    xdpyinfo = which("xdpyinfo")
    probe = subprocess.run(
        [xdpyinfo, "-display", f":{XDISPLAY}"], capture_output=True, timeout=20
    )
    return probe.returncode == 0 and b"GLX" in probe.stdout


def ensure_display(pidfile, log, ownerfile):
    if server_alive():
        deadline = time.time() + 15
        while not display_serves():
            if time.time() > deadline:
                fail(f"the server on :{XDISPLAY} accepts connections but never serves")
            time.sleep(0.25)
        print("reuse")
    else:
        if os.path.exists(x_socket()):
            os.unlink(x_socket())  # a stale socket outlives its server here
        xvfb = which("Xvfb")
        with open(log, "ab", buffering=0) as lh:
            proc = subprocess.Popen(
                [xvfb, f":{XDISPLAY}", "-screen", "0", XVFB_GEOMETRY, "-nolisten", "tcp"],
                stdout=lh,
                stderr=lh,
                start_new_session=True,
            )
        deadline = time.time() + 30
        started = False
        while time.time() < deadline:
            if proc.poll() is not None:
                fail(f"Xvfb exited rc={proc.returncode} (log: {log})")
            if server_alive() and display_serves():
                with open(pidfile, "w") as fh:
                    fh.write(f"{proc.pid}\n")
                print(f"started pid={proc.pid}")
                started = True
                break
            time.sleep(0.25)
        if not started:
            fail(f"Xvfb never served on :{XDISPLAY} within 30s (log: {log})")
    # The display dies with the run that owns it — every exit path, pass,
    # fail or kill.  The owner is the r9-vm launcher process (the tail's
    # parent), which lives across a series' boots: between them the
    # server survives and is reused; when it exits the watchdog takes
    # the display down within a poll interval.  An explicit stop-display
    # at the last boot makes the PASS path immediate.
    watchdog = subprocess.Popen(
        [sys.executable, "-I", __file__, "_watchdog", pidfile, ownerfile],
        start_new_session=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    with open(pidfile + ".watchdog", "w") as fh:
        fh.write(f"{watchdog.pid}\n")


def cmd_watchdog(pidfile, ownerfile):
    try:
        xpid = int(open(pidfile).read().strip())
    except (OSError, ValueError):
        return
    while True:
        alive = True
        try:
            os.kill(xpid, 0)
        except OSError:
            return  # the display is gone; nothing to own
        try:
            owner = int(open(ownerfile).read().strip())
            os.kill(owner, 0)
        except (OSError, ValueError):
            alive = False
        if not alive:
            try:
                os.kill(xpid, signal.SIGTERM)
            except OSError:
                return
            deadline = time.time() + 5
            while time.time() < deadline:
                try:
                    os.kill(xpid, 0)
                except OSError:
                    break
                time.sleep(0.2)
            else:
                try:
                    os.kill(xpid, signal.SIGKILL)
                except OSError:
                    pass
            if os.path.exists(x_socket()) and not server_alive():
                try:
                    os.unlink(x_socket())
                except OSError:
                    pass
            try:
                os.unlink(pidfile)
            except OSError:
                pass
            return
        time.sleep(0.5)


def cmdline(pid):
    try:
        with open(f"/proc/{pid}/cmdline", "rb") as fh:
            return fh.read().decode(errors="replace")
    except OSError:
        return ""


def stop_display(pidfile):
    try:
        pid = int(open(pidfile).read().strip())
    except (OSError, ValueError):
        print("nothing-to-stop")
        return
    line = cmdline(pid)
    if "Xvfb" not in line or f":{XDISPLAY}" not in line:
        print(f"not-ours pid={pid}")
        return
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    deadline = time.time() + 5
    while time.time() < deadline:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            break
        time.sleep(0.2)
    else:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    if os.path.exists(x_socket()) and not server_alive():
        os.unlink(x_socket())
    os.unlink(pidfile)
    print(f"stopped pid={pid}")


# --- the window and the grab ------------------------------------------------

def find_window(tag):
    xdotool = which("xdotool")
    out = subprocess.run(
        [xdotool, "search", "--onlyvisible", "--name", tag],
        capture_output=True,
        text=True,
        timeout=20,
    )
    ids = [line for line in out.stdout.split() if line.strip()]
    if not ids:
        fail(f"no visible window named *{tag}*")
    print(ids[0])


def grab(win, out):
    img = which("import")
    rc = subprocess.run([img, "-window", win, out]).returncode
    if rc != 0 or not os.path.isfile(out) or os.path.getsize(out) == 0:
        fail(f"import -window {win} failed rc={rc}")


# --- commands ---------------------------------------------------------------

def cmd_login_state(path):
    w, h, px = read_ppm(path)
    print(classify(w, h, px))


def cmd_grey_fraction(path):
    w, h, px = read_ppm(path)
    print(f"{grey_fraction(w, h, px):.4f}")


def cmd_calibrate(path, gw, gh):
    w, h, px = read_ppm(path)
    xoff, yoff, scale = scanout_origin(w, h, px, gw, gh)
    print(f"{xoff} {yoff} {scale}")


# --- the seat: the shell window's visible part --------------------------------
#
# rio starts its own shell window (`rc -i`) and the desktop autolaunches
# acme over it (services.desktop.autoLaunch's default).  rio is
# click-to-focus, so the shell takes the keyboard only after a press on a
# part of it acme does not cover.  A shell window's ground is white; acme's
# body is (255,255,234).  From the right, a row through the two windows
# reads: the rio ground, the shell's border, a WHITE RUN (the part of the
# shell acme leaves), acme's border, acme's body — and above acme's top
# edge, the rio ground again after the shell's left border.

SHELL_BG = (255, 255, 255)
ACME_BG = (255, 255, 234)


def scanout_origin(w, h, px, gw, gh):
    """(xoff, yoff, scale) of a scanout gw x gh shown WHOLE in the grab."""
    x0, y0, x1, y1 = grey_bbox(w, h, px)
    fw, fh = x1 - x0 + 1, y1 - y0 + 1
    scale = max(1, round(fw / gw))
    if abs(fw - scale * gw) > 4 * scale or abs(fh - scale * gh) > 4 * scale:
        fail(
            f"calibrate: the rio ground is {fw}x{fh} in the grab, not "
            f"{gw}x{gh} at scale {scale} — the window does not show the scanout whole"
        )
    return x0, y0, scale


def seat_point(w, h, px, xoff, yoff, scale):
    """(x, y, run): a guest point inside the shell window's visible part —
    the middle of its widest white run — and that run's width in guest
    pixels; None when no row shows the two windows' layout.

    A row BESIDE acme (acme's body past the run's border) is preferred to
    one above its top edge: the run's width is the distance the point keeps
    from acme's border, whose edge hit would begin a move of acme.
    """
    best = None
    best_beside = False
    rows = range(yoff + scale * 56, min(h, yoff + scale * 240), max(1, scale * 4))
    for y in rows:
        base = y * w * 3
        x = w - 1
        while x >= 0 and near(px, base + x * 3, GREY):
            x -= 1
        edge = x
        # the shell's border, then its ground
        while x >= 0 and edge - x < 5 * scale and not near(px, base + x * 3, SHELL_BG):
            x -= 1
        if x < 0 or not near(px, base + x * 3, SHELL_BG):
            continue
        right = x
        while x >= 0 and near(px, base + x * 3, SHELL_BG):
            x -= 1
        run = right - x
        if run < 8 * scale:
            continue
        middle = (right + x + 1) // 2
        # past a border: acme's body, or the rio ground above acme's top
        edge = x
        while x >= 0 and edge - x < 5 * scale and not (
            near(px, base + x * 3, ACME_BG) or near(px, base + x * 3, GREY)
        ):
            x -= 1
        if x < 0:
            continue
        if near(px, base + x * 3, ACME_BG):
            beside = True
        elif near(px, base + x * 3, GREY):
            beside = False
        else:
            continue
        if (
            best is None
            or (beside and not best_beside)
            or (beside == best_beside and run > best[2])
        ):
            best = (middle, y, run)
            best_beside = beside
    if best is None:
        return None
    x, y, run = best
    return (x - xoff) // scale, (y - yoff) // scale, run // scale


def cmd_seat_point(path, gw, gh):
    w, h, px = read_ppm(path)
    xoff, yoff, scale = scanout_origin(w, h, px, gw, gh)
    pt = seat_point(w, h, px, xoff, yoff, scale)
    if pt is None:
        fail(
            "seat-point: no row of the grab reads ground, shell border, white run, "
            "acme (or ground) — the shell window is not visible beside acme"
        )
    print(f"{pt[0]} {pt[1]} {pt[2]}")


def cmd_diff(a, b):
    wa, ha, pa = read_ppm(a)
    wb, hb, pb = read_ppm(b)
    if (wa, ha) != (wb, hb):
        fail(f"grabs differ in size: {wa}x{ha} vs {wb}x{hb}")
    print(count_diff(pa, pb, wa, ha))


def cmd_diff_outside(a, b, gw, gh, x0, y0, x1, y1):
    wa, ha, pa = read_ppm(a)
    wb, hb, pb = read_ppm(b)
    if (wa, ha) != (wb, hb):
        fail(f"grabs differ in size: {wa}x{ha} vs {wb}x{hb}")
    sx0, sy0, scale = calibrate_pairs(pa, gw, gh, wb, gh) if False else (None, None, None)
    # calibrate from A alone
    bx0, by0, bx1, by1 = grey_bbox(wa, ha, pa)
    scale = max(1, round((bx1 - bx0 + 1) / gw))
    if abs((by1 - by0 + 1) - scale * gh) > 8 * scale:
        fail("diff-outside: calibration does not fit the scanout size")
    pad = 4 * scale
    rx0 = max(0, bx0 + scale * x0 - pad)
    ry0 = max(0, by0 + scale * y0 - pad)
    rx1 = min(wa, bx0 + scale * x1 + pad)
    ry1 = min(ha, by0 + scale * y1 + pad)
    print(count_diff(pa, pb, wa, ha, outside=(rx0, ry0, rx1, ry1)))


def calibrate_pairs(*_a):  # removed; kept out of the way
    raise NotImplementedError


# --- the selftest -----------------------------------------------------------

def write_ppm(path, w, h, samples, maxv=255):
    with open(path, "wb") as fh:
        fh.write(b"P6\n# synthetic evidence grab\n")
        fh.write(f"{w} {h}\n{maxv}\n".encode())
        body = bytearray()
        for s in samples:
            body += bytes(s)
        if maxv > 255:
            wide = bytearray()
            for b in body:
                wide += bytes((b, b))
            fh.write(wide)
        else:
            fh.write(body)


def screen(w, h, title, cursor_at, ground=GROUND):
    samples = [ground] * (w * h)
    if title:
        for y in range(TITLE_ROWS):
            for x in range(w):
                samples[y * w + x] = TITLE
    if cursor_at is not None:
        cx, cy = cursor_at
        for dy in range(2):
            for dx in range(12):
                samples[(cy + dy) * w + cx + dx] = CURSOR
    return samples


def selftest():
    with tempfile.TemporaryDirectory() as tmp:
        w, h = 200, 300
        p = lambda name: os.path.join(tmp, name)
        write_ppm(p("user.ppm"), w, h, screen(w, h, True, (90, CURSOR_Y)))
        write_ppm(p("user-typed.ppm"), w, h, screen(w, h, True, (162, CURSOR_Y)))
        write_ppm(p("pass.ppm"), w, h, screen(w, h, True, (162, CURSOR_Y)))
        write_ppm(p("busy.ppm"), w, h, screen(w, h, True, None))
        write_ppm(p("desktop.ppm"), w, h, [GREY] * (w * h))
        write_ppm(p("other.ppm"), w, h, [GROUND] * (w * h))
        want = {
            "user.ppm": "user",
            "user-typed.ppm": "pass",  # an unprobed transient; 162 reads pass
            "pass.ppm": "pass",
            "busy.ppm": "busy",
            "desktop.ppm": "desktop",
            "other.ppm": "other",
        }
        for name, expect in want.items():
            wi, hi, pxi = read_ppm(p(name))
            got = classify(wi, hi, pxi)
            if got != expect:
                fail(f"selftest: classify({name}) = {got}, want {expect}")
        # scale 2: the title 84 rows, the cursor twice as wide
        base = screen(w, h, True, (90, CURSOR_Y))
        w2 = []
        for y in range(2 * h):
            row_at = (y // 2) * w
            for x in range(2 * w):
                w2.append(base[row_at + (x // 2)])
        write_ppm(p("user2x.ppm"), 2 * w, 2 * h, w2)
        wi, hi, pxi = read_ppm(p("user2x.ppm"))
        if classify(wi, hi, pxi) != "user":
            fail("selftest: classify(user2x) is not user")
        # a 16-bit PPM of an 8-bit source reads the same
        write_ppm(p("user16.ppm"), w, h, screen(w, h, True, (90, CURSOR_Y)), maxv=65535)
        wi, hi, pxi = read_ppm(p("user16.ppm"))
        if classify(wi, hi, pxi) != "user":
            fail("selftest: classify(user16) is not user")
        # diff: one changed pixel
        base = screen(w, h, True, (90, CURSOR_Y))
        changed = list(base)
        changed[150 * w + 100] = (250, 10, 10)
        write_ppm(p("a.ppm"), w, h, base)
        write_ppm(p("b.ppm"), w, h, changed)
        _wa, _ha, pa = read_ppm(p("a.ppm"))
        _wb, _hb, pb = read_ppm(p("b.ppm"))
        if count_diff(pa, pb, w, h) != 1:
            fail("selftest: count_diff missed the one changed pixel")
        if count_diff(pa, pb, w, h, outside=(90, 140, 130, 190)) != 0:
            fail("selftest: count_diff outside did not exclude the rect")
        if count_diff(pa, pb, w, h, outside=(0, 0, 200, 100)) != 1:
            fail("selftest: count_diff outside kept the outside pixel")
    print("selftest ok")


def main(argv):
    if len(argv) < 2:
        raise SystemExit(__doc__)
    cmd = argv[1]
    args = argv[2:]
    if cmd == "ensure-display" and len(args) == 3:
        ensure_display(args[0], args[1], args[2])
    elif cmd == "_watchdog" and len(args) == 2:
        cmd_watchdog(args[0], args[1])
    elif cmd == "stop-display" and len(args) == 1:
        stop_display(args[0])
    elif cmd == "window" and len(args) == 1:
        find_window(args[0])
    elif cmd == "grab" and len(args) == 2:
        grab(args[0], args[1])
    elif cmd == "login-state" and len(args) == 1:
        cmd_login_state(args[0])
    elif cmd == "grey-fraction" and len(args) == 1:
        cmd_grey_fraction(args[0])
    elif cmd == "calibrate" and len(args) == 3:
        cmd_calibrate(args[0], int(args[1]), int(args[2]))
    elif cmd == "seat-point" and len(args) == 3:
        cmd_seat_point(args[0], int(args[1]), int(args[2]))
    elif cmd == "grey-bbox" and len(args) == 1:
        w, h, px = read_ppm(args[0])
        print(*grey_bbox(w, h, px))
    elif cmd == "diff" and len(args) == 2:
        cmd_diff(args[0], args[1])
    elif cmd == "diff-outside" and len(args) == 8:
        cmd_diff_outside(
            args[0], args[1], int(args[2]), int(args[3]),
            int(args[4]), int(args[5]), int(args[6]), int(args[7]),
        )
    elif cmd == "selftest" and not args:
        selftest()
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    main(sys.argv)
