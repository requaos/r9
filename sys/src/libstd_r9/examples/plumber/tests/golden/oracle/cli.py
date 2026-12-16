"""Run a plumb binary over the CLI cases: cli.py <plumb> <cases>.

Each case line is the argument vector (hex, NUL-separated) and the input
(hex, or '-'). The binary runs with '-p <file>' first; the answer is its
exit status, the file's bytes and the head of its first error line (up to
a second ':')."""
import os
import subprocess
import sys
import tempfile

plumb, cases = sys.argv[1], sys.argv[2]
for line in open(cases):
    a, _, i = line.strip().partition(" ")
    argv = [x.decode() for x in bytes.fromhex(a).split(b"\0")] if a else []
    stdin = b"" if i == "-" else bytes.fromhex(i)
    fd, path = tempfile.mkstemp()
    os.close(fd)
    r = subprocess.run([plumb, "-p", path] + argv, input=stdin, capture_output=True)
    out = open(path, "rb").read()
    os.unlink(path)
    err = r.stderr.decode(errors="replace").split("\n")[0]
    err = ":".join(err.split(":")[:2]) if err.count(":") >= 2 else err
    status = 0 if r.returncode == 0 else 1
    print(f"exit={status} out={out.hex()} err={err.encode().hex()}")
