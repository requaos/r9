#!/usr/bin/env python3
"""Offline host tests for minimega.guest-api.v1 (gates/minimega/guest/).

Stdlib only. Run from the repository root:
    python3 gates/minimega/tests/guest/test_guest_api.py
"""

from __future__ import annotations

import json
import re
import sys
import tempfile
from pathlib import Path

TEST_DIR = Path(__file__).resolve().parent
MINIMEGA_DIR = TEST_DIR.parents[1]
REPO_ROOT = TEST_DIR.parents[3]
sys.path.insert(0, str(MINIMEGA_DIR))

from guest import api as guest  # noqa: E402

FAILURES: list[str] = []
CHECKS = 0


def check(condition: bool, message: str) -> None:
    global CHECKS
    CHECKS += 1
    if not condition:
        FAILURES.append(message)


def expect_guest_error(fn, code: str, *, label: str, contains: str | None = None) -> None:
    try:
        fn()
    except guest.GuestApiError as exc:
        check(exc.code == code, f"{label}: expected code {code}, got {exc.code} ({exc.message})")
        if contains is not None:
            check(contains in exc.message, f"{label}: message missing {contains!r}: {exc.message!r}")
    except Exception as exc:  # noqa: BLE001
        check(False, f"{label}: expected GuestApiError({code}), got {type(exc).__name__}: {exc}")
    else:
        check(False, f"{label}: expected GuestApiError({code}) but no error was raised")


def assert_valid(label: str, fn) -> None:
    try:
        fn()
        check(True, f"{label}: valid case did not raise")
    except Exception as exc:  # noqa: BLE001
        check(False, f"{label}: unexpected {type(exc).__name__}: {exc}")


class MockCc:
    """Minimal duck-typed native-cc client implementing exec/stage_file/recv_file."""

    def __init__(
        self,
        *,
        exec_result=(0, "", ""),
        result_files=None,
        stage_error=None,
        exec_error=None,
        recv_error=None,
    ):
        self.exec_result = exec_result
        self.result_files = dict(result_files or {})
        self.stage_error = stage_error
        self.exec_error = exec_error
        self.recv_error = recv_error
        self.staged: list[tuple[str, bytes]] = []
        self.exec_calls: list[str] = []
        self.recv_calls: list[str] = []

    def exec(self, command: str):
        self.exec_calls.append(command)
        if self.exec_error is not None:
            raise self.exec_error
        return self.exec_result

    def stage_file(self, rel_path: str, data: bytes) -> None:
        if self.stage_error is not None:
            raise self.stage_error
        if not isinstance(data, (bytes, bytearray)):
            raise TypeError("stage_file data must be bytes")
        self.staged.append((rel_path, bytes(data)))

    def recv_file(self, path: str):
        self.recv_calls.append(path)
        if self.recv_error is not None:
            raise self.recv_error
        if path not in self.result_files:
            raise FileNotFoundError(path)
        return self.result_files[path]


def jsonl(*records) -> str:
    return "\n".join(json.dumps(record) for record in records) + "\n"


def assertion_record(assertion_id: str, status: str = "pass", detail: str = "ok") -> dict:
    return {
        "schemaVersion": guest.GUEST_RESULT_VERSION,
        "kind": "assertion",
        "id": assertion_id,
        "status": status,
        "detail": detail,
    }


def result_record(status: str = "pass") -> dict:
    return {
        "schemaVersion": guest.GUEST_RESULT_VERSION,
        "kind": "result",
        "status": status,
    }


