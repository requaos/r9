#!/usr/bin/env python3
"""Host-side guest experiment/assertion API for minimega.guest-api.v1.

This module is stdlib-only and host-testable. It parses guest assertion markers
(`MMASSERT1 <id> <PASS|FAIL> <detail>` and final `MMRESULT1 <PASS|FAIL>`), the
optional `minimega.guest-result.v1` JSONL result file, and binds parsed markers
to `minimega.result.v1` assertion objects `{id, status, detail}`.

Scenario drivers inject a duck-typed native-cc client with these methods:

    cc.exec(command: str) -> result
        `result` may be a mapping/object exposing an integer exit code
        (`code`, `exit_code`, `exitCode`, or `returncode`) plus `stdout`/`stderr`
        (str or bytes), a `(code, stdout, stderr)` tuple, or a bare int exit code.
    cc.stage_file(rel_path: str, data: bytes) -> Any
        Stages bytes under the guest's `/tmp/miniccc/files/` root. Raises on
        failure.
    cc.recv_file(guest_path: str) -> bytes | str
        Retrieves a guest file (used for the optional result-file fallback).
        Raises on failure.

The parent runner remains responsible for constructing result.json; this module
never emits skip/not-run/blocked guest verdicts and fails closed on missing or
malformed markers.
"""

from __future__ import annotations

import json
import re
from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

GUEST_API_VERSION = "minimega.guest-api.v1"
GUEST_RESULT_VERSION = "minimega.guest-result.v1"
RESULT_SCHEMA_VERSION = "minimega.result.v1"

DEFAULT_GUEST_ROOT = "/tmp/miniccc/files"
DEFAULT_RESULT_DIR = "/tmp/minimega-guest-results"
LIB_REL_PATH = "lib/minimega-guest-api.rc"
DEFAULT_SCRIPT_REL_PATH = "scripts/guest.rc"

ASSERTION_ID_PATTERN = r"^[A-Za-z][A-Za-z0-9._-]{0,63}$"
ASSERTION_ID_RE = re.compile(ASSERTION_ID_PATTERN)
RESULT_ASSERTION_STATUSES = ("pass", "fail", "blocked")
GUEST_STATUSES = ("pass", "fail")
EXPERIMENT_ID_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")
MARKER_TOKEN_RE = re.compile(r"^MM[A-Z0-9_]+$")

# Named GuestApiError codes (frozen failure vocabulary for M2.2 / M2.3 drivers).
ERR_INVALID_ASSERTION_ID = "invalid-assertion-id"
ERR_INVALID_DETAIL = "invalid-detail"
ERR_INVALID_ASSERTION_STATUS = "invalid-assertion-status"
ERR_INVALID_RESULT_STATUS = "invalid-result-status"
ERR_MALFORMED_MARKER = "malformed-marker"
ERR_MALFORMED_RESULT_MARKER = "malformed-result-marker"
ERR_UNKNOWN_MARKER = "unknown-marker"
ERR_DUPLICATE_ASSERTION = "duplicate-assertion"
ERR_MARKER_AFTER_RESULT = "marker-after-result"
ERR_MULTIPLE_RESULT_MARKERS = "multiple-result-markers"
ERR_EMPTY_MARKERS = "empty-markers"
ERR_MISSING_RESULT_MARKER = "missing-result-marker"
ERR_ZERO_ASSERTIONS = "zero-assertions"
ERR_RESULT_MISMATCH = "result-mismatch"
ERR_FAILED_ASSERTION = "failed-assertion"
ERR_FAILED_RESULT_MARKER = "failed-result-marker"
ERR_MISSING_EXPECTED_ASSERTION = "missing-expected-assertion"
ERR_UNEXPECTED_ASSERTION = "unexpected-assertion"
ERR_INVALID_EXPECTED_IDS = "invalid-expected-ids"
ERR_SCHEMA_VALIDATION_FAILED = "schema-validation-failed"
ERR_INVALID_RESULT_RECORD = "invalid-result-record"
ERR_INVALID_CC = "invalid-cc"
ERR_INVALID_STAGE_PATH = "invalid-stage-path"
ERR_INVALID_SCRIPT_ARG = "invalid-script-arg"
ERR_INVALID_RESULT_PATH = "invalid-result-path"
ERR_INVALID_FORBIDDEN_VALUE = "invalid-forbidden-value"
ERR_STAGE_FAILED = "stage-failed"
ERR_EXEC_FAILED = "exec-failed"
ERR_RECV_FAILED = "recv-failed"
ERR_NONZERO_EXIT = "nonzero-exit"
ERR_SECRET_LEAKED = "secret-leaked"
ERR_GUEST_LIB_MISSING = "guest-lib-missing"
ERR_INVALID_MARKERS = "invalid-markers"


