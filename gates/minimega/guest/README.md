# Minimega Guest Experiment API

**Version:** `minimega.guest-api.v1`
**Guest result file contract:** `minimega.guest-result.v1` ([`guest_result.schema.json`](guest_result.schema.json))
**Host binding target:** `minimega.result.v1` (`gates/minimega/schema/result.schema.json`)

This directory freezes the guest-side execution contract, rc helper library,
marker/result format, and host-side Python binding API consumed by both M2
vertical slices (`perm.pair-share` and `disc.relay-flood`) and later scenario
drivers.

## Files

| File | Purpose |
|---|---|
| `README.md` | Frozen contract and integration interface. |
| `lib.rc` | Guest helper library for r9 `/bin/rc` implementing `minimega.guest-api.v1`. |
| `api.py` | Stdlib-only host parser, validator, `GuestSession`, and result-schema binding. |
| `guest_result.schema.json` | Schema for each JSONL line in the optional guest result file. |
| `examples/smoke.rc` | Minimal default guest driver using `lib.rc`. |

## Execution contract

- Native minimega `cc` is the only transport: `cc exec` for foreground commands
  and native `FilesSend`/`FilesRecv` for files. Private NDJSON/`MMCC` is not
  used by this API.
- The guest staging root is `/tmp/miniccc/files/` (writable `/tmp` is a
  required image capability). The helper library is staged as
  `/tmp/miniccc/files/lib/minimega-guest-api.rc`; scripts and fixtures are
  staged as relative paths beneath that root.
- A guest script is executed as the native argv command
  `/bin/rc /tmp/miniccc/files/<script> [args...]`. `GuestSession` issues exactly
  that command string through `cc.exec`.
- Guests emit assertion markers on stdout and usually mirror them to the
  optional result file `/tmp/minimega-guest-results/<experiment>.jsonl`.
  Stdout markers are authoritative; the result file is the fallback when stdout
  contains no markers.
- Missing capabilities or required legs fail with a named assertion (`FAIL`).
  Required legs are never skipped: there is no guest `blocked`, `skipped`, or
  `not-run` status.

## Marker protocol

Stdout marker lines (at column 0, single line, arbitrary log lines ignored):

```text
MMASSERT1 <assertion-id> <PASS|FAIL> <detail>
MMRESULT1 <PASS|FAIL>
```

- `<assertion-id>` must match `^[A-Za-z][A-Za-z0-9._-]{0,63}$`, must be
  unique, and must be stable across attempts (`A1`, `A2`, `leg.dev_vport`,
  `api.no-assertions`). Drivers must pass the registry assertion IDs to
  `expected_ids`.
- `<detail>` is the remainder of the line (may be empty or contain spaces);
  it is a single printable line with no control characters.
- Exactly one `MMRESULT1` marker is required and must be the final marker.
- Marker statuses are `PASS`/`FAIL` only. Any marker-shaped token outside
  `MMASSERT1`/`MMRESULT1` (for example `MMSKIP1`, `MMASSERT2`) is rejected as
  `unknown-marker`.
- Fail-closed parse errors: `empty-markers`, `missing-result-marker`,
  `zero-assertions`, `duplicate-assertion`, `malformed-marker`,
  `malformed-result-marker`, `invalid-assertion-id`, `invalid-assertion-status`,
  `invalid-result-status`, `unknown-marker`, `marker-after-result`,
  `multiple-result-markers`, `result-mismatch`.

## Guest helper library (`lib.rc`)

Sourced with `. /tmp/miniccc/files/lib/minimega-guest-api.rc`:

| Function | Behavior |
|---|---|
| `mm_version` | Prints `minimega.guest-api.v1`. |
| `mm_init <experiment-id> [result-dir]` | Resets state and opens `/tmp/minimega-guest-results/<experiment>.jsonl` (stdout markers remain authoritative if file creation fails). |
| `mmassert <id> <PASS\|FAIL> <detail>` | Emits `MMASSERT1` and appends the JSONL assertion record. Invalid statuses become named `FAIL` with `invalid-status-*`. Quotes/backslashes in detail are redacted to `detail-redacted`. |
| `mmpass <id> <detail>` / `mmfail <id> <detail>` | Convenience wrappers around `mmassert`. |
| `mmrequire_leg <leg-name> <executable>` | `test -x`; emits `leg.<leg-name>` `PASS`, or `FAIL` with `missing-required-leg:<leg>:<path>`. Never skips. |
| `mmrequire_path <leg-name> <guest-path>` | `test -e`; same named missing-leg failure semantics. |
| `mmassert_no_secret <id> <observed> <secret>` | Detects the secret in observed text; emits `FAIL` detail `secret-detected-redacted` without echoing the secret. |
| `mmfinish` | Emits at most one `MMASSERT1 api.no-assertions FAIL zero-assertions-recorded` if no assertions were recorded, then the final `MMRESULT1` and JSONL result record. |
| `mm_exit` | `mmfinish`, then exits `1` on failure or `0` on success. |