def test_guest_result_schema() -> None:
    schema = guest.load_guest_result_schema()
    check(schema.get("$id") == "minimega.guest-result.v1", "schema $id")
    check(schema.get("version") == "minimega.guest-result.v1", "schema version")
    defs = schema.get("$defs", {})
    assertion = defs.get("assertion", {})
    result = defs.get("result", {})
    check(
        set(assertion.get("required", [])) == {"schemaVersion", "kind", "id", "status", "detail"},
        "guest_result schema assertion required fields",
    )
    check(
        set(result.get("required", [])) == {"schemaVersion", "kind", "status"},
        "guest_result schema result required fields",
    )
    check(assertion.get("properties", {}).get("status", {}).get("enum") == ["pass", "fail"], "assertion status enum pass/fail only")
    check(result.get("properties", {}).get("status", {}).get("enum") == ["pass", "fail"], "result status enum pass/fail only")
    enums: list[str] = []
    def collect_enums(node):
        if isinstance(node, dict):
            if "enum" in node and isinstance(node["enum"], list):
                enums.extend(str(v) for v in node["enum"])
            for value in node.values():
                collect_enums(value)
        elif isinstance(node, list):
            for value in node:
                collect_enums(value)
    collect_enums(schema)
    check(not any(v.lower() in {"skip", "skipped", "blocked", "not-run", "notrun"} for v in enums), "guest_result schema has no skip/blocked enum")
    check(assertion["properties"]["status"]["enum"] == ["pass", "fail"], "schema has no skip status")

    good_assertion = guest.validate_guest_result_record(assertion_record("A1"))
    check(good_assertion["status"] == "pass", "valid assertion record")
    good_result = guest.validate_guest_result_record(result_record())
    check(good_result["kind"] == "result", "valid result record")

    invalid_records = [
        ("wrong version", {**assertion_record("A1"), "schemaVersion": "minimega.guest-result.v2"}),
        ("skip status", {**assertion_record("A1"), "status": "skip"}),
        ("blocked status", {**assertion_record("A1"), "status": "blocked"}),
        ("result skip", {**result_record(), "status": "not-run"}),
        ("missing detail", {"schemaVersion": guest.GUEST_RESULT_VERSION, "kind": "assertion", "id": "A1", "status": "pass"}),
        ("extra field", {**assertion_record("A1"), "extra": True}),
        ("bad id", assertion_record("1bad")),
        ("unknown kind", {**result_record(), "kind": "skip"}),
        ("bad detail", assertion_record("A1", detail="line\nbreak")),
        ("non-object", ["not", "object"]),
    ]
    for label, record in invalid_records:
        expect_guest_error(
            lambda record=record: guest.validate_guest_result_record(record),
            "invalid-result-record",
            label=f"validate_guest_result_record {label}",
        )

    text = jsonl(assertion_record("A1", "pass", "first"), assertion_record("A2", "pass", "second"), result_record("pass"))
    markers = guest.parse_guest_result_jsonl(text)
    check([a.id for a in markers.assertions] == ["A1", "A2"], "JSONL assertion order/IDs")
    check(markers.result == "pass" and markers.passed, "JSONL result pass")

    expect_guest_error(lambda: guest.parse_guest_result_jsonl(""), "empty-markers", label="JSONL empty")
    expect_guest_error(lambda: guest.parse_guest_result_jsonl("not json\n"), "invalid-result-record", label="JSONL malformed JSON")
    expect_guest_error(
        lambda: guest.parse_guest_result_jsonl(jsonl(assertion_record("A1"))),
        "missing-result-marker",
        label="JSONL missing result marker",
    )
    expect_guest_error(
        lambda: guest.parse_guest_result_jsonl(jsonl(result_record())),
        "zero-assertions",
        label="JSONL zero assertions",
    )
    expect_guest_error(
        lambda: guest.parse_guest_result_jsonl(jsonl(assertion_record("A1"), assertion_record("A1"), result_record())),
        "duplicate-assertion",
        label="JSONL duplicate assertion",
    )
    expect_guest_error(
        lambda: guest.parse_guest_result_jsonl(jsonl(result_record(), assertion_record("A1"))),
        "marker-after-result",
        label="JSONL assertion after result",
    )
    expect_guest_error(
        lambda: guest.parse_guest_result_jsonl(jsonl(assertion_record("A1"), result_record(), result_record())),
        "multiple-result-markers",
        label="JSONL multiple result records",
    )
    expect_guest_error(
        lambda: guest.parse_guest_result_jsonl(jsonl(assertion_record("A1", "fail"), result_record("pass"))),
        "result-mismatch",
        label="JSONL PASS result with failed assertion",
    )
    expect_guest_error(
        lambda: guest.parse_guest_result_jsonl(jsonl({**assertion_record("A1"), "status": "skip"}, result_record())),
        "invalid-result-record",
        label="JSONL skip status",
    )