class GuestApiError(Exception):
    """Named fail-closed guest API error."""

    def __init__(self, code: str, message: str, *, assertion_id: str | None = None):
        self.code = code
        self.message = message
        self.assertion_id = assertion_id
        super().__init__(f"{code}: {message}")


@dataclass(frozen=True)
class GuestAssertion:
    id: str
    status: str
    detail: str

    def to_result_assertion(self) -> dict[str, str]:
        return {"id": self.id, "status": self.status, "detail": self.detail}


@dataclass(frozen=True)
class GuestMarkers:
    assertions: tuple[GuestAssertion, ...]
    result: str

    @property
    def passed(self) -> bool:
        return self.result == "pass" and all(a.status == "pass" for a in self.assertions)

    def assertion_map(self) -> dict[str, GuestAssertion]:
        return {a.id: a for a in self.assertions}

    def to_result_assertions(self) -> list[dict[str, str]]:
        return [a.to_result_assertion() for a in self.assertions]


@dataclass(frozen=True)
class ExecResult:
    exit_code: int
    stdout: str
    stderr: str


@dataclass
class GuestRunResult:
    node: str | None
    script_rel_path: str
    script_path: str
    command: str
    exit_code: int
    stdout: str
    stderr: str
    markers: GuestMarkers
    markers_source: str
    result_assertions: list[dict[str, str]] = field(default_factory=list)
    result_file_path: str | None = None
    result_file_text: str | None = None


def guest_result_schema_path() -> Path:
    return Path(__file__).resolve().with_name("guest_result.schema.json")


def load_guest_result_schema() -> dict[str, Any]:
    return json.loads(guest_result_schema_path().read_text(encoding="utf-8"))


def guest_lib_path() -> Path:
    return Path(__file__).resolve().with_name("lib.rc")


def validate_assertion_id(assertion_id: str) -> str:
    if not isinstance(assertion_id, str) or ASSERTION_ID_RE.fullmatch(assertion_id) is None:
        raise GuestApiError(
            ERR_INVALID_ASSERTION_ID,
            f"assertion id must match {ASSERTION_ID_PATTERN}: {assertion_id!r}",
        )
    return assertion_id


def validate_detail(detail: str, *, context: str = "detail") -> str:
    if not isinstance(detail, str):
        raise GuestApiError(ERR_INVALID_DETAIL, f"{context} must be a string")
    for ch in detail:
        if ch in "\r\n\x00" or (ord(ch) < 0x20 and ch != "\t"):
            raise GuestApiError(ERR_INVALID_DETAIL, f"{context} must be a single printable line")
    return detail


def _decode_input(text: str | bytes | bytearray, *, what: str) -> str:
    if isinstance(text, str):
        return text
    if isinstance(text, (bytes, bytearray)):
        return bytes(text).decode("utf-8", "replace")
    raise GuestApiError(ERR_MALFORMED_MARKER, f"{what} must be str or bytes")


class _MarkerCollector:
    def __init__(self) -> None:
        self.assertions: list[GuestAssertion] = []
        self.ids: set[str] = set()
        self.result: str | None = None

    @property
    def result_seen(self) -> bool:
        return self.result is not None

    def add_assertion(self, assertion_id: str, status: str, detail: str) -> None:
        if self.result_seen:
            raise GuestApiError(
                ERR_MARKER_AFTER_RESULT,
                f"assertion {assertion_id!r} appears after the final MMRESULT1 marker",
            )
        if assertion_id in self.ids:
            raise GuestApiError(
                ERR_DUPLICATE_ASSERTION,
                f"duplicate assertion id: {assertion_id!r}",
                assertion_id=assertion_id,
            )
        self.ids.add(assertion_id)
        self.assertions.append(GuestAssertion(id=assertion_id, status=status, detail=detail))

    def add_result(self, status: str) -> None:
        if self.result_seen:
            raise GuestApiError(ERR_MULTIPLE_RESULT_MARKERS, "more than one MMRESULT1 marker")
        self.result = status

    def finish(self, *, marker_seen: bool) -> GuestMarkers:
        if not marker_seen:
            raise GuestApiError(ERR_EMPTY_MARKERS, "guest output contained no assertion markers")
        if self.result is None:
            raise GuestApiError(ERR_MISSING_RESULT_MARKER, "guest output is missing final MMRESULT1 marker")
        if not self.assertions:
            raise GuestApiError(ERR_ZERO_ASSERTIONS, "guest emitted zero assertions")
        if self.result == "pass" and any(a.status == "fail" for a in self.assertions):
            raise GuestApiError(
                ERR_RESULT_MISMATCH,
                "MMRESULT1 PASS is inconsistent with a failed assertion",
            )
        return GuestMarkers(assertions=tuple(self.assertions), result=self.result)