Example scripts call `mmfinish` and `if(~ $mm_result FAIL) exit 1`. The helper
library never emits secrets: callers must pass redacted details and use
`mmassert_no_secret` for negative checks.

## Result file (`minimega.guest-result.v1`)

One JSON object per line in `/tmp/minimega-guest-results/<experiment>.jsonl`:

```json
{"schemaVersion":"minimega.guest-result.v1","kind":"assertion","id":"A1","status":"pass","detail":"..."}
{"schemaVersion":"minimega.guest-result.v1","kind":"result","status":"pass"}
```

Assertion records require exactly `schemaVersion`, `kind`, `id`, `status`,
`detail`; result records require exactly `schemaVersion`, `kind`, `status`.
Only `pass` and `fail` are valid statuses; skip/not-run/blocked values are
rejected. Records must precede exactly one final result record.

## Host API (`gates/minimega/guest/api.py`)

Stdlib-only. Import from the repository root with `gates/minimega` on
`sys.path`:

```python
from guest.api import (
    GuestApiError, GuestSession, parse_guest_markers,
    parse_guest_result_jsonl, bind_guest_markers,
)
```

### Constants and types

- `GUEST_API_VERSION = "minimega.guest-api.v1"`
- `GUEST_RESULT_VERSION = "minimega.guest-result.v1"`
- `RESULT_SCHEMA_VERSION = "minimega.result.v1"`
- `DEFAULT_GUEST_ROOT = "/tmp/miniccc/files"`
- `DEFAULT_RESULT_DIR = "/tmp/minimega-guest-results"`
- `LIB_REL_PATH = "lib/minimega-guest-api.rc"`
- `GuestAssertion(id, status, detail)` with `to_result_assertion()`
- `GuestMarkers(assertions, result)` with `passed`, `assertion_map()`, `to_result_assertions()`
- `ExecResult(exit_code, stdout, stderr)`
- `GuestRunResult` (node, script paths, command, exit_code, stdout, stderr,
  `markers`, `markers_source` = `"stdout"`/`"result-file"`,
  `result_assertions`, optional result-file path/text)
- `GuestApiError(code, message, assertion_id=None)` — named failure code.
- `validate_assertion_id(id)`, `validate_detail(detail)`,
  `load_guest_result_schema()`, `guest_result_schema_path()`, `guest_lib_path()`

### Parsing, validation, and binding

- `parse_guest_markers(text) -> GuestMarkers`: parses stdout marker text and
  enforces the marker rules above.
- `validate_guest_result_record(record) -> dict`: validates one JSONL record.
- `parse_guest_result_jsonl(text) -> GuestMarkers`: parses/validates the
  result file and applies the same duplicate/final/consistency rules.
- `validate_result_assertions(assertions) -> list[dict]`: validates assertion
  objects against `minimega.result.v1` (`id` nonempty string, `status` in
  `pass|fail|blocked`, `detail` string, no extra keys, nonempty list).
- `bind_guest_markers(markers, *, expected_ids=None, allow_unexpected=False) ->
  list[dict]`: fails closed on any failed assertion (`failed-assertion`, with
  `assertion_id`), `MMRESULT1 FAIL` with no failed assertion
  (`failed-result-marker`), missing expected IDs
  (`missing-expected-assertion`), or unexpected IDs (`unexpected-assertion`);
  returns result-schema assertion objects for the parent runner to embed in
  `functional.assertions`. The parent runner still constructs `result.json`.
- `normalize_exec_result(raw)`, `check_no_secret_emission(texts, forbidden)`

### `GuestSession`

```python
session = GuestSession(
    cc,                          # injected native-cc client (see interface below)
    node="cpu01",
    experiment_id="perm.pair-share",
    forbidden_values=["Confidential_AB_Payload_9481"],
)
run = session.run_script(
    "scripts/probe.rc",
    script_source=script_text,   # optional; stages the script
    script_args=[],
    expected_ids=["A1", "A2", "A3"],
    stage_lib=True,              # stages lib.rc at lib/minimega-guest-api.rc
)
assertions = run.result_assertions  # [{id,status,detail}, ...]
```

Methods:

- `stage_bytes(rel_path, data)`, `stage_text(rel_path, text)`,
  `stage_local_file(rel_path, local_path)`, `stage_script(rel_path, source)`,
  `stage_lib()` — stage under `/tmp/miniccc/files/`; path traversal (`..`,
  absolute, empty segments, backslashes, NUL) fails with `invalid-stage-path`
  or `stage-failed`.
