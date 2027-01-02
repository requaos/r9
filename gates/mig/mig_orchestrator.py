#!/usr/bin/env python3
"""gates/mig/mig_orchestrator.py — the Tier-1 live two-VM `#P/cc` driver.

Launches two QEMU guests (`aarch64` virt or `x86_64` q35) over an
unprivileged L2 `stream` (or `vde_switch`) link, speaks `r9-cc` NDJSON to
each guest's `#P/cc` UNIX socket, and runs the live checks: ping,
`/proc/<pid>/{dirty,snap}`, the private+noswap refusal, live `migd`,
`migctl`, `r9-rebuild`, the five two-guest migration scenarios
(`compute`, `threads`, `nsfd`, rollback, security fail-closed), and
`finally` always tears the VMs down (the shell driver also sweeps the
run's QEMU tag).
"""

import argparse
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

CC_GUEST_PATH = "/tmp/virtio-ports/cc"
SNAP_MAGIC = "R9PSNAP\0"
LEGACY_SNAP_MAGIC = "R9PSNAP1"
LOGIN_MAGIC = "R9LOGIN\0"
NODE_B_CONFIG_LINES = [
    "{ ... }:",
    "{",
    '  networking.sysname = "node-b";',
    '  networking.domain = "r9.lab";',
    "  mesh.authority.enable = true;",
    '  system.stateVersion = "2026.12";',
    "}",
]


class MigError(Exception):
    """A named gate failure."""


def read_tail(path, limit=131072):
    try:
        return path.read_bytes()[-limit:].decode("utf-8", "replace")
    except OSError:
        return ""


class CcClient:
    """One NDJSON client for a guest `r9-cc` over QEMU's chardev socket."""

    def __init__(self, name, sock_path, request_timeout=60.0):
        self.name = name
        self.sock_path = Path(sock_path)
        self.request_timeout = request_timeout
        self.sock = None
        self.next_id = 1

    def close(self):
        if self.sock is not None:
            try:
                self.sock.close()
            except OSError:
                pass
            self.sock = None

    def _connect(self, timeout):
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            sock.settimeout(1.0)
            try:
                sock.connect(str(self.sock_path))
                self.sock = sock
                return
            except OSError as exc:
                last = exc
                sock.close()
                time.sleep(0.1)
        raise MigError(f"[{self.name}] connect {self.sock_path}: {last}")

    def _read_line(self, deadline):
        data = b""
        while b"\n" not in data:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise MigError(f"[{self.name}] reply timeout")
            self.sock.settimeout(min(1.0, remaining))
            try:
                chunk = self.sock.recv(65536)
            except socket.timeout:
                continue
            except OSError as exc:
                raise MigError(f"[{self.name}] read: {exc}") from exc
            if not chunk:
                raise MigError(f"[{self.name}] EOF on {self.sock_path}")
            data += chunk
        return data.split(b"\n", 1)[0]

    def request(self, fields, timeout=None):
        timeout = self.request_timeout if timeout is None else timeout
        if self.sock is None:
            self._connect(min(timeout, 30.0))
        req = dict(fields)
        req["id"] = self.next_id
        self.next_id += 1
        line = json.dumps(req, separators=(",", ":")).encode() + b"\n"
        try:
            self.sock.sendall(line)
            raw = self._read_line(time.monotonic() + timeout)
        finally:
            self.close()
        try:
            reply = json.loads(raw.decode("utf-8", "replace"))
        except json.JSONDecodeError as exc:
            self.close()
            raise MigError(f"[{self.name}] malformed reply {raw[:160]!r}: {exc}") from exc
        if reply.get("id") != req["id"]:
            raise MigError(f"[{self.name}] reply id {reply.get('id')} != {req['id']}")
        return reply

    def ping(self, timeout=30.0):
        return self.request({"op": "ping"}, timeout)

    def status(self, timeout=10.0):
        return self.request({"op": "status"}, timeout)

    def exec(self, cmd, timeout=60.0):
        return self.request({"op": "exec", "cmd": cmd, "bg": False}, timeout)

    def exec_bg(self, cmd, timeout=30.0):
        reply = self.request({"op": "exec", "cmd": cmd, "bg": True}, timeout)
        if reply.get("code") != 0:
            raise MigError(
                f"[{self.name}] background exec failed: {reply.get('stderr', '')!r}"
            )
        pid = reply.get("pid")
        if pid is None:
            try:
                pid = int(reply.get("stdout", "").strip())
            except ValueError as exc:
                raise MigError(f"[{self.name}] invalid background pid: {reply}") from exc
        return int(pid)

    def put_file(self, rel_path, data, mode=0o644):
        return self.request(
            {"op": "put_file", "path": rel_path, "mode": mode, "data": data}
        )

    def get_file(self, path, timeout=60.0):
        return self.request({"op": "get_file", "path": path}, timeout)

    def kill(self, pid):
        return self.request({"op": "kill", "pid": int(pid)}, 30.0)