def test_marker_parser() -> None:
    text = "noise log line\nMMASSERT1 A1 PASS first detail\nMMASSERT1 A2 PASS second detail with spaces\nMMRESULT1 PASS\n"
    markers = guest.parse_guest_markers(text)
    check([a.id for a in markers.assertions] == ["A1", "A2"], "marker assertion IDs")
    check(all(a.status == "pass" for a in markers.assertions), "marker assertion statuses")
    check(markers.assertions[1].detail == "second detail with spaces", "marker detail preserves spaces")
    check(markers.result == "pass" and markers.passed, "marker final PASS")
    check(isinstance(markers.assertions, tuple) and isinstance(markers.assertions[0], guest.GuestAssertion), "marker structured assertions")

    fail_markers = guest.parse_guest_markers(b"MMASSERT1 A1 FAIL denied\nMMRESULT1 FAIL\n")
    check(fail_markers.result == "fail" and fail_markers.assertions[0].status == "fail", "marker FAIL parse")
    empty_detail = guest.parse_guest_markers("MMASSERT1 A1 PASS\nMMRESULT1 PASS\n")
    check(empty_detail.assertions[0].detail == "", "marker empty detail")

    expect_guest_error(lambda: guest.parse_guest_markers(""), "empty-markers", label="empty markers")
    expect_guest_error(lambda: guest.parse_guest_markers("just logs\n"), "empty-markers", label="logs only")
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMASSERT1 A1 PASS x\n"),
        "missing-result-marker",
        label="missing final result marker",
    )
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMRESULT1 PASS\n"),
        "zero-assertions",
        label="zero assertions",
    )
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMASSERT1 A1 PASS x\nMMASSERT1 A1 PASS y\nMMRESULT1 PASS\n"),
        "duplicate-assertion",
        label="duplicate assertion marker",
    )
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMASSERT1 1bad PASS x\nMMRESULT1 PASS\n"),
        "invalid-assertion-id",
        label="invalid assertion id",
    )
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMASSERT1\n"),
        "malformed-marker",
        label="malformed MMASSERT1 no args",
    )
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMASSERT1 A1\n"),
        "malformed-marker",
        label="malformed MMASSERT1 missing status",
    )
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMASSERT1 A1 MAYBE x\nMMRESULT1 PASS\n"),
        "invalid-assertion-status",
        label="invalid assertion status",
    )
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMASSERT1 A1 PASS x\nMMRESULT1\n"),
        "malformed-result-marker",
        label="malformed result marker",
    )
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMASSERT1 A1 PASS x\nMMRESULT1 OK\n"),
        "invalid-result-status",
        label="invalid result status",
    )
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMSKIP1 A1 PASS x\nMMRESULT1 PASS\n"),
        "unknown-marker",
        label="unknown skip marker",
    )
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMASSERT1 A1 PASS x\nMMASSERT2 A2 PASS y\nMMRESULT1 PASS\n"),
        "unknown-marker",
        label="unknown MMASSERT2 marker",
    )
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMASSERT1 A1 PASS x\nMMRESULT1 PASS\nMMASSERT1 A2 PASS y\n"),
        "marker-after-result",
        label="assertion after final result",
    )
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMASSERT1 A1 PASS x\nMMRESULT1 PASS\nMMRESULT1 FAIL\n"),
        "multiple-result-markers",
        label="multiple result markers",
    )
    expect_guest_error(
        lambda: guest.parse_guest_markers("MMASSERT1 A1 FAIL x\nMMRESULT1 PASS\n"),
        "result-mismatch",
        label="PASS result with failed assertion",
    )


