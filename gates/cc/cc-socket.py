#!/usr/bin/env python3
"""gates/cc/cc-socket.py — the host half of the Phase M.1 `#P/cc` gate.

Connects to QEMU's `virtserialport` UNIX socket, writes two NDJSON
requests (a bare ping and a token-carrying ping), and checks the guest's
two replies: valid JSON, `code == 0`, a `PONG <arch>` stdout and the
token echoed byte for byte.  A QEMU chardev that opened before the guest
was listening can lose the first exchange; the driver reconnects once and
resends (the guest probe serves up to eight requests), then sends the
probe's `quit` marker.
"""

import argparse
import json
import socket
import sys
import time


def connect(path: str, timeout: float) -> socket.socket:
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        try:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.settimeout(1.0)
            s.connect(path)
            return s
        except OSError as exc:  # the chardev may not be listening yet
            last = exc
            time.sleep(0.05)
    raise SystemExit(f"cc-socket: cannot connect to {path}: {last}")


def read_replies(s: socket.socket, count: int, timeout: float) -> list[str]:
    buf = b""
    lines: list[str] = []
    deadline = time.time() + timeout
    while len(lines) < count and time.time() < deadline:
        try:
            chunk = s.recv(4096)
        except socket.timeout:
            continue
        except OSError:
            break
        if not chunk:
            break
        buf += chunk
        while b"\n" in buf and len(lines) < count:
            line, buf = buf.split(b"\n", 1)
            lines.append(line.decode("utf-8", "replace"))
    return lines


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--socket", required=True)
    ap.add_argument("--arch", default="aarch64")
    ap.add_argument("--token", default="cc-payload-42")
    ap.add_argument("--timeout", type=float, default=45.0)
    args = ap.parse_args()

    requests = [
        b'{"id":1,"op":"ping"}\n',
        b'{"id":2,"op":"ping","token":"' + args.token.encode() + b'"}\n',
    ]
    replies: list[str] = []
    for attempt, window in ((1, 12.0), (2, args.timeout)):
        s = connect(args.socket, args.timeout)
        try:
            for request in requests:
                s.sendall(request)
            replies = read_replies(s, 2, window)
            if len(replies) == 2:
                try:
                    s.sendall(b'{"id":0,"op":"quit"}\n')
                except OSError:
                    pass
                break
        finally:
            s.close()
        print(f"cc-socket: attempt {attempt} saw {len(replies)} repl(ies); reconnecting")
        time.sleep(0.2)

    if len(replies) < 2:
        raise SystemExit(f"cc-socket: wanted 2 replies, saw {len(replies)}: {replies!r}")

    for want_id, reply in enumerate(replies, start=1):
        print(f"cc-socket: reply {reply}")
        try:
            obj = json.loads(reply)
        except json.JSONDecodeError as exc:
            raise SystemExit(f"cc-socket: reply {want_id} is not JSON: {exc}")
        if obj.get("id") != want_id:
            raise SystemExit(f"cc-socket: reply {want_id} id {obj.get('id')!r}")
        if obj.get("code") != 0:
            raise SystemExit(f"cc-socket: reply {want_id} code {obj.get('code')!r}")
        stdout = obj.get("stdout", "")
        if f"PONG {args.arch}" not in stdout:
            raise SystemExit(f"cc-socket: reply {want_id} carries no PONG: {stdout!r}")
    if args.token not in replies[1]:
        raise SystemExit(f"cc-socket: the token {args.token!r} did not round-trip")
    print("cc-socket: both NDJSON replies validated")
    return 0


if __name__ == "__main__":
    sys.exit(main())
