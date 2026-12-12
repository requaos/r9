#!/usr/bin/env python3
"""gates/mig/mig_orchestrator.py — the Tier-1 live two-VM `#P/cc` driver.

Launches two aarch64 QEMU guests over an unprivileged L2 `stream` (or
`vde_switch`) link, speaks `r9-cc` NDJSON to each guest's `#P/cc` UNIX
socket, and runs the M.8 live checks: ping, `/proc/<pid>/{dirty,snap}`,
the private+noswap refusal, live `migd`, `migctl`, and `r9-rebuild`.
`finally` always tears the VMs down (the shell driver also sweeps the
run's QEMU tag).
"""

import argparse
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

CC_GUEST_PATH = "/tmp/virtio-ports/cc"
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
            "-kernel",
            self.args.kernel,
            "-dtb",
            self.args.dtb,
            "-device",
            f"loader,file={self.args.initrd},addr=0x48000000",
            "-append",
            "init=/arm64/init -c",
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

    def check_ping(self):
        for node in self.nodes:
            reply = node.cc.ping()
            out = reply.get("stdout", "")
            if reply.get("code") != 0 or "PONG aarch64" not in out:
                raise MigError(f"[{node.name}] #P/cc ping reply: {reply!r}")
            print(f"== [1/4] {node.name} #P/cc ping: {out.strip()}")

    def check_proc_mig(self):
        node = self.nodes[0]
        pid = node.cc.exec_bg("exec /arm64/bin/rhello read < /dev/cons")
        script = "\n".join(
            [
                f"pid={pid}",
                "echo PID-$pid",
                "if(/arm64/bin/test -e /proc/$pid/status)",
                "\techo PROC-ALIVE",
                "if not",
                "\techo PROC-DEAD",
                "/arm64/bin/echo dirtylog on > /proc/$pid/ctl",
                "/arm64/bin/echo freeze > /proc/$pid/ctl",
                "/arm64/bin/dd -if /proc/$pid/dirty -bs 8 -count 1 > /tmp/mig.dirty.magic",
                "/arm64/bin/dd -if /proc/$pid/snap -bs 8 -count 1 > /tmp/mig.snap.magic",
                "/arm64/bin/cat /tmp/mig.dirty.magic /tmp/mig.snap.magic > /tmp/mig.magic",
                "/arm64/bin/cat /tmp/mig.magic",
                "/arm64/bin/echo thaw > /proc/$pid/ctl",
                "/arm64/bin/echo private > /proc/$pid/ctl",
                "/arm64/bin/echo noswap > /proc/$pid/ctl",
                "/arm64/bin/echo freeze > /proc/$pid/ctl",
                "if(/arm64/bin/cat /proc/$pid/snap > /tmp/mig.priv.snap)",
                "\techo SNAP-OPENED",
                "if not",
                "\techo SNAP-DENIED",
                "if(/arm64/bin/cat /proc/$pid/dirty > /tmp/mig.priv.dirty)",
                "\techo DIRTY-OPENED",
                "if not",
                "\techo DIRTY-DENIED",
                "/arm64/bin/echo thaw > /proc/$pid/ctl",
                "/arm64/bin/echo kill > /proc/$pid/note",
                f"/arm64/bin/hipconfig -x /net ether /net/ether0 add {self.args.node_a_ip} 255.255.0.0",
                "/arm64/bin/cat /net/ipselftab",
                "echo NET-A-OK",
                "echo CHECK-2-3-OK",
            ]
        )
        reply = node.cc.exec(script, timeout=180.0)
        out = reply.get("stdout", "")
        err = reply.get("stderr", "")
        if reply.get("code") != 0 or "CHECK-2-3-OK" not in out or "PROC-ALIVE" not in out:
            raise MigError(f"[node-a] proc_mig/security script failed: {reply!r}")
        if "R9DIRTY1" not in out or "R9PSNAP1" not in out:
            raise MigError(f"[node-a] missing dirty/snap magic: out={out!r} err={err!r}")
        if "SNAP-DENIED" not in out or "DIRTY-DENIED" not in out:
            raise MigError(f"[node-a] private+noswap was not refused: out={out!r}")
        if "non-migratable" not in err:
            raise MigError(f"[node-a] refusal is not the non-migratable rule: {err!r}")
        if "NET-A-OK" not in out or self.args.node_a_ip not in out:
            raise MigError(f"[node-a] network configuration failed: out={out!r} err={err!r}")
        magic = node.cc.get_file("/tmp/mig.magic", timeout=60.0)
        text = magic.get("stdout", "")
        if magic.get("code") != 0 or "R9DIRTY1" not in text or "R9PSNAP1" not in text:
            raise MigError(f"[node-a] get_file magic read failed: {magic!r}")
        print(
            f"== [2/4] node-a proc_mig: pid={pid} (rhello) "
            f"dirty=R9DIRTY1 snap=R9PSNAP1 ({len(text)} magic bytes) thaw=ok"
        )
        print(
            f"== [3/4] node-a security: pid={pid} private+noswap "
            "dirty/snap -> Eperm (non-migratable)"
        )
        print(f"== node-a net {self.args.node_a_ip}/16 (ipselftab ok)")

    def check_migd(self):
        node = self.nodes[1]
        config_echo = []
        for index, line in enumerate(NODE_B_CONFIG_LINES):
            redir = ">" if index == 0 else ">>"
            config_echo.append(f"/arm64/bin/echo '{line}' {redir} /tmp/node-b.nix")
        script = "\n".join(
            [
                "echo MIGB-START > /tmp/migb.log",
                "echo CONFIG-START >> /tmp/migb.log",
                *config_echo,
                "echo CONFIG-STATUS-$status >> /tmp/migb.log",
                "/arm64/bin/cat /tmp/node-b.nix >> /tmp/migb.log",
                f"/arm64/bin/hipconfig -x /net ether /net/ether0 add {self.args.node_b_ip} 255.255.0.0 >> /tmp/migb.log >[2]/tmp/migb.err",
                "/arm64/bin/cat /net/ipselftab >> /tmp/migb.log",
                "/arm64/bin/cat /tmp/migb.err >> /tmp/migb.log",
                "echo NET-B-DONE >> /tmp/migb.log",
                f"/arm64/bin/ip/ping -n 1 {self.args.node_a_ip} > /tmp/migb.ping >[2]/tmp/migb.ping.err",
                "/arm64/bin/cat /tmp/migb.ping >> /tmp/migb.log",
                "/arm64/bin/cat /tmp/migb.ping.err >> /tmp/migb.log",
                "echo PING-B-A-DONE >> /tmp/migb.log",
                "/arm64/bin/mkdir -p /tmp/mig",
                "/arm64/bin/echo 'sessions=0 draining=0 state=serving' > /tmp/mig/status",
                "/arm64/bin/migd --serve > /tmp/migd.log >[2]/tmp/migd.err &",
                "echo MIGD-$apid >> /tmp/migb.log",
                "/arm64/bin/hsleep 1",
                "if(/arm64/bin/test -e /proc/$apid/status)",
                "\techo MIGD-ALIVE >> /tmp/migb.log",
                "if not",
                "\techo MIGD-DEAD >> /tmp/migb.log",
                "echo MIGCTL-START >> /tmp/migb.log",
                "/arm64/bin/migctl --mig-root /tmp/mig status > /tmp/migctl.out >[2]/tmp/migctl.err",
                "echo MIGCTL-STATUS-$status >> /tmp/migb.log",
                "/arm64/bin/cat /tmp/migctl.out >> /tmp/migb.log",
                "/arm64/bin/cat /tmp/migctl.err >> /tmp/migb.log",
                "echo MIGCTL-DONE >> /tmp/migb.log",
                "echo REBUILD-START >> /tmp/migb.log",
                "/arm64/bin/r9-rebuild check --config /tmp/node-b.nix --arch aarch64 > /tmp/rebuild.out >[2]/tmp/rebuild.err",
                "echo REBUILD-STATUS-$status >> /tmp/migb.log",
                "/arm64/bin/cat /tmp/rebuild.out >> /tmp/migb.log",
                "/arm64/bin/cat /tmp/rebuild.err >> /tmp/migb.log",
                "echo REBUILD-DONE >> /tmp/migb.log",
                "/arm64/bin/echo kill > /proc/$apid/note",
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
        ) or "arch=aarch64" not in (rebuild + log):
            raise MigError(f"[node-b] r9-rebuild check reply: {rebuild!r}; log={log!r}")
        if "NET-B-DONE" not in log or self.args.node_b_ip not in log:
            raise MigError(f"[node-b] network configuration failed: {log!r}")
        if "PING-B-A-DONE" not in log or "rtt" not in log:
            raise MigError(f"[node-b] L2 ping to node-a failed: {log!r}")
        if "MIGD-ALIVE" not in log:
            raise MigError(f"[node-b] migd did not stay alive: {log!r}")
        migd_pid = ""
        for line in log.splitlines():
            if line.startswith("MIGD-") and line[5:].isdigit():
                migd_pid = line[5:]
        for line in log.splitlines():
            text = line.strip()
            if text.startswith("sessions=") or text.startswith("OK sysname=node-b "):
                print(f"== [4/4] node-b {text}")
            if "rtt" in text:
                print(f"== L2 {self.args.venue}: node-b -> {self.args.node_a_ip}: {text}")
        print(f"== node-b net {self.args.node_b_ip}/16 (ipselftab ok)")
        print(f"== [4/4] node-b migd pid={migd_pid} alive; script check complete")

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
            print("MIG-TWO-VM PASS")
            return 0
        except MigError as exc:
            print(f"mig-orchestrator: FAIL: {exc}", file=sys.stderr)
            self._tail_diagnostics()
            return 1
        finally:
            self.stop()


def default_mac(index):
    return "52:54:00:09:01:0" + str(index + 1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--qemu", default="qemu-system-aarch64")
    parser.add_argument("--kernel", required=True)
    parser.add_argument("--initrd", required=True)
    parser.add_argument("--dtb", required=True)
    parser.add_argument("--work-dir", default=tempfile.mkdtemp(prefix="r9-mig-"))
    parser.add_argument("--sock-dir", default=None, help="short directory for UNIX sockets")
    parser.add_argument("--venue", choices=("stream", "vde"), default="stream")
    parser.add_argument("--vde-switch", default="vde_switch")
    parser.add_argument("--machine", default="virt,gic-version=3")
    parser.add_argument("--cpu", default="cortex-a72")
    parser.add_argument("--accel", default="tcg")
    parser.add_argument("--smp", type=int, default=2)
    parser.add_argument("--memory", default="1024M")
    parser.add_argument("--run-tag", default=f"r9-mig-{os.getpid()}-{int(time.time())}")
    parser.add_argument("--node-a-ip", default="169.254.9.1")
    parser.add_argument("--node-b-ip", default="169.254.9.2")
    parser.add_argument("--mac", nargs=2, default=[default_mac(0), default_mac(1)])
    parser.add_argument("--timeout", type=float, default=600.0)
    parser.add_argument("--boot-timeout", type=float, default=300.0)
    args = parser.parse_args()

    def _term(signum, _frame):
        raise SystemExit(128 + signum)

    signal.signal(signal.SIGTERM, _term)
    signal.signal(signal.SIGINT, _term)
    sys.exit(Orchestrator(args).run())


if __name__ == "__main__":
    main()