def test_binding_and_result_schema() -> None:
    markers = guest.parse_guest_markers(
        "MMASSERT1 A1 PASS first\nMMASSERT1 A2 PASS second\nMMRESULT1 PASS\n"
    )
    bound = guest.bind_guest_markers(markers, expected_ids=["A1", "A2"])
    check(
        bound == [
            {"id": "A1", "status": "pass", "detail": "first"},
            {"id": "A2", "status": "pass", "detail": "second"},
        ],
        "bind returns result-schema assertion objects in marker order",
    )
    validated = guest.validate_result_assertions(bound)
    check(validated == bound, "bound assertions validate against result schema semantics")

    result_schema = json.loads((MINIMEGA_DIR / "schema" / "result.schema.json").read_text(encoding="utf-8"))
    assertion_schema = result_schema["properties"]["functional"]["properties"]["assertions"]["items"]
    check(set(assertion_schema["required"]) == {"id", "status", "detail"}, "result schema assertion fields match binding")
    check(set(assertion_schema["properties"]["status"]["enum"]) == {"pass", "fail", "blocked"}, "result schema assertion statuses")
    for item in bound:
        check(set(item.keys()) == {"id", "status", "detail"}, "bound item has exact result schema keys")
        check(item["status"] in assertion_schema["properties"]["status"]["enum"], "bound status in result schema enum")

    expect_guest_error(
        lambda: guest.bind_guest_markers(markers, expected_ids=["A1"]),
        "unexpected-assertion",
        label="unexpected assertion without allow_unexpected",
    )
    relaxed = guest.bind_guest_markers(markers, expected_ids=["A1"], allow_unexpected=True)
    check([a["id"] for a in relaxed] == ["A1", "A2"], "allow_unexpected retains extra assertions")
    expect_guest_error(
        lambda: guest.bind_guest_markers(markers, expected_ids=["A1", "A3"]),
        "missing-expected-assertion",
        label="missing expected assertion",
        contains="A3",
    )
    expect_guest_error(
        lambda: guest.bind_guest_markers(markers, expected_ids=[]),
        "invalid-expected-ids",
        label="empty expected ids",
    )
    failed = guest.parse_guest_markers("MMASSERT1 A1 FAIL denied\nMMRESULT1 FAIL\n")
    expect_guest_error(
        lambda: guest.bind_guest_markers(failed, expected_ids=["A1"]),
        "failed-assertion",
        label="failed assertion binding",
        contains="A1",
    )
    try:
        guest.bind_guest_markers(failed, expected_ids=["A1"])
    except guest.GuestApiError as exc:
        check(exc.assertion_id == "A1", "failed assertion error carries assertion_id")
    mismatch = guest.GuestMarkers(assertions=(guest.GuestAssertion("A1", "pass", "ok"),), result="fail")
    expect_guest_error(
        lambda: guest.bind_guest_markers(mismatch, expected_ids=["A1"]),
        "failed-result-marker",
        label="failed result marker without failed assertion",
    )
    check(guest.validate_result_assertions([{"id": "A1", "status": "blocked", "detail": "host"}] ), "result schema validator accepts host blocked")
    expect_guest_error(
        lambda: guest.validate_result_assertions([{"id": "A1", "status": "skip", "detail": ""}]),
        "schema-validation-failed",
        label="result schema validator rejects skip",
    )
    expect_guest_error(
        lambda: guest.validate_result_assertions([]),
        "schema-validation-failed",
        label="result schema validator rejects empty assertions",
    )
    expect_guest_error(
        lambda: guest.validate_result_assertions([{"id": "A1", "status": "pass"}]),
        "schema-validation-failed",
        label="result schema validator rejects missing detail",
    )

    # Stable IDs across repeated parse/bind.
    again = guest.parse_guest_markers(
        "MMASSERT1 A1 PASS first\nMMASSERT1 A2 PASS second\nMMRESULT1 PASS\n"
    )
    check(again == markers, "marker parse is deterministic")
    check(guest.bind_guest_markers(again, expected_ids=["A1", "A2"]) == bound, "binding is deterministic")


def test_normalize_exec_result() -> None:
    dict_result = guest.normalize_exec_result({"exit_code": 0, "stdout": b"out", "stderr": "err"})
    check(dict_result == guest.ExecResult(0, "out", "err"), "normalize mapping exec result")
    obj = type("Obj", (), {"exitCode": 2, "stdout": "o", "stderr": b"e"})()
    check(guest.normalize_exec_result(obj) == guest.ExecResult(2, "o", "e"), "normalize object exec result")
    check(guest.normalize_exec_result((3, b"s", b"t")) == guest.ExecResult(3, "s", "t"), "normalize tuple exec result")
    check(guest.normalize_exec_result(0) == guest.ExecResult(0, "", ""), "normalize int exec result")
    expect_guest_error(
        lambda: guest.normalize_exec_result({"stdout": "no code"}),
        "exec-failed",
        label="normalize missing exit code",
    )
    expect_guest_error(
        lambda: guest.normalize_exec_result(True),
        "exec-failed",
        label="normalize boolean rejected",
    )