class Node:
    def __init__(self, name, cc_sock, serial_log):
        self.name = name
        self.cc_sock = Path(cc_sock)
        self.serial_log = Path(serial_log)
        self.cc = CcClient(name, cc_sock)
        self.proc = None

    def _try_quit(self):
        try:
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            sock.settimeout(1.0)
            sock.connect(str(self.cc_sock))
            # The pre-unmask probe wants two requests, then its quit marker;
            # serving them lets it close the guest port before r9-cc opens it.
            sock.sendall(
                b'{"id":1,"op":"ping"}\n'
                b'{"id":2,"op":"ping"}\n'
                b'{"id":0,"op":"quit"}\n'
            )
            deadline = time.monotonic() + 1.0
            while time.monotonic() < deadline:
                try:
                    if not sock.recv(4096):
                        break
                except socket.timeout:
                    break
            sock.close()
        except OSError:
            pass

    def wait_ready(self, deadline):
        probe_done = False
        markers = ("cc: boot check PASS", "cc: probe served", "cc: boot check FAIL")
        while time.monotonic() < deadline:
            text = read_tail(self.serial_log)
            if any(marker in text for marker in markers):
                probe_done = True
            if "cpurc: DONE" in text:
                break
            if not probe_done and self.cc_sock.exists():
                self._try_quit()
            time.sleep(0.25)
        time.sleep(0.5)
        while time.monotonic() < deadline:
            try:
                reply = self.cc.status(timeout=1.0)
            except MigError:
                self.cc.close()
            else:
                out = reply.get("stdout", "")
                if reply.get("code") == 0 and "r9-cc version=" in out:
                    return out.strip()
            time.sleep(0.5)
        raise MigError(f"[{self.name}] r9-cc never answered on {self.cc_sock}")