def _looks_like_marker(token: str) -> bool:
    return (
        token.startswith("MMASSERT")
        or token.startswith("MMRESULT")
        or MARKER_TOKEN_RE.fullmatch(token) is not None
    )


def parse_guest_markers(text: str | bytes | bytearray) -> GuestMarkers:
    """Parse stdout text for MMASSERT1/MMRESULT1 markers, failing closed."""
    content = _decode_input(text, what="marker text")
    collector = _MarkerCollector()
    marker_seen = False
    for line in content.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        first = stripped.split(None, 1)[0]
        if not _looks_like_marker(first):
            continue
        marker_seen = True
        if line != line.lstrip():
            raise GuestApiError(ERR_MALFORMED_MARKER, "marker line must not have leading whitespace")
        if first == "MMASSERT1":
            parts = stripped.split(None, 3)
            if len(parts) < 3:
                raise GuestApiError(
                    ERR_MALFORMED_MARKER,
                    "MMASSERT1 requires <assertion-id> <PASS|FAIL> [detail]",
                )
            assertion_id = validate_assertion_id(parts[1])
            status_token = parts[2]
            if status_token not in ("PASS", "FAIL"):
                raise GuestApiError(
                    ERR_INVALID_ASSERTION_STATUS,
                    f"MMASSERT1 status must be PASS or FAIL: {status_token!r}",
                    assertion_id=assertion_id,
                )
            detail = parts[3].strip() if len(parts) == 4 else ""
            validate_detail(detail, context=f"assertion {assertion_id} detail")
            collector.add_assertion(assertion_id, status_token.lower(), detail)
        elif first == "MMRESULT1":
            if collector.result_seen:
                raise GuestApiError(ERR_MULTIPLE_RESULT_MARKERS, "more than one MMRESULT1 marker")
            parts = stripped.split()
            if len(parts) != 2:
                raise GuestApiError(ERR_MALFORMED_RESULT_MARKER, "MMRESULT1 requires exactly PASS or FAIL")
            if parts[1] not in ("PASS", "FAIL"):
                raise GuestApiError(
                    ERR_INVALID_RESULT_STATUS,
                    f"MMRESULT1 status must be PASS or FAIL: {parts[1]!r}",
                )
            collector.add_result(parts[1].lower())
        else:
            raise GuestApiError(ERR_UNKNOWN_MARKER, f"unknown guest marker: {first!r}")
    return collector.finish(marker_seen=marker_seen)


def validate_guest_result_record(record: Any) -> dict[str, Any]:
    """Validate one parsed JSONL record against minimega.guest-result.v1."""
    if not isinstance(record, dict):
        raise GuestApiError(ERR_INVALID_RESULT_RECORD, "result record must be a JSON object")
    if record.get("schemaVersion") != GUEST_RESULT_VERSION:
        raise GuestApiError(
            ERR_INVALID_RESULT_RECORD,
            f"result record schemaVersion must be {GUEST_RESULT_VERSION!r}",
        )
    kind = record.get("kind")
    if kind == "assertion":
        required = {"schemaVersion", "kind", "id", "status", "detail"}
        keys = set(record.keys())
        if keys != required:
            raise GuestApiError(
                ERR_INVALID_RESULT_RECORD,
                f"assertion record keys must be {sorted(required)}, got {sorted(keys)}",
            )
        assertion_id = record.get("id")
        if (
            not isinstance(assertion_id, str)
            or len(assertion_id) > 64
            or ASSERTION_ID_RE.fullmatch(assertion_id) is None
        ):
            raise GuestApiError(
                ERR_INVALID_RESULT_RECORD,
                f"assertion record id is invalid: {assertion_id!r}",
            )
        status = record.get("status")
        if status not in GUEST_STATUSES:
            raise GuestApiError(
                ERR_INVALID_RESULT_RECORD,
                f"assertion record status must be pass or fail: {status!r}",
            )
        detail = record.get("detail")
        try:
            validate_detail(detail, context="assertion record detail")
        except GuestApiError as exc:
            raise GuestApiError(ERR_INVALID_RESULT_RECORD, exc.message) from exc
        return {
            "schemaVersion": GUEST_RESULT_VERSION,
            "kind": "assertion",
            "id": assertion_id,
            "status": status,
            "detail": detail,
        }
    if kind == "result":
        required = {"schemaVersion", "kind", "status"}
        keys = set(record.keys())
        if keys != required:
            raise GuestApiError(
                ERR_INVALID_RESULT_RECORD,
                f"result record keys must be {sorted(required)}, got {sorted(keys)}",
            )
        status = record.get("status")
        if status not in GUEST_STATUSES:
            raise GuestApiError(
                ERR_INVALID_RESULT_RECORD,
                f"result record status must be pass or fail: {status!r}",
            )
        return {"schemaVersion": GUEST_RESULT_VERSION, "kind": "result", "status": status}
    raise GuestApiError(ERR_INVALID_RESULT_RECORD, f"unknown result record kind: {kind!r}")