def test_guest_session_success() -> None:
    markers_text = "log line\nMMASSERT1 A1 PASS pair read\nMMASSERT1 A2 PASS outsiders denied\nMMRESULT1 PASS\n"
    cc = MockCc(exec_result={"exit_code": 0, "stdout": markers_text, "stderr": ""})
    session = guest.GuestSession(
        cc,
        node="cpu01",
        experiment_id="perm.pair-share",
        forbidden_values=["Confidential_AB_Payload_9481"],
    )
    script = "#!/bin/rc\n. /tmp/miniccc/files/lib/minimega-guest-api.rc\nmm_init perm.pair-share\n"
    run = session.run_script("scripts/pair_share.rc", script_source=script, expected_ids=["A1", "A2"])
    staged_paths = [path for path, _ in cc.staged]
    check("lib/minimega-guest-api.rc" in staged_paths, "GuestSession stages lib.rc")
    check("scripts/pair_share.rc" in staged_paths, "GuestSession stages script")
    lib_bytes = dict(cc.staged)["lib/minimega-guest-api.rc"]
    check(lib_bytes == (MINIMEGA_DIR / "guest" / "lib.rc").read_bytes(), "staged lib.rc bytes match source")
    check(dict(cc.staged)["scripts/pair_share.rc"] == script.encode(), "staged script bytes")
    check(cc.exec_calls == ["/bin/rc /tmp/miniccc/files/scripts/pair_share.rc"], "exec command argv contract")
    check(cc.recv_calls == [], "stdout markers do not trigger recv_file")
    check(run.exit_code == 0, "run exit code")
    check(run.markers_source == "stdout", "markers source stdout")
    check(run.result_assertions == [
        {"id": "A1", "status": "pass", "detail": "pair read"},
        {"id": "A2", "status": "pass", "detail": "outsiders denied"},
    ], "run binds assertions")
    check(run.markers.assertions[0].id == "A1", "run markers accessible")
    check(run.command == "/bin/rc /tmp/miniccc/files/scripts/pair_share.rc", "run command recorded")
    check(run.node == "cpu01" and run.script_path == "/tmp/miniccc/files/scripts/pair_share.rc", "run metadata")
    check(session.lib_guest_path == "/tmp/miniccc/files/lib/minimega-guest-api.rc", "lib guest path")

    # script_args and tuple exec result.
    cc2 = MockCc(exec_result=(0, markers_text, ""))
    session2 = guest.GuestSession(cc2)
    run2 = session2.run_script(
        "scripts/arg.rc",
        script_source=script,
        script_args=["--node", "cpu01"],
        expected_ids=["A1", "A2"],
    )
    check(cc2.exec_calls == ["/bin/rc /tmp/miniccc/files/scripts/arg.rc --node cpu01"], "script args appended")
    check(run2.exit_code == 0, "tuple exec result accepted")

    # stage helpers.
    tmp = Path(tempfile.mkdtemp(prefix="mm-guest-test-"))
    local = tmp / "fixture.txt"
    local.write_bytes(b"fixture-bytes")
    cc3 = MockCc(exec_result=(0, markers_text, ""))
    session3 = guest.GuestSession(cc3)
    session3.stage_local_file("fixtures/fixture.txt", local)
    session3.stage_text("fixtures/note.txt", "hi")
    staged3 = dict(cc3.staged)
    check(staged3["fixtures/fixture.txt"] == b"fixture-bytes", "stage_local_file stages bytes")
    check(staged3["fixtures/note.txt"] == b"hi", "stage_text stages utf-8")

    expect_guest_error(
        lambda: guest.GuestSession(MockCc()).stage_bytes("../escape.rc", b"x"),
        "invalid-stage-path",
        label="path traversal rejected",
    )
    expect_guest_error(
        lambda: guest.GuestSession(MockCc()).stage_bytes("/absolute.rc", b"x"),
        "invalid-stage-path",
        label="absolute stage path rejected",
    )
    expect_guest_error(
        lambda: guest.GuestSession(object()),
        "invalid-cc",
        label="invalid cc client rejected",
    )
    expect_guest_error(
        lambda: guest.GuestSession(MockCc()).run_script("scripts/x.rc", script_source=script, script_args=["bad arg"]),
        "invalid-script-arg",
        label="script arg with whitespace rejected",
    )


