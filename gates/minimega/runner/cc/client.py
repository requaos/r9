"""Native minimega vm cc host control client.

Commands are posted through the native minimega `cc` CLI and responses are
correlated by a unique per-command prefix, read from the native minimega
response store. No private NDJSON/MMCC transport is used here.
"""

from __future__ import annotations

import base64
import os
import re
import shlex
import stat
import tempfile
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from ..evidence import AttemptEvidence
from ..venue import Venue, minicli_join


class CcError(RuntimeError):
    def __init__(self, name: str, detail: str = ""):
        self.name = name
        self.detail = detail
        super().__init__(f"{name}: {detail}" if detail else name)


@dataclass
class ProcessEntry:
    name: str
    uuid: str
    pid: int
    command: str


@dataclass
class CcResult:
    node: str
    command_id: int | None
    prefix: str
    argv: list[str] = field(default_factory=list)
    background: bool = False
    stdout: bytes = b""
    stderr: bytes = b""
    exit_code: int | None = None
    timed_out: bool = False
    cancelled: bool = False
    response_dir: str = ""
    evidence: str = ""
    files_send: list[str] = field(default_factory=list)
    files_recv: list[str] = field(default_factory=list)

    @property
    def stdout_text(self) -> str:
        return self.stdout.decode("utf-8", "replace")

    @property
    def stderr_text(self) -> str:
        return self.stderr.decode("utf-8", "replace")


@dataclass
class BackgroundHandle:
    node: str
    command_id: int
    prefix: str
    argv: list[str]
    pid: int | None = None
    evidence: str = ""


def _table_rows(text: str) -> tuple[list[str], list[list[str]]]:
    header: list[str] = []
    rows: list[list[str]] = []
    for raw in text.splitlines():
        line = raw.rstrip()
        if "|" not in line:
            continue
        cells = [cell.strip() for cell in line.split("|")]
        if not header:
            if any(cell.lower() in ("id", "name", "uuid") for cell in cells):
                header = [cell.lower() for cell in cells]
            continue
        if len(cells) < len(header):
            cells += [""] * (len(header) - len(cells))
        rows.append(cells[: len(header)])
    return header, rows


def parse_vm_table(text: str) -> dict[str, dict[str, str]]:
    header, rows = _table_rows(text)
    if "name" not in header or "uuid" not in header:
        return {}
    name_i = header.index("name")
    uuid_i = header.index("uuid")
    state_i = header.index("state") if "state" in header else None
    active_i = header.index("cc_active") if "cc_active" in header else None
    result: dict[str, dict[str, str]] = {}
    for row in rows:
        name = row[name_i]
        if not name:
            continue
        result[name] = {
            "uuid": row[uuid_i],
            "state": row[state_i] if state_i is not None else "",
            "cc_active": row[active_i] if active_i is not None else "",
        }
    return result


def parse_command_table(text: str) -> list[dict[str, str]]:
    header, rows = _table_rows(text)
    if not header or "id" not in header:
        return []
    out: list[dict[str, str]] = []
    for row in rows:
        entry = {header[i]: row[i] for i in range(len(header))}
        if not entry.get("id", "").isdigit():
            continue
        out.append(entry)
    return out


def parse_client_table(text: str) -> list[dict[str, str]]:
    header, rows = _table_rows(text)
    if not header or "uuid" not in header:
        return []
    return [{header[i]: row[i] for i in range(len(header))} for row in rows]


def parse_process_table(text: str) -> list[ProcessEntry]:
    header, rows = _table_rows(text)
    if not header or "pid" not in header:
        return []
    name_i = header.index("name") if "name" in header else 0
    uuid_i = header.index("uuid") if "uuid" in header else 1
    pid_i = header.index("pid")
    cmd_i = header.index("command") if "command" in header else len(header) - 1
    out: list[ProcessEntry] = []
    for row in rows:
        if not row[pid_i].isdigit():
            continue
        out.append(ProcessEntry(row[name_i], row[uuid_i], int(row[pid_i]), row[cmd_i]))
    return out