def parse_guest_result_jsonl(text: str | bytes | bytearray) -> GuestMarkers:
    """Parse the optional minimega.guest-result.v1 JSONL result file."""
    if isinstance(text, (bytes, bytearray)):
        content = bytes(text).decode("utf-8", "replace")
    elif isinstance(text, str):
        content = text
    else:
        raise GuestApiError(ERR_INVALID_RESULT_RECORD, "result file content must be str or bytes")
    collector = _MarkerCollector()
    marker_seen = False
    for line_no, raw in enumerate(content.splitlines(), start=1):
        if not raw.strip():
            continue
        try:
            record = json.loads(raw)
        except json.JSONDecodeError as exc:
            raise GuestApiError(
                ERR_INVALID_RESULT_RECORD,
                f"result file line {line_no} is not valid JSON: {exc.msg}",
            ) from exc
        record = validate_guest_result_record(record)
        marker_seen = True
        if record["kind"] == "assertion":
            collector.add_assertion(record["id"], record["status"], record["detail"])
        else:
            collector.add_result(record["status"])
    return collector.finish(marker_seen=marker_seen)


def validate_result_assertions(assertions: Any) -> list[dict[str, str]]:
    """Validate assertions against minimega.result.v1 assertion semantics."""
    if not isinstance(assertions, list) or not assertions:
        raise GuestApiError(
            ERR_SCHEMA_VALIDATION_FAILED,
            "functional assertions must be a nonempty list",
        )
    normalized: list[dict[str, str]] = []
    for index, item in enumerate(assertions):
        if not isinstance(item, dict) or set(item.keys()) != {"id", "status", "detail"}:
            raise GuestApiError(
                ERR_SCHEMA_VALIDATION_FAILED,
                f"assertion[{index}] must have exactly id, status, detail",
            )
        assertion_id = item.get("id")
        status = item.get("status")
        detail = item.get("detail")
        if not isinstance(assertion_id, str) or not assertion_id:
            raise GuestApiError(
                ERR_SCHEMA_VALIDATION_FAILED,
                f"assertion[{index}].id must be a nonempty string",
            )
        if status not in RESULT_ASSERTION_STATUSES:
            raise GuestApiError(
                ERR_SCHEMA_VALIDATION_FAILED,
                f"assertion[{index}].status must be one of {RESULT_ASSERTION_STATUSES}: {status!r}",
            )
        if not isinstance(detail, str):
            raise GuestApiError(
                ERR_SCHEMA_VALIDATION_FAILED,
                f"assertion[{index}].detail must be a string",
            )
        normalized.append({"id": assertion_id, "status": status, "detail": detail})
    return normalized