def test_guest_session_result_file() -> None:
    result_path = "/tmp/minimega-guest-results/perm.pair-share.jsonl"
    file_text = jsonl(assertion_record("A1", "pass", "from file"), result_record("pass"))
    cc = MockCc(exec_result=(0, "booting probe...\n", ""), result_files={result_path: file_text})
    session = guest.GuestSession(cc, experiment_id="perm.pair-share")
    run = session.run_script("scripts/file.rc", script_source="#!/bin/rc\n", expected_ids=["A1"])
    check(run.markers_source == "result-file", "result file fallback used")
    check(run.result_file_path == result_path and run.result_file_text == file_text, "result file collected")
    check(cc.recv_calls == [result_path], "default result file path used")
    check(run.result_assertions == [{"id": "A1", "status": "pass", "detail": "from file"}], "result file binding")

    # explicit result file matching stdout is collected and verified.
    markers_text = "MMASSERT1 A1 PASS ok\nMMRESULT1 PASS\n"
    matching_path = "/tmp/custom.jsonl"
    cc2 = MockCc(exec_result=(0, markers_text, ""), result_files={matching_path: jsonl(assertion_record("A1", "pass", "ok"), result_record("pass"))})
    session2 = guest.GuestSession(cc2)
    run2 = session2.run_script("scripts/x.rc", script_source="#!/bin/rc\n", expected_ids=["A1"], result_file=matching_path)
    check(run2.markers_source == "stdout" and run2.result_file_text is not None, "explicit matching result file collected")
    check(cc2.recv_calls == [matching_path], "explicit result file requested")

    # mismatch fails closed.
    cc3 = MockCc(exec_result=(0, markers_text, ""), result_files={matching_path: jsonl(assertion_record("A1", "pass", "different"), result_record("pass"))})
    expect_guest_error(
        lambda: guest.GuestSession(cc3).run_script("scripts/x.rc", script_source="#!/bin/rc\n", expected_ids=["A1"], result_file=matching_path),
        "result-mismatch",
        label="stdout/result-file mismatch",
    )

    # fallback unavailable -> empty-markers (exit 0) / nonzero-exit (exit nonzero).
    cc4 = MockCc(exec_result=(0, "no markers\n", ""))
    expect_guest_error(
        lambda: guest.GuestSession(cc4, experiment_id="perm.pair-share").run_script("scripts/x.rc", script_source="#!/bin/rc\n"),
        "empty-markers",
        label="missing markers and result file",
    )
    cc5 = MockCc(exec_result=(2, "no markers\n", "boom\n"))
    expect_guest_error(
        lambda: guest.GuestSession(cc5, experiment_id="perm.pair-share").run_script("scripts/x.rc", script_source="#!/bin/rc\n"),
        "nonzero-exit",
        label="nonzero without markers and missing result file",
    )
    cc6 = MockCc(exec_result=(0, "no markers\n", ""), recv_error=OSError("file missing"))
    expect_guest_error(
        lambda: guest.GuestSession(cc6, experiment_id="perm.pair-share").run_script("scripts/x.rc", script_source="#!/bin/rc\n"),
        "empty-markers",
        label="recv failure fallback with exit 0",
    )