- `guest_path(rel_path)`, `result_file_path_for(experiment_id=None)`
- `recv_result_file(guest_path) -> str`
- `collect_script(script_rel_path, *, script_source=None, script_args=None,
  stage_lib=True, result_file=None) -> GuestRunResult` — stages, executes,
  collects stdout/stderr/markers/optional result file, enforces secret checks
  and nonzero-without-marker; does not bind expected/failed assertions.
- `run_script(script_rel_path, *, script_source=None, script_args=None,
  expected_ids=None, allow_unexpected=False, stage_lib=True, result_file=None)
  -> GuestRunResult` — strict recommended entry; calls `collect_script` then
  `bind_guest_markers`, populating `result_assertions`.

`collect_script`/`run_script` behavior:

1. Stage `lib.rc` unless `stage_lib=False`; stage `script_source` if supplied.
2. Execute `/bin/rc <guest script path> [args...]` via `cc.exec(command)`.
3. Check `stdout`/`stderr` for forbidden secret values (`secret-leaked`; the
   value is never echoed in diagnostics).
4. If stdout has marker lines, parse them (malformed markers fail even if a
   result file exists). If `result_file` is explicitly supplied, retrieve and
   validate it too; stdout/result-file disagreement fails with
   `result-mismatch`.
5. If stdout has no marker lines, fall back to `result_file` (or the default
   `/tmp/minimega-guest-results/<experiment_id>.jsonl` when `experiment_id` is
   set), parse JSONL, and bind. Unavailable fallback with zero markers fails
   `empty-markers` (or `nonzero-exit` when the exit code is nonzero).
6. Nonzero exit with no markers fails `nonzero-exit`; nonzero exit with
   passing markers also fails `nonzero-exit`. A failed guest assertion fails
   binding with `failed-assertion` (or `failed-result-marker`).
7. Zero assertions, missing expected IDs, unexpected IDs, duplicates, unknown
   markers, malformed markers, missing final marker, and staging/exec/recv
   errors all raise `GuestApiError` with a stable named `code`.

### Expected injected cc client interface

The runner's `CcClient` (M1.4) is duck-typed; `GuestSession` calls exactly:

| Method | Expected behavior |
|---|---|
| `cc.exec(command: str)` | Runs a native foreground `cc exec` command and returns an exit code plus stdout/stderr. Accepted shapes: mapping/object with `exit_code`/`exitCode`/`code`/`returncode` (int) and `stdout`/`stderr` (str or bytes); `(code, stdout, stderr)` tuple; or bare int. Raises on transport error. |
| `cc.stage_file(rel_path: str, data: bytes)` | Sends bytes via native files to `/tmp/miniccc/files/<rel_path>`, creating parent dirs; raises on failure. |
| `cc.recv_file(guest_path: str)` | Retrieves a guest file via native files; returns `bytes`/`str` or raises on failure. |

No other attributes are required. Simple mocks/fakes implement these three
methods and are used by `gates/minimega/tests/guest/test_guest_api.py`.

### Named failure codes

`invalid-assertion-id`, `invalid-detail`, `invalid-assertion-status`,
`invalid-result-status`, `malformed-marker`, `malformed-result-marker`,
`unknown-marker`, `duplicate-assertion`, `marker-after-result`,
`multiple-result-markers`, `empty-markers`, `missing-result-marker`,
`zero-assertions`, `result-mismatch`, `failed-assertion`,
`failed-result-marker`, `missing-expected-assertion`, `unexpected-assertion`,
`invalid-expected-ids`, `schema-validation-failed`, `invalid-result-record`,
`invalid-cc`, `invalid-stage-path`, `invalid-script-arg`,
`invalid-result-path`, `invalid-forbidden-value`, `stage-failed`,
`exec-failed`, `recv-failed`, `nonzero-exit`, `secret-leaked`,
`guest-lib-missing`, `invalid-markers`.

## Result binding to `minimega.result.v1`

`bind_guest_markers` returns assertion objects matching the result schema
exactly:

```json
{"id": "A1", "status": "pass", "detail": "..."}
```

Guest markers only ever bind `pass` (binding rejects any `fail`/`MMRESULT1
FAIL`). `validate_result_assertions` also accepts `blocked` for host-side
result construction, but the guest API never emits it and never emits `skipped`
or `not-run`. The parent runner constructs `result.json`, retains
`cc-responses/` and `guest-results/`, and maps transport/capability failures
into `status`/`requiredLegs`/`blocker` as defined by `result.schema.json`.