def bind_guest_markers(
    markers: GuestMarkers,
    *,
    expected_ids: Iterable[str] | None = None,
    allow_unexpected: bool = False,
) -> list[dict[str, str]]:
    """Fail-closed bind of parsed guest markers to result-schema assertions."""
    if not isinstance(markers, GuestMarkers):
        raise GuestApiError(ERR_INVALID_MARKERS, "markers must be a GuestMarkers instance")
    if not markers.assertions:
        raise GuestApiError(ERR_ZERO_ASSERTIONS, "guest emitted zero assertions")
    failed = [a for a in markers.assertions if a.status == "fail"]
    if markers.result == "fail" or failed:
        if failed:
            first = failed[0]
            raise GuestApiError(
                ERR_FAILED_ASSERTION,
                f"assertion {first.id} failed: {first.detail}",
                assertion_id=first.id,
            )
        raise GuestApiError(
            ERR_FAILED_RESULT_MARKER,
            "MMRESULT1 FAIL without a failed assertion",
        )
    actual_ids = [a.id for a in markers.assertions]
    actual_set = set(actual_ids)
    if expected_ids is not None:
        if isinstance(expected_ids, (str, bytes)):
            raise GuestApiError(ERR_INVALID_EXPECTED_IDS, "expected_ids must be an iterable of IDs")
        try:
            expected_list = list(expected_ids)
        except TypeError as exc:
            raise GuestApiError(ERR_INVALID_EXPECTED_IDS, "expected_ids must be iterable") from exc
        if not expected_list:
            raise GuestApiError(ERR_INVALID_EXPECTED_IDS, "expected_ids must be nonempty when provided")
        expected: list[str] = []
        for value in expected_list:
            try:
                expected.append(validate_assertion_id(value))
            except GuestApiError as exc:
                raise GuestApiError(ERR_INVALID_EXPECTED_IDS, exc.message) from exc
        expected_set = set(expected)
        missing = [value for value in expected if value not in actual_set]
        if missing:
            raise GuestApiError(
                ERR_MISSING_EXPECTED_ASSERTION,
                f"missing expected assertion IDs: {', '.join(missing)}",
            )
        if not allow_unexpected:
            unexpected = [value for value in actual_ids if value not in expected_set]
            if unexpected:
                raise GuestApiError(
                    ERR_UNEXPECTED_ASSERTION,
                    f"unexpected assertion IDs: {', '.join(unexpected)}",
                )
    assertions = [a.to_result_assertion() for a in markers.assertions]
    validate_result_assertions(assertions)
    return assertions


def _normalize_forbidden(values: Iterable[str | bytes] | str | bytes | None) -> tuple[tuple[str, bytes], ...]:
    if values is None:
        return ()
    if isinstance(values, (str, bytes)):
        values = [values]
    normalized: list[tuple[str, bytes]] = []
    for index, value in enumerate(values):
        if isinstance(value, bytes):
            raw = value
            text = value.decode("utf-8", "replace")
        elif isinstance(value, str):
            raw = value.encode("utf-8")
            text = value
        else:
            raise GuestApiError(
                ERR_INVALID_FORBIDDEN_VALUE,
                f"forbidden value #{index} must be str or bytes",
            )
        if not raw:
            raise GuestApiError(ERR_INVALID_FORBIDDEN_VALUE, f"forbidden value #{index} is empty")
        normalized.append((text, raw))
    return tuple(normalized)


def _scan_secrets(
    texts: Mapping[str, str | bytes] | Iterable[tuple[str, str | bytes]],
    secrets: tuple[tuple[str, bytes], ...],
) -> None:
    if not secrets:
        return
    entries = texts.items() if isinstance(texts, Mapping) else texts
    for label, text in entries:
        if isinstance(text, (bytes, bytearray)):
            text_str = bytes(text).decode("utf-8", "replace")
            text_bytes = bytes(text)
        elif isinstance(text, str):
            text_str = text
            text_bytes = text.encode("utf-8")
        else:
            continue
        for index, (needle_str, needle_bytes) in enumerate(secrets):
            if needle_str in text_str or needle_bytes in text_bytes:
                raise GuestApiError(
                    ERR_SECRET_LEAKED,
                    f"forbidden value #{index} appeared in {label}; value withheld from diagnostics",
                )


def check_no_secret_emission(
    texts: Mapping[str, str | bytes] | Iterable[tuple[str, str | bytes]],
    forbidden_values: Iterable[str | bytes] | str | bytes | None,
) -> None:
    """Fail with secret-leaked if any forbidden value appears in collected text."""
    _scan_secrets(texts, _normalize_forbidden(forbidden_values))