def test_guest_session_failures_and_secrets() -> None:
    markers_text = "MMASSERT1 A1 PASS ok\nMMRESULT1 PASS\n"
    script = "#!/bin/rc\n"

    expect_guest_error(
        lambda: guest.GuestSession(MockCc(exec_result=(0, "MMASSERT1 A1 PASS ok\nMMRESULT1 PASS\n", ""))).run_script(
            "scripts/x.rc", script_source=script, expected_ids=["A1", "A2"]
        ),
        "missing-expected-assertion",
        label="missing expected ID",
    )
    expect_guest_error(
        lambda: guest.GuestSession(MockCc(exec_result=(0, "MMASSERT1 A1 FAIL nope\nMMRESULT1 FAIL\n", ""))).run_script(
            "scripts/x.rc", script_source=script, expected_ids=["A1"]
        ),
        "failed-assertion",
        label="failed guest assertion",
    )
    expect_guest_error(
        lambda: guest.GuestSession(MockCc(exec_result=(1, "no markers\n", "stderr\n"))).run_script(
            "scripts/x.rc", script_source=script
        ),
        "nonzero-exit",
        label="nonzero exit without markers",
    )
    expect_guest_error(
        lambda: guest.GuestSession(MockCc(exec_result=(1, markers_text, ""))).run_script(
            "scripts/x.rc", script_source=script, expected_ids=["A1"]
        ),
        "nonzero-exit",
        label="nonzero exit with passing markers",
    )
    expect_guest_error(
        lambda: guest.GuestSession(MockCc(exec_result=(1, "MMASSERT1 A1 FAIL nope\nMMRESULT1 FAIL\n", ""))).run_script(
            "scripts/x.rc", script_source=script, expected_ids=["A1"]
        ),
        "failed-assertion",
        label="nonzero with failed marker reports failed assertion",
    )
    expect_guest_error(
        lambda: guest.GuestSession(MockCc(stage_error=OSError("disk full"))).run_script(
            "scripts/x.rc", script_source=script
        ),
        "stage-failed",
        label="staging failure",
    )
    expect_guest_error(
        lambda: guest.GuestSession(MockCc(exec_error=RuntimeError("cc down"))).run_script(
            "scripts/x.rc", script_source=script
        ),
        "exec-failed",
        label="exec transport failure",
    )
    expect_guest_error(
        lambda: guest.GuestSession(MockCc(exec_result={"stdout": "unknown shape"})).run_script(
            "scripts/x.rc", script_source=script
        ),
        "exec-failed",
        label="exec result missing exit code",
    )

    secret = "Confidential_AB_Payload_9481"
    leak_cases = [
        ("stdout", MockCc(exec_result=(0, f"leaked {secret}\n{markers_text}", ""))),
        ("stderr", MockCc(exec_result=(0, markers_text, f"warn {secret}\n"))),
        ("marker detail", MockCc(exec_result=(0, f"MMASSERT1 A1 PASS saw {secret}\nMMRESULT1 PASS\n", ""))),
        (
            "result file",
            MockCc(
                exec_result=(0, "no stdout markers\n", ""),
                result_files={
                    "/tmp/minimega-guest-results/perm.pair-share.jsonl": jsonl(
                        assertion_record("A1", "pass", f"saw {secret}"), result_record("pass")
                    )
                },
            ),
        ),
    ]
    for label, cc in leak_cases:
        session = guest.GuestSession(cc, experiment_id="perm.pair-share", forbidden_values=[secret])
        try:
            session.run_script("scripts/leak.rc", script_source=script, expected_ids=["A1"])
        except guest.GuestApiError as exc:
            check(exc.code == "secret-leaked", f"secret leak {label}: expected secret-leaked, got {exc.code}")
            check(secret not in str(exc), f"secret leak {label}: secret withheld from error")
        except Exception as exc:  # noqa: BLE001
            check(False, f"secret leak {label}: unexpected {type(exc).__name__}: {exc}")
        else:
            check(False, f"secret leak {label}: expected secret-leaked but succeeded")

    cc_ok = MockCc(exec_result=(0, markers_text, "clean stderr\n"))
    ok_session = guest.GuestSession(cc_ok, forbidden_values=[secret])
    run = ok_session.run_script("scripts/ok.rc", script_source=script, expected_ids=["A1"])
    check(run.result_assertions[0]["status"] == "pass", "non-secret run passes")
    assert_valid("check_no_secret_emission clean", lambda: guest.check_no_secret_emission({"stdout": "clean"}, [secret]))
    expect_guest_error(
        lambda: guest.check_no_secret_emission({"stdout": f"prefix {secret} suffix"}, [secret]),
        "secret-leaked",
        label="standalone secret scanner",
        contains="withheld",
    )