class Orchestrator:
    def __init__(self, args):
        self.args = args
        self.arch = args.arch
        self.bin = "/arm64/bin" if self.arch == "aarch64" else "/amd64/bin"
        self.migd_pid = None
        self.work_dir = Path(args.work_dir)
        self.work_dir.mkdir(parents=True, exist_ok=True)
        # QEMU's UNIX socket paths are capped near 104 bytes; keep them in
        # a short directory, never under the (possibly deep) gate output.
        self.sock_dir = Path(
            args.sock_dir or tempfile.mkdtemp(prefix="r9mig-", dir="/tmp")
        )
        self.sock_dir.mkdir(parents=True, exist_ok=True)
        self.mesh_sock = self.sock_dir / "mesh.sock"
        self.nodes = [
            Node(
                "node-a",
                self.sock_dir / "node-a-cc.sock",
                self.work_dir / "node-a-serial.log",
            ),
            Node(
                "node-b",
                self.sock_dir / "node-b-cc.sock",
                self.work_dir / "node-b-serial.log",
            ),
        ]
        self.vde_proc = None
        self.vde_ctl = self.sock_dir / "vde.ctl"
        self.tag = args.run_tag
        self.overall_deadline = time.monotonic() + args.timeout

    def _start_vde(self):
        switch = self.args.vde_switch
        try:
            self.vde_proc = subprocess.Popen(
                [switch, "-d", "-s", str(self.vde_ctl), "-p", str(self.work_dir / "vde.pid")],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
        except OSError as exc:
            raise MigError(f"vde_switch {switch}: {exc}") from exc
        deadline = time.monotonic() + 15.0
        while time.monotonic() < deadline:
            if (self.vde_ctl / "ctl").is_socket():
                return
            time.sleep(0.1)
        raise MigError(f"vde_switch control socket {self.vde_ctl}/ctl never appeared")

    def _qemu_args(self, node, index):
        args = [
            self.args.qemu,
            "-M",
            self.args.machine,
            "-cpu",
            self.args.cpu,
            "-smp",
            str(self.args.smp),
            "-m",
            self.args.memory,
            "-accel",
            self.args.accel,
        ]
        if self.arch == "aarch64":
            args += [
                "-kernel",
                self.args.kernel,
                "-dtb",
                self.args.dtb,
                "-device",
                f"loader,file={self.args.initrd},addr=0x48000000",
                "-append",
                "init=/arm64/init -c",
            ]
        else:
            args += ["-cdrom", self.args.iso]
        args += [
            "-device",
            "virtio-serial-pci,disable-legacy=on",
            "-chardev",
            f"socket,id=cc0,path={node.cc_sock},server=on,wait=off",
            "-device",
            "virtserialport,chardev=cc0,name=org.sandia.minimega.cc",
        ]
        if self.args.venue == "stream":
            server = "on" if index == 0 else "off"
            args += [
                "-netdev",
                f"stream,id=mesh0,server={server},addr.type=unix,addr.path={self.mesh_sock}",
            ]
        else:
            args += ["-netdev", f"vde,id=mesh0,sock={self.vde_ctl}"]
        args += [
            "-device",
            f"virtio-net-pci-non-transitional,netdev=mesh0,mac={self.args.mac[index]}",
            "-display",
            "none",
            "-serial",
            f"file:{node.serial_log}",
            "-monitor",
            "none",
            "-no-reboot",
            "-name",
            f"{self.tag}-{node.name}",
        ]
        return args

    def _start_node(self, node, index):
        if node.cc_sock.exists():
            node.cc_sock.unlink()
        if node.serial_log.exists():
            node.serial_log.unlink()
        qemu_log = self.work_dir / f"{node.name}-qemu.log"
        log = open(qemu_log, "wb")
        try:
            node.proc = subprocess.Popen(
                self._qemu_args(node, index),
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=subprocess.STDOUT,
                cwd=str(self.work_dir),
                start_new_session=True,
            )
        finally:
            log.close()

    def start(self):
        if self.args.venue == "vde":
            self._start_vde()
        else:
            if self.mesh_sock.exists():
                self.mesh_sock.unlink()
        self._start_node(self.nodes[0], 0)
        if self.args.venue == "stream":
            deadline = time.monotonic() + 20.0
            while time.monotonic() < deadline:
                if self.mesh_sock.exists():
                    break
                time.sleep(0.1)
            else:
                raise MigError(f"node-a never created the stream socket {self.mesh_sock}")
        self._start_node(self.nodes[1], 1)

    def stop(self):
        for node in self.nodes:
            node.cc.close()
            proc = node.proc
            if proc is None or proc.poll() is not None:
                continue
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                proc.wait(timeout=5.0)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                proc.wait(timeout=5.0)
        if self.vde_proc is not None and self.vde_proc.poll() is None:
            try:
                os.killpg(self.vde_proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                self.vde_proc.wait(timeout=5.0)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(self.vde_proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                self.vde_proc.wait(timeout=5.0)
        shutil.rmtree(self.sock_dir, ignore_errors=True)

    def _tail_diagnostics(self):
        for node in self.nodes:
            tail = "\n".join(read_tail(node.serial_log, 32768).splitlines()[-40:])
            print(f"--- {node.name} serial tail ---", file=sys.stderr)
            print(tail, file=sys.stderr)

    def _serial_mark(self, node):
        try:
            return node.serial_log.stat().st_size
        except OSError:
            return 0

    def _serial_since(self, node, offset):
        try:
            with open(node.serial_log, "rb") as stream:
                stream.seek(offset)
                return stream.read().decode("utf-8", "replace")
        except OSError:
            return ""

    def _wait_serial(self, node, offset, pattern, what, timeout=90.0):
        rx = re.compile(pattern, re.M)
        deadline = time.monotonic() + timeout
        text = ""
        while time.monotonic() < deadline:
            text = self._serial_since(node, offset)
            match = rx.search(text)
            if match is not None:
                return text, match
            time.sleep(0.1)
        raise MigError(
            f"[{node.name}] timed out waiting for {what}; tail={text[-2000:]!r}"
        )

    def _proc_present(self, node, pid):
        reply = node.cc.exec(
            f"{self.bin}/test -e /proc/{int(pid)}/status", timeout=30.0
        )
        return reply.get("code") == 0

    def _wait_proc(self, node, pid, present, timeout=15.0, label=""):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self._proc_present(node, pid) == present:
                return
            time.sleep(0.1)
        state = "present" if present else "gone"
        raise MigError(
            f"[{node.name}] pid {pid} never became {state} ({label})"
        )

    def _list_pids(self, node):
        reply = node.cc.exec(f"{self.bin}/ls /proc", timeout=30.0)
        out = reply.get("stdout", "")
        pids = []
        for line in out.splitlines():
            text = line.strip()
            if text.isdigit():
                pids.append(int(text))
        if not pids and reply.get("code") != 0:
            raise MigError(f"[{node.name}] ls /proc failed: {reply!r}")
        return pids

    def _wait_pid_count(self, node, expected, timeout=20.0):
        deadline = time.monotonic() + timeout
        pids = []
        while time.monotonic() < deadline:
            pids = self._list_pids(node)
            if len(pids) == expected:
                return pids
            time.sleep(0.2)
        raise MigError(
            f"[{node.name}] /proc pid count {len(pids)} != baseline {expected}: {pids}"
        )

    def _start_workload(self, node, args):
        cmd = f"exec {self.bin}/migwork {args} >/dev/cons >[2]/dev/cons"
        return node.cc.exec_bg(cmd, timeout=30.0)

    def _migrate(self, node_a, pid, fail_before_commit=False):
        cmd = f"{self.bin}/migd --migrate {int(pid)} --to {self.args.node_b_ip}:564"
        if fail_before_commit:
            cmd += " --fail-before-commit"
        return node_a.cc.exec(cmd, timeout=240.0)

    def _parse_migrated(self, reply, pid):
        if reply.get("code") != 0:
            raise MigError(
                f"[node-a] migd --migrate src_pid={pid} failed: {reply!r}"
            )
        out = reply.get("stdout", "")
        match = re.search(r"MIGRATED\s+src_pid=(\d+)\s+dst_pid=(\d+)", out)
        if match is None:
            raise MigError(f"[node-a] migd --migrate output lacks MIGRATED: {reply!r}")
        if int(match.group(1)) != int(pid):
            raise MigError(
                f"[node-a] migd --migrate reported src_pid={match.group(1)} != {pid}"
            )
        return int(match.group(2)), out

    def check_ping(self):
        for node in self.nodes:
            reply = node.cc.ping()
            out = reply.get("stdout", "")
            if reply.get("code") != 0 or f"PONG {self.arch}" not in out:
                raise MigError(f"[{node.name}] #P/cc ping reply: {reply!r}")
            print(f"== [1/9] {node.name} #P/cc ping: {out.strip()}")

    def check_proc_mig(self):
        node = self.nodes[0]
        b = self.bin
        pid = node.cc.exec_bg(f"exec {b}/rhello read < /dev/cons")
        script = "\n".join(
            [
                f"pid={pid}",
                "echo PID-$pid",
                f"if({b}/test -e /proc/$pid/status)",
                "\techo PROC-ALIVE",
                "if not",
                "\techo PROC-DEAD",
                f"{b}/echo dirtylog on > /proc/$pid/ctl",
                f"{b}/echo freeze > /proc/$pid/ctl",
                f"{b}/dd -if /proc/$pid/dirty -bs 8 -count 1 > /tmp/mig.dirty.magic",
                f"{b}/dd -if /proc/$pid/snap -bs 8 -count 1 > /tmp/mig.snap.magic",
                f"{b}/cat /tmp/mig.dirty.magic /tmp/mig.snap.magic > /tmp/mig.magic",
                f"{b}/cat /tmp/mig.magic",
                f"{b}/cat /proc/$pid/snap > /tmp/mig.snap",
                f"{b}/echo thaw > /proc/$pid/ctl",
                f"{b}/echo private > /proc/$pid/ctl",
                f"{b}/echo noswap > /proc/$pid/ctl",
                f"{b}/echo freeze > /proc/$pid/ctl",
                f"if({b}/cat /proc/$pid/snap > /tmp/mig.priv.snap)",
                "\techo SNAP-OPENED",
                "if not",
                "\techo SNAP-DENIED",
                f"if({b}/cat /proc/$pid/dirty > /tmp/mig.priv.dirty)",
                "\techo DIRTY-OPENED",
                "if not",
                "\techo DIRTY-DENIED",
                f"{b}/echo thaw > /proc/$pid/ctl",
                f"{b}/echo kill > /proc/$pid/note",
                f"{b}/hipconfig -x /net ether /net/ether0 add {self.args.node_a_ip} 255.255.0.0",
                f"{b}/cat /net/ipselftab",
                "echo NET-A-OK",
                "echo CHECK-2-3-OK",
            ]
        )
        reply = node.cc.exec(script, timeout=180.0)
        out = reply.get("stdout", "")
        err = reply.get("stderr", "")
        if reply.get("code") != 0 or "CHECK-2-3-OK" not in out or "PROC-ALIVE" not in out:
            raise MigError(f"[node-a] proc_mig/security script failed: {reply!r}")
        if "R9DIRTY1" not in out or SNAP_MAGIC not in out:
            raise MigError(f"[node-a] missing canonical dirty/snap magic: out={out!r} err={err!r}")
        if LEGACY_SNAP_MAGIC in out:
            raise MigError(f"[node-a] legacy R9PSNAP1 magic was reported: out={out!r}")
        if "SNAP-DENIED" not in out or "DIRTY-DENIED" not in out:
            raise MigError(f"[node-a] private+noswap was not refused: out={out!r}")
        if "non-migratable" not in err:
            raise MigError(f"[node-a] refusal is not the non-migratable rule: {err!r}")
        if "NET-A-OK" not in out or self.args.node_a_ip not in out:
            raise MigError(f"[node-a] network configuration failed: out={out!r} err={err!r}")
        magic = node.cc.get_file("/tmp/mig.magic", timeout=60.0)
        text = magic.get("stdout", "")
        if magic.get("code") != 0 or "R9DIRTY1" not in text or SNAP_MAGIC not in text:
            raise MigError(f"[node-a] get_file canonical magic read failed: {magic!r}")
        if LEGACY_SNAP_MAGIC in text:
            raise MigError(f"[node-a] legacy R9PSNAP1 magic read: {magic!r}")
        snap = node.cc.get_file("/tmp/mig.snap", timeout=60.0)
        snap_out = snap.get("stdout", "")
        if (
            snap.get("code") != 0
            or not snap_out.startswith(SNAP_MAGIC)
            or LOGIN_MAGIC not in snap_out
        ):
            raise MigError(f"[node-a] snapshot lacks canonical R9PSNAP\\0/R9LOGIN\\0: {snap!r}")
        if LEGACY_SNAP_MAGIC in snap_out:
            raise MigError(f"[node-a] snapshot carries legacy R9PSNAP1 magic: {snap!r}")
        print(
            f"== [2/9] node-a proc_mig: pid={pid} (rhello) "
            f"dirty=R9DIRTY1 snap=R9PSNAP\\0 identity=R9LOGIN\\0 "
            f"({len(text)} magic bytes) thaw=ok"
        )
        print(
            f"== [3/9] node-a security: pid={pid} private+noswap "
            "dirty/snap -> Eperm (non-migratable)"
        )
        print(f"== node-a net {self.args.node_a_ip}/16 (ipselftab ok)")

    def check_migd(self):
        node = self.nodes[1]
        b = self.bin
        config_echo = []
        for index, line in enumerate(NODE_B_CONFIG_LINES):
            redir = ">" if index == 0 else ">>"
            config_echo.append(f"{b}/echo '{line}' {redir} /tmp/node-b.nix")
        script = "\n".join(
            [
                "echo MIGB-START > /tmp/migb.log",
                "echo CONFIG-START >> /tmp/migb.log",
                *config_echo,
                "echo CONFIG-STATUS-$status >> /tmp/migb.log",
                f"{b}/cat /tmp/node-b.nix >> /tmp/migb.log",
                f"{b}/hipconfig -x /net ether /net/ether0 add {self.args.node_b_ip} 255.255.0.0 >> /tmp/migb.log >[2]/tmp/migb.err",
                f"{b}/cat /net/ipselftab >> /tmp/migb.log",
                f"{b}/cat /tmp/migb.err >> /tmp/migb.log",
                "echo NET-B-DONE >> /tmp/migb.log",
                f"{b}/ip/ping -n 1 {self.args.node_a_ip} > /tmp/migb.ping >[2]/tmp/migb.ping.err",
                f"{b}/cat /tmp/migb.ping >> /tmp/migb.log",
                f"{b}/cat /tmp/migb.ping.err >> /tmp/migb.log",
                "echo PING-B-A-DONE >> /tmp/migb.log",
                f"{b}/mkdir -p /tmp/mig",
                f"{b}/echo 'sessions=0 draining=0 state=serving' > /tmp/mig/status",
                f"{b}/echo '' > /tmp/work.log",
                f"{b}/echo '' > /tmp/rollback.log",
                f"{b}/migd --serve --live --listen 0.0.0.0:564 > /tmp/migd.log >[2]/tmp/migd.err &",
                "echo MIGD-$apid >> /tmp/migb.log",
                f"{b}/hsleep 1",
                f"if({b}/test -e /proc/$apid/status)",
                "\techo MIGD-ALIVE >> /tmp/migb.log",
                "if not",
                "\techo MIGD-DEAD >> /tmp/migb.log",
                "echo MIGCTL-START >> /tmp/migb.log",
                f"{b}/migctl --mig-root /tmp/mig status > /tmp/migctl.out >[2]/tmp/migctl.err",
                "echo MIGCTL-STATUS-$status >> /tmp/migb.log",
                f"{b}/cat /tmp/migctl.out >> /tmp/migb.log",
                f"{b}/cat /tmp/migctl.err >> /tmp/migb.log",
                "echo MIGCTL-DONE >> /tmp/migb.log",
                "echo REBUILD-START >> /tmp/migb.log",
                f"{b}/r9-rebuild check --config /tmp/node-b.nix --arch {self.arch} > /tmp/rebuild.out >[2]/tmp/rebuild.err",
                "echo REBUILD-STATUS-$status >> /tmp/migb.log",
                f"{b}/cat /tmp/rebuild.out >> /tmp/migb.log",
                f"{b}/cat /tmp/rebuild.err >> /tmp/migb.log",
                "echo REBUILD-DONE >> /tmp/migb.log",
                "echo MIGB-DONE >> /tmp/migb.log",
            ]
        )
        shell_pid = node.cc.exec_bg(script)
        deadline = time.monotonic() + 120.0
        log = ""
        while time.monotonic() < deadline:
            time.sleep(0.75)
            reply = node.cc.get_file("/tmp/migb.log", timeout=30.0)
            log = reply.get("stdout", "")
            if "MIGB-DONE" in log:
                break
            if "panic" in log or "oom" in log:
                raise MigError(f"[node-b] guest fault during migd check: {log!r}")
        else:
            raise MigError(f"[node-b] migd check timed out; shell={shell_pid} log={log!r}")
        migctl = node.cc.get_file("/tmp/migctl.out", timeout=30.0).get("stdout", "")
        rebuild = node.cc.get_file("/tmp/rebuild.out", timeout=30.0).get("stdout", "")
        if "state=serving" not in migctl and "state=serving" not in log:
            raise MigError(
                f"[node-b] migctl status reply: {migctl!r}; log={log!r}"
            )
        if (
            not rebuild.startswith("OK sysname=node-b ")
            and "OK sysname=node-b " not in log
        ) or f"arch={self.arch}" not in (rebuild + log):
            raise MigError(f"[node-b] r9-rebuild check reply: {rebuild!r}; log={log!r}")
        if "NET-B-DONE" not in log or self.args.node_b_ip not in log:
            raise MigError(f"[node-b] network configuration failed: {log!r}")
        if (
            "PING-B-A-DONE" not in log
            or "time=" not in log
            or "1 packets received" not in log
            or "0 packets received" in log
        ):
            raise MigError(f"[node-b] L2 ping to node-a failed: {log!r}")
        if "MIGD-ALIVE" not in log:
            raise MigError(f"[node-b] migd did not stay alive: {log!r}")
        migd_pid = None
        for line in log.splitlines():
            if line.startswith("MIGD-") and line[5:].isdigit():
                migd_pid = int(line[5:])
        if migd_pid is None:
            raise MigError(f"[node-b] migd pid absent from log: {log!r}")
        self._wait_proc(node, migd_pid, True, timeout=10.0, label="migd --serve --live")
        self.migd_pid = migd_pid
        for line in log.splitlines():
            text = line.strip()
            if text.startswith("sessions=") or text.startswith("OK sysname=node-b "):
                print(f"== [4/9] node-b {text}")
            if "time=" in text:
                print(f"== L2 {self.args.venue}: node-b -> {self.args.node_a_ip}: {text}")
        print(f"== node-b net {self.args.node_b_ip}/16 (ipselftab ok)")
        print(
            f"== [4/9] node-b migd pid={migd_pid} alive "
            "(--serve --live --listen 0.0.0.0:564); script check complete"
        )

    def check_live_compute_migration(self):
        node_a, node_b = self.nodes
        a_mark = self._serial_mark(node_a)
        pid = self._start_workload(
            node_a, "compute --ticks 40 --delay-ms 150 --out /tmp/work.log"
        )
        self._wait_serial(
            node_a,
            a_mark,
            r"^TICK 3 HASH [0-9a-fA-F]+[ \t\r]*$",
            f"migwork compute TICK 3 (node-a pid={pid})",
            timeout=90.0,
        )
        b_mark = self._serial_mark(node_b)
        reply = self._migrate(node_a, pid)
        dst_pid, _out = self._parse_migrated(reply, pid)
        self._wait_proc(node_a, pid, False, timeout=15.0, label="compute source gone")
        self._wait_proc(node_b, dst_pid, True, timeout=15.0, label="compute target alive")
        chunk, _match = self._wait_serial(
            node_b,
            b_mark,
            r"^MIGWORK-COMPUTE-PASS\b",
            f"migwork compute completion on node-b dst_pid={dst_pid}",
            timeout=120.0,
        )
        ticks = [
            int(value)
            for value in re.findall(
                r"^TICK (\d+) HASH [0-9a-fA-F]+[ \t\r]*$", chunk, re.M
            )
        ]
        if not ticks:
            raise MigError(
                f"[node-b] compute PASS without post-migration TICK lines: {chunk[-2000:]!r}"
            )
        if any(b <= a for a, b in zip(ticks, ticks[1:])):
            raise MigError(f"[node-b] compute TICKs not strictly monotonic: {ticks}")
        self._wait_proc(node_b, dst_pid, False, timeout=15.0, label="compute target exit")
        print(
            f"== [5/9] live compute: pid {pid} -> dst_pid {dst_pid}; "
            f"node-b ticks {ticks[0]}..{ticks[-1]} ({len(ticks)}) strictly monotonic; PASS"
        )

    def check_live_threads_migration(self):
        node_a, node_b = self.nodes
        a_mark = self._serial_mark(node_a)
        pid = self._start_workload(node_a, "threads --ticks 30 --delay-ms 150")
        self._wait_serial(
            node_a,
            a_mark,
            r"^THREADS-TICK 2\b",
            f"migwork threads THREADS-TICK 2 (node-a pid={pid})",
            timeout=90.0,
        )
        b_mark = self._serial_mark(node_b)
        reply = self._migrate(node_a, pid)
        dst_pid, _out = self._parse_migrated(reply, pid)
        self._wait_proc(node_a, pid, False, timeout=15.0, label="threads source gone")
        self._wait_proc(node_b, dst_pid, True, timeout=15.0, label="threads target alive")
        self._wait_serial(
            node_b,
            b_mark,
            r"^MIGWORK-THREADS-PASS\b",
            f"migwork threads completion on node-b dst_pid={dst_pid}",
            timeout=120.0,
        )
        self._wait_proc(node_b, dst_pid, False, timeout=15.0, label="threads target exit")
        print(
            f"== [6/9] live threads: pid {pid} -> dst_pid {dst_pid}; "
            "node-b MIGWORK-THREADS-PASS"
        )

    def check_live_nsfd_migration(self):
        node_a, node_b = self.nodes
        b = self.bin
        seed = node_b.cc.exec(
            f"{b}/migwork nsfd --ticks 1 --delay-ms 1 --work-dir /tmp/migwork-ns",
            timeout=60.0,
        )
        if seed.get("code") != 0 or "MIGWORK-NSFD-PASS" not in seed.get("stdout", ""):
            raise MigError(f"[node-b] nsfd fixture seed failed: {seed!r}")
        a_mark = self._serial_mark(node_a)
        pid = self._start_workload(
            node_a, "nsfd --ticks 30 --delay-ms 150 --work-dir /tmp/migwork-ns"
        )
        _a_chunk, ready = self._wait_serial(
            node_a,
            a_mark,
            r"^NSFD-READY pid=(\d+)[ \t\r]*$",
            f"migwork nsfd NSFD-READY (node-a pid={pid})",
            timeout=90.0,
        )
        if int(ready.group(1)) != pid:
            raise MigError(
                f"[node-a] nsfd ready pid={ready.group(1)} != spawned pid={pid}"
            )
        b_mark = self._serial_mark(node_b)
        reply = self._migrate(node_a, pid)
        dst_pid, _out = self._parse_migrated(reply, pid)
        self._wait_proc(node_a, pid, False, timeout=15.0, label="nsfd source gone")
        self._wait_proc(node_b, dst_pid, True, timeout=15.0, label="nsfd target alive")
        self._wait_serial(
            node_b,
            b_mark,
            r"^MIGWORK-NSFD-PASS\b",
            f"migwork nsfd completion on node-b dst_pid={dst_pid}",
            timeout=120.0,
        )
        self._wait_proc(node_b, dst_pid, False, timeout=15.0, label="nsfd target exit")
        print(
            f"== [7/9] live nsfd: pid {pid} -> dst_pid {dst_pid}; "
            "node-b MIGWORK-NSFD-PASS"
        )

    def check_live_rollback(self):
        node_a, node_b = self.nodes
        baseline = len(self._list_pids(node_b))
        a_mark = self._serial_mark(node_a)
        pid = self._start_workload(
            node_a, "compute --ticks 40 --delay-ms 150 --out /tmp/rollback.log"
        )
        self._wait_serial(
            node_a,
            a_mark,
            r"^TICK 2 HASH [0-9a-fA-F]+[ \t\r]*$",
            f"rollback migwork compute TICK 2 (node-a pid={pid})",
            timeout=90.0,
        )
        reply = self._migrate(node_a, pid, fail_before_commit=True)
        if reply.get("code") == 0:
            raise MigError(f"[node-a] --fail-before-commit exited 0: {reply!r}")
        if "ROLLBACK-INJECTED" not in reply.get("stderr", ""):
            raise MigError(
                f"[node-a] --fail-before-commit stderr lacks ROLLBACK-INJECTED: {reply!r}"
            )
        self._wait_serial(
            node_a,
            a_mark,
            r"^MIGWORK-COMPUTE-PASS\b",
            f"rolled-back source completion on node-a pid={pid}",
            timeout=120.0,
        )
        self._wait_proc(node_a, pid, False, timeout=15.0, label="rollback source exit")
        final = self._wait_pid_count(node_b, baseline, timeout=20.0)
        print(
            f"== [8/9] live rollback: pid {pid} ROLLBACK-INJECTED; "
            f"node-a MIGWORK-COMPUTE-PASS; node-b pids {baseline}->{len(final)} (0 leaked)"
        )

    def check_security_fail_closed(self):
        node_b = self.nodes[1]
        b = self.bin
        baseline = len(self._list_pids(node_b))
        script = "\n".join(
            [
                f"cid=`{{{b}/cat /proc/migclone}}",
                "echo CID-$cid",
                f"if({b}/test -e /proc/$cid/status)",
                "\techo CID-EXISTS",
                "if not",
                "\techo CID-MISSING",
                f"if({b}/echo 'R9PSNAP1' > /proc/$cid/snap >[2]/tmp/mig.snap.err)",
                "\techo SNAP-ACCEPTED",
                "if not",
                "\techo SNAP-REJECTED",
                "echo SNAP-ERR-START",
                f"{b}/cat /tmp/mig.snap.err",
                "echo SNAP-ERR-END",
                f"if({b}/echo reap > /proc/$cid/ctl >[2]/tmp/mig.reap.err)",
                "\techo REAP-OK",
                "if not",
                "\techo REAP-FAIL",
                f"if({b}/test -e /proc/$cid/status)",
                "\techo CID-ALIVE",
                "if not",
                "\techo CID-GONE",
                "echo SEC-DONE",
            ]
        )
        reply = node_b.cc.exec(script, timeout=90.0)
        out = reply.get("stdout", "")
        if reply.get("code") != 0 or "SEC-DONE" not in out:
            raise MigError(f"[node-b] security fail-closed script failed: {reply!r}")
        match = re.search(r"^CID-(\d+)[ \t\r]*$", out, re.M)
        if match is None:
            raise MigError(f"[node-b] /proc/migclone returned no pid: {reply!r}")
        cid = int(match.group(1))
        if "CID-EXISTS" not in out or "CID-MISSING" in out:
            raise MigError(f"[node-b] migclone container {cid} missing: {reply!r}")
        if "SNAP-REJECTED" not in out or "SNAP-ACCEPTED" in out:
            raise MigError(f"[node-b] corrupt/legacy R9PSNAP1 was not refused: {reply!r}")
        err = re.search(r"SNAP-ERR-START(.*?)SNAP-ERR-END", out, re.S)
        if err is None or not err.group(1).strip():
            raise MigError(
                f"[node-b] corrupt/legacy R9PSNAP1 refusal had no error text: {reply!r}"
            )
        if "REAP-OK" not in out or "REAP-FAIL" in out:
            raise MigError(f"[node-b] reap ctl failed for cid={cid}: {reply!r}")
        if "CID-GONE" not in out or "CID-ALIVE" in out:
            raise MigError(f"[node-b] cid={cid} still present after reap: {reply!r}")
        self._wait_proc(node_b, cid, False, timeout=10.0, label="reaped container")
        final = self._wait_pid_count(node_b, baseline, timeout=20.0)
        print(
            f"== [9/9] security fail-closed: private+noswap retained; "
            f"/proc/migclone cid={cid} corrupt/legacy R9PSNAP1 -> error; reap ok; "
            f"node-b pids {baseline}->{len(final)} (0 leaked)"
        )

    def run(self):
        try:
            self.start()
            boot_deadline = min(self.overall_deadline, time.monotonic() + self.args.boot_timeout)
            for node in self.nodes:
                ready = node.wait_ready(boot_deadline)
                print(f"== {node.name} r9-cc ready: {ready}")
            self.check_ping()
            self.check_proc_mig()
            self.check_migd()
            self.check_live_compute_migration()
            self.check_live_threads_migration()
            self.check_live_nsfd_migration()
            self.check_live_rollback()
            self.check_security_fail_closed()
            print("MIG-TWO-VM PASS")
            return 0
        except MigError as exc:
            print(f"mig-orchestrator: FAIL: {exc}", file=sys.stderr)
            self._tail_diagnostics()
            return 1
        finally:
            self.stop()




CERTIFIED_REQUIRED_STATE = ("streams", "leases", "quota_bytes", "replay_hwm")
CERTIFIED_REQUIRED_REFUSALS = (
    "unticketed",
    "stale",
    "wrong-node",
    "wrong-incarnation",
    "wrong-principal",
    "wrong-export",
    "wrong-session",
    "wrong-version",
    "wrong-fingerprint",
    "wrong-high-water",
    "revoked",
    "active",
    "ambiguous",
    "already-terminal",
)


def certified_gate_assert(evidence):
    """Return the named failure for one live-certified evidence mutation."""
    if not evidence.get("ticketed"):
        raise MigError("certified gate: unticketed_commit")
    if evidence.get("fence_order") != "before_destination_effect":
        raise MigError("certified gate: destination_effect_before_source_fence")
    state = evidence.get("production_state", {})
    for field in CERTIFIED_REQUIRED_STATE:
        if not state.get(field):
            raise MigError(f"certified gate: missing_required_production_state ({field})")
    refusals = set(evidence.get("refusals", ()))
    for refusal in CERTIFIED_REQUIRED_REFUSALS:
        if refusal not in refusals:
            raise MigError(f"certified gate: missing_authorization_refusal ({refusal})")
    if evidence.get("used_fids_before") != evidence.get("used_fids_after"):
        delta = int(evidence.get("used_fids_after", 0)) - int(evidence.get("used_fids_before", 0))
        name = "used_fid_count_drops" if delta < 0 else "used_fid_count_doubles"
        raise MigError(f"certified gate: {name}")
    if evidence.get("unrelated_revokes", 0) != 0:
        raise MigError("certified gate: unrelated_lease_revoke")
    if evidence.get("lease_generation_before") != evidence.get("lease_generation_after"):
        raise MigError("certified gate: lease_generation_changed")
    if evidence.get("session_version_advances") != 1:
        raise MigError("certified gate: duplicate_commit_advances_version_twice")
    if evidence.get("abort_after_commit_thawed"):
        raise MigError("certified gate: abort_after_commit_thaws")
    if evidence.get("transport_label") != "certified":
        raise MigError("certified gate: classic_transport_reported_as_certified")
    if evidence.get("source_reaped") is not True:
        raise MigError("certified gate: source_reaped_false_reported_success")
    if evidence.get("post_commit_rollback"):
        raise MigError("certified gate: post_commit_failure_rolls_back")
    return "certified gate: ok"


def certified_baseline():
    return {
        "ticketed": True,
        "fence_order": "before_destination_effect",
        "production_state": {
            "streams": 1,
            "leases": 2,
            "quota_bytes": 4160,
            "quota_ops": 11,
            "replay_hwm": 6,
        },
        "refusals": list(CERTIFIED_REQUIRED_REFUSALS),
        "used_fids_before": 3,
        "used_fids_after": 3,
        "unrelated_revokes": 0,
        "lease_generation_before": [11, 11],
        "lease_generation_after": [11, 11],
        "session_version_advances": 1,
        "abort_after_commit_thawed": False,
        "transport_label": "certified",
        "source_reaped": True,
        "post_commit_rollback": False,
    }


def selftest_certified():
    baseline = certified_baseline()
    outcome = certified_gate_assert(baseline)
    if outcome != "certified gate: ok":
        print(f"mig-orchestrator: FAIL: certified baseline: {outcome}", file=sys.stderr)
        return 1

    def mutate_unticketed(e):
        e["ticketed"] = False

    def mutate_fence(e):
        e["fence_order"] = "destination_before_source_fence"

    def mutate_state(e):
        e["production_state"]["streams"] = 0

    def mutate_drop(e):
        e["used_fids_after"] = 2

    def mutate_double(e):
        e["used_fids_after"] = 6

    def mutate_revoke(e):
        e["unrelated_revokes"] = 1

    def mutate_version(e):
        e["session_version_advances"] = 2

    def mutate_abort(e):
        e["abort_after_commit_thawed"] = True

    def mutate_classic(e):
        e["transport_label"] = "classic"

    def mutate_reaped(e):
        e["source_reaped"] = False

    mutations = [
        ("unticketed_commit", mutate_unticketed),
        ("destination_effect_before_source_fence", mutate_fence),
        ("missing_required_production_state", mutate_state),
        ("used_fid_count_drops", mutate_drop),
        ("used_fid_count_doubles", mutate_double),
        ("unrelated_lease_revoke", mutate_revoke),
        ("duplicate_commit_advances_version_twice", mutate_version),
        ("abort_after_commit_thaws", mutate_abort),
        ("classic_transport_reported_as_certified", mutate_classic),
        ("source_reaped_false_reported_success", mutate_reaped),
    ]
    failures = []
    for name, mutate in mutations:
        case = json.loads(json.dumps(baseline))
        mutate(case)
        try:
            outcome = certified_gate_assert(case)
        except MigError as exc:
            message = str(exc)
            if name not in message:
                failures.append(f"{name}: wrong named failure {message!r}")
            else:
                print(f"certified-selftest: {name} -> {message}")
            continue
        failures.append(f"{name}: mutation was accepted ({outcome})")
    if failures:
        for failure in failures:
            print(f"mig-orchestrator: FAIL: certified selftest: {failure}", file=sys.stderr)
        return 1
    print(f"MIG-SELFTEST-CERTIFIED PASS mutations={len(mutations)}")
    return 0


def default_mac(index):
    return "52:54:00:09:01:0" + str(index + 1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=("aarch64", "x86_64"), default="aarch64")
    parser.add_argument(
        "--qemu",
        default=None,
        help="QEMU binary (default: qemu-system-aarch64 or qemu-system-x86_64)",
    )
    parser.add_argument("--kernel", default=None)
    parser.add_argument("--initrd", default=None)
    parser.add_argument("--dtb", default=None)
    parser.add_argument("--iso", default=None, help="q35 boot ISO (x86_64 only)")
    parser.add_argument("--work-dir", default=tempfile.mkdtemp(prefix="r9-mig-"))
    parser.add_argument("--sock-dir", default=None, help="short directory for UNIX sockets")
    parser.add_argument("--venue", choices=("stream", "vde"), default="stream")
    parser.add_argument("--vde-switch", default="vde_switch")
    parser.add_argument("--machine", default=None)
    parser.add_argument("--cpu", default=None)
    parser.add_argument("--accel", default="tcg")
    parser.add_argument("--smp", type=int, default=2)
    parser.add_argument("--memory", default="1024M")
    parser.add_argument("--run-tag", default=f"r9-mig-{os.getpid()}-{int(time.time())}")
    parser.add_argument("--node-a-ip", default="169.254.9.1")
    parser.add_argument("--node-b-ip", default="169.254.9.2")
    parser.add_argument("--mac", nargs=2, default=[default_mac(0), default_mac(1)])
    parser.add_argument("--timeout", type=float, default=600.0)
    parser.add_argument("--boot-timeout", type=float, default=300.0)
    parser.add_argument("--selftest-certified", action="store_true")
    args = parser.parse_args()
    if args.selftest_certified:
        sys.exit(selftest_certified())

    if args.arch == "aarch64":
        defaults = {
            "qemu": "qemu-system-aarch64",
            "machine": "virt,gic-version=3",
            "cpu": "cortex-a72",
        }
    else:
        defaults = {
            "qemu": "qemu-system-x86_64",
            "machine": "q35",
            "cpu": "qemu64",
        }
    for name, value in defaults.items():
        if getattr(args, name) is None:
            setattr(args, name, value)
    if args.arch == "aarch64":
        for name in ("kernel", "initrd", "dtb"):
            if getattr(args, name) is None:
                parser.error(f"--{name} is required for --arch aarch64")
    elif args.iso is None:
        parser.error("--iso is required for --arch x86_64")

    def _term(signum, _frame):
        raise SystemExit(128 + signum)

    signal.signal(signal.SIGTERM, _term)
    signal.signal(signal.SIGINT, _term)
    sys.exit(Orchestrator(args).run())


if __name__ == "__main__":
    main()