def normalize_exec_result(raw: Any) -> ExecResult:
    """Normalize the return value of a duck-typed cc executor `exec()` call."""
    if isinstance(raw, bool):
        raise GuestApiError(ERR_EXEC_FAILED, "exec result must not be a boolean")
    if isinstance(raw, int):
        return ExecResult(exit_code=raw, stdout="", stderr="")
    code: int | None = None
    stdout_raw: Any = ""
    stderr_raw: Any = ""
    if isinstance(raw, (tuple, list)) and len(raw) == 3:
        code, stdout_raw, stderr_raw = raw
    elif isinstance(raw, Mapping):
        for key in ("exit_code", "exitCode", "code", "returncode"):
            value = raw.get(key)
            if isinstance(value, int) and not isinstance(value, bool):
                code = value
                break
        stdout_raw = raw.get("stdout", "")
        stderr_raw = raw.get("stderr", "")
    elif raw is not None:
        found_attr = False
        for attr in ("exit_code", "exitCode", "code", "returncode", "stdout", "stderr"):
            if hasattr(raw, attr):
                found_attr = True
        if found_attr:
            for attr in ("exit_code", "exitCode", "code", "returncode"):
                if hasattr(raw, attr):
                    value = getattr(raw, attr)
                    if isinstance(value, int) and not isinstance(value, bool):
                        code = value
                        break
            stdout_raw = getattr(raw, "stdout", "")
            stderr_raw = getattr(raw, "stderr", "")
    if not isinstance(code, int) or isinstance(code, bool):
        raise GuestApiError(ERR_EXEC_FAILED, "cc exec result does not expose an integer exit code")
    return ExecResult(
        exit_code=code,
        stdout=_coerce_output(stdout_raw, "stdout"),
        stderr=_coerce_output(stderr_raw, "stderr"),
    )


def _coerce_output(value: Any, label: str) -> str:
    if value is None:
        return ""
    if isinstance(value, (bytes, bytearray)):
        return bytes(value).decode("utf-8", "replace")
    if isinstance(value, str):
        return value
    raise GuestApiError(ERR_EXEC_FAILED, f"cc exec {label} must be str, bytes, or None")


def _contains_marker_lines(text: str) -> bool:
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        first = stripped.split(None, 1)[0]
        if _looks_like_marker(first):
            return True
    return False