def test_rc_library_and_examples() -> None:
    lib_path = MINIMEGA_DIR / "guest" / "lib.rc"
    lib = lib_path.read_text(encoding="utf-8")
    check(lib.startswith("#!/bin/rc\n"), "lib.rc uses r9 /bin/rc shebang")
    for fn_name in (
        "mm_version",
        "mm_init",
        "mm_assert",
        "mmassert",
        "mmpass",
        "mmfail",
        "mmrequire_leg",
        "mmrequire_path",
        "mmassert_no_secret",
        "mmfinish",
        "mm_exit",
    ):
        check(re.search(rf"(?m)^fn {re.escape(fn_name)} \{{", lib) is not None, f"lib.rc defines {fn_name}")
    check("MMASSERT1" in lib and "MMRESULT1" in lib, "lib.rc emits marker tokens")
    check("minimega.guest-api.v1" in lib and "minimega.guest-result.v1" in lib, "lib.rc pins version constants")
    check("/tmp/minimega-guest-results" in lib, "lib.rc result file fallback dir")
    check("missing-required-leg:" in lib, "lib.rc names missing required legs")
    check("secret-detected-redacted" in lib, "lib.rc redacts secret detection")
    for bashism in ("#!/bin/bash", "function ", "[[ ", "export ", "2>", "$(("):
        check(bashism not in lib, f"lib.rc has no bashism {bashism!r}")
    check(lib.count("{") == lib.count("}"), "lib.rc braces balanced")
    check("MMSKIP" not in lib and "SKIP" not in lib, "lib.rc never emits a skip marker")

    smoke = (MINIMEGA_DIR / "guest" / "examples" / "smoke.rc").read_text(encoding="utf-8")
    check(smoke.startswith("#!/bin/rc\n"), "smoke.rc shebang")
    check(". /tmp/miniccc/files/lib/minimega-guest-api.rc" in smoke, "smoke.rc sources staged lib")
    for token in ("mm_init smoke", "mmrequire_leg", "mmassert", "mmassert_no_secret", "mmfinish"):
        check(token in smoke, f"smoke.rc uses {token}")
    check(smoke.count("{") == smoke.count("}"), "smoke.rc braces balanced")

    pair = (MINIMEGA_DIR / "fixtures" / "common" / "examples" / "pair_share_guest.rc").read_text(encoding="utf-8")
    relay = (MINIMEGA_DIR / "fixtures" / "common" / "examples" / "relay_flood_guest.rc").read_text(encoding="utf-8")
    for name, text, exp_id in (
        ("pair_share_guest.rc", pair, "perm.pair-share"),
        ("relay_flood_guest.rc", relay, "disc.relay-flood"),
    ):
        check(text.startswith("#!/bin/rc\n"), f"{name} shebang")
        check(". /tmp/miniccc/files/lib/minimega-guest-api.rc" in text, f"{name} sources staged lib")
        check(f"mm_init {exp_id}" in text, f"{name} mm_init experiment id")
        check("mmfinish" in text, f"{name} finishes with marker")
        check("/bin/false" in text, f"{name} probe hooks fail closed")
        check("probe-unimplemented" in text, f"{name} names unimplemented probes")
        check("MMRESULT1" not in text and "MMASSERT1" not in text, f"{name} does not hardcode marker output")
        check(text.count("{") == text.count("}"), f"{name} braces balanced")
        check(not re.search(r"\bskip\b", text, re.I), f"{name} never skips")
        # Every mmpass in the skeletons must be guarded by an `if(probe_...)` block.
        lines = text.splitlines()
        for index, line in enumerate(lines):
            if line.strip().startswith("mmpass "):
                check(index > 0 and lines[index - 1].startswith("if(probe_"), f"{name} mmpass is probe-guarded")
    check("pair_ab=0x0004" in pair and "eve=1005" in pair and "curly=1002" in pair, "pair example documents persona/group expectations")
    check("chain=cpu01-cpu02-cpu03-cpu04" in relay and "hop_limit=3" in relay, "relay example documents chain/hop-limit")


TESTS = [
    test_guest_result_schema,
    test_marker_parser,
    test_binding_and_result_schema,
    test_normalize_exec_result,
    test_guest_session_success,
    test_guest_session_result_file,
    test_guest_session_failures_and_secrets,
    test_rc_library_and_examples,
]


def main() -> int:
    for test in TESTS:
        try:
            test()
        except Exception as exc:  # noqa: BLE001
            FAILURES.append(f"{test.__name__} raised {type(exc).__name__}: {exc}")
    if FAILURES:
        for failure in FAILURES:
            print(f"FAIL: {failure}", file=sys.stderr)
        print(f"FAIL: minimega guest API tests ({len(FAILURES)} failures, {CHECKS} checks)", file=sys.stderr)
        return 1
    print(f"PASS: minimega guest API tests ({CHECKS} checks)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
