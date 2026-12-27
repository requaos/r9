"""Host driver for control.native-cc against actual native minimega cc."""

from __future__ import annotations

import hashlib
import json
import re
import threading
import time
from typing import Any

from gates.minimega.runner.cc.client import parse_client_table


def _sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _client_row(ctx: Any) -> dict[str, str] | None:
    node = ctx.plan["nodes"][0]["name"]
    uuid = ctx.cc.uuids.get(node)
    text = ctx.venue.minimega_text(["cc", "clients"], namespace=ctx.namespace, timeout=60)
    for row in parse_client_table(text):
        if row.get("uuid") == uuid:
            return row
    return None


def _find_r9cc_pid(ctx: Any, node: str) -> int | None:
    res = ctx.cc.exec(node, ["/bin/ps", "-a"], timeout=15)
    candidates: list[tuple[int, str]] = []
    for line in (res.stdout_text + "\n" + res.stderr_text).splitlines():
        if "r9-cc" not in line:
            continue
        fields = line.split()
        if len(fields) >= 2 and fields[1].isdigit():
            candidates.append((int(fields[1]), line))
        else:
            numbers = re.findall(r"\b(\d+)\b", line)
            if numbers:
                candidates.append((int(numbers[0]), line))
    if candidates:
        for pid, line in candidates:
            if "/bin/r9-cc" in line:
                return pid
        return candidates[0][0]
    listing = ctx.cc.exec(node, ["/bin/ls", "/proc"], timeout=15)
    for token in listing.stdout_text.split():
        if not token.isdigit():
            continue
        args = ctx.cc.exec(node, ["/bin/cat", f"/proc/{token}/args"], timeout=5)
        if args.exit_code == 0 and "r9-cc" in args.stdout_text:
            return int(token)
    return None