class GuestSession:
    """One guest command/files session over an injected native-cc client."""

    def __init__(
        self,
        cc: Any,
        *,
        node: str | None = None,
        guest_root: str = DEFAULT_GUEST_ROOT,
        result_dir: str = DEFAULT_RESULT_DIR,
        experiment_id: str | None = None,
        forbidden_values: Iterable[str | bytes] | str | bytes | None = (),
    ):
        if cc is None or not callable(getattr(cc, "exec", None)) or not callable(
            getattr(cc, "stage_file", None)
        ):
            raise GuestApiError(
                ERR_INVALID_CC,
                "cc executor must provide callable exec(command) and stage_file(rel_path, data)",
            )
        if not isinstance(guest_root, str) or not guest_root.startswith("/"):
            raise GuestApiError(ERR_INVALID_STAGE_PATH, "guest_root must be an absolute guest path")
        if not isinstance(result_dir, str) or not result_dir.startswith("/"):
            raise GuestApiError(ERR_INVALID_RESULT_PATH, "result_dir must be an absolute guest path")
        self.cc = cc
        self.node = node
        self.guest_root = guest_root.rstrip("/") or "/"
        self.result_dir = result_dir.rstrip("/") or "/"
        self.experiment_id = experiment_id
        self._forbidden = _normalize_forbidden(forbidden_values)
        self.staged_paths: list[str] = []

    @property
    def forbidden_values(self) -> tuple[str, ...]:
        return tuple(text for text, _ in self._forbidden)

    @property
    def lib_guest_path(self) -> str:
        return self.guest_path(LIB_REL_PATH)

    def guest_path(self, rel_path: str) -> str:
        if (
            not isinstance(rel_path, str)
            or not rel_path
            or "\x00" in rel_path
            or rel_path.startswith("/")
            or "\\" in rel_path
        ):
            raise GuestApiError(
                ERR_INVALID_STAGE_PATH,
                f"staged path must be relative under /tmp/miniccc/files: {rel_path!r}",
            )
        segments = rel_path.split("/")
        if any(segment in ("", ".", "..") for segment in segments):
            raise GuestApiError(
                ERR_INVALID_STAGE_PATH,
                f"staged path must not contain ., .., or empty segments: {rel_path!r}",
            )
        return f"{self.guest_root}/{rel_path}"

    def result_file_path_for(self, experiment_id: str | None = None) -> str | None:
        exp = experiment_id if experiment_id is not None else self.experiment_id
        if exp is None:
            return None
        if not isinstance(exp, str) or EXPERIMENT_ID_RE.fullmatch(exp) is None:
            raise GuestApiError(
                ERR_INVALID_RESULT_PATH,
                f"invalid experiment id for result file: {exp!r}",
            )
        return f"{self.result_dir}/{exp}.jsonl"

    def stage_bytes(self, rel_path: str, data: bytes | bytearray | str) -> str:
        self.guest_path(rel_path)
        if isinstance(data, str):
            payload = data.encode("utf-8")
        elif isinstance(data, (bytes, bytearray)):
            payload = bytes(data)
        else:
            raise GuestApiError(ERR_STAGE_FAILED, f"stage data for {rel_path!r} must be bytes or str")
        stage_fn = getattr(self.cc, "stage_file", None)
        if not callable(stage_fn):
            raise GuestApiError(ERR_STAGE_FAILED, "cc executor has no stage_file method")
        try:
            stage_fn(rel_path, payload)
        except Exception as exc:  # noqa: BLE001 - surface as named fail-closed error
            raise GuestApiError(
                ERR_STAGE_FAILED,
                f"stage {rel_path!r} failed: {type(exc).__name__}: {exc}",
            ) from exc
        self.staged_paths.append(rel_path)
        return self.guest_path(rel_path)

    def stage_text(self, rel_path: str, text: str) -> str:
        return self.stage_bytes(rel_path, text)

    def stage_local_file(self, rel_path: str, local_path: str | Path) -> str:
        try:
            data = Path(local_path).read_bytes()
        except OSError as exc:
            raise GuestApiError(
                ERR_STAGE_FAILED,
                f"read local fixture {str(local_path)!r} failed: {exc}",
            ) from exc
        return self.stage_bytes(rel_path, data)

    def stage_script(self, rel_path: str, source: bytes | str) -> str:
        return self.stage_bytes(rel_path, source)

    def stage_lib(self) -> str:
        lib_path = guest_lib_path()
        try:
            data = lib_path.read_bytes()
        except OSError as exc:
            raise GuestApiError(
                ERR_GUEST_LIB_MISSING,
                f"cannot read guest helper library {lib_path}: {exc}",
            ) from exc
        return self.stage_bytes(LIB_REL_PATH, data)

    def _cc_exec(self, command: str) -> ExecResult:
        exec_fn = getattr(self.cc, "exec", None)
        if not callable(exec_fn):
            raise GuestApiError(ERR_EXEC_FAILED, "cc executor has no exec method")
        try:
            raw = exec_fn(command)
        except GuestApiError:
            raise
        except Exception as exc:  # noqa: BLE001
            raise GuestApiError(
                ERR_EXEC_FAILED,
                f"cc exec failed for {command!r}: {type(exc).__name__}: {exc}",
            ) from exc
        try:
            return normalize_exec_result(raw)
        except GuestApiError as exc:
            raise GuestApiError(ERR_EXEC_FAILED, exc.message) from exc

    def _cc_recv_text(self, guest_path: str) -> str:
        if not isinstance(guest_path, str) or not guest_path or "\x00" in guest_path:
            raise GuestApiError(ERR_INVALID_RESULT_PATH, f"invalid guest result path: {guest_path!r}")
        recv_fn = getattr(self.cc, "recv_file", None)
        if not callable(recv_fn):
            raise GuestApiError(ERR_RECV_FAILED, "cc executor has no recv_file method")
        try:
            raw = recv_fn(guest_path)
        except Exception as exc:  # noqa: BLE001
            raise GuestApiError(
                ERR_RECV_FAILED,
                f"cc recv_file failed for {guest_path!r}: {type(exc).__name__}: {exc}",
            ) from exc
        if isinstance(raw, (bytes, bytearray)):
            return bytes(raw).decode("utf-8", "replace")
        if isinstance(raw, str):
            return raw
        raise GuestApiError(
            ERR_RECV_FAILED,
            f"cc recv_file returned {type(raw).__name__} for {guest_path!r}",
        )

    def recv_result_file(self, guest_path: str) -> str:
        return self._cc_recv_text(guest_path)

    @staticmethod
    def _validate_script_args(script_args: Iterable[str] | None) -> list[str]:
        if script_args is None:
            return []
        if isinstance(script_args, (str, bytes)):
            raise GuestApiError(ERR_INVALID_SCRIPT_ARG, "script_args must be an iterable of tokens")
        args: list[str] = []
        for arg in script_args:
            if not isinstance(arg, str) or not arg or any(ch.isspace() or ch == "\x00" for ch in arg):
                raise GuestApiError(
                    ERR_INVALID_SCRIPT_ARG,
                    f"script argument must be a nonempty single token: {arg!r}",
                )
            args.append(arg)
        return args

    def _check_secrets(self, texts: dict[str, str]) -> None:
        _scan_secrets(texts, self._forbidden)

    def collect_script(
        self,
        script_rel_path: str,
        *,
        script_source: bytes | str | None = None,
        script_args: Iterable[str] | None = None,
        stage_lib: bool = True,
        result_file: str | None = None,
    ) -> GuestRunResult:
        """Stage, execute, and collect markers without binding/exiting on failure."""
        if stage_lib:
            self.stage_lib()
        if script_source is not None:
            self.stage_script(script_rel_path, script_source)
        script_path = self.guest_path(script_rel_path)
        args = self._validate_script_args(script_args)
        argv = ["/bin/rc", script_path, *args]
        command = " ".join(argv)
        exec_result = self._cc_exec(command)
        exit_code = exec_result.exit_code
        stdout = exec_result.stdout
        stderr = exec_result.stderr
        self._check_secrets({"stdout": stdout, "stderr": stderr})
        result_file_text: str | None = None
        used_result_file: str | None = None
        markers: GuestMarkers | None = None
        markers_source: str | None = None
        if _contains_marker_lines(stdout):
            markers = parse_guest_markers(stdout)
            markers_source = "stdout"
            if result_file is not None:
                result_file_text = self._cc_recv_text(result_file)
                self._check_secrets({"result-file": result_file_text})
                file_markers = parse_guest_result_jsonl(result_file_text)
                if file_markers != markers:
                    raise GuestApiError(
                        ERR_RESULT_MISMATCH,
                        f"stdout markers differ from result file {result_file!r}",
                    )
                used_result_file = result_file
        else:
            fallback = result_file if result_file is not None else self.result_file_path_for()
            recv_error: GuestApiError | None = None
            if fallback is not None:
                try:
                    result_file_text = self._cc_recv_text(fallback)
                except GuestApiError as exc:
                    recv_error = exc
                if result_file_text is not None:
                    self._check_secrets({"result-file": result_file_text})
                    markers = parse_guest_result_jsonl(result_file_text)
                    markers_source = "result-file"
                    used_result_file = fallback
            if markers is None:
                if exit_code != 0:
                    raise GuestApiError(
                        ERR_NONZERO_EXIT,
                        f"guest script {script_path!r} exited {exit_code} without markers; "
                        f"stderr={_tail(stderr)!r}",
                    )
                detail = f"guest script {script_path!r} emitted no markers"
                if recv_error is not None:
                    detail += f"; result file {fallback!r} unavailable: {recv_error}"
                raise GuestApiError(ERR_EMPTY_MARKERS, detail)
        assert markers is not None and markers_source is not None
        self._check_secrets({"marker-detail": "\n".join(a.detail for a in markers.assertions)})
        if exit_code != 0 and markers.result == "pass":
            raise GuestApiError(
                ERR_NONZERO_EXIT,
                f"guest script {script_path!r} exited {exit_code} with PASS markers; "
                f"stderr={_tail(stderr)!r}",
            )
        return GuestRunResult(
            node=self.node,
            script_rel_path=script_rel_path,
            script_path=script_path,
            command=command,
            exit_code=exit_code,
            stdout=stdout,
            stderr=stderr,
            markers=markers,
            markers_source=markers_source,
            result_file_path=used_result_file,
            result_file_text=result_file_text,
        )

    def run_script(
        self,
        script_rel_path: str,
        *,
        script_source: bytes | str | None = None,
        script_args: Iterable[str] | None = None,
        expected_ids: Iterable[str] | None = None,
        allow_unexpected: bool = False,
        stage_lib: bool = True,
        result_file: str | None = None,
    ) -> GuestRunResult:
        """Strict entry: collect, bind, and fail closed on any guest failure."""
        run = self.collect_script(
            script_rel_path,
            script_source=script_source,
            script_args=script_args,
            stage_lib=stage_lib,
            result_file=result_file,
        )
        run.result_assertions = bind_guest_markers(
            run.markers,
            expected_ids=expected_ids,
            allow_unexpected=allow_unexpected,
        )
        return run


def _tail(text: str, limit: int = 400) -> str:
    if len(text) <= limit:
        return text
    return "..." + text[-limit:]