class CcClient:
    def __init__(self, venue: Venue, namespace: str, evidence: AttemptEvidence | None = None):
        self.venue = venue
        self.namespace = namespace
        self.evidence = evidence
        self._lock = threading.Lock()
        self._seq = 0
        self.uuids: dict[str, str] = {}
        self.files_root = "/tmp/minimega/files"

    def _log(self, message: str) -> None:
        if self.evidence is not None:
            self.evidence.log(f"cc: {message}")

    def _next_prefix(self, node: str) -> str:
        self._seq += 1
        token = re.sub(r"[^A-Za-z0-9._-]", "-", node)
        return f"mm-{token}-{self._seq:04d}"

    def refresh_vms(self) -> dict[str, dict[str, str]]:
        text = self.venue.minimega_text(
            [".columns", "name,uuid,state,cc_active", "vm", "info"],
            namespace=self.namespace,
            timeout=60,
        )
        table = parse_vm_table(text)
        if not table:
            full = self.venue.minimega_text(["vm", "info"], namespace=self.namespace, timeout=60)
            table = parse_vm_table(full)
        for name, info in table.items():
            if info.get("uuid"):
                self.uuids[name] = info["uuid"]
        return table

    def wait_ready(self, nodes: list[str], timeout: float = 240.0) -> dict[str, str]:
        deadline = time.monotonic() + timeout
        last = ""
        while time.monotonic() < deadline:
            table = self.refresh_vms()
            clients = parse_client_table(
                self.venue.minimega_text(["cc", "clients"], namespace=self.namespace, timeout=60)
            )
            client_uuids = {row.get("uuid", "") for row in clients}
            missing_vm: list[str] = []
            missing_cc: list[str] = []
            for node in nodes:
                info = table.get(node)
                if not info or not info.get("uuid"):
                    missing_vm.append(node)
                    continue
                if info.get("state") not in ("RUNNING", "PAUSED", "QUIESCENT"):
                    missing_vm.append(f"{node}:{info.get('state')}")
                if info["uuid"] not in client_uuids:
                    missing_cc.append(node)
            if not missing_vm and not missing_cc:
                return {node: table[node]["uuid"] for node in nodes}
            last = f"vm={missing_vm} cc={missing_cc} clients={len(clients)}"
            time.sleep(0.5)
        raise CcError("cc_ready_timeout", f"{self.namespace}: {last}")

    def _target(self, node: str) -> str:
        if node not in self.uuids:
            self.refresh_vms()
        if node not in self.uuids:
            raise CcError("unknown_node", f"{self.namespace}: {node}")
        return self.uuids[node]

    def _set_filter_prefix(self, node: str, prefix: str) -> None:
        uuid = self._target(node)
        self.venue.minimega_cmd(["cc", "filter", f"uuid={uuid}"], namespace=self.namespace, timeout=60)
        self.venue.minimega_cmd(["cc", "prefix", prefix], namespace=self.namespace, timeout=60)

    def commands(self) -> list[dict[str, str]]:
        text = self.venue.minimega_text(["cc", "commands"], namespace=self.namespace, timeout=60)
        return parse_command_table(text)

    def find_command(self, prefix: str) -> dict[str, str] | None:
        matches = [row for row in self.commands() if row.get("prefix") == prefix]
        if not matches:
            return None
        return matches[-1]

    def _post_command(self, node: str, tokens: list[str]) -> tuple[int, str]:
        prefix = self._next_prefix(node)
        with self._lock:
            self._set_filter_prefix(node, prefix)
            proc = self.venue.minimega_cmd(tokens, namespace=self.namespace, timeout=60, check=False)
            if proc.returncode != 0:
                raise CcError("cc_cli_failed", f"{' '.join(tokens[:4])}: {(proc.stderr or proc.stdout).strip()}")
            row = self.find_command(prefix)
            if row is None:
                # command list is sorted by ID and should be immediately visible
                for _ in range(10):
                    time.sleep(0.05)
                    row = self.find_command(prefix)
                    if row is not None:
                        break
            if row is None:
                raise CcError("cc_command_not_found", prefix)
            return int(row["id"]), prefix

    def _response_dir(self, command_id: int, node: str) -> str:
        uuid = self._target(node)
        return f"{self.files_root}/{self.namespace}/miniccc_responses/{command_id}/{uuid}"

    def _read_remote(self, path: str) -> bytes | None:
        script = (
            f"if sudo test -f {shlex.quote(path)}; then "
            f"sudo base64 -w0 {shlex.quote(path)}; else exit 3; fi"
        )
        proc = self.venue.shell(script, timeout=120, check=False)
        if proc.returncode == 3:
            return None
        if proc.returncode != 0:
            raise CcError("cc_response_read_failed", f"{path}: {(proc.stderr or proc.stdout).strip()[:300]}")
        raw = proc.stdout.strip()
        if not raw:
            return b""
        return base64.b64decode(raw)

    def _wait_checked_in(self, prefix: str, command_id: int, node: str, deadline: float) -> dict[str, str]:
        while True:
            row = self.find_command(prefix)
            if row is not None and row.get("responses", "0").isdigit() and int(row["responses"]) > 0:
                return row
            if time.monotonic() >= deadline:
                raise CcError("cc_response_timeout", f"{node} cmd={command_id} prefix={prefix}")
            time.sleep(0.05)

    def _save_response(self, node: str, command_id: int, result: CcResult) -> str:
        if self.evidence is None:
            return ""
        base = f"cc-responses/{re.sub(r'[^A-Za-z0-9._-]', '-', node)}"
        metadata = {
            "node": node,
            "commandId": command_id,
            "prefix": result.prefix,
            "argv": result.argv,
            "background": result.background,
            "exitCode": result.exit_code,
            "timedOut": result.timed_out,
            "cancelled": result.cancelled,
            "responseDir": result.response_dir,
            "filesSend": result.files_send,
            "filesRecv": result.files_recv,
        }
        self.evidence.write_json(f"{base}/cmd-{command_id}.json", metadata)
        for suffix, data in (("stdout", result.stdout), ("stderr", result.stderr)):
            if data:
                with tempfile.NamedTemporaryFile(delete=False) as handle:
                    handle.write(data)
                    tmp = handle.name
                try:
                    self.evidence.copy_file(Path(tmp), f"{base}/cmd-{command_id}.{suffix}")
                finally:
                    os.unlink(tmp)
        return f"{base}/cmd-{command_id}.json"

    def _delete_command(self, command_id: int) -> None:
        try:
            self.venue.minimega_cmd(
                ["cc", "delete", "command", str(command_id)],
                namespace=self.namespace,
                timeout=30,
                check=False,
            )
        except Exception:  # noqa: BLE001 - best-effort active-command cleanup
            pass

    def _collect_foreground(
        self,
        node: str,
        command_id: int,
        prefix: str,
        argv: list[str],
        deadline: float,
        *,
        files_send: list[str] | None = None,
        files_recv: list[str] | None = None,
        recorded_timeout: float | None = None,
        cancel_on_timeout: bool = True,
    ) -> CcResult:
        result = CcResult(
            node=node,
            command_id=command_id,
            prefix=prefix,
            argv=argv,
            files_send=list(files_send or []),
            files_recv=list(files_recv or []),
            response_dir=self._response_dir(command_id, node),
        )
        try:
            self._wait_checked_in(prefix, command_id, node, deadline)
        except CcError as exc:
            if exc.name != "cc_response_timeout":
                raise
            result.timed_out = True
            if not cancel_on_timeout:
                result.stderr = b"cc runner timed out waiting for control response\n"
                result.exit_code = -1
                result.evidence = self._save_response(node, command_id, result)
                self._delete_command(command_id)
                self._log(f"{node} cmd={command_id} timeout argv={argv[:2]}")
                return result
            self.cancel_node(node)
            try:
                self._wait_checked_in(prefix, command_id, node, time.monotonic() + 10.0)
            except CcError:
                result.cancelled = True
                result.stderr = b"cc runner timed out waiting for response after cancel\n"
                result.exit_code = -1
                result.evidence = self._save_response(node, command_id, result)
                self._delete_command(command_id)
                self._log(f"{node} cmd={command_id} cancelled argv={argv[:2]}")
                return result
        out = self._read_remote(f"{result.response_dir}/stdout")
        err = self._read_remote(f"{result.response_dir}/stderr")
        code = self._read_remote(f"{result.response_dir}/exitcode")
        result.stdout = out or b""
        result.stderr = err or b""
        if code is not None:
            try:
                result.exit_code = int(code.decode("ascii").strip())
            except ValueError:
                result.exit_code = None
        if recorded_timeout is not None and b"timed out after" in result.stderr:
            result.timed_out = True
        if result.exit_code is not None and result.exit_code == -1 and b"timed out after" in result.stderr:
            result.timed_out = True
        result.evidence = self._save_response(node, command_id, result)
        self._delete_command(command_id)
        self._log(f"{node} cmd={command_id} exit={result.exit_code} argv={argv[:2]}")
        return result

    def exec(
        self,
        node: str,
        argv: list[str],
        *,
        timeout: float | None = None,
        files_send: list[str] | None = None,
        files_recv: list[str] | None = None,
    ) -> CcResult:
        if not argv:
            raise CcError("empty_command", "argv must be nonempty")
        staged_send: list[str] = []
        for local in files_send or []:
            path = Path(local)
            guest_rel = path.name
            self.stage_file(node, path, guest_rel, mode=stat.S_IMODE(path.stat().st_mode))
            staged_send.append(guest_rel)
        tokens = ["cc", "exec"]
        if timeout is not None:
            tokens.append(f"timeout={max(1, int(timeout))}s")
        tokens += list(argv)
        command_id, prefix = self._post_command(node, tokens)
        deadline = time.monotonic() + (timeout + 15.0 if timeout is not None else 600.0)
        result = self._collect_foreground(
            node,
            command_id,
            prefix,
            list(argv),
            deadline,
            files_send=staged_send,
            files_recv=list(files_recv or []),
            recorded_timeout=timeout,
        )
        for guest_path in files_recv or []:
            self._collect_received(node, command_id, guest_path, result)
        return result

    def background(self, node: str, argv: list[str], *, files_send: list[str] | None = None) -> BackgroundHandle:
        if not argv:
            raise CcError("empty_command", "argv must be nonempty")
        for local in files_send or []:
            path = Path(local)
            self.stage_file(node, path, path.name, mode=stat.S_IMODE(path.stat().st_mode))
        tokens = ["cc", "background", *argv]
        command_id, prefix = self._post_command(node, tokens)
        # The command handler returns immediately after spawning; wait for its
        # check-in and poll the process table for the PID.
        deadline = time.monotonic() + 10.0
        try:
            self._wait_checked_in(prefix, command_id, node, deadline)
        except CcError:
            pass
        handle = BackgroundHandle(node=node, command_id=command_id, prefix=prefix, argv=list(argv))
        for _ in range(20):
            entries = self.process_list(node)
            matches = [entry for entry in entries if entry.command == " ".join(argv)]
            if not matches:
                matches = [
                    entry
                    for entry in entries
                    if entry.command.endswith(" ".join(argv)) or " ".join(argv) in entry.command
                ]
            if matches:
                handle.pid = matches[-1].pid
                break
            time.sleep(0.1)
        if self.evidence is not None:
            self.evidence.write_json(
                f"cc-responses/{re.sub(r'[^A-Za-z0-9._-]', '-', node)}/cmd-{command_id}.json",
                {
                    "node": node,
                    "commandId": command_id,
                    "prefix": prefix,
                    "argv": list(argv),
                    "background": True,
                    "pid": handle.pid,
                    "exitCode": None,
                    "timedOut": False,
                    "cancelled": False,
                    "filesSend": [Path(p).name for p in (files_send or [])],
                    "filesRecv": [],
                },
            )
            handle.evidence = f"cc-responses/{node}/cmd-{command_id}.json"
        self._delete_command(command_id)
        self._log(f"{node} background cmd={command_id} pid={handle.pid} argv={argv[:2]}")
        return handle

    def process_list(self, node: str) -> list[ProcessEntry]:
        text = self.venue.minimega_text(["cc", "process", "list", node], namespace=self.namespace, timeout=60)
        return parse_process_table(text)

    def send_control(self, node: str, tokens: list[str], *, timeout: float = 60.0) -> CcResult:
        command_id, prefix = self._post_command(node, ["cc", *tokens])
        return self._collect_foreground(
            node,
            command_id,
            prefix,
            tokens,
            time.monotonic() + timeout,
            cancel_on_timeout=False,
        )

    def kill_pid(self, node: str, pid: int) -> CcResult:
        return self.send_control(node, ["process", "kill", str(pid)])

    def kill_all_named(self, node: str, name: str) -> CcResult:
        return self.send_control(node, ["process", "killall", name])

    def kill_all(self, node: str, *, timeout: float = 60.0) -> CcResult:
        return self.send_control(node, ["process", "kill", "all"], timeout=timeout)

    @staticmethod
    def _wait_unwrapped(deadline: float) -> None:
        if time.monotonic() >= deadline:
            raise CcError("timeout", "deadline")

    def cancel_node(self, node: str) -> CcResult | None:
        try:
            return self.kill_all(node, timeout=15.0)
        except CcError:
            return None

    def stage_file(self, node: str, local: Path, guest_rel: str, *, mode: int | None = None) -> str:
        guest_rel = guest_rel.lstrip("/")
        if not guest_rel or ".." in Path(guest_rel).parts or guest_rel.startswith("-"):
            raise CcError("unsafe_stage_path", guest_rel)
        if mode is None:
            mode = stat.S_IMODE(local.stat().st_mode)
        remote_dir = f"{self.files_root}/{self.namespace}/{str(Path(guest_rel).parent)}"
        remote = f"{self.files_root}/{self.namespace}/{guest_rel}"
        staging_dir = f"{self.venue.workroot}/.staging/{self.namespace}/{str(Path(guest_rel).parent)}"
        staging = f"{self.venue.workroot}/.staging/{self.namespace}/{guest_rel}"
        self.venue.shell(f"mkdir -p {shlex.quote(staging_dir)}", timeout=60)
        self.venue.copy_to(local, staging)
        self.venue.shell(
            f"sudo mkdir -p {shlex.quote(remote_dir)} && "
            f"sudo install -m {mode:04o} {shlex.quote(staging)} {shlex.quote(remote)} && "
            f"rm -f {shlex.quote(staging)}",
            timeout=60,
        )
        result = self.send_control(node, ["send", guest_rel], timeout=60.0)
        if result.exit_code not in (None, 0) or result.stderr:
            raise CcError("cc_stage_failed", f"{node} {guest_rel}: {result.stderr_text.strip()}")
        return f"/tmp/miniccc/files/{guest_rel}"

    def stage_text(self, node: str, content: str | bytes, guest_rel: str, *, mode: int = 0o644) -> str:
        guest_rel = guest_rel.lstrip("/")
        if not guest_rel or ".." in Path(guest_rel).parts:
            raise CcError("unsafe_stage_path", guest_rel)
        data = content.encode("utf-8") if isinstance(content, str) else content
        with tempfile.NamedTemporaryFile(delete=False) as handle:
            handle.write(data)
            tmp = Path(handle.name)
        try:
            tmp.chmod(mode)
            return self.stage_file(node, tmp, guest_rel, mode=mode)
        finally:
            tmp.unlink(missing_ok=True)

    def _collect_received(self, node: str, command_id: int, guest_path: str, result: CcResult) -> list[str]:
        response_dir = self._response_dir(command_id, node)
        listing = self.venue.shell(
            f"sudo find {shlex.quote(response_dir)} -type f 2>/dev/null",
            timeout=60,
            check=False,
        ).stdout
        copied: list[str] = []
        metadata = {"stdout", "stderr", "exitcode"}
        for remote in sorted(line.strip() for line in listing.splitlines() if line.strip()):
            rel = remote[len(response_dir) :].lstrip("/")
            if rel in metadata or rel.startswith(".partial-"):
                continue
            data = self._read_remote(remote)
            if data is None:
                continue
            safe_rel = re.sub(r"[^A-Za-z0-9._/@+-]", "_", rel)
            evidence_rel = f"guest-results/{re.sub(r'[^A-Za-z0-9._-]', '-', node)}/{safe_rel}"
            if self.evidence is not None:
                with tempfile.NamedTemporaryFile(delete=False) as handle:
                    handle.write(data)
                    tmp = handle.name
                try:
                    self.evidence.copy_file(Path(tmp), evidence_rel)
                finally:
                    os.unlink(tmp)
            copied.append(evidence_rel)
        result.files_recv = copied
        return copied

    def recv_file(self, node: str, guest_path: str) -> tuple[int | None, list[str], CcResult]:
        result = self.send_control(node, ["recv", guest_path], timeout=120.0)
        files = self._collect_received(node, result.command_id or 0, guest_path, result)
        return result.exit_code, files, result

    def recv_file_bytes(self, node: str, guest_path: str) -> bytes:
        result = self.send_control(node, ["recv", guest_path], timeout=120.0)
        response_dir = self._response_dir(result.command_id or 0, node)
        listing = self.venue.shell(
            f"sudo find {shlex.quote(response_dir)} -type f 2>/dev/null",
            timeout=60,
            check=False,
        ).stdout
        root_target = "/" + guest_path.lstrip("/")
        candidates = [
            line.strip()
            for line in listing.splitlines()
            if line.strip() and Path(line.strip()).name not in ("stdout", "stderr", "exitcode")
        ]
        chosen = None
        for remote in candidates:
            rel = "/" + remote[len(response_dir) :].lstrip("/")
            if rel == root_target or rel.endswith(root_target):
                chosen = remote
                break
        if chosen is None and candidates:
            chosen = candidates[0]
        if chosen is None:
            raise CcError("cc_recv_missing", f"{node}: {guest_path} produced no file")
        data = self._read_remote(chosen)
        if data is None:
            raise CcError("cc_recv_missing", f"{node}: {chosen} unreadable")
        self._collect_received(node, result.command_id or 0, guest_path, result)
        return data

    def for_node(self, node: str) -> "BoundNodeCc":
        """Return the guest-API shaped executor bound to one node."""
        return BoundNodeCc(self, node)


class BoundNodeCc:
    """Adapter exposing the guest API's positional `exec/stage_file/recv_file`."""

    def __init__(self, client: CcClient, node: str):
        self.client = client
        self.node = node

    def exec(self, command: str | list[str], *, timeout: float | None = None) -> CcResult:
        argv = shlex.split(command) if isinstance(command, str) else list(command)
        return self.client.exec(self.node, argv, timeout=timeout)

    def stage_file(self, rel_path: str, data: bytes | bytearray | str) -> str:
        return self.client.stage_text(self.node, bytes(data) if isinstance(data, bytearray) else data, rel_path)

    def recv_file(self, guest_path: str) -> bytes:
        return self.client.recv_file_bytes(self.node, guest_path)

    def process_list(self) -> list[ProcessEntry]:
        return self.client.process_list(self.node)

    def kill_pid(self, pid: int) -> CcResult:
        return self.client.kill_pid(self.node, pid)

    def kill_all(self) -> CcResult:
        return self.client.kill_all(self.node)