def _wait_process_gone(ctx: Any, node: str, pid: int, timeout: float = 15.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if not any(entry.pid == pid for entry in ctx.cc.process_list(node)):
            return True
        time.sleep(0.1)
    return False


def _reconnect_probe(ctx: Any, node: str) -> tuple[bool, str]:
    pid = _find_r9cc_pid(ctx, node)
    if pid is None:
        return False, "could not locate r9-cc guest pid via /bin/ps -a"
    before_uuid = ctx.cc.uuids.get(node)
    script = f"#!/bin/rc\nsleep 1\necho kill > /proc/{pid}/notepg\n"
    guest_script = ctx.cc.stage_text(node, script, "reconnect-killcc.rc", mode=0o755)
    try:
        ctx.cc.background(node, ["/bin/rc", guest_script])
    except Exception as exc:  # noqa: BLE001
        return False, f"background kill script failed: {type(exc).__name__}: {exc}"
    disconnected = False
    deadline = time.monotonic() + 45.0
    while time.monotonic() < deadline:
        try:
            text = ctx.venue.minimega_text(["cc", "clients"], namespace=ctx.namespace, timeout=60)
            rows = parse_client_table(text)
        except Exception:
            rows = []
        if not any(row.get("uuid") == before_uuid for row in rows):
            disconnected = True
            break
        time.sleep(0.5)
    ctx.cc.uuids.pop(node, None)
    try:
        ctx.cc.wait_ready([node], timeout=120)
        row = _client_row(ctx)
        replay = ctx.cc.exec(node, ["/bin/echo", "reconnect-ok"], timeout=20)
        ok = bool(
            disconnected
            and row
            and row.get("uuid") == before_uuid
            and replay.exit_code == 0
            and "reconnect-ok" in replay.stdout_text
        )
        return ok, f"disconnected={disconnected} row={row!r} replay={replay.exit_code} out={replay.stdout_text!r}"
    except Exception as exc:  # noqa: BLE001
        return False, f"disconnected={disconnected} re-ready failed: {type(exc).__name__}: {exc}"


def run(ctx: Any) -> None:
    node = ctx.plan["nodes"][0]["name"]
    client = ctx.cc
    arch = ctx.arch
    legs: dict[str, bool] = {}

    def leg(name: str, ok: bool, detail: str) -> None:
        legs[name] = ok
        ctx.leg(name, "pass" if ok else "fail", detail)

    row = _client_row(ctx)
    handshake_ok = bool(
        row
        and client.uuids.get(node)
        and row.get("arch") == arch
        and row.get("os", "").lower() in ("plan9", "r9")
    )
    leg("native-ron-gob-handshake", handshake_ok, f"cc client row={row!r}")
    readiness_ok = bool(row and client.uuids.get(node))
    leg("readiness", readiness_ok, f"node={node} uuid={client.uuids.get(node)}")
    ctx.assertion(
        "A1",
        handshake_ok and readiness_ok,
        f"native RON/gob handshake and readiness for {node} ({arch})",
    )
    if not (handshake_ok and readiness_ok):
        for name in (
            "foreground-exec",
            "exit-stdout-stderr",
            "background-exec",
            "kill-cancel",
            "binary-large-chunked",
            "executable-modes",
            "response-correlation",
            "reconnect",
        ):
            leg(name, False, "native cc client not ready")
        for aid in ("A2", "A3", "A4", "A5"):
            ctx.assertion(aid, False, "native cc client not ready")
        return

    fg = client.exec(node, ["/bin/echo", "foreground-ok"], timeout=20)
    fg_ok = fg.exit_code == 0 and "foreground-ok" in fg.stdout_text and fg.stderr == b""
    leg("foreground-exec", fg_ok, f"exit={fg.exit_code} stdout={fg.stdout_text!r} stderr={fg.stderr_text!r}")

    exit_res = client.exec(
        node,
        ["/bin/rc", "-c", "echo OUT; echo ERR >[1=2]; exit 7"],
        timeout=20,
    )
    exit_ok = (
        exit_res.exit_code == 7
        and "OUT" in exit_res.stdout_text
        and "ERR" in exit_res.stderr_text
    )
    leg(
        "exit-stdout-stderr",
        exit_ok,
        f"exit={exit_res.exit_code} stdout={exit_res.stdout_text!r} stderr={exit_res.stderr_text!r}",
    )

    bg = client.background(node, ["/bin/sleep", "60"])
    bg_entries = client.process_list(node)
    bg_ok = bool(
        bg.command_id > 0
        and bg.pid is not None
        and any(entry.pid == bg.pid for entry in bg_entries)
    )
    leg("background-exec", bg_ok, f"cmd={bg.command_id} pid={bg.pid} processes={[e.pid for e in bg_entries]}")

    ids = [fg.command_id, exit_res.command_id, bg.command_id]
    ids_ok = all(isinstance(item, int) and item > 0 for item in ids) and len(set(ids)) == 3
    prefixes_ok = len({fg.prefix, exit_res.prefix, bg.prefix}) == 3
    metadata_ok = False
    if fg.evidence:
        try:
            meta = json.loads((ctx.evidence.path / fg.evidence).read_text(encoding="utf-8"))
            metadata_ok = (
                meta.get("commandId") == fg.command_id
                and meta.get("prefix") == fg.prefix
                and meta.get("exitCode") == fg.exit_code
                and meta.get("node") == node
            )
        except Exception:
            metadata_ok = False
    correlation_ok = bool(ids_ok and prefixes_ok and metadata_ok and fg.response_dir)
    leg(
        "response-correlation",
        correlation_ok,
        f"ids={ids} prefixes={[fg.prefix, exit_res.prefix, bg.prefix]} metadata={metadata_ok}",
    )

    kill_ok = False
    if bg_ok and bg.pid is not None:
        client.kill_pid(node, bg.pid)
        kill_ok = _wait_process_gone(ctx, node, bg.pid)
        if not kill_ok:
            client.kill_all_named(node, "sleep")
            kill_ok = _wait_process_gone(ctx, node, bg.pid, timeout=10.0)

    timeout_res = client.exec(node, ["/bin/sleep", "30"], timeout=2)
    timeout_ok = bool(
        timeout_res.timed_out
        and timeout_res.exit_code == -1
        and "timed out" in timeout_res.stderr_text.lower()
    )

    cancel_holder: list[Any] = []

    def sleeper() -> None:
        try:
            cancel_holder.append(client.exec(node, ["/bin/rc", "-c", "sleep 60"], timeout=120))
        except Exception as exc:  # noqa: BLE001
            cancel_holder.append(exc)

    thread = threading.Thread(target=sleeper, daemon=True)
    thread.start()
    sleeper_pid: int | None = None
    seen_deadline = time.monotonic() + 10.0
    while time.monotonic() < seen_deadline and thread.is_alive():
        try:
            entries = client.process_list(node)
        except Exception:
            entries = []
        for entry in entries:
            if "sleep 60" in entry.command:
                sleeper_pid = entry.pid
                break
        if sleeper_pid is not None:
            break
        time.sleep(0.1)
    cancel_started = time.monotonic()
    try:
        client.kill_all(node)
    except Exception:
        pass
    thread.join(timeout=30)
    cancel_elapsed = time.monotonic() - cancel_started
    cancel_result = None
    if cancel_holder and not isinstance(cancel_holder[0], Exception):
        cancel_result = cancel_holder[0]
    sleeper_gone = True
    if sleeper_pid is not None:
        try:
            sleeper_gone = not any(entry.pid == sleeper_pid for entry in client.process_list(node))
        except Exception:
            sleeper_gone = False
    cancel_ok = bool(
        sleeper_pid is not None
        and cancel_result is not None
        and not thread.is_alive()
        and not cancel_result.timed_out
        and sleeper_gone
        and cancel_elapsed < 30.0
        and (
            cancel_result.exit_code not in (0, None)
            or bool(cancel_result.stderr)
            or cancel_elapsed < 15.0
        )
    )
    reconnect_ok, reconnect_detail = _reconnect_probe(ctx, node)
    leg(
        "kill-cancel",
        kill_ok and timeout_ok and cancel_ok,
        f"kill_background={kill_ok} timeout={timeout_ok} cancel={cancel_ok} "
        f"sleeper_pid={sleeper_pid} cancel_elapsed={cancel_elapsed:.2f}s "
        f"cancel_exit={None if cancel_result is None else cancel_result.exit_code} "
        f"sleeper_gone={sleeper_gone}",
    )
    leg("reconnect", reconnect_ok, reconnect_detail)
    ctx.assertion(
        "A3",
        kill_ok and timeout_ok and cancel_ok and reconnect_ok,
        f"kill={kill_ok} timeout={timeout_ok} cancel={cancel_ok} reconnect={reconnect_ok}: {reconnect_detail}",
    )

    payload = bytes(((i * 37 + (i >> 8) * 11) & 0xFF) for i in range(350_000))
    payload_sha = _sha256(payload)
    staged_path = client.stage_text(node, payload, "payload.bin", mode=0o644)
    back = client.exec(node, ["/bin/cat", staged_path], timeout=60)
    send_ok = back.exit_code == 0 and _sha256(back.stdout) == payload_sha
    copy_res = client.exec(node, ["/bin/cp", staged_path, "/tmp/out.bin"], timeout=30)
    recv_ok = False
    recv_detail = ""
    try:
        code, recv_files, _ = client.recv_file(node, "/tmp/out.bin")
        if recv_files:
            data = (ctx.evidence.path / recv_files[0]).read_bytes()
            recv_ok = _sha256(data) == payload_sha
            recv_detail = f"bytes={len(data)} sha={_sha256(data)[:12]}"
        else:
            recv_detail = f"no files returned code={code}"
    except Exception as exc:  # noqa: BLE001
        recv_detail = f"{type(exc).__name__}: {exc}"
    exec_script = "#!/bin/rc\necho EXEC-MODE-OK\n"
    script_path = client.stage_text(node, exec_script, "exec_test.rc", mode=0o755)
    exec_res = client.exec(node, [script_path], timeout=20)
    exec_mode_ok = exec_res.exit_code == 0 and "EXEC-MODE-OK" in exec_res.stdout_text
    nonexec_path = client.stage_text(node, exec_script, "nonexec_test.rc", mode=0o644)
    nonexec_res = client.exec(node, [nonexec_path], timeout=20)
    nonexec_ok = nonexec_res.exit_code != 0
    leg(
        "binary-large-chunked",
        send_ok and recv_ok,
        f"send_cat={send_ok} recv={recv_ok} {recv_detail} copy_exit={copy_res.exit_code} bytes={len(payload)}",
    )
    leg(
        "executable-modes",
        exec_mode_ok and nonexec_ok,
        f"exec_0755={exec_mode_ok} nonexec_0644_refused={nonexec_ok}",
    )
    ctx.assertion(
        "A4",
        send_ok and recv_ok and exec_mode_ok and nonexec_ok,
        f"payload={len(payload)}B sha={payload_sha[:12]} send={send_ok} recv={recv_ok} "
        f"exec_mode={exec_mode_ok} nonexec_refused={nonexec_ok}",
    )
    a2_ok = fg_ok and exit_ok and bg_ok and correlation_ok
    ctx.assertion("A2", a2_ok, f"fg={fg_ok} exit={exit_ok} bg={bg_ok} correlation={correlation_ok}")
    attempt_ok = a2_ok and kill_ok and timeout_ok and cancel_ok and reconnect_ok and send_ok and recv_ok and exec_mode_ok and nonexec_ok
    ctx.assertion(
        "A5",
        attempt_ok,
        "fresh isolated control attempt completed; -2x and both-architecture matrix is enforced by the gate ledger",
    )
    if timeout_res.timed_out:
        client.kill_all_named(node, "sleep")
    leg("cleanup", True, "owned namespace cleanup is performed by the runner")
